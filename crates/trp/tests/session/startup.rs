use super::*;
use std::time::{Duration, Instant};

#[path = "startup_relocation.rs"]
mod relocation;

const QUICK: Duration = Duration::from_millis(1500);

fn quick_rpc(c: &mut Client, method: &str, input: Value) -> Value {
    c.send(method, input);
    c.try_receive(QUICK)
        .unwrap_or_else(|| panic!("{method} must return before Manager startup completes"))
}

fn create(core: &HcSession, c: &mut Client, manager: &Value) -> Value {
    let reply = quick_rpc(
        c,
        "session.create",
        json!({"managerId":manager["id"],"name":"draft"}),
    );
    let session = &reply["result"];
    assert_eq!(session["phase"], "draft", "{reply}");
    assert_eq!(session["managerTerminal"], Value::Null, "{reply}");
    assert_eq!(session["managerMachineId"], core_id(core), "{reply}");
    assert_eq!(
        session["currentProfileId"], manager["config"]["cliOrder"][0],
        "{reply}"
    );
    assert_eq!(
        session["conversationState"],
        json!({"kind":"stopped"}),
        "{reply}"
    );
    assert_eq!(session["managerState"]["kind"], "unknown", "{reply}");
    assert_eq!(session["managerState"]["reason"], "startup", "{reply}");
    assert_eq!(session["managerState"]["lastLines"], json!([]), "{reply}");
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    assert!(
        core.root()
            .join(c.project_runs("sample"))
            .join(number)
            .join("manager/troupe")
            .is_dir()
    );
    session.clone()
}

fn held_start(core: &HcSession, c: &mut Client, manager: &Value) -> Value {
    let session = create(core, c, manager);
    let trace = core.root().join("proxy.sock.trace");
    wait_for(
        || json!(fs::read_to_string(&trace).ok()),
        |v| v == &session["id"],
    );
    assert_eq!(call(c, "session.get", json!({"id":session["id"]})), session);
    session
}

fn observer(core: &HcSession) -> Client {
    let mut other = Client::connect(&core.root().join("data"));
    other.handshake("observer", None);
    other
}

fn sign_in_steps() -> Value {
    json!([
        {"state":"blocked","kind":"auth","msg":"Sign in required"},{"await_file":"login"},
        {"state":"idle"},{"capture_input":"wire","through":"hello"},{"state":"working"},{"await_file":"hold"}
    ])
}

fn wait_for_auth(core: &HcSession, session: &Value) {
    let addr = session["managerTerminal"]["hcTerminalId"].as_str().unwrap();
    let terminal = wait_for(
        || add_panes::hc_get(core, addr),
        |t| t["reported"] == true && t["status"]["kind"] == "auth",
    );
    assert_eq!(terminal["status"]["state"], "blocked");
    assert_eq!(terminal["turn"], 0);
}

fn wait_for_marker(core: &HcSession, file: &str) {
    wait_within(
        support::RPC_TIMEOUT,
        || json!(core.root().join(file).exists()),
        |v| v == true,
    );
}

fn assert_delivered(core: &HcSession, c: &mut Client, session: &Value) {
    assert!(fallback::capture(core, "wire").trim().ends_with("hello"));
    assert_eq!(contents(&history(c, session, 1)), [said("user", "hello")]);
}

fn assert_no_submission(core: &HcSession, c: &mut Client, session: &Value) {
    assert!(state_db(
        core,
        "SELECT NOT EXISTS(SELECT 1 FROM pending_manager_inputs WHERE session=?1)
            AND NOT EXISTS(SELECT 1 FROM manager_input_markers WHERE session=?1)
            AND NOT EXISTS(SELECT 1 FROM conversation_queue WHERE session=?1 AND submission_id IS NOT NULL)",
        session["id"].as_str().unwrap()
    ));
    assert!(
        !history(c, session, 0)
            .iter()
            .any(|e| e["content"]["kind"] == "user")
    );
}

#[test]
fn agy_startup_auth_waits_for_login_before_sending() -> Result<()> {
    send_during_sign_in(false)
}

#[test]
fn agy_startup_auth_rechecks_a_blocked_send_before_retrying() -> Result<()> {
    send_during_sign_in(true)
}

pub(super) fn login_before_recheck(core: &HcSession) -> Result<()> {
    wait_for_marker(core, "proxy.sock.blocked");
    let addr = fs::read_to_string(core.root().join("proxy.sock.blocked"))?;
    fs::write(core.root().join("login"), "")?;
    let terminal = wait_within(
        support::RPC_TIMEOUT,
        || add_panes::hc_get(core, &addr),
        |t| t["reported"] == true && t["status"]["state"] == "idle",
    );
    assert_eq!(terminal["turn"], 0);
    fs::write(core.root().join("proxy.sock.idle"), "")?;
    Ok(())
}

#[test]
fn agy_retries_when_login_finishes_before_the_blocked_send_recheck() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-manager-start");
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let session = cli_manager(&core, &mut c, "agy", sign_in_steps())?;
    wait_for_auth(&core, &session);
    fs::write(core.root().join("proxy.sock.race"), "clear")?;
    c.send(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"hello"}),
    );
    login_before_recheck(&core)?;
    let reply = c.receive_with_timeout(QUICK);
    assert_eq!(
        reply.get("result"),
        Some(&Value::Null),
        "Retry the first agy input after login: {reply}"
    );
    assert_delivered(&core, &mut c, &session);
    Ok(())
}

