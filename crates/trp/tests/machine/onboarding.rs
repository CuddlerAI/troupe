use super::support::{
    MANAGER_LAUNCH_TIMEOUT, Process, RPC_TIMEOUT, command, reply_timeout, start_command,
};
use super::*;
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};

fn script(path: &Path, source: &str) {
    fs::write(path, source).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn missing_hc_requires_confirmation_and_survives_reconnect() {
    let dir = TempDir::new().unwrap();
    script(
        &dir.path().join("herdr-core"),
        r#"#!/bin/sh
case " $* " in
  *" --install "*) touch "$TROUPE_DATA_DIR/installed"; exit 1 ;;
  *" machine ls "*) echo '{"machines":[]}' ;;
  *) echo '{"error":{"kind":"hc_missing","message":"no hc"}}' >&2; exit 1 ;;
esac
"#,
    );
    let _server = start_machine_server(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let response = reader.rpc(
        "machine.create",
        json!({"address":{"kind":"ssh","host":"worker"},
        "config":{"name":"Worker","canSleep":false}}),
    );
    let machine = &response["result"];
    assert_eq!(machine["setup"]["kind"], "confirmInstall", "{response}");
    assert_eq!(machine["setup"]["tools"][0]["tool"], "hc");
    drop(reader);
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    assert_eq!(reader.rpc("machine.list", json!({}))["result"][0], *machine);
    assert!(!dir.path().join("installed").exists());
}

#[test]
fn needs_login_returns_the_remote_machine_host_without_guessing_desktop_alias() {
    let dir = TempDir::new().unwrap();
    script(
        &dir.path().join("herdr-core"),
        r#"#!/bin/sh
case "$1 $2" in
  "machine ls") echo '{"machines":[]}' ;;
  "machine add") echo '{"error":{"kind":"needs_login","message":"password required"}}' >&2; exit 1 ;;
  *) exit 2 ;;
esac
"#,
    );
    let server = start_command(
        dir.path(),
        command(dir.path())
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    dir.path().display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .env("TROUPE_CONTROL_HOST", "server-only-alias")
            .env("HC_SESSION", "tp-machine-login"),
    );
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let response = reader.rpc(
        "machine.create",
        json!({
            "address":{"kind":"ssh","host":"worker"},
            "config":{"name":"Worker","canSleep":false}
        }),
    );
    assert_eq!(
        response["result"]["setup"],
        json!({"kind":"interactiveLogin","terminal":{"kind":"controlSsh","sshHost":"worker"}}),
        "{response}"
    );
    assert!(response["result"]["setup"]["terminal"]["controlHost"].is_null());
    drop(reader);
    drop(server);
}

fn start_machine_server(root: &Path) -> Process {
    start_command(
        root,
        command(root)
            .env(
                "PATH",
                format!("{}:{}", root.display(), std::env::var("PATH").unwrap()),
            )
            .env("HC_SESSION", "tp-machine-test"),
    )
}

#[test]
fn control_machine_creation_is_idempotent_while_hc_is_offline() {
    let dir = TempDir::new().unwrap();
    script(
        &dir.path().join("herdr-core"),
        "#!/bin/sh\necho \"$*\" >> \"$TROUPE_DATA_DIR/calls\"\nexit 1\n",
    );
    let _server = start_machine_server(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let input = json!({"address":{"kind":"control"},"config":{"name":"Control","canSleep":false}});
    let first = reader.rpc("machine.create", input.clone());
    let m = &first["result"];
    assert_eq!(m["connection"], "offline", "{first}");
    assert_eq!(m["setup"]["kind"], "failed", "{first}");
    let cause = std::os::unix::net::UnixStream::connect(dir.path().join("no-hc.sock")).unwrap_err();
    assert_eq!(m["setup"]["message"], format!("connect to hc: {cause}"));
    assert!(m["hcMachineId"].is_null());
    assert_eq!(reader.rpc("machine.create", input)["result"], *m);
    assert_eq!(reader.rpc("machine.list", json!({}))["result"], json!([m]));
    assert!(!dir.path().join("calls").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn control_machine_uses_the_local_core_for_its_lifecycle() {
    use troupe_testkit::HcSession;
    let control = HcSession::start().unwrap();
    let bin = control.root().join("bin");
    fs::create_dir_all(&bin).unwrap();
    script(
        &bin.join("herdr-core"),
        r#"#!/bin/sh
for arg do
    case $arg in
        --) break ;;
        --on|machine) touch "$HOME/remote-called"; exit 1 ;;
    esac
done
exec hc "$@"
"#,
    );
    script(
        &bin.join("trp"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'trp 0.0.1'; exit 0; fi\nexec '{}' \"$@\"\n",
            env!("CARGO_BIN_EXE_trp")
        ),
    );
    fs::write(
        control.root().join("codex.json"),
        r#"{"version":"0.170.0","logged_in":true,"steps":[]}"#,
    )
    .unwrap();
    let dir = tempfile::tempdir_in(control.root()).unwrap();
    let link = control.root().join("recover.sock");
    let server = start_command(
        dir.path(),
        control
            .command(env!("CARGO_BIN_EXE_trp"))
            .env("TROUPE_DATA_DIR", dir.path())
            .env("TROUPE_CONFIG_DIR", dir.path().join("config"))
            .env("HC_SOCKET", &link)
            .arg("control"),
    );
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let input = json!({"address":{"kind":"control"},"config":{"name":"Control","canSleep":false}});
    let first = reader.rpc("machine.create", input.clone());
    let id = &first["result"]["id"];
    assert_eq!(first["result"]["connection"], "offline", "{first}");
    assert!(first["result"]["hcMachineId"].is_null(), "{first}");
    std::os::unix::fs::symlink(control.socket(), &link).unwrap();
    let started = Instant::now();
    let m = loop {
        let current = reader.rpc("machine.get", json!({"id":id}))["result"].clone();
        if current["connection"] == "online" {
            break current;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "local Machine did not recover after hc came online: {current}"
        );
        troupe_testkit::blocking_sleep(Duration::from_millis(150));
    };
    assert_eq!(m["address"], input["address"], "{m}");
    assert_eq!(m["setup"]["kind"], "confirmInstall", "{m}");
    let status = control.hc().args(["server", "status"]).output().unwrap();
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(m["hcMachineId"], status["core"]["id"]);
    assert_eq!(m["hcVersion"], status["version"]);
    assert_eq!(reader.rpc("machine.create", input)["result"], m);
    let default_bin = control.root().join(".local/share/troupe/bin");
    fs::create_dir_all(&default_bin).unwrap();
    script(&default_bin.join("trp"), "#!/bin/sh\necho 'trp 0.0.1'\n");
    let instance_bin = dir.path().join("bin");
    fs::create_dir_all(&instance_bin).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), instance_bin.join("trp")).unwrap();
    let install = reader.rpc("machine.install", json!({"machineId":id, "tools":["trp"]}));
    assert_eq!(install["result"]["setup"]["kind"], "ready", "{install}");
    let model = reader.rpc(
        "machine.testModel",
        json!({"machineId":id, "cli":"codex", "model":"gpt-5.4"}),
    );
    assert_eq!(model["result"]["ok"], true, "{model}");
    let config = json!({"name":"Renamed","canSleep":true});
    assert_eq!(
        reader.rpc("machine.update", json!({"id":id,"config":config}))["result"]["config"]["name"],
        "Renamed"
    );
    assert_eq!(
        reader.rpc("machine.check", json!({"id":id}))["result"]["connection"],
        "online"
    );
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    db.execute(
        "UPDATE ssh_machines SET machine=json_set(machine,'$.connection','offline') WHERE id=?",
        [id.as_str().unwrap()],
    )
    .unwrap();
    let started = Instant::now();
    while reader.rpc("machine.get", json!({"id":id}))["result"]["connection"] != "online" {
        assert!(
            started.elapsed() < Duration::from_secs(14),
            "local heartbeat did not restore presence"
        );
        troupe_testkit::blocking_sleep(Duration::from_millis(150));
    }
    let source = dir.path().join("guide.md");
    fs::write(&source, "# Guide\n").unwrap();
    let preview = reader.rpc(
        "config.previewImport",
        json!({"machineId":id, "path":source}),
    );
    assert_eq!(preview["result"][0]["linkAllowed"], true, "{preview}");
    let deleted = reader.rpc("machine.delete", json!({"id":id,"confirmOauth":true}));
    assert_eq!(deleted["result"]["paths"], json!([]), "{deleted}");
    assert_eq!(reader.rpc("machine.list", json!({}))["result"], json!([]));
    assert!(!control.root().join("remote-called").exists());
    drop(server);
    control.close().unwrap();
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
#[test]
fn control_periodic_probe_failure_preserves_the_last_successful_health() {
    let core = troupe_testkit::HcSession::start().unwrap();
    let bin = core.root().join("bin");
    fs::create_dir_all(&bin).unwrap();
    script(
        &bin.join("herdr-core"),
        "#!/bin/sh\nif [ \"$1\" = exec ] && [ -f \"$HOME/fail-health\" ]; then echo failed >> \"$HOME/attempts\"; exit 1; fi\nexec hc \"$@\"\n",
    );
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), bin.join("trp")).unwrap();
    let data = core.root().join("data");
    let _server = start_command(
        &data,
        core.command(env!("CARGO_BIN_EXE_trp"))
            .env("TROUPE_DATA_DIR", &data)
            .env("TROUPE_TEST_FAST_MACHINE_HEALTH", "1")
            .arg("control"),
    );
    let mut reader = Client::connect(&data);
    reader.handshake("reader", None);
    let machine = reader.rpc(
        "machine.create",
        json!({"address":{"kind":"control"},"config":{"name":"Control","canSleep":false}}),
    )["result"]
        .clone();
    assert_eq!(machine["setup"]["kind"], "ready", "{machine}");
    fs::write(core.root().join("fail-health"), "").unwrap();
    let started = Instant::now();
    while fs::read_to_string(core.root().join("attempts"))
        .unwrap_or_default()
        .lines()
        .count()
        < 2
    {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "periodic health did not run twice"
        );
        troupe_testkit::blocking_sleep(Duration::from_millis(50));
    }
    let current = reader.rpc("machine.get", json!({"id":machine["id"]}))["result"].clone();
    assert_eq!(
        current, machine,
        "Transient periodic probe failures must preserve setup status"
    );
    let manual = reader.rpc("machine.check", json!({"id":machine["id"]}))["result"].clone();
    assert_eq!(manual["setup"]["kind"], "failed", "{manual}");
    assert_eq!(manual["connection"], "offline", "{manual}");
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
mod slow_health {
    use super::*;
    use troupe_testkit::{HcSession, blocking_sleep};

