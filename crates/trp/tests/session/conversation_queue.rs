use super::*;

#[path = "queue_scheduling.rs"]
mod scheduling;

fn get(c: &mut Client, session: &Value) -> Value {
    call(c, "session.get", json!({"id":session["id"]}))
}

fn attachment(c: &mut Client, session: &Value, name: &str) -> Value {
    let draft = attachments::upload(c, session, name, b"queued");
    call(c, "conversation.finishAttachment", draft)
}

fn enqueue(c: &mut Client, session: &Value, text: &str, files: &[&Value], quote: Value) {
    let ids: Vec<_> = files.iter().map(|file| &file["id"]).collect();
    call(
        c,
        "conversation.send",
        json!({"sessionId":session["id"],"mode":"queue","text":text,"attachmentIds":ids,"quote":quote}),
    );
}

#[test]
fn conversation_retries_unsettled_input_on_the_same_manager() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"wire","through":"hello"},
            {"state":"working"},{"await_file":"hold"}
        ]),
    )?;
    fs::write(core.root().join("proxy.sock.arm"), "unsettled")?;
    c.send(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"hello"}),
    );
    let addr = fallback::capture(&core, "proxy.sock.trace");
    assert_eq!(session["managerTerminal"]["hcTerminalId"], addr);
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let reply = c.receive_with_timeout(MANAGER_LAUNCH_TIMEOUT);
    assert!(reply.get("result").is_some(), "{reply}");
    for step in ["checked", "retried"] {
        assert_eq!(
            fs::read_to_string(core.root().join(format!("proxy.sock.{step}")))?,
            addr
        );
    }
    assert!(fallback::capture(&core, "wire").trim().ends_with("hello"));
    assert_eq!(
        contents(&history(&mut c, &session, 1)),
        [said("user", "hello")]
    );
    Ok(())
}

#[test]
fn conversation_retries_stop_if_the_manager_changes_during_terminal_get() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"wire"},{"await_file":"hold"}
        ]),
    )?;
    fs::write(core.root().join("proxy.sock.arm"), "unsettled")?;
    fs::write(core.root().join("proxy.sock.hold"), "")?;
    c.send(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"stale"}),
    );
    wait_input_retry_check(&core);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.managerTerminal.hcTerminalId','replacement') WHERE id=?",
        [session["id"].as_str()])?, 1);
    fs::write(core.root().join("proxy.sock.release"), "")?;
    assert_eq!(
        c.receive()["error"]["message"],
        "hc terminal.send: unavailable"
    );
    assert!(!core.root().join("proxy.sock.retried").exists());
    assert!(history(&mut c, &session, 0).is_empty());
    Ok(())
}

#[test]
fn conversation_retries_unsettled_input_until_timeout_then_releases_the_attachment() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"wire","through":"retry.log]"},
            {"state":"working"},{"await_file":"hold"}
        ]),
    )?;
    let file = attachment(&mut c, &session, "retry.log");
    let send = json!({"sessionId":session["id"],"text":"inspect","attachmentIds":[file["id"]]});
    fs::write(core.root().join("proxy.sock.arm"), "unsettled")?;
    c.send("conversation.send", send.clone());
    let reply = c.receive_with_timeout(MANAGER_LAUNCH_TIMEOUT);
    assert_eq!(reply["error"]["message"], "hc terminal.send: unavailable");
    assert!(core.root().join("proxy.sock.retried").exists());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    for table in [
        "pending_manager_inputs",
        "manager_input_markers",
        "conversation_entries",
    ] {
        assert_eq!(
            db.query_row(
                &format!("SELECT count(*) FROM {table} WHERE session=?"),
                [session["id"].as_str()],
                |r| r.get::<_, usize>(0)
            )?,
            0,
            "{table}"
        );
    }
    assert!(db.query_row(
        "SELECT sent_entry_id IS NULL FROM conversation_attachments WHERE id=?",
        [file["id"].as_str()],
        |r| r.get::<_, bool>(0)
    )?);
    fs::write(core.root().join("proxy.sock.release"), "")?;
    c.call("conversation.send", send, MANAGER_LAUNCH_TIMEOUT);
    assert!(fallback::capture(&core, "wire").contains("retry.log]"));
    let entries = history(&mut c, &session, 1);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["content"]["attachments"][0]["id"], file["id"]);
    Ok(())
}

