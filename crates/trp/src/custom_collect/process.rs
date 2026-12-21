use anyhow::{Context, Result, ensure};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::{
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};
use troupe_contract::project_board::{CollectorSpec, WorkingMode};

const LIMIT: usize = 128 * 1024;
const SEARCH_PATH: &str = "/usr/local/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin";

pub(super) struct Capture {
    pub stdout: Vec<u8>,
    pub stderr: Stderr,
    pub status: Option<ExitStatus>,
}

impl Capture {
    pub(super) fn stdout_truncated(&self) -> bool {
        self.stdout.len() > LIMIT
    }
}

#[derive(Default)]
pub(super) struct Stderr {
    bytes_seen: usize,
    tail: Vec<u8>,
    line: Vec<u8>,
    blocked: bool,
}

impl Stderr {
    pub(super) fn truncated(&self) -> bool {
        self.bytes_seen > LIMIT
    }

    pub(super) fn blocked(&self, protected: &[String]) -> bool {
        let line = String::from_utf8_lossy(&self.line);
        self.blocked || super::contains_credentials(&super::without_sgr(&line), protected)
    }

    pub(super) fn tail(&self) -> String {
        let text = String::from_utf8_lossy(&self.tail);
        text[text.ceil_char_boundary(text.len().saturating_sub(1024))..].to_owned()
    }

    fn advance_window(&mut self, protected: &[String]) {
        if self.blocked(protected) || protected.iter().any(|value| value.len() > LIMIT / 2) {
            self.blocked = true;
            return;
        }
        let mut cut = LIMIT / 2;
        while cut < LIMIT / 2 + 3 && (self.line[cut] & 0xc0) == 0x80 {
            cut += 1;
        }
        let prefix = String::from_utf8_lossy(&self.line[..cut]);
        let overlap = String::from_utf8_lossy(&self.line[cut..]);
        let lower = prefix.to_ascii_lowercase();
        if ["https://", "http://", "ssh://"].iter().any(|scheme| {
            lower.rsplit_once(scheme).is_some_and(|(_, authority)| {
                !authority.contains(['/', '?', '#', ' ', '\t'])
                    && !overlap.contains(['/', '?', '#', ' ', '\t'])
            })
        }) {
            self.blocked = true;
            return;
        }
        let mut context = Vec::new();
        if prefix.contains("-----BEGIN ") {
            context.extend_from_slice(b"-----BEGIN ");
        }
        let mut words = prefix.split_whitespace().rev().take(2).collect::<Vec<_>>();
        words.reverse();
        for word in words {
            context.push(b' ');
            if word.len() <= 256 {
                context.extend_from_slice(word.as_bytes());
            } else {
                let first = word.floor_char_boundary(128);
                let last = word.ceil_char_boundary(word.len() - 128);
                let omitted = &word[first..last];
                if omitted.contains(['=', ':', '"', '\'', '@', '/'])
                    && !overlap.trim().contains(char::is_whitespace)
                {
                    self.blocked = true;
                    return;
                }
                context.extend_from_slice(&word.as_bytes()[..first]);
                if omitted.contains('_') {
                    context.push(b'_');
                }
                context.extend_from_slice(&word.as_bytes()[last..]);
            }
        }
        if prefix.ends_with(char::is_whitespace) {
            context.push(b' ');
        }
        context.extend_from_slice(&self.line[cut..]);
        self.line = context;
    }

    async fn capture(
        &mut self,
        mut reader: impl AsyncRead + Unpin,
        protected: &[String],
    ) -> std::io::Result<()> {
        let mut buffer = [0; 8192];
        loop {
            let size = reader.read(&mut buffer).await?;
            if size == 0 {
                return Ok(());
            }
            let chunk = &buffer[..size];
            self.bytes_seen = self.bytes_seen.saturating_add(size);
            self.tail.extend_from_slice(chunk);
            self.tail.drain(..self.tail.len().saturating_sub(1028));
            if self.blocked {
                continue;
            }
            for part in chunk.split_inclusive(|byte| *byte == b'\n') {
                self.line.extend_from_slice(part);
                if self.line.len() >= LIMIT {
                    self.advance_window(protected);
                    if self.blocked {
                        break;
                    }
                }
                if self.line.ends_with(b"\n") {
                    if self.blocked(protected) {
                        self.blocked = true;
                        break;
                    }
                    self.line.clear();
                }
            }
        }
    }
}

fn default_deadline_secs(mode: &WorkingMode) -> u64 {
    match mode {
        WorkingMode::L0 | WorkingMode::L1 => 15,
        WorkingMode::L2 => 60,
    }
}

pub(crate) fn deadline(mode: &WorkingMode) -> Duration {
    let seconds = default_deadline_secs(mode);
    #[cfg(feature = "test-support")]
    let seconds = crate::test_timeout_secs("TROUPE_TEST_COLLECTOR_TIMEOUT_SECS", seconds);
    Duration::from_secs(seconds)
}

