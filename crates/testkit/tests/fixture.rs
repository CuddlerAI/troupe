#![cfg(target_os = "linux")]

use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};
use troupe_testkit::{HcSession, fixture_prefix, fixture_root};

fn write_manifest(roots: &[&Path]) -> io::Result<tempfile::TempDir> {
    let manifest = tempfile::tempdir()?;
    for (idx, root) in roots.iter().enumerate() {
        std::fs::write(
            manifest.path().join(format!("fixture-{idx}")),
            root.as_os_str().as_encoded_bytes(),
        )?;
    }
    Ok(manifest)
}

fn run_leak_scan(manifest: &Path) -> io::Result<Output> {
    let scan = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/check-hc-leaks.py");
    Command::new("python3.11")
        .env_remove("TP_HC_FIXTURE_MANIFEST")
        .env("TP_HC_FIXTURE_MANIFEST", manifest)
        .current_dir("/")
        .arg(scan)
        .output()
}

fn wait_pid_exit(pid: i32, limit: Duration) -> bool {
    let proc = Path::new("/proc").join(pid.to_string());
    let deadline = Instant::now() + limit;
    while proc.exists() && Instant::now() < deadline {
        troupe_testkit::blocking_sleep(Duration::from_millis(20));
    }
    !proc.exists()
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct PidGuard(i32);

impl Drop for PidGuard {
    fn drop(&mut self) {
        let pid_str = self.0.to_string();
        let _ = Command::new("kill")
            .args(["-TERM", &pid_str])
            .stderr(Stdio::null())
            .status();
        if !wait_pid_exit(self.0, Duration::from_secs(2)) {
            let _ = Command::new("kill")
                .args(["-KILL", &pid_str])
                .stderr(Stdio::null())
                .status();
            let _ = wait_pid_exit(self.0, Duration::from_secs(2));
        }
    }
}

struct StandaloneCoreGuard {
    root: PathBuf,
    session: String,
    pid: i32,
}

impl Drop for StandaloneCoreGuard {
    fn drop(&mut self) {
        let pid_str = self.pid.to_string();
        let _ = Command::new("kill")
            .args(["-TERM", &pid_str])
            .stderr(Stdio::null())
            .status();
        if !wait_pid_exit(self.pid, Duration::from_secs(2)) {
            let _ = Command::new("kill")
                .args(["-KILL", &pid_str])
                .stderr(Stdio::null())
                .status();
            let _ = wait_pid_exit(self.pid, Duration::from_secs(2));
        }
        let _ = Command::new("python3.11")
            .env("HC_SESSION", &self.session)
            .env("PYTHONPATH", env!("CARGO_MANIFEST_DIR"))
            .args([
                "-c",
                "import pathlib, sys; from supervise import stop_shutdown_guard; stop_shutdown_guard(pathlib.Path(sys.argv[1]))",
            ])
            .arg(&self.root)
            .status();
    }
}

fn json(cmd: &mut Command) -> Value {
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn scan_matches_process_home_even_when_cwd_is_outside_fixture() -> io::Result<()> {
    use std::{fs, process::Stdio};

    let session = HcSession::start()?;
    let manifest = write_manifest(&[session.root()])?;
    let client = ChildGuard(
        session
            .hc()
            .arg("connect")
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?,
    );
    let client_pid = client.0.id();
    let started = Command::new("ps")
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .args(["-o", "lstart=", "-p", &client_pid.to_string()])
        .output()?;
    let timestamp = Command::new("date")
        .env("LC_ALL", "C")
        .args([
            "-u",
            "-d",
            String::from_utf8_lossy(&started.stdout).trim(),
            "+%FT%TZ",
        ])
        .output()?;
    assert!(timestamp.status.success());
    let started = String::from_utf8_lossy(&timestamp.stdout).trim().to_owned();
    fs::remove_file(session.root().join("core.pid"))?;
    let own = run_leak_scan(manifest.path())?;
    drop(client);
    assert_eq!(own.status.code(), Some(1));
    let report = String::from_utf8_lossy(&own.stdout);
    let stderr = String::from_utf8_lossy(&own.stderr);
    assert!(stderr.contains("crates/testkit/README.md"), "{stderr}");
    let line = report
        .lines()
        .find(|line| line.starts_with(&format!("PID={client_pid} ")) && line.contains(" cwd=/ "))
        .unwrap_or_else(|| panic!("missing leaked client in {report}"));
    eprintln!("{line}");
    for expected in [
        format!("HOME={}", session.root().display()),
        "creator=scan_matches_process_home_even_when_cwd_is_outside_fixture".to_owned(),
        format!("core.pid={}", session.pid()),
        format!("PPID={}", std::process::id()),
        r#"argv=["hc", "connect"]"#.to_owned(),
        format!("started_at={started}"),
    ] {
        assert!(line.contains(&expected), "missing {expected} in {line}");
    }
    session.close()
}

#[test]
fn custom_fixture_root_is_created_and_cleaned_by_the_supervisor() -> io::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path().join("fixtures");
    let manifest = parent.path().join("manifest");
    let output = Command::new(env!("CARGO_BIN_EXE_with-hc"))
        .env("TP_HC_FIXTURE_ROOT", &root)
        .env("TP_HC_FIXTURE_MANIFEST", &manifest)
        .args(["--", "sh", "-c", "printf %s \"$HOME\""])
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let home = PathBuf::from(String::from_utf8(output.stdout).unwrap());
    assert_eq!(home.parent(), Some(root.as_path()));
    assert!(root.read_dir()?.next().is_none());
    let record = std::fs::read_to_string(manifest.join(home.file_name().unwrap()))?;
    assert_eq!(record.lines().next(), home.to_str());
    Ok(())
}

#[test]
fn oversized_fixture_socket_path_is_rejected_before_launch() -> io::Result<()> {
    let parent = tempfile::tempdir()?;
    let manifest = parent.path().join("manifest");
    let output = Command::new(env!("CARGO_BIN_EXE_with-hc"))
        .env("TP_HC_FIXTURE_ROOT", parent.path().join("x".repeat(60)))
        .env("TP_HC_FIXTURE_MANIFEST", &manifest)
        .args(["--", "true"])
        .output()?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("TP_HC_FIXTURE_ROOT"));
    assert!(!manifest.exists());
    Ok(())
}

