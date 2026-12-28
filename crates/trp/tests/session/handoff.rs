use super::fallback::{
    blocked_notifications_since, capture, events_cursor, launched_with, notifications_since, script,
};
use super::*;

pub(super) fn named_file(message: &str) -> String {
    message
        .split_whitespace()
        .find(|word| word.contains("/handoff-"))
        .map(|word| word.trim_end_matches(['.', ',', ';', ':', '!', '?']))
        .unwrap_or_else(|| panic!("{message}"))
        .to_owned()
}

pub(super) fn handoff_complete(text: &str) -> bool {
    let mut lines = text.lines();
    if !text.ends_with('\n') || !lines.by_ref().any(|line| line.trim() == "## Handoff note") {
        return false;
    }
    let note = lines
        .take_while(|line| !line.starts_with("## "))
        .collect::<Vec<_>>()
        .join("\n");
    let note = note.trim();
    !note.is_empty() && note != "(Write the Handoff note here)"
}

#[track_caller]
pub(super) fn wait_handoff_text(
    path: impl AsRef<Path>,
    what: &str,
    ready: impl Fn(&str) -> bool,
) -> String {
    let path = path.as_ref();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let text = fs::read_to_string(path).unwrap_or_default();
        let complete = handoff_complete(&text);
        if complete && ready(&text) {
            return text;
        }
        assert!(
            std::time::Instant::now() < until,
            "timed out waiting for {what} in {}: {}\n{text}",
            path.display(),
            if complete {
                "the handoff file is complete but this expectation is not met"
            } else {
                "the handoff file is not complete"
            }
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(40));
    }
}

const SECTIONS: [&str; 8] = [
    "## Previous and next levels",
    "## Task file, Role file and latest dispatch",
    "## Current state",
    "## Recent commands and test counts",
    "## Reason for Handoff",
    "## Recent conversation",
    "## Handoff note",
    "# Handoff:",
];

fn levels(
    core: &HcSession,
    c: &mut Client,
    role: &str,
    order: &[(&str, &str)],
) -> Result<(Value, Vec<Value>)> {
    levels_with_task(core, c, role, order, Some("Handoff task"))
}

fn levels_with_task(
    core: &HcSession,
    c: &mut Client,
    role: &str,
    order: &[(&str, &str)],
    task_contents: Option<&str>,
) -> Result<(Value, Vec<Value>)> {
    role_repo(core, &[])?;
    let manager = setup(c, core, "", json!([]));
    let profiles: Vec<Value> = order
        .iter()
        .map(|(cli, model)| {
            call(
                c,
                "cliProfile.create",
                json!({"name":model,"cli":cli,"model":model,"flags":[]}),
            )
        })
        .collect();
    let ids: Vec<&Value> = profiles.iter().map(|p| &p["id"]).collect();
    let team = call(
        c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"handoff","roles":[{"roleId":role,"count":1,
        "cliOrder":ids,"overrides":"","skills":[]}]}}),
    );
    let session = call(
        c,
        "session.create",
        json!({"name":"handoff","managerId":manager["id"],"teamId":team["id"]}),
    );
    if let Some(contents) = task_contents {
        fs::write(session_dir(c, core, &session).join("task.md"), contents)?;
    }
    call(
        c,
        "worktree.create",
        json!({"name":"handoff","sessionId":session["id"]}),
    );
    Ok((session, profiles))
}

#[test]
fn handoff_without_task_file_tells_the_new_role_to_follow_manager_dispatch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},{"await_file":"exit-first"}]),
        3,
    )?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, _) = levels_with_task(
        &core,
        &mut c,
        "role:rd",
        &[("claude", "level-claude"), ("codex", "level-codex")],
        None,
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    assert!(!capture(&core, "initial-input").contains("task.md"));
    fs::write(core.root().join("exit-first"), "")?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["currentCliSession"]["sessionId"] != pane["currentCliSession"]["sessionId"],
    );
    fs::write(core.root().join("exit-second"), "")?;
    launched_with(&core, "next-launch", "-m", "level-codex");
    let message = capture(&core, "next-input");
    let path = named_file(&message);
    let text = wait_handoff_text(path, "the manager dispatch line", |text| {
        text.contains("Follow the Manager's dispatch")
    });
    assert!(!text.contains("task.md"), "{text}");
    assert!(!session_dir(&c, &core, &session).join("task.md").exists());
    Ok(())
}

#[test]
fn handoff_file_is_complete_when_the_new_cli_receives_its_first_message() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},{"await_file":"exit-first"}]),
        3,
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"only_model":"level-codex","steps":[{"capture_launch":"next-launch"},{"state":"idle"},
            {"capture_input":"next-input","snapshot":{"marker":"/handoff-","to":"handoff-at-first-message"}},
            {"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:rd",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    fs::write(core.root().join("exit-first"), "")?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["currentCliSession"]["sessionId"] != pane["currentCliSession"]["sessionId"],
    );
    launched_with(&core, "next-launch", "-m", "level-codex");
    let snapshot = core.root().join("handoff-at-first-message");
    wait_until("handoff snapshot at the first message", || {
        snapshot.exists()
    });
    let at_first_message = fs::read_to_string(&snapshot)?;
    assert!(
        handoff_complete(&at_first_message),
        "the handoff file is not complete when the new CLI receives its first message:\n{at_first_message}"
    );
    let path = named_file(&capture(&core, "next-input"));
    let text = wait_handoff_text(&path, "the note that the old CLI did not write", |text| {
        text.ends_with("## Handoff note\n\nPrevious CLI left no note\n")
    });
    assert_eq!(at_first_message, text);
    Ok(())
}

fn capture_with_snapshot(input: &str, snapshot: &str) -> Value {
    json!({"capture_input":input,"snapshot":{"marker":"/handoff-","to":snapshot}})
}

fn read_snapshot(core: &HcSession, name: &str) -> Result<String> {
    let snapshot = core.root().join(name);
    wait_until(name, || snapshot.exists());
    Ok(fs::read_to_string(&snapshot)?)
}

#[test]
fn handoff_skeleton_is_complete_when_the_old_cli_is_asked_for_its_note() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            capture_with_snapshot("ask","handoff-at-ask"),{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    let at_ask = read_snapshot(&core, "handoff-at-ask")?;
    assert_eq!(
        at_ask,
        format!(
            "# Handoff: {}\n\nOnce the previous CLI stops, the control plane will fill in the remaining sections. Only the contents of the following section will be kept.\n\n## Handoff note\n\n(Write the Handoff note here)\n",
            pane["name"].as_str().unwrap()
        ),
        "the handoff skeleton is not complete when the old CLI is asked for its note"
    );
    Ok(())
}

fn manager_two_levels(core: &HcSession, c: &mut Client) -> Result<Value> {
    role_repo(core, &[])?;
    let manager = setup(c, core, "", json!([]));
    let claude = call(
        c,
        "cliProfile.create",
        json!({"name":"manager-claude","cli":"claude","model":"level-claude","flags":[]}),
    );
    let codex = call(
        c,
        "cliProfile.create",
        json!({"name":"manager-codex","cli":"codex","model":"level-codex","flags":[]}),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([claude["id"], codex["id"]]);
    call(
        c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    Ok(c.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"manager handoff"}),
        MANAGER_LAUNCH_TIMEOUT,
    ))
}

const MANAGER_SECTIONS: [&str; 9] = [
    "# Handoff: manager",
    "## Previous and next levels",
    "## Task file, Role file and latest dispatch",
    "## Active Panes",
    "## Pending notifications",
    "## Recent commands and test counts",
    "## Reason for Handoff",
    "## Recent conversation",
    "## Handoff note",
];

fn assert_manager_sections(text: &str) {
    let mut at = 0;
    for heading in MANAGER_SECTIONS {
        let found = text[at..]
            .find(heading)
            .unwrap_or_else(|| panic!("{heading} missing or out of order:\n{text}"));
        at += found + heading.len();
    }
}

fn manager_switch_source(core: &HcSession, c: &mut Client, old_state: &str) -> Result<Value> {
    let session = manager_two_levels(core, c)?;
    let id = &session["id"];
    Ok(wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(c, "session.get", json!({"id":id})),
        |s| {
            s["managerState"]["activity"]["kind"] == old_state
                && s["cliSessions"][0]["cli"] == "claude"
        },
    ))
}

fn manager_switches(core: &HcSession, c: &mut Client, old_state: &str) -> Result<Value> {
    let session = manager_switch_source(core, c, old_state)?;
    let id = &session["id"];
    call(c, "session.nextLevel", json!({"id":id}));
    Ok(session)
}

#[test]
fn manager_handoff_is_complete_when_the_old_manager_is_asked_for_its_note() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"state":"working"},
            capture_with_snapshot("manager-ask","handoff-at-ask"),
            {"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    manager_switches(&core, &mut c, "working")?;
    let at_ask = read_snapshot(&core, "handoff-at-ask")?;
    assert_manager_sections(&at_ask);
    assert!(
        at_ask.ends_with("\n## Handoff note\n\n(Write the Handoff note here)\n"),
        "the manager handoff file is not complete when the old manager is asked for its note:\n{at_ask}"
    );
    Ok(())
}

fn codex_manager_with_snapshot() -> Value {
    json!([{"state":"idle"},
        {"capture_input":"manager-handoff","through":"</troupe>",
            "snapshot":{"marker":"/handoff-","to":"handoff-at-first-message"}},
        {"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}])
}

fn switch_to_codex(core: &HcSession, c: &mut Client, steps: Value) -> Result<Value> {
    script(
        core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},
            {"state":"blocked","kind":"permission","msg":"Continue?"},{"await_file":"hold"}]),
        0,
    )?;
    script(core, "codex", steps, 0)?;
    manager_switches(core, c, "blocked")
}

fn manager_outcome(c: &mut Client, session: &Value) -> Value {
    wait_for(
        || call(c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["kind"] != "switching",
    )
}

#[test]
fn manager_handoff_retries_unsettled_output_on_the_same_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "observe-unsettled-input");
    let mut steps = codex_manager_with_snapshot();
    steps.as_array_mut().unwrap().insert(
        1,
        json!({"run":["sh","-c",
        r#"while [ ! -f "$HOME/quiet" ]; do echo starting; sleep .05; done"#]}),
    );
    let session = switch_to_codex(&core, &mut c, steps)?;
    let addr = capture(&core, "proxy.sock.trace");
    assert_eq!(add_panes::hc_get(&core, &addr)["status"]["state"], "idle");
    fs::write(core.root().join("quiet"), "")?;
    let current = manager_outcome(&mut c, &session);
    assert_eq!(current["managerTerminal"]["hcTerminalId"], addr);
    assert!(
        matches!(
            current["managerState"]["activity"]["kind"].as_str(),
            Some("idle" | "working")
        ),
        "{current}"
    );
    assert_eq!(
        current["cliSessions"].as_array().unwrap().last().unwrap()["cli"],
        "codex"
    );
    assert!(capture(&core, "manager-handoff").contains("Read the Handoff file"));
    assert!(handoff_complete(&read_snapshot(
        &core,
        "handoff-at-first-message"
    )?));
    Ok(())
}

#[test]
fn manager_handoff_retries_unsettled_only_until_the_ready_deadline() -> Result<()> {
    manager_send_deadline("unsettled", "Terminal output did not settle")
}

#[test]
fn manager_handoff_retries_blocked_only_until_the_ready_deadline() -> Result<()> {
    manager_send_deadline("blocked", "Terminal still blocked:")
}

fn manager_send_deadline(kind: &str, reason: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) =
        control_through_proxy_with_env(&core, "retry-input", &[("TROUPE_HANDOFF_READY_SECS", "2")]);
    fs::write(core.root().join("proxy.sock.arm"), kind)?;
    let session = switch_to_codex(&core, &mut c, codex_manager_with_snapshot())?;
    let addr = capture(&core, "proxy.sock.trace");
    let current = manager_outcome(&mut c, &session);
    let message = &current["managerState"]["activity"]["message"];
    assert!(
        message.as_str().is_some_and(|m| m.starts_with(&format!(
            "New CLI not ready after Handoff: Timed out waiting for the new CLI. {reason}"
        ))),
        "{message}"
    );
    assert_eq!(
        fs::read_to_string(core.root().join("proxy.sock.retried"))?,
        addr
    );
    assert!(!core.root().join("manager-handoff").exists());
    Ok(())
}

#[test]
fn manager_handoff_retries_blocked_without_counting_the_unblock_as_a_turn() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    fs::write(core.root().join("proxy.sock.arm"), "blocked")?;
    let session = switch_to_codex(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"await_file":"proxy.sock.trace"},
            {"state":"blocked","kind":"auth","msg":"Login"},{"await_file":"proxy.sock.release"},
            {"state":"idle"},{"capture_input":"manager-handoff"},{"hook":"SessionStart"},{"await_file":"hold"}
        ]),
    )?;
    let addr = capture(&core, "proxy.sock.trace");
    wait_for(
        || add_panes::hc_get(&core, &addr),
        |t| t["status"]["state"] == "blocked",
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let current = manager_outcome(&mut c, &session);
    assert_eq!(
        current["managerState"]["activity"]["message"],
        "New CLI not ready after Handoff: Did not enter working within 5 seconds of the first message"
    );
    assert!(capture(&core, "manager-handoff").contains("Read the Handoff file"));
    Ok(())
}

#[test]
fn manager_handoff_retries_then_checks_the_reported_model() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "reject-first-send");
    let session = switch_to_codex(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"capture_input":"manager-handoff"},{"state":"working"},
            {"hook":"SessionStart","fields":{"model":"wrong-model"}},{"await_file":"hold"}
        ]),
    )?;
    let current = manager_outcome(&mut c, &session);
    assert_eq!(
        current["managerState"]["activity"]["message"],
        "New CLI not ready after Handoff: New CLI reported model wrong-model, expected level-codex"
    );
    Ok(())
}

#[test]
fn manager_handoff_retries_stop_when_the_terminal_exits() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    fs::write(core.root().join("proxy.sock.arm"), "unsettled")?;
    let session = switch_to_codex(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"await_file":"proxy.sock.trace"}
        ]),
    )?;
    let addr = capture(&core, "proxy.sock.closed");
    assert_eq!(
        fs::read_to_string(core.root().join("proxy.sock.checked")).ok(),
        Some(addr),
        "Poll the terminal after an unsettled send"
    );
    assert!(!core.root().join("proxy.sock.retried").exists());
    let current = manager_outcome(&mut c, &session);
    assert_eq!(
        current["managerState"]["activity"]["message"],
        "User exited CLI"
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert!(!db.query_row(
        "SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=?)",
        [session["id"].as_str()],
        |r| r.get::<_, bool>(0)
    )?);
    Ok(())
}

#[test]
fn manager_handoff_retries_leave_a_finished_send_to_the_exit_watcher() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    fs::write(core.root().join("proxy.sock.arm"), "finished")?;
    let session = switch_to_codex(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"await_file":"exit"}
        ]),
    )?;
    capture(&core, "proxy.sock.closed");
    let current = call(&mut c, "session.get", json!({"id":session["id"]}));
    assert_eq!(current["managerState"]["kind"], "switching", "{current}");
    fs::write(core.root().join("exit"), "")?;
    let current = manager_outcome(&mut c, &session);
    assert_eq!(
        current["managerState"]["activity"]["message"],
        "User exited CLI"
    );
    Ok(())
}

