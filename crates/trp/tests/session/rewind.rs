use super::*;

fn send(c: &mut Client, session: &Value, text: &str) {
    c.call(
        "conversation.send",
        json!({"sessionId":session["id"],"text":text}),
        MANAGER_LAUNCH_TIMEOUT,
    );
}

fn next_launch(core: &HcSession, cli: &str, resume: bool) -> Result<()> {
    let start = if cli == "agy" {
        "PreInvocation"
    } else {
        "UserPromptSubmit"
    };
    let mut steps = vec![
        json!({"capture_launch":"relaunch"}),
        json!({"hook":"SessionStart","fields":{"source":if resume {"resume"} else {"startup"}}}),
        json!({"state":"idle"}),
        json!({"capture_input":"edited","through":"replacement","snapshot":{"marker":"/rewind-","to":"context"}}),
        json!({"await_file":"continue-reply"}),
    ];
    if cli == "codex" {
        steps.push(json!({"record":{"type":"event_msg","payload":{"type":"task_started","turn_id":"edited-turn"}}}));
    }
    steps.extend([
        json!({"user_from_input":"edited"}),
        json!({"state":"working"}),
        json!({"hook":start}),
        json!({"assistant":"new answer"}),
        json!({"hook":"Stop","fields":{"last_assistant_message":"new answer"}}),
        json!({"state":"idle"}),
        json!({"wait_input":true}),
    ]);
    fs::write(
        core.root().join(format!("{cli}.json")),
        json!({
            "resume_transcript": resume, "steps": steps
        })
        .to_string(),
    )?;
    Ok(())
}

fn assert_reply(
    core: &HcSession,
    c: &mut Client,
    session: &Value,
    prefix: &[Value],
    edited: &Value,
) -> Result<()> {
    fs::write(core.root().join("continue-reply"), "")?;
    let entries = history_until(c, session, |rows| {
        rows.iter()
            .any(|row| row["content"]["text"] == "new answer")
    });
    assert!(
        !entries.iter().any(|e| e["content"]["kind"] == "divider"),
        "Skip reconnect and Handoff dividers when a rewind starts a replacement Manager"
    );
    assert_eq!(
        entries.len(),
        prefix.len() + 2,
        "Do not replay the prefix, duplicate the user echo or accept stale output"
    );
    assert_eq!(&entries[..prefix.len()], prefix);
    assert_eq!(&entries[prefix.len()], edited);
    assert_eq!(entries.last().unwrap()["content"]["text"], "new answer");
    Ok(())
}

fn session_dir(core: &HcSession, client: &Client, session: &Value) -> std::path::PathBuf {
    core.root().join(client.project_runs("sample")).join(
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:"),
    )
}

fn live_panes(core: &HcSession, c: &mut Client, session: &Value) -> Result<Vec<Value>> {
    fs::write(
        session_dir(core, c, session).join("task.md"),
        "Keep working",
    )?;
    call(
        c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"retained-work"}),
    );
    Ok(launched_panes(c, 2))
}

fn assert_live_context(context: &str, panes: &[Value]) {
    assert!(
        context.contains("Worktree retained-work"),
        "Retain the bound Worktree"
    );
    for pane in panes {
        assert!(
            context.contains(&format!(
                "Pane {} (role:rd)",
                pane["name"].as_str().unwrap()
            )),
            "Retain each active Role Pane in the rebuilt context"
        );
    }
}

#[test]
fn agy_startup_auth_waits_for_the_replacement_before_committing_the_edit() -> Result<()> {
    edit_during_sign_in(false)
}

#[test]
fn agy_keeps_the_replacement_when_login_finishes_before_the_recheck() -> Result<()> {
    edit_during_sign_in(true)
}

