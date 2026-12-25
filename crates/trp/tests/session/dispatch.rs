use super::*;

const CODEX_EMPTY_SCREEN: &str = "printf '%s\\n' '› Ask Codex to do anything' '' 'GPT-6.2-Astra low · ~/.local/share/troupe/runs/sample · Run hb.sh' '← for agents · ? for shortcuts'";
const AGY_EMPTY_SCREEN: &str = "line=$(printf '─%.0s' $(seq 1 80)); printf '%s\\n' \"$line\" '> Run old draft using run_command' '>' \"$line\" '? for shortcuts · auto · Gemini 4 Neon · medium'";

fn agy_screen_command(width: usize, history: Option<&str>, body: &[&str], footer: &str) -> String {
    let mut command = format!("line=$(printf '─%.0s' $(seq 1 {width})); printf '%s\\n' \"$line\"");
    if let Some(previous) = history {
        command.push_str(&format!(" '{}' \"$line\"", previous.replace('\'', "'\\''")));
    }
    for line in body {
        command.push_str(&format!(" '{}'", line.replace('\'', "'\\''")));
    }
    command.push_str(&format!(" \"$line\" '{}'", footer.replace('\'', "'\\''")));
    command
}

fn agy_auto_mode_screen() -> String {
    agy_screen_command(
        80,
        Some("> <hc>expert task complete</hc>"),
        &["> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)"],
        "? for shortcuts                                      auto · Gemini 4 Neon · medium",
    )
}

fn configure_manager_cli(c: &mut Client, manager: &Value, cli: &str) {
    let profile = call(
        c,
        "cliProfile.create",
        json!({"name":format!("manager-{cli}"),"cli":cli,"model":"test-model","flags":[]}),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([profile["id"]]);
    call(
        c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
}

#[test]
fn remote_role_reports_its_conclusion_and_sender_to_manager() -> Result<()> {
    remote_role_reports_its_conclusion_and_sender_to_manager_case("codex", CODEX_EMPTY_SCREEN)
}

#[test]
fn remote_role_reports_its_conclusion_and_sender_to_agy_manager() -> Result<()> {
    remote_role_reports_its_conclusion_and_sender_to_manager_case("agy", AGY_EMPTY_SCREEN)
}

#[test]
fn remote_role_reports_its_conclusion_to_agy_auto_mode_manager() -> Result<()> {
    let screen = agy_auto_mode_screen();
    remote_role_reports_its_conclusion_and_sender_to_manager_case("agy", &screen)
}

fn remote_role_reports_its_conclusion_and_sender_to_manager_case(
    cli: &str,
    screen_command: &str,
) -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&local)?;
    install(&remote)?;
    fs::write(remote.root().join("claude.json"), json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"state":"idle"},
        {"capture_input":"assignment"},{"state":"working"},
        {"run":["sh","-ec",r#"path=$(sed -n 's/.*Use \(.*\) as the result file.*/\1/p' "$HOME/assignment"); printf 'Check passed\n' > "$path"; trp report 'Done <check>' --file "$path""#]},
        {"state":"done"},{"wait_input":true}
    ]}).to_string())?;
    fs::write(local.root().join(format!("{cli}.json")), json!({"steps":[
        {"state":"idle"},{"run":["sh", "-ec", screen_command]},{"await_file":"dispatch"},
        {"run":["sh","-ec",r#"trp agent prompt reviewer Check > "$HOME/id""#]},
        {"capture_input":"received","through":"</troupe>"},{"state":"working"},{"wait_input":true}
    ]}).to_string())?;
    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &local, "", json!([]));
    configure_manager_cli(&mut c, &manager, cli);
    let (session, _) = start_claude_team(&mut c, &local, &remote, "role:reviewer", &manager)?;
    wait_until("role ready", || remote.root().join("task").is_file());
    fs::write(local.root().join("dispatch"), "")?;
    let pane = wait_for(
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["dispatch"]["state"] == "reported",
    )[0]
    .clone();
    let id = wait_for(
        || json!(fs::read_to_string(local.root().join("id")).unwrap_or_default()),
        |text| pane["dispatch"]["id"] == text.as_str().unwrap().trim(),
    );
    let id = id.as_str().unwrap();
    let root = local.root().join(c.project_runs("sample")).join(
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:"),
    );
    let file = root.join(format!(
        "panes/reviewer/result-{}.md",
        id.trim().strip_prefix("dispatch:").unwrap()
    ));
    assert_eq!(fs::read_to_string(&file)?, "Check passed\n");
    wait_until("forwarded result", || {
        local.root().join("received").is_file()
    });
    let forwarded = fs::read_to_string(local.root().join("received"))?;
    assert!(
        forwarded.contains(r#"<troupe from="reviewer">"#)
            && forwarded.contains("Done &lt;check&gt;")
            && forwarded.contains(file.to_str().unwrap()),
        "{forwarded}"
    );
    let entries = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":50}),
    );
    assert_eq!(
        entries["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["content"]["kind"] == "forwarded"
                && e["content"]["text"]
                    .as_str()
                    .unwrap()
                    .contains(r#"from="reviewer""#))
            .count(),
        1
    );
    Ok(())
}

#[test]
fn a_reported_turn_does_not_also_notify_completion_but_the_next_turn_does() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("claude.json"), json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"state":"idle"},
        {"capture_input":"assignment"},{"state":"working"},
        {"run":["sh","-ec",r#"path=$(sed -n 's/.*Use \(.*\) as the result file.*/\1/p' "$HOME/assignment"); printf 'Check passed\n' > "$path"; trp report Done --file "$path""#]},
        {"state":"done"},{"capture_input":"follow-up"},{"state":"working"},{"state":"done"},{"wait_input":true}
    ]}).to_string())?;
    fs::write(core.root().join("codex.json"), json!({"steps":[
        {"state":"idle"},{"run":["sh", "-ec", CODEX_EMPTY_SCREEN]},{"await_file":"dispatch"},
        {"run":["sh","-ec",r#"trp agent prompt reviewer Check > "$HOME/id""#]},
        {"capture_input":"received","through":"</troupe>"},{"state":"working"},{"await_file":"follow"},
        {"run":["sh","-ec",r#"trp agent prompt reviewer Recheck > "$HOME/id2"; printf '\n› '"#]},
        {"state":"idle"},{"capture_input":"notice","through":"</hc>"},{"wait_input":true}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, _) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    wait_until("role ready", || core.root().join("task").is_file());
    fs::write(core.root().join("dispatch"), "")?;
    wait_until("forwarded result", || {
        core.root().join("received").is_file()
    });
    role_activity(&mut c, "done");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let completions = |db: &rusqlite::Connection| -> i64 {
        db.query_row(
            "SELECT count(*) FROM manager_queue WHERE session=? AND message='reviewer Task complete'",
            [session["id"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        completions(&db),
        0,
        "Reported turn enqueued duplicate completion"
    );
    let notified: i64 = db.query_row(
        "SELECT count(*) FROM events WHERE json_extract(event,'$.kind')='notification'
         AND json_extract(event,'$.reason.kind')='turnCompleted' AND json_extract(event,'$.paneId') IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(notified, 1, "Client still needs turn completion");
    fs::write(core.root().join("follow"), "")?;
    wait_until("Manager received the unreported completion", || {
        fs::read_to_string(core.root().join("notice")).is_ok_and(|s| s.contains("</hc>"))
    });
    assert_eq!(
        fs::read_to_string(core.root().join("notice"))?.trim(),
        "<hc>reviewer Task complete</hc>"
    );
    Ok(())
}

const REPORT_ASSIGNMENT: &str = r#"path=$(sed -n 's/.*Use \(.*\) as the result file.*/\1/p' "$HOME/assignment"); printf 'Check passed\n' > "$path"; trp report Done --file "$path" > /dev/null 2>&1"#;

fn reported_turn_role(after_assignment: Value) -> Value {
    let mut steps = vec![
        json!({"state":"idle"}),
        json!({"capture_input":"task"}),
        json!({"state":"working"}),
        json!({"state":"idle"}),
        json!({"capture_input":"assignment"}),
        json!({"await_file":"go"}),
        json!({"state":"working"}),
    ];
    steps.extend(after_assignment.as_array().unwrap().iter().cloned());
    json!({"steps":steps})
}

struct ReportedTurn {
    session: String,
    pane: String,
    since: i64,
    db: rusqlite::Connection,
}

impl ReportedTurn {
    fn start(core: &HcSession, c: &mut Client, role_after_assignment: Value) -> Result<Self> {
        Self::start_role(core, c, reported_turn_role(role_after_assignment))
    }

    fn start_role(core: &HcSession, c: &mut Client, role: Value) -> Result<Self> {
        fs::write(core.root().join("claude.json"), role.to_string())?;
        fs::write(core.root().join("codex.json"), json!({"steps":[
            {"state":"idle"},{"run":["sh", "-ec", CODEX_EMPTY_SCREEN]},{"await_file":"dispatch"},
            {"run":["sh","-ec",r#"trp agent prompt reviewer Check > "$HOME/id""#]},
            {"state":"working"},{"await_file":"dispatch2"},
            {"run":["sh","-ec",r#"trp agent prompt reviewer Recheck > "$HOME/id2""#]},
            {"await_file":"hold"}
        ]}).to_string())?;
        let (session, _) = start_claude_fixture(c, core, core, "role:reviewer", json!([]))?;
        let session = session["id"].as_str().unwrap().to_owned();
        wait_until("role ready", || core.root().join("task").is_file());
        fs::write(core.root().join("dispatch"), "")?;
        wait_until("assignment delivered", || {
            core.root().join("assignment").is_file()
        });
        wait_within(
            ROLE_LAUNCH_TIMEOUT,
            || call(c, "session.get", json!({"id":session})),
            |s| s["managerState"]["activity"]["kind"] == "working",
        );
        let pane = call(c, "pane.list", json!({}))[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
        let since = db.query_row("SELECT coalesce(max(sequence),0) FROM events", [], |r| {
            r.get(0)
        })?;
        fs::write(core.root().join("go"), "")?;
        Ok(Self {
            session,
            pane,
            since,
            db,
        })
    }

    fn queued(&self, message: &str) -> i64 {
        self.db
            .query_row(
                "SELECT count(*) FROM manager_queue WHERE session=? AND sequence>? AND message=?",
                rusqlite::params![self.session, self.since, format!("reviewer {message}")],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn notices(&self, reason: &str) -> i64 {
        self.db
            .query_row(
                "SELECT count(*) FROM events WHERE sequence>? AND json_extract(event,'$.kind')='notification'
                 AND json_extract(event,'$.reason.kind')=? AND json_extract(event,'$.paneId')=?",
                rusqlite::params![self.since, reason, self.pane],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn wait_notices(&self, reason: &str, count: i64) {
        wait_until(&format!("{count} {reason} notices"), || {
            self.notices(reason) >= count
        });
    }

    fn wait_role_reports(&self, count: i64) {
        wait_until(&format!("{count} role reports"), || {
            self.db
                .query_row(
                    "SELECT count(*) FROM role_reports WHERE pane=?",
                    [&self.pane],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
                >= count
        });
    }

    fn dispatches_reported(&self) -> String {
        self.db
            .query_row(
                "SELECT group_concat(reported, ',') FROM (SELECT reported FROM manager_dispatches WHERE pane=? ORDER BY rowid)",
                [&self.pane],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn wait_reported(&self, c: &mut Client) {
        wait_within(
            HOOK_TIMEOUT,
            || call(c, "pane.get", json!({"id":self.pane})),
            |p| p["dispatch"]["state"] == "reported",
        );
    }
}

#[test]
fn a_report_after_the_turn_ended_does_not_silence_the_next_turn() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"state":"done"},{"await_file":"late"},
            {"run":["sh","-ec",REPORT_ASSIGNMENT]},
            {"await_file":"next"},{"state":"working"},{"state":"done"},{"wait_input":true}
        ]),
    )?;
    turn.wait_notices("turnCompleted", 1);
    fs::write(core.root().join("late"), "")?;
    turn.wait_reported(&mut c);
    fs::write(core.root().join("next"), "")?;
    turn.wait_notices("turnCompleted", 2);
    assert_eq!(
        turn.queued("Task complete"),
        2,
        "A late report must preserve next turn completion"
    );
    Ok(())
}

#[test]
fn a_permission_prompt_inside_a_reported_turn_keeps_its_completion_silent() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"run":["sh","-ec",REPORT_ASSIGNMENT]},
            {"await_file":"ask"},{"state":"blocked","kind":"permission","msg":"Confirm?"},
            {"await_file":"answer"},{"state":"working"},{"state":"done"},{"wait_input":true}
        ]),
    )?;
    turn.wait_reported(&mut c);
    fs::write(core.root().join("ask"), "")?;
    turn.wait_notices("blocked", 1);
    fs::write(core.root().join("answer"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(turn.queued("Confirm?"), 1);
    assert_eq!(
        turn.queued("Task complete"),
        0,
        "Reporting before confirmation still counts at turn end"
    );
    Ok(())
}

#[test]
fn an_interrupted_reported_turn_still_notifies_and_does_not_silence_the_next_turn() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"run":["sh","-ec",REPORT_ASSIGNMENT]},
            {"await_file":"interrupt"},{"state":"idle"},
            {"await_file":"next"},{"state":"working"},{"state":"done"},{"wait_input":true}
        ]),
    )?;
    turn.wait_reported(&mut c);
    fs::write(core.root().join("interrupt"), "")?;
    turn.wait_notices("interrupted", 1);
    assert_eq!(
        turn.queued("Turn interrupted"),
        1,
        "Interrupt a reported turn and still notify"
    );
    fs::write(core.root().join("next"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(
        turn.queued("Task complete"),
        1,
        "Notify for the unreported turn after interruption"
    );
    Ok(())
}

#[test]
fn a_report_while_the_screen_is_stalled_still_silences_the_turn_completion() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_STALLED_SECS", "2")]);
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"await_file":"report-now"},
            {"run":["sh","-ec",REPORT_ASSIGNMENT]},
            {"await_file":"finish"},{"state":"done"},{"wait_input":true}
        ]),
    )?;
    let get = |c: &mut Client| call(c, "pane.get", json!({"id":turn.pane}))["state"].clone();
    wait_for(|| get(&mut c), |s| s["activity"]["kind"] == "working");
    wait_for(|| get(&mut c), |s| s["reason"] == "stalled");
    fs::write(core.root().join("report-now"), "")?;
    turn.wait_reported(&mut c);
    let state = get(&mut c);
    assert_eq!(state["kind"], "unknown", "{state}");
    assert_eq!(state["lastKnown"]["kind"], "working", "{state}");
    fs::write(core.root().join("finish"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(
        turn.queued("Task complete"),
        0,
        "Suppress duplicate completion when screen stalls during report"
    );
    Ok(())
}

#[test]
fn resuming_a_role_in_the_middle_of_a_reported_turn_lets_the_new_cli_first_turn_notify()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"run":["sh","-ec",REPORT_ASSIGNMENT]},{"await_file":"hold"}
        ]),
    )?;
    turn.wait_reported(&mut c);
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[{"state":"working"},{"await_file":"resumed"},{"state":"done"},{"await_file":"hold"}]}).to_string(),
    )?;
    let old = call(&mut c, "pane.get", json!({"id":turn.pane}))["terminal"].clone();
    call(&mut c, "pane.resume", json!({"id":turn.pane}));
    wait_within(
        std::time::Duration::from_secs(30),
        || call(&mut c, "pane.get", json!({"id":turn.pane})),
        |p| {
            p["terminal"].is_object()
                && p["terminal"] != old
                && p["state"]["activity"]["kind"] == "working"
        },
    );
    fs::write(core.root().join("resumed"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(
        turn.queued("Task complete"),
        1,
        "Notify after first new CLI turn on resume"
    );
    Ok(())
}

#[test]
fn a_report_while_waiting_at_a_permission_prompt_keeps_the_turn_completion_silent() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"state":"blocked","kind":"permission","msg":"Confirm?"},{"await_file":"report-now"},
            {"run":["sh","-ec",REPORT_ASSIGNMENT]},
            {"await_file":"answer"},{"state":"working"},{"state":"done"},{"await_file":"hold"}
        ]),
    )?;
    turn.wait_notices("blocked", 1);
    fs::write(core.root().join("report-now"), "")?;
    turn.wait_reported(&mut c);
    fs::write(core.root().join("answer"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(
        turn.queued("Task complete"),
        0,
        "Reporting at confirmation suppresses turn completion"
    );
    Ok(())
}

#[test]
fn a_dispatch_sent_before_the_report_lets_the_turn_completion_through() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"await_file":"redispatched"},
            {"run":["sh","-ec",REPORT_ASSIGNMENT]},
            {"await_file":"finish"},{"state":"done"},{"await_file":"hold"}
        ]),
    )?;
    fs::write(core.root().join("dispatch2"), "")?;
    wait_until("second dispatch sent", || {
        fs::read_to_string(core.root().join("id2")).is_ok_and(|id| !id.trim().is_empty())
    });
    fs::write(core.root().join("redispatched"), "")?;
    wait_until("first assignment reported", || {
        turn.db
            .query_row(
                "SELECT count(*) FROM role_reports WHERE pane=?",
                [&turn.pane],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
            == 1
    });
    fs::write(core.root().join("finish"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(
        turn.queued("Task complete"),
        1,
        "Notify when outstanding dispatches remain after report"
    );
    Ok(())
}

#[test]
fn a_dispatch_left_unreported_in_an_earlier_turn_does_not_bring_back_the_duplicate_completion()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let report_second = REPORT_ASSIGNMENT.replace("$HOME/assignment", "$HOME/assignment2");
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"state":"done"},{"capture_input":"assignment2"},{"state":"working"},
            {"run":["sh","-ec",report_second]},
            {"await_file":"finish"},{"state":"done"},{"await_file":"hold"}
        ]),
    )?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(
        turn.queued("Task complete"),
        1,
        "Notify when first assignment ends without report"
    );
    fs::write(core.root().join("dispatch2"), "")?;
    wait_until("second assignment reported", || {
        turn.db
            .query_row(
                "SELECT count(*) FROM role_reports WHERE pane=?",
                [&turn.pane],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
            == 1
    });
    fs::write(core.root().join("finish"), "")?;
    turn.wait_notices("turnCompleted", 2);
    assert_eq!(
        turn.queued("Task complete"),
        1,
        "Ignore earlier unfinished assignment when next turn reports the second"
    );
    Ok(())
}

