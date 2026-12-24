use super::*;

#[test]
fn project_board_undo_preserves_the_team_selected_by_an_existing_draft() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut client) = control(&core);
    let manager = setup(&mut client, &core, "", json!([]));
    let project_id = &manager["projectId"];
    let original = call(
        &mut client,
        "projectBoard.get",
        json!({"projectId":project_id}),
    );
    let updated = call(
        &mut client,
        "project.updateTeam",
        json!({
            "projectId":project_id,"managerId":manager["id"],"roles":[],"expectedRevision":original["revision"]
        }),
    );
    let initial_team = &original["teams"][0];
    let private_team = &initial_team["id"];
    assert_eq!(
        updated["managers"][0]["config"]["defaultTeamId"],
        *private_team
    );
    assert_eq!(updated["teams"][0]["config"]["roles"], json!([]));
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Project draft","managerId":manager["id"]}),
    );
    assert_eq!(draft["teamId"], *private_team);
    let restored = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId":project_id,"expectedRevision":updated["revision"]}),
    );
    assert_eq!(restored["managers"], original["managers"]);
    assert_eq!(
        call(&mut client, "team.get", json!({"id":private_team})),
        *initial_team
    );
    let wt = call(
        &mut client,
        "worktree.create",
        json!({"name":"kept-team","sessionId":draft["id"]}),
    );
    assert!(wt["id"].is_string());
    assert_eq!(wt["frozenTeam"]["team"], *initial_team);
    Ok(())
}

fn start_on_demand(c: &mut Client, manager: &Value, team: &Value) -> (Value, Value) {
    let session = call(
        c,
        "session.create",
        json!({"name":"demand","managerId":manager["id"],"teamId":team["id"]}),
    );
    let wt = call(
        c,
        "worktree.create",
        json!({"name":"demand","sessionId":session["id"]}),
    );
    let ready = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(c, "worktree.get", json!({"id":wt["id"]})),
        |wt| wt["activity"]["kind"] != "working",
    );
    assert_eq!(ready["activity"]["kind"], "idle", "{ready}");
    assert!(ready["layout"].is_null());
    assert_eq!(call(c, "pane.list", json!({})), json!([]));
    (session, ready)
}

#[test]
fn first_on_demand_writer_uses_the_prepared_repository_and_frozen_team_until_archive() -> Result<()>
{
    frozen_role_until_archive("Writer", true)
}

#[test]
fn first_on_demand_reader_uses_the_pane_directory_and_frozen_team_until_archive() -> Result<()> {
    frozen_role_until_archive("Reader", false)
}

