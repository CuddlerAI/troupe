use super::*;
use std::os::unix::fs::PermissionsExt;

fn roots(c: &mut Client, session: &Value) -> Value {
    call(c, "explorer.roots", json!({"sessionId":session["id"]}))
}

fn project_root(core: &HcSession) -> Value {
    json!({
        "id":"project","kind":"project","label":"sample","path":core.root().join("repo"),
        "machineId":core_id(core),"branch":"integration","available":true
    })
}

fn check_file(c: &mut Client, session: &Value, root_id: Option<&str>, contents: &str) {
    let mut input = json!({"sessionId": session["id"]});
    if let Some(id) = root_id {
        input["rootId"] = json!(id);
    }
    let root = root_id.unwrap_or("project");
    let mut list = input.clone();
    list["path"] = json!("nested");
    assert_eq!(
        call(c, "explorer.list", list),
        json!({"rootId":root,"path":"nested","truncated":false,"entries":[{
            "name":"note.md","path":"nested/note.md","kind":"file",
            "sizeBytes":contents.len(),"hidden":false
        }]})
    );
    let mut search = input.clone();
    search["query"] = json!("NOTE.MD");
    search["mode"] = json!("names");
    assert_eq!(
        call(c, "explorer.search", search.clone()),
        json!({"rootId":root,"mode":"names","query":"NOTE.MD","files":[
            {"path":"nested/note.md","kind":"file"}
        ],"matches":[],"truncated":false})
    );
    search["query"] = json!("-FOO");
    search["mode"] = json!("contents");
    assert_eq!(
        call(c, "explorer.search", search),
        json!({"rootId":root,"mode":"contents","query":"-FOO","files":[],"matches":[{
            "path":"nested/note.md","line":2,"column":3,"text":"éΩ-foo"
        }],"truncated":false})
    );
    input["path"] = json!("nested/note.md");
    assert_eq!(
        call(c, "explorer.readFile", input),
        json!({"rootId":root,"path":"nested/note.md","sizeBytes":contents.len(),
            "binary":false,"truncated":false,"content":contents})
    );
}

#[test]
fn draft_explorer_uses_the_local_project_and_propagates_path_faults() -> Result<()> {
    let local = HcSession::start()?;
    install(&local)?;
    let contents = "local\néΩ-foo\n";
    let repo = role_repo(&local, &[("nested/note.md", contents)])?;
    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &local, "", json!([]));
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"draft"}),
    );
    let expected = json!({"defaultRootId":"project","roots":[project_root(&local)]});
    assert_eq!(roots(&mut c, &session), expected);
    check_file(&mut c, &session, None, contents);

    std::os::unix::fs::symlink(local.root(), repo.join("outside"))?;
    for (method, path, code) in [
        ("explorer.list", "../nested", -32602),
        ("explorer.list", "outside", -32602),
        ("explorer.readFile", "outside/codex.json", -32602),
        ("explorer.readFile", "nested", -32602),
        ("explorer.readFile", "missing.md", -32004),
    ] {
        let reply = c.rpc(method, json!({"sessionId":session["id"],"path":path}));
        assert_eq!(reply["error"]["code"], code, "{method} {path}: {reply}");
        assert!(!reply["error"]["message"].as_str().unwrap().is_empty());
    }
    let missing = c.rpc("explorer.roots", json!({"sessionId":"session:absent"}));
    assert_eq!(missing["error"]["code"], -32004, "{missing}");

    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.execute(
            "DELETE FROM session_locations WHERE id=?",
            [session["id"].as_str()]
        )?,
        1
    );
    assert_eq!(roots(&mut c, &session), expected);
    let connecting = "machine:connecting-explorer";
    add_panes::insert_ssh_machine(&db, connecting, "connecting-explorer")?;
    db.execute(
        "UPDATE ssh_machines SET machine=json_set(machine,'$.hcMachineId',NULL,'$.connection','connecting') WHERE id=?",
        [connecting],
    )?;
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    config["primaryMachineId"] = json!(connecting);
    config["repositories"] = json!([{"machineId":connecting,"path":repo}]);
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let mut unavailable = expected.clone();
    unavailable["roots"][0]["machineId"] = json!(connecting);
    unavailable["roots"][0]["available"] = json!(false);
    assert_eq!(
        roots(&mut c, &session),
        unavailable,
        "explorer.roots must mark Machines without hcMachineId or core route as available: false"
    );
    let error = c.rpc("explorer.list", json!({"sessionId":session["id"]}))["error"].clone();
    assert_eq!(
        error["code"], -32603,
        "Return a Fault for missing Machine identity: {error}"
    );
    let reason = error["message"].as_str().unwrap_or_default();
    assert!(
        reason.contains("Connect the Machine") || reason.contains("identity"),
        "Explain missing connection or hc identity for unroutable Machine: {error}"
    );
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.managerId','manager:retired') WHERE kind='session' AND id=?",
        [session["id"].as_str()],
    )?;
    assert_eq!(
        roots(&mut c, &session),
        json!({"defaultRootId":null,"roots":[]})
    );
    Ok(())
}

