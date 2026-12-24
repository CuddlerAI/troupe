use anyhow::{Context, Result, bail, ensure};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    ffi::OsStr,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command, time};
use troupe_contract::{config::SkillSource, domain::PackSkill};

const GIT_LIMIT: Duration = Duration::from_secs(180);
const BLOB_FETCH_BATCH_SIZE: usize = 2000;
pub(crate) const FALLBACK_SCRATCH_PREFIX: &str = ".troupe-fallback-";

#[cfg(test)]
tokio::task_local! {
    static TEST_GIT_BIN: PathBuf;
    static TEST_GIT_LIMIT: Duration;
}

fn git_limit() -> Duration {
    #[cfg(test)]
    if let Ok(limit) = TEST_GIT_LIMIT.try_with(|limit| *limit) {
        return limit;
    }
    std::env::var("TROUPE_GIT_TIMEOUT_SECS")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .map(Duration::from_secs)
        .unwrap_or(GIT_LIMIT)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub manual_only: bool,
    pub path: String,
    pub revision: String,
    #[serde(default)]
    pub file_count: u32,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub script_paths: Vec<String>,
    #[serde(default)]
    pub executable_paths: Vec<String>,
    #[serde(default)]
    pub external_refs: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SkillRow {
    pub found: Found,
    pub enabled: bool,
    pub conflict: Option<String>,
}

impl SkillRow {
    pub fn contract(&self) -> PackSkill {
        PackSkill {
            name: self.found.name.clone(),
            description: self.found.description.clone().unwrap_or_default(),
            path: self.found.path.clone(),
            enabled: self.enabled,
            conflict: self.conflict.clone(),
            manual_only: self.found.manual_only,
            file_count: self.found.file_count,
            total_bytes: self.found.total_bytes,
            script_paths: self.found.script_paths.clone(),
            executable_paths: self.found.executable_paths.clone(),
            external_refs: self.found.external_refs.clone(),
        }
    }
}

pub(crate) struct SkillMetadata {
    pub description: String,
    pub manual_only: bool,
    pub file_count: u32,
    pub total_bytes: u64,
    pub script_paths: Vec<String>,
    pub executable_paths: Vec<String>,
    pub external_refs: Vec<String>,
}

const SCRIPT_EXTENSIONS: &[&str] = &[
    "sh", "bash", "zsh", "py", "mjs", "cjs", "js", "ts", "rb", "pl", "ps1",
];

pub(crate) fn is_script_path(rel: &str) -> bool {
    let mut parts = rel.rsplit('/');
    let file_name = parts.next().unwrap_or("");
    if parts.any(|segment| segment == "scripts") {
        return true;
    }
    let Some((stem, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && SCRIPT_EXTENSIONS
            .iter()
            .any(|candidate| ext.eq_ignore_ascii_case(candidate))
}

fn escapes_skill_root(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || !path.contains("..") {
        return false;
    }
    let mut depth: i32 = 0;
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return true;
                }
            }
            _ => depth += 1,
        }
    }
    false
}

fn clean_ref_token(raw: &str) -> Option<&str> {
    if raw.contains("://") {
        return None;
    }
    let mut candidate = raw;
    if let Some((_, rhs)) = candidate.split_once('=')
        && rhs.contains("../")
    {
        candidate = rhs;
    }
    let candidate = candidate.split(['#', '?']).next().unwrap_or(candidate);
    let candidate = candidate.trim_end_matches([',', ';', ':', '!', '?']);
    let candidate = if candidate.ends_with('.') && !candidate.ends_with("..") {
        candidate.trim_end_matches('.')
    } else {
        candidate
    };
    if !candidate.contains("../") && !candidate.ends_with("/..") {
        return None;
    }
    escapes_skill_root(candidate).then_some(candidate)
}

pub(crate) fn extract_external_refs(markdown: &str) -> Vec<String> {
    let mut refs = BTreeSet::new();
    for token in markdown.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '`' | '"'
                    | '\''
                    | '<'
                    | '>'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | ','
                    | ';'
                    | '\u{ff08}'
                    | '\u{ff09}'
                    | '\u{3010}'
                    | '\u{3011}'
                    | '\u{300c}'
                    | '\u{300d}'
                    | '\u{300a}'
                    | '\u{300b}'
                    | '\u{ff0c}'
                    | '\u{ff1b}'
                    | '\u{ff1a}'
                    | '\u{3002}'
            )
    }) {
        if let Some(cleaned) = clean_ref_token(token) {
            refs.insert(cleaned.to_owned());
        }
    }
    refs.into_iter().collect()
}

pub fn reserved(name: &str) -> bool {
    matches!(name, "synced" | "ship" | "ship-local" | "steward")
        || name.starts_with("anthropic-skills")
}

pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn valid_commit(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64)
        && commit
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn validate_source(source: &SkillSource) -> Result<(), String> {
    match source {
        SkillSource::Git { url } => {
            if url.is_empty()
                || url.starts_with('-')
                || url.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(format!("Invalid Git URL {url}"));
            }
        }
        SkillSource::Directory { path } => {
            if !Path::new(path).is_absolute() || path.chars().any(char::is_control) {
                return Err(format!("Local directory requires an absolute path: {path}"));
            }
        }
    }
    Ok(())
}

static SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempIndex(PathBuf);
impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn strip_query_fragment(raw: &str) -> &str {
    raw.split(['?', '#']).next().unwrap_or(raw)
}

fn strip_git_suffix(raw: &str) -> &str {
    let trimmed = raw.trim_end_matches('/');
    if let Some(split) = trimmed.len().checked_sub(4)
        && trimmed.as_bytes()[split..].eq_ignore_ascii_case(b".git")
    {
        trimmed[..split].trim_end_matches('/')
    } else {
        trimmed
    }
}

fn clean_git_path(raw: &str, host_with_port: &str) -> String {
    let trimmed = raw.trim_start_matches('/');
    let without_git = strip_git_suffix(trimmed);
    let host_only = host_with_port.split(':').next().unwrap_or(host_with_port);
    if matches!(host_only, "github.com" | "gitlab.com" | "bitbucket.org") {
        without_git.to_ascii_lowercase()
    } else {
        without_git.to_owned()
    }
}

fn parse_scp_source(trimmed: &str) -> Option<(String, String)> {
    if trimmed.contains("://") {
        return None;
    }
    let (host, after) = if let Some(bracket_end) = trimmed.find("]:") {
        let before_bracket = &trimmed[..=bracket_end];
        let after = &trimmed[bracket_end + 2..];
        if after.is_empty() {
            return None;
        }
        let host = match before_bracket.rsplit_once('@') {
            Some((user, host)) if !user.is_empty() && host.starts_with('[') => {
                if user
                    .chars()
                    .any(|c| c == '/' || c == '\\' || c.is_whitespace() || c == ':')
                {
                    return None;
                }
                host
            }
            None if before_bracket.starts_with('[') => before_bracket,
            _ => return None,
        };
        (host, after)
    } else {
        let (before, after) = trimmed.split_once(':')?;
        if before.is_empty() || after.is_empty() {
            return None;
        }
        if before.len() == 1 && before.as_bytes()[0].is_ascii_alphabetic() {
            return None;
        }
        if before
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_whitespace())
        {
            return None;
        }
        let host = match before.rsplit_once('@') {
            Some((user, host)) if !user.is_empty() && !host.is_empty() => host,
            Some(_) => return None,
            None => before,
        };
        (host, after)
    };
    let host_lower = host.to_ascii_lowercase();
    let path = clean_git_path(strip_query_fragment(after), &host_lower);
    Some((host_lower, path))
}

fn collapse_slashes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_slash = false;
    for ch in raw.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
                prev_slash = true;
            }
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    out
}

pub fn canonical_source(source: &SkillSource) -> String {
    match source {
        SkillSource::Git { url } => {
            let trimmed = url.trim();
            if trimmed.is_empty() {
                return "git:".into();
            }
            if let Some((host, path)) = parse_scp_source(trimmed) {
                return format!("git:{host}/{path}");
            }
            if let Ok(parsed) = url::Url::parse(trimmed)
                && matches!(parsed.scheme(), "http" | "https" | "ssh" | "git")
                && let Some(host) = parsed.host_str()
            {
                let host_lower = host.to_ascii_lowercase();
                let default_port = match parsed.scheme() {
                    "http" => Some(80),
                    "https" => Some(443),
                    "ssh" => Some(22),
                    "git" => Some(9418),
                    _ => None,
                };
                let host_with_port = match parsed.port() {
                    Some(port) if Some(port) != default_port => format!("{host_lower}:{port}"),
                    _ => host_lower,
                };
                let path = clean_git_path(parsed.path(), &host_with_port);
                return format!("git:{host_with_port}/{path}");
            }
            format!("git:{}", strip_git_suffix(strip_query_fragment(trimmed)))
        }
        SkillSource::Directory { path } => {
            let trimmed = path.trim();
            if trimmed.is_empty() {
                return "dir:".into();
            }
            let collapsed = collapse_slashes(trimmed);
            let clean = collapsed.trim_end_matches('/');
            let clean = if clean.is_empty() && collapsed.starts_with('/') {
                "/"
            } else {
                clean
            };
            format!("dir:{clean}")
        }
    }
}

pub fn sources_match(a: &SkillSource, b: &SkillSource) -> bool {
    if canonical_source(a) == canonical_source(b) {
        return true;
    }
    if let (SkillSource::Directory { path: pa }, SkillSource::Directory { path: pb }) = (a, b)
        && let (Ok(ca), Ok(cb)) = (
            std::fs::canonicalize(pa.trim()),
            std::fs::canonicalize(pb.trim()),
        )
    {
        return ca == cb;
    }
    false
}

pub fn infer_pack_name(source: &SkillSource) -> String {
    let raw = match source {
        SkillSource::Git { url } => strip_query_fragment(url.trim()),
        SkillSource::Directory { path } => path.trim(),
    };
    let cleaned = strip_git_suffix(raw);
    cleaned
        .split(['/', ':'])
        .rfind(|part| !part.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| "skill-pack".into())
}

pub fn repository(data: &Path, pack: &str) -> PathBuf {
    data.join("skill-packs")
        .join(format!("{}.git", pack.trim_start_matches("skill-pack:")))
}

fn git_program() -> Option<PathBuf> {
    #[cfg(test)]
    {
        TEST_GIT_BIN.try_with(Clone::clone).ok()
    }
    #[cfg(not(test))]
    {
        None
    }
}

fn clean_git() -> Command {
    let mut cmd = match git_program() {
        Some(bin) => Command::new(bin),
        None => Command::new("git"),
    };
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd.stdin(Stdio::null()).kill_on_drop(true).process_group(0);
    cmd
}

pub(crate) fn git(repo: &Path) -> Command {
    let mut cmd = clean_git();
    cmd.arg("--git-dir")
        .arg(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh");
    cmd
}

fn git_local(repo: &Path) -> Command {
    let mut cmd = git(repo);
    cmd.env("GIT_NO_LAZY_FETCH", "1");
    cmd
}

fn git_network(repo: &Path) -> Command {
    let mut cmd = git(repo);
    cmd.env("LC_ALL", "C").args([
        "-c",
        "http.lowSpeedLimit=1000",
        "-c",
        "http.lowSpeedTime=20",
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
    ]);
    cmd
}

fn shallow_unsupported(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    text.contains("dumb http")
        || text.contains("does not support shallow")
        || text.contains("shallow update not allowed")
        || text.contains("shallow file")
}

fn filter_unsupported(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    text.contains("does not support --filter")
        || text.contains("does not support filter")
        || text.contains("filtering not recognized")
        || text.contains("filtering capability not negotiated")
        || text.contains("extensions.partialclone")
        || text.contains("support partial clone")
        || (text.contains("filter '") && text.contains("' not supported"))
        || text.contains("uploadpack.allowfilter")
        || text.contains("unknown option `filter'")
        || text.contains("unknown option 'filter'")
        || text.contains("unknown option \"filter\"")
        || text.contains("unknown option: --filter")
        || text.contains("unrecognized option `--filter'")
        || text.contains("invalid filter")
        || text.contains("filtering not supported")
        || text.contains("filtering is not supported")
        || text.contains("filter not supported")
        || text.contains("filter is not supported")
        || text.contains("filters are not supported")
        || text.contains("unsupported filter")
        || text.contains("filter not allowed")
        || text.contains("filtering not allowed")
        || text.contains("filtering is not allowed")
        || text.contains("filter is not allowed")
        || text.contains("promisor remote")
        || text.contains("promisor pack")
        || text.contains("promisor object")
        || text.contains("invalid promisor")
        || text.contains("without promisor")
}

fn supports_partial_clone_url(url: &str) -> bool {
    !url.starts_with('/')
}

fn has_partial_clone_config(repo: &Path) -> bool {
    std::fs::read_to_string(repo.join("config"))
        .map(|text| text.to_ascii_lowercase().contains("partialclonefilter"))
        .unwrap_or(false)
}

fn transport_aborted(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    text.contains("timed out")
        || text.contains("too slow")
        || text.contains("could not resolve host")
        || text.contains("failed to connect")
        || text.contains("connection refused")
        || text.contains("network is unreachable")
}

fn business_error(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    text.contains("repository not found")
        || (text.contains("repository ") && text.contains(" not found"))
        || text.contains("does not appear to be a git repository")
        || text.contains("authentication failed")
        || text.contains("could not read username")
        || text.contains("could not read password")
        || text.contains("permission denied")
        || text.contains("access denied")
        || text.contains("returned error: 401")
        || text.contains("returned error: 403")
        || text.contains("returned error: 404")
        || text.contains("status 401")
        || text.contains("status 403")
        || text.contains("status 404")
        || text.contains("error 401")
        || text.contains("error 403")
        || text.contains("error 404")
        || text.contains("not authorized")
        || text.contains("unauthorized")
        || text.contains("forbidden")
        || text.contains("invalid username or")
}

fn fast_fail_error(error: &anyhow::Error) -> bool {
    transport_aborted(error) || business_error(error)
}

fn tighten_config_permissions(repo: &Path) {
    let config = repo.join("config");
    if config.is_file() {
        let _ = std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600));
    }
}

fn process_groups() -> &'static Mutex<HashSet<Pid>> {
    static GROUPS: OnceLock<Mutex<HashSet<Pid>>> = OnceLock::new();
    GROUPS.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn shutdown() {
    let groups = process_groups()
        .lock()
        .map(|mut groups| groups.drain().collect::<Vec<_>>())
        .unwrap_or_default();
    for group in groups {
        let _ = kill_process_group(group, Signal::KILL);
    }
}

pub(crate) async fn run(cmd: &mut Command, input: Option<&[u8]>) -> Result<Vec<u8>> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.process_group(0);
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn()?;
    let mut group = ProcessGroup::new(child.id());
    let stdin = child.stdin.take();
    let feed = async move {
        if let (Some(mut stdin), Some(bytes)) = (stdin, input) {
            stdin.write_all(bytes).await?;
        }
        Ok::<_, std::io::Error>(())
    };
    let result = time::timeout(git_limit(), async {
        tokio::join!(feed, child.wait_with_output())
    })
    .await;
    let (fed, out) = match result {
        Ok(result) => {
            group.stop();
            result
        }
        Err(_) => return Err(anyhow::anyhow!("Command timed out")),
    };
    let out = out?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    fed?;
    Ok(out.stdout)
}

struct ProcessGroup {
    pid: Option<Pid>,
}

impl ProcessGroup {
    fn new(pid: Option<u32>) -> Self {
        let pid = pid.and_then(|pid| Pid::from_raw(pid as i32));
        if let Some(pid) = pid
            && let Ok(mut groups) = process_groups().lock()
        {
            groups.insert(pid);
        }
        Self { pid }
    }

