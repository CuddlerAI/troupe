use super::*;

fn answering_manager(core: &HcSession) -> Result<()> {
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"idle"},{"await_file":"early"},
            {"run":["sh","-c",r#"trp pane answer reviewer enter > "$HOME/early.out" 2>&1; echo $? > "$HOME/early.code""#]},
            {"await_file":"go"},
            {"run":["sh","-c",r#"trp pane answer reviewer 2 enter > "$HOME/answer.out" 2>&1; echo $? > "$HOME/answer.code""#]},
            {"capture_input":"blocked-notice"},
            {"wait_input":true}
        ]})
        .to_string(),
    )?;
    Ok(())
}

fn confirming_role(core: &HcSession) -> Result<()> {
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"await_file":"ask"},
            {"state":"blocked","kind":"permission","id":"tool","msg":"Allow writing a.txt?"},
            {"capture_input":"answer"},{"state":"clear","id":"tool"},{"await_file":"again"},
            {"state":"blocked","kind":"permission","id":"next","msg":"Allow writing b.txt?"},
            {"capture_input":"second"},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    Ok(())
}

fn written(path: &Path) -> String {
    wait_until(&path.display().to_string(), || {
        fs::read_to_string(path).is_ok_and(|s| !s.is_empty())
    });
    fs::read_to_string(path).unwrap()
}

fn pane_activity(c: &mut Client, id: &Value) -> Value {
    call(c, "pane.get", json!({"id":id}))["state"]["activity"].clone()
}

fn worktree_activity(c: &mut Client, id: &Value) -> Value {
    call(c, "worktree.get", json!({"id":id}))["activity"].clone()
}

fn answers(c: &mut Client, session: &Value) -> Vec<Value> {
    let entries = call(
        c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":50}),
    );
    entries["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["content"]["kind"] == "managerAnswered")
        .map(|e| e["content"].clone())
        .collect()
}

#[derive(PartialEq)]
enum Case {
    LocalRole,
    RemoteRole,
    Replay,
    LostReceipt,
}

fn manager_answers_a_role_waiting_on_a_confirmation(case: Case) -> Result<()> {
    let remote = case == Case::RemoteRole;
    let local = HcSession::start()?;
    let worker = if remote {
        Some(HcSession::start()?)
    } else {
        None
    };
    let _route = worker
        .as_ref()
        .map(|w| local.add_remote("worker", w))
        .transpose()?;
    let primary = worker.as_ref().unwrap_or(&local);
    install(&local)?;
    if remote {
        install(primary)?;
    }
    answering_manager(&local)?;
    confirming_role(primary)?;
    let (_proxy, server, mut c) = if case == Case::LostReceipt {
        let (proxy, server, c) = control_through_proxy(&local, "hold-answer-ack");
        (Some(proxy), server, c)
    } else {
        let (server, c) = control(&local);
        (None, server, c)
    };
    let (session, wt) = start_claude_fixture(&mut c, &local, primary, "role:reviewer", json!([]))?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["state"]["activity"]["kind"] == "working",
    )[0]["id"]
        .clone();

    fs::write(local.root().join("early"), "")?;
    assert_ne!(written(&local.root().join("early.code")).trim(), "0");
    let early = fs::read_to_string(local.root().join("early.out"))?;
    assert!(
        early.contains("Role is not awaiting confirmation"),
        "{early}"
    );

    fs::write(primary.root().join("ask"), "")?;
    wait_until("role blocked", || {
        pane_activity(&mut c, &pane)["kind"] == "blocked"
    });
    let waiting = worktree_activity(&mut c, &wt["id"]);
    assert_eq!(waiting["kind"], "blocked", "{waiting}");
    assert_eq!(waiting["reason"], "permission", "{waiting}");

    fs::write(local.root().join("go"), "")?;
    if case == Case::LostReceipt {
        assert_eq!(written(&primary.root().join("answer")), "2\n");
        wait_until("answer receipt held", || {
            local.root().join("proxy.sock.trace").exists()
        });
        fs::write(primary.root().join("again"), "")?;
        drop(c);
        drop(server);
        drop(_proxy);
        let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
        db.execute(
            "UPDATE pane_answers SET prompt=0 WHERE status='sending'",
            [],
        )?;
        let (_server, mut c) = control(&local);
        assert_ne!(written(&local.root().join("answer.code")).trim(), "0");
        let history = call(
            &mut c,
            "board.read",
            json!({"sessionId":session["id"],"mode":"events"}),
        );
        let receipts: Vec<_> = history["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "answerUncertain" || e["kind"] == "answerSent")
            .collect();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0]["kind"], "answerUncertain");
        assert_eq!(receipts[0]["inputs"][0]["value"], "Allow writing a.txt?");
        assert_eq!(receipts[0]["outputs"][0]["kind"], "conversationEntry");
        let cards = answers(&mut c, &session);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["option"], "2 enter");
        assert!(!primary.root().join("second").exists());
        return Ok(());
    }
    assert_eq!(
        written(&local.root().join("answer.code")).trim(),
        "0",
        "{}",
        fs::read_to_string(local.root().join("answer.out"))?
    );
    assert_eq!(written(&primary.root().join("answer")), "2\n");
    wait_until("role resumed", || {
        pane_activity(&mut c, &pane)["kind"] == "working"
    });
    wait_until("worktree resumed", || {
        worktree_activity(&mut c, &wt["id"])["kind"] == "working"
    });
    let recorded = [
        json!({"kind":"managerAnswered","paneId":pane,"prompt":"Allow writing a.txt?","option":"2 enter"}),
    ];
    assert_eq!(answers(&mut c, &session), recorded);
    if case != Case::Replay {
        return Ok(());
    }

    fs::write(primary.root().join("again"), "")?;
    wait_until("second prompt", || {
        pane_activity(&mut c, &pane)["kind"] == "blocked"
    });
    drop(c);
    drop(server);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let short = session["managerShortId"].as_str().unwrap();
    let consumed: i64 = db.query_row(
        "SELECT command_seq FROM doc_routes WHERE short=?",
        [short],
        |r| r.get(0),
    )?;
    db.execute(
        "UPDATE doc_routes SET command_seq=command_seq-1 WHERE short=?",
        [short],
    )?;
    let (_server, mut c) = control(&local);
    wait_until("answer request replayed", || {
        db.query_row(
            "SELECT command_seq FROM doc_routes WHERE short=?",
            [short],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == consumed
    });
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(5));
    assert!(
        !primary.root().join("second").exists(),
        "Replaying an answer repeated a keypress"
    );
    assert_eq!(answers(&mut c, &session), recorded);
    Ok(())
}

