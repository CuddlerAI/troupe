use super::*;

pub(super) fn script(core: &HcSession, cli: &str, steps: Value, exit_code: i32) -> Result<()> {
    fs::write(
        core.root().join(format!("{cli}.json")),
        json!({"steps":steps,"exit_code":exit_code}).to_string(),
    )?;
    Ok(())
}

pub(super) fn capture(core: &HcSession, name: &str) -> String {
    let path = core.root().join(name);
    wait_until(name, || {
        fs::metadata(&path).is_ok_and(|meta| meta.len() > 0)
    });
    fs::read_to_string(path).unwrap()
}

pub(super) fn launched_with(core: &HcSession, name: &str, option: &str, argument: &str) {
    let launch: Value = serde_json::from_str(&capture(core, name)).unwrap();
    assert!(
        launch["argv"]
            .as_array()
            .unwrap()
            .windows(2)
            .any(|pair| pair[0] == option && pair[1] == argument),
        "{launch}"
    );
}

fn two_levels(core: &HcSession, c: &mut Client) -> Result<(Value, Value)> {
    role_levels(core, c, "claude", "agy")
}

fn role_levels(
    core: &HcSession,
    c: &mut Client,
    first_cli: &str,
    next_cli: &str,
) -> Result<(Value, Value)> {
    role_repo(core, &[])?;
    let manager = setup(c, core, "", json!([]));
    let profile = |c: &mut Client, cli: &str, model: String| {
        call(
            c,
            "cliProfile.create",
            json!({"name":model,"cli":cli,"model":model,"reasoning":"medium","flags":[]}),
        )
    };
    let first = profile(c, first_cli, format!("level-{first_cli}"));
    let second = profile(
        c,
        next_cli,
        if next_cli == first_cli {
            "target-model".into()
        } else {
            format!("level-{next_cli}")
        },
    );
    let team = call(
        c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"levels","roles":[{"roleId":"role:reviewer","count":1,
        "cliOrder":[first["id"],second["id"]],"overrides":"","skills":[]}]}}),
    );
    let session = call(
        c,
        "session.create",
        json!({"name":"fallback","managerId":manager["id"],"teamId":team["id"]}),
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
        "fallback",
    )?;
    call(
        c,
        "worktree.create",
        json!({"name":"fallback","sessionId":session["id"]}),
    );
    Ok((first, second))
}

#[test]
fn fallback_crash_before_delivery_resumes_then_second_crash_switches_cli() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},{"await_file":"exit-first"}]),
        3,
    )?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},{"capture_input":"next-input"},{"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (first, second) = two_levels(&core, &mut c)?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    assert_eq!(pane["currentProfileId"], first["id"]);
    let saved_id = pane["currentCliSession"]["sessionId"].as_str().unwrap();
    assert!(capture(&core, "initial-input").contains("task.md"));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let sending: String = db.query_row(
        "SELECT delivery FROM pane_launches WHERE pane=?",
        [pane["id"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_ne!(sending, "complete");
    script(
        &core,
        "claude",
        json!([{"capture_launch":"resumed-launch"},{"state":"idle"},{"capture_input":"resumed-input"},{"await_file":"exit-second"}]),
        3,
    )?;
    fs::write(core.root().join("exit-first"), "")?;
    launched_with(&core, "resumed-launch", "--resume", saved_id);
    launched_with(&core, "resumed-launch", "--model", "level-claude");
    assert!(capture(&core, "resumed-input").contains("Resume where you left off"));
    let resumed = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert!(resumed["terminal"].is_object());
    assert_ne!(resumed["terminal"], pane["terminal"]);
    assert_eq!(resumed["currentProfileId"], first["id"]);
    fs::write(core.root().join("exit-second"), "")?;
    launched_with(&core, "next-launch", "--model", "level-agy");
    let launch: Value = serde_json::from_str(&capture(&core, "next-launch"))?;
    assert!(
        !launch["argv"]
            .as_array()
            .unwrap()
            .contains(&json!(saved_id))
    );
    let message = capture(&core, "next-input");
    assert!(message.contains("handoff-"), "{message}");
    let switched = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(switched["currentProfileId"], second["id"]);
    assert_eq!(switched["machineId"], pane["machineId"]);
    let remaining:i64=db.query_row("SELECT until_ms-CAST(unixepoch('subsec')*1000 AS INTEGER) FROM cli_unavailable WHERE machine=? AND cli='claude'", [pane["machineId"].as_str().unwrap()], |r| r.get(0))?;
    assert!((1_740_000..=1_800_000).contains(&remaining));
    Ok(())
}

#[test]
fn long_lived_unreported_cli_crashes_resume_once_then_mark_the_cli() -> Result<()> {
    long_lived_crashes(None)
}

#[test]
fn long_lived_crashes_recover_with_either_watcher_first() -> Result<()> {
    long_lived_crashes(Some("ordered-crash-exits"))
}

fn long_lived_crashes(proxy_mode: Option<&str>) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let lifetime = if cfg!(feature = "test-support") {
        "3"
    } else {
        "31"
    };
    script(
        &core,
        "claude",
        json!([
            {"screen":"starting CLI"}, {"hook":"SessionStart"},
            {"await_file":"crash-first"}, {"run":["sleep",lifetime]}
        ]),
        7,
    )?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"}, {"capture_input":"next-task"}, {"state":"working"}, {"hook":"SessionStart"}, {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_proxy, _server, mut c) = if let Some(mode) = proxy_mode {
        let (proxy, server, client) =
            control_through_proxy_with_env(&core, mode, SHORT_STARTUP_WATCH);
        (Some(proxy), server, client)
    } else {
        let (server, client) = control_with(&core, SHORT_STARTUP_WATCH);
        (None, server, client)
    };
    let (first, next) = two_levels(&core, &mut c)?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |rows| rows[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    let saved = pane["currentCliSession"]["sessionId"].as_str().unwrap();
    assert_eq!(pane["currentProfileId"], first["id"]);
    script(
        &core,
        "claude",
        json!([
            {"screen":"resuming CLI"}, {"capture_launch":"same-level"},
            {"await_file":"crash-again"}, {"run":["sleep",lifetime]}
        ]),
        7,
    )?;
    fs::write(core.root().join("crash-first"), "")?;
    launched_with(&core, "same-level", "--resume", saved);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let marks = || {
        db.query_row(
            "SELECT count(*) FROM cli_unavailable WHERE machine=? AND cli='claude'",
            [pane["machineId"].as_str().unwrap()],
            |r| r.get::<_, i64>(0),
        )
    };
    assert_eq!(marks()?, 0);
    fs::write(core.root().join("crash-again"), "")?;
    if proxy_mode.is_some() {
        let delivery = wait_within(
            std::time::Duration::from_secs(60),
            || {
                json!(
                    db.query_row(
                        "SELECT delivery FROM pane_launches WHERE pane=?",
                        [pane["id"].as_str().unwrap()],
                        |r| r.get::<_, String>(0)
                    )
                    .unwrap()
                )
            },
            |value| matches!(value.as_str(), Some("complete" | "stopping" | "failed")),
        );
        assert_eq!(delivery, "complete");
        fs::write(core.root().join("proxy.sock.release"), "")?;
    }
    capture(&core, "next-task");
    let changed = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(changed["currentProfileId"], next["id"]);
    assert_eq!(marks()?, 1);
    let cause: String = db.query_row(
        "SELECT json_extract(event,'$.reason.cause') FROM events WHERE json_extract(event,'$.reason.kind')='levelChanged' AND json_extract(event,'$.paneId')=?",
        [pane["id"].as_str().unwrap()], |r| r.get(0))?;
    assert_eq!(cause, "crash");
    Ok(())
}

#[test]
fn fallback_missing_first_cli_starts_second_on_same_machine_without_switching() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let machine_id = core_id(&core);
    add_panes::insert_ssh_machine(&db, &machine_id, "fixture")?;
    add_panes::set_ssh_cli_health(
        &db,
        &machine_id,
        json!([{"cli":"claude","version":null,"versionStatus":"missing","login":"unknown"}]),
    )?;
    script(&core, "claude", json!([{"capture_launch":"unexpected"}]), 0)?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"installed"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_, second) = two_levels(&core, &mut c)?;
    launched_with(&core, "installed", "--model", "level-agy");
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    assert_eq!(pane["currentProfileId"], second["id"]);
    assert_eq!(pane["machineId"], machine_id);
    assert!(!core.root().join("unexpected").exists());
    let history = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":pane["sessionId"],"limit":50}),
    );
    assert!(
        history["entries"].as_array().unwrap().iter().any(|entry| {
            entry["content"]["kind"] == "hcNotice"
                && entry["content"]["text"].as_str().is_some_and(|text| {
                    text.contains("level-claude")
                        && text.contains("fixture")
                        && text.contains("not installed")
                })
        }),
        "{history}"
    );
    let switches:i64=db.query_row("SELECT count(*) FROM events WHERE json_extract(event,'$.change.entity.value.id')=? AND json_extract(event,'$.change.entity.value.state.kind')='switching'",[pane["id"].as_str().unwrap()],|r|r.get(0))?;
    assert_eq!(switches, 0);
    Ok(())
}

#[test]
fn profile_tiers_skip_unavailable_machines_and_pause_until_manually_advanced() -> Result<()> {
    let core = HcSession::start()?;
    let desktop = HcSession::start()?;
    let _route = core.add_remote("desktop", &desktop)?;
    install(&core)?;
    install(&desktop)?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let desk = core_id(&desktop);
    add_panes::insert_ssh_machine(&db, &desk, "desktop")?;
    add_panes::insert_ssh_machine(&db, "machine:asleep", "laptop")?;
    add_panes::set_ssh_cli_health(
        &db,
        &desk,
        json!([
            {"cli":"agy","versionStatus":"missing","version":null,"login":"unknown"},
            {"cli":"claude","versionStatus":"supported","version":"1.0","login":"loggedOut"}
        ]),
    )?;
    let mut order = Vec::new();
    for (name, cli, machine) in [
        ("Sleeping", "claude", Some("machine:asleep")),
        ("Retired", "claude", Some("machine:removed")),
        ("Missing", "agy", Some(desk.as_str())),
        ("Sign in", "claude", Some(desk.as_str())),
        ("Legacy", "codex", None),
    ] {
        let profile = call(
            &mut c,
            "cliProfile.create",
            json!({"name":name, "cli":cli,
            "machineId":machine,"model":"fixture","flags":[]}),
        );
        order.push(profile["id"].clone());
    }
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Mixed","roles":[{
            "roleId":"role:expert","count":1,"cliOrder":order,"overrides":"","skills":[]
        }]}}),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!(order);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    let session = call(
        &mut c,
        "session.create",
        json!({"name":"Ordered","managerId":manager["id"],"teamId":team["id"]}),
    );
    assert_eq!(
        session["managerState"]["activity"]["reason"], "auth",
        "{session}"
    );
    assert_eq!(session["currentProfileId"], order[3]);
    assert_eq!(session["managerMachineId"], desk);
    assert!(session["managerTerminal"].is_null());
    assert_eq!(
        session["managerState"]["activity"]["actions"],
        json!(["relaunch", "nextLevel"])
    );
    let notices = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":50}),
    );
    let skipped = notices["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["content"]["kind"] == "hcNotice")
        .map(|e| e["content"]["text"].as_str().unwrap())
        .collect::<Vec<_>>()
        .join(" ");
    for reason in [
        "laptop",
        "offline",
        "machine:removed",
        "removed",
        "desktop",
        "not installed",
    ] {
        assert!(skipped.contains(reason), "{skipped}");
    }
    let resumed = call(&mut c, "session.nextLevel", json!({"id":session["id"]}));
    assert_eq!(resumed["currentProfileId"], order[4], "{resumed}");
    assert_eq!(
        resumed["managerTerminal"]["machineId"],
        core_id(&core),
        "{resumed}"
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    fs::write(
        core.root()
            .join(c.project_runs("sample"))
            .join(number)
            .join("task.md"),
        "Ordered",
    )?;
    call(
        &mut c,
        "worktree.create",
        json!({"name":"Ordered","sessionId":session["id"]}),
    );
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |p| p[0]["state"]["activity"]["reason"] == "auth",
    )[0]
    .clone();
    assert_eq!(pane["currentProfileId"], order[3], "{pane}");
    assert_eq!(pane["machineId"], desk);
    assert!(pane["terminal"].is_null());
    assert_eq!(
        pane["state"]["activity"]["actions"],
        json!(["openTerminal", "relaunch", "nextLevel"])
    );
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    let resumed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["terminal"].is_object(),
    );
    assert_eq!(resumed["currentProfileId"], order[4], "{resumed}");
    assert_eq!(
        resumed["terminal"]["machineId"],
        core_id(&core),
        "{resumed}"
    );
    Ok(())
}

#[test]
fn a_failed_launch_keeps_its_startup_error_when_the_exit_arrives_later() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(&core, "claude", json!([]), 0)?;
    role_repo(&core, &[])?;
    let (server, mut client) = control(&core);
    let panes = start_role(&core, &mut client, "claude", "role:reviewer", json!([]));
    let id = &panes[0]["id"];
    let failed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.get", json!({"id":id})),
        |pane| {
            pane["state"]["activity"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("Two launches failed at this level"))
        },
    );
    assert_eq!(
        failed["state"]["activity"]["actions"],
        json!(["relaunch", "nextLevel"])
    );
    drop(client);
    drop(server);

    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let short = failed["shortId"].as_str().unwrap();
    let token: String = db.query_row(
        "SELECT token FROM doc_routes WHERE short=? AND token IS NOT NULL",
        [short],
        |r| r.get(0),
    )?;
    for body in [
        json!({"hook_event_name":"StopFailure","error":"authentication_failed"}),
        json!({"hook_event_name":"StopFailure","error":"rate_limit","error_details":"You've hit your session limit"}),
    ] {
        let mut hook = core
            .command(TRP)
            .arg("hook")
            .env(
                "TROUPE_CONTROL_ID",
                db.query_row("SELECT id FROM control_identity", [], |row| {
                    row.get::<_, String>(0)
                })?,
            )
            .env("TROUPE_PANE", short)
            .env("TROUPE_TOKEN", &token)
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        serde_json::to_writer(hook.stdin.take().unwrap(), &body)?;
        assert!(hook.wait()?.success());
    }
    let (_proxy, server, mut client) = control_through_proxy(&core, "observe-finished-replay");
    assert_eq!(
        capture(&core, "proxy.sock.trace"),
        failed["terminal"]["hcTerminalId"]
    );
    wait_until("queued hooks from the finished CLI to be consumed", || {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM doc_reports WHERE short=? AND json_extract(data,'$.error')='rate_limit')
             AND NOT EXISTS(SELECT 1 FROM pane_signals WHERE pane=?)",
            rusqlite::params![short, id.as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap()
    });
    let after_exit = call(&mut client, "pane.get", json!({"id":id}));
    assert_eq!(after_exit["state"], failed["state"]);
    assert_eq!(after_exit["currentProfileId"], failed["currentProfileId"]);
    let quota: i64 = db.query_row(
        "SELECT count(*) FROM cli_quota WHERE machine=? AND cli='claude' AND scope=''",
        [failed["machineId"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(quota, 1);
    drop(client);
    drop(server);
    let address = failed["terminal"]["hcTerminalId"].as_str().unwrap();
    assert!(core.hc().args(["rm", address]).output()?.status.success());
    let (_server, mut client) = control(&core);
    let removed = wait_for(
        || call(&mut client, "pane.get", json!({"id":id})),
        |p| p["terminal"].is_null(),
    );
    assert_eq!(removed["state"], failed["state"]);
    Ok(())
}

#[test]
fn losing_the_role_run_reply_stops_the_created_terminal_before_manual_relaunch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"retry-input"},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut client) = control_through_proxy(&core, "lose-role-run-reply");
    let panes = start_role(&core, &mut client, "claude", "role:reviewer", json!([]));
    let id = &panes[0]["id"];
    let old = capture(&core, "proxy.sock.trace");
    let failed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.get", json!({"id":id})),
        |p| {
            p["state"]["activity"]["actions"] == json!(["relaunch", "nextLevel"])
                || p["terminal"].is_object()
        },
    );
    assert_eq!(
        failed["state"]["activity"]["message"],
        "Role CLI launch failed: hc terminal.run: unavailable"
    );
    assert_eq!(
        failed["state"]["activity"]["actions"],
        json!(["relaunch", "nextLevel"])
    );
    assert_eq!(add_panes::hc_get(&core, &old)["state"], "finished");
    call(&mut client, "pane.relaunch", json!({"id":id}));
    assert!(capture(&core, "retry-input").contains("task.md"));
    let retried = call(&mut client, "pane.get", json!({"id":id}));
    assert_ne!(retried["terminal"]["hcTerminalId"], old);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let marks: i64 = db.query_row(
        "SELECT count(*) FROM cli_unavailable WHERE machine=? AND cli='claude'",
        [retried["machineId"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(marks, 0);
    Ok(())
}

#[test]
fn role_launch_timeout_during_preparation_offers_manual_recovery() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let (_proxy, server, mut client) = control_through_proxy_with_env(
        &core,
        "hold-role-preparation",
        &[("TROUPE_ROLE_LAUNCH_SECS", "3")],
    );
    let panes = start_role(&core, &mut client, "claude", "role:reviewer", json!([]));
    let pane = &panes[0];
    let activity = &pane["state"]["activity"];
    assert!(pane["terminal"].is_null(), "{pane}");
    assert_eq!(activity["kind"], "blocked");
    assert_eq!(activity["reason"], "error");
    assert_eq!(
        activity["message"],
        "Role CLI launch failed: Exceeded overall limit of 3 seconds"
    );
    assert_eq!(activity["actions"], json!(["relaunch", "nextLevel"]));
    drop(client);
    drop(server);
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let (_server, mut client) = control(&core);
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"recovered"},{"await_file":"hold"}]),
        0,
    )?;
    call(&mut client, "pane.relaunch", json!({"id":pane["id"]}));
    assert!(capture(&core, "recovered").contains("task.md"));
    let recovered = call(&mut client, "pane.get", json!({"id":pane["id"]}));
    assert_role_block_edges(&mut client, &recovered, &["blocked", "unblocked"]);
    let addr = recovered["terminal"]["hcTerminalId"].as_str().unwrap();
    assert_eq!(
        add_panes::hc_get(&core, addr)["state"],
        "live",
        "{recovered}"
    );
    Ok(())
}

#[test]
fn launch_deadline_keeps_a_role_that_received_its_first_message() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"received"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_ROLE_LAUNCH_SECS", "16")]);
    let panes = start_role(&core, &mut c, "claude", "role:reviewer", json!([]));
    let id = panes[0]["id"].as_str().unwrap();
    assert!(capture(&core, "received").contains("task.md"));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let delivery = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || {
            json!(
                db.query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [id],
                    |r| r.get::<_, String>(0)
                )
                .unwrap()
            )
        },
        |v| v == "complete" || v == "failed",
    );
    assert_eq!(delivery, "complete");
    let pane = call(&mut c, "pane.get", json!({"id":id}));
    assert_ne!(pane["state"]["activity"]["reason"], "error");
    assert_eq!(
        add_panes::hc_get(&core, pane["terminal"]["hcTerminalId"].as_str().unwrap())["state"],
        "live"
    );
    Ok(())
}

#[test]
fn launch_deadline_stops_a_terminal_created_after_the_deadline() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(&core, "claude", json!([{"await_file":"hold"}]), 0)?;
    let (_proxy, _server, mut c) =
        control_through_proxy_with_env(&core, "late-role-run", &[("TROUPE_ROLE_LAUNCH_SECS", "6")]);
    let panes = start_role(&core, &mut c, "claude", "role:reviewer", json!([]));
    assert_eq!(capture(&core, "proxy.sock.pending"), "run requested");
    let id = &panes[0]["id"];
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let addr = capture(&core, "proxy.sock.trace");
    let stopped = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| p["state"]["activity"]["actions"] == json!(["relaunch", "nextLevel"]),
    );
    assert_eq!(
        stopped["state"]["activity"]["message"],
        "Role CLI launch failed: Exceeded overall limit of 6 seconds"
    );
    assert_eq!(add_panes::hc_get(&core, &addr)["state"], "finished");
    Ok(())
}

