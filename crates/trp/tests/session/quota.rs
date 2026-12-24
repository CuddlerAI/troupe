use super::fallback::{capture, launched_with, script};
use super::*;

pub(super) fn levels(
    core: &HcSession,
    c: &mut Client,
    order: &[(&str, &str)],
) -> Result<Vec<Value>> {
    levels_for_role(core, c, order, "role:reviewer")
}

pub(super) fn levels_for_role(
    core: &HcSession,
    c: &mut Client,
    order: &[(&str, &str)],
    role: &str,
) -> Result<Vec<Value>> {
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
        json!({"projectId":manager["projectId"],"config":{"name":"levels","roles":[{"roleId":role,"count":1,
        "cliOrder":ids,"overrides":"","skills":[]}]}}),
    );
    let session = call(
        c,
        "session.create",
        json!({"name":"quota","managerId":manager["id"],"teamId":team["id"]}),
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    fs::write(
        core.root()
            .join(c.project_runs("sample"))
            .join(number)
            .join("task.md"),
        "quota",
    )?;
    call(
        c,
        "worktree.create",
        json!({"name":"quota","sessionId":session["id"]}),
    );
    Ok(profiles)
}

fn manager_levels(
    core: &HcSession,
    c: &mut Client,
    order: &[(&str, &str)],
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
    let ids: Vec<&Value> = profiles.iter().map(|profile| &profile["id"]).collect();
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!(ids);
    let manager = call(
        c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    let session = c.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"manager-quota"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    Ok((session, profiles))
}

fn first_pane(c: &mut Client) -> Value {
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(c, "pane.list", json!({})),
        |v| v[0]["currentCliSession"]["sessionId"].is_string() || v[0]["terminal"].is_object(),
    )[0]
    .clone()
}

