use crate::prepare::{
    current_branch, git_value, has_origin, has_ref, invalid_branch_name, is_git_repository,
    repository_git,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, UNIX_EPOCH},
};
use troupe_contract::params::{BranchListResult, BranchLocation, BranchWriteResult, ProjectBranch};

#[derive(Serialize, Deserialize)]
pub(crate) enum Operation {
    List {
        integration: String,
        fetch: bool,
    },
    Create {
        name: String,
        base_ref: String,
        push: bool,
    },
    Push {
        name: String,
    },
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Reply {
    List(BranchListResult),
    Write(BranchWriteResult),
    Unavailable,
    Rejected(String),
}

fn list(repo: &Path, integration: &str, fetch: bool) -> Result<BranchListResult> {
    let has_origin = has_origin(repo)?;
    if fetch && has_origin {
        ensure!(
            crate::repository_git::fetch_with_timeout(
                repository_git(repo)
                    .env("GIT_TERMINAL_PROMPT", "0")
                    .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file")
                    .args([
                        "fetch",
                        "--prune",
                        "--no-tags",
                        "--no-recurse-submodules",
                        "--refmap=",
                        "--",
                        "origin",
                        "+refs/heads/*:refs/remotes/origin/*"
                    ]),
                Duration::from_secs(30),
            )?,
            "Could not fetch origin. Check the connection and Git permissions."
        );
    }
    let refs = git_value(
        repo,
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%09%(objectname:short)%09%(committerdate:unix)%09%(symref)",
            "--",
            "refs/heads/",
            "refs/remotes/origin/",
        ],
    )?;
    let mut branches = BTreeMap::new();
    let mut origin_head = None;
    for line in refs.lines() {
        let mut fields = line.split('\t');
        let reference = fields.next().context("Missing Git reference")?;
        let (name, location) = if let Some(name) = reference.strip_prefix("refs/heads/") {
            (name, BranchLocation::Local)
        } else if let Some(name) = reference.strip_prefix("refs/remotes/origin/") {
            if name == "HEAD" {
                origin_head = fields
                    .nth(2)
                    .and_then(|r| r.strip_prefix("refs/remotes/origin/"));
                continue;
            }
            (name, BranchLocation::Origin)
        } else {
            continue;
        };
        branches
            .entry(name)
            .and_modify(|branch: &mut ProjectBranch| branch.location = BranchLocation::Both)
            .or_insert(ProjectBranch {
                name: name.to_owned(),
                location,
                head_sha: fields.next().context("Missing Git commit")?.to_owned(),
                committed_at: fields
                    .next()
                    .context("Missing Git commit date")?
                    .parse::<i64>()?
                    * 1000,
            });
    }
    let current = if integration.is_empty() {
        current_branch(repo)?
    } else {
        Some(integration.to_owned())
    };
    let default_base_ref = current
        .as_deref()
        .and_then(|name| branches.get(name))
        .or_else(|| origin_head.and_then(|name| branches.get(name)))
        .or_else(|| branches.get("main"))
        .or_else(|| branches.get("master"))
        .or_else(|| branches.values().next())
        .map(|branch| {
            if branch.location == BranchLocation::Origin {
                format!("origin/{}", branch.name)
            } else if branch.name.starts_with("origin/") || branch.name.starts_with("refs/heads/") {
                format!("refs/heads/{}", branch.name)
            } else {
                branch.name.clone()
            }
        });
    let fetch_head = git_value(repo, &["rev-parse", "--git-path", "FETCH_HEAD"])?;
    let synced_at = std::fs::metadata(repo.join(fetch_head))
        .and_then(|file| file.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_millis() as u64);
    Ok(BranchListResult {
        branches: branches.into_values().collect(),
        has_origin,
        default_base_ref,
        synced_at,
    })
}

fn local_ref(repo: &Path, name: &str) -> Result<String> {
    let reference = format!("refs/heads/{name}");
    ensure!(
        !invalid_branch_name(name) && git_value(repo, &["check-ref-format", &reference]).is_ok(),
        "Invalid Git branch name."
    );
    Ok(reference)
}

fn network(repo: &Path, args: &[&str]) -> Result<std::process::Output> {
    crate::repository_git::run_with_timeout(
        repository_git(repo)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file")
            .stderr(std::process::Stdio::piped())
            .args(args),
        Duration::from_secs(20),
    )?
    .context("The connection to origin timed out.")
}

