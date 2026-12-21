#![cfg(target_os = "linux")]

use anyhow::Result;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::net::UnixStream,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use troupe_testkit::HcSession;

const TRP: &str = env!("CARGO_BIN_EXE_trp");

#[test]
fn offline_report_exits_even_when_cli_keeps_stdin_open() -> Result<()> {
    let root = tempfile::tempdir()?;
    let socket = root.path().join("absent.sock");
    let start = Instant::now();
    let mut process = Command::new(TRP)
        .env_clear()
        .env("HOME", root.path())
        .env("HC_SOCKET", &socket)
        .env("HC_SESSION", "tp-offline")
        .env("TROUPE_PANE", "abc")
        .env("TROUPE_TOKEN", "fixture")
        .arg("hook")
        .stdin(Stdio::piped())
        .spawn()?;
    let _open = process.stdin.take();
    loop {
        if let Some(status) = process.try_wait()? {
            assert!(status.success());
            break;
        }
        if start.elapsed() >= Duration::from_millis(500) {
            process.kill()?;
            process.wait()?;
            panic!("hook exceeded 500 ms");
        }
        troupe_testkit::blocking_sleep(Duration::from_millis(2));
    }
    let cause = UnixStream::connect(socket).unwrap_err();
    let log = fs::read_to_string(root.path().join(".local/state/troupe/trp.log"))?;
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.contains(&format!("connect to hc: {cause}")), "{log}");
    Ok(())
}

use rusqlite::Connection;
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::Child,
};
use troupe_contract::ids::{PaneId, SessionId, ShortId};
use trp::channels::{self, Owner};