    fn setup(core: &HcSession) -> (Process, Client, Value) {
        let bin = core.root().join("bin");
        fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), bin.join("trp")).unwrap();
        let fakes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testkit/fakes");
        fs::write(
            core.root().join(".profile"),
            format!("export PATH='{}':\"$HOME/bin\":$PATH\n", fakes.display()),
        )
        .unwrap();
        fs::write(
            core.root().join("codex.json"),
            r#"{"version":"0.170.0","logged_in":true,"steps":[{"wait_input":true}]}"#,
        )
        .unwrap();
        script(
            &bin.join("herdr-core"),
            r#"#!/bin/sh
if [ "$1" = exec ] && [ -f "$HOME/rechecked" ]; then
    : > "$HOME/next-probe"
    exit 1
fi
if [ "$1" = exec ] && [ -f "$HOME/hold" ]; then
    if [ -f "$HOME/probing" ]; then
        : > "$HOME/rechecked"
        exec hc "$@"
    fi
    : > "$HOME/probing"
    n=0
    while [ -f "$HOME/hold" ]; do
        n=$((n + 1))
        [ "$n" -lt 300 ] || exit 1
        sleep 0.05
    done
    printf 'hc\t0.1.22\ntrp\t%s\nclaude\t\ncodex\t0.171.0\tloggedIn\nagy\t\n' "$(trp --version)"
    : > "$HOME/probe-finished"
    exit 0
fi
exec hc "$@"
"#,
        );
        let data = core.root().join("data");
        let server = start_command(
            &data,
            core.command(env!("CARGO_BIN_EXE_trp"))
                .env("TROUPE_DATA_DIR", &data)
                .env("TROUPE_CONFIG_DIR", core.root().join("config/troupe"))
                .env("TROUPE_TEST_FAST_MACHINE_HEALTH", "1")
                .arg("control"),
        );
        let mut client = Client::connect(&data);
        client.handshake("reader", None);
        let machine = client.call(
            "machine.create",
            json!({"address":{"kind":"control"},"config":{"name":"Control","canSleep":false}}),
            reply_timeout("machine.create"),
        );
        assert_eq!(machine["cliHealth"][1]["version"], "0.170.0", "{machine}");
        (server, client, machine["id"].clone())
    }

    fn during_probe(core: &HcSession, client: &mut Client, method: &str, input: Value) -> Value {
        let hold = core.root().join("hold");
        let wait = |marker: &str| {
            let path = core.root().join(marker);
            let start = Instant::now();
            while !path.exists() {
                assert!(
                    start.elapsed() < RPC_TIMEOUT,
                    "missing {marker} for {method}"
                );
                blocking_sleep(Duration::from_millis(20));
            }
        };
        fs::write(&hold, "").unwrap();
        wait("probing");
        client.send(method, input);
        let mut reply = client.try_receive(RPC_TIMEOUT);
        if method == "session.create"
            && let Some(result) = reply.as_mut().and_then(|r| r.get_mut("result"))
        {
            *result = client.wait_for_manager(result.take(), RPC_TIMEOUT);
        }
        fs::remove_file(hold).unwrap();
        wait("probe-finished");
        fs::remove_file(core.root().join("probing")).unwrap();
        fs::remove_file(core.root().join("probe-finished")).unwrap();
        let reply = reply.unwrap_or_else(|| panic!("{method} waited for the periodic probe"));
        assert!(reply.get("result").is_some(), "{method}: {reply}");
        if method == "machine.check" {
            wait("next-probe");
        }
        reply["result"].clone()
    }

    #[test]
    fn session_create_launches_manager_while_probe_is_pending() {
        let core = HcSession::start().unwrap();
        let (_server, mut client, id) = setup(&core);
        let cli = client.call(
            "cliProfile.create",
            json!({"name":"Codex","cli":"codex","model":"fixture","flags":[]}),
            RPC_TIMEOUT,
        );
        let repo = core.root().join("repo");
        fs::create_dir(&repo).unwrap();
        let project = client.call(
            "project.create",
            json!({"name":"sample","repository":"repo","integrationBranch":"integration","hostingUrl":"",
                "worktreeRoot":core.root().join("trees"),"repositories":[{"machineId":id,"path":repo}],
                "primaryMachineId":id,"rules":"","prepareCommand":""}),
            RPC_TIMEOUT,
        );
        let team = client.call(
            "team.create",
            json!({"projectId":project["id"],"config":{"name":"RD","roles":[]}}),
            RPC_TIMEOUT,
        );
        let manager = client.call(
            "manager.create",
            json!({"projectId":project["id"],"config":{"name":"manager","scope":"","defaultTeamId":team["id"],"cliOrder":[cli["id"]],"handbook":""}}),
            RPC_TIMEOUT,
        );
        let session = during_probe(
            &core,
            &mut client,
            "session.create",
            json!({"managerId":manager["id"],"name":"draft"}),
        );
        assert_eq!(session["managerTerminal"]["machineId"], id, "{session}");
        let page = client.call(
            "conversation.read",
            json!({"sessionId":session["id"],"limit":200}),
            RPC_TIMEOUT,
        );
        assert!(
            !page.to_string().contains("Skill synchronization timed out"),
            "{page}"
        );
    }

    #[test]
    fn same_health_recheck_invalidates_an_older_probe() {
        let core = HcSession::start().unwrap();
        let (_server, mut client, id) = setup(&core);
        let input = json!({"id":id});
        let before = client.call("machine.get", input.clone(), RPC_TIMEOUT);
        let checked = during_probe(&core, &mut client, "machine.check", input.clone());
        assert_eq!(
            checked, before,
            "Manual check must persist identical Machine health"
        );
        assert_eq!(
            client.call("machine.get", input, RPC_TIMEOUT),
            checked,
            "Discard stale refresh_health results after concurrent health update"
        );
    }

    #[test]
    fn probe_preserves_updated_config_and_never_restores_deleted_machine() {
        let core = HcSession::start().unwrap();
        let (_server, mut client, id) = setup(&core);
        let updated = during_probe(
            &core,
            &mut client,
            "machine.update",
            json!({"id":id,"config":{"name":"Renamed","canSleep":true}}),
        );
        assert_eq!(updated["config"]["name"], "Renamed");
        assert_eq!(updated["config"]["canSleep"], true);
        let start = Instant::now();
        loop {
            let m = client.call("machine.get", json!({"id":id}), RPC_TIMEOUT);
            assert_eq!(m["config"], updated["config"], "{m}");
            if m["cliHealth"][1]["version"] == "0.171.0" {
                break;
            }
            assert!(start.elapsed() < RPC_TIMEOUT, "probe did not merge: {m}");
            blocking_sleep(Duration::from_millis(20));
        }
        during_probe(
            &core,
            &mut client,
            "machine.delete",
            json!({"id":id,"confirmOauth":true}),
        );
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(1) {
            blocking_sleep(Duration::from_millis(50));
            assert_eq!(
                client.call("machine.list", json!({}), RPC_TIMEOUT),
                json!([])
            );
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn control_machine_deferred_plugin_cleanup_finishes_without_detaching() {
    use troupe_testkit::HcSession;
    let control = HcSession::start().unwrap();
    let bin = control.root().join("bin");
    fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), bin.join("trp")).unwrap();
    let dir = TempDir::new().unwrap();
    let link = control.root().join("test.sock");
    std::os::unix::fs::symlink(control.socket(), &link).unwrap();
    let start = || {
        start_command(
            dir.path(),
            control
                .command(env!("CARGO_BIN_EXE_trp"))
                .env("TROUPE_DATA_DIR", dir.path())
                .env("HC_SOCKET", &link)
                .arg("control"),
        )
    };
    let server = start();
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let input = json!({"address":{"kind":"control"},"config":{"name":"Control","canSleep":false}});
    let m = reader.rpc("machine.create", input)["result"].clone();
    assert_eq!(m["setup"]["kind"], "ready", "{m}");
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO codex_oauth_logins(core,plugin) VALUES(?, 'plugin:old')",
        [m["hcMachineId"].as_str().unwrap()],
    )
    .unwrap();
    fs::remove_file(&link).unwrap();
    let deleted = reader.rpc("machine.delete", json!({"id":m["id"],"confirmOauth":true}));
    assert!(deleted["result"]["warning"].is_string(), "{deleted}");
    let pending = || {
        db.query_row("SELECT count(*) FROM pending_plugin_cleanup", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(pending(), 1);
    drop(reader);
    drop(server);
    std::os::unix::fs::symlink(control.socket(), &link).unwrap();
    let server = start();
    let started = Instant::now();
    while pending() > 0 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "plugin cleanup or route detach still pending"
        );
        troupe_testkit::blocking_sleep(Duration::from_millis(100));
    }
    assert_eq!(
        db.query_row("SELECT count(*) FROM codex_oauth_logins", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(server);
    control.close().unwrap();
}

#[test]
fn health_reports_independent_cli_version_and_login_states() {
    let dir = TempDir::new().unwrap();
    script(
        &dir.path().join("herdr-core"),
        r#"#!/bin/sh
case "$1 $2" in
 "machine ls") echo '{"machines":[]}' ;;
 "machine add") echo '{"name":"worker","target":"worker","id":"worker-core","version":"0.1.22","session":"tp-machine-test"}' ;;
 *) printf 'hc\t0.1.22\ntrp\t0.1.0\nclaude\t2.1.330\tloggedIn\ncodex\t0.170.0\tloggedOut\nagy\t1.5.17\tunknown\n' ;;