fn frozen_role_until_archive(name: &str, writes_code: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[{"state":"idle"},{"hook":"SessionStart"},{"await_file":"never"}]})
            .to_string(),
    )?;
    let repo = role_repo(&core, &[])?;
    let initial_worktrees = git(&repo, &["worktree", "list", "--porcelain"]);
    let _writable = Writable(core.root().join(".local/share/troupe/skills"));
    let source = skill_source(core.root(), &["check"], "frozen skill")?;
    fs::write(core.root().join("claude.json"), json!({"steps":[
        {"capture_launch":"launch"},{"state":"idle"},{"capture_input":"boot"},{"await_file":"never"}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, r#"pwd >> "$HOME/prepared-in""#, json!([]));
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut cfg = project["config"].clone();
    cfg["integrationBranch"] = json!("");
    cfg["worktreeRoot"] = json!("");
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":cfg}),
    );
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"Selected","source":{"kind":"directory","path":source},"lockedCommit":null,"enabledSkills":["check"]}),
    );
    let role = call(
        &mut c,
        "role.create",
        json!({"name":name,"instructions":"Frozen role","writesCode":writes_code}),
    );
    let profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Claude","cli":"claude","model":"frozen-model","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"On call","roles":[{
            "roleId":role["id"],"count":0,"cliOrder":[profile["id"]],"overrides":"Frozen override","skills":[{"packId":pack["id"],"skill":"check"}]
        }]}}),
    );
    let (session, wt) = start_on_demand(&mut c, &manager, &team);
    assert_eq!(
        fs::read_to_string(core.root().join("prepared-in"))?.trim(),
        repo.to_str().unwrap()
    );
    assert!(git(&repo, &["branch", "--list", "troupe/*"]).is_empty());
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    let root = core.root().join(".local/share/troupe/worktrees/sample");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let plan: String = db.query_row(
        "SELECT plan FROM preparations WHERE id=? AND status_ready=1",
        [wt["id"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    let plan: Value = serde_json::from_str(&plan)?;
    assert_eq!(plan["root"], json!(root));
    assert_eq!(plan["integration"], "integration");
    call(
        &mut c,
        "team.update",
        json!({"id":team["id"],"config":{"name":"Empty","roles":[]}}),
    );
    call(&mut c, "role.delete", json!({"id":role["id"]}));
    call(&mut c, "cliProfile.delete", json!({"id":profile["id"]}));
    call(&mut c, "skillPack.delete", json!({"id":pack["id"]}));
    let pane = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":role["id"],"name":""}),
    );
    wait_until("first frozen role boot", || {
        core.root().join("boot").exists()
    });
    let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(current["currentProfileId"], profile["id"]);
    let layout = call(&mut c, "worktree.get", json!({"id":wt["id"]}))["layout"].clone();
    assert_eq!(layout, json!({"kind":"leaf","paneId":pane["id"]}));
    let launch: Value = serde_json::from_slice(&fs::read(core.root().join("launch"))?)?;
    let agent = name.to_lowercase();
    let dir = core
        .root()
        .join(c.project_runs("sample"))
        .join(number)
        .join("panes")
        .join(&agent);
    let cwd = if writes_code {
        root.join(format!("{agent}-{number}-demand"))
    } else {
        dir.clone()
    };
    assert_eq!(
        launch["cwd"],
        json!(cwd),
        "Launch coding Roles in Git worktrees and read-only Roles in their Pane directories"
    );
    assert!(
        launch["argv"]
            .as_array()
            .unwrap()
            .contains(&json!("frozen-model"))
    );
    let instructions = fs::read_to_string(dir.join("role.md"))?;
    assert!(
        instructions.contains("Frozen role") && instructions.contains("Frozen override"),
        "{instructions}"
    );
    assert!(
        fs::read_to_string(dir.join("troupe/.claude/skills/check/SKILL.md"))?
            .contains("frozen skill")
    );
    if writes_code {
        assert_eq!(
            git(&cwd, &["branch", "--show-current"]).trim(),
            format!("troupe/{agent}/{number}-demand")
        );
    } else {
        assert_eq!(
            git(&repo, &["worktree", "list", "--porcelain"]),
            initial_worktrees,
            "Skip Git worktree creation for on-demand read-only Roles"
        );
        assert!(
            git(&repo, &["branch", "--list", "troupe/*"]).is_empty(),
            "Use Pane directories without branches for read-only Roles"
        );
    }
    assert_eq!(
        fs::read_to_string(core.root().join("prepared-in"))?
            .lines()
            .count(),
        1
    );
    archive::authorize_abandon(&core, &mut c, &session)?;
    call(&mut c, "worktree.withdraw", json!({"id":wt["id"]}));
    let progress = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]}))["archiveProgress"].clone(),
        |p| p["status"] != "running",
    );
    assert_eq!(progress["status"], "completed", "{progress}");
    if writes_code {
        assert!(!cwd.exists());
    }
    assert_eq!(
        git(&repo, &["worktree", "list", "--porcelain"]),
        initial_worktrees
    );
    assert!(git(&repo, &["branch", "--list", "troupe/*"]).is_empty());
    Ok(())
}

fn prompt_fixture(
    core: &HcSession,
    extra: &[(&str, &str)],
    manager_steps: Value,
    role_steps: Value,
) -> Result<(support::Process, Client, Value)> {
    install(core)?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":manager_steps}).to_string(),
    )?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":role_steps}).to_string(),
    )?;
    let (server, mut c) = control_with(core, extra);
    let manager = setup(&mut c, core, "", json!([]));
    let team = dormant_rd_team(&mut c, &manager["projectId"]);
    let (session, _) = start_on_demand(&mut c, &manager, &team);
    fs::write(core.root().join("prompt"), "")?;
    Ok((server, c, session))
}

fn dormant_rd_team(c: &mut Client, project_id: &Value) -> Value {
    let team = claude_team(c, project_id, "role:rd");
    let mut cfg = team["config"].clone();
    cfg["roles"][0]["count"] = json!(0);
    call(c, "team.update", json!({"id":team["id"],"config":cfg}))
}