#[test]
fn fixture_children_use_the_fixture_for_temporary_files() -> io::Result<()> {
    let session = HcSession::start()?;
    let output = session
        .command("sh")
        .args([
            "-c",
            "test \"$TMPDIR\" = \"$HOME\"; case \"$(mktemp)\" in \"$HOME\"/*) ;; *) exit 1 ;; esac",
        ])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    session.close()
}

#[test]
fn scan_reports_a_fixture_directory_left_in_the_manifest() -> io::Result<()> {
    let leftover = tempfile::Builder::new()
        .prefix(fixture_prefix())
        .tempdir_in(fixture_root()?)?;
    let manifest = write_manifest(&[leftover.path()])?;
    let output = run_leak_scan(manifest.path())?;
    assert_eq!(output.status.code(), Some(1));
    let report = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("crates/testkit/README.md"), "{stderr}");
    assert!(
        report.contains(&format!(
            "fixture directory left: {}",
            leftover.path().display()
        )),
        "{report}"
    );
    Ok(())
}

#[test]
fn scan_reports_a_process_by_home_after_it_leaves_the_fixture_tree() -> io::Result<()> {
    let session = HcSession::start()?;
    let root = session.root().to_owned();
    let manifest = write_manifest(&[&root])?;
    let output = session
        .command("sh")
        .args(["-c", "cd /; setsid sleep 30 >/dev/null 2>&1 & echo $!"])
        .output()?;
    let pid: i32 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap();
    let guard = PidGuard(pid);
    session.close()?;
    let scan_output = run_leak_scan(manifest.path())?;
    drop(guard);
    let report = String::from_utf8_lossy(&scan_output.stdout);
    let stderr = String::from_utf8_lossy(&scan_output.stderr);
    assert_eq!(scan_output.status.code(), Some(1), "{report}\n{stderr}");
    assert!(stderr.contains("crates/testkit/README.md"), "{stderr}");
    assert!(report.contains(&format!("PID={pid} ")), "{report}");
    assert!(
        report.contains(&format!("HOME={} ", root.display())),
        "{report}"
    );
    assert!(report.contains(" cwd=/ "), "{report}");
    assert!(report.contains("argv=[\"sleep\", \"30\"]"), "{report}");
    Ok(())
}

#[test]
fn two_manifests_do_not_report_each_others_active_fixtures() -> io::Result<()> {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
    };

    let manifest_a = tempfile::tempdir()?;
    let manifest_b = tempfile::tempdir()?;
    let thread = std::thread::current();
    let creator = thread.name().unwrap();

    let run_a = Command::new(env!("CARGO_BIN_EXE_with-hc"))
        .env("TP_HC_FIXTURE_MANIFEST", manifest_a.path())
        .env("TP_HC_FIXTURE_CREATOR", creator)
        .args(["--", "true"])
        .output()?;
    assert!(
        run_a.status.success(),
        "{}",
        String::from_utf8_lossy(&run_a.stderr)
    );
    assert!(
        std::fs::read_dir(manifest_a.path())?.next().is_some(),
        "manifest A did not record fixture root"
    );

    let mut child_b = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_with-hc"))
            .env("TP_HC_FIXTURE_MANIFEST", manifest_b.path())
            .env("TP_HC_FIXTURE_CREATOR", creator)
            .args([
                "--",
                "sh",
                "-c",
                "printf '%s %s\\n' \"$HOME\" \"$TP_HC_CORE_PID\"; read _ || true",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let mut line = String::new();
    let mut reader = BufReader::new(child_b.0.stdout.take().unwrap());
    reader.read_line(&mut line)?;
    let (root_b, core_pid_b) = line.trim().split_once(' ').unwrap();

    let scan_a = run_leak_scan(manifest_a.path())?;
    let report_a = String::from_utf8_lossy(&scan_a.stdout);
    let stderr_a = String::from_utf8_lossy(&scan_a.stderr);
    assert!(scan_a.status.success(), "{report_a}\n{stderr_a}");
    assert!(report_a.contains("fixture process leaks: 0"), "{report_a}");
    assert!(!report_a.contains(root_b), "{report_a}");
    assert!(
        !report_a.contains(&format!("PID={core_pid_b} ")),
        "{report_a}"
    );

    let scan_b = run_leak_scan(manifest_b.path())?;
    let report_b = String::from_utf8_lossy(&scan_b.stdout);
    assert_eq!(scan_b.status.code(), Some(1), "{report_b}");
    assert!(
        report_b.contains(&format!(
            "fixture directory left: {root_b} creator={creator}@"
        )),
        "{report_b}"
    );
    assert!(
        report_b.contains(&format!("PID={core_pid_b} ")),
        "{report_b}"
    );

    drop(child_b.0.stdin.take());
    let status_b = child_b.0.wait()?;
    assert!(status_b.success(), "with-hc B exited {status_b}");
    std::mem::forget(child_b);

    let scan_b_after = run_leak_scan(manifest_b.path())?;
    assert!(
        scan_b_after.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&scan_b_after.stdout),
        String::from_utf8_lossy(&scan_b_after.stderr)
    );
    Ok(())
}

