use super::*;
use std::os::unix::fs::{MetadataExt, symlink};

const MANIFEST: &str = r#"{"schemaVersion":1,"name":"Shared","integrationBranch":"release","roles":[{"role":"rd","writesCode":true}]}"#;

fn project_input(core: &HcSession) -> Value {
    let id = core_id(core);
    json!({"name":"Local","repository":"repo","integrationBranch":"integration","primaryMachineId":id,"repositories":[{"machineId":id,"path":core.root().join("repo")}]})
}

#[test]
fn isolation_restore_skips_open_and_closed_local_projects() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let (server, mut c) = control(&core);
    let mut input = project_input(&core);
    let open = call(&mut c, "project.create", input.clone());
    input["name"] = json!("Closed");
    let second = call(&mut c, "project.create", input);
    let closed = call(&mut c, "project.close", json!({"id":second["id"]}));
    drop((c, server));
    fs::create_dir(repo.join(".troupe"))?;
    fs::write(repo.join(".troupe/project.json"), MANIFEST)?;
    let (_server, mut c) = control(&core);
    for project in [open, closed] {
        let restored = get(&mut c, "project", &project["id"]);
        assert_eq!(restored["repoConfigMode"], "local");
        assert_eq!(restored["config"], project["config"]);
        assert_eq!(restored["closed"], project["closed"]);
    }
    Ok(())
}

#[test]
fn isolation_create_opts_out_even_with_invalid_files() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[
            (".troupe/project.json", MANIFEST),
            (".troupe/rules.md", "Shared"),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let mut input = project_input(&core);
    input["rules"] = json!("Private");
    for (enabled, mode, rules) in [(true, "repo", "Shared"), (false, "local", "Private")] {
        input["useRepoConfig"] = json!(enabled);
        let project = call(&mut c, "project.create", input.clone());
        assert_eq!(project["repoConfigMode"], mode);
        assert_eq!(project["config"]["name"], "Local");
        assert_eq!(project["config"]["integrationBranch"], "integration");
        assert_eq!(project["config"]["rules"], rules);
        assert!(project["config"].get("useRepoConfig").is_none());
    }
    fs::write(repo.join(".troupe/project.json"), "{")?;
    assert_eq!(
        call(&mut c, "project.create", input)["repoConfigMode"],
        "local"
    );
    Ok(())
}

#[test]
fn isolation_reload_and_restore_keep_project_defaults_local() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(".troupe/project.json", r#"{"schemaVersion":1,"roles":[]}"#)],
    )?;
    let (server, mut c) = control(&core);
    let project = call(&mut c, "project.create", project_input(&core));
    let id = &project["id"];
    assert_eq!(project["repoConfigMode"], "repo");
    fs::write(repo.join(".troupe/project.json"), MANIFEST)?;
    let reload = call(&mut c, "project.reloadRepoConfig", json!({"projectId":id}));
    assert_eq!(reload["config"]["name"], "Local");
    assert_eq!(reload["config"]["integrationBranch"], "integration");
    assert_ne!(reload["repoConfigBranchMismatch"], true);
    drop((c, server));
    fs::write(repo.join(".troupe/rules.md"), "After restart")?;
    let (_server, mut c) = control(&core);
    let restored = get(&mut c, "project", id);
    assert_eq!(restored["config"]["rules"], "After restart");
    assert_eq!(restored["config"]["name"], "Local");
    assert_eq!(restored["config"]["integrationBranch"], "integration");
    Ok(())
}

#[test]
fn branch_picker_save_and_undo_leave_the_manifest_and_git_branch_alone() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[(".troupe/project.json", MANIFEST)])?;
    let manifest = repo.join(".troupe/project.json");
    let inode = fs::metadata(&manifest)?.ino();
    let (_server, mut c) = control(&core);
    let mut project = call(&mut c, "project.create", project_input(&core));
    let id = project["id"].clone();
    let board = call(&mut c, "projectBoard.get", json!({"projectId":id}));
    let created = call(
        &mut c,
        "project.createBranch",
        json!({"projectId":id,"name":"local/test","baseRef":"integration"}),
    );
    assert_eq!(created["createdLocally"], true);
    let mut revision = board["revision"].clone();
    for branch in ["local/test", "offline/draft"] {
        let saved = call(
            &mut c,
            "project.updateIntegrationBranch",
            json!({
                "projectId":id,"expectedRevision":revision,"integrationBranch":branch
            }),
        );
        revision = saved["revision"].clone();
        assert_eq!(saved["integrationBranch"], branch);
        assert_eq!(fs::read_to_string(&manifest)?, MANIFEST);
    }
    let undone = call(
        &mut c,
        "projectBoard.undo",
        json!({"projectId":id,"expectedRevision":revision,"steps":2}),
    );
    assert_eq!(undone["integrationBranch"], "integration");
    git(&repo, &["show-ref", "--verify", "refs/heads/local/test"]);
    project["config"]["integrationBranch"] = json!("bad..branch");
    assert_eq!(edit(&mut c, "project", &project)["error"]["code"], -32602);
    project["config"]["integrationBranch"] = json!("manual/next");
    assert_eq!(
        edit(&mut c, "project", &project)["result"]["config"]["integrationBranch"],
        "manual/next"
    );
    assert_eq!(fs::metadata(&manifest)?.ino(), inode);
    assert_eq!(fs::read_to_string(&manifest)?, MANIFEST);
    Ok(())
}

#[test]
fn isolation_local_updates_ignore_external_changes_and_stale_fingerprints() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[(".troupe/project.json", MANIFEST)])?;
    let path = repo.join(".troupe/project.json");
    let original = fs::metadata(&path)?.ino();
    let (_server, mut c) = control(&core);
    let mut project = call(&mut c, "project.create", project_input(&core));
    project["config"]["name"] = json!("My repo");
    project["config"]["integrationBranch"] = json!("feature/private");
    let saved = edit(&mut c, "project", &project);
    assert_eq!(saved["result"]["config"], project["config"]);
    assert_eq!(saved["result"]["repoConfigBranchMismatch"], true);
    assert_eq!(fs::read_to_string(&path)?, MANIFEST);
    let external = MANIFEST.replace("Shared", "External");
    fs::write(&path, &external)?;
    project["config"]["integrationBranch"] = json!("integration");
    let mut input = json!({"id":project["id"],"config":project["config"],"expectedRepoConfigFingerprint":"stale"});
    let saved = call(&mut c, "project.update", input.clone());
    assert_ne!(saved["repoConfigBranchMismatch"], true);
    assert_eq!(saved["config"]["name"], "My repo");
    assert_eq!(saved["config"]["integrationBranch"], "integration");
    assert_eq!(fs::metadata(&path)?.ino(), original);
    assert_eq!(fs::read_to_string(&path)?, external);
    input["config"]["rules"] = json!("Shared edit");
    assert_eq!(c.rpc("project.update", input)["error"]["code"], 1008);
    Ok(())
}

#[test]
fn isolation_attach_requires_valid_existing_config_and_keeps_local_identity() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let project = call(&mut c, "project.create", project_input(&core));
    let args = json!({"projectId":project["id"]});
    let attach = "project.attachRepoConfig";
    assert_eq!(c.rpc(attach, args.clone())["error"]["code"], -32602);
    let dot = repo.join(".troupe");
    fs::create_dir(&dot)?;
    fs::write(dot.join("project.json"), "{")?;
    assert_eq!(c.rpc(attach, args.clone())["error"]["code"], -32602);
    assert_eq!(get(&mut c, "project", &project["id"]), project);
    fs::write(dot.join("project.json"), MANIFEST)?;
    fs::write(dot.join("rules.md"), "Team policy")?;
    let existing = c.rpc("project.initRepoConfig", args.clone());
    assert_eq!(existing["error"]["data"]["hasDotTroupe"], true);
    let attached = call(&mut c, attach, args.clone());
    assert_eq!(attached["repoConfigMode"], "repo");
    assert_eq!(attached["config"]["name"], "Local");
    assert_eq!(attached["config"]["integrationBranch"], "integration");
    assert_eq!(attached["config"]["rules"], "Team policy");
    assert_eq!(c.rpc(attach, args)["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(dot.join("project.json"))?, MANIFEST);
    Ok(())
}

#[test]
fn isolation_attach_never_replaces_linked_rules() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let project = call(&mut c, "project.create", project_input(&core));
    let source = core.root().join("linked.md");
    fs::write(&source, "Linked")?;
    call(
        &mut c,
        "config.import",
        json!({
            "source":{"path":source},"target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"link","pathReplacements":{}
        }),
    );
    fs::create_dir(repo.join(".troupe"))?;
    fs::write(repo.join(".troupe/project.json"), MANIFEST)?;
    let linked = fs::read(&source)?;
    let denied = c.rpc(
        "project.attachRepoConfig",
        json!({"projectId":project["id"]}),
    );
    assert_eq!(denied["error"]["code"], -32602);
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("linked")
    );
    assert!(get(&mut c, "project", &project["id"])["rulesLink"].is_object());
    assert!(fs::symlink_metadata(&source)?.is_symlink());
    assert_eq!(fs::read(source)?, linked);
    Ok(())
}

#[test]
fn isolation_detach_preserves_configuration_and_clears_only_local_binding_state() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let mut manifest: Value = serde_json::from_str(MANIFEST)?;
    manifest["prepareCommand"] = json!("printf shared");
    let dashboard = json!({"schemaVersion":1,
        "widgets":[{"id":"quality","title":"Quality","modes":["kpi"],"collector":{"command":"printf","args":["ok"],"workingMode":"L0","envAllowlist":[]}}],
        "layout":[{"widgetId":"quality","mode":"kpi","x":0,"y":0,"w":1,"h":1}]});
    let repo = role_repo(
        &core,
        &[
            (".troupe/project.json", &manifest.to_string()),
            (".troupe/rules.md", "Policy"),
            (".troupe/manager.md", "Plan"),
            (".troupe/roles/rd.md", "Build"),
            (".troupe/dashboard.json", &dashboard.to_string()),
        ],
    )?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let id = &manager["projectId"];
    let args = json!({"projectId":id});
    let project = get(&mut c, "project", id);
    let team_id = &manager["config"]["defaultTeamId"];
    let team = get(&mut c, "team", team_id);
    let before = call(&mut c, "projectBoard.get", args.clone());
    let data = core.root().join("data");
    let board_path = data
        .join("config/project-boards")
        .join(format!("{}.json", id.as_str().unwrap()));
    let board = || -> Result<Value> { Ok(serde_json::from_slice(&fs::read(&board_path)?)?) };
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    let approvals = || {
        db.query_row(
            "SELECT count(*) FROM project_command_approvals WHERE project_id=?1",
            [id.as_str().unwrap()],
            |r| r.get::<_, u64>(0),
        )
    };
    assert!(board()?["repoDashboard"].is_string());
    assert_eq!(approvals()?, 1);
    let detach = "project.detachRepoConfig";
    db.execute_batch("CREATE TRIGGER reject_detach BEFORE INSERT ON events WHEN json_extract(NEW.event,'$.kind')='projectBoardChanged' BEGIN SELECT RAISE(ABORT,'reject detach'); END;")?;
    assert!(c.rpc(detach, args.clone())["error"].is_object());
    assert_eq!(get(&mut c, "project", id), project);
    assert_eq!(approvals()?, 1);
    assert!(board()?["repoDashboard"].is_string());
    db.execute_batch("DROP TRIGGER reject_detach")?;
    let local = call(&mut c, detach, args.clone());
    assert_eq!(local["repoConfigMode"], "local");
    assert_eq!(local["config"], project["config"]);
    assert!(local["repoConfigFingerprint"].is_null());
    assert!(local["repoRoles"].is_null());
    assert_eq!(local["commandApprovals"], json!([]));
    assert_eq!(approvals()?, 0);
    let saved = board()?;
    assert!(saved.get("repoDashboard").is_none());
    assert_eq!(saved["layout"], dashboard["layout"]);
    assert_eq!(saved["customWidgets"], dashboard["widgets"]);
    assert_eq!(get(&mut c, "manager", &manager["id"]), manager);
    assert_eq!(get(&mut c, "team", team_id), team);
    assert_eq!(c.rpc(detach, args.clone())["error"]["code"], -32602);
    assert!(
        git(&repo, &["status", "--porcelain", "--", ".troupe"])
            .trim()
            .is_empty()
    );
    drop((c, server));
    let (_server, mut c) = control(&core);
    assert_eq!(get(&mut c, "project", id), local);
    let after = call(&mut c, "projectBoard.get", args);
    assert_eq!(after["layout"], before["layout"]);
    assert_eq!(after["customWidgets"], before["customWidgets"]);
    Ok(())
}