esac
"#,
    );
    let _server = start_machine_server(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("desk", None);
    let m = reader.rpc(
        "machine.create",
        json!({"address":{"kind":"ssh","host":"worker"},
            "config":{"name":"Worker","canSleep":false}}),
    )["result"]
        .clone();
    assert_eq!(m["hcMachineId"], "worker-core");
    assert_eq!(
        m["cliHealth"],
        json!([
            {"cli":"claude","version":"2.1.330","versionStatus":"belowBaseline","login":"loggedIn"},
            {"cli":"codex","version":"0.170.0","versionStatus":"supported","login":"loggedOut"},
            {"cli":"agy","version":"1.5.17","versionStatus":"supported","login":"unknown"}
        ])
    );
}

#[test]
fn silent_machine_is_unknown_after_ten_seconds_and_recovers_without_removing_its_route() {
    let dir = TempDir::new().unwrap();
    script(
        &dir.path().join("herdr-core"),
        r#"#!/bin/sh
case "$1 $2" in
 "machine ls") echo '{"machines":[{"name":"worker","target":"worker","id":"worker-core","version":"0.1.22","session":"tp-machine-test","state":"connected"}]}' ;;
 "connect " | "connect --"*) read -r req
    if test -e "$TROUPE_DATA_DIR/silent"; then exec sleep 60; fi
    echo '{"id":1,"jsonrpc":"2.0","result":{"value":null,"version":0}}' ;;
 *) printf 'hc\t0.1.22\ntrp\t0.1.0\nclaude\t\tunknown\ncodex\t\tunknown\nagy\t\tunknown\n' ;;
esac
"#,
    );
    let _server = start_machine_server(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("desk", None);
    let m = reader.rpc(
        "machine.create",
        json!({"address":{"kind":"ssh","host":"worker"},
            "config":{"name":"Worker","canSleep":false}}),
    )["result"]
        .clone();
    assert_eq!(m["connection"], "online");
    let silence = dir.path().join("silent");
    fs::write(&silence, "").unwrap();
    let wait = |reader: &mut Client, status: &str, limit: Duration| {
        let start = Instant::now();
        loop {
            let got = reader.rpc("machine.get", json!({"id":m["id"]}));
            if got["result"]["connection"] == status {
                return start.elapsed();
            }
            assert!(start.elapsed() < limit, "never saw {status}");
            #[allow(clippy::disallowed_methods)]
            std::thread::sleep(Duration::from_millis(150));
        }
    };
    let elapsed = wait(&mut reader, "offline", Duration::from_secs(14));
    assert!(elapsed >= Duration::from_secs(9));
    fs::remove_file(silence).unwrap();
    wait(&mut reader, "online", Duration::from_secs(5));
}

#[cfg(target_os = "linux")]
fn write_ssh_bridge(control: &troupe_testkit::HcSession, remote: &troupe_testkit::HcSession) {
    let bin = control.root().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let environment: Vec<_> = remote
        .command("sh")
        .get_envs()
        .map(|(k, v)| {
            format!(
                "{}='{}'",
                k.to_string_lossy(),
                v.unwrap().to_string_lossy().replace('\'', "'\\''")
            )
        })
        .collect();
    script(
        &bin.join("ssh"),
        &format!(
            "#!/bin/sh\nfor last do :; done\nexec env -i {} sh -c \"$last\"\n",
            environment.join(" ")
        ),
    );
}

