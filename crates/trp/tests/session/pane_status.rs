use super::*;

#[test]
fn codex_request_user_input_screen_blocks_a_working_role() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"idle"}, {"capture_input":"task"}, {"state":"working"},
            {"question":"Which option?","options":["A","B"],"collapsed":true},
            {"capture_input":"answer","clear_screen":true,"screen_after":"? Which option?\n\n  • A\n  • B\n\n• Ran ls\n"},
            {"state":"working"}, {"wait_input":true}
        ]})
        .to_string(),
    )?;
    role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let panes = start_role(&core, &mut c, "codex", "role:reviewer", json!([]));
    let pane = panes[0]["id"].clone();
    let blocked = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| p["state"]["activity"]["reason"] == "question",
    );
    assert_eq!(
        blocked["state"]["activity"]["message"],
        "Which option? (A · B)"
    );
    Ok(())
}

pub(super) fn codex_frame(name: &str) -> String {
    fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/codex_question")
            .join(name),
    )
    .unwrap()
}

fn assert_stays_for(c: &mut Client, pane: &Value, millis: u64, still: impl Fn(&Value) -> bool) {
    let until = std::time::Instant::now() + std::time::Duration::from_millis(millis);
    while std::time::Instant::now() < until {
        let state = call(c, "pane.get", json!({"id":pane}))["state"].clone();
        assert!(still(&state), "{state}");
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(40));
    }
}