#[test]
fn isolation_detach_rejects_referenced_synthetic_roles_until_bound() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            &MANIFEST.replace("\"rd\"", "\"writer\""),
        )],
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let id = &manager["projectId"];
    let args = json!({"projectId":id});
    let team_id = &manager["config"]["defaultTeamId"];
    for status in ["unresolved", "projectOnly"] {
        if status == "projectOnly" {
            call(
                &mut c,
                "project.resolveRepoRole",
                json!({"projectId":id,"role":"writer","action":"projectOnly"}),
            );
        }
        let project = get(&mut c, "project", id);
        assert_eq!(project["repoRoles"][0]["status"], status);
        let team = get(&mut c, "team", team_id);
        let denied = c.rpc("project.detachRepoConfig", args.clone());
        assert_eq!(denied["error"]["code"], -32602);
        let error = denied["error"]["message"].as_str().unwrap();
        assert!(error.contains("writer") && error.contains("global") && error.contains("remove"));
        assert_eq!(get(&mut c, "project", id), project);
        assert_eq!(get(&mut c, "team", team_id), team);
    }
    call(
        &mut c,
        "project.resolveRepoRole",
        json!({"projectId":id,"role":"writer","action":"bindExisting","roleId":"role:rd"}),
    );
    assert_eq!(
        call(&mut c, "project.detachRepoConfig", args)["repoConfigMode"],
        "local"
    );
    assert_eq!(
        get(&mut c, "team", team_id)["config"]["roles"][0]["roleId"],
        "role:rd"
    );
    assert!(git(&repo, &["status", "--porcelain"]).trim().is_empty());
    Ok(())
}

#[test]
fn isolation_detach_keeps_primary_command_override_and_unopened_dashboard() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let mut manifest: Value = serde_json::from_str(MANIFEST)?;
    manifest["prepareCommand"] = json!("printf shared");
    let dashboard = r#"{"schemaVersion":1,"layout":[{"widgetId":"builtin:ci-health","mode":"kpi","x":0,"y":0,"w":1,"h":1}],"widgets":[]}"#;
    role_repo(
        &core,
        &[
            (".troupe/project.json", &manifest.to_string()),
            (".troupe/dashboard.json", dashboard),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let mut input = project_input(&core);
    input["machineCommands"] =
        json!({(core_id(&core)):{"kind":"override","prepareCommand":"printf local"}});
    let project = call(&mut c, "project.create", input);
    let local = call(
        &mut c,
        "project.detachRepoConfig",
        json!({"projectId":project["id"]}),
    );
    assert_eq!(local["config"]["prepareCommand"], "printf local");
    let path = core
        .root()
        .join("data/config/project-boards")
        .join(format!("{}.json", project["id"].as_str().unwrap()));
    let board: Value = serde_json::from_slice(&fs::read(path)?)?;
    assert_eq!(
        board["layout"],
        serde_json::from_str::<Value>(dashboard)?["layout"]
    );
    assert!(board.get("repoDashboard").is_none());
    Ok(())
}

#[test]
fn init_repo_config_exports_local_project_and_reload_is_idempotent() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "printf prepare", json!([]));
    let project_id = manager["projectId"].clone();
    let initialized = call(
        &mut c,
        "project.initRepoConfig",
        json!({"projectId":project_id}),
    );
    assert_eq!(initialized["repoConfigMode"], "repo", "{initialized}");
    let exported: Value = serde_json::from_slice(&fs::read(repo.join(".troupe/project.json"))?)?;
    assert_eq!(exported["name"], "sample");
    assert_eq!(exported["integrationBranch"], "integration");
    let probe = call(
        &mut c,
        "project.probeDirectory",
        json!({"machineId":core_id(&core),"path":repo}),
    );
    assert_eq!(probe["dotTroupe"]["name"], exported["name"]);
    assert_eq!(
        probe["dotTroupe"]["integrationBranch"],
        exported["integrationBranch"]
    );
    assert_eq!(initialized["commandApprovals"][0]["status"], "approved");
    let reloaded = call(
        &mut c,
        "project.reloadRepoConfig",
        json!({"projectId":project_id}),
    );
    assert_eq!(reloaded["repoConfigMode"], "repo", "{reloaded}");
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(repo.join(".troupe/project.json"))?)?,
        exported
    );
    Ok(())
}

fn sparse_rename(c: &mut Client, project: &Value) {
    let mut config = project["config"].clone();
    config["name"] = json!("Renamed");
    let fields = config.as_object_mut().unwrap();
    for key in ["rules", "cleanupCommand", "trackerUrl"] {
        fields.remove(key);
    }
    let saved = call(
        c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    assert_eq!(saved["config"]["name"], "Renamed");
}

fn after_local_edit(c: &mut Client, method: &str, input: Value) -> Value {
    let mut reply = c.rpc(method, input);
    assert!(
        reply.get("result").is_some(),
        "{method} must compare revisions from Catalog::read before and after repository I/O: {reply}"
    );
    reply["result"].take()
}

#[test]
fn revision_attach_after_sparse_local_update() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(
        &core,
        &[
            (".troupe/project.json", MANIFEST),
            (".troupe/rules.md", "Imported"),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let mut input = project_input(&core);
    input["useRepoConfig"] = json!(false);
    let project = call(&mut c, "project.create", input);
    sparse_rename(&mut c, &project);
    let attached = after_local_edit(
        &mut c,
        "project.attachRepoConfig",
        json!({"projectId":project["id"]}),
    );
    assert_eq!(attached["repoConfigMode"], "repo");
    assert_eq!(attached["config"]["name"], "Renamed");
    assert_eq!(attached["config"]["rules"], "Imported");
    Ok(())
}

#[test]
fn revision_reload_after_sparse_repo_update() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[(".troupe/project.json", MANIFEST)])?;
    let (_server, mut c) = control(&core);
    let project = call(&mut c, "project.create", project_input(&core));
    sparse_rename(&mut c, &project);
    fs::write(repo.join(".troupe/rules.md"), "Reloaded")?;
    let reloaded = after_local_edit(
        &mut c,
        "project.reloadRepoConfig",
        json!({"projectId":project["id"]}),
    );
    assert_eq!(reloaded["config"]["name"], "Renamed");
    assert_eq!(reloaded["config"]["rules"], "Reloaded");
    Ok(())
}

#[test]
fn revision_worktree_start_refreshes_after_sparse_repo_update() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[(".troupe/project.json", MANIFEST)])?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"Draft"}),
    );
    let project = get(&mut c, "project", &manager["projectId"]);
    sparse_rename(&mut c, &project);
    fs::write(repo.join(".troupe/rules.md"), "For new work")?;
    let worktree = after_local_edit(
        &mut c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"work"}),
    );
    assert_eq!(worktree["frozenTeam"]["projectRules"], "For new work");
    assert_eq!(
        get(&mut c, "project", &project["id"])["config"]["name"],
        "Renamed"
    );
    Ok(())
}

#[test]
fn revision_reload_rejects_a_concurrent_edit_then_accepts_it_on_retry() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    intercept_remote_save(&remote)?;
    let _route = local.add_remote("reload", &remote)?;
    let repo = role_repo(&remote, &[(".troupe/project.json", MANIFEST)])?;
    let (_server, mut c) = control(&local);
    let project = call(&mut c, "project.create", project_input(&remote));
    let path = fs::read_dir(local.root().join("data/config/projects"))?
        .next()
        .unwrap()?
        .path();
    let original = fs::read_to_string(&path)?;
    let edited = original.replacen(r#""Local""#, r#""From disk""#, 1);
    assert_ne!(edited, original);
    fs::write(repo.join(".troupe/rules.md"), "External rules")?;
    let args = json!({"projectId":project["id"]});
    fs::write(remote.root().join("wait-read"), "")?;
    c.send("project.reloadRepoConfig", args.clone());
    wait_for_save(&remote);
    fs::write(&path, &edited)?;
    fs::remove_file(remote.root().join("wait-read"))?;
    let rejected = c.receive();
    assert_eq!(rejected["error"]["code"], 1008, "{rejected}");
    assert_eq!(fs::read_to_string(&path)?, edited);
    let reloaded = after_local_edit(&mut c, "project.reloadRepoConfig", args);
    assert_eq!(reloaded["config"]["name"], "From disk");
    assert_eq!(reloaded["config"]["rules"], "External rules");
    Ok(())
}

#[test]
fn revision_init_after_sparse_local_update() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let project = call(&mut c, "project.create", project_input(&core));
    sparse_rename(&mut c, &project);
    let initialized = after_local_edit(
        &mut c,
        "project.initRepoConfig",
        json!({"projectId":project["id"]}),
    );
    assert_eq!(initialized["repoConfigMode"], "repo");
    let exported: Value = serde_json::from_slice(&fs::read(repo.join(".troupe/project.json"))?)?;
    assert_eq!(exported["name"], "Renamed");
    Ok(())
}