fn send_during_sign_in(race: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-manager-start");
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let session = cli_manager(&core, &mut c, "agy", sign_in_steps())?;
    wait_for_auth(&core, &session);
    if race {
        fs::write(core.root().join("proxy.sock.race"), "")?;
    }
    c.send(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"hello"}),
    );
    if race {
        wait_for_marker(&core, "proxy.sock.blocked");
    }
    let early = c.try_receive(QUICK);
    assert!(early.is_none(), "{early:?}");
    assert_eq!(core.root().join("proxy.sock.blocked").exists(), race);
    fs::write(core.root().join("login"), "")?;
    let reply = c.receive();
    assert_eq!(reply.get("result"), Some(&Value::Null), "{reply}");
    assert_delivered(&core, &mut c, &session);
    Ok(())
}

fn assert_blocked_send(
    core: &HcSession,
    c: &mut Client,
    session: &Value,
    reason: &str,
) -> Result<()> {
    fs::write(core.root().join("proxy.sock.arm"), "blocked")?;
    c.send(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"hello"}),
    );
    let reply = c.receive_with_timeout(Duration::from_secs(2));
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("Manager terminal is blocked") && message.contains(reason),
        "{message}"
    );
    assert!(!core.root().join("proxy.sock.trace").exists());
    assert_no_submission(core, c, session);
    Ok(())
}

#[test]
fn agy_startup_auth_expires_without_submitting_input() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy_with_env(
        &core,
        "retry-input",
        &[("TROUPE_STARTUP_AUTH_GRACE_MS", "750")],
    );
    let session = cli_manager(&core, &mut c, "agy", sign_in_steps())?;
    wait_for_auth(&core, &session);
    let start = Instant::now();
    assert_blocked_send(&core, &mut c, &session, "Sign in required")?;
    assert!(start.elapsed() >= Duration::from_millis(400));
    wait_within(
        support::RPC_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["reason"] == "auth",
    );
    let confirmed = Instant::now();
    assert_blocked_send(&core, &mut c, &session, "Sign in required")?;
    assert!(confirmed.elapsed() < Duration::from_millis(500));
    Ok(())
}

#[test]
fn claude_startup_auth_rejects_input_without_a_grace_period() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    let session = cli_manager(&core, &mut c, "claude", sign_in_steps())?;
    wait_for_auth(&core, &session);
    assert_blocked_send(&core, &mut c, &session, "Sign in required")
}

#[test]
fn agy_runtime_permission_rejects_input_immediately() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    let session = cli_manager(
        &core,
        &mut c,
        "agy",
        json!([
            {"state":"working"},{"hook":"PreInvocation"},
            {"state":"blocked","kind":"permission","msg":"Allow read?"},{"await_file":"hold"}
        ]),
    )?;
    wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["reason"] == "permission",
    );
    assert_blocked_send(&core, &mut c, &session, "Allow read?")
}

#[test]
fn agy_retries_a_repeatedly_rejected_idle_send_only_once_at_startup() -> Result<()> {
    for (steps, turn, attempts) in [
        (json!([{"state":"idle"},{"await_file":"hold"}]), 0, 2),
        (
            json!([{"state":"working"},{"state":"idle"},{"await_file":"hold"}]),
            1,
            1,
        ),
    ] {
        let core = HcSession::start()?;
        install(&core)?;
        let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
        let session = cli_manager(&core, &mut c, "agy", steps)?;
        let addr = session["managerTerminal"]["hcTerminalId"].as_str().unwrap();
        let idle = wait_for(
            || add_panes::hc_get(&core, addr),
            |t| t["reported"] == true && t["status"]["state"] == "idle",
        );
        assert_eq!(idle["turn"], turn);
        let draft = attachments::upload(&mut c, &session, "retry.log", b"retry");
        let file = call(&mut c, "conversation.finishAttachment", draft);
        fs::write(core.root().join("proxy.sock.arm"), "blocked")?;
        let reply = quick_rpc(
            &mut c,
            "conversation.send",
            json!({"sessionId":session["id"],"text":"hello","attachmentIds":[file["id"]]}),
        );
        let refusals = fs::read_to_string(core.root().join("proxy.sock.refusals"))?;
        assert_eq!(
            refusals.lines().count(),
            attempts,
            "Only retry a cleared startup block once on turn zero"
        );
        assert_no_submission(&core, &mut c, &session);
        assert!(state_db(
            &core,
            "SELECT sent_entry_id IS NULL FROM conversation_attachments WHERE id=?1",
            file["id"].as_str().unwrap()
        ));
        assert_eq!(
            reply["error"]["message"],
            "Manager terminal is blocked (input required). Open the Manager terminal to resolve it."
        );
        assert_eq!(reply["error"]["code"], -32602);
    }
    Ok(())
}

