mod holders;

use crate::prepare::{git_value, is_git_repository, project_worktree, repository_git};
use anyhow::{Context, Result, ensure};
use holders::busy;
pub use holders::{reap, stop_holders};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const AGY_FILES: [&str; 2] = [".agents/AGENTS.md", ".agents/hooks.json"];
const AGY_MARKER: &str = "# Troupe agy";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Scope {
    pub repository: PathBuf,
    pub root: PathBuf,
    pub integration: String,
    #[serde(default)]
    pub baseline: Option<String>,
    pub worktrees: Vec<PathBuf>,
    pub branches: Vec<Branch>,
    #[serde(default)]
    pub abandoning: bool,
    #[serde(default)]
    pub rechecking: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Branch {
    pub name: String,
    pub pull_request: PullRequest,
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub recovered_head: Option<String>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum PullRequest {
    Merged,
    Closed,
    None,
    Unknown,
}

fn git_ok(directory: &Path, args: &[&str]) -> Result<bool> {
    Ok(repository_git(directory)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success())
}

fn git_read(directory: &Path, args: &[&str]) -> Result<Option<String>> {
    let out = repository_git(directory)
        .args(args)
        .stderr(Stdio::null())
        .output()?;
    Ok(out
        .status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
}

pub fn delete_remote(repository: &Path, remote: &str, name: &str, expected: &str) -> Result<bool> {
    let lease = format!("--force-with-lease=refs/heads/{name}:{expected}");
    git_ok(
        repository,
        &["push", &lease, "--delete", "--", remote, name],
    )
}

fn git_run(directory: &Path, args: &[&str]) -> Result<std::result::Result<(), String>> {
    let out = repository_git(directory).args(args).output()?;
    Ok(if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    })
}

impl Scope {
    fn owned(&self, path: &Path) -> Result<bool> {
        if !path.is_absolute()
            || self.root.as_os_str().is_empty()
            || !path.starts_with(&self.root)
            || path == self.root
        {
            return Ok(false);
        }
        if !path.try_exists()? || !is_git_repository(&self.repository)? {
            return Ok(false);
        }
        Ok(path.canonicalize()?.starts_with(self.root.canonicalize()?)
            && project_worktree(&self.repository, path)?)
    }

    fn local_branch(&self, name: &str) -> Result<bool> {
        Ok(name.starts_with("troupe/")
            && git_ok(
                &self.repository,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{name}"),
                ],
            )?)
    }

    fn base(&self) -> Result<Vec<String>> {
        let mut refs: Vec<String> = self.baseline.iter().cloned().collect();
        let local = format!("refs/heads/{}", self.integration);
        if git_ok(
            &self.repository,
            &["rev-parse", "--verify", "--quiet", &local],
        )? {
            refs.push(local);
        }
        for line in git_value(
            &self.repository,
            &["for-each-ref", "--format=%(refname)", "refs/remotes"],
        )?
        .lines()
        {
            if line
                .strip_prefix("refs/remotes/")
                .and_then(|rest| rest.split_once('/'))
                .is_some_and(|(_, name)| name == self.integration)
            {
                refs.push(line.to_owned());
            }
        }
        Ok(refs)
    }

    fn count(&self, args: &[&str]) -> Result<u64> {
        Ok(git_value(&self.repository, args)?.trim().parse()?)
    }

    fn unpushed(&self, name: &str) -> Result<u64> {
        let branch = format!("refs/heads/{name}");
        let mut args = vec!["rev-list", "--count", &branch, "--not", "--remotes"];
        let base = self.base()?;
        args.extend(base.iter().map(String::as_str));
        self.count(&args)
    }

    fn detached_unpushed(&self, path: &Path) -> Result<Option<u64>> {
        if git_ok(path, &["symbolic-ref", "-q", "HEAD"])? {
            return Ok(None);
        }
        let created = git_read(path, &["reflog", "--format=%H", "HEAD"])?
            .and_then(|log| log.lines().last().map(str::to_owned));
        let mut args = vec!["rev-list", "--count", "HEAD", "--not", "--remotes"];
        let base = self.base()?;
        args.extend(base.iter().map(String::as_str));
        args.extend(created.as_deref());
        Ok(Some(git_value(path, &args)?.trim().parse()?))
    }

    fn branch_unpushed(&self, branch: &Branch) -> Result<u64> {
        if let Some(head) = &branch.recovered_head
            && git_value(
                &self.repository,
                &["rev-parse", &format!("refs/heads/{}", branch.name)],
            )? == *head
        {
            return Ok(0);
        }
        if let (PullRequest::Merged | PullRequest::Closed, Some(head)) =
            (branch.pull_request, &branch.head)
            && git_ok(
                &self.repository,
                &[
                    "merge-base",
                    "--is-ancestor",
                    &format!("refs/heads/{}", branch.name),
                    head,
                ],
            )?
        {
            return Ok(0);
        }
        self.unpushed(&branch.name)
    }

    fn ahead(&self, name: &str) -> Result<u64> {
        let branch = format!("refs/heads/{name}");
        let mut args = vec!["rev-list", "--count", &branch, "--not"];
        let base = self.base()?;
        ensure!(
            !base.is_empty(),
            "Integration branch {} not found",
            self.integration
        );
        args.extend(base.iter().map(String::as_str));
        self.count(&args)
    }
}

pub fn problems(scope: &Scope) -> Result<Vec<String>> {
    if !is_git_repository(&scope.repository)? {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    for path in &scope.worktrees {
        if !scope.owned(path)? {
            continue;
        }
        let status = git_value(path, &["status", "--porcelain=v1", "--untracked-files=all"])?;
        if !status.trim().is_empty() {
            found.push(format!("{} has uncommitted changes", path.display()));
        }
        if let Some(count) = scope.detached_unpushed(path)?
            && count > 0
        {
            found.push(format!(
                "{} has unpushed commits on no branch: {count}",
                path.display()
            ));
        }
    }
    for branch in &scope.branches {
        if !scope.local_branch(&branch.name)? {
            continue;
        }
        let count = scope.branch_unpushed(branch)?;
        if count > 0 {
            found.push(format!("{} has unpushed commits: {count}", branch.name));
        }
    }
    Ok(found)
}

pub fn check(input: &str) -> Result<()> {
    let scope: Scope = serde_json::from_str(input)?;
    println!("{}", json!({"problems": problems(&scope)?}));
    Ok(())
}

fn exclude_path(repository: &Path) -> Result<PathBuf> {
    Ok(PathBuf::from(git_value(
        repository,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/exclude",
        ],
    )?))
}

fn tracked(path: &Path, name: &str) -> Result<bool> {
    Ok(!git_value(path, &["ls-files", "--", name])?.is_empty())
}

fn excluded_by_troupe(repository: &Path) -> Result<Vec<String>> {
    let text = match fs::read_to_string(exclude_path(repository)?) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let lines: Vec<&str> = text.lines().collect();
    Ok(lines
        .windows(2)
        .filter(|pair| pair[0] == AGY_MARKER)
        .filter_map(|pair| pair[1].strip_prefix('/').map(str::to_owned))
        .collect())
}

fn drop_exclude_lines(repository: &Path, names: &[&str]) -> Result<()> {
    let path = exclude_path(repository)?;
    let file = fs::OpenOptions::new().read(true).write(true).open(&path)?;
    file.lock()?;
    let text = fs::read_to_string(&path)?;
    let lines: Vec<&str> = text.lines().collect();
    let mut kept = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if lines[index] == AGY_MARKER
            && let Some(next) = lines.get(index + 1)
            && names.iter().any(|name| *next == format!("/{name}"))
        {
            index += 2;
            continue;
        }
        kept.push(lines[index]);
        index += 1;
    }
    let mut body = kept.join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    let mut staged =
        tempfile::NamedTempFile::new_in(path.parent().context("missing git info directory")?)?;
    staged.write_all(body.as_bytes())?;
    staged.as_file().sync_all()?;
    staged.persist(&path)?;
    Ok(())
}

