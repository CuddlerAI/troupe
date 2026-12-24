use super::*;
use crate::{
    config::{Desired, cached_scan_raw, installs, store_scan},
    hc::Peer,
    skill_pack::{self as pack, Found, SkillRow},
};
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use troupe_contract::{
    config::{Cli, SkillPackConfig, SkillSelection, SkillSource},
    conversation::UnavailableSkill,
    domain::{
        Connection, FrozenTeam, Machine, MachineDeleteResult, SkillPackImport,
        SkillPackImportStage, SkillPackModifiedSkill, SkillPackPreview, SkillPackScriptSummary,
        SkillPackUpdateConflict, SkillPackUpdatePreview,
    },
    errors::DuplicateSkillPackSource,
    ids::{RoleId, SkillPackId, WorktreeId},
    params::{
        ById, CancelSkillPackImport, CheckPackUpdates, PinPack, PreviewPackUpdate,
        StartSkillPackImport, Update,
    },
};

const SEGMENT: usize = 3 * 1024 * 1024;
pub(super) const SYNC_LIMIT: u64 = 600;
const RETRY: Duration = Duration::from_secs(30);
const REFRESH: Duration = Duration::from_secs(300);
const PREVIEW_CACHE_DIR: &str = ".preview-cache";
const PREVIEW_CACHE_MAX: usize = 4;
const PREVIEW_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const PREVIEW_CACHE_STAMP: &str = "troupe-cached-at";

struct ImportJob {
    record: SkillPackImport,
    handle: Option<task::JoinHandle<()>>,
}

#[derive(Default)]
pub(super) struct ImportTracker {
    jobs: Vec<ImportJob>,
    epoch: u64,
}

impl ImportTracker {
    pub(super) fn snapshot(&self) -> Vec<SkillPackImport> {
        self.jobs.iter().map(|job| job.record.clone()).collect()
    }

    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }

    fn contains(&self, id: &str) -> bool {
        self.jobs.iter().any(|job| job.record.id == id)
    }

    fn find_active_duplicate(&self, source: &SkillSource) -> Option<String> {
        self.jobs
            .iter()
            .find(|job| {
                job.record.stage != SkillPackImportStage::Failed
                    && pack::sources_match(&job.record.source, source)
            })
            .map(|job| job.record.id.clone())
    }

    fn insert(&mut self, record: SkillPackImport) {
        self.jobs.insert(
            0,
            ImportJob {
                record,
                handle: None,
            },
        );
        self.epoch += 1;
    }

    fn attach_handle(&mut self, id: &str, handle: task::JoinHandle<()>) {
        if let Some(job) = self.jobs.iter_mut().find(|job| job.record.id == id) {
            job.handle = Some(handle);
        } else {
            handle.abort();
        }
    }

    fn set_stage(&mut self, id: &str, stage: SkillPackImportStage, error: Option<String>) -> bool {
        let Some(job) = self.jobs.iter_mut().find(|job| job.record.id == id) else {
            return false;
        };
        job.record.stage = stage;
        job.record.error = error;
        if stage == SkillPackImportStage::Failed {
            job.handle = None;
        }
        self.epoch += 1;
        true
    }

    fn remove(&mut self, id: &str) -> Option<ImportJob> {
        let pos = self.jobs.iter().position(|job| job.record.id == id)?;
        self.epoch += 1;
        Some(self.jobs.remove(pos))
    }
}

#[derive(Default)]
pub(super) struct Tracker {
    busy: HashSet<String>,
    failed: HashMap<String, time::Instant>,
    synced: HashMap<String, time::Instant>,
    local: Option<String>,
    pub(super) operations: KeyedLocks,
    pub(super) pack_operations: KeyedLocks,
}

impl Tracker {
    pub(super) fn local(&self) -> Option<&str> {
        self.local.as_deref()
    }
}

type Shared = Rc<RefCell<State>>;

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "skillPack.preview"
            | "skillPack.previewUpdate"
            | "skillPack.create"
            | "skillPack.update"
            | "skillPack.pin"
            | "skillPack.delete"
            | "skillPack.startImport"
            | "skillPack.cancelImport"
            | "skillPack.checkUpdates"
            | "skills.effective"
            | "skillConflict.inspect"
            | "skillConflict.resolve"
            | "skillConflict.restoreBackup"
    )
}

pub(super) async fn request(
    state: &Shared,
    method: &str,
    req: &Value,
) -> std::result::Result<Value, Fault> {
    match method {
        "skillPack.preview" => preview(state, params(req)?).await,
        "skillPack.previewUpdate" => preview_update(state, params(req)?).await,
        "skillPack.create" => create(state, params(req)?).await,
        "skillPack.update" => update(state, params(req)?).await,
        "skillPack.pin" => pin(state, params(req)?).await,
        "skillPack.delete" => delete(state, params(req)?),
        "skillPack.startImport" => start_import(state, params(req)?),
        "skillPack.cancelImport" => cancel_import(state, params(req)?),
        "skillPack.checkUpdates" => check_pack_updates(state, params(req)?).await,
        "skills.effective" => super::skills_effective::run(state, params(req)?).await,
        "skillConflict.inspect" => super::skill_conflicts::inspect(state, params(req)?).await,
        "skillConflict.resolve" => super::skill_conflicts::resolve(state, params(req)?).await,
        "skillConflict.restoreBackup" => {
            super::skill_conflicts::restore_backup(state, params(req)?).await
        }
        _ => Err(Fault {
            subject: None,
            code: -32601,
            message: "Method not implemented".into(),
            data: None,
        }),
    }
}

fn source_error(error: anyhow::Error) -> Fault {
    Fault::invalid(format!("{error:#}"))
}

fn duplicate_source_fault(
    canonical_source: String,
    existing_pack_id: Option<SkillPackId>,
    existing_import_id: Option<String>,
) -> Fault {
    let message = if existing_import_id.is_some() {
        "A Skill Pack with this source is already being imported.".into()
    } else {
        "A Skill Pack with this source already exists.".into()
    };
    Fault {
        subject: None,
        code: 1007,
        message,
        data: Some(json!(DuplicateSkillPackSource {
            canonical_source,
            existing_pack_id,
            existing_import_id,
        })),
    }
}

fn find_duplicate_pack_id(
    state: &State,
    source: &SkillSource,
    except: Option<&str>,
) -> Option<SkillPackId> {
    for id in state.accepted.skill_pack_ids() {
        if except == Some(id.as_str()) {
            continue;
        }
        if let Ok(existing) = state.accepted.skill_pack_config(&id)
            && pack::sources_match(&existing.source, source)
        {
            return Some(SkillPackId(id));
        }
    }
    None
}

fn check_duplicate_source(
    state: &State,
    source: &SkillSource,
    except_pack: Option<&str>,
) -> std::result::Result<(), Fault> {
    if let Some(existing_pack_id) = find_duplicate_pack_id(state, source, except_pack) {
        return Err(duplicate_source_fault(
            pack::canonical_source(source),
            Some(existing_pack_id),
            None,
        ));
    }
    if let Some(existing_import_id) = state.skill_imports.find_active_duplicate(source) {
        return Err(duplicate_source_fault(
            pack::canonical_source(source),
            None,
            Some(existing_import_id),
        ));
    }
    Ok(())
}

fn broadcast_imports(s: &mut State) -> Result<()> {
    let imports = s.skill_imports.snapshot();
    s.store
        .append_event(&Event::SkillPackImportsChanged { imports })?;
    let latest = s.store.latest()?;
    s.changes.send_replace(latest);
    Ok(())
}

fn trim_source(source: SkillSource) -> SkillSource {
    match source {
        SkillSource::Git { url } => SkillSource::Git {
            url: url.trim().to_owned(),
        },
        SkillSource::Directory { path } => SkillSource::Directory {
            path: path.trim().to_owned(),
        },
    }
}

fn admit(
    state: &State,
    except: Option<&str>,
    found: &[Found],
    enabled: &[String],
) -> std::result::Result<(), Fault> {
    let taken = state.accepted.enabled_elsewhere(except);
    let rows = pack::analyze(found, enabled, |name| taken.get(name).cloned());
    let mut seen = BTreeSet::new();
    for name in enabled {
        if !seen.insert(name) {
            return Err(Fault::invalid(format!("Skill enabled twice: {name}")));
        }
        if !rows.iter().any(|r| &r.found.name == name) {
            return Err(Fault::invalid(format!(
                "Skill Pack does not contain {name}"
            )));
        }
    }
    let names: BTreeSet<_> = rows
        .iter()
        .filter(|r| r.enabled && r.conflict.is_some())
        .map(|r| r.found.name.clone())
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    Err(Fault {
        subject: None,
        code: 1004,
        message: "Duplicate Skill name".into(),
        data: Some(json!({"names": names})),
    })
}