#[test]
fn manager_handoff_retries_drop_a_superseded_target() -> Result<()> {
    for change in [
        "UPDATE runtime_entities SET value=json_set(value,'$.managerTerminal.hcTerminalId','replacement') WHERE id=?",
        "UPDATE handoffs SET path='replacement' WHERE owner=?",
    ] {
        let core = HcSession::start()?;
        install(&core)?;
        let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
        fs::write(core.root().join("proxy.sock.arm"), "unsettled")?;
        fs::write(core.root().join("proxy.sock.hold"), "")?;
        let session = switch_to_codex(&core, &mut c, codex_manager_with_snapshot())?;
        wait_input_retry_check(&core);
        let closed = core.root().join("proxy.sock.closed");
        let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
        assert_eq!(db.execute(change, [session["id"].as_str()])?, 1);
        fs::write(core.root().join("proxy.sock.release"), "")?;
        wait_for(|| json!(closed.exists()), |v| v == true);
        assert!(!core.root().join("proxy.sock.retried").exists());
        assert!(!core.root().join("manager-handoff").exists());
        assert!(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=? AND state='sending')",
            [session["id"].as_str()],
            |r| r.get::<_, bool>(0)
        )?);
    }
    Ok(())
}

#[test]
fn manager_handoff_retries_an_unsettled_request_for_the_old_managers_note() -> Result<()> {
    retry_manager_ask(false)
}

#[test]
fn manager_handoff_retries_never_send_or_roll_back_a_replacement_ask() -> Result<()> {
    retry_manager_ask(true)
}

fn retry_manager_ask(replaced: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"state":"working"},
            {"capture_input":"ask"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    let source = manager_switch_source(&core, &mut c, "working")?;
    fs::write(core.root().join("proxy.sock.arm"), "unsettled")?;
    fs::write(core.root().join("proxy.sock.hold"), "")?;
    c.send("session.nextLevel", json!({"id":source["id"]}));
    let addr = capture(&core, "proxy.sock.trace");
    assert_eq!(source["managerTerminal"]["hcTerminalId"], addr);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let id = source["id"].as_str().unwrap();
    if replaced {
        wait_input_retry_check(&core);
        assert_eq!(
            db.execute(
                "UPDATE handoffs SET terminal='replacement' WHERE owner=? AND state='asking'",
                [id]
            )?,
            1
        );
    }
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let reply = c.receive();
    if replaced {
        assert!(reply["error"].is_object(), "{reply}");
        assert!(!core.root().join("proxy.sock.retried").exists());
        assert!(db.query_row("SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=? AND terminal='replacement' AND state='asking')",
            [id], |row| row.get::<_,bool>(0))?);
        return Ok(());
    }
    assert_eq!(
        reply["result"]["managerState"]["kind"], "switching",
        "{reply}"
    );
    assert!(capture(&core, "ask").contains("Handoff note"));
    assert_eq!(
        fs::read_to_string(core.root().join("proxy.sock.checked"))?,
        addr
    );
    Ok(())
}

#[test]
fn manager_handoff_is_complete_when_the_new_manager_receives_its_first_message() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"state":"working"},
            {"capture_input":"manager-ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/manager-ask"); cp "$path" "$HOME/handoff-before-report.part" && mv "$HOME/handoff-before-report.part" "$HOME/handoff-before-report"; trp report 'Completed step 2, add tests next' --file "$path""#]},
            {"await_file":"hold"}]),
        0,
    )?;
    script(&core, "codex", codex_manager_with_snapshot(), 0)?;
    let (_server, mut c) = control(&core);
    manager_switches(&core, &mut c, "working")?;
    let before_report = read_snapshot(&core, "handoff-before-report")?;
    assert!(
        !handoff_complete(&before_report),
        "the handoff file must remain incomplete on disk before finish_manager writes it:\n{before_report}"
    );
    let at_first_message = read_snapshot(&core, "handoff-at-first-message")?;
    assert!(
        handoff_complete(&at_first_message),
        "the manager handoff file is not complete when the new manager receives its first message:\n{at_first_message}"
    );
    let path = named_file(&capture(&core, "manager-handoff"));
    let text = wait_handoff_text(&path, "the note the old CLI wrote", |text| {
        text.ends_with("## Handoff note\n\nCompleted step 2, add tests next\n")
    });
    assert_eq!(at_first_message, text);
    Ok(())
}

#[test]
fn manager_handoff_written_at_relaunch_is_complete_when_the_new_manager_receives_its_first_message()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},
            {"state":"blocked","kind":"permission","msg":"Continue?"},{"capture_input":"manager-ask"}]),
        0,
    )?;
    script(&core, "codex", codex_manager_with_snapshot(), 0)?;
    let (_server, mut c) = control(&core);
    manager_switches(&core, &mut c, "blocked")?;
    let at_first_message = read_snapshot(&core, "handoff-at-first-message")?;
    assert!(
        fs::read_to_string(core.root().join("manager-ask"))
            .unwrap_or_default()
            .is_empty(),
        "a blocked old manager must not be asked for a handoff note"
    );
    assert!(
        handoff_complete(&at_first_message),
        "the manager handoff file is not complete when the new manager receives its first message:\n{at_first_message}"
    );
    assert_manager_sections(&at_first_message);
    let path = named_file(&capture(&core, "manager-handoff"));
    let text = wait_handoff_text(&path, "the note that the old CLI did not write", |text| {
        text.ends_with("## Handoff note\n\nPrevious CLI left no note\n")
    });
    assert_eq!(at_first_message, text);
    Ok(())
}

#[test]
fn manager_resumes_note_after_sleep() -> Result<()> {
    sleeping_manager(false)
}

#[test]
fn manager_manual_takeover_stops_the_returning_instance() -> Result<()> {
    sleeping_manager(true)
}

fn sleeping_manager(take_over: bool) -> Result<()> {
    let primary = HcSession::start()?;
    let laptop = HcSession::start()?;
    let route = primary.add_remote("laptop", &laptop)?;
    for core in [&primary, &laptop] {
        install(core)?;
    }
    let (_server, mut c) = control(&primary);
    let manager = setup(&mut c, &primary, "", json!([]));
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let machine = core_id(&laptop);
    add_panes::insert_ssh_machine(&db, &machine, "laptop")?;
    let remote = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Laptop","cli":"claude","model":"local","machineId":machine,"flags":[]}),
    );
    let mut config = manager["config"].clone();
    let target = config["cliOrder"][0].clone();
    config["cliOrder"] = json!([remote["id"], target]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    script(&primary, "codex", codex_manager_with_snapshot(), 0)?;
    script(
        &laptop,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"state":"working"},
            {"capture_input":"ask"},{"await_file":"write-note"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); trp report 'resumed note' --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"sleep"}),
    );
    let id = &session["id"];
    let running = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["managerState"]["activity"]["kind"] == "working",
    );
    assert_eq!(running["managerTerminal"]["machineId"], machine);
    let label = format!("troupe-session={}", id.as_str().unwrap());
    let stopped = || {
        archive::terminals(&laptop, &label)
            .unwrap()
            .iter()
            .all(|t| t["state"] == "finished")
    };
    assert!(!stopped());
    let switch = json!({"target":{"kind":"manager","sessionId":id},"profileId":target});
    if !take_over {
        call(&mut c, "cliProfile.switch", switch.clone());
        capture(&laptop, "ask");
    }
    drop(route);
    add_panes::set_ssh_machine_connection(&db, &machine, "offline")?;
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(1));
    let mut returned = None;
    if take_over {
        call(&mut c, "cliProfile.switch", switch);
    } else {
        let paused = call(&mut c, "session.get", json!({"id":id}));
        assert_eq!(paused["managerState"]["kind"], "switching", "{paused}");
        returned = Some(primary.add_remote("laptop", &laptop)?);
        add_panes::set_ssh_machine_connection(&db, &machine, "online")?;
        fs::write(laptop.root().join("write-note"), "")?;
    }
    let snapshot = read_snapshot(&primary, "handoff-at-first-message")?;
    if !take_over {
        assert!(snapshot.contains("resumed note"), "{snapshot}");
    } else {
        returned = Some(primary.add_remote("laptop", &laptop)?);
    }
    wait_until("old Manager stopped", stopped);
    drop(returned);
    Ok(())
}

#[test]
fn manager_cross_machine_handoff_delivers_the_note_to_the_target_machine() -> Result<()> {
    remote_manager_handoff("codex", false, false)
}

#[test]
fn manager_cross_machine_same_cli_handoff_survives_sign_in_and_control_restart() -> Result<()> {
    remote_manager_handoff("claude", true, false)
}

#[test]
fn manager_ready_handoff_resumes_when_the_target_reconnects_after_control_restart() -> Result<()> {
    remote_manager_handoff("claude", true, true)
}

fn remote_manager_handoff(target_cli: &str, wait_login: bool, offline_ready: bool) -> Result<()> {
    let source = HcSession::start()?;
    let target = HcSession::start()?;
    let _route = source.add_remote("target", &target)?;
    for core in [&source, &target] {
        install(core)?;
    }
    let (server, mut c) = control(&source);
    let manager = setup(&mut c, &source, "", json!([]));
    let db = rusqlite::Connection::open(source.root().join("data/state.sqlite3"))?;
    let target_id = core_id(&target);
    add_panes::insert_ssh_machine(&db, &target_id, "target")?;
    if wait_login {
        add_panes::set_ssh_cli_health(
            &db,
            &target_id,
            json!([
                {"cli":target_cli,"versionStatus":"supported","version":"1.0","login":"loggedOut"}
            ]),
        )?;
    }
    let mut order = Vec::new();
    for (name, cli, machine) in [
        ("source", "claude", None),
        ("retired", "agy", None),
        ("target", target_cli, Some(&target_id)),
        ("return", "claude", None),
    ] {
        let p = call(
            &mut c,
            "cliProfile.create",
            json!({"name":name,"model":format!("level-{cli}"),"cli":cli,"machineId":machine,"flags":[]}),
        );
        order.push(p["id"].clone());
    }
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!(order);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    script(
        &source,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"state":"working"},
            {"capture_input":"manager-ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/manager-ask"); trp report 'keep the controller note' --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let steps = if target_cli == "claude" {
        json!([{"state":"idle"},{"hook":"SessionStart"},
            capture_with_snapshot("manager-handoff","handoff-at-first-message"),
            {"state":"working"},{"capture_input":"return-ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/return-ask"); trp report 'return to source' --file "$path""#]},
            {"await_file":"hold"}])
    } else {
        codex_manager_with_snapshot()
    };
    script(&target, target_cli, steps, 0)?;
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"remote handoff"}),
    );
    let id = &session["id"];
    let suffix = order[1]
        .as_str()
        .unwrap()
        .trim_start_matches("cli-profile:");
    fs::remove_file(
        source
            .root()
            .join("data/config/cli-profiles")
            .join(format!("{suffix}.json")),
    )?;
    wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| {
            s["managerState"]["activity"]["kind"] == "working"
                && s["cliSessions"][0]["cli"] == "claude"
        },
    );
    wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "cliProfile.list", json!({})),
        |profiles| {
            profiles
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p["id"] != order[1])
        },
    );
    call(&mut c, "session.nextLevel", json!({"id":id}));
    let _returned;
    let (_server, mut c) = if wait_login {
        wait_within(
            MANAGER_LAUNCH_TIMEOUT,
            || call(&mut c, "session.get", json!({"id":id})),
            |s| s["managerState"]["activity"]["reason"] == "auth",
        );
        drop(c);
        drop(server);
        add_panes::set_ssh_cli_health(&db, &target_id, json!([]))?;
        if offline_ready {
            drop(_route);
            add_panes::set_ssh_machine_connection(&db, &target_id, "offline")?;
            let state = json!({"kind":"switching","from":order[0],"to":order[2],"cause":"manual"});
            let progress = json!({"sourceMachineId":core_id(&source),"targetMachineId":target_id,
                "targetProfileId":order[2],"stage":"syncRepository"});
            assert_eq!(
                db.execute(
                    "UPDATE runtime_entities SET value=json_set(value,
                '$.managerState',json(?1),'$.transferProgress',json(?2))
                WHERE id=?3 AND kind='session' AND EXISTS
                (SELECT 1 FROM handoffs WHERE owner=?3 AND state='ready')",
                    rusqlite::params![state.to_string(), progress.to_string(), id.as_str()]
                )?,
                1
            );
        }
        let (server, mut c) = control(&source);
        if offline_ready {
            troupe_testkit::blocking_sleep(std::time::Duration::from_millis(1200));
            let s = call(&mut c, "session.get", json!({"id":id}));
            assert_eq!(s["managerState"]["kind"], "switching");
            assert!(s["managerTerminal"].is_null());
            _returned = source.add_remote("target", &target)?;
            add_panes::set_ssh_machine_connection(&db, &target_id, "online")?;
        } else {
            let s = call(&mut c, "session.relaunch", json!({"id":id}));
            assert_eq!(s["managerTerminal"]["machineId"], target_id, "{s}");
        }
        (server, c)
    } else {
        (server, c)
    };
    let snapshot = read_snapshot(&target, "handoff-at-first-message")?;
    assert!(snapshot.contains("keep the controller note"), "{snapshot}");
    let path = named_file(&capture(&target, "manager-handoff"));
    assert!(Path::new(&path).starts_with(target.root()), "{path}");
    assert_eq!(fs::read_to_string(&path)?, snapshot);
    let final_session = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| {
            s["managerState"]["activity"]["kind"] == "idle"
                && s["managerTerminal"]["machineId"] == target_id
        },
    );
    let addr = &final_session["managerTerminal"]["hcTerminalId"];
    drop(c);
    drop(_server);
    if !wait_login {
        db.execute("INSERT INTO handoffs(owner,path,number,to_profile,to_index,state,terminal,asked_ms,note)
            VALUES(?1,?2,1,?3,2,'asking',?4,0,'previous note')", rusqlite::params![
            id.as_str(), source.root().join("stale-handoff.md").to_str(), order[2].as_str(),
            session["managerTerminal"]["hcTerminalId"].as_str()
        ])?;
    }
    let (_server, mut c) = control(&source);
    if !wait_login {
        wait_until("old handoff reconciled", || {
            db.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM handoffs WHERE owner=?)",
                [id.as_str().unwrap()],
                |r| r.get(0),
            )
            .unwrap()
        });
    }
    assert_eq!(
        call(&mut c, "session.get", json!({"id":id}))["managerTerminal"]["hcTerminalId"],
        *addr
    );
    assert_ne!(
        add_panes::hc_get(&source, addr.as_str().unwrap())["state"],
        "finished"
    );
    if wait_login {
        script(
            &source,
            "claude",
            json!([{"state":"idle"},{"hook":"SessionStart"},
                capture_with_snapshot("return-input","return-document"),{"state":"working"},{"await_file":"hold"}
            ]),
            0,
        )?;
        call(&mut c, "session.nextLevel", json!({"id":id}));
        let returned = read_snapshot(&source, "return-document")?;
        assert!(returned.contains("return to source"), "{returned}");
        assert_eq!(fs::read_to_string(&path)?, snapshot);
        let next_path = named_file(&capture(&source, "return-input"));
        assert_eq!(
            Path::new(&next_path).file_name().unwrap(),
            "handoff-manager-2.md"
        );
    }
    Ok(())
}