pub(super) fn pane_notices(core: &HcSession, pane: &Value) -> Result<Vec<String>> {
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    Ok(db
        .prepare(
            "SELECT json_extract(event,'$.message') FROM events
             WHERE json_extract(event,'$.kind')='notification'
             AND json_extract(event,'$.paneId')=? ORDER BY sequence",
        )?
        .query_map([pane.as_str().unwrap()], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn start_codex_screens(
    core: &HcSession,
    screens: &[String],
    answered: &str,
    expected_first: &str,
) -> Result<(support::Process, Client, Value)> {
    install(core)?;
    let mut steps = vec![
        json!({"state":"idle"}),
        json!({"capture_input":"task"}),
        json!({"state":"working"}),
    ];
    for (index, screen) in screens.iter().enumerate() {
        steps.push(json!({"screen":screen}));
        steps.push(json!({"await_file":format!("frame-{index}")}));
    }
    steps.push(json!({"screen":codex_frame(answered)}));
    steps.push(json!({"wait_input":true}));
    fs::write(
        core.root().join("codex.json"),
        json!({ "steps": steps }).to_string(),
    )?;
    role_repo(core, &[])?;
    let (server, mut c) = control(core);
    let panes = start_role(core, &mut c, "codex", "role:reviewer", json!([]));
    let pane = panes[0]["id"].clone();
    let blocked = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| p["state"]["activity"]["reason"] == "question",
    );
    assert_eq!(blocked["state"]["activity"]["message"], expected_first);
    Ok((server, c, pane))
}

fn codex_question_frames_notify_once(frames: &[&str], answered: &str) -> Result<()> {
    let core = HcSession::start()?;
    let screens: Vec<String> = frames.iter().map(|name| codex_frame(name)).collect();
    let (_server, mut c, pane) =
        start_codex_screens(&core, &screens, answered, "Which option? (A · B)")?;
    let asking = |state: &Value| state["activity"]["reason"] == "question";
    for index in 0..frames.len() {
        assert_stays_for(&mut c, &pane, 1500, asking);
        fs::write(core.root().join(format!("frame-{index}")), "")?;
    }
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    assert_stays_for(&mut c, &pane, 1500, |state| {
        state["activity"]["kind"] == "working"
    });
    assert_eq!(pane_notices(&core, &pane)?, ["Which option? (A · B)"]);
    let session = call(&mut c, "pane.get", json!({"id":pane}))["sessionId"].clone();
    let page = call(
        &mut c,
        "board.read",
        json!({"mode":"events","sessionId":session}),
    );
    let edges: Vec<_> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| {
            event["from"] == pane && matches!(event["kind"].as_str(), Some("blocked" | "unblocked"))
        })
        .collect();
    assert_eq!(edges.len(), 2, "{page}");
    assert_eq!(edges[0]["kind"], "blocked");
    assert_eq!(edges[0]["packet"], "question");
    assert_eq!(edges[0]["detail"], "Which option? (A · B)");
    assert_eq!(edges[1]["kind"], "unblocked");

    Ok(())
}

#[test]
fn codex_question_countdown_and_expand_keep_one_blocked_notification() -> Result<()> {
    codex_question_frames_notify_once(
        &[
            "sol-collapsed.txt",
            "sol-countdown-20s.txt",
            "sol-countdown-15s.txt",
            "sol-expanded.txt",
        ],
        "sol-answered.txt",
    )
}

#[test]
fn codex_question_countdown_to_zero_keeps_one_blocked_notification() -> Result<()> {
    codex_question_frames_notify_once(
        &[
            "astra-collapsed.txt",
            "astra-countdown-20s.txt",
            "astra-countdown-19s.txt",
            "astra-countdown-1s.txt",
            "astra-countdown-ended.txt",
        ],
        "astra-answered.txt",
    )
}

fn pane_events_since(
    db: &rusqlite::Connection,
    watermark: i64,
    pane: &Value,
) -> Result<Vec<String>> {
    Ok(db
        .prepare(
            "SELECT json_extract(event,'$.kind') || ':' || coalesce(json_extract(event,'$.state.activity.kind'), json_extract(event,'$.reason.kind'), '')
             FROM events WHERE sequence>? AND json_extract(event,'$.paneId')=? ORDER BY sequence",
        )?
        .query_map(rusqlite::params![watermark, pane.as_str().unwrap()], |r| {
            r.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn wait_for_manager_drained(c: &mut Client, db: &rusqlite::Connection, session: &Value) {
    wait_until("manager queue drained", || {
        db.query_row(
            "SELECT count(*) FROM manager_queue WHERE session=?",
            [session["id"].as_str().unwrap()],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 0
    });
    wait_within(
        HOOK_TIMEOUT,
        || call(c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["kind"] == "idle",
    );
}

fn wait_for_screen_reads(core: &HcSession, terminal: &str, count: usize) {
    let trace = core.root().join("proxy.sock.trace");
    wait_within(
        HOOK_TIMEOUT,
        || {
            let seen = fs::read_to_string(&trace)
                .unwrap_or_default()
                .lines()
                .filter(|line| *line == terminal)
                .count();
            json!(seen)
        },
        |seen| seen.as_u64().unwrap() as usize >= count,
    );
}

#[test]
fn codex_question_titleless_then_titled_updates_state_without_renotifying() -> Result<()> {
    let core = HcSession::start()?;
    let screens = vec![
        "? 1 question\n  shift+← to answer".to_owned(),
        codex_frame("sol-collapsed.txt"),
    ];
    let (_server, mut c, pane) =
        start_codex_screens(&core, &screens, "sol-answered.txt", "1 question")?;
    fs::write(core.root().join("frame-0"), "")?;
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| {
            p["state"]["activity"]["reason"] == "question"
                && p["state"]["activity"]["message"] == "Which option? (A · B)"
        },
    );
    assert_eq!(pane_notices(&core, &pane)?, ["1 question"]);
    fs::write(core.root().join("frame-1"), "")?;
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    assert_eq!(pane_notices(&core, &pane)?, ["1 question"]);
    Ok(())
}

struct OpenQuestionRun {
    server: support::Process,
    client: Client,
    session: Value,
    pane: Value,
    terminal: String,
    db: rusqlite::Connection,
}

fn start_open_codex_question(
    manager_core: &HcSession,
    role_core: &HcSession,
    name: &str,
    mid_steps: &[Value],
) -> Result<OpenQuestionRun> {
    let mut role_codex = vec![
        json!({"state":"idle"}),
        json!({"capture_input":"task"}),
        json!({"state":"working"}),
        json!({"screen":codex_frame("sol-collapsed.txt")}),
    ];
    role_codex.extend_from_slice(mid_steps);
    role_codex.extend([
        json!({"await_file":"answer-now"}),
        json!({"screen":codex_frame("sol-answered.txt")}),
        json!({"await_file":"finish-now"}),
        json!({"state":"done"}),
        json!({"wait_input":true}),
    ]);
    let (server, mut client, session, row) = start_claude_manager_codex_role_on(
        manager_core,
        role_core,
        &[],
        name,
        CodexRoleScripts {
            manager_claude: json!([
                {"state":"idle"},
                {"capture_input":"notice-1","through":"</hc>"},
                {"state":"working"},
                {"state":"idle"},
                {"capture_input":"notice-2","through":"</hc>"},
                {"state":"working"},
                {"state":"idle"},
                {"wait_input":true}
            ]),
            role_codex: Value::Array(role_codex),
        },
    )?;
    let pane = row["id"].clone();
    let terminal = row["terminal"]["hcTerminalId"].as_str().unwrap().to_owned();
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut client, "pane.get", json!({"id":pane})),
        |p| {
            p["state"]["activity"]["reason"] == "question"
                && p["state"]["activity"]["message"] == "Which option? (A · B)"
        },
    );
    wait_until("manager received initial question notice", || {
        manager_core.root().join("notice-1").exists()
    });
    let first = fs::read_to_string(manager_core.root().join("notice-1"))?;
    assert!(first.contains("Which option? (A · B)"), "{first}");
    let db = rusqlite::Connection::open(manager_core.root().join("data/state.sqlite3"))?;
    wait_for_manager_drained(&mut client, &db, &session);
    assert_eq!(
        pane_notices(manager_core, &pane)?,
        ["Which option? (A · B)"]
    );
    Ok(OpenQuestionRun {
        server,
        client,
        session,
        pane,
        terminal,
        db,
    })
}

fn finish_open_codex_question(
    manager_core: &HcSession,
    role_core: &HcSession,
    client: &mut Client,
    db: &rusqlite::Connection,
    session: &Value,
    pane: &Value,
) -> Result<()> {
    fs::write(role_core.root().join("answer-now"), "")?;
    wait_within(
        HOOK_TIMEOUT,
        || call(client, "pane.get", json!({"id":pane})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    fs::write(role_core.root().join("finish-now"), "")?;
    wait_within(
        HOOK_TIMEOUT,
        || call(client, "pane.get", json!({"id":pane})),
        |p| p["state"]["activity"]["kind"] == "done",
    );
    wait_until("manager received completion notice", || {
        manager_core.root().join("notice-2").exists()
    });
    wait_for_manager_drained(client, db, session);
    let second = fs::read_to_string(manager_core.root().join("notice-2"))?;
    assert!(second.contains("Task complete"), "{second}");
    assert!(!second.contains("Which option?"), "{second}");
    assert_eq!(
        pane_notices(manager_core, pane)?,
        ["Which option? (A · B)", "Task complete"]
    );
    Ok(())
}

struct RestartedQuestion {
    _proxy: support::Process,
    _server: support::Process,
    client: Client,
    session: Value,
    pane: Value,
    db: rusqlite::Connection,
    watermark: i64,
}

struct ScreenChange<'a> {
    screen: &'a str,
    ready: fn(&str) -> bool,
}

fn restart_open_codex_question(
    core: &HcSession,
    name: &str,
    changed_screen: Option<ScreenChange<'_>>,
) -> Result<RestartedQuestion> {
    let mid_steps = match &changed_screen {
        None => Vec::new(),
        Some(change) => vec![
            json!({"await_file":"change-screen"}),
            json!({"screen":change.screen}),
        ],
    };
    let run = start_open_codex_question(core, core, name, &mid_steps)?;
    let watermark: i64 = run
        .db
        .query_row("SELECT max(sequence) FROM events", [], |r| r.get(0))?;

    drop(run.client);
    drop(run.server);
    if let Some(change) = changed_screen {
        fs::write(core.root().join("change-screen"), "")?;
        wait_until("restarted screen updated", || {
            core.hc()
                .args(["read", &run.terminal])
                .output()
                .ok()
                .filter(|out| out.status.success())
                .is_some_and(|out| (change.ready)(&String::from_utf8_lossy(&out.stdout)))
        });
    }
    let (_proxy, _server, client) = control_through_proxy(core, "trace-screen-reads");
    wait_for_screen_reads(core, &run.terminal, 2);
    Ok(RestartedQuestion {
        _proxy,
        _server,
        client,
        session: run.session,
        pane: run.pane,
        db: run.db,
        watermark,
    })
}

fn codex_question_same_across_control_restart(
    name: &str,
    changed_screen: Option<ScreenChange<'_>>,
) -> Result<()> {
    let core = HcSession::start()?;
    let mut restarted = restart_open_codex_question(&core, name, changed_screen)?;

    let state = call(
        &mut restarted.client,
        "pane.get",
        json!({"id":restarted.pane}),
    )["state"]
        .clone();
    assert_eq!(state["activity"]["reason"], "question", "{state}");
    assert_eq!(
        state["activity"]["message"], "Which option? (A · B)",
        "{state}"
    );
    let restart_events = pane_events_since(&restarted.db, restarted.watermark, &restarted.pane)?;
    assert!(restart_events.is_empty(), "{restart_events:?}");
    assert_eq!(
        pane_notices(&core, &restarted.pane)?,
        ["Which option? (A · B)"]
    );

    finish_open_codex_question(
        &core,
        &core,
        &mut restarted.client,
        &restarted.db,
        &restarted.session,
        &restarted.pane,
    )
}

#[test]
fn codex_question_open_across_control_restart_notifies_once_and_delivers_once_to_manager()
-> Result<()> {
    codex_question_same_across_control_restart("restart-question", None)
}

#[test]
fn codex_question_with_same_title_different_screen_across_control_restart_notifies_once()
-> Result<()> {
    codex_question_same_across_control_restart(
        "restart-title-only",
        Some(ScreenChange {
            screen: "? Which option?\n\n? 1 question\n  shift+← to answer",
            ready: |text| {
                text.contains("? Which option?")
                    && text.contains("? 1 question")
                    && !text.contains("A")
            },
        }),
    )
}

#[test]
fn codex_question_with_same_title_different_options_across_control_restart_notifies_again()
-> Result<()> {
    let core = HcSession::start()?;
    let mut restarted = restart_open_codex_question(
        &core,
        "restart-new-options",
        Some(ScreenChange {
            screen: "? Which option?\n\n  • C\n  • D\n\n? 1 question\n  shift+← to answer",
            ready: |text| {
                text.contains("? Which option?")
                    && text.contains("C")
                    && text.contains("D")
                    && !text.contains("A")
            },
        }),
    )?;

    let state = call(
        &mut restarted.client,
        "pane.get",
        json!({"id":restarted.pane}),
    )["state"]
        .clone();
    assert_eq!(state["activity"]["reason"], "question", "{state}");
    assert_eq!(
        state["activity"]["message"], "Which option? (C · D)",
        "{state}"
    );
    let restart_events = pane_events_since(&restarted.db, restarted.watermark, &restarted.pane)?;
    assert_eq!(
        restart_events,
        ["notification:blocked", "paneStateChanged:blocked"],
        "{restart_events:?}"
    );
    wait_until("manager received new question notice", || {
        core.root().join("notice-2").exists()
    });
    wait_for_manager_drained(&mut restarted.client, &restarted.db, &restarted.session);
    let second = fs::read_to_string(core.root().join("notice-2"))?;
    assert!(second.contains("Which option? (C · D)"), "{second}");
    assert_eq!(
        pane_notices(&core, &restarted.pane)?,
        ["Which option? (A · B)", "Which option? (C · D)"]
    );
    Ok(())
}

fn wait_for_pane_delivery(
    db: &rusqlite::Connection,
    pane: &Value,
    limit: std::time::Duration,
    expected: &[&str],
) {
    wait_within(
        limit,
        || {
            json!(
                db.query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [pane.as_str().unwrap()],
                    |r| r.get::<_, String>(0),
                )
                .unwrap()
            )
        },
        |delivery| {
            delivery
                .as_str()
                .is_some_and(|value| expected.contains(&value))
        },
    );
}

#[test]
fn codex_question_open_across_machine_offline_notifies_once_and_delivers_once_to_manager()
-> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let route = local.add_remote("worker", &remote)?;
    let mut run = start_open_codex_question(&local, &remote, "offline-question", &[])?;
    wait_for_pane_delivery(
        &run.db,
        &run.pane,
        std::time::Duration::from_secs(40),
        &["complete"],
    );

    drop(route);
    let offline = wait_within(
        HOOK_TIMEOUT,
        || call(&mut run.client, "pane.get", json!({"id":run.pane})),
        |p| p["state"]["reason"] == "offline",
    );
    assert_eq!(offline["state"]["lastKnown"]["reason"], "question");
    assert_eq!(
        offline["state"]["lastKnown"]["message"],
        "Which option? (A · B)"
    );
    let watermark: i64 = run
        .db
        .query_row("SELECT max(sequence) FROM events", [], |r| r.get(0))?;

    let _route = local.add_remote("worker", &remote)?;
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut run.client, "pane.get", json!({"id":run.pane})),
        |p| {
            p["state"]["kind"] == "known"
                && p["state"]["activity"]["reason"] == "question"
                && p["state"]["activity"]["message"] == "Which option? (A · B)"
        },
    );
    let reconnect_events = pane_events_since(&run.db, watermark, &run.pane)?;
    assert_eq!(
        reconnect_events,
        ["paneStateChanged:blocked"],
        "{reconnect_events:?}"
    );
    assert_eq!(pane_notices(&local, &run.pane)?, ["Which option? (A · B)"]);

    finish_open_codex_question(
        &local,
        &remote,
        &mut run.client,
        &run.db,
        &run.session,
        &run.pane,
    )
}

#[test]
fn role_process_exit_emits_exit_notification_and_notifies_manager() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut c, session, row) = start_claude_manager_codex_role(
        &core,
        &[],
        "exit-notice",
        CodexRoleScripts {
            manager_claude: json!([
                {"state":"idle"},
                {"capture_input":"exit-notice","through":"</hc>"},
                {"state":"working"},
                {"state":"idle"},
                {"wait_input":true}
            ]),
            role_codex: json!([
                {"state":"idle"},
                {"capture_input":"task"},
                {"state":"working"},
                {"await_file":"exit-now"}
            ]),
        },
    )?;
    let pane = row["id"].clone();
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_for_pane_delivery(&db, &pane, HOOK_TIMEOUT, &["sent", "complete"]);
    fs::write(core.root().join("exit-now"), "")?;
    let exited = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| p["state"]["activity"]["actions"] == json!(["relaunch"]),
    );
    assert_eq!(exited["state"]["activity"]["reason"], "error");
    assert_eq!(exited["state"]["activity"]["message"], "User exited CLI");
    let notices: Vec<(String, String)> = db
        .prepare(
            "SELECT json_extract(event,'$.reason.kind'), json_extract(event,'$.message')
             FROM events
             WHERE json_extract(event,'$.kind')='notification'
             AND json_extract(event,'$.paneId')=? ORDER BY sequence",
        )?
        .query_map([pane.as_str().unwrap()], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(notices, [("exit".to_owned(), "User exited CLI".to_owned())]);
    wait_until("manager received exit notice", || {
        core.root().join("exit-notice").exists()
    });
    wait_for_manager_drained(&mut c, &db, &session);
    let notice = fs::read_to_string(core.root().join("exit-notice"))?;
    assert!(notice.contains("reviewer User exited CLI"), "{notice}");
    Ok(())
}

