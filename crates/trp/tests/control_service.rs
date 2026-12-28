use anyhow::Result;
use serde_json::Value;
use std::{
    fs,
    os::unix::{fs::PermissionsExt, net::UnixListener},
    process::Command,
};

#[test]
fn status_is_read_only_and_restart_requires_a_managed_service() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let data = home.join("data");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_trp"))
            .env_clear()
            .env("HOME", home)
            .env("XDG_RUNTIME_DIR", home.join("run"))
            .env("PATH", home)
            .env("TROUPE_DATA_DIR", &data)
            .env("TROUPE_HC_SESSION", "tp-status")
            .arg("control")
            .args(args)
            .output()
    };
    let status = || -> Result<Value> {
        let result = run(&["status", "--json"])?;
        assert!(result.status.success(), "{result:?}");
        Ok(serde_json::from_slice(&result.stdout)?)
    };
    let first = status()?;
    assert_eq!(first["installed"], false);
    assert_eq!(first["running"], false);
    assert!(!data.exists());
    assert!(String::from_utf8(run(&["restart"])?.stderr)?.contains("not installed"));
    let (manager, name, path, marker) = if cfg!(target_os = "macos") {
        (
            "launchd",
            "ai.troupe.control",
            "Library/LaunchAgents/ai.troupe.control.plist",
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- Managed by trp control install -->\n",
        )
    } else {
        (
            "systemd",
            "troupe-control.service",
            ".config/systemd/user/troupe-control.service",
            "# Managed by trp control install\n",
        )
    };
    assert_eq!(first["serviceManager"], manager);
    assert_eq!(first["serviceName"], name);
    let path = home.join(path);
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&path, "foreign")?;
    assert_eq!(status()?["installed"], false);
    for action in ["install", "uninstall", "restart"] {
        assert!(!run(&[action])?.status.success());
        assert_eq!(fs::read_to_string(&path)?, "foreign");
        assert!(!data.join("bin/trp").exists());
    }
    fs::write(&path, marker)?;
    assert_eq!(status()?["installed"], true);
    fs::create_dir_all(&data)?;
    let _socket = UnixListener::bind(data.join("control.sock"))?;
    assert_eq!(status()?["running"], true);
    let stub = home.join(if manager == "systemd" {
        "systemctl"
    } else {
        "launchctl"
    });
    fs::write(
        &stub,
        r#"#!/bin/sh
echo "$*" >> "$HOME/commands"
case "$1" in
    bootstrap) echo loaded > "$HOME/loaded";;
    print) test -f "$HOME/loaded" || exit 113; echo 'state = running';;
    --user) echo ActiveState=active;;
esac
"#,
    )?;
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o700))?;
    assert!(run(&["restart"])?.status.success());
    let commands = fs::read_to_string(home.join("commands"))?;
    assert!(
        commands.contains(if manager == "systemd" {
            "--user restart troupe-control.service"
        } else {
            "bootstrap gui/"
        }),
        "{commands}"
    );
    Ok(())
}
