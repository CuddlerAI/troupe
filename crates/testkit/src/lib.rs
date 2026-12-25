#![cfg(target_os = "linux")]

mod core;
use serde_json::json;
use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        net::SocketAddr,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const FIXTURE_CONFIG: &str = include_str!("../fixture-paths.env");

pub fn blocking_sleep(duration: Duration) {
    #[allow(clippy::disallowed_methods)]
    thread::sleep(duration);
}

fn fixture_setting(name: &str) -> &'static str {
    FIXTURE_CONFIG
        .lines()
        .find_map(|line| {
            line.strip_prefix(name)
                .and_then(|value| value.strip_prefix('='))
        })
        .expect("fixture path setting is missing")
}

pub fn fixture_root() -> io::Result<PathBuf> {
    let root = env::var_os("TP_HC_FIXTURE_ROOT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| fixture_setting("FIXTURE_ROOT").into());
    if !root.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "TP_HC_FIXTURE_ROOT must be an absolute directory path",
        ));
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)?;
    let root = root.canonicalize()?;
    if root
        .to_str()
        .is_none_or(|path| path.contains([':', '\n', '\r']))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "TP_HC_FIXTURE_ROOT must be UTF-8 without colons or line breaks",
        ));
    }
    Ok(root)
}

pub fn fixture_prefix() -> &'static str {
    fixture_setting("FIXTURE_PREFIX")
}

fn record_fixture(root: &Path, creator: &str) -> io::Result<()> {
    let Some(manifest) = env::var_os("TP_HC_FIXTURE_MANIFEST") else {
        return Ok(());
    };
    if manifest.is_empty() {
        return Ok(());
    }
    let manifest = PathBuf::from(manifest);
    fs::create_dir_all(&manifest)?;
    let name = root
        .file_name()
        .ok_or_else(|| io::Error::other("fixture root has no name"))?;
    fs::write(
        manifest.join(name),
        format!("{}\n{creator}", root.display()),
    )
}

pub struct HcSession {
    root: TempDir,
    name: String,
    environment: BTreeMap<&'static str, OsString>,
    supervisor: Child,
    pid: u32,
    closed: bool,
}

fn session_env(root: &Path, name: &str) -> BTreeMap<&'static str, OsString> {
    assert!(name.starts_with("tp-"));
    let fakes = Path::new(env!("CARGO_MANIFEST_DIR")).join("fakes");
    let inherited = env::var_os("PATH").unwrap_or_default();
    let path = env::join_paths(
        [fakes, root.join("bin")]
            .into_iter()
            .chain(env::split_paths(&inherited)),
    )
    .unwrap();
    let mut environment = BTreeMap::from([
        ("PATH", path),
        ("HOME", root.into()),
        ("SHELL", "/bin/sh".into()),
        ("XDG_STATE_HOME", root.join("client-state").into()),
        ("XDG_CONFIG_HOME", root.join("config").into()),
        ("XDG_RUNTIME_DIR", root.join("run").into()),
        ("TMPDIR", root.into()),
        ("HC_SESSION", name.into()),
        ("TROUPE_HC_SESSION", name.into()),
        ("HC_SOCKET", root.join("core.sock").into()),
    ]);
    if let Some(manifest) = env::var_os("TP_HC_FIXTURE_MANIFEST")
        && !manifest.is_empty()
    {
        environment.insert("TP_HC_FIXTURE_MANIFEST", manifest);
    }
    environment
}

fn isolated(
    root: &Path,
    environment: &BTreeMap<&str, OsString>,
    program: impl AsRef<OsStr>,
) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear().envs(environment).current_dir(root);
    cmd
}

impl HcSession {
    #[track_caller]
    pub fn start() -> io::Result<Self> {
        Self::start_for(thread::current().name().unwrap_or("unnamed"))
    }

    #[track_caller]
    pub fn start_for(creator: &str) -> io::Result<Self> {
        Self::start_inner(creator, None, |_| Ok(()))
    }

