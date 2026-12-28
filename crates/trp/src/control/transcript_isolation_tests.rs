use super::tests::*;
use super::*;

const MAIN: &str = "01a230bf-447f-7682-abef-094bae33617e";
const CHILD: &str = "01a230c0-d656-7971-be01-1903f267ca5f";

fn rollout(thread: &str) -> String {
    format!("/remote/rollout-2026-12-01T08-36-11-{thread}.jsonl")
}

#[test]
fn an_unwritten_start_cannot_overtake_a_launch_waiting_for_its_header() -> Result<()> {
    let (_dir, store, _) = fixture_for(Cli::Codex);
    let start = |id| {
        json!({"hook_event_name":"SessionStart","source":"startup",
        "session_id":id,"transcript_path":rollout(id)})
    };
    let mut unwritten = start(CHILD);
    unwritten["rollout_unwritten"] = json!(true);
    assert!(!needs_codex_owner(&store.db, "m1", "launch", &unwritten)?);
    store.db.execute(
        "INSERT INTO pending_codex_hooks(short,token,seq,path,data) VALUES('m1','launch',1,?,?)",
        params![rollout(MAIN), start(MAIN).to_string()],
    )?;
    assert!(needs_codex_owner(&store.db, "m1", "launch", &unwritten)?);
    assert!(!needs_codex_owner(&store.db, "m1", "next", &unwritten)?);
    Ok(())
}

#[test]
fn stop_before_the_main_rollout_is_registered_cannot_finish_the_reply() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Codex);
    let tx = store.db.transaction()?;
    hook(
        &tx,
        "m1",
        &json!({"hook_event_name":"UserPromptSubmit","session_id":MAIN}),
    )?;
    let stop = crate::hook::fields(
        "hook",
        json!({"hook_event_name":"Stop","session_id":MAIN,"transcript_path":rollout(CHILD)}),
    );
    let found = hook(&tx, "m1", &stop)?;
    tx.commit()?;
    if let Some(child) = found.transcript {
        let meta = json!({"type":"session_meta","payload":{"parent_thread_id":MAIN,"id":CHILD,"session_id":MAIN}});
        feed(
            &mut store,
            &child,
            &(meta.to_string() + "\n" + &codex_say("private")),
            false,
        );
    }
    if found.ends {
        finish_turns(&mut store.db, "m1", true)?;
    }
    assert_eq!(state(&store.db)["kind"], "replying");
    assert!(entries(&store.db).is_empty());
    assert!(found.ignored && !found.ends);
    Ok(())
}

fn untrusted_callback(event: &str, header: String) -> Result<()> {
    let (dir, mut store, _) = fixture_for(Cli::Codex);
    let path = dir.path().join(format!("rollout-{CHILD}.jsonl"));
    let bytes = header + "\n" + &codex_say("private");
    std::fs::write(&path, &bytes)?;
    let tx = store.db.transaction()?;
    let body = crate::hook::fields(
        "hook",
        json!({"hook_event_name":event,"session_id":MAIN,"transcript_path":path,"tool_name":"Bash"}),
    );
    let found = hook(&tx, "m1", &body)?;
    tx.commit()?;
    if let Some(child) = found.transcript {
        for chunk in bytes.as_bytes().chunks(crate::transcript::READ_LIMIT) {
            let from = cursor(&store.db, &child)?;
            if super::store(
                &mut store.db,
                &child,
                &from,
                chunk,
                chunk.len() == crate::transcript::READ_LIMIT,
            )?
            .is_none()
            {
                break;
            }
        }
    }
    if let Some(text) = found.permission {
        permission(&mut store.db, "m1", text)?;
    }
    assert!(entries(&store.db).is_empty());
    assert_eq!(transcripts(&store.db, "m1")?.len(), 1);
    let saved: Session = store::get(&store.db, "session", "session:s")?;
    assert!(saved.cli_sessions.is_empty());
    Ok(())
}