#[test]
fn codex_question_left_unanswered_past_the_stall_limit_is_not_notified_again() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut c, session, row) = start_claude_manager_codex_role(
        &core,
        &[("TROUPE_STALLED_SECS", "2")],
        "stall",
        CodexRoleScripts {
            manager_claude: json!([
                {"state":"idle"},
                {"capture_input":"blocked-notice","through":"</hc>"},
                {"await_file":"watch-stall"},
                {"state":"working"},
                {"run":["echo","working"]},
                {"await_file":"manager-resume"},
                {"run":["echo","resumed"]},
                {"wait_input":true}
            ]),
            role_codex: json!([
                {"state":"idle"},
                {"capture_input":"task"},
                {"state":"working"},
                {"screen":codex_frame("astra-countdown-ended.txt")},
                {"await_file":"answer-now"},
                {"screen":codex_frame("astra-answered.txt")},
                {"wait_input":true}
            ]),
        },
    )?;
    let pane = row["id"].clone();
    let blocked = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| p["state"]["activity"]["reason"] == "question",
    );
    assert_eq!(
        blocked["state"]["activity"]["message"],
        "Which option? (A · B)"
    );
    wait_until("manager received blocked notice", || {
        core.root().join("blocked-notice").exists()
    });

    let shorter_than_default_sample_interval = std::time::Duration::from_secs(15);
    let manager_state = |c: &mut Client| {
        call(c, "session.get", json!({"id":session["id"]}))["managerState"].clone()
    };
    for trigger in ["watch-stall", "manager-resume"] {
        fs::write(core.root().join(trigger), "")?;
        wait_within(
            HOOK_TIMEOUT,
            || manager_state(&mut c),
            |s| s["activity"]["kind"] == "working",
        );
        wait_within(
            shorter_than_default_sample_interval,
            || manager_state(&mut c),
            |s| s["reason"] == "stalled",
        );
        let still_blocked = call(&mut c, "pane.get", json!({"id":pane}));
        assert_eq!(still_blocked["state"]["activity"]["reason"], "question");
        assert_eq!(
            still_blocked["state"]["activity"]["message"],
            "Which option? (A · B)"
        );
    }
    assert_eq!(pane_notices(&core, &pane)?, ["Which option? (A · B)"]);

    fs::write(core.root().join("answer-now"), "")?;
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    wait_within(
        shorter_than_default_sample_interval,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| p["state"]["reason"] == "stalled",
    );
    assert_eq!(
        pane_notices(&core, &pane)?,
        ["Which option? (A · B)", "Screen unchanged for too long"]
    );
    Ok(())
}