#[test]
fn role_resume_without_task_file_mentions_manager_dispatch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"state":"blocked","kind":"permission","msg":"Continue?"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    levels_with_task(
        &core,
        &mut c,
        "role:rd",
        &[("claude", "level-claude")],
        None,
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "blocked"
        },
    )[0]
    .clone();
    assert!(!capture(&core, "initial-input").contains("task.md"));
    fs::remove_file(core.root().join("initial-input"))?;
    call(&mut c, "pane.resume", json!({"id":pane["id"]}));
    let resumed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || json!(fs::read_to_string(core.root().join("initial-input")).unwrap_or_default()),
        |value| !value.as_str().unwrap().is_empty(),
    );
    assert!(!resumed.as_str().unwrap().contains("task.md"), "{resumed}");
    assert!(
        resumed
            .as_str()
            .unwrap()
            .contains("Follow the Manager's dispatch"),
        "{resumed}"
    );
    assert!(
        resumed.as_str().unwrap().contains("trp report"),
        "{resumed}"
    );
    Ok(())
}

fn session_dir(c: &Client, core: &HcSession, session: &Value) -> std::path::PathBuf {
    core.root().join(c.project_runs("sample")).join(
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:"),
    )
}

fn codex_next(model_reported: Option<&str>) -> Value {
    let start = match model_reported {
        Some(model) => json!({"hook":"SessionStart","fields":{"model":model}}),
        None => json!({"hook":"SessionStart"}),
    };
    json!({"only_model":"level-codex","steps":[{"capture_launch":"next-launch"},{"state":"idle"},
        {"capture_input":"next-input"},{"state":"working"},start,{"await_file":"hold"}]})
}

#[test]
fn handoff_claude_crash_to_codex_writes_every_section_and_codex_starts_working() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},{"await_file":"exit-first"}]),
        3,
    )?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, profiles) = levels(
        &core,
        &mut c,
        "role:rd",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"resumed-input"},
            {"user":"Fix login page"},
            {"record":{"type":"assistant","message":{"role":"assistant","content":[
                {"type":"text","text":"Run tests first"},
                {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test -p app"}}]}}},
            {"record":{"type":"user","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"t1","content":"test result: ok. 7 passed; 0 failed"}]}}},
            {"assistant":"Tests passed, update styles next"},
            {"await_file":"exit-second"}]),
        3,
    )?;
    fs::write(core.root().join("exit-first"), "")?;
    assert!(capture(&core, "resumed-input").contains("Resume where you left off"));
    let resumed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| {
            p["currentCliSession"]["sessionId"] != pane["currentCliSession"]["sessionId"]
                && p["currentCliSession"]["sessionId"].is_string()
        },
    );
    let claude_session = resumed["currentCliSession"].clone();
    fs::write(core.root().join("exit-second"), "")?;
    launched_with(&core, "next-launch", "-m", "level-codex");
    let launch: Value = serde_json::from_str(&capture(&core, "next-launch"))?;
    assert!(
        !launch["argv"]
            .as_array()
            .unwrap()
            .contains(&json!("resume"))
    );
    let message = capture(&core, "next-input");
    let path = named_file(&message);
    assert_eq!(
        path,
        session_dir(&c, &core, &session)
            .join(format!("handoff-{}-1.md", pane["name"].as_str().unwrap()))
            .display()
            .to_string()
    );
    assert!(
        message.contains("Verify the recorded Git state"),
        "{message}"
    );
    let text = wait_handoff_text(&path, "the note that the old CLI did not write", |text| {
        text.ends_with("## Handoff note\n\nPrevious CLI left no note\n")
    });
    assert!(text.contains("task.md"), "{text}");
    let mut at = 0;
    for heading in [&SECTIONS[7..], &SECTIONS[..7]].concat() {
        let found = text[at..]
            .find(heading)
            .unwrap_or_else(|| panic!("{heading} missing or out of order:\n{text}"));
        at += found + heading.len();
    }
    for expected in [
        "Level 1 level-claude (claude level-claude) → Level 2 level-codex (codex level-codex). Reason: Crash",
        "- Task file:",
        "task.md",
        "- Branch:",
        "- HEAD:",
        "- `cargo test -p app`",
        "- test result: ok. 7 passed; 0 failed",
        "**User**: Fix login page",
        "**CLI**: Tests passed, update styles next",
        "The previous CLI crashed twice in 10 minutes",
        claude_session["sessionId"].as_str().unwrap(),
    ] {
        assert!(text.contains(expected), "{expected} missing:\n{text}");
    }
    assert!(!text.contains("- Branch: No record"), "{text}");
    let working = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working" && p["handoffHistory"][0].is_object(),
    );
    assert_eq!(working["id"], pane["id"]);
    assert_eq!(working["name"], pane["name"]);
    assert_eq!(working["currentProfileId"], profiles[1]["id"]);
    assert_eq!(working["handoffHistory"], json!([claude_session]));
    assert_eq!(working["currentCliSession"]["cli"], "codex");
    assert_eq!(
        call(&mut c, "pane.list", json!({}))
            .as_array()
            .unwrap()
            .len(),
        1
    );
    Ok(())
}

pub(super) fn assert_board_handoff(
    c: &mut Client,
    pane: &Value,
    from: &Value,
    to: &Value,
    method: &str,
    outcome: &str,
    cause: &str,
) {
    let page = call(
        c,
        "board.read",
        json!({"mode":"events","sessionId":pane["sessionId"]}),
    );
    let events: Vec<_> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["from"] == pane["id"] && e["packet"] == method)
        .collect();
    assert_eq!(events.len(), 2, "{page}");
    assert_eq!(events[0]["kind"], "handoffStarted");
    assert_eq!(events[1]["kind"], outcome);
    for event in events {
        assert_eq!(event["to"], pane["id"]);
        assert_eq!(event["inputs"][0]["value"], *from);
        assert_eq!(event["outputs"][0]["value"], *to);
        assert!(event["detail"].as_str().unwrap().contains(cause));
    }
}

#[test]
fn direct_cross_cli_handoff_records_failure_before_target_login() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([]))?;
    let (_server, mut c) = control(&core);
    let (_, profiles) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let machine = pane["machineId"].as_str().unwrap();
    add_panes::insert_ssh_machine(&db, machine, "target")?;
    add_panes::set_ssh_cli_health(
        &db,
        machine,
        json!([{"cli":"codex","versionStatus":"supported","version":"1.0","login":"loggedOut"}]),
    )?;
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["reason"] == "auth",
    );
    assert_board_handoff(
        &mut c,
        &pane,
        &profiles[0]["id"],
        &profiles[1]["id"],
        "crossCli",
        "handoffFailed",
        "manual",
    );
    Ok(())
}

#[test]
fn handoff_codex_is_ready_on_its_first_status_and_a_wrong_model_waits_for_the_user() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"await_file":"block"},{"state":"blocked","kind":"auth","msg":"Login required"},{"await_file":"hold"}]),
        0,
    )?;
    fs::write(
        core.root().join("codex.json"),
        codex_next(Some("gpt-other")).to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let (_, profiles) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = blocked_pane(&core, &mut c, "auth");
    let switched = call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
    let message = capture(&core, "next-input");
    assert!(
        message.contains("Verify the recorded review state (PR and SHA)"),
        "{message}"
    );
    let blocked = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "blocked",
    );
    assert_eq!(
        blocked["state"]["activity"],
        json!({"kind":"blocked","reason":"error",
            "message":"New CLI not ready after Handoff: New CLI reported model gpt-other, expected level-codex",
            "actions":["openTerminal"],"quotaExhausted":null})
    );
    let text = wait_handoff_text(
        named_file(&message),
        "the note about the login prompt",
        |text| {
            text.ends_with("## Handoff note\n\nThe previous CLI was waiting for login and could not provide a note\n")
        },
    );
    assert!(text.contains("Reason: Manual switch"), "{text}");
    assert!(text.contains("- PR under review: No record"), "{text}");
    assert!(!text.contains("- Branch:"), "{text}");
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(2));
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":pane["id"]}))["state"],
        blocked["state"]
    );
    assert_board_handoff(
        &mut c,
        &pane,
        &profiles[0]["id"],
        &profiles[1]["id"],
        "crossCli",
        "handoffFailed",
        "manual",
    );
    Ok(())
}

#[test]
fn handoff_a_new_cli_that_finishes_its_first_turn_within_five_seconds_counts_as_ready() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"await_file":"block"},{"state":"blocked","kind":"permission","msg":"Continue?"},{"await_file":"hold"}]),
        0,
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"only_model":"level-codex","steps":[{"capture_launch":"next-launch"},{"state":"idle"},
            {"capture_input":"next-input"},{"state":"done"},{"hook":"SessionStart"},{"await_file":"hold"}]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let (_, profiles) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    let switched = call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
    let message = capture(&core, "next-input");
    wait_handoff_text(
        named_file(&message),
        "the note about the permission prompt",
        |text| {
            text.ends_with("## Handoff note\n\nThe previous CLI was waiting for confirmation and could not provide a note\n")
        },
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("the first message counts as received", || {
        db.query_row(
            "SELECT delivery FROM pane_launches WHERE pane=?",
            [pane["id"].as_str().unwrap()],
            |r| r.get::<_, String>(0),
        )
        .is_ok_and(|d| d == "complete")
    });
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(6));
    let after = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(
        after["state"],
        json!({"kind":"known","activity":{"kind":"idle"}}),
        "{after}"
    );
    assert_board_handoff(
        &mut c,
        &pane,
        &profiles[0]["id"],
        &profiles[1]["id"],
        "crossCli",
        "handoffCompleted",
        "manual",
    );
    Ok(())
}

#[test]
fn handoff_a_live_old_cli_writes_its_note_and_the_report_stays_out_of_the_manager_flow()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"capture_input":"ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/Completed step 2, add tests next/' "$path"; trp report Handoff-ready --file "$path""#]},
            {"await_file":"hold"}]),
        0,
    )?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, profiles) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));
    let asked = call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    assert_eq!(asked["state"]["kind"], "switching");
    assert_eq!(asked["state"]["to"], profiles[1]["id"]);
    assert_eq!(asked["currentProfileId"], profiles[0]["id"]);
    let ask = capture(&core, "ask");
    assert!(ask.contains("Handoff note section"), "{ask}");
    launched_with(&core, "next-launch", "-m", "level-codex");
    let message = capture(&core, "next-input");
    let text = wait_handoff_text(named_file(&message), "the note the old CLI wrote", |text| {
        text.ends_with("## Handoff note\n\nCompleted step 2, add tests next\n")
    });
    assert!(text.contains("Reason: Manual switch"), "{text}");
    for heading in SECTIONS {
        assert!(text.contains(heading), "{heading} missing:\n{text}");
    }
    let old = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    assert_eq!(super::add_panes::hc_get(&core, old)["state"], "finished");
    let working = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    assert_eq!(working["name"], pane["name"]);
    assert_eq!(working["currentProfileId"], profiles[1]["id"]);
    let entries = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":200}),
    );
    assert!(!entries.to_string().contains("Handoff-ready"), "{entries}");
    let board = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"],"mode":"events"}),
    );
    assert!(
        board["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["kind"] != "reported")
    );

    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let queued: i64 = db.query_row(
        "SELECT count(*) FROM manager_queue WHERE message LIKE '%Handoff-ready%'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(queued, 0);
    let crashes: i64 = db.query_row(
        "SELECT crash_count FROM pane_launches WHERE pane=?",
        [pane["id"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(crashes, 0);
    Ok(())
}

#[test]
fn handoff_an_old_cli_that_never_answers_is_stopped_after_the_wait_and_the_note_says_so()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"capture_input":"ask"},{"await_file":"hold"}]),
        0,
    )?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    capture(&core, "ask");
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(2));
    assert!(!core.root().join("next-launch").exists());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.execute(
            "UPDATE handoffs SET asked_ms=asked_ms-180000 WHERE owner=? AND state='asking'",
            [pane["id"].as_str().unwrap()],
        )?,
        1
    );
    launched_with(&core, "next-launch", "-m", "level-codex");
    wait_handoff_text(
        named_file(&capture(&core, "next-input")),
        "the note that the old CLI did not write",
        |text| text.ends_with("## Handoff note\n\nPrevious CLI left no note\n"),
    );
    let old = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    assert_eq!(super::add_panes::hc_get(&core, old)["state"], "finished");
    Ok(())
}

#[test]
fn handoff_an_archive_started_during_the_wait_drops_the_switch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"capture_input":"ask"},{"await_file":"hold"}]),
        0,
    )?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    capture(&core, "ask");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"running\",\"step\":\"preflight\"}')) WHERE kind='worktree' AND id=?",
        [pane["worktreeId"].as_str().unwrap()],
    )?;
    db.execute(
        "UPDATE handoffs SET asked_ms=asked_ms-180000 WHERE owner=?",
        [pane["id"].as_str().unwrap()],
    )?;
    wait_until("the switch is dropped", || {
        db.query_row(
            "SELECT count(*) FROM handoffs WHERE owner=?",
            [pane["id"].as_str().unwrap()],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 0
    });
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(2));
    assert!(!core.root().join("next-launch").exists());
    let old = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    assert_ne!(super::add_panes::hc_get(&core, old)["state"], "finished");
    let after = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(after["currentProfileId"], pane["currentProfileId"]);
    assert_eq!(after["terminal"], pane["terminal"]);
    assert_eq!(
        after["state"],
        json!({"kind":"known","activity":{"kind":"idle"}})
    );
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"notStarted\"}')) WHERE kind='worktree' AND id=?",
        [pane["worktreeId"].as_str().unwrap()],
    )?;
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    assert_eq!(
        db.execute(
            "UPDATE handoffs SET asked_ms=0 WHERE owner=? AND state='asking'",
            [pane["id"].as_str().unwrap()]
        )?,
        1
    );
    capture(&core, "next-input");
    let events = wait_within(
        HOOK_TIMEOUT,
        || {
            call(
                &mut c,
                "board.read",
                json!({"sessionId":pane["sessionId"], "mode":"events"}),
            )
        },
        |page| {
            page["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["kind"] == "handoffCompleted")
        },
    );
    let transitions: Vec<_> = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["from"] == pane["id"] && e["packet"] == "crossCli")
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        transitions,
        [
            "handoffStarted",
            "handoffFailed",
            "handoffStarted",
            "handoffCompleted"
        ]
    );
    Ok(())
}

fn completions_queued(db: &rusqlite::Connection, pane: &Value) -> i64 {
    db.query_row(
        "SELECT count(*) FROM manager_queue WHERE session=? AND message=?",
        rusqlite::params![
            pane["sessionId"].as_str().unwrap(),
            format!("{} Task complete", pane["name"].as_str().unwrap())
        ],
        |r| r.get(0),
    )
    .unwrap()
}

fn turn_completions(db: &rusqlite::Connection, pane: &Value) -> i64 {
    db.query_row(
        "SELECT count(*) FROM events WHERE json_extract(event,'$.kind')='notification'
         AND json_extract(event,'$.reason.kind')='turnCompleted' AND json_extract(event,'$.paneId')=?",
        [pane["id"].as_str().unwrap()],
        |r| r.get(0),
    )
    .unwrap()
}