#[test]
fn manager_permission_after_unsettled_input_stops_before_the_retry() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "retry-input");
    let session = cli_manager(
        &core,
        &mut c,
        "agy",
        json!([
            {"state":"idle"},{"await_file":"proxy.sock.trace"},
            {"state":"blocked","kind":"permission","msg":"Allow write?"},{"await_file":"hold"}
        ]),
    )?;
    fs::write(core.root().join("proxy.sock.arm"), "unsettled")?;
    fs::write(core.root().join("proxy.sock.hold"), "")?;
    c.send(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"hello"}),
    );
    wait_input_retry_check(&core);
    let addr = session["managerTerminal"]["hcTerminalId"].as_str().unwrap();
    wait_for(
        || add_panes::hc_get(&core, addr),
        |t| t["status"]["kind"] == "permission",
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let reply = c.receive_with_timeout(Duration::from_secs(2));
    assert!(!core.root().join("proxy.sock.retried").exists());
    assert_eq!(
        reply["error"]["message"],
        "Manager terminal is blocked (Allow write?). Open the Manager terminal to resolve it."
    );
    assert_eq!(reply["error"]["code"], -32602);
    assert_no_submission(&core, &mut c, &session);
    Ok(())
}

fn blocked_event(subscriber: &Client, id: &Value, reason: &str) -> Value {
    let deadline = Instant::now() + support::RPC_TIMEOUT;
    loop {
        let message =
            subscriber.receive_with_timeout(deadline.saturating_duration_since(Instant::now()));
        let event = &message["params"]["record"]["event"];
        let entity = &event["change"]["entity"];
        let session = &entity["value"];
        let activity = &session["managerState"]["activity"];
        if event["kind"] == "domainChanged"
            && entity["resource"] == "session"
            && session["id"] == *id
            && activity["kind"] == "blocked"
        {
            assert_eq!(activity["reason"], reason, "{event}");
            assert!(session["managerTerminal"].is_null(), "{event}");
            return session.clone();
        }
        assert!(
            Instant::now() < deadline,
            "Publish Blocked on Manager launch failure"
        );
    }
}

#[test]
fn rename_persists_and_competing_launches_are_rejected_during_startup() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-manager-start");
    let manager = setup(&mut c, &core, "", json!([]));
    let profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"alternative","cli":"claude","model":"fixture","flags":[]}),
    );
    let mut other = observer(&core);
    let session = held_start(&core, &mut c, &manager);
    let id = &session["id"];
    let renamed = quick_rpc(
        &mut other,
        "session.update",
        json!({"id":id,"config":{"name":"renamed"}}),
    );
    assert_eq!(renamed["result"]["name"], "renamed", "{renamed}");
    for (method, input) in [
        ("session.relaunch", json!({"id":id})),
        ("session.resume", json!({"id":id})),
        ("session.resumeAutomatic", json!({"id":id})),
        ("session.nextLevel", json!({"id":id})),
        (
            "cliProfile.switch",
            json!({"target":{"kind":"manager","sessionId":id},"profileId":profile["id"]}),
        ),
        (
            "worktree.create",
            json!({"sessionId":id,"name":"premature"}),
        ),
        (
            "conversation.send",
            json!({"sessionId":id,"text":"premature","mode":"steer"}),
        ),
    ] {
        let reply = quick_rpc(&mut other, method, input);
        assert_eq!(reply["error"]["code"], -32602, "{method}: {reply}");
        if method != "conversation.send" {
            assert!(
                reply["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("starting"),
                "{method} must identify Manager startup: {reply}"
            );
        }
    }
    assert_eq!(call(&mut c, "worktree.list", json!({})), json!([]));
    assert_eq!(
        call(&mut c, "session.get", json!({"id":id})),
        renamed["result"]
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let ready = c.wait_for_manager(session, MANAGER_LAUNCH_TIMEOUT);
    assert!(ready["managerTerminal"].is_object(), "{ready}");
    assert_eq!(ready["name"], "renamed");
    assert_eq!(ready["currentProfileId"], manager["config"]["cliOrder"][0]);
    Ok(())
}

enum SignIn {
    Transient,
    Confirmed,
    Race,
    Cleared,
    Steer,
}

#[test]
fn agy_startup_auth_defers_the_queue_until_idle() -> Result<()> {
    queued_sign_in(SignIn::Transient)
}

#[test]
fn agy_startup_auth_resumes_the_queue_after_confirmed_login_block() -> Result<()> {
    queued_sign_in(SignIn::Confirmed)
}

#[test]
fn agy_startup_auth_releases_the_claim_after_a_blocked_automatic_send() -> Result<()> {
    queued_sign_in(SignIn::Race)
}

#[test]
fn agy_keeps_the_queue_running_when_login_finishes_before_the_recheck() -> Result<()> {
    queued_sign_in(SignIn::Cleared)
}

#[test]
fn agy_startup_auth_waits_for_login_when_steering_a_paused_queue() -> Result<()> {
    queued_sign_in(SignIn::Steer)
}

fn queued_sign_in(scenario: SignIn) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let grace = if matches!(scenario, SignIn::Confirmed) {
        "3500"
    } else {
        "10000"
    };
    let (_proxy, _server, mut c) = control_through_proxy_with_env(
        &core,
        "hold-manager-start",
        &[("TROUPE_STARTUP_AUTH_GRACE_MS", grace)],
    );
    let manager = configure_manager(&core, &mut c, "agy", sign_in_steps())?;
    let session = held_start(&core, &mut c, &manager);
    let id = &session["id"];
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":id,"text":"hello"}),
    );
    match scenario {
        SignIn::Race => fs::write(core.root().join("proxy.sock.race"), "")?,
        SignIn::Cleared => fs::write(core.root().join("proxy.sock.race"), "clear")?,
        SignIn::Confirmed => fs::write(core.root().join("proxy.sock.hold-auth"), "")?,
        SignIn::Steer => {
            call(&mut c, "conversation.interrupt", json!({"sessionId":id}));
        }
        SignIn::Transient => {}
    }
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let launched = c.wait_for_manager(session.clone(), MANAGER_LAUNCH_TIMEOUT);
    wait_for_auth(&core, &launched);
    let get = |c: &mut Client| call(c, "session.get", json!({"id":id}));
    if matches!(scenario, SignIn::Cleared) {
        login_before_recheck(&core)?;
        wait_for_marker(&core, "proxy.sock.auth-checked");
        let after = wait_within(
            support::RPC_TIMEOUT,
            || get(&mut c),
            |s| s["queuePaused"] == true || s["queuedMessages"].is_null(),
        );
        assert_ne!(
            after["queuePaused"], true,
            "Release the claim and let the queue send again after login"
        );
        assert!(
            !core.root().join("proxy.sock.retried").exists(),
            "Defer automatic sends to the queue scheduler"
        );
        assert_delivered(&core, &mut c, &session);
        return Ok(());
    }
    if matches!(scenario, SignIn::Steer) {
        assert_eq!(get(&mut c)["queuePaused"], true);
        c.send("conversation.queueSteer", json!({"sessionId":id}));
        let early = c.try_receive(QUICK);
        assert!(early.is_none(), "{early:?}");
        fs::write(core.root().join("login"), "")?;
        let reply = c.receive();
        assert_eq!(reply.get("result"), Some(&Value::Null), "{reply}");
        assert_delivered(&core, &mut c, &session);
        assert!(get(&mut c)["queuedMessages"].is_null());
        return Ok(());
    }
    if matches!(scenario, SignIn::Confirmed) {
        wait_within(
            support::RPC_TIMEOUT,
            || get(&mut c),
            |s| s["managerState"]["activity"]["reason"] == "auth",
        );
        assert_ne!(get(&mut c)["queuePaused"], true);
        fs::write(core.root().join("proxy.sock.auth-release"), "")?;
    }
    if matches!(scenario, SignIn::Race) {
        wait_for_marker(&core, "proxy.sock.blocked");
    }
    wait_for_marker(&core, "proxy.sock.auth-checked");
    let queued = get(&mut c);
    assert_eq!(queued["queuedMessages"][0]["text"], "hello");
    assert_ne!(queued["queuePaused"], true);
    assert_no_submission(&core, &mut c, &session);
    assert!(state_db(
        &core,
        "SELECT armed AND NOT paused FROM conversation_queue_state WHERE session=?1",
        id.as_str().unwrap()
    ));
    fs::write(core.root().join("login"), "")?;
    wait_within(
        support::RPC_TIMEOUT,
        || get(&mut c),
        |s| s["queuedMessages"].is_null(),
    );
    assert_delivered(&core, &mut c, &session);
    Ok(())
}

