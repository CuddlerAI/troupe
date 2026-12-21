use super::*;

fn start(id: &str, turn: &str) -> Value {
    codex_item(json!({"type":"custom_tool_call","call_id":id,"name":"exec",
        "input":"text(await tools.exec_command({cmd:\"make check\"}))",
        "internal_chat_message_metadata_passthrough":{"turn_id":turn}}))
}

fn task_started(turn: &str) -> Value {
    json!({"record":{"type":"event_msg","payload":{"type":"task_started","turn_id":turn}}})
}

fn running(id: &str, cell: u8) -> Value {
    codex_item(json!({"type":"custom_tool_call_output","call_id":id,
        "output":format!("Script running with cell ID {cell}\n")}))
}

fn complete(turn: &str, pid: u32, output: &str) -> Value {
    json!({"record":{"type":"event_msg","payload":{"type":"item_completed","turn_id":turn,
        "item":{"type":"CommandExecution","command":["/bin/bash","-lc","make check"],
            "process_id":pid,"aggregated_output":output}}}})
}

fn command_history(steps: Value) -> Result<Vec<Value>> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(&core, &mut c, "codex", steps)?;
    Ok(finished_history(&mut c, &session))
}

fn finished_history(c: &mut Client, session: &Value) -> Vec<Value> {
    let page = wait_within(
        HOOK_TIMEOUT,
        || {
            call(
                c,
                "conversation.read",
                json!({"sessionId":session["id"],"limit":50}),
            )
        },
        |p| {
            p["entries"]
                .as_array()
                .and_then(|entries| entries.last())
                .is_some_and(|e| e["content"]["text"] == "end")
        },
    );
    page["entries"].as_array().unwrap().clone()
}