#[test]
fn launch_deadline_records_a_late_codex_trust_write() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let (_proxy, _server, mut c) = control_through_proxy_with_env(
        &core,
        "late-codex-trust",
        &[("TROUPE_ROLE_LAUNCH_SECS", "6")],
    );
    let panes = start_role(&core, &mut c, "codex", "role:rd", json!([]));
    assert_eq!(
        panes[0]["state"]["activity"]["message"],
        "Role CLI launch failed: Exceeded overall limit of 6 seconds"
    );
    let trusted = capture(&core, "proxy.sock.trace");
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_for(
        || {
            json!(
                db.query_row(
                    "SELECT count(*) FROM codex_trust WHERE path=?",
                    [&trusted],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap()
            )
        },
        |v| v == 1,
    );
    assert!(call(&mut c, "pane.get", json!({"id":panes[0]["id"]}))["terminal"].is_null());
    Ok(())
}

#[test]
fn launch_deadline_leaves_a_visible_prompt_open_for_manual_recovery() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"run":["echo","Select a theme"]},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_ROLE_LAUNCH_SECS", "8")]);
    let panes = start_role(&core, &mut c, "claude", "role:reviewer", json!([]));
    let id = &panes[0]["id"];
    let addr = panes[0]["terminal"]["hcTerminalId"].as_str().unwrap();
    let failed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| {
            p["state"]["activity"]["message"]
                == "Role CLI launch failed: Exceeded overall limit of 8 seconds"
        },
    );
    assert_eq!(
        failed["state"]["activity"]["actions"],
        json!(["openTerminal", "relaunch", "nextLevel"])
    );
    assert_eq!(failed["terminal"]["hcTerminalId"], addr);
    assert_eq!(add_panes::hc_get(&core, addr)["state"], "live");
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"recovered"},{"await_file":"hold"}]),
        0,
    )?;
    call(&mut c, "pane.relaunch", json!({"id":id}));
    assert!(capture(&core, "recovered").contains("task.md"));
    assert_eq!(add_panes::hc_get(&core, addr)["state"], "finished");
    Ok(())
}

#[test]
fn checking_screen_recovers_after_transient_read_error() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"run":["echo","Select a theme"]},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy_with_env(
        &core,
        "checking-screen-read",
        &[("TROUPE_ROLE_LAUNCH_SECS", "6")],
    );
    let panes = start_role(&core, &mut c, "claude", "role:reviewer", json!([]));
    let id = panes[0]["id"].as_str().unwrap();
    let addr = panes[0]["terminal"]["hcTerminalId"].as_str().unwrap();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || {
            json!(
                db.query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [id],
                    |r| r.get::<_, String>(0)
                )
                .unwrap()
            )
        },
        |v| v == "checkingScreen",
    );
    let checking = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(
        checking["state"]["activity"]["message"],
        "Role CLI launch failed: Exceeded overall limit of 6 seconds"
    );
    assert_eq!(
        checking["state"]["activity"]["actions"],
        json!(["openTerminal", "relaunch", "nextLevel"])
    );
    assert_eq!(add_panes::hc_get(&core, addr)["state"], "live");
    fs::write(core.root().join("proxy.sock.read-ok"), "")?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || {
            json!(
                db.query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [id],
                    |r| r.get::<_, String>(0)
                )
                .unwrap()
            )
        },
        |v| v == "failed",
    );
    let settled = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(settled["state"], checking["state"]);
    assert_eq!(settled["terminal"]["hcTerminalId"], addr);
    assert_eq!(add_panes::hc_get(&core, addr)["state"], "live");
    Ok(())
}

#[test]
fn checking_screen_concurrent_relaunch_does_not_overwrite_with_stopping() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"run":["echo","Select a theme"]},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy_with_env(
        &core,
        "checking-screen-race",
        &[("TROUPE_ROLE_LAUNCH_SECS", "6")],
    );
    let panes = start_role(&core, &mut c, "claude", "role:reviewer", json!([]));
    let id = panes[0]["id"].as_str().unwrap();
    let addr = panes[0]["terminal"]["hcTerminalId"].as_str().unwrap();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || {
            json!(
                db.query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [id],
                    |r| r.get::<_, String>(0)
                )
                .unwrap()
            )
        },
        |v| v == "checkingScreen",
    );
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"recovered"},{"await_file":"hold"}]),
        0,
    )?;
    let reply = c.rpc("pane.relaunch", json!({"id":id}));
    assert!(reply.get("error").is_none(), "{reply}");
    assert_eq!(capture(&core, "proxy.sock.trace"), addr);
    assert!(capture(&core, "recovered").contains("task.md"));
    assert_eq!(add_panes::hc_get(&core, addr)["state"], "finished");
    let relaunched = call(&mut c, "pane.get", json!({"id":id}));
    let new_addr = relaunched["terminal"]["hcTerminalId"].as_str().unwrap();
    assert_ne!(new_addr, addr);
    assert_eq!(add_panes::hc_get(&core, new_addr)["state"], "live");
    Ok(())
}

#[test]
fn checking_screen_concurrent_next_level_does_not_leave_dirty_profile() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"run":["echo","Select a theme"]},{"await_file":"hold"}]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([{"state":"idle"},{"capture_input":"next-received"},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy_with_env(
        &core,
        "checking-screen-race",
        &[("TROUPE_ROLE_LAUNCH_SECS", "6")],
    );
    let (_first, second) = two_levels(&core, &mut c)?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |p| p[0]["terminal"].is_object(),
    )[0]
    .clone();
    let id = pane["id"].as_str().unwrap();
    let addr = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || {
            json!(
                db.query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [id],
                    |r| r.get::<_, String>(0)
                )
                .unwrap()
            )
        },
        |v| v == "checkingScreen",
    );
    let reply = c.rpc("pane.nextLevel", json!({"id":id}));
    assert!(reply.get("error").is_none(), "{reply}");
    assert_eq!(capture(&core, "proxy.sock.trace"), addr);
    assert!(capture(&core, "next-received").contains("task.md"));
    assert_eq!(add_panes::hc_get(&core, addr)["state"], "finished");
    let switched = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(switched["currentProfileId"], second["id"]);
    let new_addr = switched["terminal"]["hcTerminalId"].as_str().unwrap();
    assert_ne!(new_addr, addr);
    assert_eq!(add_panes::hc_get(&core, new_addr)["state"], "live");
    Ok(())
}

#[test]
fn checking_screen_ignores_late_stop_failure_and_model_hook() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"run":["echo","Select a theme"]},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy_with_env(
        &core,
        "checking-screen-read",
        &[("TROUPE_ROLE_LAUNCH_SECS", "6")],
    );
    let panes = start_role(&core, &mut c, "claude", "role:reviewer", json!([]));
    let id = panes[0]["id"].as_str().unwrap();
    let short = panes[0]["shortId"].as_str().unwrap();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || {
            json!(
                db.query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [id],
                    |r| r.get::<_, String>(0)
                )
                .unwrap()
            )
        },
        |v| v == "checkingScreen",
    );
    let before = call(&mut c, "pane.get", json!({"id":id}));
    let token: String = db.query_row(
        "SELECT token FROM doc_routes WHERE short=? AND token IS NOT NULL",
        [short],
        |r| r.get(0),
    )?;
    for body in [
        json!({"hook_event_name":"SessionStart","model":"claude-late-model"}),
        json!({"hook_event_name":"StopFailure","error":"authentication_failed"}),
        json!({"hook_event_name":"StopFailure","error":"rate_limit","error_details":"You've hit your session limit"}),
    ] {
        let mut hook = core
            .command(TRP)
            .arg("hook")
            .env(
                "TROUPE_CONTROL_ID",
                db.query_row("SELECT id FROM control_identity", [], |row| {
                    row.get::<_, String>(0)
                })?,
            )
            .env("TROUPE_PANE", short)
            .env("TROUPE_TOKEN", &token)
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        serde_json::to_writer(hook.stdin.take().unwrap(), &body)?;
        assert!(hook.wait()?.success());
    }
    wait_until("late hooks during checkingScreen to be consumed", || {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM doc_reports WHERE short=? AND json_extract(data,'$.error')='rate_limit')
             AND NOT EXISTS(SELECT 1 FROM pane_signals WHERE pane=?)",
            rusqlite::params![short, id],
            |r| r.get(0),
        )
        .unwrap()
    });
    let after = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(after["state"], before["state"]);
    assert_eq!(after["currentProfileId"], before["currentProfileId"]);
    assert_eq!(
        after["state"]["activity"]["actions"],
        json!(["openTerminal", "relaunch", "nextLevel"])
    );
    let quota: i64 = db.query_row(
        "SELECT count(*) FROM cli_quota WHERE machine=? AND cli='claude' AND scope=''",
        [before["machineId"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(quota, 1);
    let observed: Option<String> = db.query_row(
        "SELECT observed_model FROM pane_launches WHERE pane=?",
        [id],
        |r| r.get(0),
    )?;
    assert_eq!(observed, None);
    Ok(())
}

#[test]
fn checking_screen_ignores_nonzero_exit_without_crashing_or_relaunching() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"run":["echo","Select a theme"]},{"await_file":"exit-now"}]),
        3,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy_with_env(
        &core,
        "checking-screen-read",
        &[("TROUPE_ROLE_LAUNCH_SECS", "6")],
    );
    let panes = start_role(&core, &mut c, "claude", "role:reviewer", json!([]));
    let id = panes[0]["id"].as_str().unwrap();
    let addr = panes[0]["terminal"]["hcTerminalId"].as_str().unwrap();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || {
            json!(
                db.query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [id],
                    |r| r.get::<_, String>(0)
                )
                .unwrap()
            )
        },
        |v| v == "checkingScreen",
    );
    fs::write(core.root().join("exit-now"), "")?;
    assert_eq!(capture(&core, "proxy.sock.consumed"), addr);
    let settled = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| p["state"]["activity"]["actions"] == json!(["relaunch", "nextLevel"]),
    );
    assert_eq!(settled["state"]["activity"]["reason"], "error");
    assert_eq!(
        settled["state"]["activity"]["message"],
        "Role CLI launch failed: Exceeded overall limit of 6 seconds"
    );
    let (crash_count, generation): (i64, i64) = db.query_row(
        "SELECT crash_count,launch_generation FROM pane_launches WHERE pane=?",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(crash_count, 0);
    assert_eq!(generation, 0);
    let listed: Value = serde_json::from_slice(
        &core
            .hc()
            .args([
                "ls",
                "--all",
                "--json",
                "--label",
                &format!("troupe-pane={id}"),
            ])
            .output()?
            .stdout,
    )?;
    assert_eq!(listed["terminals"].as_array().unwrap().len(), 1);
    Ok(())
}

#[test]
fn retained_prompt_relaunch_while_archiving_returns_contract_error_without_stopping() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"run":["echo","Select a theme"]},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_ROLE_LAUNCH_SECS", "8")]);
    let panes = start_role(&core, &mut c, "claude", "role:rd", json!([]));
    let id = panes[0]["id"].as_str().unwrap();
    let wt_id = panes[0]["worktreeId"].as_str().unwrap();
    let addr = panes[0]["terminal"]["hcTerminalId"].as_str().unwrap();
    let failed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| {
            p["state"]["activity"]["message"]
                == "Role CLI launch failed: Exceeded overall limit of 8 seconds"
        },
    );
    assert_eq!(
        failed["state"]["activity"]["actions"],
        json!(["openTerminal", "relaunch", "nextLevel"])
    );
    assert_eq!(add_panes::hc_get(&core, addr)["state"], "live");
    let waiting = call(&mut c, "worktree.abandon", json!({"id":wt_id}));
    assert_eq!(waiting["archiveProgress"]["status"], "blocked");
    let refused = c.rpc("pane.relaunch", json!({"id":id}));
    assert_eq!(refused["error"]["code"], -32602);
    assert_eq!(
        refused["error"]["message"],
        "Cannot relaunch this Pane during archival"
    );
    assert_eq!(add_panes::hc_get(&core, addr)["state"], "live");
    Ok(())
}

#[test]
fn expired_launch_with_a_prompt_survives_restart_and_stops_before_next_level() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"run":["echo","Select a theme"]},{"await_file":"hold"}]),
        0,
    )?;
    let (server, mut c) = control(&core);
    two_levels(&core, &mut c)?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |p| p[0]["terminal"].is_object(),
    )[0]
    .clone();
    let addr = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    wait_until("old terminal printed its prompt", || {
        let output = core.hc().args(["read", addr]).output().unwrap();
        String::from_utf8_lossy(&output.stdout).contains("Select a theme")
    });
    drop(c);
    drop(server);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(db.execute("UPDATE pane_launches SET launch_began_ms=started_ms-120000 WHERE pane=? AND started_ms>0 AND delivery='pending'",[pane["id"].as_str().unwrap()])?,1);
    let (_server, mut c) = control(&core);
    let failed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["reason"] == "error",
    );
    assert_eq!(
        failed["state"]["activity"]["actions"],
        json!(["openTerminal", "relaunch", "nextLevel"])
    );
    assert_eq!(add_panes::hc_get(&core, addr)["state"], "live");
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    assert_eq!(add_panes::hc_get(&core, addr)["state"], "finished");
    Ok(())
}

#[test]
fn expired_launch_on_restart_fails_before_starting_a_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, server, mut client) = control_through_proxy(&core, "hold-role-preparation");
    two_levels(&core, &mut client)?;
    capture(&core, "proxy.sock.preparing");
    let panes = call(&mut client, "pane.list", json!({}));
    let id = &panes[0]["id"];
    assert!(panes[0]["terminal"].is_null());
    drop(client);
    drop(server);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(db.execute(
        "UPDATE pane_launches SET launch_began_ms=launch_began_ms-120000 WHERE pane=? AND launch_began_ms>0 AND delivery='pending'",
        [id.as_str().unwrap()],
    )?, 1);
    let (_server, mut client) = control(&core);
    let failed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.get", json!({"id":id})),
        |p| p["state"]["activity"]["actions"] == json!(["relaunch", "nextLevel"]),
    );
    assert_eq!(
        failed["state"]["activity"]["message"],
        "Role CLI launch failed: Exceeded overall limit of 120 seconds"
    );
    assert!(failed["terminal"].is_null());
    Ok(())
}

#[test]
fn role_first_input_reaches_the_same_terminal_after_its_output_settles() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},
            {"run":["sh","-c", r#"while [ ! -f "$HOME/quiet" ]; do echo starting; sleep .05; done"#]},
            {"capture_input":"first-input"},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut client) = control_through_proxy(&core, "observe-unsettled-input");
    let panes = start_role(&core, &mut client, "claude", "role:reviewer", json!([]));
    let terminal = &panes[0]["terminal"]["hcTerminalId"];
    assert_eq!(capture(&core, "proxy.sock.trace"), *terminal);
    fs::write(core.root().join("quiet"), "")?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.get", json!({"id":panes[0]["id"]})),
        |p| core.root().join("first-input").exists() || p["state"]["activity"]["reason"] == "error",
    );
    assert_eq!(pane["terminal"]["hcTerminalId"], *terminal);
    assert!(core.root().join("first-input").exists(), "{pane}");
    assert!(capture(&core, "first-input").contains("task.md"));
    Ok(())
}

#[test]
fn rejected_terminal_run_keeps_the_role_cli_available() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let (_proxy, _server, mut client) = control_through_proxy(&core, "reject-role-run");
    let panes = start_role(&core, &mut client, "claude", "role:reviewer", json!([]));
    let id = &panes[0]["id"];
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.get", json!({"id":id})),
        |pane| pane["state"]["activity"]["actions"] == json!(["relaunch", "nextLevel"]),
    );
    assert!(pane["terminal"].is_null(), "{pane}");
    assert_eq!(
        pane["state"]["activity"]["message"],
        "Role CLI launch failed: hc terminal.run: unavailable"
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let marks: i64 = db.query_row(
        "SELECT count(*) FROM cli_unavailable WHERE machine=? AND cli='claude'",
        [core_id(&core)],
        |row| row.get(0),
    )?;
    assert_eq!(marks, 0);
    Ok(())
}

#[test]
fn failed_first_input_stops_the_still_running_role_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"await_file":"report-after-stop"},
            {"state":"working"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, server, mut client) = control_through_proxy(&core, "fail-first-input");
    let panes = start_role(&core, &mut client, "claude", "role:reviewer", json!([]));
    let id = &panes[0]["id"];
    let terminal = capture(&core, "proxy.sock.trace");
    assert_eq!(capture(&core, "proxy.sock.stop"), terminal);
    assert_eq!(add_panes::hc_get(&core, &terminal)["state"], "live");
    let waiting = call(&mut client, "pane.get", json!({"id":id}));
    let activity = &waiting["state"]["activity"];
    assert_eq!(activity["kind"], "blocked");
    assert_eq!(activity["reason"], "error");
    assert_eq!(
        activity["message"],
        "Stopping terminal after failed Role launch"
    );
    assert_eq!(activity["actions"], json!([]));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let cursor: i64 = db.query_row("SELECT max(sequence) FROM events", [], |r| r.get(0))?;
    let before = add_panes::hc_get(&core, &terminal)["turn"]
        .as_i64()
        .unwrap();
    fs::write(core.root().join("report-after-stop"), "")?;
    wait_until(
        "the stopped launch's working/idle turn to be consumed",
        || {
            db.query_row(
                "SELECT observed_turn > ? FROM pane_launches WHERE pane=?",
                rusqlite::params![before, id.as_str().unwrap()],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        },
    );
    assert_eq!(
        call(&mut client, "pane.get", json!({"id":id}))["state"],
        waiting["state"]
    );
    let changes: i64 = db.query_row(
        "SELECT count(*) FROM events WHERE sequence>? AND json_extract(event,'$.kind')='paneStateChanged'
         AND json_extract(event,'$.paneId')=? AND json_extract(event,'$.state.activity.kind') IN ('working','idle')",
        rusqlite::params![cursor, id.as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(changes, 0);
    let relaunch = client.rpc("pane.relaunch", json!({"id":id}));
    assert_eq!(relaunch["error"]["code"], -32602);
    assert_eq!(
        relaunch["error"]["message"],
        "This Pane cannot be relaunched"
    );
    let resume = client.rpc("pane.resume", json!({"id":id}));
    assert_eq!(
        resume["error"]["message"],
        "Stopping terminal after failed Role launch"
    );
    drop(client);
    drop(server);
    let (_server, mut client) = control(&core);
    let failed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.get", json!({"id":id})),
        |p| p["state"]["activity"]["actions"] == json!(["relaunch", "nextLevel"]),
    );
    assert_eq!(failed["terminal"]["hcTerminalId"], terminal);
    assert!(
        failed["state"]["activity"]["message"]
            .as_str()
            .unwrap()
            .contains("hc terminal.send: unavailable")
    );
    let stopped = add_panes::hc_get(&core, &terminal);
    assert_eq!(stopped["state"], "finished");
    assert_eq!(stopped["reason"], "killed");
    assert_eq!(
        call(&mut client, "pane.get", json!({"id":id}))["state"],
        failed["state"]
    );
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"retried-input"},{"await_file":"hold"}]),
        0,
    )?;
    call(&mut client, "pane.relaunch", json!({"id":id}));
    capture(&core, "retried-input");
    let retried = call(&mut client, "pane.get", json!({"id":id}));
    assert_ne!(retried["terminal"], failed["terminal"]);
    assert_eq!(retried["currentProfileId"], failed["currentProfileId"]);
    Ok(())
}