#[test]
fn startup_delivers_the_builtin_skill_but_keeps_the_short_invocation_in_chat() -> Result<()> {
    for (cli, action) in [("claude", "init"), ("codex", "update"), ("agy", "init")] {
        check_config_invocation(cli, action)?;
    }
    Ok(())
}

fn check_config_invocation(cli: &str, action: &str) -> Result<()> {
    let marker = format!("in {action} mode.");
    let submit = if cli == "agy" {
        "PreInvocation"
    } else {
        "UserPromptSubmit"
    };
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-manager-start");
    let manager = configure_manager(
        &core,
        &mut c,
        cli,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},
            {"capture_input":"skill-wire","through":marker},{"user_from_input":"skill-wire"},
            {"state":"working"},{"hook":submit},{"assistant":"scan complete"},
            {"hook":"Stop"},{"state":"idle"},{"wait_input":true}
        ]),
    )?;
    let session = held_start(&core, &mut c, &manager);
    let text = format!("$troupe-config {action}");
    let reply = quick_rpc(
        &mut c,
        "conversation.send",
        json!({"sessionId":session["id"],"mode":"auto","text":text}),
    );
    assert_eq!(reply.get("result"), Some(&Value::Null), "{reply}");
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let entries = history_until(&mut c, &session, |entries| {
        entries
            .iter()
            .any(|e| e["content"]["text"] == "scan complete")
    });
    assert_eq!(
        contents(&entries),
        [said("user", &text), said("manager", "scan complete")]
    );
    let wire = fallback::capture(&core, "skill-wire");
    assert!(wire.contains("trp guide get troupe-config"), "{wire}");
    assert!(wire.contains(&marker), "{wire}");
    Ok(())
}