#[test]
fn init_repo_config_allows_portable_paths_and_slash_commands() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let mut input = project_input(&core);
    input["prepareCommand"] = json!("/bin/sh /opt/dev/tool /usr/bin/env");
    input["rules"] = json!("Use /tmp /var/tmp /var/tmp/troupe-target/ /home ~/.cargo/bin /model");
    let project = call(&mut c, "project.create", input.clone());
    let saved = call(
        &mut c,
        "project.initRepoConfig",
        json!({"projectId":project["id"]}),
    );
    assert_eq!(saved["repoConfigMode"], "repo");
    assert_eq!(
        fs::read_to_string(repo.join(".troupe/rules.md"))?,
        input["rules"]
    );
    Ok(())
}

#[test]
fn init_repo_config_confirms_personal_paths_but_blocks_credentials() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let mut input = project_input(&core);
    input["rules"] = json!(r"/Users/alice /home/bob/dev C:\src d:/build \\host\share\tool /tmp");
    let mut project = call(&mut c, "project.create", input);
    let mut args = json!({"projectId":project["id"]});
    let warning = c.rpc("project.initRepoConfig", args.clone());
    assert_eq!(warning["error"]["code"], -32602);
    assert_eq!(
        warning["error"]["data"]["warnings"],
        json!([
            "Check local absolute path /Users/alice in .troupe/rules.md",
            "Check local absolute path /home/bob/dev in .troupe/rules.md",
            r"Check local absolute path C:\src in .troupe/rules.md",
            r"Check local absolute path \\host\share\tool in .troupe/rules.md",
            "Check local absolute path d:/build in .troupe/rules.md",
        ])
    );
    assert!(!repo.join(".troupe").exists());
    project["config"]["rules"] = json!("Authorization: Bearer");
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":project["config"]}),
    );
    args["confirmRepoConfigPaths"] = json!(true);
    let blocked = c.rpc("project.initRepoConfig", args);
    assert_eq!(blocked["error"]["code"], -32602);
    assert_eq!(
        blocked["error"]["message"],
        "Invalid .troupe configuration: Remove credentials from .troupe/rules.md"
    );
    assert!(!repo.join(".troupe").exists());
    Ok(())
}

#[test]
fn init_repo_config_detaches_rules_link_without_overwriting_repository_rules() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let source = core.root().join("legacy-rules.md");
    fs::write(&source, "Legacy rules\n")?;
    call(
        &mut c,
        "config.import",
        json!({
            "source":{"path":source},
            "target":{"kind":"projectRules","projectId":manager["projectId"]},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    let initialized = call(
        &mut c,
        "project.initRepoConfig",
        json!({"projectId":manager["projectId"]}),
    );
    assert_eq!(initialized["repoConfigMode"], "repo", "{initialized}");
    assert!(initialized["rulesLink"].is_null(), "{initialized}");
    assert_eq!(fs::read_to_string(&source)?, "Legacy rules\n");
    assert!(fs::symlink_metadata(&source)?.is_file());
    assert_eq!(
        fs::read_to_string(repo.join(".troupe/rules.md"))?,
        "Legacy rules\n"
    );
    Ok(())
}

#[test]
fn probe_directory_reports_strict_repo_errors_and_prefers_stable_role_ids() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let probe_input = json!({"machineId":core_id(&core),"path":repo});
    assert_eq!(
        call(&mut c, "project.probeDirectory", probe_input.clone())["hasDotTroupe"],
        false
    );
    fs::create_dir(repo.join(".troupe"))?;
    fs::write(
        repo.join(".troupe/project.json"),
        r#"{"schemaVersion":1,"roles":[{"role":"rd","name":"Other","writesCode":true}],"prepareCommand":"echo ok"}"#,
    )?;
    let role = call(
        &mut c,
        "role.create",
        json!({"name":"RD","instructions":"","writesCode":true}),
    );
    let mut probe = || call(&mut c, "project.probeDirectory", probe_input.clone());
    let summary = probe();
    assert_eq!(summary["hasDotTroupe"], true, "{summary}");
    assert_eq!(summary["dotTroupe"]["roles"][0]["matchedRoleId"], "role:rd");
    assert_eq!(summary["dotTroupe"]["roles"][0]["hasGlobalRole"], true);
    assert_ne!(role["id"], "role:rd");
    fs::write(
        repo.join(".troupe/project.json"),
        r#"{"schemaVersion":2,"roles":[]}"#,
    )?;
    assert!(probe()["dotTroupe"]["error"].is_string());
    fs::write(
        repo.join(".troupe/project.json"),
        r#"{"schemaVersion":1,"roles":[],"rules":"API_KEY=secret"}"#,
    )?;
    assert!(probe()["dotTroupe"]["error"].is_string());
    fs::remove_file(repo.join(".troupe/project.json"))?;
    fs::remove_dir(repo.join(".troupe"))?;
    symlink(repo.join(".troupe-missing"), repo.join(".troupe"))?;
    let symlinked = probe();
    assert_eq!(symlinked["hasDotTroupe"], true, "{symlinked}");
    assert!(symlinked["dotTroupe"]["error"].is_string());
    Ok(())
}

#[test]
fn project_only_role_keeps_read_only_permissions_when_starting_a_worktree() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[
            (
                ".troupe/project.json",
                r#"{"schemaVersion":1,"integrationBranch":"integration","roles":[{"role":"custom","name":"Custom","writesCode":false,"count":0}]}"#,
            ),
            (".troupe/roles/custom.md", "Project override"),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let project = call(
        &mut c,
        "project.create",
        json!({"name":"Shared","repository":"repo","primaryMachineId":core_id(&core),"repositories":[{"machineId":core_id(&core),"path":repo}]}),
    );
    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"Engineering","roles":[{"roleId":"role:rd","cliOrder":[cli["id"]],"count":0,"overrides":"Project override","skills":[]}]}}),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({"projectId":project["id"],"config":{"name":"manager","scope":"","defaultTeamId":team["id"],"cliOrder":[cli["id"]],"handbook":""}}),
    );
    let resolved = call(
        &mut c,
        "project.resolveRepoRole",
        json!({"projectId":project["id"],"role":"custom","action":"projectOnly"}),
    );
    assert_eq!(resolved["repoRoles"][0]["status"], "projectOnly");
    assert!(resolved["repoRoles"][0]["roleId"].is_null());
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"readonly"}),
    );
    let worktree = call(
        &mut c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"readonly"}),
    );
    assert_eq!(
        worktree["frozenTeam"]["roles"][0]["config"]["writesCode"], false,
        "{worktree}"
    );
    assert_eq!(
        worktree["frozenTeam"]["team"]["config"]["roles"][0]["overrides"],
        "Project override"
    );
    Ok(())
}

#[test]
fn unresolved_repo_role_supports_project_only_without_touching_manifest() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            r#"{"schemaVersion":1,"name":"Shared","roles":[{"role":"custom","name":"Custom","writesCode":false}]}"#,
        )],
    )?;
    let (_server, mut c) = control(&core);
    let project = call(
        &mut c,
        "project.create",
        json!({"name":"Shared","repository":"repo","primaryMachineId":core_id(&core),"repositories":[{"machineId":core_id(&core),"path":repo}]}),
    );
    let project_id = project["id"].clone();
    assert_eq!(project["repoRoles"][0]["status"], "unresolved", "{project}");
    let before = fs::read_to_string(repo.join(".troupe/project.json"))?;
    let resolved = call(
        &mut c,
        "project.resolveRepoRole",
        json!({"projectId":project_id,"role":"custom","action":"projectOnly"}),
    );
    assert_eq!(
        resolved["repoRoles"][0]["status"], "projectOnly",
        "{resolved}"
    );
    assert_eq!(resolved["repoRoles"][0]["writesCode"], false);
    assert_eq!(
        fs::read_to_string(repo.join(".troupe/project.json"))?,
        before
    );
    Ok(())
}

#[test]
fn bind_existing_keeps_repo_manifest_unchanged() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            r#"{"schemaVersion":1,"name":"Shared","roles":[{"role":"custom","name":"Custom","writesCode":true}]}"#,
        )],
    )?;
    let (_server, mut c) = control(&core);
    let project = call(
        &mut c,
        "project.create",
        json!({"name":"Shared","repository":"repo","primaryMachineId":core_id(&core),"repositories":[{"machineId":core_id(&core),"path":repo}]}),
    );
    let before = fs::read(repo.join(".troupe/project.json"))?;
    let resolved = call(
        &mut c,
        "project.resolveRepoRole",
        json!({"projectId":project["id"],"role":"custom","action":"bindExisting","roleId":"role:rd"}),
    );
    assert_eq!(resolved["repoRoles"][0]["status"], "bound", "{resolved}");
    assert_eq!(fs::read(repo.join(".troupe/project.json"))?, before);
    assert!(git(&repo, &["status", "--porcelain"]).trim().is_empty());
    Ok(())
}

#[test]
fn project_only_keeps_layer_two_to_three_monotonicity() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[
            (
                ".troupe/project.json",
                r#"{"schemaVersion":1,"name":"Shared","roles":[{"role":"custom","name":"Custom","writesCode":false,"count":0}]}"#,
            ),
            (".troupe/rules.md", "## Prohibited actions\n- push"),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let project = call(
        &mut c,
        "project.create",
        json!({"name":"Shared","repository":"repo","primaryMachineId":core_id(&core),"repositories":[{"machineId":core_id(&core),"path":repo}]}),
    );
    call(
        &mut c,
        "project.resolveRepoRole",
        json!({"projectId":project["id"],"role":"custom","action":"projectOnly"}),
    );
    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[]}),
    );
    let synthetic = format!(
        "role:repo:{}:custom",
        project["id"].as_str().unwrap().replace(':', "_")
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"Engineering","roles":[{"roleId":synthetic,"cliOrder":[cli["id"]],"count":0,"overrides":"","skills":[]}]}}),
    );
    let rejected = c.rpc(
        "team.update",
        json!({"id":team["id"],"config":{"name":"Engineering","roles":[{"roleId":synthetic,"cliOrder":[cli["id"]],"count":0,"overrides":"## Allowed actions\n- push","skills":[]}]}}),
    );
    assert_eq!(rejected["error"]["code"], 1001, "{rejected}");
    Ok(())
}

#[test]
fn init_repo_config_preserves_rejected_and_pending_collector_approvals() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let project_id = manager["projectId"].clone();
    let mut board = call(&mut c, "projectBoard.get", json!({"projectId":project_id}));
    let widget = |id: &str| json!({"id":id,"title":id,"modes":["kpi"],"collector":{"command":"printf","args":["{}"],"workingMode":"L0","envAllowlist":[]}});
    board = call(
        &mut c,
        "projectBoard.upsertWidget",
        json!({"projectId":project_id,"expectedRevision":board["revision"],"widget":widget("custom:rejected")}),
    );
    let rejected = &board["approvals"][0];
    board = call(
        &mut c,
        "projectBoard.decideApproval",
        json!({"projectId":project_id,"expectedRevision":board["revision"],"widgetId":"custom:rejected","fingerprint":rejected["fingerprint"],"approve":false}),
    );
    let _pending = call(
        &mut c,
        "projectBoard.upsertWidget",
        json!({"projectId":project_id,"expectedRevision":board["revision"],"widget":widget("custom:pending")}),
    );
    let initialized = call(
        &mut c,
        "project.initRepoConfig",
        json!({"projectId":project_id}),
    );
    assert_eq!(initialized["repoConfigMode"], "repo", "{initialized}");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let status = |widget: &str| {
        db.query_row(
            "SELECT status FROM project_collector_approvals WHERE project_id=?1 AND widget_id=?2",
            rusqlite::params![project_id.as_str().unwrap(), widget],
            |row| row.get::<_, String>(0),
        )
    };
    assert_eq!(status("custom:rejected")?, "Rejected");
    assert_eq!(status("custom:pending")?, "PendingApproval");
    assert!(repo.join(".troupe/dashboard.json").is_file());
    Ok(())
}