    fn stop(&mut self) {
        if let Some(pid) = self.pid
            && let Ok(mut groups) = process_groups().lock()
        {
            groups.remove(&pid);
        }
        self.pid = None;
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.pid {
            if let Ok(mut groups) = process_groups().lock() {
                groups.remove(&pid);
            }
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

async fn text(cmd: &mut Command) -> Result<String> {
    Ok(String::from_utf8(run(cmd, None).await?)?.trim().to_owned())
}

const AS_STORED: &str = "* -text -crlf -eol -filter -ident -diff -merge -export-ignore -export-subst -working-tree-encoding\n";

pub async fn init(repo: &Path) -> Result<()> {
    run(clean_git().args(["init", "--bare", "-q"]).arg(repo), None).await?;
    std::fs::set_permissions(repo, std::fs::Permissions::from_mode(0o700))?;
    tighten_config_permissions(repo);
    std::fs::create_dir_all(repo.join("info"))?;
    std::fs::write(repo.join("info/attributes"), AS_STORED)?;
    Ok(())
}

struct Item {
    path: Vec<u8>,
    mode: &'static str,
    link: Option<Vec<u8>>,
}

fn collect(root: &Path) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    let mut pending = vec![(root.to_path_buf(), Vec::new())];
    while let Some((dir, prefix)) = pending.pop() {
        for entry in
            std::fs::read_dir(&dir).with_context(|| format!("Reading {}", dir.display()))?
        {
            let entry = entry?;
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            let mut path = prefix.clone();
            if !path.is_empty() {
                path.push(b'/');
            }
            path.extend_from_slice(name.as_encoded_bytes());
            let meta = std::fs::symlink_metadata(entry.path())?;
            if meta.is_dir() {
                pending.push((entry.path(), path));
            } else if meta.file_type().is_symlink() {
                let target = std::fs::read_link(entry.path())?;
                items.push(Item {
                    path,
                    mode: "120000",
                    link: Some(target.into_os_string().into_encoded_bytes()),
                });
            } else if meta.is_file() {
                let mode = if meta.permissions().mode() & 0o100 != 0 {
                    "100755"
                } else {
                    "100644"
                };
                items.push(Item {
                    path,
                    mode,
                    link: None,
                });
            }
        }
    }
    Ok(items)
}

async fn hash(repo: &Path, bytes: &[u8]) -> Result<String> {
    Ok(String::from_utf8(
        run(
            git_local(repo).args(["hash-object", "-w", "--no-filters", "--stdin"]),
            Some(bytes),
        )
        .await?,
    )?
    .trim()
    .to_owned())
}

async fn snapshot(repo: &Path, root: &Path) -> Result<String> {
    let walk = root.to_path_buf();
    let items = tokio::task::spawn_blocking(move || collect(&walk)).await??;
    let absolute = |item: &Item| {
        let mut path = root.as_os_str().as_encoded_bytes().to_vec();
        path.push(b'/');
        path.extend_from_slice(&item.path);
        path
    };
    let batch: Vec<&Item> = items
        .iter()
        .filter(|i| i.link.is_none() && !absolute(i).contains(&b'\n'))
        .collect();
    let mut paths = Vec::new();
    for item in &batch {
        paths.extend_from_slice(&absolute(item));
        paths.push(b'\n');
    }
    let hashed = String::from_utf8(
        run(
            git_local(repo).args(["hash-object", "-w", "--no-filters", "--stdin-paths"]),
            Some(&paths),
        )
        .await
        .context("Cannot read local directory")?,
    )?;
    let mut ids: std::collections::HashMap<&[u8], String> = batch
        .iter()
        .map(|i| i.path.as_slice())
        .zip(hashed.lines().map(str::to_owned))
        .collect();
    let mut info = Vec::new();
    for item in &items {
        let id = match (ids.remove(item.path.as_slice()), &item.link) {
            (Some(id), _) => id,
            (None, Some(target)) => hash(repo, target).await?,
            (None, None) => {
                let bytes = std::fs::read(OsStr::from_bytes(&absolute(item)))?;
                hash(repo, &bytes).await?
            }
        };
        info.extend_from_slice(format!("{} {id}\t", item.mode).as_bytes());
        info.extend_from_slice(&item.path);
        info.push(0);
    }
    let seq = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let index = TempIndex(repo.join(format!(
        "troupe-snapshot-{}-{seq}.index",
        std::process::id()
    )));
    if index.0.exists() {
        std::fs::remove_file(&index.0)?;
    }
    run(
        git_local(repo).env("GIT_INDEX_FILE", &index.0).args([
            "update-index",
            "-z",
            "--index-info",
        ]),
        Some(&info),
    )
    .await?;
    let tree = text(
        git_local(repo)
            .env("GIT_INDEX_FILE", &index.0)
            .arg("write-tree"),
    )
    .await?;
    drop(index);
    Ok(tree)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FetchDepth {
    Shallow,
    Unshallow,
    Full,
}

async fn fetch_filtered(
    repo: &Path,
    url: &str,
    depth: FetchDepth,
    target: &str,
) -> Result<Vec<u8>> {
    let mut cmd = git_network(repo);
    cmd.args(["fetch", "-q", "--no-tags"]);
    match depth {
        FetchDepth::Shallow => {
            cmd.arg("--depth=1");
        }
        FetchDepth::Unshallow => {
            cmd.arg("--unshallow");
        }
        FetchDepth::Full => {}
    }
    cmd.args(["--filter=blob:none", "--", url, target]);
    run(&mut cmd, None).await
}

async fn fetch_unfiltered_raw(
    repo: &Path,
    url: &str,
    depth: FetchDepth,
    target: &str,
) -> Result<Vec<u8>> {
    let mut cmd = git_network(repo);
    cmd.args(["fetch", "-q", "--no-tags"]);
    if has_partial_clone_config(repo) {
        cmd.arg("--no-filter");
    }
    match depth {
        FetchDepth::Shallow => {
            cmd.arg("--depth=1");
        }
        FetchDepth::Unshallow => {
            cmd.arg("--unshallow");
        }
        FetchDepth::Full => {}
    }
    cmd.args(["--", url, target]);
    run(&mut cmd, None).await
}

async fn fetch_missing_blobs_chunked(
    repo: &Path,
    url: &str,
    missing: &[String],
    batch_size: usize,
) -> Result<()> {
    for chunk in missing.chunks(batch_size.max(1)) {
        let mut stdin = Vec::with_capacity(chunk.len() * 41);
        for oid in chunk {
            stdin.extend_from_slice(oid.as_bytes());
            stdin.push(b'\n');
        }
        run(
            git_network(repo).args([
                "-c",
                "fetch.negotiationAlgorithm=noop",
                "fetch",
                "-q",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-filter",
                "--stdin",
                "--",
                url,
            ]),
            Some(&stdin),
        )
        .await?;
    }
    Ok(())
}

async fn fetch_missing_blobs(repo: &Path, url: &str, missing: &[String]) -> Result<()> {
    fetch_missing_blobs_chunked(repo, url, missing, BLOB_FETCH_BATCH_SIZE).await
}

fn fallback_scratch_dir(repo: &Path) -> Result<tempfile::TempDir> {
    let parent = repo
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(tempfile::Builder::new()
        .prefix(FALLBACK_SCRATCH_PREFIX)
        .tempdir_in(parent)?)
}

async fn has_all_commit_parents(repo: &Path, commit: &str) -> bool {
    let Ok(raw) = run(git_local(repo).args(["cat-file", "commit", commit]), None).await else {
        return false;
    };
    let Some(end) = raw.windows(2).position(|pair| pair == b"\n\n") else {
        return false;
    };
    for oid in raw[..end]
        .split(|&byte| byte == b'\n')
        .filter_map(|line| line.strip_prefix(b"parent "))
    {
        let Ok(parent) = str::from_utf8(oid) else {
            return false;
        };
        if !valid_commit(parent) || !has_commit_object(repo, parent).await {
            return false;
        }
    }
    true
}

async fn import_objects_from_scratch(
    scratch: &Path,
    target_repo: &Path,
    fetched_commit: &str,
) -> Result<()> {
    run(
        git_local(scratch).args(["update-ref", "refs/troupe/import", fetched_commit]),
        None,
    )
    .await?;
    run(
        git_local(scratch).args([
            "-c",
            "repack.writeBitmaps=false",
            "repack",
            "-a",
            "-d",
            "-q",
        ]),
        None,
    )
    .await?;
    let src_pack_dir = scratch.join("objects/pack");
    let dst_pack_dir = target_repo.join("objects/pack");
    std::fs::create_dir_all(&dst_pack_dir)?;
    let mut moved_any = false;
    if src_pack_dir.is_dir() {
        for entry in std::fs::read_dir(&src_pack_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("pack") {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .context("invalid pack filename")?;
            let src_idx = src_pack_dir.join(format!("{stem}.idx"));
            ensure!(src_idx.is_file(), "missing pack index for {stem}");
            let dst_pack = dst_pack_dir.join(format!("{stem}.pack"));
            let dst_idx = dst_pack_dir.join(format!("{stem}.idx"));
            let dst_promisor = dst_pack_dir.join(format!("{stem}.promisor"));
            if !dst_pack.exists() {
                std::fs::rename(&path, &dst_pack)?;
            }
            if !dst_idx.exists() {
                std::fs::rename(&src_idx, &dst_idx)?;
            }
            if dst_promisor.exists() {
                let _ = std::fs::remove_file(&dst_promisor);
            }
            moved_any = true;
        }
    }
    ensure!(moved_any, "scratch fallback produced no pack objects");
    let scratch_shallow = scratch.join("shallow");
    if scratch_shallow.is_file() {
        let target_shallow = target_repo.join("shallow");
        let current = match std::fs::read_to_string(&target_shallow) {
            Ok(contents) => contents,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(err.into()),
        };
        let mut existing: BTreeSet<String> = current
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        let before = existing.len();
        for line in std::fs::read_to_string(&scratch_shallow)?
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
        {
            if !has_all_commit_parents(target_repo, line).await {
                existing.insert(line.to_owned());
            }
        }
        if existing.len() > before {
            let mut body = existing.into_iter().collect::<Vec<_>>().join("\n");
            body.push('\n');
            crate::config::write_bytes(&target_shallow, body.as_bytes())?;
        }
    }
    Ok(())
}

async fn fetch_unfiltered_head_via_scratch(repo: &Path, url: &str) -> Result<String> {
    let scratch = fallback_scratch_dir(repo)?;
    init(scratch.path()).await?;
    let shallow = fetch_unfiltered_raw(scratch.path(), url, FetchDepth::Shallow, "HEAD").await;
    if let Err(err) = shallow {
        if !fast_fail_error(&err) && shallow_unsupported(&err) {
            fetch_unfiltered_raw(scratch.path(), url, FetchDepth::Full, "HEAD").await?;
        } else {
            return Err(err);
        }
    }
    let head =
        text(git_local(scratch.path()).args(["rev-parse", "--verify", "FETCH_HEAD^{commit}"]))
            .await?;
    import_objects_from_scratch(scratch.path(), repo, &head).await?;
    Ok(head)
}

async fn fetch_unfiltered_commit_via_scratch(repo: &Path, url: &str, commit: &str) -> Result<()> {
    let scratch = fallback_scratch_dir(repo)?;
    init(scratch.path()).await?;
    let shallow = fetch_unfiltered_raw(scratch.path(), url, FetchDepth::Shallow, commit).await;
    let mut imported_head = None;
    match shallow {
        Ok(_) if has_commit_object(scratch.path(), commit).await => {
            imported_head = Some(commit.to_owned());
        }
        Ok(_) => {}
        Err(err) if fast_fail_error(&err) => return Err(err),
        Err(err) if shallow_unsupported(&err) => {
            let full = fetch_unfiltered_raw(scratch.path(), url, FetchDepth::Full, commit).await;
            match full {
                Ok(_) if has_commit_object(scratch.path(), commit).await => {
                    imported_head = Some(commit.to_owned());
                }
                Ok(_) => {}
                Err(full_err) if fast_fail_error(&full_err) => return Err(full_err),
                Err(_) => {}
            }
        }
        Err(_) => {}
    }
    if imported_head.is_none() {
        fetch_unfiltered_raw(scratch.path(), url, FetchDepth::Full, "HEAD").await?;
        let head =
            text(git_local(scratch.path()).args(["rev-parse", "--verify", "FETCH_HEAD^{commit}"]))
                .await?;
        imported_head = Some(head);
    }
    import_objects_from_scratch(scratch.path(), repo, imported_head.as_deref().unwrap()).await
}

async fn materialize_head_or_fallback(repo: &Path, url: &str, commit: &str) -> Result<String> {
    let missing = missing_skill_blob_oids(repo, commit).await?;
    if missing.is_empty() {
        return Ok(commit.to_owned());
    }
    match fetch_missing_blobs(repo, url, &missing).await {
        Ok(()) => {
            if missing_skill_blob_oids(repo, commit).await?.is_empty() {
                return Ok(commit.to_owned());
            }
        }
        Err(err) if fast_fail_error(&err) => return Err(err),
        Err(_) => {}
    }
    let fallback_commit = fetch_unfiltered_head_via_scratch(repo, url).await?;
    ensure!(
        missing_skill_blob_oids(repo, &fallback_commit)
            .await?
            .is_empty(),
        "Missing Skill blobs for commit {fallback_commit}"
    );
    Ok(fallback_commit)
}

async fn materialize_commit_or_fallback(repo: &Path, url: &str, commit: &str) -> Result<()> {
    let missing = missing_skill_blob_oids(repo, commit).await?;
    if missing.is_empty() {
        return Ok(());
    }
    match fetch_missing_blobs(repo, url, &missing).await {
        Ok(()) => {
            if missing_skill_blob_oids(repo, commit).await?.is_empty() {
                return Ok(());
            }
        }
        Err(err) if fast_fail_error(&err) => return Err(err),
        Err(_) => {}
    }
    fetch_unfiltered_commit_via_scratch(repo, url, commit).await?;
    ensure!(
        missing_skill_blob_oids(repo, commit).await?.is_empty(),
        "Missing Skill blobs for commit {commit}"
    );
    Ok(())
}

pub async fn fetch(repo: &Path, source: &SkillSource) -> Result<String> {
    if !repo.join("HEAD").exists() {
        init(repo).await?;
    }
    let commit = match source {
        SkillSource::Git { url } => {
            let used_filter = if supports_partial_clone_url(url) {
                let filtered = fetch_filtered(repo, url, FetchDepth::Shallow, "HEAD").await;
                tighten_config_permissions(repo);
                match filtered {
                    Ok(_) => true,
                    Err(err) => {
                        if fast_fail_error(&err) {
                            return Err(err).context("Cannot fetch Git repository");
                        }
                        if shallow_unsupported(&err) {
                            fetch_unfiltered_raw(repo, url, FetchDepth::Full, "HEAD")
                                .await
                                .context("Cannot fetch Git repository")?;
                            false
                        } else if filter_unsupported(&err) {
                            let shallow =
                                fetch_unfiltered_raw(repo, url, FetchDepth::Shallow, "HEAD").await;
                            if let Err(shallow_err) = shallow {
                                if !fast_fail_error(&shallow_err)
                                    && shallow_unsupported(&shallow_err)
                                {
                                    fetch_unfiltered_raw(repo, url, FetchDepth::Full, "HEAD")
                                        .await
                                        .context("Cannot fetch Git repository")?;
                                } else {
                                    return Err(shallow_err).context("Cannot fetch Git repository");
                                }
                            }
                            false
                        } else {
                            return Err(err).context("Cannot fetch Git repository");
                        }
                    }
                }
            } else {
                let shallow = fetch_unfiltered_raw(repo, url, FetchDepth::Shallow, "HEAD").await;
                if let Err(err) = shallow {
                    if !fast_fail_error(&err) && shallow_unsupported(&err) {
                        fetch_unfiltered_raw(repo, url, FetchDepth::Full, "HEAD")
                            .await
                            .context("Cannot fetch Git repository")?;
                    } else {
                        return Err(err).context("Cannot fetch Git repository");
                    }
                }
                false
            };
            tighten_config_permissions(repo);
            let head = text(git_local(repo).args(["rev-parse", "--verify", "FETCH_HEAD^{commit}"]))
                .await?;
            if used_filter {
                let resolved = materialize_head_or_fallback(repo, url, &head)
                    .await
                    .context("Cannot fetch Git repository")?;
                tighten_config_permissions(repo);
                resolved
            } else if repo.join("objects").is_dir() {
                let missing = missing_skill_blob_oids(repo, &head)
                    .await
                    .context("Cannot fetch Git repository")?;
                if missing.is_empty() {
                    head
                } else {
                    let fallback_commit = fetch_unfiltered_head_via_scratch(repo, url)
                        .await
                        .context("Cannot fetch Git repository")?;
                    ensure!(
                        missing_skill_blob_oids(repo, &fallback_commit)
                            .await
                            .context("Cannot fetch Git repository")?
                            .is_empty(),
                        "Cannot fetch Git repository: missing Skill blobs for commit {fallback_commit}"
                    );
                    fallback_commit
                }
            } else {
                head
            }
        }
        SkillSource::Directory { path } => {
            ensure!(
                Path::new(path).is_dir(),
                "Local directory not found: {path}"
            );
            let tree = snapshot(repo, Path::new(path)).await?;
            let mut commit = git_local(repo);
            for (key, value) in [
                ("GIT_AUTHOR_NAME", "Troupe"),
                ("GIT_AUTHOR_EMAIL", "troupe@localhost"),
                ("GIT_AUTHOR_DATE", "@0 +0000"),
                ("GIT_COMMITTER_NAME", "Troupe"),
                ("GIT_COMMITTER_EMAIL", "troupe@localhost"),
                ("GIT_COMMITTER_DATE", "@0 +0000"),
            ] {
                commit.env(key, value);
            }
            text(commit.args(["commit-tree", &tree, "-m", "Troupe snapshot"])).await?
        }
    };
    run(
        git_local(repo).args(["update-ref", "refs/troupe/available", &commit]),
        None,
    )
    .await?;
    Ok(commit)
}

async fn has_commit_object(repo: &Path, commit: &str) -> bool {
    run(
        git_local(repo).args(["cat-file", "-e", &format!("{commit}^{{commit}}")]),
        None,
    )
    .await
    .is_ok()
}

pub async fn has_commit(repo: &Path, commit: &str) -> bool {
    if !has_commit_object(repo, commit).await {
        return false;
    }
    matches!(missing_skill_blob_oids(repo, commit).await, Ok(missing) if missing.is_empty())
}

pub async fn ensure_commit(repo: &Path, source: &SkillSource, commit: &str) -> Result<()> {
    ensure!(valid_commit(commit), "Invalid commit ID {commit}");
    if has_commit(repo, commit).await {
        return Ok(());
    }
    let SkillSource::Git { url } = source else {
        bail!("Commit not found in source: {commit}");
    };
    if has_commit_object(repo, commit).await {
        let result = materialize_commit_or_fallback(repo, url, commit).await;
        tighten_config_permissions(repo);
        return result;
    }
    let mut allow_filter = supports_partial_clone_url(url);
    let first = if allow_filter {
        fetch_filtered(repo, url, FetchDepth::Shallow, commit).await
    } else {
        fetch_unfiltered_raw(repo, url, FetchDepth::Shallow, commit).await
    };
    tighten_config_permissions(repo);
    let first_filtered = allow_filter && first.is_ok();
    if let Err(err) = &first {
        if fast_fail_error(err) {
            return Err(anyhow::anyhow!("{err:#}"));
        }
        if allow_filter && filter_unsupported(err) {
            allow_filter = false;
            let shallow = fetch_unfiltered_raw(repo, url, FetchDepth::Shallow, commit).await;
            if let Err(shallow_err) = shallow {
                if fast_fail_error(&shallow_err) {
                    return Err(shallow_err);
                }
                if shallow_unsupported(&shallow_err) {
                    let full = fetch_unfiltered_raw(repo, url, FetchDepth::Full, commit).await;
                    if let Err(full_err) = full
                        && fast_fail_error(&full_err)
                    {
                        return Err(full_err);
                    }
                }
            }
        } else if shallow_unsupported(err) {
            let full = fetch_unfiltered_raw(repo, url, FetchDepth::Full, commit).await;
            if let Err(full_err) = full
                && fast_fail_error(&full_err)
            {
                return Err(full_err);
            }
        }
    }
    if has_commit_object(repo, commit).await {
        if first_filtered || !has_commit(repo, commit).await {
            let result = materialize_commit_or_fallback(repo, url, commit).await;
            tighten_config_permissions(repo);
            return result;
        }
        return Ok(());
    }
    let is_shallow = repo.join("shallow").is_file();
    let history_depth = if is_shallow {
        FetchDepth::Unshallow
    } else {
        FetchDepth::Full
    };
    let history = if allow_filter {
        fetch_filtered(repo, url, history_depth, "HEAD").await
    } else {
        fetch_unfiltered_raw(repo, url, history_depth, "HEAD").await
    };
    tighten_config_permissions(repo);
    let history_filtered = allow_filter && history.is_ok();
    if let Err(err) = history {
        if fast_fail_error(&err) {
            return Err(err);
        }
        if allow_filter && filter_unsupported(&err) {
            let unfiltered = fetch_unfiltered_raw(repo, url, history_depth, "HEAD").await;
            if let Err(unfiltered_err) = unfiltered {
                if fast_fail_error(&unfiltered_err) {
                    return Err(unfiltered_err);
                }
                if is_shallow && shallow_unsupported(&unfiltered_err) {
                    let full = fetch_unfiltered_raw(repo, url, FetchDepth::Full, "HEAD").await;
                    if let Err(full_err) = full
                        && fast_fail_error(&full_err)
                    {
                        return Err(full_err);
                    }
                }
            }
        } else if is_shallow && shallow_unsupported(&err) {
            let full = fetch_unfiltered_raw(repo, url, FetchDepth::Full, "HEAD").await;
            if let Err(full_err) = full
                && fast_fail_error(&full_err)
            {
                return Err(full_err);
            }
        }
    }
    if has_commit_object(repo, commit).await {
        if history_filtered || !has_commit(repo, commit).await {
            let result = materialize_commit_or_fallback(repo, url, commit).await;
            tighten_config_permissions(repo);
            return result;
        }
        return Ok(());
    }
    bail!("Commit not found in source: {commit}")
}

pub async fn keep(repo: &Path, commit: &str) -> Result<()> {
    run(
        git_local(repo).args(["update-ref", "refs/troupe/locked", commit]),
        None,
    )
    .await
    .map(drop)
}

#[derive(Default, Deserialize)]
pub(crate) struct SkillHeader {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, rename = "disable-model-invocation")]
    pub disable_model_invocation: bool,
}

fn header_scalar(header: &str, key: &str) -> Option<String> {
    let mut lines = header.lines();
    let first = lines.find_map(|line| line.strip_prefix(key))?.trim();
    let scalar = std::iter::once(first)
        .chain(lines.take_while(|line| line.is_empty() || line.starts_with(' ')))
        .collect::<Vec<_>>()
        .join("\n");
    Some(serde_yaml_ng::from_str(&scalar).unwrap_or_else(|_| scalar.trim().to_owned()))
}

fn header_bool(header: &str, key: &str) -> Option<bool> {
    let raw = header
        .lines()
        .find_map(|line| line.strip_prefix(key))?
        .trim();
    serde_yaml_ng::from_str::<bool>(raw).ok()
}

pub(crate) fn skill_header(text: &str) -> Option<SkillHeader> {
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut header = String::new();
    for line in lines {
        if line.trim_end() == "---" {
            if let Ok(parsed) = serde_yaml_ng::from_str(&header) {
                return Some(parsed);
            }
            let name = header_scalar(&header, "name:");
            let description = header_scalar(&header, "description:");
            let disable_model_invocation = header_bool(&header, "disable-model-invocation:");
            return (name.is_some() || description.is_some() || disable_model_invocation.is_some())
                .then(|| SkillHeader {
                    name: name.unwrap_or_default(),
                    description: description.unwrap_or_default(),
                    disable_model_invocation: disable_model_invocation.unwrap_or(false),
                });
        }
        header.push_str(line);
        header.push('\n');
    }
    None
}

struct TreeBlob {
    path: String,
    mode: String,
    oid: String,
}

struct CommitSkillsTree {
    trees: BTreeMap<String, String>,
    top_level: Vec<(String, String)>,
    skill_blobs: Vec<Vec<TreeBlob>>,
}

fn parse_ls_tree_skills(listing: &[u8]) -> Result<CommitSkillsTree> {
    let mut trees = BTreeMap::new();
    let mut blobs = Vec::new();
    let mut manifests = Vec::new();
    for item in listing.split(|b| *b == 0).filter(|i| !i.is_empty()) {
        let item = std::str::from_utf8(item)?;
        let (meta, path) = item.split_once('\t').context("invalid ls-tree output")?;
        let mut fields = meta.split_ascii_whitespace();
        let (mode, kind, object) = (fields.next(), fields.next(), fields.next());
        let mode = mode.context("invalid ls-tree output")?;
        let object = object.context("invalid ls-tree output")?.to_owned();
        match kind {
            Some("tree") => {
                trees.insert(path.to_owned(), object);
            }
            Some("blob") => {
                if path == "SKILL.md" || path.ends_with("/SKILL.md") {
                    let dir = path.strip_suffix("SKILL.md").unwrap().trim_end_matches('/');
                    manifests.push((dir.to_owned(), object.clone()));
                }
                blobs.push(TreeBlob {
                    path: path.to_owned(),
                    mode: mode.to_owned(),
                    oid: object,
                });
            }
            _ => {}
        }
    }
    manifests.sort_by_key(|(dir, _)| {
        (
            dir.matches('/').count() + usize::from(!dir.is_empty()),
            dir.clone(),
        )
    });
    let mut top_level: Vec<(String, String)> = Vec::new();
    for (dir, blob) in manifests {
        if top_level
            .iter()
            .any(|(parent, _)| parent.is_empty() || dir.starts_with(&format!("{parent}/")))
        {
            continue;
        }
        top_level.push((dir, blob));
    }
    let prefixes: Vec<Option<String>> = top_level
        .iter()
        .map(|(dir, _)| (!dir.is_empty()).then(|| format!("{dir}/")))
        .collect();
    let mut skill_blobs: Vec<Vec<TreeBlob>> = (0..top_level.len()).map(|_| Vec::new()).collect();
    for entry in blobs {
        for (idx, prefix) in prefixes.iter().enumerate() {
            let matches = match prefix {
                None => true,
                Some(prefix) => entry.path.starts_with(prefix),
            };
            if matches {
                skill_blobs[idx].push(entry);
                break;
            }
        }
    }
    Ok(CommitSkillsTree {
        trees,
        top_level,
        skill_blobs,
    })
}

async fn inspect_commit_skills(repo: &Path, commit: &str) -> Result<CommitSkillsTree> {
    let listing = run(
        git_local(repo).args(["ls-tree", "-r", "-t", "-z", "--full-tree", commit]),
        None,
    )
    .await?;
    parse_ls_tree_skills(&listing)
}

fn parse_cat_file_batch_check(
    output: &[u8],
    oids: &[String],
) -> Result<BTreeMap<String, Option<u64>>> {
    let text = std::str::from_utf8(output).context("invalid UTF-8 in cat-file --batch-check")?;
    let mut results = BTreeMap::new();
    let mut lines = text.lines();
    for expected_oid in oids {
        let line = lines
            .next()
            .context("truncated cat-file --batch-check output")?;
        let mut parts = line.split(' ');
        let oid = parts
            .next()
            .context("missing oid in cat-file --batch-check output")?;
        let kind = parts
            .next()
            .context("missing status in cat-file --batch-check output")?;
        if kind == "missing" {
            ensure!(
                oid == expected_oid,
                "unexpected cat-file --batch-check oid {oid}, expected {expected_oid}"
            );
            results.insert(expected_oid.clone(), None);
        } else if kind == "blob" {
            ensure!(
                oid == expected_oid,
                "unexpected cat-file --batch-check oid {oid}, expected {expected_oid}"
            );
            let size: u64 = parts
                .next()
                .context("missing size in cat-file --batch-check output")?
                .parse()
                .context("invalid size in cat-file --batch-check output")?;
            results.insert(oid.to_owned(), Some(size));
        } else {
            bail!("unexpected cat-file --batch-check entry for {oid}: {line}");
        }
    }
    ensure!(
        lines.next().is_none(),
        "unexpected trailing lines in cat-file --batch-check output"
    );
    Ok(results)
}

async fn check_blobs_local(repo: &Path, oids: &[String]) -> Result<BTreeMap<String, Option<u64>>> {
    if oids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut stdin = Vec::with_capacity(oids.len() * 41);
    for oid in oids {
        stdin.extend_from_slice(oid.as_bytes());
        stdin.push(b'\n');
    }
    let output = run(
        git_local(repo).args(["cat-file", "--batch-check"]),
        Some(&stdin),
    )
    .await?;
    parse_cat_file_batch_check(&output, oids)
}

async fn missing_skill_blob_oids(repo: &Path, commit: &str) -> Result<Vec<String>> {
    let inspected = inspect_commit_skills(repo, commit).await?;
    let unique: Vec<String> = inspected
        .skill_blobs
        .iter()
        .flat_map(|entries| entries.iter().map(|entry| entry.oid.clone()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if unique.is_empty() {
        return Ok(Vec::new());
    }
    let checked = check_blobs_local(repo, &unique).await?;
    Ok(unique
        .into_iter()
        .filter(|oid| matches!(checked.get(oid), None | Some(None)))
        .collect())
}

pub async fn scan(repo: &Path, commit: &str) -> Result<Vec<Found>> {
    scan_commit(repo, commit).await
}

pub async fn scan_local(repo: &Path, commit: &str) -> Result<Vec<Found>> {
    scan_commit(repo, commit).await
}

fn parse_cat_file_batch(output: &[u8], expected: usize) -> Result<Vec<Vec<u8>>> {
    let mut results = Vec::with_capacity(expected);
    let mut pos = 0;
    for _ in 0..expected {
        let rel_nl = output[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .context("truncated cat-file --batch header")?;
        let header = std::str::from_utf8(&output[pos..pos + rel_nl])
            .context("invalid UTF-8 in cat-file --batch header")?;
        pos += rel_nl + 1;
        let mut parts = header.split(' ');
        let oid = parts
            .next()
            .context("missing oid in cat-file --batch header")?;
        let kind = parts
            .next()
            .context("missing type in cat-file --batch header")?;
        ensure!(kind == "blob", "unexpected cat-file object {oid}: {header}");
        let size: usize = parts
            .next()
            .context("missing size in cat-file --batch header")?
            .parse()
            .context("invalid size in cat-file --batch header")?;
        let end = pos
            .checked_add(size)
            .filter(|&end| end <= output.len())
            .context("truncated cat-file --batch body")?;
        results.push(output[pos..end].to_vec());
        pos = end;
        ensure!(
            output.get(pos) == Some(&b'\n'),
            "missing trailing newline in cat-file --batch output"
        );
        pos += 1;
    }
    ensure!(
        pos == output.len(),
        "unexpected trailing bytes in cat-file --batch output"
    );
    Ok(results)
}

async fn read_blobs_batch(repo: &Path, oids: &[&str]) -> Result<Vec<Vec<u8>>> {
    if oids.is_empty() {
        return Ok(Vec::new());
    }
    let mut stdin = Vec::new();
    for oid in oids {
        stdin.extend_from_slice(oid.as_bytes());
        stdin.push(b'\n');
    }
    let output = run(git_local(repo).args(["cat-file", "--batch"]), Some(&stdin)).await?;
    parse_cat_file_batch(&output, oids.len())
}

async fn scan_commit(repo: &Path, commit: &str) -> Result<Vec<Found>> {
    let inspected = inspect_commit_skills(repo, commit).await?;
    let unique_oids: Vec<String> = inspected
        .skill_blobs
        .iter()
        .flat_map(|entries| entries.iter().map(|entry| entry.oid.clone()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let sizes = check_blobs_local(repo, &unique_oids).await?;
    let oids: Vec<&str> = inspected
        .top_level
        .iter()
        .map(|(_, blob)| blob.as_str())
        .collect();
    let contents = read_blobs_batch(repo, &oids).await?;
    let mut found: Vec<Found> = Vec::with_capacity(inspected.top_level.len());
    for (((dir, _), entries), manifest) in inspected
        .top_level
        .into_iter()
        .zip(inspected.skill_blobs)
        .zip(contents)
    {
        let manifest_text = String::from_utf8_lossy(&manifest);
        let header = skill_header(&manifest_text).unwrap_or_default();
        let name = if valid_name(&header.name) {
            header.name
        } else {
            dir.rsplit('/').next().unwrap_or("").to_owned()
        };
        let revision = if dir.is_empty() {
            text(git_local(repo).args(["rev-parse", &format!("{commit}^{{tree}}")])).await?
        } else {
            inspected
                .trees
                .get(&dir)
                .context("missing Skill tree")?
                .clone()
        };
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        let mut file_count: u32 = 0;
        let mut total_bytes: u64 = 0;
        let mut script_paths = BTreeSet::new();
        let mut executable_paths = BTreeSet::new();
        for entry in &entries {
            let rel = if dir.is_empty() {
                entry.path.as_str()
            } else {
                let Some(rel) = entry.path.strip_prefix(&prefix) else {
                    continue;
                };
                rel
            };
            let bytes = sizes
                .get(&entry.oid)
                .copied()
                .flatten()
                .with_context(|| format!("Missing Skill blob {}", entry.oid))?;
            file_count = file_count.saturating_add(1);
            total_bytes = total_bytes.saturating_add(bytes);
            if is_script_path(rel) {
                script_paths.insert(rel.to_owned());
            }
            if entry.mode == "100755" {
                executable_paths.insert(rel.to_owned());
            }
        }
        let external_refs = extract_external_refs(&manifest_text);
        found.push(Found {
            name,
            description: Some(header.description.trim().to_owned()),
            manual_only: header.disable_model_invocation,
            path: dir,
            revision,
            file_count,
            total_bytes,
            script_paths: script_paths.into_iter().collect(),
            executable_paths: executable_paths.into_iter().collect(),
            external_refs,
        });
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
}

pub(crate) async fn read_skill_manifest_local(repo: &Path, tree_rev: &str) -> Result<Vec<u8>> {
    run(
        git_local(repo).args(["cat-file", "blob", &format!("{tree_rev}:SKILL.md")]),
        None,
    )
    .await
}

pub(crate) async fn read_skill_metadata_local(
    repo: &Path,
    tree_rev: &str,
) -> Result<SkillMetadata> {
    let listing = run(
        git_local(repo).args(["ls-tree", "-r", "-l", "-z", tree_rev]),
        None,
    )
    .await?;
    let mut file_count: u32 = 0;
    let mut total_bytes: u64 = 0;
    let mut script_paths = BTreeSet::new();
    let mut executable_paths = BTreeSet::new();
    for item in listing.split(|b| *b == 0).filter(|i| !i.is_empty()) {
        let item = std::str::from_utf8(item)?;
        let (meta, rel) = item.split_once('\t').context("invalid ls-tree output")?;
        let mut fields = meta.split_ascii_whitespace();
        let (mode, kind, _object, size) =
            (fields.next(), fields.next(), fields.next(), fields.next());
        if kind != Some("blob") {
            continue;
        }
        let mode = mode.unwrap_or("");
        let bytes = size.and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        file_count = file_count.saturating_add(1);
        total_bytes = total_bytes.saturating_add(bytes);
        if is_script_path(rel) {
            script_paths.insert(rel.to_owned());
        }
        if mode == "100755" {
            executable_paths.insert(rel.to_owned());
        }
    }
    let manifest = run(
        git_local(repo).args(["cat-file", "blob", &format!("{tree_rev}:SKILL.md")]),
        None,
    )
    .await?;
    let manifest_text = String::from_utf8_lossy(&manifest);
    let header = skill_header(&manifest_text).unwrap_or_default();
    Ok(SkillMetadata {
        description: header.description.trim().to_owned(),
        manual_only: header.disable_model_invocation,
        file_count,
        total_bytes,
        script_paths: script_paths.into_iter().collect(),
        executable_paths: executable_paths.into_iter().collect(),
        external_refs: extract_external_refs(&manifest_text),
    })
}

pub(crate) async fn skill_blob_index_local(
    repo: &Path,
    tree_rev: &str,
) -> Result<BTreeMap<String, (String, String)>> {
    let listing = run(
        git_local(repo).args(["ls-tree", "-r", "-z", tree_rev]),
        None,
    )
    .await?;
    let mut blobs = BTreeMap::new();
    for item in listing.split(|b| *b == 0).filter(|i| !i.is_empty()) {
        let item = std::str::from_utf8(item)?;
        let (meta, rel) = item.split_once('\t').context("invalid ls-tree output")?;
        let mut fields = meta.split_ascii_whitespace();
        let (mode, kind, object) = (fields.next(), fields.next(), fields.next());
        if kind == Some("blob")
            && let (Some(mode), Some(object)) = (mode, object)
        {
            blobs.insert(rel.to_owned(), (mode.to_owned(), object.to_owned()));
        }
    }
    Ok(blobs)
}

pub fn analyze(
    found: &[Found],
    enabled: &[String],
    taken: impl Fn(&str) -> Option<String>,
) -> Vec<SkillRow> {
    found
        .iter()
        .map(|f| {
            let conflict = if !valid_name(&f.name) {
                Some("invalidName".to_owned())
            } else if reserved(&f.name) {
                Some("reserved".to_owned())
            } else if found.iter().filter(|o| o.name == f.name).count() > 1 {
                Some("duplicate".to_owned())
            } else {
                taken(&f.name)
            };
            SkillRow {
                found: f.clone(),
                enabled: enabled.contains(&f.name),
                conflict,
            }
        })
        .collect()
}

pub async fn export(repo: &Path, revision: &str, name: &str, dest: &Path) -> Result<()> {
    ensure!(valid_name(name), "Invalid Skill name {name}");
    let archive = run(
        git_local(repo).args([
            "-c",
            "tar.umask=022",
            "archive",
            "--format=tar",
            &format!("--prefix={name}/"),
            revision,
        ]),
        None,
    )
    .await?;
    run(
        Command::new("tar")
            .arg("-xpf")
            .arg("-")
            .arg("-C")
            .arg(dest)
            .kill_on_drop(true),
        Some(&archive),
    )
    .await
    .map(drop)
}

pub async fn bundle(dir: &Path, names: &[String]) -> Result<Vec<u8>> {
    let mut cmd = Command::new("tar");
    cmd.arg("-czf")
        .arg("-")
        .arg("-C")
        .arg(dir)
        .args(names)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    run(&mut cmd, None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_reject_paths_and_reserved_names_are_flagged() {
        assert!(valid_name("grill-me"));
        for bad in ["", ".hidden", "a/b", "..", "-x", "a b"] {
            assert!(!valid_name(bad), "{bad}");
        }
        for name in [
            "synced",
            "ship",
            "ship-local",
            "steward",
            "anthropic-skills-pdf",
        ] {
            assert!(reserved(name), "{name}");
        }
        assert!(!reserved("shipping"));
    }

    #[test]
    fn malformed_yaml_preserves_top_level_name_and_description() {
        let repair = "Preserve Skill name and description with unquoted colons in frontmatter. Read fields line by line when YAML parsing fails.";
        let input = "---\nmetadata:\n  name: nested\nname: 'custom-name'\ndescription: Foo: bar: baz\n---\nname: body";
        let header = skill_header(input).expect(repair);
        assert_eq!(header.name, "custom-name", "{repair}");
        assert_eq!(header.description, "Foo: bar: baz", "{repair}");
    }

    #[test]
    fn front_matter_name_is_read_from_the_header_only() {
        assert_eq!(
            skill_header("---\ndescription: x\nname: \"tdd\"\n---\nname: other")
                .map(|h| h.name)
                .as_deref(),
            Some("tdd")
        );
        assert!(skill_header("# no header\nname: x").is_none());
    }

    #[test]
    fn disable_model_invocation_sets_manual_only_and_survives_malformed_yaml() {
        let manual = skill_header(
            "---\nname: deploy\ndescription: Ship release\ndisable-model-invocation: true\n---\nbody",
        )
        .expect("valid frontmatter");
        assert!(manual.disable_model_invocation);

        let explicit_false =
            skill_header("---\nname: review\ndisable-model-invocation: false\n---\n")
                .expect("explicit false");
        assert!(!explicit_false.disable_model_invocation);

        let omitted = skill_header("---\nname: tdd\ndescription: TDD\n---\n").expect("omitted");
        assert!(!omitted.disable_model_invocation);

        let nested =
            skill_header("---\nmetadata:\n  disable-model-invocation: true\nname: nested\n---\n")
                .expect("nested");
        assert!(!nested.disable_model_invocation);

        let malformed = skill_header(
            "---\nname: release\ndescription: Foo: bar: baz\ndisable-model-invocation: true\n---\n",
        )
        .expect("malformed yaml fallback");
        assert_eq!(malformed.name, "release");
        assert_eq!(malformed.description, "Foo: bar: baz");
        assert!(malformed.disable_model_invocation);
    }

    #[test]
    fn found_deserializes_legacy_records_without_manual_only() {
        let legacy: Found = serde_json::from_str(
            r#"{"name":"tdd","description":"Run tests","path":"tdd","revision":"abc"}"#,
        )
        .expect("legacy Found without manual_only must deserialize");
        assert!(!legacy.manual_only);
        assert_eq!(legacy.file_count, 0);
        assert_eq!(legacy.total_bytes, 0);
        assert!(legacy.script_paths.is_empty());
        assert!(legacy.executable_paths.is_empty());
        assert!(legacy.external_refs.is_empty());
        let row = SkillRow {
            found: Found {
                manual_only: true,
                ..legacy
            },
            enabled: true,
            conflict: None,
        };
        let contract = row.contract();
        assert!(contract.manual_only);
        assert_eq!(contract.description, "Run tests");
        assert_eq!(contract.file_count, 0);
        assert_eq!(contract.total_bytes, 0);
        assert!(contract.script_paths.is_empty());
        assert!(contract.executable_paths.is_empty());
        assert!(contract.external_refs.is_empty());
    }

    #[test]
    fn script_path_detection_covers_scripts_dir_and_extensions() {
        for expected_script in [
            "scripts/helper",
            "scripts/run.sh",
            "nested/scripts/task.txt",
            "tools/run.sh",
            "tools/run.bash",
            "tools/run.zsh",
            "tools/check.py",
            "tools/check.PY",
            "tools/build.mjs",
            "tools/build.cjs",
            "tools/build.js",
            "tools/build.ts",
            "tools/build.rb",
            "tools/build.pl",
            "tools/build.ps1",
        ] {
            assert!(is_script_path(expected_script), "{expected_script}");
        }
        for non_script in [
            "SKILL.md",
            "references/guide.md",
            "scripts",
            ".sh",
            "tools/run.sh.bak",
            "bin/tool",
        ] {
            assert!(!is_script_path(non_script), "{non_script}");
        }
    }

    #[test]
    fn external_ref_extraction_detects_escapes_and_skips_urls_or_internal_paths() {
        let markdown = concat!(
            "---\nname: audit\ndescription: Audit skill\n---\n",
            "Read [guide](../shared/guide.md#section) and `../../tools/deploy.sh`.\n",
            "Also check ./../secrets.env, refs/../../outside.md, --config=../cfg.yaml, and ../other/SKILL.md.\n",
            "Wrapped with fullwidth delimiters: \u{ff08}../shared/cjk-paren.md\u{ff09}\u{ff0c}\u{3010}../../cjk-bracket.sh\u{3011}\u{3002}\n",
            "Nested parent link: ../dir/..\n",
            "Duplicate link: [again](../shared/guide.md?raw=1).\n",
            "Ignore internal refs/../SKILL.md, absolute /tmp/../etc/passwd, URL https://example.com/a/../b, ",
            "query URL https://example.com/a?next=../foo, assigned URL url=https://example.com/a?next=../bar, ",
            "range 1..10, dots foo .. bar, and a..b/c.\n",
        );
        assert_eq!(
            extract_external_refs(markdown),
            vec![
                "../../cjk-bracket.sh",
                "../../tools/deploy.sh",
                "../cfg.yaml",
                "../dir/..",
                "../other/SKILL.md",
                "../shared/cjk-paren.md",
                "../shared/guide.md",
                "./../secrets.env",
                "refs/../../outside.md",
            ]
        );
    }

    #[tokio::test]
    async fn scan_collects_file_counts_bytes_scripts_executables_and_external_refs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source_dir = dir.path().join("src");
        let bare = dir.path().join("bare.git");
        let write_file = |rel: &str, content: &str, mode: u32| -> Result<()> {
            let path = source_dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap())?;
            std::fs::write(&path, content)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
            Ok(())
        };
        let manifest = "---\nname: deploy\ndescription: Ship safely\ndisable-model-invocation: true\n---\nSee [shared](../shared/rules.md) and `../../env.sh`.\n";
        let run_sh = "#!/bin/sh\necho hi\n";
        let helper = "plain text in scripts\n";
        let py = "print('ok')\n";
        let bin = "#!/bin/sh\nexit 0\n";
        let doc = "notes\n";
        write_file("skills/deploy/SKILL.md", manifest, 0o644)?;
        write_file("skills/deploy/scripts/run.sh", run_sh, 0o755)?;
        write_file("skills/deploy/scripts/helper", helper, 0o644)?;
        write_file("skills/deploy/tools/check.py", py, 0o644)?;
        write_file("skills/deploy/bin/native", bin, 0o755)?;
        write_file("skills/deploy/docs/readme.md", doc, 0o644)?;
        write_file(
            "skills/clean/SKILL.md",
            "---\nname: clean\ndescription: Plain skill\n---\nKeep inside references/../SKILL.md.\n",
            0o644,
        )?;
        let commit = fetch(
            &bare,
            &SkillSource::Directory {
                path: source_dir.display().to_string(),
            },
        )
        .await?;
        let found = scan(&bare, &commit).await?;
        assert_eq!(found.len(), 2);
        let clean = found.iter().find(|f| f.name == "clean").unwrap();
        assert_eq!(clean.description.as_deref(), Some("Plain skill"));
        assert_eq!(clean.file_count, 1);
        assert!(clean.script_paths.is_empty());
        assert!(clean.executable_paths.is_empty());
        assert!(clean.external_refs.is_empty());

        let deploy = found.iter().find(|f| f.name == "deploy").unwrap();
        let expected_bytes =
            (manifest.len() + run_sh.len() + helper.len() + py.len() + bin.len() + doc.len())
                as u64;
        assert_eq!(deploy.description.as_deref(), Some("Ship safely"));
        assert!(deploy.manual_only);
        assert_eq!(deploy.file_count, 6);
        assert_eq!(deploy.total_bytes, expected_bytes);
        assert_eq!(
            deploy.script_paths,
            vec!["scripts/helper", "scripts/run.sh", "tools/check.py"]
        );
        assert_eq!(
            deploy.executable_paths,
            vec!["bin/native", "scripts/run.sh"]
        );
        assert_eq!(
            deploy.external_refs,
            vec!["../../env.sh", "../shared/rules.md"]
        );

        let local_meta = read_skill_metadata_local(&bare, &deploy.revision).await?;
        assert_eq!(local_meta.description, "Ship safely");
        assert!(local_meta.manual_only);
        assert_eq!(local_meta.file_count, 6);
        assert_eq!(local_meta.total_bytes, expected_bytes);
        assert_eq!(local_meta.script_paths, deploy.script_paths);
        assert_eq!(local_meta.executable_paths, deploy.executable_paths);
        assert_eq!(local_meta.external_refs, deploy.external_refs);
        Ok(())
    }

    #[test]
    fn default_git_limit_is_180_seconds_and_batch_parser_handles_utf8_and_empty_blobs() -> Result<()>
    {
        assert_eq!(GIT_LIMIT, Duration::from_secs(180));
        let body_a =
            "---\nname: alpha\ndescription: utf8 \u{4e2d}\u{6587} \u{1f680}\n---\n\nline 1\n\nline 2"
                .as_bytes();
        let body_b = b"";
        let body_c = "---\nname: gamma\r\ndescription: CRLF\r\n---\r\nbody\n".as_bytes();
        let mut raw = Vec::new();
        for (oid, body) in [
            ("1111111111111111111111111111111111111111", body_a),
            (
                "2222222222222222222222222222222222222222",
                body_b.as_slice(),
            ),
            ("3333333333333333333333333333333333333333", body_c),
        ] {
            raw.extend_from_slice(format!("{oid} blob {}\n", body.len()).as_bytes());
            raw.extend_from_slice(body);
            raw.push(b'\n');
        }
        let parsed = parse_cat_file_batch(&raw, 3)?;
        assert_eq!(
            parsed,
            vec![body_a.to_vec(), body_b.to_vec(), body_c.to_vec()]
        );
        assert!(parse_cat_file_batch(b"1111 missing\n", 1).is_err());
        Ok(())
    }

    async fn run_test_git(dir: &Path, args: &[&str]) -> Result<String> {
        let mut cmd = clean_git();
        cmd.args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "tester")
            .env("GIT_AUTHOR_EMAIL", "tester@example.invalid")
            .env("GIT_COMMITTER_NAME", "tester")
            .env("GIT_COMMITTER_EMAIL", "tester@example.invalid");
        text(&mut cmd).await
    }

    #[tokio::test]
    async fn batch_scan_and_shallow_file_fetch_with_older_commit_fallback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("origin");
        let bare = dir.path().join("bare.git");
        std::fs::create_dir_all(&src)?;
        run_test_git(&src, &["init", "-q", "-b", "main"]).await?;
        for (rel, body) in [
            (
                "skills/alpha/SKILL.md",
                "---\nname: alpha\ndescription: utf8 \u{7b2c}\u{4e00}\u{6761} \u{1f680}\n---\n\nParagraph with blank line\n\nEnd",
            ),
            (
                "skills/alpha/nested/SKILL.md",
                "---\nname: nested-ignored\ndescription: Must be skipped\n---\n",
            ),
            (
                "skills/beta/SKILL.md",
                "---\nname: beta\ndescription: Second skill\ndisable-model-invocation: true\n---\nNo trailing newline",
            ),
            (
                "skills/gamma/SKILL.md",
                "---\nname: gamma\ndescription: Third\n---\n\n\nBody\n",
            ),
        ] {
            let p = src.join(rel);
            std::fs::create_dir_all(p.parent().unwrap())?;
            std::fs::write(p, body)?;
        }
        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v1"]).await?;
        let commit_v1 = run_test_git(&src, &["rev-parse", "HEAD"]).await?;

        std::fs::write(
            src.join("skills/gamma/SKILL.md"),
            "---\nname: gamma\ndescription: Updated v2\n---\nBody v2\n",
        )?;
        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v2"]).await?;
        let commit_v2 = run_test_git(&src, &["rev-parse", "HEAD"]).await?;

        let source = SkillSource::Git {
            url: format!("file://{}", src.display()),
        };
        let fetched = fetch(&bare, &source).await?;
        assert_eq!(fetched, commit_v2);
        assert!(
            bare.join("shallow").is_file(),
            "fetch must create a shallow bare repository via --depth=1"
        );
        assert!(
            !has_commit(&bare, &commit_v1).await,
            "shallow fetch of HEAD (v2) must not pull older commit v1"
        );
        let found_v2 = scan(&bare, &commit_v2).await?;
        assert_eq!(
            found_v2.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "beta", "gamma"]
        );
        assert_eq!(
            found_v2[0].description.as_deref(),
            Some("utf8 \u{7b2c}\u{4e00}\u{6761} \u{1f680}")
        );
        assert!(found_v2[1].manual_only);
        assert_eq!(found_v2[2].description.as_deref(), Some("Updated v2"));

        ensure_commit(&bare, &source, &commit_v1).await?;
        assert!(has_commit(&bare, &commit_v1).await);
        let found_v1 = scan(&bare, &commit_v1).await?;
        assert_eq!(
            found_v1
                .iter()
                .find(|f| f.name == "gamma")
                .and_then(|f| f.description.as_deref()),
            Some("Third")
        );
        Ok(())
    }

    fn write_fake_git(dir: &Path, name: &str, body: &str) -> Result<PathBuf> {
        let path = dir.join(name);
        let script = format!("#!/bin/sh\nset -eu\n{body}\n");
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\" && chmod 0755 \"$1\"", "sh"])
            .arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            stdin.write_all(script.as_bytes())?;
        }
        let output = child.wait_with_output()?;
        ensure!(
            output.status.success(),
            "write_fake_git failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(path)
    }

    fn read_lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[tokio::test]
    async fn git_network_fast_fails_on_timeout_low_speed_and_shallow_url_and_falls_back_on_shallow_unsupported()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().join("bare.git");
        std::fs::create_dir_all(&repo)?;
        std::fs::write(repo.join("HEAD"), "ref: refs/heads/main\n")?;
        std::fs::write(
            repo.join("shallow"),
            "1111111111111111111111111111111111111111\n",
        )?;
        let commit = "1111111111111111111111111111111111111111";

        let timeout_log = dir.path().join("timeout.log");
        let timeout_git = write_fake_git(
            dir.path(),
            "fake-git-timeout",
            &format!(
                r#"case " $* " in
  *" cat-file "*) exit 1 ;;
  *" fetch "*)
    printf 'LC_ALL=%s ARGS=%s\n' "${{LC_ALL:-}}" "$*" >> "{}"
    sleep 5
    ;;
esac
exit 1"#,
                timeout_log.display()
            ),
        )?;
        let timeout_err = TEST_GIT_BIN
            .scope(timeout_git, async {
                TEST_GIT_LIMIT
                    .scope(Duration::from_millis(200), async {
                        ensure_commit(
                            &repo,
                            &SkillSource::Git {
                                url: "https://example.invalid/repo.git".into(),
                            },
                            commit,
                        )
                        .await
                    })
                    .await
            })
            .await
            .unwrap_err();
        assert!(format!("{timeout_err:#}").contains("timed out"));
        let timeout_calls = read_lines(&timeout_log);
        assert_eq!(
            timeout_calls.len(),
            1,
            "ensure_commit timeout must fail fast without retrying: {timeout_calls:?}"
        );
        assert!(timeout_calls[0].contains("LC_ALL=C"));
        assert!(timeout_calls[0].contains("-c http.lowSpeedLimit=1000"));
        assert!(timeout_calls[0].contains("-c http.lowSpeedTime=20"));
        assert!(timeout_calls[0].contains("-c gc.auto=0"));
        assert!(timeout_calls[0].contains("-c maintenance.auto=false"));

