use super::*;
use troupe_contract::openrpc::canonical_sha256;

fn manifest(prepare: &str, cleanup: &str) -> String {
    json!({"schemaVersion":1,"roles":[{"role":"rd","writesCode":false}],
        "prepareCommand":prepare,"cleanupCommand":cleanup})
    .to_string()
}

fn approval<'a>(project: &'a Value, kind: &str) -> &'a Value {
    project["commandApprovals"]
        .as_array()
        .expect("Project must expose local approvals")
        .iter()
        .find(|v| v["kind"] == kind)
        .expect("Missing command approval")
}

fn decision(project: &Value, kind: &str, approve: bool) -> Value {
    json!({"projectId":project["id"],"kind":kind,"fingerprint":approval(project,kind)["fingerprint"],"approve":approve})
}

fn draft(c: &mut Client, manager: &Value, name: &str) -> Value {
    let session = call(
        c,
        "session.create",
        json!({"managerId":manager["id"],"name":name}),
    );
    json!({"sessionId":session["id"],"name":name})
}

const DECIDE: &str = "project.decideCommandApproval";

#[test]
fn imported_commands_block_until_approved_and_publish_project_events() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let setup_command = r#"touch "$HOME/approved-prepare""#;
    let cleanup = r#"touch "$HOME/approved-cleanup""#;
    let raw = manifest(setup_command, cleanup);
    let repo = role_repo(&core, &[(".troupe/project.json", &raw)])?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let id = &manager["projectId"];
    let project = get(&mut c, "project", id);
    for (kind, command) in [("prepare", setup_command), ("cleanup", cleanup)] {
        let row = approval(&project, kind);
        assert_eq!(row["status"], "pending");
        assert_eq!(row["fingerprint"], canonical_sha256(&json!(command)));
        assert_eq!(row["commandPreview"], command);
        assert!(row["updatedAt"].as_str().unwrap().ends_with('Z'));
    }
    let start = draft(&mut c, &manager, "approval");
    let blocked = c.rpc("worktree.create", start.clone());
    assert_eq!(
        blocked["error"]["data"]["fingerprint"],
        approval(&project, "prepare")["fingerprint"]
    );
    assert_eq!(blocked["error"]["data"]["status"], "pending");
    assert_eq!(call(&mut c, "worktree.list", json!({})), json!([]));
    let mut cursor_reader = Client::connect(&core.root().join("data"));
    cursor_reader.handshake("approval-cursor", None);
    let cursor = call(&mut cursor_reader, "events.resume", json!({}))["latest"].clone();
    drop(cursor_reader);
    let updated = call(&mut c, DECIDE, decision(&project, "prepare", true));
    assert_eq!(approval(&updated, "prepare")["status"], "approved");
    let mut reader = Client::connect(&core.root().join("data"));
    reader.handshake("approval-reader", None);
    let delta = call(&mut reader, "events.resume", json!({"lastSequence":cursor}));
    assert_eq!(delta["mode"], "delta");
    assert!(delta["events"].as_array().unwrap().iter().any(|r| {
        let change = &r["event"]["change"];
        change["operation"] == "upsert"
            && change["entity"]["resource"] == "project"
            && change["entity"]["value"] == updated
    }));
    let pending = c.rpc("worktree.create", start.clone());
    assert_eq!(pending["error"]["data"]["kind"], "cleanup");
    let rejected = call(&mut c, DECIDE, decision(&project, "cleanup", false));
    assert_eq!(approval(&rejected, "cleanup")["status"], "rejected");
    let denied = c.rpc("worktree.create", start.clone());
    assert_eq!(denied["error"]["data"]["status"], "rejected");
    assert_eq!(denied["error"]["data"]["kind"], "cleanup");
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("rejected")
    );
    assert!(!core.root().join("approved-prepare").exists());
    let approved = call(&mut c, DECIDE, decision(&project, "cleanup", true));
    let mut snapshot = Client::connect(&core.root().join("data"));
    snapshot.handshake("approval-snapshot", None);
    assert_eq!(
        call(&mut snapshot, "events.resume", json!({}))["snapshot"]["projects"][0],
        approved
    );
    let wt = call(&mut c, "worktree.create", start);
    wait_for(
        || json!(core.root().join("approved-prepare").exists()),
        |v| v == true,
    );
    assert!(!core.root().join("approved-cleanup").exists());
    assert_eq!(fs::read_to_string(repo.join(".troupe/project.json"))?, raw);
    assert!(git(&repo, &["status", "--porcelain"]).trim().is_empty());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let plan = || {
        db.query_row(
            "SELECT plan FROM preparations WHERE id=?1",
            [wt["id"].as_str().unwrap()],
            |row| row.get::<_, String>(0),
        )
    };
    let saved: Value = serde_json::from_str(&plan()?)?;
    assert_eq!(saved["cleanup"], cleanup);
    let mut changed = approved;
    changed["config"]["cleanupCommand"] = json!("echo new");
    assert!(edit(&mut c, "project", &changed)["result"].is_object());
    assert_eq!(serde_json::from_str::<Value>(&plan()?)?["cleanup"], cleanup);
    Ok(())
}