#[test]
fn a_valid_initial_file_binds_the_only_outstanding_dispatch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let report_task = REPORT_ASSIGNMENT.replace("$HOME/assignment", "$HOME/task");
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"run":["sh","-ec",report_task]},
            {"await_file":"finish"},{"state":"done"},{"await_file":"hold"}
        ]),
    )?;
    wait_until("first task conclusion reported", || {
        turn.db
            .query_row(
                "SELECT count(*) FROM role_reports WHERE pane=?",
                [&turn.pane],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
            == 1
    });
    fs::write(core.root().join("finish"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(
        turn.queued("Task complete"),
        0,
        "Match sole pending dispatch by original result path without duplicate notification"
    );
    Ok(())
}

#[test]
fn a_dispatch_left_unreported_in_the_same_turn_lets_the_turn_completion_through() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let report_second = REPORT_ASSIGNMENT.replace("$HOME/assignment", "$HOME/assignment2");
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"capture_input":"assignment2"},
            {"run":["sh","-ec",report_second]},
            {"await_file":"finish"},{"state":"done"},{"await_file":"hold"}
        ]),
    )?;
    fs::write(core.root().join("dispatch2"), "")?;
    turn.wait_role_reports(1);
    fs::write(core.root().join("finish"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(turn.dispatches_reported(), "0,1");
    assert_eq!(
        turn.queued("Task complete"),
        1,
        "Notify when only the later assignment was reported in this turn"
    );
    Ok(())
}

#[test]
fn a_repeated_idle_status_after_a_dispatch_arrives_does_not_end_its_turn() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let report_second = REPORT_ASSIGNMENT.replace("$HOME/assignment", "$HOME/assignment2");
    let turn = ReportedTurn::start_role(
        &core,
        &mut c,
        json!({"steps":[
            {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"state":"idle"},
            {"capture_input":"assignment"},{"await_file":"go"},
            {"state":"idle"},{"run":["sh","-ec","sleep 2"]},{"state":"working"},
            {"capture_input":"assignment2"},
            {"run":["sh","-ec",report_second]},
            {"await_file":"finish"},{"state":"done"},{"await_file":"hold"}
        ]}),
    )?;
    fs::write(core.root().join("dispatch2"), "")?;
    turn.wait_role_reports(1);
    fs::write(core.root().join("finish"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(turn.dispatches_reported(), "0,1");
    assert_eq!(
        turn.queued("Task complete"),
        1,
        "Repeated idle after delivery must preserve notification for earlier unreported work"
    );
    Ok(())
}

#[test]
fn a_text_report_keeps_multiple_open_dispatches_ambiguous_across_turns() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"state":"done"},{"capture_input":"assignment2"},{"state":"working"},
            {"run":["sh","-ec","trp report second-done > /dev/null 2>&1"]},
            {"await_file":"finish"},{"state":"done"},{"await_file":"hold"}
        ]),
    )?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(
        turn.queued("Task complete"),
        1,
        "Notify when first assignment ends without report"
    );
    fs::write(core.root().join("dispatch2"), "")?;
    turn.wait_role_reports(1);
    fs::write(core.root().join("finish"), "")?;
    turn.wait_notices("turnCompleted", 2);
    assert_eq!(
        turn.dispatches_reported(),
        "0,0",
        "Text-only reports must retain both pending candidates for this Pane"
    );
    let history = call(
        &mut c,
        "board.read",
        json!({"sessionId":turn.session,"mode":"events"}),
    );
    let report = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "reported")
        .unwrap();
    let candidates: Vec<_> = ["id", "id2"]
        .iter()
        .map(|id| {
            fs::read_to_string(core.root().join(id))
                .unwrap()
                .trim()
                .to_owned()
        })
        .collect();
    assert_eq!(
        report["binding"],
        json!({"kind":"ambiguous","candidates":candidates})
    );
    assert!(report["itemId"].is_null() && report["dispatchId"].is_null());
    assert_eq!(turn.queued("Task complete"), 2);
    Ok(())
}