#[test]
fn conversation_retries_unsettled_automatic_queue_without_losing_the_claimed_message() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"user":"first"},{"state":"working"},{"hook":"UserPromptSubmit"},
            {"await_file":"finish"},{"assistant":"done"},{"hook":"Stop"},{"state":"idle"},
            {"capture_input":"wire","through":"queue.log]"},{"await_file":"hold"}
        ]),
    )?;
    session_state(&mut c, &session, "replying");
    let file = attachment(&mut c, &session, "queue.log");
    enqueue(&mut c, &session, "queued", &[&file], Value::Null);
    let queued = get(&mut c, &session)["queuedMessages"].clone();
    fs::write(core.root().join("proxy.sock.arm"), "unsettled")?;
    fs::write(core.root().join("finish"), "")?;
    fallback::capture(&core, "proxy.sock.closed");
    let current = get(&mut c, &session);
    assert_eq!(current["queuedMessages"], queued);
    assert_ne!(current["queuePaused"], true);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert!(db.query_row(
        "SELECT q.submission_id IS NULL AND s.armed AND NOT s.paused AND f.sent_entry_id IS NULL
            AND NOT EXISTS(SELECT 1 FROM pending_manager_inputs WHERE session=q.session)
            AND NOT EXISTS(SELECT 1 FROM manager_input_markers WHERE session=q.session)
         FROM conversation_queue q JOIN conversation_queue_state s USING(session)
         JOIN conversation_attachments f ON f.queue_id=q.id WHERE q.id=? AND f.id=?",
        rusqlite::params![queued[0]["id"].as_str(), file["id"].as_str()],
        |r| r.get::<_, bool>(0)
    )?);
    assert_eq!(history(&mut c, &session, 2).len(), 2);
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let entries = history(&mut c, &session, 3);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[2]["content"]["text"], "queued");
    assert!(fallback::capture(&core, "wire").contains("queue.log]"));
    assert!(get(&mut c, &session)["queuedMessages"].is_null());
    Ok(())
}

#[test]
fn queue_edits_reorder_files_and_delivers_one_quoted_message_per_turn() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"user":"initial"},{"state":"working"},{"hook":"UserPromptSubmit"},
            {"await_file":"finish-initial"},{"assistant":"done"},{"hook":"Stop"},{"state":"idle"},
            {"capture_input":"first-wire","through":"keep.log]"},{"user_from_input":"first-wire"},
            {"state":"working"},{"hook":"UserPromptSubmit"},{"await_file":"finish-first"},
            {"assistant":"received"},{"hook":"Stop"},{"state":"idle"},
            {"capture_input":"second-wire","through":"second text"},{"user_from_input":"second-wire"},
            {"state":"working"},{"hook":"UserPromptSubmit"},{"assistant":"finished"},{"hook":"Stop"},{"state":"idle"},{"wait_input":true}
        ]),
    )?;
    let id = &session["id"];
    session_state(&mut c, &session, "replying");
    let keep = attachment(&mut c, &session, "keep.log");
    let discard = attachment(&mut c, &session, "discard.log");
    let deleted = attachment(&mut c, &session, "delete.log");
    let quote = json!({"entryId":"one","author":"Manager","excerpt":"first\nsecond"});
    enqueue(&mut c, &session, "second text", &[], Value::Null);
    enqueue(&mut c, &session, "draft", &[&keep, &discard], quote.clone());
    enqueue(&mut c, &session, "", &[&deleted], Value::Null);
    let snapshot = get(&mut c, &session);
    let items = snapshot["queuedMessages"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    let (second, first, removed) = (&items[0]["id"], &items[1]["id"], &items[2]["id"]);
    for method in ["conversation.send", "conversation.deleteAttachment"] {
        let request = if method == "conversation.send" {
            json!({"sessionId":id,"text":"duplicate","attachmentIds":[keep["id"]]})
        } else {
            json!({"sessionId":id,"attachmentId":keep["id"]})
        };
        assert_eq!(c.rpc(method, request)["error"]["code"], -32602);
    }
    assert_eq!(c.rpc("conversation.queueUpdate",json!({"sessionId":id,"messageId":removed,"text":" ","removeAttachmentIds":[deleted["id"]]}))["error"]["code"], -32602);
    call(
        &mut c,
        "conversation.queueUpdate",
        json!({"sessionId":id,"messageId":first,"text":"edited","removeAttachmentIds":[discard["id"]]}),
    );
    call(
        &mut c,
        "conversation.queueDelete",
        json!({"sessionId":id,"messageId":removed}),
    );
    for file in [discard, deleted] {
        wait_until("removed queue attachment deleted from Machine", || {
            !Path::new(file["remotePath"].as_str().unwrap()).exists()
        });
    }
    for invalid in [
        json!([first]),
        json!([first, first]),
        json!([first, "missing"]),
    ] {
        assert_eq!(
            c.rpc(
                "conversation.queueReorder",
                json!({"sessionId":id,"messageIds":invalid})
            )["error"]["code"],
            -32602
        );
    }
    call(
        &mut c,
        "conversation.queueReorder",
        json!({"sessionId":id,"messageIds":[first,second]}),
    );
    assert!(!core.root().join("first-wire").exists());
    fs::write(core.root().join("finish-initial"), "")?;
    let first_entry = history_until(&mut c, &session, |entries| {
        entries.iter().any(|e| e["content"]["text"] == "edited")
    });
    let echoed = first_entry
        .iter()
        .find(|e| e["content"]["text"] == "edited")
        .unwrap();
    assert_eq!(
        echoed["content"],
        json!({"kind":"user","text":"edited","attachments":[keep],"quote":quote})
    );
    let wire = wait_within(
        HOOK_TIMEOUT,
        || json!(fs::read_to_string(core.root().join("first-wire")).ok()),
        Value::is_string,
    );
    assert!(
        wire.as_str()
            .unwrap()
            .contains("edited\n\n> [Quote from Manager]\n> first\n> second\n[Attached file")
    );
    assert_eq!(get(&mut c, &session)["queuedMessages"][0]["id"], *second);
    assert!(!core.root().join("second-wire").exists());
    fs::write(core.root().join("finish-first"), "")?;
    let entries = history_until(&mut c, &session, |entries| {
        entries.iter().any(|e| e["content"]["text"] == "finished")
    });
    assert_eq!(
        entries
            .iter()
            .filter(|e| e["content"]["kind"] == "user")
            .count(),
        3
    );
    assert!(get(&mut c, &session)["queuedMessages"].is_null());
    Ok(())
}