#[test]
fn osc_permission_on_agy_manager_opens_the_terminal_and_idle_ends_reply() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut client) = control(&core);
    let session = cli_manager(
        &core,
        &mut client,
        "agy",
        json!([
            {"state":"working"}, {"hook":"PreInvocation"}, {"await_file":"block"},
            {"state":"blocked","kind":"permission","msg":"Allow read?"}, {"await_file":"interrupt"},
            {"assistant":"Last line"},{"state":"idle"}, {"wait_input":true}
        ]),
    )?;
    session_state(&mut client, &session, "replying");
    fs::write(core.root().join("block"), "")?;
    let blocked = wait_for(
        || call(&mut client, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["reason"] == "permission",
    );
    let card = history(&mut client, &session, 1).pop().unwrap();
    assert_eq!(card["content"]["action"]["kind"], "openTerminal");
    assert_eq!(
        card["content"]["action"]["terminal"],
        blocked["managerTerminal"]
    );
    fs::write(core.root().join("interrupt"), "")?;
    let idle = wait_within(
        HOOK_TIMEOUT,
        || call(&mut client, "session.get", json!({"id":session["id"]})),
        |s| {
            s["managerState"]["activity"]["kind"] == "idle"
                && s["conversationState"]["kind"] == "ready"
        },
    );
    assert_eq!(idle["conversationState"]["kind"], "ready");
    let board = call(
        &mut client,
        "board.read",
        json!({"sessionId":session["id"],"mode":"current"}),
    );
    let edges: Vec<_> = board["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "blocked" || e["kind"] == "unblocked")
        .map(|e| (&e["from"], &e["to"], e["kind"].as_str().unwrap()))
        .collect();
    let actor = &session["managerId"];
    assert_eq!(
        edges,
        [(actor, actor, "blocked"), (actor, actor, "unblocked")]
    );
    let page = call(
        &mut client,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":50}),
    );
    assert!(page.to_string().contains("Last line"), "{page}");
    Ok(())
}

#[test]
fn role_turn_is_done_after_quiet_period_and_seen_on_another_client() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("claude.json"), json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"await_file":"permit"},
        {"state":"blocked","kind":"permission","id":"child","msg":"Read configuration"},{"await_file":"finish"},
        {"state":"done"},{"state":"idle"},{"await_file":"clear"},{"state":"clear","id":"child"},{"await_file":"next-round"},{"state":"working"},{"await_file":"brief-done"},{"state":"done"},{"await_file":"back-to-work"},{"state":"working"},{"await_file":"next-done"},{"state":"done"},{"await_file":"exit"}
    ]}).to_string())?;
    let (_server, mut client) = control(&core);
    let (_, wt) = start_claude_fixture(&mut client, &core, &core, "role:reviewer", json!([]))?;
    wait_until("first task", || core.root().join("task").exists());
    fs::write(core.root().join("permit"), "")?;
    wait_for(
        || call(&mut client, "worktree.get", json!({"id":wt["id"]})),
        |w| w["activity"]["reason"] == "permission",
    );
    let pane = call(&mut client, "pane.list", json!({}))[0].clone();
    assert_eq!(pane["state"]["activity"]["message"], "Read configuration");
    let started = std::time::Instant::now();
    fs::write(core.root().join("finish"), "")?;
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(1600));
    assert_eq!(
        call(&mut client, "pane.get", json!({"id":pane["id"]}))["state"]["activity"]["reason"],
        "permission"
    );
    fs::write(core.root().join("clear"), "")?;
    wait_for(
        || call(&mut client, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "done",
    );
    assert!(started.elapsed() >= std::time::Duration::from_millis(1450));
    let mut second = Client::connect(&core.root().join("data"));
    second.handshake("second", None);
    call(
        &mut second,
        "client.seen",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"at":"2099-01-01T00:00:00Z"}),
    );
    let seen = call(&mut client, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(seen["state"]["activity"]["kind"], "idle");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert!(db.query_row(
        "SELECT julianday(?) <= julianday('now')",
        [seen["seenAt"].as_str().unwrap()],
        |row| row.get::<_, bool>(0)
    )?);

    fs::write(core.root().join("next-round"), "")?;
    wait_for(
        || call(&mut client, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    let after_first: i64 = db.query_row("SELECT max(sequence) FROM events", [], |r| r.get(0))?;
    fs::write(core.root().join("brief-done"), "")?;
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(450));
    fs::write(core.root().join("back-to-work"), "")?;
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(1600));
    let false_completions:i64=db.query_row("SELECT count(*) FROM events WHERE sequence>? AND json_extract(event,'$.paneId')=? AND (json_extract(event,'$.state.activity.kind')='done' OR json_extract(event,'$.reason.kind')='turnCompleted')",rusqlite::params![after_first,pane["id"].as_str().unwrap()],|r|r.get(0))?;
    assert_eq!(false_completions, 0);
    call(
        &mut second,
        "client.seen",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"at":"2099-01-01T00:00:00Z"}),
    );
    assert_eq!(
        call(&mut client, "pane.get", json!({"id":pane["id"]}))["state"]["activity"]["kind"],
        "working"
    );
    let settled = std::time::Instant::now();
    fs::write(core.root().join("next-done"), "")?;
    wait_for(
        || call(&mut client, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "done",
    );
    assert!(settled.elapsed() >= std::time::Duration::from_millis(1450));
    call(
        &mut client,
        "client.seen",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"at":"2000-01-01T00:00:00Z"}),
    );
    assert_eq!(
        call(&mut client, "pane.get", json!({"id":pane["id"]}))["state"]["activity"]["kind"],
        "idle"
    );
    fs::write(core.root().join("exit"), "")?;
    wait_for(
        || call(&mut client, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["actions"] == json!(["relaunch"]),
    );
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"second-task"},{"wait_input":true}]}"#,
    )?;
    call(&mut client, "pane.relaunch", json!({"id":pane["id"]}));
    wait_until("manual relaunch", || {
        core.root().join("second-task").exists()
    });
    assert_ne!(
        call(&mut client, "pane.get", json!({"id":pane["id"]}))["terminal"],
        pane["terminal"]
    );
    Ok(())
}