fn leftover_marker(path: &Path) -> Result<PathBuf> {
    Ok(
        PathBuf::from(git_value(path, &["rev-parse", "--absolute-git-dir"])?)
            .join("troupe-archive-leftover"),
    )
}

fn leftover_id(path: &Path) -> Result<String> {
    let marker = leftover_marker(path)?;
    if !marker.try_exists()? {
        let mut staged = tempfile::NamedTempFile::new_in(
            marker.parent().context("Missing Git working directory")?,
        )?;
        staged.write_all(trp::channels::random_id()?.as_bytes())?;
        staged.as_file().sync_all()?;
        staged.persist_noclobber(&marker)?;
    }
    Ok(fs::read_to_string(marker)?)
}

pub fn clean(scope: &Scope) -> Result<Value> {
    if !is_git_repository(&scope.repository)? {
        return Ok(json!({"removed":[],"kept":[]}));
    }
    let mut removed = Vec::new();
    let mut kept = Vec::new();
    let troupe_lines = excluded_by_troupe(&scope.repository)?;
    for path in &scope.worktrees {
        if !scope.owned(path)? {
            continue;
        }
        if scope.abandoning || scope.rechecking {
            let branch = git_read(path, &["symbolic-ref", "--quiet", "--short", "HEAD"])?
                .map(|s| s.trim_end().to_owned());
            if branch.as_ref().is_some_and(|b| {
                !b.starts_with("troupe/") || !scope.branches.iter().any(|r| &r.name == b)
            }) {
                kept.push(
                    json!({"path":path,"reason":"The checked-out branch does not belong to this Worktree. Nothing was deleted."}),
                );
                continue;
            }
            let dirty = !git_value(path, &["status", "--porcelain=v1", "--untracked-files=all"])?
                .is_empty();
            let unpushed = match &branch {
                Some(b) => {
                    if let Some(info) = scope.branches.iter().find(|x| &x.name == b) {
                        scope.branch_unpushed(info)?
                    } else {
                        scope.unpushed(b)?
                    }
                }
                None => scope.detached_unpushed(path)?.unwrap_or(0),
            };
            if dirty || unpushed > 0 {
                let reason = if dirty {
                    "Uncommitted changes"
                } else {
                    "Unpushed commits"
                };
                let mut row = json!({"path":path,"branch":branch,"reason":reason,"headSha":git_value(path,&["rev-parse","HEAD"])?});
                if scope.abandoning {
                    row["canDelete"] = json!(true);
                    row["id"] = json!(leftover_id(path)?);
                }
                kept.push(row);
                continue;
            }
        }
        for name in AGY_FILES {
            let file = path.join(name);
            if troupe_lines.iter().any(|line| line == name)
                && file.is_file()
                && !file.is_symlink()
                && !tracked(path, name)?
            {
                fs::remove_file(&file)?;
            }
        }
        let agents = path.join(".agents");
        if agents.is_dir() && !agents.is_symlink() && fs::read_dir(&agents)?.next().is_none() {
            fs::remove_dir(&agents)?;
        }
        let location = path.to_str().context("Git worktree path is not UTF-8")?;
        match git_run(&scope.repository, &["worktree", "remove", "--", location])? {
            Ok(()) => removed.push(location.to_owned()),
            Err(_) => kept.push(
                json!({"path":location,"branch":null,"reason":"Cannot remove the Git worktree. Check for changes or locks."}),
            ),
        }
    }
    let listing = git_value(&scope.repository, &["worktree", "list", "--porcelain"])?;
    let remaining: Vec<PathBuf> = listing
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .collect();
    let checked_out: Vec<&str> = listing
        .lines()
        .filter_map(|line| line.strip_prefix("branch refs/heads/"))
        .collect();
    let repository = scope
        .repository
        .to_str()
        .context("Repository path is not UTF-8")?;
    let unused: Vec<&str> = AGY_FILES
        .iter()
        .copied()
        .filter(|name| troupe_lines.iter().any(|line| line == name))
        .filter(|name| {
            !remaining
                .iter()
                .any(|tree| tree.join(name).exists() && !tracked(tree, name).unwrap_or(true))
        })
        .collect();
    if !unused.is_empty() {
        drop_exclude_lines(&scope.repository, &unused)?;
    }
    for branch in &scope.branches {
        let name = branch.name.as_str();
        if !scope.local_branch(name)? {
            continue;
        }
        if kept
            .iter()
            .any(|row| row["canDelete"] == true && row["branch"] == name)
        {
            continue;
        }
        if checked_out.contains(&name) {
            kept.push(
                json!({"path":repository,"branch":name,"reason":"The branch is still checked out in a Git worktree"}),
            );
            continue;
        }
        if let Some(head) = &branch.recovered_head {
            if git_ok(
                &scope.repository,
                &["update-ref", "-d", &format!("refs/heads/{name}"), head],
            )? {
                removed.push(name.to_owned());
            } else {
                kept.push(json!({"path":repository, "branch":name,"reason":"Branch changed after cleanup. Local commits were preserved."}));
            }
            continue;
        }
        let unpushed = scope.branch_unpushed(branch)?;
        let remote = git_value(
            &scope.repository,
            &[
                "config",
                "--default",
                "origin",
                &format!("branch.{name}.remote"),
            ],
        )?;
        let remote_head = if matches!(
            branch.pull_request,
            PullRequest::Merged | PullRequest::Closed
        ) && git_ok(&scope.repository, &["remote", "get-url", "--", &remote])?
        {
            let listed = git_read(
                &scope.repository,
                &[
                    "ls-remote",
                    "--heads",
                    "--",
                    &remote,
                    &format!("refs/heads/{name}"),
                ],
            )?;
            let Some(listed) = listed else {
                kept.push(json!({"path":repository,"branch":name,"reason":format!("Cannot read this branch on {remote}. Both copies were kept.")}));
                continue;
            };
            listed.split_whitespace().next().map(str::to_owned)
        } else {
            None
        };
        let local_head = git_value(
            &scope.repository,
            &["rev-parse", &format!("refs/heads/{name}")],
        )?;
        let keep = match (branch.pull_request, &branch.head) {
            (PullRequest::Merged, None) => Some("No head recorded at PR merge".to_owned()),
            (PullRequest::Merged, Some(merged)) if local_head.trim() != merged => {
                Some("Local head differs from the head at PR merge".to_owned())
            }
            (PullRequest::Merged, Some(merged))
                if remote_head.as_ref().is_some_and(|head| head != merged) =>
            {
                Some("Remote head differs from the head at PR merge".to_owned())
            }
            (PullRequest::Closed, _) if remote_head.is_none() => {
                Some("PR closed and remote branch deleted. Keeping the only remaining copy of the commits.".to_owned())
            }
            _ => None,
        };
        let keep = keep.or(match branch.pull_request {
            PullRequest::Merged | PullRequest::Closed | PullRequest::Unknown if unpushed > 0 => {
                Some(format!("{unpushed} unpushed commits"))
            }
            PullRequest::None | PullRequest::Unknown => {
                let ahead = scope.ahead(name)?;
                (ahead > 0).then(|| match branch.pull_request {
                    PullRequest::None => {
                        format!("No PR opened. Commits ahead of the integration branch: {ahead}")
                    }
                    _ => format!(
                        "Cannot read PR status. Commits ahead of the integration branch: {ahead}"
                    ),
                })
            }
            _ => None,
        });
        if let Some(reason) = keep {
            kept.push(json!({"path":repository,"branch":name,"reason":reason}));
            continue;
        }
        if git_run(&scope.repository, &["branch", "-D", "--", name])?.is_err() {
            kept.push(
                json!({"path":repository,"branch":name,"reason":"Cannot delete local branch"}),
            );
            continue;
        }
        removed.push(name.to_owned());
        if let (PullRequest::Merged, Some(_), Some(merged)) =
            (branch.pull_request, &remote_head, &branch.head)
        {
            let target = format!("{remote}/{name}");
            if scope.abandoning {
                continue;
            }
            if delete_remote(&scope.repository, &remote, name, merged)? {
                removed.push(target);
            } else {
                kept.push(json!({"path":repository,"branch":target,"reason":"Remote branch changed after verification or push failed. Branch retained."}));
            }
        }
    }
    for row in &mut kept {
        if row["headSha"].is_null()
            && let Some(name) = row["branch"].as_str()
            && scope.local_branch(name)?
        {
            row["headSha"] = json!(git_value(
                &scope.repository,
                &["rev-parse", &format!("refs/heads/{name}")]
            )?);
        }
    }
    Ok(json!({"removed":removed,"kept":kept}))
}

