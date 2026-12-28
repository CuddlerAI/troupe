#![cfg(target_os = "linux")]
#[path = "machine/autostart.rs"]
mod autostart;
mod support;
use serde_json::{Value, json};
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};
use support::{Client, Process, start_command};
use tempfile::TempDir;
use troupe_testkit::HcSession;

const TRP: &str = env!("CARGO_BIN_EXE_trp");

fn core_id(core: &HcSession) -> String {
    let status: Value = serde_json::from_slice(
        &core
            .hc()
            .args(["server", "status"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    format!("machine:{}", status["core"]["id"].as_str().unwrap())
}

fn info_until(client: &mut Client, ready: impl Fn(&Value) -> bool) -> Value {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let info = client.rpc("control.info", json!({}))["result"].clone();
        if ready(&info) {
            return info;
        }
        assert!(Instant::now() < until, "timed out: {info}");
        troupe_testkit::blocking_sleep(Duration::from_millis(100));
    }
}

fn start_control(data: &std::path::Path, command: &mut Command) -> (Process, Client) {
    let server = start_command(data, command);
    let mut client = Client::connect(data);
    client.handshake("viewer", None);
    (server, client)
}

fn control_on(core: &HcSession) -> (Process, Client) {
    let data = core.root().join("data");
    let mut command = core.command(TRP);
    command
        .arg("control")
        .env("TROUPE_DATA_DIR", &data)
        .env("TROUPE_CONFIG_DIR", data.join("config"));
    start_control(&data, &mut command)
}

fn control_through(core: &HcSession, socket: &std::path::Path) -> (Process, Client) {
    let data = core.root().join("data");
    let mut command = core.command(TRP);
    command
        .arg("control")
        .env("TROUPE_DATA_DIR", &data)
        .env("TROUPE_CONFIG_DIR", data.join("config"))
        .env("HC_SOCKET", socket);
    start_control(&data, &mut command)
}

#[test]
fn troupe_hc_session_alone_routes_peer_and_machine_cli_to_the_selected_core() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let core = HcSession::start().unwrap();
    let runtime = core.root().join("run/herdr-core");
    fs::create_dir_all(&runtime).unwrap();
    let socket = runtime.join(format!("{}.sock", core.name()));
    symlink(core.socket(), &socket).unwrap();
    let data = core.root().join("data");
    let mut command = core.command(TRP);
    command
        .arg("control")
        .env("TROUPE_DATA_DIR", &data)
        .env_remove("HC_SESSION")
        .env("HC_SOCKET", core.root().join("stale.sock"));
    let (_server, mut client) = start_control(&data, &mut command);
    let id = core_id(&core);
    info_until(&mut client, |info| info["controlMachineId"] == id);

    let bin = core.root().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let hc = bin.join("herdr-core");
    fs::write(
        &hc,
        "#!/bin/sh\nprintf '%s\\n' \"$HC_SESSION\" \"$HC_SOCKET\" \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&hc, fs::Permissions::from_mode(0o700)).unwrap();
    let config = core.root().join("config/herdr-core");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        format!(
            "socket = '{}'\n",
            core.root().join("stale-config.sock").display()
        ),
    )
    .unwrap();
    let output = core
        .command(TRP)
        .env_remove("TROUPE_HC_SESSION")
        .env_remove("HC_SOCKET")
        .args(["machine", "add", "fixture"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().lines().nth(1),
        socket.to_str()
    );
    for inherited in [None, Some("tp-unrelated")] {
        let mut command = core.command(TRP);
        command
            .env("HC_SOCKET", core.root().join("stale.sock"))
            .env_remove("HC_SESSION");
        if let Some(other) = inherited {
            command.env("HC_SESSION", other);
        }
        let out = command
            .args(["machine", "add", "fixture"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(
            stdout.lines().collect::<Vec<_>>(),
            [
                core.name(),
                socket.to_str().unwrap(),
                "machine",
                "add",
                "--session",
                core.name(),
                "--",
                "fixture"
            ]
        );
    }
}

#[test]
fn control_info_names_the_control_plane_core() {
    let core = HcSession::start().unwrap();
    let (_server, mut client) = control_on(&core);
    let id = core_id(&core);
    let info = info_until(&mut client, |info| info.get("controlMachineId").is_some());
    assert_eq!(info["controlMachineId"], id, "{info}");
    assert_eq!(info["contractVersion"], troupe_contract::openrpc::version());
}

#[test]
fn the_control_plane_core_is_still_named_after_it_is_registered_as_a_machine() {
    let core = HcSession::start().unwrap();
    let id = core_id(&core);
    let data = core.root().join("data");
    fs::create_dir_all(&data).unwrap();
    let db = rusqlite::Connection::open(data.join("state.sqlite3")).unwrap();
    db.execute_batch(
        "PRAGMA user_version=1;
      CREATE TABLE desktops(client TEXT PRIMARY KEY,machine TEXT NOT NULL);
      CREATE TABLE events(sequence INTEGER PRIMARY KEY AUTOINCREMENT,event TEXT NOT NULL,created INTEGER NOT NULL);",
    )
    .unwrap();
    let desk = json!({"id":"machine:desk","address":{"kind":"desktop","clientId":"desk"},
        "config":{"name":"Desktop","canSleep":true},"setup":{"kind":"ready"},
        "connection":"offline","hcMachineId":id.strip_prefix("machine:").unwrap(),
        "hcVersionStatus":"unknown","cliHealth":[],"toolHealth":[]});
    db.execute("INSERT INTO desktops VALUES('desk',?1)", [desk.to_string()])
        .unwrap();
    drop(db);
    let (_server, mut client) = control_on(&core);
    let info = info_until(&mut client, |info| info.get("controlMachineId").is_some());
    assert_eq!(info["controlMachineId"], id, "{info}");
}

#[test]
fn control_info_names_the_core_once_hc_becomes_reachable() {
    let core = HcSession::start().unwrap();
    let later = core.root().join("later.sock");
    let (_server, mut client) = control_through(&core, &later);
    let info = client.rpc("control.info", json!({}))["result"].clone();
    assert!(info.get("controlMachineId").is_none(), "{info}");
    std::os::unix::fs::symlink(core.root().join("core.sock"), &later).unwrap();
    let info = info_until(&mut client, |info| info.get("controlMachineId").is_some());
    assert_eq!(info["controlMachineId"], core_id(&core), "{info}");
}

#[test]
fn control_info_drops_the_core_once_hc_is_gone() {
    let core = HcSession::start().unwrap();
    let link = core.root().join("link.sock");
    std::os::unix::fs::symlink(core.root().join("core.sock"), &link).unwrap();
    let (_server, mut client) = control_through(&core, &link);
    let info = info_until(&mut client, |info| info.get("controlMachineId").is_some());
    assert_eq!(info["controlMachineId"], core_id(&core), "{info}");
    fs::remove_file(&link).unwrap();
    info_until(&mut client, |info| info.get("controlMachineId").is_none());
}

#[test]
fn control_info_names_the_new_core_after_hc_is_replaced() {
    let core = HcSession::start().unwrap();
    let other = HcSession::start().unwrap();
    let link = core.root().join("link.sock");
    std::os::unix::fs::symlink(core.root().join("core.sock"), &link).unwrap();
    let (_server, mut client) = control_through(&core, &link);
    let first = core_id(&core);
    let second = core_id(&other);
    assert_ne!(first, second);
    info_until(&mut client, |info| info["controlMachineId"] == first);
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(other.root().join("core.sock"), &link).unwrap();
    info_until(&mut client, |info| info["controlMachineId"] == second);
}

fn pushed_core(client: &Client, wanted: &str) {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let message = client
            .try_receive(left)
            .unwrap_or_else(|| panic!("no controlMachineChanged to {wanted}"));
        let event = &message["params"]["record"]["event"];
        if message["method"] == "events.push"
            && event["kind"] == "controlMachineChanged"
            && event["controlMachineId"] == wanted
        {
            return;
        }
    }
}

#[test]
fn a_subscribed_client_is_pushed_the_core_when_hc_appears_and_when_it_changes() {
    let core = HcSession::start().unwrap();
    let other = HcSession::start().unwrap();
    let link = core.root().join("link.sock");
    let (_server, mut client) = control_through(&core, &link);
    let first = core_id(&core);
    let second = core_id(&other);
    let resumed = client.rpc("events.resume", json!({}))["result"].clone();
    assert!(resumed.get("controlMachineId").is_none(), "{resumed}");
    std::os::unix::fs::symlink(core.root().join("core.sock"), &link).unwrap();
    pushed_core(&client, &first);
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(other.root().join("core.sock"), &link).unwrap();
    pushed_core(&client, &second);
    let mut fresh = Client::connect(&core.root().join("data"));
    fresh.handshake("viewer-2", None);
    let resumed = fresh.rpc("events.resume", json!({}))["result"].clone();
    assert_eq!(resumed["controlMachineId"], second, "{resumed}");
}

#[test]
fn control_info_answers_within_a_second_while_hc_does_not_answer() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let silent = root.join("silent.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&silent).unwrap();
    let mut command = support::command(root);
    command.env("HC_SOCKET", &silent);
    let _server = start_command(root, &mut command);
    let mut client = Client::connect(root);
    client.handshake("viewer", None);
    for _ in 0..3 {
        let started = Instant::now();
        let info = client.rpc("control.info", json!({}))["result"].clone();
        let took = started.elapsed();
        assert!(took < Duration::from_secs(1), "{took:?} {info}");
        assert!(info.get("controlMachineId").is_none(), "{info}");
    }
}

#[test]
fn control_info_leaves_the_core_out_while_hc_is_unreachable() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let mut command = support::command(root);
    command.env("HC_SOCKET", root.join("absent.sock"));
    let _server = start_command(root, &mut command);
    let mut client = Client::connect(root);
    client.handshake("viewer", None);
    let info = client.rpc("control.info", json!({}))["result"].clone();
    assert_eq!(info["controlVersion"], env!("CARGO_PKG_VERSION"), "{info}");
    let cli = Command::new(TRP).arg("--build-info").output().unwrap();
    assert!(
        cli.status.success(),
        "trp --build-info must expose its identity"
    );
    let build: Value = serde_json::from_slice(&cli.stdout).unwrap();
    troupe_contract::openrpc::validate_result("control.info", &build).unwrap();
    for field in [
        "controlVersion",
        "contractVersion",
        "buildCommit",
        "buildChannel",
    ] {
        assert_eq!(info[field], build[field], "{field}");
        assert!(!build[field].as_str().unwrap().is_empty(), "{field}");
    }
    let version = Command::new(TRP).arg("--version").output().unwrap();
    for field in [
        "controlVersion",
        "contractVersion",
        "buildCommit",
        "buildChannel",
    ] {
        let value = build[field].as_str().unwrap().trim_start_matches("sha256:");
        assert!(
            String::from_utf8_lossy(&version.stdout).contains(value),
            "{field}"
        );
    }
    let host = Command::new("hostname").output().unwrap();
    assert!(host.status.success());
    assert_eq!(
        info["controlHostName"],
        String::from_utf8(host.stdout).unwrap().trim()
    );
    assert!(info.get("controlMachineId").is_none(), "{info}");
}

fn previous_handshake(data: &std::path::Path, build: Value) -> std::thread::JoinHandle<()> {
    use std::{
        io::{Read, Write},
        os::unix::net::UnixListener,
    };
    let path = data.join("control.sock");
    fs::remove_file(&path).unwrap();
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        for (method, result) in [("client.hello", Value::Null), ("control.info", build)] {
            let mut header = [0; 12];
            socket.read_exact(&mut header).unwrap();
            let length = u32::from_be_bytes(header[8..].try_into().unwrap()) as usize;
            let mut request = vec![0; length];
            socket.read_exact(&mut request).unwrap();
            let request: Value = serde_json::from_slice(&request).unwrap();
            assert_eq!(request["method"], method);
            let reply =
                serde_json::to_vec(&json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
                    .unwrap();
            header[8..].copy_from_slice(&(reply.len() as u32).to_be_bytes());
            socket.write_all(&header).unwrap();
            socket.write_all(&reply).unwrap();
        }
    })
}

fn terminal_probe(core: &HcSession) -> impl FnOnce() + '_ {
    let term = core
        .hc()
        .args([
            "run",
            "--bg",
            "--",
            "sh",
            "-c",
            "read -r line; printf '%s' \"$line\" > \"$HOME/terminal-reply\"",
        ])
        .output()
        .unwrap();
    assert!(term.status.success(), "{term:?}");
    let term: Value = serde_json::from_slice(&term.stdout).unwrap();
    let address = term["address"].as_str().unwrap().to_owned();
    let running_pid = |address: &str| {
        let output = core.hc().args(["get", address]).output().unwrap();
        let terminal: Value = serde_json::from_slice(&output.stdout).unwrap();
        terminal["pid"].as_u64().unwrap()
    };
    let before = running_pid(&address);
    move || {
        assert_eq!(running_pid(&address), before);
        let sent = core
            .hc()
            .args(["send", &address, "still-running"])
            .status()
            .unwrap();
        assert!(sent.success());
        let start = Instant::now();
        while fs::read_to_string(core.root().join("terminal-reply"))
            .ok()
            .as_deref()
            != Some("still-running")
        {
            assert!(start.elapsed() < Duration::from_secs(5));
            troupe_testkit::blocking_sleep(Duration::from_millis(20));
        }
    }
}