#[cfg(target_os = "linux")]
#[test]
fn health_check_disables_auto_update_for_all_cli_commands() {
    use troupe_testkit::HcSession;
    let control = HcSession::start().unwrap();
    let remote = HcSession::start().unwrap();
    write_ssh_bridge(&control, &remote);
    for (cli, version, logged) in [
        ("claude", "2.1.331", true),
        ("codex", "0.170.0", false),
        ("agy", "1.5.16", true),
    ] {
        fs::write(
            remote.root().join(format!("{cli}.json")),
            json!({
                "version": version,
                "logged_in": logged,
                "record_probes": "health-probes.jsonl",
                "steps": []
            })
            .to_string(),
        )
        .unwrap();
    }
    let dir = TempDir::new().unwrap();
    let _server = start_command(
        dir.path(),
        control
            .command(env!("CARGO_BIN_EXE_trp"))
            .env("TROUPE_DATA_DIR", dir.path())
            .arg("control"),
    );
    let mut reader = Client::connect(dir.path());
    reader.handshake("desktop", None);
    let response = reader.rpc(
        "machine.create",
        json!({
            "address": {"kind": "ssh", "host": "worker"},
            "config": {"name": "Worker", "canSleep": false}
        }),
    );
    let m = &response["result"];
    assert_eq!(
        m["cliHealth"],
        json!([
            {
                "cli":"claude",
                "version":"2.1.331",
                "versionStatus":"supported",
                "login":"loggedIn",
                "models":[
                    {"model":"claude-opus-4-6","levels":["medium","high","max"]},
                    {"model":"claude-sonnet-4-6","levels":["medium","high","max"]},
                    {"model":"claude-haiku-4-5","levels":["medium","high","max"]}
                ]
            },
            {"cli":"codex","version":"0.170.0","versionStatus":"supported","login":"loggedOut"},
            {
                "cli":"agy",
                "version":"1.5.16",
                "versionStatus":"supported",
                "login":"loggedIn",
                "models":[{"model":"model","levels":[]}]
            }
        ]),
        "{response}"
    );
    let raw = fs::read_to_string(remote.root().join("health-probes.jsonl")).unwrap();
    let probes: Vec<Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(probes.len(), 6, "{probes:?}");
    let probes_for = |cli: &str| -> Vec<&Value> {
        let rows: Vec<_> = probes.iter().filter(|p| p["cli"] == cli).collect();
        assert_eq!(rows.len(), 2, "{probes:?}");
        rows
    };
    for (cli, login_argv, env_key, expected) in [
        (
            "claude",
            json!(["auth", "status"]),
            "DISABLE_AUTOUPDATER",
            "1",
        ),
        (
            "agy",
            json!(["models"]),
            "AGY_CLI_DISABLE_AUTO_UPDATE",
            "true",
        ),
    ] {
        let rows = probes_for(cli);
        assert!(
            rows.iter().any(|p| p["argv"] == json!(["--version"])),
            "{rows:?}"
        );
        assert!(rows.iter().any(|p| p["argv"] == login_argv), "{rows:?}");
        for probe in rows {
            assert_eq!(probe["env"][env_key], expected, "{probe}");
        }
    }
    let codex_probes = probes_for("codex");
    assert!(
        codex_probes
            .iter()
            .any(|p| p["argv"].as_array().unwrap().contains(&json!("--version"))),
        "{codex_probes:?}"
    );
    assert!(
        codex_probes.iter().any(|p| {
            p["argv"]
                .as_array()
                .unwrap()
                .windows(2)
                .any(|pair| pair == [json!("login"), json!("status")])
        }),
        "{codex_probes:?}"
    );
    for probe in codex_probes {
        assert!(
            probe["argv"]
                .as_array()
                .unwrap()
                .windows(2)
                .any(|pair| pair == [json!("-c"), json!("check_for_update_on_startup=false")]),
            "{probe}"
        );
    }
    drop(reader);
    drop(_server);
    control.close().unwrap();
    remote.close().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn isolated_hc_registers_installs_checks_and_removes_a_linux_machine() {
    use troupe_testkit::HcSession;
    let control = HcSession::start().unwrap();
    let remote = HcSession::start().unwrap();
    write_ssh_bridge(&control, &remote);
    for (cli, version, logged) in [
        ("claude", "2.1.330", true),
        ("codex", "0.170.1", false),
        ("agy", "1.5.16", true),
    ] {
        fs::write(
            remote.root().join(format!("{cli}.json")),
            json!({"version":version,"logged_in":logged,
                "steps":[{"state":"idle"},{"capture_input":"manager-input"},{"state":"working"},{"wait_input":true}]
            }).to_string(),
        )
        .unwrap();
    }
    let dir = TempDir::new().unwrap();
    let artifact_dir = dir.path().join("bin");
    fs::create_dir(&artifact_dir).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), remote.root().join("fixture-trp"))
        .unwrap();
    fs::create_dir_all(remote.root().join("bin")).unwrap();
    script(
        &remote.root().join("bin/trp"),
        "#!/bin/sh\nexec \"$HOME/.local/bin/trp\" \"$@\"\n",
    );
    let fakes = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../testkit/fakes")
        .canonicalize()
        .unwrap();
    fs::write(
        remote.root().join(".profile"),
        format!("export PATH='{}':$PATH\n", fakes.display()),
    )
    .unwrap();
    script(
        &artifact_dir.join("trp-x86_64-unknown-linux-musl"),
        "#!/bin/sh\nexec \"$HOME/fixture-trp\" \"$@\"\n",
    );
    let _server = start_command(
        dir.path(),
        control
            .command(env!("CARGO_BIN_EXE_trp"))
            .env("TROUPE_TRP_BIN_DIR", &artifact_dir)
            .env("TROUPE_CLAUDE_BASELINE", "2.1.0")
            .env("TROUPE_DATA_DIR", dir.path())
            .arg("control"),
    );
    let mut reader = Client::connect(dir.path());
    reader.handshake("desktop", None);
    let response = reader.rpc(
        "machine.create",
        json!({"address":{"kind":"ssh","host":"worker"},
        "config":{"name":"Worker","canSleep":false}}),
    );
    let m = &response["result"];
    assert_eq!(m["setup"]["kind"], "confirmInstall", "{response}");
    assert_eq!(m["setup"]["tools"][0]["tool"], "trp");
    assert_eq!(m["cliHealth"][0]["versionStatus"], "supported", "{m}");
    assert_eq!(m["cliHealth"][0]["login"], "loggedIn");
    assert_eq!(m["cliHealth"][1]["login"], "loggedOut");
    assert_eq!(m["cliHealth"][2]["login"], "loggedIn");
    let registered = || {
        serde_json::from_slice::<Value>(
            &control
                .hc()
                .args(["machine", "ls"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()["machines"]
            .clone()
    };
    assert_eq!(registered()[0]["id"], m["hcMachineId"]);
    assert!(!remote.root().join(".local/bin/trp").exists());
    let alias = reader.rpc(
        "machine.create",
        json!({"address":{"kind":"ssh","host":"other-alias"},
        "config":{"name":"Duplicate alias","canSleep":false}}),
    );
    assert_eq!(alias["result"]["id"], m["id"], "{alias}");
    assert_eq!(registered().as_array().unwrap().len(), 1);
    let result = reader.rpc(
        "machine.install",
        json!({"machineId":m["id"],"tools":["trp"]}),
    );
    assert_eq!(result["result"]["setup"]["kind"], "ready", "{result}");
    let missing_config = json!({
        "name":"review",
        "roles":{"kind":"all"},
        "endpoint":{"kind":"stdio","command":"review-mcp","args":[]},
        "auth":{"kind":"pat","envNames":["REVIEW_PAT"],"credentialFiles":[{"machineId":"machine:other","path":"/machine/other.env"}]}
    });
    let plugin = reader.rpc("plugin.create", missing_config.clone());
    assert_eq!(
        plugin["result"]["missingMachines"],
        json!([m["id"]]),
        "{plugin}"
    );
    let mut configured = missing_config.clone();
    configured["auth"]["credentialFiles"] =
        json!([{"machineId":m["id"],"path":"/machine/worker.env"}]);
    let updated = reader.rpc(
        "plugin.update",
        json!({"id":plugin["result"]["id"],"config":configured}),
    );
    assert!(updated["result"]["missingMachines"].is_null(), "{updated}");
    let restored = reader.rpc(
        "plugin.update",
        json!({"id":plugin["result"]["id"],"config":missing_config}),
    );
    assert_eq!(
        restored["result"]["missingMachines"],
        json!([m["id"]]),
        "{restored}"
    );
    let login_tools = remote.root().join("login-tools");
    fs::create_dir(&login_tools).unwrap();
    fs::write(login_tools.join("gh"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::write(login_tools.join("glab"), "#!/bin/sh\nexit 1\n").unwrap();
    for tool in ["gh", "glab"] {
        fs::set_permissions(login_tools.join(tool), fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::OpenOptions::new()
        .append(true)
        .open(remote.root().join(".profile"))
        .unwrap()
        .write_all(b"export PATH=\"$HOME/login-tools:$PATH\"\n")
        .unwrap();
    let mut live_viewer = Client::connect(dir.path());
    live_viewer.handshake("live-viewer", None);
    live_viewer.rpc("events.resume", json!({}));
    let hosting = reader.rpc("machine.checkHosting", json!({"machineId":m["id"]}));
    assert_eq!(hosting["result"][0]["status"], "loggedIn", "{hosting}");
    assert_eq!(hosting["result"][1]["status"], "loggedOut", "{hosting}");
    let event = loop {
        let event = live_viewer.receive();
        if event["params"]["record"]["event"]["kind"] != "controlMachineChanged" {
            break event;
        }
    };
    assert_eq!(
        event["params"]["record"]["event"]["change"]["entity"]["value"]["toolHealth"],
        hosting["result"]
    );
    assert_eq!(
        reader.rpc("machine.list", json!({}))["result"][0]["toolHealth"],
        hosting["result"]
    );
    let mut viewer = Client::connect(dir.path());
    viewer.handshake("snapshot-viewer", None);
    assert_eq!(
        viewer.rpc("events.resume", json!({}))["result"]["snapshot"]["machines"][0]["toolHealth"],
        hosting["result"]
    );
    let cli = reader.call(
        "cliProfile.create",
        json!({"name":"Claude","cli":"claude","model":"fixture","flags":[]}),
        RPC_TIMEOUT,
    );
    fs::create_dir(remote.root().join("repo")).unwrap();
    let project = reader.call(
        "project.create",
        json!({"name":"sample","repository":"repo","integrationBranch":"integration","hostingUrl":"",
            "worktreeRoot":remote.root().join("trees"),"repositories":[{"machineId":m["id"],"path":remote.root().join("repo")}],
            "primaryMachineId":m["id"],"rules":"","prepareCommand":""}),
        RPC_TIMEOUT,
    );
    let team = reader.call(
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"RD","roles":[]}}),
        RPC_TIMEOUT,
    );
    let manager = reader.call(
        "manager.create",
        json!({"projectId":project["id"],"config":{"name":"manager","scope":"","defaultTeamId":team["id"],"cliOrder":[cli["id"]],"handbook":""}}),
        RPC_TIMEOUT,
    );
    let session = reader.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"remote"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        session["managerTerminal"]["machineId"], m["id"],
        "{session}"
    );
    reader.call(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"remote manager ready"}),
        RPC_TIMEOUT,
    );
    assert_eq!(
        fs::read_to_string(remote.root().join("manager-input"))
            .unwrap()
            .trim(),
        "remote manager ready"
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    assert!(
        remote
            .root()
            .join(reader.project_runs("sample"))
            .join(number)
            .is_dir()
    );
    let mut viewer = Client::connect(dir.path());
    viewer.handshake("viewer", None);
    let snapshot = viewer.rpc("events.resume", json!({}))["result"].clone();
    assert_eq!(snapshot["snapshot"]["sessions"][0]["id"], session["id"]);
    assert_eq!(snapshot["snapshot"]["machines"][0]["id"], m["id"]);
    reader.call(
        "session.delete",
        json!({"id":session["id"]}),
        reply_timeout("session.delete"),
    );
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO plugin_checks(plugin,machine,cli,config,result) VALUES(?,?,?,?,?)",
        rusqlite::params![
            "plugin:test",
            m["id"].as_str().unwrap(),
            "codex",
            "{}",
            "{}"
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO agy_registrations(machine,name) VALUES(?,?)",
        rusqlite::params![m["id"].as_str().unwrap(), "troupe-plugin-test"],
    )
    .unwrap();
    db.execute(
        "INSERT INTO codex_oauth_logins(core,plugin) VALUES(?,?)",
        rusqlite::params![m["hcMachineId"].as_str().unwrap(), "plugin:test"],
    )
    .unwrap();
    drop(db);
    let removed = reader.rpc("machine.delete", json!({"id":m["id"]}));
    assert_eq!(removed["result"]["paths"], json!([]), "{removed}");
    assert!(removed["result"].get("warning").is_none(), "{removed}");
    assert_eq!(registered(), json!([]));
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM plugin_checks WHERE machine=?",
            [m["id"].as_str().unwrap()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM agy_registrations WHERE machine=?",
            [m["id"].as_str().unwrap()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM codex_oauth_logins", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(_server);
    control.close().unwrap();
    remote.close().unwrap();
}

#[test]
fn test_model_checks_codex_profile_after_login_and_rejects_conflicts_before_exec() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let configs = home.join(".codex");
    fs::create_dir(&configs).unwrap();
    fs::write(configs.join("work.config.toml"), "model = 'custom'").unwrap();
    fs::write(configs.join("broken.config.toml"), "model = [").unwrap();
    script(
        &home.join("herdr-core"),
        r#"#!/bin/sh
case "$1 $2" in
  "--version "*) echo 'herdr-core 0.1.22' ;;
  "machine ls") echo '{"machines":[{"name":"worker","target":"worker","id":"worker-core","version":"0.1.22","session":"tp-machine-test","state":"connected"}]}' ;;
  "machine add") echo '{"name":"worker","target":"worker","id":"worker-core","version":"0.1.22","session":"tp-machine-test"}' ;;
  "exec --on")
    shift 6
    if [ "$#" -gt 4 ]; then touch "$HOME/test-exec"; fi
    exec "$@" ;;
  *) exit 2 ;;