#[test]
fn scan_catches_the_isolated_core_and_a_troupe_named_process() -> io::Result<()> {
    let session = HcSession::start()?;
    let manifest = write_manifest(&[session.root()])?;
    let outside = ChildGuard(
        session
            .command("sleep")
            .current_dir("/")
            .env("HC_SESSION", "troupe")
            .arg("30")
            .spawn()?,
    );
    let output = run_leak_scan(manifest.path())?;
    let report = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{report}\n{stderr}");
    assert!(stderr.contains("crates/testkit/README.md"), "{stderr}");
    assert!(
        report.contains(&format!(
            "fixture directory left: {}",
            session.root().display()
        )),
        "{report}"
    );
    let line = |pid| {
        report
            .lines()
            .find(|line| line.starts_with(&format!("PID={pid} ")))
            .unwrap_or_else(|| panic!("missing PID {pid} in {report}"))
    };
    let core = line(session.pid());
    assert!(
        core.contains(&format!("HC_SESSION={} ", session.name())),
        "{core}"
    );
    assert!(core.contains(r#"argv=["hc", "serve"]"#), "{core}");
    let leak = line(outside.0.id());
    assert!(leak.contains(" cwd=/ HC_SESSION=troupe "), "{leak}");
    drop(outside);
    session.close()?;

    let clean = run_leak_scan(manifest.path())?;
    assert!(
        clean.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&clean.stdout),
        String::from_utf8_lossy(&clean.stderr)
    );
    Ok(())
}

#[test]
fn scan_catches_core_left_by_unclosed_fixture() -> io::Result<()> {
    use std::{
        fs,
        os::unix::{fs::PermissionsExt, net::UnixStream},
        process::Stdio,
    };

    let root = tempfile::Builder::new()
        .prefix(fixture_prefix())
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(fixture_root()?)?;
    fs::create_dir(root.path().join("run"))?;
    fs::create_dir(root.path().join("state"))?;
    let socket = root.path().join("core.sock");
    let manifest = write_manifest(&[root.path()])?;
    let session_name = "tp-unclosed";

    let failed_test = Command::new("sh")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root.path())
        .env("TMPDIR", root.path())
        .env("XDG_STATE_HOME", root.path().join("state"))
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("XDG_RUNTIME_DIR", root.path().join("run"))
        .env("HC_SESSION", session_name)
        .env("HC_SOCKET", &socket)
        .env(
            "TP_HC_FIXTURE_CREATOR",
            "scan_catches_core_left_by_unclosed_fixture",
        )
        .current_dir("/")
        .args([
            "-c",
            "hc serve >/dev/null 2>&1 </dev/null & echo $!; exit 1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()?;
    assert_eq!(failed_test.status.code(), Some(1));
    let pid: i32 = String::from_utf8_lossy(&failed_test.stdout)
        .trim()
        .parse()
        .unwrap();
    let guard = StandaloneCoreGuard {
        root: root.path().to_owned(),
        session: session_name.to_owned(),
        pid,
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    while UnixStream::connect(&socket).is_err() {
        assert!(Instant::now() < deadline, "unclosed core did not listen");
        troupe_testkit::blocking_sleep(Duration::from_millis(20));
    }

    let output = run_leak_scan(manifest.path())?;
    drop(guard);
    let root_display = root.path().display().to_string();
    drop(root);

    let report = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{report}\n{stderr}");
    assert!(stderr.contains("crates/testkit/README.md"), "{stderr}");
    assert!(
        report.contains(&format!("fixture directory left: {root_display}")),
        "{report}"
    );
    let line = report
        .lines()
        .find(|line| line.starts_with(&format!("PID={pid} ")))
        .unwrap_or_else(|| panic!("missing unclosed core in {report}"));
    assert!(line.contains("HC_SESSION=tp-unclosed "), "{line}");
    assert!(line.contains(r#"argv=["hc", "serve"]"#), "{line}");

    let clean = run_leak_scan(manifest.path())?;
    assert!(
        clean.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&clean.stdout),
        String::from_utf8_lossy(&clean.stderr)
    );
    Ok(())
}

#[test]
fn scan_identifies_the_supervised_core_after_its_fixture_directory_is_deleted() -> io::Result<()> {
    use std::fs;

    let session = HcSession::start()?;
    let root = session.root();
    let manifest = write_manifest(&[root])?;
    let recorded = fs::read_to_string(root.join("core.pid"))?;
    fs::remove_file(root.join("core.pid"))?;
    let staging = HcSession::start()?;
    let replacement = tempfile::Builder::new()
        .permissions(fs::metadata(root)?.permissions())
        .tempdir_in(staging.root())?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        fs::rename(entry.path(), replacement.path().join(entry.file_name()))?;
    }
    fs::rename(replacement.path(), root)?;
    let output = run_leak_scan(manifest.path())?;
    assert_eq!(output.status.code(), Some(1));
    let report = String::from_utf8_lossy(&output.stdout);
    let prefix = format!(
        "PID={recorded} HOME={} cwd={} (deleted) ",
        root.display(),
        root.display()
    );
    let line = report
        .lines()
        .find(|line| line.starts_with(&prefix))
        .unwrap_or_else(|| panic!("missing {prefix} in {report}"));
    eprintln!("{line}");
    assert!(
        line.contains(
            "creator=scan_identifies_the_supervised_core_after_its_fixture_directory_is_deleted"
        ),
        "{line}"
    );
    assert!(line.contains(&format!("core.pid={recorded} ")), "{line}");
    assert!(line.contains(r#"argv=["hc", "serve"]"#), "{line}");
    session.close()
}

#[test]
fn session_owns_its_core_socket_state_and_lifetime() -> io::Result<()> {
    let session = HcSession::start()?;
    let root = session.root().to_owned();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&root)?.permissions().mode() & 0o777,
        0o700
    );
    let pid = session.pid();
    let status = json(session.hc().args(["server", "status"]));
    assert_eq!(status["pid"], pid);
    assert!(session.name().starts_with("tp"));
    assert_ne!(session.name(), "troupe");
    let control_session = session
        .command("printenv")
        .arg("TROUPE_HC_SESSION")
        .output()?;
    assert_eq!(
        String::from_utf8_lossy(&control_session.stdout).trim(),
        session.name()
    );
    assert!(session.socket().exists());
    assert!(root.join("state/herdr-core").join(session.name()).is_dir());
    session.close()?;
    assert!(!root.exists());
    assert!(!Path::new("/proc").join(pid.to_string()).exists());
    Ok(())
}

#[test]
fn panic_stops_the_fixture_core_before_unwinding_finishes() -> io::Result<()> {
    let session = HcSession::start()?;
    let root = session.root().to_owned();
    let pid = session.pid();
    let result = std::panic::catch_unwind(move || {
        let _session = session;
        panic!("test assertion failed");
    });
    assert!(result.is_err());
    assert!(!Path::new("/proc").join(pid.to_string()).exists());
    assert!(!root.exists());
    Ok(())
}

#[test]
fn cleanup_removes_an_unreadable_nested_directory() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let session = HcSession::start()?;
    let root = session.root().to_owned();
    let locked = root.join("locked/nested");
    std::fs::create_dir_all(&locked)?;
    std::fs::write(locked.join("file"), "fixture")?;
    std::fs::set_permissions(root.join("locked"), std::fs::Permissions::from_mode(0o0))?;
    session.close()?;
    assert!(!root.exists());
    Ok(())
}

#[test]
fn killed_fixture_owner_leaves_no_core_or_state() -> io::Result<()> {
    use std::{
        os::unix::process::{CommandExt, ExitStatusExt},
        time::{Duration, Instant},
    };
    let out = Command::new(env!("CARGO_BIN_EXE_with-hc"))
        .process_group(0)
        .env(
            "TP_HC_FIXTURE_CREATOR",
            "killed_fixture_owner_leaves_no_core_or_state",
        )
        .args([
            "sh",
            "-c",
            r#"set -e
mkdir "$HOME/pack"
touch "$HOME/pack/skill.md"
chmod 555 "$HOME/pack"
echo "$HOME $TP_HC_CORE_PID"
test "${TP_HC_FIXTURE_CREATOR%%@*}" = killed_fixture_owner_leaves_no_core_or_state
kill -KILL "-$PPID""#,
        ])
        .output()?;
    assert_eq!(out.status.signal(), Some(9));
    let info = std::str::from_utf8(&out.stdout).unwrap();
    let (root, pid) = info.trim().split_once(' ').unwrap();
    let proc = Path::new("/proc").join(pid);
    let until = Instant::now() + Duration::from_secs(8);
    while proc.exists() || Path::new(root).exists() {
        assert!(Instant::now() < until, "fixture survived owner: {info}");
        troupe_testkit::blocking_sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn start_cli(session: &HcSession, cli: &str, script: Value, flags: &[&str]) -> String {
    std::fs::write(
        session.root().join(format!("{cli}.json")),
        script.to_string(),
    )
    .unwrap();
    let double = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fakes")
        .join(cli);
    assert!(double.is_file(), "missing {cli} double");
    let result = json(session.hc().args(["run", "--bg"]).arg(double).args(flags));
    result["address"].as_str().unwrap().to_owned()
}

fn wait_for(session: &HcSession, address: &str, key: &str, expected: &str) -> Value {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let t = json(session.hc().args(["get", address]));
        if t.pointer(key).and_then(Value::as_str) == Some(expected) {
            return t;
        }
        if std::time::Instant::now() >= until {
            eprintln!(
                "{}",
                String::from_utf8_lossy(
                    &session
                        .hc()
                        .args(["read", address])
                        .output()
                        .unwrap()
                        .stdout
                )
            );
        }
        assert!(
            std::time::Instant::now() < until,
            "waiting for {key} = {expected}: {t}"
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn hc_reads_root_and_child_status_then_the_scripted_exit_code() -> io::Result<()> {
    let session = HcSession::start()?;
    let addr = start_cli(
        &session,
        "claude",
        serde_json::json!({
            "steps": [{"state":"working"}, {"wait_input":true},
                {"state":"blocked","kind":"permission","id":"worker","msg":"Approve?"},
                {"state":"blocked","kind":"question"}, {"wait_input":true},
                {"state":"clear","id":"worker"},{"state":"done"}, {"wait_input":true}],
            "exit_code":17
        }),
        &[],
    );
    wait_for(&session, &addr, "/status/state", "working");
    json(session.hc().args(["keys", &addr, "enter"]));
    let blocked = wait_for(&session, &addr, "/status/state", "blocked");
    assert_eq!(blocked["status"]["kind"], "question");
    assert_eq!(blocked["records"]["worker"]["state"], "blocked");
    assert_eq!(blocked["records"]["worker"]["msg"], "Approve?");
    json(session.hc().args(["keys", &addr, "enter"]));
    let done = wait_for(&session, &addr, "/status/state", "done");
    assert!(done["records"].get("worker").is_none());
    json(session.hc().args(["keys", &addr, "enter"]));
    let exited = wait_for(&session, &addr, "/state", "finished");
    assert_eq!(exited["exit_code"], 17);
    session.close()
}

#[test]
fn remote_connection_reports_the_remote_fixtures_creator_and_core_pid() -> io::Result<()> {
    use std::{fs, os::unix::fs::PermissionsExt};

    let local = HcSession::start()?;
    let remote = HcSession::start_for("remote fixture")?;
    let cwd = remote.root().join("route-cwd");
    fs::create_dir(&cwd)?;
    let bin = remote.root().join("bin");
    fs::create_dir(&bin)?;
    let shell = bin.join("sh");
    fs::write(
        &shell,
        "#!/bin/sh\ncd \"$HOME/route-cwd\" || exit 1\nexec /bin/sh \"$@\"\n",
    )?;
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o700))?;

    let route = local.add_remote("fixture-remote", &remote)?;
    let ready = local
        .hc()
        .args(["exec", "--on", "fixture-remote", "true"])
        .output()?;
    assert!(
        ready.status.success(),
        "{}",
        String::from_utf8_lossy(&ready.stderr)
    );
    fs::remove_dir(&cwd)?;
    let manifest = write_manifest(&[remote.root()])?;
    let scan = run_leak_scan(manifest.path())?;
    assert_eq!(scan.status.code(), Some(1));
    let report = String::from_utf8_lossy(&scan.stdout);
    let location = format!(
        "HOME={} cwd={} (deleted) HC_SESSION={} ",
        remote.root().display(),
        cwd.display(),
        remote.name()
    );
    let line = report
        .lines()
        .find(|line| line.contains(&location) && line.contains("\"connect\""))
        .unwrap_or_else(|| panic!("missing remote connection in {report}"));
    assert!(line.contains("creator=remote fixture@"), "{line}");
    assert!(
        line.contains(&format!("core.pid={} ", remote.pid())),
        "{line}"
    );
    eprintln!("{line}");
    drop(route);
    local.close()?;
    remote.close()
}

#[test]
fn second_session_is_a_remote_machine() -> io::Result<()> {
    let remote = HcSession::start()?;
    let local = HcSession::start()?;
    assert_ne!(local.name(), remote.name());
    let route = local.add_remote("fixture-remote", &remote)?;
    let output = local
        .hc()
        .args(["exec", "--on", "fixture-remote", "printenv", "HC_SESSION"])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let observed = String::from_utf8_lossy(&output.stdout);
    assert_eq!(observed.trim(), remote.name());
    eprintln!(
        "local={} remote={} hc exec --on fixture-remote returned {}",
        local.name(),
        remote.name(),
        observed.trim()
    );
    drop(route);
    local.close()?;
    remote.close()
}

fn run_capture(cli: &str, event: &str, script_steps: Value) -> io::Result<(HcSession, Value)> {
    let session = HcSession::start()?;
    let script = serde_json::json!({

        "steps": script_steps
    });
    let command = serde_json::json!({"type":"command","command":"cat >> hook.jsonl"});
    let groups = serde_json::json!([{"hooks":[command]}]);
    let settings = session.root().join("settings.json");
    let codex_option =
        format!(r#"hooks.{event}=[{{hooks=[{{type="command",command="cat >> hook.jsonl"}}]}}]"#);
    let flags = match cli {
        "claude" => {
            std::fs::write(
                &settings,
                serde_json::json!({"hooks":{event:groups}}).to_string(),
            )?;
            vec!["--settings", settings.to_str().unwrap()]
        }
        "codex" => vec!["-c", &codex_option],
        _ => {
            std::fs::create_dir(session.root().join(".agents"))?;
            let hooks = if event == "PreToolUse" {
                groups
            } else {
                serde_json::json!([command])
            };
            std::fs::write(
                session.root().join(".agents/hooks.json"),
                serde_json::json!({"troupe":{event:hooks}}).to_string(),
            )?;
            vec![]
        }
    };
    let addr = start_cli(&session, cli, script, &flags);
    let exit = wait_for(&session, &addr, "/state", "finished");
    assert_eq!(
        exit["exit_code"],
        0,
        "{}",
        String::from_utf8_lossy(&session.hc().args(["read", &addr]).output()?.stdout)
    );
    let hooks = std::fs::read_to_string(session.root().join("hook.jsonl"))?;
    assert_eq!(hooks.lines().count(), 1);
    Ok((session, serde_json::from_str(&hooks)?))
}

#[test]
fn each_cli_passes_recorded_data_to_its_hook_once() -> io::Result<()> {
    for (cli, event, event_key, tool_pointer, expected_tool) in [
        (
            "claude",
            "PermissionRequest",
            "hook_event_name",
            "/tool_name",
            "Bash",
        ),
        (
            "codex",
            "PermissionRequest",
            "hook_event_name",
            "/tool_name",
            "Bash",
        ),
        (
            "agy",
            "PreToolUse",
            "hookEventName",
            "/toolCall/name",
            "run_command",
        ),
    ] {
        let (session, data) = run_capture(cli, event, serde_json::json!([{"hook":event}]))?;
        assert_eq!(data[event_key], event);
        assert_eq!(data.pointer(tool_pointer).unwrap(), expected_tool);
        assert_eq!(data["cwd"], session.root().to_str().unwrap());
        session.close()?;
    }
    Ok(())
}

#[test]
fn hook_points_to_vendor_transcript_with_both_messages() -> io::Result<()> {
    for cli in ["claude", "codex", "agy"] {
        let (session, data) = run_capture(
            cli,
            "SessionStart",
            serde_json::json!([
                {"hook":"SessionStart"}, {"user":"hello fixture"}, {"assistant":"fixture reply"}
            ]),
        )?;
        let path_key = if cli == "agy" {
            "transcriptPath"
        } else {
            "transcript_path"
        };
        let path = Path::new(data[path_key].as_str().unwrap());
        assert!(path.starts_with(session.root()));
        let text = std::fs::read_to_string(path)?;
        let rows: Vec<Value> = text
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        assert_eq!(rows.len(), 2);
        match cli {
            "claude" => {
                assert_eq!(rows[0]["sessionId"], data["session_id"]);
                assert_eq!(rows[0]["type"], "user");
                assert_eq!(rows[0]["message"]["content"], "hello fixture");
                assert_eq!(rows[1]["message"]["content"][0]["text"], "fixture reply");
            }
            "codex" => {
                assert_eq!(rows[0]["type"], "response_item");
                assert_eq!(rows[0]["payload"]["content"][0]["type"], "input_text");
                assert_eq!(rows[0]["payload"]["content"][0]["text"], "hello fixture");
                assert_eq!(rows[1]["payload"]["content"][0]["type"], "output_text");
                assert_eq!(rows[1]["payload"]["content"][0]["text"], "fixture reply");
            }
            _ => {
                assert_eq!(rows[0]["type"], "USER_INPUT");
                let content = rows[0]["content"].as_str().unwrap();
                assert!(
                    content.starts_with(
                        "<USER_REQUEST>\nhello fixture\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: "
                    ) && content.ends_with(".\n</ADDITIONAL_METADATA>"),
                    "{content}"
                );
                assert_eq!(rows[1]["step_index"], 1);
                assert_eq!(rows[1]["type"], "PLANNER_RESPONSE");
                assert_eq!(rows[1]["content"], "fixture reply");
            }
        }
        session.close()?;
    }
    Ok(())
}

#[test]
fn dropping_session_stops_a_live_terminal_and_its_holder() -> io::Result<()> {
    check_terminal_cleanup(None)
}

#[test]
fn cleanup_reaps_live_terminal_after_core_crash() -> io::Result<()> {
    check_terminal_cleanup(Some("core"))
}

#[test]
fn cleanup_reaps_unresponsive_holder_with_live_terminal() -> io::Result<()> {
    check_terminal_cleanup(Some("holder"))
}

fn check_terminal_cleanup(fault: Option<&str>) -> io::Result<()> {
    let session = HcSession::start()?;
    let root = session.root().to_owned();
    let addr = start_cli(
        &session,
        "codex",
        serde_json::json!({"steps":[{"state":"working"},{"wait_input":true}]}),
        &[],
    );
    let terminal = wait_for(&session, &addr, "/status/state", "working");
    let status = json(session.hc().args(["server", "status"]));
    let holder = status["holders"][0]["pid"].as_u64().unwrap();
    let terminal_pid = terminal["pid"].as_u64().unwrap();
    let pids = [session.pid() as u64, terminal_pid, holder];
    let start = std::time::Instant::now();
    if let Some(target) = fault {
        let (signal, pid) = if target == "holder" {
            ("-STOP", holder)
        } else {
            ("-KILL", pids[0])
        };
        assert!(
            Command::new("kill")
                .args([signal, &pid.to_string()])
                .status()?
                .success()
        );
        session.close()?;
    } else {
        drop(session);
    }
    assert!(start.elapsed() < std::time::Duration::from_secs(12));
    for pid in pids {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let proc = Path::new("/proc").join(pid.to_string());
        while proc.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "PID {pid} survived teardown"
            );
            troupe_testkit::blocking_sleep(std::time::Duration::from_millis(20));
        }
    }
    assert!(!root.exists());
    Ok(())
}

#[test]
fn core_and_terminals_receive_only_fixture_session_settings() -> io::Result<()> {
    let session = HcSession::start()?;
    let core = std::fs::read(format!("/proc/{}/environ", session.pid()))?;
    let env: Vec<_> = core.split(|b| *b == 0).filter(|s| !s.is_empty()).collect();
    for entry in env {
        let (name, value) = std::str::from_utf8(entry).unwrap().split_once('=').unwrap();
        assert!(
            !["CLAUDE", "HERDR", "CODEX", "AGY"]
                .iter()
                .any(|p| name.starts_with(p)),
            "{name}"
        );
        if name.starts_with("HC_") {
            match name {
                "HC_SESSION" => assert_eq!(value, session.name()),
                "HC_SOCKET" => assert_eq!(Path::new(value), session.socket()),
                _ => panic!("unexpected {name}"),
            }
        }
    }
    let terminal = json(session.hc().args([
        "run",
        "--bg",
        "sh",
        "-c",
        "command -v claude; command -v codex; command -v agy",
    ]));
    let address = terminal["address"].as_str().unwrap();
    wait_for(&session, address, "/state", "finished");
    let screen = session.hc().args(["read", address]).output()?;
    let screen = String::from_utf8_lossy(&screen.stdout);
    for cli in ["claude", "codex", "agy"] {
        let expected = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fakes")
            .join(cli);
        assert!(
            screen
                .lines()
                .any(|line| line.trim() == expected.to_str().unwrap()),
            "{cli}: {screen}"
        );
    }
    let out = session.hc().args(["exec", "printenv", "HOME"]).output()?;
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        session.root().to_str().unwrap()
    );
    session.close()
}

#[test]
fn agy_reads_global_hook_and_can_force_osc_without_a_probe_reply() -> io::Result<()> {
    let session = HcSession::start()?;
    let root = session.root();
    std::fs::create_dir_all(root.join(".gemini/config"))?;
    std::fs::create_dir(root.join(".agents"))?;
    std::fs::write(root.join(".agents/hooks.json"), r#"{"project":{}}"#)?;
    std::fs::write(
        root.join(".gemini/config/hooks.json"),
        r#"{"troupe":{"SessionStart":[{"type":"command","command":"cat > global.json"}]}}"#,
    )?;
    std::fs::write(
        root.join("agy.json"),
        r#"{"steps":[{"hook":"SessionStart"},{"state":"done"}]}"#,
    )?;
    let output = session
        .command("agy")
        .env("AGY_CLI_OSC7501", "on")
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data: Value = serde_json::from_slice(&std::fs::read(root.join("global.json"))?)?;
    assert_eq!(data["hookEventName"], "SessionStart");
    assert_eq!(output.stdout, b"\x1b]7501;state=done:app=antigravity\x1b\\");
    session.close()
}

#[test]
fn close_reclaims_a_paused_fixture_core_within_deadline() -> io::Result<()> {
    let session = HcSession::start()?;
    let root = session.root().to_owned();
    let pid = session.pid();
    let started = std::time::Instant::now();
    assert!(
        Command::new("kill")
            .args(["-STOP", &pid.to_string()])
            .status()?
            .success()
    );
    session.close()?;
    assert!(started.elapsed() < std::time::Duration::from_secs(12));
    assert!(!Path::new("/proc").join(pid.to_string()).exists());
    assert!(!root.exists());
    Ok(())
}

#[test]
fn status_after_core_exit_cannot_start_an_unsupervised_core() -> io::Result<()> {
    let session = HcSession::start()?;
    let pid = session.pid();
    let root = session.root().to_owned();
    assert!(
        Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status()?
            .success()
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::os::unix::net::UnixStream::connect(session.socket()).is_ok() {
        assert!(std::time::Instant::now() < deadline);
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(10));
    }
    let status = session.hc().args(["--json", "server", "status"]).output()?;
    assert!(!status.status.success());
    assert!(std::os::unix::net::UnixStream::connect(session.socket()).is_err());
    session.close()?;
    assert!(!Path::new("/proc").join(pid.to_string()).exists());
    assert!(!root.exists());
    Ok(())
}

fn read_once_not_empty(path: &Path) -> io::Result<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !std::fs::metadata(path).is_ok_and(|meta| meta.len() > 0) {
        assert!(
            std::time::Instant::now() < deadline,
            "no capture at {path:?}"
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(1));
    }
    std::fs::read_to_string(path)
}

#[test]
fn capture_files_are_complete_as_soon_as_they_are_not_empty() -> io::Result<()> {
    use std::{io::Write, process::Stdio};

    let session = HcSession::start()?;
    let double = Path::new(env!("CARGO_MANIFEST_DIR")).join("fakes/agy");
    std::fs::create_dir(session.root().join(".agents"))?;
    let instructions = "x".repeat(16 << 20);
    std::fs::write(session.root().join(".agents/AGENTS.md"), &instructions)?;
    for round in 0..3 {
        let [launch, input, hex_input, hex] =
            ["launch", "input", "hex-input", "hex"].map(|name| format!("{name}-{round}"));
        std::fs::write(
            session.root().join("agy.json"),
            serde_json::json!({"steps":[{"capture_launch":launch},{"capture_input":input},
                {"capture_input":hex_input,"capture_hex":hex}]})
            .to_string(),
        )?;
        let mut agy = session
            .command(&double)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        let mut stdin = agy.stdin.take().unwrap();
        let launched = read_once_not_empty(&session.root().join(&launch))?;
        let line = format!("{instructions}\n{instructions}\n");
        let feeder = std::thread::spawn(move || stdin.write_all(line.as_bytes()));
        let captured = read_once_not_empty(&session.root().join(&input))?;
        let hexed = read_once_not_empty(&session.root().join(&hex))?;
        let fed = feeder.join().unwrap();
        let exit = agy.wait()?;
        let data: Value = serde_json::from_str(&launched)
            .unwrap_or_else(|e| panic!("launch capture read at {} bytes: {e}", launched.len()));
        assert_eq!(
            data["instructions"].as_str().map(str::len),
            Some(instructions.len())
        );
        assert_eq!(hexed.len(), 2 * (instructions.len() + 1));
        assert_eq!(captured.len(), instructions.len() + 1);
        fed?;
        assert!(exit.success());
    }
    session.close()
}

#[test]
fn capture_input_snapshots_the_file_named_in_the_input_before_writing_the_capture() -> io::Result<()>
{
    use std::{io::Write, process::Stdio};

    let session = HcSession::start()?;
    let double = Path::new(env!("CARGO_MANIFEST_DIR")).join("fakes/agy");
    let named = session.root().join("handoff-rd-1.md");
    std::fs::write(&named, "# Handoff: rd\n")?;
    std::fs::write(
        session.root().join("agy.json"),
        serde_json::json!({"steps":[
            {"capture_input":"first","snapshot":{"marker":"/handoff-","to":"first-snapshot"}},
            {"capture_input":"second","snapshot":{"marker":"/handoff-","to":"second-snapshot"}},
            {"capture_input":"quoted","snapshot":{"marker":"/handoff-","to":"quoted-snapshot"}},
            {"capture_input":"third","snapshot":{"marker":"/handoff-","to":"third-snapshot"}}]})
        .to_string(),
    )?;
    let mut agy = session
        .command(&double)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let mut stdin = agy.stdin.take().unwrap();
    writeln!(
        stdin,
        "Read the Handoff file {}. Read the task file /x/task.md first",
        named.display()
    )?;
    read_once_not_empty(&session.root().join("first"))?;
    assert_eq!(
        std::fs::read_to_string(session.root().join("first-snapshot"))?,
        "# Handoff: rd\n"
    );
    writeln!(
        stdin,
        "Read the Handoff file {}, then continue",
        named.display()
    )?;
    read_once_not_empty(&session.root().join("second"))?;
    assert_eq!(
        std::fs::read_to_string(session.root().join("second-snapshot"))?,
        "# Handoff: rd\n"
    );
    writeln!(stdin, "Read the Handoff file [(\"{}\")].", named.display())?;
    read_once_not_empty(&session.root().join("quoted"))?;
    assert_eq!(
        std::fs::read_to_string(session.root().join("quoted-snapshot"))?,
        "# Handoff: rd\n"
    );
    std::fs::remove_file(&named)?;
    writeln!(stdin, "Read the Handoff file {}.", named.display())?;
    read_once_not_empty(&session.root().join("third"))?;
    assert_eq!(
        std::fs::read_to_string(session.root().join("third-snapshot"))?,
        ""
    );
    drop(stdin);
    assert!(agy.wait()?.success());
    session.close()
}

#[test]
fn a_hook_past_its_timeout_is_skipped_and_the_script_goes_on() -> io::Result<()> {
    let session = HcSession::start()?;
    let settings = session.root().join("settings.json");
    std::fs::write(
        &settings,
        serde_json::json!({"hooks":{"SessionStart":[{"hooks":[
            {"type":"command","command":"sleep 5","timeout":1}
        ]}]}})
        .to_string(),
    )?;
    let addr = start_cli(
        &session,
        "claude",
        serde_json::json!({"steps":[
            {"hook":"SessionStart"},
            {"run":["sh","-c","touch \"$HOME/after-hook\""]}
        ]}),
        &["--settings", settings.to_str().unwrap()],
    );
    let exit = wait_for(&session, &addr, "/state", "finished");
    assert_eq!(
        exit["exit_code"],
        0,
        "{}",
        String::from_utf8_lossy(&session.hc().args(["read", &addr]).output()?.stdout)
    );
    assert!(session.root().join("after-hook").exists());
    session.close()?;
    Ok(())
}