struct Control(Child);
impl Drop for Control {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn until(mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "condition timed out"
        );
        troupe_testkit::blocking_sleep(Duration::from_millis(10));
    }
}
fn control(core: &HcSession, socket: &Path) -> Result<(Control, Connection)> {
    control_at(core, socket, &core.root().join("control-data"))
}
fn control_at(core: &HcSession, socket: &Path, data: &Path) -> Result<(Control, Connection)> {
    let bin = core.root().join("bin");
    fs::create_dir_all(&bin)?;
    if !bin.join("trp").try_exists()? {
        std::os::unix::fs::symlink(TRP, bin.join("trp"))?;
    }
    let server = Control(
        core.command(TRP)
            .arg("control")
            .env("TROUPE_DATA_DIR", data)
            .env("TROUPE_CONFIG_DIR", data.join("config"))
            .env("HC_SOCKET", socket)
            .spawn()?,
    );
    until(|| UnixStream::connect(data.join("control.sock")).is_ok());
    Ok((server, Connection::open(data.join("state.sqlite3"))?))
}
type Launch = [(&'static str, String); 3];
fn launch(db: &mut Connection, owner: Owner<'_>, on: Option<&str>) -> Result<(ShortId, Launch)> {
    let tx = db.transaction()?;
    let short = channels::allocate(&tx, owner)?;
    let env = channels::launch(&tx, &short, on)?;
    tx.commit()?;
    Ok((short, env))
}
fn run_hook(core: &HcSession, env: &[(&str, String)], input: Value) -> Result<()> {
    let mut child = core
        .command(TRP)
        .envs(env.iter().cloned())
        .arg("hook")
        .stdin(Stdio::piped())
        .spawn()?;
    serde_json::to_writer(child.stdin.take().unwrap(), &input)?;
    assert!(child.wait()?.success());
    Ok(())
}
fn rpc(socket: &Path, method: &str, params: Value) -> Result<Value> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    writeln!(
        stream,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
    )?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    let res: Value = serde_json::from_str(&line)?;
    assert!(res.get("error").is_none(), "hc {method} failed");
    Ok(res["result"].clone())
}
fn control_id(db: &Connection) -> String {
    db.query_row("SELECT id FROM control_identity", [], |row| row.get(0))
        .unwrap()
}
fn doc(core: &HcSession, db: &Connection, id: &ShortId, suffix: char) -> Result<Value> {
    read_doc(core, &format!("trp.{}.{}.{suffix}", control_id(db), id.0))
}
fn read_doc(core: &HcSession, name: &str) -> Result<Value> {
    rpc(&core.socket(), "doc.get", json!({"name":name}))
}
fn version(core: &HcSession, env: &Launch) -> Result<()> {
    let out = core
        .command(TRP)
        .envs(env.clone())
        .arg("version")
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(result["controlVersion"], env!("CARGO_PKG_VERSION"));
    Ok(())
}
#[test]
fn controllers_sharing_one_machine_deliver_and_retire_independently() -> Result<()> {
    let core = HcSession::start()?;
    let (_first, mut first_db) = control(&core, &core.socket())?;
    let (_second, mut second_db) = control_at(&core, &core.socket(), &core.root().join("second"))?;
    let owner = SessionId("session:first".to_owned());
    let (first, first_env) = launch(&mut first_db, Owner::Manager(&owner), None)?;
    let (second, second_env) = launch(&mut second_db, Owner::Manager(&owner), None)?;
    assert_eq!(first.0, "b");
    assert_eq!(second.0, "b");
    assert_ne!(control_id(&first_db), control_id(&second_db));
    for (env, message) in [(&first_env, "first"), (&second_env, "second")] {
        run_hook(
            &core,
            env,
            json!({"hook_event_name":"Stop", "last_assistant_message":message}),
        )?;
    }
    until(|| {
        [
            (&first_db, &first, "first"),
            (&second_db, &second, "second"),
        ]
        .iter()
        .all(|(db, id, text)| {
            let reports = channels::reports(db, id).unwrap();
            reports.len() == 1 && reports[0].data["last_assistant_message"] == *text
        })
    });
    let tx = first_db.transaction()?;
    channels::remove(&tx, &first)?;
    tx.commit()?;
    until(|| doc(&core, &first_db, &first, 'h').unwrap()["value"].is_null());
    version(&core, &second_env)?;
    assert_eq!(
        doc(&core, &second_db, &second, 'h')?["value"][0]["data"]["last_assistant_message"],
        "second"
    );
    Ok(())
}

#[test]
fn three_simultaneous_cli_hooks_arrive_and_old_launch_is_rejected() -> Result<()> {
    let core = HcSession::start()?;
    let (_control, mut db) = control(&core, &core.socket())?;
    let pane = PaneId("pane:worker".into());
    let (id, old) = launch(&mut db, Owner::Pane(&pane), None)?;
    let script = core.root().join("codex.json");
    fs::write(script, r#"{"steps":[{"hook":"SessionStart"}]}"#)?;
    let arg =
        format!(r#"hooks.SessionStart=[{{hooks=[{{type="command",command="'{TRP}' hook"}}]}}]"#);
    let mut children = Vec::new();
    for _ in 0..3 {
        children.push(
            core.command("codex")
                .args(["-c", &arg])
                .envs(old.clone())
                .spawn()?,
        );
    }
    for mut child in children {
        assert!(child.wait()?.success());
    }
    until(|| channels::reports(&db, &id).unwrap().len() == 3);
    let reports = channels::reports(&db, &id)?;
    let sessions: std::collections::HashSet<_> = reports
        .iter()
        .map(|r| r.data["session_id"].as_str().unwrap())
        .collect();
    assert_eq!(sessions.len(), 3);
    assert!(
        reports
            .iter()
            .all(|r| r.data.get("cwd").is_none() && r.kind == "hook")
    );
    let (same, new) = launch(&mut db, Owner::Pane(&pane), None)?;
    assert_eq!(same.0, id.0);
    assert!(old[1].1 != new[1].1);
    run_hook(
        &core,
        &old,
        json!({"hook_event_name":"Stop","last_assistant_message":"stale"}),
    )?;
    run_hook(
        &core,
        &new,
        json!({"hook_event_name":"Stop","last_assistant_message":"current"}),
    )?;
    until(|| {
        channels::reports(&db, &id)
            .unwrap()
            .last()
            .is_some_and(|r| r.data["last_assistant_message"] == "current")
    });
    assert_eq!(channels::reports(&db, &id)?.len(), 1);
    drop(_control);
    core.close()?;
    Ok(())
}
#[test]
fn remote_manager_recovers_commands_written_during_disconnect() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let link = local.add_remote("worker", &remote)?;
    let (_server, mut db) = control(&local, &local.socket())?;
    let (id, env) = launch(
        &mut db,
        Owner::Manager(&SessionId("session:m".into())),
        Some("worker"),
    )?;
    version(&remote, &env)?;
    drop(link);
    let pending = remote
        .command(TRP)
        .envs(env.clone())
        .arg("version")
        .stdout(Stdio::piped())
        .spawn()?;
    until(|| doc(&remote, &db, &id, 'c').unwrap()["version"] == 2);
    assert_eq!(doc(&remote, &db, &id, 'r')?["version"], 1);
    let _link = local.add_remote("worker", &remote)?;
    let out = pending.wait_with_output()?;
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout)?["controlVersion"],
        env!("CARGO_PKG_VERSION")
    );
    drop(_server);
    drop(_link);
    remote.close()?;
    local.close()?;
    Ok(())
}
#[test]
fn hundred_requests_share_the_same_names_across_relaunch_and_clear_on_removal() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut db) = control(&core, &core.socket())?;
    let pane = PaneId("pane:worker".into());
    let (id, env) = launch(&mut db, Owner::Pane(&pane), None)?;
    run_hook(&core, &env, json!({"hook_event_name":"SessionStart"}))?;
    for _ in 0..100 {
        version(&core, &env)?;
    }
    let r = doc(&core, &db, &id, 'r')?;
    assert_eq!(r["version"], 100);
    assert_eq!(r["value"].as_array().unwrap().len(), 20);
    assert_eq!(r["value"][0]["seq"], 81);
    let (same, new) = launch(&mut db, Owner::Pane(&pane), None)?;
    assert_eq!(id.0, same.0);
    version(&core, &new)?;
    let observed: Value = serde_json::from_slice(&fs::read(
        core.root()
            .join("state/herdr-core")
            .join(core.name())
            .join("docs.json"),
    )?)?;
    assert_eq!(observed.as_object().unwrap().len(), 3);
    let (manager, _) = launch(&mut db, Owner::Manager(&SessionId(pane.0.clone())), None)?;
    assert_ne!(manager.0, id.0);
    let tx = db.transaction()?;
    channels::remove(&tx, &id)?;
    tx.commit()?;
    until(|| {
        ['h', 'c', 'r']
            .iter()
            .all(|&suffix| doc(&core, &db, &id, suffix).unwrap()["value"].is_null())
    });
    drop(_server);
    core.close()?;
    Ok(())
}
#[test]
fn only_command_output_is_truncated_and_oversized_hook_is_a_marker() -> Result<()> {
    let core = HcSession::start()?;
    let env = [
        ("TROUPE_PANE", "test".to_owned()),
        ("TROUPE_TOKEN", "fixture".to_owned()),
    ];
    run_hook(
        &core,
        &env,
        json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"pwd","private":"drop"},"tool_response":{"stdout":"€".repeat(2000),"stderr":"끝"},"cwd":"drop"}),
    )?;
    let h = read_doc(&core, "trp.test.h")?;
    let data = &h["value"][0]["data"];
    assert_eq!(data["command"], "pwd");
    let output = data["output"].as_str().unwrap();
    assert!(output.len() <= 4096 && output.len() > 4092 && output.ends_with("끝"));
    assert!(data.get("cwd").is_none() && data.get("tool_input").is_none());
    run_hook(
        &core,
        &env,
        json!({"hook_event_name":"Stop","last_assistant_message":"x".repeat(32768)}),
    )?;
    assert_eq!(
        read_doc(&core, "trp.test.h")?["value"][1]["data"],
        "New content"
    );
    run_hook(
        &core,
        &env,
        json!({"hook_event_name":"PostToolUse","tool_name":"request_user_input_async","tool_response":"private answer"}),
    )?;
    assert!(
        read_doc(&core, "trp.test.h")?["value"][2]["data"]
            .get("output")
            .is_none()
    );
    run_hook(
        &core,
        &env,
        json!({"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"€".repeat(2000),"description":"drop"},"permission_suggestions":[]}),
    )?;
    let data = &read_doc(&core, "trp.test.h")?["value"][3]["data"];
    assert_eq!(data["tool_name"], "Bash");
    let command = data["command"].as_str().unwrap();
    assert!(command.len() <= 4096 && command.len() > 4092 && command.starts_with('€'));
    assert!(data.get("tool_input").is_none() && data.get("permission_suggestions").is_none());
    run_hook(
        &core,
        &env,
        json!({"hook_event_name":"SessionStart","session_id":"s","source":"resume","model":"m"}),
    )?;
    assert_eq!(
        read_doc(&core, "trp.test.h")?["value"][4]["data"]["source"],
        "resume"
    );
    core.close()?;
    Ok(())
}

fn proxy(core: &HcSession, mode: &str) -> Result<(Control, std::path::PathBuf)> {
    let path = core.root().join("proxy.sock");
    let child = Control(
        core.command("python3.11")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/support/doc_proxy.py"
            ))
            .arg(&path)
            .arg(core.socket())
            .arg(mode)
            .spawn()?,
    );
    until(|| path.exists());
    Ok((child, path))
}
#[test]
fn remote_reply_precedes_subscription_and_unavailable_after_commit_writes_once() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _link = local.add_remote("worker", &remote)?;
    let (_control_proxy, control_socket) = proxy(&local, "unavailable")?;
    let (_server, mut db) = control(&local, &control_socket)?;
    let (id, env) = launch(
        &mut db,
        Owner::Pane(&PaneId("pane:concurrent".into())),
        Some("worker"),
    )?;
    let (_cli_proxy, client_socket) = proxy(&remote, "early")?;
    let result = remote
        .command(TRP)
        .envs(env)
        .env("HC_SOCKET", &client_socket)
        .arg("version")
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout)?["controlVersion"],
        env!("CARGO_PKG_VERSION")
    );
    let control_trace = control_socket.with_extension("sock.trace");
    until(|| control_trace.exists());
    assert_eq!(fs::read_to_string(control_trace)?, "lost acknowledgement");
    let client_trace = client_socket.with_extension("sock.trace");
    until(|| client_trace.exists());
    assert_eq!(
        fs::read_to_string(client_trace)?,
        "reply preceded subscription"
    );
    let r = doc(&remote, &db, &id, 'r')?;
    assert_eq!(r["version"], 1);
    assert_eq!(r["value"].as_array().unwrap().len(), 1);
    drop(_cli_proxy);
    drop(_server);
    drop(_control_proxy);
    drop(_link);
    remote.close()?;
    local.close()?;
    Ok(())
}
#[test]
fn twenty_pending_commands_get_individual_replies_and_reject_the_twenty_first() -> Result<()> {
    let core = HcSession::start()?;
    let (server, mut db) = control(&core, &core.socket())?;
    let (id, env) = launch(&mut db, Owner::Pane(&PaneId("pane:busy".into())), None)?;
    drop(server);
    let mut pending = Vec::new();
    for _ in 0..20 {
        pending.push(
            core.command(TRP)
                .envs(env.clone())
                .arg("version")
                .stdout(Stdio::piped())
                .spawn()?,
        );
    }
    until(|| doc(&core, &db, &id, 'c').unwrap()["version"] == 20);
    let extra = core
        .command(TRP)
        .envs(env.clone())
        .arg("version")
        .output()?;
    assert!(
        !extra.status.success() && String::from_utf8_lossy(&extra.stderr).contains("20 pending")
    );
    let (_restarted, _) = control(&core, &core.socket())?;
    for child in pending {
        let out = child.wait_with_output()?;
        assert!(out.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout)?["controlVersion"],
            env!("CARGO_PKG_VERSION")
        );
    }
    let replies = doc(&core, &db, &id, 'r')?;
    let requests: std::collections::HashSet<_> = replies["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["requestId"].as_str().unwrap())
        .collect();
    assert_eq!(requests.len(), 20);
    drop(_restarted);
    core.close()?;
    Ok(())
}

