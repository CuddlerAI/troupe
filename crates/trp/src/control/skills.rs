use super::*;
use crate::{
    config::{Desired, cached_scan, installs, store_scan},
    hc::Peer,
    skill_pack::{self as pack, Found, SkillRow},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::PathBuf,
};
use troupe_contract::{
    config::{Cli, SkillPackConfig, SkillSelection, SkillSource},
    conversation::UnavailableSkill,
    domain::{Connection, FrozenTeam, Machine, MachineDeleteResult, SkillPackPreview},
    ids::{RoleId, SkillPackId, WorktreeId},
    params::{ById, PinPack, Update},
};

const SEGMENT: usize = 3 * 1024 * 1024;
const SYNC_LIMIT: u64 = 600;
const RETRY: Duration = Duration::from_secs(30);
const REFRESH: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(super) struct Tracker {
    busy: HashSet<String>,
    failed: HashMap<String, time::Instant>,
    synced: HashMap<String, time::Instant>,
    local: Option<String>,
    pub(super) operations: KeyedLocks,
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
            | "skillPack.create"
            | "skillPack.update"
            | "skillPack.pin"
            | "skillPack.delete"
    )
}

pub(super) async fn request(
    state: &Shared,
    method: &str,
    req: &Value,
) -> std::result::Result<Value, Fault> {
    match method {
        "skillPack.preview" => preview(state, params(req)?).await,
        "skillPack.create" => create(state, params(req)?).await,
        "skillPack.update" => update(state, params(req)?).await,
        "skillPack.pin" => pin(state, params(req)?).await,
        "skillPack.delete" => delete(state, params(req)?),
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
        fs::rename(self.0.take().expect("scratch repository"), target)?;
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

async fn preview(state: &Shared, source: SkillSource) -> std::result::Result<Value, Fault> {
    pack::validate_source(&source).map_err(Fault::invalid)?;
    let repo = Scratch::new(&state.borrow().data, "preview")?;
    let commit = pack::fetch(repo.path(), &source)
        .await
        .map_err(source_error)?;
    let found = pack::scan(repo.path(), &commit).await?;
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
    let data = state.borrow().data.clone();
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
    pack::keep(repo.path(), &commit).await?;
    let found = pack::scan(repo.path(), &commit).await?;
    let mut s = state.borrow_mut();
    s.read_config()?;
    admit(&s, None, &found, &config.enabled_skills)?;
    config.locked_commit = Some(commit.clone());
    let mut catalog = s.accepted.clone();
    let created = catalog.run(Kind::SkillPack, "create", &json!(config))?;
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

async fn cached_with_descriptions(
    state: &Shared,
    id: &str,
    commit: &str,
) -> Result<Option<(Vec<Found>, bool)>> {
    let (cached, repo) = {
        let s = state.borrow();
        (
            cached_scan(&s.store.db, id, commit)?,
            pack::repository(&s.data, id),
        )
    };
    let Some(mut found) = cached else {
        return Ok(None);
    };
    let mut changed = false;
    if repo.join("HEAD").is_file() {
        for skill in &mut found {
            if skill.description.is_some() || !pack::valid_commit(&skill.revision) {
                continue;
            }
            if let Ok(blob) = pack::run(
                pack::git(&repo).env("GIT_NO_LAZY_FETCH", "1").args([
                    "cat-file",
                    "blob",
                    &format!("{}:SKILL.md", skill.revision),
                ]),
                None,
            )
            .await
            {
                skill.description = Some(
                    pack::skill_header(&String::from_utf8_lossy(&blob))
                        .map(|header| header.description.trim().to_owned())
                        .unwrap_or_default(),
                );
                changed = true;
            }
        }
    }
    if changed {
        state.borrow().store.db.execute(
            "UPDATE skill_pack_revisions SET skills=? WHERE pack=? AND revision=?",
            rusqlite::params![serde_json::to_string(&found)?, id, commit],
        )?;
    }
    Ok(Some((found, changed)))
}

async fn found_at(
    state: &Shared,
    id: &str,
    source: &SkillSource,
    commit: &str,
) -> Result<Vec<Found>> {
    let repo = pack::repository(&state.borrow().data, id);
    if let Some((found, _)) = cached_with_descriptions(state, id, commit).await? {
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
        s.accepted.skill_pack_config(&id)?
    };
    if json!(current.source) != json!(input.config.source)
        || current.locked_commit != input.config.locked_commit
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

pub(super) async fn start(state: Shared) -> Result<()> {
    let locked = {
        let s = state.borrow();
        s.accepted
            .skill_pack_ids()
            .into_iter()
            .filter_map(|id| {
                let config = s.accepted.skill_pack_config(&id).ok()?;
                if config.enabled_skills.is_empty() {
                    return None;
                }
                Some((id, config.locked_commit?))
            })
            .collect::<Vec<_>>()
    };
    let mut changed = false;
    for (id, commit) in locked {
        match cached_with_descriptions(&state, &id, &commit).await {
            Ok(Some((_, true))) => changed = true,
            Err(error) => eprintln!("Cannot read local Skill Pack description {id}: {error:#}"),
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
            .filter_map(|id| {
                Some((
                    s.accepted.skill_pack_config(&id).ok()?,
                    pack::repository(&s.data, &id),
                    id,
                ))
            })
            .collect::<Vec<_>>()
    };
    for (config, repo, id) in packs {
        let head = match pack::fetch(&repo, &config.source).await {
            Ok(head) => head,
            Err(error) => {
                eprintln!("Cannot fetch Skill Pack {id}: {error:#}");
                continue;
            }
        };
        for commit in [Some(head.clone()), config.locked_commit.clone()]
            .into_iter()
            .flatten()
        {
            if cached_scan(&state.borrow().store.db, &id, &commit)?.is_none()
                && pack::has_commit(&repo, &commit).await
            {
                let found = pack::scan(&repo, &commit).await?;
                store_scan(&state.borrow().store.db, &id, &commit, &found)?;
            }
        }
        state.borrow().store.db.execute(
            "INSERT OR REPLACE INTO skill_pack_updates(pack,available) VALUES(?,?)",
            [&id, &head],
        )?;
    }
    let mut s = state.borrow_mut();
    let catalog = s.accepted.clone();
    s.publish_config(catalog)
        .map_err(|e| anyhow::anyhow!(e.message))
}

fn required_on(state: &State, id: &str, machine: Option<&Machine>) -> Result<Vec<Desired>> {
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

fn record(state: &mut State, id: &str, result: Result<()>) {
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

async fn remote(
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

async fn connect(machine: &Machine) -> Result<(Peer, Option<String>)> {
    let core = machine
        .hc_machine_id
        .clone()
        .context("Machine has no hc identity")?;
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    peer.set_io_timeout(Duration::from_secs(SYNC_LIMIT + 30));
    let on = super::sessions::route(&mut peer, &core).await?;
    Ok((peer, on))
}

fn script(body: &str, args: impl IntoIterator<Item = String>) -> Vec<String> {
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
) -> Result<()> {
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
                return Ok(());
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
                    return Ok(());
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
            return Ok(());
        }
        ensure!(
            !repair && attempt == 0,
            "Missing Skills: {}",
            missing.join(", ")
        );
        push(state, key, peer, on, &desired).await?;
        record(&mut state.borrow_mut(), key, Ok(()));
    }
    Ok(())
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

async fn push(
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
    for line in applied.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        ensure!(fields.len() == 5, "Invalid sync result {line}");
        tx.execute(
            "INSERT INTO skill_installs(machine,skill,revision,claude,codex,agy) VALUES(?,?,?,?,?,?)",
            rusqlite::params![key, fields[0], fields[1], fields[2] == "1", fields[3] == "1", fields[4] == "1"],
        )?;
    }
    tx.commit()?;
    let catalog = s.accepted.clone();
    s.publish_config(catalog)
        .map_err(|e| anyhow::anyhow!(e.message))
}

pub(super) async fn sync_now(state: &Shared, machine: &Machine) -> Result<()> {
    if !reachable(machine) {
        return Ok(());
    }
    let result = sync(state, machine).await;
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
        let reject = |result: Result<()>, reason: &str| {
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
}