fn quota_rows(db: &rusqlite::Connection) -> Result<Vec<Value>> {
    let mut stmt = db.prepare(
        "SELECT machine,cli,scope,until_ms-CAST(unixepoch('subsec')*1000 AS INTEGER),resets_ms FROM cli_quota",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(json!({"machine":r.get::<_,String>(0)?,"cli":r.get::<_,String>(1)?,
                "scope":r.get::<_,String>(2)?,"remaining":r.get::<_,i64>(3)?,"resets":r.get::<_,Option<i64>>(4)?}))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

const CLAUDE_LIMIT: &str = "You've hit your session limit · resets 3pm";

#[test]
fn manager_crash_automatically_moves_to_the_next_machine() -> Result<()> {
    manager_crash_on_primary(false)
}

#[test]
fn pinned_manager_stays_after_quota_and_crash_until_resume_automatic() -> Result<()> {
    manager_crash_on_primary(true)
}

fn manager_crash_on_primary(pinned: bool) -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    let mut source = vec![json!({"state":"idle"}), json!({"hook":"SessionStart"})];
    if pinned {
        source.extend([json!({"await_file":"quota"}),json!({"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":CLAUDE_LIMIT}})]);
    }
    source.push(json!({"await_file":"crash"}));
    script(&primary, "claude", json!(source), 3)?;
    script(
        &worker,
        "claude",
        json!([
            {"capture_launch":"remote-manager"},{"state":"idle"},{"hook":"SessionStart"},
            {"capture_input":"handoff"},{"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&primary);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let primary_id = core_id(&primary);
    let worker_id = core_id(&worker);
    add_panes::insert_ssh_machine(&db, &primary_id, "primary")?;
    add_panes::insert_ssh_machine(&db, &worker_id, "worker")?;
    let manager = setup(&mut c, &primary, "", json!([]));
    let profiles: Vec<_> = [(&primary_id, "source"), (&worker_id, "fallback")]
        .into_iter()
        .map(|(machine, model)| {
            call(
                &mut c,
                "cliProfile.create",
                json!({"name":model,"cli":"claude","model":model,"flags":[],"machineId":machine}),
            )
        })
        .collect();
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([profiles[0]["id"], profiles[1]["id"]]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    let session = c.call(
        "session.create",
        json!({"name":"crash","managerId":manager["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let id = &session["id"];
    let request = json!({"id":id});
    let live = wait_for(
        || call(&mut c, "session.get", request.clone()),
        |s| s["cliSessions"][0]["cli"] == "claude" && s["managerTerminal"].is_object(),
    );
    if pinned {
        call(
            &mut c,
            "cliProfile.switch",
            json!({"target":{"kind":"manager","sessionId":id},"profileId":profiles[0]["id"]}),
        );
        fs::write(primary.root().join("quota"), "")?;
        wait_until("manual Manager quota is recorded", || {
            quota_rows(&db).unwrap().len() == 1
        });
        let current = call(&mut c, "session.get", request.clone());
        assert_eq!(current["currentProfileId"], profiles[0]["id"]);
        assert_eq!(current["manualProfileId"], profiles[0]["id"]);
        assert_eq!(current["managerTerminal"], live["managerTerminal"]);
    }
    fs::write(primary.root().join("crash"), "")?;
    if pinned {
        let stopped = wait_for(
            || call(&mut c, "session.get", request.clone()),
            |s| {
                s["managerTerminal"].is_null() && s["managerState"]["activity"]["kind"] == "blocked"
            },
        );
        assert_eq!(stopped["manualProfileId"], profiles[0]["id"]);
        assert_eq!(stopped["currentProfileId"], profiles[0]["id"]);
        assert!(!worker.root().join("remote-manager").exists());
        c.call(
            "session.resumeAutomatic",
            request.clone(),
            MANAGER_LAUNCH_TIMEOUT,
        );
    }
    let remote = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", request.clone()),
        |s| {
            s["managerTerminal"]["machineId"] == worker_id
                && s["cliSessions"]
                    .as_array()
                    .is_some_and(|chain| chain.len() == 2)
        },
    );
    assert_eq!(remote["currentProfileId"], profiles[1]["id"]);
    assert!(remote["manualProfileId"].is_null());
    assert!(worker.root().join("remote-manager").exists());
    Ok(())
}

#[test]
fn quota_manager_stop_failure_switches_cli_and_holds_notice() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"manager-initial"},
            {"state":"working"},
            {"await_file":"limit"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","error_details":"429 Too Many Requests","last_assistant_message":CLAUDE_LIMIT}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "codex",
        json!([
            {"capture_launch":"manager-launch"},
            {"state":"idle"},
            {"capture_input":"manager-handoff","through":"</troupe>"},
            {"state":"working"},
            {"hook":"SessionStart"},
            {"state":"idle"},
            {"capture_input":"manager-notices","through":"</hc>"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, profiles) = manager_levels(
        &core,
        &mut c,
        &[("claude", "manager-claude"), ("codex", "manager-codex")],
    )?;
    c.call(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"Started"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_until("the Manager received its first prompt", || {
        core.root().join("manager-initial").exists()
    });
    wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |current| current["managerState"]["activity"]["kind"] == "working",
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT INTO manager_queue(sequence,session,event,message,report)
         SELECT coalesce(max(sequence),0)+1000,?,'{}','reviewer Waiting for user input',0 FROM events",
        [session["id"].as_str().unwrap()],
    )?;
    let data = core.root().join("data");
    let id = session["id"].as_str().unwrap();
    assert!(
        core.command(TRP)
            .arg("send-manager-notice")
            .arg(&data)
            .arg(id)
            .status()?
            .success()
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM manager_queue WHERE session=?",
            [id],
            |r| r.get::<_, u32>(0)
        )?,
        1,
        "a working Manager must leave the pending notice for the handoff"
    );
    let old_terminal = call(&mut c, "session.get", json!({"id":session["id"]}))["managerTerminal"]
        ["hcTerminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut observer = Client::connect(&core.root().join("data"));
    observer.handshake("manager-quota", None);
    call(&mut observer, "events.resume", json!({}));
    fs::write(core.root().join("limit"), "")?;
    let mut saw_limit = false;
    let deadline = std::time::Instant::now() + MANAGER_LAUNCH_TIMEOUT;
    loop {
        let remaining = deadline.checked_duration_since(std::time::Instant::now())
            .expect("Manager must publish its quotaLimit then switch profiles before the launch deadline");
        let event = observer.receive_with_timeout(remaining);
        let current = &event["params"]["record"]["event"]["change"]["entity"]["value"];
        if current["id"] != session["id"] {
            continue;
        }
        if current["currentProfileId"] == profiles[0]["id"]
            && current["quotaLimit"]["message"] == CLAUDE_LIMIT
        {
            assert_eq!(current["quotaLimit"]["window"], "five_hour");
            saw_limit = true;
        }
        if current["currentProfileId"] == profiles[1]["id"]
            && current["managerState"]["kind"] == "switching"
        {
            assert!(
                saw_limit,
                "publish the old Manager's quotaLimit before switching profiles"
            );
            break;
        }
    }
    let handoff = capture(&core, "manager-handoff");
    launched_with(&core, "manager-launch", "-m", "manager-codex");
    wait_until("old Manager stopped", || {
        super::add_panes::hc_get(&core, &old_terminal)["state"] == "finished"
    });
    let path = super::handoff::named_file(&handoff);
    let text = super::handoff::wait_handoff_text(
        path,
        "the note that the old CLI did not write",
        |text| text.ends_with("## Handoff note\n\nPrevious CLI left no note\n"),
    );
    assert!(text.contains("Reason: Quota exhausted"), "{text}");
    assert!(text.contains("reviewer Waiting for user input"), "{text}");
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(1));
    assert!(!core.root().join("manager-ask").exists());
    let entries = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":200}),
    );
    assert!(
        entries["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["content"] == json!({"kind":"divider","reason":"handoff"})),
        "{entries}"
    );
    assert_eq!(
        quota_rows(&db)?[0]["machine"],
        session["managerTerminal"]["machineId"]
    );
    assert_eq!(
        db.query_row("SELECT cli,scope FROM cli_quota", [], |row| Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?
        )),)?,
        ("claude".into(), "".into())
    );
    let notices = capture(&core, "manager-notices");
    let resumed = call(&mut c, "session.get", json!({"id": session["id"]}));
    assert!(resumed.get("quotaLimit").is_none());
    assert!(
        notices.contains("<hc>reviewer Waiting for user input</hc>"),
        "{notices}"
    );
    Ok(())
}

#[test]
fn manager_quota_fallback_skips_removed_machine_and_waits_for_sign_in_on_next_machine() -> Result<()>
{
    let core = HcSession::start()?;
    let desktop = HcSession::start()?;
    let _route = core.add_remote("desktop", &desktop)?;
    install(&core)?;
    install(&desktop)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"manager-input"},{"state":"working"},
            {"await_file":"hit-limit"},{"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":CLAUDE_LIMIT}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, profiles) = manager_levels(
        &core,
        &mut c,
        &[
            ("claude", "initial"),
            ("claude", "retired"),
            ("claude", "desktop"),
            ("codex", "legacy"),
        ],
    )?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let desk = core_id(&desktop);
    add_panes::insert_ssh_machine(&db, &desk, "desktop")?;
    add_panes::set_ssh_cli_health(
        &db,
        &desk,
        json!([
            {"cli":"claude","versionStatus":"supported","version":"1.0","login":"loggedOut"}
        ]),
    )?;
    for (index, machine) in [(1, "machine:retired"), (2, desk.as_str())] {
        let mut config = profiles[index]["config"].clone();
        config["machineId"] = json!(machine);
        call(
            &mut c,
            "cliProfile.update",
            json!({"id":profiles[index]["id"],"config":config}),
        );
    }
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":session["id"],"text":"Start"}),
    );
    capture(&core, "manager-input");
    fs::write(core.root().join("hit-limit"), "")?;
    let paused = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["reason"] == "auth",
    );
    assert_eq!(paused["currentProfileId"], profiles[2]["id"], "{paused}");
    assert_eq!(paused["managerMachineId"], desk);
    let history = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":50}),
    );
    assert!(
        history["entries"].as_array().unwrap().iter().any(|entry| {
            entry["content"]["kind"] == "hcNotice"
                && entry["content"]["text"].as_str().is_some_and(|text| {
                    text.contains("machine:retired") && text.contains("removed")
                })
        }),
        "{history}"
    );
    let resumed = call(&mut c, "session.nextLevel", json!({"id":session["id"]}));
    assert_eq!(resumed["currentProfileId"], profiles[3]["id"], "{resumed}");
    assert_eq!(
        resumed["managerTerminal"]["machineId"],
        core_id(&core),
        "{resumed}"
    );
    Ok(())
}

#[test]
fn quota_after_notice_receipt_replays_only_the_interrupted_turn() -> Result<()> {
    interrupted_notice(false)
}

#[test]
fn quota_after_idle_and_restart_still_replays_the_interrupted_turn() -> Result<()> {
    interrupted_notice(true)
}

fn interrupted_notice(idle_before_failure: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial"},{"state":"idle"},
            {"capture_input":"first","through":"</hc>"},{"hook":"UserPromptSubmit"},{"hook":"Stop"},
            {"capture_input":"second","through":"</hc>"},{"state":"working"},
            {"await_file":"finish-second"},{"state":"idle"},
            {"capture_input":"third","through":"</hc>"},{"await_file":"begin-third"},{"hook":"Stop"},
            {"hook":"UserPromptSubmit"},{"state":"working"},
            {"await_file":"third-state"}, {"state":if idle_before_failure { "idle" } else { "working" }},
            {"await_file":"limit"}, {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":CLAUDE_LIMIT}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},{"capture_input":"handoff","through":"</troupe>"},
            {"state":"working"},{"hook":"SessionStart"},{"state":"idle"},
            {"capture_input":"replayed","through":"</hc>"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_proxy, server, mut c) = control_through_proxy(&core, "hold-notice-receipt");
    let (session, _) = manager_levels(&core, &mut c, &[("claude", "old"), ("codex", "new")])?;
    let id = session["id"].as_str().unwrap();
    c.call(
        "conversation.send",
        json!({"sessionId":id,"text":"Started"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    capture(&core, "initial");
    let activity = |c: &mut Client, kind: &str| {
        wait_for(
            || call(c, "session.get", json!({"id":id})),
            |s| s["managerState"]["activity"]["kind"] == kind,
        );
    };
    activity(&mut c, "idle");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let queue = |sequence: i64, message: &str| {
        db.execute(
            "INSERT INTO manager_queue(sequence,session,event,message,report) VALUES(?,?,'{}',?,0)",
            rusqlite::params![sequence, id, message],
        )
    };
    let received = |sequence: i64| {
        wait_until("notice left the delivery queue", || {
            db.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM manager_queue WHERE sequence=?)",
                [sequence],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        });
    };
    queue(1001, "Notification after Stop")?;
    assert_eq!(
        capture(&core, "first").trim(),
        "<hc>Notification after Stop</hc>"
    );
    wait_until("normal Stop committed before the receipt", || {
        db.query_row("SELECT EXISTS(SELECT 1 FROM doc_reports WHERE short=? AND json_extract(data,'$.hook_event_name')='Stop')",
            [session["managerShortId"].as_str().unwrap()], |r| r.get::<_,bool>(0)).unwrap()
    });
    fs::write(core.root().join("proxy.sock.release"), "")?;
    received(1001);
    assert!(
        !turn_has_notice(&db, 1001)?,
        "a normal Stop must retire the notice before another turn"
    );
    queue(1002, "Notification after idle")?;
    assert_eq!(
        capture(&core, "second").trim(),
        "<hc>Notification after idle</hc>"
    );
    activity(&mut c, "working");
    received(1002);
    fs::write(core.root().join("finish-second"), "")?;
    activity(&mut c, "idle");
    queue(1003, "Quota interruption notice")?;
    assert_eq!(
        capture(&core, "third").trim(),
        "<hc>Quota interruption notice</hc>"
    );
    assert!(
        !turn_has_notice(&db, 1002)?,
        "the next batch must retire the idle batch before any new hook or OSC"
    );
    fs::write(core.root().join("begin-third"), "")?;
    activity(&mut c, "working");
    received(1003);
    fs::write(core.root().join("third-state"), "")?;
    let _restarted = if idle_before_failure {
        activity(&mut c, "idle");
        drop(c);
        drop(server);
        Some(control(&core))
    } else {
        None
    };
    fs::write(core.root().join("limit"), "")?;
    let handoff = capture(&core, "handoff");
    let text = super::handoff::wait_handoff_text(
        super::handoff::named_file(&handoff),
        "the held notices section",
        |text| text.contains("## Pending notifications"),
    );
    let held = text
        .split_once("## Pending notifications")
        .unwrap()
        .1
        .split("\n## ")
        .next()
        .unwrap();
    assert!(held.contains("Quota interruption notice"), "{held}");
    assert!(!held.contains("Notification after Stop"), "{held}");
    assert!(!held.contains("Notification after idle"), "{held}");
    assert_eq!(
        capture(&core, "replayed").trim(),
        "<hc>Quota interruption notice</hc>"
    );
    Ok(())
}

fn turn_has_notice(db: &rusqlite::Connection, sequence: i64) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM manager_turn_notices WHERE sequence=?)",
        [sequence],
        |r| r.get(0),
    )
}

#[test]
fn quota_replays_the_first_notice_when_the_previous_user_turn_stops_late() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial"},
            {"state":"working"},{"await_file":"user-turn-done"},{"state":"idle"},
            {"capture_input":"n1","through":"</hc>"},{"hook":"Stop"},
            {"hook":"UserPromptSubmit"},{"state":"working"},{"await_file":"limit"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":CLAUDE_LIMIT}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},{"capture_input":"handoff","through":"</troupe>"},
            {"state":"working"},{"hook":"SessionStart"},{"state":"idle"},
            {"capture_input":"replayed","through":"</hc>"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, _) = manager_levels(&core, &mut c, &[("claude", "old"), ("codex", "new")])?;
    let id = session["id"].as_str().unwrap().to_owned();
    c.call(
        "conversation.send",
        json!({"sessionId":id,"text":"Started"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    capture(&core, "initial");
    wait_for(
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["managerState"]["activity"]["kind"] == "working",
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT INTO manager_queue(sequence,session,event,message,report) VALUES(5001,?,'{}','Notification after user turn',0)",
        [&id],
    )?;
    fs::write(core.root().join("user-turn-done"), "")?;
    assert_eq!(
        capture(&core, "n1").trim(),
        "<hc>Notification after user turn</hc>"
    );
    wait_until("received", || {
        db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM manager_queue WHERE sequence=5001)",
            [],
            |r| r.get::<_, bool>(0),
        )
        .unwrap()
    });
    wait_for(
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["managerState"]["activity"]["kind"] == "working",
    );
    fs::write(core.root().join("limit"), "")?;
    let handoff = capture(&core, "handoff");
    let text = super::handoff::wait_handoff_text(
        super::handoff::named_file(&handoff),
        "the held notices section",
        |text| text.contains("## Pending notifications"),
    );
    let held = text
        .split_once("## Pending notifications")
        .unwrap()
        .1
        .split("\n## ")
        .next()
        .unwrap();
    assert!(held.contains("Notification after user turn"), "{held}");
    assert_eq!(
        capture(&core, "replayed").trim(),
        "<hc>Notification after user turn</hc>"
    );
    Ok(())
}

#[test]
fn quota_next_user_prompt_retires_a_notice_after_a_partial_stop() -> Result<()> {
    next_user_turn_retires_notice(true)
}

#[test]
fn quota_next_working_state_retires_an_idle_notice_without_a_prompt_hook() -> Result<()> {
    next_user_turn_retires_notice(false)
}

fn next_user_turn_retires_notice(prompt_hook: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let next = if prompt_hook {
        json!({"hook":"UserPromptSubmit","fields":{"prompt":"Next user turn"}})
    } else {
        json!({"state":"working"})
    };
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial"},{"state":"idle"},
            {"capture_input":"notice","through":"</hc>"},{"hook":"UserPromptSubmit"},
            {"state":"working"},{"await_file":"end"},
            {"hook":"Stop","fields":{"fullyIdle":false}},{"state":"idle"},
            {"capture_input":"user","through":"Next user turn"}, next, {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, _) = manager_levels(&core, &mut c, &[("claude", "manager")])?;
    let id = session["id"].as_str().unwrap();
    c.call(
        "conversation.send",
        json!({"sessionId":id,"text":"Started"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    capture(&core, "initial");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT INTO manager_queue VALUES(5002,?,'{}','Received notification',0)",
        [id],
    )?;
    assert_eq!(
        capture(&core, "notice").trim(),
        "<hc>Received notification</hc>"
    );
    wait_for(
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["managerState"]["activity"]["kind"] == "working",
    );
    fs::write(core.root().join("end"), "")?;
    wait_for(
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["managerState"]["activity"]["kind"] == "idle",
    );
    wait_until("partial Stop recorded", || {
        db.query_row(
        "SELECT EXISTS(SELECT 1 FROM doc_reports WHERE short=? AND json_extract(data,'$.hook_event_name')='Stop' AND json_extract(data,'$.fullyIdle')=0)",
        [session["managerShortId"].as_str().unwrap()], |r| r.get::<_,bool>(0)).unwrap()
    });
    assert!(
        turn_has_notice(&db, 5002)?,
        "a partial Stop must preserve the current notice"
    );
    let short = session["managerShortId"].as_str().unwrap();
    let previous_seq: i64 = db.query_row(
        "SELECT max(seq) FROM doc_reports WHERE short=?",
        [short],
        |r| r.get(0),
    )?;
    c.call(
        "conversation.send",
        json!({"sessionId":id,"text":"Next user turn"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    capture(&core, "user");
    if prompt_hook {
        wait_until("next user prompt committed", || {
            db.query_row(
            "SELECT EXISTS(SELECT 1 FROM doc_reports WHERE short=? AND seq>? AND json_extract(data,'$.hook_event_name')='UserPromptSubmit')",
            rusqlite::params![short, previous_seq], |r| r.get::<_,bool>(0)).unwrap()
        });
    } else {
        wait_for(
            || call(&mut c, "session.get", json!({"id":id})),
            |s| s["managerState"]["activity"]["kind"] == "working",
        );
    }
    assert!(
        !turn_has_notice(&db, 5002)?,
        "the next user turn must retire the completed notice"
    );
    Ok(())
}

#[test]
fn pending_quota_before_send_or_before_receipt_preserves_the_notice() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},
            {"capture_input":"initial"},{"state":"idle"},
            {"capture_input":"first-notice","through":"</hc>"},
            {"capture_input":"retry-notice","through":"</hc>"},{"wait_input":true}]),
        0,
    )?;
    let (_proxy, server, mut c) = control_through_proxy(&core, "hold-notice-receipt");
    let (session, _) = manager_levels(&core, &mut c, &[("claude", "manager-claude")])?;
    c.call(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"Started"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_until("Manager received input", || {
        core.root().join("initial").exists()
    });
    let id = session["id"].as_str().unwrap();
    wait_for(
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["managerState"]["activity"]["kind"] == "idle",
    );
    drop(c);
    drop(server);
    let data = core.root().join("data");
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    db.execute(
        "INSERT INTO manager_queue(sequence,session,event,message,report) VALUES(123,?,'{}','reviewer Waiting for user input',0)",
        [id],
    )?;
    let queue_len = || {
        db.query_row(
            "SELECT count(*) FROM manager_queue WHERE session=?",
            [id],
            |r| r.get::<_, u32>(0),
        )
    };
    let quota_event = json!({
        "hook_event_name":"StopFailure", "error":"rate_limit", "last_assistant_message":CLAUDE_LIMIT
    });
    let signal = || {
        db.execute(
            "INSERT INTO manager_signals(session,seq,body) VALUES(?,123,?)",
            rusqlite::params![id, quota_event.to_string()],
        )
    };
    let send = || {
        let mut cmd = core.command(TRP);
        cmd.arg("send-manager-notice")
            .arg(&data)
            .arg(id)
            .env("HC_SOCKET", core.root().join("proxy.sock"));
        cmd
    };
    let activity = |kind: &str| {
        db.execute(
            "UPDATE runtime_entities SET value=json_set(value,'$.managerState.activity.kind',?) WHERE id=?",
            [kind, id],
        )
    };
    let trace = core.root().join("proxy.sock.trace");
    let release = core.root().join("proxy.sock.release");
    fs::write(&release, "")?;
    activity("working")?;
    assert!(send().status()?.success());
    assert!(!trace.exists(), "sent to a working Manager");
    assert_eq!(queue_len()?, 1);
    activity("idle")?;
    signal()?;
    assert!(send().status()?.success());
    assert!(!trace.exists(), "sent while a quota signal was pending");
    assert_eq!(queue_len()?, 1);

    db.execute("DELETE FROM manager_signals WHERE session=?", [id])?;
    fs::remove_file(&release)?;
    let mut worker = send().spawn()?;
    wait_until("hc sent the notice and paused its receipt", || {
        trace.exists()
    });
    signal()?;
    fs::write(&release, "")?;
    assert!(worker.wait()?.success());
    assert_eq!(
        queue_len()?,
        1,
        "a receipt overtaken by quota must preserve the notice"
    );
    assert_eq!(
        capture(&core, "first-notice").trim(),
        "<hc>reviewer Waiting for user input</hc>"
    );
    db.execute("DELETE FROM manager_signals WHERE session=?", [id])?;
    assert!(send().status()?.success());
    assert_eq!(queue_len()?, 0);
    assert_eq!(
        capture(&core, "retry-notice").trim(),
        "<hc>reviewer Waiting for user input</hc>"
    );
    Ok(())
}

#[test]
fn frozen_archive_during_manager_stop_failure_keeps_the_original_terminal_and_state() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial"},
            {"await_file":"limit"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":CLAUDE_LIMIT}},
            {"state":"idle"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, profiles) = manager_levels(
        &core,
        &mut c,
        &[("claude", "manager-claude"), ("agy", "manager-agy")],
    )?;
    let id = session["id"].as_str().unwrap();
    c.call(
        "conversation.send",
        json!({"sessionId":id,"text":"Started"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_until("Manager launched", || core.root().join("initial").exists());
    let current = call(&mut c, "session.get", json!({"id":id}));
    let dir = core
        .root()
        .join(c.project_runs("sample"))
        .join(id.trim_start_matches("session:"));
    fs::write(dir.join("task.md"), "quota")?;
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"name":"quota","sessionId":id}),
    );
    wait_for(
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["phase"] == "executing",
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"running\",\"step\":\"stopManager\"}')) WHERE id=?",
        [wt["id"].as_str().unwrap()],
    )?;
    fs::write(core.root().join("limit"), "")?;
    wait_until("quota handled during archive", || {
        db.query_row("SELECT EXISTS(SELECT 1 FROM cli_quota) AND NOT EXISTS(SELECT 1 FROM manager_signals WHERE session=?)", [id], |r| r.get::<_,bool>(0)).unwrap()
    });
    let after = call(&mut c, "session.get", json!({"id":id}));
    assert_eq!(after["currentProfileId"], profiles[0]["id"]);
    assert_eq!(after["managerTerminal"], current["managerTerminal"]);
    assert_ne!(after["managerState"]["kind"], "switching");
    Ok(())
}

#[test]
fn quota_manager_switch_rebinds_permission_card_to_new_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"manager-initial"},
            {"hook":"PermissionRequest"},
            {"await_file":"limit"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":CLAUDE_LIMIT}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "codex",
        json!([
            {"capture_launch":"manager-launch"},
            {"state":"idle"},
            {"capture_input":"manager-handoff","through":"</troupe>"},
            {"state":"working"},
            {"hook":"SessionStart"},
            {"state":"idle"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, profiles) = manager_levels(
        &core,
        &mut c,
        &[("claude", "manager-claude"), ("codex", "manager-codex")],
    )?;
    c.call(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"Started"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_until("the Manager received its first prompt", || {
        core.root().join("manager-initial").exists()
    });
    let entries = wait_for(
        || {
            call(
                &mut c,
                "conversation.read",
                json!({"sessionId":session["id"],"limit":50}),
            )
        },
        |page| {
            page["entries"].as_array().is_some_and(|entries| {
                entries
                    .iter()
                    .any(|entry| entry["content"]["promptKind"] == "permission")
            })
        },
    );
    let before = call(&mut c, "session.get", json!({"id":session["id"]}));
    let old_terminal = before["managerTerminal"].clone();
    let old_card = entries["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["content"]["promptKind"] == "permission")
        .unwrap();
    assert_eq!(old_card["content"]["action"]["terminal"], old_terminal);
    fs::write(core.root().join("limit"), "")?;
    wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |current| {
            current["currentProfileId"] == profiles[1]["id"]
                && current["managerState"]["kind"] == "switching"
        },
    );
    let after = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |current| {
            current["managerTerminal"].is_object()
                && current["managerTerminal"] != old_terminal
                && current["managerState"]["activity"]["kind"] == "idle"
        },
    );
    launched_with(&core, "manager-launch", "-m", "manager-codex");
    let entries = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":50}),
    );
    let new_card = entries["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["content"]["promptKind"] == "permission")
        .unwrap();
    assert_eq!(
        new_card["content"]["action"]["terminal"],
        after["managerTerminal"]
    );
    Ok(())
}

#[test]
fn quota_manager_stop_failure_without_next_level_blocks_with_quota() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"manager-initial"},
            {"run":["sh","-c","printf '%s' \"$1\" | trp statusline","statusline",
                json!({"context_window":{"context_window_size":12345,"used_percentage":95,"current_usage":{"input_tokens":11600,"cache_creation_input_tokens":100,"cache_read_input_tokens":28,"output_tokens":5}}}).to_string()]},
            {"await_file":"limit"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":CLAUDE_LIMIT}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, profiles) = manager_levels(
        &core,
        &mut c,
        &[("claude", "manager-claude"), ("agy", "retired")],
    )?;
    let retired = profiles[1]["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("cli-profile:");
    fs::remove_file(
        core.root()
            .join("data/config/cli-profiles")
            .join(format!("{retired}.json")),
    )?;
    wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "cliProfile.list", json!({})),
        |rows| {
            rows.as_array()
                .unwrap()
                .iter()
                .all(|p| p["id"] != profiles[1]["id"])
        },
    );
    c.call(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"Started"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_until("the Manager received its first prompt", || {
        core.root().join("manager-initial").exists()
    });
    let old_terminal = call(&mut c, "session.get", json!({"id":session["id"]}))["managerTerminal"]
        ["hcTerminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    let usage = wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |current| current["contextUsage"]["percent"] == 95,
    );
    assert_eq!(usage["contextUsage"]["usedTokens"], 11728);
    assert_eq!(usage["contextUsage"]["contextWindow"], 12345);
    fs::write(core.root().join("limit"), "")?;
    let blocked = wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |current| {
            current["managerState"]["kind"] == "known"
                && current["managerState"]["activity"]["kind"] == "blocked"
        },
    );
    assert_eq!(blocked["managerTerminal"], Value::Null);
    wait_until("old Manager stopped", || {
        super::add_panes::hc_get(&core, &old_terminal)["state"] == "finished"
    });
    assert_eq!(
        blocked["managerState"]["activity"]["message"],
        "All configured models have reached their usage limits."
    );
    assert!(blocked["managerState"]["activity"]["quotaExhausted"].is_object());
    assert_eq!(
        blocked["quotaLimit"]["message"],
        blocked["managerState"]["activity"]["message"]
    );
    assert_eq!(blocked["quotaLimit"]["window"], "five_hour");
    Ok(())
}

fn wait_agy_switch_working(
    c: &mut Client,
    db: &rusqlite::Connection,
    pane_id: &Value,
    profile_index: i64,
    what: &str,
) -> Value {
    wait_until(what, || {
        db.query_row(
            "SELECT profile_index = ? AND delivery = 'complete' FROM pane_launches WHERE pane=?",
            rusqlite::params![profile_index, pane_id.as_str().unwrap()],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    let switched = wait_for(
        || call(c, "pane.get", json!({"id":pane_id})),
        |p| {
            matches!(
                p["state"]["activity"]["kind"].as_str(),
                Some("working" | "blocked")
            )
        },
    );
    assert_eq!(
        switched["state"]["activity"]["kind"], "working",
        "{switched}"
    );
    switched
}

#[test]
fn quota_claude_stop_failure_with_limit_text_switches_and_other_panes_skip_claude() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","error_details":"429 Too Many Requests","last_assistant_message":CLAUDE_LIMIT}},
            {"await_file":"hold"}]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},{"capture_input":"next-input"},{"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = levels(
        &core,
        &mut c,
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let pane = first_pane(&mut c);
    assert!(capture(&core, "initial-input").contains("task.md"));
    launched_with(&core, "next-launch", "--model", "level-agy");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let switched = wait_agy_switch_working(
        &mut c,
        &db,
        &pane["id"],
        1,
        "quota switch to agy delivery finishes",
    );
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
    assert!(capture(&core, "next-input").contains("handoff-"));
    let old = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    wait_until("old claude stopped", || {
        super::add_panes::hc_get(&core, old)["state"] == "finished"
    });
    let rows = quota_rows(&db)?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["machine"], pane["machineId"]);
    assert_eq!(rows[0]["cli"], "claude");
    assert_eq!(rows[0]["scope"], "");
    assert!(rows[0]["resets"].is_null());
    assert!((3_540_000..=3_600_000).contains(&rows[0]["remaining"].as_i64().unwrap()));
    let unavailable: i64 =
        db.query_row("SELECT count(*) FROM cli_unavailable", [], |r| r.get(0))?;
    assert_eq!(unavailable, 0);
    let cause: String = db.query_row(
        "SELECT json_extract(event,'$.reason.cause') FROM events WHERE json_extract(event,'$.reason.kind')='levelChanged' AND json_extract(event,'$.paneId')=?",
        [pane["id"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(cause, "rateLimit");
    script(&core, "claude", json!([{"capture_launch":"unexpected"}]), 0)?;
    let another = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":pane["worktreeId"],"role":"role:reviewer","name":""}),
    );
    wait_until("another Pane skips the exhausted CLI", || {
        call(&mut c, "pane.get", json!({"id":another["id"]}))["terminal"].is_object()
    });
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":another["id"]}))["currentProfileId"],
        profiles[1]["id"]
    );
    assert!(!core.root().join("unexpected").exists());
    Ok(())
}

#[test]
fn manager_codex_rollout_exhaustion_switches_and_returns_after_reset() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let reset = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 3600;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},
            {"record":{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":14}},"rate_limits":{"primary":{"used_percent":42}}}}},
            {"await_file":"hit-limit"},
            {"record":{"type":"event_msg","payload":{"type":"token_count","rate_limits":{"secondary":{"used_percent":100,"window_minutes":10080,"resets_at":reset}}}}},
            {"hook":"Stop"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let receiving = json!([
        {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"handoff","through":"</troupe>"},
        {"state":"working"},{"state":"idle"},{"hook":"Stop"},{"await_file":"hold"}
    ]);
    script(&core, "claude", receiving, 0)?;
    let (_server, mut c) = control(&core);
    let (session, profiles) = manager_levels(
        &core,
        &mut c,
        &[("codex", "initial"), ("claude", "fallback")],
    )?;
    let request = json!({"id":session["id"]});
    let normal = wait_for(
        || call(&mut c, "session.get", request.clone()),
        |s| s["contextUsage"]["usedTokens"] == 14,
    );
    assert_eq!(normal["currentProfileId"], profiles[0]["id"]);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let id = session["id"].as_str().unwrap();
    assert!(quota_rows(&db)?.is_empty());
    db.execute("INSERT INTO manager_signals(session,seq,body)
        SELECT session,-1,json_object('generation',o.generation-1,'path',c.transcript_path,'profile',?2)
        FROM manager_clis c JOIN doc_owners o ON o.owner=c.session WHERE c.session=?1",
        rusqlite::params![id,profiles[0]["id"].as_str()])?;
    call(
        &mut c,
        "session.update",
        json!({"id":id,"config":{"name":"stale check"}}),
    );
    wait_until("old Codex generation discarded", || {
        db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM manager_signals WHERE session=?)",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert!(quota_rows(&db)?.is_empty());
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},{"capture_input":"returned","through":"</troupe>"},{"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}
        ]),
        0,
    )?;
    fs::write(core.root().join("hit-limit"), "")?;
    assert!(capture(&core, "handoff").contains("handoff-"));
    let lower = wait_for(
        || call(&mut c, "session.get", request.clone()),
        |s| {
            s["currentProfileId"] == profiles[1]["id"]
                && s["managerState"]["activity"]["kind"] == "idle"
                && s["conversationState"]["kind"] == "ready"
        },
    );
    assert_ne!(lower["managerTerminal"], normal["managerTerminal"]);
    let rows = quota_rows(&db)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["cli"], "codex");
    assert_eq!(rows[0]["resets"], reset * 1000);
    let schedule: (String, u64) = db.query_row(
        "SELECT profile,resets_ms FROM quota_returns WHERE owner=?",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(
        schedule,
        (profiles[0]["id"].as_str().unwrap().to_owned(), reset * 1000)
    );
    let local = core_id(&core);
    add_panes::insert_ssh_machine(&db, &local, "primary")?;
    let health = |login: &str| json!([{"cli":"codex","versionStatus":"supported","version":"1","login":login}]);
    add_panes::set_ssh_cli_health(&db, &local, health("loggedOut"))?;
    db.execute("UPDATE cli_quota SET until_ms=0 WHERE cli='codex'", [])?;
    db.execute("UPDATE quota_returns SET resets_ms=0 WHERE owner=?", [id])?;
    db.execute("INSERT INTO quota_returns(owner,profile,resets_ms,expires_ms) SELECT owner,'removed-profile',1,expires_ms FROM quota_returns WHERE owner=?", [id])?;
    call(
        &mut c,
        "session.update",
        json!({"id":id,"config":{"name":"reset check"}}),
    );
    wait_until("auto return checked the signed-out profile", || {
        db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM quota_returns WHERE profile='removed-profile')",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    let signed_out = call(&mut c, "session.get", request.clone());
    assert_eq!(signed_out["managerTerminal"], lower["managerTerminal"]);
    assert_eq!(signed_out["currentProfileId"], profiles[1]["id"]);
    add_panes::set_ssh_cli_health(&db, &local, health("loggedIn"))?;
    call(
        &mut c,
        "session.update",
        json!({"id":id,"config":{"name":"login restored"}}),
    );
    assert!(capture(&core, "returned").contains("handoff-"));
    let back = call(&mut c, "session.get", request);
    assert_eq!(back["currentProfileId"], profiles[0]["id"]);
    Ok(())
}

#[test]
fn manager_codex_context_and_screen_limit_follow_the_current_reply() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let line = "You've hit your usage limit. Try again later.";
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},
            {"await_file":"start"},
            {"state":"working"},
            {"record":{"type":"event_msg","payload":{"type":"token_count","info":{
                "last_token_usage":{"total_tokens":14,"input_tokens":12,"cached_input_tokens":4,"output_tokens":2},
                "model_context_window":20}}}},
            {"hook":"UserPromptSubmit"},
            {"run":["printf","\r\n%s\r\n",line]},{"state":"error"},
            {"await_file":"recover"},{"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, _) = manager_levels(&core, &mut c, &[("codex", "manager-codex")])?;
    fs::write(core.root().join("start"), "")?;
    let limited = wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |v| {
            v["contextUsage"]["usedTokens"] == 14
                && v["managerState"]["activity"]["quotaExhausted"].is_object()
        },
    );
    assert_eq!(limited["contextUsage"]["percent"], 70);
    assert_eq!(
        limited["quotaLimit"]["message"],
        format!("Possible quota exhaustion: {line}")
    );
    fs::write(core.root().join("recover"), "")?;
    wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |v| v["managerState"]["activity"]["kind"] == "working" && v.get("quotaLimit").is_none(),
    );
    Ok(())
}