#[test]
fn oversize_remote_hook_is_read_back_outside_the_doc() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let bin = remote.root().join("bin");
    fs::create_dir_all(&bin)?;
    std::os::unix::fs::symlink(TRP, bin.join("trp"))?;
    let _link = local.add_remote("worker", &remote)?;
    let (_server, mut db) = control(&local, &local.socket())?;
    let (id, env) = launch(
        &mut db,
        Owner::Pane(&PaneId("pane:oversize".into())),
        Some("worker"),
    )?;
    let assistant = "€".repeat(110000);
    run_hook(
        &remote,
        &env,
        json!({"hook_event_name":"Stop","last_assistant_message":assistant,"unused":"omit"}),
    )?;
    assert_eq!(
        doc(&remote, &db, &id, 'h')?["value"][0]["data"],
        "New content"
    );
    until(|| {
        channels::reports(&db, &id)
            .unwrap()
            .iter()
            .any(|r| r.data["last_assistant_message"] == assistant)
    });
    let tx = db.transaction()?;
    channels::remove(&tx, &id)?;
    tx.commit()?;
    let cached = remote
        .root()
        .join(".local/share/troupe/hook-bodies")
        .join(control_id(&db))
        .join(&id.0);
    until(|| {
        fs::read_dir(&cached)
            .unwrap()
            .all(|f| f.unwrap().file_name() == "writer.lock")
    });
    run_hook(
        &remote,
        &env,
        json!({"hook_event_name":"Stop","last_assistant_message":"late"}),
    )?;
    assert!(doc(&remote, &db, &id, 'h')?["value"].is_null());
    drop(_server);
    drop(_link);
    remote.close()?;
    local.close()?;
    Ok(())
}