#[test]
fn codex_background_results_return_to_their_originating_turn_and_step() -> Result<()> {
    let entries = command_history(json!([
            task_started("A"), {"user":"first"}, {"hook":"UserPromptSubmit"}, start("c1","META-1"), running("c1",1),
            task_started("B"), {"user":"gap"}, task_started("C"), {"user":"third"}, start("c3","META-3"), running("c3",2),
            complete("C",71,"THIRD"), complete("A",89,"FIRST"), {"assistant":"end"},
            {"hook":"Stop"}, {"wait_input":true}
    ]))?;
    let commands = entries
        .iter()
        .filter(|e| e["content"]["kind"] == "command")
        .map(|e| {
            (
                &e["turnId"],
                e["content"]["stepId"].as_str().unwrap(),
                e["content"]["head"].as_str().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    let first = &entries
        .iter()
        .find(|e| e["content"]["text"] == "first")
        .unwrap()["turnId"];
    let third = &entries
        .iter()
        .find(|e| e["content"]["text"] == "third")
        .unwrap()["turnId"];
    assert_ne!(first, third);
    assert_eq!(
        commands,
        [
            (first, "c1", ""),
            (first, "c1", "Script running with cell ID 1\n"),
            (third, "c3", ""),
            (third, "c3", "Script running with cell ID 2\n"),
            (third, "c3", "THIRD"),
            (first, "c1", "FIRST"),
        ]
    );
    for step in ["c1", "c3"] {
        let states: Vec<_> = entries
            .iter()
            .map(|entry| &entry["content"])
            .filter(|content| content["stepId"] == step)
            .collect();
        assert_eq!(states[0]["running"], true);
        assert!(states[0]["finishedAt"].is_null());
        for update in &states[1..] {
            assert_ne!(update["running"], true);
            for key in ["toolName", "toolKind", "target", "startedAt"] {
                assert_eq!(update[key], states[0][key], "{key}");
            }
            assert!(update["finishedAt"].is_string());
        }
        assert_eq!(states[1]["background"], true);
        assert_ne!(states[2]["background"], true);
    }
    Ok(())
}

#[test]
fn codex_missing_turn_only_updates_a_distinguishable_run() -> Result<()> {
    let mut legacy_call = start("old", "");
    legacy_call["record"]["payload"]
        .as_object_mut()
        .unwrap()
        .remove("internal_chat_message_metadata_passthrough");
    let mut untagged = complete("", 37, "AMBIGUOUS");
    untagged["record"]["payload"]
        .as_object_mut()
        .unwrap()
        .remove("turn_id");
    untagged["record"]["payload"]["item"]
        .as_object_mut()
        .unwrap()
        .remove("process_id");
    let mut by_pid = untagged.clone();
    by_pid["record"]["payload"]["item"]["process_id"] = json!(12);
    by_pid["record"]["payload"]["item"]["aggregated_output"] = json!("BY PID");
    let entries = command_history(json!([
            {"user":"old rollout"}, {"hook":"UserPromptSubmit"}, legacy_call, running("old", 1),
            complete("A", 41, "LEGACY"), {"user":"one"}, start("one","B"), running("one",2),
            {"user":"two"}, start("two","C"),
            codex_item(json!({"type":"custom_tool_call_output","call_id":"two",
                "output":"Script running\n{\"session_id\":12}"})),
            untagged, by_pid, complete("B", 61, "ONE"), {"assistant":"end"},
            {"hook":"Stop"}, {"wait_input":true}
    ]))?;
    let completed: Vec<_> = entries
        .iter()
        .map(|e| &e["content"])
        .filter(|c| {
            c["kind"] == "command"
                && c["running"] != true
                && !c["head"].as_str().unwrap().starts_with("Script running")
        })
        .map(|c| (c["stepId"].as_str().unwrap(), c["head"].as_str().unwrap()))
        .collect();
    assert_eq!(
        completed,
        [("old", "LEGACY"), ("two", "BY PID"), ("one", "ONE")]
    );
    Ok(())
}

#[test]
fn codex_same_turn_background_runs_stay_ambiguous_while_another_turn_completes() -> Result<()> {
    let entries = command_history(json!([
            {"user":"first"}, {"hook":"UserPromptSubmit"}, start("c1","A"), running("c1",1),
            start("c2","A"), running("c2",2), {"user":"next"},
            start("c3","B"), running("c3",3),
            complete("A",71,"FIRST?"), complete("unknown",88,"STRAY"),
            complete("B",73,"THIRD"), complete("A",72,"SECOND?"),
            {"assistant":"end"}, {"hook":"Stop"}, {"wait_input":true}
    ]))?;
    let commands: Vec<_> = entries
        .iter()
        .map(|e| &e["content"])
        .filter(|c| c["kind"] == "command")
        .map(|c| (c["stepId"].as_str().unwrap(), c["head"].as_str().unwrap()))
        .collect();
    assert_eq!(
        commands,
        [
            ("c1", ""),
            ("c1", "Script running with cell ID 1\n"),
            ("c2", ""),
            ("c2", "Script running with cell ID 2\n"),
            ("c3", ""),
            ("c3", "Script running with cell ID 3\n"),
            ("c3", "THIRD")
        ]
    );
    Ok(())
}

#[test]
fn codex_late_output_in_the_middle_turn_keeps_legacy_retries_nonadjacent() -> Result<()> {
    let mut other = start("middle", "");
    other["record"]["payload"]["input"] = json!("text(await tools.exec_command({cmd:\"pwd\"}))");
    let mut middle_done = complete("", 82, "MIDDLE");
    middle_done["record"]["payload"]["item"]["command"] = json!(["/bin/bash", "-lc", "pwd"]);
    let entries = command_history(json!([
            {"user":"first"}, {"hook":"UserPromptSubmit"}, start("c1",""), running("c1",1),
            {"user":"middle"}, other, running("middle",2),
            {"user":"last"}, start("c3",""), middle_done, complete("", 83, "LAST"),
            {"assistant":"end"}, {"hook":"Stop"}, {"wait_input":true}
    ]))?;
    let results: Vec<_> = entries
        .iter()
        .filter(|e| matches!(e["content"]["head"].as_str(), Some("MIDDLE" | "LAST")))
        .map(|e| {
            (
                &e["turnId"],
                e["content"]["stepId"].as_str().unwrap(),
                e["content"]["head"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        results,
        [
            (&entries[3]["turnId"], "middle", "MIDDLE"),
            (&entries[6]["turnId"], "c3", "LAST")
        ]
    );
    Ok(())
}

#[test]
fn codex_known_legacy_process_does_not_block_a_different_turns_process() -> Result<()> {
    let entries = command_history(json!([
        {"user":"old"}, {"hook":"UserPromptSubmit"}, start("old",""),
        codex_item(json!({"type":"custom_tool_call_output","call_id":"old",
            "output":"Script running\n{\"session_id\":12}"})),
        {"user":"new"}, start("new","B"), running("new",2),
        complete("B",37,"NEW"), complete("",12,"OLD"),
        {"assistant":"end"}, {"hook":"Stop"}, {"wait_input":true}
    ]))?;
    let completed: Vec<_> = entries
        .iter()
        .map(|e| &e["content"])
        .filter(|c| matches!(c["head"].as_str(), Some("OLD" | "NEW")))
        .map(|c| (c["stepId"].as_str().unwrap(), c["head"].as_str().unwrap()))
        .collect();
    assert_eq!(completed, [("new", "NEW"), ("old", "OLD")]);
    Ok(())
}

#[test]
fn codex_late_event_for_a_finished_turn_cannot_overwrite_an_older_legacy_run() -> Result<()> {
    for metadata in ["B", "meta-B"] {
        let entries = command_history(json!([
            {"user":"old"}, {"hook":"UserPromptSubmit"}, start("old",""), running("old",1),
            {"user":"new"}, start("new",metadata),
            codex_item(json!({"type":"custom_tool_call_output","call_id":"new","output":"Script completed\nNEW"})),
            {"assistant":"gap"}, complete("B",37,"NEW FULL"), {"assistant":"end"},
            {"hook":"Stop"}, {"wait_input":true}
        ]))?;
        let old: Vec<_> = entries
            .iter()
            .map(|e| &e["content"])
            .filter(|c| c["stepId"] == "old")
            .map(|c| c["head"].as_str().unwrap())
            .collect();
        assert_eq!(old, ["", "Script running with cell ID 1\n"]);
    }
    Ok(())
}

#[test]
fn codex_missing_task_start_preserves_a_lone_run_and_never_swaps_mixed_calls() -> Result<()> {
    let entries = command_history(json!([
        {"user":"only"}, {"hook":"UserPromptSubmit"}, start("only","meta-1"), running("only",1),
        complete("task-1",11,"ONLY"), {"user":"legacy"}, start("old",""), running("old",2),
        {"user":"again"}, start("new","meta-3"), running("new",3),
        complete("task-3",33,"NEW"), complete("",22,"OLD"),
        {"assistant":"end"}, {"hook":"Stop"}, {"wait_input":true}
    ]))?;
    let completed: Vec<_> = entries
        .iter()
        .map(|e| &e["content"])
        .filter(|c| matches!(c["head"].as_str(), Some("ONLY" | "NEW" | "OLD")))
        .map(|c| (c["stepId"].as_str().unwrap(), c["head"].as_str().unwrap()))
        .collect();
    assert_eq!(completed, [("only", "ONLY")]);
    Ok(())
}

#[test]
fn codex_task_turn_distinguishes_a_rerun_after_interrupt_from_the_older_run() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            task_started("A"), {"user":"old"}, {"hook":"UserPromptSubmit"}, start("old","meta-a"), running("old",1),
            {"hook":"Interrupt"}, {"await_file":"rerun"},
            task_started("B"), {"user":"again"}, {"hook":"UserPromptSubmit"}, start("new","meta-b"), running("new",2),
            complete("B",37,"NEW"), complete("A",12,"OLD"),
            {"assistant":"end"}, {"hook":"Stop"}, {"wait_input":true}
        ]),
    )?;
    wait_within(
        HOOK_TIMEOUT,
        || {
            call(
                &mut c,
                "conversation.read",
                json!({"sessionId":session["id"],"limit":50}),
            )
        },
        |page| {
            page["entries"].as_array().unwrap().iter().any(|entry| {
                entry["content"]["stepId"] == "old" && entry["content"]["interrupted"] == true
            })
        },
    );
    fs::write(core.root().join("rerun"), "")?;
    let entries = finished_history(&mut c, &session);
    let outputs: Vec<_> = entries
        .iter()
        .map(|e| &e["content"])
        .filter(|c| c["interrupted"] == true || matches!(c["head"].as_str(), Some("NEW" | "OLD")))
        .map(|c| (c["stepId"].as_str().unwrap(), c["head"].as_str().unwrap()))
        .collect();
    assert_eq!(
        outputs,
        [
            ("old", "Script running with cell ID 1\n"),
            ("new", "NEW"),
            ("old", "OLD")
        ]
    );
    Ok(())
}

#[test]
fn codex_tagged_completion_distinguishes_a_running_legacy_call_without_a_pid() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"user":"legacy"}, {"hook":"UserPromptSubmit"}, start("old",""), running("old",1),
            task_started("B"), {"user":"again"}, {"hook":"PreToolUse"}, {"await_file":"call"},
            start("new","meta-b"), running("new",2), complete("B",37,"NEW"), complete("",12,"OLD"),
            {"assistant":"end"}, {"hook":"Stop"}, {"wait_input":true}
        ]),
    )?;
    history(&mut c, &session, 3);
    fs::write(core.root().join("call"), "")?;
    let entries = finished_history(&mut c, &session);
    let outputs: Vec<_> = entries
        .iter()
        .map(|e| &e["content"])
        .filter(|c| matches!(c["head"].as_str(), Some("NEW" | "OLD")))
        .map(|c| (c["stepId"].as_str().unwrap(), c["head"].as_str().unwrap()))
        .collect();
    assert_eq!(outputs, [("new", "NEW"), ("old", "OLD")]);
    Ok(())
}