#[test]
fn removing_the_terminal_during_launch_cleanup_preserves_the_failure() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, server, mut client) = control_through_proxy(&core, "missing-during-cleanup");
    let panes = start_role(&core, &mut client, "claude", "role:reviewer", json!([]));
    let id = &panes[0]["id"];
    let terminal = capture(&core, "proxy.sock.stop");
    drop(client);
    drop(server);
    assert!(
        core.hc()
            .args(["kill", &terminal])
            .output()?
            .status
            .success()
    );
    wait_for(
        || add_panes::hc_get(&core, &terminal),
        |t| t["state"] == "finished",
    );
    assert!(core.hc().args(["rm", &terminal]).output()?.status.success());
    let socket = core.root().join("proxy.sock");
    let (_server, mut client) = control_with(&core, &[("HC_SOCKET", socket.to_str().unwrap())]);
    assert_eq!(capture(&core, "proxy.sock.missing"), terminal);
    let stopping = call(&mut client, "pane.get", json!({"id":id}));
    assert_eq!(
        stopping["state"]["activity"]["message"],
        "Stopping terminal after failed Role launch"
    );
    assert_eq!(stopping["state"]["activity"]["actions"], json!([]));
    assert_eq!(stopping["terminal"]["hcTerminalId"], terminal);
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let failed = wait_for(
        || call(&mut client, "pane.get", json!({"id":id})),
        |p| p["state"]["activity"]["actions"] == json!(["relaunch", "nextLevel"]),
    );
    assert_eq!(
        failed["state"]["activity"]["message"],
        "Role CLI launch failed: hc terminal.send: unavailable"
    );
    Ok(())
}

#[test]
fn quota_from_a_stopping_terminal_preserves_the_launch_failure() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"await_file":"report-quota"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":"You've hit your session limit · resets 3pm"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_proxy, server, mut c) = control_through_proxy(&core, "fail-first-input");
    let panes = start_role(&core, &mut c, "claude", "role:reviewer", json!([]));
    let id = &panes[0]["id"];
    let old = capture(&core, "proxy.sock.stop");
    fs::write(core.root().join("report-quota"), "")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("quota reported by the old CLI", || {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM cli_quota WHERE cli='claude')",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    let another = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":panes[0]["worktreeId"],"role":"role:reviewer","name":""}),
    );
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":another["id"]})),
        |p| p["state"]["activity"]["quotaExhausted"].is_object(),
    );
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":id}))["state"]["activity"]["message"],
        "Stopping terminal after failed Role launch"
    );
    drop(c);
    drop(server);
    let (_server, mut c) = control(&core);
    let after = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| p["state"]["activity"]["message"] != "Stopping terminal after failed Role launch",
    );
    assert!(
        after["state"]["activity"]["message"]
            .as_str()
            .unwrap()
            .contains("terminal.send"),
        "{after}"
    );
    assert_eq!(
        after["state"]["activity"]["actions"],
        json!(["relaunch", "nextLevel"])
    );
    assert_eq!(add_panes::hc_get(&core, &old)["state"], "finished");
    Ok(())
}

#[test]
fn a_stop_timeout_allows_relaunch_and_keeps_cleaning_up_only_the_old_generation() -> Result<()> {
    recover_after_stop_timeout(AfterTimeout::Relaunch)
}

#[test]
fn a_stop_timeout_allows_next_level_while_the_failed_cli_is_still_running() -> Result<()> {
    recover_after_stop_timeout(AfterTimeout::NextLevel)
}

#[test]
fn a_finished_background_stop_restores_the_original_error() -> Result<()> {
    recover_after_stop_timeout(AfterTimeout::Stay)
}

#[test]
fn a_finished_background_stop_keeps_a_replaced_pane_closed() -> Result<()> {
    recover_after_stop_timeout(AfterTimeout::ChangeRole)
}

#[derive(Clone, Copy)]
enum AfterTimeout {
    Relaunch,
    NextLevel,
    Stay,
    ChangeRole,
}

fn recover_after_stop_timeout(action: AfterTimeout) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"await_file":"late-quota"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":"You've hit your session limit · resets 3pm"}},
            {"await_file":"new-task"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":"You've hit your Opus limit"}},
            {"run":["sh","-c","touch \"$HOME/retired-hook-sent\""]},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, server, mut client) = control_through_proxy(&core, "fail-first-input");
    let (first, next) = two_levels(&core, &mut client)?;
    let old = capture(&core, "proxy.sock.stop");
    let pane = call(&mut client, "pane.list", json!({}))[0].clone();
    let id = &pane["id"];
    drop(client);
    drop(server);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.execute(
            "UPDATE failed_launch_stops SET started_ms=started_ms-119000 WHERE pane=?",
            [id.as_str().unwrap()],
        )?,
        1
    );
    let proxy_socket = core.root().join("proxy.sock");
    let (server, mut client) =
        control_with(&core, &[("HC_SOCKET", proxy_socket.to_str().unwrap())]);
    let timed_out = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.get", json!({"id":id})),
        |p| p["state"]["activity"]["actions"] == json!(["relaunch", "nextLevel"]),
    );
    assert!(timed_out["terminal"].is_null(), "{timed_out}");
    let activity = &timed_out["state"]["activity"];
    assert_eq!(activity["kind"], "blocked");
    assert_eq!(activity["reason"], "error");
    assert!(
        activity["message"]
            .as_str()
            .unwrap()
            .contains("Previous terminal still running after two minutes")
    );
    assert_eq!(add_panes::hc_get(&core, &old)["state"], "live");
    let (method, cli, profile) = match action {
        AfterTimeout::Relaunch => ("pane.relaunch", "claude", first),
        AfterTimeout::NextLevel => ("pane.nextLevel", "agy", next),
        AfterTimeout::Stay | AfterTimeout::ChangeRole => {
            if matches!(action, AfterTimeout::ChangeRole) {
                let replacement = call(
                    &mut client,
                    "pane.changeRole",
                    json!({"paneId":id,"roleId":"role:reviewer","confirmWorking":true}),
                );
                assert_eq!(replacement["replacedPaneId"], *id);
            } else {
                fs::write(core.root().join("late-quota"), "")?;
                wait_until("quota reported after the stop timeout", || {
                    db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM cli_quota WHERE cli='claude')",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap()
                });
                assert_eq!(
                    call(&mut client, "pane.get", json!({"id":id}))["state"],
                    timed_out["state"]
                );
            }
            drop(client);
            drop(server);
            let (_server, mut client) = control(&core);
            wait_until("the background stop to finish", || {
                db.query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM failed_launch_stops WHERE pane=?)",
                    [id.as_str().unwrap()],
                    |r| r.get(0),
                )
                .unwrap()
            });
            assert_eq!(add_panes::hc_get(&core, &old)["state"], "finished");
            let current = call(&mut client, "pane.get", json!({"id":id}));
            if matches!(action, AfterTimeout::ChangeRole) {
                assert_eq!(current["state"]["kind"], "closed");
            } else {
                assert_eq!(
                    current["state"]["activity"]["message"],
                    "Role CLI launch failed: hc terminal.send: unavailable"
                );
                assert_eq!(
                    current["state"]["activity"]["actions"],
                    json!(["relaunch", "nextLevel"])
                );
            }
            return Ok(());
        }
    };
    let mut steps = vec![json!({"state":"idle"}), json!({"capture_input":"new-task"})];
    if matches!(action, AfterTimeout::NextLevel) {
        steps.push(json!({"await_file":"retired-hook-sent"}));
        steps.push(json!({"hook":"PreInvocation"}));
    }
    steps.push(json!({"await_file":"hold"}));
    script(&core, cli, json!(steps), 0)?;
    if matches!(action, AfterTimeout::NextLevel) {
        fs::write(core.root().join("proxy.sock.arm"), "")?;
    }
    call(&mut client, method, json!({"id":id}));
    if matches!(action, AfterTimeout::NextLevel) {
        capture(&core, "proxy.sock.preparing");
        let switching = call(&mut client, "pane.get", json!({"id":id}));
        assert_eq!(switching["currentProfileId"], profile["id"]);
        db.execute_batch(
            "CREATE TABLE queued_quota(pane TEXT);
            CREATE TRIGGER trace_quota AFTER INSERT ON pane_signals
            WHEN json_extract(NEW.body,'$.error')='rate_limit'
            BEGIN INSERT INTO queued_quota VALUES(NEW.pane); END;",
        )?;
        fs::write(core.root().join("late-quota"), "")?;
        wait_until("quota from the previous CLI during preparation", || {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM cli_quota WHERE machine=? AND cli='claude')",
                [pane["machineId"].as_str().unwrap()],
                |r| r.get(0),
            )
            .unwrap()
        });
        let after = call(&mut client, "pane.get", json!({"id":id}));
        assert_eq!(after["state"], switching["state"]);
        assert_eq!(after["currentProfileId"], switching["currentProfileId"]);
        let queued: i64 = db.query_row(
            "SELECT count(*) FROM queued_quota WHERE pane=?",
            [id.as_str().unwrap()],
            |r| r.get(0),
        )?;
        assert_eq!(queued, 0, "the old launch must only record quota");
        fs::write(core.root().join("proxy.sock.release"), "")?;
    }
    capture(&core, "new-task");
    let relaunched = call(&mut client, "pane.get", json!({"id":id}));
    assert_eq!(relaunched["currentProfileId"], profile["id"]);
    let new = relaunched["terminal"]["hcTerminalId"].as_str().unwrap();
    assert_ne!(new, old);
    if matches!(action, AfterTimeout::NextLevel) {
        wait_until("new CLI reported after the retired CLI", || {
            db.query_row("SELECT EXISTS(SELECT 1 FROM doc_reports WHERE short=? AND json_extract(data,'$.hookEventName')='PreInvocation')",
                [pane["shortId"].as_str().unwrap()], |r| r.get(0)).unwrap()
        });
        let mut stmt = db.prepare("SELECT machine,cli,scope FROM cli_quota")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?;
        assert_eq!(
            rows,
            vec![(
                pane["machineId"].as_str().unwrap().into(),
                "claude".into(),
                String::new()
            )]
        );
        assert_eq!(add_panes::hc_get(&core, new)["state"], "live");
    }
    drop(client);
    drop(server);
    let (_server, mut client) = control(&core);
    let stopped = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || add_panes::hc_get(&core, &old),
        |t| t["state"] == "finished",
    );
    assert_eq!(stopped["reason"], "killed");
    assert_eq!(add_panes::hc_get(&core, new)["state"], "live");
    let current = call(&mut client, "pane.get", json!({"id":id}));
    assert_eq!(current["terminal"], relaunched["terminal"]);
    assert_eq!(current["state"]["activity"]["kind"], "idle");
    Ok(())
}

#[test]
fn next_level_while_stopping_a_failed_launch_preserves_the_pane_and_profile() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"await_file":"report-model"},
            {"hook":"PostModelSwitch","fields":{"to_model":"target-model"}},
            {"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, _server, mut client) = control_through_proxy(&core, "fail-first-input");
    let (first, _) = role_levels(&core, &mut client, "claude", "claude")?;
    let terminal = capture(&core, "proxy.sock.stop");
    let before = call(&mut client, "pane.list", json!({}))[0].clone();
    assert_eq!(before["terminal"]["hcTerminalId"], terminal);
    assert_eq!(before["currentProfileId"], first["id"]);
    let next = client.rpc("pane.nextLevel", json!({"id":before["id"]}));
    assert_eq!(
        next["error"]["message"],
        "Stopping terminal after failed Role launch"
    );
    assert_eq!(before["automaticModel"], true);
    fs::write(core.root().join("report-model"), "")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("stopping terminal's model report is accepted", || {
        db.query_row("SELECT EXISTS(SELECT 1 FROM doc_reports WHERE short=? AND json_extract(data,'$.to_model')='target-model')",
            [before["shortId"].as_str().unwrap()], |r| r.get(0)).unwrap()
    });
    let after = call(&mut client, "pane.get", json!({"id":before["id"]}));
    assert_eq!(after["automaticModel"], true);
    assert_eq!(after["state"], before["state"]);
    assert_eq!(after["currentProfileId"], before["currentProfileId"]);
    assert_eq!(after["terminal"], before["terminal"]);
    Ok(())
}

#[test]
fn a_replaced_terminals_nonzero_exit_does_not_restart_the_new_launch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"initial"},{"await_file":"quit"}]),
        3,
    )?;
    let (_proxy, _server, mut client) = control_through_proxy(&core, "hold-exit-screen");
    let panes = start_role(&core, &mut client, "claude", "role:reviewer", json!([]));
    let id = &panes[0]["id"];
    capture(&core, "initial");
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"new-task"},{"await_file":"hold"}]),
        0,
    )?;
    fs::write(core.root().join("proxy.sock.arm"), "")?;
    fs::write(core.root().join("quit"), "")?;
    let old = capture(&core, "proxy.sock.trace");
    assert_eq!(panes[0]["terminal"]["hcTerminalId"], old);
    call(&mut client, "pane.resume", json!({"id":id}));
    fs::write(core.root().join("proxy.sock.release"), "")?;
    assert_eq!(capture(&core, "proxy.sock.consumed"), old);
    capture(&core, "new-task");
    let current = call(&mut client, "pane.get", json!({"id":id}));
    assert_ne!(current["terminal"], panes[0]["terminal"]);
    let record = add_panes::hc_get(&core, current["terminal"]["hcTerminalId"].as_str().unwrap());
    assert_eq!(record["labels"]["troupe-generation"], "1");
    Ok(())
}

#[test]
fn a_kill_while_delivery_is_pending_marks_the_role_stopped() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(&core, "claude", json!([{"await_file":"hold"}]), 0)?;
    let (_proxy, _server, mut client) = control_through_proxy(&core, "hold-launch-get");
    let panes = start_role(&core, &mut client, "claude", "role:reviewer", json!([]));
    let terminal = capture(&core, "proxy.sock.trace");
    assert_eq!(panes[0]["terminal"]["hcTerminalId"], terminal);
    assert!(
        core.hc()
            .args(["kill", &terminal])
            .output()?
            .status
            .success()
    );
    assert_eq!(capture(&core, "proxy.sock.consumed"), terminal);
    let stopped = call(&mut client, "pane.get", json!({"id":panes[0]["id"]}));
    assert_eq!(
        stopped["state"]["activity"]["message"],
        "User stopped terminal"
    );
    assert_eq!(stopped["state"]["activity"]["actions"], json!(["resume"]));
    fs::write(core.root().join("proxy.sock.release"), "")?;
    Ok(())
}

#[test]
fn a_clean_exit_while_sending_the_first_input_keeps_the_pane_state() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"initial"},{"await_file":"quit"}]),
        0,
    )?;
    let (_proxy, _server, mut client) = control_through_proxy(&core, "hold-input-ack");
    let panes = start_role(&core, &mut client, "claude", "role:reviewer", json!([]));
    let id = &panes[0]["id"];
    let terminal = capture(&core, "proxy.sock.trace");
    capture(&core, "initial");
    let before = call(&mut client, "pane.get", json!({"id":id}));
    assert_eq!(before["terminal"]["hcTerminalId"], terminal);
    assert_eq!(before["state"]["activity"]["kind"], "idle");
    fs::write(core.root().join("quit"), "")?;
    assert_eq!(capture(&core, "proxy.sock.consumed"), terminal);
    let after = call(&mut client, "pane.get", json!({"id":id}));
    assert_eq!(after["state"], before["state"]);
    fs::write(core.root().join("proxy.sock.release"), "")?;
    Ok(())
}

#[test]
fn fallback_controlled_stop_is_recorded_and_is_not_a_crash() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"first-task"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut client) = control(&core);
    start_claude_fixture(&mut client, &core, &core, "role:reviewer", json!([]))?;
    let first = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.list", json!({})),
        |panes| panes[0]["terminal"].is_object(),
    )[0]
    .clone();
    capture(&core, "first-task");
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || client.rpc("pane.resume", json!({"id":first["id"]})),
        |reply| {
            if reply["error"]["message"] == "Stopping terminal after failed Role launch" {
                return false;
            }
            assert!(reply.get("result").is_some(), "{reply}");
            true
        },
    );
    let second = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.get", json!({"id": first["id"]})),
        |pane| pane["terminal"] != first["terminal"] && pane["terminal"].is_object(),
    );
    assert_ne!(second["terminal"], first["terminal"]);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM terminal_stops WHERE owner=? AND terminal=?",
            rusqlite::params![
                first["id"].as_str().unwrap(),
                first["terminal"]["hcTerminalId"].as_str().unwrap()
            ],
            |row| row.get::<_, i64>(0),
        )?,
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT crash_count FROM pane_launches WHERE pane=?",
            [first["id"].as_str().unwrap()],
            |row| row.get::<_, i64>(0),
        )?,
        0
    );
    Ok(())
}

#[test]
fn fallback_osc_auth_waits_for_user_and_next_level_stops_old_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"state":"blocked","kind":"auth","msg":"Login required"},{"await_file":"hold"}]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"next"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (first, second) = two_levels(&core, &mut c)?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| panes[0]["state"]["activity"]["reason"] == "auth",
    )[0]
    .clone();
    assert_eq!(pane["currentProfileId"], first["id"]);
    assert_eq!(
        pane["state"]["activity"]["actions"],
        json!(["openTerminal", "nextLevel"])
    );
    assert!(!core.root().join("next").exists());
    let switched = call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    assert_eq!(switched["state"]["kind"], "switching");
    assert_eq!(switched["currentProfileId"], second["id"]);
    launched_with(&core, "next", "--model", "level-agy");
    assert_eq!(
        super::add_panes::hc_get(&core, pane["terminal"]["hcTerminalId"].as_str().unwrap())["state"],
        "finished"
    );
    Ok(())
}

#[test]
fn fallback_manager_kill_shows_stopped_and_resume_reconnects() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"await_file":"hold"}]),
    )?;
    let id = &session["id"];
    let first = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["cliSessions"][0]["sessionId"].is_string(),
    );
    let saved_id = first["cliSessions"][0]["sessionId"].as_str().unwrap();
    let addr = first["managerTerminal"]["hcTerminalId"].as_str().unwrap();
    assert!(core.hc().args(["kill", addr]).output()?.status.success());
    let stopped = wait_for(
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["managerState"]["activity"]["message"] == "Manager stopped",
    );
    assert_eq!(
        stopped["managerState"]["activity"]["actions"],
        json!(["resume"])
    );
    script(
        &core,
        "codex",
        json!([{"capture_launch":"manager-resume"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let resumed = call(&mut c, "session.resume", json!({"id":id}));
    assert_eq!(resumed["conversationState"]["kind"], "ready");
    assert_ne!(resumed["managerTerminal"], first["managerTerminal"]);
    launched_with(&core, "manager-resume", "resume", saved_id);
    Ok(())
}

#[test]
fn fallback_failed_start_retries_once_and_expired_machine_mark_allows_a_new_pane() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([{"run":["sh","-c","echo launch >> \"$HOME/attempts\""]}]),
        7,
    )?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (first, second) = two_levels(&core, &mut c)?;
    launched_with(&core, "next-launch", "--model", "level-agy");
    assert_eq!(capture(&core, "attempts").lines().count(), 2);
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    assert_eq!(pane["currentProfileId"], second["id"]);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let cause:String=db.query_row("SELECT json_extract(event,'$.reason.cause') FROM events WHERE json_extract(event,'$.reason.kind')='levelChanged' AND json_extract(event,'$.paneId')=?", [pane["id"].as_str().unwrap()], |r| r.get(0))?;
    assert_eq!(cause, "launchFailed");
    let add = |c: &mut Client| {
        call(
            c,
            "pane.create",
            json!({"worktreeId":pane["worktreeId"],"role":"role:reviewer","name":""}),
        )
    };
    let another = add(&mut c);
    wait_until("another Pane skips the marked CLI", || {
        call(&mut c, "pane.get", json!({"id":another["id"]}))["currentProfileId"] == second["id"]
    });
    assert_eq!(capture(&core, "attempts").lines().count(), 2);
    assert_eq!(db.execute("UPDATE cli_unavailable SET until_ms=unixepoch('subsec')*1000-1 WHERE machine=? AND cli='claude'",[pane["machineId"].as_str().unwrap()])?,1);
    script(
        &core,
        "claude",
        json!([{"capture_launch":"available-again"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let recovered = add(&mut c);
    launched_with(&core, "available-again", "--model", "level-claude");
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":recovered["id"]}))["currentProfileId"],
        first["id"]
    );
    Ok(())
}

fn externally_killed_role_stays_stopped(before_input: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let startup = if before_input {
        json!([{"capture_launch":"started"}, {"await_file":"hold-before-first-status"}])
    } else {
        json!([{"state":"idle"}, {"capture_input":"first-message"}, {"state":"working"},{"await_file":"hold-working"}])
    };
    script(&core, "claude", startup, 0)?;
    let (_proxy, _server, mut c) = if before_input {
        let (proxy, server, client) = control_through_proxy(&core, "delay-stop-event");
        (Some(proxy), server, client)
    } else {
        let (server, client) = control(&core);
        (None, server, client)
    };
    two_levels(&core, &mut c)?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |rows| {
            rows[0]["terminal"].is_object()
                && (before_input || rows[0]["state"]["activity"]["kind"] == "working")
        },
    )[0]
    .clone();
    if before_input {
        capture(&core, "started");
        assert_eq!(
            capture(&core, "proxy.sock.trace"),
            pane["terminal"]["hcTerminalId"]
        );
    } else {
        assert!(capture(&core, "first-message").contains("task.md"));
    }
    let addr = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    assert!(core.hc().args(["kill", addr]).output()?.status.success());
    let stopped = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "blocked" || p["terminal"] != pane["terminal"],
    );
    assert_eq!(
        stopped["state"]["activity"]["message"], "User stopped terminal",
        "{stopped}"
    );
    assert_eq!(stopped["state"]["activity"]["actions"], json!(["resume"]));
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
        assert_eq!(current["terminal"], pane["terminal"]);
        assert_eq!(current["state"], stopped["state"]);
        if std::time::Instant::now() >= until {
            break;
        }
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(250));
    }
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let unavailable: i64 =
        db.query_row("SELECT count(*) FROM cli_unavailable", [], |r| r.get(0))?;
    assert_eq!(unavailable, 0);
    Ok(())
}