#[test]
fn quota_codex_screen_text_waits_for_the_user_with_next_level() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let line = "■ You've hit your usage limit. Try again at 3:05 PM.";
    script(
        &core,
        "codex",
        json!([{"state":"working"},{"run":["printf","\r\n%s\r\n",line]},{"state":"error"},{"await_file":"settle"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = levels(
        &core,
        &mut c,
        &[("codex", "level-codex"), ("agy", "level-agy")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["state"]["activity"]["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("Possible quota exhaustion"))
        },
    )[0]
    .clone();
    let activity = &pane["state"]["activity"];
    assert_eq!(activity["kind"], "blocked");
    assert_eq!(activity["reason"], "error");
    assert_eq!(
        activity["message"],
        format!("Possible quota exhaustion: {line}")
    );
    assert_eq!(activity["actions"], json!(["openTerminal", "nextLevel"]));
    assert_eq!(activity["quotaExhausted"], json!({"resetsAt":null}));
    fs::write(core.root().join("settle"), "")?;
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(3));
    assert!(!core.root().join("next-launch").exists());
    let still = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(still["currentProfileId"], profiles[0]["id"]);
    assert_eq!(still["state"], pane["state"]);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert!(quota_rows(&db)?.is_empty());
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    launched_with(&core, "next-launch", "--model", "level-agy");
    Ok(())
}

#[test]
fn queued_stop_failure_from_an_old_terminal_skips_the_running_replacement() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"first-task"},
            {"await_file":"report"},{"hook":"StopFailure","fields":{"error":"server_error"}},
            {"await_file":"crash"}
        ]),
        3,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = levels(&core, &mut c, &[("claude", "first"), ("agy", "next")])?;
    capture(&core, "first-task");
    let old = first_pane(&mut c);
    let id = old["id"].as_str().unwrap();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute_batch("CREATE TABLE held_signal AS SELECT * FROM pane_signals WHERE 0;
        CREATE TRIGGER hold_error AFTER INSERT ON pane_signals WHEN json_extract(NEW.body,'$.error')='server_error'
        BEGIN INSERT INTO held_signal(pane,seq,body,doc_generation,profile_index)
            VALUES(NEW.pane,NEW.seq,NEW.body,NEW.doc_generation,NEW.profile_index);
        DELETE FROM pane_signals WHERE pane=NEW.pane AND seq=NEW.seq; END;")?;
    fs::write(core.root().join("report"), "")?;
    wait_until("old report is queued", || {
        db.query_row(
            "SELECT count(*)=1 FROM held_signal WHERE pane=?",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    });
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"capture_input":"replacement-task"},{"await_file":"hold"}
        ]),
        0,
    )?;
    fs::write(core.root().join("crash"), "")?;
    capture(&core, "replacement-task");
    let replacement = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(replacement["currentProfileId"], profiles[0]["id"]);
    assert_ne!(replacement["terminal"], old["terminal"]);
    assert_eq!(
        super::add_panes::hc_get(
            &core,
            replacement["terminal"]["hcTerminalId"].as_str().unwrap()
        )["state"],
        "live"
    );
    db.execute_batch("DROP TRIGGER hold_error;")?;
    assert_eq!(
        db.execute("INSERT INTO pane_signals SELECT * FROM held_signal", [])?,
        1
    );
    wait_until("quota worker consumed the old signal", || {
        db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM pane_signals WHERE pane=?)",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    });
    let after = call(&mut c, "pane.get", json!({"id":id}));
    let strike: i64 = db.query_row(
        "SELECT error_strike_ms FROM pane_launches WHERE pane=?",
        [id],
        |r| r.get(0),
    )?;
    assert_eq!(strike, 0, "old error counted against the replacement");
    assert_eq!(after["state"], replacement["state"]);
    assert_eq!(after["terminal"], replacement["terminal"]);
    assert_eq!(after["currentProfileId"], replacement["currentProfileId"]);
    Ok(())
}

