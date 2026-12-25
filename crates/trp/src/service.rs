use crate::{Paths, private_dir};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fs,
    io::{ErrorKind, Write},
    os::unix::fs::PermissionsExt,
    os::unix::net::UnixStream,
    path::Path,
    process::Command,
    thread,
    time::Duration,
};
use tempfile::NamedTempFile;

const MARKER: &str = "# Managed by trp control install\n";

fn name() -> Result<String> {
    let unit = env::var("TROUPE_SERVICE_NAME").unwrap_or_else(|_| "troupe-control.service".into());
    ensure!(
        unit.ends_with(".service")
            && !unit.starts_with(['.', '-'])
            && unit
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b)),
        "invalid user service name"
    );
    Ok(unit)
}

fn ctl(args: &[&str]) -> Result<()> {
    let status = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()?;
    ensure!(
        status.success(),
        "systemctl --user {} exited with {status}",
        args.join(" ")
    );
    Ok(())
}

fn wait_ready(name: &str, data: &Path) -> Result<()> {
    let socket = data.join("control.sock");
    for _ in 0..50 {
        let output = Command::new("systemctl")
            .arg("--user")
            .args([
                "show",
                name,
                "-p",
                "ActiveState",
                "-p",
                "SubState",
                "-p",
                "ExecMainStatus",
            ])
            .output()?;
        let status = String::from_utf8_lossy(&output.stdout);
        let active = status
            .lines()
            .find_map(|line| line.strip_prefix("ActiveState="))
            .unwrap_or("");
        let sub = status
            .lines()
            .find_map(|line| line.strip_prefix("SubState="))
            .unwrap_or("");
        let exit = status
            .lines()
            .find_map(|line| line.strip_prefix("ExecMainStatus="))
            .unwrap_or("");
        ensure!(
            active != "failed" && sub != "auto-restart" && !(active == "inactive" && exit != "0"),
            "control service failed to initialize: {status}"
        );
        if active == "active" && socket.exists() && UnixStream::connect(&socket).is_ok() {
            return Ok(());
        }
        #[allow(clippy::disallowed_methods)]
        thread::sleep(Duration::from_millis(100));
    }
    bail!(
        "control service did not become ready at {}",
        socket.display()
    );
}

const PROXY_ENV_VARS: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];