pub fn retain_checkout(repository: &str, directory: &str, branch: &str, id: &str) -> Result<Value> {
    let repo = Path::new(repository);
    ensure!(
        id.len() == 32
            && id.bytes().all(|b| b.is_ascii_hexdigit())
            && branch.starts_with("troupe/"),
        "Invalid checkout identity"
    );
    let target = format!("{directory}.leftover-{id}");
    let retained = format!("troupe/leftover-{id}");
    let moved = Path::new(&target).try_exists()?;
    let path = Path::new(if moved { target.as_str() } else { directory });
    let exists = path.try_exists()?;
    ensure!(
        !path.is_symlink() && (!exists || project_worktree(repo, path)?),
        "Checkout ownership changed"
    );
    if !moved {
        let reference = format!("refs/heads/{branch}");
        git_value(repo, &["check-ref-format", &reference])?;
        if git_ok(repo, &["show-ref", "--verify", "--quiet", &reference])? {
            let checkout = git_value(
                repo,
                &["for-each-ref", "--format=%(worktreepath)", &reference],
            )?;
            if checkout.is_empty() || checkout == directory {
                git_value(repo, &["branch", "-m", branch, &retained])?;
            }
        }
    }
    if !exists {
        return Ok(Value::Null);
    }
    if !moved && !git_ok(repo, &["worktree", "move", "--", directory, &target])? {
        ensure!(
            path.join(".gitmodules").is_file() && !Path::new(&target).try_exists()?,
            "Unable to move checkout"
        );
        fs::rename(path, &target)?;
    }
    let path = Path::new(&target);
    if path.join(".gitmodules").is_file() {
        git_value(repo, &["worktree", "repair", "--", &target])?;
    }
    let current = git_read(path, &["symbolic-ref", "--quiet", "--short", "HEAD"])?
        .map(|s| s.trim_end().to_owned());
    let owned = current.as_ref().is_none_or(|name| name == &retained);
    Ok(json!({"id":leftover_id(path)?,"path":path,"branch":current,
        "headSha":git_value(path,&["rev-parse","HEAD"])?,"canDelete":owned,
        "reason":if owned { "Preserved after offline takeover" } else { "Checked out on another branch. Review it manually." }}))
}

const PLAIN_DIRECTORY: &str = "Cannot discard leftovers in a plain directory";
const UNKNOWN_DIRECTORY: &str = "Directory missing from creation record";
const UNKNOWN_BRANCH: &str = "Branch missing from creation record";
const OWNERSHIP_CHANGED: &str = "Directory ownership changed";
const REPLACED: &str = "Original directory replaced";
const BRANCH_CHANGED: &str = "Checked-out branch changed";
const BUSY: &str = "Processes still using the directory";
const RECORD_FAILED: &str = "Cannot record pending local branch deletion";
const REMOVE_FAILED: &str = "Cannot delete directory";
const MOVED: &str = "Original directory moved. Check the remaining branch.";
const CHECKED_OUT: &str = "Branch checked out elsewhere";
const LOCAL_CHANGED: &str = "Local branch changed. Branch retained.";
const CLEAR_FAILED: &str = "Cannot clear branch deletion record";

pub fn discard_reason(message: &str) -> Option<&str> {
    matches!(
        message,
        PLAIN_DIRECTORY
            | UNKNOWN_DIRECTORY
            | UNKNOWN_BRANCH
            | OWNERSHIP_CHANGED
            | REPLACED
            | BRANCH_CHANGED
            | BUSY
            | RECORD_FAILED
            | REMOVE_FAILED
            | MOVED
            | CHECKED_OUT
            | LOCAL_CHANGED
            | CLEAR_FAILED
    )
    .then_some(message)
}

