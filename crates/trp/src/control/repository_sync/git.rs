use super::*;
use std::{
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) fn fetch_with_timeout(command: &mut Command, timeout: Duration) -> Result<bool> {
    Ok(run_with_timeout(command.stderr(Stdio::null()), timeout)?
        .is_some_and(|out| out.status.success()))
}

pub(crate) fn run_with_timeout(
    command: &mut Command,
    timeout: Duration,
) -> Result<Option<std::process::Output>> {
    use rustix::process::{Pid, Signal, kill_process_group};
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    let result = collect_output(&mut child, timeout);
    if !matches!(result, Ok(Some(_))) {
        if let Some(pid) = Pid::from_raw(child.id() as i32) {
            let _ = kill_process_group(pid, Signal::KILL);
        }
        let _ = child.kill();
        child.wait()?;
    }
    result
}

fn collect_output(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Result<Option<std::process::Output>> {
    use rustix::fs::{OFlags, fcntl_setfl};
    use std::io::{ErrorKind, Read};
    let mut pipe = child.stderr.take();
    if let Some(pipe) = &pipe {
        rustix::io::retry_on_intr(|| fcntl_setfl(pipe, OFlags::NONBLOCK))?;
    }
    let mut stderr = Vec::new();
    let mut buffer = [0; 8192];
    let deadline = Instant::now() + timeout;
    loop {
        let status = match child.try_wait() {
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            status => status?,
        };
        let mut read = 0;
        if let Some(pipe) = &mut pipe {
            match pipe.read(&mut buffer) {
                Ok(n) => {
                    read = n;
                    stderr.drain(..(stderr.len() + n).saturating_sub(buffer.len()));
                    stderr.extend_from_slice(&buffer[..n]);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        if let Some(status) = status
            && read == 0
        {
            return Ok(Some(std::process::Output {
                status,
                stdout: Vec::new(),
                stderr,
            }));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        if read == 0 {
            #[allow(clippy::disallowed_methods)]
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn remote_name(repo: &Path) -> Result<Option<String>> {
    let remotes = git_value(repo, &["remote"])?;
    Ok(remotes
        .lines()
        .find(|r| *r == "origin")
        .or_else(|| remotes.lines().next())
        .map(str::to_owned))
}

fn shareable_location(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.starts_with('-')
        || raw.contains("::")
        || raw.chars().any(char::is_control)
    {
        return None;
    }
    if raw.contains("://") {
        let mut url = url::Url::parse(raw).ok()?;
        match url.scheme() {
            "file" => {
                if !url.username().is_empty() || url.password().is_some() {
                    return None;
                }
            }
            "http" | "https" | "git" | "ssh" => {
                if url.scheme() != "ssh" {
                    url.set_username("").ok()?;
                }
                url.set_password(None).ok()?;
            }
            _ => return None,
        }
        url.set_query(None);
        url.set_fragment(None);
        return Some(url.into());
    }
    if let Some((user, location)) = raw.split_once('@') {
        let (host, path) = location.split_once(':')?;
        if user.is_empty()
            || !user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            || host.is_empty()
            || host.contains(['/', '@', ' '])
            || path.is_empty()
        {
            return None;
        }
    }
    Some(raw.to_owned())
}

pub(super) fn origin(repo: &Path) -> Option<String> {
    let remote = remote_name(repo).ok()??;
    let raw = git_value(repo, &["remote", "get-url", "--", &remote]).ok()?;
    shareable_location(&raw)
}

pub(super) fn configure_origin(repo: &Path, remote: Option<&str>) -> Result<()> {
    match remote {
        Some("") => {
            if git_value(repo, &["remote"])?.lines().any(|r| r == "origin") {
                git_value(repo, &["remote", "remove", "origin"])?;
            }
        }
        Some(raw) => {
            let url = shareable_location(raw).context("Cannot safely reuse Git remote URL")?;
            git_value(repo, &["config", "--", "remote.origin.url", &url])?;
            git_value(
                repo,
                &[
                    "config",
                    "--",
                    "remote.origin.fetch",
                    "+refs/heads/*:refs/remotes/origin/*",
                ],
            )?;
        }
        None => {}
    }
    Ok(())
}

pub(super) fn fetch(
    repo: &Path,
    remote: &str,
    revision: &str,
    managed: bool,
) -> Result<Option<String>> {
    let remote = if managed && !remote.is_empty() {
        remote.to_owned()
    } else {
        remote_name(repo)?.unwrap_or_else(|| remote.to_owned())
    };
    if remote.is_empty() {
        return Ok(None);
    }
    if remote.starts_with('-') || remote.contains("::") {
        return Ok(None);
    }
    let head = if revision.is_empty() {
        "HEAD".to_owned()
    } else if git_value(
        repo,
        &["check-ref-format", &format!("refs/heads/{revision}")],
    )
    .is_ok()
    {
        format!("refs/heads/{revision}")
    } else {
        "HEAD".into()
    };
    let mut command = repository_git(repo);
    command
        .args([
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "--refmap=",
            "--",
            &remote,
            &head,
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file");
    if fetch_with_timeout(&mut command, Duration::from_secs(45))? {
        Ok(resolve(repo, "FETCH_HEAD").ok())
    } else {
        Ok(None)
    }
}

pub(super) fn recover(repo: &Path, branch: &str, sha: &str, owned_checkout: &str) -> Result<()> {
    validate_sha(sha)?;
    ensure!(branch.starts_with("troupe/"), "invalid delivery branch");
    let name = format!("refs/heads/{branch}");
    git_value(repo, &["check-ref-format", &name])?;
    if let Ok(current) = resolve(repo, &name) {
        if current == sha
            || git_value(repo, &["merge-base", "--is-ancestor", sha, &current]).is_ok()
        {
            return Ok(());
        }
        git_value(repo, &["merge-base", "--is-ancestor", &current, sha])
            .context("Delivery branch diverged on primary Machine")?;
        let checkout = git_value(repo, &["for-each-ref", "--format=%(worktreepath)", &name])?;
        if !checkout.is_empty() {
            let checkout = Path::new(&checkout).canonicalize()?;
            ensure!(
                !owned_checkout.is_empty()
                    && checkout != repo.canonicalize()?
                    && checkout == Path::new(owned_checkout).canonicalize()?,
                "Another Git worktree uses the delivery branch"
            );
            ensure!(
                git_value(&checkout, &["symbolic-ref", "HEAD"])? == name
                    && git_value(
                        &checkout,
                        &["status", "--porcelain", "--untracked-files=all"]
                    )?
                    .is_empty(),
                "Uncommitted changes in delivery directory on primary Machine"
            );
            git_value(
                &checkout,
                &["merge", "--ff-only", "--no-overwrite-ignore", sha],
            )?;
            return Ok(());
        }
    }
    git_value(
        repo,
        &[
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--refmap=",
            "--",
            ".",
            &format!("{sha}:{name}"),
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_shareable_git_locations_cross_machines_or_enter_cache_config() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let repo = temp.path();
        git_value(repo, &["init"])?;
        for (raw, expected) in [
            (
                "https://user:placeholder@host/repo?key=value",
                Some("https://host/repo"),
            ),
            (
                "ssh://git:placeholder@host/repo",
                Some("ssh://git@host/repo"),
            ),
            ("git@host:team/repo", Some("git@host:team/repo")),
            ("/local/repo with spaces", Some("/local/repo with spaces")),
            ("-invalid", None),
            ("helper::invalid", None),
            ("user:placeholder@host:repo", None),
            ("ssh://user:placeholder@/repo", None),
        ] {
            git_value(repo, &["config", "--", "remote.origin.url", raw])?;
            assert_eq!(origin(repo).as_deref(), expected);
            git_value(repo, &["remote", "remove", "origin"])?;
            let configured = configure_origin(repo, Some(raw));
            assert_eq!(configured.is_ok(), expected.is_some());
            assert_eq!(
                git_value(repo, &["config", "--get", "remote.origin.url"])
                    .ok()
                    .as_deref(),
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn verbose_git_hooks_cannot_block_a_push_on_a_full_pipe() -> Result<()> {
        let mut hook = Command::new("sh");
        hook.args([
            "-c",
            "head -c 262144 /dev/zero >&2 && printf '! [remote rejected]' >&2",
        ])
        .stderr(Stdio::piped());
        let output =
            run_with_timeout(&mut hook, Duration::from_secs(3))?.context("push timed out")?;
        assert!(output.status.success());
        assert_eq!(output.stderr.len(), 8192);
        assert!(output.stderr.ends_with(b"! [remote rejected]"));
        Ok(())
    }

    #[test]
    fn an_unresponsive_git_transport_returns_in_time_for_bundle_fallback() -> Result<()> {
        let mut command = Command::new("sleep");
        command.arg("120");
        let started = Instant::now();
        assert!(!fetch_with_timeout(
            &mut command,
            Duration::from_millis(150)
        )?);
        assert!(started.elapsed() < Duration::from_secs(5));
        Ok(())
    }
}
