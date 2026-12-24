pub(crate) mod cli_flags;
pub(crate) mod portable_scan;
mod private_teams;
pub(crate) mod repo;
pub(crate) use private_teams::MIGRATION_MARKER;
pub(crate) mod rules;
mod skills;
use crate::control::Fault;
use anyhow::{Context, Result, ensure};
pub(crate) use portable_scan::absolute_path_spans;
use portable_scan::absolute_paths;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
pub use skills::{Desired, cached_scan_raw, conflict_overrides, installs, store_scan};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use troupe_contract::{
    domain::{
        DirectoryKind, Entity, EntityKey, FrozenTeam, ImportLink, LinkStatus, Manager, Project,
        Snapshot, Team,
    },
    ids::{MachineId, ProjectId, RoleId},
    params::{
        ApplyImport, ById, Empty, ImportCandidate, ImportMode, ImportSource, ImportTarget,
        NewManager, NewTeam, ProjectPrefill, ResolveTeamRole, Update,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Team,
    Role,
    CliProfile,
    Project,
    Manager,
    Plugin,
    SkillPack,
    MachineProfile,
}

impl Kind {
    const ALL: &[Self] = &[
        Self::Team,
        Self::Role,
        Self::CliProfile,
        Self::Project,
        Self::Manager,
        Self::Plugin,
        Self::SkillPack,
        Self::MachineProfile,
    ];
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.name() == name)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Team => "team",
            Self::Role => "role",
            Self::CliProfile => "cliProfile",
            Self::Project => "project",
            Self::Manager => "manager",
            Self::Plugin => "plugin",
            Self::SkillPack => "skillPack",
            Self::MachineProfile => "machineProfile",
        }
    }
    fn directory(self) -> &'static str {
        match self {
            Self::Team => "teams",
            Self::Role => "roles",
            Self::CliProfile => "cli-profiles",
            Self::Project => "projects",
            Self::Manager => "managers",
            Self::Plugin => "plugins",
            Self::SkillPack => "skill-packs",
            Self::MachineProfile => "machine-profiles",
        }
    }
    pub fn prefix(self) -> &'static str {
        match self {
            Self::CliProfile => "cli-profile",
            Self::SkillPack => "skill-pack",
            Self::MachineProfile => "machine-profile",
            _ => self.name(),
        }
    }
    fn body(self) -> Option<&'static str> {
        match self {
            Self::Project => Some("rules"),
            Self::Manager => Some("handbook"),
            Self::Role => Some("instructions"),
            _ => None,
        }
    }
    fn extension(self) -> &'static str {
        if self.body().is_some() { "md" } else { "json" }
    }
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Document {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo_config: Option<repo::Binding>,
    config: Value,
}

fn choice_key(member: &Value, choice: &Value) -> (String, String, String) {
    let text = |v: &Value| v.as_str().unwrap_or("").to_owned();
    (
        text(&member["roleId"]),
        text(&choice["packId"]),
        text(&choice["skill"]),
    )
}

type Selections = std::collections::BTreeSet<(String, String, String)>;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct LinkRecord {
    original_path: String,
    target_path: String,
}

#[derive(Clone)]
struct Entry {
    kind: Kind,
    path: PathBuf,
    doc: Document,
    checks: Vec<Value>,
    hosting: Option<(String, String)>,
    closed: bool,
    pack: Option<skills::PackState>,
    source_link: Option<ImportLink>,
    directory_kind: Option<DirectoryKind>,
    command_approvals: Vec<troupe_contract::repo_config::ProjectCommandApproval>,
    repo_roles: Vec<troupe_contract::repo_config::RepoRoleStatus>,
}

impl Entry {
    fn read(kind: Kind, path: &Path) -> Result<Self> {
        let mut doc = decode(kind, &fs::read_to_string(path)?)?;
        if let Some(repo) = &doc.repo_config {
            ensure!(kind == Kind::Project, "Only Projects can bind .troupe");
            repo.restore(&mut doc.config)?;
        }
        if kind == Kind::Project
            && (doc.config["repositories"].is_null() || doc.config["repositories"] == json!([]))
            && let Some(path) = doc.config["repository"].as_str()
            && Path::new(path).is_absolute()
        {
            doc.config["repositories"] = json!([{
                "machineId": doc.config["primaryMachineId"], "path": path
            }]);
        }
        ensure!(
            doc.id
                .split_once(':')
                .is_some_and(|(prefix, suffix)| prefix == kind.prefix() && !suffix.is_empty()),
            "Invalid configuration ID {}",
            doc.id
        );
        let entry = Self {
            kind,
            path: path.to_owned(),
            doc,
            checks: Vec::new(),
            hosting: None,
            closed: false,
            pack: None,
            source_link: None,
            directory_kind: None,
            command_approvals: Vec::new(),
            repo_roles: Vec::new(),
        };
        entry.entity()?;
        Ok(entry)
    }

    fn entity(&self) -> Result<Entity> {
        let mut value = json!(self.doc);
        if let Some(repo) = &self.doc.repo_config {
            value.as_object_mut().unwrap().remove("repoConfig");
            repo.fill(&mut value)?;
        }
        if self.kind == Kind::Project {
            value["closed"] = json!(self.closed);
            value["commandApprovals"] = json!(self.command_approvals);
            value["repoRoles"] = json!(self.repo_roles);
            let url = self.doc.config["hostingUrl"].as_str().unwrap_or("");
            value["hostingAccess"] = json!(match &self.hosting {
                _ if crate::delivery_probe::remote(url).is_none() => "unsupported",
                Some((checked, access)) if checked == url => access.as_str(),
                _ => "unknown",
            });
            if let Some(kind) = self.directory_kind {
                value["directoryKind"] = json!(kind);
            }
        }
        if self.kind == Kind::Plugin {
            value["checks"] = json!(self.checks);
        }
        if self.kind == Kind::SkillPack {
            skills::fill(&mut value, self.pack.as_ref());
        }
        if let Some(source_link) = &self.source_link {
            match self.kind {
                Kind::Role => value["sourceLink"] = json!(source_link),
                Kind::Project => value["rulesLink"] = json!(source_link),
                _ => {}
            }
        }
        Ok(serde_json::from_value(
            json!({"resource":self.kind.name(),"value":value}),
        )?)
    }
    fn value(&self) -> Result<Value> {
        let entity = self.entity()?;
        Ok(serde_json::to_value(entity)?["value"].take())
    }
    fn members(&self) -> &[Value] {
        self.doc.config["roles"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
    fn selections(&self) -> Selections {
        self.members()
            .iter()
            .flat_map(|m| {
                m["skills"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(move |s| choice_key(m, s))
            })
            .collect()
    }
    fn write(&self, new: bool) -> Result<()> {
        self.write_document(&self.path, new)
    }

    fn write_document(&self, path: &Path, new: bool) -> Result<()> {
        let mut tmp = NamedTempFile::new_in(path.parent().unwrap())?;
        let mode = file_mode(path)?;
        tmp.write_all(&self.render()?)?;
        if let Some(mode) = mode {
            tmp.as_file()
                .set_permissions(fs::Permissions::from_mode(mode))?;
        }
        tmp.as_file().sync_all()?;
        if new {
            tmp.persist_noclobber(path)?;
        } else {
            tmp.persist(path)?;
        }
        Ok(())
    }

    fn render(&self) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        if let Some(field) = self.kind.body() {
            let mut metadata = self.doc.clone();
            if metadata.repo_config.is_some() {
                metadata.config["prepareCommand"] = Value::Null;
                metadata.config["cleanupCommand"] = Value::Null;
            }
            let body = metadata
                .config
                .as_object_mut()
                .context("Configuration must be an object")?
                .remove(field)
                .unwrap_or_else(|| Value::String(String::new()));
            writeln!(&mut output, "---")?;
            serde_json::to_writer_pretty(&mut output, &metadata)?;
            writeln!(&mut output, "\n---")?;
            write!(
                &mut output,
                "{}",
                body.as_str().context("Body must be text")?
            )?;
        } else {
            serde_json::to_writer_pretty(&mut output, &self.doc)?;
            writeln!(&mut output)?;
        }
        Ok(output)
    }

    fn body_bytes(&self) -> Result<Vec<u8>> {
        let field = self
            .kind
            .body()
            .context("Configuration has no Markdown body")?;
        Ok(self
            .doc
            .config
            .get(field)
            .map(|value| value.as_str().context("Body must be text"))
            .transpose()?
            .unwrap_or("")
            .as_bytes()
            .to_owned())
    }
}

fn linked_target(path: &Path) -> Option<PathBuf> {
    let target = fs::read_link(path).ok()?;
    Some(if target.is_absolute() {
        target
    } else {
        path.parent()?.join(target)
    })
}

fn link_status(record: &LinkRecord, target: &Path) -> ImportLink {
    let source = Path::new(&record.original_path);
    let status = match fs::symlink_metadata(source) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            if linked_target(source).as_deref() == Some(target) && target.exists() {
                LinkStatus::Intact
            } else {
                LinkStatus::Broken
            }
        }
        Ok(_) => LinkStatus::Replaced,
        Err(_) => LinkStatus::Broken,
    };
    ImportLink {
        original_path: record.original_path.clone(),
        status,
    }
}