#[test]
fn init_repo_config_accepts_dashboard_without_custom_widgets() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let project_id = manager["projectId"].as_str().unwrap();
    call(&mut c, "projectBoard.get", json!({"projectId":project_id}));
    let board = core
        .root()
        .join("data/config/project-boards")
        .join(format!("{project_id}.json"));
    fs::write(&board, r#"{"revision":0,"layout":[]}"#)?;
    let initialized = call(
        &mut c,
        "project.initRepoConfig",
        json!({"projectId":project_id}),
    );
    assert_eq!(initialized["repoConfigMode"], "repo", "{initialized}");
    assert!(!repo.join(".troupe/dashboard.json").exists());
    Ok(())
}

fn repo_with_metrics(core: &HcSession, extra: &[(&str, &str)]) -> Result<std::path::PathBuf> {
    let mut files = vec![
        ("scripts/comment-debt.json", r#"{"lib.rs":1}"#),
        (
            "protocol/openrpc.json",
            r#"{"methods":[{"name":"project.get"}]}"#,
        ),
        ("protocol/client.md", "project.get"),
    ];
    files.extend_from_slice(extra);
    role_repo(core, &files)
}

fn detected_layout() -> Value {
    json!([
        {"widgetId":"builtin:module-heatmap","mode":"table","x":0,"y":0,"w":2,"h":2},
        {"widgetId":"builtin:troupe-debt-overview","mode":"kpi","x":3,"y":1,"w":1,"h":1},
        {"widgetId":"builtin:troupe-debt-trend","mode":"bar","x":1,"y":4,"w":3,"h":2},
        {"widgetId":"builtin:troupe-protocol-trace","mode":"table","x":0,"y":7,"w":2,"h":2}
    ])
}

fn collected_board(c: &mut Client, read: &Value) -> Value {
    wait_for(
        || call(c, "projectBoard.get", read.clone()),
        |board| board["snapshots"]["builtin:troupe-protocol-trace"].is_object(),
    )
}

#[test]
fn repo_dashboard_exports_detected_builtins_and_restores_their_layout() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = repo_with_metrics(&core, &[])?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let id = &manager["projectId"];
    let read = json!({"projectId":id});
    let board = collected_board(&mut c, &read);
    let layout = detected_layout();
    call(
        &mut c,
        "projectBoard.setLayout",
        json!({"projectId":id,"expectedRevision":board["revision"],"layout":layout}),
    );
    let initialized = call(&mut c, "project.initRepoConfig", read.clone());
    assert_eq!(initialized["repoConfigMode"], "repo");
    let dashboard = repo.join(".troupe/dashboard.json");
    let exported = fs::read(&dashboard)?;
    assert_eq!(
        serde_json::from_slice::<Value>(&exported)?["layout"],
        layout
    );
    assert_eq!(
        call(&mut c, "projectBoard.get", read.clone())["layout"],
        layout
    );
    call(&mut c, "project.reloadRepoConfig", read.clone());
    assert_eq!(
        call(&mut c, "projectBoard.get", read.clone())["layout"],
        layout
    );
    drop((c, server));
    fs::write(repo.join(".troupe/rules.md"), "Updated while stopped")?;
    let (_server, mut c) = control(&core);
    let restored = get(&mut c, "project", id);
    assert_eq!(restored["repoConfigMode"], "repo");
    assert_eq!(restored["config"]["rules"], "Updated while stopped");
    assert_eq!(call(&mut c, "projectBoard.get", read)["layout"], layout);
    assert_eq!(fs::read(dashboard)?, exported);
    Ok(())
}

#[test]
fn repo_dashboard_hides_inactive_builtins_and_keeps_approvals_separate() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let mut layout = detected_layout();
    layout.as_array_mut().unwrap().extend([
        json!({"widgetId":"builtin:ci-health","mode":"kpi","x":0,"y":2,"w":1,"h":1}),
        json!({"widgetId":"builtin:pr-first-pass","mode":"line","x":1,"y":2,"w":1,"h":1}),
        json!({"widgetId":"builtin:pr-cadence","mode":"bar","x":2,"y":2,"w":1,"h":1}),
        json!({"widgetId":"builtin:open-issues","mode":"kpi","x":3,"y":2,"w":1,"h":1}),
    ]);
    let dashboard = json!({
        "schemaVersion":1, "layout":layout,
        "widgets":[{"id":"quality","title":"Quality","modes":["kpi"],
            "collector":{"command":"printf","args":["ok"],"workingMode":"L0","envAllowlist":[]}}]
    });
    let repo = repo_with_metrics(
        &core,
        &[
            (
                ".troupe/project.json",
                r#"{"schemaVersion":1,"roles":[],"integrationBranch":"integration","prepareCommand":"printf prepare"}"#,
            ),
            (".troupe/dashboard.json", &dashboard.to_string()),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let project = call(&mut c, "project.create", project_input(&core));
    let id = &project["id"];
    let read = json!({"projectId":id});
    let project = call(&mut c, "project.reloadRepoConfig", read.clone());
    assert_eq!(project["commandApprovals"][0]["status"], "pending");
    let decided = call(
        &mut c,
        "project.decideCommandApproval",
        json!({"projectId":id,"kind":"prepare","approve":true,"fingerprint":project["commandApprovals"][0]["fingerprint"]}),
    );
    assert_eq!(decided["commandApprovals"][0]["status"], "approved");
    let first = call(&mut c, "projectBoard.get", read.clone());
    assert_eq!(first["layout"], json!([layout[0]]));
    assert_eq!(first["approvals"][0]["status"], "PendingApproval");
    let widgets = first["widgets"].as_array().unwrap();
    for tile in &layout.as_array().unwrap()[1..] {
        assert!(!widgets.iter().any(|w| w["id"] == tile["widgetId"]));
    }
    let board = collected_board(&mut c, &read);
    assert_eq!(board["layout"], detected_layout());
    assert_eq!(board["approvals"], first["approvals"]);
    assert!(git(&repo, &["status", "--porcelain"]).is_empty());
    Ok(())
}

#[test]
fn repo_dashboard_layout_and_undo_preserve_undetected_placements() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let layout = detected_layout();
    let dashboard = json!({"schemaVersion":1,"widgets":[],"layout":layout});
    let repo = role_repo(
        &core,
        &[
            (
                ".troupe/project.json",
                r#"{"schemaVersion":1,"roles":[],"integrationBranch":"integration"}"#,
            ),
            (".troupe/dashboard.json", &dashboard.to_string()),
            ("scripts/comment-debt.json", "{}"),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let project = call(&mut c, "project.create", project_input(&core));
    let id = &project["id"];
    let read = json!({"projectId":id});
    let board = wait_for(
        || call(&mut c, "projectBoard.get", read.clone()),
        |board| board["snapshots"]["builtin:troupe-debt-overview"].is_object(),
    );
    assert_eq!(board["layout"], json!([layout[0], layout[1], layout[2]]));
    let mut overlapping = board["layout"].clone();
    overlapping[0]["y"] = layout[3]["y"].clone();
    for invalid in [&layout, &overlapping] {
        let rejected = c.rpc(
            "projectBoard.setLayout",
            json!({"projectId":id,"expectedRevision":board["revision"],"layout":invalid}),
        );
        assert_eq!(rejected["error"]["code"], -32602, "{rejected}");
    }
    assert!(git(&repo, &["status", "--porcelain"]).is_empty());
    let mut visible = board["layout"].clone();
    visible[0]["mode"] = json!("heatmap");
    let saved = call(
        &mut c,
        "projectBoard.setLayout",
        json!({"projectId":id,"expectedRevision":board["revision"],"layout":visible}),
    );
    let path = repo.join(".troupe/dashboard.json");
    let shared = || -> Result<Value> { Ok(serde_json::from_slice(&fs::read(&path)?)?) };
    assert_eq!(saved["layout"], visible);
    assert_eq!(shared()?["layout"][3], layout[3]);
    let undone = call(
        &mut c,
        "projectBoard.undo",
        json!({"projectId":id,"expectedRevision":saved["revision"]}),
    );
    assert_eq!(undone["layout"], board["layout"]);
    assert_eq!(shared()?["layout"], layout);
    Ok(())
}

#[test]
fn repo_dashboard_rejects_invalid_placements_before_registration() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[
            (".troupe/project.json", MANIFEST),
            (
                ".troupe/dashboard.json",
                r#"{"schemaVersion":1,"widgets":[],"layout":[]}"#,
            ),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let input = project_input(&core);
    let path = repo.join(".troupe/dashboard.json");
    let layout = detected_layout();
    for (field, value, reason) in [
        (
            "widgetId",
            json!("builtin:unknown-widget"),
            "Unknown Widget",
        ),
        ("widgetId", json!("custom:missing"), "Unknown Widget"),
        ("mode", json!("heatmap"), "Unsupported Widget mode"),
        (
            "widgetId",
            layout[0]["widgetId"].clone(),
            "Duplicate Widget placement",
        ),
        ("x", json!(0), "Widget overlaps another placement"),
        ("x", json!(4), "Widget exceeds grid width"),
        ("w", json!(0), "Width must be between 1 and 4"),
        ("h", json!(3), "Height must be between 1 and 2"),
    ] {
        let mut invalid = layout.clone();
        invalid[1][field] = value;
        let raw = json!({"schemaVersion":1,"widgets":[],"layout":invalid}).to_string();
        fs::write(&path, &raw)?;
        let before = git(&repo, &["status", "--porcelain"]);
        let rejected = c.rpc("project.create", input.clone());
        assert_eq!(rejected["error"]["code"], -32602, "{rejected}");
        assert_eq!(
            rejected["error"]["data"]["fieldErrors"],
            json!([{"path":format!("layout[1].{field}"),"message":reason}])
        );
        assert_eq!(call(&mut c, "project.list", json!({})), json!([]));
        assert_eq!(fs::read_to_string(&path)?, raw);
        assert_eq!(git(&repo, &["status", "--porcelain"]), before);
    }
    Ok(())
}

#[test]
fn remote_init_repo_config_uploads_large_rules() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    let _route = local.add_remote("worker", &remote)?;
    let repo = role_repo(&remote, &[])?;
    let (_server, mut c) = control(&local);
    let project = call(&mut c, "project.create", project_input(&remote));
    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"Engineering","roles":[{"roleId":"role:rd","cliOrder":[cli["id"]],"count":0,"overrides":"","skills":[]}]}}),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({"projectId":project["id"],"config":{"name":"manager","scope":"","defaultTeamId":team["id"],"cliOrder":[cli["id"]],"handbook":""}}),
    );
    let mut local_project = get(&mut c, "project", &project["id"]);
    let rules = "portable rules\n".repeat(20 * 1024);
    local_project["config"]["rules"] = json!(rules);
    call(
        &mut c,
        "project.update",
        json!({"id":local_project["id"],"config":local_project["config"]}),
    );
    let initialized = call(
        &mut c,
        "project.initRepoConfig",
        json!({"projectId":manager["projectId"]}),
    );
    assert_eq!(initialized["repoConfigMode"], "repo", "{initialized}");
    assert_eq!(fs::read_to_string(repo.join(".troupe/rules.md"))?, rules);
    Ok(())
}