#[test]
fn a_turn_ending_idle_leaves_its_unreported_dispatches_out_of_the_next_turn() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"capture_input":"assignment2"},{"state":"idle"},
            {"await_file":"next"},{"state":"working"},
            {"run":["sh","-ec",REPORT_ASSIGNMENT]},
            {"await_file":"finish"},{"state":"done"},{"await_file":"hold"}
        ]),
    )?;
    fs::write(core.root().join("dispatch2"), "")?;
    turn.wait_notices("interrupted", 1);
    fs::write(core.root().join("next"), "")?;
    turn.wait_role_reports(1);
    fs::write(core.root().join("finish"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(turn.dispatches_reported(), "1,0");
    assert_eq!(
        turn.queued("Task complete"),
        0,
        "Suppress duplicate completion when next turn reports first item after second arrived on idle"
    );
    Ok(())
}

#[test]
fn resuming_a_role_leaves_dispatches_sent_to_the_old_cli_out_of_the_new_turn() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([{"capture_input":"assignment2"},{"await_file":"hold"}]),
    )?;
    fs::write(core.root().join("dispatch2"), "")?;
    wait_until("second assignment delivered", || {
        core.root().join("assignment2").is_file()
    });
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"working"},{"await_file":"resumed"},
            {"run":["sh","-ec",REPORT_ASSIGNMENT]},
            {"await_file":"finish"},{"state":"done"},{"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    let old = call(&mut c, "pane.get", json!({"id":turn.pane}))["terminal"].clone();
    call(&mut c, "pane.resume", json!({"id":turn.pane}));
    wait_within(
        std::time::Duration::from_secs(30),
        || call(&mut c, "pane.get", json!({"id":turn.pane})),
        |p| p["terminal"].is_object() && p["terminal"] != old,
    );
    fs::write(core.root().join("resumed"), "")?;
    turn.wait_role_reports(1);
    fs::write(core.root().join("finish"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(turn.dispatches_reported(), "1,0");
    assert_eq!(
        turn.queued("Task complete"),
        0,
        "Suppress duplicate completion when relaunched CLI reports first item after second reached old CLI"
    );
    Ok(())
}

#[test]
fn a_new_dispatch_after_the_report_lets_the_turn_completion_through() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let turn = ReportedTurn::start(
        &core,
        &mut c,
        json!([
            {"run":["sh","-ec",REPORT_ASSIGNMENT]},
            {"await_file":"redispatched"},{"state":"done"},{"await_file":"hold"}
        ]),
    )?;
    turn.wait_reported(&mut c);
    fs::write(core.root().join("dispatch2"), "")?;
    wait_until("second dispatch sent", || {
        fs::read_to_string(core.root().join("id2")).is_ok_and(|id| !id.trim().is_empty())
    });
    fs::write(core.root().join("redispatched"), "")?;
    turn.wait_notices("turnCompleted", 1);
    assert_eq!(
        turn.queued("Task complete"),
        1,
        "Notify for new dispatch in same turn after report"
    );
    Ok(())
}

#[test]
fn report_file_relative_to_the_role_working_directory_is_accepted() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("claude.json"), json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"state":"idle"},
        {"capture_input":"assignment"},{"state":"working"},
        {"run":["sh","-ec",r#"path=$(sed -n 's/.*Use \(.*\) as the result file.*/\1/p' "$HOME/assignment"); cd "$(dirname "$path")"; printf 'Check passed\n' > "$(basename "$path")"; trp report Done --file "../$(basename "$(dirname "$path")")/$(basename "$path")" 2> "$HOME/report-error" || true"#]},
        {"state":"done"},{"wait_input":true}
    ]}).to_string())?;
    fs::write(core.root().join("codex.json"), json!({"steps":[
        {"state":"idle"},{"run":["sh", "-ec", CODEX_EMPTY_SCREEN]},{"await_file":"dispatch"},
        {"run":["sh","-ec",r#"trp agent prompt reviewer Check > "$HOME/id""#]},
        {"capture_input":"received","through":"</troupe>"},{"state":"working"},{"wait_input":true}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, _) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    wait_until("role ready", || core.root().join("task").is_file());
    fs::write(core.root().join("dispatch"), "")?;
    let pane = wait_for(
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["dispatch"]["state"] == "reported" || v[0]["state"]["activity"]["kind"] == "done",
    )[0]
    .clone();
    assert_eq!(
        pane["dispatch"]["state"],
        "reported",
        "{}",
        fs::read_to_string(core.root().join("report-error")).unwrap_or_default()
    );
    let id = fs::read_to_string(core.root().join("id"))?;
    let file = core
        .root()
        .join(c.project_runs("sample"))
        .join(
            session["id"]
                .as_str()
                .unwrap()
                .trim_start_matches("session:"),
        )
        .join(format!(
            "panes/reviewer/result-{}.md",
            id.trim().strip_prefix("dispatch:").unwrap()
        ));
    wait_until("forwarded result", || {
        core.root().join("received").is_file()
    });
    let forwarded = fs::read_to_string(core.root().join("received"))?;
    assert!(
        forwarded.contains(&format!(
            r#"<troupe from="reviewer">Done {}</troupe>"#,
            file.display()
        )),
        "{forwarded}"
    );
    Ok(())
}

#[test]
fn manager_wait_receives_role_completion_while_other_doc_commands_run() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("codex.json"),json!({"steps":[
        {"state":"working"},{"run":["sh","-ec",r#"{ trp wait > "$HOME/changes.part"; mv "$HOME/changes.part" "$HOME/changes"; } & waiter=$!; trp version > "$HOME/version"; wait "$waiter""#]},
        {"wait_input":true}
    ]}).to_string())?;
    fs::write(core.root().join("claude.json"),json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"await_file":"done"},{"state":"done"},{"wait_input":true}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, _) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    wait_until("concurrent version reply", || {
        fs::read_to_string(core.root().join("version")).is_ok_and(|s| s.contains("contractVersion"))
    });
    wait_until("first task", || core.root().join("task").exists());
    fs::write(core.root().join("done"), "")?;
    wait_until("wait returned", || {
        fs::read_to_string(core.root().join("changes")).is_ok_and(|s| !s.trim().is_empty())
    });
    let changes: Value = serde_json::from_slice(&fs::read(core.root().join("changes"))?)?;
    assert_eq!(changes[0]["event"]["sessionId"], session["id"]);
    assert_eq!(changes[0]["event"]["reason"]["kind"], "turnCompleted");
    Ok(())
}

#[test]
fn confirmation_holds_changes_across_restart_then_idle_delivers_one_batch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("codex.json"),json!({"steps":[
        {"state":"blocked","kind":"permission","msg":"Confirm?"},{"await_file":"release"},
        {"state":"idle"},{"capture_input":"notice","through":"</hc>"},{"capture_input":"duplicate","through":"</hc>"},{"wait_input":true}
    ]}).to_string())?;
    fs::write(core.root().join("claude.json"),json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"state":"blocked","kind":"question","msg":"Answer required"},
        {"await_file":"done"},{"state":"working"},{"state":"done"},{"wait_input":true}
    ]}).to_string())?;
    let (server, mut c) = control(&core);
    start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    wait_until("role question", || {
        call(&mut c, "pane.list", json!({}))[0]["state"]["activity"]["kind"] == "blocked"
    });
    fs::write(core.root().join("done"), "")?;
    wait_until("role done", || {
        call(&mut c, "pane.list", json!({}))[0]["state"]["activity"]["kind"] == "done"
    });
    assert!(!core.root().join("notice").exists());
    drop(c);
    drop(server);
    let (server, c) = control(&core);
    let released = std::time::Instant::now();
    fs::write(core.root().join("release"), "")?;
    wait_until("notification", || core.root().join("notice").exists());
    assert!(released.elapsed() >= std::time::Duration::from_millis(2950));
    let batch = fs::read_to_string(core.root().join("notice"))?;
    assert!(
        batch.contains("Answer required")
            && batch.contains("Task complete")
            && batch.matches("<hc>").count() == 1,
        "{batch}"
    );
    drop(c);
    drop(server);
    let (_server, _c) = control(&core);
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(6));
    assert!(
        !core.root().join("duplicate").exists(),
        "Duplicate notification after control plane restart"
    );
    Ok(())
}