struct Scratch(Option<PathBuf>);
impl Scratch {
    fn new(data: &Path, purpose: &str) -> Result<Self> {
        let dir = data.join("skill-packs");
        fs::create_dir_all(&dir)?;
        Ok(Self(Some(dir.join(format!(
            ".{purpose}-{}.git",
            trp::channels::random_id()?
        )))))
    }
    fn path(&self) -> &Path {
        self.0.as_deref().expect("scratch repository")
    }
    fn persist(mut self, target: &Path) -> Result<()> {
        let source = self.0.as_ref().expect("scratch repository");
        fs::rename(source, target)?;
        self.0 = None;
        Ok(())
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn get(state: &State, id: &str) -> std::result::Result<Value, Fault> {
    state
        .accepted
        .clone()
        .run(Kind::SkillPack, "get", &json!({"id": id}))
}

fn preview_cache_dir(data: &Path) -> PathBuf {
    data.join("skill-packs").join(PREVIEW_CACHE_DIR)
}

fn preview_cache_key(source: &SkillSource, commit: &str) -> String {
    let mut hasher = Sha256::new();
    match source {
        SkillSource::Git { url } => {
            hasher.update(b"git\0");
            hasher.update(url.as_bytes());
        }
        SkillSource::Directory { path } => {
            hasher.update(b"dir\0");
            hasher.update(path.as_bytes());
        }
    }
    hasher.update(b"\0");
    hasher.update(commit.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

const LEGACY_SECS_CUTOFF: u128 = 10_000_000_000_000;

fn now_unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn read_cache_stamp(entry: &Path) -> Option<u128> {
    let stamp_path = entry.join(PREVIEW_CACHE_STAMP);
    if fs::symlink_metadata(&stamp_path)
        .map(|meta| meta.file_type().is_file())
        .unwrap_or(false)
        && let Ok(raw) = fs::read_to_string(&stamp_path)
        && let Ok(ts) = raw.trim().parse::<u128>()
    {
        return Some(if ts < LEGACY_SECS_CUTOFF {
            ts.saturating_mul(1_000_000_000)
        } else {
            ts
        });
    }
    fs::symlink_metadata(entry)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
}

fn remove_cache_entry(path: &Path, file_type: fs::FileType) {
    let _ = if file_type.is_symlink() || !file_type.is_dir() {
        fs::remove_file(path)
    } else {
        fs::remove_dir_all(path)
    };
}

fn prune_preview_cache_with_limits(
    data: &Path,
    max_entries: usize,
    ttl: Duration,
    preserve: Option<&Path>,
) {
    let dir = preview_cache_dir(data);
    let Ok(dir_meta) = fs::symlink_metadata(&dir) else {
        return;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        let _ = fs::remove_file(&dir);
        return;
    }
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let now = now_unix_nanos();
    let ttl_nanos = ttl.as_nanos();
    let mut valid: Vec<(bool, u128, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if file_type.is_symlink()
            || !file_type.is_dir()
            || !name_str.ends_with(".git")
            || name_str.starts_with('.')
        {
            remove_cache_entry(&path, file_type);
            continue;
        }
        let is_preserved = preserve.is_some_and(|p| p == path);
        match read_cache_stamp(&path) {
            Some(ts) if is_preserved || now.saturating_sub(ts) <= ttl_nanos => {
                valid.push((is_preserved, ts, path));
            }
            _ if is_preserved => {
                valid.push((true, now, path));
            }
            _ => {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
    valid.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    for (_, _, path) in valid.into_iter().skip(max_entries) {
        let _ = fs::remove_dir_all(path);
    }
}

fn prune_preview_cache(data: &Path) {
    prune_preview_cache_with_limits(data, PREVIEW_CACHE_MAX, PREVIEW_CACHE_TTL, None);
}

fn cleanup_orphaned_scratch(data: &Path) {
    let dir = data.join("skill-packs");
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if (file_type.is_dir() && name_str.starts_with(pack::FALLBACK_SCRATCH_PREFIX))
                || (name_str.ends_with(".git")
                    && (name_str.starts_with(".preview-")
                        || name_str.starts_with(".new-")
                        || name_str.starts_with(".import-")))
            {
                remove_cache_entry(&entry.path(), file_type);
            }
        }
    }
    prune_preview_cache(data);
}

fn store_preview_cache(data: &Path, source: &SkillSource, commit: &str, repo: Scratch) {
    let dir = preview_cache_dir(data);
    if let Ok(meta) = fs::symlink_metadata(&dir)
        && (meta.file_type().is_symlink() || !meta.is_dir())
    {
        let _ = fs::remove_file(&dir);
    }
    if crate::private_dir(&dir).is_err() {
        return;
    }
    let _ = fs::write(
        repo.path().join(PREVIEW_CACHE_STAMP),
        now_unix_nanos().to_string(),
    );
    let target = dir.join(format!("{}.git", preview_cache_key(source, commit)));
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            let _ = fs::remove_file(&target);
        } else {
            let stale = dir.join(format!(
                ".evict-{}.git",
                trp::channels::random_id().unwrap_or_else(|_| now_unix_nanos().to_string())
            ));
            if fs::rename(&target, &stale).is_ok() {
                let _ = fs::remove_dir_all(&stale);
            } else {
                let _ = fs::remove_dir_all(&target);
            }
        }
    }
    if repo.persist(&target).is_ok() {
        prune_preview_cache_with_limits(data, PREVIEW_CACHE_MAX, PREVIEW_CACHE_TTL, Some(&target));
    } else {
        prune_preview_cache(data);
    }
}

fn take_preview_cache(data: &Path, source: &SkillSource, commit: &str) -> Option<Scratch> {
    prune_preview_cache(data);
    let target = preview_cache_dir(data).join(format!("{}.git", preview_cache_key(source, commit)));
    let meta = fs::symlink_metadata(&target).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        let _ = fs::remove_file(&target);
        return None;
    }
    let claimed = Scratch::new(data, "new").ok()?;
    if fs::rename(&target, claimed.path()).is_err() {
        return None;
    }
    let _ = fs::remove_file(claimed.path().join(PREVIEW_CACHE_STAMP));
    Some(claimed)
}

async fn preview(state: &Shared, source: SkillSource) -> std::result::Result<Value, Fault> {
    pack::validate_source(&source).map_err(Fault::invalid)?;
    let data = state.borrow().data.clone();
    let repo = Scratch::new(&data, "preview")?;
    let commit = pack::fetch(repo.path(), &source)
        .await
        .map_err(source_error)?;
    let found = pack::scan(repo.path(), &commit).await?;
    store_preview_cache(&data, &source, &commit, repo);
    let mut s = state.borrow_mut();
    s.read_config()?;
    let taken = s.accepted.enabled_elsewhere(None);
    let rows = pack::analyze(&found, &[], |name| taken.get(name).cloned());
    Ok(json!(SkillPackPreview {
        commit,
        skills: rows.iter().map(SkillRow::contract).collect(),
    }))
}

async fn create(state: &Shared, mut config: SkillPackConfig) -> std::result::Result<Value, Fault> {
    pack::validate_source(&config.source).map_err(Fault::invalid)?;
    let data = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        check_duplicate_source(&s, &config.source, None)?;
        s.data.clone()
    };
    let cached_hit = match config.locked_commit.as_deref() {
        Some(commit) if pack::valid_commit(commit) => {
            if let Some(repo) = take_preview_cache(&data, &config.source, commit) {
                if pack::has_commit(repo.path(), commit).await {
                    Some((repo, commit.to_owned()))
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    };
    let (repo, head, commit, from_cache) = match cached_hit {
        Some((repo, commit)) => (repo, commit.clone(), commit, true),
        None => {
            let repo = Scratch::new(&data, "new")?;
            let head = pack::fetch(repo.path(), &config.source)
                .await
                .map_err(source_error)?;
            let commit = match config.locked_commit.clone() {
                Some(commit) => {
                    pack::ensure_commit(repo.path(), &config.source, &commit)
                        .await
                        .map_err(source_error)?;
                    commit
                }
                None => head.clone(),
            };
            (repo, head, commit, false)
        }
    };
    pack::keep(repo.path(), &commit).await?;
    let found = if from_cache {
        pack::scan_local(repo.path(), &commit).await?
    } else {
        pack::scan(repo.path(), &commit).await?
    };
    let mut s = state.borrow_mut();
    s.read_config()?;
    check_duplicate_source(&s, &config.source, None)?;
    if let Err(fault) = admit(&s, None, &found, &config.enabled_skills) {
        store_preview_cache(&data, &config.source, &commit, repo);
        return Err(fault);
    }
    config.locked_commit = Some(commit.clone());
    let mut catalog = s.accepted.clone();
    let created = match catalog.run(Kind::SkillPack, "create", &json!(config)) {
        Ok(created) => created,
        Err(fault) => {
            store_preview_cache(&data, &config.source, &commit, repo);
            return Err(fault);
        }
    };
    let id = created["id"]
        .as_str()
        .context("missing Skill Pack id")?
        .to_owned();
    repo.persist(&pack::repository(&data, &id))?;
    store_scan(&s.store.db, &id, &commit, &found)?;
    s.store
        .db
        .execute(
            "INSERT OR REPLACE INTO skill_pack_updates(pack,available) VALUES(?,?)",
            [&id, &head],
        )
        .map_err(anyhow::Error::from)?;
    s.publish_config(catalog)?;
    get(&s, &id)
}

const AUDIT_FIELDS: [&str; 6] = [
    "manual_only",
    "file_count",
    "total_bytes",
    "script_paths",
    "executable_paths",
    "external_refs",
];

async fn cached_with_metadata(
    state: &Shared,
    id: &str,
    commit: &str,
    persist: bool,
) -> Result<Option<(Vec<Found>, bool)>> {
    let (raw, repo) = {
        let s = state.borrow();
        (
            cached_scan_raw(&s.store.db, id, commit)?,
            pack::repository(&s.data, id),
        )
    };
    let Some(raw) = raw else {
        return Ok(None);
    };
    let entries: Vec<Value> = serde_json::from_str(&raw)?;
    let mut found: Vec<Found> = serde_json::from_str(&raw)?;
    let mut changed = false;
    if repo.join("HEAD").is_file() {
        for (skill, entry) in found.iter_mut().zip(&entries) {
            let needs_description = skill.description.is_none();
            let needs_audit = AUDIT_FIELDS.iter().any(|field| entry.get(*field).is_none());
            if (!needs_description && !needs_audit) || !pack::valid_commit(&skill.revision) {
                continue;
            }
            if let Ok(meta) = pack::read_skill_metadata_local(&repo, &skill.revision).await {
                if needs_description {
                    skill.description = Some(meta.description);
                }
                if entry.get("manual_only").is_none() {
                    skill.manual_only = meta.manual_only;
                }
                if entry.get("file_count").is_none() {
                    skill.file_count = meta.file_count;
                }
                if entry.get("total_bytes").is_none() {
                    skill.total_bytes = meta.total_bytes;
                }
                if entry.get("script_paths").is_none() {
                    skill.script_paths = meta.script_paths;
                }
                if entry.get("executable_paths").is_none() {
                    skill.executable_paths = meta.executable_paths;
                }
                if entry.get("external_refs").is_none() {
                    skill.external_refs = meta.external_refs;
                }
                changed = true;
            }
        }
    }
    if changed && persist {
        state.borrow().store.db.execute(
            "UPDATE skill_pack_revisions SET skills=? WHERE pack=? AND revision=?",
            rusqlite::params![serde_json::to_string(&found)?, id, commit],
        )?;
    }
    Ok(Some((found, changed)))
}

async fn found_at_readonly(
    state: &Shared,
    id: &str,
    repo: &Path,
    commit: &str,
) -> std::result::Result<Vec<Found>, Fault> {
    if let Some((found, _)) = cached_with_metadata(state, id, commit, false).await? {
        return Ok(found);
    }
    if !repo.join("HEAD").is_file() || !pack::has_commit(repo, commit).await {
        return Err(Fault::invalid(format!(
            "Commit not found in cached Skill Pack repository: {commit}"
        )));
    }
    pack::scan_local(repo, commit).await.map_err(source_error)
}

fn diff_sorted(after: &[String], before: &[String]) -> Vec<String> {
    let prior: BTreeSet<&str> = before.iter().map(String::as_str).collect();
    let mut added: Vec<String> = after
        .iter()
        .filter(|path| !prior.contains(path.as_str()))
        .cloned()
        .collect();
    added.sort();
    added.dedup();
    added
}

async fn preview_update(
    state: &Shared,
    input: PreviewPackUpdate,
) -> std::result::Result<Value, Fault> {
    let id = input.pack_id.0.clone();
    let (catalog, config, available, repo) = {
        let s = state.borrow();
        let catalog = Catalog::read(&s.config)?;
        catalog.validate()?;
        let config = catalog.skill_pack_config(&id)?;
        let available: Option<String> = s
            .store
            .db
            .query_row(
                "SELECT available FROM skill_pack_updates WHERE pack=?",
                [&id],
                |r| r.get(0),
            )
            .optional()
            .map_err(anyhow::Error::from)?;
        let repo = pack::repository(&s.data, &id);
        (catalog, config, available, repo)
    };
    let current_commit = config
        .locked_commit
        .clone()
        .ok_or_else(|| Fault::invalid("Skill Pack has no pinned commit".into()))?;
    let target_commit = match input.commit {
        Some(commit) => {
            if !pack::valid_commit(&commit) {
                return Err(Fault::invalid(format!("Invalid commit ID {commit}")));
            }
            commit
        }
        None => available
            .filter(|commit| commit != &current_commit)
            .ok_or_else(|| {
                Fault::invalid(format!("No available update commit for Skill Pack {id}"))
            })?,
    };
    let current_found = found_at_readonly(state, &id, &repo, &current_commit).await?;
    let target_found = found_at_readonly(state, &id, &repo, &target_commit).await?;
    let taken = catalog.enabled_elsewhere(Some(&id));
    let current_rows = pack::analyze(&current_found, &config.enabled_skills, |name| {
        taken.get(name).cloned()
    });
    let target_rows = pack::analyze(&target_found, &config.enabled_skills, |name| {
        taken.get(name).cloned()
    });

    let mut current_counts: HashMap<&str, usize> = HashMap::new();
    for row in &current_rows {
        *current_counts.entry(row.found.name.as_str()).or_default() += 1;
    }
    let mut target_counts: HashMap<&str, usize> = HashMap::new();
    for row in &target_rows {
        *target_counts.entry(row.found.name.as_str()).or_default() += 1;
    }
    let match_key = |row: &SkillRow| -> (String, Option<String>) {
        let unique = current_counts
            .get(row.found.name.as_str())
            .copied()
            .unwrap_or(0)
            <= 1
            && target_counts
                .get(row.found.name.as_str())
                .copied()
                .unwrap_or(0)
                <= 1;
        if unique {
            (row.found.name.clone(), None)
        } else {
            (row.found.name.clone(), Some(row.found.path.clone()))
        }
    };
    let current_map: BTreeMap<(String, Option<String>), &SkillRow> = current_rows
        .iter()
        .map(|row| (match_key(row), row))
        .collect();
    let target_keys: BTreeSet<(String, Option<String>)> =
        target_rows.iter().map(match_key).collect();

    let mut added = Vec::new();
    let mut modified = Vec::new();
    let mut removed = Vec::new();
    let mut unchanged_count: u32 = 0;
    let mut new_scripts_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut new_executables_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let has_repo = repo.join("HEAD").is_file();

    for after in &target_rows {
        let key = match_key(after);
        match current_map.get(&key) {
            None => {
                if !after.found.script_paths.is_empty() {
                    new_scripts_map
                        .entry(after.found.name.clone())
                        .or_default()
                        .extend(after.found.script_paths.iter().cloned());
                }
                if !after.found.executable_paths.is_empty() {
                    new_executables_map
                        .entry(after.found.name.clone())
                        .or_default()
                        .extend(after.found.executable_paths.iter().cloned());
                }
                added.push(after.contract());
            }
            Some(before) => {
                if before.found.revision == after.found.revision
                    && before.found.path == after.found.path
                {
                    unchanged_count = unchanged_count.saturating_add(1);
                    continue;
                }
                let added_scripts =
                    diff_sorted(&after.found.script_paths, &before.found.script_paths);
                let removed_scripts =
                    diff_sorted(&before.found.script_paths, &after.found.script_paths);
                let added_executables = diff_sorted(
                    &after.found.executable_paths,
                    &before.found.executable_paths,
                );
                let added_external_refs =
                    diff_sorted(&after.found.external_refs, &before.found.external_refs);
                let blob_pair = if has_repo
                    && pack::valid_commit(&before.found.revision)
                    && pack::valid_commit(&after.found.revision)
                {
                    match (
                        pack::skill_blob_index_local(&repo, &before.found.revision).await,
                        pack::skill_blob_index_local(&repo, &after.found.revision).await,
                    ) {
                        (Ok(before_blobs), Ok(after_blobs)) => Some((before_blobs, after_blobs)),
                        _ => None,
                    }
                } else {
                    None
                };
                let before_script_set: BTreeSet<&str> = before
                    .found
                    .script_paths
                    .iter()
                    .map(String::as_str)
                    .collect();
                let before_exec_set: BTreeSet<&str> = before
                    .found
                    .executable_paths
                    .iter()
                    .map(String::as_str)
                    .collect();
                let mut modified_scripts = Vec::new();
                for path in &after.found.script_paths {
                    let is_existing = before_script_set.contains(path.as_str());
                    let blob_changed = blob_pair
                        .as_ref()
                        .is_some_and(|(b, a)| b.get(path) != a.get(path));
                    if is_existing && blob_changed {
                        modified_scripts.push(path.clone());
                    }
                    if !is_existing || blob_changed {
                        new_scripts_map
                            .entry(after.found.name.clone())
                            .or_default()
                            .insert(path.clone());
                    }
                }
                modified_scripts.sort();
                modified_scripts.dedup();
                for path in &after.found.executable_paths {
                    let changed = !before_exec_set.contains(path.as_str())
                        || blob_pair
                            .as_ref()
                            .is_some_and(|(b, a)| b.get(path) != a.get(path));
                    if changed {
                        new_executables_map
                            .entry(after.found.name.clone())
                            .or_default()
                            .insert(path.clone());
                    }
                }
                modified.push(SkillPackModifiedSkill {
                    skill: after.contract(),
                    previous_description: before.found.description.clone().unwrap_or_default(),
                    added_scripts,
                    removed_scripts,
                    modified_scripts,
                    added_executables,
                    added_external_refs,
                });
            }
        }
    }

    for before in &current_rows {
        if !target_keys.contains(&match_key(before)) {
            removed.push(before.contract());
        }
    }

    added.sort_by(|a, b| {
        (a.path.as_str(), a.name.as_str()).cmp(&(b.path.as_str(), b.name.as_str()))
    });
    modified.sort_by(|a, b| {
        (a.skill.path.as_str(), a.skill.name.as_str())
            .cmp(&(b.skill.path.as_str(), b.skill.name.as_str()))
    });
    removed.sort_by(|a, b| {
        (a.path.as_str(), a.name.as_str()).cmp(&(b.path.as_str(), b.name.as_str()))
    });

    let target_names: BTreeSet<&str> = target_rows
        .iter()
        .map(|row| row.found.name.as_str())
        .collect();
    let removed_names: BTreeSet<String> = removed
        .iter()
        .filter(|skill| !target_names.contains(skill.name.as_str()))
        .map(|skill| skill.name.clone())
        .collect();
    let impacted_profiles = catalog.impacted_profiles_for_removed(&id, &removed_names);
    let impacted_teams = catalog.impacted_teams_for_removed(&id, &removed_names);

    let current_conflicts: BTreeSet<(&str, &str, &str)> = current_rows
        .iter()
        .filter_map(|row| {
            row.conflict
                .as_deref()
                .map(|c| (row.found.name.as_str(), row.found.path.as_str(), c))
        })
        .collect();
    let mut conflicts: Vec<SkillPackUpdateConflict> = target_rows
        .iter()
        .filter_map(|row| {
            let conflict = row.conflict.as_deref()?;
            if current_conflicts.contains(&(
                row.found.name.as_str(),
                row.found.path.as_str(),
                conflict,
            )) {
                return None;
            }
            Some(SkillPackUpdateConflict {
                skill: row.found.name.clone(),
                path: row.found.path.clone(),
                conflict: conflict.to_owned(),
            })
        })
        .collect();
    conflicts.sort_by(|a, b| {
        (a.skill.as_str(), a.path.as_str(), a.conflict.as_str()).cmp(&(
            b.skill.as_str(),
            b.path.as_str(),
            b.conflict.as_str(),
        ))
    });

    let new_scripts = new_scripts_map
        .into_iter()
        .map(|(skill, paths)| SkillPackScriptSummary {
            skill,
            paths: paths.into_iter().collect(),
        })
        .collect();
    let new_executables = new_executables_map
        .into_iter()
        .map(|(skill, paths)| SkillPackScriptSummary {
            skill,
            paths: paths.into_iter().collect(),
        })
        .collect();

    Ok(json!(SkillPackUpdatePreview {
        pack_id: input.pack_id,
        current_commit,
        target_commit,
        added,
        modified,
        removed,
        unchanged_count,
        new_scripts,
        new_executables,
        impacted_profiles,
        impacted_teams,
        conflicts,
    }))
}

async fn found_at(
    state: &Shared,
    id: &str,
    source: &SkillSource,
    commit: &str,
) -> Result<Vec<Found>> {
    let repo = pack::repository(&state.borrow().data, id);
    if let Some((found, _)) = cached_with_metadata(state, id, commit, true).await? {
        return Ok(found);
    }
    if !repo.join("HEAD").exists() {
        pack::fetch(&repo, source).await?;
    }
    pack::ensure_commit(&repo, source, commit).await?;
    let found = pack::scan(&repo, commit).await?;
    store_scan(&state.borrow().store.db, id, commit, &found)?;
    Ok(found)
}

async fn update(
    state: &Shared,
    input: Update<SkillPackId, SkillPackConfig>,
) -> std::result::Result<Value, Fault> {
    let id = input.id.0.clone();
    let current = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        let current = s.accepted.skill_pack_config(&id)?;
        if current.source != input.config.source {
            check_duplicate_source(&s, &input.config.source, Some(&id))?;
        }
        current
    };
    if current.source != input.config.source || current.locked_commit != input.config.locked_commit
    {
        return Err(Fault::invalid(
            "Source and pinned commit are read-only. Update with skillPack.pin.".into(),
        ));
    }
    let commit = current
        .locked_commit
        .clone()
        .context("Skill Pack has no pinned commit")?;
    let found = found_at(state, &id, &current.source, &commit)
        .await
        .map_err(source_error)?;
    let mut s = state.borrow_mut();
    s.read_config()?;
    admit(&s, Some(&id), &found, &input.config.enabled_skills)?;
    let mut catalog = s.accepted.clone();
    catalog.run(
        Kind::SkillPack,
        "update",
        &json!({"id": id, "config": input.config}),
    )?;
    s.publish_config(catalog)?;
    get(&s, &id)
}

async fn pin(state: &Shared, input: PinPack) -> std::result::Result<Value, Fault> {
    let id = input.pack_id.0.clone();
    if !pack::valid_commit(&input.commit) {
        return Err(Fault::invalid(format!(
            "Invalid commit ID {}",
            input.commit
        )));
    }
    let source = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        s.accepted.skill_pack_config(&id)?.source
    };
    let found = found_at(state, &id, &source, &input.commit)
        .await
        .map_err(source_error)?;
    let repo = pack::repository(&state.borrow().data, &id);
    pack::keep(&repo, &input.commit).await?;
    let mut s = state.borrow_mut();
    s.read_config()?;
    let mut config = s.accepted.skill_pack_config(&id)?;
    config
        .enabled_skills
        .retain(|name| found.iter().any(|f| &f.name == name));
    admit(&s, Some(&id), &found, &config.enabled_skills)?;
    config.locked_commit = Some(input.commit);
    let mut catalog = s.accepted.clone();
    catalog.run(
        Kind::SkillPack,
        "update",
        &json!({"id": id, "config": config}),
    )?;
    s.publish_config(catalog)?;
    get(&s, &id)
}

fn delete(state: &Shared, input: ById<SkillPackId>) -> std::result::Result<Value, Fault> {
    let id = input.id.0;
    let mut s = state.borrow_mut();
    s.read_config()?;
    let mut catalog = s.accepted.clone();
    catalog.run(Kind::SkillPack, "delete", &json!({"id": id}))?;
    for table in ["skill_pack_revisions", "skill_pack_updates"] {
        s.store
            .db
            .execute(&format!("DELETE FROM {table} WHERE pack=?"), [&id])
            .map_err(anyhow::Error::from)?;
    }
    s.publish_config(catalog)?;
    let repo = pack::repository(&s.data, &id);
    if repo.exists() {
        fs::remove_dir_all(repo).map_err(anyhow::Error::from)?;
    }
    Ok(Value::Null)
}

fn start_import(state: &Shared, input: StartSkillPackImport) -> std::result::Result<Value, Fault> {
    let source = trim_source(input.source);
    pack::validate_source(&source).map_err(Fault::invalid)?;
    let (record, data) = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        check_duplicate_source(&s, &source, None)?;
        let name = input
            .name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| pack::infer_pack_name(&source));
        let id = format!("skill-import:{}", trp::channels::random_id()?);
        let started_at = crate::board::timestamp(&s.store.db)?;
        let record = SkillPackImport {
            id,
            name,
            source: source.clone(),
            stage: SkillPackImportStage::Fetching,
            error: None,
            started_at,
        };
        s.skill_imports.insert(record.clone());
        broadcast_imports(&mut s)?;
        (record, s.data.clone())
    };
    let task_state = Rc::clone(state);
    let job_id = record.id.clone();
    let job_name = record.name.clone();
    let job_source = record.source.clone();
    let handle = task::spawn_local(async move {
        let outcome: Result<()> = async {
            let repo = Scratch::new(&data, "import")?;
            let head = pack::fetch(repo.path(), &job_source).await?;
            {
                let mut s = task_state.borrow_mut();
                if !s
                    .skill_imports
                    .set_stage(&job_id, SkillPackImportStage::Scanning, None)
                {
                    return Ok(());
                }
                broadcast_imports(&mut s)?;
            }
            pack::keep(repo.path(), &head).await?;
            let found = pack::scan(repo.path(), &head).await?;
            let mut s = task_state.borrow_mut();
            if !s.skill_imports.contains(&job_id) {
                return Ok(());
            }
            s.read_config()
                .map_err(|fault| anyhow::anyhow!(fault.message))?;
            if let Some(existing_id) = find_duplicate_pack_id(&s, &job_source, None) {
                anyhow::bail!(
                    "A Skill Pack with this source already exists ({})",
                    existing_id.0
                );
            }
            let config = SkillPackConfig {
                name: job_name,
                source: job_source,
                locked_commit: Some(head.clone()),
                enabled_skills: Vec::new(),
            };
            let mut catalog = s.accepted.clone();
            let created = catalog
                .run(Kind::SkillPack, "create", &json!(config))
                .map_err(|fault| anyhow::anyhow!(fault.message))?;
            let pack_id = created["id"]
                .as_str()
                .context("missing Skill Pack id")?
                .to_owned();
            repo.persist(&pack::repository(&data, &pack_id))?;
            store_scan(&s.store.db, &pack_id, &head, &found)?;
            s.store.db.execute(
                "INSERT OR REPLACE INTO skill_pack_updates(pack,available) VALUES(?,?)",
                [&pack_id, &head],
            )?;
            s.publish_config(catalog)
                .map_err(|fault| anyhow::anyhow!(fault.message))?;
            let _ = s.skill_imports.remove(&job_id);
            broadcast_imports(&mut s)?;
            Ok(())
        }
        .await;
        if let Err(err) = outcome {
            let mut s = task_state.borrow_mut();
            if s.skill_imports.set_stage(
                &job_id,
                SkillPackImportStage::Failed,
                Some(format!("{err:#}")),
            ) {
                let _ = broadcast_imports(&mut s);
            }
        }
    });
    state
        .borrow_mut()
        .skill_imports
        .attach_handle(&record.id, handle);
    Ok(json!(record))
}