#[test]
fn invalid_prompt_arguments_leave_dormant_roles_and_git_untouched() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let cases = [
        (
            "rd",
            vec!["--item", "missing-item"],
            "WorkItem does not belong to this Session",
        ),
        (
            "rd",
            vec!["--after-dispatch", "dispatch:missing"],
            "Previous dispatch must belong to this Session",
        ),
        (
            "reviewer",
            vec!["--repo", "owner/repo", "--pr", "0"],
            "Invalid repository or PR number",
        ),
        (
            "reviewer",
            vec!["--repo", "bad/repo/name", "--pr", "1"],
            "Invalid repository or PR number",
        ),
        (
            "rd",
            vec!["--repo", "owner/repo", "--pr", "1"],
            "Review target must be a Reviewer",
        ),
    ];
    let mut steps = vec![json!({"state":"idle"})];
    for (i, (agent, flags, _)) in cases.iter().enumerate() {
        let mut argv = vec![
            "sh",
            "-c",
            r#"trp agent prompt "$@" 2> "$HOME/error-$0"; echo $? > "$HOME/code-$0""#,
        ];
        let index = i.to_string();
        argv.extend([index.as_str(), agent, "validate"]);
        argv.extend(flags);
        steps.push(json!({"await_file":format!("prompt-{i}")}));
        steps.push(json!({"run":argv}));
    }
    steps.push(json!({"await_file":"never"}));
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":steps}).to_string(),
    )?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"wait_input":true},{"await_file":"never"}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let team = claude_team(&mut c, &manager["projectId"], "role:rd");
    let mut cfg = team["config"].clone();
    cfg["roles"][0]["count"] = json!(0);
    let mut reviewer = cfg["roles"][0].clone();
    reviewer["roleId"] = json!("role:reviewer");
    cfg["roles"].as_array_mut().unwrap().push(reviewer);
    call(&mut c, "team.update", json!({"id":team["id"],"config":cfg}));
    start_on_demand(&mut c, &manager, &team);
    let repo = core.root().join("repo");
    let worktrees = git(&repo, &["worktree", "list", "--porcelain"]);
    for (i, (agent, flags, expected)) in cases.iter().enumerate() {
        fs::write(core.root().join(format!("prompt-{i}")), "")?;
        let code = core.root().join(format!("code-{i}"));
        wait_until("invalid prompt result", || {
            fs::read_to_string(&code).is_ok_and(|s| !s.trim().is_empty())
        });
        let error = fs::read_to_string(core.root().join(format!("error-{i}")))?;
        assert_ne!(fs::read_to_string(code)?.trim(), "0", "{agent} {flags:?}");
        assert!(error.contains(expected), "{agent} {flags:?}: {error}");
        let fix = "Validate arguments before panes::add_role to avoid creating Panes, Git worktrees or branches for invalid dispatches";
        assert_eq!(
            call(&mut c, "pane.list", json!({})),
            json!([]),
            "{agent} {flags:?}: {fix}"
        );
        assert!(
            git(&repo, &["branch", "--list", "troupe/*"]).is_empty(),
            "{fix}"
        );
        assert_eq!(
            git(&repo, &["worktree", "list", "--porcelain"]),
            worktrees,
            "{fix}"
        );
    }
    Ok(())
}