fn push(repo: &Path, reference: &str) -> Result<()> {
    let out = network(
        repo,
        &[
            "push",
            "-u",
            "--",
            "origin",
            &format!("{reference}:{reference}"),
        ],
    )?;
    if out.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&out.stderr).to_lowercase();
    anyhow::bail!(if error.contains("rejected") {
        "Origin rejected the push. Check branch permissions and repository rules."
    } else if error.contains("authentication") || error.contains("permission denied") {
        "Git authentication failed. Check access to origin."
    } else {
        "Git could not push the branch. Check the connection and write access to origin."
    })
}

fn write(repo: &Path, name: &str, base: Option<&str>, publish: bool) -> Result<BranchWriteResult> {
    let reference = local_ref(repo, name)?;
    let origin = has_origin(repo)?;
    if let Some(base) = base {
        ensure!(
            !has_ref(repo, &reference)? && !has_ref(repo, &format!("refs/remotes/origin/{name}"))?,
            "This branch already exists. Select it from the list."
        );
        let start = if let Some(branch) = base.strip_prefix("origin/") {
            local_ref(repo, branch)?;
            format!("refs/remotes/origin/{branch}")
        } else {
            local_ref(repo, base.strip_prefix("refs/heads/").unwrap_or(base))?
        };
        ensure!(has_ref(repo, &start)?, "Base branch does not exist.");
        if origin && publish {
            let check = network(
                repo,
                &[
                    "ls-remote",
                    "--exit-code",
                    "--heads",
                    "--",
                    "origin",
                    &reference,
                ],
            )?;
            ensure!(
                !check.status.success(),
                "This branch already exists on origin. Fetch and select it from the list."
            );
            ensure!(
                check.status.code() == Some(2),
                "Cannot verify the branch name on origin. Check the connection and retry."
            );
        }
        git_value(repo, &["branch", "--no-track", "--", name, &start])?;
    } else {
        ensure!(
            has_ref(repo, &reference)?,
            "The local branch no longer exists."
        );
        ensure!(origin, "No origin configured.");
    }
    let publish = publish && origin;
    let push_error = if publish {
        push(repo, &reference).err().map(|error| error.to_string())
    } else {
        None
    };
    Ok(BranchWriteResult {
        created_locally: base.is_some(),
        pushed: publish && push_error.is_none(),
        push_error,
    })
}

pub(crate) fn run(repo: &Path, input: &str) -> Result<()> {
    let response = if !repo.is_absolute() || !is_git_repository(repo)? {
        Reply::Unavailable
    } else {
        match serde_json::from_str(input)? {
            Operation::List { integration, fetch } => {
                list(repo, &integration, fetch).map(Reply::List)
            }
            Operation::Create {
                name,
                base_ref,
                push,
            } => write(repo, &name, Some(&base_ref), push).map(Reply::Write),
            Operation::Push { name } => write(repo, &name, None, true).map(Reply::Write),
        }
        .unwrap_or_else(|error| Reply::Rejected(error.to_string()))
    };
    println!("{}", serde_json::to_string(&response)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_origin_bases_resolve_independently_when_the_tips_differ() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let repo = temp.path();
        let git = |args: &[&str]| git_value(repo, args);
        git(&["init", "-b", "main"])?;
        let commit = || {
            git(&[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.org",
                "commit",
                "--allow-empty",
                "-m",
                "tip",
            ])
        };
        commit()?;
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"])?;
        commit()?;
        let branches = list(repo, "main", false)?;
        assert_eq!(branches.branches.len(), 1);
        assert_eq!(branches.branches[0].location, BranchLocation::Both);
        assert_eq!(
            branches.branches[0].head_sha,
            git(&["rev-parse", "--short", "HEAD"])?
        );
        assert_eq!(branches.default_base_ref.as_deref(), Some("main"));
        write(repo, "origin/main", Some("main"), false)?;
        write(repo, "from-local", Some("refs/heads/origin/main"), false)?;
        write(repo, "from-remote", Some("origin/main"), false)?;
        assert_eq!(
            git(&["rev-parse", "from-local"])?,
            git(&["rev-parse", "HEAD"])?
        );
        assert_eq!(
            git(&["rev-parse", "from-remote"])?,
            git(&["rev-parse", "HEAD^"])?
        );
        assert_eq!(
            list(repo, "origin/main", false)?
                .default_base_ref
                .as_deref(),
            Some("refs/heads/origin/main")
        );
        Ok(())
    }
}