fn cancel_import(
    state: &Shared,
    input: CancelSkillPackImport,
) -> std::result::Result<Value, Fault> {
    let mut s = state.borrow_mut();
    if let Some(job) = s.skill_imports.remove(&input.id) {
        if let Some(handle) = job.handle {
            handle.abort();
        }
        broadcast_imports(&mut s)?;
    }
    Ok(Value::Null)
}

async fn refresh_single_pack(
    state: &Shared,
    id: &str,
    config: &SkillPackConfig,
) -> Result<Option<String>> {
    let lock = state.borrow().skill_sync.pack_operations.for_key(id);
    let _guard = lock.lock().await;
    let still_exists = {
        let mut s = state.borrow_mut();
        let _ = s.read_config();
        s.accepted.skill_pack_config(id).is_ok()
    };
    if !still_exists {
        return Ok(None);
    }
    let repo = pack::repository(&state.borrow().data, id);
    let head = pack::fetch(&repo, &config.source).await?;
    let still_exists = {
        let mut s = state.borrow_mut();
        let _ = s.read_config();
        s.accepted.skill_pack_config(id).is_ok()
    };
    if !still_exists {
        if repo.exists() {
            let _ = fs::remove_dir_all(&repo);
        }
        return Ok(None);
    }
    for commit in [Some(head.clone()), config.locked_commit.clone()]
        .into_iter()
        .flatten()
    {
        if cached_with_metadata(state, id, &commit, true)
            .await?
            .is_none()
            && pack::has_commit(&repo, &commit).await
        {
            let found = pack::scan(&repo, &commit).await?;
            store_scan(&state.borrow().store.db, id, &commit, &found)?;
        }
    }
    let still_exists = {
        let mut s = state.borrow_mut();
        let _ = s.read_config();
        s.accepted.skill_pack_config(id).is_ok()
    };
    if !still_exists {
        if repo.exists() {
            let _ = fs::remove_dir_all(&repo);
        }
        return Ok(None);
    }
    state.borrow().store.db.execute(
        "INSERT OR REPLACE INTO skill_pack_updates(pack,available) VALUES(?,?)",
        [id, &head],
    )?;
    Ok(Some(head))
}