fn working_role_that_reported(
    core: &HcSession,
    c: &mut Client,
) -> Result<(Value, rusqlite::Connection)> {
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "working"
        },
    )[0]
    .clone();
    fs::write(core.root().join("report-now"), "")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("the role reported", || {
        db.query_row(
            "SELECT count(*) FROM role_reports WHERE pane=?",
            [pane["id"].as_str().unwrap()],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 1
    });
    Ok((pane, db))
}

#[test]
fn handoff_in_the_middle_of_a_reported_turn_lets_the_new_cli_first_turn_notify() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"state":"working"},{"await_file":"report-now"},
            {"run":["sh","-ec","trp report Done > /dev/null 2>&1"]},
            {"capture_input":"ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/Completed step 2/' "$path"; trp report Handoff-ready --file "$path""#]},
            {"await_file":"hold"}]),
        0,
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"only_model":"level-codex","steps":[{"capture_launch":"next-launch"},{"state":"idle"},
            {"capture_input":"next-input"},{"state":"working"},{"await_file":"finish-next"},{"state":"done"},{"await_file":"hold"}]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let (_, profiles) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let (pane, db) = working_role_that_reported(&core, &mut c)?;
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    capture(&core, "next-input");
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| {
            p["currentProfileId"] == profiles[1]["id"]
                && p["state"]["activity"]["kind"] == "working"
        },
    );
    fs::write(core.root().join("finish-next"), "")?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["currentProfileId"] == profiles[1]["id"] && p["state"]["activity"]["kind"] == "done",
    );
    wait_until("the new CLI turn notified", || {
        turn_completions(&db, &pane) == 1
    });
    assert_eq!(
        completions_queued(&db, &pane),
        1,
        "Notify on first completed new CLI turn"
    );
    Ok(())
}

#[test]
fn handoff_dropped_after_a_reported_turn_ended_does_not_silence_the_next_turn() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"state":"working"},{"await_file":"report-now"},
            {"run":["sh","-ec","trp report Done > /dev/null 2>&1"]},
            {"capture_input":"ask"},{"await_file":"end-turn"},{"state":"done"},
            {"await_file":"next-turn"},{"state":"working"},{"await_file":"finish-next"},{"state":"done"},{"await_file":"hold"}]),
        0,
    )?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let (pane, db) = working_role_that_reported(&core, &mut c)?;
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    capture(&core, "ask");
    fs::write(core.root().join("end-turn"), "")?;
    wait_until("reported turn settled", || {
        db.query_row(
            "SELECT count(*) FROM pane_turn_reports WHERE pane=?",
            [pane["id"].as_str().unwrap()],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 0
    });
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"running\",\"step\":\"preflight\"}')) WHERE kind='worktree' AND id=?",
        [pane["worktreeId"].as_str().unwrap()],
    )?;
    db.execute(
        "UPDATE handoffs SET asked_ms=asked_ms-180000 WHERE owner=?",
        [pane["id"].as_str().unwrap()],
    )?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["kind"] == "known",
    );
    assert!(!core.root().join("next-launch").exists());
    let before = turn_completions(&db, &pane);
    fs::write(core.root().join("next-turn"), "")?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    fs::write(core.root().join("finish-next"), "")?;
    wait_until("the next turn notified", || {
        turn_completions(&db, &pane) > before
    });
    assert_eq!(
        completions_queued(&db, &pane),
        turn_completions(&db, &pane),
        "Notify after an unreported turn when fallback is abandoned"
    );
    Ok(())
}

#[test]
fn handoff_during_abandonment_does_not_ask_the_old_cli_for_a_note() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"initial-input"},
            {"hook":"StopFailure","fields":{"error":"server_error","last_assistant_message":"API Error: 500"}},
            {"await_file":"second-error"},
            {"hook":"StopFailure","fields":{"error":"server_error","last_assistant_message":"API Error: 500"}},
            {"capture_input":"ask"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("the first failure is recorded", || {
        db.query_row(
            "SELECT error_strike_ms > 0 FROM pane_launches WHERE pane=?",
            [pane["id"].as_str().unwrap()],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.phase','abandoning') WHERE kind='session' AND id=?",
        [pane["sessionId"].as_str().unwrap()],
    )?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"blocked\",\"step\":\"preflight\",\"reason\":\"Waiting for Manager to close PR\",\"waitingMachineId\":null}')) WHERE kind='worktree' AND id=?",
        [pane["worktreeId"].as_str().unwrap()],
    )?;
    fs::write(core.root().join("second-error"), "")?;
    let old = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    wait_until("the frozen handoff failure is handled", || {
        super::add_panes::hc_get(&core, old)["state"] == "finished"
    });
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(2));
    assert!(!core.root().join("ask").exists());
    assert!(!core.root().join("next-launch").exists());
    Ok(())
}

#[test]
fn handoff_manager_template_lists_held_notices_and_the_new_manager_gets_them_after_the_file()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"state":"working"},
            {"capture_input":"manager-ask"},
            {"await_file":"manager-report"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/manager-ask"); sed -i 's/(Write the Handoff note here)/Completed step 2, add tests next/' "$path"; trp report Handoff-ready --file "$path""#]},
            {"await_file":"hold"}]),
        0,
    )?;
    script(
        &core,
        "codex",
        json!([{"capture_launch":"manager-launch"},{"state":"idle"},
            {"capture_input":"manager-handoff","through":"</troupe>"},{"state":"working"},
            {"hook":"SessionStart"},{"state":"idle"},
            {"capture_input":"manager-notices","through":"</hc>"},{"await_file":"hold"}]),
        0,
    )?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"manager-claude","cli":"claude","model":"level-claude","flags":[]}),
    );
    let codex = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"manager-codex","cli":"codex","model":"level-codex","flags":[]}),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([claude["id"], codex["id"]]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    let session = c.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"manager handoff"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let id = &session["id"];
    let held = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| {
            s["managerState"]["activity"]["kind"] == "working"
                && s["cliSessions"][0]["cli"] == "claude"
        },
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let switched = call(&mut c, "session.nextLevel", json!({"id":id}));
    assert_eq!(switched["currentProfileId"], codex["id"]);
    let ask = capture(&core, "manager-ask");
    assert!(ask.contains("Handoff note section"), "{ask}");
    db.execute(
        "INSERT INTO manager_queue(sequence,session,event,message,report)
         SELECT coalesce(max(sequence),0)+1000,?,'{}','reviewer Waiting for user input',0 FROM events",
        [id.as_str().unwrap()],
    )?;
    drop(c);
    drop(server);
    let (server, mut c) = control(&core);
    fs::write(core.root().join("manager-report"), "")?;
    launched_with(&core, "manager-launch", "-m", "level-codex");
    let handoff = capture(&core, "manager-handoff");
    assert!(
        !handoff.contains("reviewer Waiting for user input"),
        "{handoff}"
    );
    let path = named_file(&handoff);
    assert_eq!(
        path,
        session_dir(&c, &core, &session)
            .join("handoff-manager-1.md")
            .display()
            .to_string()
    );
    let text = wait_handoff_text(&path, "the note the old CLI wrote", |text| {
        text.ends_with("## Handoff note\n\nCompleted step 2, add tests next\n")
    });
    for heading in [
        "# Handoff: manager",
        "## Previous and next levels",
        "## Active Panes",
        "## Pending notifications",
        "## Recent commands and test counts",
        "## Reason for Handoff",
        "## Recent conversation",
        "## Handoff note",
    ] {
        assert!(text.contains(heading), "{heading} missing:\n{text}");
    }
    assert!(!text.contains("task.md"), "{text}");
    assert!(text.contains("Follow the Manager's dispatch"), "{text}");
    assert!(!text.contains("## Current state"), "{text}");
    assert!(
        session_dir(&c, &core, &session)
            .join("manager/role.md")
            .is_file(),
        "{text}"
    );
    assert!(text.contains("- reviewer Waiting for user input"), "{text}");
    assert!(text.contains("Reason: Manual switch"), "{text}");
    assert!(
        text.contains(held["cliSessions"][0]["sessionId"].as_str().unwrap()),
        "{text}"
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !core.root().join("manager-notices").is_file() {
        assert!(
            std::time::Instant::now() < until,
            "notices never arrived: {}",
            call(&mut c, "session.get", json!({"id":id}))
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(100));
    }
    let notices = capture(&core, "manager-notices");
    assert!(
        notices.contains("<hc>reviewer Waiting for user input</hc>"),
        "{notices}"
    );
    wait_until("delivered notice leaves the queue", || {
        db.query_row(
            "SELECT count(*) FROM manager_queue WHERE session=?",
            [id.as_str().unwrap()],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 0
    });
    let entries = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":id,"limit":200}),
    );
    assert!(
        entries["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["content"] == json!({"kind":"divider","reason":"handoff"})),
        "{entries}"
    );
    drop(server);
    db.execute(
        "INSERT INTO handoffs(owner,path,number,to_profile,to_index,state) VALUES(?,?,1,?,1,'sending')",
        rusqlite::params![id.as_str().unwrap(), path, codex["id"].as_str().unwrap()],
    )?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.managerState',json(?)) WHERE kind='session' AND id=?",
        rusqlite::params![
            json!({"kind":"switching","from":claude["id"],"to":codex["id"],"cause":"manual"}).to_string(),
            id.as_str().unwrap()
        ],
    )?;
    let (_server, mut c) = control(&core);
    let restarted = wait_for(
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["managerState"]["kind"] != "switching",
    );
    assert_eq!(
        restarted["managerState"],
        json!({"kind":"known","activity":{"kind":"idle"}})
    );
    let left: i64 = db.query_row("SELECT count(*) FROM handoffs", [], |r| r.get(0))?;
    assert_eq!(left, 0);
    Ok(())
}

fn blocked_old_claude(core: &HcSession, before: Value) -> Result<()> {
    let mut steps = vec![
        json!({"state":"idle"}),
        json!({"capture_input":"initial-input"}),
        json!({"hook":"SessionStart"}),
    ];
    steps.extend(before.as_array().unwrap().iter().cloned());
    steps.push(json!({"await_file":"block"}));
    steps.push(json!({"state":"blocked","kind":"permission","msg":"Continue?"}));
    steps.push(json!({"await_file":"hold"}));
    script(core, "claude", json!(steps), 0)
}

fn blocked_pane(core: &HcSession, c: &mut Client, reason: &str) -> Value {
    idle_pane(core, c);
    fs::write(core.root().join("block"), "").unwrap();
    wait_for(
        || call(c, "pane.list", json!({})),
        |v| v[0]["state"]["activity"]["reason"] == reason,
    )[0]
    .clone()
}

fn live_old_claude(core: &HcSession, after_ask: Value) -> Result<()> {
    let mut steps = vec![
        json!({"state":"idle"}),
        json!({"hook":"SessionStart"}),
        json!({"capture_input":"initial-input"}),
        json!({"capture_input":"ask"}),
    ];
    steps.extend(after_ask.as_array().unwrap().iter().cloned());
    steps.push(json!({"await_file":"hold"}));
    script(core, "claude", json!(steps), 0)
}

fn idle_pane(core: &HcSession, c: &mut Client) -> Value {
    assert!(capture(core, "initial-input").contains("task.md"));
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone()
}

const WRITE_NOTE: &str = r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/Completed step 2, add tests next/' "$path""#;

fn level_changes(db: &rusqlite::Connection, pane: &Value) -> Result<i64> {
    Ok(db.query_row(
        "SELECT count(*) FROM events WHERE json_extract(event,'$.reason.kind')='levelChanged' AND json_extract(event,'$.paneId')=?",
        [pane["id"].as_str().unwrap()],
        |r| r.get(0),
    )?)
}

#[test]
fn handoff_reads_a_long_record_even_when_the_cut_lands_inside_a_character() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let filler = format!("{{\"filler\":\"{}\"}}\n", "€".repeat(100_000));
    blocked_old_claude(
        &core,
        json!([{"raw":filler},{"user":"Last user message"},{"assistant":"Last reply"}]),
    )?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let record: String = db.query_row(
        "SELECT transcript FROM pane_launches WHERE pane=?",
        [pane["id"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    loop {
        let bytes = fs::read(&record)?;
        assert!(bytes.len() > 300_000);
        if bytes[bytes.len() - 262_144] & 0xC0 == 0x80 {
            break;
        }
        let mut file = fs::OpenOptions::new().append(true).open(&record)?;
        std::io::Write::write_all(&mut file, b"{\"p\":\"x\"}\n")?;
    }
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    let text = wait_handoff_text(
        named_file(&capture(&core, "next-input")),
        "the last CLI reply",
        |text| text.contains("**CLI**: Last reply"),
    );
    assert!(text.contains("**User**: Last user message"), "{text}");
    assert!(!text.contains("Screen history"), "{text}");
    Ok(())
}

#[test]
fn handoff_a_reviewer_without_a_record_gets_its_screen_and_its_review_target() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([{"run":["echo","Last line on screen"]}]))?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT INTO manager_dispatches(pane,request,status,conclusion,text,review) VALUES(?,'r7','sent','pr-7/review.md','Review PR 7',?)",
        rusqlite::params![
            pane["id"].as_str().unwrap(),
            json!({"repository":"team/project","number":7,"sha":"abc1234"}).to_string()
        ],
    )?;
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    let text = wait_handoff_text(
        named_file(&capture(&core, "next-input")),
        "the PR under review",
        |text| text.contains("- PR under review: team/project #7"),
    );
    for expected in [
        "- PR under review: team/project #7",
        "- PR head: abc1234",
        "pr-7/review.md",
        "Review PR 7",
        "Screen history (CLI transcript unavailable)",
        "Last line on screen",
    ] {
        assert!(text.contains(expected), "{expected} missing:\n{text}");
    }
    Ok(())
}

