use super::*;

#[test]
fn remote_role_mounts_the_locked_skill_before_its_cli_runs() -> Result<()> {
    remote_skill_launch(SkillLaunchCase::Normal)
}

#[test]
fn remote_skill_sync_failure_warns_and_the_role_still_runs() -> Result<()> {
    remote_skill_launch(SkillLaunchCase::MissingPack)
}

#[test]
fn remote_skill_timeout_during_sync_warns_and_the_role_still_runs() -> Result<()> {
    remote_skill_launch(SkillLaunchCase::Timeout("hold-role-skill-upload"))
}

#[test]
fn remote_skill_timeout_during_mount_warns_and_the_role_still_runs() -> Result<()> {
    remote_skill_launch(SkillLaunchCase::Timeout("hold-role-skill-mount"))
}

enum SkillLaunchCase {
    Normal,
    MissingPack,
    Timeout(&'static str),
}

fn remote_skill_launch(case: SkillLaunchCase) -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    let (_proxy, _server, mut c) = match case {
        SkillLaunchCase::Timeout(mode) => {
            let (proxy, server, client) = control_through_proxy_with_env(
                &primary,
                mode,
                &[("TROUPE_ROLE_LAUNCH_SECS", "16")],
            );
            (Some(proxy), server, client)
        }
        _ => {
            let (server, client) = control(&primary);
            (None, server, client)
        }
    };
    let manager = setup(&mut c, &worker, "", json!([]));
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, &core_id(&worker), "worker")?;
    let source = skill_source(primary.root(), &["review"], "locked")?;
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({
            "name":"Review","source":{"kind":"directory","path":source},"enabledSkills":["review"]
        }),
    );
    skill_source(primary.root(), &["review"], "unpublished")?;
    if matches!(case, SkillLaunchCase::MissingPack) {
        let pack_id = pack["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("skill-pack:");
        fs::remove_dir_all(
            primary
                .root()
                .join("data/skill-packs")
                .join(format!("{pack_id}.git")),
        )?;
    }
    let profile = call(
        &mut c,
        "cliProfile.create",
        json!({
            "name":"Worker Claude","cli":"claude","model":"fixture","flags":[]
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Reviewers","roles":[
            {"roleId":"role:reviewer","count":1,"cliOrder":[profile["id"]],"overrides":"",
             "skills":[{"packId":pack["id"],"skill":"review"}]}
        ]}}),
    );
    fs::write(
        worker.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"review-input"},{"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    let dir = start_session(&mut c, &worker, &manager, &team, "review")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    let mounted = dir
        .join("panes")
        .join(pane["name"].as_str().unwrap())
        .join("troupe/.claude/skills/review/SKILL.md");
    if matches!(case, SkillLaunchCase::Timeout(_)) {
        assert!(primary.root().join("proxy.sock.trace").is_file());
        assert!(fallback::capture(&worker, "review-input").contains("task.md"));
        let page = call(
            &mut c,
            "conversation.read",
            json!({"sessionId":pane["sessionId"],"limit":200}),
        );
        assert!(
            page["entries"].as_array().unwrap().iter().any(|entry| {
                let content = &entry["content"];
                content["kind"] == "hcNotice"
                    && content["text"]
                        .as_str()
                        .is_some_and(|text| text.contains("Skill") && text.contains("timed out"))
            }),
            "{page}"
        );
    }
    if !matches!(case, SkillLaunchCase::Normal) {
        assert!(!mounted.exists());
        let notices = skill_notices(&mut c, pane["sessionId"].as_str().unwrap());
        assert_eq!(
            notices,
            [json!({"kind":"skillsUnavailable","paneId":pane["id"],
            "roleId":"role:reviewer","skills":[{"packId":pack["id"],"skill":"review","reason":"notOnMachine"}]})]
        );
    } else {
        assert_eq!(
            fs::read_to_string(mounted)?,
            "---\nname: review\n---\nlocked\n"
        );
    }
    Ok(())
}

#[test]
fn bound_profiles_launch_manager_writers_qa_and_readers_on_the_worker() -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    for core in [&primary, &worker] {
        install(core)?;
        fs::write(
            core.root().join("claude.json"),
            json!({"steps":[
                {"state":"idle"},{"hook":"SessionStart"},{"await_file":"hold"}
            ]})
            .to_string(),
        )?;
    }
    let (_server, mut c) = control(&primary);
    let worker_id = core_id(&worker);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, &worker_id, "worker")?;
    add_panes::set_ssh_cli_health(
        &db,
        &worker_id,
        json!([
            {"cli":"claude","versionStatus":"supported","version":"1","login":"loggedIn"}
        ]),
    )?;
    let repo = role_repo(&primary, &[("baseline", "from primary")])?;
    let project_manager = setup(&mut c, &primary, "", json!([]));
    let remote = call(
        &mut c,
        "cliProfile.create",
        json!({
            "name":"Worker Claude","cli":"claude","model":"fixture","flags":[],"machineId":worker_id
        }),
    );
    let local = call(
        &mut c,
        "cliProfile.create",
        json!({
            "name":"Legacy","cli":"claude","model":"fixture","flags":[]
        }),
    );
    let roles: Vec<_> = [
        ("role:rd", 1, &remote),
        ("role:reviewer", 1, &remote),
        ("role:qa", 0, &remote),
        ("role:expert", 1, &local),
    ]
    .into_iter()
    .map(|(id, count, profile)| {
        json!({"roleId":id,"count":count,"cliOrder":[profile["id"]],
            "overrides":"","skills":[]})
    })
    .collect();
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project_manager["projectId"],"config":{"name":"Mixed","roles":roles}}),
    );
    let manager = skills_manager(&mut c, &project_manager, &remote, &team);
    let session = c.call(
        "session.create",
        json!({"name":"Mixed","managerId":manager["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        session["managerTerminal"]["machineId"], worker_id,
        "{session}"
    );
    let manager_terminal = add_panes::hc_get(
        &primary,
        session["managerTerminal"]["hcTerminalId"].as_str().unwrap(),
    );
    assert!(Path::new(manager_terminal["cwd"].as_str().unwrap()).starts_with(worker.root()));
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"name":"mixed","sessionId":session["id"]}),
    );
    let ready = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| w["activity"]["kind"] != "working",
    );
    assert_eq!(ready["activity"]["kind"], "idle", "{ready}");
    call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":"role:qa","name":""}),
    );
    for pane in launched_panes(&mut c, 4) {
        let legacy = pane["role"]["roleId"] == "role:expert";
        let (machine, profile) = if legacy {
            (&primary, &local)
        } else {
            (&worker, &remote)
        };
        assert_eq!(pane["currentProfileId"], profile["id"]);
        assert_eq!(pane["machineId"], core_id(machine), "{pane}");
        let terminal =
            add_panes::hc_get(&primary, pane["terminal"]["hcTerminalId"].as_str().unwrap());
        let cwd = Path::new(terminal["cwd"].as_str().unwrap());
        assert!(cwd.starts_with(machine.root()), "{terminal}");
        if pane["role"]["roleId"] == "role:rd" {
            assert_eq!(fs::read_to_string(cwd.join("baseline"))?, "from primary");
            assert!(
                git(cwd, &["branch", "--show-current"])
                    .trim()
                    .starts_with("troupe/rd/")
            );
        }
    }
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    let original = session["managerTerminal"]["hcTerminalId"].as_str().unwrap();
    assert!(
        primary
            .hc()
            .args(["kill", original])
            .output()?
            .status
            .success()
    );
    fs::write(repo.join("baseline"), "next primary commit")?;
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-am",
            "advance integration",
        ],
    );
    let restarted = c.call(
        "session.relaunch",
        json!({"id":session["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        restarted["managerTerminal"]["machineId"], worker_id,
        "{restarted}"
    );
    let directory = Path::new(manager_terminal["cwd"].as_str().unwrap());
    let instructions = fs::read_to_string(directory.join("manager/role.md"))?;
    let source = instructions
        .lines()
        .find_map(|line| line.strip_prefix("Repository directory: "))
        .expect("Manager instructions missing the repository directory");
    assert_eq!(
        fs::read_to_string(Path::new(source).join("baseline"))?,
        "next primary commit"
    );
    Ok(())
}

#[test]
fn a_second_codex_pin_warns_and_keeps_the_running_workers_skill() -> Result<()> {
    let control_core = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = control_core.add_remote("worker", &worker)?;
    install(&worker)?;
    let (_server, mut c) = control_with(&control_core, &[("TROUPE_SKILL_PACK_CHECK_SECS", "1")]);
    let manager = setup(&mut c, &worker, "", json!([]));
    let db = rusqlite::Connection::open(control_core.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, &core_id(&worker), "worker")?;
    let source = skill_source(control_core.root(), &["review"], "first")?;
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({
            "name":"Review","source":{"kind":"directory","path":source},"enabledSkills":["review"]
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Reviewers","roles":[{
            "roleId":"role:reviewer","count":1,"cliOrder":manager["config"]["cliOrder"],
            "overrides":"","skills":[{"packId":pack["id"],"skill":"review"}]
        }]}}),
    );
    let first_dir = start_session(&mut c, &worker, &manager, &team, "first")?;
    launched_panes(&mut c, 1);
    assert!(fs::symlink_metadata(worker.root().join(".agents/skills/troupe-review")).is_err());
    let copy = worker
        .root()
        .join(".local/share/troupe/skills/review/SKILL.md");
    let mounted = first_dir.join("panes/reviewer/troupe/.agents/skills/review/SKILL.md");
    let content = fs::read_to_string(&copy)?;
    assert!(content.contains("first"));
    assert_eq!(fs::read_to_string(&mounted)?, content);
    skill_source(control_core.root(), &["review"], "second")?;
    let updated = wait_for(
        || call(&mut c, "skillPack.get", json!({"id":pack["id"]})),
        |p| {
            p["availableCommit"].is_string()
                && p["availableCommit"] != pack["config"]["lockedCommit"]
        },
    );
    call(
        &mut c,
        "skillPack.pin",
        json!({"packId":pack["id"],"commit":updated["availableCommit"]}),
    );
    let dir = start_session(&mut c, &worker, &manager, &team, "second")?;
    launched_panes(&mut c, 2);
    assert_eq!(fs::read_to_string(copy)?, content);
    assert_eq!(fs::read_to_string(mounted)?, content);
    let session = format!("session:{}", dir.file_name().unwrap().to_str().unwrap());
    let notes = skill_notices(&mut c, &session);
    assert!(
        notes
            .iter()
            .any(|notice| notice["skills"][0]["skill"] == "review"),
        "{notes:?}"
    );
    Ok(())
}