async fn check_pack_updates(
    state: &Shared,
    input: CheckPackUpdates,
) -> std::result::Result<Value, Fault> {
    let id = input.pack_id.0;
    let config = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        s.accepted.skill_pack_config(&id)?
    };
    refresh_single_pack(state, &id, &config)
        .await
        .map_err(source_error)?;
    let mut s = state.borrow_mut();
    s.read_config()?;
    get(&s, &id)
}

pub(super) async fn start(state: Shared) -> Result<()> {
    cleanup_orphaned_scratch(&state.borrow().data);
    {
        let mut s = state.borrow_mut();
        let last_event: Option<String> = s
            .store
            .db
            .query_row(
                "SELECT event FROM events WHERE json_extract(event, '$.kind') = 'skillPackImportsChanged' ORDER BY sequence DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let needs_clear = last_event
            .and_then(|raw| serde_json::from_str::<Event>(&raw).ok())
            .is_some_and(|event| {
                matches!(event, Event::SkillPackImportsChanged { imports } if !imports.is_empty())
            });
        if needs_clear {
            broadcast_imports(&mut s)?;
        }
    }
    let locked = {
        let s = state.borrow();
        s.accepted
            .skill_pack_ids()
            .into_iter()
            .filter_map(|id| {
                let config = s.accepted.skill_pack_config(&id).ok()?;
                Some((id, config.locked_commit?))
            })
            .collect::<Vec<_>>()
    };
    let mut changed = false;
    for (id, commit) in locked {
        match cached_with_metadata(&state, &id, &commit, true).await {
            Ok(Some((_, true))) => changed = true,
            Err(error) => eprintln!("Cannot read local Skill Pack metadata {id}: {error:#}"),
            _ => {}
        }
    }
    if changed {
        let mut s = state.borrow_mut();
        let catalog = s.accepted.clone();
        s.publish_config(catalog)
            .map_err(|e| anyhow::anyhow!(e.message))?;
    }
    let period = std::env::var("TROUPE_SKILL_PACK_CHECK_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    task::spawn_local(async move {
        let mut tick = time::interval(Duration::from_secs(period));
        loop {
            tick.tick().await;
            if let Err(error) = check_updates(&state).await {
                eprintln!("Checking for Skill Pack updates: {error:#}");
            }
        }
    });
    Ok(())
}

async fn check_updates(state: &Shared) -> Result<()> {
    let packs = {
        let s = state.borrow();
        s.accepted
            .skill_pack_ids()
            .into_iter()
            .filter_map(|id| Some((s.accepted.skill_pack_config(&id).ok()?, id)))
            .collect::<Vec<_>>()
    };
    for (config, id) in packs {
        if let Err(error) = refresh_single_pack(state, &id, &config).await {
            eprintln!("Cannot fetch Skill Pack {id}: {error:#}");
        }
    }
    let mut s = state.borrow_mut();
    let catalog = s.accepted.clone();
    s.publish_config(catalog)
        .map_err(|e| anyhow::anyhow!(e.message))
}