#[test]
fn damaged_child_header_cannot_open_a_permission_card() -> Result<()> {
    untrusted_callback("PermissionRequest", r#"{"type":"session_meta","#.into())
}

#[test]
fn oversized_child_header_cannot_expose_the_next_line() -> Result<()> {
    untrusted_callback("SessionStart", json!({"type":"session_meta","payload":{
        "id":CHILD,"session_id":MAIN,"parent_thread_id":MAIN,"text":"x".repeat(crate::transcript::READ_LIMIT)
    }}).to_string())
}

#[test]
fn unknown_thread_needs_an_owner_but_main_rotation_and_non_rollouts_still_work() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Codex);
    let tx = store.db.transaction()?;
    let start = |path: String| json!({"hook_event_name":"SessionStart","source":"compact","session_id":MAIN,"transcript_path":path});
    assert!(hook_body(&tx, start(rollout(MAIN))).is_some());
    assert!(hook_body(&tx, start(format!("/rotation/rollout-new-{MAIN}.jsonl"))).is_some());
    assert!(hook_body(&tx, start("fixture.jsonl".into())).is_some());
    assert!(hook_body(&tx, start(format!("/remote/backup-{CHILD}.jsonl"))).is_some());
    let missing_id =
        json!({"hook_event_name":"PermissionRequest","transcript_path":rollout(CHILD)});
    let blocked = hook(&tx, "m1", &missing_id)?;
    assert!(blocked.ignored && blocked.permission.is_none() && blocked.transcript.is_none());
    Ok(())
}

fn legacy_cursor(archive: bool) -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Codex);
    let tx = store.db.transaction()?;
    tx.execute(
        "INSERT INTO doc_routes(short,machine,token) VALUES('m1','remote','route')",
        [],
    )?;
    let mut files = Vec::new();
    for (id, text) in [(CHILD, "private"), (MAIN, "public")] {
        let prefix = jsonl(&[json!({"type":"session_meta","payload":{"id":id,"session_id":MAIN}})])
            + &codex_say("already imported");
        tx.execute("INSERT INTO transcript_cursors(session,path,cli,offset) VALUES('session:s',?,'codex',?)",params![rollout(id),prefix.len()])?;
        files.push((id, prefix + &codex_say(text)));
    }
    remove_child_rollouts(&tx)?;
    tx.commit()?;
    for (id, bytes) in files {
        let t = transcripts(&store.db, "m1")?
            .into_iter()
            .find(|t| t.path == rollout(id))
            .unwrap();
        for _ in 0..3 {
            let from = cursor(&store.db, &t)?;
            let chunk = &bytes.as_bytes()[from.offset as usize..];
            if chunk.is_empty() {
                break;
            }
            let consumed = if archive {
                super::store(&mut store.db, &t, &from, chunk, false)?
            } else {
                store_from_route(&mut store.db, "route", &t, &from, chunk, false)?
            };
            if consumed.is_none() {
                break;
            }
        }
    }
    assert_eq!(
        entries(&store.db),
        [json!({"kind":"manager","text":"public","options":[]})]
    );
    assert!(
        !transcripts(&store.db, "m1")?
            .iter()
            .any(|t| t.path == rollout(CHILD))
    );
    Ok(())
}

#[test]
fn matching_main_uuid_accepts_a_message_first_but_never_skips_a_damaged_header() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Codex);
    let tx = store.db.transaction()?;
    let t = hook_body(
        &tx,
        json!({"hook_event_name":"SessionStart","session_id":MAIN,"transcript_path":rollout(MAIN)}),
    )
    .unwrap();
    tx.commit()?;
    feed(
        &mut store,
        &t,
        &("{broken\n".to_string() + &codex_say("private")),
        false,
    );
    assert!(entries(&store.db).is_empty());
    assert_eq!(cursor(&store.db, &t)?.offset, 0);
    feed(&mut store, &t, &codex_say("public"), false);
    assert_eq!(
        entries(&store.db),
        [json!({"kind":"manager","text":"public","options":[]})]
    );
    Ok(())
}

#[test]
fn remote_catch_up_checks_legacy_headers_before_resuming() -> Result<()> {
    legacy_cursor(false)
}

#[test]
fn archive_checks_legacy_headers_before_resuming() -> Result<()> {
    legacy_cursor(true)
}