#[test]
fn stale_disk_fingerprint_never_approves_an_external_command() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            &manifest("echo old", "echo cleanup"),
        )],
    )?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let id = &manager["projectId"];
    let initial = get(&mut c, "project", id);
    let prior = decision(&initial, "prepare", true);
    call(&mut c, DECIDE, decision(&initial, "cleanup", true));
    let next = manifest("echo changed", "echo cleanup");
    fs::write(repo.join(".troupe/project.json"), &next)?;
    assert_eq!(c.rpc(DECIDE, prior.clone())["error"]["code"], 1008);
    assert_eq!(fs::read_to_string(repo.join(".troupe/project.json"))?, next);
    drop((c, server));
    let (_server, mut c) = control(&core);
    let changed = get(&mut c, "project", id);
    assert_eq!(approval(&changed, "prepare")["status"], "pending");
    assert_ne!(
        approval(&changed, "prepare")["fingerprint"],
        prior["fingerprint"]
    );
    assert_eq!(approval(&changed, "cleanup")["status"], "approved");
    assert_eq!(c.rpc(DECIDE, prior)["error"]["code"], 1008);
    call(&mut c, DECIDE, decision(&changed, "prepare", true));
    let start = draft(&mut c, &manager, "pulled");
    let pulled = r#"touch "$HOME/untrusted""#;
    fs::write(
        repo.join(".troupe/project.json"),
        manifest(pulled, "echo cleanup"),
    )?;
    let reply = c.rpc("worktree.create", start);
    assert_eq!(reply["error"]["data"]["status"], "pending", "{reply}");
    assert_eq!(
        reply["error"]["data"]["fingerprint"],
        canonical_sha256(&json!(pulled))
    );
    let current = get(&mut c, "project", id);
    assert_eq!(approval(&current, "prepare")["status"], "pending");
    assert_eq!(approval(&current, "cleanup")["status"], "approved");
    assert!(!core.root().join("untrusted").exists());
    assert_eq!(call(&mut c, "worktree.list", json!({})), json!([]));
    Ok(())
}

#[test]
fn only_edited_commands_are_approved_and_removed_commands_leave_no_rows() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            &manifest("echo from-repo", "echo cleanup"),
        )],
    )?;
    let (server, mut c) = control(&core);
    let mut project = call(&mut c, "project.create", project_input(&core));
    let id = project["id"].clone();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let count = || {
        db.query_row(
            "SELECT count(*) FROM project_command_approvals WHERE project_id=?1",
            [id.as_str().unwrap()],
            |row| row.get::<_, u64>(0),
        )
    };
    let cleanup = approval(&project, "cleanup").clone();
    project["config"]["rules"] = json!("Local edit");
    let unchanged = edit(&mut c, "project", &project)["result"].clone();
    assert_eq!(unchanged["commandApprovals"], project["commandApprovals"]);
    project["config"]["prepareCommand"] = json!("echo edited");
    let approved = edit(&mut c, "project", &project)["result"].clone();
    assert_eq!(approval(&approved, "prepare")["status"], "approved");
    assert_eq!(approval(&approved, "cleanup"), &cleanup);
    let text = fs::read_to_string(repo.join(".troupe/project.json"))?;
    assert!(!text.contains("approved") && !text.contains("commandApprovals"));
    drop((c, server));
    let (_server, mut c) = control(&core);
    let mut restored = get(&mut c, "project", &id);
    assert_eq!(restored["commandApprovals"], approved["commandApprovals"]);
    restored["config"]["prepareCommand"] = json!("   ");
    restored["config"]["cleanupCommand"] = Value::Null;
    assert_eq!(
        edit(&mut c, "project", &restored)["result"]["commandApprovals"],
        json!([])
    );
    assert_eq!(count()?, 0);
    restored["config"]["prepareCommand"] = json!("echo restored");
    assert!(edit(&mut c, "project", &restored)["result"].is_object());
    assert_eq!(count()?, 1);
    call(&mut c, "project.delete", json!({"id":id}));
    assert_eq!(count()?, 0);
    Ok(())
}

