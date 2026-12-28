use super::{PROXY_ENV_VARS, Service};
use crate::Paths;
use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    fmt::Write,
    fs::{OpenOptions, TryLockError},
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const HEADER: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- Managed by trp control install -->\n";

fn value(key: &str) -> Result<Option<String>> {
    env::var_os(key)
        .map(|v| {
            v.into_string()
                .map_err(|_| anyhow::anyhow!("{key} must be UTF-8"))
        })
        .transpose()
}

fn path_text(path: &Path) -> Result<&str> {
    let text = path.to_str().context("launchd requires UTF-8 paths")?;
    ensure!(
        path.is_absolute() && !text.chars().any(char::is_control),
        "launchd requires absolute paths without control characters"
    );
    Ok(text)
}

fn xml(text: &str) -> Result<String> {
    ensure!(
        !text
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\u{fffe}' | '\u{ffff}')),
        "launchd values cannot contain control characters"
    );
    Ok(text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;"))
}

fn search_path() -> Result<String> {
    let home = PathBuf::from(env::var_os("HOME").context("HOME is unset")?);
    let local = home.join(".local/bin");
    let current = value("PATH")?.unwrap_or_default();
    let mut dirs = Vec::new();
    for dir in current.split(':').chain([
        path_text(&local)?,
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ]) {
        if !dir.is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    Ok(dirs.join(":"))
}

fn domain() -> String {
    format!("gui/{}", rustix::process::getuid().as_raw())
}

fn control_lock_available(data: &Path) -> Result<bool> {
    let file = match OpenOptions::new()
        .write(true)
        .open(data.join("control.lock"))
    {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e.into()),
    };
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

impl Service {
    pub(super) fn launchd() -> Result<Self> {
        let name = value("TROUPE_LAUNCHD_LABEL")?.unwrap_or_else(|| "ai.troupe.control".into());
        ensure!(
            !name.is_empty()
                && !name.starts_with(['.', '-'])
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b)),
            "invalid LaunchAgent label"
        );
        let dir = match crate::absolute_env("TROUPE_LAUNCH_AGENTS_DIR")? {
            Some(dir) => dir,
            None => PathBuf::from(env::var_os("HOME").context("HOME is unset")?)
                .join("Library/LaunchAgents"),
        };
        path_text(&dir)?;
        Ok(Self {
            file: dir.join(format!("{name}.plist")),
            name,
            manager: super::Manager::Launchd,
            marker: HEADER,
        })
    }

    pub(super) fn plist(&self, paths: &Paths, session: &str) -> Result<String> {
        let data = xml(path_text(&paths.data)?)?;
        let config = xml(path_text(&paths.config)?)?;
        let mut plist = format!(
            r#"{HEADER}<plist version="1.0">
<dict>
<key>Label</key><string>{}</string>
<key>ProgramArguments</key><array><string>{data}/bin/trp</string><string>control</string></array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
<key>Umask</key><integer>63</integer>
<key>StandardOutPath</key><string>{data}/control.out.log</string>
<key>StandardErrorPath</key><string>{data}/control.err.log</string>
<key>EnvironmentVariables</key><dict>
<key>TROUPE_DATA_DIR</key><string>{data}</string>
<key>TROUPE_CONFIG_DIR</key><string>{config}</string>
<key>TROUPE_HC_SESSION</key><string>{}</string>
<key>PATH</key><string>{}</string>
"#,
            self.name,
            xml(session)?,
            xml(&search_path()?)?
        );
        for key in PROXY_ENV_VARS {
            if let Some(v) = value(key)?.filter(|v| !v.is_empty()) {
                writeln!(plist, "<key>{key}</key><string>{}</string>", xml(&v)?)?;
            }
        }
        plist.push_str("</dict>\n</dict>\n</plist>\n");
        Ok(plist)
    }

    pub(super) fn bootout(&self, data: &Path) -> Result<()> {
        self.launchctl("bootout")?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if self.print()?.is_none() && control_lock_available(data)? {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "LaunchAgent {} did not unload and release control.lock within 30s. Wait for the previous control plane to stop and retry.",
                self.name
            );
            #[allow(clippy::disallowed_methods)]
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub(super) fn bootstrap(&self) -> Result<()> {
        self.launchctl("bootstrap")
    }

    fn launchctl(&self, action: &str) -> Result<()> {
        let result = Command::new("launchctl")
            .args([action, &domain()])
            .arg(&self.file)
            .output()?;
        if action == "bootout"
            && (matches!(result.status.code(), Some(3 | 113))
                || (result.status.code() == Some(5) && self.print()?.is_none()))
        {
            return Ok(());
        }
        ensure!(
            result.status.success(),
            "launchctl {action} failed ({}): {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        );
        Ok(())
    }

    fn print(&self) -> Result<Option<String>> {
        let result = Command::new("launchctl")
            .arg("print")
            .arg(format!("{}/{}", domain(), self.name))
            .output()?;
        if matches!(result.status.code(), Some(3 | 113)) {
            return Ok(None);
        }
        ensure!(
            result.status.success(),
            "could not inspect LaunchAgent {}",
            self.name
        );
        Ok(Some(String::from_utf8(result.stdout)?))
    }

    pub(super) fn launchd_running(&self) -> Result<bool> {
        let Some(output) = self.print()? else {
            return Ok(false);
        };
        let state = field(&output, "state");
        if state == Some("running") {
            return Ok(true);
        }
        if field(&output, "last exit code").is_some_and(|v| v.parse::<i32>().is_ok())
            || field(&output, "last terminating signal").is_some()
        {
            bail!(
                "control service failed to initialize. Check control.err.log in the data directory"
            );
        }
        Ok(false)
    }

    pub(super) fn owns_process(&self, pid: rustix::process::Pid) -> Result<bool> {
        let Some(output) = self.print()? else {
            return Ok(false);
        };
        Ok(field(&output, "pid").and_then(|p| p.parse().ok()) == Some(pid.as_raw_nonzero().get()))
    }
}

fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (name, value) = line.trim().split_once(" = ")?;
        (name == key).then_some(value)
    })
}