#[test]
fn a_detached_terminal_records_its_late_quota_without_changing_the_pane() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let late = "You've hit your Opus limit";
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"first"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":CLAUDE_LIMIT}},
            {"await_file":"late-limit"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":late}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-first-stop");
    levels(&core, &mut c, &[("claude", "level-claude")])?;
    let pane = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| panes[0]["state"]["activity"]["quotaExhausted"].is_object(),
    )[0]
    .clone();
    assert!(pane["terminal"].is_null());
    fs::write(core.root().join("late-limit"), "")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("the late quota hook to be consumed", || {
        db.query_row(
        "SELECT EXISTS(SELECT 1 FROM doc_reports WHERE short=? AND json_extract(data,'$.last_assistant_message')=?)
         AND NOT EXISTS(SELECT 1 FROM pane_signals WHERE pane=?)",
        rusqlite::params![pane["shortId"].as_str().unwrap(), late, pane["id"].as_str().unwrap()], |r| r.get(0)).unwrap()
    });
    let rows = quota_rows(&db)?;
    assert_eq!(rows.len(), 2, "{rows:?}");
    for scope in ["", "level-claude"] {
        assert!(rows.iter().any(|r| r["machine"] == pane["machineId"]
            && r["cli"] == "claude"
            && r["scope"] == scope));
    }
    let after = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(after["state"], pane["state"]);
    assert_eq!(after["currentProfileId"], pane["currentProfileId"]);
    assert!(after["terminal"].is_null());
    Ok(())
}