fn wait_not_ready(c: &mut Client, pane_id: &Value, limit: std::time::Duration) -> Value {
    wait_within(
        limit,
        || call(c, "pane.get", json!({"id":pane_id})),
        |p| {
            p["state"]["activity"]["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("New CLI not ready after Handoff:"))
        },
    )
}

fn launch_generation(db: &rusqlite::Connection, pane_id: &Value) -> Result<i64> {
    Ok(db.query_row(
        "SELECT launch_generation FROM pane_launches WHERE pane=?",
        [pane_id.as_str().unwrap()],
        |row| row.get(0),
    )?)
}

fn wait_handoff_working(
    c: &mut Client,
    db: &rusqlite::Connection,
    pane_id: &Value,
    before_gen: i64,
    profile_index: Option<i64>,
    what: &str,
) -> Value {
    wait_until(what, || {
        db.query_row(
            "SELECT launch_generation > ?1 AND delivery = 'complete' AND (?2 IS NULL OR profile_index = ?2) FROM pane_launches WHERE pane=?3",
            rusqlite::params![before_gen, profile_index, pane_id.as_str().unwrap()],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    let outcome = wait_for(
        || call(c, "pane.get", json!({"id":pane_id})),
        |p| {
            matches!(
                p["state"]["activity"]["kind"].as_str(),
                Some("working" | "blocked")
            )
        },
    );
    assert_eq!(outcome["state"]["activity"]["kind"], "working", "{outcome}");
    outcome
}

#[test]
fn launch_deadline_after_handoff_delivery_keeps_the_new_terminal_for_inspection() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([]))?;
    let mut next = codex_next(None);
    next["steps"]
        .as_array_mut()
        .unwrap()
        .insert(4, json!({"await_file":"report-model"}));
    fs::write(core.root().join("codex.json"), next.to_string())?;
    let (_server, mut c) = control_with(
        &core,
        &[
            ("TROUPE_ROLE_LAUNCH_SECS", "8"),
            ("TROUPE_HANDOFF_READY_SECS", "12"),
        ],
    );
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    assert!(capture(&core, "next-input").contains("Read the Handoff file"));
    let blocked = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| {
            p["state"]["activity"]["reason"] == "error"
                && p["state"]["activity"]["actions"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
        },
    );
    assert!(
        blocked["state"]["activity"]["message"]
            .as_str()
            .unwrap()
            .starts_with("New CLI not ready after Handoff")
    );
    assert_eq!(
        blocked["state"]["activity"]["actions"],
        json!(["openTerminal"])
    );
    assert_eq!(
        add_panes::hc_get(&core, blocked["terminal"]["hcTerminalId"].as_str().unwrap())["state"],
        "live"
    );
    Ok(())
}

#[test]
fn restarted_handoff_checks_the_reported_model_after_acknowledgement() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([]))?;
    let mut next = codex_next(Some("unexpected"));
    next["steps"]
        .as_array_mut()
        .unwrap()
        .insert(4, json!({"await_file":"report-model"}));
    fs::write(core.root().join("codex.json"), next.to_string())?;
    let (server, mut c) = control(&core);
    let (session, _) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    assert!(capture(&core, "next-input").contains("Read the Handoff file"));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("handoff acknowledged", || {
        db.query_row(
            "SELECT delivery FROM pane_launches WHERE pane=?",
            [pane["id"].as_str().unwrap()],
            |r| r.get::<_, String>(0),
        )
        .is_ok_and(|state| state == "checking")
    });
    drop(c);
    drop(server);
    let (_server, mut c) = control(&core);
    let cursor = events_cursor(&core);
    fs::write(core.root().join("report-model"), "")?;
    let blocked = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["reason"] == "error",
    );
    let expected =
        "New CLI not ready after Handoff: New CLI reported model unexpected, expected level-codex";
    assert_eq!(blocked["state"]["activity"]["message"], expected);
    let notifications = blocked_notifications_since(&core, &cursor, &pane["id"]);
    assert_eq!(notifications.len(), 1, "{notifications:?}");
    assert_eq!(notifications[0]["sessionId"], session["id"]);
    assert_eq!(notifications[0]["message"], expected);
    let expected_notice = format!("{} {expected}", pane["name"].as_str().unwrap());
    let notice_recorded = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || {
            let queued: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM manager_queue WHERE session=?1 AND message=?2)
                     OR EXISTS(SELECT 1 FROM manager_turn_notices WHERE session=?1 AND message=?2)",
                    rusqlite::params![session["id"].as_str().unwrap(), &expected_notice],
                    |r| r.get(0),
                )
                .unwrap();
            let delivered = call(
                &mut c,
                "conversation.read",
                json!({"sessionId":session["id"],"limit":50}),
            )["entries"]
                .as_array()
                .is_some_and(|entries| {
                    entries.iter().any(|entry| {
                        entry["content"]["kind"] == "hcNotice"
                            && entry["content"]["text"] == expected_notice
                    })
                });
            json!(queued || delivered)
        },
        |v| v == true,
    );
    assert_eq!(notice_recorded, true);
    Ok(())
}

#[test]
fn agy_startup_auth_handoff_timeout_explains_the_block() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([]))?;
    script(
        &core,
        "agy",
        json!([
            {"state":"blocked","kind":"auth","msg":"Sign in required"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control_with(
        &core,
        &[
            ("TROUPE_HANDOFF_READY_SECS", "3"),
            ("TROUPE_STARTUP_AUTH_GRACE_MS", "500"),
        ],
    );
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    let blocked = wait_not_ready(&mut c, &pane["id"], std::time::Duration::from_secs(15));
    let message = blocked["state"]["activity"]["message"].as_str().unwrap();
    assert!(
        message.contains("blocked") && message.contains("Sign in required"),
        "{message}"
    );
    Ok(())
}

#[test]
fn agy_startup_auth_handoff_confirms_against_the_idle_status() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([]))?;
    script(
        &core,
        "agy",
        json!([
            {"state":"blocked","kind":"auth","msg":"Sign in required"},
            {"run":["sleep","1"]},{"state":"idle"},{"capture_input":"next-input"},
            {"await_file":"work"},{"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let generation = launch_generation(&db, &pane["id"])?;
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    let message = capture(&core, "next-input");
    assert!(message.contains("Read the Handoff file"), "{message}");
    let target = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    let idle = add_panes::hc_get(&core, target["terminal"]["hcTerminalId"].as_str().unwrap());
    assert_eq!(idle["status"]["state"], "idle");
    fs::write(core.root().join("work"), "")?;
    let current =
        wait_handoff_working(&mut c, &db, &pane["id"], generation, Some(1), "agy Handoff");
    assert_eq!(current["currentCliSession"]["cli"], "agy");
    let baseline: u64 = db.query_row(
        "SELECT first_status_ms FROM pane_launches WHERE pane=?",
        [pane["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(
        baseline, idle["status_ms"],
        "Handoff must sample the unblocked Terminal before sending"
    );
    Ok(())
}

#[test]
fn role_handoff_exits_during_first_send_after_startup() -> Result<()> {
    role_exits_during_first_send(true)
}

#[test]
fn role_launch_exits_during_first_send_before_startup_ends() -> Result<()> {
    role_exits_during_first_send(false)
}

fn role_exits_during_first_send(handoff: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let watch_secs = if cfg!(feature = "test-support") {
        2
    } else {
        30
    };
    let mut steps = vec![
        json!({"state":"idle"}),
        json!({"await_file":"proxy.sock.trace"}),
    ];
    if handoff {
        blocked_old_claude(&core, json!([]))?;
        steps.push(json!({"run":["sleep",(watch_secs + 1).to_string()]}));
    }
    script(&core, "agy", json!(steps), 0)?;
    let (_proxy, _server, mut c) =
        control_through_proxy_with_env(&core, "hold-role-send", SHORT_STARTUP_WATCH);
    let arm = core.root().join("proxy.sock.arm");
    if handoff {
        levels(
            &core,
            &mut c,
            "role:reviewer",
            &[("claude", "level-claude"), ("agy", "level-agy")],
        )?;
        let pane = blocked_pane(&core, &mut c, "permission");
        fs::write(arm, "")?;
        let switching = call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
        assert_eq!(switching["state"]["kind"], "switching");
    } else {
        fs::write(arm, "")?;
        levels(&core, &mut c, "role:reviewer", &[("agy", "level-agy")])?;
    }
    let addr = capture(&core, "proxy.sock.trace");
    wait_until("Role exit watcher to consume the clean exit", || {
        fs::read_to_string(core.root().join("proxy.sock.consumed")).is_ok_and(|s| s == addr)
    });
    let terminal = add_panes::hc_get(&core, &addr);
    assert_eq!(terminal["exit_code"], 0);
    let pane = &call(&mut c, "pane.list", json!({}))[0];
    assert_eq!(pane["terminal"]["hcTerminalId"], addr);
    let id = &pane["id"];
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_delivery_in(&db, id, ROLE_LAUNCH_TIMEOUT, &["sending"]);
    if handoff {
        assert!(
            terminal["finished_ms"].as_u64().unwrap()
                > terminal["created_ms"].as_u64().unwrap() + watch_secs * 1000
        );
        assert!(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=? AND state='ready')",
            [id.as_str()],
            |row| row.get::<_, bool>(0)
        )?);
    }
    db.execute_batch(
        "CREATE TABLE first_send_result(delivery TEXT);
         CREATE TRIGGER trace_first_send AFTER UPDATE OF delivery ON pane_launches
         WHEN OLD.delivery='sending' BEGIN INSERT INTO first_send_result VALUES(NEW.delivery); END;",
    )?;
    fs::write(core.root().join("proxy.sock.release"), "")?;
    wait_delivery_in(&db, id, ROLE_LAUNCH_TIMEOUT, &["complete", "failed"]);
    let current = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(current["state"]["kind"], "known");
    let activity = &current["state"]["activity"];
    assert_eq!(
        activity["kind"], "blocked",
        "Handle terminal.send: finished even when the Role exit watcher has stopped"
    );
    assert_eq!(
        activity["message"],
        "Role CLI launch failed: hc terminal.send: finished"
    );
    assert_eq!(activity["actions"], json!(["relaunch", "nextLevel"]));
    let after_send: String =
        db.query_row("SELECT delivery FROM first_send_result", [], |r| r.get(0))?;
    assert_eq!(
        after_send, "pending",
        "Reset the rejected first send before running launch failure handling"
    );
    assert!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=?)",
            [id.as_str()],
            |row| row.get::<_, bool>(0)
        )?,
        "Remove the failed Handoff for this launch"
    );
    Ok(())
}

#[test]
fn role_handoff_stops_polling_a_replaced_generation() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([]))?;
    script(
        &core,
        "agy",
        json!([{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    fs::write(core.root().join("proxy.sock.arm"), "unsettled")?;
    fs::write(core.root().join("proxy.sock.hold"), "")?;
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    wait_input_retry_check(&core);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.execute(
            "UPDATE pane_launches SET launch_generation=launch_generation+1 WHERE pane=?",
            [pane["id"].as_str()]
        )?,
        1
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    assert_eq!(
        capture(&core, "proxy.sock.closed"),
        capture(&core, "proxy.sock.checked")
    );
    assert!(!core.root().join("proxy.sock.retried").exists());
    assert!(
        !core.root().join("proxy.sock.polled-again").exists(),
        "Check the launch generation before polling the old terminal again"
    );
    Ok(())
}

#[test]
fn role_handoff_retries_with_the_unblocked_status_as_its_saved_baseline() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([]))?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},{"await_file":"proxy.sock.trace"},
            {"state":"blocked","kind":"auth","msg":"Login"},{"await_file":"proxy.sock.release"},
            {"state":"idle"},{"capture_input":"next-input"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    fs::write(core.root().join("proxy.sock.arm"), "blocked")?;
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    let addr = capture(&core, "proxy.sock.trace");
    wait_for(
        || add_panes::hc_get(&core, &addr),
        |t| t["status"]["state"] == "blocked",
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    assert!(capture(&core, "next-input").contains("Read the Handoff file"));
    let idle = add_panes::hc_get(&core, &addr);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let baseline = wait_for(
        || {
            json!(db.query_row("SELECT first_status_ms FROM pane_launches WHERE pane=? AND delivery='checking'",
            [pane["id"].as_str()], |row| row.get::<_, u64>(0)).ok())
        },
        Value::is_number,
    );
    assert_eq!(baseline, idle["status_ms"]);
    Ok(())
}

#[test]
fn handoff_delivers_its_first_message_after_the_new_terminal_settles() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([]))?;
    script(
        &core,
        "agy",
        json!([{"state":"idle"},
            {"run":["sh","-c", r#"while [ ! -f "$HOME/quiet" ]; do echo starting; sleep .05; done"#]},
            {"capture_input":"next-input"},{"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "observe-unsettled-input");
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    let addr = capture(&core, "proxy.sock.trace");
    fs::write(core.root().join("quiet"), "")?;
    let message = capture(&core, "next-input");
    assert!(message.contains("Read the Handoff file"), "{message}");
    let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(current["terminal"]["hcTerminalId"], addr);
    Ok(())
}

#[test]
fn handoff_to_agy_that_reports_another_model_waits_for_the_user() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([]))?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},
            {"capture_input":"next-input"},{"state":"working"},
            {"hook":"SessionStart","fields":{"modelName":"agy-other"}},
            {"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    launched_with(&core, "next-launch", "--model", "level-agy");
    let blocked = wait_not_ready(&mut c, &pane["id"], std::time::Duration::from_secs(45));
    assert_eq!(
        blocked["state"]["activity"],
        json!({"kind":"blocked","reason":"error",
            "message":"New CLI not ready after Handoff: New CLI reported model agy-other, expected level-agy",
            "actions":["openTerminal"],"quotaExhausted":null})
    );
    assert_eq!(blocked["currentCliSession"]["cli"], "agy");
    let message = capture(&core, "next-input");
    assert!(Path::new(&named_file(&message)).is_file(), "{message}");
    Ok(())
}

#[test]
fn handoff_keeps_the_written_note_when_the_new_cli_crashes_before_its_session_start() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    live_old_claude(
        &core,
        json!([{"run":["sh","-ec",format!("{WRITE_NOTE}; trp report Handoff-ready --file \"$path\"")]}]),
    )?;
    script(
        &core,
        "codex",
        json!([{"capture_launch":"first-codex"},{"state":"idle"},{"capture_input":"first-input"},
            {"await_file":"codex-exit"}]),
        3,
    )?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = idle_pane(&core, &mut c);
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    let first = named_file(&capture(&core, "first-input"));
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    fs::write(core.root().join("codex-exit"), "")?;
    let path = named_file(&capture(&core, "next-input"));
    assert_eq!(path, first);
    wait_handoff_text(&path, "the note the old CLI wrote", |text| {
        text.ends_with("## Handoff note\n\nCompleted step 2, add tests next\n")
    });
    Ok(())
}

#[test]
fn handoff_keeps_a_note_the_old_cli_wrote_without_reporting() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"run":["sh","-ec",r#"until path=$(find "$HOME/.local/share/troupe/runs" -name handoff-reviewer-1.md | grep .); do sleep 0.05; done; until grep -q '(Write the Handoff note here)' "$path"; do sleep 0.05; done; sed -i 's/(Write the Handoff note here)/Completed step 2, add tests next/' "$path"; touch "$HOME/written""#]},
            {"await_file":"hold"}]),
        0,
    )?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = idle_pane(&core, &mut c);
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    wait_until("the note is written", || {
        core.root().join("written").exists()
    });
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "UPDATE handoffs SET asked_ms=asked_ms-180000 WHERE owner=? AND state='asking'",
        [pane["id"].as_str().unwrap()],
    )?;
    wait_handoff_text(
        named_file(&capture(&core, "next-input")),
        "the note the old CLI wrote",
        |text| text.ends_with("## Handoff note\n\nCompleted step 2, add tests next\n"),
    );
    Ok(())
}

#[test]
fn handoff_a_rate_limit_while_waiting_for_the_note_changes_level_once() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    live_old_claude(
        &core,
        json!([{"await_file":"limit"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":"You've hit your session limit · resets 3pm"}}]),
    )?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"agy-launch"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (_, profiles) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[
            ("claude", "level-claude"),
            ("codex", "level-codex"),
            ("agy", "level-agy"),
        ],
    )?;
    let pane = idle_pane(&core, &mut c);
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    capture(&core, "ask");
    fs::write(core.root().join("limit"), "")?;
    launched_with(&core, "next-launch", "-m", "level-codex");
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(3));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(level_changes(&db, &pane)?, 1);
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":pane["id"]}))["currentProfileId"],
        profiles[1]["id"]
    );
    assert!(!core.root().join("agy-launch").exists());
    Ok(())
}