async fn capture(mut stream: impl AsyncRead + Unpin, bytes: &mut Vec<u8>) -> std::io::Result<()> {
    (&mut stream)
        .take((LIMIT + 1) as u64)
        .read_to_end(bytes)
        .await?;
    tokio::io::copy(&mut stream, &mut tokio::io::sink()).await?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn read_only(repository: &Path, spec: &CollectorSpec) -> Command {
    let mut cmd = Command::new("/usr/bin/bwrap");
    cmd.args(["--unshare-all", "--die-with-parent"]);
    if matches!(spec.working_mode, WorkingMode::L1) {
        cmd.arg("--share-net");
    }
    for path in [
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/etc/ld.so.cache",
        "/etc/ssl",
        "/etc/resolv.conf",
        "/etc/hosts",
        "/etc/nsswitch.conf",
    ] {
        cmd.args(["--ro-bind-try", path, path]);
    }
    cmd.args(["--dev", "/dev", "--proc", "/proc", "--ro-bind"])
        .arg(repository)
        .arg(repository)
        .args(["--remount-ro", "/", "--chdir"])
        .arg(repository)
        .arg("--")
        .arg(&spec.command);
    cmd
}

#[cfg(target_os = "macos")]
use macos_read_only as read_only;

#[cfg(any(target_os = "macos", test))]
fn macos_read_only(repository: &Path, spec: &CollectorSpec) -> Command {
    let profile = r#"(version 1)
(deny default)
(allow process-exec process-fork sysctl-read mach-lookup)
(allow signal (target self))
(allow file-read-metadata)
(allow file-read-data (literal "/"))
(allow file-read* (subpath (param "REPO")) (subpath "/System") (subpath "/usr") (subpath "/bin") (subpath "/sbin") (subpath "/Applications/Xcode.app") (subpath "/Library/Developer") (subpath "/opt/homebrew") (subpath "/private/etc") (subpath "/dev"))
(allow file-write-data (literal "/dev/null"))
"#;
    let profile = match spec.working_mode {
        WorkingMode::L1 => format!("{profile}(allow network-outbound (remote ip))"),
        _ => profile.to_owned(),
    };
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    cmd.arg("-D")
        .arg(format!("REPO={}", repository.display()))
        .arg("-p")
        .arg(profile)
        .arg("--")
        .arg(&spec.command)
        .current_dir(repository);
    cmd
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_only(_: &Path, _: &CollectorSpec) -> Command {
    Command::new("/dev/null")
}

async fn wait_without_reaping(pid: Pid) -> std::io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut changes = signal(SignalKind::child())?;
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    while rustix::io::retry_on_intr(|| waitid(WaitId::Pid(pid), options))?.is_none() {
        changes.recv().await;
    }
    Ok(())
}

pub(super) async fn execute(
    repository: &Path,
    spec: &CollectorSpec,
    protected: &[String],
) -> Result<Capture> {
    let repository = repository.canonicalize()?;
    let mut command = match spec.working_mode {
        WorkingMode::L2 => {
            let mut cmd = Command::new(&spec.command);
            cmd.current_dir(&repository);
            cmd
        }
        _ => read_only(&repository, spec),
    };
    command
        .args(&spec.args)
        .env_clear()
        .env("PATH", SEARCH_PATH)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
    for key in &spec.env_allowlist {
        ensure!(
            crate::plugin::permitted(key) && !key.starts_with("GIT_"),
            "Invalid collector environment"
        );
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0)
        .spawn()?;
    let pid = child
        .id()
        .and_then(|id| Pid::from_raw(id as i32))
        .context("Missing collector PID")?;
    let stdout = child.stdout.take().context("Missing collector stdout")?;
    let stderr = child.stderr.take().context("Missing collector stderr")?;
    let mut out = Capture {
        stdout: Vec::new(),
        stderr: Stderr::default(),
        status: None,
    };
    let run = async {
        tokio::try_join!(
            capture(stdout, &mut out.stdout),
            out.stderr.capture(stderr, protected),
            wait_without_reaping(pid)
        )
    };
    let finished = tokio::time::timeout(deadline(&spec.working_mode), run).await;
    let _ = kill_process_group(pid, Signal::KILL);
    let status = child.wait().await?;
    if let Ok(result) = finished {
        result?;
        out.status = Some(status);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collector_deadlines_follow_the_working_mode() {
        assert_eq!(default_deadline_secs(&WorkingMode::L0), 15);
        assert_eq!(default_deadline_secs(&WorkingMode::L1), 15);
        assert_eq!(default_deadline_secs(&WorkingMode::L2), 60);
    }

    #[test]
    fn macos_collector_commands_separate_arguments_and_limit_network_access() {
        let repository = Path::new("/project");
        for mode in [WorkingMode::L0, WorkingMode::L1] {
            let spec = CollectorSpec {
                command: "metric".to_owned(),
                args: vec![],
                working_mode: mode,
                env_allowlist: vec![],
            };
            let command = macos_read_only(repository, &spec);
            let args = command
                .as_std()
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(args[..3], ["-D", "REPO=/project", "-p"]);
            assert_eq!(
                args[4..],
                ["--", "metric"],
                "Separate the sandbox options from the collector executable"
            );
            let network: Vec<_> = args[3]
                .lines()
                .filter(|line| line.contains("network"))
                .collect();
            let expected: &[&str] = match mode {
                WorkingMode::L1 => &["(allow network-outbound (remote ip))"],
                _ => &[],
            };
            assert_eq!(
                network, expected,
                "Restrict L1 to IP endpoints and keep L0 offline"
            );
        }
    }
}