#[test]
fn incomplete_legacy_header_never_advances_or_discards_the_saved_offset() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Codex);
    let path = rollout(MAIN);
    store.db.execute(
        "INSERT INTO transcript_cursors(session,path,cli,offset) VALUES('session:s',?,'codex',42)",
        [&path],
    )?;
    let t = Transcript {
        session: "session:s".into(),
        cli: Cli::Codex,
        path,
    };
    for (header, full) in [
        ("{".into(), false),
        ("{broken\n".into(), false),
        ("x".repeat(crate::transcript::READ_LIMIT), true),
    ] {
        feed(&mut store, &t, &header, full);
        assert_eq!(cursor(&store.db, &t)?.offset, 0);
        assert!(entries(&store.db).is_empty());
    }
    feed(
        &mut store,
        &t,
        &jsonl(&[json!({"type":"session_meta","payload":{"id":MAIN}})]),
        false,
    );
    assert_eq!(cursor(&store.db, &t)?.offset, 42);
    Ok(())
}

#[test]
fn repeated_hook_cannot_skip_the_probe_of_an_anonymous_legacy_file() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Codex);
    let tx = store.db.transaction()?;
    tx.execute(
        "INSERT INTO transcript_cursors(session,path,cli,offset) VALUES('session:s','legacy.jsonl','codex',42)",
        [],
    )?;
    let t = hook_body(&tx, json!({"hook_event_name":"SessionStart","session_id":MAIN,"transcript_path":"legacy.jsonl"})).unwrap();
    tx.commit()?;
    assert_eq!(cursor(&store.db, &t)?.offset, 0);
    let header = jsonl(&[json!({"type":"session_meta","payload":{"id":CHILD,"session_id":MAIN}})]);
    feed(&mut store, &t, &(header + &codex_say("private")), false);
    assert!(entries(&store.db).is_empty());
    assert!(
        !transcripts(&store.db, "m1")?
            .iter()
            .any(|t| t.path == "legacy.jsonl")
    );
    Ok(())
}

fn agy_event(name: &str, id: &str) -> Value {
    json!({"hookEventName":name,"conversationId":id,"transcriptPath":format!("/{id}.json"),"lastUserInput":""})
}

fn agy_dispatch() -> String {
    jsonl(&[
        json!({"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>Run</USER_REQUEST>"}),
        json!({"step_index":1,"type":"PLANNER_RESPONSE","tool_calls":[{"name":"invoke_subagent","args":{"Prompt":"Run"}}]}),
        json!({"step_index":2,"type":"GENERIC","status":"DONE","content":format!("Created At: t\nCreated the following subagent:\n{{\n  \"conversationId\":  \"{CHILD}\",\n  \"logAbsoluteUri\": \"file:///tmp/log\"\n}}")}),
    ])
}

#[test]
fn known_agy_child_stays_filtered_while_the_manager_is_idle_in_terminal_fallback() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Agy);
    let tx = store.db.transaction()?;
    let t = hook_body(&tx, agy_event("SessionStart", "main")).unwrap();
    hook_body(&tx, agy_event("PreInvocation", "main"));
    tx.commit()?;
    feed(&mut store, &t, &agy_dispatch(), false);
    let tx = store.db.transaction()?;
    hook_body(&tx, agy_event("Stop", "main"));
    tx.commit()?;
    feed(
        &mut store,
        &t,
        "{\"kind\":1}\n{\"kind\":2}\n{\"kind\":3}\n",
        false,
    );
    assert_eq!(state(&store.db)["kind"], "terminalFallback");
    let tx = store.db.transaction()?;
    assert!(hook(&tx, "m1", &agy_event("SessionStart", CHILD))?.ignored);
    assert!(
        !transcripts(&tx, "m1")?
            .iter()
            .any(|t| t.path.contains(CHILD))
    );
    assert!(hook_body(&tx, agy_event("SessionStart", "new-main")).is_some());
    Ok(())
}

#[test]
fn only_the_target_launch_can_open_an_untyped_agy_session() -> Result<()> {
    let (_dir, mut store, t) = fixture_for(Cli::Agy);
    let tx = store.db.transaction()?;
    let id = SessionId(t.session);
    hook_body(&tx, agy_event("SessionStart", "old"));
    before_launch(&tx, &id)?;
    remember_cli(&tx, &id, &Cli::Agy, &[])?;
    assert!(hook_body(&tx, agy_event("SessionStart", "next")).is_some());
    assert!(hook(&tx, "m1", &agy_event("SessionStart", CHILD))?.ignored);
    Ok(())
}