esac
"#,
    );
    script(
        &home.join("codex"),
        r#"#!/usr/bin/env python3.11
import sys, tomllib
from pathlib import Path
home = Path.home()
args = sys.argv[3:]
assert sys.argv[1:3] == ["-c", "check_for_update_on_startup=false"]
if args == ["--version"]:
    print("0.178.0")
elif args == ["login", "status"]:
    print("Not logged in" if (home / "logout").exists() else "Logged in")
    if (home / "login-error").exists():
        sys.exit(1)
elif len(args) == 4 and args[0] == "-p" and args[2:] == ["mcp", "list"]:
    (home / "loaded").write_text(args[1])
    path = home / ".codex" / (args[1] + ".config.toml")
    if path.exists():
        tomllib.loads(path.read_text())
    print("private server details")
else:
    sys.exit(1)
"#,
    );
    for cli in ["claude", "agy", "trp"] {
        script(&home.join(cli), "#!/bin/sh\nexit 1\n");
    }
    let _server = start_command(
        home,
        command(home)
            .env("HOME", home)
            .env_remove("CODEX_HOME")
            .env("SHELL", "/bin/false")
            .env(
                "PATH",
                format!("{}:{}", home.display(), std::env::var("PATH").unwrap()),
            )
            .env("HC_SESSION", "tp-machine-test"),
    );
    let mut client = Client::connect(home);
    client.handshake("test-model", None);
    let m = client.rpc(
        "machine.create",
        json!({
            "address":{"kind":"ssh","host":"worker"},"config":{"name":"Worker","canSleep":false}
        }),
    );
    let id = &m["result"]["id"];
    assert_eq!(m["result"]["connection"], "online", "{m}");
    let mut test = |flags: Value| {
        client.rpc(
            "machine.testModel",
            json!({
                "machineId":id,"cli":"codex","model":"custom","reasoning":"high","flags":flags
            }),
        )
    };
    for (flags, flag) in [
        (json!(["-C", "/tmp"]), "-C"),
        (json!(["-p", "../bad"]), "-p"),
        (json!(["-p", "broken", "--profile=work"]), "--profile"),
        (json!(["--profile", "work", "-p=work"]), "-p"),
        (json!(["-pwork", "-p", "work"]), "-p"),
        (json!(["--profile=a.b"]), "--profile"),
    ] {
        let rejected = test(flags.clone());
        assert!(
            !home.join("test-exec").exists(),
            "Reject conflicting, invalid or duplicate launch flags {flags} before hc exec"
        );
        assert_eq!(rejected["error"]["code"], -32602, "{flags}: {rejected}");
        assert!(
            rejected["error"]["message"]
                .as_str()
                .unwrap()
                .contains(flag),
            "{rejected}"
        );
    }
    let loaded = home.join("loaded");
    let missing = test(json!(["--profile=missing"]));
    assert!(home.join("test-exec").exists());
    assert_eq!(missing["result"]["ok"], false, "{missing}");
    assert_eq!(
        missing["result"]["detail"],
        "codex profile missing not found"
    );
    fs::write(home.join("logout"), "").unwrap();
    let logged_out = test(json!(["-pwork"]));
    assert_eq!(logged_out["result"]["detail"], "codex is not logged in");
    fs::rename(home.join("logout"), home.join("login-error")).unwrap();
    let login_error = test(json!(["--profile", "work"]));
    assert_eq!(login_error["result"]["ok"], false, "{login_error}");
    assert!(!loaded.exists());
    fs::remove_file(home.join("login-error")).unwrap();
    let broken = test(json!(["-p=broken"]));
    assert_eq!(broken["result"]["ok"], false, "{broken}");
    assert_eq!(
        broken["result"]["detail"],
        "codex profile broken failed to load"
    );
    assert_eq!(fs::read_to_string(&loaded).unwrap(), "broken");
    let ready = test(json!(["--verbose", "-p", "work"]));
    assert_eq!(ready["result"]["ok"], true, "{ready}");
    assert_eq!(
        ready["result"]["detail"],
        "codex 0.178.0 ready (profile: work) (reasoning: high)"
    );
    assert_eq!(fs::read_to_string(loaded).unwrap(), "work");
}

