use anyhow::{Context, Result, ensure};
use rustix::fs::{Access, Mode, OFlags, access, open};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use troupe_contract::{
    domain::DirectoryKind as EntryKind,
    params::{DirectoryEntry, DirectoryListResult, DirectoryShortcut},
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Plan {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub control_id: String,
    pub number: String,
    pub name: String,
    pub project_dir: String,
    pub core: String,
    pub repository: PathBuf,
    pub root: PathBuf,
    pub integration: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<String>,
    pub agents: Vec<String>,
    pub command: Option<String>,
    pub cleanup: Option<String>,
    #[serde(default)]
    pub plain_directory: bool,
}
impl Plan {
    pub fn branch(&self, agent: &str) -> String {
        format!("troupe/{agent}/{}-{}", self.number, self.name)
    }
    pub fn agent_worktree(&self, agent: &str) -> PathBuf {
        if self.plain_directory {
            self.repository.clone()
        } else {
            self.root
                .join(format!("{agent}-{}-{}", self.number, self.name))
        }
    }
    fn needs_prepare_checkout(&self) -> bool {
        self.agents.is_empty() && self.baseline.is_some() && self.command.is_some()
    }

    fn checkouts(&self) -> Vec<(PathBuf, Option<String>)> {
        if self.needs_prepare_checkout() {
            return vec![(self.root.join(format!("prepare-{}", self.number)), None)];
        }
        self.agents
            .iter()
            .map(|agent| (self.agent_worktree(agent), Some(self.branch(agent))))
            .collect()
    }

    fn matches_checkout(&self, path: &Path, branch: Option<&str>) -> Result<bool> {
        if !project_worktree(&self.repository, path)? {
            return Ok(false);
        }
        match branch {
            Some(branch) => {
                Ok(git_value(path, &["symbolic-ref", "HEAD"])? == format!("refs/heads/{branch}"))
            }
            None => Ok(current_branch(path)?.is_none()
                && self.baseline.as_deref() == Some(&git_value(path, &["rev-parse", "HEAD"])?)),
        }
    }
    pub fn branches(&self) -> Vec<String> {
        if self.plain_directory {
            Vec::new()
        } else {
            self.agents.iter().map(|a| self.branch(a)).collect()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DirectoryKind {
    Git,
    Plain,
    Missing,
}

impl DirectoryKind {
    pub fn existing(self) -> Option<troupe_contract::domain::DirectoryKind> {
        use troupe_contract::domain::DirectoryKind as Kind;
        match self {
            Self::Git => Some(Kind::Git),
            Self::Plain => Some(Kind::Plain),
            Self::Missing => None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryProbe {
    pub kind: DirectoryKind,
    pub branch: Option<String>,
    pub default_worktree_root: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dot_troupe: Option<serde_json::Value>,
}

fn validate_project_dir(project: &str) -> Result<()> {
    ensure!(
        matches!(
            Path::new(project)
                .components()
                .collect::<Vec<_>>()
                .as_slice(),
            [std::path::Component::Normal(_)]
        ),
        "invalid project directory"
    );
    Ok(())
}

fn default_worktree_root_in(data_dir: &Path, project_dir: &str) -> Result<PathBuf> {
    validate_project_dir(project_dir)?;
    Ok(data_dir.join("worktrees").join(project_dir))
}

pub fn default_worktree_root(project_dir: &str) -> Result<PathBuf> {
    default_worktree_root_in(&crate::machine_data()?, project_dir)
}

pub fn is_git_repository(directory: &Path) -> Result<bool> {
    if !directory.is_dir() {
        return Ok(false);
    }
    let out = repository_git(directory)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()?;
    Ok(out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true")
}

pub(super) fn invalid_branch_name(name: &str) -> bool {
    name.is_empty()
        || name == "HEAD"
        || name == "@"
        || name.starts_with('-')
        || name.contains("..")
        || name.contains("@{")
        || name.ends_with('.')
        || name.ends_with(".lock")
        || name.chars().any(|c| c.is_control() || c.is_whitespace())
        || name.contains(['~', '^', ':', '?', '*', '[', '\\', ' '])
        || name.split('/').any(|part| {
            part.is_empty()
                || part == "."
                || part == ".."
                || part.starts_with('.')
                || part.ends_with(".lock")
        })
}

pub fn current_branch(directory: &Path) -> Result<Option<String>> {
    let out = repository_git(directory)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()?;
    if !out.status.success() {
        return Ok(None);
    }
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((!branch.is_empty() && branch != "HEAD").then_some(branch))
}

pub fn probe_directory(directory: &Path, project_dir: &str) -> Result<DirectoryProbe> {
    let default_worktree_root = default_worktree_root(project_dir)?;
    let exists = match fs::metadata(directory) {
        Ok(metadata) => metadata.is_dir(),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            false
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("Failed to read directory {}", directory.display()));
        }
    };
    if !exists {
        return Ok(DirectoryProbe {
            kind: DirectoryKind::Missing,
            branch: None,
            default_worktree_root,
            dot_troupe: None,
        });
    }
    if is_git_repository(directory)? {
        return Ok(DirectoryProbe {
            kind: DirectoryKind::Git,
            branch: current_branch(directory)?,
            default_worktree_root,
            dot_troupe: None,
        });
    }
    Ok(DirectoryProbe {
        kind: DirectoryKind::Plain,
        branch: None,
        default_worktree_root,
        dot_troupe: None,
    })
}

fn read_dot_troupe(directory: &Path) -> Result<Option<serde_json::Value>> {
    match crate::config::repo::files::execute(directory, None) {
        crate::config::repo::files::Reply::Missing => Ok(None),
        crate::config::repo::files::Reply::Invalid(reason) => Ok(Some(json!({"error": reason}))),
        crate::config::repo::files::Reply::Loaded { files, .. } => {
            let config = crate::config::repo::manifest(&files)?;
            let pending = [
                config.prepare_command.as_deref(),
                config.cleanup_command.as_deref(),
            ]
            .into_iter()
            .filter(|command| command.is_some_and(|text| !text.trim().is_empty()))
            .count();
            let roles = config
                .roles
                .iter()
                .map(|role| {
                    json!({
                        "role": role.role,
                        "name": role.name,
                        "writesCode": role.writes_code,
                    })
                })
                .collect::<Vec<_>>();
            let role_count = roles.len();
            Ok(Some(json!({
                "name": config.name,
                "integrationBranch": config.integration_branch,
                "trackerUrl": config.tracker_url,
                "roles": roles,
                "roleCount": role_count,
                "hasRules": files.contains_key("rules.md"),
                "hasManager": files.contains_key("manager.md"),
                "hasDashboard": files.contains_key("dashboard.json"),
                "pendingCommandsCount": pending,
            })))
        }
        crate::config::repo::files::Reply::Changed
        | crate::config::repo::files::Reply::Saved
        | crate::config::repo::files::Reply::Created { .. }
        | crate::config::repo::files::Reply::Removed => Ok(Some(
            json!({"error": "Cannot inspect .troupe configuration"}),
        )),
    }
}

pub fn probe_directory_cli(
    directory: &Path,
    project_dir: &str,
    include_repo_config: bool,
) -> Result<()> {
    let mut probe = probe_directory(directory, project_dir)?;
    if include_repo_config && probe.kind.existing().is_some() {
        probe.dot_troupe = read_dot_troupe(directory)?;
    }
    println!("{}", serde_json::to_string(&probe)?);
    Ok(())
}

fn git_pointer(path: &Path, prefix: &str) -> Option<String> {
    const LIMIT: u64 = 8192;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let file = File::from(open(path, flags, Mode::empty()).ok()?);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text).ok()?;
    let value = text.trim_end_matches(['\r', '\n']).strip_prefix(prefix)?;
    (text.len() <= LIMIT as usize && !value.is_empty() && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn directory_entry(parent: &Path, name: String) -> DirectoryEntry {
    let path = parent.join(&name);
    let marker = path.join(".git");
    let (kind, git_dir) = match marker.metadata() {
        Ok(meta) if meta.is_dir() => (EntryKind::Git, Some(marker)),
        Ok(meta) if meta.is_file() => (
            EntryKind::Git,
            git_pointer(&marker, "gitdir: ").map(|dir| path.join(dir)),
        ),
        _ => (EntryKind::Plain, None),
    };
    DirectoryEntry {
        name,
        path: path.display().to_string(),
        kind,
        branch: git_dir.and_then(|dir| git_pointer(&dir.join("HEAD"), "ref: refs/heads/")),
    }
}

fn directory_shortcuts(home: &Path) -> Vec<DirectoryShortcut> {
    let mut shortcuts = vec![DirectoryShortcut {
        label: "Home".into(),
        path: home.display().to_string(),
    }];
    for label in ["workspace", "Code", "projects", "Documents"] {
        let Ok(path) = home.join(label).canonicalize() else {
            continue;
        };
        if path.is_dir()
            && !shortcuts
                .iter()
                .any(|shortcut| Path::new(&shortcut.path) == path)
        {
            shortcuts.push(DirectoryShortcut {
                label: label.into(),
                path: path.display().to_string(),
            });
        }
    }
    shortcuts
}

pub fn directory_query(query: Option<&str>) -> io::Result<Option<&str>> {
    if query.is_some_and(|value| value.chars().any(char::is_control)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Directory filter cannot contain control characters",
        ));
    }
    Ok(query.map(str::trim).filter(|value| !value.is_empty()))
}

fn list_directories_in(
    home: &Path,
    path: Option<&Path>,
    query: Option<&str>,
) -> io::Result<DirectoryListResult> {
    const LIMIT: usize = 2000;
    let query = directory_query(query)?.map(str::to_lowercase);
    let home = home
        .canonicalize()
        .map_err(|e| io::Error::other(format!("Cannot access home directory: {e}")))?;
    let path = path.filter(|p| !p.as_os_str().is_empty()).unwrap_or(&home);
    if path.to_string_lossy().chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Directory path cannot contain control characters",
        ));
    }
    let path = path.canonicalize()?;
    let children = fs::read_dir(&path)?;
    let mut names = BTreeSet::new();
    let mut truncated = false;
    for child in children.flatten() {
        let Ok(name) = child.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let lower = name.to_lowercase();
        if query.as_ref().is_some_and(|query| !lower.contains(query)) {
            continue;
        }
        let child = child.path();
        if !child.is_dir() || access(&child, Access::READ_OK | Access::EXEC_OK).is_err() {
            continue;
        }
        names.insert((lower, name));
        if names.len() > LIMIT {
            names.pop_last();
            truncated = true;
        }
    }
    let entries = names
        .into_iter()
        .map(|(_, name)| directory_entry(&path, name))
        .collect();
    Ok(DirectoryListResult {
        path: path.display().to_string(),
        home: home.display().to_string(),
        parent: path.parent().map(|p| p.display().to_string()),
        shortcuts: directory_shortcuts(&home),
        entries,
        truncated,
    })
}

pub fn list_directories(
    path: Option<&Path>,
    query: Option<&str>,
) -> io::Result<DirectoryListResult> {
    let home = std::env::var_os("HOME")
        .ok_or_else(|| io::Error::other("HOME environment variable is unset"))?;
    list_directories_in(Path::new(&home), path, query)
}

#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "camelCase")]
pub enum DirectoryResponse<T> {
    Success(T),
    Invalid { invalid_input: String },
}

fn directory_output<T: Serialize>(result: io::Result<T>) -> Result<()> {
    let response = match result {
        Ok(value) => DirectoryResponse::Success(value),
        Err(error) => {
            let invalid_input = match error.kind() {
                io::ErrorKind::NotFound => "Directory does not exist".into(),
                io::ErrorKind::NotADirectory => "Specified path is not a directory".into(),
                io::ErrorKind::AlreadyExists => "Target already exists".into(),
                io::ErrorKind::InvalidInput if error.raw_os_error().is_none() => error.to_string(),
                _ => return Err(error.into()),
            };
            DirectoryResponse::Invalid { invalid_input }
        }
    };
    println!("{}", serde_json::to_string(&response)?);
    Ok(())
}

pub fn list_directories_cli(path: Option<&Path>, query: Option<&str>) -> Result<()> {
    directory_output(list_directories(path, query))
}

pub fn validate_create_directory(parent: &str, name: &str) -> Result<()> {
    ensure!(
        !parent.trim().is_empty() && !parent.chars().any(char::is_control),
        "Parent directory path cannot be empty or contain control characters"
    );
    ensure!(
        !name.trim().is_empty() && !name.chars().any(char::is_control),
        "Directory name cannot be empty or contain control characters"
    );
    ensure!(
        !matches!(name, "." | "..") && !name.contains(['/', '\\']),
        "Enter a single directory name without path separators. Avoid . and .."
    );
    Ok(())
}

pub fn create_directory(parent: &Path, name: &str) -> io::Result<DirectoryEntry> {
    validate_create_directory(&parent.to_string_lossy(), name)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let parent = parent.canonicalize()?;
    let path = parent.join(name);
    fs::create_dir(&path)?;
    Ok(DirectoryEntry {
        name: name.into(),
        path: path.display().to_string(),
        kind: EntryKind::Plain,
        branch: None,
    })
}

pub fn create_directory_cli(parent: &Path, name: &str) -> Result<()> {
    directory_output(create_directory(parent, name))
}

fn journal_in(data_dir: &Path, control_id: &str, number: &str, project: &str) -> Result<PathBuf> {
    ensure!(
        number.len() == 32 && number.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid Session number"
    );
    validate_project_dir(project)?;
    crate::validate_control_id(control_id)?;
    Ok(data_dir
        .join("runs")
        .join(control_id)
        .join(project)
        .join(number)
        .join("prepare.jsonl"))
}

fn journal(control_id: &str, number: &str, project: &str) -> Result<PathBuf> {
    journal_in(&crate::machine_data()?, control_id, number, project)
}
#[derive(Serialize, Deserialize)]
pub struct Resource {
    pub kind: String,
    pub value: String,
}
fn record(file: &mut File, kind: &str, value: &str) -> Result<()> {
    let mut bytes = serde_json::to_vec(&Resource {
        kind: kind.into(),
        value: value.into(),
    })?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_data()?;
    Ok(())
}
fn read_journal(file: &File) -> Result<Vec<Resource>> {
    let mut reader = BufReader::new(file);
    let mut committed = 0;
    let mut line = Vec::new();
    let mut entries = Vec::new();
    while reader.read_until(b'\n', &mut line)? > 0 {
        if line.last() != Some(&b'\n') {
            file.set_len(committed)?;
            file.sync_data()?;
            break;
        }
        entries.push(serde_json::from_slice(&line)?);
        committed += line.len() as u64;
        line.clear();
    }
    Ok(entries)
}

pub(crate) fn repository_git(directory: &Path) -> Command {
    let mut git = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            git.env_remove(key);
        }
    }
    git.arg("-C").arg(directory).env("LC_ALL", "C");
    git
}