fn edit_during_sign_in(login_before_recheck: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-manager-start");
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let session = cli_manager(
        &core,
        &mut c,
        "agy",
        json!([{"state":"idle"},{"capture_input":"original"},{"state":"working"},{"wait_input":true}]),
    )?;
    send(&mut c, &session, "original");
    let original = history(&mut c, &session, 1).remove(0);
    fallback::script(
        &core,
        "agy",
        json!([
            {"state":"blocked","kind":"auth","msg":"Sign in required"},
            {"run":["sh","-c","touch \"$HOME/sign-in\""]},{"await_file":"login"},
            {"state":"idle"},{"capture_input":"edited","through":"replacement"},
            {"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    if login_before_recheck {
        fs::write(core.root().join("proxy.sock.race"), "clear")?;
    }
    c.send(
        "conversation.editAndResend",
        json!({"sessionId":session["id"],"entryId":original["id"],"text":"replacement"}),
    );
    if login_before_recheck {
        startup::login_before_recheck(&core)?;
    } else {
        wait_within(
            support::RPC_TIMEOUT,
            || json!(core.root().join("sign-in").exists()),
            |v| v == true,
        );
        let early = c.try_receive(std::time::Duration::from_millis(1500));
        assert!(early.is_none(), "{early:?}");
        fs::write(core.root().join("login"), "")?;
    }
    let reply = c.receive();
    assert_eq!(reply["result"]["content"]["text"], "replacement", "{reply}");
    assert_eq!(history(&mut c, &session, 1), [reply["result"].clone()]);
    assert!(
        fallback::capture(&core, "edited")
            .trim()
            .ends_with("replacement")
    );
    let current = call(&mut c, "session.get", json!({"id":session["id"]}));
    assert_ne!(current["managerTerminal"], session["managerTerminal"]);
    Ok(())
}

#[test]
fn rewind_retries_unsettled_input_before_committing_the_replacement() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([{"state":"idle"},{"capture_input":"original"},{"wait_input":true}]),
    )?;
    send(&mut c, &session, "original");
    let original = history(&mut c, &session, 1).remove(0);
    next_launch(&core, "codex", false)?;
    fs::write(core.root().join("proxy.sock.arm"), "unsettled")?;
    c.send(
        "conversation.editAndResend",
        json!({"sessionId":session["id"],"entryId":original["id"],"text":"replacement"}),
    );
    let addr = fallback::capture(&core, "proxy.sock.trace");
    assert_ne!(session["managerTerminal"]["hcTerminalId"], addr);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.query_row(
            "SELECT json_extract(entry,'$.id') FROM conversation_entries WHERE session=?",
            [session["id"].as_str()],
            |row| row.get::<_, String>(0)
        )?,
        original["id"]
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let reply = c.receive_with_timeout(MANAGER_LAUNCH_TIMEOUT);
    assert_eq!(reply["result"]["content"]["text"], "replacement", "{reply}");
    assert_eq!(
        fs::read_to_string(core.root().join("proxy.sock.checked"))?,
        addr
    );
    let current = call(&mut c, "session.get", json!({"id":session["id"]}));
    assert_eq!(current["managerTerminal"]["hcTerminalId"], addr);
    assert_eq!(history(&mut c, &session, 1), [reply["result"].clone()]);
    assert_eq!(fallback::capture(&core, "edited").trim(), "replacement");
    Ok(())
}

#[test]
fn rewind_first_message_starts_empty_and_only_appends_the_replacement() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut client) = control(&core);
    let session = cli_manager(
        &core,
        &mut client,
        "codex",
        json!([
            {"state":"idle"},{"capture_input":"original"},{"wait_input":true}
        ]),
    )?;
    assert!(
        session["lastActivityAt"]
            .as_str()
            .is_some_and(|at| at.ends_with('Z'))
    );
    send(&mut client, &session, "original");
    let first = history(&mut client, &session, 1).remove(0);
    next_launch(&core, "codex", false)?;
    let edited = client.call("conversation.editAndResend",
        json!({"sessionId":session["id"],"entryId":first["id"],"text":"replacement","attachmentIds":[]}), MANAGER_LAUNCH_TIMEOUT);
    assert_ne!(first["id"], edited["id"]);
    assert_eq!(edited["content"]["text"], "replacement");
    let current = call(&mut client, "session.get", json!({"id":session["id"]}));
    assert_eq!(current["lastActivityAt"], edited["createdAt"]);
    assert_eq!(history(&mut client, &session, 1), [edited]);
    wait_until("edited message", || core.root().join("edited").exists());
    assert_eq!(
        fs::read_to_string(core.root().join("edited"))?.trim(),
        "replacement"
    );
    Ok(())
}

fn two_turns(core: &HcSession, c: &mut Client, cli: &str) -> Result<(Value, Vec<Value>)> {
    let session = cli_manager(
        core,
        c,
        cli,
        json!([
            {"state":"idle"},{"user":"retained user"},{"assistant":"retained answer"},
            {"user":"edited away"},{"assistant":"discarded answer"},{"hook":"SessionStart"},{"wait_input":true}
        ]),
    )?;
    let entries = history(c, &session, 4);
    assert_eq!(entries[2]["content"]["kind"], "user");
    Ok((session, entries))
}

