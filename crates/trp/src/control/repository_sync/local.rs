use crate::prepare::{git_value, repository_git};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[path = "bundle.rs"]
mod bundle;
#[path = "cache.rs"]
mod cache;
#[path = "git.rs"]
mod git;
pub(crate) use git::{fetch_with_timeout, run_with_timeout};
#[path = "snapshot.rs"]
mod snapshot;

fn validate_sha(sha: &str) -> Result<()> {
    ensure!(
        matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid commit SHA"
    );
    Ok(())
}

fn resolve(repo: &Path, revision: &str) -> Result<String> {
    let rev = if revision.is_empty() {
        "HEAD"
    } else {
        revision
    };
    git_value(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{commit}}"),
        ],
    )
}

fn reopen_marker(path: &Path) -> Result<PathBuf> {
    Ok(PathBuf::from(git_value(path, &["rev-parse", "--absolute-git-dir"])?).join("troupe-reopen"))
}

fn restore_branch(repo: &Path, branch: &str, head: &str, previous: Option<&str>) -> Result<()> {
    if previous == Some(head) {
        return Ok(());
    }
    let name = format!("refs/heads/{branch}");
    ensure!(
        git_value(repo, &["for-each-ref", "--format=%(worktreepath)", &name])?.is_empty(),
        "Target branch is in use"
    );
    if let Some(old) = previous {
        git_value(repo, &["update-ref", &name, old, head])?;
    } else {
        git_value(repo, &["update-ref", "-d", &name, head])?;
    }
    Ok(())
}