#[test]
fn manager_answers_a_local_role_waiting_on_a_confirmation() -> Result<()> {
    manager_answers_a_role_waiting_on_a_confirmation(Case::LocalRole)
}

#[test]
fn manager_answers_a_remote_role_waiting_on_a_confirmation() -> Result<()> {
    manager_answers_a_role_waiting_on_a_confirmation(Case::RemoteRole)
}

#[test]
fn replayed_answer_request_does_not_press_keys_again() -> Result<()> {
    manager_answers_a_role_waiting_on_a_confirmation(Case::Replay)
}

#[test]
fn lost_answer_receipt_survives_restart_without_pressing_again() -> Result<()> {
    manager_answers_a_role_waiting_on_a_confirmation(Case::LostReceipt)
}

struct Answered {
    c: Client,
    _server: support::Process,
    _proxy: Option<support::Process>,
    core: HcSession,
    session: Value,
    pane: Value,
}

impl Answered {
    fn code(&self, name: &str) -> String {
        written(&self.core.root().join(format!("{name}.code")))
            .trim()
            .to_owned()
    }
    fn output(&self, name: &str) -> String {
        fs::read_to_string(self.core.root().join(format!("{name}.out"))).unwrap()
    }
    fn options(&mut self) -> Vec<Value> {
        answers(&mut self.c, &self.session)
            .into_iter()
            .map(|a| {
                assert_eq!(a["paneId"], self.pane);
                assert_eq!(a["prompt"], "Allow writing a.txt?");
                a["option"].clone()
            })
            .collect()
    }
}

fn answer_blocked_role(answers: &str, after_prompt: Value) -> Result<Answered> {
    answer_blocked_role_with_keys(answers, after_prompt, false)
}

fn answer_blocked_role_with_keys(
    answers: &str,
    after_prompt: Value,
    lose_first_ack: bool,
) -> Result<Answered> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"idle"},{"await_file":"go"},
            {"run":["sh","-c",format!(r#"{answers}; touch "$HOME/answered""#)]},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    let mut steps = vec![
        json!({"state":"idle"}),
        json!({"capture_input":"task"}),
        json!({"state":"working"}),
        json!({"state":"blocked","kind":"permission","id":"tool","msg":"Allow writing a.txt?"}),
    ];
    steps.extend(after_prompt.as_array().unwrap().iter().cloned());
    steps.push(json!({"wait_input":true}));
    fs::write(
        core.root().join("claude.json"),
        json!({ "steps": steps }).to_string(),
    )?;
    let (proxy, server, mut c) = if lose_first_ack {
        let (proxy, server, c) = control_through_proxy(&core, "lose-first-answer-ack");
        (Some(proxy), server, c)
    } else {
        let (server, c) = control(&core);
        (None, server, c)
    };
    let (session, _) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["state"]["activity"]["kind"] == "blocked",
    )[0]["id"]
        .clone();
    fs::write(core.root().join("go"), "")?;
    wait_until("Manager answered", || core.root().join("answered").exists());
    Ok(Answered {
        c,
        _server: server,
        _proxy: proxy,
        core,
        session,
        pane,
    })
}