fn edit(core: &HcSession, client: &mut Client, session: &Value, entry: &Value) -> Value {
    let edited = client.call(
        "conversation.editAndResend",
        json!({"sessionId":session["id"],"entryId":entry["id"],"text":"replacement"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_until("replacement input", || core.root().join("edited").exists());
    edited
}

fn update_handbook(c: &mut Client, session: &Value, handbook: &str) {
    let manager = call(c, "manager.get", json!({"id":session["managerId"]}));
    let mut config = manager["config"].clone();
    config["handbook"] = json!(handbook);
    call(
        c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
}

fn assert_agy_handbook(core: &HcSession, dir: &Path, handbook: &str) -> Result<()> {
    let launch: Value = serde_json::from_str(&fallback::capture(core, "relaunch"))?;
    let installed = fs::read_to_string(dir.join(".agents/AGENTS.md"))?;
    assert!(installed.contains(handbook));
    assert_eq!(installed, fs::read_to_string(dir.join("manager/role.md"))?);
    assert_eq!(launch["instructions"], installed);
    Ok(())
}

#[test]
fn agy_rewind_reads_the_updated_manager_handbook() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let (session, entries) = two_turns(&core, &mut c, "agy")?;
    let dir = session_dir(&core, &c, &session);
    let rules = dir.join(".agents/AGENTS.md");
    let handbook = "Verify the replacement before delivery.";
    assert!(!fs::read_to_string(&rules)?.contains(handbook));
    update_handbook(&mut c, &session, handbook);
    next_launch(&core, "agy", false)?;
    let edited = edit(&core, &mut c, &session, &entries[2]);
    assert_agy_handbook(&core, &dir, handbook)?;
    assert_reply(&core, &mut c, &session, &entries[..2], &edited)
}

#[test]
fn agy_resume_reads_the_updated_manager_handbook() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let (session, _) = two_turns(&core, &mut c, "agy")?;
    let dir = session_dir(&core, &c, &session);
    let addr = session["managerTerminal"]["hcTerminalId"].as_str().unwrap();
    assert!(core.hc().args(["kill", addr]).output()?.status.success());
    let stopped = session_state(&mut c, &session, "stopped");
    let saved = stopped["cliSessions"][0]["sessionId"].as_str().unwrap();
    let handbook = "Check the results after resuming.";
    update_handbook(&mut c, &session, handbook);
    fallback::script(
        &core,
        "agy",
        json!([{"capture_launch":"relaunch"},{"state":"idle"},{"wait_input":true}]),
        0,
    )?;
    let resumed = call(&mut c, "session.resume", json!({"id":session["id"]}));
    assert_eq!(
        resumed["conversationState"]["kind"], "ready",
        "{}",
        resumed["managerState"]["activity"]["message"]
    );
    fallback::launched_with(&core, "relaunch", "--conversation", saved);
    assert_agy_handbook(&core, &dir, handbook)
}

#[test]
fn rewind_remote_agy_keeps_only_the_prefix_and_rebuilds_on_the_manager_machine() -> Result<()> {
    let core = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = core.add_remote("remote", &remote)?;
    install(&remote)?;
    let (_server, mut c) = control(&core);
    let (session, entries) = two_turns(&remote, &mut c, "agy")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let (cli_id, path): (String, String) = db.query_row(
        "SELECT cli_session_id,transcript_path FROM conversation_rewind_points WHERE cli='agy' AND entry_id=?",
        [entries[2]["id"].as_str()], |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let current = call(&mut c, "session.get", json!({"id":session["id"]}));
    assert_eq!(current["cliSessions"][0]["sessionId"], cli_id);
    assert!(Path::new(&path).starts_with(remote.root()));
    let panes = live_panes(&remote, &mut c, &session)?;
    next_launch(&remote, "agy", false)?;
    let edited = edit(&remote, &mut c, &session, &entries[2]);
    let context = fs::read_to_string(remote.root().join("context"))?;
    assert!(
        context.contains("retained user") && context.contains("retained answer"),
        "{context}"
    );
    assert!(!context.contains("edited away") && !context.contains("discarded answer"));
    assert!(!core.root().join("context").exists());
    assert_live_context(&context, &panes);
    assert_reply(&remote, &mut c, &session, &entries[..2], &edited)
}

#[test]
fn rewind_claude_resumes_a_fork_and_skips_the_copied_prefix() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let (session, entries) = two_turns(&core, &mut c, "claude")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let (path,user,prev): (String,String,String) = db.query_row(
        "SELECT transcript_path,claude_user_uuid,claude_prev_uuid FROM conversation_rewind_points WHERE entry_id=?",
        [entries[2]["id"].as_str()], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    let original = fs::read_to_string(&path)?;
    let rows = original
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(rows[1]["uuid"], prev);
    assert_eq!(rows[2]["uuid"], user);
    next_launch(&core, "claude", true)?;
    let edited = edit(&core, &mut c, &session, &entries[2]);
    let launch: Value = serde_json::from_slice(&fs::read(core.root().join("relaunch"))?)?;
    let current = call(&mut c, "session.get", json!({"id":session["id"]}));
    let new = current["cliSessions"].as_array().unwrap().last().unwrap()["sessionId"]
        .as_str()
        .unwrap();
    assert_ne!(rows[0]["sessionId"], new);
    assert!(
        launch["argv"]
            .as_array()
            .unwrap()
            .windows(2)
            .any(|pair| pair[0] == "--resume" && pair[1] == new)
    );
    assert!(
        !launch["argv"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "--resume-session-at")
    );
    assert_eq!(fs::read_to_string(&path)?, original);
    let (copy, offset): (String, u64) = db.query_row(
        "SELECT path,offset FROM transcript_cursors WHERE cli_session_id=?",
        [new],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let fork = fs::read_to_string(&copy)?;
    assert_eq!(offset, fork.len() as u64);
    assert_eq!(fork.lines().count(), 2);
    assert_reply(&core, &mut c, &session, &entries[..2], &edited)?;
    let (point, parent, user): (String,String,String) = db.query_row(
        "SELECT cli_session_id,claude_prev_uuid,claude_user_uuid FROM conversation_rewind_points WHERE entry_id=? AND transcript_path=?",
        rusqlite::params![edited["id"].as_str(),copy], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(point, new);
    assert_eq!(parent, prev);
    let extended = fs::read_to_string(&copy)?;
    assert!(extended.starts_with(&fork));
    let echoed: Value = serde_json::from_str(extended.lines().nth(2).unwrap())?;
    assert_eq!(echoed["uuid"], user);
    assert_eq!(fs::read_to_string(&path)?, original);
    Ok(())
}

#[test]
fn rewind_before_handoff_rebuilds_even_with_matching_native_coordinates() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let (session, entries) = two_turns(&core, &mut c, "claude")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT INTO conversation_entries(session,entry) VALUES(?,?)",
        rusqlite::params![
            session["id"].as_str(),
            json!({
                "sessionId": session["id"], "id": "switch", "turnId":"seam","createdAt":"now",
                "content":{"kind":"divider","reason":"handoff"}
            })
            .to_string()
        ],
    )?;
    let panes = live_panes(&core, &mut c, &session)?;
    next_launch(&core, "claude", false)?;
    let edited = edit(&core, &mut c, &session, &entries[2]);
    let context = fs::read_to_string(core.root().join("context"))?;
    assert!(context.contains("retained answer"));
    assert!(!context.contains("edited away") && !context.contains("discarded answer"));
    let launch: Value = serde_json::from_slice(&fs::read(core.root().join("relaunch"))?)?;
    assert!(
        !launch["argv"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "--resume")
    );
    assert_live_context(&context, &panes);
    assert_reply(&core, &mut c, &session, &entries[..2], &edited)
}

#[test]
fn rewind_disconnected_machine_preserves_messages_and_markers() -> Result<()> {
    let core = HcSession::start()?;
    let remote = HcSession::start()?;
    let route = core.add_remote("away", &remote)?;
    install(&remote)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &remote,
        &mut c,
        "codex",
        json!([{"state":"idle"},{"capture_input":"original"},{"wait_input":true}]),
    )?;
    send(&mut c, &session, "one");
    let entries = history(&mut c, &session, 1);
    drop(route);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let error = c.rpc(
        "conversation.editAndResend",
        json!({"sessionId":session["id"],"entryId":entries[0]["id"],"text":"unreachable"}),
    );
    assert_eq!(error["error"]["code"], -32602, "{error}");
    assert_eq!(history(&mut c, &session, 1), entries);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM manager_input_markers WHERE session=?",
            [session["id"].as_str()],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE json_extract(event,'$.kind')='conversationRewound'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    Ok(())
}

#[test]
fn rewind_attachment_and_queue_changes_commit_only_after_replacement_is_ready() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "claude",
        json!([
            {"state":"idle"},{"capture_input":"old","through":"drop.log]"},{"wait_input":true}
        ]),
    )?;
    let id = session["id"].as_str().unwrap();
    let mut files = vec![];
    for name in ["keep.log", "drop.log"] {
        let upload = attachments::upload(&mut c, &session, name, b"attachment");
        files.push(call(&mut c, "conversation.finishAttachment", upload));
    }
    let keep = &files[0]["id"];
    let drop_id = &files[1]["id"];
    c.call(
        "conversation.send",
        json!({"sessionId":id,"text":"original","attachmentIds":[keep,drop_id]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let entries = history(&mut c, &session, 1);
    let target = &entries[0]["id"];
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT INTO conversation_queue_state(session,paused) VALUES(?,1)",
        [id],
    )?;
    db.execute(
        "INSERT INTO conversation_queue(id,session,position,message) VALUES('q',?,1,?)",
        rusqlite::params![
            id,
            json!({"id":"q","text":"obsolete","createdAt":"now","attachments":[]}).to_string()
        ],
    )?;
    db.execute(
        "INSERT INTO transcript_cursors(session,path,offset) VALUES(?,'obsolete',123)",
        [id],
    )?;
    db.execute(
        "INSERT INTO transcript_seen(session,record) VALUES(?,'old')",
        [id],
    )?;
    let input = json!({"sessionId":id,"entryId":target,"text":" ","attachmentIds":[keep,keep]});
    let local = core
        .root()
        .join("data/attachments")
        .join(id.trim_start_matches("session:"))
        .join(keep.as_str().unwrap());
    fs::write(&local, b"short")?;
    assert_eq!(
        c.rpc("conversation.editAndResend", input.clone())["error"]["code"],
        -32602
    );
    fs::write(&local, b"attachment")?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[],"exit_code":1}"#,
    )?;
    let before = |id: &Value| {
        db.query_row(
            "SELECT sent_entry_id FROM conversation_attachments WHERE id=?",
            [id.as_str()],
            |r| r.get::<_, String>(0),
        )
    };
    let count = |table: &str| {
        db.query_row(
            &format!("SELECT count(*) FROM {table} WHERE session=?"),
            [id],
            |r| r.get::<_, i64>(0),
        )
    };
    let result = c.rpc("conversation.editAndResend", input.clone());
    assert!(result["error"].is_object(), "{result}");
    assert_eq!(history(&mut c, &session, 1), entries);
    assert_eq!(before(keep)?, target.as_str().unwrap());
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM terminal_stops WHERE owner=?",
            [id],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    for table in [
        "conversation_queue",
        "conversation_queue_state",
        "transcript_seen",
        "transcript_cursors",
        "conversation_rewind_points",
    ] {
        assert_eq!(count(table)?, 1, "{table}");
    }
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"edited"},{"wait_input":true}]}"#,
    )?;
    db.execute_batch(
        "CREATE TRIGGER reject_replacement BEFORE INSERT ON conversation_entries
         BEGIN SELECT RAISE(ABORT, 'forced replacement failure'); END;",
    )?;
    let failed = c.rpc("conversation.editAndResend", input.clone());
    assert_eq!(failed["error"]["code"], -32603, "{failed}");
    assert!(
        failed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("forced replacement failure"),
        "{failed}"
    );
    assert_eq!(history(&mut c, &session, 1), entries);
    assert_eq!(before(keep)?, target.as_str().unwrap());
    assert_eq!(count("conversation_queue")?, 1);
    assert_eq!(count("transcript_cursors")?, 1);
    db.execute_batch("DROP TRIGGER reject_replacement;")?;
    let edited = c.call("conversation.editAndResend", input, MANAGER_LAUNCH_TIMEOUT);
    assert_eq!(edited["content"]["attachments"], json!([files[0]]));
    assert_eq!(edited["content"]["text"], "");
    assert_eq!(before(keep)?, edited["id"].as_str().unwrap());
    assert_eq!(before(drop_id)?, target.as_str().unwrap());
    assert_eq!(fs::read(local)?, b"attachment");
    assert_eq!(
        history(&mut c, &session, 1).as_slice(),
        std::slice::from_ref(&edited)
    );
    for table in [
        "conversation_queue",
        "conversation_queue_state",
        "transcript_seen",
        "transcript_cursors",
        "pending_manager_inputs",
    ] {
        assert_eq!(count(table)?, 0, "{table}");
    }
    assert_eq!(count("conversation_rewind_points")?, 1);
    let events = db.prepare("SELECT event FROM events WHERE json_extract(event,'$.kind') IN ('conversationRewound','conversationAppended') ORDER BY sequence")?
        .query_map([],|r|r.get::<_,String>(0))?.map(|row|Ok(serde_json::from_str::<Value>(&row?)?)).collect::<Result<Vec<_>>>()?;
    assert_eq!(events.len(), 3);
    assert_eq!(
        events[1],
        json!({"kind":"conversationRewound","sessionId":id,"beforeEntryId":target})
    );
    assert_eq!(events[2]["entry"], edited);
    Ok(())
}

