use sha2::{Digest, Sha256};
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn machine_binary_only_streams_the_verified_bytes() {
    check_binary_download("bin/gh");
}

#[test]
fn machine_binary_uses_home_when_gh_is_missing_from_path() {
    check_binary_download(".local/bin/gh");
}

fn check_binary_download(gh: &str) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("Test Home");
    let stub = |name: &str, script: &str| {
        let path = home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            format!("#!/bin/sh\nset -eu\necho {name} diagnostic\n{script}"),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    stub("bin/curl", "exit 22");
    stub(
        gh,
        r#"
case "$7" in
    SHA256SUMS) printf '%s  trp-aarch64-unknown-linux-musl\n' "$DIGEST" ;;
    trp-aarch64-unknown-linux-musl) printf 'trp\000bytes' ;;
    *) exit 1 ;;
esac > "${10}"
"#,
    );
    let bytes = b"trp\0bytes";
    let result = Command::new(env!("CARGO_BIN_EXE_trp"))
        .env_clear()
        .env("HOME", &home)
        .env("PATH", home.join("bin"))
        .env("DIGEST", format!("{:x}", Sha256::digest(bytes)))
        .args(["machine", "binary", "aarch64-unknown-linux-musl"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, bytes);
}

#[test]
fn build_selects_only_valid_release_repositories() {
    let dir = tempfile::tempdir().unwrap();
    let build = dir.path().join("build-script");
    assert!(
        Command::new("rustc")
            .args(["--edition=2024", "build.rs", "-o"])
            .arg(&build)
            .status()
            .unwrap()
            .success()
    );
    let run = |repo: Option<&str>| {
        let mut command = Command::new(&build);
        command
            .env_clear()
            .env("TROUPE_BUILD_COMMIT", "0123456789ab");
        if let Some(repo) = repo {
            command.env("TROUPE_RELEASE_REPO", repo);
        }
        command.output().unwrap()
    };
    for repo in [None, Some("Org-2/tools_v1.test")] {
        let result = run(repo);
        assert!(result.status.success());
        let stdout = String::from_utf8(result.stdout).unwrap();
        let expected = repo.unwrap_or("CuddlerAI/troupe");
        assert!(stdout.contains("cargo::rerun-if-env-changed=TROUPE_RELEASE_REPO"));
        assert!(stdout.contains(&format!(
            "cargo::rustc-env=TROUPE_RELEASE_REPO={expected}\n"
        )));
    }
    for invalid in [
        "", "a", "/b", "a/", "a/b/c", "./b", "a/.", "a/..", "../b", "a..b/c", "a/b..c", "a/b c",
        "a/b?", "a/b\n", "a/β", "a@b/c",
    ] {
        let result = run(Some(invalid));
        assert!(!result.status.success(), "accepted {invalid:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("TROUPE_RELEASE_REPO"));
    }
}
