use super::*;
use crate::prepare::{git_value, project_worktree, repository_git};
use std::process::Stdio;

const UNTRACKED_LIMIT: u64 = 50 * 1024 * 1024;
const PARTS: [&str; 4] = [
    "staged.patch",
    "working.patch",
    "filtered.tar",
    "untracked.tar",
];

fn utf8(path: &Path) -> Result<&str> {
    path.to_str().context("invalid checkout path")
}

fn validate_checkout(repo: &Path, dir: &Path, branch: &str) -> Result<()> {
    ensure!(
        branch.starts_with("troupe/")
            && fs::symlink_metadata(dir)?.is_dir()
            && fs::symlink_metadata(dir.join(".git"))?.is_file()
            && project_worktree(repo, dir)?
            && git_value(dir, &["symbolic-ref", "HEAD"])? == format!("refs/heads/{branch}"),
        "The writer checkout or its branch has changed"
    );
    let admin = git_value(dir, &["rev-parse", "--absolute-git-dir"])?;
    let backlink = fs::read_to_string(Path::new(&admin).join("gitdir"))?;
    ensure!(
        Path::new(backlink.trim_end_matches('\n')).canonicalize()?
            == dir.join(".git").canonicalize()?,
        "The writer checkout registration has changed"
    );
    Ok(())
}

fn check_submodules(dir: &Path) -> Result<()> {
    let output = repository_git(dir)
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--no-renames",
            "-z",
            "--ignore-submodules=none",
            "--untracked-files=no",
        ])
        .output()?;
    ensure!(
        output.status.success(),
        "Could not inspect Git submodules: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    for record in output.stdout.split(|b| *b == 0) {
        let mut fields = record.split(|b| *b == b' ');
        ensure!(
            fields.next() != Some(b"u"),
            "Resolve merge conflicts on the source Machine and retry Handoff."
        );
        let submodule = fields.nth(1).unwrap_or_default();
        ensure!(
            !submodule.starts_with(b"S") || submodule == b"S...",
            "Dirty Git submodule. Open the source terminal, save the submodule changes, then retry Handoff."
        );
    }
    Ok(())
}