#[test]
fn prompt_replays_the_same_cold_start_and_dispatch_after_a_restart() -> Result<()> {
    let core = HcSession::start()?;
    let (server, c, session) = prompt_fixture(
        &core,
        &[],
        json!([
            {"state":"idle"},{"await_file":"prompt"},{"run":["sh","-ec",r#"
            for name in rddd reviewer; do
                if trp agent prompt "$name" typo; then exit 1; fi
            done
            trp agent prompt RD implement > "$HOME/id" 2> "$HOME/error" || touch "$HOME/failed"
        "#]},{"await_file":"check-names"},{"run":["sh","-ec",r#"
            for name in rd2 RD; do
                if trp agent prompt "$name" typo; then exit 1; fi
            done
            touch "$HOME/rejected"
        "#]},{"await_file":"never"}
        ]),
        json!([{"capture_launch":"started"},{"await_file":"ready"},{"state":"idle"},{"capture_input":"boot"},{"state":"working"},{"capture_input":"assignment"},{"await_file":"never"}]),
    )?;
    wait_until("cold launch", || {
        core.root().join("started").exists() || core.root().join("failed").exists()
    });
    assert!(
        !core.root().join("failed").exists(),
        "{}",
        fs::read_to_string(core.root().join("error"))?
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let key: String = db.query_row("SELECT request FROM pane_requests", [], |r| r.get(0))?;
    let expected = format!("dispatch:{}", key.strip_prefix("prompt:").unwrap());
    drop(c);
    drop(server);
    let (_server, mut c) = control(&core);
    fs::write(core.root().join("ready"), "")?;
    wait_until("dispatch result", || {
        core.root().join("assignment").exists() || core.root().join("failed").exists()
    });
    assert!(
        !core.root().join("failed").exists(),
        "{}",
        fs::read_to_string(core.root().join("error"))?
    );
    wait_until("dispatch receipt", || {
        fs::read_to_string(core.root().join("id")).is_ok_and(|s| s.trim() == expected)
    });
    let assignment = fs::read_to_string(core.root().join("assignment"))?;
    assert!(
        assignment.contains("implement") && assignment.contains(&expected),
        "{assignment}"
    );
    fs::write(core.root().join("check-names"), "")?;
    wait_until("wrong instance names rejected", || {
        core.root().join("rejected").exists()
    });
    let panes = call(&mut c, "pane.list", json!({}));
    assert_eq!(panes.as_array().unwrap().len(), 1);
    assert_eq!(panes[0]["name"], "rd");
    assert_eq!(panes[0]["dispatch"]["id"], expected);
    let events = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"],"mode":"events"}),
    );
    assert_eq!(
        events["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "dispatchPending")
            .count(),
        1
    );
    Ok(())
}

#[test]
fn agy_startup_auth_clears_before_the_first_dispatch() -> Result<()> {
    agy_startup_prompt(false)
}

#[test]
fn agy_startup_auth_times_out_then_allows_redispatch_after_login() -> Result<()> {
    agy_startup_prompt(true)
}

fn agy_startup_prompt(wait_for_login: bool) -> Result<()> {
    use fallback::{capture, events_cursor, notifications_since, script};

    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},{"await_file":"prompt"},
            {"run":["sh","-c",r#"trp agent prompt rd implement > "$HOME/id" 2> "$HOME/error"; echo $? > "$HOME/code""#]},
            {"await_file":"retry"},
            {"run":["sh","-c",r#"trp agent prompt rd implement > "$HOME/id" 2> "$HOME/error"; echo $? > "$HOME/retry-code""#]},
            {"await_file":"never"}
        ]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([
            {"state":"blocked","kind":"auth","msg":"Sign in required"},{"await_file":"login"},
            {"state":"idle"},{"capture_input":"boot"},{"capture_input":"assignment"},{"await_file":"never"}
        ]),
        0,
    )?;
    let (_server, mut c) = if wait_for_login {
        control_with(&core, &[("TROUPE_STARTUP_AUTH_GRACE_MS", "750")])
    } else {
        control(&core)
    };
    let manager = setup(&mut c, &core, "", json!([]));
    let profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"agy","cli":"agy","model":"fixture","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"On call","roles":[{
            "roleId":"role:rd","count":0,"cliOrder":[profile["id"]],"overrides":"","skills":[]
        }]}}),
    );
    start_on_demand(&mut c, &manager, &team);
    let cursor = events_cursor(&core);
    fs::write(core.root().join("prompt"), "")?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({}))[0].clone(),
        |p| p["terminal"].is_object(),
    );
    let addr = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    wait_for(
        || add_panes::hc_get(&core, addr),
        |t| t["status"]["kind"] == "auth",
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    if wait_for_login {
        wait_for(|| json!(core.root().join("code").exists()), |v| v == true);
        assert_ne!(capture(&core, "code").trim(), "0");
        assert!(capture(&core, "error").contains("Sign in required"));
        let blocked = call(&mut c, "pane.get", json!({"id":pane["id"]}));
        assert_eq!(blocked["state"]["activity"]["reason"], "auth");
        assert!(blocked["dispatch"].is_null());
        assert_role_block_edges(&mut c, &pane, &["blocked"]);
    } else {
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(600));
    }
    fs::write(core.root().join("login"), "")?;
    if wait_for_login {
        capture(&core, "boot");
        wait_until("boot acknowledged after login", || {
            db.query_row(
                "SELECT delivery IN ('sent','complete') FROM pane_launches WHERE pane=?",
                [pane["id"].as_str().unwrap()],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        });
        fs::write(core.root().join("retry"), "")?;
    }
    let code = capture(&core, if wait_for_login { "retry-code" } else { "code" });
    assert_eq!(
        code.trim(),
        "0",
        "{}",
        fs::read_to_string(core.root().join("error"))?
    );
    let id = capture(&core, "id");
    let assignment = capture(&core, "assignment");
    assert!(
        id.starts_with("dispatch:")
            && assignment.contains(id.trim())
            && assignment.contains("implement")
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM manager_dispatches", [], |r| r
            .get::<_, i64>(0))?,
        1
    );
    let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(current["terminal"], pane["terminal"]);
    assert_eq!(current["state"]["activity"]["kind"], "idle");
    let notices = notifications_since(&core, &cursor, &pane["id"]);
    if wait_for_login {
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0]["message"], "Sign in required");
        assert_role_block_edges(&mut c, &pane, &["blocked", "unblocked"]);
    } else {
        assert!(notices.is_empty(), "{notices:?}");
        assert_role_block_edges(&mut c, &pane, &[]);
    }
    let unwanted = if wait_for_login {
        "%Turn interrupted%"
    } else {
        "%"
    };
    for query in [
        "SELECT count(*) FROM conversation_entries WHERE json_extract(entry,'$.content.kind')='hcNotice' AND json_extract(entry,'$.content.text') LIKE ?",
        "SELECT count(*) FROM manager_queue WHERE message LIKE ?",
    ] {
        assert_eq!(
            db.query_row(query, [unwanted], |r| r.get::<_, i64>(0))?,
            0,
            "{query}"
        );
    }
    Ok(())
}