pub fn discard(
    input: &str,
    location: &str,
    id: &str,
    archived_head: &str,
    branch: Option<&str>,
) -> Result<()> {
    let scope: Scope = serde_json::from_str(input)?;
    ensure!(is_git_repository(&scope.repository)?, PLAIN_DIRECTORY);
    let path = Path::new(location);
    ensure!(scope.worktrees.iter().any(|p| p == path), UNKNOWN_DIRECTORY);
    if let Some(name) = branch {
        ensure!(
            name.starts_with("troupe/") && scope.branches.iter().any(|b| b.name == name),
            UNKNOWN_BRANCH
        );
    }
    let intent = format!("refs/troupe/archive-discard/{id}");
    if path.try_exists()? {
        ensure!(scope.owned(path)? && !path.is_symlink(), OWNERSHIP_CHANGED);
        ensure!(
            fs::read_to_string(leftover_marker(path)?).ok().as_deref() == Some(id),
            REPLACED
        );
        let current = git_read(path, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
        ensure!(
            current.as_deref().map(str::trim_end) == branch,
            BRANCH_CHANGED
        );
        if git_value(path, &["rev-parse", "HEAD"])? != archived_head {
            println!("headChanged");
            return Ok(());
        }
        ensure!(busy(&[location])?.is_empty(), BUSY);
        if branch.is_some() {
            let head = archived_head;
            ensure!(
                git_ok(&scope.repository, &["update-ref", &intent, head])?,
                RECORD_FAILED
            );
        }
        ensure!(
            git_ok(
                &scope.repository,
                &["worktree", "remove", "--force", "--", location]
            )?,
            REMOVE_FAILED
        );
    }
    if let Some(name) = branch
        && scope.local_branch(name)?
    {
        let expected = git_read(
            &scope.repository,
            &["rev-parse", "--verify", "--quiet", &intent],
        )?
        .context(MOVED)?;
        let reference = format!("refs/heads/{name}");
        let listing = git_value(&scope.repository, &["worktree", "list", "--porcelain"])?;
        ensure!(
            !listing
                .lines()
                .any(|line| line.strip_prefix("branch ") == Some(&reference)),
            CHECKED_OUT
        );
        ensure!(
            git_ok(
                &scope.repository,
                &["update-ref", "-d", &reference, expected.trim()]
            )?,
            LOCAL_CHANGED
        );
    }
    if branch.is_some() {
        ensure!(
            git_ok(&scope.repository, &["update-ref", "-d", &intent])?,
            CLEAR_FAILED
        );
    }
    Ok(())
}

pub fn remove(input: &str) -> Result<()> {
    let scope: Scope = serde_json::from_str(input)?;
    println!("{}", clean(&scope)?);
    Ok(())
}

pub fn processes(directories: &[&str]) -> Result<()> {
    println!("{}", Value::Array(busy(directories)?));
    Ok(())
}

pub(crate) const COPY_LIMIT: u64 = 1024 * 1024;
const DRAFT_ARCHIVE_LIMIT: u64 = 16 * 1024 * 1024;
const DRAFT_ENTRY_LIMIT: usize = 16_384;

fn append_draft_file(
    archive: &mut tar::Builder<impl Write>,
    path: &Path,
    relative: &Path,
    remaining: &mut u64,
) -> Result<()> {
    use rustix::fs::{Mode, OFlags, open};
    use std::{io::Read, os::unix::fs::PermissionsExt};

    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = fs::File::from(open(path, flags, Mode::empty())?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > COPY_LIMIT.min(*remaining) {
        return Ok(());
    }
    let mut header = tar::Header::new_gnu();
    header.set_metadata_in_mode(&meta, tar::HeaderMode::Deterministic);
    header.set_mode(meta.permissions().mode() & 0o777);
    let name = relative.as_os_str().as_encoded_bytes();
    let slot = &mut header.as_old_mut().name;
    if name.len() > slot.len() {
        archive.append_pax_extensions([("path", name)])?;
    }
    let len = name.len().min(slot.len());
    slot[..len].copy_from_slice(&name[..len]);
    header.set_cksum();
    let mut data = file.take(meta.len());
    archive.append(&header, &mut data)?;
    ensure!(
        data.limit() == 0,
        "Draft file changed during archival: {}",
        path.display()
    );
    *remaining -= meta.len();
    Ok(())
}

pub fn draft(source: &Path, output: impl Write) -> Result<()> {
    use std::collections::{BTreeSet, VecDeque};

    ensure!(
        source.symlink_metadata()?.is_dir(),
        "Invalid draft directory"
    );
    let mut archive = tar::Builder::new(output);
    let mut remaining = DRAFT_ARCHIVE_LIMIT;
    let mut entries_left = DRAFT_ENTRY_LIMIT;
    let mut dirs = VecDeque::from([PathBuf::from(".")]);
    while let Some(dir) = dirs.pop_front() {
        if entries_left == 0 || remaining == 0 {
            break;
        }
        let mut entries = BTreeSet::new();
        for entry in fs::read_dir(source.join(&dir))? {
            let name = entry?.file_name();
            if dir == Path::new(".") && name == "attachments" {
                continue;
            }
            entries.insert((name != "task.md", name));
            if entries.len() > entries_left {
                entries.pop_last();
            }
        }
        entries_left -= entries.len();
        for (_, name) in entries {
            if remaining == 0 {
                break;
            }
            let relative = dir.join(&name);
            let path = source.join(&relative);
            let meta = path.symlink_metadata()?;
            if meta.is_dir() {
                if matches!(
                    name.to_str(),
                    Some(
                        ".venv"
                            | "venv"
                            | "node_modules"
                            | "target"
                            | "__pycache__"
                            | ".pytest_cache"
                    )
                ) {
                    continue;
                }
                match path.join(".git").symlink_metadata() {
                    Ok(_) => continue,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        dirs.push_back(relative)
                    }
                    Err(error) => return Err(error.into()),
                }
            } else if meta.is_file() && meta.len() <= COPY_LIMIT.min(remaining) {
                append_draft_file(&mut archive, &path, &relative, &mut remaining)?;
            }
        }
    }
    archive.finish()?;
    Ok(())
}

pub fn draft_file(source: &str, output: &str) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    let file = fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(output)?;
    draft(Path::new(source), &file)?;
    println!("{}", file.metadata()?.len());
    Ok(())
}

fn markdown(directory: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let kind = entry.file_type()?;
        if kind.is_symlink() || name.starts_with('.') {
            continue;
        }
        if kind.is_dir() {
            if matches!(
                name.as_ref(),
                "skills" | "troupe" | "attachments" | "node_modules" | "target" | "dist" | "build"
            ) {
                continue;
            }
            let child = entry.path();
            match fs::symlink_metadata(child.join(".git")) {
                Ok(_) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    markdown(&child, found)?
                }
                Err(error) => return Err(error.into()),
            }
        } else if kind.is_file() && name.ends_with(".md") && !name.starts_with("handoff-") {
            found.push(entry.path());
        }
    }
    Ok(())
}

pub fn conclusions(directory: &str, delivered: &[&str]) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let mut paths = Vec::new();
    let root = Path::new(directory);
    if root.is_dir() {
        markdown(root, &mut paths)?;
    }
    paths.sort();
    let mut rows = Vec::new();
    for path in delivered.iter().map(PathBuf::from).chain(paths) {
        if rows.iter().any(|row: &Value| row["path"] == json!(path)) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        rows.push(json!({
            "path": path,
            "size": meta.len(),
            "private": meta.mode() & 0o044 == 0,
        }));
    }
    println!("{}", Value::Array(rows));
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectCleanup {
    pub command: Option<String>,
    pub cwd: PathBuf,
    pub session: String,
    pub resources: Vec<String>,
    pub roots: Vec<PathBuf>,
}

fn project_result(input: &str) -> Result<Value> {
    let job: ProjectCleanup = serde_json::from_str(input)?;
    if let Some(command) = job.command.as_deref().filter(|c| !c.trim().is_empty()) {
        let cwd = if job.cwd.is_dir() {
            job.cwd.clone()
        } else {
            PathBuf::from(std::env::var_os("HOME").context("missing HOME")?)
        };
        let mut child = Command::new("sh")
            .args(["-c", command])
            .current_dir(cwd)
            .env(trp::SESSION_ENV, &job.session)
            .stdin(Stdio::piped())
            .stdout(std::io::stderr())
            .spawn()?;
        let mut stdin = child.stdin.take().context("missing cleanup stdin")?;
        for line in &job.resources {
            let _ = writeln!(stdin, "{line}");
        }
        drop(stdin);
        ensure!(child.wait()?.success(), "Project cleanup command failed");
    }
    let roots: Vec<PathBuf> = job
        .roots
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect();
    let mut removed = Vec::new();
    let mut kept = Vec::new();
    for line in &job.resources {
        let path = Path::new(line);
        if !path.is_absolute() || !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
            continue;
        }
        let parent = path.parent().and_then(|parent| parent.canonicalize().ok());
        let in_root = parent
            .as_ref()
            .is_some_and(|parent| roots.iter().any(|root| parent.starts_with(root)));
        if !in_root {
            kept.push(json!({"path":line,"reason":"Outside Project directory. Nothing deleted."}));
            continue;
        }
        let in_git = parent
            .as_deref()
            .is_some_and(|parent| is_git_repository(parent).unwrap_or(false));
        if in_git {
            fs::remove_file(path)?;
            removed.push(line.clone());
        } else {
            kept.push(json!({"path":line,"reason":"Files in plain non-Git directories are preserved. Nothing deleted."}));
        }
    }
    Ok(json!({"removed":removed,"kept":kept}))
}