#[test]
fn reuse_primary_requires_approval_while_machine_overrides_stay_local() -> Result<()> {
    let core = HcSession::start()?;
    let secondary = HcSession::start()?;
    install(&core)?;
    install(&secondary)?;
    let _link = core.add_remote("secondary", &secondary)?;
    let raw = manifest(r#"touch "$HOME/shared""#, "echo cleanup");
    let repo = role_repo(&core, &[(".troupe/project.json", &raw)])?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let mut project = get(&mut c, "project", &manager["projectId"]);
    let remote = core_id(&secondary);
    project["config"]["machineCommands"] = json!({(remote.clone()):{"kind":"reusePrimary"},
        (core_id(&core)):{"kind":"override","prepareCommand":"true"}});
    let saved = edit(&mut c, "project", &project)["result"].clone();
    assert_eq!(approval(&saved, "prepare")["status"], "pending");
    let mut start = draft(&mut c, &manager, "reuse");
    start["primaryMachineId"] = json!(remote);
    let blocked = c.rpc("worktree.create", start.clone());
    assert_eq!(blocked["error"]["data"]["kind"], "prepare", "{blocked}");
    assert_eq!(blocked["error"]["data"]["status"], "pending");
    assert_eq!(call(&mut c, "worktree.list", json!({})), json!([]));
    project["config"]["machineCommands"][&remote] =
        json!({"kind":"override","prepareCommand":r#"touch "$HOME/override""#});
    assert!(edit(&mut c, "project", &project)["result"].is_object());
    call(&mut c, "worktree.create", start);
    wait_for(
        || json!(secondary.root().join("override").exists()),
        |v| v == true,
    );
    assert!(!core.root().join("shared").exists());
    assert!(!secondary.root().join("shared").exists());
    assert_eq!(fs::read_to_string(repo.join(".troupe/project.json"))?, raw);
    Ok(())
}

#[test]
fn remote_decisions_recheck_disk_and_roll_back_failed_project_events() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    let _link = local.add_remote("primary", &remote)?;
    let raw = manifest("echo prepare", "echo cleanup");
    let path = role_repo(&remote, &[(".troupe/project.json", &raw)])?.join(".troupe/project.json");
    let (_server, mut c) = control(&local);
    let mut project = call(&mut c, "project.create", project_input(&remote));
    let approve = decision(&project, "prepare", true);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    db.execute_batch("CREATE TRIGGER fail_approval BEFORE INSERT ON events WHEN json_extract(NEW.event,'$.change.entity.resource')='project' BEGIN SELECT RAISE(ABORT,'fail'); END;")?;
    assert!(c.rpc(DECIDE, approve.clone())["error"].is_object());
    project["config"]["prepareCommand"] = json!("echo local");
    assert!(edit(&mut c, "project", &project)["error"].is_object());
    db.execute_batch("DROP TRIGGER fail_approval")?;
    assert_eq!(fs::read_to_string(&path)?, raw);
    assert_eq!(
        get(&mut c, "project", &project["id"])["commandApprovals"],
        project["commandApprovals"]
    );
    fs::write(&path, manifest("echo changed", "echo cleanup"))?;
    assert_eq!(c.rpc(DECIDE, approve.clone())["error"]["code"], 1008);
    fs::write(&path, &raw)?;
    let approved = call(&mut c, DECIDE, approve);
    assert_eq!(approval(&approved, "prepare")["status"], "approved");
    assert_eq!(fs::read_to_string(&path)?, raw);
    Ok(())
}

#[test]
fn stale_decisions_do_not_rewrite_external_approval_rows() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            &manifest("echo prepare", "echo cleanup"),
        )],
    )?;
    let (_server, mut c) = control(&core);
    let project = call(&mut c, "project.create", project_input(&core));
    let stale = decision(&project, "prepare", true);
    call(&mut c, DECIDE, decision(&project, "cleanup", true));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let cleanup_row = || {
        db.query_row(
            "SELECT command_sha256,command_preview,status FROM project_command_approvals
             WHERE project_id=?1 AND kind='cleanup'",
            [project["id"].as_str().unwrap()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
    };
    let before = cleanup_row()?;

    fs::write(
        repo.join(".troupe/project.json"),
        manifest("echo changed prepare", "echo changed cleanup"),
    )?;
    assert_eq!(c.rpc(DECIDE, stale.clone())["error"]["code"], 1008);
    assert_eq!(cleanup_row()?, before);

    fs::write(
        repo.join(".troupe/project.json"),
        manifest("echo prepare", "echo changed cleanup"),
    )?;
    db.execute_batch(
        "CREATE TRIGGER fail_command_approval_event BEFORE INSERT ON events
         WHEN json_extract(NEW.event,'$.change.entity.resource')='project'
         BEGIN SELECT RAISE(ABORT,'fail'); END;",
    )?;
    assert!(c.rpc(DECIDE, stale)["error"].is_object());
    assert_eq!(cleanup_row()?, before);
    db.execute_batch("DROP TRIGGER fail_command_approval_event")?;
    Ok(())
}

#[test]
fn local_decisions_do_not_wait_for_silent_status() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(
        &core,
        &[(
            ".troupe/project.json",
            &manifest("echo prepare", "echo cleanup"),
        )],
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "silent-status");
    let project = call(&mut c, "project.create", project_input(&core));
    c.send(DECIDE, decision(&project, "prepare", true));
    let reply = c.try_receive(std::time::Duration::from_secs(1));
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let reply = reply.expect("project.decideCommandApproval waited for server.status");
    assert!(reply["result"].is_object(), "{reply}");
    Ok(())
}