#[test]
fn prompt_reports_a_blocked_cold_start_and_keeps_the_pane() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut c, _) = prompt_fixture(
        &core,
        SHORT_STARTUP_WATCH,
        json!([
            {"state":"idle"},{"await_file":"prompt"},{"run":["sh","-c",r#"trp agent prompt rd implement > "$HOME/id" 2> "$HOME/error"; echo $? > "$HOME/exit""#]},
            {"await_file":"retry"},{"run":["sh","-c",r#"trp agent prompt rd implement > "$HOME/retry-id" 2> "$HOME/retry-error"; echo $? > "$HOME/retry-code""#]},{"await_file":"never"}
        ]),
        json!([{"state":"blocked","kind":"permission","msg":"Confirm startup"},{"await_file":"confirm"},
            {"state":"idle"},{"capture_input":"boot"},{"capture_input":"assignment"},{"await_file":"never"}]),
    )?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || json!(core.root().join("exit").is_file()),
        |v| v == true,
    );
    let error = fs::read_to_string(core.root().join("error"))?;
    assert!(
        error.contains("rd") && error.contains("Confirm startup"),
        "{error}"
    );
    assert_ne!(fs::read_to_string(core.root().join("exit"))?.trim(), "0");
    let watch_secs = if cfg!(feature = "test-support") {
        2
    } else {
        30
    };
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(watch_secs + 1));
    let panes = call(&mut c, "pane.list", json!({}));
    assert_eq!(panes.as_array().unwrap().len(), 1);
    let activity = &panes[0]["state"]["activity"];
    let fix = "Pause launch::watch and send_role_first on blocked terminals. Preserve the prompt and terminal.";
    assert_eq!(activity["kind"], "blocked", "{fix}: {activity}");
    assert_eq!(activity["reason"], "permission", "{fix}: {activity}");
    assert_eq!(activity["message"], "Confirm startup", "{fix}: {activity}");
    assert!(
        activity["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("openTerminal")),
        "{fix}: {activity}"
    );
    let terminal = panes[0]["terminal"]["hcTerminalId"].as_str().unwrap();
    assert_eq!(add_panes::hc_get(&core, terminal)["state"], "live", "{fix}");
    assert!(panes[0]["dispatch"].is_null());
    fs::write(core.root().join("confirm"), "")?;
    wait_until("first message delivered after confirmation", || {
        fs::read_to_string(core.root().join("boot"))
            .is_ok_and(|s| s.contains("Follow the Manager's dispatch"))
    });
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    add_panes::wait_delivery(
        &db,
        "first message acknowledged after confirmation",
        &panes[0]["id"],
    );
    fs::write(core.root().join("retry"), "")?;
    wait_until("dispatch after confirmation", || {
        fs::read_to_string(core.root().join("retry-code")).is_ok_and(|s| !s.trim().is_empty())
    });
    assert_eq!(
        fs::read_to_string(core.root().join("retry-code"))?.trim(),
        "0",
        "{}",
        fs::read_to_string(core.root().join("retry-error"))?
    );
    let dispatch = fs::read_to_string(core.root().join("retry-id"))?;
    assert!(dispatch.starts_with("dispatch:"), "{dispatch}");
    let assignment = fs::read_to_string(core.root().join("assignment"))?;
    assert!(
        assignment.contains(dispatch.trim()) && assignment.contains("implement"),
        "{assignment}"
    );
    Ok(())
}

#[test]
fn blocked_reply_to_the_first_send_retries_on_the_same_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fallback::script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"boot"},{"await_file":"never"}]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "reject-first-send");
    let manager = setup(&mut c, &core, "", json!([]));
    let team = dormant_rd_team(&mut c, &manager["projectId"]);
    let (_, wt) = start_on_demand(&mut c, &manager, &team);
    let pane = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":"role:rd","name":""}),
    );
    let refused = fallback::capture(&core, "proxy.sock.trace");
    let current = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| core.root().join("boot").exists() || p["state"]["activity"]["reason"] == "error",
    );
    assert_eq!(current["terminal"]["hcTerminalId"], refused);
    assert!(
        core.root().join("boot").exists(),
        "Wait and retry blocked initial terminal.send after terminal.get on the same terminal: {current}"
    );
    assert!(
        fs::read_to_string(core.root().join("boot"))?.contains("Follow the Manager's dispatch")
    );
    Ok(())
}