    #[track_caller]
    pub fn start_via_control(
        trp: &Path,
        prepare: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<Self> {
        Self::start_inner(
            thread::current().name().unwrap_or("unnamed"),
            Some(trp),
            prepare,
        )
    }

    #[track_caller]
    fn start_inner(
        creator: &str,
        control: Option<&Path>,
        prepare: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<Self> {
        let parent = fixture_root()?;
        let root = tempfile::Builder::new()
            .prefix(fixture_prefix())
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&parent)?;
        SocketAddr::from_pathname(root.path().join("core.holder.00000000.sock")).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "TP_HC_FIXTURE_ROOT is too long for hc holder sockets. Use a shorter directory",
            )
        })?;
        let creator = format!("{creator}@{}", std::panic::Location::caller());
        record_fixture(root.path(), &creator)?;
        fs::create_dir(root.path().join("run"))?;
        let suffix = root.path().file_name().unwrap().as_encoded_bytes();
        let name = format!(
            "tp-{}",
            suffix[fixture_prefix().len()..]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        fs::create_dir_all(
            root.path()
                .join("client-state/herdr-core")
                .join(&name)
                .join("core.lock"),
        )?;
        let mut environment = session_env(root.path(), &name);
        environment.insert("TP_HC_FIXTURE_ROOT", parent.into_os_string());
        environment.insert("TP_HC_FIXTURE_CREATOR", creator.into());
        prepare(root.path())?;
        if control.is_some() {
            let socket = root.path().join(format!("run/herdr-core/{name}.sock"));
            SocketAddr::from_pathname(&socket)?;
            environment.insert("HC_SOCKET", socket.into_os_string());
        }
        let supervisor = isolated(root.path(), &environment, "python3.11")
            .process_group(0)
            .env("XDG_STATE_HOME", root.path().join("state"))
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("supervise.py"))
            .args(control)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(fs::File::create(root.path().join("serve.log"))?)
            .spawn()?;
        let mut session = Self {
            root,
            name,
            environment,
            supervisor,
            pid: 0,
            closed: false,
        };
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = session.supervisor.try_wait()? {
                return Err(io::Error::other(format!(
                    "fixture supervisor exited {status}"
                )));
            }
            if control.is_some()
                && session.pid == 0
                && let Ok(peer) = core::Peer::connect(&session.socket())
            {
                fs::write(session.root().join("core.pid"), peer.pid.to_string())?;
            }
            if let Ok(id) = fs::read_to_string(session.root().join("core.pid")) {
                session.pid = id.parse().map_err(io::Error::other)?;
                if let Ok(mut peer) = session.owned_peer()
                    && peer
                        .call("server.status", json!({}))
                        .is_ok_and(|s| s["pid"] == session.pid)
                {
                    break;
                }
            }
            if Instant::now() >= until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            blocking_sleep(Duration::from_millis(20));
        }
        session
            .environment
            .insert("TP_HC_CORE_PID", session.pid.to_string().into());
        Ok(session)
    }

    pub fn root(&self) -> &Path {
        self.root.path()
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn socket(&self) -> PathBuf {
        PathBuf::from(&self.environment["HC_SOCKET"])
    }

    pub fn command(&self, program: impl AsRef<OsStr>) -> Command {
        isolated(self.root(), &self.environment, program)
    }
    pub fn hc(&self) -> Command {
        self.command("hc")
    }

    pub fn add_remote<'a>(&'a self, name: &str, remote: &'a Self) -> io::Result<RemoteMachine<'a>> {
        let mut via = String::from("env -i");
        for (key, value) in &remote.environment {
            let value = value
                .to_str()
                .ok_or_else(|| io::Error::other("non-UTF8 via environment"))?;
            via.push_str(&format!(" '{key}={}'", value.replace('\'', "'\\''")));
        }
        via.push_str(" sh -c");
        let result = self
            .hc()
            .args([
                "machine",
                "add",
                "--temp",
                "--name",
                name,
                "--session",
                remote.name(),
                "--via",
                &via,
            ])
            .output()?;
        if !result.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&result.stderr)));
        }
        Ok(RemoteMachine {
            local: self,
            name: name.to_owned(),
        })
    }

    fn owned_peer(&self) -> io::Result<core::Peer> {
        let peer = core::Peer::connect(&self.socket())?;
        if peer.pid != self.pid() {
            return Err(io::Error::other("fixture core PID changed"));
        }
        Ok(peer)
    }

    fn stop_tree(&mut self) -> io::Result<()> {
        if self.supervisor.stdin.is_some() {
            if let Ok(mut peer) = self.owned_peer() {
                let _ = peer.call("server.stop", json!({}));
            }
            drop(self.supervisor.stdin.take());
        }
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.supervisor.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other(format!(
                        "fixture supervisor exited {status}"
                    )))
                };
            }
            if Instant::now() >= until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            blocking_sleep(Duration::from_millis(10));
        }
    }

    pub fn close(mut self) -> io::Result<()> {
        self.cleanup()
    }

    fn cleanup(&mut self) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        self.stop_tree()?;
        self.closed = true;
        Ok(())
    }
}

impl Drop for HcSession {
    fn drop(&mut self) {
        if let Err(e) = self.cleanup() {
            eprintln!("failed to close hc session {}: {e}", self.name());
        }
    }
}

#[must_use = "keep the route alive while using the remote machine"]
pub struct RemoteMachine<'a> {
    local: &'a HcSession,
    name: String,
}

impl Drop for RemoteMachine<'_> {
    fn drop(&mut self) {
        let result = self
            .local
            .owned_peer()
            .and_then(|mut peer| peer.call("machine.rm", json!({"machine":self.name})));
        if result.is_err() {
            eprintln!("could not disconnect fixture machine {}", self.name);
        }
    }
}
