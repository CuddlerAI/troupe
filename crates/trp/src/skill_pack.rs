use anyhow::{Context, Result, bail, ensure};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    ffi::OsStr,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Mutex, OnceLock},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command, time};
use troupe_contract::{config::SkillSource, domain::PackSkill};

const GIT_LIMIT: Duration = Duration::from_secs(300);

fn git_limit() -> Duration {
    std::env::var("TROUPE_GIT_TIMEOUT_SECS")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .map(Duration::from_secs)
        .unwrap_or(GIT_LIMIT)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Found {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub path: String,
    pub revision: String,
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
            path: self.found.path.clone(),
            enabled: self.enabled,
            conflict: self.conflict.clone(),
        }
    }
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

pub fn repository(data: &Path, pack: &str) -> PathBuf {
    data.join("skill-packs")
        .join(format!("{}.git", pack.trim_start_matches("skill-pack:")))
}

fn clean_git() -> Command {
    let mut cmd = Command::new("git");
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
            git(repo).args(["hash-object", "-w", "--no-filters", "--stdin"]),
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
            git(repo).args(["hash-object", "-w", "--no-filters", "--stdin-paths"]),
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
    let index = repo.join("troupe-snapshot.index");
    if index.exists() {
        std::fs::remove_file(&index)?;
    }
    run(
        git(repo)
            .env("GIT_INDEX_FILE", &index)
            .args(["update-index", "-z", "--index-info"]),
        Some(&info),
    )
    .await?;
    let tree = text(git(repo).env("GIT_INDEX_FILE", &index).arg("write-tree")).await?;
    std::fs::remove_file(&index)?;
    Ok(tree)
}

pub async fn fetch(repo: &Path, source: &SkillSource) -> Result<String> {
    if !repo.join("HEAD").exists() {
        init(repo).await?;
    }
    let commit = match source {
        SkillSource::Git { url } => {
            run(
                git(repo).args(["fetch", "-q", "--no-tags", "--", url, "HEAD"]),
                None,
            )
            .await
            .context("Cannot fetch Git repository")?;
            text(git(repo).args(["rev-parse", "--verify", "FETCH_HEAD^{commit}"])).await?
        }
        SkillSource::Directory { path } => {
            ensure!(
                Path::new(path).is_dir(),
                "Local directory not found: {path}"
            );
            let tree = snapshot(repo, Path::new(path)).await?;
            let mut commit = git(repo);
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
        git(repo).args(["update-ref", "refs/troupe/available", &commit]),
        None,
    )
    .await?;
    Ok(commit)
}

pub async fn has_commit(repo: &Path, commit: &str) -> bool {
    run(
        git(repo).args(["cat-file", "-e", &format!("{commit}^{{commit}}")]),
        None,
    )
    .await
    .is_ok()
}

pub async fn ensure_commit(repo: &Path, source: &SkillSource, commit: &str) -> Result<()> {
    ensure!(valid_commit(commit), "Invalid commit ID {commit}");
    if has_commit(repo, commit).await {
        return Ok(());
    }
    if let SkillSource::Git { url } = source {
        let _ = run(
            git(repo).args(["fetch", "-q", "--no-tags", "--", url, commit]),
            None,
        )
        .await;
        if has_commit(repo, commit).await {
            return Ok(());
        }
    }
    bail!("Commit not found in source: {commit}")
}

pub async fn keep(repo: &Path, commit: &str) -> Result<()> {
    run(
        git(repo).args(["update-ref", "refs/troupe/locked", commit]),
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
            return (name.is_some() || description.is_some()).then(|| SkillHeader {
                name: name.unwrap_or_default(),
                description: description.unwrap_or_default(),
            });
        }
        header.push_str(line);
        header.push('\n');
    }
    None
}

pub async fn scan(repo: &Path, commit: &str) -> Result<Vec<Found>> {
    let listing = run(
        git(repo).args(["ls-tree", "-r", "-t", "-z", "--full-tree", commit]),
        None,
    )
    .await?;
    let mut trees = std::collections::BTreeMap::new();
    let mut manifests = Vec::new();
    for item in listing.split(|b| *b == 0).filter(|i| !i.is_empty()) {
        let item = std::str::from_utf8(item)?;
        let (meta, path) = item.split_once('\t').context("invalid ls-tree output")?;
        let mut fields = meta.split(' ');
        let (_, kind, object) = (fields.next(), fields.next(), fields.next());
        let object = object.context("invalid ls-tree output")?.to_owned();
        match kind {
            Some("tree") => {
                trees.insert(path.to_owned(), object);
            }
            Some("blob") if path == "SKILL.md" || path.ends_with("/SKILL.md") => {
                let dir = path.strip_suffix("SKILL.md").unwrap().trim_end_matches('/');
                manifests.push((dir.to_owned(), object));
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
    let mut found: Vec<Found> = Vec::new();
    for (dir, blob) in manifests {
        if found
            .iter()
            .any(|f| f.path.is_empty() || dir.starts_with(&format!("{}/", f.path)))
        {
            continue;
        }
        let manifest = run(git(repo).args(["cat-file", "blob", &blob]), None).await?;
        let header = skill_header(&String::from_utf8_lossy(&manifest)).unwrap_or_default();
        let name = if valid_name(&header.name) {
            header.name
        } else {
            dir.rsplit('/').next().unwrap_or("").to_owned()
        };
        let revision = if dir.is_empty() {
            text(git(repo).args(["rev-parse", &format!("{commit}^{{tree}}")])).await?
        } else {
            trees.get(&dir).context("missing Skill tree")?.clone()
        };
        found.push(Found {
            name,
            description: Some(header.description.trim().to_owned()),
            path: dir,
            revision,
        });
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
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
        git(repo).args([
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
}
