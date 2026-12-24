use super::*;
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

fn roots(c: &mut Client, session: &Value) -> Value {
    call(c, "explorer.roots", json!({"sessionId":session["id"]}))
}

fn project_root(core: &HcSession) -> Value {
    json!({
        "id":"project","kind":"project","label":"sample","path":core.root().join("repo"),
        "machineId":core_id(core),"branch":"integration","available":true
    })
}

fn session_dir_from_db(local: &HcSession, session: &Value) -> Result<String> {
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    Ok(db.query_row(
        "SELECT directory FROM session_locations WHERE id=?",
        [session["id"].as_str()],
        |row| row.get(0),
    )?)
}

fn session_root(core: &HcSession, path: &str) -> Value {
    json!({
        "id":"session","kind":"session","label":"Session","path":path,
        "machineId":core_id(core),"branch":null,"available":true
    })
}

fn wait_for_panes_launched(c: &mut Client, wt_id: &str, count: usize) {
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(c, "pane.list", json!({})),
        |rows| {
            rows.as_array()
                .unwrap()
                .iter()
                .filter(|pane| pane["worktreeId"] == wt_id && pane["terminal"].is_object())
                .count()
                >= count
        },
    );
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
    let session_dir = session_dir_from_db(&local, &session)?;
    let expected_with_session = json!({
        "defaultRootId":"project",
        "roots":[project_root(&local), session_root(&local, &session_dir)]
    });
    let expected = json!({"defaultRootId":"project","roots":[project_root(&local)]});
    assert_eq!(roots(&mut c, &session), expected_with_session);
    fs::create_dir_all(Path::new(&session_dir).join("nested"))?;
    fs::write(Path::new(&session_dir).join("nested/note.md"), contents)?;
    check_file(&mut c, &session, None, contents);
    check_file(&mut c, &session, Some("session"), contents);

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
    wait_for_panes_launched(&mut c, wt["id"].as_str().unwrap(), 2);

    use rusqlite::OptionalExtension;
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let session_dir = session_dir_from_db(&local, &session)?;
    let remote_session_dir: Option<String> = db
        .query_row(
            "SELECT json_extract(value,'$.path') FROM worktree_resources WHERE worktree=? AND kind='remoteSessionDirectory' ORDER BY rowid LIMIT 1",
            [wt["id"].as_str()],
            |row| row.get(0),
        )
        .optional()?;
    let number = session["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    let mut expected = vec![project_root(&remote), session_root(&local, &session_dir)];
    if let Some(remote_dir) = &remote_session_dir {
        expected.push(json!({
            "id":"session:remote:0","label":"Session (previous)","kind":"session",
            "path":remote_dir,"branch":null,"machineId":machine,"available":true
        }));
    }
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
    add_panes::insert_ssh_machine(&db, &machine, "explorer-worker")?;
    add_panes::set_ssh_machine_connection(&db, &machine, "offline")?;
    for root in &mut expected {
        if root["machineId"] == machine {
            root["available"] = json!(false);
        }
    }
    assert_eq!(
        roots(&mut c, &session),
        json!({"defaultRootId":"session","roots":expected})
    );
    let _route = local.add_remote("explorer-worker", &remote)?;
    add_panes::set_ssh_machine_connection(&db, &machine, "online")?;
    let retried = wait_for(
        || c.rpc("explorer.readFile", input.clone()),
        |reply| reply.get("result").is_some(),
    );
    assert_eq!(retried["result"], preview);

    check_saved_worktree_roots(
        &mut c,
        &db,
        &session,
        &wt,
        project_root(&remote),
        session_root(&local, &session_dir),
        remote_session_dir.is_some(),
    )?;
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
    session_entry: Value,
    has_remote_session: bool,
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
    if has_remote_session {
        assert_eq!(
            ids,
            [
                "project",
                "session",
                "session:remote:0",
                "agent:rd2",
                "agent:rd"
            ]
        );
    } else {
        assert_eq!(ids, ["project", "session", "agent:rd2", "agent:rd"]);
    }

    db.execute(
        "UPDATE preparations SET plan=json_set(plan,'$.plain_directory',json('true')) WHERE id=?",
        [id],
    )?;
    let mut plain = project.clone();
    plain["branch"] = Value::Null;
    let plain_roots = roots(c, session);
    assert_eq!(plain_roots["defaultRootId"], "project");
    let plain_items = plain_roots["roots"].as_array().unwrap();
    assert_eq!(plain_items[0], plain);
    assert_eq!(plain_items[1], session_entry);
    assert!(
        plain_items.iter().all(|root| root["kind"] != "agent"),
        "{plain_roots}"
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
    wait_for_panes_launched(&mut c, wt["id"].as_str().unwrap(), 2);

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
    let find = |rows: &[Value], id: &str| {
        rows.iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| panic!("missing {id} in {rows:?}"))
            .clone()
    };
    assert_eq!(find(items, "project")["machineId"], primary_machine);
    assert_eq!(find(items, "project")["available"], true);
    assert_eq!(find(items, "session")["machineId"], primary_machine);
    assert_eq!(find(items, "session")["available"], true);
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
    assert_eq!(find(degraded_items, "session")["available"], true);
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

#[test]
fn session_roots_cover_repo_less_projects_canonical_machines_and_handoff_directories() -> Result<()>
{
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("handoff-worker", &remote)?;
    install(&local)?;
    install(&remote)?;
    role_repo(&local, &[("nested/note.md", "base\n")])?;

    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &local, "", json!([]));
    let project = call(&mut c, "project.get", json!({"id": manager["projectId"]}));

    let session = call(
        &mut c,
        "session.create",
        json!({"managerId": manager["id"], "name": "no-repo"}),
    );
    let session_dir = session_dir_from_db(&local, &session)?;
    fs::write(
        Path::new(&session_dir).join("delivery.md"),
        "session-only\n",
    )?;

    let pterm_roots = call(
        &mut c,
        "projectTerminal.roots",
        json!({"projectId": project["id"], "sessionId": session["id"]}),
    );
    assert!(
        pterm_roots["roots"]
            .as_array()
            .unwrap()
            .iter()
            .all(|root| root["id"] != "session"),
        "projectTerminal.roots must not expose Session roots: {pterm_roots}"
    );

    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    db.execute(
        "UPDATE session_locations SET project='project:absent' WHERE id=?",
        [session["id"].as_str()],
    )?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.managerId','manager:retired') WHERE kind='session' AND id=?",
        [session["id"].as_str()],
    )?;

    let initial = roots(&mut c, &session);
    assert_eq!(
        initial,
        json!({
            "defaultRootId": "session",
            "roots": [session_root(&local, &session_dir)]
        })
    );
    assert_eq!(
        call(
            &mut c,
            "explorer.readFile",
            json!({"sessionId": session["id"], "rootId": "session", "path": "delivery.md"})
        )["content"],
        "session-only\n"
    );

    let local_machine = core_id(&local);
    let local_core = local_machine.strip_prefix("machine:").unwrap().to_owned();
    let canonical_local = "machine:registered-local";
    add_panes::insert_ssh_machine(&db, canonical_local, "registered-local")?;
    db.execute(
        "UPDATE ssh_machines SET machine=json_set(machine,'$.hcMachineId',?,'$.connection','online') WHERE id=?",
        rusqlite::params![local_core, canonical_local],
    )?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.managerMachineId',?) WHERE kind='session' AND id=?",
        rusqlite::params![local_machine, session["id"].as_str()],
    )?;
    let normalized = roots(&mut c, &session);
    assert_eq!(
        normalized["roots"][0]["machineId"], canonical_local,
        "session root must normalize alias managerMachineId to canonical registered MachineId: {normalized}"
    );

    let remote_machine = core_id(&remote);
    let remote_core = remote_machine.strip_prefix("machine:").unwrap().to_owned();
    let previous_dir = remote.root().join("previous-session");
    fs::create_dir_all(&previous_dir)?;
    fs::write(previous_dir.join("handoff-output.md"), "from previous\n")?;
    let wt_id = "wt:handoff-roots";
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.worktreeId',?) WHERE kind='session' AND id=?",
        rusqlite::params![wt_id, session["id"].as_str()],
    )?;
    db.execute(
        "INSERT INTO worktree_resources(worktree,kind,value) VALUES(?,'remoteSessionDirectory',?)",
        rusqlite::params![
            wt_id,
            json!({"machine": canonical_local, "core": local_core, "path": format!("{session_dir}/")})
                .to_string()
        ],
    )?;
    db.execute(
        "INSERT INTO worktree_resources(worktree,kind,value) VALUES(?,'remoteSessionDirectory',?)",
        rusqlite::params![
            wt_id,
            json!({"machine": remote_machine, "core": remote_core, "path": previous_dir})
                .to_string()
        ],
    )?;
    db.execute(
        "INSERT INTO worktree_resources(worktree,kind,value) VALUES(?,'remoteSessionDirectory',?)",
        rusqlite::params![
            wt_id,
            json!({"machine": remote_machine, "core": remote_core, "path": format!("{}/", previous_dir.display())})
                .to_string()
        ],
    )?;
    let with_handoff = roots(&mut c, &session);
    let handoff_roots = with_handoff["roots"].as_array().unwrap();
    assert_eq!(handoff_roots.len(), 2, "{with_handoff}");
    assert_eq!(handoff_roots[0]["id"], "session");
    assert_eq!(
        handoff_roots[1],
        json!({
            "id": "session:remote:0",
            "label": "Session (previous)",
            "kind": "session",
            "path": previous_dir,
            "machineId": remote_machine,
            "branch": null,
            "available": true
        })
    );
    assert_eq!(
        call(
            &mut c,
            "explorer.readFile",
            json!({"sessionId": session["id"], "rootId": "session:remote:0", "path": "handoff-output.md"})
        )["content"],
        "from previous\n"
    );
    Ok(())
}