#[test]
fn unresolved_repo_role_can_be_promoted_to_global() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            r#"{"schemaVersion":1,"name":"Shared","roles":[{"role":"custom","name":"Custom","writesCode":true}]}"#,
        )],
    )?;
    let (_server, mut c) = control(&core);
    let project = call(
        &mut c,
        "project.create",
        json!({"name":"Shared","repository":"repo","primaryMachineId":core_id(&core),"repositories":[{"machineId":core_id(&core),"path":repo}]}),
    );
    let resolved = call(
        &mut c,
        "project.resolveRepoRole",
        json!({"projectId":project["id"],"role":"custom","action":"createGlobal"}),
    );
    assert_eq!(resolved["repoRoles"][0]["status"], "bound", "{resolved}");
    assert!(resolved["repoRoles"][0]["roleId"].is_string());
    Ok(())
}

#[test]
fn duplicate_repo_role_slugs_report_the_global_role_conflict() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            r#"{"schemaVersion":1,"name":"Shared","roles":[{"role":"rd","name":"RD","writesCode":true},{"role":"rd-copy","name":"RD","writesCode":true}]}"#,
        )],
    )?;
    let (_server, mut c) = control(&core);
    let result = c.rpc(
        "project.create",
        json!({"name":"Shared","repository":"repo","primaryMachineId":core_id(&core),"repositories":[{"machineId":core_id(&core),"path":repo}]}),
    );
    assert_eq!(result["error"]["code"], -32602, "{result}");
    assert!(
        result["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("rd") && message.contains("rd-copy"))
    );
    Ok(())
}

#[test]
fn freeze_team_filters_zero_count_unresolved_roles_without_misalignment() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            r#"{"schemaVersion":1,"name":"Shared","integrationBranch":"integration","roles":[{"role":"custom","name":"Custom","writesCode":false,"count":0},{"role":"rd","name":"RD","writesCode":true,"count":1},{"role":"reviewer","name":"Reviewer","writesCode":false,"count":1}]}"#,
        )],
    )?;
    let (_server, mut c) = control(&core);
    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({"name":"Shared","repository":"repo","primaryMachineId":core_id(&core),"repositories":[{"machineId":core_id(&core),"path":repo}]}),
    );
    let synthetic = format!(
        "role:repo:{}:custom",
        project["id"].as_str().unwrap().replace(':', "_")
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"Engineering","roles":[
            {"roleId":synthetic,"cliOrder":[cli["id"]],"count":0,"overrides":"","skills":[]},
            {"roleId":"role:rd","cliOrder":[cli["id"]],"count":1,"overrides":"","skills":[]},
            {"roleId":"role:reviewer","cliOrder":[cli["id"]],"count":1,"overrides":"","skills":[]}
        ]}}),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({"projectId":project["id"],"config":{"name":"manager","scope":"","defaultTeamId":team["id"],"cliOrder":[cli["id"]],"handbook":""}}),
    );
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"aligned"}),
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"aligned"}),
    );
    let frozen = &wt["frozenTeam"];
    assert_eq!(
        frozen["team"]["config"]["roles"].as_array().unwrap().len(),
        2
    );
    assert_eq!(frozen["roles"].as_array().unwrap().len(), 2);
    for (member, role) in frozen["team"]["config"]["roles"]
        .as_array()
        .unwrap()
        .iter()
        .zip(frozen["roles"].as_array().unwrap())
    {
        assert_eq!(member["roleId"], role["id"]);
    }
    assert_eq!(frozen["roles"][0]["id"], "role:rd");
    assert_eq!(frozen["roles"][0]["config"]["writesCode"], true);
    assert_eq!(frozen["roles"][1]["id"], "role:reviewer");
    assert_eq!(frozen["roles"][1]["config"]["writesCode"], false);
    let denied = c.rpc(
        "pane.create",
        json!({"worktreeId":wt["id"],"role":synthetic,"name":""}),
    );
    assert_eq!(denied["error"]["code"], -32602, "{denied}");
    Ok(())
}

#[test]
fn unresolved_role_with_count_is_rejected_before_worktree_creation() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            r#"{"schemaVersion":1,"name":"Shared","integrationBranch":"integration","roles":[{"role":"custom","name":"Custom","writesCode":true,"count":1}]}"#,
        )],
    )?;
    let (_server, mut c) = control(&core);
    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({"name":"Shared","repository":"repo","primaryMachineId":core_id(&core),"repositories":[{"machineId":core_id(&core),"path":repo}]}),
    );
    let synthetic = format!(
        "role:repo:{}:custom",
        project["id"].as_str().unwrap().replace(':', "_")
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"Engineering","roles":[{"roleId":synthetic,"cliOrder":[cli["id"]],"count":1,"overrides":"","skills":[]}]}}),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({"projectId":project["id"],"config":{"name":"manager","scope":"","defaultTeamId":team["id"],"cliOrder":[cli["id"]],"handbook":""}}),
    );
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"unresolved"}),
    );
    let denied = c.rpc(
        "worktree.create",
        json!({"sessionId":session["id"],"name":"unresolved"}),
    );
    assert_eq!(denied["error"]["code"], -32602, "{denied}");
    Ok(())
}

#[test]
fn frozen_role_survives_external_resolution_change_for_on_demand_pane() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            ".troupe/project.json",
            r#"{"schemaVersion":1,"name":"Shared","integrationBranch":"integration","roles":[{"role":"rd","name":"RD","writesCode":true,"count":0}]}"#,
        )],
    )?;
    let (_server, mut c) = control(&core);
    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({"name":"Shared","repository":"repo","primaryMachineId":core_id(&core),"repositories":[{"machineId":core_id(&core),"path":repo}]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"Engineering","roles":[{"roleId":"role:rd","cliOrder":[cli["id"]],"count":0,"overrides":"","skills":[]}]}}),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({"projectId":project["id"],"config":{"name":"manager","scope":"","defaultTeamId":team["id"],"cliOrder":[cli["id"]],"handbook":""}}),
    );
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"frozen"}),
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"frozen"}),
    );
    let wt = wait_for(
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |value| value["activity"]["kind"] != "working",
    );
    fs::write(
        repo.join(".troupe/project.json"),
        r#"{"schemaVersion":1,"name":"Shared","integrationBranch":"integration","roles":[{"role":"renamed","name":"RD","writesCode":true,"count":0}]}"#,
    )?;
    call(
        &mut c,
        "project.reloadRepoConfig",
        json!({"projectId":project["id"]}),
    );
    let pane = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":"role:rd","name":""}),
    );
    assert!(pane["id"].is_string(), "{pane}");
    Ok(())
}

fn get(c: &mut Client, kind: &str, id: &Value) -> Value {
    call(c, &format!("{kind}.get"), json!({"id":id}))
}

fn edit(c: &mut Client, kind: &str, entity: &Value) -> Value {
    c.rpc(
        &format!("{kind}.update"),
        json!({"id":entity["id"],"config":entity["config"]}),
    )
}

#[test]
fn shared_roundtrip_and_local_only_edits() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[
            (".troupe/project.json", MANIFEST),
            (".troupe/rules.md", "Shared policy"),
            (".troupe/manager.md", "---\nscope: docs\n---\nHandbook"),
            (".troupe/roles/rd.md", "Review first"),
            (
                ".troupe/dashboard.json",
                r#"{"schemaVersion":1,"widgets":[{"id":"quality","title":"Quality","modes":["kpi"],"collector":{"command":"printf","args":["ok"],"workingMode":"L0","envAllowlist":[]}}],"layout":[]}"#,
            ),
        ],
    )?;
    let dot = repo.join(".troupe");
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let (server, mut c) = control(&core);
    let mut manager = setup(&mut c, &core, "", json!([]));
    let id = &manager["projectId"].clone();
    let mut project = get(&mut c, "project", id);
    assert_eq!(project["repoConfigMode"], "repo");
    assert_ne!(project["repoConfigBranchMismatch"], true);
    assert_eq!(project["config"]["name"], "sample");
    assert_eq!(project["config"]["rules"], "Shared policy");
    assert_eq!(manager["config"]["scope"], "docs");
    assert_eq!(manager["config"]["handbook"], "Handbook");
    let team_id = &manager["config"]["defaultTeamId"].clone();
    let mut team = get(&mut c, "team", team_id);
    assert_eq!(team["config"]["roles"][0]["count"], 0);
    assert_eq!(team["config"]["roles"][0]["overrides"], "Review first");
    let board = call(&mut c, "projectBoard.get", json!({"projectId":id}));
    assert!(
        board["widgets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["id"] == "quality")
    );
    assert_eq!(board["approvals"][0]["status"], "PendingApproval");
    let before = fs::metadata(dot.join("project.json"))?.ino();
    project["config"]["worktreeRoot"] = json!(core.root().join("local-root"));
    let saved = edit(&mut c, "project", &project);
    assert_eq!(
        saved["result"]["repoConfigFingerprint"],
        project["repoConfigFingerprint"]
    );
    let other = core.root().join("other");
    fs::create_dir(&other)?;
    let mut moved = project.clone();
    moved["config"]["primaryMachineId"] = json!("machine:control");
    moved["config"]["repositories"] = json!([{"machineId":"machine:control","path":other}]);
    assert!(edit(&mut c, "project", &moved)["result"].is_object());
    assert!(!other.join(".troupe").exists());
    assert!(edit(&mut c, "project", &project)["result"].is_object());
    let profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Local","cli":"codex","model":"other","flags":[]}),
    );
    team["config"]["roles"][0]["cliOrder"] = json!([profile["id"]]);
    assert!(edit(&mut c, "team", &team)["result"].is_object());
    assert_eq!(fs::metadata(dot.join("project.json"))?.ino(), before);
    assert!(git(&repo, &["status", "--porcelain"]).trim().is_empty());
    project["config"]["rules"] = json!("  ");
    project["config"]["name"] = json!("Renamed");
    let saved = edit(&mut c, "project", &project);
    assert_eq!(saved["result"]["config"]["name"], "Renamed", "{saved}");
    assert_eq!(saved["result"]["config"]["rules"], "");
    assert!(!dot.join("rules.md").exists());
    manager["config"]["scope"] = json!("");
    manager["config"]["handbook"] = json!("New handbook");
    assert!(edit(&mut c, "manager", &manager)["result"].is_object());
    assert_eq!(fs::read_to_string(dot.join("manager.md"))?, "New handbook");
    team["config"]["roles"][0]["overrides"] = json!("");
    team["config"]["roles"][0]["count"] = json!(1);
    let board = call(&mut c, "projectBoard.get", json!({"projectId":id}));
    let board = call(
        &mut c,
        "project.updateTeam",
        json!({"projectId":id,"expectedRevision":board["revision"],"managerId":manager["id"],"roles":team["config"]["roles"]}),
    );
    assert!(!dot.join("roles").exists());
    call(
        &mut c,
        "projectBoard.deleteWidget",
        json!({"projectId":id,"expectedRevision":board["revision"],"widgetId":"quality"}),
    );
    let dashboard: Value = serde_json::from_slice(&fs::read(dot.join("dashboard.json"))?)?;
    assert_eq!(dashboard["widgets"], json!([]));
    assert_eq!(dashboard["schemaVersion"], 1);
    assert!(
        dashboard
            .as_object()
            .unwrap()
            .keys()
            .all(|k| matches!(k.as_str(), "schemaVersion" | "widgets" | "layout"))
    );
    let manifest: Value = serde_json::from_slice(&fs::read(dot.join("project.json"))?)?;
    assert_eq!(manifest["name"], "Shared");
    assert_eq!(manifest["integrationBranch"], "release");
    assert_eq!(manifest["roles"][0]["count"], 1);
    for key in [
        "cliOrder",
        "instructions",
        "repositories",
        "primaryMachineId",
        "worktreeRoot",
        "machineCommands",
    ] {
        assert!(!manifest.to_string().contains(key));
    }
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
    assert!(
        git(&repo, &["diff", "--cached", "--name-only"])
            .trim()
            .is_empty()
    );
    drop(c);
    drop(server);
    fs::write(dot.join("rules.md"), "External change")?;
    let (_server, mut c) = control(&core);
    assert_eq!(
        get(&mut c, "project", id)["config"]["rules"],
        "External change"
    );
    assert_eq!(
        get(&mut c, "team", team_id)["config"]["roles"][0]["cliOrder"],
        json!([profile["id"]])
    );
    Ok(())
}