#[test]
fn rewind_codex_reverts_the_selected_turn_or_uses_clean_context_on_rpc_error() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for supported in [true, false] {
        let core = HcSession::start()?;
        install(&core)?;
        let (_server, mut c) = control(&core);
        let session = cli_manager(
            &core,
            &mut c,
            "codex",
            json!([
                {"state":"idle"},{"record":{"type":"event_msg","payload":{"type":"task_started","turn_id":"first"}}},
                {"user":"retained user"},{"assistant":"retained answer"},
                {"record":{"type":"event_msg","payload":{"type":"task_started","turn_id":"second"}}},
                {"user":"edited away"},{"assistant":"discarded answer"},{"hook":"SessionStart"},{"wait_input":true}
            ]),
        )?;
        let entries = history(&mut c, &session, 4);
        let current = call(&mut c, "session.get", json!({"id":session["id"]}));
        let thread = current["cliSessions"][0]["sessionId"].as_str().unwrap();
        let script = core.root().join("bin/codex");
        let fake = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../testkit/fakes")
            .canonicalize()?
            .join("codex");
        fs::write(
            &script,
            format!(
                r#"#!/bin/sh
if [ "$1" != app-server ]; then exec '{}' "$@"; fi
read -r init
echo '{{"id":1,"result":{{}}}}'
read -r notify
read -r resume
echo '{{"id":2,"result":{{"thread":{{"id":"{thread}"}}}}}}'
read -r revert
echo "$revert" > "$HOME/request"
if [ -f "$HOME/unsupported" ]; then
  echo '{{"id":3,"error":{{"code":-32601}}}}'
else
  file=$(find "$HOME/.codex/sessions" -name '*-{thread}.jsonl' -print -quit)
  head -n 3 "$file" > "$HOME/prefix"
  cp "$HOME/prefix" "$file"
  echo '{{"id":3,"result":{{"thread":{{"id":"{thread}","path":"'"$file"'"}}}}}}'
fi
"#,
                fake.display()
            ),
        )?;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
        fs::OpenOptions::new()
            .append(true)
            .open(core.root().join(".profile"))?
            .write_all(b"export PATH=\"$HOME/bin:$PATH\"\n")?;
        if !supported {
            fs::write(core.root().join("unsupported"), "")?;
        }
        next_launch(&core, "codex", supported)?;
        let edited = edit(&core, &mut c, &session, &entries[2]);
        let request: Value = serde_json::from_slice(&fs::read(core.root().join("request"))?)?;
        assert_eq!(
            request["params"],
            json!({"threadId":thread,"beforeTurnId":"second"})
        );
        let launch: Value = serde_json::from_slice(&fs::read(core.root().join("relaunch"))?)?;
        let context = fs::read_to_string(core.root().join("context"))?;
        assert_eq!(
            launch["argv"]
                .as_array()
                .unwrap()
                .windows(2)
                .any(|pair| pair[0] == "resume" && pair[1] == thread),
            supported
        );
        assert_eq!(context.contains("retained answer"), !supported);
        assert!(!context.contains("edited away") && !context.contains("discarded answer"));
        assert_reply(&core, &mut c, &session, &entries[..2], &edited)?;
        if supported {
            let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
            let (path,turn): (String,String) = db.query_row(
                "SELECT transcript_path,codex_turn_id FROM conversation_rewind_points WHERE entry_id=? AND cli_session_id=?",
                [edited["id"].as_str().unwrap(),thread], |r| Ok((r.get(0)?,r.get(1)?)),
            )?;
            assert_eq!(
                turn, "edited-turn",
                "Record the new Codex task_started on the replacement entry"
            );
            let prefix = fs::read_to_string(core.root().join("prefix"))?;
            assert!(prefix.contains("retained answer"));
            assert!(fs::read_to_string(path)?.starts_with(&prefix));
        }
    }
    Ok(())
}