#[test]
fn fresh_manager_reselects_after_update_during_session_creation() -> Result<()> {
    const FAILURE: &str = "Configuration changes during session.create require restart_manager";
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    fs::write(
        worker.root().join("claude.json"),
        r#"{"steps":[{"wait_input":true}]}"#,
    )?;
    let (_proxy, _server, mut create) = control_through_proxy(&primary, "hold-session-directory");
    let manager = setup(&mut create, &primary, "", json!([]));
    let data = primary.root().join("data");
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    let worker_id = core_id(&worker);
    add_panes::insert_ssh_machine(&db, &worker_id, "worker")?;
    let profile = call(
        &mut create,
        "cliProfile.create",
        json!({"name":"Worker Claude","cli":"claude","model":"fixture","flags":[],"machineId":worker_id}),
    );
    let mut update = Client::connect(&data);
    update.handshake("update", None);
    create.send(
        "session.create",
        json!({"managerId":manager["id"],"name":"reselect"}),
    );
    let trace = primary.root().join("proxy.sock.trace");
    wait_for(|| json!(trace.is_file()), |v| v == true);
    assert_eq!(fs::read_to_string(&trace)?, "local");
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([profile["id"]]);
    config["handbook"] = json!("updated-manager-handbook");
    call(
        &mut update,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    fs::write(primary.root().join("proxy.sock.release"), "")?;
    let reply = create.receive_with_timeout(MANAGER_LAUNCH_TIMEOUT);
    let session = create.wait_for_manager(reply["result"].clone(), MANAGER_LAUNCH_TIMEOUT);
    assert_eq!(
        session["currentProfileId"], profile["id"],
        "{FAILURE} {reply}"
    );
    assert_eq!(
        session["managerTerminal"]["machineId"], worker_id,
        "{FAILURE} {reply}"
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    let dir = worker
        .root()
        .join(create.project_runs("sample"))
        .join(number);
    assert!(
        fs::read_to_string(dir.join("manager/role.md"))?.contains("updated-manager-handbook"),
        "{FAILURE}, Manager must launch with updated handbook"
    );
    Ok(())
}

#[test]
fn fresh_manager_prepares_agy_files_directly_without_empty_skill_or_task_queries() -> Result<()> {
    for plain in [false, true] {
        let core = HcSession::start()?;
        install(&core)?;
        if plain {
            fs::create_dir(core.root().join("repo"))?;
        }
        fs::write(
            core.root().join("agy.json"),
            r#"{"steps":[{"wait_input":true}]}"#,
        )?;
        let (_proxy, _server, mut c) = control_through_proxy(&core, "trace-manager-start");
        let manager = setup(&mut c, &core, "", json!([]));
        let profile = call(
            &mut c,
            "cliProfile.create",
            json!({"name":"agy","cli":"agy","model":"fixture","flags":[]}),
        );
        let mut config = manager["config"].clone();
        config["cliOrder"] = json!([profile["id"]]);
        config["handbook"] = json!("manager-handbook");
        call(
            &mut c,
            "manager.update",
            json!({"id":manager["id"],"config":config}),
        );
        let session = call(
            &mut c,
            "session.create",
            json!({"managerId":manager["id"],"name":"agy"}),
        );
        assert!(session["managerTerminal"].is_object(), "{session}");
        let dir = core.root().join(c.project_runs("sample")).join(
            session["id"]
                .as_str()
                .unwrap()
                .trim_start_matches("session:"),
        );
        assert!(dir.join("manager/troupe").is_dir());
        let events = fs::read_to_string(core.root().join("proxy.sock.trace"))?;
        if plain {
            assert!(!core.root().join("repo/.agents").exists());
            let hooks = fs::read_to_string(core.root().join(".gemini/config/hooks.json"))?;
            assert!(hooks.contains("TROUPE_AGY_GLOBAL_HOOKS"));
            assert_eq!(events, "agy-config plain\n");
        } else {
            assert!(
                fs::read_to_string(dir.join(".agents/AGENTS.md"))?.contains("manager-handbook")
            );
            let hooks: Value = serde_json::from_slice(&fs::read(dir.join(".agents/hooks.json"))?)?;
            assert_eq!(hooks["troupe"]["SessionStart"][0]["command"], "trp hook");
            assert_eq!(events, "agy-config pane\n");
        }
    }
    Ok(())
}

#[test]
fn skill_transfer_blocks_only_deletion_of_its_own_machine() -> Result<()> {
    use std::time::Duration;
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    let (_proxy, _server, mut sync) = control_through_proxy(&primary, "hold-role-skill-upload");
    let data = primary.root().join("data");
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    let worker_id = core_id(&worker);
    add_panes::insert_ssh_machine(&db, &worker_id, "worker")?;
    let local = call(
        &mut sync,
        "machine.create",
        json!({"address":{"kind":"control"},"config":{"name":"Control","canSleep":false}}),
    );
    let source = skill_source(primary.root(), &["review"], "locked")?;
    let pack = call(
        &mut sync,
        "skillPack.create",
        json!({
            "name":"Review","source":{"kind":"directory","path":source},"enabledSkills":["review"]
        }),
    );
    let profile = call(
        &mut sync,
        "machineProfile.create",
        json!({"name":"Manager skills","skills":[{"packId":pack["id"],"skill":"review"}]}),
    );
    let mut delete = Client::connect(&data);
    delete.handshake("delete", None);
    let mut other = Client::connect(&data);
    other.handshake("other", None);
    let _writable = Writable(primary.root().join(".local/share/troupe/skills"));
    sync.send(
        "machine.syncSkills",
        json!({"machineId":worker_id,"profileId":profile["id"]}),
    );
    wait_for(
        || json!(primary.root().join("proxy.sock.trace").exists()),
        |v| v == true,
    );
    delete.send(
        "machine.delete",
        json!({"id":worker_id,"confirmOauth":true}),
    );
    other.send(
        "machine.syncSkills",
        json!({"machineId":local["id"],"profileId":profile["id"]}),
    );
    let concurrent = other.try_receive(Duration::from_secs(5));
    let premature = delete.try_receive(Duration::from_millis(200));
    fs::write(primary.root().join("proxy.sock.release"), "")?;
    assert!(premature.is_none(), "{premature:?}");
    assert_eq!(sync.receive()["result"]["id"], worker_id);
    let deleted = delete.receive();
    assert_eq!(deleted["result"]["paths"], json!([]), "{deleted}");
    assert!(
        !worker
            .root()
            .join(".local/share/troupe/skills/review")
            .exists()
    );
    let installs: i64 = db.query_row(
        "SELECT count(*) FROM skill_installs WHERE machine=?",
        [&worker_id],
        |r| r.get(0),
    )?;
    assert_eq!(installs, 0);
    assert_eq!(
        concurrent.expect("other Machine waited for the upload")["result"]["id"],
        local["id"]
    );
    Ok(())
}

#[test]
fn fresh_manager_skips_synced_skills_and_repairs_missing_directories() -> Result<()> {
    check_manager_skills(false)
}

#[test]
fn fresh_manager_repairs_missing_skills_through_a_core_alias() -> Result<()> {
    check_manager_skills(true)
}

fn check_manager_skills(alias: bool) -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    let (_proxy, _server, mut c) = control_through_proxy(&primary, "trace-manager-start");
    let manager = setup(&mut c, &worker, "", json!([]));
    let source = skill_source(primary.root(), &["review"], "locked")?;
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"Review","source":{"kind":"directory","path":source},"enabledSkills":["review"]}),
    );
    let profile = call(
        &mut c,
        "machineProfile.create",
        json!({"name":"Manager skills","skills":[{"packId":pack["id"],"skill":"review"}]}),
    );
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let core = core_id(&worker);
    let worker_id = if alias {
        "machine:00000000000000000000000000000001"
    } else {
        &core
    };
    add_panes::insert_ssh_machine(&db, worker_id, "worker")?;
    if alias {
        db.execute(
            "UPDATE ssh_machines SET machine=json_set(machine,'$.hcMachineId',?) WHERE id=?",
            [core.trim_start_matches("machine:"), worker_id],
        )?;
    }
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"claude","cli":"claude","model":"fixture","flags":[]}),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([claude["id"]]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    fs::write(
        worker.root().join("claude.json"),
        r#"{"steps":[{"wait_input":true}]}"#,
    )?;
    let skills = worker.root().join(".local/share/troupe/skills");
    let _writable = Writable(skills.clone());
    let trace = primary.root().join("proxy.sock.trace");
    call(
        &mut c,
        "machine.syncSkills",
        json!({"machineId":worker_id,"profileId":profile["id"]}),
    );
    assert!(fs::read_to_string(&trace)?.contains("apply"));
    for (name, expected) in [("synced", "mount\n"), ("missing", "mount\napply\nmount\n")] {
        if name == "missing" {
            drop(Writable(skills.join("review")));
            fs::remove_dir_all(skills.join("review"))?;
        }
        fs::write(&trace, "")?;
        let session = call(
            &mut c,
            "session.create",
            json!({"managerId":manager["id"],"name":name}),
        );
        assert!(session["managerTerminal"].is_object(), "{session}");
        let dir = worker.root().join(c.project_runs("sample")).join(
            session["id"]
                .as_str()
                .unwrap()
                .trim_start_matches("session:"),
        );
        let mounted = dir.join("manager/troupe/.claude/skills/review/SKILL.md");
        assert!(mounted.is_file(), "Skill was not mounted on {name} launch");
        assert_eq!(
            fs::read_to_string(mounted)?,
            "---\nname: review\n---\nlocked\n"
        );
        let events = fs::read_to_string(&trace)?;
        let transfers = events
            .lines()
            .filter(|s| matches!(*s, "mount" | "apply"))
            .collect::<Vec<_>>();
        assert_eq!(transfers, expected.lines().collect::<Vec<_>>());
    }
    Ok(())
}