fn starting_prompt(
    core: &HcSession,
    extra: &[(&str, &str)],
) -> Result<(support::Process, Client, Value)> {
    let result = prompt_fixture(
        core,
        extra,
        json!([
            {"state":"idle"},{"await_file":"prompt"},
            {"run":["sh","-c",r#"trp agent prompt rd implement > "$HOME/id" 2> "$HOME/error"; touch "$HOME/finished""#]},
            {"await_file":"retry"},{"run":["sh","-ec",r#"trp agent prompt rd retry > "$HOME/retry-id""#]},{"await_file":"never"}
        ]),
        json!([{"run":["echo","Starting CLI"]},{"capture_launch":"started"},{"await_file":"ready"},{"state":"idle"},{"capture_input":"boot"},{"capture_input":"assignment"},{"await_file":"never"}]),
    )?;
    wait_until("starting role", || core.root().join("started").exists());
    Ok(result)
}

#[test]
fn prompt_stops_waiting_when_the_user_closes_the_starting_pane() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut c, _) = starting_prompt(&core, &[])?;
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    call(
        &mut c,
        "pane.close",
        json!({"id":pane["id"],"confirmWorking":true}),
    );
    let closed = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(closed["state"]["kind"], "closed");
    wait_until("prompt stopped", || core.root().join("finished").exists());
    let error = fs::read_to_string(core.root().join("error"))?;
    assert!(error.contains("closed"), "{error}");
    Ok(())
}

#[test]
fn prompt_stops_waiting_when_the_worktree_is_withdrawn() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut c, _) = starting_prompt(&core, &[])?;
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    call(
        &mut c,
        "worktree.withdraw",
        json!({"id":pane["worktreeId"]}),
    );
    wait_for(
        || json!(core.root().join("finished").exists()),
        |v| v == true,
    );
    let error = fs::read_to_string(core.root().join("error"))?;
    assert!(error.contains("archiv"), "{error}");
    Ok(())
}

#[test]
fn timed_out_prompt_keeps_the_instance_for_retry() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut c, _) = starting_prompt(
        &core,
        &[
            SHORT_STARTUP_WATCH,
            &[("TROUPE_TEST_PROMPT_READY_SECS", "2")],
        ]
        .concat(),
    )?;
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    let timeout = if cfg!(feature = "test-support") {
        2
    } else {
        60
    };
    wait_within(
        std::time::Duration::from_secs(timeout + 15),
        || json!(core.root().join("finished").exists()),
        |v| v == true,
    );
    let error = fs::read_to_string(core.root().join("error"))?;
    assert!(
        error.contains(&format!("was not ready within {timeout} seconds"))
            && error.contains("Retry dispatch"),
        "{error}"
    );
    let waiting = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert!(waiting["dispatch"].is_null(), "{waiting}");
    assert!(!core.root().join("assignment").exists());
    fs::write(core.root().join("ready"), "")?;
    wait_until("boot after prompt timed out", || {
        core.root().join("boot").exists()
    });
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    add_panes::wait_delivery(&db, "boot recorded after timeout", &pane["id"]);
    fs::write(core.root().join("retry"), "")?;
    wait_until("retry dispatch", || {
        fs::read_to_string(core.root().join("retry-id")).is_ok_and(|s| s.starts_with("dispatch:"))
    });
    let panes = call(&mut c, "pane.list", json!({}));
    assert_eq!(panes.as_array().unwrap().len(), 1);
    assert_eq!(panes[0]["id"], pane["id"]);
    Ok(())
}