#[test]
fn remote_decisions_do_not_wait_for_silent_status() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    let _route = local.add_remote("primary", &remote)?;
    role_repo(
        &remote,
        &[(
            ".troupe/project.json",
            &manifest("echo prepare", "echo cleanup"),
        )],
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&local, "silent-status");
    let project = call(&mut c, "project.create", project_input(&remote));
    c.send(DECIDE, decision(&project, "prepare", true));
    let reply = c.try_receive(std::time::Duration::from_secs(1));
    fs::write(local.root().join("proxy.sock.release"), "")?;
    let reply = reply.expect("project.decideCommandApproval waited for server.status");
    assert!(reply["result"].is_object(), "{reply}");
    Ok(())
}

#[test]
fn decisions_require_a_live_repo_file_and_reject_local_projects() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            &manifest("echo prepare", "echo cleanup"),
        )],
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let project = get(&mut c, "project", &manager["projectId"]);
    let input = decision(&project, "prepare", true);
    fs::remove_file(repo.join(".troupe/project.json"))?;
    let missing = c.rpc(DECIDE, input);
    assert_eq!(missing["error"]["code"], 1008, "{missing}");
    assert_eq!(
        approval(&get(&mut c, "project", &project["id"]), "prepare")["status"],
        "pending"
    );

    let plain = core.root().join("plain");
    fs::create_dir(&plain)?;
    let local = call(
        &mut c,
        "project.create",
        json!({
            "name":"Local commands",
            "repository":"plain",
            "integrationBranch":"integration",
            "primaryMachineId":core_id(&core),
            "repositories":[{"machineId":core_id(&core),"path":plain}],
            "prepareCommand":"echo local"
        }),
    );
    let rejected = c.rpc(
        DECIDE,
        json!({
            "projectId":local["id"],
            "kind":"prepare",
            "fingerprint":canonical_sha256(&json!("echo local")),
            "approve":true
        }),
    );
    assert_eq!(rejected["error"]["code"], -32602, "{rejected}");
    assert_eq!(local["commandApprovals"], json!([]));
    Ok(())
}