#[test]
fn resolve_path_covers_roots_relative_links_security_offline_and_archives() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let route = local.add_remote("resolve-worker", &remote)?;
    install(&local)?;
    install(&remote)?;

    let local_repo = role_repo(
        &local,
        &[
            ("shared.md", "project copy\n"),
            ("only-project.md", "repo only\n"),
            ("docs/README.md", "docs\n"),
            ("docs/CONTRIBUTING.md", "contrib\n"),
        ],
    )?;
    let remote_repo = role_repo(&remote, &[("agent-only.md", "from remote\n")])?;
    let evil_sibling = local.root().join("repo-evil");
    fs::create_dir_all(&evil_sibling)?;
    fs::write(evil_sibling.join("secret.txt"), "top secret\n")?;
    let outside_dir = local.root().join("outside-area");
    fs::create_dir_all(&outside_dir)?;
    fs::write(outside_dir.join("leak.txt"), "leaked\n")?;

    let (_server, mut c) = control(&local);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let remote_machine = core_id(&remote);
    add_panes::insert_ssh_machine(&db, &remote_machine, "resolve-worker")?;

    let manager = setup(&mut c, &local, "", json!([]));
    let project = call(&mut c, "project.get", json!({"id": manager["projectId"]}));
    let mut config = project["config"].clone();
    config["repositories"]
        .as_array_mut()
        .unwrap()
        .push(json!({"machineId": remote_machine, "path": remote_repo}));
    call(
        &mut c,
        "project.update",
        json!({"id": project["id"], "config": config}),
    );

    let session = call(
        &mut c,
        "session.create",
        json!({"managerId": manager["id"], "name": "resolve"}),
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session["id"], "name": "resolve", "primaryMachineId": core_id(&local)}),
    );
    let ready = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id": wt["id"]})),
        |row| row["activity"]["kind"] != "working",
    );
    assert_eq!(ready["activity"]["kind"], "idle", "{ready}");
    wait_for_panes_launched(&mut c, wt["id"].as_str().unwrap(), 2);

    let session_dir = PathBuf::from(session_dir_from_db(&local, &session)?);
    let han_file = "\u{8bbe}\u{8ba1}\u{6587}\u{6863}.md";
    fs::create_dir_all(session_dir.join("deliverables/my dir"))?;
    fs::write(session_dir.join("shared.md"), "session copy\n")?;
    fs::write(session_dir.join(han_file), "design doc\n")?;
    fs::write(local_repo.join("README.md"), "project readme\n")?;
    fs::write(session_dir.join("deliverables/my dir/éΩ.md"), "report\n")?;
    std::os::unix::fs::symlink(
        outside_dir.join("leak.txt"),
        session_dir.join("escape-link.md"),
    )?;
    std::os::unix::fs::symlink("loop-link", session_dir.join("loop-link"))?;
    std::os::unix::fs::symlink(
        outside_dir.join("leak.txt"),
        local_repo.join("repo-escape.md"),
    )?;

    let panes = call(&mut c, "pane.list", json!({}));
    let rd_pane = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "rd")
        .unwrap();
    let rd2_pane = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "rd2")
        .unwrap();
    let rd_checkout: PathBuf = db
        .query_row(
            "SELECT directory FROM pane_machine_checkouts WHERE worktree=? AND pane=?",
            rusqlite::params![wt["id"].as_str(), rd_pane["id"].as_str()],
            |row| row.get::<_, String>(0),
        )?
        .into();
    fs::write(rd_checkout.join("rd-note.md"), "rd local\n")?;

    let remote_checkout = remote.root().join("worktrees/rd2-remote");
    fs::create_dir_all(remote_checkout.parent().unwrap())?;
    git(
        &remote_repo,
        &[
            "worktree",
            "add",
            "-b",
            "troupe/rd2/remote-resolve",
            remote_checkout.to_str().unwrap(),
            "HEAD",
        ],
    );
    fs::write(remote_checkout.join("remote-only.md"), "remote worktree\n")?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.machineId',?) WHERE kind='pane' AND id=?",
        rusqlite::params![remote_machine, rd2_pane["id"].as_str()],
    )?;
    db.execute(
        "DELETE FROM pane_machine_checkouts WHERE worktree=? AND pane=?",
        rusqlite::params![wt["id"].as_str(), rd2_pane["id"].as_str()],
    )?;
    db.execute(
        "INSERT INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch) VALUES(?,?,?,?,?,?)",
        rusqlite::params![
            wt["id"].as_str(),
            rd2_pane["id"].as_str(),
            remote_machine,
            remote_repo.to_str().unwrap(),
            remote_checkout.to_str().unwrap(),
            "troupe/rd2/remote-resolve"
        ],
    )?;

    let resolve_rpc = |c: &mut Client, payload: Value| call(c, "explorer.resolvePath", payload);

    for bad in ["", "bad\0path", "file:///tmp/%00x"] {
        let err = c.rpc(
            "explorer.resolvePath",
            json!({"sessionId": session["id"], "target": bad}),
        );
        assert_eq!(err["error"]["code"], -32602, "{bad}: {err}");
    }
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "file://other-host/etc/passwd"})
        ),
        json!({"status": "outsideRoots", "path": "file://other-host/etc/passwd"})
    );
    let han_host = "file://\u{4e2d}\u{6587}\u{4e3b}\u{673a}/a";
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": han_host})
        ),
        json!({"status": "outsideRoots", "path": han_host})
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": han_file})
        ),
        json!({
            "status": "file",
            "rootId": "session",
            "path": han_file,
            "displayPath": session_dir.join(han_file),
            "machineId": core_id(&local)
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": session_dir.join("loop-link")})
        ),
        json!({"status": "outsideRoots", "path": session_dir.join("loop-link")})
    );

    let encoded_report = format!(
        "file://{}/deliverables/my%20dir/%C3%A9%CE%A9.md",
        session_dir.display()
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": encoded_report})
        ),
        json!({
            "status": "file",
            "rootId": "session",
            "path": "deliverables/my dir/éΩ.md",
            "displayPath": format!("{}/deliverables/my dir/éΩ.md", session_dir.display()),
            "machineId": core_id(&local)
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": format!("file://localhost{}/deliverables/", session_dir.display())})
        ),
        json!({
            "status": "directory",
            "rootId": "session",
            "path": "deliverables",
            "displayPath": format!("{}/deliverables", session_dir.display()),
            "machineId": core_id(&local)
        })
    );

    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": local_repo.join("docs/README.md")})
        ),
        json!({
            "status": "file",
            "rootId": "project",
            "path": "docs/README.md",
            "displayPath": local_repo.join("docs/README.md"),
            "machineId": core_id(&local)
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": rd_checkout.join("rd-note.md")})
        ),
        json!({
            "status": "file",
            "rootId": "agent:rd",
            "path": "rd-note.md",
            "displayPath": rd_checkout.join("rd-note.md"),
            "machineId": core_id(&local)
        })
    );

    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({
                "sessionId": session["id"],
                "target": "CONTRIBUTING.md",
                "baseRootId": "project",
                "basePath": "docs/README.md"
            })
        ),
        json!({
            "status": "file",
            "rootId": "project",
            "path": "docs/CONTRIBUTING.md",
            "displayPath": local_repo.join("docs/CONTRIBUTING.md"),
            "machineId": core_id(&local)
        })
    );

    let depth_from_session_to_root = session_dir
        .strip_prefix(local.root())
        .unwrap()
        .components()
        .count();
    let cross_root_target = format!(
        "{}repo/docs/CONTRIBUTING.md",
        "../".repeat(depth_from_session_to_root + 1)
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({
                "sessionId": session["id"],
                "target": cross_root_target,
                "baseRootId": "session",
                "basePath": "deliverables/guide.md"
            })
        ),
        json!({
            "status": "file",
            "rootId": "project",
            "path": "docs/CONTRIBUTING.md",
            "displayPath": local_repo.join("docs/CONTRIBUTING.md"),
            "machineId": core_id(&local)
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({
                "sessionId": session["id"],
                "target": format!("{}outside-area/leak.txt", "../".repeat(depth_from_session_to_root + 1)),
                "baseRootId": "session",
                "basePath": "deliverables/guide.md"
            })
        ),
        json!({
            "status": "outsideRoots",
            "path": outside_dir.join("leak.txt")
        })
    );

    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "shared.md"})
        ),
        json!({
            "status": "file",
            "rootId": "session",
            "path": "shared.md",
            "displayPath": session_dir.join("shared.md"),
            "machineId": core_id(&local)
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "only-project.md"})
        ),
        json!({
            "status": "file",
            "rootId": "project",
            "path": "only-project.md",
            "displayPath": local_repo.join("only-project.md"),
            "machineId": core_id(&local)
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "rd-note.md"})
        ),
        json!({
            "status": "file",
            "rootId": "agent:rd",
            "path": "rd-note.md",
            "displayPath": rd_checkout.join("rd-note.md"),
            "machineId": core_id(&local)
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "../escape.md"})
        ),
        json!({"status": "outsideRoots", "path": "../escape.md"})
    );

    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": session_dir.join("escape-link.md")})
        ),
        json!({"status": "outsideRoots", "path": session_dir.join("escape-link.md")})
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "repo-escape.md"})
        ),
        json!({"status": "outsideRoots", "path": "repo-escape.md"})
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": evil_sibling.join("secret.txt")})
        ),
        json!({"status": "outsideRoots", "path": evil_sibling.join("secret.txt")})
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": outside_dir.join("leak.txt")})
        ),
        json!({"status": "outsideRoots", "path": outside_dir.join("leak.txt")})
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": local_repo.join("absent.md")})
        ),
        json!({
            "status": "missing",
            "rootId": "project",
            "path": "absent.md",
            "displayPath": local_repo.join("absent.md")
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "nowhere.md"})
        ),
        json!({
            "status": "missing",
            "rootId": null,
            "path": "nowhere.md",
            "displayPath": "nowhere.md"
        })
    );

    drop(route);
    add_panes::set_ssh_machine_connection(&db, &remote_machine, "offline")?;
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": remote_checkout.join("remote-only.md")})
        ),
        json!({
            "status": "offline",
            "rootId": "agent:rd2",
            "path": "remote-only.md",
            "displayPath": remote_checkout.join("remote-only.md"),
            "machineId": remote_machine
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "remote-only.md"})
        ),
        json!({
            "status": "offline",
            "rootId": "agent:rd2",
            "path": "remote-only.md",
            "displayPath": remote_checkout.join("remote-only.md"),
            "machineId": remote_machine
        })
    );

    let copied_path = session_dir.join("delivery-phase1.md").display().to_string();
    let uncopied_path = session_dir.join("huge-report.md").display().to_string();
    let nested_readme_path = session_dir.join("panes/rd/README.md").display().to_string();
    let removed_session_path = session_dir.join("scratch.md").display().to_string();
    let removed_worktree_path = rd_checkout.join("rd-note.md").display().to_string();
    let previous_remote_session = local.root().join("previous-remote-session");
    let local_core = core_id(&local).strip_prefix("machine:").unwrap().to_owned();
    db.execute(
        "INSERT INTO worktree_resources(worktree,kind,value) VALUES(?,'remoteSessionDirectory',?)",
        rusqlite::params![
            wt["id"].as_str(),
            json!({
                "machine": core_id(&local),
                "core": local_core,
                "path": previous_remote_session
            })
            .to_string()
        ],
    )?;
    let archive_record = json!({
        "sessionId": session["id"],
        "outcome": "merged",
        "files": [
            {"id": "file-0", "path": copied_path, "byteSize": "256", "copied": true},
            {"id": "file-1", "path": uncopied_path, "byteSize": "2097152", "copied": false},
            {"id": "file-2", "path": nested_readme_path, "byteSize": "42", "copied": true}
        ],
        "prs": [],
        "leftovers": [],
        "pending": [],
        "screens": [],
        "managerScreen": null,
        "summary": []
    });
    db.execute(
        "INSERT OR REPLACE INTO archive_records(session,record) VALUES(?,?)",
        rusqlite::params![session["id"].as_str(), archive_record.to_string()],
    )?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.phase','archived') WHERE kind='session' AND id=?",
        [session["id"].as_str()],
    )?;

    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": copied_path})
        ),
        json!({
            "status": "archiveFile",
            "fileId": "file-0",
            "path": copied_path,
            "sizeBytes": 256
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "delivery-phase1.md"})
        ),
        json!({
            "status": "archiveFile",
            "fileId": "file-0",
            "path": copied_path,
            "sizeBytes": 256
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "README.md"})
        ),
        json!({
            "status": "file",
            "rootId": "project",
            "path": "README.md",
            "displayPath": local_repo.join("README.md"),
            "machineId": core_id(&local)
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "panes/rd/README.md"})
        ),
        json!({
            "status": "archiveFile",
            "fileId": "file-2",
            "path": nested_readme_path,
            "sizeBytes": 42
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({
                "sessionId": session["id"],
                "target": "README.md",
                "baseRootId": "session",
                "basePath": "panes/rd/notes.md"
            })
        ),
        json!({
            "status": "archiveFile",
            "fileId": "file-2",
            "path": nested_readme_path,
            "sizeBytes": 42
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({
                "sessionId": session["id"],
                "target": "../repo/README.md",
                "baseRootId": "session:remote:0",
                "basePath": "notes.md"
            })
        ),
        json!({
            "status": "file",
            "rootId": "project",
            "path": "README.md",
            "displayPath": local_repo.join("README.md"),
            "machineId": core_id(&local)
        })
    );
    for (bad_root, rel_target) in [
        ("bogus", "panes/rd/README.md"),
        ("agent:rd", "../../repo/README.md"),
        ("session:remote:99", "README.md"),
    ] {
        let reply = c.rpc(
            "explorer.resolvePath",
            json!({
                "sessionId": session["id"],
                "target": rel_target,
                "baseRootId": bad_root
            }),
        );
        assert_eq!(reply["error"]["code"], -32004, "{bad_root}: {reply}");
    }
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": uncopied_path})
        ),
        json!({
            "status": "archivedUnavailable",
            "path": uncopied_path,
            "reason": "This file was not copied when the session was archived."
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": removed_session_path})
        ),
        json!({
            "status": "archivedUnavailable",
            "path": removed_session_path,
            "reason": "This item was removed when the session was archived."
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": removed_worktree_path})
        ),
        json!({
            "status": "archivedUnavailable",
            "path": removed_worktree_path,
            "reason": "This item was removed when the session was archived."
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": local_repo.join("only-project.md")})
        ),
        json!({
            "status": "file",
            "rootId": "project",
            "path": "only-project.md",
            "displayPath": local_repo.join("only-project.md"),
            "machineId": core_id(&local)
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "only-project.md"})
        ),
        json!({
            "status": "file",
            "rootId": "project",
            "path": "only-project.md",
            "displayPath": local_repo.join("only-project.md"),
            "machineId": core_id(&local)
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": outside_dir.join("leak.txt")})
        ),
        json!({
            "status": "outsideRoots",
            "path": outside_dir.join("leak.txt")
        })
    );

    let local_machine_id = core_id(&local);
    add_panes::insert_ssh_machine(&db, &local_machine_id, "local-archived")?;
    add_panes::set_ssh_machine_connection(&db, &local_machine_id, "offline")?;
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "only-project.md"})
        ),
        json!({
            "status": "offline",
            "rootId": "project",
            "path": "only-project.md",
            "displayPath": local_repo.join("only-project.md"),
            "machineId": local_machine_id
        })
    );
    assert_eq!(
        resolve_rpc(
            &mut c,
            json!({"sessionId": session["id"], "target": "delivery-phase1.md"})
        ),
        json!({
            "status": "archiveFile",
            "fileId": "file-0",
            "path": copied_path,
            "sizeBytes": 256
        })
    );
    Ok(())
}