#[test]
fn relaunching_after_clean_cli_exit_does_not_wait_for_launch_watch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"exit"}]})
            .to_string(),
    )?;
    let (_proxy, _server, mut client) = control_through_proxy(&core, "hold-finished-launch-get");
    let panes = start_role(&core, &mut client, "claude", "role:reviewer", json!([]));
    let id = panes[0]["id"].clone();
    let old_terminal = panes[0]["terminal"].clone();
    wait_until("first task", || core.root().join("task").exists());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_for_pane_delivery(&db, &id, HOOK_TIMEOUT, &["sent", "complete"]);
    fs::write(core.root().join("exit"), "")?;
    let exited = wait_for(
        || call(&mut client, "pane.get", json!({"id":id})),
        |p| p["state"]["activity"]["actions"] == json!(["relaunch"]),
    );
    assert_eq!(exited["state"]["activity"]["message"], "User exited CLI");
    assert_eq!(
        super::fallback::capture(&core, "proxy.sock.trace"),
        old_terminal["hcTerminalId"].as_str().unwrap()
    );
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[{"await_file":"allow-idle"},{"state":"idle"},{"capture_input":"second-task"},{"await_file":"hold"}]})
            .to_string(),
    )?;
    call(&mut client, "pane.relaunch", json!({"id":id}));
    fs::write(core.root().join("proxy.sock.release"), "")?;
    assert_eq!(
        super::fallback::capture(&core, "proxy.sock.released"),
        old_terminal["hcTerminalId"].as_str().unwrap()
    );
    let relaunched = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.get", json!({"id":id})),
        |p| p["terminal"].is_object() && p["terminal"] != old_terminal,
    );
    fs::write(core.root().join("allow-idle"), "")?;
    wait_until("manual relaunch first task", || {
        core.root().join("second-task").exists()
    });
    let after = call(&mut client, "pane.get", json!({"id":id}));
    assert_eq!(after["terminal"], relaunched["terminal"]);
    assert_eq!(after["state"]["activity"]["kind"], "idle");
    Ok(())
}