#[test]
fn responsive_hc_can_retry_conflicts_for_longer_than_the_offline_deadline() -> Result<()> {
    let core = HcSession::start()?;
    let (proxy, socket) = proxy(&core, "conflicts")?;
    let mut child = core
        .command(TRP)
        .env("TROUPE_PANE", "test")
        .env("TROUPE_TOKEN", "fixture")
        .env("HC_SOCKET", socket)
        .arg("hook")
        .stdin(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"hook_event_name":"SessionStart"}"#)?;
    assert!(child.wait()?.success());
    assert_eq!(read_doc(&core, "trp.test.h")?["version"], 1);
    drop(proxy);
    core.close()?;
    Ok(())
}

#[test]
fn delayed_reader_keeps_its_reply_with_only_two_active_requests() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut db) = control(&core, &core.socket())?;
    let (id, env) = launch(&mut db, Owner::Pane(&PaneId("pane:delayed".into())), None)?;
    let (_proxy, socket) = proxy(&core, "hold-subscribe")?;
    let mut pending = Control(
        core.command(TRP)
            .envs(env.clone())
            .env("HC_SOCKET", &socket)
            .arg("version")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let trace = socket.with_extension("sock.trace");
    until(|| trace.exists() && doc(&core, &db, &id, 'r').unwrap()["version"] == 1);
    let first = doc(&core, &db, &id, 'r')?["value"][0]["requestId"].clone();
    for _ in 0..20 {
        version(&core, &env)?;
    }
    let replies = doc(&core, &db, &id, 'r')?;
    let retained = replies["value"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["requestId"] == first);
    fs::write(trace.with_extension("release"), "")?;
    let deadline = Instant::now() + Duration::from_secs(33);
    let status = loop {
        if let Some(status) = pending.0.try_wait()? {
            break status;
        }
        assert!(Instant::now() < deadline);
        troupe_testkit::blocking_sleep(Duration::from_millis(20));
    };
    let mut stderr = String::new();
    std::io::Read::read_to_string(&mut pending.0.stderr.take().unwrap(), &mut stderr)?;
    println!(
        "other replies=20, max concurrent=2, reply version={}, first retained={retained}, delayed exit={status}, stderr={}",
        replies["version"],
        stderr.trim()
    );
    assert!(
        status.success(),
        "a pending caller lost its committed reply"
    );
    drop(pending);
    drop(_proxy);
    drop(_server);
    core.close()?;
    Ok(())
}

