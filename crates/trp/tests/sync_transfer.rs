use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn sync(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trp"))
        .arg("sync")
        .args(args)
        .output()
        .unwrap()
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn tampered_bundle_is_rejected_before_publication() {
    let dir = tempfile::tempdir().unwrap();
    let staged = dir.path().join("partial");
    let destination = dir.path().join("bundle");
    fs::write(&staged, b"abd").unwrap();
    fs::write(&destination, b"old bundle").unwrap();
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let result = sync(&["finish", path(&staged), path(&destination), "3", sha]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("SHA-256"));
    assert_eq!(fs::read(&destination).unwrap(), b"old bundle");
}

#[path = "support/git.rs"]
mod git;

#[test]
fn archives_empty_and_untracked_files_preserving_binary_content_and_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git::git(&repo, &["init"]);
    git::git(&repo, &["config", "core.excludesFile", "/dev/null"]);
    fs::write(repo.join(".gitignore"), "ignored\n").unwrap();
    git::git(&repo, &["add", ".gitignore"]);
    fs::write(repo.join("ignored"), "skip").unwrap();

    for empty in [true, false] {
        let archive = dir.path().join(format!("{empty}.tar"));
        let unpacked = dir.path().join(format!("{empty}-extracted"));
        if !empty {
            fs::create_dir(repo.join("nested")).unwrap();
            fs::write(repo.join("nested/binary"), [0, 255, 1]).unwrap();
            std::os::unix::fs::symlink("nested/binary", repo.join("link")).unwrap();
        }
        for args in [
            ["archive", path(&repo), path(&archive)],
            ["extract", path(&archive), path(&unpacked)],
        ] {
            let result = sync(&args);
            assert!(
                result.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        if empty {
            assert_eq!(fs::read_dir(unpacked).unwrap().count(), 0);
        } else {
            assert_eq!(
                fs::read(unpacked.join("nested/binary")).unwrap(),
                [0, 255, 1]
            );
            assert_eq!(
                fs::read_link(unpacked.join("link")).unwrap(),
                Path::new("nested/binary")
            );
            assert!(!unpacked.join("ignored").exists());
            assert!(!unpacked.join(".gitignore").exists());
        }
    }
}

#[test]
fn empty_bundle_is_published_with_the_sha256_of_empty_input() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("empty");
    let target = dir.path().join("copied empty");
    fs::write(&source, []).unwrap();
    let metadata = sync(&["manifest", path(&source)]);
    assert!(metadata.status.success());
    let metadata: serde_json::Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let expected = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    assert_eq!(metadata["size"], 0);
    assert_eq!(metadata["sha256"], expected);
    let begin = sync(&["begin", path(&target)]);
    assert!(begin.status.success());
    let stage: String = serde_json::from_slice(&begin.stdout).unwrap();
    assert!(
        sync(&["finish", &stage, path(&target), "0", expected])
            .status
            .success()
    );
    assert!(fs::read(target).unwrap().is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn two_machines_transfer_random_bytes_across_chunk_boundary() -> anyhow::Result<()> {
    use std::{io::Write, process::Stdio};
    use troupe_testkit::HcSession;

    const TRP: &str = env!("CARGO_BIN_EXE_trp");
    const CHUNK: usize = 2 * 1024 * 1024;
    let source = HcSession::start()?;
    let target = HcSession::start()?;
    let _worker = source.add_remote("worker", &target)?;
    let input = source.root().join("source.bin");
    let output = target.root().join("copy.bin");
    let mut bytes = vec![0; CHUNK + 137];
    getrandom::fill(&mut bytes)?;
    fs::write(&input, &bytes)?;
    let cli = |route: &[&str], args: &[&str]| -> anyhow::Result<Vec<u8>> {
        let result = source
            .hc()
            .arg("exec")
            .args(route)
            .args(["--", TRP, "sync"])
            .args(args)
            .output()?;
        anyhow::ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(result.stdout)
    };
    let worker = ["--on", "worker"];
    let metadata: serde_json::Value =
        serde_json::from_slice(&cli(&[], &["manifest", path(&input)])?)?;
    let stage: String = serde_json::from_slice(&cli(&worker, &["begin", path(&output)])?)?;
    for (index, expected) in bytes.chunks(CHUNK).enumerate() {
        let offset = (index * CHUNK).to_string();
        let chunk = cli(
            &[],
            &["read", path(&input), &offset, &expected.len().to_string()],
        )?;
        assert_eq!(chunk, expected);
        let mut write = source
            .hc()
            .args([
                "exec", "--on", "worker", "-i", "--", TRP, "sync", "write", &stage, &offset,
            ])
            .stdin(Stdio::piped())
            .spawn()?;
        write.stdin.take().unwrap().write_all(&chunk)?;
        assert!(write.wait()?.success());
    }
    cli(
        &worker,
        &[
            "finish",
            &stage,
            path(&output),
            &bytes.len().to_string(),
            metadata["sha256"].as_str().unwrap(),
        ],
    )?;
    assert_eq!(fs::read(output)?, bytes);
    Ok(())
}

#[test]
fn writer_snapshot_restores_index_and_worktree_and_refuses_stale_cleanup() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let repo = root.join("repo");
    let work = root.join("writer A");
    let other = root.join("writer B");
    let target = root.join("target");
    let archive = root.join("payload.tar");
    let branch = "troupe/rd/task";
    fs::create_dir(&repo).unwrap();
    git::git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join(".gitignore"), "ignored\n").unwrap();
    fs::write(repo.join("tracked"), [0, 252]).unwrap();
    fs::write(repo.join(".gitattributes"), "normalized text eol=lf\n").unwrap();
    fs::write(repo.join("normalized"), "base\n").unwrap();
    git::git(&repo, &["add", "."]);
    git::git(&repo, &["commit", "-m", "base"]);
    git::git(root, &["clone", path(&repo), path(&target)]);
    git::git(&repo, &["worktree", "add", "-b", branch, path(&work)]);
    fs::write(work.join("delivery"), "unpublished commit").unwrap();
    git::git(&work, &["add", "delivery"]);
    git::git(&work, &["commit", "-m", "delivery"]);
    let head = git::git(&work, &["rev-parse", "HEAD"]);
    fs::write(work.join("tracked"), [0, 1, 255]).unwrap();
    git::git(&work, &["add", "tracked"]);
    fs::write(work.join("normalized"), b"base\r\n").unwrap();
    fs::write(work.join("tracked"), [0, 254, 2]).unwrap();
    fs::set_permissions(work.join("tracked"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(work.join("untracked"), [0, 253, 3]).unwrap();
    fs::write(work.join("ignored"), "keep on source").unwrap();
    let pack = sync(&[
        "writer-pack",
        path(&repo),
        path(&work),
        branch,
        path(&archive),
    ]);
    assert!(
        pack.status.success(),
        "{}",
        String::from_utf8_lossy(&pack.stderr)
    );
    let receipt = String::from_utf8(pack.stdout).unwrap();
    let receipt = receipt.trim();
    let restore = || {
        sync(&[
            "writer-restore",
            path(&target),
            path(&other),
            branch,
            path(&archive),
            receipt,
        ])
    };
    assert!(
        !restore().status.success(),
        "target is missing the unpushed commit"
    );
    assert!(!other.exists());
    assert_eq!(fs::read(work.join("tracked")).unwrap(), [0, 254, 2]);
    git::git(&target, &["fetch", "--", path(&repo), &head]);
    let restored = restore();
    assert!(
        restored.status.success(),
        "{}",
        String::from_utf8_lossy(&restored.stderr)
    );
    assert_eq!(git::git(&other, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git::git(&other, &["ls-files", "--stage"]),
        git::git(&work, &["ls-files", "--stage"])
    );
    assert_eq!(
        git::git(&other, &["status", "--porcelain"]),
        git::git(&work, &["status", "--porcelain"])
    );
    assert_eq!(fs::read(other.join("tracked")).unwrap(), [0, 254, 2]);
    assert_ne!(
        other
            .join("tracked")
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
    assert_eq!(fs::read(other.join("untracked")).unwrap(), [0, 253, 3]);
    assert_eq!(fs::read(other.join("normalized")).unwrap(), b"base\r\n");
    assert!(!other.join("ignored").exists());
    assert!(work.join("ignored").exists());
    let remove = || sync(&["writer-remove", path(&repo), path(&work), branch, receipt]);
    fs::write(work.join("untracked"), b"new work").unwrap();
    assert!(!remove().status.success());
    assert_eq!(fs::read(work.join("untracked")).unwrap(), b"new work");
    fs::write(work.join("untracked"), [0, 253, 3]).unwrap();
    let removed = remove();
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(!work.exists());
    assert!(git::git(&repo, &["branch", "--list", branch]).is_empty());
    let back = sync(&[
        "writer-restore",
        path(&repo),
        path(&work),
        branch,
        path(&archive),
        receipt,
    ]);
    assert!(
        back.status.success(),
        "{}",
        String::from_utf8_lossy(&back.stderr)
    );
    assert_eq!(
        git::git(&work, &["ls-files", "--stage"]),
        git::git(&other, &["ls-files", "--stage"])
    );
    assert_eq!(fs::read(work.join("tracked")).unwrap(), [0, 254, 2]);
}

#[test]
fn writer_guards_keep_oversized_untracked_files_and_dirty_submodules_on_source() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let repo = root.join("repo");
    let sub = root.join("sub");
    let work = root.join("writer");
    let branch = "troupe/rd/guard";
    for repo in [&repo, &sub] {
        fs::create_dir(repo).unwrap();
        git::git(repo, &["init", "-b", "main"]);
        git::git(repo, &["commit", "--allow-empty", "-m", "base"]);
    }
    git::git(&repo, &["worktree", "add", "-b", branch, path(&work)]);
    let payload = root.join("snapshot.tar");
    let pack = || {
        sync(&[
            "writer-pack",
            path(&repo),
            path(&work),
            branch,
            path(&payload),
        ])
    };
    let large = work.join("large.bin");
    let size = 50 * 1024 * 1024 + 1;
    fs::File::create(&large).unwrap().set_len(size).unwrap();
    let guarded = pack();
    assert!(!guarded.status.success());
    assert!(String::from_utf8_lossy(&guarded.stderr).contains("50 MiB"));
    assert_eq!(large.metadata().unwrap().len(), size);
    assert!(!payload.exists());
    fs::remove_file(large).unwrap();
    git::git(
        &work,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            path(&sub),
            "component",
        ],
    );
    git::git(&work, &["commit", "-am", "submodule"]);
    let sub_change = work.join("component/new");
    fs::write(&sub_change, b"component work").unwrap();
    let dirty = pack();
    assert!(!dirty.status.success());
    assert!(String::from_utf8_lossy(&dirty.stderr).contains("Dirty Git submodule"));
    assert_eq!(fs::read(sub_change).unwrap(), b"component work");
    assert!(!payload.exists());
}