#[test]
fn stalled_working_manager_keeps_twenty_lines_and_recovers_on_screen_output() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_STALLED_SECS", "2")]);
    let manager = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"run":["seq","1","25"]},{"state":"working"},{"await_file":"resume"},
            {"run":["echo","resumed"]},{"wait_input":true}
        ]),
    )?;
    let get = |c: &mut Client| {
        call(c, "session.get", json!({"id":manager["id"]}))["managerState"].clone()
    };
    wait_for(|| get(&mut c), |p| p["activity"]["kind"] == "working");
    let stalled = wait_for(|| get(&mut c), |p| p["reason"] == "stalled");
    assert_eq!(stalled["lastLines"].as_array().unwrap().len(), 20);
    assert_eq!(stalled["lastLines"][19], "25");
    fs::write(core.root().join("resume"), "")?;
    wait_for(|| get(&mut c), |p| p["activity"]["kind"] == "working");
    Ok(())
}

#[test]
fn two_roles_handoff_without_idle_or_done_and_shell_does_not_contribute() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let m = setup(&mut c, &core, "", json!([]));
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"capture_launch":"manager-started"},{"state":"idle"},{"await_file":"never"}]}"#,
    )?;
    let session = c.call(
        "session.create",
        json!({"name":"relay","managerId":m["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerTerminal"].is_object(),
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    fs::write(
        core.root()
            .join(c.project_runs("sample"))
            .join(number)
            .join("task.md"),
        "relay",
    )?;
    wait_until("Manager is running its script", || {
        core.root().join("manager-started").exists()
    });
    let gate = |name: &str| json!({"run":["sh","-c",format!("while [ ! -f \"$HOME/$TROUPE_PANE.{name}\" ]; do sleep 0.02; done")]});
    fs::write(core.root().join("codex.json"),json!({"steps":[
        {"state":"idle"},{"wait_input":true},gate("warm"),{"state":"working"},gate("pause"),{"state":"idle"},gate("start"),{"state":"working"},gate("block"),{"state":"blocked","kind":"question"},gate("done"),{"state":"done"},{"wait_input":true}
    ]}).to_string())?;
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"name":"relay","sessionId":session["id"]}),
    );
    let roles = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |rows| {
            rows.as_array()
                .is_some_and(|ps| ps.len() == 2 && ps.iter().all(|p| p["terminal"].is_object()))
        },
    );
    let signal = |index: usize, name: &str| {
        fs::write(
            core.root().join(format!(
                "{}.{name}",
                roles[index]["shortId"].as_str().unwrap()
            )),
            "",
        )
    };
    let status =
        |c: &mut Client| call(c, "worktree.get", json!({"id":wt["id"]}))["activity"].clone();
    signal(0, "warm")?;
    signal(1, "warm")?;
    wait_for(
        || call(&mut c, "pane.list", json!({})),
        |ps| {
            ps.as_array()
                .unwrap()
                .iter()
                .all(|p| p["state"]["activity"]["kind"] == "working")
        },
    );
    signal(0, "pause")?;
    signal(0, "start")?;
    wait_for(|| status(&mut c), |a| a["kind"] == "working");
    signal(0, "block")?;
    wait_for(|| status(&mut c), |a| a["reason"] == "question");
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":roles[1]["id"]}))["state"]["activity"]["kind"],
        "working"
    );
    signal(1, "pause")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":roles[1]["id"]})),
        |p| p["state"]["activity"]["kind"] == "idle",
    );
    signal(0, "done")?;
    wait_for(|| status(&mut c), |a| a["kind"] == "working");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let watermark: i64 = db.query_row("SELECT max(sequence) FROM events", [], |r| r.get(0))?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":roles[0]["id"]})),
        |p| p["state"]["activity"]["kind"] == "done",
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(3));
    signal(1, "start")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":roles[1]["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    let flickers:i64=db.query_row("SELECT count(*) FROM events WHERE sequence>? AND json_extract(event,'$.change.entity.value.id')=? AND json_extract(event,'$.change.entity.value.activity.kind') IN ('idle','done')",
        rusqlite::params![watermark,wt["id"].as_str().unwrap()],|r|r.get(0))?;
    assert_eq!(flickers, 0);
    let mut shell = roles[0].clone();
    shell["id"] = json!("pane:shell");
    shell["role"] = Value::Null;
    shell["state"] = json!({"kind":"known","activity":{"kind":"working"}});
    db.execute(
        "INSERT INTO runtime_entities VALUES('pane:shell','pane',?)",
        [shell.to_string()],
    )?;
    signal(1, "block")?;
    wait_for(|| status(&mut c), |a| a["kind"] == "blocked");
    signal(1, "done")?;
    wait_for(|| status(&mut c), |a| a["kind"] == "working");
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(9));
    assert_eq!(status(&mut c)["kind"], "working");
    wait_for(|| status(&mut c), |a| a["kind"] == "done");
    Ok(())
}