pub(crate) fn git_value(directory: &Path, args: &[&str]) -> Result<String> {
    let out = repository_git(directory).args(args).output()?;
    ensure!(
        out.status.success(),
        "git {}: {}",
        args[0],
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?
        .trim_end_matches('\n')
        .to_owned())
}

pub(crate) fn has_ref(repo: &Path, reference: &str) -> Result<bool> {
    let output = repository_git(repo)
        .args(["show-ref", "--verify", "--quiet", "--", reference])
        .output()?;
    ensure!(
        matches!(output.status.code(), Some(0 | 1)),
        "Cannot inspect Git reference"
    );
    Ok(output.status.success())
}

pub(crate) fn has_origin(repo: &Path) -> Result<bool> {
    Ok(git_value(repo, &["remote"])?
        .lines()
        .any(|name| name == "origin"))
}

pub(crate) fn integration_ref(repo: &Path, name: &str) -> Result<String> {
    ensure!(!invalid_branch_name(name), "Invalid integration branch");
    let local = format!("refs/heads/{name}");
    if has_ref(repo, &local)? {
        return Ok(local);
    }
    let remote = format!("refs/remotes/origin/{name}");
    if !has_ref(repo, &remote)? && has_origin(repo)? {
        let _ = crate::repository_git::fetch_with_timeout(
            repository_git(repo)
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file")
                .args([
                    "fetch",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--refmap=",
                    "--",
                    "origin",
                    &format!("{local}:{remote}"),
                ]),
            std::time::Duration::from_secs(15),
        );
    }
    ensure!(
        has_ref(repo, &remote)?,
        "Integration branch {name} not found locally or on origin"
    );
    Ok(remote)
}

