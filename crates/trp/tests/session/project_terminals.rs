use super::*;

fn snapshot(core: &HcSession) -> Value {
    let mut reader = Client::connect(&core.root().join("data"));
    reader.handshake("reader", None);
    call(&mut reader, "events.resume", json!({}))["snapshot"]["projectTerminals"].clone()
}

fn address(row: &Value) -> &str {
    row["terminal"]["hcTerminalId"].as_str().unwrap()
}

fn label(row: &Value) -> String {
    format!("troupe-project-terminal={}", row["id"].as_str().unwrap())
}

fn event_count(db: &rusqlite::Connection) -> i64 {
    db.query_row(
        "SELECT count(*) FROM events WHERE json_extract(event,'$.change.entity.resource')='projectTerminal'
         OR json_extract(event,'$.change.key.resource')='projectTerminal'",
        [], |row| row.get(0),
    ).unwrap()
}

#[test]
fn restart_switches_machine_and_rejects_unavailable_roots_without_side_effects() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let route = local.add_remote("worker", &remote)?;
    install(&local)?;
    install(&remote)?;
    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &local, "", json!([]));
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let input = json!({"projectId":project["id"]});
    let machine = core_id(&remote);
    let repo = role_repo(&remote, &[])?;
    let mut config = project["config"].clone();
    config["repositories"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({"machineId":machine,"path":repo}));
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let roots = call(&mut c, "projectTerminal.roots", input.clone());
    let primary = format!("project:{}", core_id(&local));
    let secondary = format!("project:{machine}");
    assert_eq!(roots["defaultRootId"], primary);
    assert_eq!(roots["roots"][0]["id"], primary);
    assert_eq!(roots["roots"][1]["id"], secondary);
    assert_eq!(roots["roots"][1]["available"], true);
    assert_eq!(roots["roots"][1]["path"], json!(repo));
    let first = call(&mut c, "projectTerminal.create", input.clone());
    assert_eq!(first["name"], "shell 1");
    assert_eq!(first["rootId"], primary);
    let id = json!({"id":first["id"]});
    let switch = json!({"id":first["id"],"rootId":secondary});
    let second = call(&mut c, "projectTerminal.restart", switch.clone());
    assert_eq!(second["cwd"], json!(repo));
    assert_eq!(second["machineId"], machine);
    assert!(address(&second).starts_with("worker/"));
    let third = call(&mut c, "projectTerminal.restart", id.clone());
    assert_eq!(third["createdAt"], first["createdAt"]);
    assert_eq!(third["cwd"], second["cwd"]);
    assert_ne!(address(&third), address(&second));
    assert_eq!(archive::terminals(&local, &label(&first))?.len(), 1);
    let current = call(
        &mut c,
        "projectTerminal.restart",
        json!({"id":first["id"],"rootId":primary}),
    );
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let count = event_count(&db);
    drop(route);
    let roots = call(&mut c, "projectTerminal.roots", input.clone());
    assert_eq!(roots["roots"][0]["available"], true);
    assert_eq!(roots["roots"][1]["available"], false);
    for root in [
        secondary.as_str(),
        "agent:rd",
        "/tmp",
        "project:machine:unregistered",
    ] {
        for (method, params) in [
            (
                "projectTerminal.create",
                json!({"projectId":project["id"],"rootId":root}),
            ),
            (
                "projectTerminal.restart",
                json!({"id":first["id"],"rootId":root}),
            ),
        ] {
            let reply = c.rpc(method, params);
            assert_eq!(reply["error"]["code"], -32602, "{reply}");
        }
    }
    assert_eq!(event_count(&db), count);
    assert_eq!(snapshot(&local), json!([current]));
    let live = add_panes::hc_get(&local, address(&current));
    assert_eq!(live["state"], "live");
    assert_eq!(live["labels"]["troupe-project"], project["id"]);
    assert_eq!(live["labels"]["troupe-project-terminal"], first["id"]);
    assert_eq!(call(&mut c, "projectTerminal.close", id), Value::Null);
    assert!(archive::terminals(&local, &label(&first))?.is_empty());
    assert_eq!(event_count(&db), count + 1);
    assert_eq!(snapshot(&local), json!([]));
    Ok(())
}

#[test]
fn project_close_reclaims_the_next_terminal_after_a_disconnected_kill() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "disconnect-first-project-kill");
    let manager = setup(&mut c, &core, "", json!([]));
    let input = json!({"projectId":manager["projectId"]});
    let first = call(&mut c, "projectTerminal.create", input.clone());
    let second = call(&mut c, "projectTerminal.create", input);
    fs::write(
        core.root().join("proxy.sock.arm"),
        format!("{}\n{}", address(&first), address(&second)),
    )?;
    call(&mut c, "project.close", json!({"id":manager["projectId"]}));
    let trace = fs::read_to_string(core.root().join("proxy.sock.trace"))?;
    let mut events = trace.lines();
    let failed = events
        .next()
        .unwrap()
        .strip_prefix("terminal.kill ")
        .unwrap();
    let healthy = if failed == address(&first) {
        &second
    } else {
        &first
    };
    let addr = address(healthy);
    assert_eq!(
        events.collect::<Vec<_>>(),
        [
            format!("terminal.kill {addr}"),
            format!("terminal.rm {addr}")
        ],
        "stop_all must use a fresh hc connection after a disconnected kill"
    );
    assert!(archive::terminals(&core, &label(healthy))?.is_empty());
    assert_eq!(snapshot(&core), json!([]));
    Ok(())
}