#[test]
fn manager_preflight_timeout_preserves_a_relaunchable_draft() -> Result<()> {
    let primary = HcSession::start()?;
    install(&primary)?;
    let (_proxy, _server, mut c) = control_through_proxy(&primary, "hold-manager-probe");
    let manager = setup(&mut c, &primary, "", json!([]));
    fs::write(primary.root().join("proxy.sock.arm"), "")?;
    let draft = c.call(
        "session.create",
        json!({"name":"recover", "managerId":manager["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let id = draft["id"].as_str().expect("expected the committed draft");
    assert_eq!(
        Path::new(&fs::read_to_string(
            primary.root().join("proxy.sock.trace")
        )?),
        primary.root().join("repo")
    );
    assert_eq!(draft["phase"], "draft", "{draft}");
    assert!(draft["managerTerminal"].is_null(), "{draft}");
    let activity = &draft["managerState"]["activity"];
    assert_eq!(activity["kind"], "blocked", "{draft}");
    assert_eq!(activity["reason"], "error", "{draft}");
    assert!(
        activity["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("relaunch"))
    );

    fs::write(primary.root().join("proxy.sock.release"), "")?;
    let resumed = c.call("session.relaunch", json!({"id":id}), MANAGER_LAUNCH_TIMEOUT);
    assert_eq!(resumed["id"], id);
    assert!(resumed["managerTerminal"].is_object(), "{resumed}");
    let sessions = call(&mut c, "session.list", json!({}));
    assert_eq!(sessions.as_array().unwrap().len(), 1, "{sessions}");
    assert_eq!(sessions[0]["id"], id);
    Ok(())
}

#[test]
fn failed_draft_directory_creation_leaves_no_session_and_can_be_retried() -> Result<()> {
    let primary = HcSession::start()?;
    install(&primary)?;
    let (_server, mut c) = control(&primary);
    let manager = setup(&mut c, &primary, "", json!([]));
    let config = json!({"name":"draft", "managerId":manager["id"]});
    let runs = primary.root().join(c.project_runs("sample"));
    fs::create_dir_all(runs.parent().unwrap())?;
    fs::write(&runs, "not a directory")?;
    let failed = c.rpc("session.create", config.clone());
    assert!(failed["error"].is_object(), "{failed}");
    assert_eq!(call(&mut c, "session.list", json!({})), json!([]));
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let dirty: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_locations)
         OR EXISTS(SELECT 1 FROM doc_owners WHERE kind='session')
         OR EXISTS(SELECT 1 FROM events WHERE json_extract(event, '$.change.entity.resource')='session')",
        [],
        |r| r.get(0),
    )?;
    assert!(
        !dirty,
        "Session directory creation failure must prevent persistence and broadcast"
    );
    fs::remove_file(runs)?;
    let retry = c.rpc("session.create", config);
    assert_eq!(
        retry["result"]["managerState"]["reason"], "startup",
        "{retry}"
    );
    let draft = c.wait_for_manager(retry["result"].clone(), MANAGER_LAUNCH_TIMEOUT);
    assert!(draft["managerTerminal"].is_object(), "{draft}");
    call(&mut c, "session.delete", json!({"id":draft["id"]}));
    Ok(())
}

#[test]
fn role_cross_machine_next_level_places_the_handoff_on_the_target() -> Result<()> {
    role_handoff_to_worker("codex", false, false)
}

#[test]
fn role_cross_machine_same_cli_keeps_the_handoff_after_sign_in() -> Result<()> {
    role_handoff_to_worker("claude", true, false)
}

#[test]
fn role_cross_machine_explicit_move_keeps_an_unbound_tier_on_the_target() -> Result<()> {
    role_handoff_to_worker("claude", false, true)
}

fn role_handoff_to_worker(target_cli: &str, sign_in: bool, manual_move: bool) -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    fallback::script(
        &primary,
        "claude",
        json!([
        {"assistant":"source history"},{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"boot"},
        {"capture_input":"ask"},
        {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/ask"); sed -i 's/(Write the Handoff note here)/source handoff note/' "$path"; trp report ready --file "$path""#]},
        {"await_file":"hold"}]),
        0,
    )?;
    let reset = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 3600;
    let mut worker_steps = vec![
        json!({"capture_launch":"worker-launch"}),
        json!({"state":"idle"}),
        json!({"hook":"SessionStart"}),
        json!({"capture_input":"worker-input","snapshot":{"marker":"/handoff-","to":"worker-snapshot"}}),
        json!({"state":"working"}),
    ];
    if manual_move {
        worker_steps.push(json!({"await_file":"exhaust-quota"}));
        worker_steps.push(json!({"hook":"StopFailure","fields":{
            "error":"rate_limit","last_assistant_message":format!("Usage limit reached|{reset}")
        }}));
    }
    worker_steps.push(json!({"await_file":"hold"}));
    fallback::script(&worker, target_cli, json!(worker_steps), 0)?;
    let source_tail = primary.root().join("bin/tail");
    let target_tail = worker.root().join("bin/tail");
    for wrapper in [source_tail, target_tail] {
        fs::write(
            &wrapper,
            "#!/bin/sh\ncase \"$PWD/\" in \"$HOME/\"*) exec /usr/bin/tail \"$@\";; *) exit 1;; esac\n",
        )?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(wrapper, fs::Permissions::from_mode(0o755))?;
    }
    let (_server, mut c) = control(&primary);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let target = core_id(&worker);
    let source = core_id(&primary);
    add_panes::insert_ssh_machine(&db, &source, "primary")?;
    add_panes::insert_ssh_machine(&db, &target, "worker")?;
    let health =
        |login| json!([{"cli":target_cli,"versionStatus":"supported","version":"1","login":login}]);
    add_panes::set_ssh_cli_health(
        &db,
        &target,
        health(if sign_in { "loggedOut" } else { "loggedIn" }),
    )?;
    let manager = setup(&mut c, &primary, "", json!([]));
    let first = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Source","cli":"claude","model":"old","flags":[],"machineId":source}),
    );
    let mut second = json!({"name":"Target","cli":target_cli,"model":"new","flags":[]});
    if !manual_move {
        second["machineId"] = json!(target);
    }
    let second = call(&mut c, "cliProfile.create", second);
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Two machines","roles":[
            {"roleId":"role:reviewer","count":1,"cliOrder":[first["id"],second["id"]],"overrides":"","skills":[]}
        ]}}),
    );
    start_session(&mut c, &primary, &manager, &team, "handoff")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    add_panes::wait_delivery(&db, "initial Role delivery", &pane["id"]);
    fallback::capture(&primary, "boot");
    if manual_move {
        add_panes::move_pane_online(&mut c, &db, &pane["id"], &target)?;
    } else {
        call(&mut c, "pane.nextLevel", json!({"id":pane["id"]}));
    }
    if sign_in {
        wait_within(
            ROLE_LAUNCH_TIMEOUT,
            || call(&mut c, "pane.get", json!({"id":pane["id"]})),
            |p| p["state"]["activity"]["reason"] == "auth",
        );
        assert!(!worker.root().join("worker-launch").exists());
        add_panes::set_ssh_cli_health(&db, &target, health("loggedIn"))?;
        call(&mut c, "pane.relaunch", json!({"id":pane["id"]}));
    }
    let input = fallback::capture(&worker, "worker-input");
    let path = handoff::named_file(&input);
    assert!(Path::new(&path).starts_with(worker.root()), "{input}");
    let text = fs::read_to_string(worker.root().join("worker-snapshot"))?;
    assert!(handoff::handoff_complete(&text), "{text}");
    assert!(text.contains("source history"), "{text}");
    if !manual_move {
        assert!(text.contains("source handoff note"), "{text}");
    }
    let running = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(running["machineId"], target);
    assert_eq!(running["terminal"]["machineId"], target);
    assert_eq!(running["currentProfileId"], second["id"]);
    if manual_move {
        fs::write(worker.root().join("exhaust-quota"), "")?;
        assert_eq!(running["automaticModel"], false);
        wait_until("target CLI reports quota exhaustion", || {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM cli_quota WHERE machine=?)",
                [&target],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        });
        let pinned = call(&mut c, "pane.get", json!({"id":pane["id"]}));
        assert_eq!(pinned["machineId"], target);
        assert_eq!(pinned["currentProfileId"], second["id"]);
        assert_eq!(pinned["terminal"], running["terminal"]);
    }
    Ok(())
}