#[test]
fn disconnected_machine_restores_unseen_done_after_reconnect() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let route = local.add_remote("worker", &remote)?;
    install(&remote)?;
    let (_server, mut client) = control(&local);
    let session = cli_manager(
        &remote,
        &mut client,
        "codex",
        json!([
            {"state":"blocked","kind":"permission","msg":"First"},{"await_file":"resume"},{"state":"working"},
            {"await_file":"again"},{"state":"blocked","kind":"permission","msg":"Again"},{"await_file":"done"},{"state":"done"},{"wait_input":true}
        ]),
    )?;
    let status = |c: &mut Client| {
        call(c, "session.get", json!({"id":session["id"]}))["managerState"].clone()
    };
    wait_for(
        || status(&mut client),
        |s| s["activity"]["reason"] == "permission",
    );
    drop(route);
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(10));
    wait_for(|| status(&mut client), |s| s["reason"] == "offline");
    fs::write(remote.root().join("resume"), "")?;
    let route = local.add_remote("worker", &remote)?;
    wait_for(
        || status(&mut client),
        |s| s["activity"]["kind"] == "working",
    );
    fs::write(remote.root().join("again"), "")?;
    wait_for(
        || status(&mut client),
        |s| s["activity"]["message"] == "Again",
    );
    let entries = history(&mut client, &session, 2);
    assert_eq!(entries.last().unwrap()["content"]["text"], "Again");
    fs::write(remote.root().join("done"), "")?;
    wait_for(|| status(&mut client), |s| s["activity"]["kind"] == "done");
    drop(route);
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(10));
    let offline = wait_for(|| status(&mut client), |s| s["reason"] == "offline");
    assert_eq!(offline["lastKnown"]["kind"], "done");
    let _route = local.add_remote("worker", &remote)?;
    wait_for(|| status(&mut client), |s| s["activity"]["kind"] == "done");
    Ok(())
}

