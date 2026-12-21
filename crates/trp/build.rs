use std::{env, process::Command};

fn git(args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    for (key, _) in env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(key);
        }
    }
    let output = command.args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn watch_ref(name: &str) {
    if let Some(path) = git(&["rev-parse", "--path-format=absolute", "--git-path", name]) {
        println!("cargo::rerun-if-changed={path}");
    }
}

fn main() {
    println!("cargo::rerun-if-env-changed=TROUPE_BUILD_COMMIT");
    println!("cargo::rerun-if-env-changed=TROUPE_BUILD_CHANNEL");
    let sha = env::var("TROUPE_BUILD_COMMIT").unwrap_or_else(|_| {
        watch_ref("HEAD");
        if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
            watch_ref(&branch);
        }
        git(&["rev-parse", "--verify", "HEAD"])
            .expect("build from a Git checkout or set TROUPE_BUILD_COMMIT")
    });
    assert!(
        matches!(sha.len(), 12 | 40 | 64)
            && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "TROUPE_BUILD_COMMIT must be a Git commit hash (12, 40 or 64 lowercase hex digits)"
    );
    let channel = env::var("TROUPE_BUILD_CHANNEL").unwrap_or_else(|_| "dev".into());
    assert!(
        channel.starts_with(|c: char| c.is_ascii_lowercase())
            && channel
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "TROUPE_BUILD_CHANNEL must be a lowercase channel name"
    );
    println!("cargo::rustc-env=TROUPE_BUILD_COMMIT={}", &sha[..12]);
    println!("cargo::rustc-env=TROUPE_BUILD_CHANNEL={channel}");
}