pub fn project(input: &str) -> Result<()> {
    println!("{}", project_result(input)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft_listing(source: &Path, output: &Path) -> Result<Vec<String>> {
        draft(source, fs::File::create(output)?)?;
        let result = Command::new("tar").arg("-tf").arg(output).output()?;
        assert!(result.status.success(), "{result:?}");
        Ok(String::from_utf8(result.stdout)?
            .lines()
            .map(str::to_owned)
            .collect())
    }

    #[test]
    fn draft_preserves_tar_paths_and_skips_checkouts_caches_and_special_files() -> Result<()> {
        use std::os::unix::{fs::symlink, net::UnixListener};
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().join("draft");
        let output = fixture.path().join("draft.tar");
        for dir in [
            "attachments",
            "nested/.venv",
            "venv",
            "node_modules",
            "target",
            "__pycache__",
            ".pytest_cache",
            "repo/.git",
            "nested/worktree",
            "nested/attachments",
        ] {
            fs::create_dir_all(root.join(dir))?;
            fs::write(root.join(dir).join("item"), "file")?;
        }
        fs::write(root.join("repo/README.md"), "checkout")?;
        fs::write(root.join("nested/worktree/.git"), "gitdir: elsewhere")?;
        fs::write(root.join("task.md"), "keep")?;
        fs::write(root.join("too-big"), vec![0; 1024 * 1024 + 1])?;
        let long = "x".repeat(120);
        fs::write(root.join(&long), "long")?;
        symlink(root.join("task.md"), root.join("link"))?;
        symlink(fixture.path(), root.join("outside"))?;
        let _socket = UnixListener::bind(root.join("socket"))?;
        rustix::fs::mkfifoat(rustix::fs::CWD, root.join("pipe"), rustix::fs::Mode::RUSR)?;
        assert_eq!(
            draft_listing(&root, &output)?,
            [
                "./task.md",
                &format!("./{long}"),
                "./nested/attachments/item"
            ]
        );
        let task = Command::new("tar")
            .arg("-xOf")
            .arg(output)
            .arg("./task.md")
            .output()?;
        assert!(task.status.success(), "{task:?}");
        assert_eq!(task.stdout, b"keep");
        Ok(())
    }

    #[test]
    fn draft_prioritizes_root_files_within_the_payload_budget() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().join("draft");
        let output = fixture.path().join("draft.tar");
        fs::create_dir_all(root.join("a"))?;
        for index in (0..18).rev() {
            fs::File::create(root.join(format!("a/{index:02}")))?.set_len(1024 * 1024)?;
        }
        fs::File::create(root.join("task.md"))?.set_len(1024 * 1024)?;
        let names = draft_listing(&root, &output)?;
        assert_eq!(names.len(), 16);
        assert_eq!(names[0], "./task.md");
        assert_eq!(names[15], "./a/14");
        Ok(())
    }

    #[test]
    fn draft_empty_or_fully_filtered_is_a_valid_tar() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().join("draft");
        let output = fixture.path().join("draft.tar");
        fs::create_dir(&root)?;
        assert!(draft_listing(&root, &output)?.is_empty());
        fs::create_dir(root.join("attachments"))?;
        fs::write(root.join("attachments/private"), "skip")?;
        assert!(draft_listing(&root, &output)?.is_empty());
        Ok(())
    }

    fn git(directory: &Path, args: &[&str]) {
        let status = repository_git(directory)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.org"])
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        repo: PathBuf,
        root: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let origin = dir.path().join("origin.git");
        let repo = dir.path().join("repo");
        let root = dir.path().join("trees");
        fs::create_dir_all(&repo).unwrap();
        git(
            dir.path(),
            &["init", "--bare", "-b", "integration", "origin.git"],
        );
        git(&repo, &["init", "-b", "integration"]);
        git(&repo, &["commit", "--allow-empty", "-m", "base"]);
        git(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&repo, &["push", "-u", "origin", "integration"]);
        Fixture {
            _dir: dir,
            repo,
            root,
        }
    }

    const TAKEOVER: &str = "1234567890abcdef1234567890abcdef";

    #[test]
    fn retain_detached_checkout_keeps_changes_and_releases_delivery_branch() -> Result<()> {
        let f = fixture();
        let (dir, branch) = f.tree("rd");
        git(&dir, &["checkout", "--detach"]);
        fs::write(dir.join("draft"), "unsaved")?;
        let item = retain_checkout(
            f.repo.to_str().unwrap(),
            dir.to_str().unwrap(),
            &branch,
            TAKEOVER,
        )?;
        assert!(item["branch"].is_null());
        assert_eq!(item["canDelete"], true);
        let kept = f.root.join(format!("rd.leftover-{TAKEOVER}"));
        assert_eq!(fs::read_to_string(kept.join("draft"))?, "unsaved");
        assert!(!f.branch_exists(&branch));
        assert!(f.branch_exists(&format!("troupe/leftover-{TAKEOVER}")));
        assert!(!git_ok(&kept, &["symbolic-ref", "--quiet", "HEAD"])?);
        retain_checkout(
            f.repo.to_str().unwrap(),
            dir.to_str().unwrap(),
            &branch,
            TAKEOVER,
        )?;
        Ok(())
    }

    #[test]
    fn retain_missing_checkout_preserves_the_last_local_commit() -> Result<()> {
        let f = fixture();
        let (dir, branch) = f.tree("rd");
        git(&dir, &["commit", "--allow-empty", "-m", "offline"]);
        let old = git_value(&dir, &["rev-parse", "HEAD"])?;
        fs::remove_dir_all(&dir)?;
        for _ in 0..2 {
            assert!(
                retain_checkout(
                    f.repo.to_str().unwrap(),
                    dir.to_str().unwrap(),
                    &branch,
                    TAKEOVER
                )?
                .is_null()
            );
        }
        assert!(!f.branch_exists(&branch));
        assert_eq!(
            git_value(
                &f.repo,
                &["rev-parse", &format!("troupe/leftover-{TAKEOVER}")]
            )?,
            old
        );
        Ok(())
    }

    #[test]
    fn retain_switched_checkout_leaves_the_user_branch_intact() -> Result<()> {
        let f = fixture();
        let (dir, branch) = f.tree("rd");
        git(&dir, &["checkout", "-b", "local-user"]);
        let item = retain_checkout(
            f.repo.to_str().unwrap(),
            dir.to_str().unwrap(),
            &branch,
            TAKEOVER,
        )?;
        assert_eq!(item["canDelete"], false);
        let kept = f.root.join(format!("rd.leftover-{TAKEOVER}"));
        assert_eq!(
            git_value(&kept, &["branch", "--show-current"])?,
            "local-user"
        );
        assert!(!f.branch_exists(&branch));
        Ok(())
    }

    impl Fixture {
        fn tree(&self, agent: &str) -> (PathBuf, String) {
            let branch = format!("troupe/{agent}/1-task");
            let path = self.root.join(agent);
            git(
                &self.repo,
                &[
                    "worktree",
                    "add",
                    "-b",
                    &branch,
                    path.to_str().unwrap(),
                    "integration",
                ],
            );
            (path, branch)
        }
        fn scope(&self, trees: &[&Path], branches: &[(&str, PullRequest)]) -> Scope {
            Scope {
                abandoning: false,
                rechecking: false,
                repository: self.repo.clone(),
                root: self.root.clone(),
                integration: "integration".into(),
                baseline: None,
                worktrees: trees.iter().map(|p| p.to_path_buf()).collect(),
                branches: branches
                    .iter()
                    .map(|(name, pull_request)| Branch {
                        name: (*name).into(),
                        pull_request: *pull_request,
                        recovered_head: None,
                        head: (*pull_request == PullRequest::Merged && self.branch_exists(name))
                            .then(|| {
                                git_value(&self.repo, &["rev-parse", &format!("refs/heads/{name}")])
                                    .unwrap()
                                    .trim()
                                    .to_owned()
                            }),
                    })
                    .collect(),
            }
        }
        fn branch_exists(&self, name: &str) -> bool {
            git_ok(
                &self.repo,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{name}"),
                ],
            )
            .unwrap()
        }
        fn remote_exists(&self, name: &str) -> bool {
            !git_value(&self.repo, &["ls-remote", "--heads", "origin", name])
                .unwrap()
                .is_empty()
        }
    }

    #[test]
    fn markdown_skips_nested_repositories_and_build_trees() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join(".git"))?;
        let pane = root.path().join("panes/rd");
        for name in [
            "worktree/docs",
            "repo/.git",
            "node_modules/pkg",
            "target",
            "dist",
            "build",
        ] {
            let dir = pane.join(name);
            fs::create_dir_all(&dir)?;
            fs::write(dir.join("README.md"), "not a result")?;
        }
        fs::write(
            pane.join("worktree/.git"),
            "gitdir: /repo/.git/worktrees/rd",
        )?;
        fs::write(pane.join("repo/README.md"), "not a result")?;
        fs::write(pane.join("result.md"), "done")?;
        let mut found = Vec::new();
        markdown(root.path(), &mut found)?;
        assert_eq!(found, [pane.join("result.md")]);
        Ok(())
    }

    #[test]
    fn archive_files_excludes_skills_troupe_and_private_or_public_attachments() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        for (name, mode) in [
            ("report.md", 0o644),
            ("skills/a.md", 0o644),
            ("troupe/b.md", 0o644),
            ("attachments/000a-notes.md", 0o600),
            ("attachments/000b-notes.md", 0o644),
        ] {
            let path = root.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, name).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
        let mut files = Vec::new();
        markdown(root.path(), &mut files).unwrap();
        assert_eq!(
            files,
            [root.path().join("report.md")],
            "Exclude attachments alongside skills and troupe when collecting archive files"
        );
    }

    #[test]
    fn origin_only_integration_distinguishes_merged_and_unpushed_work() -> Result<()> {
        let f = fixture();
        let (tree, branch) = f.tree("rd");
        git(&f.repo, &["branch", "-m", "main"]);
        let scope = f.scope(&[&tree], &[(&branch, PullRequest::Unknown)]);
        git(&tree, &["commit", "--allow-empty", "-m", "delivery"]);
        assert_eq!(
            problems(&scope)?,
            [format!("{branch} has unpushed commits: 1")]
        );
        git(&tree, &["push", "origin", "HEAD:refs/heads/integration"]);
        assert!(problems(&scope)?.is_empty());
        clean(&scope)?;
        assert!(!tree.exists());
        assert!(!f.branch_exists(&branch));
        assert!(!f.branch_exists("integration"));
        Ok(())
    }

    #[test]
    fn dirty_trees_and_unpushed_commits_are_reported() {
        let f = fixture();
        let (path, branch) = f.tree("rd");
        let scope = f.scope(&[&path], &[(&branch, PullRequest::Merged)]);
        assert!(problems(&scope).unwrap().is_empty());
        fs::write(path.join("draft.txt"), "x").unwrap();
        let found = problems(&scope).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("uncommitted changes"), "{found:?}");
        git(&path, &["add", "draft.txt"]);
        git(&path, &["commit", "-m", "work"]);
        let found = problems(&scope).unwrap();
        assert_eq!(found, vec![format!("{branch} has unpushed commits: 1")]);
        git(&path, &["push", "-u", "origin", &branch]);
        assert!(problems(&scope).unwrap().is_empty());
    }

    #[test]
    fn abandoning_a_merged_branch_keeps_its_remote_ref() {
        let f = fixture();
        let (dir, branch) = f.tree("rd");
        git(&dir, &["push", "-u", "origin", &branch]);
        let mut scope = f.scope(&[&dir], &[(&branch, PullRequest::Merged)]);
        scope.abandoning = true;
        clean(&scope).unwrap();
        assert!(!dir.exists());
        assert!(!f.branch_exists(&branch));
        assert!(f.remote_exists(&branch));
    }

    #[test]
    fn replay_preserves_a_new_unpushed_detached_review_commit() {
        let f = fixture();
        let dir = f.root.join("review");
        git(
            &f.repo,
            &[
                "worktree",
                "add",
                "--detach",
                dir.to_str().unwrap(),
                "integration",
            ],
        );
        let mut scope = f.scope(&[&dir], &[]);
        assert!(problems(&scope).unwrap().is_empty());
        git(&dir, &["commit", "--allow-empty", "-m", "offline work"]);
        scope.rechecking = true;
        let result = clean(&scope).unwrap();
        assert_eq!(result["kept"][0]["reason"], "Unpushed commits");
        assert_eq!(
            result["kept"][0]["headSha"],
            git_value(&dir, &["rev-parse", "HEAD"]).unwrap()
        );
        assert_ne!(result["kept"][0]["canDelete"], true);
        assert!(dir.exists());
    }

    #[test]
    fn branches_follow_the_pull_request_rules() {
        let f = fixture();
        let (merged_tree, merged) = f.tree("merged");
        let (closed_tree, closed) = f.tree("closed");
        let (none_tree, none) = f.tree("none");
        let (ahead_tree, ahead) = f.tree("ahead");
        let (unknown_tree, unknown) = f.tree("unknown");
        let (plain_tree, plain) = f.tree("plain");
        for (tree, branch) in [
            (&merged_tree, &merged),
            (&closed_tree, &closed),
            (&ahead_tree, &ahead),
            (&unknown_tree, &unknown),
        ] {
            fs::write(tree.join("work.txt"), "x").unwrap();
            git(tree, &["add", "work.txt"]);
            git(tree, &["commit", "-m", "work"]);
            git(tree, &["push", "-u", "origin", branch]);
        }
        git(&f.repo, &["branch", "user/keep"]);
        let scope = f.scope(
            &[
                &merged_tree,
                &closed_tree,
                &none_tree,
                &ahead_tree,
                &unknown_tree,
                &plain_tree,
            ],
            &[
                (&merged, PullRequest::Merged),
                (&closed, PullRequest::Closed),
                (&none, PullRequest::None),
                (&ahead, PullRequest::None),
                (&unknown, PullRequest::Unknown),
                (&plain, PullRequest::Unknown),
                ("user/keep", PullRequest::Merged),
            ],
        );
        let result = clean(&scope).unwrap();
        for tree in [
            &merged_tree,
            &closed_tree,
            &none_tree,
            &ahead_tree,
            &unknown_tree,
            &plain_tree,
        ] {
            assert!(!tree.exists(), "{result}");
        }
        assert!(!f.branch_exists(&merged));
        assert!(!f.remote_exists(&merged));
        assert!(!f.branch_exists(&closed));
        assert!(f.remote_exists(&closed));
        assert!(!f.branch_exists(&none));
        assert!(f.branch_exists(&ahead), "{result}");
        assert!(f.remote_exists(&ahead));
        assert!(f.branch_exists(&unknown), "{result}");
        assert!(f.remote_exists(&unknown));
        assert!(!f.branch_exists(&plain), "{result}");
        assert!(f.branch_exists("user/keep"));
        let kept = result["kept"].to_string();
        assert!(
            kept.contains("No PR opened. Commits ahead of the integration branch: 1"),
            "{result}"
        );
        assert!(
            kept.contains("Cannot read PR status. Commits ahead of the integration branch: 1"),
            "{result}"
        );
        assert_eq!(result["kept"][0]["branch"], json!(ahead), "{result}");
    }

    #[test]
    fn a_dirty_tree_is_never_removed() {
        let f = fixture();
        let (path, branch) = f.tree("rd");
        fs::write(path.join("draft.txt"), "x").unwrap();
        let result = clean(&f.scope(&[&path], &[(&branch, PullRequest::Merged)])).unwrap();
        assert!(path.join("draft.txt").exists());
        assert!(f.branch_exists(&branch));
        assert_eq!(result["kept"].as_array().unwrap().len(), 2, "{result}");
    }

    #[test]
    fn agy_exclude_lines_stay_while_another_tree_uses_them() {
        let f = fixture();
        let (first, first_branch) = f.tree("first");
        let (second, _) = f.tree("second");
        for tree in [&first, &second] {
            fs::create_dir(tree.join(".agents")).unwrap();
            for name in AGY_FILES {
                fs::write(tree.join(name), "troupe").unwrap();
            }
        }
        let exclude = exclude_path(&f.repo).unwrap();
        fs::write(
            &exclude,
            format!(
                "user-line\n{AGY_MARKER}\n/.agents/AGENTS.md\n{AGY_MARKER}\n/.agents/hooks.json\n"
            ),
        )
        .unwrap();
        let result = clean(&f.scope(&[&first], &[(&first_branch, PullRequest::None)])).unwrap();
        assert!(!first.exists(), "{result}");
        assert!(
            fs::read_to_string(&exclude)
                .unwrap()
                .contains("/.agents/AGENTS.md")
        );
        let second_branch = "troupe/second/1-task";
        clean(&f.scope(&[&second], &[(second_branch, PullRequest::None)])).unwrap();
        assert!(!second.exists());
        assert_eq!(fs::read_to_string(&exclude).unwrap(), "user-line\n");
    }

    #[test]
    fn paths_outside_the_root_are_left_alone() {
        let f = fixture();
        let outside = f.repo.parent().unwrap().join("outside");
        git(
            &f.repo,
            &[
                "worktree",
                "add",
                "-b",
                "troupe/x/1-task",
                outside.to_str().unwrap(),
                "integration",
            ],
        );
        let scope = f.scope(&[&outside], &[]);
        let result = clean(&scope).unwrap();
        assert!(outside.exists(), "{result}");
    }

    #[test]
    fn a_process_inside_a_directory_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = Command::new("sleep")
            .arg("30")
            .current_dir(dir.path())
            .spawn()
            .unwrap();
        let found = busy(&[dir.path().to_str().unwrap()]).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(
            found.iter().any(|row| row["pid"] == child.id()
                && row["started"]
                    .as_str()
                    .is_some_and(|value| !value.is_empty())),
            "{found:?}"
        );
    }

    #[test]
    fn a_detached_tree_with_its_own_commit_is_reported() {
        let f = fixture();
        let path = f.root.join("review");
        git(
            &f.repo,
            &[
                "worktree",
                "add",
                "--detach",
                path.to_str().unwrap(),
                "integration",
            ],
        );
        let scope = f.scope(&[&path], &[]);
        assert!(problems(&scope).unwrap().is_empty());
        git(&path, &["commit", "--allow-empty", "-m", "detached"]);
        let found = problems(&scope).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("on no branch"), "{found:?}");
    }

    #[test]
    fn ignored_files_do_not_block_and_go_with_the_tree() {
        let f = fixture();
        let (path, branch) = f.tree("rd");
        fs::write(exclude_path(&f.repo).unwrap(), "/out/\n").unwrap();
        fs::create_dir(path.join("out")).unwrap();
        fs::write(path.join("out/result.md"), "x").unwrap();
        let scope = f.scope(&[&path], &[(&branch, PullRequest::None)]);
        assert!(problems(&scope).unwrap().is_empty());
        let result = clean(&scope).unwrap();
        assert!(!path.exists(), "{result}");
    }

    #[test]
    fn a_merged_branch_that_moved_after_the_merge_is_kept() {
        let f = fixture();
        let (local_tree, local) = f.tree("local");
        let (remote_tree, remote) = f.tree("remote");
        for (tree, branch) in [(&local_tree, &local), (&remote_tree, &remote)] {
            git(tree, &["commit", "--allow-empty", "-m", "work"]);
            git(tree, &["push", "-u", "origin", branch]);
        }
        let scope = f.scope(
            &[&local_tree, &remote_tree],
            &[
                (&local, PullRequest::Merged),
                (&remote, PullRequest::Merged),
            ],
        );
        git(
            &local_tree,
            &["commit", "--allow-empty", "-m", "after merge"],
        );
        git(&local_tree, &["push", "origin", &local]);
        let other = f.repo.parent().unwrap().join("other");
        let origin = f.repo.parent().unwrap().join("origin.git");
        git(
            f.repo.parent().unwrap(),
            &["clone", origin.to_str().unwrap(), other.to_str().unwrap()],
        );
        git(&other, &["checkout", &remote]);
        git(
            &other,
            &["commit", "--allow-empty", "-m", "pushed by someone else"],
        );
        git(&other, &["push", "origin", &remote]);
        let result = clean(&scope).unwrap();
        assert!(f.branch_exists(&local), "{result}");
        assert!(f.remote_exists(&local), "{result}");
        assert!(f.branch_exists(&remote), "{result}");
        assert!(f.remote_exists(&remote), "{result}");
        let kept = result["kept"].to_string();
        assert!(
            kept.contains("Local head differs from the head at PR merge"),
            "{result}"
        );
        assert!(
            kept.contains("Remote head differs from the head at PR merge"),
            "{result}"
        );
    }

    #[test]
    fn project_cleanup_gets_the_session_and_resources_then_resource_files_go() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-b", "integration"]);
        let resource = dir.path().join("resource.db");
        fs::write(&resource, "x").unwrap();
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        let seen = dir.path().join("seen.txt");
        let command = format!(
            "{{ echo \"$TROUPE_SESSION\"; cat; }} > '{}'",
            seen.display()
        );
        let elsewhere = tempfile::tempdir().unwrap();
        let outside = elsewhere.path().join("outside.db");
        fs::write(&outside, "x").unwrap();
        let input = json!({
            "command": command,
            "cwd": dir.path(),
            "session": "42",
            "resources": [resource, folder, "relative.txt", outside],
            "roots": [dir.path()],
        });
        project(&input.to_string()).unwrap();
        assert_eq!(
            fs::read_to_string(&seen).unwrap(),
            format!(
                "42\n{}\n{}\nrelative.txt\n{}\n",
                resource.display(),
                folder.display(),
                outside.display()
            )
        );
        assert!(!resource.exists());
        assert!(folder.is_dir());
        assert!(outside.exists());
    }

    #[test]
    fn an_old_review_tree_left_by_a_rebase_does_not_block() {
        let f = fixture();
        let (path, branch) = f.tree("rd");
        git(&path, &["commit", "--allow-empty", "-m", "first"]);
        git(&path, &["push", "-u", "origin", &branch]);
        let review = f.root.join("review");
        git(
            &f.repo,
            &[
                "worktree",
                "add",
                "--detach",
                review.to_str().unwrap(),
                &branch,
            ],
        );
        git(
            &path,
            &["commit", "--amend", "--allow-empty", "-m", "rebased"],
        );
        git(&path, &["push", "--force", "origin", &branch]);
        let scope = f.scope(&[&path, &review], &[(&branch, PullRequest::Merged)]);
        assert_eq!(problems(&scope).unwrap(), Vec::<String>::new());
        git(
            &review,
            &["commit", "--allow-empty", "-m", "made in review"],
        );
        assert_eq!(problems(&scope).unwrap().len(), 1);
    }

    #[test]
    fn a_squash_merged_branch_whose_remote_was_deleted_is_not_unpushed() {
        let f = fixture();
        let (path, branch) = f.tree("rd");
        git(&path, &["commit", "--allow-empty", "-m", "work"]);
        git(&path, &["push", "-u", "origin", &branch]);
        let scope = f.scope(&[&path], &[(&branch, PullRequest::Merged)]);
        git(&f.repo, &["push", "origin", "--delete", &branch]);
        git(&f.repo, &["fetch", "--prune", "origin"]);
        assert_eq!(scope.unpushed(&branch).unwrap(), 1);
        assert_eq!(problems(&scope).unwrap(), Vec::<String>::new());
        let result = clean(&scope).unwrap();
        assert!(!f.branch_exists(&branch), "{result}");
    }

    #[test]
    fn the_remote_branch_is_deleted_only_at_the_expected_head() {
        let f = fixture();
        let (path, branch) = f.tree("rd");
        git(&path, &["commit", "--allow-empty", "-m", "work"]);
        git(&path, &["push", "-u", "origin", &branch]);
        let head = git_value(&f.repo, &["rev-parse", &branch]).unwrap();
        let base = git_value(&f.repo, &["rev-parse", "integration"]).unwrap();
        assert!(!delete_remote(&f.repo, "origin", &branch, base.trim()).unwrap());
        assert!(f.remote_exists(&branch));
        assert!(delete_remote(&f.repo, "origin", &branch, head.trim()).unwrap());
        assert!(!f.remote_exists(&branch));
    }

    #[test]
    fn an_unreachable_remote_keeps_the_branch_with_a_reason() {
        let f = fixture();
        let (path, branch) = f.tree("rd");
        git(&path, &["commit", "--allow-empty", "-m", "work"]);
        git(&path, &["push", "-u", "origin", &branch]);
        let scope = f.scope(&[&path], &[(&branch, PullRequest::Merged)]);
        let missing = f.repo.parent().unwrap().join("missing.git");
        git(
            &f.repo,
            &["remote", "set-url", "origin", missing.to_str().unwrap()],
        );
        let result = clean(&scope).unwrap();
        assert!(f.branch_exists(&branch), "{result}");
        assert!(
            result["kept"]
                .to_string()
                .contains("Cannot read this branch on origin"),
            "{result}"
        );
    }

    #[test]
    fn a_closed_branch_whose_remote_was_deleted_is_kept() {
        let f = fixture();
        let (path, branch) = f.tree("rd");
        git(&path, &["commit", "--allow-empty", "-m", "work"]);
        git(&path, &["push", "-u", "origin", &branch]);
        let head = git_value(&f.repo, &["rev-parse", &branch]).unwrap();
        let mut scope = f.scope(&[&path], &[(&branch, PullRequest::Closed)]);
        scope.branches[0].head = Some(head.trim().to_owned());
        git(&f.repo, &["push", "origin", "--delete", &branch]);
        git(&f.repo, &["fetch", "--prune", "origin"]);
        assert_eq!(problems(&scope).unwrap(), Vec::<String>::new());
        let result = clean(&scope).unwrap();
        assert!(f.branch_exists(&branch), "{result}");
        assert!(
            result["kept"]
                .to_string()
                .contains("PR closed and remote branch deleted. Keeping the only remaining copy of the commits."),
            "{result}"
        );
    }

    #[test]
    fn plain_directory_archive_skips_git_and_preserves_all_user_files() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain-project");
        fs::create_dir_all(plain.join("sub")).unwrap();
        let note = plain.join("note.md");
        let nested = plain.join("sub/data.txt");
        let hidden = plain.join(".env.local");
        fs::write(&note, "important note").unwrap();
        fs::write(&nested, "nested payload").unwrap();
        fs::write(&hidden, "keep hidden").unwrap();

        let scope = Scope {
            repository: plain.clone(),
            root: PathBuf::new(),
            integration: String::new(),
            baseline: None,
            worktrees: vec![plain.clone(), plain.join("sub")],
            branches: vec![Branch {
                name: "troupe/rd/0123-task".into(),
                pull_request: PullRequest::None,
                recovered_head: None,
                head: None,
            }],
            abandoning: false,
            rechecking: false,
        };
        assert_eq!(problems(&scope).unwrap(), Vec::<String>::new());
        assert_eq!(clean(&scope).unwrap(), json!({"removed":[],"kept":[]}));
        assert!(
            discard(
                &json!({
                    "repository": plain,
                    "root": "",
                    "integration": "",
                    "worktrees": [plain],
                    "branches": [],
                })
                .to_string(),
                plain.to_str().unwrap(),
                "id-1",
                "0000000000000000000000000000000000000000",
                None,
            )
            .is_err()
        );
        let cleanup_input = json!({
            "command": null,
            "cwd": plain,
            "session": "0123456789abcdef0123456789abcdef",
            "resources": [note, nested],
            "roots": [plain],
        });
        let cleaned = project_result(&cleanup_input.to_string()).unwrap();
        assert_eq!(
            cleaned["removed"],
            json!([]),
            "archive::project must preserve files in plain non-Git directories: {cleaned}"
        );
        assert_eq!(
            cleaned["kept"].as_array().unwrap().len(),
            2,
            "archive::project must preserve files in plain non-Git directories: {cleaned}"
        );

        assert_eq!(
            fs::read_to_string(&note).unwrap(),
            "important note",
            "archive::project must preserve files in plain non-Git directories"
        );
        assert_eq!(
            fs::read_to_string(&nested).unwrap(),
            "nested payload",
            "archive::project must preserve files in plain non-Git directories"
        );
        assert_eq!(fs::read_to_string(&hidden).unwrap(), "keep hidden");
    }
}