        let slow_log = dir.path().join("slow.log");
        let slow_git = write_fake_git(
            dir.path(),
            "fake-git-slow",
            &format!(
                r#"case " $* " in
  *" cat-file "*) exit 1 ;;
  *" fetch "*)
    printf 'LC_ALL=%s ARGS=%s\n' "${{LC_ALL:-}}" "$*" >> "{}"
    echo "fatal: unable to access 'https://example.invalid/shallow-skills.git/': Operation too slow. Less than 1000 bytes/sec transferred the last 20 seconds" >&2
    exit 128
    ;;
esac
exit 1"#,
                slow_log.display()
            ),
        )?;
        let slow_err = TEST_GIT_BIN
            .scope(slow_git.clone(), async {
                ensure_commit(
                    &repo,
                    &SkillSource::Git {
                        url: "https://example.invalid/shallow-skills.git".into(),
                    },
                    commit,
                )
                .await
            })
            .await
            .unwrap_err();
        assert!(format!("{slow_err:#}").contains("too slow"));
        assert_eq!(
            read_lines(&slow_log).len(),
            1,
            "ensure_commit low-speed abort must fail fast on first call"
        );

        let shallow_url_log = dir.path().join("shallow-url.log");
        let shallow_url_git = write_fake_git(
            dir.path(),
            "fake-git-shallow-url",
            &format!(
                r#"case " $* " in
  *" fetch "*)
    printf '%s\n' "$*" >> "{}"
    echo "fatal: repository 'https://example.invalid/shallow-skills.git' not found" >&2
    exit 128
    ;;
esac
exit 1"#,
                shallow_url_log.display()
            ),
        )?;
        assert!(
            TEST_GIT_BIN
                .scope(shallow_url_git, async {
                    fetch(
                        &repo,
                        &SkillSource::Git {
                            url: "https://example.invalid/shallow-skills.git".into(),
                        },
                    )
                    .await
                })
                .await
                .is_err()
        );
        assert_eq!(
            read_lines(&shallow_url_log).len(),
            1,
            "URL containing 'shallow' must not trigger a second full fetch"
        );

        let unshallow_offline_log = dir.path().join("unshallow-offline.log");
        let unshallow_offline_git = write_fake_git(
            dir.path(),
            "fake-git-unshallow-offline",
            &format!(
                r#"case " $* " in
  *" cat-file "*) exit 1 ;;
  *" fetch "*)
    printf '%s\n' "$*" >> "{}"
    case " $* " in
      *" --unshallow "*)
        echo "fatal: remote error: access denied" >&2
        exit 128
        ;;
      *)
        echo "fatal: remote error: upload-pack: not our ref" >&2
        exit 128
        ;;
    esac
    ;;
