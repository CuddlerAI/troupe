mod support;
use serde_json::{Value, json};
use std::path::Path;
use support::{Client, OVERSIZED_REPLY_TIMEOUT, command, start, start_command_within};
use tempfile::TempDir;

#[test]
fn handshake_precedes_subscription_on_each_new_connection() {
    let dir = TempDir::new().unwrap();
    let _server = start(dir.path());
    let mut client = Client::connect(dir.path());
    assert!(client.rpc("events.resume", json!({}))["error"].is_object());
    client.handshake("reader", None);
    let response = client.rpc("events.resume", json!({}));
    let snapshot = &response["result"];
    assert_eq!(snapshot["mode"], "snapshot");
    assert_eq!(snapshot["latest"], "0");
    assert!(
        serde_json::from_value::<troupe_contract::events::ResumeResult>(snapshot.clone()).is_ok()
    );
    assert_eq!(
        client.rpc("missing.method", json!({}))["error"]["code"],
        -32601
    );
}

#[test]
fn upgrade_ignores_pending_handshakes_until_subscription_and_forgets_disconnected_clients() {
    let dir = TempDir::new().unwrap();
    let _server = start(dir.path());
    let mut observer = Client::connect(dir.path());
    observer.handshake("observer", None);
    let mut pending = Client::connect(dir.path());
    pending.handshake("pending", None);
    let mut count =
        || observer.rpc("control.info", json!({}))["result"]["connectedOtherClients"].clone();
    assert_eq!(
        count(),
        0,
        "control.info alone must not count as a subscription"
    );
    assert_eq!(
        pending.rpc("events.resume", json!({"lastSequence":"invalid"}))["error"]["code"],
        -32602
    );
    assert_eq!(
        count(),
        0,
        "a failed subscription must not affect the count"
    );
    pending.call("events.resume", json!({}), support::RPC_TIMEOUT);
    assert_eq!(count(), 1);
    drop(pending);
    let deadline = std::time::Instant::now() + support::RPC_TIMEOUT;
    while count() != 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "remove disconnected subscriptions from connectedOtherClients"
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn upgrade_counts_only_other_fully_connected_desktops_once_per_client_id() {
    let dir = TempDir::new().unwrap();
    let _server = start(dir.path());
    let connect = |id| {
        let mut client = Client::connect(dir.path());
        client.handshake(id, None);
        client.call("events.resume", json!({}), support::RPC_TIMEOUT);
        client
    };
    let count = |client: &mut Client| {
        client.rpc("control.info", json!({}))["result"]["connectedOtherClients"].clone()
    };
    let mut viewer = connect("viewer");
    let _reconnect = connect("viewer");
    let mut incomplete = Client::connect(dir.path());
    assert_eq!(
        incomplete
            .rpc("client.hello", json!({"clientId":"incomplete"}))
            .get("result"),
        Some(&Value::Null)
    );
    assert_eq!(count(&mut viewer), 0);
    drop(incomplete);
    let mut peer = connect("peer");
    let overlapping_peer = connect("peer");
    let third = connect("trp-upgrade-123");
    assert_eq!(count(&mut viewer), 2);
    assert_eq!(count(&mut peer), 2);
    drop(overlapping_peer);
    drop(third);
    let deadline = std::time::Instant::now() + support::RPC_TIMEOUT;
    while count(&mut viewer) != 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "only peer should remain"
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(10));
    }
    drop(peer);
    while count(&mut viewer) != 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "stale client after disconnect"
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn upgrade_announcement_only_reaches_other_online_clients_and_is_never_replayed() {
    let dir = TempDir::new().unwrap();
    let _server = start(dir.path());
    let mut origin = Client::connect(dir.path());
    let mut same = Client::connect(dir.path());
    same.handshake("origin", None);
    same.call("events.resume", json!({}), support::RPC_TIMEOUT);
    let mut peer = Client::connect(dir.path());
    peer.handshake("peer", None);
    let watermark = peer.rpc("events.resume", json!({}))["result"]["latest"].clone();
    let mut other = Client::connect(dir.path());
    other.handshake("other", None);
    other.call("events.resume", json!({}), support::RPC_TIMEOUT);
    let mut pending = Client::connect(dir.path());
    pending.handshake("pending", None);
    let method = "control.announceUpgrade";
    let input = json!({"targetVersion":"9999.0.0", "breaking":true});
    assert_eq!(origin.rpc(method, input.clone())["error"]["code"], -32000);
    origin.rpc("client.hello", json!({"clientId":"origin"}));
    assert_eq!(origin.rpc(method, input.clone())["error"]["code"], -32000);
    origin.rpc("control.info", json!({}));
    for target in ["invalid", env!("CARGO_PKG_VERSION")] {
        let invalid = json!({"targetVersion":target, "breaking":false});
        assert_eq!(origin.rpc(method, invalid)["error"]["code"], -32602);
    }
    assert_eq!(
        origin.rpc(method, input.clone()).get("result"),
        Some(&Value::Null)
    );
    let expected = json!({"jsonrpc":"2.0","method":"control.upgrading","params":input});
    assert_eq!(peer.receive(), expected);
    assert_eq!(other.receive(), expected);
    for client in [&mut origin, &mut same, &mut pending] {
        assert!(
            client.rpc("control.info", json!({}))["result"].is_object(),
            "only send control.upgrading to other subscribed desktops"
        );
    }
    let mut later = Client::connect(dir.path());
    later.handshake("later", None);
    assert_eq!(
        later.rpc("events.resume", json!({"lastSequence":watermark}))["result"],
        json!({"mode":"delta","latest":watermark,"events":[]})
    );
}

