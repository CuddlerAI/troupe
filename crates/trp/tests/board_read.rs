mod support;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use support::{Client, Process, command, start_command};
use tempfile::TempDir;

const SESSION: &str = "session:board";
const OTHER: &str = "session:other";

struct Fixture {
    _dir: TempDir,
    _server: Process,
    db: Connection,
    client: Client,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let server = start_command(dir.path(), command(dir.path()).env("TMPDIR", dir.path()));
        let db = Connection::open(dir.path().join("state.sqlite3")).unwrap();
        for id in [SESSION, OTHER] {
            let session = json!({"id":id,"managerId":"manager:test","name":"Board","phase":"draft",
                "teamId":"team:test","worktreeId":null,"managerShortId":"a","managerTerminal":null,
                "conversationState":{"kind":"ready"},"managerState":{"kind":"closed"},"currentProfileId":null,"cliSessions":[]});
            db.execute(
                "INSERT INTO runtime_entities(id,kind,value) VALUES(?1,'session',?2)",
                params![id, session.to_string()],
            )
            .unwrap();
        }
        let mut client = Client::connect(dir.path());
        client.handshake("reader", None);
        Self {
            _dir: dir,
            _server: server,
            db,
            client,
        }
    }

    fn read(&mut self, params: Value) -> Value {
        self.client.call("board.read", params, support::RPC_TIMEOUT)
    }
}

#[test]
fn board_read_reports_the_missing_session_in_each_mode() {
    let mut f = Fixture::new();
    for mode in ["summary", "current", "events"] {
        let reply = f.client.rpc(
            "board.read",
            json!({"sessionId":"session:missing","mode":mode}),
        );
        assert_eq!(reply["error"]["code"], -32602, "{mode}: {reply}");
        assert_eq!(
            reply["error"]["message"], "Session not found: session:missing",
            "{mode}: {reply}"
        );
    }
}

#[test]
fn board_read_empty_existing_session_has_a_zero_watermark() {
    let mut f = Fixture::new();
    let summary = f.read(json!({"sessionId":SESSION,"mode":"summary"}));
    assert_eq!(summary["rev"], "0");
    assert_eq!(summary["summary"]["totalCount"], 0);
    assert!(summary.get("items").is_none());
    let current = f.read(json!({"sessionId":SESSION,"mode":"current"}));
    assert_eq!(current["baselineRev"], "0");
    assert_eq!(current["eventsPruned"], false);
    assert_eq!(current["items"], json!([]));
    assert_eq!(current["events"], json!([]));
}

impl Fixture {
    fn event(&self, session: &str, rev: u32, item: &str, outputs: &[Value]) {
        let title = format!("Step {rev}");
        let event = json!({"sessionId":session,"rev":rev.to_string(),"recordedAt":"2026-01-01T00:00:00Z",
            "kind":"reported","title":title,"from":"pane:author","to":"manager:test",
            "itemId":item,"inputs":[],"outputs":outputs});
        let summary =
            json!({"latestKind":"reported","latestTitle":title,"doneCount":0,"totalCount":0});
        self.db.execute("INSERT INTO board_events(session_id,rev,source_key,kind,item_id,payload_version,payload_json,summary_after_json,recorded_at)
            VALUES(?1,?2,?2,'reported',?3,1,?4,?5,'2026-01-01T00:00:00Z')",
            params![session,rev,item,event.to_string(),summary.to_string()]).unwrap();
    }

    fn insert_item(&self, id: u32, title: &str) {
        self.db.execute("INSERT INTO board_items(session_id,item_id,position,title,state,version,links_json,meta_json,created_at,updated_at)
            VALUES(?1,?2,?2,?3,'planned',1,'[]','{}','2026-01-01','2026-01-01')", params![SESSION,id,title]).unwrap();
    }
}

fn revisions(page: &Value) -> Vec<&str> {
    page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["rev"].as_str().unwrap())
        .collect()
}

#[test]
fn board_read_paginates_the_retained_range_at_a_fixed_watermark() {
    let mut f = Fixture::new();
    for rev in 1..=103 {
        f.event(SESSION, rev, if rev % 2 == 0 { "even" } else { "odd" }, &[]);
    }
    let current = f.read(json!({"sessionId":SESSION,"mode":"current"}));
    assert_eq!(current["rev"], "103");
    let tail = revisions(&current);
    assert_eq!((tail.len(), tail[0], tail[99]), (100, "4", "103"));
    f.event(SESSION, 104, "even", &[]);
    let older = f.read(json!({"sessionId":SESSION,"mode":"events","throughRev":"103","cursor":current["nextCursor"]}));
    assert_eq!(revisions(&older), ["1", "2", "3"]);
    assert!(older["nextCursor"].is_null());
    let page = f.read(json!({"sessionId":SESSION,"mode":"events","itemId":"even","afterRev":"1","throughRev":"8","limit":2}));
    assert_eq!(revisions(&page), ["2", "4"]);
    let resume = json!({"sessionId":SESSION,"mode":"events","cursor":page["nextCursor"]});
    let next = f.read(resume.clone());
    assert_eq!(next["throughRev"], "8");
    assert_eq!(revisions(&next), ["6", "8"]);
    assert_eq!(f.read(resume.clone()), next);
    for (field, value) in [
        ("itemId", "odd"),
        ("sessionId", OTHER),
        ("throughRev", "9"),
        ("afterRev", "0"),
    ] {
        let mut mismatched = resume.clone();
        mismatched[field] = json!(value);
        assert_eq!(
            f.client.rpc("board.read", mismatched)["error"]["code"],
            -32602
        );
    }
}