#[test]
fn cancelled_wait_leaves_completion_for_the_manager_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("codex.json"),json!({"steps":[
        {"state":"working"},{"run":["sh","-ec",r#"trp wait > "$HOME/unclaimed" & waiter=$!; until [ -e "$HOME/cancel" ]; do sleep .05; done; kill "$waiter"; wait "$waiter" || true; touch "$HOME/cancelled"; printf '\n› '"#]},
        {"state":"idle"},{"capture_input":"pushed","through":"</hc>"},{"wait_input":true}
    ]}).to_string())?;
    fs::write(core.root().join("claude.json"),json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"await_file":"done"},{"state":"done"},{"wait_input":true}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, _) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("wait registered", || {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM manager_waits WHERE session=?)",
            [session["id"].as_str().unwrap()],
            |row| row.get::<_, bool>(0),
        )
        .unwrap()
    });
    fs::write(core.root().join("cancel"), "")?;
    wait_until("waiter exited", || core.root().join("cancelled").exists());
    wait_until("role ready", || core.root().join("task").exists());
    fs::write(core.root().join("done"), "")?;
    wait_until("unclaimed change pushed", || {
        core.root().join("pushed").exists()
    });
    assert!(fs::read_to_string(core.root().join("pushed"))?.contains("Task complete"));
    Ok(())
}

#[test]
fn deleting_session_discards_its_pending_notifications_and_delivery_records() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let data = core.root().join("data");
    fs::create_dir_all(&data)?;
    let log = data.join("control.log");
    let _server = start_command(
        &data,
        core.command(TRP)
            .arg("control")
            .env("TROUPE_DATA_DIR", &data)
            .env("TROUPE_CONFIG_DIR", data.join("config"))
            .stderr(fs::File::create(&log)?),
    );
    let mut c = Client::connect(&data);
    c.handshake("test", None);
    let manager = setup(&mut c, &core, "", json!([]));
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    let mut archived = |name| {
        let draft = c.call(
            "session.create",
            json!({"managerId":manager["id"],"name":name}),
            MANAGER_LAUNCH_TIMEOUT,
        );
        call(&mut c, "session.archive", json!({"id":draft["id"]}));
        draft
    };
    let removed = archived("remove");
    let kept = archived("keep");
    for session in [&removed, &kept] {
        let id = session["id"].as_str().unwrap();
        db.execute(
            "INSERT INTO manager_queue(session,event,message,report) VALUES(?,'{}','pending',0)",
            [id],
        )?;
        db.execute("INSERT INTO manager_waits(short,slot,session,request,expires) VALUES(?,0,?,'{}',unixepoch()+60)",
            [session["managerShortId"].as_str().unwrap(), id])?;
        db.execute(
            "INSERT INTO role_reports(session,pane,request) VALUES(?,?,'report')",
            [id, &format!("pane-{id}")],
        )?;
        db.execute("INSERT INTO manager_echo VALUES(?,'term','notice')", [id])?;
        db.execute("INSERT INTO manager_keys VALUES(?,unixepoch())", [id])?;
        db.execute(
            "INSERT INTO pane_answers(session,pane,request,status,prompt,answered_ms) VALUES(?,?,'answer','sent',0,0)",
            [id, &format!("pane-{id}")],
        )?;
    }
    call(&mut c, "session.delete", json!({"id":removed["id"]}));
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(1));
    let errors = fs::read_to_string(log)?;
    assert!(
        !errors.contains(&format!(
            "Manager notification {}",
            removed["id"].as_str().unwrap()
        )),
        "{errors}"
    );
    for table in [
        "manager_queue",
        "manager_waits",
        "role_reports",
        "manager_echo",
        "manager_keys",
        "pane_answers",
    ] {
        let sessions: Vec<String> = db
            .prepare(&format!("SELECT session FROM {table}"))?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(sessions, [kept["id"].as_str().unwrap()], "{table}");
    }
    Ok(())
}

fn completing_role(core: &HcSession) -> Result<()> {
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"await_file":"finish"},
            {"state":"done"},{"run":["sh","-c","touch \"$HOME/finished\""]},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    Ok(())
}

fn receiving_manager(core: &HcSession) -> Result<()> {
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"notice","through":"</hc>"},
            {"capture_input":"duplicate","through":"</hc>"},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    Ok(())
}

fn role_activity(c: &mut Client, activity: &str) {
    wait_until(activity, || {
        call(c, "pane.list", json!({}))[0]["state"]["activity"]["kind"] == activity
    });
}

fn received_completion(core: &HcSession) -> Result<()> {
    let notice = core.root().join("notice");
    wait_until("Manager received role completion", || {
        fs::read_to_string(&notice).is_ok_and(|s| s.contains("</hc>"))
    });
    assert_eq!(
        fs::read_to_string(notice)?.trim(),
        "<hc>reviewer Task complete</hc>"
    );
    Ok(())
}

fn received_completion_once(core: &HcSession) -> Result<()> {
    received_completion(core)?;
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(5));
    assert!(
        !core.root().join("duplicate").exists(),
        "Duplicate Role completion"
    );
    Ok(())
}

fn enqueue_notice(db: &rusqlite::Connection, session: &Value, text: &str) -> Result<()> {
    db.execute(
        "INSERT INTO manager_queue(session,event,message,report) VALUES(?,'{}',?,0)",
        [session["id"].as_str().unwrap(), text],
    )?;
    Ok(())
}

fn notice_in_flight(core: &HcSession, c: &mut Client) -> Result<(Value, rusqlite::Connection)> {
    role_repo(core, &[])?;
    super::fallback::script(
        core,
        "claude",
        json!([
            {"state":"idle"}, {"hook":"SessionStart"}, {"capture_input":"notice","through":"</hc>"},
            {"state":"working"}, {"await_file":"allow-idle"}, {"state":"idle"},
            {"capture_input":"next","through":"</hc>"}, {"await_file":"hold"}
        ]),
        0,
    )?;
    let manager = setup(c, core, "", json!([]));
    configure_manager_cli(c, &manager, "claude");
    let session = call(
        c,
        "session.create",
        json!({"managerId":manager["id"],"name":"notice"}),
    );
    assert!(session["managerTerminal"].is_object(), "{session}");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    enqueue_notice(&db, &session, "Role task complete")?;
    assert_eq!(
        super::fallback::capture(core, "notice").trim(),
        "<hc>Role task complete</hc>"
    );
    wait_until("hc is holding the notice receipt", || {
        core.root().join("proxy.sock.trace").is_file()
    });
    Ok((session, db))
}

#[test]
fn manager_receives_each_notice_once_with_conflicting_machine_sessions() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-notice-receipt");
    let (session, db) = notice_in_flight(&core, &mut c)?;
    wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |current| current["managerState"]["activity"]["kind"] == "working",
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let id = session["id"].as_str().unwrap();
    wait_for(
        || {
            json!(
                db.query_row(
                    "SELECT count(*) FROM manager_queue WHERE session=?",
                    [id],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap()
            )
        },
        |count| count == 0,
    );
    enqueue_notice(&db, &session, "Next notification")?;
    fs::write(core.root().join("allow-idle"), "")?;
    assert_eq!(
        super::fallback::capture(&core, "next").trim(),
        "<hc>Next notification</hc>"
    );
    Ok(())
}