#[test]
fn machine_list_ssh_config_and_test_model_rpcs() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(home.join(".ssh")).unwrap();
    fs::write(
        home.join(".ssh/config"),
        "Host *\n  IdentityFile ~/.ssh/id_secret\nHost gpu-box\n  HostName 10.0.0.10\n  User dev\nMatch host internal\n  HostName 10.0.0.99\n",
    )
    .unwrap();
    script(
        &dir.path().join("herdr-core"),
        r#"#!/bin/sh
case "$1 $2" in
  "--version "*) echo 'herdr-core 0.1.22' ;;
  "machine ls") echo '{"machines":[{"name":"worker","target":"worker","id":"worker-core","version":"0.1.22","session":"tp-machine-rpc","state":"connected"}]}' ;;
  "machine add")
    case " $* " in
      *" offline-box "*) echo '{"error":{"kind":"hc_missing","message":"no hc"}}' >&2; exit 1 ;;
      *) echo '{"name":"worker","target":"worker","id":"worker-core","version":"0.1.22","session":"tp-machine-rpc"}' ;;
    esac
    ;;
  "exec --on")
    shift 5
    if [ "$1" = "--" ]; then shift; fi
    exec "$@"
    ;;
  *) exit 2 ;;
esac
"#,
    );
    script(
        &dir.path().join("trp"),
        &format!("#!/bin/sh\necho 'trp {}'\n", env!("CARGO_PKG_VERSION")),
    );
    script(
        &dir.path().join("claude"),
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '2.1.331'; exit 0; fi\necho '{\"loggedIn\":true}'\n",
    );
    script(
        &dir.path().join("codex"),
        "#!/bin/sh\ncase \" $* \" in\n  *' --version '*) echo 'codex-cli 0.170.0' ;;\n  *' login status '*) echo 'Logged in' >&2 ;;\nesac\n",
    );
    script(
        &dir.path().join("agy"),
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '1.5.16'; exit 0; fi\nprintf 'gemini-4-neon-high\\tGemini 4 Neon (High)\\n'\n",
    );
    let _server = start_command(
        dir.path(),
        command(dir.path())
            .env("HOME", &home)
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    dir.path().display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .env("HC_SESSION", "tp-machine-rpc"),
    );
    let mut reader = Client::connect(dir.path());
    reader.handshake("rpc-client", None);

    let ssh_hosts = reader.rpc("machine.listSshConfig", json!({}))["result"].clone();
    assert_eq!(
        ssh_hosts,
        json!([{"host":"gpu-box","hostname":"10.0.0.10","user":"dev"}])
    );

    fs::remove_file(home.join(".ssh/config")).unwrap();
    let empty_hosts = reader.rpc("machine.listSshConfig", json!({}))["result"].clone();
    assert_eq!(empty_hosts, json!([]));

    let m = reader.rpc(
        "machine.create",
        json!({"address":{"kind":"ssh","host":"worker"},"config":{"name":"Worker","canSleep":false}}),
    )["result"]
        .clone();
    assert_eq!(m["connection"], "online", "{m}");

    let claude_ok = reader.rpc(
        "machine.testModel",
        json!({"machineId":m["id"],"cli":"claude","model":"claude-opus-4-6","reasoning":"max"}),
    )["result"]
        .clone();
    assert_eq!(claude_ok["ok"], true, "{claude_ok}");

    let codex_ok = reader.rpc(
        "machine.testModel",
        json!({"machineId":m["id"],"cli":"codex","model":"gpt-5.4","reasoning":"high"}),
    )["result"]
        .clone();
    assert_eq!(codex_ok["ok"], true, "{codex_ok}");
    assert!(codex_ok["latencyMs"].is_u64(), "{codex_ok}");

    let offline = reader.rpc(
        "machine.create",
        json!({"address":{"kind":"ssh","host":"offline-box"},"config":{"name":"Offline","canSleep":false}}),
    )["result"]
        .clone();
    assert_eq!(offline["connection"], "offline", "{offline}");
    let offline_err = reader.rpc(
        "machine.testModel",
        json!({"machineId":offline["id"],"cli":"codex","model":"gpt-5.4","reasoning":null}),
    );
    assert_eq!(offline_err["error"]["code"], -32602, "{offline_err}");

    let agy_ok = reader.rpc(
        "machine.testModel",
        json!({"machineId":m["id"],"cli":"agy","model":"gemini-4-neon-high","reasoning":null}),
    )["result"]
        .clone();
    assert_eq!(agy_ok["ok"], true, "{agy_ok}");

    let agy_missing = reader.rpc(
        "machine.testModel",
        json!({"machineId":m["id"],"cli":"agy","model":"nonexistent-model","reasoning":null}),
    )["result"]
        .clone();
    assert_eq!(agy_missing["ok"], false, "{agy_missing}");

    let bad_model = reader.rpc(
        "machine.testModel",
        json!({"machineId":m["id"],"cli":"codex","model":"","reasoning":null}),
    );
    assert_eq!(bad_model["error"]["code"], -32602, "{bad_model}");

    let unknown_machine = reader.rpc(
        "machine.testModel",
        json!({"machineId":"machine:missing","cli":"codex","model":"gpt-5.4","reasoning":null}),
    );
    assert_eq!(
        unknown_machine["error"]["code"], -32602,
        "{unknown_machine}"
    );
}