esac
exit 1"#,
                unshallow_offline_log.display()
            ),
        )?;
        assert!(
            TEST_GIT_BIN
                .scope(unshallow_offline_git, async {
                    ensure_commit(
                        &repo,
                        &SkillSource::Git {
                            url: "https://example.invalid/repo.git".into(),
                        },
                        commit,
                    )
                    .await
                })
                .await
                .is_err()
        );
        assert_eq!(
            read_lines(&unshallow_offline_log).len(),
            2,
            "ensure_commit must not run a third fetch when --unshallow fails for non-shallow reasons"
        );

        let fallback_log = dir.path().join("fallback.log");
        let fallback_git = write_fake_git(
            dir.path(),
            "fake-git-fallback",
            &format!(
                r#"case " $* " in
  *" fetch "*)
    printf '%s\n' "$*" >> "{}"
    case " $* " in
      *" --depth=1 "*)
        echo "fatal: dumb http transport does not support shallow capabilities" >&2
        exit 128
        ;;
      *)
        exit 0
        ;;
    esac
    ;;
  *" rev-parse "*)
    echo "{commit}"
    exit 0
    ;;
  *" update-ref "*)
    exit 0
    ;;
esac
exit 1"#,
                fallback_log.display()
            ),
        )?;
        let fetched = TEST_GIT_BIN
            .scope(fallback_git, async {
                fetch(
                    &repo,
                    &SkillSource::Git {
                        url: "https://example.invalid/dumb.git".into(),
                    },
                )
                .await
            })
            .await?;
        assert_eq!(fetched, commit);
        let fallback_calls = read_lines(&fallback_log);
        assert_eq!(fallback_calls.len(), 2);
        assert!(fallback_calls[0].contains("--depth=1"));
        assert!(!fallback_calls[1].contains("--depth=1"));
        Ok(())
    }

    #[test]
    fn readme_documents_matching_git_timeout_default() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let expected = GIT_LIMIT.as_secs().to_string();
        for rel in ["README.md", "README.zh-CN.md"] {
            let content = std::fs::read_to_string(root.join(rel))?;
            let line = content
                .lines()
                .find(|l| l.contains("`TROUPE_GIT_TIMEOUT_SECS`"))
                .with_context(|| format!("{rel} is missing a TROUPE_GIT_TIMEOUT_SECS table row"))?;
            let columns: Vec<&str> = line.split('|').map(str::trim).collect();
            let documented = columns.get(2).copied().unwrap_or("");
            assert_eq!(
                documented, expected,
                "{rel} documents TROUPE_GIT_TIMEOUT_SECS default '{documented}', expected '{expected}' (skill_pack::GIT_LIMIT). Update the README table to match GIT_LIMIT."
            );
        }
        Ok(())
    }

    #[test]
    fn canonical_source_normalizes_git_and_directory_variants_and_infers_names() -> Result<()> {
        let variants = [
            "https://github.com/MattPocock/Skills",
            "https://github.com/mattpocock/skills/",
            "https://github.com/mattpocock/skills.git",
            "https://github.com/mattpocock/skills.GIT/",
            "https://user:token@GitHub.COM:443/MattPocock/Skills.git",
            "http://github.com:80/mattpocock/skills",
            "git@github.com:mattpocock/skills.git",
            "git@GitHub.com:MattPocock/Skills/",
            "github.com:mattpocock/skills.git",
            "ssh://git@github.com/mattpocock/skills.git",
            "ssh://git@github.com:22/MattPocock/Skills.git/",
            "git://github.com:9418/mattpocock/skills.git",
            "  https://github.com/mattpocock/skills.git  ",
        ];
        for raw in variants {
            let source = SkillSource::Git { url: raw.into() };
            assert_eq!(
                canonical_source(&source),
                "git:github.com/mattpocock/skills",
                "failed for {raw}"
            );
        }

        assert_eq!(
            canonical_source(&SkillSource::Git {
                url: "ssh://git@gitlab.corp.local:2222/Team/MyPack.git/".into()
            }),
            "git:gitlab.corp.local:2222/Team/MyPack"
        );
        assert_eq!(
            canonical_source(&SkillSource::Git {
                url: "https://gitlab.corp.local:8443/Team/MyPack".into()
            }),
            "git:gitlab.corp.local:8443/Team/MyPack"
        );
        assert_eq!(
            canonical_source(&SkillSource::Git {
                url: "https://GitLab.com/Org/SubGroup/Repo.git".into()
            }),
            "git:gitlab.com/org/subgroup/repo"
        );
        assert_eq!(
            canonical_source(&SkillSource::Git {
                url: "git@bitbucket.org:Org/Repo.GIT".into()
            }),
            "git:bitbucket.org/org/repo"
        );
        assert_eq!(
            canonical_source(&SkillSource::Git {
                url: "C:/repos/skills.git/".into()
            }),
            "git:C:/repos/skills"
        );
        assert_eq!(
            canonical_source(&SkillSource::Git {
                url: "file:///tmp/my-repo.git/".into()
            }),
            "git:file:///tmp/my-repo"
        );

        assert_eq!(
            canonical_source(&SkillSource::Directory {
                path: "  /opt///skills//pack/  ".into()
            }),
            "dir:/opt/skills/pack"
        );
        assert_eq!(
            canonical_source(&SkillSource::Directory { path: "///".into() }),
            "dir:/"
        );

        let dir = tempfile::tempdir()?;
        let real = dir.path().join("real-skills");
        let link = dir.path().join("link-skills");
        std::fs::create_dir_all(&real)?;
        std::os::unix::fs::symlink(&real, &link)?;
        assert!(sources_match(
            &SkillSource::Directory {
                path: real.display().to_string()
            },
            &SkillSource::Directory {
                path: link.display().to_string()
            }
        ));

        assert_eq!(
            infer_pack_name(&SkillSource::Git {
                url: "https://github.com/vercel-labs/agent-skills.git/".into()
            }),
            "agent-skills"
        );
        assert_eq!(
            infer_pack_name(&SkillSource::Git {
                url: "git@github.com:mattpocock/skills.git".into()
            }),
            "skills"
        );
        assert_eq!(
            infer_pack_name(&SkillSource::Directory {
                path: "/opt/team/my-pack///".into()
            }),
            "my-pack"
        );
        assert_eq!(
            infer_pack_name(&SkillSource::Directory { path: "/".into() }),
            "skill-pack"
        );
        assert_eq!(
            canonical_source(&SkillSource::Git {
                url: "https://github.com/org/skills.git?ref=main#readme".into()
            }),
            "git:github.com/org/skills"
        );
        assert_eq!(
            infer_pack_name(&SkillSource::Git {
                url: "https://github.com/org/skills.git?ref=main#readme".into()
            }),
            "skills"
        );
        assert_eq!(
            canonical_source(&SkillSource::Git {
                url: "git@[2001:db8::1]:org/repo.git".into()
            }),
            "git:[2001:db8::1]/org/repo"
        );
        assert_eq!(
            canonical_source(&SkillSource::Git {
                url: "ssh://git@[2001:db8::1]/org/repo".into()
            }),
            "git:[2001:db8::1]/org/repo"
        );

        let utf8_dir_cases = [
            (
                "/tmp/\u{6280}\u{80fd}",
                "dir:/tmp/\u{6280}\u{80fd}",
                "\u{6280}\u{80fd}",
            ),
            (
                "/tmp/\u{6280}\u{80fd}.git",
                "dir:/tmp/\u{6280}\u{80fd}.git",
                "\u{6280}\u{80fd}",
            ),
            (
                "/tmp/\u{4e2d}\u{6587}ab",
                "dir:/tmp/\u{4e2d}\u{6587}ab",
                "\u{4e2d}\u{6587}ab",
            ),
            ("/tmp/\u{4e2d}a", "dir:/tmp/\u{4e2d}a", "\u{4e2d}a"),
            ("/tmp/\u{6280}", "dir:/tmp/\u{6280}", "\u{6280}"),
            ("/tmp/\u{1f680}x", "dir:/tmp/\u{1f680}x", "\u{1f680}x"),
        ];
        for (path, expected_canonical, expected_name) in utf8_dir_cases {
            let source = SkillSource::Directory { path: path.into() };
            assert_eq!(canonical_source(&source), expected_canonical, "{path}");
            assert_eq!(infer_pack_name(&source), expected_name, "{path}");
        }

        let utf8_git_cases = [
            (
                "git@github.com:org/\u{6280}\u{80fd}",
                "git:github.com/org/\u{6280}\u{80fd}",
                "\u{6280}\u{80fd}",
            ),
            (
                "git@github.com:org/\u{6280}\u{80fd}.git",
                "git:github.com/org/\u{6280}\u{80fd}",
                "\u{6280}\u{80fd}",
            ),
            (
                "file:///tmp/\u{6280}\u{80fd}",
                "git:file:///tmp/\u{6280}\u{80fd}",
                "\u{6280}\u{80fd}",
            ),
            (
                "file:///tmp/\u{6280}\u{80fd}.git/",
                "git:file:///tmp/\u{6280}\u{80fd}",
                "\u{6280}\u{80fd}",
            ),
            (
                "file:///tmp/\u{4e2d}\u{6587}ab",
                "git:file:///tmp/\u{4e2d}\u{6587}ab",
                "\u{4e2d}\u{6587}ab",
            ),
            (
                "file:///tmp/\u{4e2d}a",
                "git:file:///tmp/\u{4e2d}a",
                "\u{4e2d}a",
            ),
            (
                "file:///tmp/\u{6280}",
                "git:file:///tmp/\u{6280}",
                "\u{6280}",
            ),
        ];
        for (url, expected_canonical, expected_name) in utf8_git_cases {
            let source = SkillSource::Git { url: url.into() };
            assert_eq!(canonical_source(&source), expected_canonical, "{url}");
            assert_eq!(infer_pack_name(&source), expected_name, "{url}");
        }
        Ok(())
    }

    async fn has_blob_local(repo: &Path, oid: &str) -> bool {
        run(
            git(repo)
                .env("GIT_NO_LAZY_FETCH", "1")
                .args(["cat-file", "-e", oid]),
            None,
        )
        .await
        .is_ok()
    }

    fn write_repo_file(root: &Path, rel: &str, content: &str, mode: u32) -> Result<()> {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, content)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
        Ok(())
    }

    #[tokio::test]
    async fn partial_clone_fetches_only_skill_blobs_and_works_fully_offline_including_root_skill()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("origin");
        let bare = dir.path().join("bare.git");
        std::fs::create_dir_all(&src)?;
        run_test_git(&src, &["init", "-q", "-b", "main"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowFilter", "true"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowAnySHA1InWant", "true"]).await?;

        for i in 0..20 {
            write_repo_file(
                &src,
                &format!("src/module_{i:02}.rs"),
                &format!("pub const N_{i}: usize = {i};\n{}", "x".repeat(256)),
                0o644,
            )?;
        }
        let alpha_md = "---\nname: alpha\ndescription: Alpha skill\ndisable-model-invocation: true\n---\nSee [shared](../shared/rules.md).\n";
        let alpha_ref = "# Alpha reference\n";
        let alpha_sh = "#!/bin/sh\necho alpha\n";
        let alpha_nested = "---\nname: nested-ignored\ndescription: Nested inside alpha\n---\n";
        write_repo_file(&src, "skills/alpha/SKILL.md", alpha_md, 0o644)?;
        write_repo_file(&src, "skills/alpha/references/guide.md", alpha_ref, 0o644)?;
        write_repo_file(&src, "skills/alpha/scripts/run.sh", alpha_sh, 0o755)?;
        write_repo_file(&src, "skills/alpha/nested/SKILL.md", alpha_nested, 0o644)?;

        let beta_md = "---\nname: beta\ndescription: Beta skill\n---\nRun beta.\n";
        let beta_py = "print('beta')\n";
        let beta_bin = "#!/bin/sh\nexit 0\n";
        write_repo_file(&src, ".claude/skills/beta/SKILL.md", beta_md, 0o644)?;
        write_repo_file(&src, ".claude/skills/beta/tools/check.py", beta_py, 0o644)?;
        write_repo_file(&src, ".claude/skills/beta/bin/tool", beta_bin, 0o755)?;

        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v1"]).await?;
        let commit = run_test_git(&src, &["rev-parse", "HEAD"]).await?;
        let non_skill_oid = run_test_git(&src, &["rev-parse", "HEAD:src/module_00.rs"]).await?;
        let alpha_md_oid = run_test_git(&src, &["rev-parse", "HEAD:skills/alpha/SKILL.md"]).await?;
        let alpha_sh_oid =
            run_test_git(&src, &["rev-parse", "HEAD:skills/alpha/scripts/run.sh"]).await?;
        let beta_bin_oid =
            run_test_git(&src, &["rev-parse", "HEAD:.claude/skills/beta/bin/tool"]).await?;

        let source = SkillSource::Git {
            url: format!("file://{}", src.display()),
        };
        let fetched = fetch(&bare, &source).await?;
        assert_eq!(fetched, commit);
        assert!(has_blob_local(&bare, &alpha_md_oid).await);
        assert!(has_blob_local(&bare, &alpha_sh_oid).await);
        assert!(has_blob_local(&bare, &beta_bin_oid).await);
        assert!(
            !has_blob_local(&bare, &non_skill_oid).await,
            "partial clone must not fetch non-Skill blobs"
        );

        std::fs::remove_dir_all(&src)?;

        assert!(has_commit(&bare, &commit).await);
        let found = scan_local(&bare, &commit).await?;
        assert_eq!(
            found.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            vec!["beta", "alpha"]
        );
        let alpha = found.iter().find(|f| f.name == "alpha").unwrap();
        let expected_alpha_bytes =
            (alpha_md.len() + alpha_ref.len() + alpha_sh.len() + alpha_nested.len()) as u64;
        assert!(alpha.manual_only);
        assert_eq!(alpha.file_count, 4);
        assert_eq!(alpha.total_bytes, expected_alpha_bytes);
        assert_eq!(alpha.script_paths, vec!["scripts/run.sh"]);
        assert_eq!(alpha.executable_paths, vec!["scripts/run.sh"]);
        assert_eq!(alpha.external_refs, vec!["../shared/rules.md"]);

        let beta = found.iter().find(|f| f.name == "beta").unwrap();
        let expected_beta_bytes = (beta_md.len() + beta_py.len() + beta_bin.len()) as u64;
        assert_eq!(beta.file_count, 3);
        assert_eq!(beta.total_bytes, expected_beta_bytes);
        assert_eq!(beta.script_paths, vec!["tools/check.py"]);
        assert_eq!(beta.executable_paths, vec!["bin/tool"]);

        let alpha_meta = read_skill_metadata_local(&bare, &alpha.revision).await?;
        assert_eq!(alpha_meta.file_count, 4);
        assert_eq!(alpha_meta.total_bytes, expected_alpha_bytes);
        assert_eq!(alpha_meta.script_paths, vec!["scripts/run.sh"]);
        assert_eq!(alpha_meta.executable_paths, vec!["scripts/run.sh"]);

        let alpha_index = skill_blob_index_local(&bare, &alpha.revision).await?;
        assert_eq!(alpha_index.len(), 4);
        assert!(alpha_index.contains_key("scripts/run.sh"));
        assert!(alpha_index.contains_key("references/guide.md"));

        let out_dir = dir.path().join("export-multi");
        std::fs::create_dir_all(&out_dir)?;
        export(&bare, &alpha.revision, &alpha.name, &out_dir).await?;
        assert_eq!(
            std::fs::read_to_string(out_dir.join("alpha/SKILL.md"))?,
            alpha_md
        );
        assert_eq!(
            std::fs::read_to_string(out_dir.join("alpha/references/guide.md"))?,
            alpha_ref
        );
        assert_ne!(
            std::fs::metadata(out_dir.join("alpha/scripts/run.sh"))?
                .permissions()
                .mode()
                & 0o100,
            0
        );

        let root_src = dir.path().join("root-skill-origin");
        let root_bare = dir.path().join("root-skill-bare.git");
        std::fs::create_dir_all(&root_src)?;
        run_test_git(&root_src, &["init", "-q", "-b", "main"]).await?;
        run_test_git(&root_src, &["config", "uploadpack.allowFilter", "true"]).await?;
        run_test_git(
            &root_src,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        )
        .await?;
        let root_md = "---\nname: solo\ndescription: Root skill\n---\nBody\n";
        let root_sh = "#!/bin/sh\necho solo\n";
        let root_doc = "notes\n";
        write_repo_file(&root_src, "SKILL.md", root_md, 0o644)?;
        write_repo_file(&root_src, "scripts/init.sh", root_sh, 0o755)?;
        write_repo_file(&root_src, "docs/notes.md", root_doc, 0o644)?;
        run_test_git(&root_src, &["add", "-A"]).await?;
        run_test_git(&root_src, &["commit", "-q", "-m", "v1"]).await?;
        let root_commit = run_test_git(&root_src, &["rev-parse", "HEAD"]).await?;
        let root_source = SkillSource::Git {
            url: format!("file://{}", root_src.display()),
        };
        assert_eq!(fetch(&root_bare, &root_source).await?, root_commit);
        std::fs::remove_dir_all(&root_src)?;

        assert!(has_commit(&root_bare, &root_commit).await);
        let root_found = scan_local(&root_bare, &root_commit).await?;
        assert_eq!(root_found.len(), 1);
        let solo = &root_found[0];
        assert_eq!(solo.name, "solo");
        assert_eq!(solo.path, "");
        assert_eq!(solo.file_count, 3);
        assert_eq!(
            solo.total_bytes,
            (root_md.len() + root_sh.len() + root_doc.len()) as u64
        );
        assert_eq!(solo.script_paths, vec!["scripts/init.sh"]);
        assert_eq!(solo.executable_paths, vec!["scripts/init.sh"]);
        let solo_meta = read_skill_metadata_local(&root_bare, &solo.revision).await?;
        assert_eq!(solo_meta.file_count, 3);
        assert_eq!(
            skill_blob_index_local(&root_bare, &solo.revision)
                .await?
                .len(),
            3
        );
        let root_out = dir.path().join("export-root");
        std::fs::create_dir_all(&root_out)?;
        export(&root_bare, &solo.revision, &solo.name, &root_out).await?;
        assert_eq!(
            std::fs::read_to_string(root_out.join("solo/SKILL.md"))?,
            root_md
        );
        assert_eq!(
            std::fs::read_to_string(root_out.join("solo/docs/notes.md"))?,
            root_doc
        );
        Ok(())
    }

    #[tokio::test]
    async fn partial_clone_tracks_updates_without_redownloading_unchanged_skills_and_switches_to_history()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("origin");
        let bare = dir.path().join("bare.git");
        std::fs::create_dir_all(&src)?;
        run_test_git(&src, &["init", "-q", "-b", "main"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowFilter", "true"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowAnySHA1InWant", "true"]).await?;

        write_repo_file(
            &src,
            "skills/alpha/SKILL.md",
            "---\nname: alpha\ndescription: Alpha v1\n---\nv1\n",
            0o644,
        )?;
        write_repo_file(
            &src,
            "skills/obsolete/SKILL.md",
            "---\nname: obsolete\ndescription: Removed in v3\n---\nold\n",
            0o644,
        )?;
        write_repo_file(&src, "app/big.bin", "big-v1\n", 0o644)?;
        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v1"]).await?;
        let v1 = run_test_git(&src, &["rev-parse", "HEAD"]).await?;
        let big_v1 = run_test_git(&src, &["rev-parse", "HEAD:app/big.bin"]).await?;

        let source = SkillSource::Git {
            url: format!("file://{}", src.display()),
        };
        assert_eq!(fetch(&bare, &source).await?, v1);
        assert!(!has_blob_local(&bare, &big_v1).await);

        write_repo_file(
            &src,
            "app/big.bin",
            "big-v2-changed-only-non-skill\n",
            0o644,
        )?;
        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v2"]).await?;
        let v2 = run_test_git(&src, &["rev-parse", "HEAD"]).await?;
        let big_v2 = run_test_git(&src, &["rev-parse", "HEAD:app/big.bin"]).await?;

        let v2_log = dir.path().join("v2-fetch.log");
        let logging_git = write_fake_git(
            dir.path(),
            "git-log-fetch",
            &format!(
                r#"case " $* " in
  *" fetch "*) printf '%s\n' "$*" >> "{}" ;;
esac
exec git "$@""#,
                v2_log.display()
            ),
        )?;
        let fetched_v2 = TEST_GIT_BIN
            .scope(logging_git, async { fetch(&bare, &source).await })
            .await?;
        assert_eq!(fetched_v2, v2);
        let v2_calls = read_lines(&v2_log);
        assert_eq!(
            v2_calls.len(),
            1,
            "non-Skill-only update must not trigger a second blob fetch: {v2_calls:?}"
        );
        assert!(!has_blob_local(&bare, &big_v2).await);
        assert!(has_commit(&bare, &v2).await);

        write_repo_file(
            &src,
            "skills/alpha/SKILL.md",
            "---\nname: alpha\ndescription: Alpha v3\n---\nv3\n",
            0o644,
        )?;
        std::fs::remove_dir_all(src.join("skills/obsolete"))?;
        write_repo_file(
            &src,
            "skills/gamma/SKILL.md",
            "---\nname: gamma\ndescription: Gamma v3\n---\ngamma\n",
            0o644,
        )?;
        write_repo_file(
            &src,
            "skills/gamma/scripts/run.sh",
            "#!/bin/sh\necho gamma\n",
            0o755,
        )?;
        write_repo_file(&src, "app/big.bin", "big-v3\n", 0o644)?;
        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v3"]).await?;
        let v3 = run_test_git(&src, &["rev-parse", "HEAD"]).await?;
        let big_v3 = run_test_git(&src, &["rev-parse", "HEAD:app/big.bin"]).await?;

        assert_eq!(fetch(&bare, &source).await?, v3);
        let v3_skills = scan_local(&bare, &v3).await?;
        assert_eq!(
            v3_skills
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "gamma"]
        );
        assert_eq!(v3_skills[0].description.as_deref(), Some("Alpha v3"));

        let bare_switch = dir.path().join("bare-switch.git");
        assert_eq!(fetch(&bare_switch, &source).await?, v3);
        assert!(!has_commit(&bare_switch, &v1).await);
        ensure_commit(&bare_switch, &source, &v1).await?;

        std::fs::remove_dir_all(&src)?;

        assert!(has_commit(&bare_switch, &v1).await);
        assert!(has_commit(&bare_switch, &v3).await);
        assert!(!has_blob_local(&bare_switch, &big_v1).await);
        assert!(!has_blob_local(&bare_switch, &big_v3).await);

        let switch_v1 = scan_local(&bare_switch, &v1).await?;
        assert_eq!(
            switch_v1
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "obsolete"]
        );
        assert_eq!(switch_v1[0].description.as_deref(), Some("Alpha v1"));
        let switch_v3 = scan_local(&bare_switch, &v3).await?;
        assert_eq!(
            switch_v3
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "gamma"]
        );
        let export_v1 = dir.path().join("export-v1");
        let export_v3 = dir.path().join("export-v3");
        std::fs::create_dir_all(&export_v1)?;
        std::fs::create_dir_all(&export_v3)?;
        export(&bare_switch, &switch_v1[1].revision, "obsolete", &export_v1).await?;
        export(&bare_switch, &switch_v3[1].revision, "gamma", &export_v3).await?;
        assert!(export_v1.join("obsolete/SKILL.md").is_file());
        assert!(export_v3.join("gamma/scripts/run.sh").is_file());
        Ok(())
    }

    #[tokio::test]
    async fn interrupted_partial_fetch_is_detected_by_has_commit_and_recovered_by_ensure_commit()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("origin");
        let bare = dir.path().join("bare.git");
        std::fs::create_dir_all(&src)?;
        run_test_git(&src, &["init", "-q", "-b", "main"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowFilter", "true"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowAnySHA1InWant", "true"]).await?;
        write_repo_file(
            &src,
            "skills/alpha/SKILL.md",
            "---\nname: alpha\ndescription: Recoverable\n---\nbody\n",
            0o644,
        )?;
        write_repo_file(&src, "skills/alpha/references/ref.md", "ref\n", 0o644)?;
        write_repo_file(&src, "ignored/huge.txt", "do not fetch\n", 0o644)?;
        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v1"]).await?;
        let commit = run_test_git(&src, &["rev-parse", "HEAD"]).await?;
        let ignored_oid = run_test_git(&src, &["rev-parse", "HEAD:ignored/huge.txt"]).await?;
        let url = format!("file://{}", src.display());
        let source = SkillSource::Git { url: url.clone() };

        init(&bare).await?;
        run(
            git_network(&bare).args([
                "fetch",
                "-q",
                "--no-tags",
                "--depth=1",
                "--filter=blob:none",
                "--",
                &url,
                "HEAD",
            ]),
            None,
        )
        .await?;
        keep(&bare, &commit).await?;

        assert!(has_commit_object(&bare, &commit).await);
        assert!(
            !has_commit(&bare, &commit).await,
            "has_commit must return false when Skill blobs are not yet materialized"
        );

        ensure_commit(&bare, &source, &commit).await?;
        assert!(has_commit(&bare, &commit).await);
        assert!(
            !has_blob_local(&bare, &ignored_oid).await,
            "recovery must still avoid downloading non-Skill blobs"
        );

        std::fs::remove_dir_all(&src)?;
        let found = scan_local(&bare, &commit).await?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].file_count, 2);
        let export_dir = dir.path().join("export-recovered");
        std::fs::create_dir_all(&export_dir)?;
        export(&bare, &found[0].revision, "alpha", &export_dir).await?;
        assert_eq!(
            std::fs::read_to_string(export_dir.join("alpha/references/ref.md"))?,
            "ref\n"
        );
        Ok(())
    }

    #[tokio::test]
    async fn partial_clone_fallbacks_and_fast_fails_correctly() -> Result<()> {
        let dir = tempfile::tempdir()?;

        let restricted_src = dir.path().join("restricted");
        std::fs::create_dir_all(&restricted_src)?;
        run_test_git(&restricted_src, &["init", "-q", "-b", "main"]).await?;
        run_test_git(
            &restricted_src,
            &["config", "uploadpack.allowFilter", "true"],
        )
        .await?;
        run_test_git(
            &restricted_src,
            &["config", "uploadpack.allowAnySHA1InWant", "false"],
        )
        .await?;
        write_repo_file(
            &restricted_src,
            "skills/alpha/SKILL.md",
            "---\nname: alpha\ndescription: Restricted server\n---\nbody\n",
            0o644,
        )?;
        write_repo_file(&restricted_src, "other/data.txt", "other\n", 0o644)?;
        run_test_git(&restricted_src, &["add", "-A"]).await?;
        run_test_git(&restricted_src, &["commit", "-q", "-m", "v1"]).await?;
        let restricted_commit = run_test_git(&restricted_src, &["rev-parse", "HEAD"]).await?;
        let restricted_source = SkillSource::Git {
            url: format!("file://{}", restricted_src.display()),
        };

        let v0_log = dir.path().join("v0-fallback.log");
        let v0_git = write_fake_git(
            dir.path(),
            "git-v0-fallback",
            &format!(
                r#"case " $* " in
  *" fetch "*)
    printf '%s\n' "$*" >> "{}"
    exec git -c protocol.version=0 "$@"
    ;;
esac
exec git "$@""#,
                v0_log.display()
            ),
        )?;
        let bare_v0 = dir.path().join("bare-v0.git");
        let fetched_v0 = TEST_GIT_BIN
            .scope(v0_git, async { fetch(&bare_v0, &restricted_source).await })
            .await?;
        assert_eq!(fetched_v0, restricted_commit);
        let v0_calls = read_lines(&v0_log);
        assert_eq!(
            v0_calls.len(),
            3,
            "expected partial fetch -> rejected --stdin -> unfiltered fallback: {v0_calls:?}"
        );
        assert!(v0_calls[0].contains("--filter=blob:none"));
        assert!(v0_calls[1].contains("--stdin"));
        assert!(!v0_calls[2].contains("--filter=blob:none"));
        assert!(v0_calls[2].contains("--depth=1"));

        let bare_direct = dir.path().join("bare-direct.git");
        assert_eq!(
            fetch(&bare_direct, &restricted_source).await?,
            restricted_commit
        );

        let bare_raw_path = dir.path().join("bare-raw-path.git");
        let raw_path_source = SkillSource::Git {
            url: restricted_src.display().to_string(),
        };
        assert_eq!(
            fetch(&bare_raw_path, &raw_path_source).await?,
            restricted_commit
        );

        let slow_blob_log = dir.path().join("slow-blob.log");
        let slow_blob_git = write_fake_git(
            dir.path(),
            "git-slow-blob",
            &format!(
                r#"case " $* " in
  *" fetch "*)
    printf '%s\n' "$*" >> "{}"
    case " $* " in
      *" --stdin "*)
        echo "fatal: Operation too slow. Less than 1000 bytes/sec transferred the last 20 seconds" >&2
        exit 128
        ;;
    esac
    ;;