#[test]
fn a_notice_receipt_while_the_old_manager_is_writing_its_handoff_keeps_the_notice() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-notice-receipt");
    let (session, db) = notice_in_flight(&core, &mut c)?;
    let manager = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
    let next = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"next","cli":"codex","model":"test-model","flags":[]}),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"]
        .as_array_mut()
        .unwrap()
        .push(next["id"].clone());
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    let current = c.call(
        "session.nextLevel",
        json!({"id":session["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(current["managerState"]["kind"], "switching", "{current}");
    assert_eq!(
        current["managerTerminal"], session["managerTerminal"],
        "Keep the old Manager terminal active while it writes the handoff. Saving Switching must not stop the conversation."
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let lock = fs::File::open(
        core.root()
            .join("data/notice-locks")
            .join(session["managerShortId"].as_str().unwrap()),
    )?;
    wait_until("notice receipt processed", || lock.try_lock().is_ok());
    let count: i64 = db.query_row(
        "SELECT count(*) FROM manager_queue WHERE session=?",
        [session["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(
        count, 1,
        "Old terminal receipt removed a pending notification during Handoff"
    );
    Ok(())
}

#[test]
fn replacing_manager_before_the_notice_receipt_preserves_it_for_the_new_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-notice-receipt");
    let (session, _db) = notice_in_flight(&core, &mut c)?;
    let old = session["managerTerminal"]["hcTerminalId"].as_str().unwrap();
    let killed = core.hc().args(["kill", old]).output()?;
    assert!(
        killed.status.success(),
        "{}",
        String::from_utf8_lossy(&killed.stderr)
    );
    wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |current| current["managerState"]["activity"]["kind"] == "blocked",
    );
    super::fallback::script(
        &core,
        "claude",
        json!([
            {"state":"idle"}, {"capture_input":"replacement-notice","through":"</hc>"}, {"await_file":"hold"}
        ]),
        0,
    )?;
    let new = call(&mut c, "session.relaunch", json!({"id":session["id"]}));
    assert_ne!(session["managerTerminal"], new["managerTerminal"]);
    fs::write(core.root().join("proxy.sock.release"), "")?;
    assert_eq!(
        super::fallback::capture(&core, "replacement-notice").trim(),
        "<hc>Role task complete</hc>"
    );
    Ok(())
}

fn manager_screen_case(cli: &str, screen_command: &str, should_push: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    completing_role(&core)?;
    fs::write(
        core.root().join(format!("{cli}.json")),
        json!({"steps":[
            {"run":["sh", "-ec", screen_command]},
            {"state":"idle"},
            {"capture_input":"notice","through":"</hc>"},
            {"wait_input":true}
        ]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    configure_manager_cli(&mut c, &manager, cli);
    let (_session, _) = start_claude_team(&mut c, &core, &core, "role:reviewer", &manager)?;
    role_activity(&mut c, "working");
    fs::write(core.root().join("finish"), "")?;
    role_activity(&mut c, "done");
    if should_push {
        wait_until("Manager received completion", || {
            core.root().join("notice").exists()
        });
        assert_eq!(
            fs::read_to_string(core.root().join("notice"))?.trim(),
            "<hc>reviewer Task complete</hc>"
        );
    } else {
        troupe_testkit::blocking_sleep(std::time::Duration::from_secs(4));
        assert!(!core.root().join("notice").exists());
    }
    Ok(())
}

#[test]
fn codex_placeholder_input_allows_completion_notification() -> Result<()> {
    manager_screen_case("codex", CODEX_EMPTY_SCREEN, true)
}

#[test]
fn codex_fast_placeholder_after_history_allows_completion_notification() -> Result<()> {
    manager_screen_case(
        "codex",
        "printf '%s\\n' '› Previous message' '' '» Ask Codex to do anything' '  Context 10% used · Fast'",
        true,
    )
}

#[test]
fn codex_fast_draft_holds_completion_notification() -> Result<()> {
    manager_screen_case(
        "codex",
        "printf '%s\\n' '› Ask Codex to do anything' '' '» Unsent draft' '  Context 10% used · Fast'",
        false,
    )
}

#[test]
fn agy_bare_prompt_after_old_input_allows_completion_notification() -> Result<()> {
    manager_screen_case("agy", AGY_EMPTY_SCREEN, true)
}

#[test]
fn agy_1522_mode_placeholders_allow_completion_notification() -> Result<()> {
    let screens = [
        agy_auto_mode_screen(),
        agy_screen_command(
            80,
            None,
            &["> Plan mode: research & plan only (shift+tab to cycle)"],
            "? for shortcuts                                      plan · Gemini 4 Neon · medium",
        ),
        agy_screen_command(
            80,
            None,
            &["> Accept-edits mode: file edits auto-approved (shift+tab to cycle)"],
            "? for shortcuts                              accept-edits · Gemini 4 Neon · medium",
        ),
        agy_screen_command(
            60,
            None,
            &["> Auto mode: edits & safe commands auto-approved (shift+..."],
            "? for shortcuts                  auto · Gemini 4 Neon · high",
        ),
    ];
    for screen in &screens {
        manager_screen_case("agy", screen, true)?;
    }
    Ok(())
}

#[test]
fn agy_1522_mode_prefix_drafts_hold_completion_notification() -> Result<()> {
    for draft in [
        "> Auto mode has a bug, please investigate",
        "> Continue fixing",
    ] {
        let screen = agy_screen_command(
            80,
            None,
            &[draft],
            "? for shortcuts · auto · Gemini 4 Neon · medium",
        );
        manager_screen_case("agy", &screen, false)?;
    }
    Ok(())
}

#[test]
fn codex_and_agy_multiline_quoted_prompt_drafts_hold_completion_notification() -> Result<()> {
    for screen in [
        "printf '%s\\n' '› Please fix this issue:' '  > Auto mode: edits & safe commands auto-approved (shift+tab to cycle)' '' 'GPT-6.2-Astra low · ~/.local/share/troupe/runs/sample' '← for agents · ? for shortcuts'",
        "printf '%s\\n' '› Please fix this issue:' '  >' '' 'GPT-6.2-Astra low · ~/.local/share/troupe/runs/sample' '← for agents · ? for shortcuts'",
    ] {
        manager_screen_case("codex", screen, false)?;
    }
    for quoted in [
        "  > Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
        "  >",
        "  › Ask Codex to do anything",
        "  ❯",
    ] {
        let screen = agy_screen_command(
            80,
            None,
            &["> Please fix this issue:", quoted],
            "? for shortcuts · auto · Gemini 4 Neon · medium",
        );
        manager_screen_case("agy", &screen, false)?;
    }
    Ok(())
}

#[test]
fn codex_and_agy_real_drafts_hold_completion_notification() -> Result<()> {
    manager_screen_case(
        "codex",
        "printf '%s\\n' '› Unsent draft' '' 'GPT-6.2-Astra low · ~/.local/share/troupe/runs/sample · Run hb.sh' '← for agents · ? for shortcuts'",
        false,
    )?;
    manager_screen_case(
        "agy",
        "line=$(printf '─%.0s' $(seq 1 80)); printf '%s\\n' \"$line\" '> Unsent draft' \"$line\" '? for shortcuts · auto · Gemini 4 Neon · medium'",
        false,
    )
}

#[test]
fn completion_while_control_is_down_reaches_manager_once_after_restart() -> Result<()> {
    completion_across_restart(true)
}

#[test]
fn whole_turn_while_control_is_down_reaches_manager_once_after_restart() -> Result<()> {
    completion_across_restart(false)
}

fn completion_across_restart(already_working: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("claude.json"), json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},{"await_file":"begin"},{"state":"working"},
        {"await_file":"finish"},{"state":"done"},{"run":["sh","-c","touch \"$HOME/finished\""]},{"wait_input":true}
    ]}).to_string())?;
    receiving_manager(&core)?;
    let (server, mut c) = control(&core);
    start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    wait_until("first task", || core.root().join("task").exists());
    role_activity(&mut c, "idle");
    if already_working {
        fs::write(core.root().join("begin"), "")?;
        role_activity(&mut c, "working");
    }
    drop(c);
    drop(server);
    fs::write(core.root().join("begin"), "")?;
    fs::write(core.root().join("finish"), "")?;
    wait_until("role completed while control was down", || {
        core.root().join("finished").exists()
    });
    assert!(!core.root().join("notice").exists());
    let (_server, _c) = control(&core);
    received_completion_once(&core)
}

#[test]
fn completion_after_manager_exits_reaches_relaunched_manager_once() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    completing_role(&core)?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"idle"},{"await_file":"quit"}
        ]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let (session, _) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    role_activity(&mut c, "working");
    receiving_manager(&core)?;
    fs::write(core.root().join("quit"), "")?;
    let args = json!({"id":session["id"]});
    wait_until("Manager exited", || {
        call(&mut c, "session.get", args.clone())["managerState"]["activity"]["message"]
            == "User exited CLI"
    });
    fs::write(core.root().join("finish"), "")?;
    role_activity(&mut c, "done");
    c.call("session.relaunch", args, MANAGER_LAUNCH_TIMEOUT);
    received_completion_once(&core)
}

#[test]
fn recent_keypress_holds_completion_for_sixty_seconds() -> Result<()> {
    use std::time::{Duration, Instant};
    let core = HcSession::start()?;
    install(&core)?;
    completing_role(&core)?;
    receiving_manager(&core)?;
    let (_server, mut c) = control(&core);
    let (session, _) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    role_activity(&mut c, "working");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let id = session["id"].as_str().unwrap();
    let keypress = Instant::now();
    call(
        &mut c,
        "client.keypress",
        json!({"target":{"kind":"manager","sessionId":session["id"]},"at":"2026-11-29T00:00:00Z"}),
    );
    fs::write(core.root().join("finish"), "")?;
    role_activity(&mut c, "done");
    let backdate = Duration::from_secs(50).saturating_sub(keypress.elapsed());
    assert_eq!(
        db.execute(
            "UPDATE manager_keys SET touched_ms=touched_ms-? WHERE session=?",
            rusqlite::params![backdate.as_millis() as i64, id],
        )?,
        1
    );
    let pending: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM manager_queue WHERE session=? AND message='reviewer Task complete')",
        [id],
        |r| r.get(0),
    )?;
    assert!(pending && keypress.elapsed() + backdate < Duration::from_secs(60));
    while !core.root().join("notice").exists()
        && keypress.elapsed() + backdate < Duration::from_secs(60)
    {
        troupe_testkit::blocking_sleep(Duration::from_millis(50));
    }
    assert!(
        keypress.elapsed() + backdate >= Duration::from_secs(60),
        "Notification before 60-second threshold"
    );
    received_completion(&core)
}

#[test]
fn claude_confirmation_on_screen_holds_completion_until_cleared() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&local)?;
    install(&remote)?;
    role_repo(&local, &[])?;
    completing_role(&remote)?;
    fs::write(local.root().join("claude.json"),json!({"steps":[
        {"state":"working"},
        {"run":["sh","-c",r#"printf 'Esc to cancel · Enter to confirm\n'; (until test -f "$HOME/clear"; do sleep .05; done; printf '\033[2J\033[3J\033[H') &"#]},
        {"await_file":"clear"},
        {"state":"idle"},
        {"capture_input":"notice","through":"</hc>"},{"wait_input":true}
    ]}).to_string())?;
    let (_server, mut c) = control(&local);
    let m = setup(&mut c, &local, "", json!([]));
    configure_manager_cli(&mut c, &m, "claude");
    let (session, _) = start_claude_team(&mut c, &local, &remote, "role:reviewer", &m)?;
    role_activity(&mut c, "working");
    wait_until("Claude Manager working", || {
        call(&mut c, "session.get", json!({"id":session["id"]}))["managerState"]["activity"]["kind"]
            == "working"
    });
    fs::write(remote.root().join("finish"), "")?;
    role_activity(&mut c, "done");
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(5));
    assert!(
        !local.root().join("notice").exists(),
        "Notification delivered during confirmation"
    );
    fs::write(local.root().join("clear"), "")?;
    received_completion(&local)
}

#[test]
fn archiving_worktree_and_archived_session_each_hold_completion() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    completing_role(&core)?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"working"},{"await_file":"ready"},{"state":"idle"},
            {"capture_input":"notice","through":"</hc>"},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let (session, wt) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    role_activity(&mut c, "working");
    fs::write(core.root().join("finish"), "")?;
    role_activity(&mut c, "done");
    let mut db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let worktree = wt["id"].as_str().unwrap();
    let id = session["id"].as_str().unwrap();
    db.execute("UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{ \"status\":\"running\",\"step\":\"cleanup\" }')) WHERE id=?", [worktree])?;
    fs::write(core.root().join("ready"), "")?;
    wait_until("Manager idle", || {
        call(&mut c, "session.get", json!({"id":id}))["managerState"]["activity"]["kind"] == "idle"
    });
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(6));
    assert!(
        !core.root().join("notice").exists(),
        "Notification delivered during Worktree archival"
    );

    let tx = db.transaction()?;
    tx.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.phase','archived') WHERE id=?",
        [id],
    )?;
    tx.execute("UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"notStarted\"}')) WHERE id=?", [worktree])?;
    tx.commit()?;
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(4));
    assert!(
        !core.root().join("notice").exists(),
        "Notification delivered to archived Session"
    );
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.phase','executing') WHERE id=?",
        [id],
    )?;
    received_completion(&core)
}