fn installed_desktop(root: &Path, expired_event: bool) {
    let db = rusqlite::Connection::open(root.join("state.sqlite3")).unwrap();
    db.execute_batch("PRAGMA user_version=1;
      CREATE TABLE desktops(client TEXT PRIMARY KEY,machine TEXT NOT NULL);
      CREATE TABLE events(sequence INTEGER PRIMARY KEY AUTOINCREMENT,event TEXT NOT NULL,created INTEGER NOT NULL);").unwrap();
    let machine = json!({"id":"machine:desk","address":{"kind":"desktop","clientId":"desk"},
        "config":{"name":"Desktop","canSleep":true},"setup":{"kind":"ready"},
        "connection":"offline","hcMachineId":"local-hc","hcVersionStatus":"unknown","cliHealth":[],"toolHealth":[]});
    db.execute(
        "INSERT INTO desktops VALUES('desk',?1)",
        [machine.to_string()],
    )
    .unwrap();
    if expired_event {
        db.execute(
            "INSERT INTO events(event,created) VALUES(?1,unixepoch()-31*86400)",
            [
                json!({"kind":"machineConnection","machineId":"machine:desk","status":"offline"})
                    .to_string(),
            ],
        )
        .unwrap();
    }
}
fn desk_event(sequence: &str, status: &str) -> Value {
    json!({"sequence":sequence,"event":{"kind":"machineConnection","machineId":"machine:desk","status":status}})
}

#[test]
fn disconnected_subscriber_recovers_every_event_then_continues_live() {
    let dir = TempDir::new().unwrap();
    installed_desktop(dir.path(), false);
    let _server = start(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let checkpoint = reader.rpc("events.resume", json!({}))["result"]["latest"].clone();
    drop(reader);
    let mut desk = Client::connect(dir.path());
    desk.handshake("desk", Some("local-hc"));
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    assert_eq!(
        reader.rpc("events.resume", json!({"lastSequence":checkpoint}))["result"],
        json!({"mode":"delta","latest":"7","events":[desk_event("7","online")]})
    );
    drop(desk);
    assert_eq!(
        reader.receive(),
        json!({"jsonrpc":"2.0","method":"events.push","params":{"record":desk_event("8","offline")}})
    );
}

#[test]
fn expired_history_replaces_state_at_the_persisted_watermark() {
    let dir = TempDir::new().unwrap();
    installed_desktop(dir.path(), true);
    let _server = start(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let snapshot = reader.rpc("events.resume", json!({"lastSequence":"0"}));
    assert_eq!(snapshot["result"]["mode"], "snapshot");
    assert_eq!(snapshot["result"]["latest"], "7");
    assert_eq!(
        snapshot["result"]["snapshot"]["machines"][0]["id"],
        "machine:desk"
    );
    let mut desk = Client::connect(dir.path());
    desk.handshake("desk", Some("local-hc"));
    assert_eq!(
        reader.receive()["params"]["record"],
        desk_event("8", "online")
    );
}

#[test]
fn restart_preserves_numbers_and_reports_interrupted_desktop_binding() {
    let dir = TempDir::new().unwrap();
    installed_desktop(dir.path(), false);
    let server = start(dir.path());
    let mut desk = Client::connect(dir.path());
    desk.handshake("desk", Some("local-hc"));
    let watermark = desk.rpc("events.resume", json!({}))["result"]["latest"].clone();
    assert_eq!(watermark, "7");
    drop(server);
    drop(desk);
    let _restarted = start(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    assert_eq!(
        reader.rpc("events.resume", json!({"lastSequence":watermark}))["result"],
        json!({"mode":"delta","latest":"8","events":[desk_event("8","offline")]})
    );
}

#[test]
fn paged_snapshot_stays_at_its_watermark_until_the_final_page() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let dir = TempDir::new().unwrap();
    installed_desktop(dir.path(), false);
    {
        let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
        db.execute(
            "UPDATE desktops SET machine=json_set(machine,'$.config.name',?1)",
            ["x".repeat(16 * 1024 * 1024)],
        )
        .unwrap();
    }
    let _server = start_command_within(
        dir.path(),
        &mut command(dir.path()),
        OVERSIZED_REPLY_TIMEOUT,
    );
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let page = reader.call("events.resume", json!({}), OVERSIZED_REPLY_TIMEOUT);
    assert_eq!(page["mode"], "paged");
    assert_eq!(page["latest"], "6");
    let mut desk = Client::connect(dir.path());
    assert_eq!(
        desk.call(
            "client.hello",
            json!({"clientId":"desk","hcMachineId":"local-hc"}),
            OVERSIZED_REPLY_TIMEOUT,
        ),
        json!(null)
    );
    let info = desk.call("control.info", json!({}), OVERSIZED_REPLY_TIMEOUT);
    assert_eq!(info["contractVersion"], troupe_contract::openrpc::version());
    assert_eq!(
        info["connectedOtherClients"], 0,
        "defer subscription until the final snapshot page"
    );
    let mut cursor = page["cursor"].clone();
    assert_eq!(
        desk.rpc("events.resumePage", json!({"cursor":cursor}))["error"]["code"],
        -32602
    );
    let mut bytes = vec![];
    let mut first = true;
    while !cursor.is_null() {
        let page = reader.rpc("events.resumePage", json!({"cursor":cursor}))["result"].clone();
        if first {
            assert_eq!(
                reader.rpc("events.resumePage", json!({"cursor":cursor}))["result"],
                page
            );
            first = false;
        }
        let chunk = STANDARD.decode(page["base64"].as_str().unwrap()).unwrap();
        assert!(chunk.len() <= 3 * 1024 * 1024);
        bytes.extend(chunk);
        assert!(page.as_object().unwrap().contains_key("nextCursor"));
        cursor = page["nextCursor"].clone();
    }
    let snapshot: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(snapshot["snapshot"]["machines"][0]["connection"], "offline");
    assert_eq!(snapshot["latest"], "6");
    assert_eq!(
        desk.rpc("control.info", json!({}))["result"]["connectedOtherClients"],
        1
    );
    assert_eq!(
        reader.receive()["params"]["record"],
        desk_event("7", "online")
    );
}

#[test]
fn machine_list_includes_the_registered_desktop() {
    let dir = TempDir::new().unwrap();
    installed_desktop(dir.path(), false);
    let _server = start(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    assert_eq!(
        reader.rpc("machine.list", json!({}))["result"][0]["id"],
        "machine:desk"
    );
}

fn oversized_desktop_dir(size_mb: usize) -> (TempDir, String) {
    let dir = TempDir::new().unwrap();
    installed_desktop(dir.path(), false);
    drop(start(dir.path()));
    let large_name = "x".repeat(size_mb * 1024 * 1024);
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    db.execute(
        "UPDATE desktops SET machine=json_set(machine,'$.config.name',?1)",
        [&large_name],
    )
    .unwrap();
    (dir, large_name)
}

fn desktop_connection_and_events(root: &Path) -> (String, Vec<String>) {
    let db = rusqlite::Connection::open(root.join("state.sqlite3")).unwrap();
    let connection = db
        .query_row(
            "SELECT json_extract(machine,'$.connection') FROM desktops WHERE client='desk'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let statuses = db
        .prepare(
            "SELECT json_extract(event,'$.status')
             FROM events
             WHERE json_extract(event,'$.machineId') = 'machine:desk'
             ORDER BY sequence",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<Vec<String>, _>>()
        .unwrap();
    (connection, statuses)
}

fn poll_other_until_done(
    other: &mut Client,
    done: &std::sync::atomic::AtomicBool,
    during: &str,
    mut probe: impl FnMut(&mut Client, usize),
) -> usize {
    use std::{
        sync::atomic::Ordering,
        thread,
        time::{Duration, Instant},
    };
    let mut count = 0usize;
    loop {
        let start = Instant::now();
        probe(other, count);
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_secs(1),
            "other connection blocked for {elapsed:?} during {during}"
        );
        count += 1;
        if done.load(Ordering::Acquire) {
            break;
        }
        #[allow(clippy::disallowed_methods)]
        thread::sleep(Duration::from_millis(10));
    }
    count
}

fn assert_other_stays_responsive(
    other: &mut Client,
    done: &std::sync::atomic::AtomicBool,
    during: &str,
) {
    poll_other_until_done(other, done, during, |client, _| {
        let info = client.call("control.info", json!({}), OVERSIZED_REPLY_TIMEOUT);
        assert_eq!(info["contractVersion"], troupe_contract::openrpc::version());
    });
}

struct DoneGuard(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
}

fn read_paged_while_polling_other(
    mut reader: Client,
    other: &mut Client,
    read_method: &'static str,
    read_input: Value,
    chunk_method: &'static str,
    during: &str,
    probe: impl FnMut(&mut Client, usize),
) -> (Client, Value, usize) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::{
        sync::{Arc, atomic::AtomicBool, mpsc},
        thread,
    };
    let done = Arc::new(AtomicBool::new(false));
    let done_reader = DoneGuard(Arc::clone(&done));
    let (started_tx, started_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let _done = done_reader;
        reader.send(read_method, read_input);
        let _ = started_tx.send(());
        let first = reader.receive_with_timeout(OVERSIZED_REPLY_TIMEOUT);
        assert!(first.get("result").is_some(), "{read_method}: {first}");
        let page = &first["result"];
        assert_eq!(page["mode"], "paged");
        let mut cursor = page["cursor"].clone();
        let mut bytes = Vec::new();
        while !cursor.is_null() {
            let chunk_page = reader.call(
                chunk_method,
                json!({"cursor":cursor}),
                OVERSIZED_REPLY_TIMEOUT,
            );
            bytes.extend(
                STANDARD
                    .decode(chunk_page["base64"].as_str().unwrap())
                    .unwrap(),
            );
            cursor = chunk_page["nextCursor"].clone();
        }
        (reader, serde_json::from_slice::<Value>(&bytes).unwrap())
    });
    started_rx.recv().unwrap();
    let probes = poll_other_until_done(other, &done, during, probe);
    let (reader, decoded) = handle.join().unwrap();
    (reader, decoded, probes)
}

fn read_paged_while_other_stays_responsive(
    reader: Client,
    other: &mut Client,
    read_method: &'static str,
    read_input: Value,
    chunk_method: &'static str,
    during: &str,
) -> (Client, Value) {
    let (reader, decoded, _) = read_paged_while_polling_other(
        reader,
        other,
        read_method,
        read_input,
        chunk_method,
        during,
        |client, _| {
            let info = client.call("control.info", json!({}), OVERSIZED_REPLY_TIMEOUT);
            assert_eq!(info["contractVersion"], troupe_contract::openrpc::version());
        },
    );
    (reader, decoded)
}

#[test]
fn reading_oversized_snapshot_does_not_block_other_connections() {
    use std::{
        sync::{Arc, atomic::AtomicBool, mpsc},
        thread,
    };
    let (dir, large_name) = oversized_desktop_dir(32);
    let _server = start(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let mut other = Client::connect(dir.path());
    other.handshake("other", None);

    let (reader, snapshot) = read_paged_while_other_stays_responsive(
        reader,
        &mut other,
        "events.resume",
        json!({}),
        "events.resumePage",
        "oversized events.resume",
    );
    assert_eq!(
        snapshot["snapshot"]["machines"][0]["config"]["name"]
            .as_str()
            .unwrap()
            .len(),
        large_name.len()
    );

    let desk_done = Arc::new(AtomicBool::new(false));
    let desk_done_guard = DoneGuard(Arc::clone(&desk_done));
    let (desk_tx, desk_rx) = mpsc::channel();
    let root = dir.path().to_path_buf();
    let desk_handle = thread::spawn(move || {
        let _done = desk_done_guard;
        let mut desk = Client::connect(&root);
        desk.send(
            "client.hello",
            json!({"clientId":"desk","hcMachineId":"local-hc"}),
        );
        let _ = desk_tx.send(());
        let reply = desk.receive_with_timeout(OVERSIZED_REPLY_TIMEOUT);
        assert_eq!(reply["result"], json!(null));
        assert_eq!(
            desk.call("control.info", json!({}), OVERSIZED_REPLY_TIMEOUT)["contractVersion"],
            troupe_contract::openrpc::version()
        );
    });
    desk_rx.recv().unwrap();
    assert_other_stays_responsive(&mut other, &desk_done, "oversized desktop handshake");
    desk_handle.join().unwrap();
    assert_eq!(
        reader.receive()["params"]["record"],
        desk_event("7", "online")
    );
}

#[test]
fn reading_oversized_history_does_not_block_other_connections() {
    use troupe_contract::{
        domain::{ConversationState, PaneState, Session, SessionPhase},
        ids::{ManagerId, SessionId, ShortId, TeamId},
    };
    let dir = TempDir::new().unwrap();
    drop(start(dir.path()));
    let session_id = "session:big-history";
    let large_text = "€".repeat(12 * 1024 * 1024);
    {
        let session = Session {
            id: SessionId(session_id.into()),
            manager_id: ManagerId("manager:test".into()),
            name: "history".into(),
            phase: SessionPhase::Draft,
            team_id: TeamId("team:test".into()),
            worktree_id: None,
            manager_short_id: ShortId("s1".into()),
            manual_profile_id: None,
            manager_machine_id: None,
            manager_terminal: None,
            transfer_progress: None,
            conversation_state: ConversationState::Ready,
            queued_messages: vec![],
            queue_paused: false,
            context_usage: None,
            quota_limit: None,
            reply_started_at: None,
            last_activity_at: None,
            manager_state: PaneState::Closed,
            current_profile_id: None,
            cli_sessions: Vec::new(),
        };
        let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
        db.execute(
            "INSERT INTO runtime_entities(id,kind,value) VALUES(?1,'session',?2)",
            rusqlite::params![session_id, serde_json::to_string(&session).unwrap()],
        )
        .unwrap();
        for (key, body) in [("old", "Earlier entry"), ("large", large_text.as_str())] {
            let entry = json!({
                "id": key,
                "sessionId": session_id,
                "turnId": key,
                "createdAt": "2026-01-01T00:00:00Z",
                "content": {"kind": "user", "text": body}
            });
            db.execute(
                "INSERT INTO conversation_entries(session,entry) VALUES(?1,?2)",
                rusqlite::params![session_id, entry.to_string()],
            )
            .unwrap();
        }
    }
    let _server = start(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let mut other = Client::connect(dir.path());
    other.handshake("other", None);

    let (_reader, page) = read_paged_while_other_stays_responsive(
        reader,
        &mut other,
        "conversation.read",
        json!({"sessionId":session_id,"limit":1}),
        "conversation.readChunk",
        "oversized conversation.read",
    );
    assert_eq!(
        page["entries"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .as_bytes(),
        large_text.as_bytes()
    );
}

#[test]
fn disconnecting_during_oversized_desktop_hello_leaves_desktop_offline() {
    use std::{thread, time::Duration};
    let (dir, _) = oversized_desktop_dir(32);
    let _server = start(dir.path());
    let mut watcher = Client::connect(dir.path());
    watcher.handshake("watcher", None);
    let page = watcher.call("events.resume", json!({}), OVERSIZED_REPLY_TIMEOUT);
    let mut cursor = page["cursor"].clone();
    while !cursor.is_null() {
        let next = watcher.call(
            "events.resumePage",
            json!({"cursor":cursor}),
            OVERSIZED_REPLY_TIMEOUT,
        );
        cursor = next["nextCursor"].clone();
    }

    let mut desk = Client::connect(dir.path());
    desk.send(
        "client.hello",
        json!({"clientId":"desk","hcMachineId":"local-hc"}),
    );
    #[allow(clippy::disallowed_methods)]
    thread::sleep(Duration::from_millis(80));
    drop(desk);

    if let Some(first) = watcher.try_receive(Duration::from_secs(5)) {
        assert_eq!(first["params"]["record"], desk_event("7", "online"));
        let second = watcher.receive_with_timeout(OVERSIZED_REPLY_TIMEOUT);
        assert_eq!(second["params"]["record"], desk_event("8", "offline"));
    }

    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    let status: String = db
        .query_row(
            "SELECT json_extract(machine,'$.connection') FROM desktops WHERE client='desk'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "offline");
}

#[test]
#[cfg(feature = "test-support")]
fn unbind_before_oversized_hello_write_does_not_publish_online_after_offline() {
    let (dir, _) = oversized_desktop_dir(32);
    let _server = start(dir.path());
    let mut watcher = Client::connect(dir.path());
    watcher.handshake("watcher", None);
    let page = watcher.call("events.resume", json!({}), OVERSIZED_REPLY_TIMEOUT);
    let mut cursor = page["cursor"].clone();
    while !cursor.is_null() {
        cursor = watcher.call(
            "events.resumePage",
            json!({"cursor":cursor}),
            OVERSIZED_REPLY_TIMEOUT,
        )["nextCursor"]
            .clone();
    }

    watcher.call(
        "test.presenceGate",
        json!({"action":"arm"}),
        OVERSIZED_REPLY_TIMEOUT,
    );
    let mut desk = Client::connect(dir.path());
    desk.send(
        "client.hello",
        json!({"clientId":"desk","hcMachineId":"local-hc"}),
    );
    watcher.call(
        "test.presenceGate",
        json!({"action":"wait_entered"}),
        OVERSIZED_REPLY_TIMEOUT,
    );
    drop(desk);
    watcher.call(
        "test.presenceGate",
        json!({"action":"wait_unbind"}),
        OVERSIZED_REPLY_TIMEOUT,
    );
    watcher.call(
        "test.presenceGate",
        json!({"action":"release"}),
        OVERSIZED_REPLY_TIMEOUT,
    );
    watcher.call(
        "test.presenceGate",
        json!({"action":"wait_handshake"}),
        OVERSIZED_REPLY_TIMEOUT,
    );

    let (connection, statuses) = desktop_connection_and_events(dir.path());
    assert_eq!(connection, "offline");
    assert!(
        statuses.iter().all(|status| status != "online"),
        "unbind-first handshake published online: {statuses:?}"
    );
}

#[test]
fn disconnecting_while_hello_presence_write_is_blocked_keeps_final_status_offline() {
    use std::time::Duration;
    let (dir, _) = oversized_desktop_dir(32);
    let _server = start(dir.path());
    let mut watcher = Client::connect(dir.path());
    watcher.handshake("watcher", None);
    let page = watcher.call("events.resume", json!({}), OVERSIZED_REPLY_TIMEOUT);
    let mut cursor = page["cursor"].clone();
    while !cursor.is_null() {
        cursor = watcher.call(
            "events.resumePage",
            json!({"cursor":cursor}),
            OVERSIZED_REPLY_TIMEOUT,
        )["nextCursor"]
            .clone();
    }

    let mut gate = Client::connect(dir.path());
    gate.handshake("gate", None);
    let held = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    held.busy_timeout(Duration::from_secs(5)).unwrap();
    held.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut desk = Client::connect(dir.path());
    desk.send(
        "client.hello",
        json!({"clientId":"desk","hcMachineId":"local-hc"}),
    );
    #[allow(clippy::disallowed_methods)]
    std::thread::sleep(Duration::from_millis(80));
    drop(desk);
    held.execute_batch("ROLLBACK").unwrap();

    #[cfg(feature = "test-support")]
    gate.call(
        "test.presenceGate",
        json!({"action":"wait_handshake"}),
        OVERSIZED_REPLY_TIMEOUT,
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let (connection, statuses) = loop {
        let observed = desktop_connection_and_events(dir.path());
        if observed.0 == "offline" || std::time::Instant::now() >= deadline {
            break observed;
        }
        #[allow(clippy::disallowed_methods)]
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(connection, "offline", "events: {statuses:?}");
    let first_offline = statuses.iter().position(|status| status == "offline");
    assert!(
        first_offline.is_none_or(|index| statuses[index + 1..]
            .iter()
            .all(|status| status != "online")),
        "online was published after offline: {statuses:?}"
    );
}

#[test]
fn writing_on_another_connection_during_oversized_read_stays_under_one_second() {
    let (dir, large_name) = oversized_desktop_dir(32);
    {
        let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
        db.execute(
            "INSERT INTO pane_launches(pane,attempt) VALUES('pane:probe',1)",
            [],
        )
        .unwrap();
    }
    let _server = start(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let mut writer = Client::connect(dir.path());
    writer.handshake("writer", None);

    let (_reader, snapshot, writes) = read_paged_while_polling_other(
        reader,
        &mut writer,
        "events.resume",
        json!({}),
        "events.resumePage",
        "oversized events.resume (write RPC)",
        |client, index| {
            let result = client.call(
                "client.keypress",
                json!({
                    "target": {"kind": "pane", "paneId": "pane:probe"},
                    "at": format!("2026-01-01T00:00:{:02}Z", index % 60),
                }),
                OVERSIZED_REPLY_TIMEOUT,
            );
            assert_eq!(result, json!(null));
        },
    );
    assert!(writes > 0);
    assert_eq!(
        snapshot["snapshot"]["machines"][0]["config"]["name"]
            .as_str()
            .unwrap()
            .len(),
        large_name.len()
    );
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    let touched_ms: i64 = db
        .query_row(
            "SELECT touched_ms FROM pane_launches WHERE pane='pane:probe'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(touched_ms > 0);
}

#[test]
fn client_rpc_tracker_validates_send_receive_paths_and_rejects_drift() {
    let mut tracker = support::RpcTracker::new();
    let read_id = tracker.allocate("conversation.read");
    let preview_id = tracker.allocate("skillPack.preview");
    let err_id = tracker.allocate("client.hello");
    assert_eq!((read_id, preview_id, err_id), (1, 2, 3));

    tracker.validate(&json!({
        "jsonrpc": "2.0",
        "method": "events.push",
        "params": {"record": desk_event("1", "online")}
    }));
    tracker.validate(&json!({
        "jsonrpc": "2.0",
        "id": read_id,
        "result": {"mode": "paged", "cursor": "c/0"}
    }));
    tracker.validate(&json!({
        "jsonrpc": "2.0",
        "id": err_id,
        "error": {"code": -32000, "message": "already bound"}
    }));

    let bad_preview = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tracker.validate(&json!({
            "jsonrpc": "2.0",
            "id": preview_id,
            "result": {"skills": []}
        }));
    }))
    .unwrap_err();
    let msg = bad_preview
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| bad_preview.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(
        msg.contains("RPC response contract violation (skillPack.preview)"),
        "{msg}"
    );
    assert!(msg.contains("commit"), "{msg}");

    let board_id = tracker.allocate("board.read");
    let bad_board = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tracker.validate(&json!({
            "jsonrpc": "2.0",
            "id": board_id,
            "result": {"mode": "events", "throughRev": "1", "eventsPruned": false, "events": []}
        }));
    }))
    .unwrap_err();
    let msg = bad_board
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| bad_board.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(
        msg.contains("RPC response contract violation (board.read)"),
        "{msg}"
    );
    assert!(msg.contains("nextCursor"), "{msg}");
}

#[path = "machine/onboarding.rs"]
mod onboarding;