#[test]
fn manager_skill_sync_timeout_warns_and_keeps_the_terminal_connection_usable() -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    let (_proxy, _server, mut c) = control_through_proxy(&primary, "hold-role-skill-upload");
    let manager = setup(&mut c, &worker, "", json!([]));
    let source = skill_source(primary.root(), &["review"], "locked")?;
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({
            "name":"Review", "source":{"kind":"directory","path":source},"enabledSkills":["review"]
        }),
    );
    let profile = call(
        &mut c,
        "machineProfile.create",
        json!({
            "name":"Manager skills","skills":[{"packId":pack["id"],"skill":"review"}]
        }),
    );
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let worker_id = core_id(&worker);
    add_panes::insert_ssh_machine(&db, &worker_id, "worker")?;
    db.execute(
        "UPDATE ssh_machines SET machine=json_set(machine,'$.config.profileId',?) WHERE id=?",
        rusqlite::params![profile["id"].as_str(), worker_id],
    )?;
    let session = c.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"skills timeout"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        session["managerTerminal"]["machineId"], worker_id,
        "{session}"
    );
    let entries = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":32}),
    );
    assert!(
        entries["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["content"]["kind"] == "hcNotice"
                && entry["content"]["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("Skill synchronization"))),
        "{entries}"
    );
    Ok(())
}

#[test]
fn manager_hands_off_to_an_unordered_remote_profile_and_returns_to_automatic() -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    let (_server, mut c) = control(&primary);
    let session = claude_manager(
        &primary,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"state":"working"},{"capture_input":"handoff-request"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/handoff-request"); trp report "outbound note" --file "$path""#]},
            {"await_file":"hold"}
        ]),
    )?;
    let id = &session["id"];
    let worker_id = core_id(&worker);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, &worker_id, "worker")?;
    let target = call(
        &mut c,
        "cliProfile.create",
        json!({
            "name":"Remote Codex","cli":"codex","model":"remote-model","flags":[],"machineId":worker_id
        }),
    );
    fallback::script(
        &worker,
        "codex",
        json!([
            {"state":"idle"},{"capture_input":"incoming","through":"</troupe>"},
            {"state":"working"},{"hook":"SessionStart"},{"capture_input":"return-request"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/return-request"); trp report "return note" --file "$path""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| {
            s["managerState"]["activity"]["kind"] == "working"
                && s["cliSessions"][0]["cli"] == "claude"
        },
    );
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"manager","sessionId":id},"profileId":target["id"]}),
    );
    let outbound = handoff::named_file(&fallback::capture(&worker, "incoming"));
    let outbound_text = fs::read_to_string(&outbound)?;
    assert!(
        outbound_text.contains(
            "Level 1 manager-claude (claude test-model) → Remote Codex (codex remote-model)"
        ),
        "{outbound_text}"
    );
    assert!(outbound_text.contains("outbound note"));
    let pinned = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| {
            s["managerState"]["kind"] == "known"
                && s["cliSessions"].as_array().is_some_and(|sessions| {
                    sessions.last().is_some_and(|cli| cli["cli"] == "codex")
                })
        },
    );
    assert_eq!(pinned["manualProfileId"], target["id"]);
    assert_eq!(pinned["currentProfileId"], target["id"]);
    assert_eq!(pinned["managerTerminal"]["machineId"], worker_id);
    fallback::script(
        &primary,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"returned","through":"</troupe>"},
            {"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    call(&mut c, "session.resumeAutomatic", json!({"id":id}));
    let returned = handoff::named_file(&fallback::capture(&primary, "returned"));
    let returned_text = fs::read_to_string(&returned)?;
    assert!(
        returned_text.contains(
            "Remote Codex (codex remote-model) → Level 1 manager-claude (claude test-model)"
        ),
        "{returned_text}"
    );
    assert!(returned_text.contains("return note"));
    assert_eq!(
        Path::new(&outbound).file_name().unwrap(),
        "handoff-manager-1.md"
    );
    assert_eq!(
        Path::new(&returned).file_name().unwrap(),
        "handoff-manager-2.md"
    );
    let automatic = call(&mut c, "session.get", json!({"id":id}));
    assert!(automatic["manualProfileId"].is_null());
    assert_eq!(automatic["currentProfileId"], session["currentProfileId"]);
    assert_eq!(
        automatic["managerTerminal"]["machineId"],
        session["managerTerminal"]["machineId"]
    );
    Ok(())
}

