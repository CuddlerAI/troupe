use super::*;
use std::{os::unix::fs::PermissionsExt, path::Path};

fn install_stub(root: &Path, body: &str) {
    let bin = root.join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    let file = bin.join("herdr-core");
    fs::write(&file, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
}

fn isolated_control(root: &Path) -> Command {
    let mut command = Command::new(TRP);
    command
        .env_clear()
        .current_dir(root)
        .arg("control")
        .env("HOME", root)
        .env("PATH", root.join("bin"))
        .env("XDG_RUNTIME_DIR", root.join("run"))
        .env("TROUPE_DATA_DIR", root.join("data"))
        .env("TROUPE_CONFIG_DIR", root.join("config/troupe"))
        .env("HC_SESSION", "tp-inherited")
        .env("TROUPE_HC_SESSION", "tp-local");
    command
}

fn start(root: &Path, command: &mut Command) -> (Process, Client) {
    let data = root.join("data");
    let server = Process::spawn(command).unwrap();
    support::wait_for_control(&data, support::RPC_TIMEOUT);
    let mut client = Client::connect(&data);
    client.handshake("viewer", None);
    (server, client)
}

fn create(client: &mut Client) -> Value {
    client.rpc(
        "machine.create",
        json!({"address":{"kind":"control"},"config":{"name":"Control","canSleep":false}}),
    )["result"]
        .take()
}

#[test]
fn missing_local_hc_reports_the_install_requirement() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let (_server, mut client) = start(root, &mut isolated_control(root));
    let machine = create(&mut client);
    assert_eq!(machine["connection"], "offline", "{machine}");
    assert!(machine["hcMachineId"].is_null());
    assert_eq!(
        machine["setup"]["message"],
        "herdr-core (hc) is not installed on the control plane. Install herdr-core 0.1.22 or newer and retry."
    );
}

#[test]
fn start_failure_preserves_the_hc_error_and_retry_reads_the_new_failure() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    install_stub(
        root,
        r#"
test "$*" = "server start"
if test -f "$HOME/retry"; then
    echo 'cannot create socket directory' >&2
else
    echo '{"error":{"kind":"unavailable","message":"user bus unavailable"}}'
fi
exit 1"#,
    );
    let (_server, mut client) = start(root, &mut isolated_control(root));
    let machine = create(&mut client);
    assert_eq!(machine["connection"], "offline", "{machine}");
    let message = machine["setup"]["message"].as_str().unwrap();
    assert!(
        message.contains("server start") && message.ends_with("user bus unavailable"),
        "{message}"
    );
    fs::write(root.join("retry"), "").unwrap();
    let retry = client.rpc("machine.check", json!({"id":machine["id"]}));
    assert!(
        retry["result"]["setup"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot create socket directory"),
        "{retry}"
    );
}

const START: &str = concat!(
    r#"
if test "$1" = exec; then
    printf 'hc\t0.1.22\ntrp\t"#,
    env!("CARGO_PKG_VERSION"),
    r#"\nclaude\t\ncodex\t\nagy\t\n'
    exit 0
fi
test "$*" = "server start"
test "$HC_SESSION" = tp-local
test "$HC_SOCKET" = "$XDG_RUNTIME_DIR/herdr-core/$HC_SESSION.sock"
test -z "${CLAUDECODE+x}${HERDR_TEST+x}${CODEX_HOME+x}${AGY_TEST+x}${HC_TEST+x}"
test -z "${TROUPE_SESSION+x}${TROUPE_PANE+x}${TROUPE_TOKEN+x}${TROUPE_AGENT+x}"
test -z "${TROUPE_CONTROL_ID+x}${TRP_LAUNCH_CONTROL_ID+x}"
test "$(command -v herdr-core)" = "$HOME/.local/bin/herdr-core"
/bin/mkdir -p "$XDG_RUNTIME_DIR/herdr-core"
echo "$HC_SESSION" >> "$HOME/starts"
if test -f "$HOME/delay"; then exit 0; fi
/bin/ln -sf "$HOME/core.sock" "$HC_SOCKET"
"#
);

#[test]
fn create_and_check_start_the_selected_core_with_a_clean_environment() {
    let core = HcSession::start().unwrap();
    let root = core.root();
    let mut cmd = isolated_control(root);
    for key in [
        "CLAUDECODE",
        "HERDR_TEST",
        "CODEX_HOME",
        "AGY_TEST",
        "HC_TEST",
        "TROUPE_SESSION",
        "TROUPE_PANE",
        "TROUPE_TOKEN",
        "TROUPE_AGENT",
        "TROUPE_CONTROL_ID",
        "TRP_LAUNCH_CONTROL_ID",
    ] {
        cmd.env(key, "fixture");
    }
    let (_server, mut client) = start(root, &mut cmd);
    install_stub(root, START);
    let machine = create(&mut client);
    assert_eq!(machine["connection"], "online", "{machine}");
    assert_eq!(
        format!("machine:{}", machine["hcMachineId"].as_str().unwrap()),
        core_id(&core)
    );
    let check = json!({"id":machine["id"]});
    let online = client.rpc("machine.check", check.clone());
    assert_eq!(online["result"]["connection"], "online", "{online}");
    assert_eq!(
        fs::read_to_string(root.join("starts")).unwrap(),
        "tp-local\n"
    );

    let socket = root.join("run/herdr-core/tp-local.sock");
    fs::remove_file(&socket).unwrap();
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    let retry = client.rpc("machine.check", check);
    assert_eq!(retry["result"]["connection"], "online", "{retry}");
    assert_eq!(
        fs::read_to_string(root.join("starts")).unwrap(),
        "tp-local\ntp-local\n"
    );
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < until, "timed out waiting for hc startup");
        troupe_testkit::blocking_sleep(Duration::from_millis(20));
    }
}

