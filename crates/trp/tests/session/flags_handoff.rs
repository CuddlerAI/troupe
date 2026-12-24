use super::fallback::{capture, launched_with, script};
use super::handoff::{named_file, wait_handoff_text};
use super::*;

fn session_dir(c: &Client, core: &HcSession, session: &Value) -> std::path::PathBuf {
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    core.root().join(c.project_runs("sample")).join(number)
}

fn launch_argv(core: &HcSession, name: &str) -> Vec<String> {
    let launch: Value = serde_json::from_str(&capture(core, name)).unwrap();
    launch["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap().to_owned())
        .collect()
}

fn assert_has_flag_pair(argv: &[String], flag: &str, value: &str) {
    assert!(
        argv.windows(2)
            .any(|pair| pair[0] == flag && pair[1] == value),
        "expected {flag} {value} in argv: {argv:?}"
    );
}

fn assert_no_resume(argv: &[String]) {
    assert!(
        !argv.iter().any(|arg| arg == "resume" || arg == "--resume"),
        "expected fresh launch without resume in argv: {argv:?}"
    );
}

fn role_fixture(
    core: &HcSession,
    c: &mut Client,
    manager_cli: &str,
    role: &str,
    specs: &[(&str, &str, &str, Option<&str>, Value)],
) -> Result<(Value, Vec<Value>)> {
    role_repo(core, &[])?;
    let manager_profile = call(
        c,
        "cliProfile.create",
        json!({"name":"manager","cli":manager_cli,"model":"manager-fixture","flags":[]}),
    );
    let profiles: Vec<Value> = specs
        .iter()
        .map(|(name, cli, model, reasoning, flags)| {
            let mut input = json!({"name":name,"cli":cli,"model":model,"flags":flags});
            if let Some(level) = reasoning {
                input["reasoning"] = json!(level);
            }
            call(c, "cliProfile.create", input)
        })
        .collect();
    let ids: Vec<&Value> = profiles.iter().map(|p| &p["id"]).collect();
    let machine = core_id(core);
    let project = call(
        c,
        "project.create",
        json!({
            "name":"sample","repository":"repo","integrationBranch":"integration","hostingUrl":"",
            "worktreeRoot":core.root().join("work trees"),
            "repositories":[{"machineId":machine,"path":core.root().join("repo")}],
            "primaryMachineId":machine,"rules":"","prepareCommand":""
        }),
    );
    let team = call(
        c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"FlagsTeam","roles":[
            {"roleId":role,"count":1,"cliOrder":ids,"overrides":"","skills":[]}
        ]}}),
    );
    let manager = call(
        c,
        "manager.create",
        json!({"projectId":project["id"],"config":{
            "name":"manager","scope":"","defaultTeamId":team["id"],
            "cliOrder":[manager_profile["id"]],"handbook":""
        }}),
    );
    let session = c.call(
        "session.create",
        json!({"name":"flags-handoff","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    fs::write(
        session_dir(c, core, &session).join("task.md"),
        "Flags handoff task",
    )?;
    call(
        c,
        "worktree.create",
        json!({"name":"flags-handoff","sessionId":session["id"]}),
    );
    Ok((session, profiles))
}

fn manager_fixture(
    core: &HcSession,
    c: &mut Client,
    specs: &[(&str, &str, &str, Value)],
) -> Result<(Value, Vec<Value>)> {
    role_repo(core, &[])?;
    let profiles: Vec<Value> = specs
        .iter()
        .map(|(name, cli, model, flags)| {
            call(
                c,
                "cliProfile.create",
                json!({"name":name,"cli":cli,"model":model,"flags":flags}),
            )
        })
        .collect();
    let ids: Vec<&Value> = profiles.iter().map(|p| &p["id"]).collect();
    let machine = core_id(core);
    let project = call(
        c,
        "project.create",
        json!({
            "name":"sample","repository":"repo","integrationBranch":"integration","hostingUrl":"",
            "worktreeRoot":core.root().join("work trees"),
            "repositories":[{"machineId":machine,"path":core.root().join("repo")}],
            "primaryMachineId":machine,"rules":"","prepareCommand":""
        }),
    );
    let team = call(
        c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"ManagerFlags","roles":[]}}),
    );
    let manager = call(
        c,
        "manager.create",
        json!({"projectId":project["id"],"config":{
            "name":"manager","scope":"","defaultTeamId":team["id"],
            "cliOrder":ids,"handbook":""
        }}),
    );
    let session = c.call(
        "session.create",
        json!({"name":"manager-flags","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    Ok((session, profiles))
}

fn has_handoff_divider(c: &mut Client, session_id: &Value) -> bool {
    let page = call(
        c,
        "conversation.read",
        json!({"sessionId":session_id,"limit":200}),
    );
    page["entries"].as_array().unwrap().iter().any(|entry| {
        entry["content"]["kind"] == "divider" && entry["content"]["reason"] == "handoff"
    })
}

#[test]
fn role_pane_flags_switch_triggers_handoff_without_resume() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(&core, "claude", json!([{"wait_input":true}]), 0)?;
    script(
        &core,
        "codex",
        json!([
            {"capture_launch":"first-launch"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"initial-input"},
            {"state":"working"},
            {"await_file":"first-idle"},
            {"state":"idle"},
            {"capture_input":"handoff-ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/handoff-ask"); trp report 'Role switched flags cleanly' --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (_session, profiles) = role_fixture(
        &core,
        &mut c,
        "claude",
        "role:rd",
        &[
            ("codex-default", "codex", "gpt-test", None, json!([])),
            (
                "codex-custom",
                "codex",
                "gpt-test",
                None,
                json!(["-p", "custom"]),
            ),
        ],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    let old_id = pane["currentCliSession"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(capture(&core, "initial-input").contains("task.md"));
    fs::write(core.root().join("first-idle"), "")?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "idle",
    );

    script(
        &core,
        "codex",
        json!([
            {"capture_launch":"second-launch"},
            {"state":"idle"},
            {"capture_input":"second-input"},
            {"state":"working"},
            {"hook":"SessionStart"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));

    let argv = launch_argv(&core, "second-launch");
    assert_has_flag_pair(&argv, "-p", "custom");
    assert_no_resume(&argv);

    let message = capture(&core, "second-input");
    assert!(
        message.contains("/handoff-"),
        "expected handoff prompt: {message}"
    );
    let path = named_file(&message);
    wait_handoff_text(&path, "role handoff note", |text| {
        text.ends_with("## Handoff note\n\nRole switched flags cleanly\n")
    });
    assert!(
        core.root().join("handoff-ask").exists(),
        "expected old CLI to be asked for a handoff note"
    );

    let updated = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| {
            p["currentProfileId"] == profiles[1]["id"]
                && p["currentCliSession"]["sessionId"].as_str() != Some(old_id.as_str())
        },
    );
    assert_ne!(updated["terminal"], pane["terminal"]);
    assert_eq!(
        updated["currentCliSession"]["flags"],
        json!(["-p", "custom"]),
        "{updated}"
    );
    assert_eq!(
        updated["handoffHistory"],
        json!([{"cli":"codex","sessionId":old_id}]),
        "{updated}"
    );
    Ok(())
}

#[test]
fn legacy_stuck_role_pane_relaunch_self_heals_with_handoff_and_no_resume() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(&core, "claude", json!([{"wait_input":true}]), 0)?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"initial-input"},
            {"state":"working"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (server, mut c) = control(&core);
    let (_session, profiles) = role_fixture(
        &core,
        &mut c,
        "claude",
        "role:rd",
        &[
            ("codex-default", "codex", "gpt-test", None, json!([])),
            (
                "codex-custom",
                "codex",
                "gpt-test",
                None,
                json!(["-p", "custom"]),
            ),
        ],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    assert!(capture(&core, "initial-input").contains("task.md"));
    let pane_id = pane["id"].as_str().unwrap().to_owned();
    let old_id = pane["currentCliSession"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let old_tid = pane["terminal"]["hcTerminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(c);
    drop(server);

    let _ = core.hc().args(["kill", &old_tid]).output()?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let blocked = json!({
        "kind": "known",
        "activity": {
            "kind": "blocked",
            "reason": "error",
            "message": "Launch failed twice at this level",
            "actions": ["relaunch"],
            "quotaExhausted": null
        }
    });
    let legacy_session = json!({"cli": "codex", "sessionId": old_id});
    db.execute(
        "UPDATE runtime_entities
         SET value = json_set(value, '$.currentProfileId', ?1, '$.terminal', json('null'),
             '$.currentCliSession', json(?2), '$.state', json(?3))
         WHERE id = ?4",
        rusqlite::params![
            profiles[1]["id"].as_str().unwrap(),
            legacy_session.to_string(),
            blocked.to_string(),
            pane_id
        ],
    )?;
    db.execute(
        "UPDATE pane_launches SET profile_index = 1, delivery = 'failed', resume = 0 WHERE pane = ?",
        [&pane_id],
    )?;
    db.execute("DELETE FROM handoffs WHERE owner = ?", [&pane_id])?;
    drop(db);

    script(
        &core,
        "codex",
        json!([
            {"capture_launch":"relaunch-argv"},
            {"state":"idle"},
            {"capture_input":"relaunch-input"},
            {"state":"working"},
            {"hook":"SessionStart"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    call(&mut c, "pane.relaunch", json!({"id":pane_id}));

    let argv = launch_argv(&core, "relaunch-argv");
    assert_has_flag_pair(&argv, "-p", "custom");
    assert_no_resume(&argv);

    let message = capture(&core, "relaunch-input");
    assert!(
        message.contains("/handoff-"),
        "expected legacy stuck relaunch to deliver a handoff file instead of booting fresh: {message}"
    );
    let path = named_file(&message);
    wait_handoff_text(&path, "legacy relaunch handoff note", |text| {
        text.contains("Previous CLI left no note")
    });

    let updated = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane_id})),
        |p| p["currentCliSession"]["sessionId"].as_str() != Some(old_id.as_str()),
    );
    assert_eq!(updated["currentProfileId"], profiles[1]["id"]);
    assert_eq!(
        updated["currentCliSession"]["flags"],
        json!(["-p", "custom"]),
        "{updated}"
    );
    assert_eq!(
        updated["handoffHistory"],
        json!([{"cli":"codex","sessionId":old_id}]),
        "{updated}"
    );
    Ok(())
}

#[test]
fn same_flags_codex_keeps_hot_switch_and_resume_behavior() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(&core, "claude", json!([{"wait_input":true}]), 0)?;
    script(
        &core,
        "codex",
        json!([
            {"capture_launch":"first-launch"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"initial-input"},
            {"state":"working"},
            {"await_file":"go-idle"},
            {"state":"idle"},
            {"capture_input":"model-command"},
            {"run":["echo","Model changed to codex-b high for this session only"]},
            {"hook":"UserPromptSubmit","fields":{"model":"codex-b"}},
            {"await_file":"crash"}
        ]),
        3,
    )?;
    let (_server, mut c) = control(&core);
    let (_session, profiles) = role_fixture(
        &core,
        &mut c,
        "claude",
        "role:rd",
        &[
            (
                "codex-custom-a",
                "codex",
                "codex-a",
                Some("medium"),
                json!(["-p", "custom"]),
            ),
            (
                "codex-custom-b",
                "codex",
                "codex-b",
                Some("high"),
                json!(["-p", "custom"]),
            ),
        ],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    let old_id = pane["currentCliSession"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(capture(&core, "initial-input").contains("task.md"));
    let first_argv = launch_argv(&core, "first-launch");
    assert_has_flag_pair(&first_argv, "-p", "custom");
    assert_no_resume(&first_argv);
    assert_eq!(
        pane["currentCliSession"]["flags"],
        json!(["-p", "custom"]),
        "{pane}"
    );

    fs::write(core.root().join("go-idle"), "")?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "idle",
    );

    let switched = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        capture(&core, "model-command").trim(),
        "/model codex-b --reasoning=high"
    );
    assert_eq!(switched["terminal"], pane["terminal"]);
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
    assert_eq!(switched["handoffHistory"], json!([]));

    script(
        &core,
        "codex",
        json!([
            {"capture_launch":"resumed-launch"},
            {"state":"idle"},
            {"capture_input":"resumed-input"},
            {"state":"working"},
            {"hook":"SessionStart","fields":{"session_id":old_id,"source":"resume"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    fs::write(core.root().join("crash"), "")?;

    let resumed_argv = launch_argv(&core, "resumed-launch");
    assert_has_flag_pair(&resumed_argv, "resume", &old_id);
    assert_has_flag_pair(&resumed_argv, "-p", "custom");
    assert_has_flag_pair(&resumed_argv, "-m", "codex-b");
    let continuation = capture(&core, "resumed-input");
    assert!(
        continuation.contains("Resume where you left off"),
        "expected resume prompt for same-flags recovery: {continuation}"
    );
    assert!(!continuation.contains("/handoff-"), "{continuation}");

    let recovered = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["terminal"].is_object() && p["terminal"] != pane["terminal"],
    );
    assert_eq!(recovered["currentProfileId"], profiles[1]["id"]);
    assert_eq!(
        recovered["currentCliSession"],
        json!({"cli":"codex","sessionId":old_id,"flags":["-p","custom"]}),
        "{recovered}"
    );
    assert_eq!(recovered["handoffHistory"], json!([]));
    Ok(())
}

#[test]
fn manager_live_flags_switch_asks_for_handoff_without_resume_and_records_divider() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "codex",
        json!([
            {"capture_launch":"manager-first-launch"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"state":"working"},
            {"capture_input":"manager-ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/manager-ask"); trp report 'Manager switched flags cleanly' --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, profiles) = manager_fixture(
        &core,
        &mut c,
        &[
            ("codex-default", "codex", "mgr-codex", json!([])),
            (
                "codex-custom",
                "codex",
                "mgr-codex",
                json!(["-p", "custom"]),
            ),
        ],
    )?;
    let id = &session["id"];
    let live = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| {
            s["managerState"]["activity"]["kind"] == "working"
                && s["cliSessions"][0]["sessionId"].is_string()
        },
    );
    let old_id = live["cliSessions"][0]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();

    script(
        &core,
        "codex",
        json!([
            {"capture_launch":"manager-second-launch"},
            {"state":"idle"},
            {"capture_input":"manager-handoff","through":"</troupe>"},
            {"state":"working"},
            {"hook":"SessionStart"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    call(&mut c, "session.nextLevel", json!({"id":id}));

    let argv = launch_argv(&core, "manager-second-launch");
    assert_has_flag_pair(&argv, "-p", "custom");
    assert_no_resume(&argv);

    let message = capture(&core, "manager-handoff");
    assert!(
        message.contains("/handoff-"),
        "expected handoff prompt: {message}"
    );
    let path = named_file(&message);
    assert!(
        core.root().join("manager-ask").exists(),
        "expected ask_manager to request a handoff note before stopping old Manager"
    );
    wait_handoff_text(&path, "manager handoff note", |text| {
        text.ends_with("## Handoff note\n\nManager switched flags cleanly\n")
    });

    let switched = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| {
            s["currentProfileId"] == profiles[1]["id"]
                && s["cliSessions"]
                    .as_array()
                    .is_some_and(|chain| chain.len() == 2)
        },
    );
    assert_eq!(
        switched["cliSessions"][0],
        json!({"cli":"codex","sessionId":old_id}),
        "{switched}"
    );
    assert_eq!(
        switched["cliSessions"][1]["flags"],
        json!(["-p", "custom"]),
        "{switched}"
    );
    assert!(
        has_handoff_divider(&mut c, id),
        "expected Divider::Handoff in manager transcript"
    );
    Ok(())
}

#[test]
fn manager_stopped_switch_and_legacy_relaunch_across_flags_handoff_without_resume() -> Result<()> {
    for use_relaunch in [false, true] {
        let core = HcSession::start()?;
        install(&core)?;
        script(
            &core,
            "codex",
            json!([
                {"state":"idle"},
                {"hook":"SessionStart"},
                {"await_file":"hold"}
            ]),
            0,
        )?;
        let (server, mut c) = control(&core);
        let (session, profiles) = manager_fixture(
            &core,
            &mut c,
            &[
                ("codex-default", "codex", "mgr-codex", json!([])),
                (
                    "codex-custom",
                    "codex",
                    "mgr-codex",
                    json!(["-p", "custom"]),
                ),
            ],
        )?;
        let id = session["id"].as_str().unwrap().to_owned();
        let live = wait_within(
            MANAGER_LAUNCH_TIMEOUT,
            || call(&mut c, "session.get", json!({"id":id})),
            |s| s["cliSessions"][0]["sessionId"].is_string(),
        );
        let old_id = live["cliSessions"][0]["sessionId"]
            .as_str()
            .unwrap()
            .to_owned();
        let old_tid = live["managerTerminal"]["hcTerminalId"]
            .as_str()
            .unwrap()
            .to_owned();
        drop(c);
        drop(server);

        let _ = core.hc().args(["kill", &old_tid]).output()?;
        let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
        let blocked = json!({
            "kind": "known",
            "activity": {
                "kind": "blocked",
                "reason": "error",
                "message": "Manager stopped",
                "actions": ["relaunch"],
                "quotaExhausted": null
            }
        });
        let legacy_chain = json!([{"cli":"codex","sessionId":old_id}]);
        let target_profile = if use_relaunch {
            profiles[1]["id"].as_str().unwrap()
        } else {
            profiles[0]["id"].as_str().unwrap()
        };
        db.execute(
            "UPDATE runtime_entities
             SET value = json_set(value, '$.currentProfileId', ?1, '$.managerTerminal', json('null'),
                 '$.cliSessions', json(?2), '$.managerState', json(?3))
             WHERE id = ?4",
            rusqlite::params![
                target_profile,
                legacy_chain.to_string(),
                blocked.to_string(),
                id
            ],
        )?;
        db.execute("DELETE FROM handoffs WHERE owner = ?", [&id])?;
        drop(db);

        script(
            &core,
            "codex",
            json!([
                {"capture_launch":"restarted-manager"},
                {"state":"idle"},
                {"hook":"SessionStart"},
                {"capture_input":"restarted-handoff","through":"</troupe>"},
                {"state":"working"},
                {"state":"idle"},
                {"await_file":"hold"}
            ]),
            0,
        )?;
        let (_server, mut c) = control(&core);
        if use_relaunch {
            c.call("session.relaunch", json!({"id":id}), MANAGER_LAUNCH_TIMEOUT);
        } else {
            c.call(
                "cliProfile.switch",
                json!({"target":{"kind":"manager","sessionId":id},"profileId":profiles[1]["id"]}),
                MANAGER_LAUNCH_TIMEOUT,
            );
        }

        let argv = launch_argv(&core, "restarted-manager");
        assert_has_flag_pair(&argv, "-p", "custom");
        assert_no_resume(&argv);

        let updated = wait_within(
            MANAGER_LAUNCH_TIMEOUT,
            || call(&mut c, "session.get", json!({"id":id})),
            |s| {
                s["currentProfileId"] == profiles[1]["id"]
                    && s["cliSessions"]
                        .as_array()
                        .is_some_and(|chain| chain.len() == 2)
            },
        );
        assert_eq!(
            updated["cliSessions"][1]["flags"],
            json!(["-p", "custom"]),
            "use_relaunch={use_relaunch} {updated}"
        );
        assert!(
            has_handoff_divider(&mut c, &json!(id)),
            "use_relaunch={use_relaunch}: expected Divider::Handoff in manager transcript"
        );
        let message = capture(&core, "restarted-handoff");
        assert!(
            message.contains("/handoff-"),
            "use_relaunch={use_relaunch}: expected handoff prompt: {message}"
        );
        let recovered = wait_within(
            MANAGER_LAUNCH_TIMEOUT,
            || call(&mut c, "session.get", json!({"id":id})),
            |s| s["managerState"]["activity"]["kind"] == "idle",
        );
        assert_eq!(
            recovered["managerState"]["activity"]["kind"], "idle",
            "use_relaunch={use_relaunch} {recovered}"
        );
    }
    Ok(())
}

#[test]
fn quota_flags_switch_triggers_handoff_immediately_without_pending_hot_switch_or_resume()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(&core, "codex", json!([{"wait_input":true}]), 0)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"initial"},
            {"state":"working"},
            {"await_file":"limit"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":"You've hit your Opus limit"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (_session, profiles) = role_fixture(
        &core,
        &mut c,
        "codex",
        "role:reviewer",
        &[
            ("claude-opus", "claude", "level-opus", None, json!([])),
            (
                "claude-sonnet-alt",
                "claude",
                "level-sonnet",
                None,
                json!(["--alt"]),
            ),
        ],
    )?;
    capture(&core, "initial");
    let before = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["state"]["activity"]["kind"] == "working"
                && v[0]["currentCliSession"]["sessionId"].is_string()
        },
    )[0]
    .clone();
    let old_id = before["currentCliSession"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();

    script(
        &core,
        "claude",
        json!([
            {"capture_launch":"quota-next-launch"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"quota-next-input"},
            {"state":"working"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    fs::write(core.root().join("limit"), "")?;

    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let next_launch = core.root().join("quota-next-launch");
    wait_until(
        "quota switch either queues pending hot-switch or launches next profile",
        || {
            let pending: Option<i64> = db
                .query_row(
                    "SELECT pending_level FROM pane_launches WHERE pane=?",
                    [before["id"].as_str()],
                    |r| r.get(0),
                )
                .unwrap_or(None);
            pending.is_some() || next_launch.exists()
        },
    );
    let pending: (Option<i64>, Option<String>) = db.query_row(
        "SELECT pending_level, pending_cause FROM pane_launches WHERE pane=?",
        [before["id"].as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(
        pending,
        (None, None),
        "different-flags quota switch must not enqueue pending hot-switch"
    );

    launched_with(&core, "quota-next-launch", "--model", "level-sonnet");
    let argv = launch_argv(&core, "quota-next-launch");
    assert!(
        argv.iter().any(|arg| arg == "--alt"),
        "expected --alt flag in argv: {argv:?}"
    );
    assert_no_resume(&argv);

    let message = capture(&core, "quota-next-input");
    assert!(
        message.contains("/handoff-"),
        "expected handoff prompt: {message}"
    );
    let path = named_file(&message);
    wait_handoff_text(&path, "quota handoff note", |text| {
        text.ends_with("## Handoff note\n\nPrevious CLI left no note\n")
    });

    let updated = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":before["id"]})),
        |p| {
            p["currentProfileId"] == profiles[1]["id"]
                && p["currentCliSession"]["sessionId"].as_str() != Some(old_id.as_str())
        },
    );
    assert_ne!(updated["terminal"], before["terminal"]);
    assert_eq!(updated["currentCliSession"]["flags"], json!(["--alt"]));
    assert_eq!(
        updated["handoffHistory"],
        json!([{"cli":"claude","sessionId":old_id}])
    );
    Ok(())
}