fn quote_value(raw: &str) -> Result<String> {
    ensure!(
        !raw.chars().any(char::is_control),
        "systemd values cannot contain control characters"
    );
    Ok(raw
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%"))
}

fn quoted(raw: &Path) -> Result<String> {
    let raw = raw.to_str().context("systemd requires UTF-8 paths")?;
    ensure!(
        raw.starts_with('/') && !raw.chars().any(char::is_control),
        "systemd requires an absolute path without control characters"
    );
    quote_value(raw)
}

fn render_unit(
    binary: &Path,
    paths: &Paths,
    env_lookup: impl Fn(&str) -> Option<String>,
) -> Result<String> {
    use std::fmt::Write as _;
    let mut unit = format!(
        "{MARKER}[Unit]\nDescription=Troupe control plane\n\n[Service]\nType=exec\nExecStart=\"{}\" control\nEnvironment=\"TROUPE_DATA_DIR={}\" \"TROUPE_CONFIG_DIR={}\"\n",
        quoted(binary)?,
        quoted(&paths.data)?,
        quoted(&paths.config)?
    );
    for key in PROXY_ENV_VARS.into_iter().chain(["TROUPE_HC_SESSION"]) {
        if let Some(value) = env_lookup(key)
            && !value.is_empty()
        {
            let _ = writeln!(unit, "Environment=\"{key}={}\"", quote_value(&value)?);
        }
    }
    unit.push_str("Restart=on-failure\nUMask=0077\n\n[Install]\nWantedBy=default.target\n");
    Ok(unit)
}

fn existing(unit: &Path) -> Result<bool> {
    match fs::read_to_string(unit) {
        Ok(contents) => {
            ensure!(
                contents.starts_with(MARKER),
                "unit at {} belongs to another application",
                unit.display()
            );
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

mod upgrade;
pub use upgrade::upgrade;

fn stage_current(binary: &Path) -> Result<NamedTempFile> {
    let bin_dir = binary.parent().unwrap();
    private_dir(bin_dir)?;
    let mut staged = NamedTempFile::new_in(bin_dir)?;
    std::io::copy(
        &mut fs::File::open(env::current_exe()?)?,
        staged.as_file_mut(),
    )?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    staged.as_file().sync_all()?;
    Ok(staged)
}

pub fn install(paths: &Paths) -> Result<()> {
    let name = name()?;
    let session = env::var("TROUPE_HC_SESSION")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| crate::hc::DEFAULT_SESSION.into());
    let socket = crate::hc::session_socket_path(&session)?;
    private_dir(&paths.data)?;
    private_dir(&paths.config)?;
    private_dir(&paths.units)?;
    let unit = paths.units.join(&name);
    let installed = existing(&unit)?;
    let binary = paths.data.join("bin/trp");
    let staged = stage_current(&binary)?;
    let mut staged_unit = NamedTempFile::new_in(&paths.units)?;
    let contents = render_unit(&binary, paths, |key| match key {
        "TROUPE_HC_SESSION" => Some(session.clone()),
        _ => env::var(key).ok(),
    })?;
    staged_unit.write_all(contents.as_bytes())?;
    staged_unit.as_file().sync_all()?;
    if installed {
        ctl(&["stop", &name])?;
    }
    staged.persist(binary)?;
    staged_unit.persist(unit)?;
    ctl(&["daemon-reload"])?;
    let login_start = reserve_hc_start(&paths.data);
    ctl(&["enable", "--now", &name])?;
    wait_ready(&name, &paths.data)?;
    if let Err(error) = login_start.and_then(|_guard| start_install_hc(&session, &socket)) {
        eprintln!(
            "The control service is installed. {error:#} To troubleshoot, run: HC_SESSION={session} hc server start"
        );
    }
    Ok(())
}

fn reserve_hc_start(data: &Path) -> Result<fs::File> {
    let file = fs::File::open(data)?;
    file.try_lock()
        .context("reserving hc startup for the login shell")?;
    Ok(file)
}

fn start_install_hc(session: &str, socket: &Path) -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(crate::machine::start_control_hc(session, socket))
}

pub fn uninstall(paths: &Paths) -> Result<()> {
    let name = name()?;
    let unit = paths.units.join(&name);
    if !existing(&unit)? {
        return Ok(());
    }
    ctl(&["disable", "--now", &name])?;
    fs::remove_file(unit)?;
    ctl(&["daemon-reload"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn install_starts_hc_after_readiness_with_the_login_environment() -> Result<()> {
        const FIXTURE: &str = "TRP_TEST_INSTALL_HOME";
        if let Some(home) = env::var_os(FIXTURE) {
            let root = PathBuf::from(home);
            assert_eq!(env::var_os("PATH").unwrap(), root.join("login-bin"));
            assert_eq!(env::var_os("HOME").unwrap(), root);
            return install(&Paths::resolve()?);
        }
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let login = root.join("login-bin");
        let data = root.join("data");
        fs::create_dir(&login)?;
        fs::create_dir(&data)?;
        let _listener = std::os::unix::net::UnixListener::bind(data.join("control.sock"))?;
        let write_script = |path: &Path, script: &str| -> Result<()> {
            fs::write(path, format!("#!/bin/sh\nset -eu\n{script}\n"))?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            Ok(())
        };
        write_script(
            &login.join("systemctl"),
            r#"if test "$2" = show; then echo ActiveState=active; echo ready > "$HOME/ready"; fi"#,
        )?;
        fs::create_dir_all(root.join(".config/herdr-core"))?;
        fs::write(
            root.join(".config/herdr-core/config.toml"),
            format!("socket = {:?}\n", root.join("stale-config.sock")),
        )?;
        let unit_path = root.join(".config/systemd/user/troupe-control.service");
        let run = |selected: Option<&str>| -> Result<std::process::Output> {
            let mut command = Command::new(env::current_exe()?);
            command
                .args([
                    "--exact",
                    "service::tests::install_starts_hc_after_readiness_with_the_login_environment",
                    "--nocapture",
                ])
                .current_dir(root)
                .env_clear()
                .env(FIXTURE, root)
                .env("HOME", root)
                .env("PATH", &login)
                .env("TROUPE_DATA_DIR", &data)
                .env("TROUPE_CONFIG_DIR", root.join("config"))
                .env("XDG_RUNTIME_DIR", root.join("run"))
                .env("HC_SESSION", "default")
                .env("HC_SOCKET", root.join("default.sock"))
                .env("HTTPS_PROXY", "http://proxy.test")
                .env("CODEX_HOME", "fixture")
                .env("TROUPE_AGENT", "fixture");
            if let Some(name) = selected {
                command.env("TROUPE_HC_SESSION", name);
            }
            Ok(command.output()?)
        };
        let installed = |selected: Option<&str>| -> Result<String> {
            let output = run(selected)?;
            assert!(output.status.success(), "{output:?}");
            assert!(root.join("ready").is_file());
            let unit = fs::read_to_string(&unit_path)?;
            assert!(
                !unit.contains(r#""HC_SESSION="#) && !unit.contains("HC_SOCKET="),
                "Persist only TROUPE_HC_SESSION in the unit, ignoring the terminal's hc settings.\n{unit}"
            );
            let session = selected.unwrap_or("troupe");
            assert!(
                unit.contains(&format!(r#"Environment="TROUPE_HC_SESSION={session}""#)),
                "{unit}"
            );
            Ok(String::from_utf8(output.stderr)?)
        };
        let hc = login.join("herdr-core");
        write_script(
            &hc,
            r#"
test -f "$HOME/ready"
test "$*" = "server start"
test "$HTTPS_PROXY" = http://proxy.test
test "$HC_SOCKET" = "$XDG_RUNTIME_DIR/herdr-core/$HC_SESSION.sock"
test -z "${CODEX_HOME+x}${TROUPE_AGENT+x}"
test "$(command -v systemctl)" = "$HOME/login-bin/systemctl"
echo "$HC_SESSION" >> "$HOME/starts""#,
        )?;
        let stderr = installed(None)?;
        let starts = root.join("starts");
        assert_eq!(
            fs::read_to_string(&starts).unwrap_or_default(),
            "troupe\n",
            "{stderr}"
        );
        let stderr = installed(Some("tp-install"))?;
        assert_eq!(
            fs::read_to_string(starts)?,
            "troupe\ntp-install\n",
            "{stderr}"
        );
        write_script(&hc, "echo 'user bus unavailable' >&2\nexit 1")?;
        let failed = installed(Some("tp-install"))?;
        assert!(failed.contains("user bus unavailable"), "{failed}");
        assert!(
            failed.contains("HC_SESSION=tp-install hc server start"),
            "{failed}"
        );
        fs::remove_file(&hc)?;
        let missing = installed(None)?;
        assert!(
            missing.contains("HC_SESSION=troupe hc server start"),
            "{missing}"
        );
        assert!(
            missing.contains("Install herdr-core 0.1.22 or newer"),
            "{missing}"
        );
        let previous = fs::read_to_string(&unit_path)?;
        fs::remove_file(root.join("ready"))?;
        for bad in [".", "..", "other/session"] {
            let output = run(Some(bad))?;
            assert!(!output.status.success(), "accepted {bad:?}");
            assert!(String::from_utf8(output.stderr)?.contains("invalid hc session"));
            assert_eq!(fs::read_to_string(&unit_path)?, previous);
            assert!(!root.join("ready").exists());
        }
        Ok(())
    }

    fn sample_paths() -> Paths {
        Paths {
            data: PathBuf::from("/var/lib/troupe"),
            config: PathBuf::from("/etc/troupe"),
            units: PathBuf::from("/etc/systemd/user"),
        }
    }

    #[test]
    fn render_unit_without_proxy_matches_baseline_exactly() -> Result<()> {
        let paths = sample_paths();
        let binary = PathBuf::from("/var/lib/troupe/bin/trp");
        let unit = render_unit(&binary, &paths, |_| None)?;
        assert_eq!(
            unit,
            "# Managed by trp control install\n[Unit]\nDescription=Troupe control plane\n\n[Service]\nType=exec\nExecStart=\"/var/lib/troupe/bin/trp\" control\nEnvironment=\"TROUPE_DATA_DIR=/var/lib/troupe\" \"TROUPE_CONFIG_DIR=/etc/troupe\"\nRestart=on-failure\nUMask=0077\n\n[Install]\nWantedBy=default.target\n"
        );
        Ok(())
    }

    #[test]
    fn render_unit_preserves_and_escapes_proxy_env_vars() -> Result<()> {
        let paths = sample_paths();
        let binary = PathBuf::from("/var/lib/troupe/bin/trp");
        let unit = render_unit(&binary, &paths, |key| match key {
            "HTTPS_PROXY" => Some("http://127.0.0.1:7890".into()),
            "NO_PROXY" => Some("localhost,127.0.0.1,.internal".into()),
            "http_proxy" => Some(r#"http://user%20name:p"w\1@proxy:8080"#.into()),
            "ALL_PROXY" => Some(String::new()),
            _ => None,
        })?;
        assert!(unit.contains("Environment=\"HTTPS_PROXY=http://127.0.0.1:7890\"\n"));
        assert!(unit.contains("Environment=\"NO_PROXY=localhost,127.0.0.1,.internal\"\n"));
        assert!(
            unit.contains(
                "Environment=\"http_proxy=http://user%%20name:p\\\"w\\\\1@proxy:8080\"\n"
            )
        );
        assert!(!unit.contains("ALL_PROXY"));
        assert!(!unit.contains("HTTP_PROXY="));
        Ok(())
    }

    #[test]
    fn render_unit_rejects_control_characters_in_proxy_env_vars() {
        let paths = sample_paths();
        let binary = PathBuf::from("/var/lib/troupe/bin/trp");
        for bad in [
            "http://proxy:8080\nExecStartPost=/bin/evil",
            "http://proxy:8080\rExecStartPost=/bin/evil",
            "http://proxy:8080\0evil",
        ] {
            let err = render_unit(&binary, &paths, |key| match key {
                "HTTPS_PROXY" => Some(bad.into()),
                _ => None,
            })
            .unwrap_err();
            assert!(
                format!("{err:#}").contains("control characters"),
                "expected control character error for {bad:?}, got {err:#}"
            );
        }
    }

    #[test]
    fn render_unit_preserves_spaces_and_both_upper_and_lower_proxy_vars() -> Result<()> {
        let paths = sample_paths();
        let binary = PathBuf::from("/var/lib/troupe/bin/trp");
        let unit = render_unit(&binary, &paths, |key| match key {
            "HTTP_PROXY" => Some("http://upper.proxy:8080".into()),
            "http_proxy" => Some("http://lower.proxy:8080".into()),
            "NO_PROXY" => Some("localhost, 127.0.0.1, .corp.local".into()),
            _ => None,
        })?;
        assert!(unit.contains("Environment=\"HTTP_PROXY=http://upper.proxy:8080\"\n"));
        assert!(unit.contains("Environment=\"http_proxy=http://lower.proxy:8080\"\n"));
        assert!(unit.contains("Environment=\"NO_PROXY=localhost, 127.0.0.1, .corp.local\"\n"));
        Ok(())
    }
}