#[test]
fn project_lock_enforces_limit_and_close_reopen_delete_reclaim_all_shells() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let input = json!({"projectId":manager["projectId"]});
    let project = json!({"id":manager["projectId"]});
    let tag = format!("troupe-project={}", manager["projectId"].as_str().unwrap());
    for name in [" ", "line\nbreak", &"Ω".repeat(33)] {
        let reply = c.rpc(
            "projectTerminal.create",
            json!({"projectId":manager["projectId"],"name":name}),
        );
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    for i in 1..=7 {
        let shell = call(&mut c, "projectTerminal.create", input.clone());
        assert_eq!(shell["name"], format!("shell {i}"));
    }
    let mut other = Client::connect(&core.root().join("data"));
    other.handshake("other", None);
    c.send("projectTerminal.create", input.clone());
    let replies = [
        other.rpc("projectTerminal.create", input.clone()),
        c.receive(),
    ];
    assert_eq!(
        replies
            .iter()
            .filter(|r| r["result"]["name"] == "shell 8")
            .count(),
        1,
        "{replies:?}"
    );
    assert!(
        replies.iter().any(|r| r["error"]["code"] == -32602
            && r["error"]["message"].as_str().unwrap().contains('8'))
    );
    assert_eq!(archive::terminals(&core, &tag)?.len(), 8);
    call(&mut c, "project.close", project.clone());
    assert_eq!(snapshot(&core), json!([]));
    assert!(archive::terminals(&core, &tag)?.is_empty());
    assert_eq!(
        c.rpc("projectTerminal.create", input.clone())["error"]["code"],
        -32602
    );
    call(&mut c, "project.reopen", project.clone());
    let shell = call(&mut c, "projectTerminal.create", input);
    assert_eq!(shell["name"], "shell 1");
    let exited = call(
        &mut c,
        "projectTerminal.create",
        json!({"projectId":manager["projectId"],"name":"Ω".repeat(32)}),
    );
    assert!(
        core.hc()
            .args(["kill", address(&exited)])
            .output()?
            .status
            .success()
    );
    call(&mut c, "projectTerminal.close", json!({"id":exited["id"]}));
    assert_eq!(snapshot(&core), json!([shell]));
    call(&mut c, "project.delete", project);
    assert!(archive::terminals(&core, &tag)?.is_empty());
    assert_eq!(snapshot(&core), json!([]));
    Ok(())
}

#[test]
fn rolled_back_events_leave_only_the_original_live_shell() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let input = json!({"projectId":manager["projectId"],"name":"build"});
    let first = call(&mut c, "projectTerminal.create", input.clone());
    assert_eq!(first["name"], "build");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let count = event_count(&db);
    db.execute_batch(
        "CREATE TRIGGER reject_terminal BEFORE INSERT ON events
        WHEN json_extract(NEW.event,'$.change.entity.resource')='projectTerminal'
        OR json_extract(NEW.event,'$.change.key.resource')='projectTerminal'
        BEGIN SELECT RAISE(ABORT,'reject terminal event'); END",
    )?;
    for (method, params) in [
        (
            "projectTerminal.create",
            json!({"projectId":manager["projectId"]}),
        ),
        ("projectTerminal.restart", json!({"id":first["id"]})),
        ("project.close", json!({"id":manager["projectId"]})),
    ] {
        let error = c.rpc(method, params)["error"].clone();
        assert_eq!(error["code"], -32603, "{method}: {error}");
        assert_eq!(snapshot(&core), json!([first]));
        assert_eq!(event_count(&db), count);
        assert_eq!(
            archive::terminals(
                &core,
                &format!("troupe-project={}", manager["projectId"].as_str().unwrap())
            )?
            .len(),
            1
        );
        assert_eq!(add_panes::hc_get(&core, address(&first))["state"], "live");
    }
    assert_ne!(
        call(&mut c, "project.get", json!({"id":manager["projectId"]}))["closed"],
        true
    );
    Ok(())
}

#[test]
fn reconcile_after_control_restart_only_reports_the_unowned_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let shell = call(
        &mut c,
        "projectTerminal.create",
        json!({"projectId":manager["projectId"]}),
    );
    drop(c);
    drop(server);
    let orphan: Value = serde_json::from_slice(
        &core
            .hc()
            .args(["run", "--bg", "--", "sleep", "60"])
            .output()?
            .stdout,
    )?;
    let (_server, mut c) = control(&core);
    let rows = wait_for(
        || call(&mut c, "terminal.unrecognized", json!({})),
        |rows| {
            rows.as_array()
                .unwrap()
                .iter()
                .any(|r| r["terminal"]["hcTerminalId"] == orphan["address"])
        },
    );
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    assert_eq!(snapshot(&core), json!([shell]));
    Ok(())
}