#[test]
fn queue_edits_and_other_session_operations_return_while_remote_cleanup_is_pending() -> Result<()> {
    const CHECK: &str = "queueUpdate/queueDelete must not block the session lock on remote attachment cleanup. Dispatch cleanup after committing the queue edit.";
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-queue-attachment-cleanup");
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"user":"initial"},{"state":"working"},{"hook":"UserPromptSubmit"},{"wait_input":true}
        ]),
    )?;
    session_state(&mut c, &session, "replying");
    let first = attachment(&mut c, &session, "edited.log");
    let last = attachment(&mut c, &session, "deleted.log");
    enqueue(&mut c, &session, "draft", &[&first, &last], Value::Null);
    let paths = [&first, &last].map(|file| file["remotePath"].as_str().unwrap());
    fs::write(core.root().join("proxy.sock.arm"), paths.join("\n"))?;
    let message = get(&mut c, &session)["queuedMessages"][0]["id"].clone();
    let mut concurrent = Client::connect(&core.root().join("data"));
    concurrent.handshake("queue-edits", None);
    let quick_reply = |c: &mut Client| {
        let reply = c
            .try_receive(std::time::Duration::from_secs(3))
            .expect(CHECK);
        assert_eq!(reply.get("result"), Some(&Value::Null), "{CHECK}: {reply}");
    };
    let id = &session["id"];
    c.send("conversation.queueUpdate", json!({"sessionId":id,"messageId":message,"text":"edited","removeAttachmentIds":[first["id"]]}));
    wait_until("remote attachment cleanup entered the fixture gate", || {
        core.root().join("proxy.sock.trace").exists()
    });
    concurrent.send(
        "conversation.queueReorder",
        json!({"sessionId":id,"messageIds":[message]}),
    );
    quick_reply(&mut concurrent);
    quick_reply(&mut c);
    c.send(
        "conversation.queueDelete",
        json!({"sessionId":id,"messageId":message}),
    );
    quick_reply(&mut c);
    assert!(get(&mut c, &session)["queuedMessages"].is_null(), "{CHECK}");
    assert!(
        paths.iter().all(|path| Path::new(path).is_file()),
        "{CHECK}"
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    wait_until(
        "background tasks remove both queued attachments after the Machine responds",
        || paths.iter().all(|path| !Path::new(path).exists()),
    );
    Ok(())
}