fn upgrade_command(core: &HcSession) -> Command {
    let data = core.root().join("data");
    let mut cmd = core.command(TRP);
    cmd.env("TROUPE_DATA_DIR", &data)
        .env("TROUPE_CONFIG_DIR", data.join("config"))
        .args(["control", "upgrade"]);
    cmd
}

#[test]
fn control_upgrade_with_same_contract_rejects_downgrades_and_build_drift() {
    let core = HcSession::start().unwrap();
    let data = core.root().join("data");
    let (_server, mut client) = control_on(&core);
    let candidate = client.rpc("control.info", json!({}))["result"].take();
    for (field, value) in [
        ("controlVersion", "999.0.0"),
        ("buildChannel", "other-channel"),
        ("buildCommit", "123456789012"),
    ] {
        let mut previous = candidate.clone();
        previous[field] = json!(value);
        let handshake = previous_handshake(&data, previous);
        let result = upgrade_command(&core)
            .arg("--confirm-channel")
            .output()
            .unwrap();
        handshake.join().unwrap();
        assert!(!result.status.success(), "accepted changed {field}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("Update the desktop client"));
        assert!(!data.join("bin/trp").exists());
    }
}

#[test]
fn control_upgrade_with_same_contract_reexecs_and_preserves_terminal() {
    let core = HcSession::start().unwrap();
    let data = core.root().join("data");
    let (server, mut client) = control_on(&core);
    let mut previous = client.rpc("control.info", json!({}))["result"].take();
    previous["controlVersion"] = json!("0.0.1");
    let assert_terminal = terminal_probe(&core);
    let handshake = previous_handshake(&data, previous);
    let result = upgrade_command(&core)
        .arg("--confirm-channel")
        .output()
        .unwrap();
    handshake.join().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        fs::read_link(format!("/proc/{}/exe", server.id())).unwrap(),
        data.join("bin/trp")
    );
    assert_terminal();
}