#[test]
fn worktree_roots_are_session_scoped_but_shells_survive_archival() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"await_file":"never"}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"browse"}),
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"browse"}),
    );
    let ready = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |row| row["activity"]["kind"] != "working",
    );
    assert_eq!(ready["activity"]["kind"], "idle", "{ready}");
    let input = json!({"projectId":manager["projectId"],"sessionId":session["id"]});
    let roots = call(&mut c, "projectTerminal.roots", input.clone());
    assert_eq!(roots["roots"][1]["id"], "agent:rd");
    assert_eq!(roots["roots"][1]["kind"], "worktree");
    assert_eq!(roots["roots"][2]["id"], "agent:rd2");
    let other = call(
        &mut c,
        "project.create",
        json!({"name":"other","primaryMachineId":core_id(&core),"repositories":[{"machineId":core_id(&core),"path":core.root()}]}),
    );
    let mut create = json!({"projectId":other["id"],"sessionId":session["id"],"rootId":"agent:rd"});
    assert_eq!(
        c.rpc("projectTerminal.create", create.clone())["error"]["code"],
        -32602
    );
    create["projectId"] = manager["projectId"].clone();
    let shell = call(&mut c, "projectTerminal.create", create.clone());
    assert_eq!(shell["cwd"], roots["roots"][1]["path"]);
    assert_eq!(shell["branch"], roots["roots"][1]["branch"]);
    let panes = call(&mut c, "pane.list", json!({}));
    let rd = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "rd")
        .unwrap();
    c.call(
        "pane.close",
        json!({"id":rd["id"],"confirmWorking":true}),
        ROLE_LAUNCH_TIMEOUT,
    );
    let sorted = call(&mut c, "projectTerminal.roots", input.clone());
    assert_eq!(sorted["roots"][1]["id"], "agent:rd2");
    assert_eq!(sorted["roots"][2]["id"], "agent:rd");
    for method in ["project.close", "project.delete"] {
        assert_eq!(
            c.rpc(method, json!({"id":manager["projectId"]}))["error"]["code"],
            -32602
        );
        assert_eq!(add_panes::hc_get(&core, address(&shell))["state"], "live");
    }
    archive::authorize_abandon(&core, &mut c, &session)?;
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    let progress = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]}))["archiveProgress"].clone(),
        |p| p["status"] != "running",
    );
    assert_eq!(progress["status"], "completed", "{progress}");
    assert_eq!(
        call(&mut c, "projectTerminal.roots", input)["roots"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        c.rpc("projectTerminal.create", create)["error"]["code"],
        -32602
    );
    assert_eq!(snapshot(&core), json!([shell]));
    assert_eq!(add_panes::hc_get(&core, address(&shell))["state"], "live");
    Ok(())
}

#[test]
fn primary_offline_by_alias_never_falls_back_to_an_online_secondary() -> Result<()> {
    let core = HcSession::start()?;
    let remote = HcSession::start()?;
    let route = core.add_remote("worker", &remote)?;
    install(&core)?;
    install(&remote)?;
    let (_server, mut c) = control(&core);
    let primary = core_id(&remote);
    let local = core_id(&core);
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name":"alias", "primaryMachineId":primary,
            "repositories":[{"machineId":local,"path":core.root()},{"machineId":primary,"path":remote.root()}]
        }),
    );
    let input = json!({"projectId":project["id"]});
    let shell = call(&mut c, "projectTerminal.create", input.clone());
    assert_eq!(shell["machineId"], primary);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, "machine:registered", "worker")?;
    db.execute("UPDATE ssh_machines SET machine=json_set(machine,'$.hcMachineId',?,'$.connection','offline') WHERE id='machine:registered'",
        [primary.trim_start_matches("machine:")])?;
    let roots = call(&mut c, "projectTerminal.roots", input.clone());
    assert_eq!(roots["defaultRootId"], format!("project:{primary}"));
    assert_eq!(roots["roots"][0]["available"], false);
    assert_eq!(roots["roots"][1]["available"], true);
    assert_eq!(
        c.rpc("projectTerminal.create", input)["error"]["code"],
        -32602
    );
    assert_eq!(snapshot(&core), json!([shell]));
    drop(route);
    call(&mut c, "projectTerminal.close", json!({"id":shell["id"]}));
    assert_eq!(snapshot(&core), json!([]));
    Ok(())
}

#[test]
fn failed_launch_does_not_replace_the_running_shell() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let input = json!({"projectId":manager["projectId"]});
    let first = call(&mut c, "projectTerminal.create", input.clone());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let count = event_count(&db);
    fs::rename(core.root().join("repo"), core.root().join("moved"))?;
    let reply = c.rpc("projectTerminal.restart", json!({"id":first["id"]}));
    assert_eq!(reply["error"]["code"], -32603, "{reply}");
    assert_eq!(event_count(&db), count);
    assert_eq!(snapshot(&core), json!([first]));
    assert_eq!(archive::terminals(&core, &label(&first))?.len(), 1);
    assert_eq!(add_panes::hc_get(&core, address(&first))["state"], "live");
    Ok(())
}