fn report(text: &str) -> String {
    codex_item(
        json!({"type":"agent_message","author":"/root/feedback","recipient":"/root",
        "content":[{"type":"input_text","text":format!("Message Type: FINAL_ANSWER\nTask name: /root\nSender: /root/feedback\nPayload:\n{text}")}]}),
    )
}

fn dispatch(step: &str, target: &str, start: i64, duration: i64) -> String {
    with_receipt(
        step,
        target,
        start,
        duration,
        json!({"task_name":"/root/feedback","agent_id":CHILD}),
    )
}

fn with_receipt(step: &str, target: &str, start: i64, duration: i64, receipt: Value) -> String {
    let activity = |kind: &str, ms: i64| {
        jsonl(&[json!({"type":"event_msg","payload":{
            "type":"item_completed","started_at_ms":ms,"completed_at_ms":ms,
            "item":{"type":"SubAgentActivity","kind":kind,"agent_path":"/root/feedback","agent_thread_id":CHILD}
        }})])
    };
    let (name, args, ack, kind) = if step == "spawn" {
        (
            "spawn_agent",
            json!({"task_name":"feedback"}),
            receipt.to_string(),
            "started",
        )
    } else {
        (
            "followup_task",
            json!({"target":target}),
            String::new(),
            "interacted",
        )
    };
    codex_user(step)
        + &codex_item(
            json!({"type":"function_call","name":name,"call_id":step,"arguments":args.to_string()}),
        )
        + &activity(kind, start)
        + &codex_item(json!({"type":"function_call_output","call_id":step,"output":ack}))
        + &activity("completed", start + duration)
}

fn assert_reports(events: &str, expected: &[(&str, &str, u64)]) {
    let (_dir, mut store, t) = fixture_for(Cli::Codex);
    feed(&mut store, &t, events, false);
    let rows = entries_with_turns(&store.db);
    let reports: Vec<_> = rows
        .iter()
        .filter(|(_, e)| e["kind"] == "subagentResult")
        .collect();
    assert_eq!(reports.len(), expected.len());
    for ((owner, result), (step, text, ms)) in reports.into_iter().zip(expected) {
        assert_eq!(result["stepId"], *step);
        assert_eq!(result["head"], *text);
        assert_eq!(result["durationMs"], *ms);
        assert!(
            rows.iter()
                .any(|(turn, e)| turn == owner && e["kind"] == "subagent" && e["stepId"] == *step)
        );
    }
}

#[test]
fn delayed_reports_follow_completion_order_on_the_same_path() {
    let events = dispatch("spawn", "feedback", 1000, 3000)
        + &dispatch("follow", "/root/feedback", 10000, 8000)
        + &report("first")
        + &report("second");
    assert_reports(
        &events,
        &[("spawn", "first", 3000), ("follow", "second", 8000)],
    );
}

#[test]
fn thread_id_followup_accepts_the_path_from_either_receipt_or_activity() {
    let first = dispatch("spawn", "feedback", 1000, 3000) + &report("first");
    let follow = dispatch("follow", CHILD, 10000, 8000).replace("agent_thread_id", "unused");
    for first in [
        first.replace("agent_thread_id", "unused"),
        first.replace("agent_id", "unused"),
        with_receipt("spawn", "feedback", 1000, 3000, json!({"agent_id":CHILD}))
            .replace("agent_thread_id", "unused")
            + &report("first"),
    ] {
        let events = first + &follow + &report("second");
        assert_reports(
            &events,
            &[("spawn", "first", 3000), ("follow", "second", 8000)],
        );
    }
}