#[test]
fn control_upgrade_rechecks_live_version_and_channel_before_replacing() {
    use std::io::Read;
    let core = HcSession::start().unwrap();
    let data = core.root().join("data");
    let (server, client) = control_on(&core);
    drop(client);
    let candidate: Value = serde_json::from_slice(
        &Command::new(TRP)
            .arg("--build-info")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let mut previous = json!({"controlVersion":"999.0.0","contractVersion":"sha256:old",
        "buildCommit":"123456789012","buildChannel":candidate["buildChannel"]});
    let upgrade = || upgrade_command(&core);
    let binary = data.join("bin/trp");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(&binary, b"previous executable").unwrap();
    let mut old_handle = fs::File::open(&binary).unwrap();

    let mut rejected = vec![
        ("999.0.0", "stable", "Update the desktop client"),
        ("0.0.1", "other-channel", "requires confirmation"),
    ];
    let channel = candidate["buildChannel"].as_str().unwrap();
    if channel != "stable" {
        rejected.push(("0.0.1", channel, "requires confirmation"));
    }
    for (version, channel, reason) in rejected {
        previous["controlVersion"] = json!(version);
        previous["buildChannel"] = json!(channel);
        let handshake = previous_handshake(&data, previous.clone());
        let result = upgrade().output().unwrap();
        handshake.join().unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(reason));
        assert_eq!(fs::read(&binary).unwrap(), b"previous executable");
    }

    let handshake = previous_handshake(&data, previous);
    let db = rusqlite::Connection::open(data.join("state.sqlite3")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut updating = upgrade().arg("--confirm-channel").spawn().unwrap();
    handshake.join().unwrap();
    assert!(updating.try_wait().unwrap().is_none());
    assert_eq!(fs::read(&binary).unwrap(), b"previous executable");
    db.execute_batch("COMMIT").unwrap();
    assert!(updating.wait().unwrap().success());
    let mut old_bytes = Vec::new();
    old_handle.read_to_end(&mut old_bytes).unwrap();
    assert_eq!(old_bytes, b"previous executable");
    assert_eq!(
        fs::read_link(format!("/proc/{}/exe", server.id())).unwrap(),
        binary
    );
    assert!(upgrade().status().unwrap().success());
}

#[test]
fn upgrade_socket_is_private_and_rejects_dangling_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let core = HcSession::start().unwrap();
    let data = core.root().join("data");
    let socket = data.join("upgrade.sock");
    {
        let (_control, _client) = control_on(&core);
        assert_eq!(
            fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    fs::remove_file(&socket).unwrap();
    symlink(data.join("missing"), &socket).unwrap();
    let result = core
        .command(TRP)
        .arg("control")
        .env("TROUPE_DATA_DIR", &data)
        .env("TROUPE_CONFIG_DIR", data.join("config"))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("upgrade.sock is not a socket"));
    assert!(
        fs::symlink_metadata(&socket)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

fn upgrade_legacy_without_service(active: &str, owns_pid: bool, other_instance: bool) {
    use std::{os::unix::fs::PermissionsExt, path::Path};
    let core = HcSession::start().unwrap();
    let data = core.root().join("data");
    drop(control_on(&core));
    fs::remove_file(data.join("control.sock")).unwrap();
    let mut legacy = start_command(
        &data,
        core.command("python3.11")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/legacy-control.py"))
            .env("TROUPE_DATA_DIR", &data)
            .env("TROUPE_CONFIG_DIR", data.join("config")),
    );
    let unit = core
        .root()
        .join("config/systemd/user/troupe-control.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    let executable = if other_instance {
        core.root().join("other/bin/trp")
    } else {
        data.join("bin/trp")
    };
    fs::write(
        unit,
        format!(
            "# Managed by trp control install\n[Service]\nExecStart=\"{}\" control\n",
            executable.display()
        ),
    )
    .unwrap();
    let bin = core.root().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let systemctl = bin.join("systemctl");
    let pid = if owns_pid { legacy.id() } else { core.pid() };
    fs::write(&systemctl, format!("#!/bin/sh\nset -eu\ncase \"$2\" in\n show) echo ActiveState={active}; echo MainPID={pid};;\n *) exit 1;;\nesac\n")).unwrap();
    fs::set_permissions(systemctl, fs::Permissions::from_mode(0o755)).unwrap();

    let assert_terminal = terminal_probe(&core);
    let result = core
        .hc()
        .args(["run", "--bg", "--", "env"])
        .arg(format!("TROUPE_DATA_DIR={}", data.display()))
        .arg(format!(
            "TROUPE_CONFIG_DIR={}",
            data.join("config").display()
        ))
        .arg(format!(
            "XDG_CONFIG_HOME={}",
            core.root().join("config").display()
        ))
        .arg(format!("PATH={}:/usr/bin:/bin", bin.display()))
        .args([
            "sh",
            "-c",
            r#""$1" control upgrade --confirm-channel > "$TROUPE_DATA_DIR/upgrade-log" 2>&1
            echo $? > "$TROUPE_DATA_DIR/upgrade-result.tmp" &&
            mv "$TROUPE_DATA_DIR/upgrade-result.tmp" "$TROUPE_DATA_DIR/upgrade-result"
            exec sleep 120"#,
            "sh",
            TRP,
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let start = Instant::now();
    let status = data.join("upgrade-result");
    while !status.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(50),
            "upgrade took too long"
        );
        troupe_testkit::blocking_sleep(Duration::from_millis(20));
    }
    assert_eq!(
        fs::read_to_string(status).unwrap().trim(),
        "0",
        "{}",
        fs::read_to_string(data.join("upgrade-log")).unwrap()
    );
    assert!(legacy.try_wait().unwrap().is_some());
    let mut client = Client::connect(&data);
    client.handshake("after-upgrade", None);
    assert_eq!(
        client.rpc("control.info", json!({}))["result"]["controlVersion"],
        env!("CARGO_PKG_VERSION")
    );
    assert_terminal();
}

#[test]
fn legacy_foreground_upgrade_preserves_the_terminal_with_an_inactive_unit() {
    upgrade_legacy_without_service("inactive", true, false);
}

#[test]
fn legacy_foreground_upgrade_ignores_another_service_pid() {
    upgrade_legacy_without_service("active", false, false);
}

#[test]
fn legacy_foreground_upgrade_ignores_another_data_directory() {
    upgrade_legacy_without_service("active", false, true);
}

#[test]
fn local_status_distinguishes_an_online_control_plane_from_an_installed_service() {
    let core = HcSession::start().unwrap();
    let data = core.root().join("data");
    let control = || {
        let mut command = core.command(TRP);
        command
            .env("TROUPE_DATA_DIR", &data)
            .env("TROUPE_CONFIG_DIR", data.join("config"))
            .arg("control");
        command
    };
    let _server = support::start_command_within(&data, &mut control(), Duration::from_secs(15));
    let output = control().args(["status", "--json"]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let status: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["installed"], false);
    assert_eq!(status["running"], true);
    assert_eq!(status["hcRunning"], true);
    assert!(status["hcVersion"].as_str().is_some_and(|v| !v.is_empty()));
    assert_eq!(status["trpVersion"], env!("CARGO_PKG_VERSION"));
}