#[test]
fn external_hc_kill_during_work_waits_for_resume() -> Result<()> {
    externally_killed_role_stays_stopped(false)
}

#[test]
fn external_hc_kill_before_first_input_waits_for_resume() -> Result<()> {
    externally_killed_role_stays_stopped(true)
}

#[test]
fn repeated_failures_of_one_dispatch_switch_after_a_success_resets_the_count() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial"},
            {"state":"working"},{"state":"idle"},{"capture_input":"assignment"},
            {"state":"working"},{"state":"idle"},
            {"capture_input":"ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/Consecutive failures, move to the next level/' "$path"; trp report Handoff-ready --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([
            {"capture_launch":"new-level"},{"state":"idle"},{"capture_input":"resumed"},
            {"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},{"await_file":"dispatch"},
            {"run":["sh","-ec",r#"id=$(trp agent prompt reviewer Check)
trp pane fail reviewer --dispatch "$id" --reason first
trp pane ok reviewer --dispatch "$id"
trp pane fail reviewer --dispatch "$id" --reason retry
touch "$HOME/one-failure"
while [ ! -f "$HOME/again" ]; do sleep .05; done
trp pane fail reviewer --dispatch "$id" --reason failed-again"#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (first, second) = two_levels(&core, &mut c)?;
    capture(&core, "initial");
    fs::write(core.root().join("dispatch"), "")?;
    wait_until("success and one new failure", || {
        core.root().join("one-failure").exists()
    });
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    assert_eq!(pane["currentProfileId"], first["id"]);
    let keypress = std::time::Instant::now();
    call(
        &mut c,
        "client.keypress",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"at":"2026-11-29T00:00:00Z"}),
    );
    fs::write(core.root().join("again"), "")?;
    launched_with(&core, "new-level", "--model", "level-agy");
    assert!(keypress.elapsed() >= std::time::Duration::from_secs(10));
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":pane["id"]}))["currentProfileId"],
        second["id"]
    );
    Ok(())
}