#[test]
fn correction_after_progress_reuses_the_completed_dispatch() {
    let progress = codex_item(
        json!({"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"working"}]}),
    );
    let events = dispatch("spawn", "feedback", 1000, 3000)
        + &report("first")
        + &progress
        + &report("corrected");
    assert_reports(
        &events,
        &[("spawn", "first", 3000), ("spawn", "corrected", 3000)],
    );
}

#[test]
fn other_paths_can_finish_in_reverse_order_across_a_reply() {
    let first = dispatch("spawn", "feedback", 1000, 3000);
    let second = dispatch("spawn", "feedback", 2000, 5000)
        .replace("\"spawn\"", "\"other\"")
        .replace("feedback", "review")
        .replace(CHILD, "01a230c0-d656-7971-be01-1903f267ca5e");
    let events = first
        + &second
        + &report("review done").replace("feedback", "review")
        + &codex_say("Waiting")
        + &report("feedback done");
    assert_reports(
        &events,
        &[
            ("other", "review done", 5000),
            ("spawn", "feedback done", 3000),
        ],
    );
}

fn claude_dispatch() -> String {
    jsonl(&[
        json!({"type":"user","message":{"role":"user","content":"Hello"}}),
        json!({"type":"assistant","uuid":"record","message":{"role":"assistant","content":[
            {"type":"text","text":"A"},{"type":"tool_use","id":"agent","name":"Agent","input":{"description":"Run"}},{"type":"text","text":"B"}]}}),
    ])
}

#[test]
fn claude_progress_has_a_different_step_on_each_side_of_a_tool() {
    let (_dir, mut store, t) = fixture_for(Cli::Claude);
    feed(&mut store, &t, &claude_dispatch(), false);
    let got = entries(&store.db);
    assert_eq!(got[1]["text"], "A");
    assert_eq!(got[2]["kind"], "subagent");
    assert_eq!(got[3]["text"], "B");
    assert_ne!(got[1]["stepId"], got[3]["stepId"]);
}

fn check_full_report(cli: Cli, lines: &str, text: &str) {
    let (_dir, mut store, t) = fixture_for(cli);
    feed(&mut store, &t, lines, false);
    let results = entries(&store.db);
    let final_result = results.last().unwrap();
    assert_eq!(final_result["kind"], "subagentResult");
    assert_eq!(final_result["truncated"], false);
    assert_eq!(final_result["omittedBytes"], 0);
    assert_eq!(final_result["head"], text);
}

#[test]
fn claude_reports_preserve_content_beyond_the_command_limit() {
    let text = "x".repeat(70_000);
    let lines = claude_dispatch()
        + &jsonl(&[
            json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"agent","content":text}]}}),
        ]);
    check_full_report(Cli::Claude, &lines, &text);
}

#[test]
fn agy_reports_preserve_content_beyond_the_command_limit() {
    let text = "x".repeat(70_000);
    let lines = agy_dispatch()
        + &jsonl(&[
            json!({"step_index":3,"type":"SYSTEM_MESSAGE","content":format!("[Message] timestamp=t sender={CHILD} priority=MESSAGE_PRIORITY_HIGH content={text}\n</SYSTEM_MESSAGE>")}),
        ]);
    check_full_report(Cli::Agy, &lines, &text);
}

const OTHER: &str = "33333333-3333-4333-8333-333333333333";
const AGENT: &str = "44444444-4444-4444-8444-444444444444";

#[test]
fn recorded_codex_rollouts_preserve_the_dispatch_order_and_reports() {
    let parent = include_str!("../../tests/fixtures/codex/parent-rollout.jsonl");
    let child = include_str!("../../tests/fixtures/codex/child-rollout.jsonl");
    assert!(crate::hook::codex_child_meta(
        &serde_json::from_str(child).unwrap()
    ));
    assert_reports(
        parent,
        &[
            ("call_start", "First report", 49322),
            ("call_resume", "Second report", 122734),
        ],
    );
}

#[test]
fn a_new_child_reporting_its_own_uuid_cannot_end_an_established_turn() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Codex);
    let tx = store.db.transaction()?;
    hook_body(
        &tx,
        json!({"hook_event_name":"UserPromptSubmit","session_id":MAIN,"transcript_path":rollout(MAIN)}),
    );
    let found = hook(
        &tx,
        "m1",
        &json!({"hook_event_name":"Stop","session_id":CHILD,"transcript_path":rollout(CHILD)}),
    )?;
    tx.commit()?;
    if found.ends {
        finish_turns(&mut store.db, "m1", true)?;
    }
    assert_eq!(state(&store.db)["kind"], "replying");
    assert!(found.ignored && !found.ends);
    assert_eq!(
        replying_transcript(&store.db, "m1")?.unwrap().path,
        rollout(MAIN)
    );
    Ok(())
}