fn patch(dir: &Path, output: &Path, staged: bool) -> Result<()> {
    let mut command = repository_git(dir);
    command.args([
        "--no-optional-locks",
        "-c",
        "core.fileMode=true",
        "-c",
        "core.quotePath=true",
        "diff",
        "--binary",
        "--full-index",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--diff-algorithm=myers",
        "--no-indent-heuristic",
        "--no-renames",
        "--no-relative",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--submodule=short",
        "--ignore-submodules=none",
        "--unified=3",
    ]);
    if staged {
        command.args(["--cached", "HEAD"]);
    }
    let result = command
        .arg("--")
        .stdout(Stdio::from(File::create(output)?))
        .output()?;
    ensure!(
        result.status.success(),
        "Could not capture Git diff: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

fn capture_filtered(dir: &Path, archive: &Path) -> Result<()> {
    let root = dir.canonicalize()?;
    let tracked = repository_git(dir)
        .args(["ls-files", "--cached", "--deduplicate", "-z"])
        .output()?;
    ensure!(tracked.status.success(), "Cannot list tracked writer files");
    let mut paths = Vec::new();
    for raw in tracked.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let path = Path::new(OsStr::from_bytes(raw));
        let physical = root.join(path);
        if physical.symlink_metadata().is_ok_and(|m| m.is_file())
            && physical.canonicalize()? == physical
        {
            paths.push(path.to_owned());
        }
    }
    let mut tar = tar::Builder::new(File::create(archive)?);
    tar.mode(tar::HeaderMode::Deterministic);
    for group in paths.chunks(16) {
        let hashes = |raw: bool| -> Result<String> {
            let mut cmd = repository_git(dir);
            cmd.arg("hash-object");
            if raw {
                cmd.arg("--no-filters");
            }
            let out = cmd.arg("--").args(group).output()?;
            ensure!(
                out.status.success(),
                "Cannot read working files: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            Ok(String::from_utf8(out.stdout)?)
        };
        let clean = hashes(false)?;
        let raw = hashes(true)?;
        for ((name, clean_hash), raw_hash) in group.iter().zip(clean.lines()).zip(raw.lines()) {
            if clean_hash != raw_hash {
                tar.append_path_with_name(dir.join(name), name)?;
            }
        }
    }
    tar.finish()?;
    Ok(())
}

fn capture(dir: &Path, output: &Path) -> Result<String> {
    check_submodules(dir)?;
    let head = git_value(dir, &["rev-parse", "HEAD"])?;
    let scratch = tempfile::tempdir_in(output.parent().context("missing transfer directory")?)?;
    let parts = scratch.path();
    patch(dir, &parts.join(PARTS[0]), true)?;
    patch(dir, &parts.join(PARTS[1]), false)?;
    capture_filtered(dir, &parts.join("filtered.tar"))?;
    archive(dir, &parts.join("untracked.tar"), Some(UNTRACKED_LIMIT))?;
    let mut tar = tar::Builder::new(tempfile::NamedTempFile::new_in(parts)?);
    tar.mode(tar::HeaderMode::Deterministic);
    for name in PARTS {
        tar.append_path_with_name(parts.join(name), name)?;
    }
    tar.into_inner()?.persist_noclobber(output)?;
    Ok(format!("{head}:{}", manifest(utf8(output)?)?.sha256))
}

pub(super) fn check(repo: &str, directory: &str, branch: &str) -> Result<()> {
    let dir = Path::new(directory);
    validate_checkout(Path::new(repo), dir, branch)?;
    check_submodules(dir)?;
    untracked_files(dir, Some(UNTRACKED_LIMIT))?;
    Ok(())
}

pub(super) fn pack(repo: &str, dir: &str, branch: &str, archive: &Path) -> Result<String> {
    let dir = Path::new(dir);
    validate_checkout(Path::new(repo), dir, branch)?;
    capture(dir, archive)
}

fn marker(dir: &Path) -> Result<std::path::PathBuf> {
    Ok(
        Path::new(&git_value(dir, &["rev-parse", "--absolute-git-dir"])?)
            .join("troupe-writer-receipt"),
    )
}

fn receipt_fields(receipt: &str) -> Result<(&str, &str)> {
    let (sha, digest) = receipt.split_once(':').context("invalid writer receipt")?;
    ensure!(
        matches!(sha.len(), 40 | 64)
            && digest.len() == 64
            && sha
                .bytes()
                .chain(digest.bytes())
                .all(|b| b.is_ascii_hexdigit()),
        "invalid writer receipt"
    );
    Ok((sha, digest))
}

fn apply(dir: &Path, payload: &Path, scratch: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(File::open(payload)?);
    let mut entries = archive.entries()?;
    for name in PARTS {
        let mut entry = entries.next().context("incomplete writer snapshot")??;
        ensure!(
            entry.header().entry_type().is_file() && entry.path()?.as_ref() == Path::new(name),
            "invalid writer snapshot section"
        );
        let file = scratch.join(name);
        io::copy(&mut entry, &mut File::create(&file)?)?;
        if name == "untracked.tar" {
            unpack_files(&file, dir, false)?;
        } else if name == "filtered.tar" {
            unpack_files(&file, dir, true)?;
        } else if file.metadata()?.len() > 0 {
            let mut args = vec!["-c", "core.fileMode=true", "apply", "--whitespace=nowarn"];
            if name == "staged.patch" {
                args.push("--index");
            }
            args.extend(["--", utf8(&file)?]);
            git_value(dir, &args)?;
        }
    }
    ensure!(entries.next().is_none(), "extra writer snapshot section");
    Ok(())
}

pub(super) fn restore(
    repo: &str,
    directory: &str,
    branch: &str,
    payload: &Path,
    receipt: &str,
) -> Result<()> {
    let repo = Path::new(repo);
    let directory = Path::new(directory);
    let (head, digest) = receipt_fields(receipt)?;
    let reference = format!("refs/heads/{branch}");
    ensure!(branch.starts_with("troupe/"), "invalid writer branch");
    git_value(repo, &["check-ref-format", &reference])?;
    ensure!(
        manifest(utf8(payload)?)?.sha256 == digest,
        "Writer snapshot SHA-256 mismatch"
    );

    let parent = directory.parent().context("missing writer directory")?;
    fs::create_dir_all(parent)?;
    let scratch = tempfile::tempdir_in(parent)?;
    if directory.try_exists()? {
        validate_checkout(repo, directory, branch)?;
        ensure!(
            fs::read_to_string(marker(directory)?).ok().as_deref() == Some(receipt)
                && capture(directory, &scratch.path().join("verified.tar"))? == receipt,
            "Target writer checkout already exists and differs from this Handoff"
        );
        return Ok(());
    }
    let stage = scratch.path().join("checkout");
    let location = utf8(&stage)?;
    git_value(
        repo,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "worktree",
            "add",
            "--detach",
            "--",
            location,
            head,
        ],
    )?;
    let mut created_branch = false;
    let result = (|| {
        apply(&stage, payload, scratch.path())?;
        ensure!(
            capture(&stage, &scratch.path().join("verified.tar"))? == receipt,
            "Restored Git index or working files differ from the source"
        );
        git_value(
            &stage,
            &[
                "-c",
                "core.hooksPath=/dev/null",
                "checkout",
                "--no-track",
                "-b",
                branch,
            ],
        )?;
        created_branch = true;
        fs::write(marker(&stage)?, receipt)?;
        git_value(
            repo,
            &["worktree", "move", "--", location, utf8(directory)?],
        )?;
        Ok(())
    })();
    if result.is_err() {
        git_value(repo, &["worktree", "remove", "--force", "--", location])?;
        if created_branch {
            git_value(repo, &["update-ref", "-d", &reference, head])?;
        }
    }
    result
}

pub(super) fn remove(repo: &str, directory: &str, branch: &str, receipt: &str) -> Result<()> {
    let repo = Path::new(repo);
    let dir = Path::new(directory);
    let (head, _) = receipt_fields(receipt)?;
    ensure!(branch.starts_with("troupe/"), "invalid writer branch");
    let reference = format!("refs/heads/{branch}");
    git_value(repo, &["check-ref-format", &reference])?;
    if dir.try_exists()? {
        validate_checkout(repo, dir, branch)?;
        let scratch = tempfile::tempdir_in(dir.parent().context("missing writer directory")?)?;
        ensure!(
            capture(dir, &scratch.path().join("verify.tar"))? == receipt,
            "The source checkout changed during Handoff. It was kept on the source Machine."
        );
        git_value(repo, &["worktree", "remove", "--force", "--", directory])?;
    }
    ensure!(
        git_value(
            repo,
            &["for-each-ref", "--format=%(worktreepath)", &reference]
        )?
        .is_empty(),
        "Another checkout now uses the writer branch"
    );
    if git_value(repo, &["show-ref", "--verify", &reference]).is_ok() {
        git_value(repo, &["update-ref", "-d", &reference, head])?;
    }
    Ok(())
}