#[test]
fn manager_switches_profile_in_the_running_cli_and_pins_it() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"model-command"},
            {"hook":"PreModelSwitch","fields":{"requested_model":"target-model","to_model":"target-model"}},
            {"wait_input":true},
            {"hook":"PostModelSwitch","fields":{"requested_model":"target-model","to_model":"target-model"}},
            {"run":["sh","-ec",r#"echo '{"model":{"id":"target-model"}}' | trp statusline"#]},
            {"await_file":"hold"}
        ]),
    )?;
    let id = &session["id"];
    let source = wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":id})),
        |s| {
            s["cliSessions"][0]["sessionId"].is_string()
                && s["managerState"]["activity"]["kind"] == "idle"
        },
    );
    let target = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Manager target","cli":"claude","model":"target-model","flags":[]}),
    );
    let result = c.call(
        "cliProfile.switch",
        json!({"target":{"kind":"manager","sessionId":id},"profileId":target["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert!(result.is_null(), "{result}");
    assert_eq!(
        fallback::capture(&core, "model-command").trim(),
        "/model target-model"
    );
    let updated = call(&mut c, "session.get", json!({"id":id}));
    assert_eq!(updated["currentProfileId"], target["id"]);
    assert_eq!(updated["manualProfileId"], target["id"]);
    assert_eq!(updated["managerTerminal"], source["managerTerminal"]);
    assert_eq!(updated["cliSessions"], source["cliSessions"]);
    Ok(())
}

#[test]
fn manager_pins_current_profile_then_returns_control_to_the_order() -> Result<()> {
    let primary = HcSession::start()?;
    install(&primary)?;
    let (_server, mut c) = control(&primary);
    let manager = setup(&mut c, &primary, "", json!([]));
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"pin"}),
    );
    let id = &session["id"];
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"manager","sessionId":id},"profileId":session["currentProfileId"]}),
    );
    let pinned = call(&mut c, "session.get", json!({"id":id}));
    assert_eq!(pinned["manualProfileId"], session["currentProfileId"]);
    assert_eq!(pinned["managerTerminal"], session["managerTerminal"]);
    let automatic = call(&mut c, "session.resumeAutomatic", json!({"id":id}));
    assert!(automatic["manualProfileId"].is_null());
    assert_eq!(automatic["managerTerminal"], session["managerTerminal"]);
    Ok(())
}

#[test]
fn two_role_crashes_handoff_uncommitted_work_to_the_next_machine() -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    let (_server, mut c) = control(&primary);
    let manager = setup(&mut c, &primary, "", json!([]));
    let source = core_id(&primary);
    let target = core_id(&worker);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, &source, "primary")?;
    add_panes::insert_ssh_machine(&db, &target, "worker")?;
    let profiles: Vec<Value> = [(&source, "primary-claude"), (&target, "worker-claude")]
        .into_iter()
        .map(|(machine, name)| {
            call(
                &mut c,
                "cliProfile.create",
                json!({"name":name,"cli":"claude","model":name,"flags":[],"machineId":machine}),
            )
        })
        .collect();
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Writers","roles":[{
            "roleId":"role:rd","count":1,"cliOrder":[profiles[0]["id"], profiles[1]["id"]],
            "overrides":"","skills":[]
        }]}}),
    );
    fallback::script(
        &primary,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"first-launch"},
            {"run":["sh","-ec","printf 'unpublished' > pending.txt"]},{"await_file":"crash-one"}
        ]),
        3,
    )?;
    fallback::script(
        &worker,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"handoff"},{"state":"working"},
            {"run":["sh","-ec","cat pending.txt > \"$HOME/target-content\""]},{"await_file":"hold"}
        ]),
        0,
    )?;
    start_session(&mut c, &primary, &manager, &team, "crash-handoff")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    fallback::capture(&primary, "first-launch");
    fallback::script(
        &primary,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"resumed"},{"await_file":"crash-two"}
        ]),
        3,
    )?;
    fs::write(primary.root().join("crash-one"), "")?;
    fallback::capture(&primary, "resumed");
    fs::write(primary.root().join("crash-two"), "")?;
    let resumed = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "blocked" || worker.root().join("handoff").exists(),
    );
    assert!(worker.root().join("handoff").exists(), "{resumed}");
    assert!(fallback::capture(&worker, "handoff").contains("handoff-rd"));
    assert_eq!(fallback::capture(&worker, "target-content"), "unpublished");
    let after = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["machineId"] == target && p["transferProgress"].is_null(),
    );
    assert_eq!(after["automaticModel"], true);
    assert_eq!(after["currentProfileId"], profiles[1]["id"]);
    Ok(())
}

#[test]
fn writer_quota_handoff_pauses_across_restart_until_the_guard_is_cleared() -> Result<()> {
    blocked_writer_fallback(WriterBlock::Size)
}

#[test]
fn writer_quota_handoff_can_skip_a_logged_out_machine() -> Result<()> {
    blocked_writer_fallback(WriterBlock::LoginOnFallback)
}

#[test]
fn writer_manual_handoff_can_skip_a_logged_out_machine() -> Result<()> {
    blocked_writer_fallback(WriterBlock::LoginOnManualSwitch)
}

enum WriterBlock {
    Size,
    LoginOnFallback,
    LoginOnManualSwitch,
}