#[test]
fn slow_chunks_do_not_block_a_following_hook() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    fs::create_dir_all(remote.root().join("bin"))?;
    std::os::unix::fs::symlink(TRP, remote.root().join("bin/trp"))?;
    let _link = local.add_remote("worker", &remote)?;
    let (_proxy, socket) = proxy(&local, "slow-body")?;
    let (_server, mut db) = control(&local, &socket)?;
    let (id, env) = launch(
        &mut db,
        Owner::Pane(&PaneId("pane:slow".into())),
        Some("worker"),
    )?;
    run_hook(
        &remote,
        &env,
        json!({"hook_event_name":"Stop","last_assistant_message":"€".repeat(110000)}),
    )?;
    run_hook(
        &remote,
        &env,
        json!({"hook_event_name":"Stop","last_assistant_message":"next"}),
    )?;
    let h = doc(&remote, &db, &id, 'h')?;
    let start = Instant::now();
    let accepted = loop {
        let reports = channels::reports(&db, &id)?;
        if reports.len() == 2 || start.elapsed() >= Duration::from_secs(12) {
            break reports.len();
        }
        troupe_testkit::blocking_sleep(Duration::from_millis(20));
    };
    println!(
        "per-chunk delay=2.8 s, doc records={}, reports accepted after {:.1}s={accepted}",
        h["value"].as_array().unwrap().len(),
        start.elapsed().as_secs_f64()
    );
    assert_eq!(accepted, 2);
    drop(_server);
    drop(_proxy);
    drop(_link);
    remote.close()?;
    local.close()?;
    Ok(())
}