pub(super) fn required_on(
    state: &State,
    id: &str,
    machine: Option<&Machine>,
) -> Result<Vec<Desired>> {
    let core = machine.and_then(|m| m.hc_machine_id.as_deref());
    let profile = machine.and_then(|m| m.config.profile_id.as_ref());
    let preset = state
        .accepted
        .machine_skills(profile.map(|id| id.0.as_str()));
    let installed = installs(&state.store.db, id)?;
    let mut active: BTreeMap<String, Desired> = BTreeMap::new();
    let mut stmt = state.store.db.prepare(
        "SELECT DISTINCT s.skills FROM runtime_entities AS p
         JOIN worktree_skills AS s ON s.worktree=json_extract(p.value,'$.worktreeId')
            AND s.role=json_extract(p.value,'$.role.roleId')
         JOIN pane_launches AS l ON l.pane=p.id
         WHERE p.kind='pane' AND json_extract(p.value,'$.machineId') IN (?1,'machine:'||?2)
           AND json_extract(p.value,'$.state.kind') <> 'closed'
         ORDER BY s.skills",
    )?;
    for row in stmt.query_map(rusqlite::params![id, core], |row| row.get::<_, String>(0))? {
        let role: RoleSkills = serde_json::from_str(&row?)?;
        for skill in role.chosen.into_iter().flatten() {
            if !active.contains_key(&skill.name)
                || installed
                    .get(&skill.name)
                    .is_some_and(|(rev, _)| rev == &skill.revision)
            {
                active.insert(skill.name.clone(), skill);
            }
        }
    }
    for skill in preset {
        active.entry(skill.name.clone()).or_insert(skill);
    }
    Ok(active.into_values().collect())
}

fn owed(state: &State, machine: &Machine) -> Result<bool> {
    owed_for(
        state,
        &machine.id.0,
        &required_on(state, &machine.id.0, Some(machine))?,
    )
}

fn owed_for(state: &State, key: &str, desired: &[Desired]) -> Result<bool> {
    let installed = installs(&state.store.db, key)?;
    Ok(installed.len() != desired.len()
        || desired.iter().any(|d| {
            installed
                .get(&d.name)
                .is_none_or(|(revision, _)| *revision != d.revision)
        }))
}

fn reachable(machine: &Machine) -> bool {
    matches!(machine.connection, Connection::Online) && machine.hc_machine_id.is_some()
}

pub(super) fn offline_removal() -> MachineDeleteResult {
    MachineDeleteResult {
        warning: Some("Machine offline. Skill copies remain.".into()),
        paths: [
            "~/.local/share/troupe/skills",
            "~/.local/share/troupe/skill-revisions",
            "~/.local/share/troupe/uploads",
            "~/.agents/skills/troupe-*",
            "~/.claude/skills/* (Troupe symlinks)",
            "~/.agents/skills/* (Troupe symlinks)",
            "${CODEX_HOME:-~/.codex}/skills/* (Troupe symlinks)",
            "~/.gemini/config/skills/* (Troupe symlinks)",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
    }
}

pub(super) fn schedule(state: &Shared, machine: &Machine) {
    if !reachable(machine) {
        return;
    }
    let id = machine.id.0.clone();
    {
        let s = state.borrow();
        if s.skill_sync.busy.contains(&id)
            || s.skill_sync
                .failed
                .get(&id)
                .is_some_and(|t| t.elapsed() < RETRY)
        {
            return;
        }
        let stale = s
            .skill_sync
            .synced
            .get(&id)
            .is_none_or(|t| t.elapsed() >= REFRESH);
        match owed(&s, machine) {
            Ok(true) => {}
            Ok(false) if stale && machine.config.profile_id.is_some() => {}
            Ok(false) => return,
            Err(error) => {
                eprintln!("Skill sync status {id}: {error:#}");
                return;
            }
        }
    }
    let core = machine.hc_machine_id.clone().expect("reachable Machine");
    state.borrow_mut().skill_sync.busy.insert(id.clone());
    let state = state.clone();
    task::spawn_local(async move {
        let lock = state.borrow().skill_sync.operations.for_key(&core);
        if let Ok(_guard) = lock.try_lock() {
            let current = state.borrow().store.hc_machine(&id);
            match current {
                Ok(Some(machine))
                    if reachable(&machine) && machine.hc_machine_id.as_ref() == Some(&core) =>
                {
                    let result = sync(&state, &machine).await;
                    record(&mut state.borrow_mut(), &id, result);
                }
                Err(error) => record(&mut state.borrow_mut(), &id, Err(error)),
                _ => {}
            }
        }
        state.borrow_mut().skill_sync.busy.remove(&id);
    });
}

pub(super) fn record(state: &mut State, id: &str, result: Result<()>) {
    match result {
        Ok(()) => {
            state.skill_sync.failed.remove(id);
            state
                .skill_sync
                .synced
                .insert(id.to_owned(), time::Instant::now());
        }
        Err(error) => {
            eprintln!("Syncing Skills to {id}: {error:#}");
            state
                .skill_sync
                .failed
                .insert(id.to_owned(), time::Instant::now());
        }
    }
}

pub(super) async fn remote(
    peer: &mut Peer,
    on: Option<&str>,
    argv: Vec<String>,
    timeout: u64,
) -> Result<String> {
    super::sessions::exec_output(
        peer.call(
            "machine.exec",
            json!({"on": on, "argv": argv, "timeout": timeout}),
        )
        .await?,
    )
}

pub(super) async fn connect(machine: &Machine) -> Result<(Peer, Option<String>)> {
    let core = machine
        .hc_machine_id
        .clone()
        .context("Machine has no hc identity")?;
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    peer.set_io_timeout(Duration::from_secs(SYNC_LIMIT + 30));
    let on = super::sessions::route(&mut peer, &core).await?;
    Ok((peer, on))
}

pub(super) fn script(body: &str, args: impl IntoIterator<Item = String>) -> Vec<String> {
    ["sh", "-c", body, "trp"]
        .map(String::from)
        .into_iter()
        .chain(args)
        .collect()
}

async fn sync(state: &Shared, machine: &Machine) -> Result<()> {
    let desired = {
        let mut s = state.borrow_mut();
        s.read_config().map_err(|e| anyhow::anyhow!(e.message))?;
        required_on(&s, &machine.id.0, Some(machine))?
    };
    let (mut peer, on) = connect(machine).await?;
    push(state, &machine.id.0, &mut peer, on.as_deref(), &desired).await
}

pub(super) enum Launch<'a> {
    Manager {
        dir: &'a Path,
        cli: &'a Cli,
        fresh: bool,
    },
    Snapshot {
        dir: &'a Path,
        selected: Option<&'a [Desired]>,
        repair: bool,
    },
}

pub(super) fn registered(state: &State, core: &str) -> Result<Option<Machine>> {
    Ok(state
        .store
        .hc_machines()?
        .into_iter()
        .find(|m| m.hc_machine_id.as_deref() == Some(core)))
}

fn launch_skills(
    state: &State,
    key: &str,
    machine: Option<&Machine>,
    local: bool,
    selected: Option<&[Desired]>,
) -> Result<Vec<Desired>> {
    if local {
        return Ok(state.accepted.all_skills());
    }
    let mut needed = required_on(state, key, machine)?;
    for skill in selected.into_iter().flatten() {
        if let Some(active) = needed.iter().find(|item| item.name == skill.name) {
            ensure!(
                active.revision == skill.revision,
                "Skill {} is in use at revision {} on this Machine; requested revision {}",
                skill.name,
                active.revision,
                skill.revision
            );
        } else {
            needed.push(skill.clone());
        }
    }
    Ok(needed)
}

pub(super) async fn sync_launch(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
    requested: &MachineId,
    launch: Launch<'_>,
) -> Result<bool> {
    let machine = registered(&state.borrow(), core)?;
    let local = on.is_none() && machine.is_none();
    let can_sync = machine.is_some() || local;
    ensure!(
        machine.as_ref().is_some_and(|m| &m.id == requested)
            || requested.0.strip_prefix("machine:") == Some(core),
        "Machine registration changed before Skill synchronization"
    );
    let key = machine.as_ref().map_or(&requested.0, |m| &m.id.0);
    if local {
        state.borrow_mut().skill_sync.local = Some(core.to_owned());
    }
    let selected = match launch {
        Launch::Manager { dir, cli, fresh } => {
            let empty = {
                let s = state.borrow();
                launch_skills(&s, key, machine.as_ref(), local, None)?.is_empty()
                    && installs(&s.store.db, key)?.is_empty()
            };
            if empty {
                if !fresh && can_sync {
                    mount(peer, on, dir, cli, None, Some(&[])).await?;
                }
                return Ok(false);
            }
            None
        }
        Launch::Snapshot { selected, .. } => {
            ensure!(
                !local,
                "Machine registration changed during Skill synchronization"
            );
            selected
        }
    };
    ensure!(
        can_sync,
        "Machine registration changed before Skill synchronization"
    );
    let lock = state.borrow().skill_sync.operations.for_key(core);
    let _guard = lock.lock().await;
    let (desired, owed) = {
        let s = state.borrow();
        let current = registered(&s, core)?;
        ensure!(
            current.as_ref().map(|m| &m.id) == machine.as_ref().map(|m| &m.id),
            "Machine registration changed during Skill synchronization"
        );
        if local {
            crate::db::forget_other_local(&s.store.db, key)?;
        }
        let desired = launch_skills(&s, key, current.as_ref(), local, selected)?;
        let owed = owed_for(&s, key, &desired)?;
        (desired, owed)
    };
    let repair = matches!(launch, Launch::Snapshot { repair: true, .. });
    if owed || repair {
        push(state, key, peer, on, &desired).await?;
        record(&mut state.borrow_mut(), key, Ok(()));
    }
    for attempt in 0..=1 {
        let missing = match launch {
            Launch::Manager { dir, cli, fresh } => {
                if fresh && desired.is_empty() {
                    return Ok(false);
                }
                mount(peer, on, dir, cli, None, Some(&desired)).await?
            }
            Launch::Snapshot {
                dir,
                selected,
                repair,
            } => {
                let mut args = vec![
                    dir.display().to_string(),
                    if repair { "repair" } else { "new" }.into(),
                ];
                args.extend(selected.unwrap_or(&desired).iter().map(|d| d.name.clone()));
                freeze_directory(peer, on, args).await?
            }
        };
        if missing.is_empty() {
            return Ok(match launch {
                Launch::Manager { .. } => !desired.is_empty(),
                Launch::Snapshot { .. } => true,
            });
        }
        ensure!(
            !repair && attempt == 0,
            "Missing Skills: {}",
            missing.join(", ")
        );
        push(state, key, peer, on, &desired).await?;
        record(&mut state.borrow_mut(), key, Ok(()));
    }
    Ok(false)
}