fn blocked_writer_fallback(block: WriterBlock) -> Result<()> {
    let login_required = !matches!(block, WriterBlock::Size);
    let manual = matches!(block, WriterBlock::LoginOnManualSwitch);
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _worker_route = primary.add_remote("worker", &worker)?;
    let third = login_required.then(HcSession::start).transpose()?;
    let _third_route = third
        .as_ref()
        .map(|machine| primary.add_remote("third", machine))
        .transpose()?;
    let (server, mut c) = control(&primary);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let mut profiles = Vec::new();
    for (name, machine) in [("primary", &primary), ("worker", &worker)]
        .into_iter()
        .chain(third.as_ref().map(|machine| ("third", machine)))
    {
        install(machine)?;
        let id = core_id(machine);
        add_panes::insert_ssh_machine(&db, &id, name)?;
        let profile = call(
            &mut c,
            "cliProfile.create",
            json!({
                "name":name,"cli":"claude","model":name,"flags":[],"machineId":id
            }),
        );
        profiles.push(profile["id"].clone());
    }
    if login_required {
        add_panes::set_ssh_cli_health(
            &db,
            &core_id(&worker),
            json!([
                {"cli":"claude","versionStatus":"supported","version":"1","login":"loggedOut"}
            ]),
        )?;
    }
    let manager = setup(&mut c, &primary, "", json!([]));
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Writers","roles":[{
            "roleId":"role:rd","count":1,"cliOrder":profiles,"overrides":"","skills":[]
        }]}}),
    );
    fallback::script(
        &primary,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"source-input"},
            {"await_file":"exhaust"},{"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":"Usage limit reached"}},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let final_machine = third.as_ref().unwrap_or(&worker);
    fallback::script(
        final_machine,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"handoff"},
            {"state":"working"},{"run":["sh","-ec","cat pending.txt > \"$HOME/target-content\""]},{"await_file":"hold"}
        ]),
        0,
    )?;
    start_session(&mut c, &primary, &manager, &team, "writer-fallback")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    let id = &pane["id"];
    fallback::capture(&primary, "source-input");
    add_panes::wait_delivery(&db, "source writer started", id);
    let terminal = add_panes::hc_get(&primary, pane["terminal"]["hcTerminalId"].as_str().unwrap());
    let source = Path::new(terminal["cwd"].as_str().unwrap());
    fs::write(source.join("pending.txt"), "unpublished")?;
    if !login_required {
        fs::File::create(source.join("large"))?.set_len(50 * 1024 * 1024 + 1)?;
    }
    if manual {
        call(
            &mut c,
            "cliProfile.switch",
            json!({"target":{"kind":"pane","paneId":id},"profileId":profiles[1]}),
        );
    } else {
        fs::write(primary.root().join("exhaust"), "")?;
    }
    let request = json!({"id":id});
    let blocked = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", request.clone()),
        |p| p["state"]["activity"]["kind"] == "blocked",
    );
    assert_eq!(blocked["machineId"], core_id(&primary), "{blocked}");
    assert_eq!(fs::read(source.join("pending.txt"))?, b"unpublished");
    let (index, delivery): (usize, String) = db.query_row(
        "SELECT profile_index,delivery FROM pane_launches WHERE pane=?",
        [id.as_str().unwrap()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(delivery, "complete");
    let (_server, mut client) = if login_required {
        assert_eq!(blocked["state"]["activity"]["reason"], "auth");
        if manual {
            assert_eq!(blocked["terminal"], pane["terminal"]);
            assert_ne!(
                add_panes::hc_get(&primary, pane["terminal"]["hcTerminalId"].as_str().unwrap())["state"],
                "finished"
            );
        }
        assert_eq!(index, usize::from(!manual));
        assert_eq!(
            db.query_row("SELECT count(*) FROM writer_handoffs", [], |r| r
                .get::<_, u32>(0))?,
            0
        );
        call(&mut c, "pane.nextLevel", request.clone());
        (server, c)
    } else {
        assert_eq!(index, 0);
        assert_eq!(blocked["currentProfileId"], profiles[0]);
        let reason = &blocked["transferProgress"]["pauseReason"];
        assert!(
            reason.as_str().is_some_and(|r| r.contains("50 MiB")),
            "{blocked}"
        );
        drop(c);
        drop(server);
        fs::remove_file(source.join("large"))?;
        let (server, mut c) = control(&primary);
        let resumed = call(&mut c, "pane.get", request.clone());
        assert_eq!(resumed["transferProgress"], blocked["transferProgress"]);
        call(&mut c, "pane.relaunch", request.clone());
        (server, c)
    };
    assert!(fallback::capture(final_machine, "handoff").contains("handoff-rd"));
    let target = core_id(final_machine);
    let after = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut client, "pane.get", request.clone()),
        |p| p["machineId"] == target && p["transferProgress"].is_null(),
    );
    assert_eq!(after["currentProfileId"], *profiles.last().unwrap());
    assert_eq!(
        fallback::capture(final_machine, "target-content"),
        "unpublished"
    );
    assert!(!source.exists());
    Ok(())
}

#[derive(Clone, Copy)]
enum PausedWriterSelection {
    ResumeOnRemote,
    ResumeOnSource,
    PinSource,
}

#[test]
fn writer_login_pause_resume_on_remote_keeps_relaunch_target() -> Result<()> {
    paused_writer_selection(PausedWriterSelection::ResumeOnRemote)
}

#[test]
fn writer_login_pause_resume_on_source_restores_running_turn() -> Result<()> {
    paused_writer_selection(PausedWriterSelection::ResumeOnSource)
}

#[test]
fn writer_login_pause_pin_source_restores_running_turn() -> Result<()> {
    paused_writer_selection(PausedWriterSelection::PinSource)
}

fn paused_writer_selection(selection: PausedWriterSelection) -> Result<()> {
    let source = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = source.add_remote("worker", &remote)?;
    install(&source)?;
    install(&remote)?;
    let (_server, mut c) = control(&source);
    let db = rusqlite::Connection::open(source.root().join("data/state.sqlite3"))?;
    let src = core_id(&source);
    let dst = core_id(&remote);
    add_panes::insert_ssh_machine(&db, &src, "source")?;
    add_panes::insert_ssh_machine(&db, &dst, "worker")?;
    let set_remote_health = |version: &str, login: &str| {
        add_panes::set_ssh_cli_health(
            &db,
            &dst,
            json!([{"cli":"claude","versionStatus":version,"version":"1","login":login}]),
        )
    };
    let manager = setup(&mut c, &source, "", json!([]));
    let local = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Source","cli":"claude","model":"source","flags":[],"machineId":src}),
    )["id"]
        .clone();
    let target = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Worker","cli":"claude","model":"worker","flags":[],"machineId":dst}),
    )["id"]
        .clone();
    let resume_remote = matches!(selection, PausedWriterSelection::ResumeOnRemote);
    let order = if resume_remote {
        json!([target, local])
    } else {
        json!([local, target])
    };
    set_remote_health("missing", "unknown")?;
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Writers","roles":[{
            "roleId":"role:rd","count":1,"cliOrder":order,"overrides":"","skills":[]
        }]}}),
    );
    fallback::script(
        &source,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"source-task"},
            {"state":"working"},{"await_file":"hold-source"}
        ]),
        0,
    )?;
    fallback::script(
        &remote,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"target-task"},
            {"state":"working"},{"run":["sh","-ec","cat dirty > \"$HOME/recovered-file\""]},{"await_file":"hold-target"}
        ]),
        0,
    )?;
    start_session(&mut c, &source, &manager, &team, "cancel-login-pause")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    let id = &pane["id"];
    let request = json!({"id":id});
    let switch =
        |profile: &Value| json!({"target":{"kind":"pane","paneId":id},"profileId":profile});
    fallback::capture(&source, "source-task");
    add_panes::wait_delivery(&db, "source writer ready", id);
    let before = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", request.clone()),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    assert_eq!(before["machineId"], src);
    assert_eq!(before["currentProfileId"], local);
    let terminal_id = before["terminal"]["hcTerminalId"].as_str().unwrap();
    let record = add_panes::hc_get(&source, terminal_id);
    assert_eq!(record["status"]["state"], "working");
    let checkout = Path::new(record["cwd"].as_str().unwrap());
    fs::write(checkout.join("dirty"), "kept while waiting")?;
    set_remote_health("supported", "loggedOut")?;
    if resume_remote {
        call(&mut c, "cliProfile.switch", switch(&local));
        call(&mut c, "pane.resumeAutomatic", request.clone());
    } else {
        call(&mut c, "cliProfile.switch", switch(&target));
    }
    let paused = call(&mut c, "pane.get", request.clone());
    assert_eq!(paused["terminal"], before["terminal"]);
    assert_eq!(paused["state"]["activity"]["reason"], "auth");
    assert_eq!(paused["machineId"], src);
    assert_eq!(paused["currentProfileId"], local);
    assert_eq!(paused["automaticModel"], resume_remote);
    assert_eq!(
        paused["transferProgress"],
        json!({
            "sourceMachineId":src, "targetMachineId":dst, "targetProfileId":target,
            "stage":"syncRepository", "pauseReason":"Sign in to the CLI to continue"
        })
    );
    if resume_remote {
        set_remote_health("supported", "loggedIn")?;
        call(&mut c, "pane.relaunch", request.clone());
        let moved = wait_within(
            ROLE_LAUNCH_TIMEOUT,
            || call(&mut c, "pane.get", request.clone()),
            |p| p["machineId"] == dst && p["transferProgress"].is_null(),
        );
        assert_eq!(moved["terminal"]["machineId"], dst);
        assert_eq!(moved["currentProfileId"], target);
        assert_eq!(moved["automaticModel"], true);
        assert_eq!(
            fallback::capture(&remote, "recovered-file"),
            "kept while waiting"
        );
        assert!(!checkout.exists());
    } else {
        let automatic = matches!(selection, PausedWriterSelection::ResumeOnSource);
        if automatic {
            call(&mut c, "pane.resumeAutomatic", request.clone());
        } else {
            call(&mut c, "cliProfile.switch", switch(&local));
        }
        let kept = call(&mut c, "pane.get", request);
        assert_eq!(kept["state"]["activity"], before["state"]["activity"]);
        assert_eq!(kept["terminal"], before["terminal"]);
        assert_eq!(
            add_panes::hc_get(&source, terminal_id)["status"]["state"],
            "working"
        );
        assert_eq!(kept["transferProgress"], Value::Null);
        assert_eq!(kept["automaticModel"], automatic);
        assert_eq!(kept["currentProfileId"], local);
        assert_eq!(fs::read(checkout.join("dirty"))?, b"kept while waiting");
    }
    Ok(())
}