#[test]
fn reconnect_keeps_current_hook_when_retired_cli_finishes_late() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let link = local.add_remote("worker", &remote)?;
    let (_server, mut db) = control(&local, &local.socket())?;
    let pane = PaneId("pane:relaunch".into());
    let (id, old) = launch(&mut db, Owner::Pane(&pane), Some("worker"))?;
    version(&remote, &old)?;
    drop(link);
    let (_, current) = launch(&mut db, Owner::Pane(&pane), Some("worker"))?;
    run_hook(
        &remote,
        &current,
        json!({"session_id":"current-before", "hook_event_name":"SessionStart"}),
    )?;
    for n in 0..20 {
        run_hook(
            &remote,
            &old,
            json!({"session_id":format!("retired-{n}"), "hook_event_name":"Stop"}),
        )?;
    }
    let window = doc(&remote, &db, &id, 'h')?;
    let retained = window["value"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["data"]["session_id"] == "current-before");
    let _link = local.add_remote("worker", &remote)?;
    run_hook(
        &remote,
        &current,
        json!({"session_id":"current-after", "hook_event_name":"SessionStart"}),
    )?;
    until(|| {
        channels::reports(&db, &id).is_ok_and(|items| {
            items
                .iter()
                .any(|item| item.data["session_id"] == "current-after")
        })
    });
    let reports = channels::reports(&db, &id)?;
    let sessions: Vec<_> = reports
        .iter()
        .filter_map(|item| item.data["session_id"].as_str())
        .collect();
    println!(
        "retired hooks=20, current hook in remote window={retained}, accepted after reconnect={sessions:?}"
    );
    assert!(
        sessions.contains(&"current-before"),
        "retired launch evicted the current launch's hook while disconnected"
    );
    drop(_server);
    drop(_link);
    remote.close()?;
    local.close()?;
    Ok(())
}

#[test]
fn first_hook_and_request_survive_handoff_back_before_control_reconnects() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _link = local.add_remote("worker", &remote)?;
    let (server, mut db) = control(&local, &local.socket())?;
    let pane = PaneId("pane:returns".into());
    let (short, first) = launch(&mut db, Owner::Pane(&pane), None)?;
    run_hook(&local, &first, json!({"hook_event_name":"SessionStart"}))?;
    version(&local, &first)?;
    let (_, away) = launch(&mut db, Owner::Pane(&pane), Some("worker"))?;
    version(&remote, &away)?;
    until(|| {
        ['h', 'c', 'r'].into_iter().all(|suffix| {
            doc(&local, &db, &short, suffix)
                .is_ok_and(|d| d["version"].as_u64().unwrap() > 0 && d["value"].is_null())
        })
    });
    drop(server);
    let (same, current) = launch(&mut db, Owner::Pane(&pane), None)?;
    assert_eq!(same.0, short.0);
    run_hook(&local, &first, json!({"hook_event_name":"Stop"}))?;
    let log = fs::read_to_string(local.root().join("client-state/troupe/trp.log"))?;
    assert!(log.contains("doc launch retired"), "{log}");
    assert!(doc(&local, &db, &short, 'h')?["value"].is_null());
    run_hook(
        &local,
        &current,
        json!({"hook_event_name":"SessionStart","session_id":"returned"}),
    )?;
    assert_eq!(
        doc(&local, &db, &short, 'h')?["value"][0]["data"]["session_id"],
        "returned"
    );

    let pending = local
        .command(TRP)
        .envs(current)
        .arg("version")
        .stdout(Stdio::piped())
        .spawn()?;
    until(|| doc(&local, &db, &short, 'c').is_ok_and(|d| d["value"].is_array()));
    let retired = local
        .command(TRP)
        .env("TROUPE_CONTROL_ID", control_id(&db))
        .args(["retire-docs", &short.0, "1"])
        .output()?;
    assert!(retired.status.success());
    assert_eq!(
        doc(&local, &db, &short, 'h')?["value"][0]["data"]["session_id"],
        "returned"
    );
    assert_eq!(
        doc(&local, &db, &short, 'c')?["value"][0]["kind"],
        "request"
    );
    let (server, _) = control(&local, &local.socket())?;
    let out = pending.wait_with_output()?;
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout)?["controlVersion"],
        env!("CARGO_PKG_VERSION")
    );
    until(|| {
        channels::reports(&db, &short)
            .is_ok_and(|r| r.len() == 1 && r[0].data["session_id"] == "returned")
    });
    drop(server);
    drop(_link);
    remote.close()?;
    local.close()?;
    Ok(())
}