#[test]
fn working_role_returning_to_idle_notifies_waiter_of_interruption() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("codex.json"),json!({"steps":[
        {"state":"working"},{"run":["sh","-ec",r#"trp wait > "$HOME/changes.part"; mv "$HOME/changes.part" "$HOME/changes""#]},{"wait_input":true}
    ]}).to_string())?;
    fs::write(core.root().join("claude.json"),json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"await_file":"interrupt"},
        {"state":"idle"},{"await_file":"next-turn"},{"state":"working"},{"await_file":"finish"},{"state":"done"},{"wait_input":true}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, _) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    role_activity(&mut c, "working");
    fs::write(core.root().join("interrupt"), "")?;
    role_activity(&mut c, "idle");
    fs::write(core.root().join("next-turn"), "")?;
    role_activity(&mut c, "working");
    fs::write(core.root().join("finish"), "")?;
    wait_until("Manager wait returned", || {
        fs::read(core.root().join("changes")).is_ok_and(|bytes| !bytes.is_empty())
    });
    let changes: Value = serde_json::from_slice(&fs::read(core.root().join("changes"))?)?;
    assert_eq!(changes[0]["event"]["reason"]["kind"], "interrupted");
    assert_eq!(changes[0]["event"]["sessionId"], session["id"]);
    assert_eq!(
        changes[0]["event"]["paneId"],
        call(&mut c, "pane.list", json!({}))[0]["id"]
    );
    Ok(())
}

#[test]
fn boot_turn_without_task_file_does_not_queue_completion_but_later_turns_do() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"task"},{"state":"working"},
            {"await_file":"finish-boot"},{"state":"done"},
            {"await_file":"user-turn"},{"state":"working"},
            {"await_file":"finish-user"},{"state":"done"},
            {"capture_input":"assignment"},{"state":"working"},
            {"await_file":"finish-dispatch"},{"state":"done"},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"working"},{"await_file":"dispatch"},
            {"run":["sh","-ec",r#"trp agent prompt reviewer Check > "$HOME/id""#]},
            {"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let (session, _) =
        start_claude_team_without_task(&mut c, &core, &core, "role:reviewer", &manager)?;
    let session_id = session["id"].as_str().unwrap();
    wait_until("standby boot message delivered", || {
        core.root().join("task").is_file()
    });
    let first = fs::read_to_string(core.root().join("task"))?;
    assert!(!first.contains("task.md"), "{first}");
    assert!(first.contains("no task file"), "{first}");
    role_activity(&mut c, "working");
    let pane_id = call(&mut c, "pane.list", json!({}))[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;

    fs::write(core.root().join("finish-boot"), "")?;
    wait_until("standby boot turnCompleted", || {
        pane_turn_completed_count(&db, &pane_id) == 1
    });
    role_activity(&mut c, "done");
    assert_eq!(
        queued_completion_count(&db, session_id, "reviewer"),
        0,
        "Suppress manager_queue completion for initial standby without task.md"
    );

    fs::write(core.root().join("user-turn"), "")?;
    role_activity(&mut c, "working");
    fs::write(core.root().join("finish-user"), "")?;
    wait_until("user turnCompleted", || {
        pane_turn_completed_count(&db, &pane_id) == 2
    });
    assert_eq!(
        queued_completion_count(&db, session_id, "reviewer"),
        1,
        "Enqueue completion for next user turn in terminal"
    );

    fs::write(core.root().join("dispatch"), "")?;
    wait_until("assignment delivered", || {
        core.root().join("assignment").is_file()
    });
    role_activity(&mut c, "working");
    fs::write(core.root().join("finish-dispatch"), "")?;
    wait_until("dispatch turnCompleted", || {
        pane_turn_completed_count(&db, &pane_id) == 3
    });
    assert_eq!(
        queued_completion_count(&db, session_id, "reviewer"),
        2,
        "Enqueue completion for later unreported Manager dispatch"
    );
    Ok(())
}

#[test]
fn boot_turn_with_task_file_still_queues_completion_without_report() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"task"},{"state":"working"},
            {"await_file":"finish"},{"state":"done"},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[{"state":"working"},{"await_file":"hold"}]}).to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let (session, _) = start_claude_team(&mut c, &core, &core, "role:reviewer", &manager)?;
    let session_id = session["id"].as_str().unwrap();
    wait_until("task message delivered", || {
        core.root().join("task").is_file()
    });
    let first = fs::read_to_string(core.root().join("task"))?;
    assert!(first.contains("task.md"), "{first}");
    role_activity(&mut c, "working");
    let pane_id = call(&mut c, "pane.list", json!({}))[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;

    fs::write(core.root().join("finish"), "")?;
    wait_until("task boot turnCompleted", || {
        pane_turn_completed_count(&db, &pane_id) == 1
    });
    assert_eq!(
        queued_completion_count(&db, session_id, "reviewer"),
        1,
        "Enqueue completion for initial unreported turn with task.md"
    );
    Ok(())
}

#[test]
fn dispatch_during_standby_boot_turn_still_queues_completion_without_report() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"task"},{"state":"working"},
            {"capture_input":"assignment"},{"await_file":"finish"},
            {"state":"done"},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"working"},{"await_file":"dispatch"},
            {"run":["sh","-ec",r#"trp agent prompt reviewer Check > "$HOME/id""#]},
            {"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let (session, _) =
        start_claude_team_without_task(&mut c, &core, &core, "role:reviewer", &manager)?;
    let session_id = session["id"].as_str().unwrap();
    wait_until("standby boot message delivered", || {
        core.root().join("task").is_file()
    });
    role_activity(&mut c, "working");
    let pane_id = call(&mut c, "pane.list", json!({}))[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("pane delivery accepts dispatch", || {
        db.query_row(
            "SELECT delivery IN ('sent','complete') FROM pane_launches WHERE pane=?",
            [&pane_id],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });

    fs::write(core.root().join("dispatch"), "")?;
    wait_until("mid-boot assignment delivered", || {
        core.root().join("assignment").is_file()
            && fs::read_to_string(core.root().join("id"))
                .is_ok_and(|id| id.trim().starts_with("dispatch:"))
    });
    fs::write(core.root().join("finish"), "")?;
    wait_until("mid-boot dispatch turnCompleted", || {
        pane_turn_completed_count(&db, &pane_id) == 1
    });
    assert_eq!(
        queued_completion_count(&db, session_id, "reviewer"),
        1,
        "Enqueue completion for unreported dispatch during standby"
    );
    Ok(())
}

#[test]
fn resume_without_task_file_still_queues_first_turn_completion() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    super::fallback::script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},
            {"state":"working"},{"await_file":"finish-boot"},{"state":"done"},{"await_file":"hold"}
        ]),
        0,
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[{"state":"working"},{"await_file":"hold"}]}).to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let (session, _) =
        start_claude_team_without_task(&mut c, &core, &core, "role:reviewer", &manager)?;
    let session_id = session["id"].as_str().unwrap();
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "working"
        },
    )[0]
    .clone();
    let pane_id = pane["id"].as_str().unwrap().to_owned();
    let old_terminal = pane["terminal"].clone();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;

    fs::write(core.root().join("finish-boot"), "")?;
    wait_until("standby boot turnCompleted", || {
        pane_turn_completed_count(&db, &pane_id) == 1
    });
    assert_eq!(
        queued_completion_count(&db, session_id, "reviewer"),
        0,
        "Suppress initial standby completion without task.md"
    );

    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"resumed-input"},{"state":"working"},
            {"await_file":"finish-resumed"},{"state":"done"},{"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    call(&mut c, "pane.resume", json!({"id":pane_id}));
    wait_within(
        std::time::Duration::from_secs(30),
        || call(&mut c, "pane.get", json!({"id":pane_id})),
        |p| {
            p["terminal"].is_object()
                && p["terminal"] != old_terminal
                && p["state"]["activity"]["kind"] == "working"
        },
    );
    let resumed_input = fs::read_to_string(core.root().join("resumed-input"))?;
    assert!(
        resumed_input.contains("Resume where you left off") && !resumed_input.contains("task.md"),
        "{resumed_input}"
    );
    fs::write(core.root().join("finish-resumed"), "")?;
    wait_until("resumed first turnCompleted", || {
        pane_turn_completed_count(&db, &pane_id) == 2
    });
    assert_eq!(
        queued_completion_count(&db, session_id, "reviewer"),
        1,
        "Enqueue first resumed turn completion even without task.md"
    );
    Ok(())
}

#[test]
fn relaunch_after_clean_exit_without_task_file_does_not_queue_standby_completion() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"task"},{"state":"working"},
            {"await_file":"finish-boot"},{"state":"done"},{"await_file":"exit-now"}
        ]})
        .to_string(),
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"working"},{"await_file":"dispatch"},
            {"run":["sh","-ec",r#"trp agent prompt reviewer Check > "$HOME/id""#]},
            {"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let (session, _) =
        start_claude_team_without_task(&mut c, &core, &core, "role:reviewer", &manager)?;
    let session_id = session["id"].as_str().unwrap();
    wait_until("standby boot delivered", || {
        core.root().join("task").is_file()
    });
    role_activity(&mut c, "working");
    let pane_id = call(&mut c, "pane.list", json!({}))[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;

    fs::write(core.root().join("finish-boot"), "")?;
    wait_until("first boot turnCompleted", || {
        pane_turn_completed_count(&db, &pane_id) == 1
    });
    assert_eq!(queued_completion_count(&db, session_id, "reviewer"), 0);

    fs::write(core.root().join("exit-now"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane_id})),
        |p| p["state"]["activity"]["actions"] == json!(["relaunch"]),
    );

    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"relaunch-task"},{"state":"working"},
            {"await_file":"finish-relaunch-boot"},{"state":"done"},
            {"capture_input":"assignment"},{"state":"working"},
            {"await_file":"finish-dispatch"},{"state":"done"},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    call(&mut c, "pane.relaunch", json!({"id":pane_id}));
    wait_until("relaunched standby boot delivered", || {
        core.root().join("relaunch-task").is_file()
    });
    let relaunched = fs::read_to_string(core.root().join("relaunch-task"))?;
    assert!(
        !relaunched.contains("task.md") && relaunched.contains("no task file"),
        "{relaunched}"
    );
    role_activity(&mut c, "working");
    fs::write(core.root().join("finish-relaunch-boot"), "")?;
    wait_until("relaunched standby turnCompleted", || {
        pane_turn_completed_count(&db, &pane_id) == 2
    });
    assert_eq!(
        queued_completion_count(&db, session_id, "reviewer"),
        0,
        "Suppress standby completion after clean exit and relaunch without task.md"
    );

    fs::write(core.root().join("dispatch"), "")?;
    wait_until("dispatch after relaunch delivered", || {
        core.root().join("assignment").is_file()
    });
    role_activity(&mut c, "working");
    fs::write(core.root().join("finish-dispatch"), "")?;
    wait_until("dispatch after relaunch turnCompleted", || {
        pane_turn_completed_count(&db, &pane_id) == 3
    });
    assert_eq!(
        queued_completion_count(&db, session_id, "reviewer"),
        1,
        "Enqueue real unreported dispatch completion after relaunch"
    );
    Ok(())
}