pub(super) async fn sync_local(state: &Shared) -> Result<()> {
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    peer.set_io_timeout(Duration::from_secs(SYNC_LIMIT + 30));
    let core = peer.local_core_id().await?.to_owned();
    let key = format!("machine:{core}");
    let lock = state.borrow().skill_sync.operations.for_key(&core);
    let _guard = lock.lock().await;
    let desired = {
        let mut s = state.borrow_mut();
        s.skill_sync.local = Some(core.clone());
        if registered(&s, &core)?.is_some() {
            return Ok(());
        }
        crate::db::forget_other_local(&s.store.db, &key)?;
        s.read_config().map_err(|e| anyhow::anyhow!(e.message))?;
        let desired = s.accepted.all_skills();
        if !owed_for(&s, &key, &desired)? {
            return Ok(());
        }
        desired
    };
    let result = push(state, &key, &mut peer, None, &desired).await;
    let failure = result.as_ref().err().map(|e| format!("{e:#}"));
    record(&mut state.borrow_mut(), &key, result);
    match failure {
        Some(message) => anyhow::bail!("Skill sync failed: {message}"),
        None => Ok(()),
    }
}

pub(super) fn remembered_local(state: &State) -> Result<Option<String>> {
    if let Some(core) = &state.skill_sync.local {
        return Ok(Some(core.clone()));
    }
    Ok(crate::db::control_plane_machine(&state.store.db, None)?
        .and_then(|key| key.strip_prefix("machine:").map(String::from)))
}

pub(super) async fn refresh_local(state: &Shared) {
    if let Err(error) = sync_local(state).await {
        eprintln!("{error:#}");
    }
}

pub(super) fn schedule_local(state: &Shared) {
    let key = {
        let s = state.borrow();
        let Ok(Some(core)) = remembered_local(&s) else {
            return;
        };
        let key = format!("machine:{core}");
        let desired = s.accepted.all_skills();
        if s.skill_sync.busy.contains(&key)
            || s.store.hc_machines().is_ok_and(|machines| {
                machines
                    .iter()
                    .any(|m| m.hc_machine_id.as_deref() == Some(core.as_str()))
            })
            || s.skill_sync
                .failed
                .get(&key)
                .is_some_and(|t| t.elapsed() < RETRY)
            || !owed_for(&s, &key, &desired).unwrap_or(false)
        {
            return;
        }
        key
    };
    state.borrow_mut().skill_sync.busy.insert(key.clone());
    let state = state.clone();
    task::spawn_local(async move {
        refresh_local(&state).await;
        state.borrow_mut().skill_sync.busy.remove(&key);
    });
}

pub(super) async fn push(
    state: &Shared,
    key: &str,
    peer: &mut Peer,
    on: Option<&str>,
    desired: &[Desired],
) -> Result<()> {
    let data = state.borrow().data.clone();
    let probe = remote(
        peer,
        on,
        script(
            include_str!("skills_probe.sh"),
            desired.iter().map(|d| d.name.clone()),
        ),
        60,
    )
    .await?;
    let mut lines = probe.lines();
    let base = lines.next().context("missing Troupe directory")?.to_owned();
    ensure!(
        base.starts_with('/'),
        "Troupe directory must be absolute: {base}"
    );
    let present: BTreeMap<&str, &str> = lines.filter_map(|l| l.split_once('\t')).collect();
    let send: Vec<&Desired> = desired
        .iter()
        .filter(|d| present.get(d.name.as_str()) != Some(&d.revision.as_str()))
        .collect();
    let upload = format!("{base}/uploads/skills");
    let mut parts = 0;
    if !send.is_empty() {
        let stage = tempfile::tempdir_in(&data)?;
        for skill in &send {
            pack::export(
                &pack::repository(&data, &skill.pack),
                &skill.revision,
                &skill.name,
                stage.path(),
            )
            .await?;
        }
        let names: Vec<String> = send.iter().map(|d| d.name.clone()).collect();
        let bytes = pack::bundle(stage.path(), &names).await?;
        for chunk in bytes.chunks(SEGMENT) {
            peer.call(
                "file.write",
                json!({"on": on, "path": format!("{upload}.{parts}"), "data": STANDARD.encode(chunk)}),
            )
            .await?;
            parts += 1;
        }
    }
    let mut args = vec![base, upload, parts.to_string()];
    for skill in desired {
        let sent = send.iter().any(|d| d.name == skill.name);
        args.extend([
            skill.name.clone(),
            skill.revision.clone(),
            u8::from(sent).to_string(),
        ]);
    }
    let applied = remote(
        peer,
        on,
        script(include_str!("skills_apply.sh"), args),
        SYNC_LIMIT,
    )
    .await?;
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    tx.execute("DELETE FROM skill_installs WHERE machine=?", [key])?;
    let mut synced_states: HashMap<String, [u8; 3]> = HashMap::new();
    for line in applied.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        ensure!(fields.len() == 5, "Invalid sync result {line}");
        let parse_state = |raw: &str| -> Result<u8> {
            match raw {
                "0" => Ok(0),
                "1" => Ok(1),
                "2" => Ok(2),
                _ => anyhow::bail!("Invalid sync CLI state {raw} in {line}"),
            }
        };
        let states = [
            parse_state(fields[2])?,
            parse_state(fields[3])?,
            parse_state(fields[4])?,
        ];
        tx.execute(
            "INSERT INTO skill_installs(machine,skill,revision,claude,codex,agy) VALUES(?,?,?,?,?,?)",
            rusqlite::params![key, fields[0], fields[1], states[0], states[1], states[2]],
        )?;
        synced_states.insert(fields[0].to_owned(), states);
    }
    let overrides: Vec<(String, String)> = {
        let mut stmt =
            tx.prepare("SELECT skill,mode FROM skill_conflict_overrides WHERE machine=?")?;
        stmt.query_map([key], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (skill, mode) in overrides {
        let remove = match synced_states.get(&skill) {
            None => true,
            Some(states) if mode == "keep_local" => !states.contains(&1),
            Some(states) if mode == "sync_global" => !states.contains(&2),
            Some(_) => false,
        };
        if remove {
            tx.execute(
                "DELETE FROM skill_conflict_overrides WHERE machine=? AND skill=?",
                [key, &skill],
            )?;
        }
    }
    tx.commit()?;
    let catalog = s.accepted.clone();
    s.publish_config(catalog)
        .map_err(|e| anyhow::anyhow!(e.message))
}

pub(super) struct SyncLock<'a> {
    core: &'a str,
    _guard: tokio::sync::MutexGuard<'a, ()>,
}

impl<'a> SyncLock<'a> {
    pub(super) async fn lock(core: &'a str, mutex: &'a tokio::sync::Mutex<()>) -> Self {
        Self {
            core,
            _guard: mutex.lock().await,
        }
    }

    fn matches(&self, core: &str) -> bool {
        self.core == core
    }
}

pub(super) async fn sync_now(
    state: &Shared,
    machine: &Machine,
    held_lock: Option<&SyncLock<'_>>,
) -> Result<()> {
    if !reachable(machine) {
        return Ok(());
    }
    let core = machine
        .hc_machine_id
        .as_deref()
        .context("Machine has no hc identity")?;
    let local_lock = if held_lock.is_some_and(|lock| lock.matches(core)) {
        None
    } else {
        Some(state.borrow().skill_sync.operations.for_key(core))
    };
    let _guard = match &local_lock {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };
    let refreshed = if local_lock.is_some() {
        let s = state.borrow();
        let Some(current) = s
            .store
            .machines()?
            .into_iter()
            .find(|item| item.id == machine.id)
            .filter(|m| reachable(m) && m.hc_machine_id.as_deref() == Some(core))
        else {
            return Ok(());
        };
        Some(current)
    } else {
        None
    };
    let target = refreshed.as_ref().unwrap_or(machine);
    let result = sync(state, target).await;
    let failure = result.as_ref().err().map(|e| format!("{e:#}"));
    record(&mut state.borrow_mut(), &machine.id.0, result);
    match failure {
        Some(message) => anyhow::bail!("Skill sync failed: {message}"),
        None => Ok(()),
    }
}

fn scope(args: &mut Vec<String>, chosen: Option<&[Desired]>) {
    match chosen {
        None => args.push("all".into()),
        Some(skills) => {
            args.push("chosen".into());
            args.extend(skills.iter().map(|d| d.name.clone()));
        }
    }
}