#[test]
fn startup_auto_and_queue_deliver_files_and_quotes_fifo_with_replies() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-manager-start");
    let manager = configure_manager(
        &core,
        &mut c,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},
            {"capture_input":"first-wire","through":"first.log]"},{"user_from_input":"first-wire"},
            {"state":"working"},{"hook":"UserPromptSubmit"},{"await_file":"finish-first"},
            {"assistant":"first response"},{"hook":"Stop"},{"state":"idle"},
            {"capture_input":"second-wire","through":"second.log]"},{"user_from_input":"second-wire"},
            {"state":"working"},{"hook":"UserPromptSubmit"},{"assistant":"second response"},
            {"hook":"Stop"},{"state":"idle"},{"wait_input":true}
        ]),
    )?;
    let session = held_start(&core, &mut c, &manager);
    let id = &session["id"];
    let mut expected = Vec::new();
    for (mode, text) in [("auto", "first"), ("queue", "second")] {
        let draft = attachments::upload(&mut c, &session, &format!("{text}.log"), text.as_bytes());
        let file = call(&mut c, "conversation.finishAttachment", draft);
        let quote = json!({"entryId":text,"author":"Manager","excerpt":format!("{text} quote")});
        let reply = quick_rpc(
            &mut c,
            "conversation.send",
            json!({"sessionId":id,"mode":mode,"text":text,"attachmentIds":[file["id"]],"quote":quote}),
        );
        assert_eq!(reply.get("result"), Some(&Value::Null), "{reply}");
        expected.push(json!({"kind":"user","text":text,"attachments":[file],"quote":quote}));
        expected.push(said("manager", &format!("{text} response")));
    }
    let queued = call(&mut c, "session.get", json!({"id":id}));
    let items = queued["queuedMessages"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_ne!(queued["queuePaused"], true);
    for (item, user) in items.iter().zip(expected.iter().step_by(2)) {
        for field in ["text", "attachments", "quote"] {
            assert_eq!(item[field], user[field]);
        }
    }
    assert!(state_db(
        &core,
        "SELECT EXISTS(SELECT 1 FROM conversation_queue_state WHERE session=?1 AND armed=1 AND paused=0)
         AND (SELECT count(*) FROM conversation_queue WHERE session=?1 AND submission_id IS NULL)=2
         AND (SELECT count(*) FROM conversation_attachments WHERE session=?1 AND queue_id IS NOT NULL AND sent_entry_id IS NULL)=2
         AND NOT EXISTS(SELECT 1 FROM conversation_entries WHERE session=?1)",
        id.as_str().unwrap(),
    ));
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let replying = session_state(&mut c, &session, "replying");
    assert_eq!(
        replying["queuedMessages"][0]["id"], items[1]["id"],
        "{replying}"
    );
    assert!(!core.root().join("second-wire").exists());
    fs::write(core.root().join("finish-first"), "")?;
    let entries = history_until(&mut c, &session, |entries| {
        entries
            .iter()
            .any(|e| e["content"]["text"] == "second response")
    });
    assert_eq!(contents(&entries), expected);
    for name in ["first", "second"] {
        let wire = fallback::capture(&core, &format!("{name}-wire"));
        assert!(
            wire.contains(&format!(
                "{name}\n\n> [Quote from Manager]\n> {name} quote\n[Attached file"
            )),
            "{wire}"
        );
        assert!(wire.contains(&format!("{name}.log]")), "{wire}");
    }
    let ready = session_state(&mut c, &session, "ready");
    assert!(ready["queuedMessages"].is_null(), "{ready}");
    Ok(())
}

fn late_terminal(method: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::create_dir(core.root().join("repo"))?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-manager-start");
    let manager = setup(&mut c, &core, "", json!([]));
    let mut other = observer(&core);
    let session = held_start(&core, &mut c, &manager);
    let id = &session["id"];
    let label = format!("troupe-session={}", id.as_str().unwrap());
    assert!(archive::terminals(&core, &label)?.is_empty());
    let reply = quick_rpc(&mut other, method, json!({"id":id}));
    assert!(reply.get("result").is_some(), "{method}: {reply}");
    let expected = if method == "session.archive" {
        assert_eq!(reply["result"]["phase"], "archived", "{reply}");
        json!([reply["result"]])
    } else {
        json!([])
    };
    assert_eq!(call(&mut c, "session.list", json!({})), expected);
    release_and_check_kill(&core, &label)?;
    assert_eq!(call(&mut c, "session.list", json!({})), expected);
    Ok(())
}

fn release_and_check_kill(core: &HcSession, label: &str) -> Result<()> {
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let killed = wait_for(
        || json!(fs::read_to_string(core.root().join("proxy.sock.killed")).ok()),
        Value::is_string,
    );
    assert_eq!(
        killed,
        fs::read_to_string(core.root().join("proxy.sock.launched"))?
    );
    wait_for(
        || json!(archive::terminals(core, label).unwrap()),
        |rows| {
            rows.as_array()
                .unwrap()
                .iter()
                .all(|t| t["state"] == "finished")
        },
    );
    Ok(())
}