fn answer(name: &str, keys: &str) -> String {
    format!(
        r#"trp pane answer reviewer {keys} > "$HOME/{name}.out" 2>&1; echo $? > "$HOME/{name}.code""#
    )
}

#[test]
fn a_prompt_just_answered_is_not_answered_again_before_the_role_reports() -> Result<()> {
    let mut run = answer_blocked_role(
        &format!("{}; {}", answer("first", "enter"), answer("again", "enter")),
        json!([
            {"capture_input":"answer"},{"await_file":"again.code"},{"state":"clear","id":"tool"},
            {"capture_input":"next"}
        ]),
    )?;
    assert_eq!(run.code("first"), "0", "{}", run.output("first"));
    assert_ne!(run.code("again"), "0");
    assert!(
        run.output("again").contains("Already answered"),
        "{}",
        run.output("again")
    );
    assert_eq!(written(&run.core.root().join("answer")), "\n");
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(4));
    assert!(
        !run.core.root().join("next").exists(),
        "Repeated answer reached next Role input"
    );
    assert_eq!(run.options(), ["enter"]);
    Ok(())
}

#[test]
fn keys_that_leave_the_prompt_open_can_be_followed_up_after_the_hold() -> Result<()> {
    follow_up_after_hold(false)
}

#[test]
fn a_new_answer_after_an_uncertain_receipt_can_finish_the_open_prompt() -> Result<()> {
    follow_up_after_hold(true)
}

fn follow_up_after_hold(lost: bool) -> Result<()> {
    let mut run = answer_blocked_role_with_keys(
        &format!(
            "{}; {}; sleep 3.5; {}",
            answer("digit", "2"),
            answer("early", "enter"),
            answer("confirm", "enter")
        ),
        json!([{"capture_input":"answer"},{"state":"clear","id":"tool"}]),
        lost,
    )?;
    if lost {
        assert_ne!(run.code("digit"), "0");
        assert!(run.output("digit").contains("uncertain"));
    } else {
        assert_eq!(run.code("digit"), "0", "{}", run.output("digit"));
    }
    assert_ne!(run.code("early"), "0");
    assert!(run.output("early").contains("Already answered"));
    assert_eq!(run.code("confirm"), "0", "{}", run.output("confirm"));
    assert_eq!(written(&run.core.root().join("answer")), "2\n");
    assert_eq!(run.options(), ["2", "enter"]);
    Ok(())
}

#[test]
fn keys_hc_refuses_leave_no_record_and_the_prompt_answerable() -> Result<()> {
    let mut run = answer_blocked_role(
        &format!(
            "{}; {}",
            answer("bad", "notakey"),
            answer("good", "2 enter")
        ),
        json!([{"capture_input":"answer"},{"state":"clear","id":"tool"}]),
    )?;
    assert_ne!(run.code("bad"), "0");
    assert_eq!(run.code("good"), "0", "{}", run.output("good"));
    assert_eq!(written(&run.core.root().join("answer")), "2\n");
    assert_eq!(run.options(), ["2 enter"]);
    let db = rusqlite::Connection::open(run.core.root().join("data/state.sqlite3"))?;
    let rows: Vec<String> = db
        .prepare("SELECT status FROM pane_answers")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(rows, ["sent"]);
    Ok(())
}

fn start_answering_manager_codex_role(
    core: &HcSession,
    name: &str,
    codex_steps: Value,
) -> Result<(support::Process, Client, Value, Value)> {
    start_claude_manager_codex_role(
        core,
        &[],
        name,
        CodexRoleScripts {
            manager_claude: json!([
                {"state":"idle"}, {"await_file":"answer-now"},
                {"run":["sh","-c",r#"trp pane answer reviewer 2 enter > "$HOME/answer.out" 2>&1; echo $? > "$HOME/answer.code""#]},
                {"wait_input":true}
            ]),
            role_codex: codex_steps,
        },
    )
}

#[test]
fn manager_answers_a_codex_request_user_input_from_the_screen() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut c, session, row) = start_answering_manager_codex_role(
        &core,
        "question",
        json!([
            {"state":"idle"}, {"capture_input":"task"}, {"state":"working"},
            {"question":"Which option?","options":["A","B"],"collapsed":true},
            {"capture_input":"answer","capture_hex":"answer.hex","require_hex":"1b5b313b324432","clear_screen":true,"screen_after":"? Which option?\n\n  • A\n  • B\n\n• Ran ls\n"},
            {"wait_input":true}
        ]),
    )?;
    let pane = row["id"].clone();
    wait_within(
        HOOK_TIMEOUT,
        || pane_activity(&mut c, &pane),
        |activity| activity["reason"] == "question",
    );
    fs::write(core.root().join("answer-now"), "")?;
    assert_eq!(written(&core.root().join("answer.code")).trim(), "0");
    assert!(!written(&core.root().join("answer")).is_empty());
    wait_within(
        HOOK_TIMEOUT,
        || pane_activity(&mut c, &pane),
        |activity| activity["kind"] == "working",
    );
    assert_eq!(
        answers(&mut c, &session),
        [json!({
            "kind":"managerAnswered","paneId":pane,"prompt":"Which option? (A · B)","option":"2 enter"
        })]
    );
    Ok(())
}