pub(super) async fn mount(
    peer: &mut Peer,
    on: Option<&str>,
    dir: &Path,
    cli: &Cli,
    source: Option<&Path>,
    chosen: Option<&[Desired]>,
) -> Result<Vec<String>> {
    let cli = match cli {
        Cli::Claude => "claude",
        Cli::Codex => "codex",
        Cli::Agy => "agy",
    };
    let mut args = vec![
        dir.display().to_string(),
        cli.into(),
        source.map(|p| p.display().to_string()).unwrap_or_default(),
    ];
    scope(&mut args, chosen);
    let missing = remote(
        peer,
        on,
        script(include_str!("skills_mount.sh"), args),
        SYNC_LIMIT,
    )
    .await?;
    Ok(missing.lines().map(String::from).collect())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MountedSkill {
    pub name: String,
    pub description: String,
    pub manual_only: bool,
    pub path: PathBuf,
}

fn parse_mounted(skills_dir: &Path, output: &str) -> Result<Vec<MountedSkill>> {
    let mut mounted = Vec::new();
    for line in output.lines() {
        if line.is_empty() {
            continue;
        }
        let (dir_name, encoded) = line
            .split_once('\t')
            .context("Invalid mounted Skill entry")?;
        let bytes = STANDARD.decode(encoded)?;
        let header = pack::skill_header(&String::from_utf8_lossy(&bytes));
        let name = header
            .as_ref()
            .filter(|h| pack::valid_name(&h.name))
            .map(|h| h.name.clone())
            .unwrap_or_else(|| dir_name.to_owned());
        let description = header
            .as_ref()
            .map(|h| {
                h.description
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let manual_only = header.as_ref().is_some_and(|h| h.disable_model_invocation);
        mounted.push(MountedSkill {
            name,
            description,
            manual_only,
            path: skills_dir.join(dir_name).join("SKILL.md"),
        });
    }
    Ok(mounted)
}

async fn run_mounted_query(
    peer: &mut Peer,
    on: Option<&str>,
    skills_dir: &Path,
    names: &[String],
) -> Result<Option<Vec<MountedSkill>>> {
    let mut args = vec![skills_dir.display().to_string()];
    args.extend(names.iter().cloned());
    let result = peer
        .call(
            "machine.exec",
            json!({
                "on": on,
                "argv": script(include_str!("skills_mounted.sh"), args),
                "timeout": 60,
            }),
        )
        .await?;
    if result["code"] == 0 && result["truncated"] == true {
        return Ok(None);
    }
    let stdout = super::sessions::exec_output(result)?;
    Ok(Some(parse_mounted(skills_dir, &stdout)?))
}

pub(super) async fn read_mounted(
    peer: &mut Peer,
    on: Option<&str>,
    mount_dir: &Path,
) -> Result<Vec<MountedSkill>> {
    let skills_dir = mount_dir.join(".agents/skills");
    if let Some(mounted) = run_mounted_query(peer, on, &skills_dir, &[]).await? {
        return Ok(mounted);
    }
    let listing = remote(
        peer,
        on,
        script(
            r#"dir=$1; [ -d "$dir" ] || exit 0; for item in "$dir"/*; do if [ -f "$item/SKILL.md" ]; then printf '%s\n' "${item##*/}"; fi; done"#,
            [skills_dir.display().to_string()],
        ),
        60,
    )
    .await?;
    let names: Vec<String> = listing
        .lines()
        .filter(|line| !line.is_empty())
        .map(String::from)
        .collect();
    let mut mounted = Vec::with_capacity(names.len());
    let mut index = 0;
    let mut batch = 16usize;
    while index < names.len() {
        let end = (index + batch).min(names.len());
        let slice = &names[index..end];
        match run_mounted_query(peer, on, &skills_dir, slice).await? {
            Some(items) => {
                mounted.extend(items);
                index = end;
            }
            None if slice.len() > 1 => {
                batch = (slice.len() / 2).max(1);
            }
            None => {
                let dir_name = &slice[0];
                mounted.push(MountedSkill {
                    name: dir_name.clone(),
                    description: String::new(),
                    manual_only: false,
                    path: skills_dir.join(dir_name).join("SKILL.md"),
                });
                index = end;
            }
        }
    }
    Ok(mounted)
}

#[derive(Serialize, Deserialize)]
pub(super) struct RoleSkills {
    pub chosen: Option<Vec<Desired>>,
    pub unavailable: Vec<UnavailableSkill>,
}

pub(super) fn resolve_roles(
    catalog: &crate::config::Catalog,
    team: &FrozenTeam,
) -> Vec<(RoleId, RoleSkills)> {
    team.team
        .config
        .roles
        .iter()
        .map(|member| (member.role_id.clone(), resolve(catalog, &member.skills)))
        .collect()
}

fn resolve(catalog: &crate::config::Catalog, selections: &[SkillSelection]) -> RoleSkills {
    let (chosen, unavailable) = catalog.role_skills(selections);
    RoleSkills {
        chosen,
        unavailable,
    }
}

pub(super) fn record_roles(
    db: &rusqlite::Connection,
    worktree: &WorktreeId,
    roles: &[(RoleId, RoleSkills)],
) -> Result<()> {
    for (role, skills) in roles {
        db.execute(
            "INSERT OR IGNORE INTO worktree_skills(worktree,role,skills) VALUES(?,?,?)",
            rusqlite::params![worktree.0, role.0, serde_json::to_string(skills)?],
        )?;
    }
    Ok(())
}

pub(super) fn frozen_roles(
    state: &Shared,
    team: &FrozenTeam,
    worktree: &WorktreeId,
) -> Result<BTreeMap<String, RoleSkills>> {
    let s = state.borrow();
    record_roles(&s.store.db, worktree, &resolve_roles(&s.accepted, team))?;
    let mut roles = BTreeMap::new();
    for member in &team.team.config.roles {
        let raw: String = s.store.db.query_row(
            "SELECT skills FROM worktree_skills WHERE worktree=? AND role=?",
            [&worktree.0, &member.role_id.0],
            |r| r.get(0),
        )?;
        roles.insert(member.role_id.0.clone(), serde_json::from_str(&raw)?);
    }
    Ok(roles)
}

pub(super) async fn freeze_local(
    state: &Shared,
    dir: &Path,
    roles: &BTreeMap<String, RoleSkills>,
) -> Result<()> {
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    peer.set_io_timeout(Duration::from_secs(SYNC_LIMIT + 30));
    let frozen = remote(
        &mut peer,
        None,
        script(
            r#"if [ -d "$1" ]; then echo frozen; fi"#,
            [dir.display().to_string()],
        ),
        60,
    )
    .await?;
    if frozen.trim() == "frozen" {
        return Ok(());
    }
    refresh_local(state).await;
    let mut names: Option<BTreeMap<String, Desired>> = Some(BTreeMap::new());
    for role in roles.values() {
        match (&role.chosen, names.as_mut()) {
            (None, _) => names = None,
            (Some(chosen), Some(names)) => {
                for skill in chosen {
                    names.insert(skill.name.clone(), skill.clone());
                }
            }
            (Some(_), None) => {}
        }
    }
    let names: Option<Vec<Desired>> = names.map(|n| n.into_values().collect());
    let core = peer.local_core_id().await?.to_owned();
    let lock = state.borrow().skill_sync.operations.for_key(&core);
    let _guard = lock.lock().await;
    let mut args = vec![dir.display().to_string()];
    scope(&mut args, names.as_deref());
    freeze_directory(&mut peer, None, args).await?;
    Ok(())
}

async fn freeze_directory(
    peer: &mut Peer,
    on: Option<&str>,
    args: Vec<String>,
) -> Result<Vec<String>> {
    let missing = remote(
        peer,
        on,
        script(include_str!("skills_freeze.sh"), args),
        SYNC_LIMIT,
    )
    .await?;
    Ok(missing.lines().map(String::from).collect())
}

pub(super) async fn remove(machine: &Machine) -> Result<MachineDeleteResult> {
    if !reachable(machine) {
        let result = offline_removal();
        eprintln!(
            "{}. Remaining path: {} (Machine {})",
            result.warning.as_deref().unwrap_or_default(),
            result.paths.join(", "),
            machine.id.0,
        );
        return Ok(result);
    }
    let (mut peer, on) = connect(machine).await?;
    remote(
        &mut peer,
        on.as_deref(),
        script(include_str!("skills_remove.sh"), []),
        120,
    )
    .await?;
    Ok(MachineDeleteResult {
        warning: None,
        paths: Vec::new(),
    })
}

pub(super) fn forget(state: &mut State, machine: &str) -> std::result::Result<(), Fault> {
    state
        .store
        .db
        .execute("DELETE FROM skill_installs WHERE machine=?", [machine])
        .map_err(anyhow::Error::from)?;
    state
        .store
        .db
        .execute(
            "DELETE FROM skill_conflict_overrides WHERE machine=?",
            [machine],
        )
        .map_err(anyhow::Error::from)?;
    state.skill_sync.failed.remove(machine);
    state.skill_sync.synced.remove(machine);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn deleted_remote_rejects_skill_sync_through_a_core_alias() -> Result<()> {
        use tokio::io::AsyncReadExt;

        let (dir, seeded) =
            hot_switch::tests::seed_pane(Cli::Codex, "fixture", 1, "complete", None, None);
        drop(seeded);
        let state = crate::control::test_state_on_disk(dir.path())?;
        let core = "m";
        let alias = MachineId(format!("machine:{core}"));
        let manager = |fresh| Launch::Manager {
            dir: dir.path(),
            cli: &Cli::Codex,
            fresh,
        };
        let run = async |requested: &MachineId, launch: Launch<'_>| {
            let (stream, mut other) = UnixStream::pair()?;
            let mut peer = Peer::from_stream(stream);
            peer.set_io_timeout(Duration::from_millis(500));
            let changes = state.borrow().store.db.total_changes();
            let result =
                sync_launch(&state, &mut peer, Some("worker"), core, requested, launch).await;
            drop(peer);
            assert_eq!(
                other.read(&mut [0]).await?,
                0,
                "Unregistered remote Machines must send no Skill requests to hc"
            );
            let s = state.borrow();
            assert_eq!(
                s.store.db.total_changes(),
                changes,
                "Unregistered remote Machines must preserve Skill installation records"
            );
            assert!(
                s.skill_sync.failed.is_empty() && s.skill_sync.synced.is_empty(),
                "Unregistered remote Machines must skip sync records and retries"
            );
            result
        };
        let reject = |result: Result<bool>, reason: &str| {
            assert_eq!(
                result.expect_err(reason).to_string(),
                "Machine registration changed before Skill synchronization",
                "{reason}"
            );
        };
        for fresh in [true, false] {
            run(&alias, manager(fresh))
                .await
                .expect("Skip idle sync on unregistered remote cores to avoid Manager warnings");
        }

        let id = state.borrow().store.new_machine_id()?;
        let mut machine = crate::machine::new(
            id.clone(),
            serde_json::from_value(json!({
                "address":{"kind":"ssh","host":"worker"},
                "config":{"name":"Worker","canSleep":false}
            }))?,
        );
        machine.hc_machine_id = Some(core.to_owned());
        state.borrow_mut().store.save_machine(&machine)?;
        assert_eq!(registered(&state.borrow(), core)?.unwrap().id, id);
        let install = |key: &MachineId| {
            state.borrow().store.db.execute(
                "INSERT INTO skill_installs(machine,skill,revision,claude,codex,agy)
                 VALUES(?,'review','old',0,1,0)",
                [&key.0],
            )
        };
        install(&id)?;
        state.borrow_mut().store.delete_machine(id.clone())?;
        forget(&mut state.borrow_mut(), &id.0).unwrap();
        assert!(installs(&state.borrow().store.db, &id.0)?.is_empty());
        reject(
            run(&id, manager(true)).await,
            "Reject deleted canonical Machine IDs even without Skills",
        );

        let selected = [Desired {
            name: "review".into(),
            description: String::new(),
            pack: "skill-pack:review".into(),
            revision: "new".into(),
        }];
        for chosen in [None, Some(selected.as_slice())] {
            let snapshot = Launch::Snapshot {
                dir: dir.path(),
                selected: chosen,
                repair: false,
            };
            reject(
                run(&alias, snapshot).await,
                "Reject Skill snapshots via core aliases for unregistered or deleted remote Machines",
            );
        }
        install(&alias)?;
        reject(
            run(&alias, manager(true)).await,
            "Verify registration when a core alias has installed Skills",
        );
        forget(&mut state.borrow_mut(), &alias.0).unwrap();

        record_roles(
            &state.borrow().store.db,
            &WorktreeId("wt:1".into()),
            &[(
                RoleId("role:rd".into()),
                RoleSkills {
                    chosen: Some(selected.to_vec()),
                    unavailable: vec![],
                },
            )],
        )?;
        assert_eq!(required_on(&state.borrow(), &alias.0, None)?, selected);
        reject(
            run(&alias, manager(true)).await,
            "Reject pending Skill sync for active Panes via unregistered core aliases",
        );
        assert!(installs(&state.borrow().store.db, &alias.0)?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn preview_update_performs_zero_sqlite_writes_even_with_legacy_cache() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state_on_disk(dir.path())?;
        let src = dir.path().join("src");
        let write_file = |rel: &str, text: &str, mode: u32| -> Result<()> {
            let path = src.join(rel);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, text)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
            Ok(())
        };
        write_file(
            "deploy/SKILL.md",
            "---\nname: deploy\ndescription: v1\n---\nbody\n",
            0o644,
        )?;
        write_file("deploy/scripts/run.sh", "#!/bin/sh\necho 1\n", 0o755)?;
        let created = create(
            &state,
            SkillPackConfig {
                name: "P".into(),
                source: SkillSource::Directory {
                    path: src.display().to_string(),
                },
                locked_commit: None,
                enabled_skills: vec!["deploy".into()],
            },
        )
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
        let pack_id = created["id"].as_str().unwrap().to_owned();
        let v1 = created["config"]["lockedCommit"]
            .as_str()
            .unwrap()
            .to_owned();

        write_file(
            "deploy/SKILL.md",
            "---\nname: deploy\ndescription: v2\n---\nSee ../shared/ref.md\n",
            0o644,
        )?;
        write_file("deploy/scripts/run.sh", "#!/bin/sh\necho 2\n", 0o755)?;
        let repo = pack::repository(&state.borrow().data, &pack_id);
        let v2 = pack::fetch(
            &repo,
            &SkillSource::Directory {
                path: src.display().to_string(),
            },
        )
        .await?;
        state.borrow().store.db.execute(
            "INSERT OR REPLACE INTO skill_pack_updates(pack,available) VALUES(?,?)",
            [&pack_id, &v2],
        )?;
        state.borrow().store.db.execute(
            "UPDATE skill_pack_revisions SET skills=json_remove(skills,'$[0].file_count','$[0].total_bytes','$[0].script_paths','$[0].executable_paths','$[0].external_refs') WHERE pack=? AND revision=?",
            [&pack_id, &v1],
        )?;
        fs::remove_dir_all(&src)?;

        let changes_before = state.borrow().store.db.total_changes();
        let result = preview_update(
            &state,
            PreviewPackUpdate {
                pack_id: SkillPackId(pack_id.clone()),
                commit: None,
            },
        )
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
        let changes_after = state.borrow().store.db.total_changes();
        assert_eq!(
            changes_after, changes_before,
            "previewUpdate must execute zero SQLite writes"
        );
        assert_eq!(result["currentCommit"], v1);
        assert_eq!(result["targetCommit"], v2);
        assert_eq!(result["modified"][0]["previousDescription"], "v1");
        assert_eq!(
            result["modified"][0]["modifiedScripts"],
            json!(["scripts/run.sh"])
        );
        assert_eq!(
            result["modified"][0]["addedExternalRefs"],
            json!(["../shared/ref.md"])
        );
        assert_eq!(
            result["newScripts"],
            json!([{"skill": "deploy", "paths": ["scripts/run.sh"]}])
        );
        assert_eq!(
            result["newExecutables"],
            json!([{"skill": "deploy", "paths": ["scripts/run.sh"]}])
        );
        Ok(())
    }

    #[tokio::test]
    async fn sync_now_serializes_against_per_machine_skill_sync_lock() -> Result<()> {
        let local = tokio::task::LocalSet::new();
        local
            .run_until(async {
                let dir = tempfile::tempdir()?;
                let state = test_state(dir.path())?;
                let core = "core-sync-lock";
                let machine = Machine {
                    id: MachineId("machine:sync-lock".into()),
                    config: troupe_contract::config::MachineConfig {
                        name: "Remote".into(),
                        profile_id: None,
                        can_sleep: false,
                    },
                    address: troupe_contract::config::MachineAddress::Ssh {
                        host: "127.0.0.1".into(),
                    },
                    hc_machine_id: Some(core.into()),
                    setup: troupe_contract::domain::MachineSetup::Ready,
                    connection: Connection::Online,
                    trp_version: None,
                    trp_managed: false,
                    hc_version: None,
                    hc_version_status: troupe_contract::domain::VersionStatus::Unknown,
                    cli_health: Vec::new(),
                    tool_health: Vec::new(),
                };
                let mutex = state.borrow().skill_sync.operations.for_key(core);
                let held = SyncLock::lock(core, &mutex).await;
                assert!(held.matches(core));
                assert!(!held.matches("core-other"));

                let done = Rc::new(std::cell::Cell::new(false));
                let task_state = state.clone();
                let task_done = done.clone();
                let waiter = task::spawn_local(async move {
                    let result = sync_now(&task_state, &machine, None).await;
                    task_done.set(true);
                    result
                });

                for _ in 0..8 {
                    task::yield_now().await;
                }
                assert!(
                    !done.get(),
                    "sync_now must wait on skill_sync.operations.for_key(core) while another sync holds the per-machine lock"
                );

                drop(held);
                waiter.await??;
                assert!(done.get());
                Ok::<(), anyhow::Error>(())
            })
            .await
    }

    #[test]
    fn preview_cache_enforces_max_entries_ttl_expiry_and_orphan_cleanup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path();
        let cache = preview_cache_dir(data);
        fs::create_dir_all(&cache)?;

        let now_secs = (now_unix_nanos() / 1_000_000_000) as u64;
        let now_nanos = now_unix_nanos();
        let make_entry = |name: &str, stamp: u128| -> Result<PathBuf> {
            let p = cache.join(format!("{name}.git"));
            fs::create_dir_all(&p)?;
            fs::write(p.join(PREVIEW_CACHE_STAMP), stamp.to_string())?;
            Ok(p)
        };

        let expired = make_entry(
            "expired",
            u128::from(now_secs.saturating_sub(PREVIEW_CACHE_TTL.as_secs() + 60)),
        )?;
        let oldest = make_entry("k1", u128::from(now_secs.saturating_sub(50)))?;
        let k2 = make_entry("k2", now_nanos.saturating_sub(40_000_000_000))?;
        let k3 = make_entry("k3", now_nanos.saturating_sub(30_000_000_000))?;
        let k4 = make_entry("k4", now_nanos.saturating_sub(20_000_000_000))?;
        let k5 = make_entry("k5", now_nanos.saturating_sub(10_000_000_000))?;

        let orphan_preview = data.join("skill-packs/.preview-abandoned.git");
        let orphan_new = data.join("skill-packs/.new-abandoned.git");
        let orphan_fallback = data.join("skill-packs/.troupe-fallback-abandoned");
        fs::create_dir_all(&orphan_preview)?;
        fs::create_dir_all(&orphan_new)?;
        fs::create_dir_all(&orphan_fallback)?;

        cleanup_orphaned_scratch(data);

        assert!(!orphan_preview.exists());
        assert!(!orphan_new.exists());
        assert!(
            !orphan_fallback.exists(),
            "remove interrupted fallback directories without a .git suffix"
        );
        assert!(
            !expired.exists(),
            "expired preview cache entry must be removed"
        );
        assert!(
            !oldest.exists(),
            "oldest surviving entry beyond PREVIEW_CACHE_MAX must be evicted"
        );
        for keep in [&k2, &k3, &k4, &k5] {
            assert!(keep.is_dir(), "{} must be retained", keep.display());
        }
        Ok(())
    }

    #[test]
    fn preview_cache_preserves_same_timestamp_newest_entry_and_handles_symlinks_and_persist_failure()
    -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir()?;
        let data = dir.path();
        let cache = preview_cache_dir(data);
        fs::create_dir_all(&cache)?;

        let same_sec = u128::from((now_unix_nanos() / 1_000_000_000) as u64);
        for name in ["aaaa", "bbbb", "cccc", "dddd"] {
            let p = cache.join(format!("{name}.git"));
            fs::create_dir_all(&p)?;
            fs::write(p.join(PREVIEW_CACHE_STAMP), same_sec.to_string())?;
        }
        let newest = cache.join("zzzz.git");
        fs::create_dir_all(&newest)?;
        fs::write(newest.join(PREVIEW_CACHE_STAMP), same_sec.to_string())?;

        prune_preview_cache_with_limits(data, PREVIEW_CACHE_MAX, PREVIEW_CACHE_TTL, Some(&newest));
        assert!(
            newest.is_dir(),
            "preserved entry zzzz.git must survive same-second eviction despite highest lexicographic name"
        );
        let remaining: Vec<_> = fs::read_dir(&cache)?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(remaining.len(), PREVIEW_CACHE_MAX);

        let outside = dir.path().join("outside-target");
        fs::create_dir_all(&outside)?;
        let sentinel = outside.join("keep.txt");
        fs::write(&sentinel, "do-not-delete")?;

        let source = SkillSource::Git {
            url: "https://example.invalid/symlink.git".into(),
        };
        let commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let symlink_entry = cache.join(format!("{}.git", preview_cache_key(&source, commit)));
        symlink(&outside, &symlink_entry)?;
        let broken_entry = cache.join("broken-link.git");
        symlink(dir.path().join("does-not-exist"), &broken_entry)?;

        assert!(
            take_preview_cache(data, &source, commit).is_none(),
            "take_preview_cache must never hit a symlink entry"
        );
        assert!(
            fs::symlink_metadata(&symlink_entry).is_err(),
            "directory symlink in .preview-cache must be removed"
        );
        assert!(
            fs::symlink_metadata(&broken_entry).is_err(),
            "broken symlink in .preview-cache must be removed"
        );
        assert_eq!(
            fs::read_to_string(&sentinel)?,
            "do-not-delete",
            "pruning symlinks must never delete external target contents"
        );

        let scratch = Scratch::new(data, "preview")?;
        let scratch_path = scratch.path().to_path_buf();
        fs::create_dir_all(&scratch_path)?;
        fs::write(scratch_path.join("marker"), "tmp")?;
        let invalid_target = dir.path().join("no-such-parent/target.git");
        assert!(scratch.persist(&invalid_target).is_err());
        assert!(
            !scratch_path.exists(),
            "failed Scratch::persist must drop and delete the source scratch directory"
        );

        let fresh_data = dir.path().join("fresh");
        let fresh_scratch = Scratch::new(&fresh_data, "preview")?;
        fs::create_dir_all(fresh_scratch.path())?;
        store_preview_cache(&fresh_data, &source, commit, fresh_scratch);
        let mode = fs::symlink_metadata(preview_cache_dir(&fresh_data))?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
        Ok(())
    }
}