#[test]
fn newer_generation_disowns_the_late_terminal_even_while_still_starting() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-manager-start");
    let manager = setup(&mut c, &core, "", json!([]));
    let session = held_start(&core, &mut c, &manager);
    let id = session["id"].as_str().unwrap();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let generation: i64 = db.query_row(
        "UPDATE doc_owners SET generation=generation+1
         WHERE kind='session' AND owner=? AND short=? AND generation>0 RETURNING generation",
        [id, session["managerShortId"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    release_and_check_kill(&core, &format!("troupe-session={id}"))?;
    assert_eq!(
        call(&mut c, "session.get", json!({"id":id})),
        session,
        "Stale Manager must preserve newer Session startup state"
    );
    let current: i64 = db.query_row(
        "SELECT generation FROM doc_owners WHERE kind='session' AND owner=?",
        [id],
        |r| r.get(0),
    )?;
    assert_eq!(current, generation);
    Ok(())
}

#[test]
fn delete_kills_the_late_terminal_without_reviving_the_session() -> Result<()> {
    late_terminal("session.delete")
}

#[test]
fn archive_kills_the_late_terminal_without_reopening_the_session() -> Result<()> {
    late_terminal("session.archive")
}

#[test]
fn cancelled_claude_role_reply_while_archive_has_removed_the_directory() -> Result<()> {
    cancelled_invocation("claude", "role", "session.archive")
}

#[test]
fn cancelled_claude_settings_write_after_delete_cleans_up_without_plugin_notices() -> Result<()> {
    cancelled_invocation("claude", "settings", "session.delete")
}

#[test]
fn cancelled_agy_role_write_after_archive_does_not_configure_or_register() -> Result<()> {
    cancelled_invocation("agy", "role", "session.archive")
}

#[test]
fn cancelled_agy_config_reply_after_delete_does_not_register_plugins() -> Result<()> {
    cancelled_invocation("agy", "config", "session.delete")
}

fn cancelled_invocation(cli: &str, stage: &str, method: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let mode = format!("cancelled-{cli}-{stage}");
    let (_proxy, _server, mut c) = control_through_proxy(&core, &mode);
    let manager = configure_manager(&core, &mut c, cli, json!([{"wait_input":true}]))?;
    call(
        &mut c,
        "plugin.create",
        json!({"name":"stdio","roles":{"kind":"all"},"auth":{"kind":"none"},
               "endpoint":{"kind":"stdio","command":"mcp","args":[]}}),
    );
    let machine = core_id(&core);
    for name in ["first", "second"] {
        let config = json!({"name":name,"roles":{"kind":"all"},
            "endpoint":{"kind":"stdio","command":"mcp","args":[]},
            "auth":{"kind":"pat","envNames":["SHARED_PAT"],
                    "credentialFiles":[{"machineId":machine,"path":format!("/missing/{name}")}]}});
        fs::write(
            core.root().join(format!("data/config/plugins/{name}.json")),
            json!({"id":format!("plugin:{name}"),"config":config}).to_string(),
        )?;
    }
    assert_eq!(
        call(&mut c, "plugin.list", json!({}))
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let mut closing = observer(&core);
    let session = create(&core, &mut c, &manager);
    let id = session["id"].as_str().unwrap();
    let dir = core
        .root()
        .join(c.project_runs("sample"))
        .join(id.trim_start_matches("session:"));
    let marker = |name: &str| core.root().join(format!("proxy.sock.{name}"));
    let stage_marker = |name: &str| {
        wait_for(
            || json!({"mode":mode,"marker":name,"value":fs::read_to_string(marker(name)).ok()}),
            |v| v["value"].is_string(),
        )["value"]
            .clone()
    };
    let step = stage_marker("trace");
    closing.send(method, json!({"id":id}));
    let during_close = mode == "cancelled-claude-role";
    if during_close {
        assert_eq!(stage_marker("removed"), json!(dir));
        assert!(!dir.exists());
        fs::write(marker("release"), "")?;
        assert_eq!(stage_marker("replied"), step);
        let snapshot = quick_rpc(&mut c, "session.get", json!({"id":id}));
        assert_eq!(snapshot["result"]["phase"], "draft", "{snapshot}");
        assert_eq!(
            snapshot["result"]["managerState"]["reason"], "startup",
            "{snapshot}"
        );
        wait_within(
            QUICK,
            || json!({"finished":marker("finished").exists(),"late":marker("late").exists()}),
            |v| v["finished"] == true || v["late"] == true,
        );
        fs::write(marker("commit"), "")?;
    }
    let reply = closing
        .try_receive(QUICK)
        .unwrap_or_else(|| panic!("{method} must return before {step} completes"));
    assert!(reply.get("result").is_some(), "{reply}");
    if method == "session.archive" {
        assert_eq!(reply["result"]["phase"], "archived", "{reply}");
    }
    if !during_close {
        assert!(!dir.exists(), "{method} must clean Session directory first");
        fs::write(marker("release"), "")?;
        assert_eq!(stage_marker("replied"), step);
    }
    stage_marker("finished");
    let late = fs::read_to_string(marker("late")).unwrap_or_default();
    assert!(
        state_db(
            &core,
            "SELECT NOT EXISTS(SELECT 1 FROM conversation_entries WHERE session=?1)",
            id
        ),
        "{method} left Plugin conflict messages after canceling {step}"
    );
    assert!(
        state_db(&core,
            "SELECT NOT EXISTS(SELECT 1 FROM events
             WHERE (json_extract(event,'$.kind')='conversationAppended' AND json_extract(event,'$.entry.sessionId')=?1)
                OR (json_extract(event,'$.kind')='notification' AND json_extract(event,'$.sessionId')=?1
                    AND json_extract(event,'$.reason.kind')='error'))", id),
        "{method} broadcast Plugin or error events after canceling {step}"
    );
    assert!(
        state_db(
            &core,
            "SELECT NOT EXISTS(SELECT 1 FROM agy_registrations WHERE machine=?1)",
            &machine
        ) && !core.root().join("agy-mcp-add.jsonl").exists(),
        "Canceled Manager must stop registering Agy Plugins"
    );
    assert!(
        late.is_empty(),
        "Skip {late} when {step} returns during {method} shutdown"
    );
    wait_for(
        || json!({"error":format!("{method} must clean directory recreated by late write after canceling {step}"),"dir":dir,"exists":dir.exists()}),
        |v| v["exists"] == false,
    );
    Ok(())
}

#[test]
fn blocked_launch_pauses_queue_until_successful_relaunch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-manager-start");
    let manager = configure_manager(
        &core,
        &mut c,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},
            {"capture_input":"retried","through":"keep queued"},{"user_from_input":"retried"},
            {"state":"working"},{"hook":"UserPromptSubmit"},{"assistant":"recovered"},
            {"hook":"Stop"},{"state":"idle"},{"wait_input":true}
        ]),
    )?;
    let session = held_start(&core, &mut c, &manager);
    let id = &session["id"];
    let mut subscriber = observer(&core);
    call(&mut subscriber, "events.resume", json!({}));
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":id,"text":"keep queued"}),
    );
    let queue = call(&mut c, "session.get", json!({"id":id}))["queuedMessages"].clone();
    assert_eq!(queue[0]["text"], "keep queued");
    fs::write(core.root().join("proxy.sock.reject"), "")?;
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let blocked = blocked_event(&subscriber, id, "error");
    assert_eq!(blocked["queuedMessages"], queue);
    let stored = call(&mut c, "session.get", json!({"id":id}));
    assert_eq!(stored["queuePaused"], true, "{stored}");
    assert_eq!(stored["queuedMessages"], queue);
    let relaunched = call(&mut c, "session.relaunch", json!({"id":id}));
    assert!(relaunched["managerTerminal"].is_object(), "{relaunched}");
    let entries = history_until(&mut c, &session, |entries| {
        entries.iter().any(|e| e["content"]["text"] == "recovered")
    });
    assert_eq!(
        contents(&entries),
        [said("user", "keep queued"), said("manager", "recovered")]
    );
    assert!(session_state(&mut c, &session, "ready")["queuedMessages"].is_null());
    Ok(())
}