#[test]
fn cache_binary_for_connected_build_selects_the_matching_tag_and_verifies_bytes() {
    use sha2::{Digest, Sha256};
    use std::process::Command;

    let root = TempDir::new().unwrap();
    let trp = env!("CARGO_BIN_EXE_trp");
    let build = Command::new(trp).arg("--build-info").output().unwrap();
    let info: Value = serde_json::from_slice(&build.stdout).unwrap();
    let contract = info["contractVersion"]
        .as_str()
        .unwrap()
        .trim_start_matches("sha256:");
    let name = "trp-aarch64-apple-darwin";
    let flat = b"unversioned local override";
    fs::write(root.path().join(name), flat).unwrap();
    let local = Command::new(trp)
        .env("TROUPE_TRP_BIN_DIR", root.path())
        .env("TROUPE_TRP_RELEASE_BASE_URL", "http://127.0.0.1:1")
        .args(["machine", "binary", "aarch64-apple-darwin"])
        .output()
        .unwrap();
    assert!(local.status.success());
    assert_eq!(local.stdout, flat);
    let fetch = |fingerprint: &str| {
        Command::new(trp)
            .env("TROUPE_TRP_BIN_DIR", root.path())
            .env("TROUPE_TRP_RELEASE_BASE_URL", "http://127.0.0.1:1")
            .args([
                "machine",
                "binary",
                "aarch64-apple-darwin",
                "--for-build",
                fingerprint,
            ])
            .output()
            .unwrap()
    };
    for (channel, tag) in [("dev", "trp-dev-112233445566"), ("beta", "v1.0.0-beta.3")] {
        let dir = root.path().join(tag);
        fs::create_dir_all(&dir).unwrap();
        let bytes = tag.as_bytes();
        fs::write(dir.join(name), bytes).unwrap();
        fs::write(
            dir.join("SHA256SUMS"),
            format!("{:x}  {name}\n", Sha256::digest(bytes)),
        )
        .unwrap();
        let version = format!("1.0.0-beta.3+112233445566.{channel}.{contract}");
        let result = fetch(&version);
        assert!(result.status.success());
        assert_eq!(
            result.stdout, bytes,
            "--for-build must ignore the unversioned flat override and verify the requested tag"
        );
        assert!(!fetch(&version.replace(contract, "wrong")).status.success());
        fs::write(dir.join(name), b"tampered").unwrap();
        let rejected = fetch(&version);
        assert!(!rejected.status.success() && rejected.stdout.is_empty());
    }
}