#[test]
fn live_claude_switches_in_place_and_restores_the_default() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::OpenOptions::new()
        .append(true)
        .open(core.root().join(".profile"))?
        .write_all(b"echo profile-loaded\nexport CLAUDE_CONFIG_DIR=\"$HOME/custom-claude\"\n")?;
    fs::create_dir_all(core.root().join("custom-claude"))?;
    let settings = core.root().join("custom-claude/settings.json");
    fs::write(&settings, r#"{"model":"original","theme":"dark"}"#)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},
            {"state":"working"},{"await_file":"task-working"},{"hook":"SubagentStart"},{"state":"idle"},
            {"run":["sh","-ec",r#"touch "$HOME/child-started""#]},{"await_file":"finish-child"},{"hook":"SubagentStop"},
            {"capture_input":"command"},
            {"hook":"PreModelSwitch","fields":{"requested_model":"target-model","to_model":"target-model"}},
            {"wait_input":true},{"run":["sh","-ec",r#"echo '{"model":"target-model","theme":"light"}' > "$CLAUDE_CONFIG_DIR/settings.json""#]},
            {"hook":"PostModelSwitch","fields":{"requested_model":"target-model","to_model":"target-model"}},
            {"run":["sh","-ec",r#"echo '{"model":{"id":"target-model"}}' | trp statusline"#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (pane, second) = live_role(&core, &mut c, "claude")?;
    wait_until("background agent running", || {
        core.root().join("child-started").exists()
    });
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    let short = pane["shortId"].as_str().unwrap();
    let wait_hook = |event: &str| {
        wait_until(event, || {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM doc_reports WHERE short=? AND json_extract(data,'$.hook_event_name')=?)",
                [short, event],
                |row| row.get::<_, bool>(0),
            )
            .unwrap_or(false)
        });
    };
    wait_hook("SubagentStart");
    let blocked = c.rpc("pane.nextLevel", json!({"id":pane["id"]}));
    assert!(blocked["error"].is_object(), "{blocked}");
    let addr = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    assert!(
        core.hc()
            .args(["keys", addr, "d", "r", "a", "f", "t"])
            .status()?
            .success()
    );
    fs::write(core.root().join("finish-child"), "")?;
    wait_hook("SubagentStop");
    c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(capture(&core, "command").trim(), "/model target-model");
    wait_until("original default restored after switch", || {
        fs::read_to_string(&settings)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            == Some(json!({"model":"original","theme":"light"}))
    });
    let changed = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(changed["terminal"], pane["terminal"]);
    assert_eq!(changed["currentProfileId"], second["id"]);
    handoff::assert_board_handoff(
        &mut c,
        &pane,
        &pane["currentProfileId"],
        &second["id"],
        "hotSwitch",
        "handoffCompleted",
        "manual",
    );
    Ok(())
}

#[test]
fn manual_model_owns_the_pane_until_automatic_is_requested() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial"},
            {"state":"working"},{"state":"idle"},{"capture_input":"assignment"},
            {"state":"working"},{"state":"idle"},{"await_file":"manual"},
            {"hook":"PostModelSwitch","fields":{"requested_model":"outside","to_model":"outside"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([{"capture_launch":"new-level"},{"state":"idle"},
            {"capture_input":"new-level-input"},{"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},{"await_file":"dispatch"},
            {"run":["sh","-ec",r#"id=$(trp agent prompt reviewer Check)
while [ ! -f "$HOME/fail1" ]; do sleep .05; done
trp pane fail reviewer --dispatch "$id" --reason a
trp pane fail reviewer --dispatch "$id" --reason b
touch "$HOME/failed-twice"
while [ ! -f "$HOME/fail2" ]; do sleep .05; done
trp pane fail reviewer --dispatch "$id" --reason c
trp pane fail reviewer --dispatch "$id" --reason d
touch "$HOME/failed-again""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (first, second) = two_levels(&core, &mut c)?;
    capture(&core, "initial");
    fs::write(core.root().join("dispatch"), "")?;
    capture(&core, "assignment");
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    fs::write(core.root().join("manual"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["automaticModel"] == false,
    );
    fs::write(core.root().join("fail1"), "")?;
    wait_until("failed twice", || core.root().join("failed-twice").exists());
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(15));
    let p = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(p["terminal"], pane["terminal"]);
    assert_eq!(p["automaticModel"], false);
    assert!(p["currentProfileId"].is_null());
    assert!(!core.root().join("new-level").exists());
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"resumed-auto"},
            {"state":"working"},{"state":"idle"},
            {"capture_input":"ask"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/Consecutive failures, move to the next level/' "$path"; trp report Handoff-ready --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let automatic = call(&mut c, "pane.resumeAutomatic", json!({"id":pane["id"]}));
    assert_eq!(automatic["automaticModel"], true);
    assert_eq!(automatic["currentProfileId"], first["id"]);
    capture(&core, "resumed-auto");
    fs::write(core.root().join("fail2"), "")?;
    launched_with(&core, "new-level", "--model", "level-agy");
    let changed = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(changed["currentProfileId"], second["id"]);
    Ok(())
}

fn hc_idle(core: &HcSession, pane: &Value) -> bool {
    let Some(addr) = pane["terminal"]["hcTerminalId"].as_str() else {
        return false;
    };
    let record = add_panes::hc_get(core, addr);
    matches!(record["status"]["state"].as_str(), Some("idle" | "done"))
        && !record["records"].as_object().is_some_and(|rows| {
            rows.values()
                .any(|r| matches!(r["state"].as_str(), Some("working" | "blocked")))
        })
}

fn first_row(rows: &Value) -> Option<Value> {
    rows.get(0).cloned()
}

fn wait_pane_idle(
    core: &HcSession,
    c: &mut Client,
    select: impl Fn(&Value) -> Option<Value>,
) -> Value {
    let rows = wait_within(
        HOOK_TIMEOUT,
        || call(c, "pane.list", json!({})),
        |rows| {
            select(rows).is_some_and(|pane| {
                pane["currentCliSession"].is_object()
                    && matches!(
                        pane["state"]["activity"]["kind"].as_str(),
                        Some("idle" | "done")
                    )
                    && hc_idle(core, &pane)
            })
        },
    );
    select(&rows).unwrap()
}

fn finish_role_turn(
    core: &HcSession,
    c: &mut Client,
    select: impl Fn(&Value) -> Option<Value>,
    release: &str,
) -> Result<Value> {
    wait_within(
        HOOK_TIMEOUT,
        || call(c, "pane.list", json!({})),
        |rows| select(rows).is_some_and(|pane| pane["state"]["activity"]["kind"] == "working"),
    );
    fs::write(core.root().join(release), "")?;
    Ok(wait_pane_idle(core, c, select))
}

fn live_role(core: &HcSession, c: &mut Client, cli: &str) -> Result<(Value, Value)> {
    let (_, target) = role_levels(core, c, cli, cli)?;
    capture(core, "task");
    let pane = finish_role_turn(core, c, first_row, "task-working")?;
    Ok((pane, target))
}

#[test]
fn resume_automatic_keeps_the_first_profile_and_terminal_while_idle_or_working() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},{"state":"working"},
            {"await_file":"task-working"},{"state":"idle"},{"await_file":"busy"},{"state":"working"},
            {"capture_input":"unexpected-model-command"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (pane, _) = live_role(&core, &mut c, "claude")?;
    let input =
        json!({"target":{"kind":"pane","paneId":pane["id"]},"profileId":pane["currentProfileId"]});
    let id = json!({"id":pane["id"]});
    for activity in ["idle", "working"] {
        if activity == "working" {
            fs::write(core.root().join("busy"), "")?;
            wait_for(
                || call(&mut c, "pane.get", id.clone()),
                |p| p["state"]["activity"]["kind"] == "working",
            );
        }
        call(&mut c, "cliProfile.switch", input.clone());
        assert_eq!(
            call(&mut c, "pane.get", id.clone())["automaticModel"],
            false
        );
        let automatic = c.call("pane.resumeAutomatic", id.clone(), ROLE_LAUNCH_TIMEOUT);
        assert_eq!(automatic["automaticModel"], true);
        assert_eq!(automatic["currentProfileId"], pane["currentProfileId"]);
        assert_eq!(automatic["terminal"], pane["terminal"]);
        assert_eq!(automatic["currentCliSession"], pane["currentCliSession"]);
        assert!(!core.root().join("unexpected-model-command").exists());
    }
    Ok(())
}

#[test]
fn resume_automatic_keeps_a_busy_unordered_profile_pinned_when_switching_is_refused() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},{"state":"working"},
            {"await_file":"task-working"},{"state":"idle"},{"capture_input":"pin-command"},
            {"hook":"PreModelSwitch","fields":{"to_model":"extra","requested_model":"extra"}},{"wait_input":true},
            {"hook":"PostModelSwitch","fields":{"to_model":"extra","requested_model":"extra"}},
            {"run":["sh","-ec",r#"echo '{"model":{"id":"extra"}}' | trp statusline"#]},
            {"await_file":"busy"},{"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (pane, _) = live_role(&core, &mut c, "claude")?;
    let extra = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Outside","cli":"claude","model":"extra","flags":[]}),
    );
    let id = json!({"id":pane["id"]});
    c.call(
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"profileId":extra["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(capture(&core, "pin-command").trim(), "/model extra");
    fs::write(core.root().join("busy"), "")?;
    wait_for(
        || call(&mut c, "pane.get", id.clone()),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    let refusal = c.rpc("pane.resumeAutomatic", id.clone());
    assert!(refusal["error"].is_object(), "{refusal}");
    let pinned = call(&mut c, "pane.get", id);
    assert_eq!(pinned["automaticModel"], false);
    assert_eq!(pinned["currentProfileId"], extra["id"]);
    assert_eq!(pinned["terminal"], pane["terminal"]);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let saved: Option<String> = db.query_row(
        "SELECT json_extract(manual_profile,'$.id') FROM pane_launches WHERE pane=?",
        [pane["id"].as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(saved.as_deref(), extra["id"].as_str());
    Ok(())
}

#[test]
fn live_codex_uses_reasoning_and_confirms_the_target_hook() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("codex.json"),json!({"only_model":"level-codex","steps":[
        {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},{"state":"working"},{"await_file":"task-working"},{"state":"idle"},
        {"capture_input":"model-command"},
        {"run":["echo","Model changed to target-model medium for this session only"]},
        {"await_file":"next-turn"},
        {"hook":"UserPromptSubmit","fields":{"model":"target-model"}},
        {"await_file":"hold"}
    ]}).to_string())?;
    let (server, mut c) = control(&core);
    let (pane, target) = live_role(&core, &mut c, "codex")?;
    let waiting = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        capture(&core, "model-command").trim(),
        "/model target-model --reasoning=medium"
    );
    assert_eq!(waiting["state"]["kind"], "known", "{waiting}");
    assert_eq!(waiting["currentProfileId"], target["id"]);
    drop(c);
    drop(server);
    let (_server, mut c) = control(&core);
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(11));
    let pending = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(pending["terminal"], pane["terminal"]);
    assert_eq!(pending["state"]["kind"], "known");
    fs::write(core.root().join("next-turn"), "")?;
    let updated = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["currentProfileId"] == target["id"],
    );
    assert_eq!(updated["automaticModel"], true);
    assert_eq!(updated["terminal"], pane["terminal"]);
    assert_eq!(updated["currentProfileId"], target["id"]);
    Ok(())
}

#[test]
fn live_agy_preserves_a_concurrent_edit_to_the_default() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let settings = core.root().join(".gemini/antigravity-cli/settings.json");
    fs::create_dir_all(settings.parent().unwrap())?;
    fs::write(&settings, r#"{"model":"Old Model"}"#)?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},{"state":"working"},{"await_file":"task-working"},{"state":"idle"},{"capture_input":"model-command"},
            {"run":["sh","-ec",r#"echo '{"model":"My Choice"}' > "$HOME/.gemini/antigravity-cli/settings.json""#]},
            {"run":["echo","  ⎿  Model set to Target Model"]},{"await_file":"agy-next-hook"},
            {"hook":"PreInvocation","fields":{"modelName":"wrong"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (pane, target) = live_role(&core, &mut c, "agy")?;
    let updated = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(updated["terminal"], pane["terminal"]);
    assert_eq!(updated["currentProfileId"], target["id"]);
    assert_eq!(
        capture(&core, "model-command").trim(),
        "/model target-model"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(settings)?)?["model"],
        "My Choice"
    );
    assert_eq!(updated["state"]["kind"], "known");
    script(
        &core,
        "agy",
        json!([
            {"capture_launch":"agy-resumed"},{"state":"idle"},{"capture_input":"agy-continue"},{"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    fs::write(core.root().join("agy-next-hook"), "")?;
    launched_with(
        &core,
        "agy-resumed",
        "--conversation",
        pane["currentCliSession"]["sessionId"].as_str().unwrap(),
    );
    launched_with(&core, "agy-resumed", "--model", "target-model");
    assert!(capture(&core, "agy-continue").contains("Resume where you left off"));
    Ok(())
}

#[test]
fn live_agy_matches_all_orchestrator_echo_labels() -> Result<()> {
    for (model, label) in [
        ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
        ("gemini-pro-orchestrator", "Orchestrator (Carbon)"),
        ("gemini-pro-orchestrator-argon", "Orchestrator (Argon)"),
    ] {
        let core = HcSession::start()?;
        install(&core)?;
        script(
            &core,
            "agy",
            json!([
                {"state":"idle"}, {"hook":"SessionStart"}, {"capture_input":"task"},
                {"state":"working"}, {"await_file":"task-working"}, {"state":"idle"},
                {"capture_input":"model-command"},
                {"run":["echo", format!("  ⎿  Model set to {label}")]},
                {"await_file":"next-hook"},
                {"hook":"PreInvocation", "fields":{"modelName":model}},
                {"await_file":"hold"}
            ]),
            0,
        )?;
        let (_server, mut c) = control(&core);
        let (profiles, pane) = idle_reviewer_pane(
            &core,
            &mut c,
            &[("agy", "gemini-3.8-flash-medium"), ("agy", model)],
            Some("task-working"),
        )?;
        let switched = c.call(
            "pane.nextLevel",
            json!({"id":pane["id"]}),
            ROLE_LAUNCH_TIMEOUT,
        );
        assert_eq!(
            capture(&core, "model-command").trim(),
            format!("/model {model}")
        );
        assert_eq!(switched["terminal"], pane["terminal"]);
        assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
        fs::write(core.root().join("next-hook"), "")?;
    }
    Ok(())
}

#[test]
fn live_agy_orchestrator_hooks_keep_the_level_and_automatic_model() -> Result<()> {
    for (model, label) in [
        ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
        ("gemini-pro-orchestrator", "Orchestrator (Carbon)"),
    ] {
        let core = HcSession::start()?;
        install(&core)?;
        script(
            &core,
            "agy",
            json!([
                {"state":"idle"}, {"hook":"SessionStart"}, {"capture_input":"task"},
                {"state":"working"}, {"await_file":"task-working"}, {"state":"idle"},
                {"capture_input":"model-command"},
                {"run":["echo", format!("  ⎿  Model set to {label}")]},
                {"await_file":"next-hook"},
                {"hook":"PreInvocation","fields":{"modelName":"gemini-4-neon-high"}},
                {"await_file":"next-invocation"},
                {"hook":"PreInvocation","fields":{"modelName":"gemini-4-hydrogen-high"}},
                {"await_file":"hold"}
            ]),
            0,
        )?;
        let (_server, mut c) = control(&core);
        let (profiles, pane) = idle_reviewer_pane(
            &core,
            &mut c,
            &[("agy", "gemini-3.8-flash-medium"), ("agy", model)],
            Some("task-working"),
        )?;
        let switched = c.call(
            "pane.nextLevel",
            json!({"id":pane["id"]}),
            ROLE_LAUNCH_TIMEOUT,
        );
        assert_eq!(
            capture(&core, "model-command").trim(),
            format!("/model {model}")
        );
        assert_eq!(switched["terminal"], pane["terminal"]);
        assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
        assert_eq!(switched["automaticModel"], true);

        let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
        for (gate, actual) in [
            ("next-hook", "gemini-4-neon-high"),
            ("next-invocation", "gemini-4-hydrogen-high"),
        ] {
            fs::write(core.root().join(gate), "")?;
            wait_until("Orchestrator hook processed and switch verified", || {
                db.query_row(
                    "SELECT observed_model=?1 AND NOT EXISTS
                     (SELECT 1 FROM pane_model_switches WHERE pane=?2)
                     FROM pane_launches WHERE pane=?2",
                    [actual, pane["id"].as_str().unwrap()],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap_or(false)
            });
            let verified = call(&mut c, "pane.get", json!({"id":pane["id"]}));
            assert_eq!(verified["terminal"], pane["terminal"]);
            assert_eq!(verified["currentProfileId"], profiles[1]["id"]);
            assert_eq!(verified["automaticModel"], true);
        }
    }
    Ok(())
}

#[test]
fn live_agy_next_level_to_the_orchestrators_underlying_model_stays_automatic() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let underlying = "gemini-4-neon-high";
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},{"hook":"SessionStart","fields":{"modelName":underlying}},
            {"capture_input":"task"},{"state":"working"},{"await_file":"task-working"},{"state":"idle"},
            {"capture_input":"model-command"},
            {"screen":"> /model\n  ⎿  Model set to Gemini 4 Neon (High)\n? for shortcuts    auto · Gemini 4 Neon · high"},
            {"await_file":"next-turn"},{"hook":"PreInvocation","fields":{"modelName":underlying}},
            {"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (profiles, pane) = idle_reviewer_pane(
        &core,
        &mut c,
        &[("agy", "gemini-pro-orchestrator-neon"), ("agy", underlying)],
        Some("task-working"),
    )?;
    assert_eq!(pane["currentProfileId"], profiles[0]["id"]);
    let switched = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        capture(&core, "model-command").trim(),
        "/model gemini-4-neon-high"
    );
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);

    fs::write(core.root().join("next-turn"), "")?;
    let next_turn = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    assert_eq!(
        next_turn["automaticModel"], true,
        "pane.nextLevel must keep automatic mode after agy confirms the plain model"
    );
    assert_eq!(next_turn["currentProfileId"], profiles[1]["id"]);
    assert_eq!(next_turn["terminal"], pane["terminal"]);
    Ok(())
}

#[test]
fn live_agy_next_level_to_an_orchestrator_stays_automatic() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let target = "gemini-pro-orchestrator";
    let echo = "> /model\n  ⎿  Model set to Orchestrator: Gemini 4 Carbon (High) plans, Gemini 4 Hydrogen (High) executes";
    let footer = "? for shortcuts    auto · Orchestrator · Gemini 4 Carbon · high";
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"}, {"hook":"SessionStart","fields":{"modelName":"gemini-4-neon-high"}},
            {"capture_input":"task"}, {"state":"working"}, {"await_file":"task-working"}, {"state":"idle"},
            {"capture_input":"model-command"},
            {"screen":format!("{echo}\n{footer}")},
            {"await_file":"next-turn"}, {"hook":"PreInvocation","fields":{"modelName":"gemini-4-carbon-high"}},
            {"state":"working"}, {"await_file":"user-confirms"},
            {"screen":format!("{echo}\n{echo}\n{footer}")}, {"state":"idle"}, {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = super::quota::levels(
        &core,
        &mut c,
        &[("agy", "gemini-4-neon-high"), ("agy", target)],
    )?;
    capture(&core, "task");
    let pane = finish_role_turn(&core, &mut c, first_row, "task-working")?;
    let switched = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        capture(&core, "model-command").trim(),
        format!("/model {target}")
    );
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
    assert_eq!(switched["automaticModel"], true);

    fs::write(core.root().join("next-turn"), "")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("Carbon Orchestrator hook verified", || {
        db.query_row(
            "SELECT observed_model='gemini-4-carbon-high' AND NOT EXISTS
             (SELECT 1 FROM pane_model_switches WHERE pane=?1)
             FROM pane_launches WHERE pane=?1",
            [pane["id"].as_str().unwrap()],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    let next_turn = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working" || p["terminal"] != pane["terminal"],
    );
    assert_eq!(next_turn["terminal"], pane["terminal"]);
    assert_eq!(next_turn["automaticModel"], true);
    assert_eq!(next_turn["currentProfileId"], profiles[1]["id"]);
    fs::write(core.root().join("user-confirms"), "")?;
    let manual = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["automaticModel"] == false,
    );
    assert_eq!(manual["currentProfileId"], profiles[1]["id"]);
    Ok(())
}

#[test]
fn live_agy_manual_reconfirm_after_hot_switch_scroll_off() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let target = "gemini-pro-orchestrator";
    let echo = "> /model\n  ⎿  Model set to Orchestrator: Gemini 4 Carbon (High) plans, Gemini 4 Hydrogen (High) executes";
    let footer = "? for shortcuts    auto · Orchestrator · Gemini 4 Carbon · high";
    let scrolled = format!("{}{footer}", "agent output line\n".repeat(90));
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"}, {"hook":"SessionStart","fields":{"modelName":"gemini-4-neon-high"}},
            {"capture_input":"task"}, {"state":"working"}, {"await_file":"task-working"}, {"state":"idle"},
            {"capture_input":"model-command"},
            {"screen":format!("{echo}\n{footer}")},
            {"await_file":"next-turn"}, {"hook":"PreInvocation","fields":{"modelName":"gemini-4-hydrogen-high"}},
            {"state":"working"}, {"screen":scrolled}, {"await_file":"turn-done"}, {"state":"idle"},
            {"await_file":"user-reconfirms"},
            {"screen":format!("{echo}\n{footer}")},
            {"await_file":"nudge"}, {"state":"working"}, {"await_file":"nudge-done"}, {"state":"idle"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = super::quota::levels(
        &core,
        &mut c,
        &[("agy", "gemini-4-neon-high"), ("agy", target)],
    )?;
    capture(&core, "task");
    let pane = finish_role_turn(&core, &mut c, first_row, "task-working")?;
    let switched = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        capture(&core, "model-command").trim(),
        format!("/model {target}")
    );
    assert_eq!(switched["automaticModel"], true);
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);

    fs::write(core.root().join("next-turn"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    fs::write(core.root().join("turn-done"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "idle",
    );

    fs::write(core.root().join("user-reconfirms"), "")?;
    fs::write(core.root().join("nudge"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    fs::write(core.root().join("nudge-done"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "idle",
    );

    let after = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(
        after["automaticModel"], false,
        "manual reconfirm after 80-line scroll-off was ignored: automaticModel stayed true"
    );
    assert_eq!(after["currentProfileId"], profiles[1]["id"]);
    assert_eq!(after["terminal"], pane["terminal"]);
    Ok(())
}

#[test]
fn live_agy_plain_auto_manual_other_plain_model_immediate() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"}, {"hook":"SessionStart","fields":{"modelName":"gemini-4-neon-high"}},
            {"capture_input":"task"}, {"state":"working"}, {"await_file":"task-working"}, {"state":"idle"},
            {"await_file":"select-carbon-plain"},
            {"screen":"> /model\n  ⎿  Model set to Gemini 4 Carbon (High)\n? for shortcuts    auto · Gemini 4 Carbon · high"},
            {"run":["sh","-c","echo rendered > \"$HOME/plain-rendered\""]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = super::quota::levels(
        &core,
        &mut c,
        &[
            ("agy", "gemini-4-neon-high"),
            ("agy", "gemini-4-carbon-high"),
        ],
    )?;
    capture(&core, "task");
    let pane = finish_role_turn(&core, &mut c, first_row, "task-working")?;
    assert_eq!(pane["automaticModel"], true);
    assert_eq!(pane["currentProfileId"], profiles[0]["id"]);

    fs::write(core.root().join("select-carbon-plain"), "")?;
    capture(&core, "plain-rendered");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let after = loop {
        let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
        if current["automaticModel"] == false || std::time::Instant::now() >= deadline {
            break current;
        }
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(100));
    };
    assert_eq!(
        after["automaticModel"], false,
        "plain auto model screen confirmation of another plain model was blocked"
    );
    assert_eq!(after["currentProfileId"], profiles[1]["id"]);
    assert_eq!(after["terminal"], pane["terminal"]);
    Ok(())
}

#[test]
fn live_agy_plain_auto_manual_reconfirm_same_plain_model() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let underlying = "gemini-4-neon-high";
    let echo = "> /model\n  ⎿  Model set to Gemini 4 Neon (High)";
    let footer = "? for shortcuts    auto · Gemini 4 Neon · high";
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"}, {"hook":"SessionStart","fields":{"modelName":underlying}},
            {"capture_input":"task"}, {"state":"working"}, {"await_file":"task-working"}, {"state":"idle"},
            {"capture_input":"model-command"},
            {"screen":format!("{echo}\n{footer}")},
            {"await_file":"next-turn"}, {"hook":"PreInvocation","fields":{"modelName":underlying}},
            {"state":"working"}, {"await_file":"user-confirms"},
            {"screen":format!("{echo}\n{echo}\n{footer}")}, {"state":"idle"},
            {"await_file":"after-turn"}, {"hook":"PreInvocation","fields":{"modelName":underlying}},
            {"state":"working"}, {"await_file":"after-turn-done"}, {"state":"idle"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (profiles, pane) = idle_reviewer_pane(
        &core,
        &mut c,
        &[("agy", "gemini-pro-orchestrator-neon"), ("agy", underlying)],
        Some("task-working"),
    )?;
    let switched = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
    assert_eq!(switched["automaticModel"], true);

    fs::write(core.root().join("next-turn"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    fs::write(core.root().join("user-confirms"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "idle",
    );
    fs::write(core.root().join("after-turn"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    fs::write(core.root().join("after-turn-done"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "idle",
    );

    let after = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(
        after["automaticModel"], false,
        "plain auto model screen reconfirmation of the same plain model was blocked"
    );
    assert_eq!(after["currentProfileId"], profiles[1]["id"]);
    assert_eq!(after["terminal"], pane["terminal"]);
    Ok(())
}

#[test]
fn live_agy_manual_carbon_in_order_crash_resume_preserves_profile() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("agy-resumed.json"),
        json!({"steps":[
            {"state":"idle"},
            {"hook":"SessionStart","fields":{"modelName":"gemini-4-carbon-high"}},
            {"capture_input":"resumed-input"},
            {"hook":"PreInvocation","fields":{"modelName":"gemini-4-carbon-high"}},
            {"state":"working"},
            {"await_file":"other-hook"},
            {"hook":"PreInvocation","fields":{"modelName":"gemini-4-carbon-medium"}},
            {"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"}, {"hook":"SessionStart","fields":{"modelName":"gemini-4-neon-high"}},
            {"capture_input":"task"}, {"state":"working"}, {"state":"idle"},
            {"await_file":"select-carbon"},
            {"screen":"> /model\n  ⎿  Model set to Orchestrator: Gemini 4 Carbon (High) plans, Gemini 4 Hydrogen (High) executes\n? for shortcuts    auto · Orchestrator · Gemini 4 Carbon · high"},
            {"await_file":"crash"},
            {"run":["sh","-ec","cp \"$HOME/agy-resumed.json\" \"$HOME/agy.json\""]}
        ]),
        1,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = super::quota::levels(
        &core,
        &mut c,
        &[
            ("agy", "gemini-pro-orchestrator-neon"),
            ("agy", "gemini-pro-orchestrator"),
        ],
    )?;
    capture(&core, "task");
    let pane = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| {
            panes[0]["currentCliSession"].is_object()
                && panes[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    fs::write(core.root().join("select-carbon"), "")?;
    let manual = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["automaticModel"] == false,
    );
    assert_eq!(manual["currentProfileId"], profiles[1]["id"]);

    fs::write(core.root().join("crash"), "")?;
    let blocked = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "blocked",
    );
    assert_eq!(blocked["automaticModel"], false);
    assert_eq!(blocked["currentProfileId"], profiles[1]["id"]);
    assert_eq!(blocked["state"]["activity"]["actions"], json!(["resume"]));

    c.call("pane.resume", json!({"id":pane["id"]}), ROLE_LAUNCH_TIMEOUT);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_observed_model(
        &db,
        pane["id"].as_str().unwrap(),
        "gemini-4-carbon-high",
        "resumed-carbon",
    );
    let after_carbon = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(after_carbon["automaticModel"], false);
    assert_eq!(
        after_carbon["currentProfileId"], profiles[1]["id"],
        "manual Carbon profile cleared after crash+resume carbon hook"
    );

    fs::write(core.root().join("other-hook"), "")?;
    wait_observed_model(
        &db,
        pane["id"].as_str().unwrap(),
        "gemini-4-carbon-medium",
        "resumed-other",
    );
    let after_other = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(after_other["automaticModel"], false);
    assert_eq!(
        after_other["currentProfileId"], profiles[1]["id"],
        "manual Carbon profile cleared after crash+resume executor hook"
    );
    let manual_model: Option<String> = db.query_row(
        "SELECT agy_manual_model FROM pane_launches WHERE pane=?",
        [pane["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(manual_model.as_deref(), Some("gemini-pro-orchestrator"));
    Ok(())
}

#[test]
fn live_agy_manual_carbon_out_of_order_crash_resume_preserves_null_profile() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("agy-resumed.json"),
        json!({"steps":[
            {"capture_launch":"resumed-launch"},
            {"state":"idle"},
            {"hook":"SessionStart","fields":{"modelName":"gemini-4-hydrogen-high"}},
            {"capture_input":"resumed-input"},
            {"hook":"PreInvocation","fields":{"modelName":"gemini-4-hydrogen-high"}},
            {"state":"working"},
            {"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"}, {"hook":"SessionStart","fields":{"modelName":"gemini-4-neon-high"}},
            {"capture_input":"task"}, {"state":"working"}, {"state":"idle"},
            {"await_file":"select-carbon"},
            {"screen":"> /model\n  ⎿  Model set to Orchestrator: Gemini 4 Carbon (High) plans, Gemini 4 Hydrogen (High) executes\n? for shortcuts    auto · Orchestrator · Gemini 4 Carbon · high"},
            {"await_file":"crash"},
            {"run":["sh","-ec","cp \"$HOME/agy-resumed.json\" \"$HOME/agy.json\""]}
        ]),
        1,
    )?;
    let (_server, mut c) = control(&core);
    let _profiles = super::quota::levels(
        &core,
        &mut c,
        &[
            ("agy", "gemini-pro-orchestrator-neon"),
            ("agy", "gemini-4-neon-high"),
        ],
    )?;
    capture(&core, "task");
    let pane = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| {
            panes[0]["currentCliSession"].is_object()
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

    fs::write(core.root().join("crash"), "")?;
    let blocked = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "blocked",
    );
    assert_eq!(blocked["automaticModel"], false);
    assert_eq!(blocked["currentProfileId"], Value::Null);
    assert_eq!(blocked["state"]["activity"]["actions"], json!(["resume"]));

    c.call("pane.resume", json!({"id":pane["id"]}), ROLE_LAUNCH_TIMEOUT);
    let resumed_launch: Value = serde_json::from_str(&capture(&core, "resumed-launch"))?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_observed_model(
        &db,
        pane["id"].as_str().unwrap(),
        "gemini-4-hydrogen-high",
        "resumed-hydrogen",
    );
    let after = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    assert_eq!(after["automaticModel"], false);
    assert_eq!(
        after["currentProfileId"],
        Value::Null,
        "out-of-order manual Carbon overwritten after crash+resume"
    );
    let manual_model: Option<String> = db.query_row(
        "SELECT agy_manual_model FROM pane_launches WHERE pane=?",
        [pane["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(manual_model.as_deref(), Some("gemini-pro-orchestrator"));
    let argv = resumed_launch["argv"].as_array().unwrap();
    assert!(
        argv.windows(2)
            .any(|pair| pair[0] == "--model" && pair[1] == "gemini-pro-orchestrator"),
        "resumed manual launch must keep the manually chosen model: {argv:?}"
    );
    Ok(())
}

#[test]
fn live_agy_manual_selection_of_the_orchestrators_underlying_model() -> Result<()> {
    for in_order in [true, false] {
        let core = HcSession::start()?;
        install(&core)?;
        let underlying = "gemini-4-neon-high";
        let echo = "> /model\n  ⎿  Model set to Gemini 4 Neon (High)";
        script(
            &core,
            "agy",
            json!([
                {"state":"idle"},{"hook":"SessionStart","fields":{"modelName":underlying}},
                {"capture_input":"task"},{"state":"working"},{"await_file":"task-working"},{"state":"idle"},
                {"screen":format!("{echo}\n> /model\n  ⎿  Exited /model command\n? for shortcuts    auto · Orchestrator · Gemini 4 Neon · high")},
                {"run":["sh","-c","echo rendered > \"$HOME/orchestrator-rendered\""]},
                {"await_file":"select-direct"},
                {"screen":format!("{echo}\n? for shortcuts    Gemini 4 Neon · high")},
                {"run":["sh","-c","echo rendered > \"$HOME/direct-rendered\""]},
                {"await_file":"next-turn"},{"hook":"PreInvocation","fields":{"modelName":underlying}},
                {"state":"working"},{"await_file":"hold"}
            ]),
            0,
        )?;
        let mode = if in_order {
            "passthrough"
        } else {
            "model-wait-timeout"
        };
        let (_proxy, _server, mut c) = control_through_proxy(&core, mode);
        let mut order = vec![("agy", "gemini-pro-orchestrator-neon")];
        if in_order {
            order.push(("agy", underlying));
        }
        let profiles = super::quota::levels(&core, &mut c, &order)?;
        capture(&core, "task");
        let pane = finish_role_turn(&core, &mut c, first_row, "task-working")?;
        capture(&core, "orchestrator-rendered");
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(1100));
        let before = call(&mut c, "pane.get", json!({"id":pane["id"]}));
        assert_eq!(before["automaticModel"], true);
        assert_eq!(before["currentProfileId"], profiles[0]["id"]);

        if !in_order {
            capture(&core, "proxy.sock.trace");
        }
        fs::write(core.root().join("select-direct"), "")?;
        if !in_order {
            capture(&core, "direct-rendered");
            fs::write(core.root().join("proxy.sock.release"), "")?;
        }
        let manual = wait_within(
            std::time::Duration::from_secs(40),
            || call(&mut c, "pane.get", json!({"id":pane["id"]})),
            |p| p["automaticModel"] == false,
        );
        assert_eq!(manual["terminal"], pane["terminal"]);
        let expected = profiles.get(1).map(|p| &p["id"]).unwrap_or(&Value::Null);
        assert_eq!(&manual["currentProfileId"], expected);
        fs::write(core.root().join("next-turn"), "")?;
        let next_turn = wait_within(
            HOOK_TIMEOUT,
            || call(&mut c, "pane.get", json!({"id":pane["id"]})),
            |p| p["state"]["activity"]["kind"] == "working",
        );
        assert_eq!(next_turn["automaticModel"], false);
        assert_eq!(&next_turn["currentProfileId"], expected);
        assert_eq!(next_turn["terminal"], pane["terminal"]);
    }
    Ok(())
}

#[test]
fn live_agy_manual_selection_of_another_orchestrator() -> Result<()> {
    for in_order in [false, true] {
        let core = HcSession::start()?;
        install(&core)?;
        script(
            &core,
            "agy",
            json!([
                {"state":"idle"},{"hook":"SessionStart","fields":{"modelName":"gemini-4-neon-high"}},
                {"capture_input":"task"},{"state":"working"},{"state":"idle"},
                {"await_file":"select-carbon"},
                {"screen":"> /model\n  ⎿  Model set to Orchestrator: Gemini 4 Carbon (High) plans, Gemini 4 Hydrogen (High) executes\n? for shortcuts    auto · Orchestrator · Gemini 4 Carbon · high"},
                {"await_file":"turn"},{"state":"working"},{"await_file":"done"},{"state":"idle"},
                {"await_file":"carbon-hook"},{"hook":"PreInvocation","fields":{"modelName":"gemini-4-carbon-high"}},
                {"await_file":"neon-hook"},{"hook":"PreInvocation","fields":{"modelName":"gemini-4-neon-high"}},
                {"await_file":"hold"}
            ]),
            0,
        )?;
        let (_server, mut c) = control(&core);
        let mut order = vec![
            ("agy", "gemini-pro-orchestrator-neon"),
            ("agy", "gemini-4-neon-high"),
        ];
        if in_order {
            order.push(("agy", "gemini-pro-orchestrator"));
        }
        let profiles = super::quota::levels(&core, &mut c, &order)?;
        let expected = profiles.get(2).map(|p| &p["id"]).unwrap_or(&Value::Null);
        capture(&core, "task");
        let pane = wait_within(
            HOOK_TIMEOUT,
            || call(&mut c, "pane.list", json!({})),
            |panes| {
                panes[0]["currentCliSession"].is_object()
                    && panes[0]["state"]["activity"]["kind"] == "idle"
            },
        )[0]
        .clone();
        assert_eq!(pane["currentProfileId"], profiles[0]["id"]);
        fs::write(core.root().join("select-carbon"), "")?;
        let manual = wait_for(
            || call(&mut c, "pane.get", json!({"id":pane["id"]})),
            |p| p["automaticModel"] == false,
        );
        assert_eq!(&manual["currentProfileId"], expected);
        let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
        for (gate, activity) in [("turn", "working"), ("done", "idle")] {
            fs::write(core.root().join(gate), "")?;
            wait_for(
                || call(&mut c, "pane.get", json!({"id":pane["id"]})),
                |p| p["state"]["activity"]["kind"] == activity,
            );
        }
        for (gate, model) in [
            ("carbon-hook", "gemini-4-carbon-high"),
            ("neon-hook", "gemini-4-neon-high"),
        ] {
            fs::write(core.root().join(gate), "")?;
            wait_observed_model(&db, pane["id"].as_str().unwrap(), model, gate);
            let after = call(&mut c, "pane.get", json!({"id":pane["id"]}));
            assert_eq!(&after["currentProfileId"], expected, "{gate}");
            assert_eq!(after["automaticModel"], false);
            assert_eq!(after["terminal"], pane["terminal"]);
        }
    }
    Ok(())
}

#[test]
fn live_agy_manual_selection_back_to_an_orchestrator() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let underlying = "gemini-4-neon-high";
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},{"hook":"SessionStart","fields":{"modelName":underlying}},
            {"capture_input":"task"},{"state":"working"},{"state":"idle"},
            {"await_file":"select-underlying"},
            {"screen":"> /model\n  ⎿  Model set to Gemini 4 Neon (High)\n? for shortcuts    Gemini 4 Neon · high"},
            {"await_file":"underlying-turn"},{"hook":"PreInvocation","fields":{"modelName":underlying}},
            {"state":"working"},{"state":"idle"},{"await_file":"select-neon"},
            {"screen":"> /model\n  ⎿  Model set to Orchestrator: Gemini 4 Neon (High) plans, Gemini 4 Hydrogen (High) executes\n? for shortcuts    auto · Orchestrator · Gemini 4 Neon · high"},
            {"await_file":"neon-turn"},{"hook":"PreInvocation","fields":{"modelName":"gemini-4-neon-high"}},
            {"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = super::quota::levels(
        &core,
        &mut c,
        &[
            ("agy", "gemini-pro-orchestrator-neon"),
            ("agy", underlying),
            ("agy", "gemini-pro-orchestrator"),
        ],
    )?;
    capture(&core, "task");
    let pane = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| {
            panes[0]["currentCliSession"].is_object()
                && panes[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    fs::write(core.root().join("select-underlying"), "")?;
    let first_manual = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["automaticModel"] == false,
    );
    assert_eq!(first_manual["currentProfileId"], profiles[1]["id"]);
    fs::write(core.root().join("underlying-turn"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "idle",
    );
    fs::write(core.root().join("select-neon"), "")?;
    let second_manual = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["currentProfileId"] == profiles[0]["id"],
    );
    assert_eq!(second_manual["automaticModel"], false);
    fs::write(core.root().join("neon-turn"), "")?;
    let next_turn = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    assert_eq!(next_turn["automaticModel"], false);
    assert_eq!(next_turn["currentProfileId"], profiles[0]["id"]);
    Ok(())
}

#[test]
fn live_agy_orchestrator_manual_hook_prefers_current_then_role_order() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},
            {"await_file":"select-carbon"},{"hook":"PreInvocation","fields":{"modelName":"gemini-pro-orchestrator"}},
            {"await_file":"underlying"},{"hook":"PreInvocation","fields":{"modelName":"gemini-4-neon-high"}},
            {"await_file":"outside"},{"hook":"PreInvocation","fields":{"modelName":"outside-role-order"}},
            {"await_file":"back"},{"hook":"PreInvocation","fields":{"modelName":"gemini-4-hydrogen-high"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = super::quota::levels_for_role(
        &core,
        &mut c,
        &[
            ("agy", "gemini-pro-orchestrator-neon"),
            ("agy", "gemini-pro-orchestrator"),
        ],
        "role:reviewer",
    )?;
    capture(&core, "task");
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    for (gate, actual, expected) in [
        (
            "select-carbon",
            "gemini-pro-orchestrator",
            &profiles[1]["id"],
        ),
        ("underlying", "gemini-4-neon-high", &profiles[1]["id"]),
        ("outside", "outside-role-order", &Value::Null),
        ("back", "gemini-4-hydrogen-high", &profiles[0]["id"]),
    ] {
        fs::write(core.root().join(gate), "")?;
        wait_until("manual model hook processed", || {
            db.query_row(
                "SELECT observed_model=? FROM pane_launches WHERE pane=?",
                [actual, pane["id"].as_str().unwrap()],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false)
        });
        let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
        assert_eq!(current["currentProfileId"], *expected, "{gate}");
        assert_eq!(current["automaticModel"], false);
        assert_eq!(current["terminal"], pane["terminal"]);
    }
    Ok(())
}

#[test]
fn live_agy_orchestrator_restart_preserves_the_level_after_a_failed_hot_switch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("agy-restarted.json"),
        json!({"steps":[
            {"capture_launch":"resumed-launch"}, {"state":"idle"},
            {"hook":"SessionStart"},
            {"hook":"PreInvocation","fields":{"modelName":"gemini-4-hydrogen-high"}},
            {"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"}, {"hook":"SessionStart"}, {"capture_input":"task"},
            {"state":"working"}, {"await_file":"task-working"}, {"state":"idle"},
            {"capture_input":"model-command"},
            {"run":["echo", "  ⎿  Model set to Other Model"]},
            {"run":["sh", "-ec", "cp \"$HOME/agy-restarted.json\" \"$HOME/agy.json\""]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (profiles, pane) = idle_reviewer_pane(
        &core,
        &mut c,
        &[
            ("agy", "gemini-3.8-flash-medium"),
            ("agy", "gemini-pro-orchestrator-neon"),
        ],
        Some("task-working"),
    )?;
    let switched = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        capture(&core, "model-command").trim(),
        "/model gemini-pro-orchestrator-neon"
    );
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
    assert_eq!(switched["automaticModel"], true);
    let old_terminal = pane["terminal"].clone();

    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("agy hot switch restart", || {
        core.root().join("resumed-launch").exists()
    });
    wait_until("agy orchestrator hook after restart", || {
        db.query_row(
            "SELECT observed_model FROM pane_launches WHERE pane=?",
            [pane["id"].as_str().unwrap()],
            |row| row.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
            == Some("gemini-4-hydrogen-high".into())
    });
    let restarted = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_ne!(restarted["terminal"], old_terminal);
    assert_eq!(restarted["currentProfileId"], profiles[1]["id"]);
    assert_eq!(restarted["automaticModel"], true);
    let next = c.rpc("pane.nextLevel", json!({"id":pane["id"]}));
    assert_eq!(
        next["error"]["message"],
        "No next CLI available in the configured order"
    );
    Ok(())
}

#[test]
fn live_agy_ignores_an_old_model_echo() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "agy",
        json!([
            {"run":["echo", "  ⎿  Model set to Target Model"]},
            {"state":"idle"}, {"hook":"SessionStart"}, {"capture_input":"task"},
            {"state":"working"}, {"await_file":"task-working"}, {"state":"idle"},
            {"capture_input":"model-command"},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (profiles, pane) = idle_reviewer_pane(
        &core,
        &mut c,
        &[("agy", "gemini-3.8-flash-medium"), ("agy", "target-model")],
        Some("task-working"),
    )?;
    let restarted = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        capture(&core, "model-command").trim(),
        "/model target-model"
    );
    assert_ne!(restarted["terminal"], pane["terminal"]);
    assert_eq!(restarted["currentProfileId"], profiles[1]["id"]);
    Ok(())
}

#[test]
fn live_agy_recognizes_a_new_echo_for_a_model_already_on_screen() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "agy",
        json!([
            {"run":["echo", "  ⎿  Model set to Target Model"]},
            {"state":"idle"}, {"hook":"SessionStart"}, {"capture_input":"task"},
            {"state":"working"}, {"await_file":"task-working"}, {"state":"idle"},
            {"capture_input":"model-command"},
            {"run":["echo", "  ⎿  Model set to Target Model"]},
            {"await_file":"next-hook"},
            {"hook":"PreInvocation", "fields":{"modelName":"target-model"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (profiles, pane) = idle_reviewer_pane(
        &core,
        &mut c,
        &[("agy", "gemini-3.8-flash-medium"), ("agy", "target-model")],
        Some("task-working"),
    )?;
    let switched = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        capture(&core, "model-command").trim(),
        "/model target-model"
    );
    assert_eq!(switched["terminal"], pane["terminal"]);
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
    fs::write(core.root().join("next-hook"), "")?;
    Ok(())
}

#[test]
fn earlier_keypress_before_the_switch_does_not_count_as_manual_after_a_wrong_hook() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let settings = core.root().join(".gemini/antigravity-cli/settings.json");
    fs::create_dir_all(settings.parent().unwrap())?;
    fs::write(&settings, r#"{"model":"Old Model"}"#)?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},
            {"state":"working"},{"await_file":"task-working"},{"state":"idle"},
            {"capture_input":"model-command"},
            {"run":["echo","  ⎿  Model set to Target Model"]},
            {"await_file":"next-hook"},
            {"hook":"PreInvocation","fields":{"modelName":"wrong-model"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (pane, target) = live_role(&core, &mut c, "agy")?;
    call(
        &mut c,
        "client.keypress",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"at":"2026-11-30T00:00:00Z"}),
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(11));
    let updated = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(updated["terminal"], pane["terminal"]);
    assert_eq!(updated["currentProfileId"], target["id"]);
    assert_eq!(updated["automaticModel"], true);
    fs::write(core.root().join("next-hook"), "")?;
    script(
        &core,
        "agy",
        json!([
            {"capture_launch":"wrong-hook-restart"},
            {"state":"idle"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let restarted = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| core.root().join("wrong-hook-restart").exists() || p["terminal"] != pane["terminal"],
    );
    assert_ne!(restarted["terminal"], pane["terminal"]);
    assert_eq!(restarted["automaticModel"], true);
    launched_with(
        &core,
        "wrong-hook-restart",
        "--conversation",
        pane["currentCliSession"]["sessionId"].as_str().unwrap(),
    );
    launched_with(&core, "wrong-hook-restart", "--model", "target-model");
    Ok(())
}

#[test]
fn a_failed_live_switch_resumes_the_saved_cli_session_once() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},{"state":"working"},{"await_file":"task-working"},{"state":"idle"},
            {"capture_input":"model-command"},{"hook":"PostModelSwitch","fields":{"to_model":"wrong","requested_model":"wrong"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (pane, target) = live_role(&core, &mut c, "claude")?;
    script(
        &core,
        "claude",
        json!([
            {"capture_launch":"resumed-at-target"},{"state":"idle"},{"capture_input":"continue-at-target"},{"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    assert_eq!(
        capture(&core, "model-command").trim(),
        "/model target-model"
    );
    launched_with(
        &core,
        "resumed-at-target",
        "--resume",
        pane["currentCliSession"]["sessionId"].as_str().unwrap(),
    );
    launched_with(&core, "resumed-at-target", "--model", "target-model");
    assert!(capture(&core, "continue-at-target").contains("Resume where you left off"));
    let updated = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_ne!(updated["terminal"], pane["terminal"]);
    assert_eq!(updated["currentProfileId"], target["id"]);
    let filter = format!("troupe-pane={}", pane["id"].as_str().unwrap());
    let list: Value = serde_json::from_slice(
        &core
            .hc()
            .args(["ls", "--all", "--label", &filter])
            .output()?
            .stdout,
    )?;
    assert_eq!(list["terminals"].as_array().unwrap().len(), 2);
    handoff::assert_board_handoff(
        &mut c,
        &pane,
        &pane["currentProfileId"],
        &target["id"],
        "hotSwitch",
        "handoffFailed",
        "manual",
    );
    Ok(())
}

#[test]
fn interrupted_claude_switch_restores_the_default_before_resuming() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let settings = core.root().join(".claude/settings.json");
    fs::create_dir_all(settings.parent().unwrap())?;
    fs::write(&settings, r#"{"model":"original"}"#)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},{"state":"working"},{"await_file":"task-working"},{"state":"idle"},
            {"capture_input":"model-command"},
            {"run":["sh","-ec",r#"echo '{"model":"target-model"}' > "$HOME/.claude/settings.json""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (server, mut c) = control(&core);
    let (pane, target) = live_role(&core, &mut c, "claude")?;
    c.send("pane.nextLevel", json!({"id":pane["id"]}));
    wait_until("CLI updated default", || {
        fs::read_to_string(&settings).is_ok_and(|s| s.contains("target-model"))
    });
    drop(server);
    drop(c);
    script(
        &core,
        "claude",
        json!([
            {"capture_launch":"resumed"},{"state":"idle"},{"capture_input":"continuation"},{"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    launched_with(
        &core,
        "resumed",
        "--resume",
        pane["currentCliSession"]["sessionId"].as_str().unwrap(),
    );
    launched_with(&core, "resumed", "--model", "target-model");
    assert!(capture(&core, "continuation").contains("Resume where you left off"));
    let updated = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(updated["currentProfileId"], target["id"]);
    assert_ne!(updated["terminal"], pane["terminal"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(settings)?)?,
        json!({"model":"original"})
    );
    Ok(())
}

#[test]
fn two_sessions_restore_the_shared_claude_default() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let settings = core.root().join(".claude/settings.json");
    fs::create_dir_all(settings.parent().unwrap())?;
    fs::write(&settings, r#"{"model":"original"}"#)?;
    let prepare = |task, command, release| {
        script(
            &core,
            "claude",
            json!([
                {"state":"idle"},{"hook":"SessionStart"},{"capture_input":task},{"state":"working"},{"await_file":format!("{task}-working")},{"state":"idle"},
                {"capture_input":command},{"hook":"PreModelSwitch","fields":{"to_model":"target-model"}},
                {"run":["sh","-ec",r#"echo '{"model":"target-model"}' > "$HOME/.claude/settings.json""#]},
                {"await_file":release},{"hook":"PostModelSwitch","fields":{"to_model":"target-model"}},
                {"run":["sh","-ec",r#"echo '{"model":{"id":"target-model"}}' | trp statusline"#]},
                {"await_file":"hold"}
            ]),
            0,
        )
    };
    prepare("task", "first-command", "release-first")?;
    let (_server, mut first) = control(&core);
    let (a, target) = live_role(&core, &mut first, "claude")?;
    let session = call(&mut first, "session.get", json!({"id":a["sessionId"]}));
    prepare("second-task", "second-command", "release-second")?;
    start_session(
        &mut first,
        &core,
        &json!({"id":session["managerId"]}),
        &json!({"id":session["teamId"]}),
        "other",
    )?;
    capture(&core, "second-task");
    let second_pane = |rows: &Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] != a["id"])
            .cloned()
    };
    let b = finish_role_turn(&core, &mut first, second_pane, "second-task-working")?;
    let mut second = Client::connect(&core.root().join("data"));
    second.handshake("other-window", None);
    first.send("pane.nextLevel", json!({"id":a["id"]}));
    wait_until("first CLI updated default", || {
        fs::read_to_string(&settings).is_ok_and(|s| s.contains("target-model"))
    });
    second.send("pane.nextLevel", json!({"id":b["id"]}));
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(800));
    assert!(!core.root().join("second-command").exists());
    fs::write(core.root().join("release-first"), "")?;
    assert_eq!(
        first.receive_with_timeout(ROLE_LAUNCH_TIMEOUT)["result"]["currentProfileId"],
        target["id"]
    );
    assert_eq!(
        capture(&core, "second-command").trim(),
        "/model target-model"
    );
    fs::write(core.root().join("release-second"), "")?;
    assert_eq!(
        second.receive_with_timeout(ROLE_LAUNCH_TIMEOUT)["result"]["currentProfileId"],
        target["id"]
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(settings)?)?,
        json!({"model":"original"})
    );
    Ok(())
}

#[test]
fn manual_model_crash_waits_for_resume_and_a_failed_launch_keeps_the_level() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"capture_launch":"manual-launch"},{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial"},{"state":"working"},{"state":"idle"},
            {"hook":"PostModelSwitch","fields":{"to_model":"level-claude"}},
            {"await_file":"crash"}
        ]),
        3,
    )?;
    let (_server, mut c) = control(&core);
    let (first, _) = two_levels(&core, &mut c)?;
    let manual = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["automaticModel"] == false,
    )[0]
    .clone();
    let cursor = events_cursor(&core);
    fs::write(core.root().join("crash"), "")?;
    let stopped = wait_for(
        || call(&mut c, "pane.get", json!({"id":manual["id"]})),
        |p| p["state"]["activity"]["kind"] == "blocked",
    );
    assert!(stopped["terminal"].is_null());
    assert_eq!(stopped["state"]["activity"]["actions"], json!(["resume"]));
    let crash_notices = blocked_notifications_since(&core, &cursor, &manual["id"]);
    assert_eq!(
        crash_notices.len(),
        1,
        "state={}, notices={crash_notices:?}",
        stopped["state"]
    );
    assert_eq!(crash_notices[0]["message"], "CLI exited (code 3)");
    let launch: Value = serde_json::from_str(&capture(&core, "manual-launch"))?;
    let settings = launch["argv"]
        .as_array()
        .unwrap()
        .windows(2)
        .find(|pair| pair[0] == "--settings")
        .unwrap()[1]
        .as_str()
        .unwrap();
    let settings = Path::new(settings);
    fs::rename(settings, settings.with_extension("saved"))?;
    fs::create_dir(settings)?;
    call(&mut c, "pane.resume", json!({"id":manual["id"]}));
    let failed = wait_for(
        || call(&mut c, "pane.get", json!({"id":manual["id"]})),
        |p| {
            p["state"]["activity"]["message"]
                .as_str()
                .is_some_and(|s| s.starts_with("Role CLI launch failed"))
                || p["currentProfileId"] != first["id"]
        },
    );
    assert_eq!(failed["currentProfileId"], first["id"]);
    assert_eq!(failed["automaticModel"], false);
    assert!(
        failed["state"]["activity"]["message"]
            .as_str()
            .unwrap()
            .starts_with("Role CLI launch failed")
    );
    Ok(())
}

#[test]
fn user_keypress_and_a_different_hook_during_verification_keep_the_live_pane() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("codex.json"),json!({"only_model":"level-codex","steps":[
        {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},{"state":"working"},{"await_file":"task-working"},{"state":"idle"},
        {"capture_input":"model-command"},{"run":["echo","Model changed to target-model medium for this session only"]},
        {"capture_input":"user-model"},{"run":["echo","Model changed to other-model medium for this session only"]},
        {"hook":"UserPromptSubmit","fields":{"model":"other-model"}},{"await_file":"hold"}
    ]}).to_string())?;
    let (server, mut c) = control(&core);
    let (pane, target) = live_role(&core, &mut c, "codex")?;
    let shown = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(shown["currentProfileId"], target["id"]);
    assert_eq!(shown["state"]["kind"], "known");
    call(
        &mut c,
        "client.keypress",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"at":"2026-11-30T00:00:00Z"}),
    );
    drop(c);
    drop(server);
    let (_server, mut c) = control(&core);
    let addr = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    assert!(
        core.hc()
            .args(["send", addr, "/model other-model"])
            .status()?
            .success()
    );
    assert_eq!(capture(&core, "user-model").trim(), "/model other-model");
    let manual = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["automaticModel"] == false || p["terminal"] != pane["terminal"],
    );
    assert_eq!(manual["terminal"], pane["terminal"]);
    assert_eq!(manual["automaticModel"], false);
    assert!(manual["currentProfileId"].is_null());
    Ok(())
}

fn second_automatic_downgrade_waits_for_the_first_switch_hook(
    second_model: &str,
    echo: &str,
    confirm_steps: &[Value],
) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let mut agy_steps = vec![
        json!({"state":"idle"}),
        json!({"hook":"SessionStart"}),
        json!({"capture_input":"task"}),
        json!({"state":"working"}),
        json!({"await_file":"task-working"}),
        json!({"state":"idle"}),
        json!({"capture_input":"assignment"}),
        json!({"state":"working"}),
        json!({"await_file":"assignment-working"}),
        json!({"state":"idle"}),
        json!({"capture_input":"model-command"}),
        json!({"run":["echo", echo]}),
        json!({"await_file":"confirm"}),
    ];
    agy_steps.extend_from_slice(confirm_steps);
    agy_steps.extend([
        json!({"capture_input":"ask"}),
        json!({"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/Consecutive failures, move to the next level/' "$path"; trp report Handoff-ready --file "$path""#]}),
        json!({"await_file":"hold"}),
    ]);
    script(&core, "agy", Value::Array(agy_steps), 0)?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},{"await_file":"dispatch"},{"run":["sh","-ec",r#"id=$(trp agent prompt reviewer Check)
while [ ! -f "$HOME/fail" ]; do sleep .05; done
trp pane fail reviewer --dispatch "$id" --reason A
trp pane fail reviewer --dispatch "$id" --reason B
touch "$HOME/failed-twice""#]},{"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "claude",
        json!([{"capture_launch":"third"},{"state":"idle"},{"hook":"SessionStart"},
            {"capture_input":"third-input"},{"state":"working"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = super::quota::levels(
        &core,
        &mut c,
        &[("agy", "first"), ("agy", second_model), ("claude", "third")],
    )?;
    capture(&core, "task");
    finish_role_turn(&core, &mut c, first_row, "task-working")?;
    fs::write(core.root().join("dispatch"), "")?;
    capture(&core, "assignment");
    let pane = finish_role_turn(&core, &mut c, first_row, "assignment-working")?;
    let shown = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(shown["currentProfileId"], profiles[1]["id"]);
    fs::write(core.root().join("fail"), "")?;
    wait_until("both failures received", || {
        core.root().join("failed-twice").exists()
    });
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(2));
    let waiting = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(waiting["terminal"], pane["terminal"]);
    assert_eq!(waiting["currentProfileId"], profiles[1]["id"]);
    fs::write(core.root().join("confirm"), "")?;
    launched_with(&core, "third", "--model", "third");
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":pane["id"]}))["currentProfileId"],
        profiles[2]["id"]
    );
    Ok(())
}

#[test]
fn a_second_automatic_downgrade_waits_for_the_first_switch_hook() -> Result<()> {
    second_automatic_downgrade_waits_for_the_first_switch_hook(
        "gemini-pro-orchestrator",
        "  ⎿  Model set to Orchestrator (Carbon)",
        &[
            json!({"state":"working"}),
            json!({"hook":"PreInvocation","fields":{"modelName":"gemini-4-neon-high"}}),
            json!({"hook":"PreInvocation","fields":{"modelName":"gemini-4-hydrogen-high"}}),
            json!({"state":"idle"}),
        ],
    )
}

#[test]
fn a_second_automatic_downgrade_waits_for_the_first_plain_model_switch_hook() -> Result<()> {
    second_automatic_downgrade_waits_for_the_first_switch_hook(
        "second",
        "  ⎿  Model set to Second",
        &[json!({"hook":"PreInvocation","fields":{"modelName":"second"}})],
    )
}

fn wait_observed_model(db: &rusqlite::Connection, pane_id: &str, model: &str, what: &str) {
    wait_until(what, || {
        db.query_row(
            "SELECT observed_model=? FROM pane_launches WHERE pane=?",
            [model, pane_id],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
}

fn idle_reviewer_pane(
    core: &HcSession,
    c: &mut Client,
    order: &[(&str, &str)],
    task_turn: Option<&str>,
) -> Result<(Vec<Value>, Value)> {
    let profiles = super::quota::levels_for_role(core, c, order, "role:reviewer")?;
    capture(core, "task");
    let pane = match task_turn {
        Some(release) => finish_role_turn(core, c, first_row, release)?,
        None => wait_pane_idle(core, c, first_row),
    };
    Ok((profiles, pane))
}

#[test]
fn live_agy_orchestrator_underlying_hook_preserves_pending_downgrade() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart","fields":{"modelName":"gemini-4-neon-high"}},
            {"capture_input":"task"},
            {"state":"working"},
            {"await_file":"switch-underlying"},
            {"hook":"PreInvocation","fields":{"modelName":"gemini-4-hydrogen-high"}},
            {"await_file":"finish-turn"},
            {"state":"idle"},
            {"capture_input":"model-command"},
            {"run":["echo","  ⎿  Model set to Target Model"]},
            {"hook":"PreInvocation","fields":{"modelName":"target-model"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = super::quota::levels_for_role(
        &core,
        &mut c,
        &[
            ("agy", "gemini-pro-orchestrator-neon"),
            ("agy", "target-model"),
        ],
        "role:reviewer",
    )?;
    capture(&core, "task");
    let pane = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["currentCliSession"].is_object() && v[0]["state"]["activity"]["kind"] == "working",
    )[0]
    .clone();
    assert_eq!(pane["currentProfileId"], profiles[0]["id"]);
    assert_eq!(pane["automaticModel"], true);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    let pane_id = pane["id"].as_str().unwrap();
    wait_observed_model(
        &db,
        pane_id,
        "gemini-4-neon-high",
        "initial underlying model observed",
    );
    assert_eq!(
        db.execute(
            "UPDATE pane_launches SET pending_cause='\"rateLimit\"',pending_level=profile_index WHERE pane=?",
            [pane_id],
        )?,
        1
    );
    fs::write(core.root().join("switch-underlying"), "")?;
    wait_observed_model(
        &db,
        pane_id,
        "gemini-4-hydrogen-high",
        "switched underlying model observed",
    );
    let pending: (Option<i64>, Option<String>) = db.query_row(
        "SELECT pending_level,pending_cause FROM pane_launches WHERE pane=?",
        [pane_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(pending, (Some(0), Some("\"rateLimit\"".into())));
    let mid_turn = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(mid_turn["currentProfileId"], profiles[0]["id"]);
    assert_eq!(mid_turn["automaticModel"], true);
    assert_eq!(mid_turn["terminal"], pane["terminal"]);

    fs::write(core.root().join("finish-turn"), "")?;
    assert_eq!(
        capture(&core, "model-command").trim(),
        "/model target-model"
    );
    let downgraded = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["currentProfileId"] == profiles[1]["id"] && p["state"]["kind"] == "known",
    );
    assert_eq!(downgraded["terminal"], pane["terminal"]);
    assert_eq!(downgraded["automaticModel"], true);
    let cause: String = db.query_row(
        "SELECT json_extract(event,'$.reason.cause') FROM events
         WHERE json_extract(event,'$.reason.kind')='levelChanged' AND json_extract(event,'$.paneId')=?
         ORDER BY sequence DESC LIMIT 1",
        [pane_id],
        |row| row.get(0),
    )?;
    assert_eq!(cause, "rateLimit");
    Ok(())
}

#[test]
fn live_agy_orchestrator_hook_after_keypress_keeps_automatic_model() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"task"},
            {"state":"working"},
            {"await_file":"task-working"},
            {"state":"idle"},
            {"capture_input":"model-command"},
            {"run":["echo","  ⎿  Model set to Orchestrator (Neon)"]},
            {"await_file":"next-hook"},
            {"hook":"PreInvocation","fields":{"modelName":"gemini-4-neon-high"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (profiles, pane) = idle_reviewer_pane(
        &core,
        &mut c,
        &[
            ("agy", "gemini-3.8-flash-medium"),
            ("agy", "gemini-pro-orchestrator-neon"),
        ],
        Some("task-working"),
    )?;
    let switched = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        capture(&core, "model-command").trim(),
        "/model gemini-pro-orchestrator-neon"
    );
    assert_eq!(switched["terminal"], pane["terminal"]);
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
    assert_eq!(switched["automaticModel"], true);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let pane_id = pane["id"].as_str().unwrap();
    let awaiting: i64 = db.query_row(
        "SELECT count(*) FROM pane_model_switches WHERE pane=? AND hook_after IS NOT NULL",
        [pane_id],
        |row| row.get(0),
    )?;
    assert_eq!(awaiting, 1);
    call(
        &mut c,
        "client.keypress",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"at":"2026-12-02T00:00:00Z"}),
    );
    fs::write(core.root().join("next-hook"), "")?;
    wait_until("post-keypress orchestrator hook verified", || {
        db.query_row(
            "SELECT observed_model=?1 AND NOT EXISTS
             (SELECT 1 FROM pane_model_switches WHERE pane=?2)
             FROM pane_launches WHERE pane=?2",
            ["gemini-4-neon-high", pane_id],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    let verified = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(verified["terminal"], pane["terminal"]);
    assert_eq!(verified["currentProfileId"], profiles[1]["id"]);
    assert_eq!(verified["automaticModel"], true);
    Ok(())
}

#[test]
fn live_agy_orchestrator_hook_before_echo_confirms_without_restart() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"task"},
            {"state":"working"},
            {"await_file":"task-working"},
            {"state":"idle"},
            {"capture_input":"model-command"},
            {"hook":"PreInvocation","fields":{"modelName":"gemini-4-neon-high"}},
            {"await_file":"emit-echo"},
            {"run":["echo","  ⎿  Model set to Orchestrator (Carbon)"]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (profiles, pane) = idle_reviewer_pane(
        &core,
        &mut c,
        &[
            ("agy", "gemini-3.8-flash-medium"),
            ("agy", "gemini-pro-orchestrator"),
        ],
        Some("task-working"),
    )?;
    c.send("pane.nextLevel", json!({"id":pane["id"]}));
    assert_eq!(
        capture(&core, "model-command").trim(),
        "/model gemini-pro-orchestrator"
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let pane_id = pane["id"].as_str().unwrap();
    wait_observed_model(
        &db,
        pane_id,
        "gemini-4-neon-high",
        "early orchestrator hook recorded before echo",
    );
    fs::write(core.root().join("emit-echo"), "")?;
    let reply = c.receive_with_timeout(ROLE_LAUNCH_TIMEOUT);
    let switched = &reply["result"];
    assert_eq!(switched["terminal"], pane["terminal"], "{reply}");
    assert_eq!(switched["currentProfileId"], profiles[1]["id"]);
    assert_eq!(switched["automaticModel"], true);
    let pending_checks: i64 = db.query_row(
        "SELECT count(*) FROM pane_model_switches WHERE pane=?",
        [pane_id],
        |row| row.get(0),
    )?;
    assert_eq!(pending_checks, 0);
    Ok(())
}

#[test]
fn live_agy_orchestrator_rule_ignores_a_non_agy_cli_session() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"task"},
            {"await_file":"switch-model"},
            {"hook":"PostModelSwitch","fields":{"requested_model":"gemini-4-neon-high","to_model":"gemini-4-neon-high"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (profiles, pane) = idle_reviewer_pane(
        &core,
        &mut c,
        &[
            ("claude", "level-claude"),
            ("agy", "gemini-pro-orchestrator-neon"),
        ],
        None,
    )?;
    assert_eq!(pane["currentCliSession"]["cli"], "claude");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    let pane_id = pane["id"].as_str().unwrap();
    wait_observed_model(
        &db,
        pane_id,
        "level-claude",
        "claude initial model observed",
    );
    assert_eq!(
        db.execute(
            "UPDATE runtime_entities SET value=json_set(value,'$.currentProfileId',?) WHERE kind='pane' AND id=?",
            [profiles[1]["id"].as_str().unwrap(), pane_id],
        )?,
        1
    );
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":pane["id"]}))["currentProfileId"],
        profiles[1]["id"]
    );
    fs::write(core.root().join("switch-model"), "")?;
    wait_observed_model(
        &db,
        pane_id,
        "gemini-4-neon-high",
        "claude post-model-switch observed",
    );
    let after = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(after["automaticModel"], false, "{after}");
    assert!(after["currentProfileId"].is_null(), "{after}");
    assert_eq!(after["currentCliSession"]["cli"], "claude", "{after}");
    assert_eq!(after["terminal"], pane["terminal"]);
    Ok(())
}

pub(super) fn events_cursor(core: &HcSession) -> String {
    let mut reader = Client::connect(&core.root().join("data"));
    reader.handshake("cursor", None);
    call(&mut reader, "events.resume", json!({}))["latest"]
        .as_str()
        .unwrap()
        .to_owned()
}

pub(super) fn notifications_since(core: &HcSession, cursor: &str, pane_id: &Value) -> Vec<Value> {
    let mut reader = Client::connect(&core.root().join("data"));
    reader.handshake("notice-reader", None);
    let resumed = call(
        &mut reader,
        "events.resume",
        json!({"lastSequence": cursor}),
    );
    resumed["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .filter(|event| event["kind"] == "notification" && event["paneId"] == *pane_id)
        .collect()
}

pub(super) fn blocked_notifications_since(
    core: &HcSession,
    cursor: &str,
    pane_id: &Value,
) -> Vec<Value> {
    notifications_since(core, cursor, pane_id)
        .into_iter()
        .filter(|event| event["reason"]["kind"] == "blocked")
        .collect()
}

#[test]
fn launch_prep_failure_notifies_client_and_delivers_one_hc_line_when_manager_is_idle() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    script(
        &core,
        "codex",
        json!([
            {"state":"working"},
            {"await_file":"release-manager"},
            {"state":"idle"},
            {"capture_input":"notice","through":"</hc>"},
            {"capture_input":"duplicate","through":"</hc>"},
            {"wait_input":true}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"prep-claude","cli":"claude","model":"level-claude","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"prep-fail","roles":[{"roleId":"role:expert","count":1,
        "cliOrder":[claude["id"]],"overrides":"","skills":[]}]}}),
    );
    let session = call(
        &mut c,
        "session.create",
        json!({"name":"prep-fail","managerId":manager["id"],"teamId":team["id"]}),
    );
    wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["kind"] == "working",
    );
    let cursor = events_cursor(&core);
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    let blocker_dir = core
        .root()
        .join(c.project_runs("sample"))
        .join(number)
        .join("panes/expert");
    fs::create_dir_all(&blocker_dir)?;
    fs::write(blocker_dir.join("troupe"), "blocker")?;
    call(
        &mut c,
        "worktree.create",
        json!({"name":"prep-fail","sessionId":session["id"]}),
    );
    let failed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v.as_array().is_some_and(|panes| {
                panes.first().is_some_and(|p| {
                    p["state"]["activity"]["actions"] == json!(["relaunch", "nextLevel"])
                })
            })
        },
    )[0]
    .clone();
    assert_eq!(failed["state"]["activity"]["reason"], "error");
    let expected_message = failed["state"]["activity"]["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        expected_message.contains("Role CLI launch failed: Machine command failed"),
        "{expected_message}"
    );
    let notifications = blocked_notifications_since(&core, &cursor, &failed["id"]);
    assert_eq!(notifications.len(), 1, "{notifications:?}");
    assert_eq!(notifications[0]["sessionId"], session["id"]);
    assert_eq!(notifications[0]["message"], expected_message);
    assert!(!expected_message.contains('\n'), "{expected_message:?}");

    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(2));
    assert!(
        !core.root().join("notice").exists(),
        "Wait until Manager stops working to deliver launch failures"
    );

    let released = std::time::Instant::now();
    fs::write(core.root().join("release-manager"), "")?;
    let notice = capture(&core, "notice");
    assert!(
        released.elapsed() >= std::time::Duration::from_millis(2950),
        "Notification sent before Manager was idle for three seconds"
    );
    let trimmed = notice.trim();
    assert_eq!(trimmed.lines().count(), 1, "{notice:?}");
    assert!(
        trimmed.starts_with("<hc>") && trimmed.ends_with("</hc>"),
        "{notice:?}"
    );
    assert!(
        trimmed.contains("expert Role CLI launch failed: Machine command failed"),
        "{notice:?}"
    );

    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(5));
    assert!(
        !core.root().join("duplicate").exists(),
        "Duplicate launch failure notification"
    );
    assert_eq!(
        blocked_notifications_since(&core, &cursor, &failed["id"]).len(),
        1
    );
    Ok(())
}

#[test]
fn stop_timeout_notifies_once_and_background_finish_does_not_renotify() -> Result<()> {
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
        "claude",
        json!([{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_proxy, server, mut client) = control_through_proxy(&core, "fail-first-input");
    let (_, _) = two_levels(&core, &mut client)?;
    let old = capture(&core, "proxy.sock.stop");
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.list", json!({})),
        |v| v[0]["state"]["activity"]["message"] == "Stopping terminal after failed Role launch",
    )[0]
    .clone();
    let id = pane["id"].clone();

    assert_eq!(blocked_notifications_since(&core, "0", &id).len(), 0);
    assert!(!core.root().join("notice").exists());

    drop(client);
    drop(server);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.execute(
            "UPDATE failed_launch_stops SET started_ms=started_ms-119000 WHERE pane=?",
            [id.as_str().unwrap()],
        )?,
        1
    );
    let proxy_socket = core.root().join("proxy.sock");
    let (server, mut client) =
        control_with(&core, &[("HC_SOCKET", proxy_socket.to_str().unwrap())]);
    let timed_out = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.get", json!({"id":id})),
        |p| p["state"]["activity"]["actions"] == json!(["relaunch", "nextLevel"]),
    );
    assert!(
        timed_out["state"]["activity"]["message"]
            .as_str()
            .unwrap()
            .contains("Previous terminal still running after two minutes")
    );
    assert_eq!(blocked_notifications_since(&core, "0", &id).len(), 1);
    let notice = capture(&core, "notice");
    assert_eq!(
        notice.trim(),
        "<hc>reviewer Role CLI launch failed: hc terminal.send: unavailable. Previous terminal still running after two minutes. Retrying in the background.</hc>"
    );

    drop(client);
    drop(server);
    let (_server, mut client) = control(&core);
    wait_until("the background stop to finish", || {
        db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM failed_launch_stops WHERE pane=?)",
            [id.as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(add_panes::hc_get(&core, &old)["state"], "finished");
    let restored = call(&mut client, "pane.get", json!({"id":id}));
    assert_eq!(
        restored["state"]["activity"]["message"],
        "Role CLI launch failed: hc terminal.send: unavailable"
    );
    assert_eq!(blocked_notifications_since(&core, "0", &id).len(), 1);
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(5));
    assert!(
        !core.root().join("duplicate").exists(),
        "Restoring text after stopping old terminal must suppress repeated failure"
    );
    Ok(())
}

#[test]
fn moved_experts_can_restart_switch_levels_and_move_again_while_manager_is_offline() -> Result<()> {
    use add_panes::{
        insert_ssh_machine, move_pane_online, offline_move_cli_scripts, set_ssh_cli_health,
        start_offline_move_team, wait_delivery,
    };

    let manager = HcSession::start()?;
    let target = HcSession::start()?;
    let third = HcSession::start()?;
    for core in [&manager, &target, &third] {
        install(core)?;
    }
    let manager_route = target.add_remote("manager", &manager)?;
    let _third_route = target.add_remote("third", &third)?;
    let third_repo = role_repo(&third, &[])?;
    git(
        &third_repo,
        &["remote", "add", "origin", third_repo.to_str().unwrap()],
    );
    offline_move_cli_scripts(&manager, &target)?;
    let (_server, mut c) = control_with(&target, SHORT_STARTUP_WATCH);
    let (session, first, next) = start_offline_move_team(&mut c, &manager, &target)?;
    let project = call(&mut c, "project.list", json!({}))[0].clone();
    let mut config = project["config"].clone();
    let third_id = core_id(&third);
    config["repositories"]
        .as_array_mut()
        .unwrap()
        .push(json!({"machineId":third_id,"path":third_repo}));
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let db = rusqlite::Connection::open(target.root().join("data/state.sqlite3"))?;
    let target_id = core_id(&target);
    insert_ssh_machine(&db, &target_id, "target")?;
    insert_ssh_machine(&db, &third_id, "third")?;
    let roles = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| {
            panes.as_array().is_some_and(|rows| {
                rows.len() == 4
                    && rows
                        .iter()
                        .all(|p| p["currentCliSession"]["sessionId"].is_string())
            })
        },
    );
    let expert_id = |name| {
        roles
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()["id"]
            .clone()
    };
    let pane = expert_id("expert");
    let auth = expert_id("expert2");
    for role in roles.as_array().unwrap() {
        wait_delivery(&db, "source role completed launch", &role["id"]);
    }
    let manager_id = core_id(&manager);
    insert_ssh_machine(&db, &manager_id, "manager")?;
    drop(manager_route);
    add_panes::set_ssh_machine_connection(&db, &manager_id, "offline")?;

    set_ssh_cli_health(
        &db,
        &target_id,
        json!([{"cli":"claude","versionStatus":"supported","version":"1.0","login":"loggedOut"}]),
    )?;
    move_pane_online(&mut c, &db, &auth, &target_id)?;
    let auth_blocked = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":auth})),
        |p| p["state"]["activity"]["reason"] == "auth",
    );
    handoff::assert_board_handoff(
        &mut c,
        &auth_blocked,
        &first,
        &first,
        "machineMove",
        "handoffFailed",
        "machineMove",
    );
    let target_dir = target.root().join(c.project_runs("sample")).join(
        session["id"]
            .as_str()
            .unwrap()
            .strip_prefix("session:")
            .unwrap(),
    );
    let auth_handoff = target_dir.join("handoff-expert2-1.md");
    assert!(fs::read_to_string(&auth_handoff)?.contains("Original Machine offline"));
    call(&mut c, "pane.nextLevel", json!({"id":auth}));
    assert_eq!(
        Path::new(&handoff::named_file(&capture(&target, "target-input"))),
        auth_handoff
    );
    let received = capture(&target, "target-handoff");
    assert!(
        received.contains("Original Machine offline") && received.contains("Advanced manually"),
        "{received}"
    );
    wait_delivery(&db, "auth switched to next level", &auth);
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":auth}))["currentProfileId"],
        next
    );

    set_ssh_cli_health(&db, &target_id, json!([]))?;
    let moved = move_pane_online(&mut c, &db, &pane, &target_id)?;
    assert_eq!(moved["currentProfileId"], first);
    assert!(capture(&target, "auth-handoff").contains("Original Machine offline"));
    wait_delivery(&db, "first target launch completed", &pane);
    handoff::assert_board_handoff(
        &mut c,
        &moved,
        &first,
        &first,
        "machineMove",
        "handoffCompleted",
        "machineMove",
    );

    fs::write(target_dir.join("task.md"), "local copy")?;
    script(
        &target,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"resume-input"},{"state":"working"},{"await_file":"hold"}]),
        0,
    )?;
    call(&mut c, "pane.resume", json!({"id":pane}));
    let resumed = capture(&target, "resume-input");
    assert!(
        resumed.contains("Resume where you left off") && resumed.contains("task.md"),
        "{resumed}"
    );
    wait_delivery(&db, "resumed on target", &pane);

    let role_directory = target_dir.join("panes/expert");
    let saved_directory = target_dir.join("saved-expert");
    fs::rename(&role_directory, &saved_directory)?;
    fs::write(&role_directory, "unavailable")?;
    call(&mut c, "pane.resume", json!({"id":pane}));
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| {
            p["state"]["activity"]["actions"]
                .as_array()
                .is_some_and(|actions| actions.contains(&json!("relaunch")))
        },
    );
    fs::remove_file(&role_directory)?;
    fs::rename(&saved_directory, &role_directory)?;
    script(
        &target,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"relaunch-input"},{"state":"working"},{"await_file":"block-relaunch"},{"state":"blocked","kind":"permission","msg":"Waiting for approval"},{"await_file":"hold"}]),
        0,
    )?;
    call(&mut c, "pane.relaunch", json!({"id":pane}));
    assert!(capture(&target, "relaunch-input").contains("task.md"));
    wait_delivery(&db, "relaunched on target", &pane);
    fs::write(target.root().join("block-relaunch"), "")?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane})),
        |p| p["state"]["activity"]["kind"] == "blocked",
    );
    script(
        &target,
        "codex",
        json!([{"state":"idle"},{"capture_input":"next-input"},{"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    call(&mut c, "pane.nextLevel", json!({"id":pane}));
    let message = capture(&target, "next-input");
    let path = handoff::named_file(&message);
    assert!(fs::read_to_string(path)?.contains("task.md"));
    wait_delivery(&db, "next level received on target", &pane);

    script(
        &third,
        "codex",
        json!([{"state":"idle"},{"capture_input":"third-input","snapshot":{"marker":"/handoff-","to":"third-handoff"}},{"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    let moved_again = move_pane_online(&mut c, &db, &pane, &third_id)?;
    assert_eq!(moved_again["currentProfileId"], next);
    let input = capture(&third, "third-input");
    assert!(Path::new(&handoff::named_file(&input)).starts_with(third.root()));
    let handoff = capture(&third, "third-handoff");
    assert!(
        handoff.contains("Reason: Change Machine") && !handoff.contains("Original Machine offline"),
        "{handoff}"
    );
    wait_delivery(&db, "second move completed on third Machine", &pane);
    Ok(())
}

fn switch_source(core: &HcSession, c: &mut Client, extra: Value) -> Result<Value> {
    let mut steps = json!([
        {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},{"state":"working"},
        {"await_file":"task-working"},{"state":"idle"}
    ]);
    steps
        .as_array_mut()
        .unwrap()
        .extend(extra.as_array().unwrap().iter().cloned());
    steps
        .as_array_mut()
        .unwrap()
        .push(json!({"await_file":"hold"}));
    script(core, "claude", steps, 0)?;
    Ok(live_role(core, c, "claude")?.0)
}

fn manual_switch(c: &mut Client, pane: &Value, model: &str, flags: Value) -> Value {
    let target = call(
        c,
        "cliProfile.create",
        json!({"name":model,"cli":"claude","model":model,"flags":flags}),
    );
    json!({"target":{"kind":"pane","paneId":pane["id"]},"profileId":target["id"]})
}

fn pinned_profile(db: &rusqlite::Connection, pane: &Value) -> Result<Option<String>> {
    Ok(db.query_row(
        "SELECT json_extract(manual_profile,'$.id') FROM pane_launches WHERE pane=?",
        [pane["id"].as_str()],
        |r| r.get(0),
    )?)
}

fn resumed_role(core: &HcSession) -> Result<()> {
    script(
        core,
        "claude",
        json!([
            {"capture_launch":"resumed"},{"state":"idle"},{"capture_input":"continuation"},
            {"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )
}

fn blocked_switch_source(core: &HcSession, c: &mut Client) -> Result<Value> {
    let pane = switch_source(
        core,
        c,
        json!([
            {"await_file":"block-pane"},
            {"state":"blocked","kind":"permission","msg":"Continue?"}
        ]),
    )?;
    fs::write(core.root().join("block-pane"), "")?;
    Ok(wait_for(
        || call(c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "blocked",
    ))
}

#[test]
fn profile_switch_restarts_and_pins_an_unordered_role_profile() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let pane = blocked_switch_source(&core, &mut c)?;
    let input = manual_switch(&mut c, &pane, "outside", json!([]));
    resumed_role(&core)?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let generation = || {
        db.query_row(
            "SELECT launch_generation FROM pane_launches WHERE pane=?",
            [pane["id"].as_str()],
            |r| r.get::<_, i64>(0),
        )
    };
    let before = generation()?;
    let cursor = events_cursor(&core);
    call(&mut c, "cliProfile.switch", input.clone());
    launched_with(&core, "resumed", "--model", "outside");
    launched_with(
        &core,
        "resumed",
        "--resume",
        pane["currentCliSession"]["sessionId"].as_str().unwrap(),
    );
    assert!(capture(&core, "continuation").contains("Resume where you left off"));
    let updated = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["kind"] == "known",
    );
    assert_ne!(updated["terminal"], pane["terminal"]);
    assert_eq!(updated["currentProfileId"], input["profileId"]);
    assert_eq!(updated["automaticModel"], false);
    assert_eq!(
        pinned_profile(&db, &pane)?.as_deref(),
        input["profileId"].as_str()
    );
    assert_eq!(generation()?, before + 1);
    assert_eq!(
        notifications_since(&core, &cursor, &pane["id"])
            .iter()
            .filter(|e| e["reason"]["kind"] == "levelChanged")
            .count(),
        1
    );
    let events = call(&mut c, "events.resume", json!({"lastSequence":cursor}));
    let switching = json!({"kind":"switching","from":pane["currentProfileId"],"to":input["profileId"],"cause":"manual"});
    assert_eq!(
        events["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| &entry["event"])
            .filter(|event| event["kind"] == "paneStateChanged"
                && event["paneId"] == pane["id"]
                && event["state"] == switching)
            .count(),
        1,
        "publish the transition into Switching exactly once"
    );
    Ok(())
}

#[test]
fn profile_switch_rejected_stop_preserves_the_pinned_source() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "reject-switch-stop");
    let pane = blocked_switch_source(&core, &mut c)?;
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"profileId":pane["currentProfileId"]}),
    );
    let input = manual_switch(&mut c, &pane, "outside", json!(["--verbose"]));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let launch = || {
        db.query_row(
            "SELECT profile_index,delivery,launch_generation,
            (SELECT count(*) FROM terminal_stops WHERE owner=pane)
         FROM pane_launches WHERE pane=?",
            [pane["id"].as_str()],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
    };
    let before = launch()?;
    let cursor = events_cursor(&core);
    let result = c.rpc("cliProfile.switch", input);
    assert_eq!(result["error"]["message"], "hc terminal.kill: unavailable");
    let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(current["state"], pane["state"]);
    assert_eq!(current["currentProfileId"], pane["currentProfileId"]);
    assert_eq!(current["terminal"], pane["terminal"]);
    assert_eq!(current["automaticModel"], false);
    assert_eq!(
        pinned_profile(&db, &pane)?.as_deref(),
        pane["currentProfileId"].as_str()
    );
    assert_eq!(launch()?, before);
    assert!(notifications_since(&core, &cursor, &pane["id"]).is_empty());
    Ok(())
}

#[test]
fn profile_switch_failed_commit_after_stop_offers_relaunch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let pane = blocked_switch_source(&core, &mut c)?;
    let input = manual_switch(&mut c, &pane, "outside", json!(["--verbose"]));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute_batch("CREATE TRIGGER reject_launch BEFORE UPDATE OF delivery ON pane_launches WHEN NEW.delivery='pending' BEGIN SELECT RAISE(ABORT,'launch rejected'); END;")?;
    let result = c.rpc("cliProfile.switch", input);
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("launch rejected"),
        "{result}"
    );
    let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(current["state"]["activity"]["actions"], json!(["relaunch"]));
    assert_eq!(current["state"]["activity"]["reason"], "error");
    assert!(current["terminal"].is_null());
    assert_eq!(current["currentProfileId"], pane["currentProfileId"]);
    assert_eq!(current["automaticModel"], true);
    assert_eq!(pinned_profile(&db, &pane)?, None);
    db.execute_batch("DROP TRIGGER reject_launch;")?;
    call(&mut c, "pane.relaunch", json!({"id":pane["id"]}));
    Ok(())
}

#[test]
fn profile_switch_keeps_a_hot_switch_target_until_recovery_restarts_it() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "reject-switch-stop");
    let pane = switch_source(
        &core,
        &mut c,
        json!([
            {"capture_input":"switch-command"},
            {"hook":"PostModelSwitch","fields":{"to_model":"wrong","requested_model":"wrong"}}
        ]),
    )?;
    resumed_role(&core)?;
    let input = manual_switch(&mut c, &pane, "outside", json!([]));
    let result = c.rpc("cliProfile.switch", input.clone());
    assert_eq!(result["error"]["message"], "hc terminal.kill: unavailable");
    assert_eq!(capture(&core, "switch-command").trim(), "/model outside");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        pinned_profile(&db, &pane)?.as_deref(),
        input["profileId"].as_str()
    );
    let active = || {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pane_model_switches WHERE pane=?)",
            [pane["id"].as_str()],
            |r| r.get::<_, bool>(0),
        )
    };
    assert!(active()?);
    fs::write(core.root().join("proxy.sock.release"), "")?;
    launched_with(&core, "resumed", "--model", "outside");
    capture(&core, "continuation");
    let updated = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["kind"] == "known",
    );
    assert_eq!(updated["currentProfileId"], input["profileId"]);
    assert_eq!(updated["automaticModel"], false);
    assert!(!active()?);
    Ok(())
}

#[test]
fn profile_switch_between_two_unordered_profiles_keeps_the_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let mut steps = Vec::new();
    for model in ["extra", "outside"] {
        steps.extend([
            json!({"capture_input":model}),
            json!({"hook":"PreModelSwitch","fields":{"to_model":model,"requested_model":model}}),
            json!({"wait_input":true}),
            json!({"hook":"PostModelSwitch","fields":{"to_model":model,"requested_model":model}}),
            json!({"run":["sh","-ec",format!("echo '{}' | trp statusline",json!({"model":{"id":model}}))]}),
        ]);
    }
    let pane = switch_source(&core, &mut c, json!(steps))?;
    for model in ["extra", "outside"] {
        let input = manual_switch(&mut c, &pane, model, json!([]));
        c.call("cliProfile.switch", input.clone(), ROLE_LAUNCH_TIMEOUT);
        let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
        assert_eq!(current["terminal"], pane["terminal"]);
        assert_eq!(current["currentProfileId"], input["profileId"]);
        assert_eq!(current["automaticModel"], false);
        assert_eq!(capture(&core, model).trim(), format!("/model {model}"));
    }
    Ok(())
}

#[test]
fn profile_switch_second_manual_codex_selection_supersedes_pending_hook() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("codex.json"),json!({"only_model":"level-codex","steps":[
        {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},{"state":"working"},
        {"await_file":"task-working"},{"state":"idle"},
        {"capture_input":"first"},{"run":["echo","Model changed to first for this session only"]},
        {"capture_input":"second"},{"run":["echo","Model changed to second for this session only"]},
        {"await_file":"hold"}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (pane, _) = live_role(&core, &mut c, "codex")?;
    for model in ["first", "second"] {
        let target = call(
            &mut c,
            "cliProfile.create",
            json!({"name":model,"cli":"codex","model":model,"flags":[]}),
        );
        c.call(
            "cliProfile.switch",
            json!({"target":{"kind":"pane","paneId":pane["id"]},"profileId":target["id"]}),
            ROLE_LAUNCH_TIMEOUT,
        );
        let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
        assert_eq!(current["terminal"], pane["terminal"]);
        assert_eq!(current["currentProfileId"], target["id"]);
        assert_eq!(capture(&core, model).trim(), format!("/model {model}"));
    }
    Ok(())
}

fn switch_codex_before_hook(method: &str, model: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("codex.json"),json!({"only_model":"level-codex","steps":[
        {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},{"state":"working"},
        {"await_file":"task-working"},{"state":"idle"},
        {"capture_input":"outside"},{"run":["echo","Model changed to outside for this session only"]},
        {"capture_input":"back"},{"run":["echo",format!("Model changed to {model} medium for this session only")]},
        {"await_file":"hold"}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (pane, second) = live_role(&core, &mut c, "codex")?;
    let target = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"outside","cli":"codex","model":"outside","flags":[]}),
    );
    c.call(
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"profileId":target["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let pending = || {
        db.query_row(
            "SELECT target FROM pane_model_switches WHERE pane=? AND hook_after IS NOT NULL",
            [pane["id"].as_str()],
            |row| row.get::<_, String>(0),
        )
    };
    assert_eq!(pending()?, target["id"]);
    let current = c.call(method, json!({"id":pane["id"]}), ROLE_LAUNCH_TIMEOUT);
    assert_eq!(current["terminal"], pane["terminal"]);
    assert_eq!(current["state"]["kind"], "known");
    assert_eq!(
        capture(&core, "back").trim(),
        format!("/model {model} --reasoning=medium")
    );
    if method == "pane.resumeAutomatic" {
        assert_eq!(current["currentProfileId"], pane["currentProfileId"]);
        assert_eq!(current["automaticModel"], true);
        assert_eq!(pinned_profile(&db, &pane)?, None);
    } else {
        assert_eq!(current["currentProfileId"], second["id"]);
    }
    assert_eq!(pending()?, current["currentProfileId"]);
    Ok(())
}

#[test]
fn profile_switch_next_level_uses_frozen_order_after_unordered_profile() -> Result<()> {
    switch_codex_before_hook("pane.nextLevel", "target-model")
}

#[test]
fn profile_switch_resume_automatic_supersedes_pending_codex_hook() -> Result<()> {
    switch_codex_before_hook("pane.resumeAutomatic", "level-codex")
}

#[test]
fn profile_switch_retry_keeps_live_automatic_source_unpinned() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let pane = switch_source(&core, &mut c, json!([]))?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let progress = json!({"sourceMachineId":pane["machineId"],"targetMachineId":pane["machineId"],
        "targetProfileId":pane["currentProfileId"],"stage":"syncRepository","pauseReason":"offline"});
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.transferProgress',json(?)) WHERE id=?",
        rusqlite::params![progress.to_string(), pane["id"].as_str()],
    )?;
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":pane["id"]},"profileId":pane["currentProfileId"]}),
    );
    let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(current["automaticModel"], true);
    assert_eq!(pinned_profile(&db, &pane)?, None);
    assert!(current["transferProgress"].is_null());
    assert_eq!(current["terminal"], pane["terminal"]);
    Ok(())
}

#[test]
fn profile_switch_recovers_unpinned_unordered_orphan_and_relaunches() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let pane = switch_source(&core, &mut c, json!([]))?;
    let target = manual_switch(&mut c, &pane, "orphan", json!(["--verbose"]))["profileId"].clone();
    drop(c);
    drop(server);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let id = pane["id"].as_str().unwrap();
    let switching =
        json!({"kind":"switching","from":pane["currentProfileId"],"to":target,"cause":"manual"});
    db.execute("UPDATE runtime_entities SET value=json_set(value,'$.state',json(?),'$.currentProfileId',?,'$.automaticModel',json('true')) WHERE id=?",
        rusqlite::params![switching.to_string(),target.as_str(),id])?;
    db.execute("UPDATE pane_launches SET profile_index=2,manual_profile=NULL,delivery='complete' WHERE pane=?", [id])?;
    let (_server, mut c) = control(&core);
    let recovered = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(recovered["state"]["activity"]["reason"], "error");
    assert_eq!(
        recovered["state"]["activity"]["actions"],
        json!(["relaunch"])
    );
    assert_eq!(recovered["automaticModel"], false);
    assert_eq!(pinned_profile(&db, &pane)?.as_deref(), target.as_str());
    script(
        &core,
        "claude",
        json!([{"capture_launch":"relaunched"},{"state":"idle"},{"hook":"SessionStart"},
        {"capture_input":"orphan-task"},{"state":"working"},{"await_file":"hold"}]),
        0,
    )?;
    call(&mut c, "pane.relaunch", json!({"id":id}));
    launched_with(&core, "relaunched", "--model", "orphan");
    add_panes::wait_delivery(&db, "recovered orphan delivery", &pane["id"]);
    let current = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(current["currentProfileId"], target);
    assert_eq!(current["automaticModel"], false);
    assert!(current["terminal"].is_object());
    assert_ne!(current["terminal"], pane["terminal"]);
    assert_eq!(current["state"]["kind"], "known");
    Ok(())
}