esac
exec git "$@""#,
                slow_blob_log.display()
            ),
        )?;
        let bare_slow_blob = dir.path().join("bare-slow-blob.git");
        let slow_blob_err = TEST_GIT_BIN
            .scope(slow_blob_git, async {
                fetch(&bare_slow_blob, &restricted_source).await
            })
            .await
            .unwrap_err();
        assert!(format!("{slow_blob_err:#}").contains("too slow"));
        let slow_blob_calls = read_lines(&slow_blob_log);
        assert_eq!(
            slow_blob_calls.len(),
            2,
            "transport abort during blob fetch must fail fast without unfiltered fallback: {slow_blob_calls:?}"
        );
        assert!(
            run(
                git(&bare_slow_blob).args(["rev-parse", "--verify", "refs/troupe/available"]),
                None
            )
            .await
            .is_err(),
            "refs/troupe/available must not be updated when blob materialization fails"
        );

        std::fs::remove_dir_all(&restricted_src)?;
        for bare in [&bare_v0, &bare_direct, &bare_raw_path] {
            assert!(has_commit(bare, &restricted_commit).await);
            let found = scan_local(bare, &restricted_commit).await?;
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].name, "alpha");
        }

        let plain_src = dir.path().join("plain-origin");
        std::fs::create_dir_all(&plain_src)?;
        run_test_git(&plain_src, &["init", "-q", "-b", "main"]).await?;
        write_repo_file(
            &plain_src,
            "skills/plain/SKILL.md",
            "---\nname: plain\ndescription: Default server without allowFilter\n---\nplain\n",
            0o644,
        )?;
        run_test_git(&plain_src, &["add", "-A"]).await?;
        run_test_git(&plain_src, &["commit", "-q", "-m", "v1"]).await?;
        let plain_commit = run_test_git(&plain_src, &["rev-parse", "HEAD"]).await?;
        let plain_log = dir.path().join("plain-fetch.log");
        let plain_git = write_fake_git(
            dir.path(),
            "git-plain-log",
            &format!(
                r#"case " $* " in
  *" fetch "*) printf '%s\n' "$*" >> "{}" ;;
esac
exec git "$@""#,
                plain_log.display()
            ),
        )?;
        let bare_plain = dir.path().join("bare-plain.git");
        let plain_source = SkillSource::Git {
            url: format!("file://{}", plain_src.display()),
        };
        assert_eq!(
            TEST_GIT_BIN
                .scope(plain_git, async { fetch(&bare_plain, &plain_source).await })
                .await?,
            plain_commit
        );
        assert_eq!(
            read_lines(&plain_log).len(),
            1,
            "server ignoring --filter must not trigger redundant blob fetch"
        );
        std::fs::remove_dir_all(&plain_src)?;
        assert!(has_commit(&bare_plain, &plain_commit).await);
        assert_eq!(scan_local(&bare_plain, &plain_commit).await?.len(), 1);

        let fake_repo = dir.path().join("fake-bare.git");
        std::fs::create_dir_all(&fake_repo)?;
        std::fs::write(fake_repo.join("HEAD"), "ref: refs/heads/main\n")?;
        let fake_commit = "2222222222222222222222222222222222222222";

        let filter_reject_log = dir.path().join("filter-reject.log");
        let filter_reject_git = write_fake_git(
            dir.path(),
            "fake-git-filter-reject",
            &format!(
                r#"case " $* " in
  *" fetch "*)
    printf '%s\n' "$*" >> "{}"
    case " $* " in
      *" --filter=blob:none "*)
        echo "fatal: server does not support --filter" >&2
        exit 128
        ;;
      *)
        exit 0
        ;;
    esac
    ;;
  *" rev-parse "*)
    echo "{fake_commit}"
    exit 0
    ;;
  *" update-ref "*)
    exit 0
    ;;