#[test]
fn board_read_event_pages_fit_one_mib_and_preserve_every_event() {
    let mut f = Fixture::new();
    let reference = json!({"kind":"textSummary","label":"Evidence","source":"result","available":true,"value":"e".repeat(2048)});
    let outputs = vec![reference; 100];
    for rev in 1..=7 {
        f.event(SESSION, rev, "item", &outputs);
    }
    let first = f.read(json!({"sessionId":SESSION,"mode":"events"}));
    assert!(serde_json::to_vec(&first).unwrap().len() <= 1024 * 1024);
    assert_eq!(revisions(&first), ["1", "2", "3", "4"]);
    let next = f.read(json!({"sessionId":SESSION,"mode":"events","cursor":first["nextCursor"]}));
    assert_eq!(revisions(&next), ["5", "6", "7"]);
    let current = f.read(json!({"sessionId":SESSION,"mode":"current"}));
    assert_eq!(revisions(&current), ["4", "5", "6", "7"]);
}

#[test]
fn board_read_chunk_retries_are_immutable_across_newer_board_reads() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut f = Fixture::new();
    let title = "x".repeat(2048);
    f.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    for i in 0..8000 {
        f.insert_item(i, &title);
    }
    f.event(SESSION, 1, "item", &[]);
    f.db.execute_batch("COMMIT").unwrap();

    let input = json!({"sessionId":SESSION,"mode":"current"});
    let result = f.client.call(
        "board.read",
        input.clone(),
        support::OVERSIZED_REPLY_TIMEOUT,
    );
    assert_eq!(result["mode"], "paged");
    let mut cursor = result["cursor"].clone();
    f.event(SESSION, 2, "item", &[]);
    let newer = f
        .client
        .call("board.read", input, support::OVERSIZED_REPLY_TIMEOUT);
    assert_ne!(newer["cursor"], cursor);
    let mut bytes = Vec::new();
    while !cursor.is_null() {
        let input = json!({"cursor":cursor});
        let page = f.client.call(
            "board.readChunk",
            input.clone(),
            support::OVERSIZED_REPLY_TIMEOUT,
        );
        assert_eq!(
            f.client
                .call("board.readChunk", input, support::OVERSIZED_REPLY_TIMEOUT),
            page
        );
        let raw = STANDARD.decode(page["base64"].as_str().unwrap()).unwrap();
        assert!(raw.len() <= 3 * 1024 * 1024);
        cursor = page["nextCursor"].clone();
        bytes.extend(raw);
    }
    assert!(bytes.len() > 16 * 1024 * 1024);
    let old: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(old["rev"], "1");
    assert_eq!(revisions(&old), ["1"]);
    let items = old["items"].as_array().unwrap();
    assert_eq!(items.len(), 8000);
    assert_eq!(items.last().unwrap()["itemId"], "7999");
}

#[test]
fn board_read_returns_a_frozen_manifest_and_marks_an_interrupted_replay_as_pruned() {
    let mut f = Fixture::new();
    for rev in 1..=2 {
        f.event(SESSION, rev, "item", &[]);
    }
    f.insert_item(1, "Retained");
    let first = f.read(json!({"sessionId":SESSION,"mode":"events","limit":1}));
    let archive = json!({"boardSummary":{"finalRev":"2","archivedAt":"2026-01-01","eventsPruned":true,
        "roleFinalStates":[],"keyMilestones":[],"summary":{"latestKind":"reported","latestTitle":"Step 2","doneCount":0,"totalCount":1}}});
    f.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    f.db.execute("DELETE FROM board_events WHERE session_id=?", [SESSION])
        .unwrap();
    f.db.execute(
        "INSERT INTO archive_records(session,record) VALUES(?,?)",
        params![SESSION, archive.to_string()],
    )
    .unwrap();
    f.db.execute_batch("COMMIT").unwrap();
    let continued =
        f.read(json!({"sessionId":SESSION,"mode":"events","cursor":first["nextCursor"]}));
    assert_eq!(continued["eventsPruned"], true);
    assert!(revisions(&continued).is_empty());
    let current = f.read(json!({"sessionId":SESSION,"mode":"current"}));
    assert_eq!(current["rev"], "2");
    assert_eq!(current["baselineRev"], "2");
    assert_eq!(current["archiveSummary"], archive["boardSummary"]);
    assert_eq!(current["items"][0]["title"], "Retained");
}

#[test]
fn board_read_legacy_archive_retains_its_conclusion_without_board_history() {
    let mut f = Fixture::new();
    let legacy = json!({
        "sessionId":SESSION,"outcome":"conclusionsOnly","files":[],"prs":[],"leftovers":[],
        "pending":[],"screens":[],"managerScreen":null,"summary":["Legacy conclusion"]
    });
    f.db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.phase','archived') WHERE id=?",
        [SESSION],
    )
    .unwrap();
    f.db.execute(
        "INSERT INTO archive_records(session,record) VALUES(?,?)",
        params![SESSION, legacy.to_string()],
    )
    .unwrap();
    let archive: troupe_contract::domain::ArchiveRecord = serde_json::from_value(f.client.call(
        "archive.get",
        json!({"id":SESSION}),
        support::RPC_TIMEOUT,
    ))
    .unwrap();
    assert!(matches!(
        archive.outcome,
        troupe_contract::domain::ArchiveOutcome::ConclusionsOnly
    ));
    assert_eq!(archive.summary, ["Legacy conclusion"]);
    assert!(archive.board_summary.is_none());
    let summary = f.read(json!({"sessionId":SESSION,"mode":"summary"}));
    assert_eq!(summary["rev"], "0");
    let current = f.read(json!({"sessionId":SESSION,"mode":"current"}));
    assert_eq!(current["rev"], "0");
    assert_eq!(current["summary"], summary["summary"]);
    assert!(revisions(&current).is_empty());
    assert!(current.get("archiveSummary").is_none());
}