fn restore_link(record: &LinkRecord, current_target: &Path, body: &[u8]) -> Result<()> {
    let source = Path::new(&record.original_path);
    if let Some(target) = linked_target(source)
        && (target == current_target || target == Path::new(&record.target_path))
    {
        write_bytes(source, body)?;
    }
    Ok(())
}

fn replace_with_symlink(source: &Path, target: &Path) -> Result<()> {
    let temporary = NamedTempFile::new_in(
        source
            .parent()
            .context("Import source has no parent directory")?,
    )?;
    let temporary_path = temporary.path().to_owned();
    temporary.close()?;
    std::os::unix::fs::symlink(target, &temporary_path)?;
    if let Err(error) = fs::rename(&temporary_path, source) {
        fs::remove_file(&temporary_path).ok();
        return Err(error.into());
    }
    Ok(())
}

pub(crate) fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let mode = file_mode(path)?;
    write_bytes_with_mode(path, bytes, mode)
}

fn write_bytes_with_mode(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(path.parent().context("File has no parent directory")?)?;
    tmp.write_all(bytes)?;
    if let Some(mode) = mode {
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(mode))?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

fn file_mode(path: &Path) -> Result<Option<u32>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata.permissions().mode())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn check(condition: bool, message: impl Into<String>) -> std::result::Result<(), Fault> {
    condition
        .then_some(())
        .ok_or_else(|| Fault::invalid(message.into()))
}

fn decode(kind: Kind, content: &str) -> Result<Document> {
    if let Some(field) = kind.body() {
        let text = content.replace("\r\n", "\n");
        let (header, body) = text
            .strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---\n"))
            .context("Missing JSON header in Markdown")?;
        let mut doc: Document = serde_json::from_str(header)?;
        let config = doc
            .config
            .as_object_mut()
            .context("Configuration must be an object")?;
        ensure!(
            !config.contains_key(field),
            "Body field {field} must appear outside the header"
        );
        config.insert(field.into(), Value::String(body.into()));
        Ok(doc)
    } else {
        Ok(serde_json::from_str(content)?)
    }
}

fn links_path(root: &Path) -> PathBuf {
    root.join(".import-links.json")
}

fn links_state_path(root: &Path) -> PathBuf {
    root.join(".import-links-state")
}

fn read_links(root: &Path) -> Result<BTreeMap<String, LinkRecord>, String> {
    let path = links_path(root);
    let problem = |reason| {
        format!(
            "Import link record {reason}. Restore {} from backup.",
            path.display()
        )
    };
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| problem("corrupt")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if links_state_path(root).exists() {
                Err(problem("missing"))
            } else {
                Ok(BTreeMap::new())
            }
        }
        Err(_) => Err(problem("unreadable")),
    }
}

pub(crate) fn import_links_problem(root: &Path) -> Option<String> {
    read_links(root).err()
}

pub(crate) fn path_is_local(machine_id: Option<&MachineId>) -> bool {
    let Some(machine_id) = machine_id else {
        return true;
    };
    std::env::var("TROUPE_MACHINE_ID")
        .ok()
        .is_some_and(|local| local == machine_id.0)
        || machine_id.0 == "machine:control"
}

pub(crate) fn primary_repository(
    config: &troupe_contract::config::ProjectConfig,
) -> Option<&troupe_contract::config::RepoLocation> {
    config
        .repositories
        .iter()
        .find(|repo| repo.machine_id == config.primary_machine_id)
}

fn project_prefill(text: &str) -> ProjectPrefill {
    let mut fields = BTreeMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches(['"', '\'']);
        if !value.is_empty() {
            fields.insert(key.trim().to_ascii_lowercase(), value.to_owned());
        }
    }
    let get = |names: &[&str]| names.iter().find_map(|name| fields.get(*name).cloned());
    ProjectPrefill {
        name: get(&["name", "project", "projectname"]),
        repository: get(&["repository", "repo"]),
        integration_branch: get(&["integrationbranch", "integration_branch"]),
        hosting_url: get(&["hostingurl", "hosting_url"]),
        tracker_url: get(&["trackerurl", "tracker_url"]),
        worktree_root: get(&["worktreeroot", "worktree_root"]),
        prepare_command: get(&["preparecommand", "prepare_command"]),
        cleanup_command: get(&["cleanupcommand", "cleanup_command"]),
    }
}

fn suggested_role_name(path: &Path, text: &str) -> String {
    text.lines()
        .find_map(|line| {
            line.strip_prefix("# ")
                .map(str::trim)
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("Imported Role")
        })
        .to_owned()
}

const REMOTE_COPY_ONLY: &str = "Only files on the control plane host can be linked. Files on SSH Machines and desktops must be copied.";

fn candidate(source: ImportSource, text: &str, link_allowed: bool) -> ImportCandidate {
    let path = Path::new(&source.path);
    ImportCandidate {
        absolute_paths: absolute_paths(text),
        link_allowed,
        suggested_target: Some(ImportTarget::Role {
            name: suggested_role_name(path, text),
        }),
        project_fields: project_prefill(text),
        source,
    }
}

fn imported_writes_code(name: &str) -> bool {
    !matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "reviewer" | "expert"
    )
}

fn markdown_files(path: &Path) -> Result<Vec<PathBuf>> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("Cannot read import path {}", path.display()))?;
    if metadata.is_file() {
        ensure!(
            is_markdown_path(path),
            "Only Markdown files can be imported"
        );
        return Ok(vec![path.to_owned()]);
    }
    ensure!(metadata.is_dir(), "Import path must be a file or directory");
    let mut files = Vec::new();
    let mut pending = vec![path.to_owned()];
    while let Some(directory) = pending.pop() {
        for item in fs::read_dir(directory)? {
            let item = item?;
            let item_path = item.path();
            let item_type = item.file_type()?;
            if item_type.is_dir() {
                pending.push(item_path);
            } else if item_type.is_file() && is_markdown_path(&item_path) {
                files.push(item_path);
            }
        }
    }
    files.sort();
    Ok(files)
}