#[test]
fn rewind_rejects_late_output_and_hooks_from_the_old_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let (session, entries) = two_turns(&core, &mut c, "claude")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let short = session["managerShortId"].as_str().unwrap();
    let (control_id, token): (String, String) = db.query_row(
        "SELECT control_id,token FROM doc_routes WHERE short=? AND token IS NOT NULL",
        [short],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let (old, path): (String, String) = db.query_row(
        "SELECT cli_session_id,transcript_path FROM conversation_rewind_points WHERE entry_id=?",
        [entries[2]["id"].as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    next_launch(&core, "claude", false)?;
    let edited = edit(&core, &mut c, &session, &entries[0]);
    let mut file = fs::OpenOptions::new().append(true).open(&path)?;
    writeln!(
        file,
        "{}",
        json!({"type":"assistant","uuid":"late","sessionId":old,"message":{"role":"assistant","content":[{"type":"text","text":"old output"}]}})
    )?;
    let mut hook = core
        .command(TRP)
        .arg("hook")
        .env("TROUPE_PANE", short)
        .env("TROUPE_CONTROL_ID", control_id)
        .env("TROUPE_TOKEN", token)
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    serde_json::to_writer(
        hook.stdin.take().unwrap(),
        &json!({
            "hook_event_name":"Stop","session_id":old,"transcript_path":path,
            "last_assistant_message":"old output"
        }),
    )?;
    assert!(hook.wait()?.success());
    assert_reply(&core, &mut c, &session, &[], &edited)?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM transcript_cursors WHERE path=?",
            [&path],
            |r| r.get::<_, i64>(0)
        )?,
        0,
        "Ignore late hooks from the retired route before opening its transcript"
    );
    Ok(())
}