esac
exit 1"#,
                filter_reject_log.display()
            ),
        )?;
        let fetched_fallback = TEST_GIT_BIN
            .scope(filter_reject_git, async {
                fetch(
                    &fake_repo,
                    &SkillSource::Git {
                        url: "https://example.invalid/no-filter.git".into(),
                    },
                )
                .await
            })
            .await?;
        assert_eq!(fetched_fallback, fake_commit);
        let filter_reject_calls = read_lines(&filter_reject_log);
        assert_eq!(filter_reject_calls.len(), 2);
        assert!(filter_reject_calls[0].contains("--filter=blob:none"));
        assert!(filter_reject_calls[1].contains("--depth=1"));
        assert!(!filter_reject_calls[1].contains("--filter=blob:none"));

        let filter_url_log = dir.path().join("filter-url.log");
        let filter_url_git = write_fake_git(
            dir.path(),
            "fake-git-filter-url",
            &format!(
                r#"case " $* " in
  *" fetch "*)
    printf '%s\n' "$*" >> "{}"
    echo "fatal: repository 'https://example.invalid/filter-skills.git' not found" >&2
    exit 128
    ;;
esac
exit 1"#,
                filter_url_log.display()
            ),
        )?;
        assert!(
            TEST_GIT_BIN
                .scope(filter_url_git, async {
                    fetch(
                        &fake_repo,
                        &SkillSource::Git {
                            url: "https://example.invalid/filter-skills.git".into(),
                        },
                    )
                    .await
                })
                .await
                .is_err()
        );
        assert_eq!(
            read_lines(&filter_url_log).len(),
            1,
            "URL containing 'filter' returning 404 must fail fast on the first fetch"
        );
        assert!(!filter_unsupported(&anyhow::anyhow!(
            "fatal: repository 'https://example.invalid/promisor-skills.git' not found"
        )));
        for rejected in [
            "fatal: uploadpack.allowFilter is disabled on this server",
            "error: unknown option `filter'",
            "fatal: filter 'blob:none' not supported",
            "fatal: git upload-pack: filtering capability not negotiated",
            "fatal: --filter can only be used with the remote configured in extensions.partialclone",
            "fatal: unable to upgrade repository format to support partial clone",
        ] {
            assert!(
                filter_unsupported(&anyhow::anyhow!("{rejected}")),
                "expected filter_unsupported to match: {rejected}"
            );
        }

        let empty_skills_src = dir.path().join("no-skills-origin");
        let empty_skills_bare = dir.path().join("no-skills-bare.git");
        std::fs::create_dir_all(&empty_skills_src)?;
        run_test_git(&empty_skills_src, &["init", "-q", "-b", "main"]).await?;
        run_test_git(
            &empty_skills_src,
            &["config", "uploadpack.allowFilter", "true"],
        )
        .await?;
        run_test_git(
            &empty_skills_src,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        )
        .await?;
        write_repo_file(&empty_skills_src, "README.md", "no skills here\n", 0o644)?;
        run_test_git(&empty_skills_src, &["add", "-A"]).await?;
        run_test_git(&empty_skills_src, &["commit", "-q", "-m", "v1"]).await?;
        let empty_commit = run_test_git(&empty_skills_src, &["rev-parse", "HEAD"]).await?;
        let readme_oid = run_test_git(&empty_skills_src, &["rev-parse", "HEAD:README.md"]).await?;
        let empty_log = dir.path().join("empty-skills.log");
        let empty_git = write_fake_git(
            dir.path(),
            "git-empty-skills",
            &format!(
                r#"case " $* " in
  *" fetch "*) printf '%s\n' "$*" >> "{}" ;;
esac
exec git "$@""#,
                empty_log.display()
            ),
        )?;
        let empty_source = SkillSource::Git {
            url: format!("file://{}", empty_skills_src.display()),
        };
        assert_eq!(
            TEST_GIT_BIN
                .scope(empty_git, async {
                    fetch(&empty_skills_bare, &empty_source).await
                })
                .await?,
            empty_commit
        );
        assert_eq!(
            read_lines(&empty_log).len(),
            1,
            "repo with no SKILL.md must finish in a single partial fetch"
        );
        assert!(!has_blob_local(&empty_skills_bare, &readme_oid).await);
        std::fs::remove_dir_all(&empty_skills_src)?;
        assert!(has_commit(&empty_skills_bare, &empty_commit).await);
        assert!(
            scan_local(&empty_skills_bare, &empty_commit)
                .await?
                .is_empty()
        );
        Ok(())
    }

    #[tokio::test]
    async fn scratch_import_marks_merge_with_missing_second_parent_and_recovers_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("origin");
        let bare = dir.path().join("bare.git");
        let url = format!("file://{}", src.display());
        std::fs::create_dir(&src)?;
        run_test_git(&src, &["init", "-q", "-b", "main"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowFilter", "true"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowAnySHA1InWant", "false"]).await?;
        run_test_git(&src, &["commit", "-q", "--allow-empty", "-m", "v1"]).await?;
        let manifest = src.join("SKILL.md");
        std::fs::write(&manifest, "---\nname: alpha\ndescription: v2\n---\n")?;
        run_test_git(&src, &["add", "SKILL.md"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v2"]).await?;
        let v2 = run_test_git(&src, &["rev-parse", "HEAD"]).await?;
        init(&bare).await?;
        run(
            git_local(&bare).args(["config", "protocol.version", "0"]),
            None,
        )
        .await?;
        fetch_unfiltered_raw(&bare, &url, FetchDepth::Full, "HEAD").await?;
        keep(&bare, &v2).await?;
        assert!(!bare.join("shallow").exists());

        run_test_git(&src, &["checkout", "-q", "-b", "pr"]).await?;
        std::fs::write(&manifest, "---\nname: alpha\ndescription: PR tip\n---\n")?;
        run_test_git(&src, &["commit", "-q", "-am", "pr tip"]).await?;
        let pr_tip = run_test_git(&src, &["rev-parse", "HEAD"]).await?;
        run_test_git(&src, &["checkout", "-q", "main"]).await?;
        run_test_git(&src, &["merge", "-q", "--no-ff", "-m", "v3", "pr"]).await?;
        run_test_git(&src, &["branch", "-d", "pr"]).await?;
        let v3 = run_test_git(&src, &["rev-parse", "HEAD"]).await?;
        assert_eq!(
            run_test_git(&src, &["rev-parse", "HEAD^1", "HEAD^2"]).await?,
            format!("{v2}\n{pr_tip}")
        );
        assert_eq!(fetch_unfiltered_head_via_scratch(&bare, &url).await?, v3);
        run(
            git_local(&bare).args(["update-ref", "refs/troupe/available", &v3]),
            None,
        )
        .await?;
        assert!(has_commit_object(&bare, &v2).await);
        assert!(!has_commit_object(&bare, &pr_tip).await);
        assert!(
            read_lines(&bare.join("shallow")).contains(&v3),
            "mark the merge shallow when its second parent is missing"
        );
        run(git_local(&bare).args(["fsck", "--no-dangling"]), None).await?;
        ensure_commit(&bare, &SkillSource::Git { url }, &pr_tip).await?;
        std::fs::remove_dir_all(&src)?;
        let skills = scan_local(&bare, &pr_tip).await?;
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].description.as_deref(), Some("PR tip"));
        Ok(())
    }

    #[tokio::test]
    async fn scratch_import_ignores_parent_text_in_non_utf8_root_message() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("origin");
        let bare = dir.path().join("bare.git");
        std::fs::create_dir(&src)?;
        run_test_git(&src, &["init", "-q", "-b", "main"]).await?;
        std::fs::write(
            src.join("message"),
            b"root\n\nparent 1111111111111111111111111111111111111111\n\xff\n",
        )?;
        run_test_git(
            &src,
            &[
                "-c",
                "i18n.commitEncoding=ISO-8859-1",
                "commit",
                "-q",
                "--allow-empty",
                "-F",
                "message",
            ],
        )
        .await?;
        init(&bare).await?;
        let root =
            fetch_unfiltered_head_via_scratch(&bare, &format!("file://{}", src.display())).await?;
        assert!(has_commit_object(&bare, &root).await);
        assert!(
            !bare.join("shallow").exists(),
            "a root commit has no missing parents"
        );
        Ok(())
    }

    #[tokio::test]
    async fn scratch_import_atomically_extends_existing_shallow_boundaries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("origin");
        let bare = dir.path().join("bare.git");
        let url = format!("file://{}", src.display());
        std::fs::create_dir(&src)?;
        run_test_git(&src, &["init", "-q", "-b", "main"]).await?;
        init(&bare).await?;
        for msg in ["v1", "v2"] {
            run_test_git(&src, &["commit", "-q", "--allow-empty", "-m", msg]).await?;
        }
        let v2 = fetch_unfiltered_head_via_scratch(&bare, &url).await?;
        let previous = dir.path().join("previous");
        std::fs::hard_link(bare.join("shallow"), &previous)?;
        for msg in ["v3", "v4"] {
            run_test_git(&src, &["commit", "-q", "--allow-empty", "-m", msg]).await?;
        }
        let v4 = fetch_unfiltered_head_via_scratch(&bare, &url).await?;
        assert_eq!(
            std::fs::read_to_string(previous)?,
            format!("{v2}\n"),
            "replace shallow atomically"
        );
        assert_eq!(
            read_lines(&bare.join("shallow"))
                .into_iter()
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([v2, v4])
        );
        Ok(())
    }

    #[tokio::test]
    async fn scratch_fallback_recovers_v1_history_and_non_shallow_partial_repos_under_v0_restricted_server()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("origin");
        std::fs::create_dir_all(&src)?;
        run_test_git(&src, &["init", "-q", "-b", "main"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowFilter", "true"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowAnySHA1InWant", "false"]).await?;
        let v1_md = "---\nname: alpha\ndescription: Alpha v1\n---\nbody v1\n";
        let v1_ref = "ref v1\n";
        write_repo_file(&src, "skills/alpha/SKILL.md", v1_md, 0o644)?;
        write_repo_file(&src, "skills/alpha/references/doc.md", v1_ref, 0o644)?;
        write_repo_file(&src, "other/data.txt", "other v1\n", 0o644)?;
        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v1"]).await?;
        let v1 = run_test_git(&src, &["rev-parse", "HEAD"]).await?;

        let v2_md = "---\nname: alpha\ndescription: Alpha v2\n---\nbody v2\n";
        write_repo_file(&src, "skills/alpha/SKILL.md", v2_md, 0o644)?;
        write_repo_file(&src, "other/data.txt", "other v2\n", 0o644)?;
        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v2"]).await?;
        let v2 = run_test_git(&src, &["rev-parse", "HEAD"]).await?;

        let v0_git = write_fake_git(
            dir.path(),
            "git-v0-only",
            r#"case " $* " in
  *" fetch "*) exec git -c protocol.version=0 "$@" ;;