#[test]
fn permission_hook_and_osc_share_a_single_manager_card() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let manager = cli_manager(
        &core,
        &mut c,
        "claude",
        json!([
            {"state":"working"},{"hook":"PermissionRequest"},{"await_file":"blocked"},
            {"state":"blocked","kind":"permission","msg":"Confirm"},{"await_file":"resume"},
            {"state":"working"},{"await_file":"again"},{"state":"blocked","kind":"permission","msg":"Confirm"},
            {"hook":"PermissionRequest"},{"hook":"Stop"},{"wait_input":true}
        ]),
    )?;
    history(&mut c, &manager, 1);
    let get = |c: &mut Client| {
        call(c, "session.get", json!({"id":manager["id"]}))["managerState"].clone()
    };
    fs::write(core.root().join("blocked"), "")?;
    wait_for(|| get(&mut c), |p| p["activity"]["reason"] == "permission");
    fs::write(core.root().join("resume"), "")?;
    wait_for(|| get(&mut c), |p| p["activity"]["kind"] == "working");
    fs::write(core.root().join("again"), "")?;
    history(&mut c, &manager, 2);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("second hook processed", || {
        db.query_row("SELECT count(*) FROM doc_reports WHERE short=? AND json_extract(data,'$.hook_event_name')='Stop'",
        [manager["managerShortId"].as_str().unwrap()],|r|r.get::<_,u32>(0)).unwrap()>0
    });
    let entries = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":manager["id"],"limit":50}),
    );
    assert_eq!(
        entries["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["content"]["promptKind"] == "permission")
            .count(),
        2,
        "{entries}"
    );
    Ok(())
}

#[test]
fn closing_a_blocked_role_records_one_unblocked_edge() -> Result<()> {
    let core = HcSession::start()?;
    let mut run = start_open_codex_question(&core, &core, "close-blocked", &[])?;
    let id = &run.pane;
    for _ in 0..2 {
        call(
            &mut run.client,
            "pane.close",
            json!({"id":id,"confirmWorking":true}),
        );
    }
    let board = call(
        &mut run.client,
        "board.read",
        json!({"sessionId":run.session["id"],"mode":"current"}),
    );
    let edges: Vec<_> = board["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["from"] == *id)
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(edges, ["blocked", "unblocked"]);
    Ok(())
}