#[test]
fn quota_known_reset_time_removes_the_record_and_resumes_at_the_first_recovered_level() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    let resets = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 15;
    let status = json!({"session_id":"status","rate_limits":{"five_hour":{"used_percentage":100,"resets_at":resets},
        "seven_day":{"used_percentage":40,"resets_at":resets + 86400}}});
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"run":["sh","-c","printf '%s' \"$1\" | trp statusline","statusline",status.to_string()]},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":CLAUDE_LIMIT}},
            {"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = levels(
        &core,
        &mut c,
        &[("claude", "level-a"), ("claude", "level-b")],
    )?;
    let pane = first_pane(&mut c);
    assert!(capture(&core, "initial-input").contains("task.md"));
    let saved = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["currentCliSession"]["sessionId"].is_string(),
    );
    let saved_id = saved["currentCliSession"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let waiting = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["quotaExhausted"].is_object(),
    );
    let activity = &waiting["state"]["activity"];
    assert_eq!(activity["kind"], "blocked");
    assert_eq!(activity["reason"], "error");
    let expected = std::process::Command::new("date")
        .args(["-u", "-d", &format!("@{resets}"), "+%Y-%m-%dT%H:%M:%SZ"])
        .output()?;
    assert_eq!(
        activity["quotaExhausted"]["resetsAt"],
        std::str::from_utf8(&expected.stdout)?.trim()
    );
    assert!(waiting["terminal"].is_null());
    let old = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    assert_eq!(super::add_panes::hc_get(&core, old)["state"], "finished");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let rows = quota_rows(&db)?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["scope"], "");
    assert_eq!(rows[0]["resets"], json!(resets * 1000));
    script(
        &core,
        "claude",
        json!([{"capture_launch":"resumed-launch"},{"state":"idle"},{"capture_input":"resumed-input"},{"await_file":"hold"}]),
        0,
    )?;
    let resumed = capture(&core, "resumed-launch");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    assert!(now >= resets, "resumed before the reset time");
    assert!(quota_rows(&db)?.is_empty());
    launched_with(&core, "resumed-launch", "--resume", &saved_id);
    launched_with(&core, "resumed-launch", "--model", "level-a");
    assert!(
        capture(&core, "resumed-input").contains("Resume where you left off"),
        "{resumed}"
    );
    let after = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(after["currentProfileId"], profiles[0]["id"]);
    assert_role_block_edges(&mut c, &pane, &["blocked", "unblocked"]);
    Ok(())
}