fn import_source(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.file_type().is_file(),
        "Import source must be a regular file"
    );
    ensure!(
        is_markdown_path(path),
        "Only Markdown files can be imported"
    );
    Ok(())
}

pub(crate) fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

fn is_config_path(root: &Path, path: &Path) -> bool {
    path.starts_with(root) && path != root
}

fn replace_paths(text: String, replacements: &BTreeMap<String, String>) -> String {
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end, path) in absolute_path_spans(&text) {
        let Some(replacement) = replacements.get(&path) else {
            continue;
        };
        output.push_str(&text[cursor..start]);
        output.push_str(replacement);
        cursor = end;
    }
    output.push_str(&text[cursor..]);
    output
}

fn resolve(role: &Entry, member: &Value, project: Option<&Entry>) -> Result<String, Fault> {
    rules::compose(&[
        if role.doc.id.starts_with("role:repo:") {
            ""
        } else {
            role.doc.config["instructions"].as_str().unwrap_or("")
        },
        project
            .and_then(|p| p.doc.config["rules"].as_str())
            .unwrap_or(""),
        member["overrides"].as_str().unwrap_or(""),
    ])
}

pub fn install_defaults(root: &Path) -> Result<Vec<String>> {
    let marker = root.join(".default-roles-v1");
    if marker.try_exists()? {
        return Ok(Vec::new());
    }
    let mut installed = Vec::new();
    let (catalog, _) = Catalog::scan(root)?;
    for (name, content) in [
        ("rd", include_str!("../../defaults/roles/rd.md")),
        ("reviewer", include_str!("../../defaults/roles/reviewer.md")),
        ("expert", include_str!("../../defaults/roles/expert.md")),
        ("auditor", include_str!("../../defaults/roles/auditor.md")),
        ("qa", include_str!("../../defaults/roles/qa.md")),
        ("proto", include_str!("../../defaults/roles/proto.md")),
    ] {
        let doc = decode(Kind::Role, content)?;
        if catalog.entries.contains_key(&doc.id) {
            continue;
        }
        installed.push(doc.id.clone());
        let directory = root.join("roles");
        let entry = Entry {
            kind: Kind::Role,
            path: directory.join(format!("{name}.md")),
            doc,
            checks: Vec::new(),
            hosting: None,
            closed: false,
            pack: None,
            source_link: None,
            directory_kind: None,
            command_approvals: Vec::new(),
            repo_roles: Vec::new(),
        };
        if entry.path.try_exists()? {
            let mut tmp = tempfile::Builder::new()
                .prefix("default-")
                .suffix(".md")
                .tempfile_in(directory)?;
            tmp.write_all(content.as_bytes())?;
            tmp.keep()?;
        } else {
            entry.write(true)?;
        }
    }
    fs::write(marker, "")?;
    Ok(installed)
}

#[derive(Clone)]
pub struct Catalog {
    root: PathBuf,
    pub(crate) complete_scan: bool,
    entries: BTreeMap<String, Entry>,
    synthetic_repo_roles: BTreeMap<String, String>,
    links: BTreeMap<String, LinkRecord>,
    pub(crate) links_problem: Option<String>,
}

struct CommittedFile {
    path: PathBuf,
    snapshot: FileSnapshot,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct FileSnapshot {
    previous: Option<Vec<u8>>,
    mode: Option<u32>,
}

impl FileSnapshot {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let previous = match fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            previous,
            mode: file_mode(path)?,
        })
    }

    pub(crate) fn restore(&self, path: &Path) -> Result<()> {
        match &self.previous {
            Some(bytes) => write_bytes_with_mode(path, bytes, self.mode),
            None => match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
            },
        }
    }
}

#[derive(Default)]
pub(crate) struct ConfigCommit {
    files: Vec<CommittedFile>,
}

impl ConfigCommit {
    fn change(&mut self, path: &Path, apply: impl FnOnce(bool) -> Result<()>) -> Result<()> {
        let snapshot = FileSnapshot::read(path)?;
        apply(snapshot.previous.is_none())?;
        self.files.push(CommittedFile {
            path: path.to_owned(),
            snapshot,
        });
        Ok(())
    }

    pub(crate) fn revert(self, failure: Fault) -> Fault {
        match self.rollback() {
            Ok(()) => failure,
            Err(error) => anyhow::anyhow!(
                "{}. Failed to restore written configuration: {error:#}",
                failure.message
            )
            .into(),
        }
    }