pub fn project_worktree(repo: &Path, cwd: &Path) -> Result<bool> {
    let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    Ok(
        Path::new(&git_value(cwd, &["rev-parse", "--show-toplevel"])?).canonicalize()?
            == cwd.canonicalize()?
            && Path::new(&git_value(cwd, &common)?).canonicalize()?
                == Path::new(&git_value(repo, &common)?).canonicalize()?
            && cwd.canonicalize()? != repo.canonicalize()?,
    )
}

pub fn run(input: &str) -> Result<()> {
    run_in(input, &crate::machine_data()?)
}

fn run_in(input: &str, data_dir: &Path) -> Result<()> {
    let mut p: Plan = serde_json::from_str(input)?;
    ensure!(p.repository.is_absolute(), "Project paths must be absolute");
    ensure!(p.repository.is_dir(), "Project directory does not exist");
    let plain = p.plain_directory || !is_git_repository(&p.repository)?;
    ensure!(
        !(plain && p.baseline.is_some()),
        "Cross-Machine setup requires a Git repository"
    );
    if plain {
        p.plain_directory = true;
    } else if !p.agents.is_empty() || p.needs_prepare_checkout() {
        if p.root.as_os_str().is_empty() {
            p.root = default_worktree_root_in(data_dir, &p.project_dir)?;
        }
        ensure!(p.root.is_absolute(), "Project paths must be absolute");
        if p.integration.trim().is_empty() {
            p.integration = current_branch(&p.repository)?
                .context("Cannot detect current Git branch. Configure integrationBranch.")?;
        }
    } else if !p.root.as_os_str().is_empty() {
        ensure!(p.root.is_absolute(), "Project paths must be absolute");
    }
    let journal = journal_in(data_dir, &p.control_id, &p.number, &p.project_dir)?;
    crate::private_dir(journal.parent().unwrap())?;
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&journal)?;
    file.try_lock().context("another preparation is running")?;
    let known = read_journal(&file)?;
    let mut cwd = p.repository.clone();
    let mut start = p.baseline.clone();
    if !p.plain_directory {
        if !p.root.as_os_str().is_empty() {
            fs::create_dir_all(&p.root)?;
        }
        for (i, (path, branch)) in p.checkouts().into_iter().enumerate() {
            let location = path.to_str().context("non-UTF8 worktree path")?;
            let recorded = |kind: &str| known.iter().any(|r| r.kind == kind && r.value == location);
            if path.try_exists()? {
                ensure!(
                    recorded("creating") || recorded("gitWorktree"),
                    "Directory already exists: {location}"
                );
                ensure!(
                    p.matches_checkout(&path, branch.as_deref())?,
                    "Git worktree repository, directory or branch changed: {location}"
                );
            } else {
                ensure!(
                    !recorded("gitWorktree"),
                    "Created Git worktree missing: {location}"
                );
                if start.is_none() {
                    start = Some(integration_ref(&p.repository, &p.integration)?);
                }
                record(&mut file, "creating", location)?;
                let mut git = repository_git(&p.repository);
                git.args(["worktree", "add"]);
                if let Some(branch) = &branch {
                    git.args(["--no-track", "-b", branch]);
                } else {
                    git.arg("--detach");
                }
                let status = git
                    .arg("--")
                    .arg(&path)
                    .arg(start.as_ref().unwrap())
                    .status()?;
                ensure!(status.success(), "git worktree add failed for {location}");
            }
            if !recorded("gitWorktree") {
                if let Some(branch) = &branch {
                    record(&mut file, "branch", branch)?;
                }
                record(&mut file, "gitWorktree", location)?;
            }
            if i == 0 {
                cwd = path
            }
        }
    }
    if let Some(command) = p.command.as_ref().filter(|c| !c.trim().is_empty())
        && !known.iter().any(|r| r.kind == "prepareSucceeded")
    {
        let mut child = Command::new("sh")
            .args(["-c", command])
            .current_dir(&cwd)
            .stdout(Stdio::piped())
            .spawn()?;
        record(
            &mut file,
            "prepareDirectory",
            cwd.to_str().context("non-UTF8 prepare directory")?,
        )?;
        record(&mut file, "prepareExecuted", &p.core)?;
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line?;
            println!("{line}");
            if !line.trim().is_empty() {
                record(&mut file, "project", &line)?;
            }
        }
        ensure!(child.wait()?.success(), "Project setup command failed");
        record(&mut file, "prepareSucceeded", &p.core)?;
    }
    Ok(())
}
pub fn reconcile(input: &str) -> Result<()> {
    let p: Plan = serde_json::from_str(input)?;
    if p.plain_directory || !is_git_repository(&p.repository)? {
        return Ok(());
    }
    let mut file = match OpenOptions::new().read(true).append(true).open(journal(
        &p.control_id,
        &p.number,
        &p.project_dir,
    )?) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    file.try_lock().context("Setup terminal is still writing")?;
    let known = read_journal(&file)?;
    for (path, branch) in p.checkouts() {
        let location = path.to_str().context("Git worktree path is not UTF-8")?;
        let recorded = |kind: &str| known.iter().any(|r| r.kind == kind && r.value == location);
        if !recorded("creating") || recorded("gitWorktree") || recorded("unverified") {
            continue;
        }
        if path.is_dir()
            && !path.is_symlink()
            && p.matches_checkout(&path, branch.as_deref())
                .unwrap_or(false)
        {
            if let Some(branch) = &branch {
                record(&mut file, "branch", branch)?;
            }
            record(&mut file, "gitWorktree", location)?;
        } else if path.try_exists()?
            || match branch {
                Some(name) => repository_git(&p.repository)
                    .args([
                        "show-ref",
                        "--verify",
                        "--quiet",
                        &format!("refs/heads/{name}"),
                    ])
                    .status()?
                    .success(),
                None => false,
            }
        {
            record(&mut file, "unverified", location)?;
        }
    }
    Ok(())
}