#[test]
fn rejects_credentials_rule_relaxation_and_stale_writes_without_effects() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[
            (".troupe/project.json", MANIFEST),
            (".troupe/rules.md", "## Prohibited actions\n- push"),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let mut project = get(&mut c, "project", &manager["projectId"]);
    let mut team = get(&mut c, "team", &manager["config"]["defaultTeamId"]);
    team["config"]["roles"][0]["overrides"] = json!("## Allowed actions\n- push");
    let error = edit(&mut c, "team", &team);
    assert_eq!(error["error"]["code"], 1001);
    assert!(error["error"].to_string().contains("push"));
    assert!(!repo.join(".troupe/roles").exists());
    project["config"]["rules"] = json!(format!("API_KEY={}", "x".repeat(16)));
    let error = edit(&mut c, "project", &project);
    assert_eq!(error["error"]["code"], -32602);
    assert!(!error.to_string().contains(&"x".repeat(16)));
    let path = repo.join(".troupe/rules.md");
    assert_eq!(fs::read_to_string(&path)?, "## Prohibited actions\n- push");
    let board = call(
        &mut c,
        "projectBoard.get",
        json!({"projectId":project["id"]}),
    );
    fs::write(&path, "External")?;
    let changed = c.rpc("project.updateIntegrationBranch", json!({"projectId":project["id"],"expectedRevision":board["revision"],"integrationBranch":"new-branch"}));
    assert_eq!(changed["result"]["integrationBranch"], "new-branch");
    let latest = call(
        &mut c,
        "projectBoard.get",
        json!({"projectId":project["id"]}),
    );
    assert_eq!(latest["revision"], changed["result"]["revision"]);
    assert_ne!(latest["revision"], board["revision"]);
    assert_ne!(latest["history"], board["history"]);
    call(
        &mut c,
        "projectBoard.undo",
        json!({"projectId":project["id"],"expectedRevision":latest["revision"]}),
    );
    assert_eq!(
        fs::read_to_string(repo.join(".troupe/project.json"))?,
        MANIFEST
    );
    project["config"]["rules"] = json!("Mine");
    assert_eq!(edit(&mut c, "project", &project)["error"]["code"], 1008);
    assert_eq!(fs::read_to_string(&path)?, "External");
    assert_eq!(
        get(&mut c, "project", &manager["projectId"])["config"]["rules"],
        "## Prohibited actions\n- push"
    );
    Ok(())
}

#[test]
fn invalid_schema_slug_and_symlink_are_rejected_before_registration() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let dot = repo.join(".troupe");
    fs::create_dir(&dot)?;
    let (_server, mut c) = control(&core);
    let input = project_input(&core);
    for (raw, needle) in [
        (r#"{"schemaVersion":2,"roles":[]}"#.to_owned(), "upgrade"),
        (MANIFEST.replace("\"rd\"", "\"../rd\""), "role"),
        (MANIFEST.replace(",\"writesCode\":true", ""), "writesCode"),
        (MANIFEST.replace("\"rd\"", "\"Upper\""), "role"),
        (
            MANIFEST.replace("\"rd\"", &format!("\"{}\"", "r".repeat(65))),
            "role",
        ),
        (
            MANIFEST.replace(
                "\"writesCode\":true",
                r#""writesCode":true,"skills":[{"sourceUrl":"file:///opt/dev","skill":"bad"}]"#,
            ),
            "Git",
        ),
    ] {
        fs::write(dot.join("project.json"), raw)?;
        let res = c.rpc("project.create", input.clone());
        assert_eq!(res["error"]["code"], -32602);
        assert!(
            res["error"]["message"].as_str().unwrap().contains(needle),
            "{res}"
        );
    }
    fs::write(dot.join("project.json"), MANIFEST)?;
    symlink(core.root(), dot.join("roles"))?;
    assert_eq!(
        c.rpc("project.create", input.clone())["error"]["code"],
        -32602
    );
    fs::remove_file(dot.join("roles"))?;
    symlink(dot.join("project.json"), dot.join("rules.md"))?;
    assert_eq!(
        c.rpc("project.create", input.clone())["error"]["code"],
        -32602
    );
    fs::remove_file(dot.join("rules.md"))?;
    fs::write(
        dot.join("dashboard.json"),
        r#"{"schemaVersion":1,"widgets":[],"approvals":[]}"#,
    )?;
    assert_eq!(c.rpc("project.create", input)["error"]["code"], -32602);
    assert_eq!(call(&mut c, "project.list", json!({})), json!([]));
    Ok(())
}

#[test]
fn remote_plain_project_uses_primary_and_guards_external_changes() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    let _route = local.add_remote("worker", &remote)?;
    let dot = remote.root().join("repo/.troupe");
    fs::create_dir_all(&dot)?;
    fs::write(dot.join("project.json"), MANIFEST)?;
    let (_server, mut c) = control(&local);
    let mut project = call(&mut c, "project.create", project_input(&remote));
    assert_eq!(project["repoConfigMode"], "repo");
    assert_ne!(project["repoConfigBranchMismatch"], true);
    project["config"]["rules"] = json!("Remote only");
    let saved = edit(&mut c, "project", &project);
    assert!(saved["result"].is_object(), "{saved}");
    assert_eq!(fs::read_to_string(dot.join("rules.md"))?, "Remote only");
    fs::write(dot.join("manager.md"), "Another editor")?;
    project["config"]["rules"] = json!("Overwrite");
    assert_eq!(edit(&mut c, "project", &project)["error"]["code"], 1008);
    assert_eq!(fs::read_to_string(dot.join("rules.md"))?, "Remote only");
    assert!(!local.root().join("repo").exists());
    Ok(())
}

#[test]
fn worktree_freezes_project_rules_and_unapproved_commands_never_start() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let mut manifest: Value = serde_json::from_str(MANIFEST)?;
    manifest["integrationBranch"] = json!("integration");
    manifest["roles"][0]["writesCode"] = json!(false);
    manifest["prepareCommand"] = json!("touch should-not-run");
    manifest["cleanupCommand"] = json!("touch should-not-clean");
    let repo = role_repo(
        &core,
        &[
            (".troupe/project.json", &manifest.to_string()),
            (".troupe/rules.md", "Before"),
            (".troupe/roles/rd.md", "Private"),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let mut project = get(&mut c, "project", &manager["projectId"]);
    assert_eq!(
        project["config"]["prepareCommand"],
        manifest["prepareCommand"]
    );
    assert_ne!(project["repoConfigBranchMismatch"], true);
    let draft = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"Guard"}),
    );
    let create = json!({"sessionId":draft["id"],"name":"guard"});
    let rejected = c.rpc("worktree.create", create.clone());
    assert_eq!(rejected["error"]["data"]["status"], "pending");
    assert_eq!(rejected["error"]["data"]["kind"], "prepare");
    assert!(
        rejected["error"]["message"]
            .as_str()
            .is_some_and(|s| s.contains("approval")),
        "{rejected}"
    );
    assert_eq!(call(&mut c, "worktree.list", json!({})), json!([]));
    project["config"]["prepareCommand"] = Value::Null;
    assert!(edit(&mut c, "project", &project)["result"].is_object());
    let rejected = c.rpc("worktree.create", create.clone());
    assert_eq!(rejected["error"]["data"]["kind"], "cleanup");
    assert_eq!(call(&mut c, "worktree.list", json!({})), json!([]));
    let before = fs::read(repo.join(".troupe/project.json"))?;
    project["config"]["machineCommands"] =
        json!({(core_id(&core)):{"kind":"override","prepareCommand":"true"}});
    assert!(edit(&mut c, "project", &project)["result"].is_object());
    assert_eq!(fs::read(repo.join(".troupe/project.json"))?, before);
    let wt = call(&mut c, "worktree.create", create);
    assert_eq!(wt["frozenTeam"]["projectRules"], "Before");
    assert_eq!(wt["frozenTeam"]["roles"][0]["config"]["writesCode"], false);
    project["config"]["rules"] = json!("After");
    assert!(edit(&mut c, "project", &project)["result"].is_object());
    fs::write(repo.join(".troupe/roles/rd.md"), "Edited outside")?;
    assert_eq!(
        get(&mut c, "worktree", &wt["id"])["frozenTeam"],
        wt["frozenTeam"]
    );
    assert_eq!(
        wt["frozenTeam"]["team"]["config"]["roles"][0]["overrides"],
        "Private"
    );
    assert!(!repo.join("should-not-run").exists());
    assert!(!repo.join("should-not-clean").exists());
    Ok(())
}

