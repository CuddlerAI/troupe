use super::*;

pub(super) fn run(op: &str, repo: &Path, directory: &Path, owner: &str, sha: &str) -> Result<()> {
    ensure!(
        directory.is_absolute() && repo.is_absolute(),
        "invalid snapshot path"
    );
    let legacy = sha.is_empty() && op == "remove";
    if !legacy {
        validate_sha(sha)?;
    }
    let reason = format!("troupe snapshot {owner} {sha}");
    let path = directory.to_str().context("non-UTF8 snapshot path")?;
    match fs::symlink_metadata(directory) {
        Ok(info) => ensure!(info.is_dir(), "Review directory replaced: {path}"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if op != "open" {
                return Ok(());
            }
            fs::create_dir_all(directory.parent().context("missing snapshot parent")?)?;
            git_value(
                repo,
                &[
                    "worktree", "add", "--lock", "--reason", &reason, "--detach", "--", path, sha,
                ],
            )?;
        }
        Err(e) => return Err(e.into()),
    }
    ensure!(
        crate::prepare::project_worktree(repo, directory)?
            && fs::symlink_metadata(directory.join(".git"))?.is_file(),
        "Review directory outside this Project: {path}"
    );
    let admin = PathBuf::from(git_value(directory, &["rev-parse", "--absolute-git-dir"])?);
    let back_link = fs::read_to_string(admin.join("gitdir"))?;
    ensure!(
        Path::new(back_link.trim_end_matches('\n')).canonicalize()?
            == directory.join(".git").canonicalize()?,
        "Git metadata replaced in review directory: {path}"
    );
    let locked = admin.join("locked");
    let marker = admin.join("troupe-snapshot");
    let reason_line = format!("{reason}\n");
    if !legacy {
        let head = fs::read_to_string(admin.join("HEAD"))?;
        ensure!(
            head.trim_end() == sha,
            "Review directory HEAD changed: {path}"
        );
        let locked_by_us = fs::read_to_string(&locked).ok().as_deref() == Some(&reason_line);
        let marked = fs::read_to_string(&marker).ok().as_deref() == Some(&reason_line);
        ensure!(
            locked_by_us || marked,
            "Review directory ownership changed: {path}"
        );
        if locked_by_us && !marked {
            fs::hard_link(&locked, &marker)?;
        }
    }
    let status = git_value(
        directory,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    ensure!(
        status.is_empty(),
        "Uncommitted files in review directory: {path}"
    );
    if op == "remove" {
        if !legacy && locked.try_exists()? {
            ensure!(
                fs::read_to_string(&locked)? == reason_line,
                "Review directory locked by another user: {path}"
            );
            git_value(repo, &["worktree", "unlock", "--", path])?;
        }
        git_value(repo, &["worktree", "remove", "--", path])?;
    }
    Ok(())
}