#[test]
fn rewind_removes_queued_attachments_without_creating_hidden_drafts() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"user":"original"},{"state":"working"},{"hook":"UserPromptSubmit"},
            {"await_file":"finish-original"},{"assistant":"done"},{"hook":"Stop"},{"state":"idle"},{"wait_input":true}
        ]),
    )?;
    session_state(&mut c, &session, "replying");
    let id = session["id"].as_str().unwrap();
    let upload = attachments::upload(&mut c, &session, "queued.log", b"queued");
    let file = call(&mut c, "conversation.finishAttachment", upload);
    let attachment = file["id"].as_str().unwrap();
    let mirror = Path::new(file["remotePath"].as_str().unwrap());
    let local = core
        .root()
        .join("data/attachments")
        .join(id.trim_start_matches("session:"))
        .join(attachment);
    assert!(mirror.is_file() && local.is_file());
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":id,"mode":"queue","text":"obsolete","attachmentIds":[attachment]}),
    );
    call(&mut c, "conversation.interrupt", json!({"sessionId":id}));
    fs::write(core.root().join("finish-original"), "")?;
    let ready = session_state(&mut c, &session, "ready");
    assert_eq!(
        ready["queuedMessages"][0]["attachments"][0]["id"],
        attachment
    );
    let entries = history(&mut c, &session, 2);
    next_launch(&core, "claude", false)?;
    edit(&core, &mut c, &session, &entries[0]);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(db.query_row(
        "SELECT count(*) FROM conversation_attachments WHERE session=? AND sent_entry_id IS NULL AND queue_id IS NULL",
        [id],|r|r.get::<_,i64>(0))?,0,"Mark discarded queue attachments for deletion, keeping their queue ID");
    wait_until(
        "delete both copies and the queued attachment record after committing the rewind",
        || {
            !local.exists()
                && !mirror.exists()
                && db
                    .query_row(
                        "SELECT count(*) FROM conversation_attachments WHERE id=?",
                        [attachment],
                        |r| r.get::<_, i64>(0),
                    )
                    .unwrap()
                    == 0
        },
    );
    let upload = attachments::upload(&mut c, &session, "new.log", b"fresh");
    assert!(call(&mut c, "conversation.finishAttachment", upload)["id"].is_string());
    Ok(())
}