#[test]
fn statusline_forwards_original_bytes_after_recording_selected_fields() -> Result<()> {
    let core = HcSession::start()?;
    let (_control, mut db) = control(&core, &core.socket())?;
    let (short, creds) = launch(
        &mut db,
        Owner::Pane(&PaneId("pane:statusline".into())),
        None,
    )?;
    fs::create_dir_all(core.root().join(".claude"))?;
    fs::write(
        core.root().join(".claude/settings.json"),
        r#"{"statusLine":{"type":"command","command":"cat"}}"#,
    )?;
    let data = b"{ \"session_id\": \"session-1\", \"unselected\": 5 }\n";
    let mut child = core
        .command(TRP)
        .arg("statusline")
        .envs(creds)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(data)?;
    let out = child.wait_with_output()?;
    assert_eq!(out.stdout, data);
    assert_eq!(
        doc(&core, &db, &short, 'h')?["value"][0]["data"],
        json!({"session_id":"session-1"})
    );
    Ok(())
}

#[test]
fn offline_statusline_still_formats_the_original_input() -> Result<()> {
    let root = tempfile::tempdir()?;
    fs::create_dir_all(root.path().join(".claude"))?;
    fs::write(
        root.path().join(".claude/settings.json"),
        r#"{"statusLine":{"type":"command","command":"cat"}}"#,
    )?;
    let bytes = b"{ \"offline\": true }\n";
    let mut cmd = Command::new(TRP);
    cmd.env_clear()
        .arg("statusline")
        .env("HOME", root.path())
        .env("HC_SOCKET", root.path().join("absent.sock"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let start = Instant::now();
    let mut proc = cmd.spawn()?;
    proc.stdin.take().unwrap().write_all(bytes)?;
    let out = proc.wait_with_output()?;
    assert!(out.status.success() && start.elapsed() < Duration::from_millis(500));
    assert_eq!(out.stdout, bytes);
    let mut hung = cmd.spawn()?;
    let _open_input = hung.stdin.take();
    let start = Instant::now();
    loop {
        if let Some(status) = hung.try_wait()? {
            assert!(status.success());
            break;
        }
        if start.elapsed() >= Duration::from_millis(500) {
            hung.kill()?;
            hung.wait()?;
            panic!("statusline exceeded 500 ms");
        }
        troupe_testkit::blocking_sleep(Duration::from_millis(2));
    }
    Ok(())
}

#[test]
fn role_pane_is_denied_every_project_and_widget_command() -> Result<()> {
    let core = HcSession::start()?;
    let (server, mut db) = control(&core, &core.socket())?;
    let (_, env) = launch(&mut db, Owner::Pane(&PaneId("pane:rd".into())), None)?;
    fs::write(core.root().join("input.json"), "[]")?;
    for args in [
        &["project", "get"][..],
        &[
            "project",
            "set-branch",
            "release",
            "--expected-revision",
            "0",
        ],
        &[
            "project",
            "set-team",
            "--json",
            "input.json",
            "--expected-revision",
            "0",
        ],
        &["widget", "schema"],
        &["widget", "list"],
        &["widget", "get", "custom:probe"],
        &[
            "widget",
            "upsert",
            "--json",
            "input.json",
            "--expected-revision",
            "0",
        ],
        &[
            "widget",
            "delete",
            "custom:probe",
            "--expected-revision",
            "0",
        ],
        &[
            "widget",
            "layout",
            "--json",
            "input.json",
            "--expected-revision",
            "0",
        ],
        &["widget", "refresh"],
        &["widget", "refresh", "custom:probe"],
        &["widget", "export"],
        &["widget", "export", "--widget", "custom:probe"],
        &[
            "widget",
            "import",
            "--file",
            "input.json",
            "--expected-revision",
            "0",
        ],
    ] {
        let output = core.command(TRP).envs(env.clone()).args(args).output()?;
        let error = String::from_utf8(output.stderr)?;
        assert!(
            !output.status.success() && error.contains("Permission denied"),
            "{args:?}: {error}"
        );
    }
    drop(server);
    core.close()?;
    Ok(())
}

#[test]
fn a_timed_out_board_command_releases_its_request_body() -> Result<()> {
    let core = HcSession::start()?;
    let (server, mut db) = control(&core, &core.socket())?;
    let (short, env) = launch(
        &mut db,
        Owner::Manager(&SessionId("session:timeout".into())),
        None,
    )?;
    drop(server);
    fs::write(
        core.root().join("team.json"),
        json!([{"overrides":"task ".repeat(12000)}]).to_string(),
    )?;
    let start = Instant::now();
    let mut caller = core
        .command(TRP)
        .envs(env)
        .env("TROUPE_TEST_CONTROL_TIMEOUT_SECS", "2")
        .args([
            "project",
            "set-team",
            "--expected-revision",
            "0",
            "--json",
            "team.json",
        ])
        .stderr(Stdio::piped())
        .spawn()?;
    let name = format!("trp.{}.{}.ca", control_id(&db), short.0);
    until(|| read_doc(&core, &name).is_ok_and(|d| d["value"].is_array()));
    let output = caller.wait()?;
    assert!(!output.success());
    let mut stderr = String::new();
    std::io::Read::read_to_string(&mut caller.stderr.take().unwrap(), &mut stderr)?;
    assert!(
        stderr.contains("timed out waiting for control reply"),
        "{stderr}"
    );
    assert!(read_doc(&core, &name)?["value"].is_null());
    if cfg!(feature = "test-support") {
        assert!(start.elapsed() < Duration::from_secs(10));
    }
    core.close()?;
    Ok(())
}

#[test]
fn retiring_a_command_route_clears_both_body_slots_before_its_next_launch() -> Result<()> {
    let core = HcSession::start()?;
    let (server, mut db) = control(&core, &core.socket())?;
    let session = SessionId("session:retire".into());
    let (short, env) = launch(&mut db, Owner::Manager(&session), None)?;
    version(&core, &env)?;
    drop(server);
    let namespace = control_id(&db);
    let mut slots = Vec::new();
    for channel in ['c', 'r'] {
        let entry = doc(&core, &db, &short, channel)?["value"][0].clone();
        let name = format!("trp.{namespace}.{}.{channel}a", short.0);
        rpc(
            &core.socket(),
            "doc.set",
            json!({"name":name,"version":0,"value":[entry]}),
        )?;
        slots.push(name);
    }
    let retired = core
        .command(TRP)
        .env("TROUPE_CONTROL_ID", &namespace)
        .args(["retire-docs", &short.0, "1"])
        .output()?;
    assert!(
        retired.status.success(),
        "{}",
        String::from_utf8_lossy(&retired.stderr)
    );
    for name in &slots {
        assert!(read_doc(&core, name)?["value"].is_null());
    }
    fs::write(
        core.root().join("team.json"),
        json!([{"overrides":"task ".repeat(12000)}]).to_string(),
    )?;
    let args = [
        "project",
        "set-team",
        "--expected-revision",
        "0",
        "--json",
        "team.json",
    ];
    let previous = core.command(TRP).envs(env).args(args).output()?;
    assert!(!previous.status.success());
    assert!(String::from_utf8_lossy(&previous.stderr).contains("doc launch retired"));
    assert!(read_doc(&core, &slots[0])?["value"].is_null());

    let (_, current) = launch(&mut db, Owner::Manager(&session), None)?;
    let (server, _) = control(&core, &core.socket())?;
    let denied = core.command(TRP).envs(current).args(args).output()?;
    assert!(!denied.status.success());
    assert!(!String::from_utf8_lossy(&denied.stderr).contains("doc launch retired"));
    let reclaimed = read_doc(&core, &slots[0])?;
    assert!(reclaimed["version"].as_u64().unwrap() >= 4);
    assert!(reclaimed["value"].is_null());
    drop(server);
    core.close()?;
    Ok(())
}