#[test]
fn shared_edits_require_path_confirmation_and_current_fingerprint() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[(".troupe/project.json", MANIFEST)])?;
    let (_server, mut c) = control(&core);
    let mut project = call(&mut c, "project.create", project_input(&core));
    let path = repo.join(".troupe/rules.md");
    project["config"]["rules"] = json!("Run /Users/alice/dev/tool with /bin/sh");
    let mut args = json!({"id":project["id"],"config":project["config"],"expectedRepoConfigFingerprint":project["repoConfigFingerprint"]});
    let warning = c.rpc("project.update", args.clone());
    assert_eq!(warning["error"]["code"], -32602);
    assert_eq!(
        warning["error"]["data"]["warnings"],
        json!(["Check local absolute path /Users/alice/dev/tool in .troupe/rules.md"])
    );
    assert!(!path.exists());
    args["confirmRepoConfigPaths"] = json!(true);
    let saved = call(&mut c, "project.update", args.clone());
    assert_ne!(
        project["repoConfigFingerprint"],
        saved["repoConfigFingerprint"]
    );
    assert_eq!(
        fs::read_to_string(&path)?,
        "Run /Users/alice/dev/tool with /bin/sh"
    );
    args["config"]["rules"] = json!("Run /Users/alice/other/tool");
    assert_eq!(c.rpc("project.update", args.clone())["error"]["code"], 1008);
    args["expectedRepoConfigFingerprint"] = saved["repoConfigFingerprint"].clone();
    args["confirmRepoConfigPaths"] = json!(false);
    assert_eq!(
        c.rpc("project.update", args.clone())["error"]["code"],
        -32602
    );
    args["confirmRepoConfigPaths"] = json!(true);
    args["config"]["rules"] = json!(format!("API_KEY={}", "x".repeat(16)));
    assert_eq!(c.rpc("project.update", args)["error"]["code"], -32602);
    assert_eq!(
        fs::read_to_string(&path)?,
        "Run /Users/alice/dev/tool with /bin/sh"
    );
    Ok(())
}

#[test]
fn directory_skills_stay_local_and_git_references_survive_team_edits() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let mut manifest: Value = serde_json::from_str(MANIFEST)?;
    let git_ref = json!({"sourceUrl":"https://example.org/tools.git","skill":"format","lockedCommit":"0123456789abcdef0123456789abcdef01234567"});
    manifest["roles"][0]["skills"] = json!([git_ref]);
    let repo = role_repo(&core, &[(".troupe/project.json", &manifest.to_string())])?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let mut team = get(&mut c, "team", &manager["config"]["defaultTeamId"]);
    let source = skill_source(core.root(), &["review"], "Review")?;
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"Review","source":{"kind":"directory","path":source},"enabledSkills":["review"]}),
    );
    let local = json!([{"packId":pack["id"],"skill":"review"}]);
    team["config"]["roles"][0]["skills"] = local.clone();
    let path = repo.join(".troupe/project.json");
    let before = fs::metadata(&path)?.ino();
    assert!(edit(&mut c, "team", &team)["result"].is_object());
    assert_eq!(fs::metadata(&path)?.ino(), before);
    team["config"]["roles"][0]["count"] = json!(2);
    assert!(edit(&mut c, "team", &team)["result"].is_object());
    let shared: Value = serde_json::from_slice(&fs::read(path)?)?;
    assert_eq!(shared["roles"][0]["skills"], json!([git_ref]));
    assert_eq!(shared["roles"][0]["count"], 2);
    drop(c);
    drop(server);
    let (_server, mut c) = control(&core);
    assert_eq!(
        get(&mut c, "team", &team["id"])["config"]["roles"][0]["skills"],
        local
    );
    Ok(())
}

#[test]
fn failed_publication_rolls_back_shared_files_and_does_not_emit_changes() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[
            (".troupe/project.json", MANIFEST),
            (".troupe/rules.md", "Before"),
        ],
    )?;
    let (_server, mut c) = control(&core);
    let mut project = call(&mut c, "project.create", project_input(&core));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let count = || {
        db.query_row("SELECT count(*) FROM events WHERE json_extract(event,'$.change.entity.resource')='project'",[],|r| r.get::<_,u64>(0))
    };
    let before = count()?;
    assert!(before > 0);
    db.execute_batch("CREATE TRIGGER fail_project_write BEFORE INSERT ON events WHEN json_extract(NEW.event,'$.change.entity.resource')='project' BEGIN SELECT RAISE(ABORT,'fail'); END;")?;
    project["config"]["rules"] = json!("After");
    project["config"]["name"] = json!("Changed");
    assert!(edit(&mut c, "project", &project)["error"].is_object());
    assert_eq!(
        fs::read_to_string(repo.join(".troupe/project.json"))?,
        MANIFEST
    );
    assert_eq!(fs::read_to_string(repo.join(".troupe/rules.md"))?, "Before");
    assert_eq!(
        get(&mut c, "project", &project["id"])["config"]["name"],
        "Local"
    );
    assert_eq!(count()?, before);
    Ok(())
}

#[test]
fn desktop_relay_saves_project_and_board_and_rolls_back_failed_commit() -> Result<()> {
    use crate::desktop_relay::{Desktop, Rig, desktop_machine, route};
    use std::time::Duration;
    let rig = Rig::new();
    install(&rig.desk)?;
    let dot = rig.desk.root().join("repo/.troupe");
    fs::create_dir_all(&dot)?;
    fs::write(dot.join("project.json"), MANIFEST)?;
    let _server = rig.start();
    let mut desk = Desktop::connect(&rig, "desk");
    let machine = desktop_machine(&mut desk, "desk");
    assert_eq!(rig.route(&route(&machine))["via"], true);
    let mut c = Client::connect(rig.dir.path());
    c.handshake("editor", None);
    let mut config = project_input(&rig.desk);
    config["primaryMachineId"] = machine["id"].clone();
    config["repositories"][0]["machineId"] = machine["id"].clone();
    let project = call(&mut c, "project.create", config);
    assert_eq!(project["repoConfigMode"], "repo");
    let id = &project["id"];
    let mut cfg = project["config"].clone();
    cfg["rules"] = json!("First");
    c.call(
        "project.update",
        json!({"id":id,"config":cfg}),
        Duration::from_secs(15),
    );
    assert_eq!(fs::read_to_string(dot.join("rules.md"))?, "First");
    let board = call(&mut c, "projectBoard.get", json!({"projectId":id}));
    let update = |branch: &str, rev: &Value| json!({"projectId":id,"expectedRevision":rev,"integrationBranch":branch});
    let saved = call(
        &mut c,
        "project.updateIntegrationBranch",
        update("first", &board["revision"]),
    );
    let path = dot.join("project.json");
    let before = fs::read(&path)?;
    assert_eq!(
        serde_json::from_slice::<Value>(&before)?["integrationBranch"],
        "release"
    );
    let original = fs::File::open(&path)?;
    let db = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3"))?;
    db.execute_batch("CREATE TRIGGER fail_board_event BEFORE INSERT ON events WHEN json_extract(NEW.event,'$.kind')='projectBoardChanged' BEGIN SELECT RAISE(ABORT,'test rollback'); END;")?;
    let error = c.rpc(
        "project.updateIntegrationBranch",
        update("rejected", &saved["revision"]),
    );
    assert!(error["error"].is_object());
    assert_eq!(original.metadata()?.ino(), fs::metadata(&path)?.ino());
    assert_eq!(fs::read(&path)?, before);
    let current = call(&mut c, "projectBoard.get", json!({"projectId":id}));
    assert_eq!(current["revision"], saved["revision"]);
    assert_eq!(current["history"], saved["history"]);
    assert_eq!(
        get(&mut c, "project", id)["config"]["integrationBranch"],
        "first"
    );
    Ok(())
}

fn intercept_remote_save(remote: &HcSession) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let bin = remote.root().join(".local/bin");
    fs::create_dir_all(&bin)?;
    let wrapper = bin.join("trp");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
set -eu
wait_file="$HOME/wait"
if [ "$#" -eq 2 ]; then wait_file="$HOME/wait-read"; fi
if [ "$1" = repo-config ] && test -f "$wait_file"; then
    echo started >> "$HOME/started"
    i=0
    while test -f "$wait_file" && test "$i" -lt 150; do sleep 0.02; i=$((i+1)); done
fi
if [ "$1" = repo-config ] && [ "${3:-}" = --file ]; then
    test "$#" = 4
    test "$(stat -c %a "$4")" = 600
    printf '%s\n' "$4" >> "$HOME/uploads"
    if test -f "$HOME/fail"; then exit 42; fi
fi
if [ "$1" = repo-config ] && [ "$#" -ge 3 ] && test -f "$HOME/postwait"; then
    "$HOME/bin/trp" "$@"
    touch "$HOME/started"
    i=0
    while test -f "$HOME/postwait" && test "$i" -lt 150; do sleep 0.02; i=$((i+1)); done
    exit 0
fi
exec "$HOME/bin/trp" "$@"
"#,
    )?;
    fs::set_permissions(wrapper, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[test]
fn remote_large_rules_use_private_file_and_cleanup_on_error() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    intercept_remote_save(&remote)?;
    let _route = local.add_remote("large", &remote)?;
    let dot = remote.root().join("repo/.troupe");
    fs::create_dir_all(&dot)?;
    fs::write(dot.join("project.json"), MANIFEST)?;
    let (_server, mut c) = control(&local);
    let mut project = call(&mut c, "project.create", project_input(&remote));
    assert_eq!(project["repoConfigMode"], "repo");
    let body = "large rules\n".repeat(20 * 1024);
    project["config"]["rules"] = json!(body);
    let saved = edit(&mut c, "project", &project);
    assert!(
        saved["result"].is_object(),
        "remote save failed: {}",
        saved["error"]
    );
    assert!(fs::read_to_string(dot.join("rules.md"))? == body);
    fs::write(remote.root().join("fail"), "")?;
    project["config"]["rules"] = json!("not saved");
    assert!(edit(&mut c, "project", &project)["error"].is_object());
    assert!(fs::read_to_string(dot.join("rules.md"))? == body);
    fs::remove_file(remote.root().join("fail"))?;
    fs::write(dot.join("rules.md"), "external")?;
    assert_eq!(edit(&mut c, "project", &project)["error"]["code"], 1008);
    assert_eq!(fs::read_to_string(dot.join("rules.md"))?, "external");
    let uploads = fs::read_to_string(remote.root().join("uploads"))?;
    assert_eq!(uploads.lines().count(), 3);
    for path in uploads.lines() {
        assert!(!Path::new(path).exists());
    }
    Ok(())
}