#[test]
fn rewind_failed_replacement_restores_status_monitoring_and_can_retry() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let (session, entries) = two_turns(&core, &mut c, "claude")?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[],"exit_code":1}"#,
    )?;
    let failure = c.rpc(
        "conversation.editAndResend",
        json!({"sessionId":session["id"],"entryId":entries[0]["id"],"text":"replacement"}),
    );
    assert!(failure["error"].is_object());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let current = call(&mut c, "session.get", json!({"id":session["id"]}));
        if current["conversationState"]["kind"] == "stopped" {
            assert_eq!(current["managerState"]["activity"]["kind"], "blocked");
            assert_eq!(
                current["managerState"]["activity"]["actions"],
                json!(["resume"])
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Restore Manager status monitoring after a failed replacement so the stopped Session can resume"
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(history(&mut c, &session, 4), entries);
    next_launch(&core, "claude", false)?;
    let edited = edit(&core, &mut c, &session, &entries[0]);
    assert_reply(&core, &mut c, &session, &[], &edited)
}

#[test]
fn rewind_failed_launch_removes_only_its_new_claude_fork() -> Result<()> {
    assert_failed_launch_cleanup("claude")
}

#[test]
fn rewind_failed_launch_removes_only_its_new_agy_context() -> Result<()> {
    assert_failed_launch_cleanup("agy")
}

fn assert_failed_launch_cleanup(cli: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let (session, entries) = two_turns(&core, &mut c, cli)?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let path: String = db.query_row(
        "SELECT transcript_path FROM conversation_rewind_points WHERE entry_id=?",
        [entries[2]["id"].as_str()],
        |row| row.get(0),
    )?;
    let parent = Path::new(&path).parent().unwrap();
    let original = fs::read(&path)?;
    let siblings = listing(parent);
    let dir = session_dir(&core, &c, &session);
    fs::write(dir.join("rewind-previous.md"), "retained")?;
    let contexts = || {
        listing(&dir)
            .into_iter()
            .filter(|name| name.contains("rewind-"))
            .collect::<Vec<_>>()
    };
    let existing = contexts();
    fs::write(
        core.root().join(format!("{cli}.json")),
        r#"{"steps":[{"capture_launch":"failed-launch"}],"exit_code":1}"#,
    )?;
    let failed = c.rpc(
        "conversation.editAndResend",
        json!({"sessionId":session["id"],"entryId":entries[2]["id"],"text":"replacement"}),
    );
    assert!(failed["error"].is_object());
    assert!(
        core.root().join("failed-launch").exists(),
        "Exercise a real replacement launch before checking cleanup"
    );
    assert_eq!(fs::read(&path)?, original);
    assert_eq!(
        listing(parent),
        siblings,
        "Clean up only the new Claude fork after launch failure"
    );
    assert_eq!(
        contexts(),
        existing,
        "Clean up both pending and installed rewind context after launch failure"
    );
    assert_eq!(history(&mut c, &session, 4), entries);
    Ok(())
}

#[test]
fn rewind_context_install_failure_cleans_the_remote_pending_file() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let core = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = core.add_remote("remote", &remote)?;
    install(&remote)?;
    let (_server, mut c) = control(&core);
    let (session, entries) = two_turns(&remote, &mut c, "agy")?;
    let dir = session_dir(&remote, &c, &session);
    let helper = remote.root().join("bin/trp");
    fs::rename(&helper, remote.root().join("bin/trp-real"))?;
    fs::write(
        &helper,
        r#"#!/bin/sh
if [ "$1" = rewind-context ]; then
  test -s ".rewind-$2.pending" && touch "$HOME/saw-pending"
  exit 1
fi
exec "$HOME/bin/trp-real" "$@"
"#,
    )?;
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755))?;
    let failure = c.rpc(
        "conversation.editAndResend",
        json!({"sessionId":session["id"],"entryId":entries[2]["id"],"text":"replacement"}),
    );
    assert!(failure["error"].is_object());
    assert!(
        remote.root().join("saw-pending").exists(),
        "Exercise the failure after staging remote context"
    );
    assert!(
        !listing(&dir)
            .iter()
            .any(|name| name.starts_with(".rewind-") || name.starts_with("rewind-")),
        "Remove this attempt's pending file when installing the remote context fails"
    );
    assert_eq!(history(&mut c, &session, 4), entries);
    Ok(())
}
