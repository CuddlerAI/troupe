use super::{MARKER, Manager, Service, stage_current};
use crate::{Paths, protocol};
use anyhow::{Context, Result, bail, ensure};
use rustix::process::{Pid, Signal};
use semver::Version;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::{net::UnixStream, time};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiveBuild {
    control_version: String,
    contract_version: String,
    build_channel: Option<String>,
    build_commit: Option<String>,
}

impl LiveBuild {
    fn matches_candidate(&self) -> bool {
        self.contract_version == troupe_contract::openrpc::version()
            && self.control_version == env!("CARGO_PKG_VERSION")
            && self.build_commit.as_deref() == Some(env!("TROUPE_BUILD_COMMIT"))
            && self.build_channel.as_deref() == Some(env!("TROUPE_BUILD_CHANNEL"))
    }
}

async fn live_build(data: &Path) -> Result<(LiveBuild, Pid)> {
    let socket = UnixStream::connect(data.join("control.sock")).await?;
    let pid = socket
        .peer_cred()?
        .pid()
        .and_then(Pid::from_raw)
        .context("could not identify control plane process")?;
    let (mut reader, mut writer) = socket.into_split();
    let mut wire = protocol::Wire::default();
    for (id, method, input) in [
        (
            1,
            "client.hello",
            json!({"clientId": format!("trp-upgrade-{}", std::process::id())}),
        ),
        (2, "control.info", json!({})),
    ] {
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":{"input":input}});
        wire.enqueue(serde_json::to_vec(&request)?)?;
        wire.send_fragment(&mut writer).await?;
        loop {
            let frame = protocol::read(&mut reader).await?;
            if let Some(reply) = wire.accept(frame)? {
                let reply: Value = serde_json::from_slice(&reply)?;
                ensure!(
                    reply["id"] == id && reply.get("result").is_some(),
                    "control handshake failed: {reply}"
                );
                if id == 2 {
                    return Ok((serde_json::from_value(reply["result"].clone())?, pid));
                }
                break;
            }
            if wire.credit_due() {
                wire.return_credit(&mut writer).await?;
            }
        }
    }
    unreachable!()
}

async fn restart_foreground(paths: &Paths, pid: Pid) -> Result<()> {
    #[cfg(target_os = "linux")]
    let process = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty())?;
    let (_, current) = live_build(&paths.data).await?;
    ensure!(current == pid, "control process changed during upgrade");
    let lock = OpenOptions::new()
        .write(true)
        .open(paths.data.join("control.lock"))?;
    #[cfg(target_os = "linux")]
    rustix::process::pidfd_send_signal(process, Signal::TERM)?;
    #[cfg(not(target_os = "linux"))]
    rustix::process::kill_process(pid, Signal::TERM)?;
    time::timeout(Duration::from_secs(30), async {
        loop {
            match lock.try_lock() {
                Ok(()) => break Ok::<_, std::io::Error>(()),
                Err(std::fs::TryLockError::WouldBlock) => {
                    time::sleep(Duration::from_millis(50)).await
                }
                Err(std::fs::TryLockError::Error(e)) => break Err(e),
            }
        }
    })
    .await
    .context("waiting for previous control plane to stop")??;
    drop(lock);
    Command::new(paths.data.join("bin/trp"))
        .arg("control")
        .current_dir(&paths.data)
        .env("TROUPE_DATA_DIR", &paths.data)
        .env("TROUPE_CONFIG_DIR", &paths.config)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("restart foreground control plane")?;
    Ok(())
}

fn managed_service(paths: &Paths, unit: &str, pid: Pid) -> Result<bool> {
    let contents = match std::fs::read_to_string(paths.units.join(unit)) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let expected = format!(
        "ExecStart=\"{}\" control",
        super::quoted(&paths.data.join("bin/trp"))?
    );
    let managed_file =
        contents.starts_with(MARKER) && contents.lines().any(|line| line == expected);
    let status = Command::new("systemctl")
        .args(["--user", "show", unit, "-p", "ActiveState", "-p", "MainPID"])
        .output()
        .context("verify the running systemd control service")?;
    ensure!(
        status.status.success(),
        "could not inspect the running systemd control service"
    );
    let fields = std::str::from_utf8(&status.stdout)?;
    let active = fields
        .lines()
        .find_map(|line| line.strip_prefix("ActiveState="))
        .context("missing systemd ActiveState")?;
    let main_pid: u32 = fields
        .lines()
        .find_map(|line| line.strip_prefix("MainPID="))
        .context("missing systemd MainPID")?
        .parse()?;
    if main_pid != pid.as_raw_nonzero().get() as u32 || active != "active" {
        return Ok(false);
    }
    ensure!(
        managed_file,
        "running service does not match the installed control unit"
    );
    Ok(true)
}

async fn replace(paths: &Paths, live: &LiveBuild, pid: Pid, confirm_channel: bool) -> Result<()> {
    let version = Version::parse(&live.control_version)?;
    let candidate = Version::parse(env!("CARGO_PKG_VERSION"))?;
    ensure!(
        candidate.cmp_precedence(&version).is_gt(),
        "Update the desktop client: the control plane is already at {version}"
    );
    ensure!(
        confirm_channel
            || (live.build_channel.as_deref().unwrap_or("stable") == "stable"
                && env!("TROUPE_BUILD_CHANNEL") == "stable"),
        "Upgrading outside the stable release channel requires confirmation"
    );

    let legacy = live.build_commit.is_none();
    let binary = paths.data.join("bin/trp");
    let staged = stage_current(&binary)?;
    let db = rusqlite::Connection::open_with_flags(
        paths.data.join("state.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    db.busy_timeout(Duration::from_secs(30))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    let managed = if legacy {
        let service = Service::resolve(paths)?;
        let owned = match service.manager {
            Manager::Systemd => managed_service(paths, &service.name, pid)?,
            Manager::Launchd => service.installed()? && service.owns_process(pid)?,
        };
        owned.then_some(service)
    } else {
        None
    };
    staged.persist(&binary)?;
    db.execute_batch("COMMIT")?;
    if let Some(service) = managed {
        service.restart(paths)
    } else if legacy {
        time::timeout(Duration::from_secs(45), restart_foreground(paths, pid)).await?
    } else {
        std::os::unix::net::UnixDatagram::unbound()?
            .send_to(b"restart", paths.data.join("upgrade.sock"))?;
        Ok(())
    }
}

pub fn upgrade(paths: &Paths, confirm_channel: bool) -> Result<()> {
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(paths.data.join("upgrade.lock"))?;
    lock.lock()?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let info = || {
        rt.block_on(async { time::timeout(Duration::from_secs(5), live_build(&paths.data)).await? })
    };
    let (live, pid) = info().context("read running control plane version")?;
    if live.matches_candidate() {
        return Ok(());
    }
    rt.block_on(replace(paths, &live, pid, confirm_channel))?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if info().is_ok_and(|(live, _)| live.matches_candidate()) {
            return Ok(());
        }
        rt.block_on(async { time::sleep(Duration::from_millis(100)).await });
    }
    bail!("the upgraded control plane did not report its expected build")
}