#[test]
fn bound_explorer_switches_to_remote_writer_git_worktrees_and_retries_after_disconnect()
-> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let route = local.add_remote("explorer-worker", &remote)?;
    install(&local)?;
    install(&remote)?;
    let baseline = "primary baseline\n";
    role_repo(&local, &[("nested/note.md", baseline)])?;
    let contents = "remote\néΩ-foo\n";
    let repo = role_repo(&remote, &[("nested/note.md", contents)])?;
    let bin = remote.root().join("bin/trp");
    fs::rename(&bin, remote.root().join("bin/real-trp"))?;
    fs::write(
        &bin,
        r#"#!/bin/sh
if [ "$1" = explorer ]; then
    echo invoked >> "$HOME/explorer-calls"
    if [ -f "$HOME/explorer-reply" ]; then exec cat "$HOME/explorer-reply"; fi
fi
exec "$HOME/bin/real-trp" "$@"
"#,
    )?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755))?;

    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &local, "", json!([]));
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let machine = core_id(&remote);
    let worktrees = remote.root().join("worktrees");
    let mut config = project["config"].clone();
    config["worktreeRoot"] = json!(worktrees);
    config["repositories"]
        .as_array_mut()
        .unwrap()
        .push(json!({"machineId":machine,"path":repo}));
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"browse"}),
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"browse","primaryMachineId":machine}),
    );
    let ready = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |row| row["activity"]["kind"] != "working",
    );
    assert_eq!(ready["activity"]["kind"], "idle", "{ready}");

    let number = session["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    let mut expected = vec![project_root(&remote)];
    for agent in ["rd", "rd2"] {
        let path = worktrees.join(format!("{agent}-{number}-browse"));
        let branch = format!("troupe/{agent}/{number}-browse");
        assert_eq!(git(&path, &["branch", "--show-current"]).trim(), branch);
        assert_eq!(fs::read_to_string(path.join("nested/note.md"))?, baseline);
        expected.push(
            json!({"id":format!("agent:{agent}"),"label":agent,"kind":"agent",
            "path":path,"branch":branch,"machineId":machine,"available":true}),
        );
        fs::write(path.join("nested/note.md"), format!("{agent}\néΩ-foo\n"))?;
    }
    assert_eq!(
        roots(&mut c, &session),
        json!({"defaultRootId":"project","roots":expected})
    );
    check_file(&mut c, &session, None, contents);
    for agent in ["rd", "rd2"] {
        check_file(
            &mut c,
            &session,
            Some(&format!("agent:{agent}")),
            &format!("{agent}\néΩ-foo\n"),
        );
    }
    assert!(
        fs::read_to_string(remote.root().join("explorer-calls"))?
            .lines()
            .count()
            >= 12
    );
    check_invalid_replies(&mut c, &session, &remote)?;

    let large = "x".repeat(128 * 1024 + 1);
    fs::write(repo.join("large.txt"), &large)?;
    let input = json!({"sessionId":session["id"],"path":"large.txt"});
    let preview = call(&mut c, "explorer.readFile", input.clone());
    assert_eq!(preview["truncated"], true);
    assert_eq!(preview["content"].as_str().unwrap().len(), 128 * 1024);
    drop(route);
    let error = c.rpc("explorer.readFile", input.clone())["error"].clone();
    let message = error["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("offline")
            || message.contains("disconnected")
            || message.contains("Connect the Machine"),
        "{error}"
    );
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, &machine, "explorer-worker")?;
    add_panes::set_ssh_machine_connection(&db, &machine, "offline")?;
    for root in &mut expected {
        root["available"] = json!(false);
    }
    assert_eq!(
        roots(&mut c, &session),
        json!({"defaultRootId":"project","roots":expected})
    );
    let _route = local.add_remote("explorer-worker", &remote)?;
    add_panes::set_ssh_machine_connection(&db, &machine, "online")?;
    let retried = wait_for(
        || c.rpc("explorer.readFile", input.clone()),
        |reply| reply.get("result").is_some(),
    );
    assert_eq!(retried["result"], preview);

    check_saved_worktree_roots(&mut c, &db, &session, &wt, project_root(&remote))?;
    Ok(())
}

