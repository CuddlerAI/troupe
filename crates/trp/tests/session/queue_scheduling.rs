use super::*;

fn texts(c: &mut Client, session: &Value) -> Vec<String> {
    get(c, session)["queuedMessages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| item["text"].as_str().unwrap().to_owned())
        .collect()
}

fn wire(core: &HcSession, name: &str) -> String {
    wait_within(
        HOOK_TIMEOUT,
        || {
            json!({
                "capture": name,
                "wire": fs::read_to_string(core.root().join(name)).ok(),
                "fix": "armed must not stay stuck at 0 after control commands or queueResume"
            })
        },
        |v| v["wire"].is_string(),
    )["wire"]
        .as_str()
        .unwrap()
        .trim()
        .to_owned()
}

#[test]
fn ready_paused_queue_keeps_fifo_and_resume_recovers_unarmed_active_state() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"user":"initial"},{"state":"working"},{"hook":"UserPromptSubmit"},
            {"await_file":"finish-initial"},{"assistant":"done"},{"hook":"Stop"},{"state":"idle"},
            {"capture_input":"first-wire","through":"first queued"},{"state":"working"},{"wait_input":true}
        ]),
    )?;
    session_state(&mut c, &session, "replying");
    enqueue(&mut c, &session, "first queued", &[], Value::Null);
    call(
        &mut c,
        "conversation.interrupt",
        json!({"sessionId":session["id"]}),
    );
    fs::write(core.root().join("finish-initial"), "")?;
    let ready = session_state(&mut c, &session, "ready");
    assert_eq!(ready["queuePaused"], true);
    enqueue(&mut c, &session, "last queued", &[], Value::Null);
    assert_eq!(
        texts(&mut c, &session),
        ["first queued", "last queued"],
        "mode: queue must append to a paused queue instead of delivering directly"
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let sent: usize = db.query_row(
        "SELECT COUNT(*) FROM manager_input_markers WHERE session=?",
        [session["id"].as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(
        sent, 0,
        "mode: queue must append to a paused queue instead of delivering directly"
    );
    let tx = db.unchecked_transaction()?;
    tx.execute(
        "UPDATE conversation_queue_state SET paused=0,armed=0 WHERE session=?",
        [session["id"].as_str()],
    )?;
    tx.execute(
        "UPDATE runtime_entities SET value=json_remove(value,'$.queuePaused') WHERE id=?",
        [session["id"].as_str()],
    )?;
    tx.commit()?;
    call(
        &mut c,
        "conversation.queueResume",
        json!({"sessionId":session["id"]}),
    );
    assert!(
        wire(&core, "first-wire").ends_with("first queued"),
        "armed must not stay stuck at 0 after control commands or queueResume"
    );
    assert_eq!(texts(&mut c, &session), ["last queued"]);
    Ok(())
}

#[test]
fn control_command_allows_next_item_without_a_turn_and_ready_queue_send_stays_behind_it()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"user":"initial"},{"state":"working"},{"hook":"UserPromptSubmit"},
            {"await_file":"finish-initial"},{"assistant":"done"},{"hook":"Stop"},{"state":"idle"},
            {"capture_input":"control-wire","through":"/compact"},
            {"capture_input":"first-wire","through":"first queued"},{"state":"working"},{"await_file":"start-first"},{"user_from_input":"first-wire"},
            {"state":"working"},{"hook":"UserPromptSubmit"},{"assistant":"first done"},{"hook":"Stop"},{"state":"idle"},
            {"capture_input":"second-wire","through":"second queued"},{"state":"working"},{"wait_input":true}
        ]),
    )?;
    session_state(&mut c, &session, "replying");
    for text in ["/compact", "first queued", "second queued"] {
        enqueue(&mut c, &session, text, &[], Value::Null);
    }
    fs::write(core.root().join("finish-initial"), "")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(wire(&core, "control-wire"), "/compact");
    assert!(
        wire(&core, "first-wire").ends_with("first queued"),
        "armed must not stay stuck at 0 after control commands or queueResume"
    );
    assert_eq!(get(&mut c, &session)["conversationState"]["kind"], "ready");
    assert!(!db.query_row(
        "SELECT armed FROM conversation_queue_state WHERE session=?",
        [session["id"].as_str()],
        |r| r.get::<_, bool>(0)
    )?);
    enqueue(&mut c, &session, "last queued", &[], Value::Null);
    assert_eq!(
        texts(&mut c, &session),
        ["second queued", "last queued"],
        "mode: queue must append after the current head while the CLI has not acknowledged its previous input"
    );
    call(
        &mut c,
        "conversation.queueResume",
        json!({"sessionId":session["id"]}),
    );
    assert_eq!(
        texts(&mut c, &session),
        ["second queued", "last queued"],
        "queueResume must wait for an unconfirmed terminal input"
    );
    fs::write(core.root().join("start-first"), "")?;
    assert!(wire(&core, "second-wire").ends_with("second queued"));
    Ok(())
}