    pub(crate) fn rollback(self) -> Result<()> {
        let mut first_error = None;
        for file in self.files.into_iter().rev() {
            if let Err(error) = file.snapshot.restore(&file.path) {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

fn input<T: DeserializeOwned>(value: &Value) -> Result<T, Fault> {
    serde_json::from_value(value.clone()).map_err(|e| Fault::invalid(e.to_string()))
}

impl Catalog {
    pub fn empty(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            complete_scan: true,
            entries: BTreeMap::new(),
            synthetic_repo_roles: BTreeMap::new(),
            links: BTreeMap::new(),
            links_problem: None,
        }
    }
    pub fn read(root: &Path) -> Result<Self, Fault> {
        let (catalog, problem) = Self::scan(root)?;
        problem.map_or(Ok(catalog), Err)
    }

    pub fn scan(root: &Path) -> Result<(Self, Option<Fault>)> {
        let mut catalog = Self::empty(root);
        let index_path = links_path(root);
        let state_path = links_state_path(root);
        if index_path.exists() && !state_path.exists() {
            let _ = fs::write(&state_path, b"");
        }
        match read_links(root) {
            Ok(links) => catalog.links = links,
            Err(message) => catalog.links_problem = Some(message),
        }
        let mut problem = None;
        let mut duplicate_ids = std::collections::BTreeSet::new();
        for &kind in Kind::ALL {
            let directory = root.join(kind.directory());
            fs::create_dir_all(&directory)?;
            for file in fs::read_dir(directory)? {
                let file = file?;
                let path = file.path();
                if path.extension().and_then(|s| s.to_str()) != Some(kind.extension()) {
                    continue;
                }
                let metadata = file.file_type()?;
                if !metadata.is_file() {
                    continue;
                }
                let mut entry = match Entry::read(kind, &path) {
                    Ok(entry) => entry,
                    Err(error) => {
                        problem.get_or_insert_with(|| {
                            Fault::invalid(format!("Reading {}: {error:#}", path.display()))
                                .at(&format!("{}:", kind.prefix()))
                        });
                        continue;
                    }
                };
                let id = entry.doc.id.clone();
                if let Some(record) = catalog.take_legacy_link(&entry) {
                    catalog.links.insert(id.clone(), record);
                }
                entry.source_link = catalog
                    .links
                    .get(&id)
                    .map(|record| link_status(record, &path));
                if duplicate_ids.contains(&id) {
                    continue;
                }
                if catalog.entries.insert(id.clone(), entry).is_some() {
                    catalog.entries.remove(&id);
                    problem.get_or_insert_with(|| {
                        Fault::invalid(format!("Duplicate configuration ID {id}")).at(&id)
                    });
                    duplicate_ids.insert(id);
                }
            }
        }
        let repo_projects = catalog
            .entries
            .values()
            .filter(|entry| entry.kind == Kind::Project)
            .filter_map(|entry| {
                entry.doc.repo_config.as_ref().and_then(|binding| {
                    repo::manifest(&binding.files)
                        .ok()
                        .map(|manifest| (entry.doc.id.clone(), manifest, binding.clone()))
                })
            })
            .collect::<Vec<_>>();
        for (id, manifest, binding) in repo_projects {
            catalog.ensure_repo_roles(&id, &manifest, &binding);
        }
        let project_ids = catalog
            .entries
            .values()
            .filter(|entry| entry.kind == Kind::Project && entry.doc.repo_config.is_some())
            .map(|entry| entry.doc.id.clone())
            .collect::<Vec<_>>();
        for id in project_ids {
            if let Ok(statuses) = catalog.repo_role_statuses(&id)
                && let Some(entry) = catalog.entries.get_mut(&id)
            {
                entry.repo_roles = statuses;
            }
        }
        catalog.complete_scan = problem.is_none();
        Ok((catalog, problem))
    }

    fn take_legacy_link(&mut self, entry: &Entry) -> Option<LinkRecord> {
        if let Some(record) = self.links.remove(entry.path.to_string_lossy().as_ref()) {
            return Some(record);
        }
        let (_, suffix) = entry.doc.id.split_once(':')?;
        if suffix.len() != 32 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let original = entry
            .path
            .with_file_name(format!("{suffix}.{}", entry.kind.extension()));
        let key = original.to_str()?;
        if self.links.contains_key(key) && !original.try_exists().ok()? {
            return self.links.remove(key);
        }
        None
    }

    pub fn preview_import(&self, source: &ImportSource) -> Result<Vec<ImportCandidate>, Fault> {
        let files = markdown_files(Path::new(&source.path))
            .map_err(|error| Fault::invalid(error.to_string()))?;
        files
            .into_iter()
            .map(|path| {
                let text = fs::read_to_string(&path).map_err(|error| {
                    Fault::invalid(format!("Failed to read {}: {error}", path.display()))
                })?;
                let source = ImportSource {
                    machine_id: source.machine_id.clone(),
                    path: path.to_string_lossy().into_owned(),
                    content: None,
                };
                Ok(candidate(source, &text, true))
            })
            .collect()
    }

    pub fn preview_copies(&self, files: Vec<(ImportSource, String)>) -> Vec<ImportCandidate> {
        files
            .into_iter()
            .map(|(source, text)| candidate(source, &text, false))
            .collect()
    }

    pub fn import(&mut self, input: &ApplyImport) -> Result<EntityKey, Fault> {
        let source_path = Path::new(&input.source.path);
        check(source_path.is_absolute(), "Import path must be absolute")?;
        self.check_links_for(input)?;
        import_source(source_path).map_err(|error| Fault::invalid(error.to_string()))?;
        check(
            !is_config_path(&self.root, source_path),
            "Cannot reimport files from the Troupe configuration directory",
        )?;
        let original_content = fs::read_to_string(source_path)
            .map_err(|error| Fault::invalid(format!("Cannot read import file: {error}")))?;
        self.apply_import(input, original_content)
    }

    pub fn import_copy(
        &mut self,
        input: &ApplyImport,
        original: String,
    ) -> Result<EntityKey, Fault> {
        check(matches!(input.mode, ImportMode::Copy), REMOTE_COPY_ONLY)?;
        self.check_links_for(input)?;
        self.apply_import(input, original)
    }

    fn check_links_for(&self, input: &ApplyImport) -> Result<(), Fault> {
        let modifies_links = matches!(input.mode, ImportMode::Link)
            || matches!(&input.target, ImportTarget::ProjectRules { .. });
        if modifies_links && let Some(message) = &self.links_problem {
            return Err(Fault::invalid(message.clone()));
        }
        Ok(())
    }

    fn apply_import(
        &mut self,
        input: &ApplyImport,
        original_content: String,
    ) -> Result<EntityKey, Fault> {
        let source_path = Path::new(&input.source.path);
        let content = replace_paths(original_content.clone(), &input.path_replacements);
        let link = matches!(input.mode, ImportMode::Link);
        match &input.target {
            ImportTarget::Role { name } => {
                check(!name.trim().is_empty(), "Role name cannot be empty")?;
                let config = json!({
                    "name": name,
                    "instructions": content,
                    "writesCode": imported_writes_code(name),
                });
                let entry = self.new_entry(Kind::Role, None, config)?;
                let key = EntityKey::Role {
                    id: RoleId(entry.doc.id.clone()),
                };
                if link {
                    self.install_link(entry, source_path, &original_content)?;
                } else {
                    self.save(entry, true, &Selections::new(), true)?;
                }
                Ok(key)
            }
            ImportTarget::ProjectRules { project_id } => {
                let mut entry = self.get(Kind::Project, &project_id.0)?.clone();
                check(
                    entry.doc.repo_config.is_none(),
                    "Edit Project rules in .troupe instead of importing a local link",
                )?;
                let previous_content = entry.body_bytes()?;
                entry.doc.config["rules"] = Value::String(content);
                if link {
                    self.install_link(entry, source_path, &original_content)?;
                } else {
                    entry.source_link = None;
                    self.validate_candidate(&entry)?;
                    self.detach_link(&entry, &previous_content)?;
                    self.save(entry, false, &Selections::new(), true)?;
                }
                Ok(EntityKey::Project {
                    id: ProjectId(project_id.0.clone()),
                })
            }
        }
    }

    fn validate_candidate(&mut self, entry: &Entry) -> Result<(), Fault> {
        let id = entry.doc.id.clone();
        let previous = self.entries.insert(id.clone(), entry.clone());
        let result = self
            .validate_entry(&self.entries[&id], true, &Selections::new())
            .and_then(|_| self.validate_changes(|candidate| candidate.doc.id == id));
        match previous {
            Some(previous) => {
                self.entries.insert(id, previous);
            }
            None => {
                self.entries.remove(&id);
            }
        }
        result
    }

    fn detach_link(&mut self, entry: &Entry, body: &[u8]) -> Result<(), Fault> {
        if let Some(record) = self.links.remove(&entry.doc.id) {
            restore_link(&record, &entry.path, body)?;
            self.persist_links()
                .map_err(|e| Fault::invalid(e.to_string()))?;
        }
        Ok(())
    }

    pub(crate) fn detach_project_rules_link_with_body(
        &mut self,
        id: &str,
        body: &[u8],
    ) -> Result<(), Fault> {
        let entry = self.get(Kind::Project, id)?.clone();
        let Some(record) = self.links.get(id).cloned() else {
            return Ok(());
        };
        self.links.remove(id);
        if let Err(error) = self.persist_links() {
            self.links.insert(id.to_owned(), record);
            return Err(Fault::invalid(error.to_string()));
        }
        let source = Path::new(&record.original_path);
        let intact = linked_target(source)
            .is_some_and(|target| target == entry.path || target == Path::new(&record.target_path));
        if intact
            && let Err(error) = (|| -> Result<()> {
                write_bytes(source, body)?;
                Ok(())
            })()
        {
            self.links.insert(id.to_owned(), record);
            let _ = self.persist_links();
            return Err(Fault::from(error));
        }
        if let Some(entry) = self.entries.get_mut(id) {
            entry.source_link = None;
        }
        Ok(())
    }

    fn new_entry(
        &self,
        kind: Kind,
        project_id: Option<String>,
        config: Value,
    ) -> Result<Entry, Fault> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|error| {
            Fault::invalid(format!("Cannot generate configuration ID: {error}"))
        })?;
        let suffix = u128::from_be_bytes(bytes);
        Ok(Entry {
            kind,
            path: self
                .root
                .join(kind.directory())
                .join(format!("{suffix:032x}.{}", kind.extension())),
            doc: Document {
                id: format!("{}:{suffix:032x}", kind.prefix()),
                project_id,
                repo_config: None,
                config,
            },
            checks: Vec::new(),
            hosting: None,
            closed: false,
            pack: None,
            source_link: None,
            directory_kind: None,
            command_approvals: Vec::new(),
            repo_roles: Vec::new(),
        })
    }

    fn install_link(
        &mut self,
        mut entry: Entry,
        source: &Path,
        original: &str,
    ) -> Result<(), Fault> {
        self.validate_candidate(&entry)?;
        import_source(source).map_err(|e| Fault::invalid(e.to_string()))?;
        let previous = self.entries.get(&entry.doc.id);
        let record = LinkRecord {
            original_path: source.to_string_lossy().into_owned(),
            target_path: entry.path.to_string_lossy().into_owned(),
        };
        let old_record = self.links.insert(entry.doc.id.clone(), record.clone());
        let old_symlink = old_record
            .as_ref()
            .filter(|old| Path::new(&old.original_path).is_symlink());
        self.persist_links()
            .map_err(|e| Fault::invalid(e.to_string()))?;
        let apply = || -> Result<()> {
            entry.write(previous.is_none())?;
            let attach = || -> Result<()> {
                replace_with_symlink(source, &entry.path)?;
                if let (Some(old), Some(previous)) = (old_symlink, previous)
                    && let Err(e) = restore_link(old, &entry.path, &previous.body_bytes()?)
                {
                    write_bytes(source, original.as_bytes())
                        .context("Cannot restore import source")?;
                    return Err(e);
                }
                Ok(())
            };
            if let Err(error) = attach() {
                if let Some(previous) = previous {
                    previous
                        .write(false)
                        .context("Cannot restore Project rules")?;
                } else {
                    fs::remove_file(&entry.path).context("Cannot roll back new Role")?;
                }
                return Err(error);
            }
            Ok(())
        };
        if let Err(error) = apply() {
            self.links.remove(&entry.doc.id);
            if let Some(old) = old_record {
                self.links.insert(entry.doc.id.clone(), old);
            }
            self.persist_links().map_err(|rollback| {
                Fault::invalid(format!(
                    "{error}. Failed to restore link record: {rollback}"
                ))
            })?;
            return Err(Fault::invalid(format!(
                "Failed to create import link: {error:#}"
            )));
        }
        entry.source_link = Some(link_status(&record, &entry.path));
        self.entries.insert(entry.doc.id.clone(), entry);
        Ok(())
    }

    fn persist_links(&self) -> Result<()> {
        let mut tmp = NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer_pretty(&mut tmp, &self.links)?;
        writeln!(tmp)?;
        tmp.as_file().sync_all()?;
        let marker = links_state_path(&self.root);
        if !marker.is_file() {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(marker)?;
        }
        tmp.persist(links_path(&self.root))?;
        Ok(())
    }
    pub fn entities(&self) -> impl Iterator<Item = Result<(&str, Entity)>> {
        self.entries
            .iter()
            .filter(|(id, _)| !self.synthetic_repo_roles.contains_key(*id))
            .map(|(id, e)| Ok((id.as_str(), e.entity()?)))
    }
    pub fn fill_snapshot(&self, snapshot: &mut Snapshot) -> Result<()> {
        for row in self.entities() {
            match row?.1 {
                Entity::Project { value } => snapshot.projects.push(value),
                Entity::Manager { value } => snapshot.managers.push(value),
                Entity::Team { value } => snapshot.teams.push(value),
                Entity::Role { value } => snapshot.roles.push(value),
                Entity::CliProfile { value } => snapshot.cli_profiles.push(value),
                Entity::Plugin { value } => snapshot.plugins.push(value),
                Entity::SkillPack { value } => snapshot.skill_packs.push(value),
                Entity::MachineProfile { value } => snapshot.machine_profiles.push(value),
                _ => unreachable!("unexpected configuration kind"),
            }
        }
        Ok(())
    }

    pub fn restore_checks(&mut self, db: &rusqlite::Connection, local: Option<&str>) -> Result<()> {
        for entry in self
            .entries
            .values_mut()
            .filter(|e| e.kind == Kind::Project)
        {
            entry.closed = false;
            let config: troupe_contract::config::ProjectConfig =
                serde_json::from_value(entry.doc.config.clone())?;
            entry.command_approvals = repo::commands::reconcile(
                db,
                &entry.doc.id,
                entry.doc.repo_config.as_ref().map(|_| &config),
            )?;
            entry.directory_kind = match (
                primary_repository(&config),
                crate::db::machine_core(db, &config.primary_machine_id)?,
            ) {
                (Some(repo), Some(core)) => {
                    crate::db::cached_directory_kind(db, &core, Path::new(&repo.path))?
                        .and_then(crate::prepare::DirectoryKind::existing)
                }
                _ => None,
            };
        }
        for entry in self.entries.values_mut().filter(|e| e.kind == Kind::Plugin) {
            entry.checks.clear();
        }
        let project_ids = self
            .entries
            .values()
            .filter(|entry| entry.kind == Kind::Project && entry.doc.repo_config.is_some())
            .map(|entry| entry.doc.id.clone())
            .collect::<Vec<_>>();
        for id in project_ids {
            let statuses = self
                .repo_role_statuses(&id)
                .map_err(|error| anyhow::anyhow!(error.message))?;
            if let Some(entry) = self.entries.get_mut(&id) {
                entry.repo_roles = statuses;
            }
        }
        let mut closed = db.prepare("SELECT project_id FROM project_closed")?;
        for id in closed.query_map([], |row| row.get::<_, String>(0))? {
            if let Some(entry) = self.entries.get_mut(&id?) {
                entry.closed = true;
            }
        }
        let mut hosting = db.prepare("SELECT project,url,access FROM project_hosting")?;
        let mut rows = hosting.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(entry) = self.entries.get_mut(&row.get::<_, String>(0)?) {
                entry.hosting = Some((row.get(1)?, row.get(2)?));
            }
        }
        let mut query = db.prepare(
            "SELECT plugin,config,result FROM plugin_checks ORDER BY plugin,machine,cli",
        )?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            if let Some(entry) = self.entries.get_mut(&id)
                && entry.doc.config == serde_json::from_str::<Value>(&row.get::<_, String>(1)?)?
            {
                entry
                    .checks
                    .push(serde_json::from_str(&row.get::<_, String>(2)?)?);
            }
        }
        self.restore_skill_packs(db, local)
    }
    pub fn plugin(&self, id: &str) -> Result<troupe_contract::domain::Plugin, Fault> {
        match self.get(Kind::Plugin, id)?.entity()? {
            Entity::Plugin { value } => Ok(value),
            _ => unreachable!(),
        }
    }
    pub fn plugins(&self) -> Result<Vec<troupe_contract::domain::Plugin>> {
        self.entries
            .values()
            .filter(|entry| entry.kind == Kind::Plugin)
            .map(|entry| match entry.entity()? {
                Entity::Plugin { value } => Ok(value),
                _ => unreachable!(),
            })
            .collect()
    }

    pub(crate) fn project_managers(&self, project: &ProjectId) -> Result<Vec<Manager>, Fault> {
        self.entries
            .values()
            .filter(|entry| {
                entry.kind == Kind::Manager && entry.doc.project_id.as_ref() == Some(&project.0)
            })
            .map(|entry| self.manager(&entry.doc.id))
            .collect()
    }

    pub fn manager(&self, id: &str) -> Result<Manager, Fault> {
        match self.get(Kind::Manager, id)?.entity()? {
            Entity::Manager { value } => Ok(value),
            _ => unreachable!(),
        }
    }

    pub fn project(&self, id: &str) -> Result<Project, Fault> {
        match self.get(Kind::Project, id)?.entity()? {
            Entity::Project { value } => Ok(value),
            _ => unreachable!(),
        }
    }

    pub(crate) fn get_project_rules_bytes(&self, id: &str) -> Result<Vec<u8>, Fault> {
        self.get(Kind::Project, id)?
            .body_bytes()
            .map_err(Fault::from)
    }

    pub(crate) fn project_related_ids(&self, id: &str) -> Vec<String> {
        self.entries
            .values()
            .filter(|entry| entry.doc.id == id || entry.doc.project_id.as_deref() == Some(id))
            .map(|entry| entry.doc.id.clone())
            .collect()
    }

    pub(crate) fn is_project_open(&self, id: &str) -> bool {
        self.get(Kind::Project, id).is_ok_and(|entry| !entry.closed)
    }

    pub(crate) fn require_open_project(&self, id: &str) -> Result<Project, Fault> {
        let project = self.project(id)?;
        if project.closed {
            return Err(Fault::invalid("Reopen the closed Project first".into()));
        }
        Ok(project)
    }

    pub fn team(&self, id: &str) -> Result<Team, Fault> {
        match self.get(Kind::Team, id)?.entity()? {
            Entity::Team { value } => Ok(value),
            _ => unreachable!(),
        }
    }

    pub fn profile(&self, id: &str) -> Result<troupe_contract::domain::CliProfile, Fault> {
        match self.get(Kind::CliProfile, id)?.entity()? {
            Entity::CliProfile { value } => Ok(value),
            _ => unreachable!(),
        }
    }

    pub fn role(&self, id: &str) -> Result<troupe_contract::domain::Role, Fault> {
        match self.get(Kind::Role, id)?.entity()? {
            Entity::Role { value } => Ok(value),
            _ => unreachable!(),
        }
    }

    pub fn freeze_team(&self, team_id: &str, project_id: &str) -> Result<FrozenTeam, Fault> {
        let entry = self.get(Kind::Team, team_id)?;
        self.check_owner(entry, project_id)?;
        let project = self.get(Kind::Project, project_id)?;
        let mut team = self.team(team_id)?;
        let mut roles = Vec::new();
        let mut members = Vec::new();
        let mut profiles = std::collections::BTreeMap::new();
        for (member, raw) in team.config.roles.iter().zip(entry.members()) {
            if let Some(role) = self.unresolved_repo_role(project_id, &member.role_id.0)? {
                if member.count > 0 {
                    return Err(Fault::invalid(format!(
                        "Resolve repository Role '{role}' with Create global, Bind existing, or Project only before launching"
                    )));
                }
                continue;
            }
            let role = self.get(Kind::Role, &member.role_id.0)?;
            resolve(role, raw, Some(project))?;
            let Entity::Role { value: mut role } = role.entity()? else {
                unreachable!()
            };
            role.config.writes_code &= self.writes_code(project, team_id, &member.role_id.0)?;
            members.push(member.clone());
            roles.push(role);
            for profile_id in &member.cli_order {
                let profile = match self.get(Kind::CliProfile, &profile_id.0)?.entity()? {
                    Entity::CliProfile { value } => value,
                    _ => unreachable!(),
                };
                profiles.insert(profile.id.0.clone(), profile);
            }
        }
        team.config.roles = members;
        Ok(FrozenTeam {
            project_rules: project.doc.repo_config.as_ref().map(|_| {
                project.doc.config["rules"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned()
            }),
            team,
            roles,
            cli_profiles: profiles.into_values().collect(),
        })
    }
    pub(crate) fn project_board_path(&self, id: &str) -> PathBuf {
        let filename = id.replace('%', "%25").replace('/', "%2F");
        self.root
            .join("project-boards")
            .join(format!("{filename}.json"))
    }

    pub fn omit(&mut self, id: &str) -> bool {
        self.complete_scan = false;
        self.entries.remove(id).is_some()
    }
    fn get(&self, kind: Kind, id: &str) -> Result<&Entry, Fault> {
        self.entries
            .get(id)
            .filter(|e| e.kind == kind)
            .ok_or_else(|| Fault::missing(id))
    }
    pub fn prepare_delete(&mut self, kind: Kind, id: &str) -> Result<(), Fault> {
        if matches!(kind, Kind::Role | Kind::Project)
            && let Some(message) = &self.links_problem
        {
            return Err(Fault::invalid(message.clone()));
        }
        self.get(kind, id)?;
        self.entries.remove(id);
        self.validate_entries()
    }

    pub(crate) fn prepare_project_delete(&mut self, id: &str) -> Result<Vec<String>, Fault> {
        let mut removed = Vec::new();
        self.entries.retain(|key, entry| {
            if matches!(entry.kind, Kind::Manager | Kind::Team)
                && entry.doc.project_id.as_deref() == Some(id)
            {
                removed.push(key.clone());
                return false;
            }
            true
        });
        self.prepare_delete(Kind::Project, id)?;
        removed.push(id.to_owned());
        Ok(removed)
    }

    pub(crate) fn delete_project(&mut self, id: &str) -> Result<ConfigCommit, Fault> {
        let previous = self.clone();
        let removed = self.prepare_project_delete(id)?;
        let project = previous.get(Kind::Project, id)?;
        if project.source_link.is_some() {
            self.detach_link(project, &project.body_bytes()?)?;
        }
        self.commit_changes(&previous, &removed)
    }
    pub(crate) fn changed_paths(
        &self,
        previous: &Catalog,
        ids: &[String],
    ) -> Result<Vec<PathBuf>, Fault> {
        ids.iter()
            .map(|id| {
                self.entries
                    .get(id)
                    .or_else(|| previous.entries.get(id))
                    .map(|entry| entry.path.clone())
                    .ok_or_else(|| Fault::missing(id))
            })
            .collect()
    }

    pub(crate) fn commit_changes(
        &self,
        previous: &Catalog,
        changed_ids: &[String],
    ) -> Result<ConfigCommit, Fault> {
        let mut commit = ConfigCommit::default();
        let mut seen = BTreeSet::new();
        for id in changed_ids {
            if !seen.insert(id) {
                continue;
            }
            let result = if let Some(entry) = self.entries.get(id) {
                commit.change(&entry.path, |new| entry.write(new))
            } else if let Some(entry) = previous.entries.get(id) {
                commit.change(&entry.path, |_| Ok(fs::remove_file(&entry.path)?))
            } else {
                return Err(commit.revert(Fault::missing(id)));
            };
            if let Err(error) = result {
                return Err(commit.revert(error.into()));
            }
        }
        Ok(commit)
    }

    pub fn run(&mut self, kind: Kind, operation: &str, args: &Value) -> Result<Value, Fault> {
        self.run_with_persistence(kind, operation, args, true)
    }

    pub(crate) fn run_without_write(
        &mut self,
        kind: Kind,
        operation: &str,
        args: &Value,
    ) -> Result<Value, Fault> {
        self.run_with_persistence(kind, operation, args, false)
    }

    pub(crate) fn stage_repo_role(
        &mut self,
        id: &str,
        name: &str,
        writes_code: bool,
    ) -> Result<(), Fault> {
        check(
            id.starts_with("role:") && !id[5..].is_empty(),
            "Invalid repository Role ID",
        )?;
        check(
            !self.entries.contains_key(id),
            format!("Role {id} already exists"),
        )?;
        let mut entry = self.new_entry(
            Kind::Role,
            None,
            json!({"name": name, "instructions": "", "writesCode": writes_code}),
        )?;
        entry.doc.id = id.to_owned();
        self.entries.insert(id.to_owned(), entry);
        if let Err(error) = self.validate_entry(
            self.entries.get(id).expect("staged repository Role"),
            true,
            &Selections::new(),
        ) {
            self.entries.remove(id);
            return Err(error);
        }
        Ok(())
    }

    fn run_with_persistence(
        &mut self,
        kind: Kind,
        operation: &str,
        args: &Value,
        persist: bool,
    ) -> Result<Value, Fault> {
        match operation {
            "list" => {
                let _: Empty = input(args)?;
                let rows = self
                    .entries
                    .values()
                    .filter(|e| {
                        e.kind == kind && !self.synthetic_repo_roles.contains_key(&e.doc.id)
                    })
                    .map(Entry::value)
                    .collect::<Result<Vec<_>>>()?;
                Ok(json!(rows))
            }
            "get" => {
                let args: ById<String> = input(args)?;
                let entry = self.get(kind, &args.id)?.clone();
                Ok(entry.value()?)
            }
            "delete" => {
                let args: ById<String> = input(args)?;
                let entry = self.get(kind, &args.id)?.clone();
                if !persist {
                    self.prepare_delete(kind, &args.id)?;
                    return Ok(Value::Null);
                }
                self.prepare_delete(kind, &args.id)?;
                if entry.source_link.is_some() {
                    self.detach_link(&entry, &entry.body_bytes()?)?;
                }
                fs::remove_file(&entry.path).map_err(anyhow::Error::from)?;
                Ok(Value::Null)
            }
            "resolveRole" if kind == Kind::Team => {
                let args: ResolveTeamRole = input(args)?;
                let team = self.get(kind, &args.team_id.0)?;
                let project = self.get(Kind::Project, &args.project_id.0)?;
                self.check_owner(team, &project.doc.id)?;
                let member = team
                    .members()
                    .iter()
                    .find(|m| m["roleId"] == args.role_id.0)
                    .ok_or_else(|| Fault::invalid("Role does not belong to this Team".into()))?;
                let role = self.get(Kind::Role, &args.role_id.0)?;
                Ok(json!(resolve(role, member, Some(project))?))
            }
            "update" => {
                let mut args: Update<String, Value> =
                    if matches!(kind, Kind::Project | Kind::Team | Kind::Manager) {
                        let update: troupe_contract::repo_config::RepoConfigUpdate<String, Value> =
                            input(args)?;
                        if let Some(expected) = update.expected_repo_config_fingerprint
                            && (kind != Kind::Project
                                || repo::shared_project_changed(
                                    &self.get(kind, &update.id)?.doc.config,
                                    &update.config,
                                ))
                            && self
                                .repo_project_id(&update.id)
                                .as_deref()
                                .and_then(|id| self.repo_files(id))
                                .is_none_or(|files| repo::fingerprint(files) != expected)
                        {
                            return Err(repo::conflict(0));
                        }
                        Update {
                            id: update.id,
                            config: update.config,
                        }
                    } else {
                        input(args)?
                    };
                let mut entry = self.get(kind, &args.id)?.clone();
                if kind == Kind::Project
                    && let Some(config) = args.config.as_object_mut()
                    && !config.contains_key("machineCommands")
                    && let Some(commands) = entry.doc.config["machineCommands"].as_object()
                    && let Some(primary) = config.get("primaryMachineId").and_then(Value::as_str)
                {
                    let mut secondary = commands.clone();
                    if entry.doc.repo_config.is_none() {
                        secondary.remove(primary);
                    }
                    config.insert("machineCommands".into(), Value::Object(secondary));
                }
                if kind == Kind::Plugin
                    && entry.doc.config["auth"]["kind"] == "oauth"
                    && (args.config["auth"]["kind"] != "oauth"
                        || entry.doc.config["endpoint"]["url"] != args.config["endpoint"]["url"])
                {
                    return Err(Fault::invalid(
                        "Create a new Plugin to change the registered OAuth address or authentication method".into(),
                    ));
                }
                if entry.doc.config != args.config {
                    entry.checks.clear();
                }
                let kept = entry.selections();
                entry.doc.config = args.config;
                self.save(entry, false, &kept, persist)
            }
            "create" => {
                let (owner, config) = match kind {
                    Kind::Manager => {
                        let a: NewManager = input(args)?;
                        (Some(a.project_id.0), json!(a.config))
                    }
                    Kind::Team => {
                        let a: NewTeam = input(args)?;
                        (Some(a.project_id.0), json!(a.config))
                    }
                    _ => (None, args.clone()),
                };
                self.create_with_persistence(kind, owner, config, persist)
            }
            _ => Err((-32601, "Method not implemented").into()),
        }
    }
    fn check_owner(&self, team: &Entry, project: &str) -> Result<(), Fault> {
        if team.doc.project_id.as_deref() != Some(project) {
            return Err(Fault::invalid("Team belongs to another Project".into()));
        }
        Ok(())
    }

    fn validate_entry(
        &self,
        entry: &Entry,
        require_existing: bool,
        kept: &Selections,
    ) -> Result<(), Fault> {
        let reference = |kind: Kind, id: &str| -> Result<Option<&Entry>, Fault> {
            if !id
                .split_once(':')
                .is_some_and(|(prefix, suffix)| prefix == kind.prefix() && !suffix.is_empty())
            {
                return Err(Fault::invalid(format!("Invalid ID type {id}")));
            }
            let result = self.entries.get(id);
            if require_existing && result.is_none() {
                return Err(Fault::missing(id));
            }
            Ok(result)
        };
        if let Some(owner) = &entry.doc.project_id {
            reference(Kind::Project, owner)?;
        }
        let order = |config: &Value| -> Result<(), Fault> {
            let profiles = config["cliOrder"]
                .as_array()
                .filter(|v| (1..=5).contains(&v.len()))
                .ok_or_else(|| Fault::invalid("CLI order requires 1 to 5 entries".into()))?;
            for profile in profiles {
                reference(Kind::CliProfile, profile.as_str().unwrap_or(""))?;
            }
            Ok(())
        };
        let valid_machine_id = |id: &str| {
            id.strip_prefix("machine:")
                .is_some_and(|suffix| !suffix.is_empty())
        };
        let cfg = &entry.doc.config;
        match entry.kind {
            Kind::Plugin => {
                let config = input(cfg)?;
                crate::plugin::validate(&config)?;
                if let troupe_contract::config::RoleScope::Selected { role_ids } = &config.roles {
                    for role in role_ids {
                        if role.0 != "role:manager" {
                            reference(Kind::Role, &role.0)?;
                        }
                    }
                }
            }
            Kind::SkillPack => {
                let config: troupe_contract::config::SkillPackConfig = input(cfg)?;
                crate::skill_pack::validate_source(&config.source).map_err(Fault::invalid)?;
            }
            Kind::MachineProfile => {
                for selection in cfg["skills"].as_array().into_iter().flatten() {
                    reference(Kind::SkillPack, selection["packId"].as_str().unwrap_or(""))?;
                }
            }
            Kind::Team => {
                check(
                    entry.doc.project_id.is_some(),
                    "A Team must belong to a Project",
                )?;
                let mut seen = std::collections::BTreeSet::new();
                for member in entry.members() {
                    let id = member["roleId"].as_str().unwrap_or("");
                    reference(Kind::Role, id)?;
                    if !seen.insert(id) {
                        return Err(Fault::invalid("Duplicate Role in Team".into()));
                    }
                    order(member)?;
                    for selection in member["skills"].as_array().into_iter().flatten() {
                        if kept.contains(&choice_key(member, selection)) {
                            continue;
                        }
                        reference(Kind::SkillPack, selection["packId"].as_str().unwrap_or(""))?;
                    }
                }
            }
            Kind::Manager => {
                if let Some(team) =
                    reference(Kind::Team, cfg["defaultTeamId"].as_str().unwrap_or(""))?
                {
                    self.check_owner(team, entry.doc.project_id.as_deref().unwrap_or(""))?;
                }
                order(cfg)?;
            }
            Kind::CliProfile => {
                if let Some(id) = cfg.get("machineId").and_then(Value::as_str)
                    && !valid_machine_id(id)
                {
                    return Err(Fault::invalid(format!(
                        "Invalid Machine ID {id} in CLI Profile"
                    )));
                }
            }
            Kind::Project => {
                if cfg["name"]
                    .as_str()
                    .is_none_or(|name| name.trim().is_empty())
                {
                    return Err(Fault::invalid("Project name cannot be empty".into()));
                }
                let mut machines = std::collections::BTreeSet::new();
                for repo in cfg["repositories"].as_array().into_iter().flatten() {
                    let id = repo["machineId"].as_str().unwrap_or("");
                    if !valid_machine_id(id) || !machines.insert(id) {
                        return Err(Fault::invalid(format!(
                            "Invalid or duplicate repository Machine ID {id}"
                        )));
                    }
                    if repo["path"]
                        .as_str()
                        .is_none_or(|path| path.trim().is_empty())
                    {
                        return Err(Fault::invalid("Repository path cannot be empty".into()));
                    }
                }
                let primary = cfg["primaryMachineId"].as_str().unwrap_or("");
                if !machines.contains(primary) {
                    return Err(Fault::invalid(
                        "Register a repository path for the primary Machine".into(),
                    ));
                }
                if let Some(commands) = cfg["machineCommands"].as_object() {
                    for machine in commands.keys() {
                        if !valid_machine_id(machine) {
                            return Err(Fault::invalid(format!(
                                "Invalid command Machine ID {machine}"
                            )));
                        }
                        if machine == primary
                            && (entry.doc.repo_config.is_none()
                                || commands[machine]["kind"] != "override")
                        {
                            return Err(Fault::invalid(
                                "Set primary Machine commands in the Project prepareCommand and cleanupCommand fields".into(),
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
    pub(crate) fn validate_entries(&self) -> Result<(), Fault> {
        for entry in self.entries.values() {
            self.validate_entry(entry, false, &Selections::new())
                .map_err(|e| e.at(&entry.doc.id))?;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), Fault> {
        self.validate_changes(|_| true)
    }

    pub(crate) fn validate_reload(&self, accepted: &Self) -> Result<(), Fault> {
        self.validate_changes(|entry| {
            accepted
                .entries
                .get(&entry.doc.id)
                .is_none_or(|old| old.doc != entry.doc)
        })
    }

    fn validate_changes(&self, changed: impl Fn(&Entry) -> bool) -> Result<(), Fault> {
        self.validate_entries()?;
        for team in self.entries.values().filter(|e| e.kind == Kind::Team) {
            let project = team
                .doc
                .project_id
                .as_ref()
                .and_then(|id| self.entries.get(id));
            for member in team.members() {
                let Some(role) = member["roleId"]
                    .as_str()
                    .and_then(|id| self.entries.get(id))
                else {
                    continue;
                };
                if changed(team) || project.is_some_and(&changed) || changed(role) {
                    resolve(role, member, project).map_err(|e| e.at(&team.doc.id))?;
                }
            }
        }
        Ok(())
    }
    fn create_with_persistence(
        &mut self,
        kind: Kind,
        project_id: Option<String>,
        config: Value,
        persist: bool,
    ) -> Result<Value, Fault> {
        let entry = self.new_entry(kind, project_id, config)?;
        self.save(entry, true, &Selections::new(), persist)
    }
    fn save(
        &mut self,
        entry: Entry,
        new: bool,
        kept: &Selections,
        persist: bool,
    ) -> Result<Value, Fault> {
        if entry.kind == Kind::CliProfile {
            let profile: troupe_contract::config::CliProfileConfig = input(&entry.doc.config)?;
            cli_flags::validate(&profile.cli, &profile.model, &profile.flags)?;
        }
        let value = entry.value().map_err(|e| Fault::invalid(e.to_string()))?;
        let id = entry.doc.id.clone();
        let previous = self.entries.insert(id.clone(), entry);
        let result = (|| {
            let entry = self.entries.get(&id).expect("saved entry is present");
            self.validate_entry(entry, true, kept)?;
            self.validate_changes(|candidate| candidate.doc.id == id)?;
            if entry.kind == Kind::Plugin {
                let plugins = self.plugins()?;
                for conflict in crate::plugin::conflicts(&plugins, None) {
                    if conflict.left.id.0 == id || conflict.right.id.0 == id {
                        return Err(Fault::invalid(format!(
                            "Plugins {} and {} on {} use variable {} with different credential files",
                            conflict.left.config.name,
                            conflict.right.config.name,
                            conflict.machine,
                            conflict.variable
                        )));
                    }
                }
            }
            if persist {
                entry.write(new)?;
            }
            Ok(value)
        })();
        if result.is_err() {
            match previous {
                Some(entry) => {
                    self.entries.insert(id, entry);
                }
                None => {
                    self.entries.remove(&id);
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_a_project_resolves_legacy_repository_on_its_primary_machine() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("legacy.md");
        let mut doc = json!({"id":"project:legacy","config":{
            "name":"Legacy","primaryMachineId":"machine:old","repository":"/srv/project"
        }});
        for repositories in [None, Some(json!([])), Some(Value::Null)] {
            if let Some(value) = repositories {
                doc["config"]["repositories"] = value;
            }
            fs::write(&path, format!("---\n{doc}\n---\n"))?;
            let value = Entry::read(Kind::Project, &path)?.value()?;
            assert_eq!(
                value["config"]["repositories"],
                json!([{"machineId":"machine:old","path":"/srv/project"}])
            );
        }
        Ok(())
    }

    #[test]
    fn resolve_orders_global_project_and_member_rules_and_skips_blank_layers() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = Catalog::empty(dir.path());
        let role = catalog
            .new_entry(Kind::Role, None, json!({"instructions":"Global"}))
            .unwrap();
        for (rules, overrides, expected) in [
            ("Project", "Member", "Global\n\nProject\n\nMember"),
            ("   ", "Member", "Global\n\nMember"),
            ("Project", "\n", "Global\n\nProject"),
            ("", "", "Global"),
        ] {
            let project = catalog
                .new_entry(Kind::Project, None, json!({"rules":rules}))
                .unwrap();
            assert_eq!(
                resolve(&role, &json!({"overrides":overrides}), Some(&project)).unwrap(),
                expected
            );
        }
        let project = catalog
            .new_entry(
                Kind::Project,
                None,
                json!({"rules":"## Prohibited actions\n- Publish"}),
            )
            .unwrap();
        let fault = resolve(
            &role,
            &json!({"overrides":"## Allowed actions\n- Publish"}),
            Some(&project),
        )
        .unwrap_err();
        assert_eq!(fault.code, 1001);
        assert_eq!(fault.data, Some(json!({"rule":"Publish"})));
    }

    #[test]
    fn cli_profile_rejects_managed_resume_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let mut catalog = Catalog::empty(dir.path());
        for cli in ["claude", "agy"] {
            for flag in ["-r", "-r=session", "--resume", "--resume=session"] {
                let config = json!({"cli":cli,"name":"test","model":"model","flags":[flag]});
                let error = catalog
                    .run_without_write(Kind::CliProfile, "create", &config)
                    .expect_err(
                        "Troupe manages Claude and Agy resume flags. Reject -r and --resume.",
                    );
                assert_eq!(error.code, -32602, "{cli} {flag}");
                assert!(
                    error.message.contains(flag.split('=').next().unwrap()),
                    "{cli} {flag}: {error:?}"
                );
            }
        }
    }
}