const CONTINUE_SECS: u64 = if cfg!(feature = "test-support") {
    2
} else {
    30
};

fn wait_for_pending_continue(db: &rusqlite::Connection) {
    let delay = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || {
            let sql = "SELECT coalesce(max(continue_ms-error_strike_ms),0) FROM pane_launches WHERE continue_ms>0";
            Value::from(db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap())
        },
        |delay| delay != 0,
    );
    assert_eq!(delay, CONTINUE_SECS * 1000);
}

#[test]
fn quota_rate_limit_without_limit_text_sends_continue_then_switches_on_the_second_error()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"run":["sh","-c","date +%s%3N > \"$HOME/first-error\""]},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":"API Error: Rate limit reached"}},
            {"capture_input":"continue-input"},
            {"run":["sh","-c","date +%s%3N > \"$HOME/continued\""]},
            {"hook":"StopFailure","fields":{"error":"server_error","last_assistant_message":"API Error: 500"}},
            {"capture_input":"ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/API repeatedly returns 500/' "$path"; trp report Handoff-ready --file "$path""#]},
            {"await_file":"hold"}]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},{"capture_input":"next-input"},{"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_TEST_CONTINUE_SECS", "2")]);
    let profiles = levels(
        &core,
        &mut c,
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let pane = first_pane(&mut c);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_for_pending_continue(&db);
    assert_eq!(capture(&core, "continue-input").trim(), "Continue");
    let first: u64 = capture(&core, "first-error").trim().parse()?;
    let continued: u64 = capture(&core, "continued").trim().parse()?;
    assert!(
        continued >= first + CONTINUE_SECS * 1000,
        "{first} {continued}"
    );
    launched_with(&core, "next-launch", "--model", "level-agy");
    let switched = wait_agy_switch_working(
        &mut c,
        &db,
        &pane["id"],
        1,
        "repeated-error switch to agy delivery finishes",
    );
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
    let message = capture(&core, "next-input");
    let handoff = super::handoff::wait_handoff_text(
        super::handoff::named_file(&message),
        "the note the old CLI wrote",
        |text| text.ends_with("## Handoff note\n\nAPI repeatedly returns 500\n"),
    );
    assert!(handoff.contains("Reason: Recurring errors"), "{handoff}");
    assert!(quota_rows(&db)?.is_empty());
    let unavailable: i64 =
        db.query_row("SELECT count(*) FROM cli_unavailable", [], |r| r.get(0))?;
    assert_eq!(unavailable, 0);
    let cause: String = db.query_row(
        "SELECT json_extract(event,'$.reason.cause') FROM events WHERE json_extract(event,'$.reason.kind')='levelChanged' AND json_extract(event,'$.paneId')=?",
        [pane["id"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(cause, "repeatedError");
    Ok(())
}

#[test]
fn quota_screen_text_on_an_abnormal_exit_waits_instead_of_resuming() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let line =
        "✕ You have exhausted your capacity on this model. Your quota will reset after 2h31m.";
    script(
        &core,
        "agy",
        json!([{"run":["sh","-c","echo launch >> \"$HOME/attempts\""]},{"state":"working"},
            {"run":["printf","\r\n%s\r\n",line]},{"run":["sleep","1"]}]),
        1,
    )?;
    script(
        &core,
        "claude",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        &[("agy", "level-agy"), ("claude", "level-claude")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["state"]["activity"]["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("Possible quota exhaustion"))
        },
    )[0]
    .clone();
    assert_eq!(
        pane["state"]["activity"]["actions"],
        json!(["resume", "nextLevel"])
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(3));
    assert_eq!(capture(&core, "attempts").lines().count(), 1);
    assert!(!core.root().join("next-launch").exists());
    Ok(())
}

#[test]
fn quota_model_limit_skips_only_that_model_of_the_same_cli() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":"You've hit your Opus limit · resets Mon 9am"}},
            {"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = levels(
        &core,
        &mut c,
        &[("claude", "level-opus"), ("claude", "level-sonnet")],
    )?;
    let pane = first_pane(&mut c);
    assert!(capture(&core, "initial-input").contains("task.md"));
    let saved = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["currentCliSession"]["sessionId"].is_string(),
    );
    let saved_id = saved["currentCliSession"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    script(
        &core,
        "claude",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},{"capture_input":"next-input"},{"await_file":"hold"}]),
        0,
    )?;
    launched_with(&core, "next-launch", "--model", "level-sonnet");
    launched_with(&core, "next-launch", "--resume", &saved_id);
    assert!(capture(&core, "next-input").contains("Resume where you left off"));
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":pane["id"]}))["currentProfileId"],
        profiles[1]["id"]
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let rows = quota_rows(&db)?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["scope"], "level-opus");
    Ok(())
}