#[test]
fn remote_disconnect_rejects_command_decisions_without_changing_pending_state() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    let link = local.add_remote("primary", &remote)?;
    role_repo(
        &remote,
        &[(
            ".troupe/project.json",
            &manifest("echo prepare", "echo cleanup"),
        )],
    )?;
    let (_server, mut c) = control(&local);
    let project = call(&mut c, "project.create", project_input(&remote));
    let input = decision(&project, "prepare", true);
    drop(link);
    let disconnected = c.rpc(DECIDE, input);
    assert!(disconnected["error"].is_object(), "{disconnected}");
    assert_eq!(
        approval(&get(&mut c, "project", &project["id"]), "prepare")["status"],
        "pending"
    );
    Ok(())
}

#[test]
fn deciding_after_external_changes_keeps_all_repo_fields_in_sync() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[
            (
                ".troupe/project.json",
                &manifest("echo prepare", "echo cleanup"),
            ),
            (".troupe/rules.md", "before"),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let project = call(&mut c, "project.create", project_input(&core));
    let input = decision(&project, "prepare", true);
    fs::write(
        repo.join(".troupe/project.json"),
        manifest("echo prepare", "echo changed cleanup"),
    )?;
    fs::write(repo.join(".troupe/rules.md"), "after")?;
    let approved = call(&mut c, DECIDE, input);
    assert_eq!(approved["config"]["rules"], "after");
    assert_eq!(approved["config"]["cleanupCommand"], "echo changed cleanup");
    assert_eq!(approval(&approved, "prepare")["status"], "approved");
    assert_eq!(approval(&approved, "cleanup")["status"], "pending");
    let current = get(&mut c, "project", &project["id"]);
    assert_eq!(current["config"], approved["config"]);
    assert_eq!(current["commandApprovals"], approved["commandApprovals"]);
    Ok(())
}

#[test]
fn worktree_refresh_rejects_invalid_and_symlinked_repo_config() -> Result<()> {
    use std::os::unix::fs::symlink;

    let core = HcSession::start()?;
    install(&core)?;
    let raw = manifest("echo prepare", "echo cleanup");
    let repo = role_repo(&core, &[(".troupe/project.json", &raw)])?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let start = draft(&mut c, &manager, "bad-config");
    fs::write(repo.join(".troupe/project.json"), "{")?;
    let invalid = c.rpc("worktree.create", start.clone());
    assert!(invalid["error"].is_object(), "{invalid}");
    assert_eq!(call(&mut c, "worktree.list", json!({})), json!([]));

    let outside = core.root().join("outside-project.json");
    fs::write(&outside, raw)?;
    fs::remove_file(repo.join(".troupe/project.json"))?;
    symlink(&outside, repo.join(".troupe/project.json"))?;
    let linked = c.rpc("worktree.create", start);
    assert!(linked["error"].is_object(), "{linked}");
    assert_eq!(call(&mut c, "worktree.list", json!({})), json!([]));
    Ok(())
}