esac
exec git "$@""#,
        )?;
        let source = SkillSource::Git {
            url: format!("file://{}", src.display()),
        };

        let bare_hist = dir.path().join("bare-history.git");
        let fetched = TEST_GIT_BIN
            .scope(v0_git.clone(), async { fetch(&bare_hist, &source).await })
            .await?;
        assert_eq!(fetched, v2);
        TEST_GIT_BIN
            .scope(v0_git.clone(), async {
                ensure_commit(&bare_hist, &source, &v1).await
            })
            .await?;

        let bare_non_shallow = dir.path().join("bare-non-shallow.git");
        init(&bare_non_shallow).await?;
        TEST_GIT_BIN
            .scope(v0_git.clone(), async {
                run(
                    git_network(&bare_non_shallow).args([
                        "fetch",
                        "-q",
                        "--no-tags",
                        "--filter=blob:none",
                        "--",
                        &format!("file://{}", src.display()),
                        "HEAD",
                    ]),
                    None,
                )
                .await
            })
            .await?;
        assert!(!bare_non_shallow.join("shallow").is_file());
        assert!(has_commit_object(&bare_non_shallow, &v2).await);
        assert!(!has_commit(&bare_non_shallow, &v2).await);
        let recovered_v2 = TEST_GIT_BIN
            .scope(v0_git, async { fetch(&bare_non_shallow, &source).await })
            .await?;
        assert_eq!(recovered_v2, v2);

        std::fs::remove_dir_all(&src)?;

        assert!(has_commit(&bare_hist, &v1).await);
        let found_v1 = scan_local(&bare_hist, &v1).await?;
        assert_eq!(found_v1.len(), 1);
        assert_eq!(found_v1[0].description.as_deref(), Some("Alpha v1"));
        assert_eq!(found_v1[0].file_count, 2);
        let export_v1 = dir.path().join("export-v1-v0");
        std::fs::create_dir_all(&export_v1)?;
        export(&bare_hist, &found_v1[0].revision, "alpha", &export_v1).await?;
        assert_eq!(
            std::fs::read_to_string(export_v1.join("alpha/SKILL.md"))?,
            v1_md
        );
        assert_eq!(
            std::fs::read_to_string(export_v1.join("alpha/references/doc.md"))?,
            v1_ref
        );

        assert!(has_commit(&bare_non_shallow, &v2).await);
        let found_v2 = scan_local(&bare_non_shallow, &v2).await?;
        assert_eq!(found_v2.len(), 1);
        assert_eq!(found_v2[0].description.as_deref(), Some("Alpha v2"));
        let export_v2 = dir.path().join("export-v2-non-shallow");
        std::fs::create_dir_all(&export_v2)?;
        export(
            &bare_non_shallow,
            &found_v2[0].revision,
            "alpha",
            &export_v2,
        )
        .await?;
        assert_eq!(
            std::fs::read_to_string(export_v2.join("alpha/SKILL.md"))?,
            v2_md
        );
        Ok(())
    }

    #[tokio::test]
    async fn unfiltered_fetch_verifies_skill_blobs_case_insensitive_config_and_repo_permissions()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("origin");
        std::fs::create_dir_all(&src)?;
        run_test_git(&src, &["init", "-q", "-b", "main"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowFilter", "true"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowAnySHA1InWant", "true"]).await?;
        let skill_md = "---\nname: alpha\ndescription: Interrupted HEAD\n---\ncomplete\n";
        write_repo_file(&src, "skills/alpha/SKILL.md", skill_md, 0o644)?;
        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v1"]).await?;
        let commit = run_test_git(&src, &["rev-parse", "HEAD"]).await?;
        let url = format!("file://{}", src.display());

        let bare_case = dir.path().join("bare-case.git");
        init(&bare_case).await?;
        assert_eq!(
            std::fs::metadata(&bare_case)?.permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(bare_case.join("config"))?
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let mut cfg = std::fs::read_to_string(bare_case.join("config"))?;
        cfg.push_str("\n[remote \"origin\"]\n\tpartialCloneFilter = blob:none\n");
        std::fs::write(bare_case.join("config"), cfg)?;
        assert!(
            has_partial_clone_config(&bare_case),
            "has_partial_clone_config must match partialCloneFilter case-insensitively"
        );

        let seed_interrupted = |target: &Path| {
            let target = target.to_path_buf();
            let url = url.clone();
            async move {
                init(&target).await?;
                run(
                    git_network(&target).args([
                        "fetch",
                        "-q",
                        "--no-tags",
                        "--filter=blob:none",
                        "--",
                        &url,
                        "HEAD",
                    ]),
                    None,
                )
                .await?;
                Ok::<_, anyhow::Error>(())
            }
        };

        let bare_filter_reject = dir.path().join("bare-filter-reject.git");
        seed_interrupted(&bare_filter_reject).await?;
        assert!(!has_commit(&bare_filter_reject, &commit).await);
        let reject_filter_log = dir.path().join("reject-filter-interrupted.log");
        let reject_filter_git = write_fake_git(
            dir.path(),
            "git-reject-filter-after-interrupted",
            &format!(
                r#"case " $* " in
  *" fetch "*)
    printf '%s\n' "$*" >> "{}"
    case " $* " in
      *" --filter=blob:none "*)
        echo "fatal: filter 'blob:none' not supported" >&2
        exit 128
        ;;
      *" --depth=1 "*)
        echo "fatal: dumb http transport does not support shallow capabilities" >&2
        exit 128
        ;;
    esac
    ;;