pub(crate) fn run(args: &[&str]) -> Result<()> {
    use serde_json::json;
    match args {
        ["reopen", repo, directory, branch, baseline, owner] => {
            let repo = Path::new(repo);
            validate_sha(baseline)?;
            ensure!(branch.starts_with("troupe/"), "Invalid delivery branch");
            let path = Path::new(directory);
            if path.try_exists()? {
                ensure!(
                    !path.is_symlink()
                        && crate::prepare::project_worktree(repo, path)?
                        && git_value(path, &["symbolic-ref", "--short", "HEAD"])? == *branch
                        && fs::read_to_string(reopen_marker(path)?)?.lines().next() == Some(*owner),
                    "Target checkout already exists"
                );
                return Ok(());
            }
            let local = resolve(repo, &format!("refs/heads/{branch}")).ok();
            let pushed = git::fetch(repo, "", branch, false)?
                .or_else(|| resolve(repo, &format!("refs/remotes/origin/{branch}")).ok());
            let head = match (local.as_deref(), pushed.as_deref()) {
                (Some(a), Some(b)) if a != b => {
                    if git_value(repo, &["merge-base", "--is-ancestor", a, b]).is_ok() {
                        git::recover(repo, branch, b, "")?;
                        b
                    } else {
                        git_value(repo, &["merge-base", "--is-ancestor", b, a])
                            .context("Synced and pushed branches diverged")?;
                        a
                    }
                }
                (Some(a), _) => a,
                (_, Some(b)) => b,
                _ => baseline,
            };
            let receipt = json!([head, local]).to_string();
            if local.is_none() {
                git_value(
                    repo,
                    &["update-ref", &format!("refs/heads/{branch}"), head, ""],
                )?;
            }
            let mut cmd = repository_git(repo);
            cmd.args([
                "-c",
                "core.hooksPath=/dev/null",
                "worktree",
                "add",
                "--quiet",
            ]);
            if !cmd.args(["--", directory, branch]).status()?.success() {
                restore_branch(repo, branch, head, local.as_deref())?;
                anyhow::bail!("Cannot reopen checkout");
            }
            if let Err(error) = reopen_marker(path)
                .and_then(|marker| Ok(fs::write(marker, format!("{owner}\n{receipt}"))?))
            {
                git_value(repo, &["worktree", "remove", "--", directory])?;
                restore_branch(repo, branch, head, local.as_deref())?;
                return Err(error);
            }
            println!("{receipt}");
        }
        ["undo-reopen", repo, directory, branch, owner, receipt] => {
            let repo = Path::new(repo);
            let path = Path::new(directory);
            let (head, previous): (String, Option<String>) = serde_json::from_str(receipt)?;
            ensure!(
                branch.starts_with("troupe/")
                    && !path.is_symlink()
                    && crate::prepare::project_worktree(repo, path)?
                    && fs::read_to_string(reopen_marker(path)?)? == format!("{owner}\n{receipt}")
                    && git_value(path, &["symbolic-ref", "--short", "HEAD"])? == *branch
                    && resolve(path, "HEAD")? == head,
                "Target checkout changed during restart"
            );
            git_value(repo, &["worktree", "remove", "--", directory])?;
            restore_branch(repo, branch, &head, previous.as_deref())?;
        }
        [
            "cache",
            op @ ("locate" | "open" | "check-remove" | "remove"),
            control,
            project,
            path,
            format,
        ] => {
            let path = cache::cache(&crate::machine_data()?, op, control, project, path, format)?;
            println!("{}", path.display());
        }
        [op @ ("describe" | "describe-integration"), repo, revision] => {
            let repo = Path::new(repo);
            let sha = if *op == "describe-integration" && !revision.is_empty() {
                resolve(repo, &crate::prepare::integration_ref(repo, revision)?)?
            } else {
                resolve(repo, revision)?
            };
            let branch = if revision.is_empty() {
                crate::prepare::current_branch(repo)?
            } else {
                None
            };
            println!(
                "{}",
                json!({"sha":sha,"remote":git::origin(repo),"branch":branch})
            );
        }
        ["fetch", repo, remote, revision, kind] => {
            let commit = git::fetch(Path::new(repo), remote, revision, *kind == "managed")?;
            println!("{}", commit.unwrap_or_default());
        }
        ["inventory", repo, sha] => {
            validate_sha(sha)?;
            let repo = Path::new(repo);
            let refs = git_value(
                repo,
                &[
                    "for-each-ref",
                    "--sort=-committerdate",
                    "--count=16",
                    "--format=%(objectname)",
                ],
            )?;
            let mut bases: Vec<_> = resolve(repo, "FETCH_HEAD").ok().into_iter().collect();
            bases.extend(refs.lines().map(str::to_owned));
            println!(
                "{}",
                json!({"present":resolve(repo,sha).is_ok(),"bases":bases})
            );
        }
        ["session-checkout", repo, directory, sha] => {
            validate_sha(sha)?;
            let destination = Path::new(directory);
            if !destination.try_exists()? {
                let stage = tempfile::Builder::new()
                    .prefix(".checkout-")
                    .tempdir_in(destination.parent().context("missing Session directory")?)?;
                let source = Path::new(repo);
                let format = git_value(source, &["rev-parse", "--show-object-format"])?;
                git_value(
                    stage.path(),
                    &["init", &format!("--object-format={format}")],
                )?;
                git_value(stage.path(), &["fetch", "--no-tags", "--", repo, sha])?;
                git_value(stage.path(), &["checkout", "--detach", sha])?;
                git::configure_origin(stage.path(), git::origin(source).as_deref())?;
                fs::rename(stage.path(), destination)?;
            }
            ensure!(
                fs::symlink_metadata(destination)?.is_dir()
                    && resolve(destination, "HEAD")? == *sha,
                "Session checkout has changed"
            );
        }
        ["scratch", op @ ("open" | "remove"), id] => {
            let dir = bundle::scratch(id)?;
            if *op == "open" {
                crate::private_dir(&dir)?;
                println!("{}", dir.join("bundle").display());
            } else if dir.try_exists()? {
                fs::remove_dir_all(dir)?;
            }
        }
        ["pack", repo, sha, bases, id] => {
            let bases: Vec<String> = serde_json::from_str(bases)?;
            bundle::pack(Path::new(repo), sha, &bases, &bundle::scratch(id)?)?;
        }
        ["unpack", repo, sha, id] => bundle::unpack(Path::new(repo), sha, &bundle::scratch(id)?)?,
        ["pin", repo, sha, remote] => {
            git::configure_origin(
                Path::new(repo),
                serde_json::from_str::<Option<&str>>(remote)?,
            )?;
            validate_sha(sha)?;
            git_value(
                Path::new(repo),
                &["update-ref", "refs/troupe/baseline", sha],
            )?;
        }
        [
            "snapshot",
            op @ ("check" | "open" | "remove"),
            repo,
            directory,
            owner,
            sha,
        ] => {
            snapshot::run(op, Path::new(repo), Path::new(directory), owner, sha)?;
        }
        ["recover", repo, branch, sha, checkout] => {
            git::recover(Path::new(repo), branch, sha, checkout)?
        }
        ["published", repo, branch] => {
            let repo = Path::new(repo);
            let name = format!("refs/heads/{branch}");
            git_value(repo, &["check-ref-format", &name])?;
            let head = resolve(repo, &name)?;
            let remotes = git_value(repo, &["remote"])?;
            let published = remotes.lines().any(|remote| {
                resolve(repo, &format!("refs/remotes/{remote}/{branch}"))
                    .is_ok_and(|tracked| tracked == head)
            });
            println!("{published}");
        }
        _ => anyhow::bail!("unknown repository-sync operation"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopen_chooses_the_latest_related_commit_and_rejects_divergence() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let repo = temp.path();
        git_value(repo, &["init", "-b", "main"])?;
        let commit = |message: &str| -> Result<String> {
            git_value(
                repo,
                &[
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=test@example.org",
                    "commit",
                    "--allow-empty",
                    "-m",
                    message,
                ],
            )?;
            resolve(repo, "HEAD")
        };
        let base = commit("base")?;
        let first = commit("first")?;
        let second = commit("second")?;
        git_value(repo, &["checkout", "--detach", &base])?;
        let other = commit("other")?;
        for (name, local, pushed) in [
            ("behind", &first, &second),
            ("ahead", &second, &first),
            ("diverged", &other, &first),
        ] {
            let branch = format!("troupe/rd/{name}");
            let path = repo.join(name);
            git_value(repo, &["branch", &branch, local])?;
            git_value(
                repo,
                &[
                    "update-ref",
                    &format!("refs/remotes/origin/{branch}"),
                    pushed,
                ],
            )?;
            let result = run(&[
                "reopen",
                repo.to_str().unwrap(),
                path.to_str().unwrap(),
                &branch,
                &base,
                "owner",
            ]);
            if name == "diverged" {
                assert!(result.unwrap_err().to_string().contains("diverged"));
                assert!(!path.exists());
                assert_eq!(resolve(repo, &branch)?, other);
            } else {
                result?;
                assert_eq!(resolve(&path, "HEAD")?, second);
                let receipt = serde_json::json!([second, local]).to_string();
                let undo = |owner: &str| {
                    run(&[
                        "undo-reopen",
                        repo.to_str().unwrap(),
                        path.to_str().unwrap(),
                        &branch,
                        owner,
                        &receipt,
                    ])
                };
                assert!(undo("unrelated").is_err());
                assert!(path.exists());
                undo("owner")?;
                assert!(!path.exists());
                assert_eq!(&resolve(repo, &branch)?, local);
            }
        }
        Ok(())
    }

    #[test]
    fn snapshot_retry_and_cleanup_refuse_replaced_or_dirty_worktrees() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let repo = temp.path();
        git_value(repo, &["init"])?;
        git_value(
            repo,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.org",
                "commit",
                "--allow-empty",
                "-m",
                "base",
            ],
        )?;
        let sha = resolve(repo, "HEAD")?;
        let path = repo.join("snap");
        let open = [
            "snapshot",
            "open",
            repo.to_str().unwrap(),
            path.to_str().unwrap(),
            "wt:owned",
            &sha,
        ];
        let close = ["snapshot", "remove", open[2], open[3], open[4], open[5]];
        fs::create_dir(&path)?;
        assert!(run(&open).is_err());
        assert!(run(&close).is_err());
        assert!(path.is_dir());
        fs::remove_dir(&path)?;
        run(&open)?;
        let admin = PathBuf::from(git_value(&path, &["rev-parse", "--absolute-git-dir"])?);
        fs::remove_file(admin.join("troupe-snapshot"))?;
        run(&open)?;
        assert!(admin.join("troupe-snapshot").is_file());
        fs::write(path.join("personal"), "keep")?;
        assert!(run(&open).is_err());
        assert!(run(&close).is_err());
        assert_eq!(fs::read(path.join("personal"))?, b"keep");
        fs::remove_file(path.join("personal"))?;
        fs::write(repo.join(".git/info/exclude"), "build.log\n")?;
        fs::write(path.join("build.log"), "cached output")?;
        run(&open)?;
        git_value(repo, &["worktree", "unlock", "--", open[3]])?;
        run(&close)?;
        assert!(!path.exists());
        run(&close)?;
        git_value(repo, &["worktree", "add", "--detach", "--", open[3], &sha])?;
        assert!(run(&open).is_err());
        assert!(run(&close).is_err());
        assert!(path.join(".git").exists());
        git_value(&path, &["checkout", "-b", "legacy-review"])?;
        let legacy_close = ["snapshot", "remove", open[2], open[3], open[4], ""];
        run(&legacy_close)?;
        assert!(!path.exists());
        assert_eq!(resolve(repo, "legacy-review")?, sha);
        Ok(())
    }

    #[test]
    fn managed_cache_refuses_foreign_paths_and_live_worktrees() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let data = temp.path();
        let control = "0123456789abcdef";
        let project = "project:sample";
        let path = cache::cache(data, "locate", control, project, "", "")?;
        let directory = path.to_str().unwrap();
        let operation = |op| cache::cache(data, op, control, project, directory, "sha1");
        fs::create_dir_all(&path)?;
        fs::write(path.join("user"), "untouched")?;
        for op in ["locate", "open", "remove"] {
            assert!(operation(op).is_err(), "{op}");
        }
        assert_eq!(fs::read(path.join("user"))?, b"untouched");
        fs::rename(&path, data.join("user"))?;
        operation("open")?;
        git_value(
            &path,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=test@example.org",
                "commit",
                "--allow-empty",
                "-m",
                "first",
            ],
        )?;
        let checkout = data.join("worktree");
        git_value(
            &path,
            &[
                "worktree",
                "add",
                "--detach",
                checkout.to_str().unwrap(),
                "HEAD",
            ],
        )?;
        assert!(operation("remove").is_err());
        assert!(checkout.join(".git").exists());
        git_value(&path, &["worktree", "remove", checkout.to_str().unwrap()])?;
        operation("remove")?;
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn managed_cache_tracks_changes_to_the_primary_remote_on_an_object_hit() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let repo = temp.path();
        git_value(repo, &["init"])?;
        git_value(
            repo,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=test@example.org",
                "commit",
                "--allow-empty",
                "-m",
                "base",
            ],
        )?;
        let sha = resolve(repo, "HEAD")?;
        run(&[
            "pin",
            repo.to_str().unwrap(),
            &sha,
            r#""https://example.org/owner/repo.git""#,
        ])?;
        assert_eq!(
            git::origin(repo).as_deref(),
            Some("https://example.org/owner/repo.git")
        );
        run(&["pin", repo.to_str().unwrap(), &sha, r#""""#])?;
        assert_eq!(git::origin(repo), None);
        Ok(())
    }

    #[test]
    fn fast_forward_delivery_preserves_dirty_checkouts_and_diverged_refs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let repo = temp.path();
        git_value(repo, &["init", "-b", "main"])?;
        let commit = |repo: &Path, msg: &str| {
            git_value(
                repo,
                &[
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.com",
                    "commit",
                    "--allow-empty",
                    "-m",
                    msg,
                ],
            )
        };
        commit(repo, "base")?;
        let branch = "troupe/rd/1-task";
        let checkout = repo.join("task");
        git_value(
            repo,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                checkout.to_str().unwrap(),
                "HEAD",
            ],
        )?;
        commit(repo, "delivery")?;
        let target = git_value(repo, &["rev-parse", "HEAD"])?;
        let base = git_value(&checkout, &["rev-parse", "HEAD"])?;
        let args = [
            "recover",
            repo.to_str().unwrap(),
            branch,
            &target,
            checkout.to_str().unwrap(),
        ];
        fs::write(checkout.join("pending"), "keep")?;
        assert!(run(&args).is_err());
        assert_eq!(git_value(&checkout, &["rev-parse", "HEAD"])?, base);
        fs::remove_file(checkout.join("pending"))?;
        run(&args)?;
        assert_eq!(git_value(&checkout, &["rev-parse", "HEAD"])?, target);
        assert_eq!(git_value(&checkout, &["status", "--porcelain"])?, "");
        commit(&checkout, "local delivery")?;
        commit(repo, "another delivery")?;
        let divergent = git_value(repo, &["rev-parse", "HEAD"])?;
        assert!(run(&["recover", args[1], branch, &divergent, args[4]]).is_err());
        Ok(())
    }
}