#[test]
fn quota_a_normal_stop_after_an_error_cancels_the_pending_continue() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"hook":"StopFailure","fields":{"error":"server_error","last_assistant_message":"API Error: 500"}},
            {"await_file":"stop-now"},{"assistant":"Done"},
            {"hook":"Stop","fields":{"last_assistant_message":"Done"}},
            {"run":["sh","-c","echo ok > \"$HOME/stopped\""]},
            {"capture_input":"continue-input"},
            {"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_TEST_CONTINUE_SECS", "2")]);
    levels(
        &core,
        &mut c,
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_for_pending_continue(&db);
    fs::write(core.root().join("stop-now"), "")?;
    capture(&core, "stopped");
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(CONTINUE_SECS + 1));
    assert!(!core.root().join("continue-input").exists());
    let timers: (i64, i64) = db.query_row(
        "SELECT error_strike_ms, continue_ms FROM pane_launches",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(timers, (0, 0));
    Ok(())
}

#[test]
fn quota_authentication_failure_waits_for_login_with_next_level() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"hook":"StopFailure","fields":{"error":"authentication_failed","last_assistant_message":"Please run /login"}},
            {"await_file":"hold"}]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        &[("claude", "level-claude"), ("agy", "level-agy")],
    )?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["state"]["activity"]["reason"] == "auth",
    )[0]
    .clone();
    assert_eq!(
        pane["state"]["activity"]["actions"],
        json!(["openTerminal", "nextLevel"])
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(3));
    assert!(!core.root().join("next-launch").exists());
    Ok(())
}

#[test]
fn quota_more_than_a_day_after_the_reset_time_the_pane_is_not_resumed() -> Result<()> {
    recovered_quota_stays_stopped(false)
}

#[test]
fn quota_recovery_keeps_a_persisted_manual_pane_stopped() -> Result<()> {
    recovered_quota_stays_stopped(true)
}

