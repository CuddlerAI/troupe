use super::{Fault, Files, Reply, Shared, Target, files, transfer};
use crate::{
    config::repo,
    control::{project_board, sessions},
    prepare::{current_branch, has_origin, invalid_branch_name, is_git_repository, repository_git},
    repository_git::fetch_with_timeout,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};
use troupe_contract::repo_config::{RepoConfigState, RepoConfigStatus, RepoConfigTarget};

const UNAVAILABLE: RepoConfigStatus = RepoConfigStatus {
    state: RepoConfigState::Unavailable,
    changed_files: 0,
};

const INVALID: RepoConfigStatus = RepoConfigStatus {
    state: RepoConfigState::Invalid,
    changed_files: 0,
};

pub(in crate::control) async fn request(
    state: &Shared,
    input: RepoConfigTarget,
) -> Result<Value, Fault> {
    let (target, branch) = {
        let state = state.borrow();
        let project = state.accepted.project(&input.project_id.0)?;
        if !project_board::is_git(&project) {
            return Ok(json!(UNAVAILABLE));
        }
        let Ok(Some(target)) = Target::new(&state, &project.config) else {
            return Ok(json!(UNAVAILABLE));
        };
        (target, project.config.integration_branch)
    };
    Ok(json!(status(target, branch).await.unwrap_or(UNAVAILABLE)))
}

async fn status(target: Target, branch: String) -> Result<RepoConfigStatus> {
    let Some(core) = target.core else {
        return tokio::task::spawn_blocking(move || compare(Path::new(&target.path), &branch))
            .await?;
    };
    let mut peer = transfer::connect(&core).await?;
    peer.set_io_timeout(Duration::from_secs(20));
    let reply = peer
        .call(
            "machine.exec",
            json!({
                "on":core, "timeout":18,
                "argv":["trp","repo-config",target.path,"--status",branch]
            }),
        )
        .await?;
    Ok(serde_json::from_str(&sessions::exec_output(reply)?)?)
}

pub(crate) fn cli(root: &Path, branch: &str) -> Result<()> {
    println!("{}", json!(compare(root, branch).unwrap_or(UNAVAILABLE)));
    Ok(())
}

fn compare(root: &Path, branch: &str) -> Result<RepoConfigStatus> {
    ensure!(
        is_git_repository(root)? && has_origin(root)?,
        "Expected a Git Project with origin"
    );
    let detected;
    let branch = if branch.is_empty() {
        detected = current_branch(root)?.context("Configure an integration branch")?;
        &detected
    } else {
        branch
    };
    ensure!(!invalid_branch_name(branch), "Invalid integration branch");
    let reference = format!("refs/remotes/origin/{branch}");
    ensure!(
        fetch_with_timeout(
            repository_git(root)
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "fetch",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--no-write-fetch-head",
                    "--refmap=",
                    "--",
                    "origin",
                    &format!("+refs/heads/{branch}:{reference}"),
                ]),
            Duration::from_secs(15),
        )?,
        "Cannot fetch integration branch"
    );
    let tree = repository_git(root)
        .args([
            "ls-tree",
            "-ltz",
            &reference,
            "--",
            ".troupe",
            ".troupe/",
            ".troupe/roles/",
        ])
        .output()?;
    ensure!(tree.status.success(), "Cannot inspect integration branch");
    let Ok(remote) = remote_files(root, &tree.stdout) else {
        return Ok(INVALID);
    };
    let local = match files::execute(root, None) {
        Reply::Loaded { files, .. } => files,
        Reply::Missing if root.is_dir() && !root.join(".troupe").try_exists()? => Files::new(),
        Reply::Invalid(_) | Reply::Missing => return Ok(INVALID),
        _ => anyhow::bail!("Cannot read local .troupe"),
    };
    let mut changed_files = 0;
    let state = if local.is_empty() && remote.is_empty() {
        RepoConfigState::Missing
    } else if local.is_empty() {
        RepoConfigState::Available
    } else if local == remote {
        RepoConfigState::Same
    } else {
        changed_files = local
            .keys()
            .chain(remote.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|name| local.get(*name) != remote.get(*name))
            .count()
            .try_into()?;
        RepoConfigState::Changed
    };
    Ok(RepoConfigStatus {
        state,
        changed_files,
    })
}

fn remote_files(root: &Path, tree: &[u8]) -> Result<Files> {
    let mut files = Files::new();
    if tree.is_empty() {
        return Ok(files);
    }
    let listing = String::from_utf8_lossy(tree);
    let mut entries = BTreeMap::new();
    for entry in listing.split_terminator('\0') {
        let (metadata, name) = entry.split_once('\t').context("Invalid Git tree entry")?;
        if matches!(name, ".troupe" | ".troupe/roles") {
            ensure!(metadata.starts_with("040000 tree "), "Expected a directory");
        } else if let Some(name) = name.strip_prefix(".troupe/") {
            entries.insert(name, metadata);
        }
    }
    let read = |name: &str| -> Result<Option<String>> {
        let Some(metadata) = entries.get(name) else {
            return Ok(None);
        };
        let parts = metadata.split_ascii_whitespace().collect::<Vec<_>>();
        let ["100644" | "100755", "blob", oid, size] = parts.as_slice() else {
            anyhow::bail!("Expected a regular .troupe file");
        };
        ensure!(size.parse::<u64>()? <= 2 * 1024 * 1024, "File too large");
        let blob = repository_git(root)
            .args(["cat-file", "blob", oid])
            .output()?;
        ensure!(blob.status.success(), "Cannot read .troupe file");
        Ok(Some(String::from_utf8(blob.stdout)?))
    };
    let project = read("project.json")?.context("Missing remote project.json")?;
    files.insert("project.json".into(), project);
    let roles = repo::manifest(&files)?.roles;
    for name in ["manager.md", "rules.md", "dashboard.json"]
        .into_iter()
        .map(str::to_owned)
        .chain(
            roles
                .into_iter()
                .map(|role| format!("roles/{}.md", role.role)),
        )
    {
        if let Some(text) = read(&name)? {
            files.insert(name, text);
        }
    }
    repo::validate(&files)?;
    Ok(files)
}