pub fn read(number: &str, project: &str, offset: &str) -> Result<()> {
    let mut file = match File::open(journal(&crate::control_namespace()?, number, project)?) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    file.seek(SeekFrom::Start(offset.parse()?))?;
    io::copy(&mut file.take(65536), &mut io::stdout().lock())?;
    Ok(())
}

pub fn conclusion_path(mode: &str, root: &Path, relative: &Path) -> Result<()> {
    use std::path::Component;
    let mut path = root.canonicalize()?;
    let mut parts = relative.components().peekable();
    ensure!(parts.peek().is_some(), "Missing result path");
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            anyhow::bail!("Invalid result path")
        };
        path.push(name);
        let last = parts.peek().is_none();
        match std::fs::symlink_metadata(&path) {
            Ok(meta) => ensure!(
                if last { meta.is_file() } else { meta.is_dir() },
                "Invalid result path"
            ),
            Err(e) if mode == "write" && e.kind() == std::io::ErrorKind::NotFound => {
                if !last {
                    std::fs::create_dir(&path)?
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn list_directories_defaults_to_home_and_deduplicates_shortcuts() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        fs::create_dir(home.join("workspace")).unwrap();
        symlink("workspace", home.join("Code")).unwrap();
        fs::write(home.join("projects"), "").unwrap();
        fs::create_dir(home.join("Documents")).unwrap();
        for path in [None, Some(Path::new(""))] {
            let list = list_directories_in(&home, path, None).unwrap();
            assert_eq!(Path::new(&list.home), home);
            assert_eq!(list.path, list.home);
            assert_eq!(
                serde_json::json!(list.shortcuts),
                serde_json::json!([
                    {"label":"Home","path":home},
                    {"label":"workspace","path":home.join("workspace")},
                    {"label":"Documents","path":home.join("Documents")}
                ])
            );
        }
        let list = list_directories_in(&home, Some(&home.join("Code")), None).unwrap();
        assert_eq!(Path::new(&list.path), home.join("workspace"));
        assert_eq!(list.parent.as_deref(), home.to_str());
        assert!(list.entries.is_empty());
        let root = list_directories_in(&home, Some(Path::new("/")), None).unwrap();
        assert_eq!(root.path, "/");
        assert!(root.parent.is_none());
        assert!(list_directories_in(&home, Some(&home.join("missing")), None).is_err());
        assert!(list_directories_in(&home, Some(&home.join("projects")), None).is_err());
    }

    #[test]
    fn list_directories_filters_children_and_reads_git_heads_without_git() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        fs::create_dir_all(home.join("alpha/.git/worktrees/linked ")).unwrap();
        fs::write(home.join("alpha/.git/HEAD"), "ref: refs/heads/feature/a\n").unwrap();
        fs::write(
            home.join("alpha/.git/worktrees/linked /HEAD"),
            "ref: refs/heads/topic\r\n",
        )
        .unwrap();
        fs::create_dir(home.join("Linked")).unwrap();
        fs::write(
            home.join("Linked/.git"),
            "gitdir: ../alpha/.git/worktrees/linked \r\n",
        )
        .unwrap();
        fs::create_dir_all(home.join("Detached/.git")).unwrap();
        fs::write(home.join("Detached/.git/HEAD"), "a".repeat(40)).unwrap();
        fs::create_dir_all(home.join("unknown/.git")).unwrap();
        fs::create_dir_all(home.join("notes/nested")).unwrap();
        fs::create_dir(home.join(".hidden")).unwrap();
        fs::write(home.join("file"), "").unwrap();
        symlink("notes", home.join("Alias")).unwrap();
        symlink("gone", home.join("dangling")).unwrap();
        symlink("file", home.join("file-link")).unwrap();
        let list = list_directories_in(&home, None, None).unwrap();
        assert!(!list.truncated);
        assert_eq!(
            serde_json::json!(list.entries),
            serde_json::json!([
                {"name":"Alias","path":home.join("Alias"),"kind":"plain"},
                {"name":"alpha","path":home.join("alpha"),"kind":"git","branch":"feature/a"},
                {"name":"Detached","path":home.join("Detached"),"kind":"git"},
                {"name":"Linked","path":home.join("Linked"),"kind":"git","branch":"topic"},
                {"name":"notes","path":home.join("notes"),"kind":"plain"},
                {"name":"unknown","path":home.join("unknown"),"kind":"git"}
            ])
        );
    }

    #[test]
    fn list_directories_truncates_after_sorting_visible_directories() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        fs::create_dir(home.join(".ignored")).unwrap();
        for index in (1..=2000).rev() {
            fs::create_dir(home.join(format!("d{index:04}"))).unwrap();
        }
        let list = list_directories_in(home, None, None).unwrap();
        assert_eq!(list.entries.len(), 2000);
        assert!(!list.truncated);
        fs::create_dir(home.join("d0000")).unwrap();
        let list = list_directories_in(home, None, None).unwrap();
        assert!(list.truncated);
        assert_eq!(list.entries.len(), 2000);
        for (index, entry) in list.entries.iter().enumerate() {
            assert_eq!(entry.name, format!("d{index:04}"));
        }
    }

    #[test]
    fn list_directories_filters_before_counting_and_truncating_matches() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        fs::create_dir(home.join("another")).unwrap();
        fs::create_dir(home.join(".project")).unwrap();
        fs::write(home.join("project.txt"), "").unwrap();
        for index in 0..2000 {
            fs::create_dir(home.join(format!("MyProject-{index:04}"))).unwrap();
        }
        let search = |query| list_directories_in(home, None, Some(query)).unwrap();
        let last = search("  oJeCt-1999 ");
        assert_eq!(last.entries.len(), 1);
        assert_eq!(last.entries[0].name, "MyProject-1999");
        assert!(!last.truncated);
        let exact = search("PROJECT");
        assert_eq!(exact.entries.len(), 2000);
        assert!(!exact.truncated);
        fs::create_dir(home.join("A-project")).unwrap();
        let more = search("project");
        assert!(more.truncated);
        assert_eq!(more.entries.len(), 2000);
        assert_eq!(more.entries[0].name, "A-project");
        assert_eq!(more.entries[1999].name, "MyProject-1998");
        let unfiltered = list_directories_in(home, None, None).unwrap();
        assert_eq!(
            serde_json::json!(search("   ")),
            serde_json::json!(unfiltered)
        );
    }

    #[test]
    fn list_directories_rejects_control_characters_before_trimming() {
        let dir = tempfile::tempdir().unwrap();
        for query in ["dir\0name", "a\n", "\t", "\u{85}"] {
            let error = list_directories_in(dir.path(), None, Some(query)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn list_directories_skips_inaccessible_children_and_breaks_case_ties_by_name() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        for name in ["repo", "REPO", "Repo"] {
            fs::create_dir_all(home.join(name)).unwrap();
        }
        let denied = home.join("locked");
        if !rustix::process::geteuid().is_root() {
            fs::create_dir(&denied).unwrap();
            fs::set_permissions(&denied, fs::Permissions::from_mode(0o000)).unwrap();
        }
        let list = list_directories_in(home, None, None).unwrap();
        if denied.exists() {
            fs::set_permissions(denied, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let expected: &[&str] = if home.join("rEpO").exists() {
            &["repo"]
        } else {
            &["REPO", "Repo", "repo"]
        };
        assert_eq!(
            list.entries.into_iter().map(|e| e.name).collect::<Vec<_>>(),
            expected,
            "Break case-insensitive ties by original name, independent of filesystem order"
        );
    }

    #[test]
    fn create_directory_creates_one_level_and_preserves_existing_targets() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let path = parent.join("new project");
        let entry = create_directory(&parent, "new project").unwrap();
        assert_eq!(
            serde_json::json!(entry),
            serde_json::json!({"name":"new project","path":path,"kind":"plain"})
        );
        assert!(path.is_dir());
        fs::write(path.join("keep"), "data").unwrap();
        for (root, name) in [(&parent, "new project"), (&path, "keep")] {
            let error = create_directory(root, name).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        }
        assert_eq!(fs::read_to_string(path.join("keep")).unwrap(), "data");
        assert!(create_directory(&path.join("keep"), "child").is_err());
        assert!(create_directory(&parent.join("missing"), "child").is_err());
        assert!(!parent.join("missing").exists());
    }

    #[test]
    fn create_directory_rejects_invalid_paths_and_names() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("parent");
        fs::create_dir(&parent).unwrap();
        for name in [
            "",
            " ",
            ".",
            "..",
            "../outside",
            "a/b",
            "a\\b",
            "a\n",
            "\0",
            "\u{85}",
        ] {
            assert!(create_directory(&parent, name).is_err(), "{name:?}");
        }
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 0);
        assert!(!dir.path().join("outside").exists());
        let invalid = dir.path().join("bad\npath");
        fs::create_dir(&invalid).unwrap();
        for path in [Path::new(""), &invalid] {
            assert!(create_directory(path, "child").is_err());
        }
        assert!(!invalid.join("child").exists());
    }

    #[test]
    fn probe_returns_filesystem_errors_when_the_directory_cannot_be_resolved() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("loop");
        std::os::unix::fs::symlink("loop", &path).unwrap();
        let error = probe_directory(&path, "notes").unwrap_err();
        assert!(error.downcast_ref::<io::Error>().is_some());
    }

    #[test]
    fn probe_and_prepare_plain_directory_skips_git_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("troupe-data");
        let plain = dir.path().join("notes-folder");
        fs::create_dir_all(plain.join("nested")).unwrap();
        fs::write(plain.join("readme.md"), "user note").unwrap();
        fs::write(plain.join("nested/keep.txt"), "keep me").unwrap();

        let probe = probe_directory(&plain, "notes").unwrap();
        assert_eq!(probe.kind, DirectoryKind::Plain);
        assert_eq!(probe.branch, None);

        let missing = probe_directory(&dir.path().join("does-not-exist"), "notes").unwrap();
        assert_eq!(missing.kind, DirectoryKind::Missing);

        let plan = Plan {
            control_id: String::new(),
            number: "0123456789abcdef0123456789abcdef".into(),
            name: "task".into(),
            project_dir: "notes".into(),
            core: "local".into(),
            repository: plain.clone(),
            root: PathBuf::new(),
            integration: String::new(),
            baseline: None,
            agents: vec!["rd".into()],
            command: None,
            cleanup: None,
            plain_directory: true,
        };
        assert_eq!(plan.agent_worktree("rd"), plain);
        run_in(&serde_json::to_string(&plan).unwrap(), &data).unwrap();
        assert!(!plain.join(".git").exists());
        assert!(!data.join("worktrees").exists());
        assert!(
            data.join("runs/notes/0123456789abcdef0123456789abcdef/prepare.jsonl")
                .is_file()
        );
        assert_eq!(
            fs::read_to_string(plain.join("readme.md")).unwrap(),
            "user note"
        );
        assert_eq!(
            fs::read_to_string(plain.join("nested/keep.txt")).unwrap(),
            "keep me"
        );
    }

    #[test]
    fn probe_and_prepare_git_repository_auto_detects_branch_and_default_worktree_root() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("troupe-data");
        let repo = dir.path().join("git-repo");
        fs::create_dir_all(&repo).unwrap();
        assert!(
            repository_git(&repo)
                .args(["init", "-b", "feature-main"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            repository_git(&repo)
                .args([
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@example.org",
                    "commit",
                    "--allow-empty",
                    "-m",
                    "init",
                ])
                .status()
                .unwrap()
                .success()
        );

        let probe = probe_directory(&repo, "sample").unwrap();
        assert_eq!(probe.kind, DirectoryKind::Git);
        assert_eq!(probe.branch.as_deref(), Some("feature-main"));

        let plan = Plan {
            control_id: String::new(),
            number: "fedcba9876543210fedcba9876543210".into(),
            name: "auto".into(),
            project_dir: "sample".into(),
            core: "local".into(),
            repository: repo.clone(),
            root: PathBuf::new(),
            integration: String::new(),
            baseline: None,
            agents: vec!["rd".into()],
            command: None,
            cleanup: None,
            plain_directory: false,
        };
        run_in(&serde_json::to_string(&plan).unwrap(), &data).unwrap();
        let expected_tree = data.join("worktrees/sample/rd-fedcba9876543210fedcba9876543210-auto");
        assert!(expected_tree.is_dir());
        assert_eq!(
            git_value(&expected_tree, &["symbolic-ref", "--short", "HEAD"]).unwrap(),
            "troupe/rd/fedcba9876543210fedcba9876543210-auto"
        );
    }

    #[test]
    fn prepare_from_origin_without_a_local_integration_branch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().join("repo");
        git_value(dir.path(), &["init", "--bare", "origin.git"])?;
        git_value(dir.path(), &["init", "-b", "main", "repo"])?;
        git_value(&repo, &["remote", "add", "origin", "../origin.git"])?;
        let commit = |message| {
            git_value(
                &repo,
                &[
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@example.org",
                    "commit",
                    "--allow-empty",
                    "-m",
                    message,
                ],
            )
        };
        commit("base")?;
        let base = git_value(&repo, &["rev-parse", "HEAD"])?;
        git_value(&repo, &["push", "origin", "HEAD:refs/heads/integration/v1"])?;
        commit("different HEAD")?;
        let mut plan = Plan {
            control_id: String::new(),
            number: "fedcba9876543210fedcba9876543210".into(),
            name: "cached".into(),
            project_dir: "sample".into(),
            core: "local".into(),
            repository: repo.clone(),
            root: dir.path().join("trees"),
            integration: "integration/v1".into(),
            baseline: None,
            agents: vec!["rd".into()],
            command: None,
            cleanup: None,
            plain_directory: false,
        };
        let run = |p: &Plan| -> Result<String> {
            run_in(&serde_json::to_string(p)?, dir.path())?;
            git_value(&p.agent_worktree("rd"), &["rev-parse", "HEAD"])
        };
        assert_eq!(run(&plan)?, base);
        git_value(
            &repo,
            &["update-ref", "-d", "refs/remotes/origin/integration/v1"],
        )?;
        plan.name = "uncached".into();
        assert_eq!(run(&plan)?, base);
        assert!(
            git_value(
                &repo,
                &["show-ref", "--verify", "refs/heads/integration/v1"]
            )
            .is_err()
        );
        git_value(&repo, &["branch", "integration/v1"])?;
        plan.name = "local".into();
        assert_eq!(run(&plan)?, git_value(&repo, &["rev-parse", "HEAD"])?);
        plan.name = "baseline".into();
        plan.baseline = Some(base.clone());
        assert_eq!(run(&plan)?, base);
        Ok(())
    }

    #[test]
    fn prepare_rejects_missing_directory_even_with_empty_team() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("troupe-data");
        let missing = dir.path().join("does-not-exist");
        let plan = Plan {
            control_id: String::new(),
            number: "0123456789abcdef0123456789abcdef".into(),
            name: "missing".into(),
            project_dir: "notes".into(),
            core: "local".into(),
            repository: missing,
            root: PathBuf::new(),
            integration: String::new(),
            baseline: None,
            agents: Vec::new(),
            command: None,
            cleanup: None,
            plain_directory: false,
        };
        let err = run_in(&serde_json::to_string(&plan).unwrap(), &data)
            .expect_err("Reject missing directories during setup");
        assert!(
            err.to_string().contains("Project directory does not exist"),
            "Expected missing directory error, got {err:#}"
        );
    }
}