fn check_invalid_replies(c: &mut Client, session: &Value, remote: &HcSession) -> Result<()> {
    let reply_file = remote.root().join("explorer-reply");
    let list = json!({"sessionId": session["id"]});
    let search = json!({"sessionId":session["id"],"mode":"names","query":"note"});
    let read = json!({"sessionId":session["id"],"path":"nested/note.md"});
    let detail = "unsupported peer error";
    for (method, input, wire) in [
        (
            "explorer.list",
            &list,
            json!({"Ok":{"rootId":"project","path":"","entries":{},"truncated":false}}),
        ),
        (
            "explorer.search",
            &search,
            json!({"Ok":{"rootId":"project","mode":"names","query":"note","matches":[],"truncated":false}}),
        ),
        (
            "explorer.readFile",
            &read,
            json!({"Ok":{"rootId":"project","path":"nested/note.md","sizeBytes":1,"binary":false,"truncated":false,"content":[]}}),
        ),
        (
            "explorer.list",
            &list,
            json!({"Err":{"code":"futureError","message":detail}}),
        ),
        (
            "explorer.list",
            &list,
            json!({"Err":{"code":13007,"message":detail}}),
        ),
    ] {
        fs::write(&reply_file, serde_json::to_vec(&wire)?)?;
        let reply = c.rpc(method, input.clone());
        assert_eq!(
            reply["error"]["code"], -32603,
            "Validate typed peer response for {method} and map unknown errors to parsing Fault: {wire} {reply}"
        );
        let reason = reply["error"]["message"].as_str().unwrap_or_default();
        assert!(
            reason.contains("Invalid Explorer result") && !reason.contains(detail),
            "Report invalid {method} peer response without leaking unknown errors: {reply}"
        );
    }
    let reason = "Target Machine lacks read permission";
    fs::write(
        &reply_file,
        serde_json::to_vec(&json!({"Err":{"code":"internal","message":reason}}))?,
    )?;
    let error = c.rpc("explorer.readFile", read)["error"].clone();
    assert_eq!(
        error,
        json!({"code":-32603,"message":reason}),
        "Map known internal peer error to -32603 and preserve cause"
    );
    fs::remove_file(reply_file)?;
    Ok(())
}

fn check_saved_worktree_roots(
    c: &mut Client,
    db: &rusqlite::Connection,
    session: &Value,
    wt: &Value,
    project: Value,
) -> Result<()> {
    let panes = call(c, "pane.list", json!({}));
    let first = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "rd")
        .unwrap();
    c.call(
        "pane.close",
        json!({"id":first["id"],"confirmWorking":true}),
        ROLE_LAUNCH_TIMEOUT,
    );
    let id = wt["id"].as_str().unwrap();
    db.execute(
        "UPDATE preparations SET plan=json_insert(plan,'$.agents[#]','rd') WHERE id=?",
        [id],
    )?;
    let visible = roots(c, session);
    let ids: Vec<_> = visible["roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["project", "agent:rd2", "agent:rd"]);

    db.execute(
        "UPDATE preparations SET plan=json_set(plan,'$.plain_directory',json('true')) WHERE id=?",
        [id],
    )?;
    let mut plain = project.clone();
    plain["branch"] = Value::Null;
    assert_eq!(
        roots(c, session),
        json!({"defaultRootId":"project","roots":[plain]})
    );
    db.execute(
        "UPDATE preparations SET plan=json_set(plan,'$.plain_directory',json('false')) WHERE id=?",
        [id],
    )?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.phase','archived') WHERE kind='session' AND id=?",
        [session["id"].as_str()],
    )?;
    assert_eq!(
        roots(c, session),
        json!({"defaultRootId":"project","roots":[project]})
    );
    Ok(())
}