#[test]
fn update_team_retries_after_confirming_repo_paths() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[(".troupe/project.json", MANIFEST)])?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let team = get(&mut c, "team", &manager["config"]["defaultTeamId"]);
    let board = call(
        &mut c,
        "projectBoard.get",
        json!({"projectId":manager["projectId"]}),
    );
    let mut args = json!({"projectId": manager["projectId"],"expectedRevision":board["revision"],"managerId":manager["id"],"roles":team["config"]["roles"]});
    let path = repo.join(".troupe/roles/rd.md");
    args["roles"][0]["overrides"] = json!("Run /home/alice/tools/format in /tmp");
    let warning = c.rpc("project.updateTeam", args.clone());
    assert_eq!(warning["error"]["code"], -32602);
    assert_eq!(
        warning["error"]["data"]["warnings"],
        json!(["Check local absolute path /home/alice/tools/format in .troupe/roles/rd.md"])
    );
    assert!(!path.exists());
    args["confirmRepoConfigPaths"] = json!(true);
    call(&mut c, "project.updateTeam", args);
    assert_eq!(
        fs::read_to_string(path)?,
        "Run /home/alice/tools/format in /tmp"
    );
    Ok(())
}

#[test]
fn remote_board_wait_releases_control_and_rechecks_revision() -> Result<()> {
    use std::time::Duration;
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    intercept_remote_save(&remote)?;
    let _route = local.add_remote("slow", &remote)?;
    let dot = remote.root().join("repo/.troupe");
    fs::create_dir_all(&dot)?;
    fs::write(dot.join("project.json"), MANIFEST)?;
    let (_server, mut c) = control(&local);
    let p = call(&mut c, "project.create", project_input(&remote));
    let id = p["id"].as_str().unwrap();
    let b = call(&mut c, "projectBoard.get", json!({"projectId":id}));
    let data = local.root().join("data");
    let mut reader = Client::connect(&data);
    reader.handshake("reader", None);
    fs::write(remote.root().join("wait"), "")?;
    let request = json!({"projectId":id,"expectedRevision":b["revision"],"widget":{"id":"custom:delayed","title":"Delayed","modes":["kpi"],"collector":{"command":"printf","args":["{}"],"workingMode":"L0","envAllowlist":[]}}});
    c.send("projectBoard.upsertWidget", request);
    wait_for_save(&remote);
    reader.call("project.get", json!({"id":id}), Duration::from_secs(1));
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    db.busy_timeout(Duration::from_millis(200))?;
    db.execute_batch("BEGIN IMMEDIATE; ROLLBACK;")?;
    let path = data
        .join("config/project-boards")
        .join(format!("{id}.json"));
    let mut drift: Value = serde_json::from_slice(&fs::read(&path)?)?;
    drift["revision"] = json!(10);
    fs::write(&path, serde_json::to_vec(&drift)?)?;
    fs::remove_file(remote.root().join("wait"))?;
    let rejected = c.receive();
    assert_eq!(rejected["error"]["code"], 1008, "{rejected}");
    assert_eq!(rejected["error"]["data"]["currentRevision"], 10);
    assert_eq!(fs::read_to_string(dot.join("project.json"))?, MANIFEST);
    assert_eq!(
        call(&mut c, "projectBoard.get", json!({"projectId":id}))["revision"],
        10
    );
    Ok(())
}

fn wait_for_save(remote: &HcSession) {
    use std::time::{Duration, Instant};
    let until = Instant::now() + Duration::from_secs(5);
    while !remote.root().join("started").exists() {
        assert!(
            Instant::now() < until,
            "Remote repository command never reached trp"
        );
        troupe_testkit::blocking_sleep(Duration::from_millis(10));
    }
}

#[test]
fn remote_team_and_manager_serialize_only_their_project() -> Result<()> {
    use std::time::Duration;
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    intercept_remote_save(&remote)?;
    let _route = local.add_remote("serial", &remote)?;
    let dot = remote.root().join("repo/.troupe");
    fs::create_dir_all(&dot)?;
    fs::write(dot.join("project.json"), MANIFEST)?;
    let (_server, mut c) = control(&local);
    let mut manager = setup(&mut c, &remote, "", json!([]));
    let mut team = get(&mut c, "team", &manager["config"]["defaultTeamId"]);
    let mut second = Client::connect(&local.root().join("data"));
    second.handshake("team-editor", None);
    let mut other = Client::connect(&local.root().join("data"));
    other.handshake("independent", None);
    fs::write(remote.root().join("wait"), "")?;
    manager["config"]["handbook"] = json!("Manager rules");
    c.send(
        "manager.update",
        json!({"id":manager["id"],"config":manager["config"]}),
    );
    wait_for_save(&remote);
    team["config"]["roles"][0]["overrides"] = json!("Role rules");
    second.send(
        "team.update",
        json!({"id":team["id"],"config":team["config"]}),
    );
    let unrelated = other.call(
        "cliProfile.create",
        json!({"name":"other","cli":"codex","model":"fixture","flags":[]}),
        Duration::from_secs(1),
    );
    assert!(second.try_receive(Duration::from_millis(150)).is_none());
    assert_eq!(
        fs::read_to_string(remote.root().join("started"))?
            .lines()
            .count(),
        1
    );
    fs::remove_file(remote.root().join("wait"))?;
    let first = c.receive();
    assert!(first["result"].is_object(), "{first}");
    let saved = second.receive();
    assert!(saved["result"].is_object(), "{saved}");
    assert_eq!(fs::read_to_string(dot.join("manager.md"))?, "Manager rules");
    assert_eq!(fs::read_to_string(dot.join("roles/rd.md"))?, "Role rules");
    assert_eq!(get(&mut other, "cliProfile", &unrelated["id"]), unrelated);
    Ok(())
}

#[test]
fn disconnected_remote_writer_rolls_back_before_unlocking_project() -> Result<()> {
    use std::time::Duration;
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    intercept_remote_save(&remote)?;
    let _route = local.add_remote("cancel", &remote)?;
    let dot = remote.root().join("repo/.troupe");
    fs::create_dir_all(&dot)?;
    fs::write(dot.join("project.json"), MANIFEST)?;
    let (_server, mut c) = control(&local);
    let project = call(&mut c, "project.create", project_input(&remote));
    let mut reader = Client::connect(&local.root().join("data"));
    reader.handshake("reader", None);
    fs::write(remote.root().join("postwait"), "")?;
    let mut config = project["config"].clone();
    config["rules"] = json!("Cancelled");
    c.send(
        "project.update",
        json!({"id":project["id"], "config":config}),
    );
    wait_for_save(&remote);
    assert_eq!(fs::read_to_string(dot.join("rules.md"))?, "Cancelled");
    drop(c);
    let current = reader.call(
        "project.get",
        json!({"id":project["id"]}),
        Duration::from_secs(1),
    );
    assert_eq!(current["config"], project["config"]);
    fs::remove_file(remote.root().join("postwait"))?;
    let mut next = project.clone();
    next["config"]["trackerUrl"] = json!("https://example.org/issues");
    let saved = edit(&mut reader, "project", &next);
    assert!(saved["result"].is_object(), "{saved}");
    assert!(!dot.join("rules.md").exists());
    assert_eq!(
        fs::read_to_string(remote.root().join("uploads"))?
            .lines()
            .count(),
        3
    );
    Ok(())
}

#[test]
fn remote_project_without_trp_requires_absence_of_repo_config() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    let _route = local.add_remote("uninstalled", &remote)?;
    let bin = remote.root().join(".local/bin");
    fs::create_dir_all(&bin)?;
    fs::write(bin.join("trp"), "#!/bin/sh\nexit 127\n")?;
    fs::set_permissions(bin.join("trp"), fs::Permissions::from_mode(0o755))?;
    let dot = remote.root().join("repo/.troupe");
    fs::create_dir_all(&dot)?;
    fs::write(dot.join("project.json"), MANIFEST)?;
    let (_server, mut c) = control(&local);
    let input = project_input(&remote);
    let denied = c.rpc("project.create", input.clone());
    assert_eq!(denied["error"]["code"], -32602);
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains(".troupe")
    );
    fs::rename(&dot, remote.root().join("saved"))?;
    symlink("missing", &dot)?;
    let broken = c.rpc("project.create", input.clone());
    assert_eq!(broken["error"]["code"], -32602);
    fs::remove_file(&dot)?;
    let project = call(&mut c, "project.create", input);
    assert_eq!(project["repoConfigMode"], "local");
    Ok(())
}

fn check_repo_with_unanswered_status(control: &HcSession, primary: &HcSession) -> Result<()> {
    let dot = primary.root().join("repo/.troupe");
    fs::create_dir_all(&dot)?;
    fs::write(dot.join("project.json"), MANIFEST)?;
    fs::write(dot.join("rules.md"), "Initial rules")?;
    let (_proxy, _server, mut client) = control_through_proxy(control, "silent-status");
    let mut project = call(&mut client, "project.create", project_input(primary));
    assert_eq!(project["repoConfigMode"], "repo");
    assert_eq!(project["config"]["rules"], "Initial rules");
    project["config"]["rules"] = json!("Updated rules");
    let saved = edit(&mut client, "project", &project);
    assert_eq!(
        saved["result"]["config"]["rules"], "Updated rules",
        "{saved}"
    );
    assert_eq!(fs::read_to_string(dot.join("rules.md"))?, "Updated rules");
    fs::write(dot.join("rules.md"), "External change")?;
    project["config"]["rules"] = json!("Rejected");
    assert_eq!(
        edit(&mut client, "project", &project)["error"]["code"],
        1008
    );
    assert_eq!(fs::read_to_string(dot.join("rules.md"))?, "External change");
    Ok(())
}

#[test]
fn local_primary_loads_and_saves_without_waiting_for_server_status() -> Result<()> {
    let local = HcSession::start()?;
    install(&local)?;
    check_repo_with_unanswered_status(&local, &local)
}

#[test]
fn remote_primary_loads_and_saves_without_waiting_for_server_status() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    let _route = local.add_remote("worker", &remote)?;
    intercept_remote_save(&remote)?;
    check_repo_with_unanswered_status(&local, &remote)?;
    assert_eq!(
        fs::read_to_string(remote.root().join("uploads"))?
            .lines()
            .count(),
        2
    );
    assert!(!local.root().join("repo").exists());
    Ok(())
}

#[test]
fn a_remote_name_cannot_substitute_for_the_primary_core_id() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    install(&local)?;
    install(&remote)?;
    let _route = local.add_remote("worker", &remote)?;
    let dot = remote.root().join("repo/.troupe");
    fs::create_dir_all(&dot)?;
    fs::write(dot.join("project.json"), MANIFEST)?;
    let (_server, mut client) = control(&local);
    let mut input = project_input(&remote);
    input["primaryMachineId"] = json!("machine:worker");
    input["repositories"][0]["machineId"] = json!("machine:worker");
    let project = call(&mut client, "project.create", input);
    assert_eq!(project["repoConfigMode"], "local");
    assert_eq!(project["config"]["name"], "Local");
    Ok(())
}

#[path = "command_approvals.rs"]
mod command_approvals;