fn assert_plain_rejection(reply: Value, primary: &str) {
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("Cross-Machine execution requires a Git repository"),
        "{message}"
    );
    assert!(message.contains(primary), "{message}");
}

#[test]
fn plain_folder_rejects_cross_machine_orders_before_saving() -> Result<()> {
    let local = HcSession::start()?;
    install(&local)?;
    let (_server, mut c) = control(&local);
    let primary = core_id(&local);
    let folder = local.root().join("notes");
    fs::create_dir(&folder)?;
    let manager = setup_with_repository(&mut c, &local, &folder, "notes", "", json!([]));
    let project = &manager["projectId"];
    assert_eq!(
        call(&mut c, "project.get", json!({"id":project}))["directoryKind"],
        "plain"
    );
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let alias = "machine:00000000000000000000000000000001";
    add_panes::insert_ssh_machine(&db, alias, "source")?;
    db.execute(
        "UPDATE ssh_machines SET machine=json_set(machine,'$.hcMachineId',?) WHERE id=?",
        [primary.trim_start_matches("machine:"), alias],
    )?;
    let mut profile = |name, machine| {
        call(
            &mut c,
            "cliProfile.create",
            json!({
                "name":name,"cli":"codex","model":"fixture","flags":[],"machineId":machine
            }),
        )["id"]
            .clone()
    };
    let same = profile("same", alias);
    let other = profile("other", "machine:other");
    let mut good = manager["config"].clone();
    good["cliOrder"].as_array_mut().unwrap().push(same);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":good}),
    );
    let teams = call(&mut c, "team.list", json!({}));
    let managers = call(&mut c, "manager.list", json!({}));
    let team = &teams[0];
    let mut bad_team = team["config"].clone();
    bad_team["roles"][0]["cliOrder"]
        .as_array_mut()
        .unwrap()
        .push(other.clone());
    let mut bad_manager = good;
    bad_manager["cliOrder"].as_array_mut().unwrap().push(other);
    let events = || {
        db.query_row("SELECT count(*) FROM events WHERE json_extract(event,'$.change.entity.value.projectId')=?",
        [project.as_str().unwrap()], |row| row.get::<_, i64>(0))
    };
    let before = events()?;
    for (method, args) in [
        (
            "manager.create",
            json!({"projectId":project,"config":bad_manager}),
        ),
        (
            "manager.update",
            json!({"id":manager["id"],"config":bad_manager}),
        ),
        (
            "team.create",
            json!({"projectId":project,"config":bad_team}),
        ),
        ("team.update", json!({"id":team["id"],"config":bad_team})),
        (
            "project.updateTeam",
            json!({"projectId":project,"managerId":manager["id"],"expectedRevision":0,"roles":bad_team["roles"]}),
        ),
    ] {
        assert_plain_rejection(c.rpc(method, args), &primary);
    }
    assert_eq!(call(&mut c, "team.list", json!({})), teams);
    assert_eq!(call(&mut c, "manager.list", json!({})), managers);
    assert_eq!(events()?, before);
    Ok(())
}

#[test]
fn plain_folder_rejects_switch_before_touching_terminals_or_remote_directories() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&local)?;
    install(&remote)?;
    let (_server, mut c) = control(&local);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let primary = core_id(&local);
    let worker = core_id(&remote);
    add_panes::insert_ssh_machine(&db, &worker, "worker")?;
    let folder = local.root().join("notes");
    fs::create_dir(&folder)?;
    let manager = setup_with_repository(&mut c, &local, &folder, "notes", "", json!([]));
    let other = call(
        &mut c,
        "cliProfile.create",
        json!({
            "name":"Other","cli":"codex","model":"fixture","flags":[],"machineId":worker
        }),
    );
    let team = call(
        &mut c,
        "team.get",
        json!({"id":manager["config"]["defaultTeamId"]}),
    );
    start_session(&mut c, &local, &manager, &team, "notes")?;
    let pane = launched_panes(&mut c, 2).remove(0);
    let id = &pane["sessionId"];
    let session = call(&mut c, "session.get", json!({"id":id}));
    assert!(session["managerTerminal"].is_object());
    let assert_live = || {
        for terminal in [&session["managerTerminal"], &pane["terminal"]] {
            let address = terminal["hcTerminalId"].as_str().unwrap();
            assert_eq!(add_panes::hc_get(&local, address)["state"], "live");
        }
    };
    assert_live();
    for target in [
        json!({"kind":"manager","sessionId":id}),
        json!({"kind":"pane","paneId":pane["id"]}),
    ] {
        assert_plain_rejection(
            c.rpc(
                "cliProfile.switch",
                json!({"target":target,"profileId":other["id"]}),
            ),
            &primary,
        );
    }
    let current = call(&mut c, "session.get", json!({"id":id}));
    let role = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(current["managerTerminal"], session["managerTerminal"]);
    assert_eq!(current["manualProfileId"], Value::Null);
    assert_eq!(role["terminal"], pane["terminal"]);
    assert_eq!(role["automaticModel"], true);
    assert_live();
    assert!(!remote.root().join(c.project_runs("sample")).exists());
    Ok(())
}

fn reprobe_as_plain(c: &mut Client, local: &HcSession) -> Result<()> {
    let repo = local.root().join("repo");
    fs::rename(repo.join(".git"), local.root().join("saved-git"))?;
    let probe = call(
        c,
        "project.probeDirectory",
        json!({"machineId":core_id(local),"path":repo}),
    );
    assert_eq!(probe["kind"], "plain");
    Ok(())
}

fn worker_profile(c: &mut Client, db: &rusqlite::Connection, worker: &str) -> Result<Value> {
    add_panes::insert_ssh_machine(db, worker, "worker")?;
    Ok(call(
        c,
        "cliProfile.create",
        json!({"name":"Worker","cli":"codex","model":"fixture","flags":[],"machineId":worker}),
    ))
}