#[test]
fn dispatch_during_standby_boot_with_delayed_send_ack_still_queues_completion() -> Result<()> {
    delayed_dispatch_receipt(false)
}

#[test]
fn dispatch_with_lost_receipt_on_restart_is_uncertain_and_is_not_resent() -> Result<()> {
    delayed_dispatch_receipt(true)
}

fn delayed_dispatch_receipt(restart: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"task"},{"state":"working"},
            {"capture_input":"assignment"},{"await_file":"finish"},
            {"state":"done"},{"capture_input":"subsequent-task"},{"await_file":"later-id"},
            {"run":["sh","-ec",r#"trp report done && touch "$HOME/plain-report""#]},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"working"},{"await_file":"dispatch"},
            {"run":["sh","-c",r#"trp agent prompt reviewer Check > "$HOME/id" 2> "$HOME/error"; echo $? > "$HOME/finished""#]},
            {"await_file":"follow-up"},
            {"run":["sh","-ec",r#"trp agent prompt reviewer follow-up > "$HOME/later-id""#]},
            {"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-input-ack");
    let release = core.root().join("proxy.sock.release");
    let trace = core.root().join("proxy.sock.trace");
    fs::write(&release, "")?;
    let manager = setup(&mut c, &core, "", json!([]));
    let (session, _) =
        start_claude_team_without_task(&mut c, &core, &core, "role:reviewer", &manager)?;
    let session_id = session["id"].as_str().unwrap();
    wait_until("standby boot message delivered", || {
        core.root().join("task").is_file()
    });
    role_activity(&mut c, "working");
    let pane_id = call(&mut c, "pane.list", json!({}))[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("pane delivery accepts dispatch", || {
        db.query_row(
            "SELECT delivery IN ('sent','complete') FROM pane_launches WHERE pane=?",
            [&pane_id],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });

    fs::remove_file(&release)?;
    let _ = fs::remove_file(&trace);
    fs::write(core.root().join("dispatch"), "")?;
    wait_until(
        "dispatch reached PTY while terminal.send reply is held",
        || trace.is_file() && core.root().join("assignment").is_file(),
    );
    assert!(
        fs::read_to_string(core.root().join("id"))
            .unwrap_or_default()
            .trim()
            .is_empty(),
        "trp agent prompt returned before proxy released terminal.send receipt"
    );
    fs::write(core.root().join("finish"), "")?;
    wait_until("dispatched turnCompleted while send ack still held", || {
        pane_turn_completed_count(&db, &pane_id) == 1
    });
    let queued = queued_completion_count(&db, session_id, "reviewer");
    if restart {
        drop(c);
        drop(_server);
        drop(_proxy);
        let (_server, mut c) = control(&core);
        wait_until("replayed dispatch receipt", || {
            core.root().join("finished").is_file()
        });
        assert!(fs::read_to_string(core.root().join("error"))?.contains("uncertain"));
        assert!(!core.root().join("subsequent-task").exists());
        let page = call(
            &mut c,
            "board.read",
            json!({"sessionId":session_id,"mode":"events"}),
        );
        let receipts: Vec<_> = page["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["dispatchId"].is_string())
            .collect();
        assert_eq!(receipts.len(), 2);
        assert_eq!(receipts[0]["kind"], "dispatchPending");
        assert_eq!(receipts[1]["kind"], "dispatchUncertain");
        assert_eq!(receipts[0]["dispatchId"], receipts[1]["dispatchId"]);
        fs::write(core.root().join("follow-up"), "")?;
        wait_until(
            "plain report after uncertain and confirmed dispatches",
            || core.root().join("plain-report").is_file(),
        );
        assert!(fs::read_to_string(core.root().join("subsequent-task"))?.contains("follow-up"));
        let history = call(
            &mut c,
            "board.read",
            json!({"sessionId":session_id,"mode":"events"}),
        );
        let report = history["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["kind"] == "reported")
            .unwrap();
        let later = fs::read_to_string(core.root().join("later-id"))?;
        assert_eq!(
            report["binding"],
            json!({"kind":"ambiguous","candidates":[receipts[0]["dispatchId"],later.trim()]})
        );
        return Ok(());
    }
    fs::write(&release, "")?;
    wait_until("trp agent prompt returned after release", || {
        fs::read_to_string(core.root().join("id"))
            .is_ok_and(|id| id.trim().starts_with("dispatch:"))
    });
    assert_eq!(
        queued, 1,
        "Enqueue completion after PTY delivery despite delayed terminal.send receipt"
    );
    Ok(())
}

#[test]
fn standby_boot_interrupted_during_restart_does_not_swallow_next_user_turn() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"task"},
            {"await_file":"run-boot"},{"state":"working"},
            {"await_file":"abort-boot"},{"state":"idle"},
            {"run":["sh","-c","touch \"$HOME/aborted\""]},
            {"await_file":"user-turn"},{"state":"working"},
            {"await_file":"finish-user"},{"state":"done"},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[{"state":"working"},{"await_file":"hold"}]}).to_string(),
    )?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let (session, _) =
        start_claude_team_without_task(&mut c, &core, &core, "role:reviewer", &manager)?;
    let session_id = session["id"].as_str().unwrap().to_owned();
    wait_until("standby boot delivered", || {
        core.root().join("task").is_file()
    });
    let pane_id = call(&mut c, "pane.list", json!({}))[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("watch observed initial idle cursor", || {
        db.query_row(
            "SELECT delivery IN ('sent','complete') AND observed_terminal IS NOT NULL FROM pane_launches WHERE pane=?",
            [&pane_id],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    role_activity(&mut c, "idle");

    drop(c);
    drop(server);
    fs::write(core.root().join("run-boot"), "")?;
    fs::write(core.root().join("abort-boot"), "")?;
    wait_until(
        "standby boot returned to idle while control was down",
        || core.root().join("aborted").is_file(),
    );

    let (_server, mut c) = control(&core);
    wait_until("control observed advanced turn after restart", || {
        db.query_row(
            "SELECT observed_turn >= 1 FROM pane_launches WHERE pane=?",
            [&pane_id],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    let standby_after: Option<i64> = db.query_row(
        "SELECT standby_boot_turn FROM pane_launches WHERE pane=?",
        [&pane_id],
        |r| r.get(0),
    )?;
    assert_eq!(standby_after, None);
    assert_eq!(queued_completion_count(&db, &session_id, "reviewer"), 0);

    fs::write(core.root().join("user-turn"), "")?;
    role_activity(&mut c, "working");
    fs::write(core.root().join("finish-user"), "")?;
    wait_until("user turnCompleted after restart", || {
        pane_turn_completed_count(&db, &pane_id) == 1
    });
    assert_eq!(
        queued_completion_count(&db, &session_id, "reviewer"),
        1,
        "Clear standby marker at idle during restart to preserve later turns"
    );
    Ok(())
}

#[test]
fn standby_boot_done_before_watch_first_subscribe_does_not_swallow_next_user_turn() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"task"},{"state":"working"},
            {"state":"done"},{"run":["sh","-c","touch \"$HOME/boot-done\""]},
            {"await_file":"user-turn"},{"state":"working"},
            {"await_file":"finish-user"},{"state":"done"},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[{"state":"working"},{"await_file":"hold"}]}).to_string(),
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-role-status-subscribe");
    let release = core.root().join("proxy.sock.release");
    let trace = core.root().join("proxy.sock.trace");
    let manager = setup(&mut c, &core, "", json!([]));
    let (session, _) =
        start_claude_team_without_task(&mut c, &core, &core, "role:reviewer", &manager)?;
    let session_id = session["id"].as_str().unwrap().to_owned();
    wait_until(
        "standby boot finished before Watch::listen first subscribed",
        || trace.is_file() && core.root().join("boot-done").is_file(),
    );
    let pane_id = call(&mut c, "pane.list", json!({}))[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let observed_before: Option<String> = db.query_row(
        "SELECT observed_terminal FROM pane_launches WHERE pane=?",
        [&pane_id],
        |r| r.get(0),
    )?;
    assert!(
        observed_before.is_none(),
        "Watch::listen should still be subscribing, got observed_terminal={observed_before:?}"
    );

    fs::write(&release, "")?;
    wait_until("Watch::listen first subscribed and saved turn >= 1", || {
        db.query_row(
            "SELECT observed_terminal IS NOT NULL AND observed_turn >= 1 FROM pane_launches WHERE pane=?",
            [&pane_id],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    let standby_after: Option<i64> = db.query_row(
        "SELECT standby_boot_turn FROM pane_launches WHERE pane=?",
        [&pane_id],
        |r| r.get(0),
    )?;
    assert_eq!(standby_after, None);
    assert_eq!(queued_completion_count(&db, &session_id, "reviewer"), 0);

    fs::write(core.root().join("user-turn"), "")?;
    role_activity(&mut c, "working");
    fs::write(core.root().join("finish-user"), "")?;
    wait_until("user turnCompleted after late first subscribe", || {
        pane_turn_completed_count(&db, &pane_id) == 1
    });
    assert_eq!(
        queued_completion_count(&db, &session_id, "reviewer"),
        1,
        "Clear completed standby marker before initial subscription to preserve later turns"
    );
    Ok(())
}

#[test]
fn standby_boot_completed_while_control_is_down_suppresses_boot_and_queues_next_user_turn()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"task"},
            {"await_file":"run-boot"},{"state":"working"},
            {"await_file":"finish-boot"},{"state":"done"},
            {"run":["sh","-c","touch \"$HOME/boot-done\""]},
            {"await_file":"user-turn"},{"state":"working"},
            {"await_file":"finish-user"},{"state":"done"},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[{"state":"working"},{"await_file":"hold"}]}).to_string(),
    )?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let (session, _) =
        start_claude_team_without_task(&mut c, &core, &core, "role:reviewer", &manager)?;
    let session_id = session["id"].as_str().unwrap().to_owned();
    wait_until("standby boot delivered", || {
        core.root().join("task").is_file()
    });
    let pane_id = call(&mut c, "pane.list", json!({}))[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("watch observed initial idle cursor", || {
        db.query_row(
            "SELECT delivery IN ('sent','complete') AND observed_terminal IS NOT NULL FROM pane_launches WHERE pane=?",
            [&pane_id],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    role_activity(&mut c, "idle");

    drop(c);
    drop(server);
    fs::write(core.root().join("run-boot"), "")?;
    fs::write(core.root().join("finish-boot"), "")?;
    wait_until("standby boot completed while control was down", || {
        core.root().join("boot-done").is_file()
    });

    let (_server, mut c) = control(&core);
    wait_until("standby boot turnCompleted after restart", || {
        pane_turn_completed_count(&db, &pane_id) == 1
    });
    role_activity(&mut c, "done");
    assert_eq!(
        queued_completion_count(&db, &session_id, "reviewer"),
        0,
        "Suppress standby completion during restart without task.md"
    );

    fs::write(core.root().join("user-turn"), "")?;
    role_activity(&mut c, "working");
    fs::write(core.root().join("finish-user"), "")?;
    wait_until("user turnCompleted after restart boot completion", || {
        pane_turn_completed_count(&db, &pane_id) == 2
    });
    assert_eq!(
        queued_completion_count(&db, &session_id, "reviewer"),
        1,
        "Enqueue later user turns after standby during restart"
    );
    Ok(())
}

#[test]
fn board_dispatches_report_in_reverse_and_rework_preserves_the_previous_attempt() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("codex.json"), json!({"steps":[
        {"state":"working"},{"await_file":"issue"},
        {"run":["sh","-ec",r#"trp item create task --title Test --op create-task
trp agent prompt reviewer2 independent > "$HOME/foreign"
trp agent prompt reviewer first --item task --summary planning > "$HOME/one"
trp agent prompt reviewer second > "$HOME/two"
touch "$HOME/both""#]},
        {"await_file":"reported"},
        {"run":["sh","-ec",r#"trp pane fail reviewer --dispatch "$(cat "$HOME/one")" --reason changes
trp agent prompt reviewer retry --after-dispatch "$(cat "$HOME/one")" > "$HOME/three"
touch "$HOME/retried""#]},
        {"await_file":"final-report"},
        {"run":["sh","-ec",r#"trp pane ok reviewer --dispatch "$(cat "$HOME/three")" && touch "$HOME/checked""#]},
        {"await_file":"hold"}
    ]}).to_string())?;
    fs::write(core.root().join("claude.json"), json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"state":"idle"},
        {"capture_input":"first-task"},{"capture_input":"second-task"},{"await_file":"both"},
        {"run":["sh","-ec",r#"if trp report invalid --dispatch dispatch:other; then exit 1; fi
if trp report foreign --dispatch "$(cat "$HOME/foreign")"; then exit 1; fi
trp report 'ambiguous https://github.com/team/project/pull/100'
trp report second-result --dispatch "$(cat "$HOME/two")"
trp report 'first-result [PR](https://GitHub.com:443/team/project/pull/42), plus https://github.com/team/project/pull/43. https://github.com/other/project/pull/45 http://github.com/team/project/pull/46 https://github.com/team/project/pull/47/files'
trp report session-update
touch "$HOME/reported""#]},
        {"capture_input":"retry-task"},{"await_file":"retried"},
        {"run":["sh","-ec",r#"path=$(sed -n 's/.*Use \(.*\) as the result file.*/\1/p' "$HOME/retry-task")
echo done > "$path"
trp report verified --file "$path" && touch "$HOME/final-report""#]},
        {"await_file":"hold"}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, wt) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    wait_until("reviewer ready", || core.root().join("task").is_file());
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"other-ready"},{"state":"working"},{"state":"idle"},
            {"capture_input":"other-task"},{"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":"role:reviewer","name":""}),
    );
    wait_until("second reviewer ready", || {
        core.root().join("other-ready").is_file()
    });
    let manager = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
    delivery::set_hosting(&mut c, &manager["projectId"], delivery::GITHUB);
    fs::write(core.root().join("issue"), "")?;
    wait_until("rework accepted", || core.root().join("checked").is_file());
    let id = |name| -> String {
        fs::read_to_string(core.root().join(name))
            .unwrap()
            .trim()
            .to_owned()
    };
    let (one, two, three) = (id("one"), id("two"), id("three"));
    assert!(id("first-task").contains(&one) && id("second-task").contains(&two));
    let history = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"],"mode":"current"}),
    );
    let events = history["events"].as_array().unwrap();
    let reports: Vec<_> = events.iter().filter(|e| e["kind"] == "reported").collect();
    assert_eq!(reports.len(), 5);
    assert_eq!(reports[0]["binding"]["kind"], "ambiguous");
    assert!(reports[0]["itemAfter"].is_null());
    let reports = &reports[1..];
    let item = &history["items"][0];
    assert_eq!(reports[1]["itemAfter"], *item);
    assert_eq!(item["version"], 3);
    assert_eq!(item["links"].as_array().unwrap().len(), 2);
    assert_eq!(
        item["links"][0]["url"],
        "https://github.com/team/project/pull/42"
    );
    assert_eq!(item["links"][1]["externalId"], "#43");
    assert_eq!(
        (
            reports[0]["dispatchId"].as_str(),
            reports[1]["dispatchId"].as_str()
        ),
        (Some(two.as_str()), Some(one.as_str()))
    );
    assert_eq!(reports[1]["binding"]["kind"], "exact");
    assert!(reports[2]["dispatchId"].is_null() && reports[2]["binding"].is_null());
    assert_eq!(reports[3]["dispatchId"], three);
    assert!(
        reports[3]["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reference| reference["kind"] == "artifactRef" && reference["available"] == true)
    );
    let sent: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "dispatched" && e["dispatchId"] != id("foreign"))
        .collect();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0]["title"], "planning");
    assert_eq!(sent[0]["itemAfter"]["state"], "inProgress");
    assert!(sent[1]["itemId"].is_null());
    assert_eq!(sent[2]["itemId"], "task");
    assert_eq!(sent[2]["previousDispatchId"], one);
    let failed = events
        .iter()
        .find(|e| e["kind"] == "reworkRequested")
        .unwrap();
    assert_eq!(failed["dispatchId"], one);
    assert_eq!(failed["inputs"], reports[1]["outputs"]);
    assert_eq!(failed["detail"], "changes");
    let checked = events
        .iter()
        .find(|e| e["kind"] == "reportAccepted")
        .unwrap();
    assert_eq!(checked["dispatchId"], three);
    assert_eq!(checked["inputs"], reports[3]["outputs"]);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(db.query_row("SELECT count(*) FROM dispatch_reviews WHERE verdict='unknown' AND recorded_by='system' AND receipt_state='confirmed'", [], |r|r.get::<_,i64>(0))?,1);
    assert!(!events.iter().any(|e| e["kind"] == "reviewApproved"));
    Ok(())
}

#[test]
fn explicit_report_rejects_closed_dispatches_and_preserves_the_failed_pane_state() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("codex.json"),json!({"steps":[
        {"state":"working"},{"await_file":"issue"},
        {"run":["sh","-c",r#"trp agent prompt reviewer unknown --item missing 2> "$HOME/item-error"
trp agent prompt reviewer retry --after-dispatch dispatch:missing 2> "$HOME/previous-error"
trp agent prompt reviewer first > "$HOME/one" && touch "$HOME/sent""#]},
        {"await_file":"duplicate-checked"},
        {"run":["sh","-ec",r#"trp agent prompt reviewer second > "$HOME/two"
trp pane fail reviewer --dispatch "$(cat "$HOME/two")" --reason changes
touch "$HOME/rejected""#]},
        {"await_file":"hold"}
    ]}).to_string())?;
    fs::write(core.root().join("claude.json"),json!({"steps":[
        {"state":"idle"},{"capture_input":"ready"},{"state":"working"},{"state":"idle"},
        {"capture_input":"first-task"},{"await_file":"sent"},
        {"run":["sh","-ec",r#"id=$(cat "$HOME/one")
trp report first-result --dispatch "$id"
trp report duplicate --dispatch "$id" 2>"$HOME/closed-error" || true
touch "$HOME/duplicate-checked""#]},
        {"capture_input":"second-task"},{"await_file":"rejected"},
        {"run":["sh","-c",r#"trp report late --dispatch "$(cat "$HOME/two")" 2>"$HOME/failed-error"
touch "$HOME/finished""#]},
        {"await_file":"hold"}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, _) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    wait_until("reviewer started", || core.root().join("ready").is_file());
    fs::write(core.root().join("issue"), "")?;
    wait_until("reviewer tried both closed dispatches", || {
        core.root().join("finished").is_file()
    });
    let pane = &call(&mut c, "pane.list", json!({}))[0];
    assert_eq!(
        pane["dispatch"]["state"], "failed",
        "Late reports must preserve the Manager's failed check"
    );
    for file in [
        "closed-error",
        "failed-error",
        "item-error",
        "previous-error",
    ] {
        let error = fs::read_to_string(core.root().join(file))?;
        assert!(
            error.contains(r#""code":-32602"#),
            "{file} must carry an invalid-parameters reply: {error}"
        );
    }
    let page = call(
        &mut c,
        "board.read",
        json!({"mode":"events","sessionId":session["id"]}),
    );
    let reports: Vec<_> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "reported")
        .collect();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["title"], "first-result");
    Ok(())
}