#[test]
fn registered_backup_files_need_header_verification_before_resuming() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Codex);
    for (id, text) in [(CHILD, "private"), (MAIN, "public")] {
        let path = format!("/backup/backup-{id}.jsonl");
        let header = jsonl(&[json!({"type":"session_meta","payload":{"id":id,"session_id":MAIN}})]);
        store.db.execute("INSERT INTO transcript_cursors(session,path,cli,offset,cli_session_id) VALUES('session:s',?,'codex',?,?)",
            params![path,header.len(),MAIN])?;
        let t = transcripts(&store.db, "m1")?
            .into_iter()
            .find(|t| t.path == path)
            .unwrap();
        let data = header + &codex_say(text);
        for _ in 0..2 {
            let from = cursor(&store.db, &t)?;
            if super::store(
                &mut store.db,
                &t,
                &from,
                &data.as_bytes()[from.offset as usize..],
                false,
            )?
            .is_none()
            {
                break;
            }
        }
    }
    assert_eq!(
        entries(&store.db),
        [json!({"kind":"manager","text":"public","options":[]})]
    );
    Ok(())
}

#[test]
fn matching_hook_backfills_a_null_owner_for_a_message_first_legacy_rollout() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Codex);
    let tx = store.db.transaction()?;
    let already = codex_say("already imported");
    tx.execute(
        "INSERT INTO transcript_cursors(session,path,cli,offset) VALUES('session:s',?,'codex',?)",
        params![rollout(MAIN), already.len()],
    )?;
    let t = hook_body(
        &tx,
        json!({"hook_event_name":"SessionStart","session_id":MAIN,"transcript_path":rollout(MAIN)}),
    )
    .unwrap();
    tx.commit()?;
    let data = already.clone() + &codex_say("next");
    feed(&mut store, &t, &data, false);
    assert_eq!(cursor(&store.db, &t)?.offset as usize, already.len());
    feed(&mut store, &t, &data[already.len()..], false);
    assert_eq!(
        entries(&store.db),
        [json!({"kind":"manager","text":"next","options":[]})]
    );
    Ok(())
}

#[test]
fn a_recovered_main_rollout_resumes_live_polling_in_either_probe_order() -> Result<()> {
    for (event, order) in [
        ("UserPromptSubmit", [CHILD, MAIN]),
        ("UserPromptSubmit", [MAIN, CHILD]),
        ("SessionStart", [CHILD, MAIN]),
        ("SessionStart", [MAIN, CHILD]),
    ] {
        let (_dir, mut store, _) = fixture_for(Cli::Codex);
        let tx = store.db.transaction()?;
        hook_body(&tx, json!({"hook_event_name":event,"session_id":MAIN}));
        tx.execute(
            "UPDATE manager_clis SET transcript_path=? WHERE session='session:s'",
            [rollout(CHILD)],
        )?;
        for id in order {
            tx.execute("INSERT INTO transcript_cursors(session,path,cli,offset) VALUES('session:s',?,'codex',42)",[rollout(id)])?;
        }
        tx.commit()?;
        for id in order {
            let t = transcripts(&store.db, "m1")?
                .into_iter()
                .find(|t| t.path == rollout(id))
                .unwrap();
            let header =
                jsonl(&[json!({"type":"session_meta","payload":{"id":id,"session_id":MAIN}})]);
            feed(&mut store, &t, &header, false);
        }
        if event == "SessionStart" {
            assert_eq!(state(&store.db)["kind"], "ready");
            let tx = store.db.transaction()?;
            hook_body(
                &tx,
                json!({"hook_event_name":"UserPromptSubmit","session_id":MAIN}),
            );
            tx.commit()?;
        }
        assert_eq!(
            replying_transcript(&store.db, "m1")?.map(|t| t.path),
            Some(rollout(MAIN))
        );
    }
    Ok(())
}