#[test]
fn read_file_previews_small_chunked_large_and_oversized_raster_images() -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("image-worker", &remote)?;
    install(&local)?;
    install(&remote)?;
    role_repo(&local, &[("readme.md", "local\n")])?;
    let remote_repo = role_repo(&remote, &[("readme.md", "remote\n")])?;

    let mut small_png = b"\x89PNG\r\n\x1a\n".to_vec();
    small_png.extend_from_slice(&vec![0x11; 4096]);
    fs::write(remote_repo.join("small.png"), &small_png)?;

    let mut large_png = b"\x89PNG\r\n\x1a\n".to_vec();
    for index in 0..(1_500_000 - 8) {
        large_png.push((index % 251) as u8);
    }
    fs::write(remote_repo.join("large.png"), &large_png)?;

    let mut oversized_png = b"\x89PNG\r\n\x1a\n".to_vec();
    oversized_png.resize(5 * 1024 * 1024 + 64, 0x22);
    fs::write(remote_repo.join("oversized.png"), &oversized_png)?;

    let mut exact_5mib_png = b"\x89PNG\r\n\x1a\n".to_vec();
    exact_5mib_png.resize(5 * 1024 * 1024, 0x5a);
    fs::write(remote_repo.join("exact-5mib.png"), &exact_5mib_png)?;

    let mut growing_png = b"\x89PNG\r\n\x1a\n".to_vec();
    growing_png.resize(600 * 1024, 0x77);
    let growing_path = remote_repo.join("growing.png");
    fs::write(&growing_path, &growing_png)?;
    let grown_size = 5 * 1024 * 1024 + 128;
    fs::write(remote.root().join("grow-once"), "")?;
    let remote_bin = remote.root().join("bin/trp");
    fs::rename(&remote_bin, remote.root().join("bin/real-trp"))?;
    fs::write(
        &remote_bin,
        format!(
            "#!/bin/sh\nif [ \"$1\" = explorer ] && [ -f \"$HOME/grow-once\" ]; then\n  case \"$2\" in\n    *readChunk*growing.png*)\n      rm -f \"$HOME/grow-once\"\n      truncate -s {grown_size} \"{}\"\n      ;;\n  esac\nfi\nexec \"$HOME/bin/real-trp\" \"$@\"\n",
            growing_path.display()
        ),
    )?;
    fs::set_permissions(&remote_bin, fs::Permissions::from_mode(0o755))?;

    let svg_text = "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>";
    fs::write(remote_repo.join("diagram.svg"), svg_text)?;
    fs::write(remote_repo.join("fake.png"), b"\x00\x01\x02\x03not-png")?;

    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &local, "", json!([]));
    let project = call(&mut c, "project.get", json!({"id": manager["projectId"]}));
    let remote_machine = core_id(&remote);
    let mut config = project["config"].clone();
    config["primaryMachineId"] = json!(remote_machine);
    config["repositories"] = json!([{"machineId": remote_machine, "path": remote_repo}]);
    call(
        &mut c,
        "project.update",
        json!({"id": project["id"], "config": config}),
    );
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId": manager["id"], "name": "images"}),
    );

    let small = call(
        &mut c,
        "explorer.readFile",
        json!({"sessionId": session["id"], "path": "small.png"}),
    );
    assert_eq!(small["binary"], true);
    assert_eq!(small["truncated"], false);
    assert_eq!(small["content"], "");
    assert_eq!(small["sizeBytes"], small_png.len());
    assert_eq!(small["imageMime"], "image/png");
    assert_eq!(
        STANDARD.decode(small["imageBase64"].as_str().unwrap())?,
        small_png
    );

    let large = call(
        &mut c,
        "explorer.readFile",
        json!({"sessionId": session["id"], "path": "large.png"}),
    );
    assert_eq!(large["binary"], true);
    assert_eq!(large["truncated"], false);
    assert_eq!(large["content"], "");
    assert_eq!(large["sizeBytes"], large_png.len());
    assert_eq!(large["imageMime"], "image/png");
    assert_eq!(
        STANDARD.decode(large["imageBase64"].as_str().unwrap())?,
        large_png
    );

    let oversized = call(
        &mut c,
        "explorer.readFile",
        json!({"sessionId": session["id"], "path": "oversized.png"}),
    );
    assert_eq!(oversized["binary"], true);
    assert_eq!(oversized["truncated"], true);
    assert_eq!(oversized["content"], "");
    assert_eq!(oversized["sizeBytes"], oversized_png.len());
    assert_eq!(oversized["imageMime"], "image/png");
    assert!(oversized.get("imageBase64").is_none());

    let exact = call(
        &mut c,
        "explorer.readFile",
        json!({"sessionId": session["id"], "path": "exact-5mib.png"}),
    );
    assert_eq!(exact["binary"], true);
    assert_eq!(exact["truncated"], false);
    assert_eq!(exact["content"], "");
    assert_eq!(exact["sizeBytes"], exact_5mib_png.len());
    assert_eq!(exact["imageMime"], "image/png");
    assert_eq!(
        STANDARD.decode(exact["imageBase64"].as_str().unwrap())?,
        exact_5mib_png
    );

    let growing = call(
        &mut c,
        "explorer.readFile",
        json!({"sessionId": session["id"], "path": "growing.png"}),
    );
    assert_eq!(growing["binary"], true);
    assert_eq!(growing["truncated"], true);
    assert_eq!(growing["content"], "");
    assert_eq!(growing["sizeBytes"], grown_size);
    assert_eq!(growing["imageMime"], "image/png");
    assert!(growing.get("imageBase64").is_none());

    let svg = call(
        &mut c,
        "explorer.readFile",
        json!({"sessionId": session["id"], "path": "diagram.svg"}),
    );
    assert_eq!(svg["binary"], false);
    assert_eq!(svg["content"], svg_text);
    assert!(svg.get("imageMime").is_none());
    assert!(svg.get("imageBase64").is_none());

    let fake = call(
        &mut c,
        "explorer.readFile",
        json!({"sessionId": session["id"], "path": "fake.png"}),
    );
    assert_eq!(fake["binary"], true);
    assert_eq!(fake["content"], "");
    assert!(fake.get("imageMime").is_none());
    assert!(fake.get("imageBase64").is_none());
    Ok(())
}