fn recovered_quota_stays_stopped(manual: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let status = json!({"session_id":"status","rate_limits":{"five_hour":{"used_percentage":100,"resets_at":now + 3600}}});
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"run":["sh","-c","printf '%s' \"$1\" | trp statusline","statusline",status.to_string()]},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":CLAUDE_LIMIT}},
            {"await_file":"hold"}]),
        0,
    )?;
    let (server, mut c) = control(&core);
    levels(
        &core,
        &mut c,
        &[("claude", "level-a"), ("claude", "level-b")],
    )?;
    let pane = first_pane(&mut c);
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["quotaExhausted"]["resetsAt"].is_string(),
    );
    drop(c);
    drop(server);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let id = pane["id"].as_str().unwrap();
    let due = if manual {
        db.execute("UPDATE runtime_entities SET value=json_set(value,'$.automaticModel',json('false')) WHERE kind='pane' AND id=?", [id])?;
        now as i64 * 1000
    } else {
        (now as i64 - 25 * 3600) * 1000
    };
    db.execute(
        "UPDATE pane_launches SET quota_resume_ms=? WHERE pane=?",
        rusqlite::params![due, id],
    )?;
    db.execute("DELETE FROM cli_quota", [])?;
    drop(db);
    script(
        &core,
        "claude",
        json!([{"capture_launch":"resumed-launch"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("recovery timer consumed", || {
        db.query_row(
            "SELECT quota_resume_ms=0 FROM pane_launches WHERE pane=?",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    });
    let late = call(&mut c, "pane.get", json!({"id":id}));
    if manual {
        assert_eq!(late["automaticModel"], false);
    } else {
        assert_eq!(
            late["state"]["activity"]["message"],
            "Quota reset over 24 hours ago. No automatic resume."
        );
    }
    assert!(late["terminal"].is_null());
    assert_eq!(late["state"]["activity"]["actions"], json!(["relaunch"]));
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(3));
    assert!(!core.root().join("resumed-launch").exists());
    Ok(())
}

#[test]
fn quota_same_cli_switches_the_live_terminal_after_the_gate_opens() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial"},
            {"state":"working"},{"await_file":"limit"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":"You've hit your Opus limit"}},
            {"await_file":"idle"},{"state":"idle"},{"capture_input":"command"},{"wait_input":true},
            {"hook":"PreModelSwitch","fields":{"to_model":"level-sonnet"}},
            {"hook":"PostModelSwitch","fields":{"to_model":"level-sonnet"}},
            {"run":["sh","-ec",r#"echo '{"model":{"id":"level-sonnet"}}' | trp statusline"#]},
            {"await_file":"second-limit"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":"You've hit your Sonnet limit"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([{"state":"idle"},{"capture_input":"third-task"},{"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = levels(
        &core,
        &mut c,
        &[
            ("claude", "level-opus"),
            ("claude", "level-sonnet"),
            ("agy", "third"),
        ],
    )?;
    capture(&core, "initial");
    let before = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["state"]["activity"]["kind"] == "working",
    )[0]
    .clone();
    fs::write(core.root().join("limit"), "")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("model quota recorded", || {
        quota_rows(&db).unwrap().len() == 1
    });
    assert!(!core.root().join("command").exists());
    fs::write(core.root().join("idle"), "")?;
    let next = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":before["id"]})),
        |p| p["currentProfileId"] == profiles[1]["id"] && p["state"]["kind"] == "known",
    );
    assert_eq!(next["terminal"], before["terminal"]);
    assert_eq!(capture(&core, "command").trim(), "/model level-sonnet");
    fs::write(core.root().join("second-limit"), "")?;
    wait_until("second model's quota report accepted", || {
        db.query_row(
        "SELECT EXISTS(SELECT 1 FROM doc_reports WHERE short=? AND json_extract(data,'$.last_assistant_message')=?)
         OR EXISTS(SELECT 1 FROM cli_quota WHERE scope='level-sonnet')",
        rusqlite::params![before["shortId"].as_str().unwrap(), "You've hit your Sonnet limit"], |r| r.get(0)).unwrap()
    });
    let rows = quota_rows(&db)?;
    assert_eq!(rows.len(), 2, "{rows:?}");
    for scope in ["level-opus", "level-sonnet"] {
        assert!(rows.iter().any(|r| r["scope"] == scope
            && r["cli"] == "claude"
            && r["machine"] == before["machineId"]));
    }
    let third = wait_agy_switch_working(
        &mut c,
        &db,
        &before["id"],
        2,
        "second rate-limit switch to agy delivery finishes",
    );
    assert!(capture(&core, "third-task").contains("handoff-"));
    assert_eq!(third["currentProfileId"], profiles[2]["id"]);
    assert_ne!(third["terminal"], before["terminal"]);
    Ok(())
}

#[test]
fn quota_manual_model_stays_in_its_terminal_when_the_cli_limit_is_reached() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial"},
            {"state":"working"},{"state":"idle"},{"hook":"PostModelSwitch","fields":{"to_model":"level-b"}},
            {"await_file":"limit"},{"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":"You've hit your Sonnet limit"}},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":CLAUDE_LIMIT}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = levels(
        &core,
        &mut c,
        &[
            ("claude", "level-a"),
            ("claude", "level-b"),
            ("agy", "next"),
        ],
    )?;
    let manual = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["automaticModel"] == false,
    )[0]
    .clone();
    assert_eq!(manual["currentProfileId"], profiles[1]["id"]);
    fs::write(core.root().join("limit"), "")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("manual quota recorded", || {
        db.query_row("SELECT (SELECT count(*) FROM cli_quota)=2 AND NOT EXISTS(SELECT 1 FROM pane_signals WHERE pane=?)",
            [manual["id"].as_str().unwrap()], |r| r.get(0)).unwrap()
    });
    let current = call(&mut c, "pane.get", json!({"id":manual["id"]}));
    assert_eq!(current["terminal"], manual["terminal"]);
    assert_eq!(current["state"]["kind"], "known");
    assert_eq!(current["currentProfileId"], profiles[1]["id"]);
    assert_eq!(current["automaticModel"], false);
    let rows = quota_rows(&db)?;
    for scope in ["", "level-b"] {
        assert!(rows.iter().any(|r| r["scope"] == scope
            && r["cli"] == "claude"
            && r["machine"] == manual["machineId"]));
    }
    assert_ne!(
        super::add_panes::hc_get(&core, manual["terminal"]["hcTerminalId"].as_str().unwrap())["state"],
        "finished"
    );
    Ok(())
}

#[test]
fn cross_machine_quota_return_waits_for_the_active_turn() -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    let (_server, mut c) = control(&primary);
    let manager = setup(&mut c, &primary, "", json!([]));
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let local = core_id(&primary);
    let remote = core_id(&worker);
    add_panes::insert_ssh_machine(&db, &local, "primary")?;
    add_panes::insert_ssh_machine(&db, &remote, "worker")?;
    let profiles: Vec<_> = [(&local, "primary"), (&remote, "worker")]
        .into_iter()
        .map(|(id, name)| {
            call(
                &mut c,
                "cliProfile.create",
                json!({
                    "name":name,"cli":"claude","model":name,"flags":[],"machineId":id
                }),
            )
        })
        .collect();
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Quota return","roles":[{
            "roleId":"role:reviewer","count":1,"cliOrder":[profiles[0]["id"],profiles[1]["id"]],"overrides":"","skills":[]
        }]}}),
    );
    let reset = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 3600;
    script(
        &primary,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial"},
        {"await_file":"exhaust"},{"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":format!("Usage limit reached|{reset}")}},{"await_file":"hold"}]),
        0,
    )?;
    script(
        &worker,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"received"},
        {"state":"working"},{"await_file":"finish-turn"},{"state":"idle"},{"hook":"Stop"},{"await_file":"hold"}]),
        0,
    )?;
    start_session(&mut c, &primary, &manager, &team, "quota-return")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    capture(&primary, "initial");
    script(
        &primary,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"returned"},{"state":"working"},{"await_file":"hold"}]),
        0,
    )?;
    fs::write(primary.root().join("exhaust"), "")?;
    let request = json!({"id":pane["id"]});
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", request.clone()),
        |p| p["machineId"] == remote && p["state"]["activity"]["kind"] == "working",
    );
    assert!(capture(&worker, "received").contains("handoff-"));
    let busy_target = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Worker alternative","cli":"claude","model":"alternative","flags":[],"machineId":remote}),
    );
    let rejected = c.rpc(
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"profileId":busy_target["id"]}),
    );
    assert!(
        rejected["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("running")),
        "{rejected}"
    );
    let running = call(&mut c, "pane.get", request.clone());
    assert_eq!(running["automaticModel"], true);
    assert_eq!(running["currentProfileId"], profiles[1]["id"]);
    db.execute(
        "UPDATE cli_quota SET until_ms=unixepoch('subsec')*1000-1 WHERE machine=?",
        [&local],
    )?;
    assert_eq!(
        db.execute(
            "UPDATE quota_returns SET resets_ms=unixepoch('subsec')*1000-1 WHERE owner=?",
            [pane["id"].as_str().unwrap()]
        )?,
        1
    );
    call(
        &mut c,
        "client.seen",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"at":"2026-12-12T00:00:00Z"}),
    );
    wait_until("quota reset observed during the active turn", || {
        db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM cli_quota WHERE machine=?)",
            [&local],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(
        call(&mut c, "pane.get", request.clone())["machineId"],
        remote
    );
    fs::write(worker.root().join("finish-turn"), "")?;
    assert!(capture(&primary, "returned").contains("handoff-"));
    let back = call(&mut c, "pane.get", request);
    assert_eq!(back["currentProfileId"], profiles[0]["id"]);
    assert_eq!(back["machineId"], local);
    Ok(())
}