#[test]
fn handoff_an_archive_that_starts_while_the_old_terminal_stops_keeps_the_level() -> Result<()> {
    for closed_by_archive in [false, true] {
        let core = HcSession::start()?;
        install(&core)?;
        live_old_claude(&core, json!([]))?;
        fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
        let (_proxy, _server, mut c) = control_through_proxy(&core, "slow-stop");
        levels(
            &core,
            &mut c,
            "role:reviewer",
            &[("claude", "level-claude"), ("codex", "level-codex")],
        )?;
        let pane = idle_pane(&core, &mut c);
        call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
        capture(&core, "ask");
        let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
        db.execute(
            "UPDATE handoffs SET asked_ms=asked_ms-180000 WHERE owner=? AND state='asking'",
            [pane["id"].as_str().unwrap()],
        )?;
        let trace = core.root().join("proxy.sock.trace");
        wait_until("the stop reaches hc", || trace.exists());
        db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"running\",\"step\":\"preflight\"}')) WHERE kind='worktree' AND id=?",
        [pane["worktreeId"].as_str().unwrap()],
    )?;
        if closed_by_archive {
            db.execute(
            "UPDATE runtime_entities SET value=json_set(json_set(value,'$.state',json_object('kind','closed')),'$.terminal',json('null')) WHERE kind='pane' AND id=?",
            [pane["id"].as_str().unwrap()],
        )?;
        }
        troupe_testkit::blocking_sleep(std::time::Duration::from_secs(6));
        assert!(!core.root().join("next-launch").exists());
        assert_eq!(level_changes(&db, &pane)?, 0);
        let after = call(&mut c, "pane.get", json!({"id":pane["id"]}));
        assert_eq!(after["currentProfileId"], pane["currentProfileId"]);
        if closed_by_archive {
            assert_eq!(after["state"], json!({"kind":"closed"}), "{after}");
            continue;
        }
        assert_eq!(
            after["state"]["activity"],
            json!({"kind":"blocked","reason":"error","message":"Archival started during Handoff. Previous CLI stopped.","actions":["resume"],"quotaExhausted":null})
        );
        assert_role_block_edges(&mut c, &pane, &["blocked"]);
        db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"blocked\",\"step\":\"preflight\",\"reason\":\"Verification failed\",\"waitingMachineId\":null}')) WHERE kind='worktree' AND id=?",
        [pane["worktreeId"].as_str().unwrap()],
    )?;
        fs::remove_file(core.root().join("initial-input"))?;
        call(&mut c, "pane.resume", json!({"id":pane["id"]}));
        let message = capture(&core, "initial-input");
        assert!(message.contains("Resume where you left off"), "{message}");
        assert!(message.contains("task.md"), "{message}");
        assert!(message.contains("trp report"), "{message}");
        let resumed = wait_for(
            || call(&mut c, "pane.get", json!({"id":pane["id"]})),
            |p| p["terminal"].is_object() && p["state"]["activity"]["kind"] != "blocked",
        );
        assert_eq!(resumed["currentProfileId"], pane["currentProfileId"]);
        assert_role_block_edges(&mut c, &pane, &["blocked", "unblocked"]);
    }
    Ok(())
}

#[test]
fn handoff_an_archive_that_starts_while_asking_is_prepared_refuses_the_switch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    live_old_claude(&core, json!([]))?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "slow-get-armed");
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = idle_pane(&core, &mut c);
    let database = core.root().join("data/state.sqlite3");
    let worktree = pane["worktreeId"].as_str().unwrap().to_owned();
    fs::write(core.root().join("proxy.sock.arm"), "")?;
    let archiving = std::thread::spawn(move || -> rusqlite::Result<usize> {
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(800));
        rusqlite::Connection::open(database)?.execute(
            "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"running\",\"step\":\"preflight\"}')) WHERE kind='worktree' AND id=?",
            [worktree],
        )
    });
    let refused = c.rpc("pane.nextLevel", json!({"id":pane["id"]}));
    assert_eq!(archiving.join().unwrap()?, 1);
    assert_eq!(
        refused["error"]["message"], "Cannot switch or resume this Pane during archival",
        "{refused}"
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(2));
    assert!(!core.root().join("ask").exists());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let rows: i64 = db.query_row("SELECT count(*) FROM handoffs", [], |r| r.get(0))?;
    assert_eq!(rows, 0);
    let after = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(after["currentProfileId"], pane["currentProfileId"]);
    assert_eq!(after["state"]["activity"]["kind"], "idle", "{after}");
    Ok(())
}

#[test]
fn handoff_a_note_reported_with_a_relative_path_ends_the_wait() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    live_old_claude(
        &core,
        json!([{"run":["sh","-ec",format!("{WRITE_NOTE}; trp report Handoff-ready --file \"$(basename \"$path\")\"; touch \"$HOME/acked\"")]}]),
    )?;
    fs::write(core.root().join("codex.json"), codex_next(None).to_string())?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
    )?;
    let pane = idle_pane(&core, &mut c);
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    wait_handoff_text(
        named_file(&capture(&core, "next-input")),
        "the note the old CLI wrote",
        |text| text.ends_with("## Handoff note\n\nCompleted step 2, add tests next\n"),
    );
    wait_until("the report is accepted", || {
        core.root().join("acked").exists()
    });
    Ok(())
}

#[test]
fn handoff_moving_past_a_new_cli_that_cannot_start_keeps_the_note_and_names_the_final_level()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    live_old_claude(
        &core,
        json!([{"run":["sh","-ec",format!("{WRITE_NOTE}; trp report Handoff-ready --file \"$path\"")]}]),
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"only_model":"level-codex","steps":[{"capture_launch":"codex-launch"}],"exit_code":3})
            .to_string(),
    )?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},
            {"capture_input":"next-input"},{"state":"working"},{"hook":"SessionStart"},
            {"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[
            ("claude", "level-claude"),
            ("codex", "level-codex"),
            ("agy", "level-agy"),
        ],
    )?;
    let pane = idle_pane(&core, &mut c);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let before_gen = launch_generation(&db, &pane["id"])?;
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    capture(&core, "codex-launch");
    let outcome = wait_handoff_working(
        &mut c,
        &db,
        &pane["id"],
        before_gen,
        Some(2),
        "agy launch delivery finishes",
    );
    assert_eq!(outcome["currentCliSession"]["cli"], "agy");
    let text = wait_handoff_text(
        named_file(&capture(&core, "next-input")),
        "the note the old CLI wrote",
        |text| text.ends_with("## Handoff note\n\nCompleted step 2, add tests next\n"),
    );
    assert!(
        text.contains("Level 1 level-claude (claude level-claude) → Level 3 level-agy (agy level-agy). Reason: Manual switch"),
        "{text}"
    );
    Ok(())
}

#[test]
fn handoff_to_agy_without_a_session_start_waits_for_the_user() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([]))?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},
            {"capture_input":"next-input"},{"state":"working"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_HANDOFF_READY_SECS", "3")]);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    launched_with(&core, "next-launch", "--model", "level-agy");
    let blocked = wait_not_ready(&mut c, &pane["id"], std::time::Duration::from_secs(8));
    assert_eq!(
        blocked["state"]["activity"]["message"],
        "New CLI not ready after Handoff: No SessionStart within 30 seconds of the first message",
        "{blocked}"
    );
    let message = capture(&core, "next-input");
    assert!(Path::new(&named_file(&message)).is_file(), "{message}");
    Ok(())
}

#[test]
fn handoff_to_agy_orchestrator_accepts_underlying_session_start_model() -> Result<()> {
    for (target, start_model, next_model) in [
        (
            "gemini-pro-orchestrator-neon",
            "gemini-4-neon-high",
            "gemini-4-hydrogen-high",
        ),
        (
            "gemini-pro-orchestrator",
            "gemini-4-neon-high",
            "gemini-4-hydrogen-high",
        ),
        (
            "gemini-pro-orchestrator",
            "gemini-4-hydrogen-high",
            "gemini-4-neon-high",
        ),
        (
            "gemini-pro-orchestrator",
            "gemini-4-carbon-high",
            "gemini-4-hydrogen-high",
        ),
    ] {
        let core = HcSession::start()?;
        install(&core)?;
        blocked_old_claude(&core, json!([]))?;
        script(
            &core,
            "agy",
            json!([
                {"capture_launch":"next-launch"},{"state":"idle"},
                {"capture_input":"next-input"},{"state":"working"},
                {"hook":"SessionStart","fields":{"modelName":start_model}},
                {"await_file":"next-invocation"},
                {"hook":"PreInvocation","fields":{"modelName":next_model}},
                {"await_file":"hold"}
            ]),
            0,
        )?;
        let (_server, mut c) = control(&core);
        let (_, profiles) = levels(
            &core,
            &mut c,
            "role:reviewer",
            &[("claude", "level-claude"), ("agy", target)],
        )?;
        let pane = blocked_pane(&core, &mut c, "permission");
        let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
        let before_gen = launch_generation(&db, &pane["id"])?;
        call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
        launched_with(&core, "next-launch", "--model", target);
        let outcome = wait_handoff_working(
            &mut c,
            &db,
            &pane["id"],
            before_gen,
            None,
            "agy orchestrator handoff delivery finishes",
        );
        assert_eq!(outcome["currentCliSession"]["cli"], "agy");
        let message = capture(&core, "next-input");
        assert!(Path::new(&named_file(&message)).is_file(), "{message}");
        assert_eq!(outcome["currentProfileId"], profiles[1]["id"]);
        assert_eq!(outcome["automaticModel"], true);
        fs::write(core.root().join("next-invocation"), "")?;
        wait_until("follow-up orchestrator hook observed", || {
            db.query_row(
                "SELECT observed_model=? FROM pane_launches WHERE pane=?",
                [next_model, pane["id"].as_str().unwrap()],
                |row| row.get::<_, bool>(0),
            )
            .unwrap_or(false)
        });
        let settled = call(&mut c, "pane.get", json!({"id":pane["id"]}));
        assert_eq!(settled["currentProfileId"], profiles[1]["id"]);
        assert_eq!(settled["automaticModel"], true);
    }
    Ok(())
}

