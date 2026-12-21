use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
use tempfile::tempdir;

fn launch(shell: &str, home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_trp"));
    cmd.env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
        .env("HOME", home)
        .env("SHELL", shell)
        .env("TRP_LAUNCH_PANE", "rd")
        .env("TRP_LAUNCH_SESSION", "session")
        .env("TRP_LAUNCH_TOKEN", "fixture")
        .env("TRP_LAUNCH_GLOBAL_HOOKS", "1")
        .current_dir(home);
    cmd
}

#[test]
fn role_uses_shell_function_after_loading_and_sanitizing_environment() {
    for (shell, rc) in [("/bin/bash", ".bashrc"), ("/bin/zsh", ".zshrc")] {
        if !Path::new(shell).exists() {
            continue;
        }
        let home = tempdir().unwrap();
        let dir = home.path();
        fs::write(
            dir.join("plugin.env"),
            "PLUGIN_ENABLED='test value:$!'\nGIT_DIR=plugin-only",
        )
        .unwrap();
        fs::set_permissions(dir.join("plugin.env"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(dir.join(rc), r#"
printf x >> "$HOME/rc-count"
export HERDR_FROM_RC=dirty CODEX_THREAD_ID=dirty TRP_LAUNCH_TOKEN=dirty TRP_LAUNCH_STALE=dirty TROUPE_PANE=dirty PLUGIN_CLOSED=dirty
proxy_setting=fixture-proxy
helper() { printf '%s\0' "$proxy_setting" "$@" ; }
agy() {
    [ "$TROUPE_PANE/$TROUPE_SESSION/$TROUPE_TOKEN/$TROUPE_LAUNCHED" = rd/session/fixture/1 ] || return 9
    [ "$AGY_CLI_OSC7501/$AGY_CLI_DISABLE_AUTO_UPDATE/$TROUPE_AGY_GLOBAL_HOOKS" = on/true/1 ] || return 10
    [ -z "${HERDR_FROM_RC+x}${CODEX_THREAD_ID+x}${TRP_LAUNCH_TOKEN+x}${TRP_LAUNCH_STALE+x}" ] || return 11
    if [ -n "${EXPECT_PLUGIN:-}" ]; then
        [ -z "${PLUGIN_CLOSED+x}${GIT_DIR+x}" ] && [ "$PLUGIN_ENABLED" = 'test value:$!' ] || return 12
    fi
    helper "$@"
    return 23
}
"#).unwrap();
        for entry in ["role-login", "role-exec", "plugin-login"] {
            let mut cmd = launch(shell, dir);
            if entry == "plugin-login" {
                cmd.env("EXPECT_PLUGIN", "1").args([
                    entry,
                    "--env-file",
                    "plugin.env",
                    "--allow",
                    "PLUGIN_ENABLED",
                    "GIT_DIR",
                    "--unset",
                    "PLUGIN_CLOSED",
                    "--",
                    "trp",
                    "role-exec",
                ]);
            } else {
                cmd.arg(entry);
            }
            let out = cmd.args(["agy", "", "a b", "x'\"$()"]).output().unwrap();
            assert_eq!(out.status.code(), Some(23), "{shell} {entry}");
            assert_eq!(
                out.stdout, b"fixture-proxy\0\0a b\0x'\"$()\0",
                "{shell} {entry}"
            );
            assert_eq!(
                fs::read(dir.join("rc-count")).unwrap(),
                b"x",
                "{shell} {entry}"
            );
            fs::remove_file(dir.join("rc-count")).unwrap();
        }
    }
}

#[test]
fn shell_startup_cannot_read_or_replace_role_arguments() {
    for (shell, rc, login_profile) in [
        ("/bin/bash", ".bashrc", false),
        ("/bin/bash", ".bashrc", true),
        ("/bin/zsh", ".zshrc", false),
    ] {
        if !Path::new(shell).exists() {
            continue;
        }
        let home = tempdir().unwrap();
        let project = home.path().join("project with spaces");
        fs::create_dir(&project).unwrap();
        if login_profile {
            fs::write(home.path().join(".bash_profile"), ". \"$HOME/.bashrc\"\n").unwrap();
        }
        fs::write(
            home.path().join(rc),
            r#"set -u
printf '%s' "$#" > "$HOME/rc-argc"
set -- clobbered
cd -- "$HOME"
agy() { printf '%s\0' "$PWD" "$@"; return 23; }
"#,
        )
        .unwrap();
        let out = launch(shell, home.path())
            .current_dir(&project)
            .args(["role-login", "agy", "", "a b", "x'\"$()"])
            .output()
            .unwrap();
        assert_eq!(
            fs::read(home.path().join("rc-argc")).unwrap(),
            b"0",
            "{rc} received the launcher's positional arguments (login profile: {login_profile})"
        );
        assert_eq!(out.status.code(), Some(23), "{rc} disrupted Role launch");
        assert_eq!(
            out.stdout,
            format!("{}\0\0a b\0x'\"$()\0", project.display()).as_bytes(),
            "{rc} changed the Role working directory or CLI arguments"
        );
    }
}

#[test]
fn missing_and_empty_shell_use_bash_role_functions() {
    let home = tempdir().unwrap();
    fs::write(home.path().join(".bashrc"), "agy() { return 23; }\n").unwrap();
    for shell in [None, Some("")] {
        let mut cmd = launch("", home.path());
        if shell.is_none() {
            cmd.env_remove("SHELL");
        }
        let out = cmd.args(["role-login", "agy"]).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(23),
            "SHELL={shell:?} must load the Bash function from .bashrc"
        );
    }
}

#[test]
fn codex_function_receives_cli_arguments_after_profile_trust_is_prepared() {
    let home = tempdir().unwrap();
    fs::write(
        home.path().join(".bashrc"),
        r#"codex() {
    [ -z "${CODEX_THREAD_ID+x}" ] && [ "$TROUPE_LAUNCHED" = 1 ] || return 10
    printf '%s\0' "$@"
    return 24
}
"#,
    )
    .unwrap();
    let out = launch("/bin/bash", home.path())
        .env("CODEX_THREAD_ID", "outer-session")
        .args(["role-login", "codex"])
        .arg(home.path())
        .args(["--profile", "review", "", "directive with spaces"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(24));
    assert_eq!(out.stdout, b"--profile\0review\0\0directive with spaces\0");
    let config = fs::read_to_string(home.path().join(".codex/review.config.toml")).unwrap();
    assert!(
        config.contains("trusted_hash"),
        "Codex profile lacks hook trust"
    );
}

#[test]
fn claude_function_honors_root_guard_and_disables_updates() {
    let home = tempdir().unwrap();
    fs::write(
        home.path().join(".bashrc"),
        r#"claude() { printf '%s\0' "$DISABLE_AUTOUPDATER" "$@"; return 25; }
"#,
    )
    .unwrap();
    let out = launch("/bin/bash", home.path())
        .args(["claude-login", "--model", "fixture"])
        .output()
        .unwrap();
    if rustix::process::geteuid().is_root() {
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("Cannot launch Claude as root"));
    } else {
        assert_eq!(out.status.code(), Some(25));
        assert_eq!(out.stdout, b"1\0--model\0fixture\0");
    }
}

#[test]
fn binary_role_replaces_the_launched_process() {
    let home = tempdir().unwrap();
    let cli = home.path().join("agy");
    fs::write(
        &cli,
        "#!/bin/sh\nprintf '%s %s' \"$$\" \"$TROUPE_TOKEN\" > \"$HOME/result\"\nexit 19\n",
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = launch("/bin/bash", home.path())
        .args(["role-login", "agy"])
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    assert_eq!(child.wait().unwrap().code(), Some(19));
    assert_eq!(
        fs::read_to_string(home.path().join("result")).unwrap(),
        format!("{pid} fixture")
    );
}