#[test]
fn an_inline_child_record_restores_the_parent_thread_before_the_child_session_id() -> Result<()> {
    let (_dir, mut store, child) = fixture_for(Cli::Codex);
    let tx = store.db.transaction()?;
    hook_body(
        &tx,
        json!({"hook_event_name":"UserPromptSubmit","session_id":MAIN,"transcript_path":rollout(MAIN)}),
    );
    hook_body(
        &tx,
        json!({"hook_event_name":"PreToolUse","session_id":MAIN,"transcript_path":child.path}),
    );
    tx.commit()?;
    let meta = jsonl(&[json!({"type":"session_meta","payload":{
        "id":CHILD,"session_id":CHILD,"parent_thread_id":MAIN
    }})]);
    feed(&mut store, &child, &meta, false);
    assert_eq!(
        replying_transcript(&store.db, "m1")?.map(|t| t.path),
        Some(rollout(MAIN))
    );
    Ok(())
}

fn active_dispatch() -> String {
    let first = dispatch("spawn", "feedback", 1000, 3000);
    first.trim_end().rsplit_once('\n').unwrap().0.to_owned() + "\n"
}

#[test]
fn reused_agent_names_in_new_manager_threads_do_not_consume_old_spawns() -> Result<()> {
    for end in [true, false] {
        let (_dir, mut store, _) = fixture_for(Cli::Codex);
        for id in [MAIN, OTHER] {
            let tx = store.db.transaction()?;
            let t=hook_body(&tx,json!({"hook_event_name":"SessionStart","source":"startup","session_id":id,"transcript_path":rollout(id)})).unwrap();
            hook_body(
                &tx,
                json!({"hook_event_name":"UserPromptSubmit","session_id":id,"transcript_path":rollout(id)}),
            );
            tx.commit()?;
            let header =
                jsonl(&[json!({"type":"session_meta","payload":{"id":id,"session_id":id}})]);
            let events = if id == MAIN {
                active_dispatch()
            } else {
                dispatch("spawn", "feedback", 10000, 8000)
                    .replace("\"spawn\"", "\"new-call\"")
                    .replace(CHILD, AGENT)
                    + &report("new answer")
            };
            feed(&mut store, &t, &(header + &events), false);
            if id == MAIN && end {
                let tx = store.db.transaction()?;
                hook_body(
                    &tx,
                    json!({"hook_event_name":"SessionEnd","session_id":MAIN,"transcript_path":rollout(MAIN)}),
                );
                tx.commit()?;
            }
        }
        let got = entries(&store.db);
        let last = got.last().unwrap();
        assert_eq!(last["stepId"], "new-call");
        assert_eq!(last["durationMs"], 8000);
    }
    Ok(())
}

#[test]
fn active_followup_shares_one_completion_and_leaves_the_next_dispatch_independent() {
    let events = active_dispatch()
        + &dispatch("active", "feedback", 10000, 8000)
        + &report("combined")
        + &dispatch("idle", "feedback", 20000, 4000)
        + &report("next");
    assert_reports(
        &events,
        &[("spawn", "combined", 17000), ("idle", "next", 4000)],
    );
}