#[test]
fn multi_machine_explorer_routes_each_root_and_degrades_only_offline_machine() -> Result<()> {
    let primary = HcSession::start()?;
    let worker_a = HcSession::start()?;
    let worker_b = HcSession::start()?;
    let route_a = primary.add_remote("worker-a", &worker_a)?;
    let _route_b = primary.add_remote("worker-b", &worker_b)?;
    install(&primary)?;
    install(&worker_a)?;
    install(&worker_b)?;

    let primary_contents = "primary\néΩ-foo\n";
    let worker_a_contents = "worker-a\néΩ-foo\n";
    let worker_b_contents = "worker-b\néΩ-foo\n";
    role_repo(&primary, &[("nested/note.md", primary_contents)])?;
    let repo_b = role_repo(&worker_b, &[("nested/note.md", worker_b_contents)])?;

    let (_server, mut c) = control(&primary);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let primary_machine = core_id(&primary);
    let machine_a = core_id(&worker_a);
    let machine_b = core_id(&worker_b);
    add_panes::insert_ssh_machine(&db, &machine_a, "worker-a")?;
    add_panes::insert_ssh_machine(&db, &machine_b, "worker-b")?;

    let manager = setup(&mut c, &primary, "", json!([]));
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "multi-explorer"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session["id"], "name": "multi", "primaryMachineId": machine_a}),
    );
    let ready = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id": wt["id"]})),
        |row| row["activity"]["kind"] != "working",
    );
    assert_eq!(ready["activity"]["kind"], "idle", "{ready}");

    let panes = call(&mut c, "pane.list", json!({}));
    let pane_a = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "rd")
        .unwrap();
    let pane_b = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "rd2")
        .unwrap();
    let number = session["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    let checkout_a: String = db.query_row(
        "SELECT directory FROM pane_machine_checkouts WHERE worktree=? AND pane=?",
        rusqlite::params![wt["id"].as_str(), pane_a["id"].as_str()],
        |row| row.get(0),
    )?;
    fs::write(
        Path::new(&checkout_a).join("nested/note.md"),
        worker_a_contents,
    )?;

    let checkout_b = worker_b
        .root()
        .join("worktrees")
        .join(format!("rd2-{number}-multi"));
    let branch_b = format!("troupe/rd2/{number}-multi");
    fs::create_dir_all(checkout_b.parent().unwrap())?;
    git(
        &repo_b,
        &[
            "worktree",
            "add",
            "-b",
            &branch_b,
            checkout_b.to_str().unwrap(),
            "HEAD",
        ],
    );
    fs::write(checkout_b.join("nested/note.md"), worker_b_contents)?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.machineId',?) WHERE kind='pane' AND id=?",
        rusqlite::params![machine_b, pane_b["id"].as_str()],
    )?;
    db.execute(
        "DELETE FROM pane_machine_checkouts WHERE worktree=? AND pane=?",
        rusqlite::params![wt["id"].as_str(), pane_b["id"].as_str()],
    )?;
    db.execute(
        "INSERT INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch) VALUES(?,?,?,?,?,?)",
        rusqlite::params![
            wt["id"].as_str(),
            pane_b["id"].as_str(),
            machine_b,
            repo_b.to_str().unwrap(),
            checkout_b.to_str().unwrap(),
            branch_b
        ],
    )?;

    let initial = roots(&mut c, &session);
    assert_eq!(initial["defaultRootId"], "project", "{initial}");
    let items = initial["roots"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{initial}");
    let find = |rows: &[Value], id: &str| {
        rows.iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| panic!("missing {id} in {rows:?}"))
            .clone()
    };
    assert_eq!(find(items, "project")["machineId"], primary_machine);
    assert_eq!(find(items, "project")["available"], true);
    assert_eq!(find(items, "agent:rd")["machineId"], machine_a);
    assert_eq!(find(items, "agent:rd")["available"], true);
    assert_eq!(find(items, "agent:rd2")["machineId"], machine_b);
    assert_eq!(find(items, "agent:rd2")["available"], true);

    check_file(&mut c, &session, Some("project"), primary_contents);
    check_file(&mut c, &session, Some("agent:rd"), worker_a_contents);
    check_file(&mut c, &session, Some("agent:rd2"), worker_b_contents);

    drop(route_a);
    let degraded = roots(&mut c, &session);
    assert_eq!(degraded["defaultRootId"], "project", "{degraded}");
    let degraded_items = degraded["roots"].as_array().unwrap();
    assert_eq!(find(degraded_items, "project")["available"], true);
    assert_eq!(find(degraded_items, "agent:rd")["available"], false);
    assert_eq!(find(degraded_items, "agent:rd2")["available"], true);

    check_file(&mut c, &session, Some("project"), primary_contents);
    check_file(&mut c, &session, Some("agent:rd2"), worker_b_contents);
    let offline_reply = c.rpc(
        "explorer.readFile",
        json!({"sessionId": session["id"], "rootId": "agent:rd", "path": "nested/note.md"}),
    );
    assert_eq!(offline_reply["error"]["code"], -32603, "{offline_reply}");
    Ok(())
}