#[test]
fn restart_marks_interrupted_startup_blocked_and_relaunchable() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (proxy, server, mut c) = control_through_proxy(&core, "hold-manager-start");
    let manager = setup(&mut c, &core, "", json!([]));
    let session = held_start(&core, &mut c, &manager);
    let id = &session["id"];
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":id,"text":"preserve me","mode":"queue"}),
    );
    drop(c);
    drop(server);
    drop(proxy);
    let (_server, mut c) = control(&core);
    let saved = call(&mut c, "session.get", json!({"id":id}));
    let activity = &saved["managerState"]["activity"];
    assert_eq!(activity["kind"], "blocked", "{saved}");
    assert!(
        activity["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("relaunch"))
    );
    assert_eq!(saved["queuePaused"], true);
    assert_eq!(saved["queuedMessages"][0]["text"], "preserve me");
    assert!(saved["managerTerminal"].is_null());
    assert_eq!(saved["conversationState"]["kind"], "stopped");
    let relaunched = call(&mut c, "session.relaunch", json!({"id":id}));
    assert!(relaunched["managerTerminal"].is_object(), "{relaunched}");
    Ok(())
}

#[test]
fn restart_cleans_an_unacknowledged_terminal_and_keeps_the_relaunch_live() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fallback::script(
        &core,
        "codex",
        json!([
            {"state":"idle"},{"run":["sh","-ec","touch \"$HOME/cli-started\""]},
            {"capture_input":"after-restart"},{"await_file":"stop-manager"}
        ]),
        0,
    )?;
    let (proxy, server, mut c) = control_through_proxy(&core, "hold-manager-reply");
    let manager = setup(&mut c, &core, "", json!([]));
    let session = create(&core, &mut c, &manager);
    let id = &session["id"];
    let label = format!("troupe-session={}", id.as_str().unwrap());
    let orphan = wait_for(
        || json!(fs::read_to_string(core.root().join("proxy.sock.trace")).ok()),
        Value::is_string,
    );
    wait_for(
        || json!(core.root().join("cli-started").is_file()),
        |v| v == true,
    );
    assert_eq!(call(&mut c, "session.get", json!({"id":id})), session);
    drop(c);
    drop(server);
    drop(proxy);
    assert_eq!(
        add_panes::hc_get(&core, orphan.as_str().unwrap())["state"],
        "live"
    );
    let (_server, mut c) = control(&core);
    let relaunched = call(&mut c, "session.relaunch", json!({"id":id}));
    let new_terminal = &relaunched["managerTerminal"]["hcTerminalId"];
    assert!(new_terminal.is_string(), "{relaunched}");
    assert_ne!(new_terminal, &orphan);
    wait_within(
        Duration::from_secs(12),
        || json!(archive::terminals(&core, &label).unwrap()),
        |rows| {
            let rows = rows.as_array().unwrap();
            rows.iter()
                .all(|t| t["address"] != orphan || t["state"] == "finished")
                && rows
                    .iter()
                    .any(|t| t["address"] == *new_terminal && t["state"] == "live")
        },
    );
    c.call(
        "conversation.send",
        json!({"sessionId":id,"text":"new Manager after restart"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_for(
        || json!(fs::read_to_string(core.root().join("after-restart")).ok()),
        |value| {
            value
                .as_str()
                .is_some_and(|wire| wire.trim() == "new Manager after restart")
        },
    );
    assert_eq!(
        add_panes::hc_get(&core, new_terminal.as_str().unwrap())["state"],
        "live"
    );
    assert_eq!(
        call(&mut c, "session.get", json!({"id":id}))["managerTerminal"],
        relaunched["managerTerminal"],
        "Clean only incomplete startup terminals after restart. Preserve relaunched Manager."
    );
    fs::write(core.root().join("stop-manager"), "")?;
    Ok(())
}

#[test]
fn logged_out_manager_publishes_auth_block_after_startup() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let machine = core_id(&core);
    add_panes::insert_ssh_machine(&db, &machine, "primary")?;
    add_panes::set_ssh_cli_health(
        &db,
        &machine,
        json!([{"cli":"codex","version":"0.170.0","login":"loggedOut","versionStatus":"supported"}]),
    )?;
    let manager = setup(&mut c, &core, "", json!([]));
    let mut subscriber = observer(&core);
    call(&mut subscriber, "events.resume", json!({}));
    let session = create(&core, &mut c, &manager);
    let blocked = blocked_event(&subscriber, &session["id"], "auth");
    assert_eq!(
        call(&mut c, "session.get", json!({"id":session["id"]})),
        blocked
    );
    Ok(())
}

#[test]
fn remote_checkout_and_skill_mount_allow_edits_and_messages() -> Result<()> {
    remote_start(false)
}

#[test]
fn deleting_during_skill_mount_does_not_recreate_the_remote_draft() -> Result<()> {
    remote_start(true)
}

fn remote_start(delete: bool) -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    let (_proxy, _server, mut c) = control_through_proxy(&primary, "hold-remote-start");
    let worker_id = core_id(&worker);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, &worker_id, "worker")?;
    let source = skill_source(primary.root(), &["review"], "locked")?;
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"Review","source":{"kind":"directory","path":source},"enabledSkills":["review"]}),
    );
    let profile = call(
        &mut c,
        "machineProfile.create",
        json!({"name":"Worker skills","skills":[{"packId":pack["id"],"skill":"review"}]}),
    );
    let _writable = Writable(worker.root().join(".local/share/troupe/skills"));
    call(
        &mut c,
        "machine.syncSkills",
        json!({"machineId":worker_id,"profileId":profile["id"]}),
    );
    role_repo(&primary, &[("baseline", "from primary")])?;
    let manager = setup(&mut c, &primary, "", json!([]));
    let remote = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Worker Claude","cli":"claude","model":"fixture","flags":[],"machineId":worker_id}),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([remote["id"]]);
    let manager = call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    fallback::script(
        &worker,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"worker-wire"},{"wait_input":true}]),
        0,
    )?;
    let session = create(&worker, &mut c, &manager);
    let stage = |c: &mut Client, name: &str| {
        let path = primary.root().join(format!("proxy.sock.{name}"));
        let value = wait_within(
            Duration::from_secs(20),
            || {
                let snapshot = call(c, "session.get", json!({"id":session["id"]}));
                assert_eq!(
                    snapshot["managerState"]["reason"], "startup",
                    "Manager exited startup before remote {name}: {snapshot}"
                );
                json!(fs::read_to_string(&path).ok())
            },
            Value::is_string,
        );
        std::path::PathBuf::from(value.as_str().unwrap())
    };
    let checkout = stage(&mut c, "checkout");
    let renamed = quick_rpc(
        &mut c,
        "session.update",
        json!({"id":session["id"],"config":{"name":"remote"}}),
    );
    assert_eq!(renamed["result"]["name"], "remote", "{renamed}");
    fs::write(primary.root().join("proxy.sock.checkout-release"), "")?;
    let mount = stage(&mut c, "mount");
    let reply = quick_rpc(
        &mut c,
        "conversation.send",
        json!({"sessionId":session["id"],"text":"queue on worker"}),
    );
    assert_eq!(reply.get("result"), Some(&Value::Null), "{reply}");
    let queued = call(&mut c, "session.get", json!({"id":session["id"]}));
    assert_eq!(queued["queuedMessages"][0]["text"], "queue on worker");
    assert!(queued["managerTerminal"].is_null());
    if delete {
        let removed = quick_rpc(&mut c, "session.delete", json!({"id":session["id"]}));
        assert!(removed.get("result").is_some(), "{removed}");
        fs::write(primary.root().join("proxy.sock.release"), "")?;
        wait_for(
            || json!(primary.root().join("proxy.sock.mounted").exists()),
            |v| v == true,
        );
        assert!(
            !checkout.parent().unwrap().exists(),
            "Late Skill mount must preserve deletion of remote Session directory"
        );
        assert_eq!(call(&mut c, "session.list", json!({})), json!([]));
        assert!(
            state_db(
                &primary,
                "SELECT NOT EXISTS(SELECT 1 FROM conversation_queue WHERE session=?1) AND NOT EXISTS(SELECT 1 FROM conversation_queue_state WHERE session=?1)",
                session["id"].as_str().unwrap()
            ),
            "Removing a starting Session must clear queue state"
        );
        return Ok(());
    }
    fs::write(primary.root().join("proxy.sock.release"), "")?;
    let ready = c.wait_for_manager(session, MANAGER_LAUNCH_TIMEOUT);
    assert_eq!(ready["managerTerminal"]["machineId"], worker_id, "{ready}");
    assert_eq!(ready["name"], "remote");
    assert_eq!(
        fs::read_to_string(checkout.join("baseline"))?,
        "from primary"
    );
    assert!(mount.join(".claude/skills/review/SKILL.md").is_file());
    assert_eq!(
        fallback::capture(&worker, "worker-wire").trim(),
        "queue on worker"
    );
    Ok(())
}