#[test]
fn manual_agy_cross_cli_handoff_to_claude_clears_agy_manual_model() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"}, {"hook":"SessionStart","fields":{"modelName":"gemini-4-neon-high"}},
            {"capture_input":"initial-input"}, {"state":"working"}, {"state":"idle"},
            {"await_file":"select-carbon"},
            {"screen":"> /model\n  ⎿  Model set to Orchestrator: Gemini 4 Carbon (High) plans, Gemini 4 Hydrogen (High) executes\n? for shortcuts    auto · Orchestrator · Gemini 4 Carbon · high"},
            {"capture_input":"handoff-ask"}
        ]),
        0,
    )?;
    script(
        &core,
        "claude",
        json!([
            {"capture_launch":"claude-launch"}, {"state":"idle"},
            {"hook":"SessionStart","fields":{"model":"level-claude"}},
            {"capture_input":"claude-input"}, {"state":"working"}, {"state":"idle"},
            {"await_file":"claude-switch"},
            {"hook":"PostModelSwitch","fields":{"to_model":"claude-haiku"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (_, profiles) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[
            ("agy", "gemini-pro-orchestrator-neon"),
            ("claude", "level-claude"),
            ("claude", "claude-haiku"),
        ],
    )?;
    capture(&core, "initial-input");
    let pane = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| {
            panes[0]["currentCliSession"]["cli"] == "agy"
                && panes[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    fs::write(core.root().join("select-carbon"), "")?;
    let manual = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["automaticModel"] == false,
    );
    assert_eq!(manual["currentProfileId"], Value::Null);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let before_manual: Option<String> = db.query_row(
        "SELECT agy_manual_model FROM pane_launches WHERE pane=?",
        [pane["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(before_manual.as_deref(), Some("gemini-pro-orchestrator"));

    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    capture(&core, "handoff-ask");
    launched_with(&core, "claude-launch", "--model", "level-claude");
    capture(&core, "claude-input");
    let handed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| {
            p["currentCliSession"]["cli"] == "claude"
                && p["state"]["activity"]["kind"] == "idle"
                && p["automaticModel"] == true
                && p["currentProfileId"] == profiles[1]["id"]
        },
    );
    assert_eq!(handed["currentProfileId"], profiles[1]["id"]);

    fs::write(core.root().join("claude-switch"), "")?;
    wait_until("claude PostModelSwitch observed", || {
        db.query_row(
            "SELECT observed_model='claude-haiku' FROM pane_launches WHERE pane=?",
            [pane["id"].as_str().unwrap()],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    let after_switch = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(
        after_switch["automaticModel"], false,
        "PostModelSwitch on claude after cross-CLI handoff from manual agy was ignored"
    );
    assert_eq!(after_switch["currentProfileId"], profiles[2]["id"]);
    let after_manual: Option<String> = db.query_row(
        "SELECT agy_manual_model FROM pane_launches WHERE pane=?",
        [pane["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(
        after_manual, None,
        "cross-CLI handoff from manual agy must clear agy_manual_model"
    );
    Ok(())
}

#[test]
fn handoff_to_agy_orchestrator_still_rejects_unrelated_model() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    blocked_old_claude(&core, json!([]))?;
    script(
        &core,
        "agy",
        json!([
            {"capture_launch":"next-launch"},{"state":"idle"},
            {"capture_input":"next-input"},{"state":"working"},
            {"hook":"SessionStart","fields":{"modelName":"gemini-3.8-flash-medium"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[
            ("claude", "level-claude"),
            ("agy", "gemini-pro-orchestrator-neon"),
        ],
    )?;
    let pane = blocked_pane(&core, &mut c, "permission");
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    launched_with(
        &core,
        "next-launch",
        "--model",
        "gemini-pro-orchestrator-neon",
    );
    let blocked = wait_not_ready(&mut c, &pane["id"], std::time::Duration::from_secs(45));
    assert_eq!(
        blocked["state"]["activity"]["message"],
        "New CLI not ready after Handoff: New CLI reported model gemini-3.8-flash-medium, expected gemini-pro-orchestrator-neon"
    );
    assert_eq!(blocked["currentCliSession"]["cli"], "agy");
    let message = capture(&core, "next-input");
    assert!(Path::new(&named_file(&message)).is_file(), "{message}");
    Ok(())
}

#[test]
fn handoff_claude_crash_to_agy_delivers_first_message_before_session_start() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"await_file":"exit-first"}]),
        3,
    )?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},
            {"capture_input":"next-input"},{"state":"working"},{"hook":"SessionStart"},
            {"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, profiles) = levels(
        &core,
        &mut c,
        "role:rd",
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"resumed-input"},
            {"await_file":"exit-second"}]),
        3,
    )?;
    fs::write(core.root().join("exit-first"), "")?;
    assert!(capture(&core, "resumed-input").contains("Resume where you left off"));
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| {
            p["currentCliSession"]["sessionId"] != pane["currentCliSession"]["sessionId"]
                && p["currentCliSession"]["sessionId"].is_string()
        },
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let before_gen = launch_generation(&db, &pane["id"])?;
    fs::write(core.root().join("exit-second"), "")?;
    launched_with(&core, "next-launch", "--model", "level-agy");
    let outcome = wait_handoff_working(
        &mut c,
        &db,
        &pane["id"],
        before_gen,
        Some(1),
        "agy crash handoff delivery finishes",
    );
    assert_eq!(outcome["currentProfileId"], profiles[1]["id"]);
    assert_eq!(outcome["currentCliSession"]["cli"], "agy");
    let message = capture(&core, "next-input");
    let path = named_file(&message);
    assert_eq!(
        path,
        session_dir(&c, &core, &session)
            .join(format!("handoff-{}-1.md", pane["name"].as_str().unwrap()))
            .display()
            .to_string()
    );
    let text = wait_handoff_text(&path, "the crash handoff reason", |text| {
        text.contains("Reason: Crash")
    });
    assert!(
        text.contains("The previous CLI crashed twice in 10 minutes"),
        "{text}"
    );
    Ok(())
}

#[test]
fn handoff_to_claude_still_waits_for_session_start_before_sending_first_message() -> Result<()> {
    for (claude_steps, expected_message) in [
        (
            json!([
                {"capture_launch":"next-launch"},{"state":"idle"},
                {"hook":"SessionStart","fields":{"model":"claude-other"}},
                {"capture_input":"next-input"},{"state":"working"},{"await_file":"hold"}
            ]),
            "New CLI not ready after Handoff: New CLI reported model claude-other, expected level-claude",
        ),
        (
            json!([
                {"capture_launch":"next-launch"},{"state":"idle"},
                {"capture_input":"next-input"},{"state":"working"},{"await_file":"hold"}
            ]),
            "New CLI not ready after Handoff: No SessionStart from the new process within 30 seconds",
        ),
    ] {
        let core = HcSession::start()?;
        install(&core)?;
        fs::write(
            core.root().join("codex.json"),
            json!({"only_model":"level-codex","steps":[
                {"state":"idle"},{"capture_input":"initial-input"},{"state":"working"},
                {"hook":"SessionStart"},
                {"await_file":"block"},{"state":"blocked","kind":"permission","msg":"Continue?"},
                {"await_file":"hold"}
            ]})
            .to_string(),
        )?;
        script(&core, "claude", claude_steps, 0)?;
        let (_server, mut c) = control_with(&core, &[("TROUPE_HANDOFF_READY_SECS", "3")]);
        levels(
            &core,
            &mut c,
            "role:reviewer",
            &[("codex", "level-codex"), ("claude", "level-claude")],
        )?;
        assert!(capture(&core, "initial-input").contains("task.md"));
        wait_within(
            ROLE_LAUNCH_TIMEOUT,
            || call(&mut c, "pane.list", json!({})),
            |v| v[0]["currentCliSession"]["sessionId"].is_string(),
        );
        fs::write(core.root().join("block"), "")?;
        let pane = wait_for(
            || call(&mut c, "pane.list", json!({})),
            |v| v[0]["state"]["activity"]["reason"] == "permission",
        )[0]
        .clone();
        call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
        launched_with(&core, "next-launch", "--model", "level-claude");
        let blocked = wait_not_ready(&mut c, &pane["id"], std::time::Duration::from_secs(8));
        assert_eq!(
            blocked["state"]["activity"]["message"], expected_message,
            "{blocked}"
        );
        assert!(!core.root().join("next-input").exists());
    }
    Ok(())
}

#[test]
fn handoff_not_ready_emits_blocked_notification_and_notifies_manager_once() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},
            {"capture_input":"notice","through":"</hc>"},
            {"capture_input":"duplicate","through":"</hc>"},
            {"wait_input":true}
        ]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"initial-input"},
            {"capture_input":"ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/Completed step 2, add tests next/' "$path"; trp report Handoff-ready --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "claude",
        json!([
            {"capture_launch":"next-launch"},
            {"state":"idle"},
            {"capture_input":"next-input"},
            {"state":"working"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_HANDOFF_READY_SECS", "3")]);
    let (session, _) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("agy", "level-agy"), ("claude", "level-claude")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));
    let cursor = events_cursor(&core);

    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    launched_with(&core, "next-launch", "--model", "level-claude");
    let blocked = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| {
            p["state"]["activity"]["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("New CLI not ready after Handoff:"))
        },
    );
    let expected =
        "New CLI not ready after Handoff: No SessionStart from the new process within 30 seconds";
    assert_eq!(
        blocked["state"]["activity"]["message"], expected,
        "{blocked}"
    );
    assert!(!core.root().join("next-input").exists());

    let notifications = blocked_notifications_since(&core, &cursor, &pane["id"]);
    assert_eq!(notifications.len(), 1, "{notifications:?}");
    assert_eq!(notifications[0]["sessionId"], session["id"]);
    assert_eq!(notifications[0]["message"], expected);

    let notice = capture(&core, "notice");
    assert_eq!(
        notice.trim(),
        format!("<hc>{} {expected}</hc>", pane["name"].as_str().unwrap())
    );

    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(5));
    assert!(
        !core.root().join("duplicate").exists(),
        "Duplicate Handoff readiness failure"
    );
    Ok(())
}

fn wait_pane_state(
    core: &HcSession,
    c: &mut Client,
    pane_id: &Value,
    cursor: &str,
    limit: std::time::Duration,
    description: &str,
    ready: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = std::time::Instant::now() + limit;
    loop {
        let pane = call(c, "pane.get", json!({"id": pane_id}));
        if ready(&pane) {
            return pane;
        }
        if std::time::Instant::now() >= deadline {
            let notices = notifications_since(core, cursor, pane_id);
            panic!(
                "timed out waiting for {description}; state={}, actions={}, notifications={} ({notices:?})",
                pane["state"],
                pane["state"]["activity"]["actions"],
                notices.len()
            );
        }
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(25));
    }
}

fn wait_delivery_in(
    db: &rusqlite::Connection,
    pane_id: &Value,
    limit: std::time::Duration,
    expected: &[&str],
) {
    wait_within(
        limit,
        || {
            json!(
                db.query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [pane_id.as_str().unwrap()],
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
fn handoff_blocked_before_wrong_model_reports_not_ready_and_notifies_manager() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},
            {"capture_input":"perm-notice","through":"</hc>"},
            {"capture_input":"not-ready-notice","through":"</hc>"},
            {"capture_input":"duplicate","through":"</hc>"},
            {"wait_input":true}
        ]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"initial-input"},
            {"capture_input":"ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/Completed step 2, add tests next/' "$path"; trp report Handoff-ready --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "claude",
        json!([
            {"capture_launch":"next-launch"},
            {"state":"blocked","kind":"permission","msg":"Trust working directory?"},
            {"await_file":"emit-wrong-model"},
            {"hook":"SessionStart","fields":{"model":"claude-other"}},
            {"capture_input":"next-input"},
            {"state":"working"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, _) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("agy", "level-agy"), ("claude", "level-claude")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));

    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    launched_with(&core, "next-launch", "--model", "level-claude");
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| {
            p["state"]["activity"]["reason"] == "permission"
                && p["state"]["activity"]["message"] == "Trust working directory?"
        },
    );
    let perm = capture(&core, "perm-notice");
    assert_eq!(
        perm.trim(),
        format!(
            "<hc>{} Trust working directory?</hc>",
            pane["name"].as_str().unwrap()
        )
    );

    let cursor = events_cursor(&core);
    fs::write(core.root().join("emit-wrong-model"), "")?;
    let expected = "New CLI not ready after Handoff: New CLI reported model claude-other, expected level-claude";
    let blocked = wait_pane_state(
        &core,
        &mut c,
        &pane["id"],
        &cursor,
        std::time::Duration::from_secs(10),
        "handoff not_ready after permission block",
        |p| p["state"]["activity"]["message"] == expected,
    );
    assert_eq!(
        blocked["state"]["activity"]["reason"], "error",
        "state={}",
        blocked["state"]
    );
    assert!(!core.root().join("next-input").exists());

    let notifications = blocked_notifications_since(&core, &cursor, &pane["id"]);
    assert_eq!(
        notifications.len(),
        1,
        "state={}, notifications={notifications:?}",
        blocked["state"]
    );
    assert_eq!(notifications[0]["sessionId"], session["id"]);
    assert_eq!(notifications[0]["message"], expected);

    let notice = capture(&core, "not-ready-notice");
    assert_eq!(
        notice.trim(),
        format!("<hc>{} {expected}</hc>", pane["name"].as_str().unwrap())
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(5));
    assert!(
        !core.root().join("duplicate").exists(),
        "Duplicate Handoff readiness notification"
    );
    Ok(())
}

#[test]
fn handoff_clean_exit_after_first_message_offers_relaunch_and_notifies_once() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},
            {"capture_input":"notice","through":"</hc>"},
            {"capture_input":"duplicate","through":"</hc>"},
            {"wait_input":true}
        ]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"initial-input"},
            {"capture_input":"ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/Completed step 2, add tests next/' "$path"; trp report Handoff-ready --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "claude",
        json!([
            {"capture_launch":"next-launch"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"next-input"},
            {"await_file":"exit-now"}
        ]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "delay-stop-event");
    let (session, _) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("agy", "level-agy"), ("claude", "level-claude")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));

    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    launched_with(&core, "next-launch", "--model", "level-claude");
    assert!(capture(&core, "next-input").contains("handoff-"));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_delivery_in(&db, &pane["id"], ROLE_LAUNCH_TIMEOUT, &["checking"]);

    let cursor = events_cursor(&core);
    fs::write(core.root().join("exit-now"), "")?;
    let exited = wait_pane_state(
        &core,
        &mut c,
        &pane["id"],
        &cursor,
        std::time::Duration::from_secs(12),
        "clean exit blocked state with relaunch",
        |p| p["state"]["activity"]["actions"] == json!(["relaunch"]),
    );
    assert_eq!(
        exited["state"]["activity"]["reason"], "error",
        "state={}",
        exited["state"]
    );
    assert_eq!(
        exited["state"]["activity"]["message"], "User exited CLI",
        "state={}",
        exited["state"]
    );

    let notices = notifications_since(&core, &cursor, &pane["id"]);
    assert_eq!(
        notices.len(),
        1,
        "actions={}, state={}, notifications={} ({notices:?})",
        exited["state"]["activity"]["actions"],
        exited["state"],
        notices.len()
    );
    assert_eq!(notices[0]["reason"]["kind"], "exit", "{notices:?}");
    assert_eq!(notices[0]["sessionId"], session["id"], "{notices:?}");
    assert_eq!(notices[0]["message"], "User exited CLI", "{notices:?}");

    let notice = capture(&core, "notice");
    assert_eq!(
        notice.trim(),
        format!(
            "<hc>{} User exited CLI</hc>",
            pane["name"].as_str().unwrap()
        )
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(5));
    assert!(
        !core.root().join("duplicate").exists(),
        "Suppress duplicate notification on clean exit after initial Handoff message"
    );
    assert_eq!(notifications_since(&core, &cursor, &pane["id"]).len(), 1);
    Ok(())
}

#[test]
fn handoff_crash_after_first_message_resumes_then_second_crash_notifies_once() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},
            {"capture_input":"notice","through":"</hc>"},
            {"capture_input":"duplicate","through":"</hc>"},
            {"wait_input":true}
        ]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"initial-input"},
            {"capture_input":"ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/Completed step 2, add tests next/' "$path"; trp report Handoff-ready --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "claude",
        json!([
            {"capture_launch":"handoff-launch"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"handoff-input"},
            {"await_file":"crash-first"}
        ]),
        3,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "delay-stop-event");
    let (session, _) = levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("agy", "level-agy"), ("claude", "level-claude")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));

    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    launched_with(&core, "handoff-launch", "--model", "level-claude");
    assert!(capture(&core, "handoff-input").contains("handoff-"));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_delivery_in(&db, &pane["id"], ROLE_LAUNCH_TIMEOUT, &["checking"]);

    script(
        &core,
        "claude",
        json!([
            {"capture_launch":"resume-launch"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"resume-input"},
            {"await_file":"crash-second"}
        ]),
        3,
    )?;
    let first_cursor = events_cursor(&core);
    fs::write(core.root().join("crash-first"), "")?;
    let resume_deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    while !core.root().join("resume-launch").exists() {
        if std::time::Instant::now() >= resume_deadline {
            let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
            let notices = notifications_since(&core, &first_cursor, &pane["id"]);
            panic!(
                "timed out waiting for crash resume launch; state={}, actions={}, notifications={} ({notices:?})",
                current["state"],
                current["state"]["activity"]["actions"],
                notices.len()
            );
        }
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(25));
    }
    let resume_launch: Value = serde_json::from_str(&capture(&core, "resume-launch"))?;
    assert!(
        resume_launch["argv"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "--resume"),
        "{resume_launch}"
    );
    assert!(capture(&core, "resume-input").contains("Resume where you left off"));
    wait_delivery_in(&db, &pane["id"], ROLE_LAUNCH_TIMEOUT, &["sent", "complete"]);
    let crashes: i64 = db.query_row(
        "SELECT crash_count FROM pane_launches WHERE pane=?",
        [pane["id"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(crashes, 1);
    let first_notices = notifications_since(&core, &first_cursor, &pane["id"]);
    assert_eq!(
        first_notices.len(),
        1,
        "first crash notices={first_notices:?}"
    );
    assert_eq!(first_notices[0]["reason"]["kind"], "exit");
    assert_eq!(first_notices[0]["message"], "CLI exited (code 3)");
    assert!(
        !core.root().join("notice").exists(),
        "Suppress early Manager notification on first same-level crash recovery"
    );

    let second_cursor = events_cursor(&core);
    fs::write(core.root().join("crash-second"), "")?;
    let blocked = wait_pane_state(
        &core,
        &mut c,
        &pane["id"],
        &second_cursor,
        std::time::Duration::from_secs(12),
        "second crash blocked state with relaunch",
        |p| p["terminal"].is_null() && p["state"]["activity"]["kind"] == "blocked",
    );
    assert_eq!(
        blocked["state"]["activity"]["reason"], "error",
        "state={}",
        blocked["state"]
    );
    assert_eq!(
        blocked["state"]["activity"]["message"], "CLI exited (code 3)",
        "state={}",
        blocked["state"]
    );
    assert_eq!(
        blocked["state"]["activity"]["actions"],
        json!(["relaunch"]),
        "state={}",
        blocked["state"]
    );

    let notices = notifications_since(&core, &second_cursor, &pane["id"]);
    assert_eq!(
        notices.len(),
        1,
        "actions={}, state={}, notifications={} ({notices:?})",
        blocked["state"]["activity"]["actions"],
        blocked["state"],
        notices.len()
    );
    assert_eq!(notices[0]["reason"]["kind"], "blocked", "{notices:?}");
    assert_eq!(notices[0]["sessionId"], session["id"], "{notices:?}");
    assert_eq!(notices[0]["message"], "CLI exited (code 3)", "{notices:?}");

    let notice = capture(&core, "notice");
    assert_eq!(
        notice.trim(),
        format!(
            "<hc>{} CLI exited (code 3)</hc>",
            pane["name"].as_str().unwrap()
        )
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(5));
    assert!(
        !core.root().join("duplicate").exists(),
        "Suppress duplicate blocked notification after second crash without fallback"
    );
    assert_eq!(
        notifications_since(&core, &second_cursor, &pane["id"]).len(),
        1
    );
    Ok(())
}

#[test]
fn handoff_without_task_file_still_queues_first_turn_completion() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"state":"working"},{"await_file":"finish-boot"},{"state":"done"},
            {"capture_input":"ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/Standby Handoff/' "$path"; trp report Handoff-ready --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"only_model":"level-codex","steps":[
            {"capture_launch":"next-launch"},{"state":"idle"},
            {"capture_input":"next-input"},{"state":"working"},
            {"await_file":"finish-next"},{"state":"done"},{"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let (_, profiles) = levels_with_task(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude"), ("codex", "level-codex")],
        None,
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "working"
        },
    )[0]
    .clone();
    let initial = capture(&core, "initial-input");
    assert!(!initial.contains("task.md"), "{initial}");
    assert!(initial.contains("no task file"), "{initial}");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;

    fs::write(core.root().join("finish-boot"), "")?;
    wait_until("standby boot turnCompleted", || {
        turn_completions(&db, &pane) == 1
    });
    assert_eq!(
        completions_queued(&db, &pane),
        0,
        "Skip initial standby completion without task.md"
    );

    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    let next_input = capture(&core, "next-input");
    assert!(
        next_input.contains("handoff-") && !next_input.contains("task.md"),
        "{next_input}"
    );
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| {
            p["currentProfileId"] == profiles[1]["id"]
                && p["state"]["activity"]["kind"] == "working"
        },
    );
    fs::write(core.root().join("finish-next"), "")?;
    wait_until("handoff first turnCompleted", || {
        turn_completions(&db, &pane) == 2
    });
    assert_eq!(
        completions_queued(&db, &pane),
        1,
        "Enqueue first turn completion after cross-CLI Handoff without task.md"
    );
    Ok(())
}