#[test]
fn manager_answers_an_expanded_codex_question_with_prompt_matching_notification() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut c, session, row) = start_answering_manager_codex_role(
        &core,
        "expanded",
        json!([
            {"state":"idle"}, {"capture_input":"task"}, {"state":"working"},
            {"screen":super::pane_status::codex_frame("sol-collapsed.txt")},
            {"await_file":"expand-now"},
            {"screen":super::pane_status::codex_frame("sol-expanded.txt")},
            {"capture_input":"answer","capture_hex":"answer.hex","clear_screen":true,"screen_after":super::pane_status::codex_frame("sol-answered.txt")},
            {"wait_input":true}
        ]),
    )?;
    let pane = row["id"].clone();
    let terminal = row["terminal"]["hcTerminalId"].as_str().unwrap().to_owned();
    let blocked = wait_within(
        HOOK_TIMEOUT,
        || pane_activity(&mut c, &pane),
        |activity| activity["reason"] == "question",
    );
    assert_eq!(blocked["message"], "Which option? (A · B)");

    fs::write(core.root().join("expand-now"), "")?;
    wait_until("expanded question on screen", || {
        core.hc()
            .args(["read", &terminal])
            .output()
            .ok()
            .filter(|out| out.status.success())
            .is_some_and(|out| {
                let text = String::from_utf8_lossy(&out.stdout);
                text.contains("3. Other") && text.contains("enter submit")
            })
    });

    fs::write(core.root().join("answer-now"), "")?;
    assert_eq!(
        written(&core.root().join("answer.code")).trim(),
        "0",
        "{}",
        fs::read_to_string(core.root().join("answer.out"))?
    );
    let hex = written(&core.root().join("answer.hex"));
    assert!(
        !hex.contains("1b5b313b3244"),
        "unexpected shift+left: {hex}"
    );
    assert_eq!(written(&core.root().join("answer")), "2\n");
    wait_within(
        HOOK_TIMEOUT,
        || pane_activity(&mut c, &pane),
        |activity| activity["kind"] == "working",
    );
    let notices = super::pane_status::pane_notices(&core, &pane)?;
    assert_eq!(notices, ["Which option? (A · B)"]);
    assert_eq!(
        answers(&mut c, &session),
        [json!({
            "kind":"managerAnswered","paneId":pane,"prompt":notices[0],"option":"2 enter"
        })]
    );
    Ok(())
}

#[test]
fn manager_does_not_answer_an_agy_screen_question() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"idle"}, {"await_file":"answer-now"},
            {"run":["sh","-c",r#"trp pane answer expert 2 enter > "$HOME/answer.out" 2>&1; echo $? > "$HOME/answer.code""#]},
            {"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::write(
        core.root().join("agy.json"),
        json!({"steps":[
            {"capture_launch":"role-launch.json"}, {"state":"idle"},
            {"capture_input":"task"}, {"state":"working"},
            {"question":"Which option?","options":["A","B"],"collapsed":true},
            {"await_file":"screen-ready"}, {"wait_input":true}
        ]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    role_launch(&core, &mut c, "agy", "role:expert", json!([]));
    let row = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |rows| rows[0]["terminal"].is_object(),
    )[0]
    .clone();
    let _terminal = row["terminal"]["hcTerminalId"].clone();
    wait_within(
        HOOK_TIMEOUT,
        || json!(fs::read_to_string(core.root().join("task")).unwrap_or_default()),
        |text| !text.as_str().unwrap().is_empty(),
    );
    fs::write(core.root().join("screen-ready"), "")?;
    fs::write(core.root().join("answer-now"), "")?;
    assert_ne!(written(&core.root().join("answer.code")).trim(), "0");
    let output = fs::read_to_string(core.root().join("answer.out"))?;
    assert!(
        output.contains("Role is not awaiting confirmation"),
        "{output}"
    );
    Ok(())
}