#[test]
fn real_hc_starts_on_the_selected_session_socket_despite_stale_config() {
    let core = HcSession::start_via_control(Path::new(TRP), |root| {
        let config = root.join("config/herdr-core");
        fs::create_dir_all(&config)?;
        fs::write(
            config.join("config.toml"),
            format!("socket = {:?}\n", root.join("stale-config.sock")),
        )
    })
    .expect(
        "Pass the selected session's HC_SOCKET to herdr-core server start to override config.toml",
    );
    let mut client = Client::connect(&core.root().join("data"));
    client.handshake("viewer", None);
    let id = core_id(&core);
    info_until(&mut client, |info| info["controlMachineId"] == id);
    assert!(
        core.root()
            .join(format!("run/herdr-core/{}.sock", core.name()))
            .exists()
    );
    assert!(!core.root().join("stale-config.sock").exists());
    drop(client);
    core.close().unwrap();
}

#[test]
fn watch_starts_and_recovers_the_core_ignoring_another_sessions_socket() {
    let core = HcSession::start().unwrap();
    let root = core.root();
    install_stub(root, START);
    let (_server, mut client) = start(
        root,
        isolated_control(root).env("HC_SOCKET", root.join("stale.sock")),
    );
    let id = core_id(&core);
    info_until(&mut client, |info| info["controlMachineId"] == id);
    let socket = root.join("run/herdr-core/tp-local.sock");
    fs::remove_file(&socket).unwrap();
    wait_until(|| socket.exists());
    assert_eq!(
        fs::read_to_string(root.join("starts")).unwrap(),
        "tp-local\ntp-local\n"
    );
}

#[test]
fn watch_backs_off_after_failure_but_manual_retry_can_start_immediately() {
    let core = HcSession::start().unwrap();
    let root = core.root();
    let starts = root.join("starts");
    install_stub(root, "echo failed >> \"$HOME/starts\"\nexit 1");
    let (_server, mut client) = start(root, &mut isolated_control(root));
    wait_until(|| starts.exists());
    troupe_testkit::blocking_sleep(Duration::from_secs(6));
    assert_eq!(fs::read_to_string(&starts).unwrap(), "failed\n");
    let machine = create(&mut client);
    assert_eq!(machine["connection"], "offline", "{machine}");
    assert_eq!(fs::read_to_string(&starts).unwrap(), "failed\nfailed\n");
    install_stub(root, START);
    let retry = client.rpc("machine.check", json!({"id":machine["id"]}));
    assert_eq!(retry["result"]["connection"], "online", "{retry}");
}

#[test]
fn watch_and_create_share_one_start_until_the_socket_is_ready() {
    let core = HcSession::start().unwrap();
    let root = core.root();
    fs::write(root.join("delay"), "").unwrap();
    install_stub(root, START);
    let (_server, mut client) = start(root, &mut isolated_control(root));
    let starts = root.join("starts");
    wait_until(|| starts.exists());
    client.send(
        "machine.create",
        json!({"address":{"kind":"control"},"config":{"name":"Control","canSleep":false}}),
    );
    assert!(client.try_receive(Duration::from_millis(200)).is_none());
    std::os::unix::fs::symlink(core.socket(), root.join("run/herdr-core/tp-local.sock")).unwrap();
    let reply = client.receive();
    assert_eq!(reply["result"]["connection"], "online", "{reply}");
    assert_eq!(fs::read_to_string(starts).unwrap(), "tp-local\n");
}

#[test]
fn install_starts_the_session_from_the_login_shell_before_the_watcher() {
    let core = HcSession::start().unwrap();
    let root = core.root();
    fs::create_dir_all(root.join("bin")).unwrap();
    let ctl = root.join("bin/systemctl");
    fs::write(
        &ctl,
        r#"#!/bin/sh
case "$2" in
    enable) echo enabled > "$HOME/enabled" ;;
    show) if test -f "$HOME/ready"; then echo ActiveState=active; fi ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(ctl, fs::Permissions::from_mode(0o700)).unwrap();
    install_stub(
        root,
        &format!("echo \"${{LOGIN_ENV-service}}\" >> \"$HOME/launchers\"\n{START}"),
    );
    let mut installer = Process::spawn(
        isolated_control(root)
            .arg("install")
            .env("LOGIN_ENV", "login"),
    )
    .unwrap();
    wait_until(|| root.join("enabled").exists());
    let (_server, mut client) = start(root, &mut isolated_control(root));
    fs::write(root.join("ready"), "").unwrap();
    wait_until(|| {
        installer
            .try_wait()
            .unwrap()
            .is_some_and(|exit| exit.success())
    });
    let id = core_id(&core);
    info_until(&mut client, |info| info["controlMachineId"] == id);
    assert_eq!(
        fs::read_to_string(root.join("launchers")).unwrap(),
        "login\n"
    );
}

#[test]
fn timed_out_start_reports_the_last_diagnostic_and_stops_the_child() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let (_server, mut client) = start(root, &mut isolated_control(root));
    install_stub(
        root,
        r#"echo $$ > "$HOME/pid"
echo 'waiting for user bus' >&2
exec /bin/sleep 30"#,
    );
    let machine = create(&mut client);
    let message = machine["setup"]["message"].as_str().unwrap();
    assert!(
        message.contains("timed out") && message.contains("waiting for user bus"),
        "{message}"
    );
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    wait_until(|| !Path::new("/proc").join(pid.trim()).exists());
}