#[test]
fn profile_switch_recovers_an_unordered_handoff_during_model_check() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    live_old_claude(
        &core,
        json!([{"run":["sh","-ec",format!("{WRITE_NOTE}; trp report Handoff-ready --file \"$path\"")]}]),
    )?;
    let mut next = codex_next(Some("level-codex"));
    next["steps"]
        .as_array_mut()
        .unwrap()
        .insert(4, json!({"await_file":"report-model"}));
    fs::write(core.root().join("codex.json"), next.to_string())?;
    let (server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        "role:reviewer",
        &[("claude", "level-claude")],
    )?;
    let pane = idle_pane(&core, &mut c);
    let target = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"outside","cli":"codex","model":"level-codex","flags":[]}),
    );
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"profileId":target["id"]}),
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_delivery_in(&db, &pane["id"], ROLE_LAUNCH_TIMEOUT, &["checking"]);
    drop(c);
    drop(server);
    let (_server, mut c) = control(&core);
    fs::write(core.root().join("report-model"), "")?;
    wait_delivery_in(&db, &pane["id"], ROLE_LAUNCH_TIMEOUT, &["complete"]);
    let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(current["currentProfileId"], target["id"]);
    assert_eq!(current["automaticModel"], false);
    assert_board_handoff(
        &mut c,
        &pane,
        &pane["currentProfileId"],
        &target["id"],
        "crossCli",
        "handoffCompleted",
        "manual",
    );
    Ok(())
}

#[test]
fn profile_switch_manager_rejected_stop_keeps_the_live_source() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "reject-switch-stop");
    let manager = setup(&mut c, &core, "", json!([]));
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"manager"}),
    );
    let target = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"outside","cli":"codex","model":"outside","flags":["--verbose"]}),
    );
    assert_manager_switch_refused(&mut c, &session, &target["id"], "terminal.kill");
    Ok(())
}

#[test]
fn profile_switch_manager_route_failure_keeps_the_live_source() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "reject-switch-route");
    let manager = setup(&mut c, &core, "", json!([]));
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"manager"}),
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let remote = HcSession::start()?;
    let _route = core.add_remote("worker", &remote)?;
    let machine = core_id(&remote);
    add_panes::insert_ssh_machine(&db, &machine, "worker")?;
    let target = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"outside","cli":"codex","model":"outside","flags":[],"machineId":machine}),
    );
    fs::write(core.root().join("proxy.sock.arm"), "")?;
    assert_manager_switch_refused(&mut c, &session, &target["id"], "server.status");
    Ok(())
}

fn assert_manager_switch_refused(c: &mut Client, session: &Value, target: &Value, method: &str) {
    let result = c.rpc(
        "cliProfile.switch",
        json!({"target":{"kind":"manager","sessionId":session["id"]},"profileId":target}),
    );
    assert_eq!(
        result["error"]["message"],
        format!("hc {method}: unavailable")
    );
    let current = call(c, "session.get", json!({"id":session["id"]}));
    assert_ne!(current["managerState"]["kind"], "switching");
    assert_eq!(current["managerTerminal"], session["managerTerminal"]);
    assert_eq!(current["currentProfileId"], session["currentProfileId"]);
    assert_eq!(current["manualProfileId"], session["manualProfileId"]);
    assert_eq!(current["transferProgress"], session["transferProgress"]);
}

#[test]
fn profile_switch_manager_stop_after_note_offers_relaunch() -> Result<()> {
    rejected_manager_stop_after_note(false, false)
}

#[test]
fn profile_switch_manager_stop_after_manual_selection_restores_automatic() -> Result<()> {
    rejected_manager_stop_after_note(false, true)
}

#[test]
fn profile_switch_manager_stop_after_next_level_restores_manual_pin() -> Result<()> {
    rejected_manager_stop_after_note(true, false)
}

fn rejected_manager_stop_after_note(pinned: bool, manual: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"state":"working"},
            {"capture_input":"ask"},
            {"run":["sh","-ec",format!("{WRITE_NOTE}; trp report Handoff-ready --file \"$path\"")]},
            {"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "reject-switch-stop");
    let session = manager_switch_source(&core, &mut c, "working")?;
    let id = &session["id"];
    let select =
        |profile: &Value| json!({"target":{"kind":"manager","sessionId":id},"profileId":profile});
    if pinned {
        call(
            &mut c,
            "cliProfile.switch",
            select(&session["currentProfileId"]),
        );
    }
    let source = call(&mut c, "session.get", json!({"id":id}));
    assert_eq!(source["manualProfileId"].is_string(), pinned);
    if manual {
        let manager = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
        call(
            &mut c,
            "cliProfile.switch",
            select(&manager["config"]["cliOrder"][1]),
        );
    } else {
        call(&mut c, "session.nextLevel", json!({"id":id}));
    }
    let current = wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["kind"] == "blocked",
    );
    assert_eq!(
        current["managerState"]["activity"]["actions"],
        json!(["relaunch"])
    );
    assert_eq!(current["managerState"]["activity"]["reason"], "error");
    assert_eq!(current["currentProfileId"], session["currentProfileId"]);
    assert_eq!(current["managerTerminal"], session["managerTerminal"]);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert!(!db.query_row(
        "SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=? AND state='asking')",
        [session["id"].as_str()],
        |r| r.get::<_, bool>(0)
    )?);
    assert_eq!(current["manualProfileId"], source["manualProfileId"]);
    fs::write(core.root().join("proxy.sock.release"), "")?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    let resumed = c.call("session.relaunch", json!({"id":id}), MANAGER_LAUNCH_TIMEOUT);
    assert_eq!(
        resumed["managerState"]["activity"]["kind"], "idle",
        "{resumed}"
    );
    assert!(resumed["managerTerminal"].is_object());
    assert_ne!(resumed["managerTerminal"], session["managerTerminal"]);
    assert_eq!(resumed["currentProfileId"], source["currentProfileId"]);
    assert_eq!(resumed["manualProfileId"], source["manualProfileId"]);
    Ok(())
}

#[test]
fn profile_switch_manager_asks_after_committing_the_latest_session() -> Result<()> {
    manager_ask_at_send(false)
}

#[test]
fn profile_switch_manager_rejected_prompt_reverts_the_committed_change() -> Result<()> {
    manager_ask_at_send(true)
}

fn manager_ask_at_send(reject: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"state":"working"},
        {"capture_input":"ask"},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-manager-handoff");
    let session = manager_switch_source(&core, &mut c, "working")?;
    let id = session["id"].as_str().unwrap();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    c.send("session.nextLevel", json!({"id":id}));
    capture(&core, "proxy.sock.trace");
    let preparing: bool = db.query_row(
        "SELECT json_extract(value,'$.managerState.kind')='known' AND NOT EXISTS(
            SELECT 1 FROM handoffs WHERE owner=?1 AND state='asking')
         FROM runtime_entities WHERE id=?1",
        [id],
        |row| row.get(0),
    )?;
    assert_eq!(
        db.execute(
            "UPDATE runtime_entities SET value=json_set(value,'$.name','changed during preparation') WHERE id=?",
            [id],
        )?,
        1
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    capture(&core, "proxy.sock.sending");
    let at_send: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM handoffs h JOIN runtime_entities s ON s.id=h.owner
          WHERE h.owner=? AND h.state='asking' AND json_extract(s.value,'$.managerState.kind')='switching'
          AND json_extract(s.value,'$.currentProfileId')=h.to_profile
          AND json_extract(s.value,'$.managerTerminal.hcTerminalId')=h.terminal)",
        [id], |row| row.get(0),
    )?;
    if reject {
        fs::write(core.root().join("proxy.sock.reject"), "")?;
    }
    fs::write(core.root().join("proxy.sock.send-ok"), "")?;
    let reply = c.receive();
    let current = call(&mut c, "session.get", json!({"id":id}));
    assert!(
        preparing,
        "wait until the Handoff file is ready before switching"
    );
    assert_eq!(current["name"], "changed during preparation");
    assert!(
        at_send,
        "commit asking and Switching together before sending the prompt"
    );
    if reject {
        assert_eq!(reply["error"]["message"], "hc terminal.send: blocked");
        assert_eq!(current["managerTerminal"], session["managerTerminal"]);
        assert_eq!(current["currentProfileId"], session["currentProfileId"]);
        assert_eq!(current["managerState"], session["managerState"]);
        assert!(!db.query_row(
            "SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=?)",
            [id],
            |r| r.get::<_, bool>(0)
        )?);
    } else {
        assert_eq!(reply["result"]["name"], current["name"]);
    }
    Ok(())
}

#[test]
fn profile_switch_manager_drops_ask_if_the_terminal_disappears() -> Result<()> {
    stale_manager_ask(false)
}

#[test]
fn profile_switch_manager_drops_ask_if_the_session_is_archived() -> Result<()> {
    stale_manager_ask(true)
}

fn stale_manager_ask(archived: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"state":"working"},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-manager-handoff");
    let session = manager_switch_source(&core, &mut c, "working")?;
    let id = session["id"].as_str().unwrap();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    c.send("session.nextLevel", json!({"id":id}));
    capture(&core, "proxy.sock.trace");
    let change = if archived {
        "UPDATE runtime_entities SET value=json_set(value,'$.phase','archived') WHERE id=?"
    } else {
        "UPDATE runtime_entities SET value=json_set(value,'$.managerTerminal',NULL) WHERE id=?"
    };
    assert_eq!(db.execute(change, [id])?, 1);
    fs::write(core.root().join("proxy.sock.send-ok"), "")?;
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let reply = c.receive();
    assert!(reply.get("error").is_some(), "{reply}");
    assert!(!core.root().join("proxy.sock.sending").exists());
    assert!(!db.query_row(
        "SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=?)",
        [id],
        |r| r.get::<_, bool>(0)
    )?);
    let raw: String = db.query_row("SELECT value FROM runtime_entities WHERE id=?", [id], |r| {
        r.get(0)
    })?;
    let latest: Value = serde_json::from_str(&raw)?;
    if archived {
        assert_eq!(latest["phase"], "archived");
    } else {
        assert!(latest["managerTerminal"].is_null());
    }
    assert_eq!(latest["currentProfileId"], session["currentProfileId"]);
    assert_ne!(latest["managerState"]["kind"], "switching");
    Ok(())
}

#[test]
fn same_profile_agy_handoff_to_another_machine_with_typed_start() -> Result<()> {
    move_agy_manager_with_start_input("continue", false)
}
#[test]
fn same_profile_agy_handoff_to_another_machine_with_empty_start() -> Result<()> {
    move_agy_manager_with_start_input("", false)
}
#[test]
fn same_profile_agy_handoff_after_an_early_empty_invocation() -> Result<()> {
    move_agy_manager_with_start_input("", true)
}

fn move_agy_manager_with_start_input(input: &str, early: bool) -> Result<()> {
    let source = HcSession::start()?;
    let target = HcSession::start()?;
    let _route = source.add_remote("target", &target)?;
    for core in [&source, &target] {
        install(core)?;
    }
    let (_srv, mut c) = control_with(&source, &[("TROUPE_HANDOFF_READY_SECS", "5")]);
    let manager = setup(&mut c, &source, "", json!([]));
    let db = rusqlite::Connection::open(source.root().join("data/state.sqlite3"))?;
    let target_id = core_id(&target);
    add_panes::insert_ssh_machine(&db, &target_id, "target")?;
    let mut order = vec![];
    for (name, machine) in [("A", None), ("B", Some(&target_id))] {
        let p = call(
            &mut c,
            "cliProfile.create",
            json!({"name":name,"model":"level-agy","cli":"agy","machineId":machine,"flags":[]}),
        );
        order.push(p["id"].clone());
    }
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!(order);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    script(
        &source,
        "agy",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"state":"working"},
        {"capture_input":"manager-ask"},
        {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/manager-ask"); trp report 'keep the controller note' --file "$path""#]},
        {"await_file":"hold"}]),
        0,
    )?;
    let mut startup = vec![
        json!({"state":"idle"}),
        capture_with_snapshot("manager-handoff", "handoff-at-first-message"),
        json!({"state":"working"}),
    ];
    if early {
        startup.push(json!({"hook":"PreInvocation","fields":{"lastUserInput":""}}));
    }
    startup.extend([
        json!({"hook":"SessionStart","fields":{"lastUserInput":input}}),
        json!({"hook":"PreInvocation","fields":{"lastUserInput":"continue"}}),
        json!({"await_file":"hold"}),
    ]);
    script(&target, "agy", json!(startup), 0)?;
    let se = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"remote agy switch"}),
    );
    let id = &se["id"];
    wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| {
            s["managerState"]["activity"]["kind"] == "working"
                && s["cliSessions"][0]["cli"] == "agy"
        },
    );
    call(&mut c, "session.nextLevel", json!({"id":id}));
    let snapshot = read_snapshot(&target, "handoff-at-first-message")?;
    assert!(snapshot.contains("keep the controller note"));
    let final_s = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| {
            s["managerTerminal"]["machineId"] == target_id
                && (s["managerState"]["activity"]["kind"] == "idle"
                    || s["managerState"]["activity"]["kind"] == "blocked")
        },
    );
    assert_eq!(
        final_s["managerState"]["activity"]["kind"], "idle",
        "{}",
        final_s["managerState"]["activity"]["message"]
    );
    assert_eq!(final_s["cliSessions"].as_array().unwrap().len(), 2);
    Ok(())
}