#[test]
fn slow_remote_project_update_serializes_decide_and_refresh() -> Result<()> {
    use std::time::Duration;

    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    intercept_remote_save(&remote)?;
    let _link = local.add_remote("slow", &remote)?;
    let repo = role_repo(
        &remote,
        &[(
            ".troupe/project.json",
            &manifest("echo prepare", "echo cleanup"),
        )],
    )?;
    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &remote, "", json!([]));
    let project = get(&mut c, "project", &manager["projectId"]);
    let input = decision(&project, "prepare", true);
    let start = draft(&mut c, &manager, "serialized");
    let mut other = Client::connect(&local.root().join("data"));
    other.handshake("decision-editor", None);
    let mut third = Client::connect(&local.root().join("data"));
    third.handshake("refresh-editor", None);
    fs::write(remote.root().join("wait"), "")?;
    let mut config = project["config"].clone();
    config["rules"] = json!("updated while remote is slow");
    c.send(
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    wait_for_save(&remote);
    other.send(DECIDE, input);
    third.send("worktree.create", start);
    assert!(other.try_receive(Duration::from_millis(100)).is_none());
    assert!(third.try_receive(Duration::from_millis(100)).is_none());
    fs::remove_file(remote.root().join("wait"))?;
    let saved = c.receive();
    assert!(saved["result"].is_object(), "{saved}");
    let decided = other.receive();
    assert!(decided["result"].is_object(), "{decided}");
    let refreshed = third.receive();
    assert_eq!(
        refreshed["error"]["data"]["status"], "pending",
        "{refreshed}"
    );
    assert_eq!(
        fs::read_to_string(repo.join(".troupe/rules.md"))?,
        "updated while remote is slow"
    );
    Ok(())
}

#[test]
fn dashboard_collectors_are_pending_before_first_view_and_after_external_change() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let dashboard = |script: &str| {
        json!({"schemaVersion":1,"widgets":[{"id":"clock","title":"Local clock","modes":["kpi"],"collector":{
        "command":"sh","args":[script],"workingMode":"L2","envAllowlist":[]}}]}).to_string()
    };
    let before = dashboard("first.sh");
    let after = dashboard("second.sh");
    let repo = role_repo(
        &core,
        &[
            (".troupe/project.json", MANIFEST),
            (".troupe/dashboard.json", &before),
            (
                "first.sh",
                "touch ran-first\necho '{\"status\":\"ok\",\"kpi\":{\"headline\":\"First\"}}'\n",
            ),
            (
                "second.sh",
                "touch ran-second\necho '{\"status\":\"ok\",\"kpi\":{\"headline\":\"Second\"}}'\n",
            ),
        ],
    )?;
    let path = repo.join(".troupe/dashboard.json");
    let (server, mut c) = control(&core);
    let project = call(&mut c, "project.create", project_input(&core));
    let id = &project["id"];
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let status = || {
        db.query_row("SELECT status FROM project_collector_approvals WHERE project_id=?1 AND widget_id='clock'",[id.as_str().unwrap()],|row|row.get::<_,String>(0))
    };
    let refresh = json!({"projectId":id,"widgetId":"clock"});
    assert_eq!(status()?, "PendingApproval");
    assert_eq!(
        c.rpc("projectBoard.refreshWidget", refresh.clone())["error"]["code"],
        -32602
    );
    assert!(!repo.join("ran-first").exists());
    let view = call(&mut c, "projectBoard.get", json!({"projectId":id}));
    let fingerprint = &view["approvals"][0]["fingerprint"];
    let mut decision = json!({"projectId":id,"widgetId":"clock","fingerprint":fingerprint,"expectedRevision":view["revision"],"approve":true});
    call(&mut c, "projectBoard.decideApproval", decision.clone());
    wait_for(|| json!(repo.join("ran-first").exists()), |v| v == true);
    assert_eq!(status()?, "Approved");
    assert_eq!(fs::read_to_string(&path)?, before);
    drop((c, server));
    fs::write(&path, &after)?;
    let (_server, mut c) = control(&core);
    assert_eq!(status()?, "PendingApproval");
    assert_eq!(
        c.rpc("projectBoard.refreshWidget", refresh)["error"]["code"],
        -32602
    );
    let changed = call(&mut c, "projectBoard.get", json!({"projectId":id}));
    assert_eq!(changed["approvals"][0]["status"], "PendingApproval");
    assert_ne!(&changed["approvals"][0]["fingerprint"], fingerprint);
    decision["expectedRevision"] = changed["revision"].clone();
    assert_eq!(
        c.rpc("projectBoard.decideApproval", decision)["error"]["code"],
        -32602
    );
    assert!(!repo.join("ran-second").exists());
    assert_eq!(fs::read_to_string(&path)?, after);
    Ok(())
}