#[test]
fn restart_interrupt_steer_resume_and_archive_preserve_queue_ownership() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"user":"initial"},{"state":"working"},{"hook":"UserPromptSubmit"},
            {"await_file":"finish-initial"},{"assistant":"first done"},{"hook":"Stop"},{"state":"idle"},
            {"capture_input":"steered","through":"steered item"},{"user_from_input":"steered"},
            {"state":"working"},{"hook":"UserPromptSubmit"},{"assistant":"steer done"},{"hook":"Stop"},{"state":"idle"},
            {"capture_input":"resumed","through":"resumed item"},{"user_from_input":"resumed"},
            {"state":"working"},{"hook":"UserPromptSubmit"},{"wait_input":true}
        ]),
    )?;
    let id = &session["id"];
    let request = json!({"sessionId":id});
    session_state(&mut c, &session, "replying");
    enqueue(&mut c, &session, "resumed item", &[], Value::Null);
    enqueue(&mut c, &session, "steered item", &[], Value::Null);
    let queued = get(&mut c, &session)["queuedMessages"].clone();
    drop(c);
    drop(server);
    let (_server, mut c) = control(&core);
    let paused = get(&mut c, &session);
    assert_eq!(paused["queuePaused"], true);
    assert_eq!(paused["queuedMessages"], queued);
    fs::write(core.root().join("finish-initial"), "")?;
    session_state(&mut c, &session, "ready");
    call(
        &mut c,
        "conversation.queueSteer",
        json!({"sessionId":id,"messageId":queued[1]["id"]}),
    );
    history_until(&mut c, &session, |entries| {
        entries.iter().any(|e| e["content"]["text"] == "steer done")
    });
    let ready = session_state(&mut c, &session, "ready");
    assert_eq!(ready["queuePaused"], true);
    assert_eq!(ready["queuedMessages"], json!([queued[0]]));
    call(&mut c, "conversation.queueResume", request.clone());
    session_state(&mut c, &session, "replying");
    let file = attachment(&mut c, &session, "archive.log");
    enqueue(&mut c, &session, "archived draft", &[&file], Value::Null);
    call(&mut c, "conversation.interrupt", request);
    assert_eq!(get(&mut c, &session)["queuePaused"], true);
    let archived = call(&mut c, "session.archive", json!({"id":id}));
    assert!(archived["queuedMessages"].is_null());
    assert!(!Path::new(file["remotePath"].as_str().unwrap()).exists());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM conversation_attachments WHERE id=?",
            [file["id"].as_str()],
            |r| r.get::<_, u32>(0)
        )?,
        0
    );
    Ok(())
}

#[test]
fn steer_and_legacy_auto_send_directly_during_a_reply() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"user":"initial"},{"state":"working"},{"hook":"UserPromptSubmit"},
            {"capture_input":"steer-mode","through":"quoted line"},{"user_from_input":"steer-mode"},
            {"capture_input":"legacy-auto","through":"legacy reply"},{"user_from_input":"legacy-auto"},
            {"assistant":"received both"},{"hook":"Stop"},{"state":"idle"},{"wait_input":true}
        ]),
    )?;
    session_state(&mut c, &session, "replying");
    enqueue(&mut c, &session, "leave queued", &[], Value::Null);
    let id = &session["id"];
    let quote = json!({"author":"Manager","excerpt":"quoted line"});
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":id,"mode":"steer","text":"steer reply","quote":quote}),
    );
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":id,"text":"legacy reply"}),
    );
    let entries = history_until(&mut c, &session, |entries| {
        entries
            .iter()
            .any(|e| e["content"]["text"] == "received both")
    });
    assert!(
        entries
            .iter()
            .any(|e| e["content"] == json!({"kind":"user","text":"steer reply","quote":quote}))
    );
    assert!(
        fs::read_to_string(core.root().join("steer-mode"))?
            .contains("steer reply\n\n> [Quote from Manager]\n> quoted line")
    );
    assert_eq!(
        fs::read_to_string(core.root().join("legacy-auto"))?.trim(),
        "legacy reply"
    );
    Ok(())
}