#[test]
fn plain_folder_rejects_automatic_manager_switch_before_unpinning() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&local)?;
    install(&remote)?;
    let (_server, mut c) = control(&local);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let manager = setup(&mut c, &local, "", json!([]));
    let other = worker_profile(&mut c, &db, &core_id(&remote))?;
    let draft = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"one-time recovery"}),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([other["id"]]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    reprobe_as_plain(&mut c, &local)?;
    let id = &draft["id"];
    let pinned = &manager["config"]["cliOrder"][0];
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"manager","sessionId":id},"profileId":pinned}),
    );
    let before = call(&mut c, "session.get", json!({"id":id}));
    assert_eq!(before["manualProfileId"], *pinned);
    let terminal = before["managerTerminal"]["hcTerminalId"].as_str().unwrap();
    assert_plain_rejection(
        c.rpc("session.resumeAutomatic", json!({"id":id})),
        &core_id(&local),
    );
    let after = call(&mut c, "session.get", json!({"id":id}));
    assert_eq!(after["manualProfileId"], *pinned);
    assert_eq!(after["managerTerminal"], before["managerTerminal"]);
    assert_eq!(after["currentProfileId"], *pinned);
    assert_eq!(add_panes::hc_get(&local, terminal)["state"], "live");
    assert!(!remote.root().join(c.project_runs("sample")).exists());
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":manager["config"]}),
    );
    let resumed = call(&mut c, "session.resumeAutomatic", json!({"id":id}));
    assert!(resumed["manualProfileId"].is_null());
    assert_eq!(resumed["managerTerminal"], before["managerTerminal"]);
    Ok(())
}

fn hold_codex_turn(core: &HcSession) -> Result<()> {
    fallback::script(
        core,
        "codex",
        json!([{"state":"idle"},{"wait_input":true},{"state":"working"},{"await_file":"hold"}]),
        0,
    )
}

#[test]
fn plain_folder_rejects_automatic_pane_move_before_unpinning() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&local)?;
    install(&remote)?;
    let (_server, mut c) = control_with(&local, SHORT_STARTUP_WATCH);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let worker = core_id(&remote);
    let manager = setup(&mut c, &local, "", json!([]));
    let other = worker_profile(&mut c, &db, &worker)?;
    let pinned = &manager["config"]["cliOrder"][0];
    let team_id = &manager["config"]["defaultTeamId"];
    let mut config = call(&mut c, "team.get", json!({"id":team_id}))["config"].clone();
    config["roles"][0]["cliOrder"] = json!([other["id"], pinned]);
    config["roles"][0]["count"] = json!(1);
    let team = call(&mut c, "team.update", json!({"id":team_id,"config":config}));
    let missing = json!([{"cli":"codex","versionStatus":"missing","login":"unknown"}]);
    add_panes::set_ssh_cli_health(&db, &worker, missing.clone())?;
    hold_codex_turn(&local)?;
    start_session(&mut c, &local, &manager, &team, "pinned")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    let id = &pane["id"];
    add_panes::wait_delivery(&db, "pinned Pane received its task", id);
    assert_eq!(pane["currentProfileId"], *pinned);
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":id},"profileId":pinned}),
    );
    let before = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(before["automaticModel"], false);
    let terminal = before["terminal"]["hcTerminalId"].as_str().unwrap();
    reprobe_as_plain(&mut c, &local)?;
    add_panes::set_ssh_cli_health(&db, &worker, json!([]))?;
    assert_plain_rejection(
        c.rpc("pane.resumeAutomatic", json!({"id":id})),
        &core_id(&local),
    );
    let after = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(after["automaticModel"], false);
    assert_eq!(after["terminal"], before["terminal"]);
    assert_eq!(after["currentProfileId"], *pinned);
    assert_eq!(after["transferProgress"], Value::Null);
    assert_eq!(add_panes::hc_get(&local, terminal)["state"], "live");
    assert!(!remote.root().join(c.project_runs("sample")).exists());
    add_panes::set_ssh_cli_health(&db, &worker, missing)?;
    let resumed = call(&mut c, "pane.resumeAutomatic", json!({"id":id}));
    assert_eq!(resumed["automaticModel"], true);
    assert_eq!(resumed["terminal"], before["terminal"]);
    Ok(())
}

#[test]
fn plain_folder_recovers_legacy_git_orders_through_the_primary_alias() -> Result<()> {
    let local = HcSession::start()?;
    let source = HcSession::start()?;
    let _route = local.add_remote("source", &source)?;
    install(&local)?;
    install(&source)?;
    let (_server, mut c) = control_with(&local, SHORT_STARTUP_WATCH);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let alias = "machine:00000000000000000000000000000002";
    add_panes::insert_ssh_machine(&db, alias, "source")?;
    db.execute(
        "UPDATE ssh_machines SET machine=json_set(machine,'$.hcMachineId',?) WHERE id=?",
        [core_id(&source).trim_start_matches("machine:"), alias],
    )?;
    let manager = setup(&mut c, &source, "", json!([]));
    let remote = call(
        &mut c,
        "cliProfile.create",
        json!({
            "name":"Elsewhere","cli":"codex","model":"fixture","flags":[],"machineId":core_id(&local)
        }),
    );
    let same = call(
        &mut c,
        "cliProfile.create",
        json!({
            "name":"Source","cli":"codex","model":"fixture","flags":[],"machineId":alias
        }),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([remote["id"]]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    let team_id = &manager["config"]["defaultTeamId"];
    let mut team = call(&mut c, "team.get", json!({"id":team_id}))["config"].clone();
    team["roles"][0]["cliOrder"] = json!([remote["id"]]);
    call(&mut c, "team.update", json!({"id":team_id,"config":team}));
    let repo = source.root().join("repo");
    fs::rename(repo.join(".git"), source.root().join("saved-git"))?;
    let probe = call(
        &mut c,
        "project.probeDirectory",
        json!({"machineId":alias,"path":repo}),
    );
    assert_eq!(probe["kind"], "plain");
    assert_eq!(
        call(&mut c, "manager.get", json!({"id":manager["id"]}))["config"],
        config
    );
    assert_eq!(
        call(&mut c, "team.get", json!({"id":team_id}))["config"],
        team
    );
    let draft = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"legacy"}),
    );
    assert!(
        draft["managerState"]["activity"]["message"]
            .as_str()
            .unwrap()
            .contains("Cross-Machine execution requires a Git repository"),
        "{draft}"
    );
    config["cliOrder"] = json!([same["id"]]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"manager","sessionId":draft["id"]},"profileId":same["id"]}),
    );
    let restored = call(&mut c, "session.get", json!({"id":draft["id"]}));
    assert_eq!(restored["currentProfileId"], same["id"]);
    assert_eq!(restored["conversationState"]["kind"], "ready", "{restored}");
    assert!(restored["managerTerminal"].is_object());
    let automatic = call(&mut c, "session.resumeAutomatic", json!({"id":draft["id"]}));
    assert!(automatic["manualProfileId"].is_null());
    assert_eq!(automatic["managerTerminal"], restored["managerTerminal"]);
    let next = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"next"}),
    );
    assert_eq!(next["conversationState"]["kind"], "ready", "{next}");
    hold_codex_turn(&source)?;
    team["roles"][0]["cliOrder"] = json!([same["id"]]);
    call(&mut c, "team.update", json!({"id":team_id,"config":team}));
    call(
        &mut c,
        "worktree.create",
        json!({"sessionId":next["id"],"name":"aligned"}),
    );
    for pane in launched_panes(&mut c, 2) {
        add_panes::wait_delivery(&db, "aligned Pane received its task", &pane["id"]);
        assert_eq!(pane["machineId"], core_id(&source));
        assert_eq!(pane["currentProfileId"], same["id"]);
        call(
            &mut c,
            "cliProfile.switch",
            json!({"target":{"kind":"pane","paneId":pane["id"]},"profileId":same["id"]}),
        );
        let automatic = call(&mut c, "pane.resumeAutomatic", json!({"id":pane["id"]}));
        assert_eq!(automatic["automaticModel"], true);
        assert_eq!(automatic["terminal"], pane["terminal"]);
    }
    Ok(())
}
