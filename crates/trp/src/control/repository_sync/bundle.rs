use super::*;

pub(super) fn scratch(id: &str) -> Result<PathBuf> {
    ensure!(
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid transfer ID"
    );
    Ok(crate::machine_data()?.join("sync").join(id))
}

pub(super) fn pack(repo: &Path, sha: &str, candidates: &[String], dir: &Path) -> Result<()> {
    validate_sha(sha)?;
    let stage = tempfile::tempdir_in(dir)?;
    let format = git_value(repo, &["rev-parse", "--show-object-format"])?;
    git_value(
        stage.path(),
        &["init", "--bare", &format!("--object-format={format}")],
    )?;
    let objects = git_value(
        repo,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ],
    )?;
    ensure!(!objects.contains('\n'), "Git objects path contains newline");
    fs::write(
        stage.path().join("objects/info/alternates"),
        format!("{objects}\n"),
    )?;
    let head = "refs/heads/snapshot";
    git_value(stage.path(), &["update-ref", head, sha])?;
    let mut cmd = repository_git(stage.path());
    cmd.args(["bundle", "create"])
        .arg(dir.join("bundle"))
        .arg(head);
    for base in candidates {
        validate_sha(base)?;
        if base != sha && git_value(repo, &["merge-base", "--is-ancestor", base, sha]).is_ok() {
            cmd.arg(format!("^{base}"));
            break;
        }
    }
    let result = cmd.output()?;
    ensure!(
        result.status.success(),
        "Cannot create Git bundle: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

pub(super) fn unpack(repo: &Path, sha: &str, dir: &Path) -> Result<()> {
    validate_sha(sha)?;
    let bundle = dir.join("bundle");
    let path = bundle.to_str().context("non-UTF8 bundle path")?;
    let head = git_value(repo, &["bundle", "list-heads", path, "refs/heads/snapshot"])?;
    ensure!(
        head == format!("{sha} refs/heads/snapshot"),
        "Git bundle contains a different commit"
    );
    git_value(repo, &["bundle", "unbundle", path])?;
    ensure!(resolve(repo, sha)? == sha, "Git bundle commit mismatch");
    Ok(())
}