esac
exec git "$@""#,
                reject_filter_log.display()
            ),
        )?;
        let fetched_a = TEST_GIT_BIN
            .scope(reject_filter_git, async {
                fetch(&bare_filter_reject, &SkillSource::Git { url: url.clone() }).await
            })
            .await?;
        assert_eq!(fetched_a, commit);
        let reject_calls = read_lines(&reject_filter_log);
        assert!(
            reject_calls
                .iter()
                .any(|line| line.contains(".troupe-fallback-")),
            "expected unfiltered HEAD with missing Skill blobs to recover via scratch repo: {reject_calls:?}"
        );
        assert_eq!(
            std::fs::metadata(bare_filter_reject.join("config"))?
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        let bare_raw_path = dir.path().join("bare-raw-interrupted.git");
        seed_interrupted(&bare_raw_path).await?;
        assert!(!has_commit(&bare_raw_path, &commit).await);
        let raw_no_shallow_git = write_fake_git(
            dir.path(),
            "git-raw-no-shallow",
            r#"case " $* " in
  *" fetch "*" --depth=1 "*)
    echo "fatal: dumb http transport does not support shallow capabilities" >&2
    exit 128
    ;;
esac
exec git "$@""#,
        )?;
        let fetched_b = TEST_GIT_BIN
            .scope(raw_no_shallow_git, async {
                fetch(
                    &bare_raw_path,
                    &SkillSource::Git {
                        url: src.display().to_string(),
                    },
                )
                .await
            })
            .await?;
        assert_eq!(fetched_b, commit);

        let bare_fail_fallback = dir.path().join("bare-fail-fallback.git");
        seed_interrupted(&bare_fail_fallback).await?;
        let fail_scratch_git = write_fake_git(
            dir.path(),
            "git-fail-scratch",
            r#"case " $* " in
  *".troupe-fallback-"*" fetch "*)
    echo "fatal: remote error: access denied" >&2
    exit 128
    ;;
  *" fetch "*" --filter=blob:none "*)
    echo "fatal: filter 'blob:none' not supported" >&2
    exit 128
    ;;
  *" fetch "*" --depth=1 "*)
    echo "fatal: dumb http transport does not support shallow capabilities" >&2
    exit 128
    ;;
esac
exec git "$@""#,
        )?;
        assert!(
            TEST_GIT_BIN
                .scope(fail_scratch_git, async {
                    fetch(&bare_fail_fallback, &SkillSource::Git { url: url.clone() }).await
                })
                .await
                .is_err()
        );
        assert!(
            run(
                git_local(&bare_fail_fallback).args([
                    "rev-parse",
                    "--verify",
                    "refs/troupe/available"
                ]),
                None
            )
            .await
            .is_err(),
            "refs/troupe/available must never be updated when Skill blobs remain missing"
        );

        std::fs::remove_dir_all(&src)?;
        for bare in [&bare_filter_reject, &bare_raw_path] {
            assert!(has_commit(bare, &commit).await);
            let found = scan_local(bare, &commit).await?;
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].name, "alpha");
        }
        Ok(())
    }

    #[tokio::test]
    async fn business_errors_fast_fail_and_ensure_commit_does_not_repeat_filter_in_phase2()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("origin");
        std::fs::create_dir_all(&src)?;
        run_test_git(&src, &["init", "-q", "-b", "main"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowFilter", "true"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowAnySHA1InWant", "true"]).await?;
        write_repo_file(
            &src,
            "skills/alpha/SKILL.md",
            "---\nname: alpha\ndescription: Auth check\n---\nbody\n",
            0o644,
        )?;
        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v1"]).await?;
        let source = SkillSource::Git {
            url: format!("file://{}", src.display()),
        };

        for (tag, stderr_line, expect_substr) in [
            (
                "auth",
                "fatal: Authentication failed for 'https://example.invalid/repo.git/'",
                "Authentication failed",
            ),
            (
                "notfound",
                "fatal: repository 'https://example.invalid/repo.git' not found",
                "not found",
            ),
        ] {
            let blob_log = dir.path().join(format!("blob-{tag}.log"));
            let blob_git = write_fake_git(
                dir.path(),
                &format!("git-blob-{tag}"),
                &format!(
                    r#"case " $* " in
  *" fetch "*)
    printf '%s\n' "$*" >> "{}"
    case " $* " in
      *" --stdin "*)
        echo "{stderr_line}" >&2
        exit 128
        ;;
    esac
    ;;
esac
exec git "$@""#,
                    blob_log.display()
                ),
            )?;
            let bare_blob = dir.path().join(format!("bare-blob-{tag}.git"));
            let err = TEST_GIT_BIN
                .scope(blob_git, async { fetch(&bare_blob, &source).await })
                .await
                .unwrap_err();
            assert!(format!("{err:#}").contains(expect_substr), "{err:#}");
            let calls = read_lines(&blob_log);
            assert_eq!(
                calls.len(),
                2,
                "blob materialization business error ({tag}) must fast-fail without unfiltered fallback: {calls:?}"
            );
        }

        let fake_repo = dir.path().join("fake-ensure.git");
        std::fs::create_dir_all(&fake_repo)?;
        std::fs::write(fake_repo.join("HEAD"), "ref: refs/heads/main\n")?;
        std::fs::write(
            fake_repo.join("shallow"),
            "1111111111111111111111111111111111111111\n",
        )?;
        let commit = "1111111111111111111111111111111111111111";

        for (tag, stderr_line, expect_substr) in [
            (
                "auth",
                "fatal: Authentication failed for 'https://example.invalid/repo.git/'",
                "Authentication failed",
            ),
            (
                "notfound",
                "fatal: repository 'https://example.invalid/repo.git' not found",
                "not found",
            ),
        ] {
            let p1_log = dir.path().join(format!("ensure-p1-{tag}.log"));
            let p1_git = write_fake_git(
                dir.path(),
                &format!("git-ensure-p1-{tag}"),
                &format!(
                    r#"case " $* " in
  *" cat-file "*) exit 1 ;;
  *" fetch "*)
    printf '%s\n' "$*" >> "{}"
    echo "{stderr_line}" >&2
    exit 128
    ;;
esac
exit 1"#,
                    p1_log.display()
                ),
            )?;
            let err = TEST_GIT_BIN
                .scope(p1_git, async {
                    ensure_commit(
                        &fake_repo,
                        &SkillSource::Git {
                            url: "https://example.invalid/repo.git".into(),
                        },
                        commit,
                    )
                    .await
                })
                .await
                .unwrap_err();
            assert!(format!("{err:#}").contains(expect_substr), "{err:#}");
            let calls = read_lines(&p1_log);
            assert_eq!(
                calls.len(),
                1,
                "ensure_commit Phase 1 business error ({tag}) must fast-fail without Phase 2: {calls:?}"
            );
        }

        let p2_log = dir.path().join("ensure-no-repeat-filter.log");
        let p2_git = write_fake_git(
            dir.path(),
            "git-ensure-no-repeat-filter",
            &format!(
                r#"case " $* " in
  *" cat-file "*) exit 1 ;;
  *" fetch "*)
    printf '%s\n' "$*" >> "{}"
    case " $* " in
      *" --filter=blob:none "*)
        echo "fatal: filter 'blob:none' not supported" >&2
        exit 128
        ;;
      *" --unshallow "*)
        echo "fatal: remote error: access denied" >&2
        exit 128
        ;;
      *)
        echo "fatal: remote error: upload-pack: not our ref" >&2
        exit 128
        ;;
    esac
    ;;
esac
exit 1"#,
                p2_log.display()
            ),
        )?;
        assert!(
            TEST_GIT_BIN
                .scope(p2_git, async {
                    ensure_commit(
                        &fake_repo,
                        &SkillSource::Git {
                            url: "https://example.invalid/repo.git".into(),
                        },
                        commit,
                    )
                    .await
                })
                .await
                .is_err()
        );
        let p2_calls = read_lines(&p2_log);
        assert_eq!(
            p2_calls.len(),
            3,
            "unexpected ensure_commit calls: {p2_calls:?}"
        );
        assert!(p2_calls[0].contains("--filter=blob:none"));
        assert!(!p2_calls[1].contains("--filter=blob:none"));
        assert!(p2_calls[2].contains("--unshallow"));
        assert!(
            !p2_calls[2].contains("--filter=blob:none"),
            "ensure_commit Phase 2 must not resend --filter=blob:none after Phase 1 hit filter_unsupported: {p2_calls:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn chunked_blob_fetch_and_batch_check_parser_handle_boundaries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("origin");
        let bare = dir.path().join("bare.git");
        std::fs::create_dir_all(&src)?;
        run_test_git(&src, &["init", "-q", "-b", "main"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowFilter", "true"]).await?;
        run_test_git(&src, &["config", "uploadpack.allowAnySHA1InWant", "true"]).await?;
        write_repo_file(
            &src,
            "skills/alpha/SKILL.md",
            "---\nname: alpha\ndescription: Multi-file\n---\nbody\n",
            0o644,
        )?;
        for i in 0..4 {
            write_repo_file(
                &src,
                &format!("skills/alpha/references/doc-{i}.md"),
                &format!("doc content {i}\n"),
                0o644,
            )?;
        }
        run_test_git(&src, &["add", "-A"]).await?;
        run_test_git(&src, &["commit", "-q", "-m", "v1"]).await?;
        let commit = run_test_git(&src, &["rev-parse", "HEAD"]).await?;
        let url = format!("file://{}", src.display());

        init(&bare).await?;
        run(
            git_network(&bare).args([
                "fetch",
                "-q",
                "--no-tags",
                "--depth=1",
                "--filter=blob:none",
                "--",
                &url,
                "HEAD",
            ]),
            None,
        )
        .await?;
        let missing = missing_skill_blob_oids(&bare, &commit).await?;
        assert_eq!(missing.len(), 5);

        let batch_log = dir.path().join("chunked-blob.log");
        let batch_git = write_fake_git(
            dir.path(),
            "git-chunked-blob",
            &format!(
                r#"case " $* " in
  *" fetch "*" --stdin "*) printf '%s\n' "$*" >> "{}" ;;
esac
exec git "$@""#,
                batch_log.display()
            ),
        )?;
        TEST_GIT_BIN
            .scope(batch_git, async {
                fetch_missing_blobs_chunked(&bare, &url, &missing, 2).await
            })
            .await?;
        assert_eq!(read_lines(&batch_log).len(), 3);
        assert!(missing_skill_blob_oids(&bare, &commit).await?.is_empty());

        let oid_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned();
        let oid_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned();
        let ok_map = parse_cat_file_batch_check(
            format!("{oid_a} blob 12\n{oid_b} missing\n").as_bytes(),
            &[oid_a.clone(), oid_b.clone()],
        )?;
        assert_eq!(ok_map.get(&oid_a), Some(&Some(12)));
        assert_eq!(ok_map.get(&oid_b), Some(&None));
        assert!(parse_cat_file_batch_check(b"", std::slice::from_ref(&oid_a)).is_err());
        assert!(
            parse_cat_file_batch_check(
                format!("{oid_a} blob 12\n{oid_b} missing\n").as_bytes(),
                std::slice::from_ref(&oid_a),
            )
            .is_err()
        );
        assert!(
            parse_cat_file_batch_check(
                format!("{oid_b} blob 12\n").as_bytes(),
                std::slice::from_ref(&oid_a),
            )
            .is_err()
        );
        assert!(
            parse_cat_file_batch_check(
                format!("{oid_a} tree 42\n").as_bytes(),
                std::slice::from_ref(&oid_a),
            )
            .is_err()
        );
        Ok(())
    }
}