#[test]
fn cache_binary_checks_input_and_merges_only_the_requested_target() {
    use sha2::{Digest, Sha256};
    use std::process::Command;

    let root = TempDir::new().unwrap();
    let cache = root.path().join("bin");
    let input = root.path().join("input");
    let trp = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_trp"));
        cmd.env("TROUPE_TRP_BIN_DIR", &cache)
            .env("TROUPE_TRP_RELEASE_BASE_URL", "http://127.0.0.1:1");
        cmd
    };
    let version = trp().arg("--version").output().unwrap().stdout;
    let native = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        _ => return,
    };
    let other = if native == "aarch64-apple-darwin" {
        "x86_64-unknown-linux-musl"
    } else {
        "aarch64-apple-darwin"
    };
    let script = format!(
        "#!/bin/sh\ntest \"$1\" = --version || exit 1\necho '{}'\n",
        String::from_utf8(version).unwrap().trim()
    );
    let digest = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
    let upload = |target: &str, hash: &str, bytes: &[u8]| {
        fs::write(&input, bytes).unwrap();
        trp()
            .args(["machine", "cache-binary", target, hash])
            .stdin(fs::File::open(&input).unwrap())
            .output()
            .unwrap()
    };
    let good = script.as_bytes();
    let hash = digest(good);
    for (target, sha) in [
        ("../escape", hash.clone()),
        (native, hash.to_uppercase()),
        (native, "a".repeat(63)),
        (native, "g".repeat(64)),
    ] {
        let result = upload(target, &sha, good);
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(if target == native {
                "SHA-256"
            } else {
                "platform"
            })
        );
    }
    assert!(!cache.exists());
    for (target, bytes) in [
        (other, b"old".as_slice()),
        (native, good),
        (other, b"updated"),
    ] {
        let result = upload(target, &digest(bytes), bytes);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let tag = if env!("TROUPE_BUILD_CHANNEL") == "dev" {
        format!("trp-dev-{}", env!("TROUPE_BUILD_COMMIT"))
    } else {
        format!("v{}", env!("CARGO_PKG_VERSION"))
    };
    let dir = cache.join(tag);
    let sums = fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
    assert_eq!(sums.lines().count(), 2);
    let oversized = fs::File::create(&input).unwrap();
    oversized.set_len(128 * 1024 * 1024 + 1).unwrap();
    let result = trp()
        .args(["machine", "cache-binary", native, &hash])
        .stdin(fs::File::open(&input).unwrap())
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("128 MiB"));
    let wrong = b"#!/bin/sh\necho 'trp 0.0.0'\n";
    for (sha, bytes, reason) in [
        (&hash, wrong.as_slice(), "SHA-256"),
        (&digest(wrong), wrong, "fingerprint"),
        (&digest(b""), b"", "empty"),
    ] {
        let result = upload(native, sha, bytes);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(reason));
        assert_eq!(fs::read_to_string(dir.join("SHA256SUMS")).unwrap(), sums);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 2);
    }
    for (target, bytes) in [(native, good), (other, b"updated")] {
        let path = dir.join(format!("trp-{target}"));
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let read = trp().args(["machine", "binary", target]).output().unwrap();
        assert!(read.status.success());
        assert_eq!(read.stdout, bytes);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn release_install_requires_consent_verifies_all_targets_and_repairs_drift_offline() {
    use sha2::Digest;
    use std::{
        io::{BufRead, BufReader},
        os::{
            fd::OwnedFd,
            unix::{fs::MetadataExt, net::UnixStream},
        },
        process::{Command, Stdio},
    };
    use troupe_testkit::HcSession;

    let remote = HcSession::start().unwrap();
    let control = HcSession::start().unwrap();
    write_ssh_bridge(&control, &remote);
    let dir = control.root().join("data");
    let release = control.root().join("release");
    fs::create_dir_all(&dir).unwrap();
    let version = String::from_utf8(
        Command::new(env!("CARGO_BIN_EXE_trp"))
            .arg("--version")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let version = version.trim().strip_prefix("trp ").unwrap();
    let (semver, fingerprint) = version
        .split_once('+')
        .expect("trp --version includes its build fingerprint");
    let mut parts = fingerprint.split('.');
    let commit = parts.next().unwrap();
    let channel = parts.next().unwrap();
    let tag = format!("trp-{channel}-{commit}");
    let assets = release.join(&tag);
    fs::create_dir_all(&assets).unwrap();
    let platforms = [
        ("Linux x86_64", "x86_64-unknown-linux-musl"),
        ("Linux aarch64", "aarch64-unknown-linux-musl"),
        ("Darwin arm64", "aarch64-apple-darwin"),
        ("Darwin x86_64", "x86_64-apple-darwin"),
    ];
    let mut sums = Vec::new();
    for (_, target) in platforms {
        let name = format!("trp-{target}");
        script(
            &assets.join(&name),
            &format!("#!/bin/sh\n# {target}\necho 'trp {version}'\n"),
        );
        if target == "aarch64-unknown-linux-musl" {
            let mut large = fs::OpenOptions::new()
                .append(true)
                .open(assets.join(&name))
                .unwrap();
            large.write_all(b"exit 0\n").unwrap();
            large.set_len(9 * 1024 * 1024).unwrap();
        }
        sums.extend(
            Command::new("sha256sum")
                .current_dir(&assets)
                .arg(&name)
                .output()
                .unwrap()
                .stdout,
        );
    }
    fs::write(assets.join("SHA256SUMS"), &sums).unwrap();
    let first = assets.join("trp-x86_64-unknown-linux-musl");
    let intact = fs::read(&first).unwrap();
    fs::write(&first, b"damaged in transit").unwrap();
    let (ready, output) = UnixStream::pair().unwrap();
    ready
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let http = Process::spawn(
        control
            .command("python3.11")
            .args([
                "-c",
                r#"from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
with ThreadingHTTPServer(("127.0.0.1", 0), SimpleHTTPRequestHandler) as server:
    print(server.server_port, flush=True)
    server.serve_forever()
"#,
            ])
            .current_dir(&release)
            .stdout(Stdio::from(OwnedFd::from(output))),
    )
    .expect("start the Release HTTP fixture");
    let mut port = String::new();
    let received = BufReader::new(ready)
        .read_line(&mut port)
        .expect("read the bound port from the Release HTTP fixture");
    assert!(
        received > 0,
        "Release HTTP fixture exited before reporting its port"
    );
    let port: u16 = port.trim_end().parse().expect("valid Release HTTP port");
    let platform_file = remote.root().join("platform");
    fs::create_dir_all(remote.root().join("bin")).unwrap();
    script(
        &remote.root().join("bin/uname"),
        "#!/bin/sh\nif [ \"$1\" = -sm ]; then cat \"$HOME/platform\"; else exec /usr/bin/uname \"$@\"; fi\n",
    );
    script(
        &remote.root().join("bin/trp"),
        "#!/bin/sh\nexec \"$HOME/.local/bin/trp\" \"$@\"\n",
    );
    fs::write(&platform_file, platforms[0].0).unwrap();
    let installed = remote.root().join(".local/bin/trp");
    let cache = control.root().join("cache");
    let start_control = || {
        let mut cmd = control.command(env!("CARGO_BIN_EXE_trp"));
        start_command(
            &dir,
            cmd.env("TROUPE_TRP_BIN_DIR", &cache)
                .env(
                    "TROUPE_TRP_RELEASE_BASE_URL",
                    format!("http://127.0.0.1:{port}"),
                )
                .env("TROUPE_DATA_DIR", &dir)
                .env("TROUPE_CONFIG_DIR", control.root().join("config/troupe"))
                .arg("control"),
        )
    };
    let server = start_control();
    let mut reader = Client::connect(&dir);
    reader.handshake("release-test", None);
    let initial = reader.rpc("machine.create", json!({"address":{"kind":"ssh","host":"worker"},"config":{"name":"Worker","canSleep":false}}));
    let id = &initial["result"]["id"];
    let check = json!({"id":id});
    let pending = reader.rpc("machine.check", check.clone());
    assert_eq!(
        pending["result"]["setup"]["kind"], "confirmInstall",
        "{pending}"
    );
    assert!(!installed.exists() && !cache.exists());
    let rejected = reader.rpc("machine.install", json!({"machineId":id,"tools":["trp"]}));
    assert_eq!(rejected["result"]["connection"], "online", "{rejected}");
    assert!(
        rejected["result"]["setup"]["message"]
            .as_str()
            .unwrap()
            .contains("SHA-256"),
        "{rejected}"
    );
    assert!(!installed.exists());
    let term = remote
        .hc()
        .args(["run", "--bg", "--", "sleep", "120"])
        .output()
        .unwrap();
    assert!(
        term.status.success(),
        "{}",
        String::from_utf8_lossy(&term.stderr)
    );
    let term: Value = serde_json::from_slice(&term.stdout).unwrap();
    let address = term["address"].as_str().unwrap();
    let running_pid = || {
        let result = remote.hc().args(["get", address]).output().unwrap();
        let row: Value = serde_json::from_slice(&result.stdout).unwrap();
        row["pid"].as_u64().unwrap()
    };
    let pid = running_pid();
    fs::write(first, intact).unwrap();
    for (platform, target) in platforms {
        fs::write(&platform_file, platform).unwrap();
        let stale = format!("#!/bin/sh\necho 'trp {semver}+0123456789ab.dev.old'\n");
        fs::create_dir_all(installed.parent().unwrap()).unwrap();
        script(&installed, &stale);
        let old = fs::File::open(&installed).unwrap();
        let repaired = reader.rpc("machine.check", check.clone());
        assert_eq!(repaired["result"]["setup"]["kind"], "ready", "{repaired}");
        assert_eq!(repaired["result"]["trpVersion"], version);
        assert_ne!(
            old.metadata().unwrap().ino(),
            fs::metadata(&installed).unwrap().ino()
        );
        assert_eq!(
            fs::read(&installed).unwrap(),
            fs::read(assets.join(format!("trp-{target}"))).unwrap()
        );
    }
    drop(http);
    fs::remove_dir_all(&cache).unwrap();
    let old_build = b"#!/bin/sh\necho 'trp 0.1.0'\n";
    fs::write(&installed, old_build).unwrap();
    let offline = reader.rpc("machine.check", check.clone());
    assert_eq!(offline["result"]["setup"]["kind"], "failed", "{offline}");
    assert!(
        offline["result"]["setup"]["message"]
            .as_str()
            .unwrap()
            .contains("could not download trp-x86_64-apple-darwin"),
        "{offline}"
    );
    assert_eq!(fs::read(&installed).unwrap(), old_build);
    let asset = assets.join("trp-x86_64-apple-darwin");
    let hash = sha2::Sha256::digest(fs::read(&asset).unwrap());
    let warm = control
        .command(env!("CARGO_BIN_EXE_trp"))
        .env("TROUPE_TRP_BIN_DIR", &cache)
        .args([
            "machine",
            "cache-binary",
            "x86_64-apple-darwin",
            &format!("{hash:x}"),
        ])
        .stdin(fs::File::open(&asset).unwrap())
        .output()
        .unwrap();
    assert!(
        warm.status.success(),
        "{}",
        String::from_utf8_lossy(&warm.stderr)
    );
    let retried = reader.rpc("machine.check", check.clone());
    assert_eq!(retried["result"]["setup"]["kind"], "ready", "{retried}");
    assert_eq!(retried["result"]["trpVersion"], version);
    assert_eq!(fs::read(&installed).unwrap(), fs::read(&asset).unwrap());
    let invalid = cache.join("trp-x86_64-apple-darwin");
    fs::write(&invalid, b"invalid executable").unwrap();
    fs::write(&installed, old_build).unwrap();
    let declined = reader.rpc("machine.check", check.clone());
    assert_eq!(declined["result"]["setup"]["kind"], "failed", "{declined}");
    assert_eq!(declined["result"]["trpVersion"], "0.1.0");
    assert_eq!(fs::read(&installed).unwrap(), old_build);
    fs::remove_file(invalid).unwrap();
    drop(reader);
    drop(server);
    let _server = start_control();
    let mut reader = Client::connect(&dir);
    reader.handshake("release-test", None);
    let start = Instant::now();
    while reader.rpc("machine.get", check.clone())["result"]["setup"]["kind"] != "ready" {
        assert!(
            start.elapsed() < Duration::from_secs(25),
            "background Machine upgrade did not finish"
        );
        troupe_testkit::blocking_sleep(Duration::from_millis(100));
    }
    assert_eq!(running_pid(), pid);
    let cached = reader.rpc("machine.get", check);
    assert_eq!(cached["result"]["setup"]["kind"], "ready", "{cached}");
    assert_eq!(
        fs::read(&installed).unwrap(),
        fs::read(assets.join("trp-x86_64-apple-darwin")).unwrap()
    );
}