#[test]
fn agy_mixed_tools_consume_one_creation_receipt_per_subagent() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Agy);
    let tx = store.db.transaction()?;
    let t = hook_body(&tx, agy_event("SessionStart", "main")).unwrap();
    hook_body(&tx, agy_event("PreInvocation", "main"));
    tx.commit()?;
    let receipt = |idx: u32, id: &str| json!({"step_index":idx,"type":"GENERIC","status":"DONE","content":format!("Created At: t\nCreated the following subagent:\n{{\n  \"conversationId\":  \"{id}\",\n  \"logAbsoluteUri\": \"file:///fixture/log\"\n}}")});
    let data = jsonl(&[
        json!({"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>Run</USER_REQUEST>"}),
        json!({"step_index":1,"type":"PLANNER_RESPONSE","tool_calls":[{"name":"invoke_subagent","args":{"Prompt":"A"}},{"name":"run_command","args":{"CommandLine":"echo B"}},{"name":"invoke_subagent","args":{"Prompt":"C"}}]}),
        receipt(2, CHILD),
        json!({"step_index":3,"type":"GENERIC","status":"DONE","content":"Command exited with code 0."}),
        receipt(4, AGENT),
        json!({"step_index":5,"type":"SYSTEM_MESSAGE","content":format!("[Message] timestamp=t sender={AGENT} priority=MESSAGE_PRIORITY_HIGH content=Report C\n</SYSTEM_MESSAGE>")}),
        json!({"step_index":6,"type":"SYSTEM_MESSAGE","content":format!("[Message] timestamp=t sender={CHILD} priority=MESSAGE_PRIORITY_HIGH content=Report A\n</SYSTEM_MESSAGE>")}),
    ]);
    feed(&mut store, &t, &data, false);
    let rows = entries(&store.db);
    let reports: Vec<_> = rows
        .iter()
        .filter(|r| r["kind"] == "subagentResult")
        .collect();
    assert_eq!(
        reports
            .iter()
            .map(|r| r["head"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Report C", "Report A"]
    );
    assert_eq!(reports[0]["stepId"], rows[3]["stepId"]);
    assert_eq!(reports[1]["stepId"], rows[1]["stepId"]);
    let command = rows
        .iter()
        .find(|e| e["kind"] == "command" && e["running"] != true)
        .unwrap();
    assert_eq!(command["head"], "Command exited with code 0.");
    let tx = store.db.transaction()?;
    hook_body(&tx, agy_event("Stop", "main"));
    tx.commit()?;
    feed(
        &mut store,
        &t,
        "{\"kind\":1}\n{\"kind\":2}\n{\"kind\":3}\n",
        false,
    );
    let tx = store.db.transaction()?;
    for id in [CHILD, AGENT] {
        assert!(hook(&tx, "m1", &agy_event("SessionStart", id))?.ignored);
    }
    Ok(())
}

#[test]
fn agy_creation_receipt_cannot_be_overridden_by_typed_child_callbacks() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Agy);
    let tx = store.db.transaction()?;
    let t = hook_body(&tx, agy_event("SessionStart", "main")).unwrap();
    hook_body(&tx, agy_event("PreInvocation", "main"));
    assert!(hook(&tx, "m1", &agy_event("PreToolUse", CHILD))?.ignored);
    tx.commit()?;
    feed(&mut store, &t, &agy_dispatch(), false);
    let tx = store.db.transaction()?;
    let mut event = agy_event("PreInvocation", CHILD);
    event["lastUserInput"] = json!("subtask");
    assert!(hook(&tx, "m1", &event)?.ignored);
    assert_eq!(replying_transcript(&tx, "m1")?.unwrap().path, t.path);
    Ok(())
}

#[test]
fn agy_typed_first_tool_confirms_launch_before_any_child_start() -> Result<()> {
    let (_dir, mut store, t) = fixture_for(Cli::Agy);
    let tx = store.db.transaction()?;
    let id = SessionId(t.session);
    before_launch(&tx, &id)?;
    remember_cli(&tx, &id, &Cli::Agy, &[])?;
    let mut event = agy_event("PreToolUse", "main");
    event["lastUserInput"] = json!("run");
    assert!(hook_body(&tx, event).is_some());
    assert!(hook(&tx, "m1", &agy_event("SessionStart", CHILD))?.ignored);
    Ok(())
}

#[test]
fn a_message_first_cursor_can_recover_the_active_uuid_without_another_hook() -> Result<()> {
    let (_dir, mut store, _) = fixture_for(Cli::Codex);
    let tx = store.db.transaction()?;
    hook_body(
        &tx,
        json!({"hook_event_name":"UserPromptSubmit","session_id":MAIN}),
    );
    let first = codex_say("already imported");
    let path = rollout(MAIN);
    tx.execute(
        "INSERT INTO transcript_cursors(session,path,cli,offset) VALUES('session:s',?,'codex',?)",
        params![path, first.len()],
    )?;
    tx.commit()?;
    let t = transcripts(&store.db, "m1")?
        .into_iter()
        .find(|t| t.path == path)
        .unwrap();
    feed(&mut store, &t, &first, false);
    assert_eq!(cursor(&store.db, &t)?.offset as usize, first.len());
    assert_eq!(replying_transcript(&store.db, "m1")?.unwrap().path, path);
    assert!(entries(&store.db).is_empty());
    Ok(())
}

#[test]
fn activities_from_a_different_child_thread_cannot_complete_an_older_run() {
    let events = active_dispatch()
        + &dispatch("new", "feedback", 10000, 8000).replace(CHILD, AGENT)
        + &report("new answer");
    assert_reports(&events, &[("new", "new answer", 8000)]);
}
