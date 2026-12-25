use super::*;
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

fn running_checkout(core: &HcSession, pane: &Value) -> PathBuf {
    let terminal = add_panes::hc_get(core, pane["terminal"]["hcTerminalId"].as_str().unwrap());
    terminal["cwd"].as_str().unwrap().into()
}

fn expect_checkout(directory: &Path, head: &str, index: &str, working: &[u8]) -> Result<()> {
    assert_eq!(git(directory, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(directory, &["ls-files", "--stage"]), index);
    assert_eq!(fs::read(directory.join("binary"))?, working);
    assert_ne!(
        directory.join("binary").metadata()?.permissions().mode() & 0o111,
        0
    );
    assert_eq!(fs::read(directory.join("new file"))?, [1, 0, 255]);
    assert!(!directory.join("ignored").exists());
    Ok(())
}

#[test]
fn offline_writer_needs_confirmation_and_preserves_the_returning_checkout() -> Result<()> {
    offline_writer(Wake::Delete)
}

#[test]
fn failed_offline_reopen_rolls_back_target_before_normal_handoff() -> Result<()> {
    offline_writer(Wake::Rollback)
}

#[test]
fn archive_owns_wake_leftovers_until_deletion_and_forgets_pending_takeovers() -> Result<()> {
    offline_writer(Wake::Archive)
}

enum Wake {
    Delete,
    Rollback,
    Archive,
}

fn offline_writer(wake_action: Wake) -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let route = primary.add_remote("worker", &worker)?;
    for core in [&primary, &worker] {
        install(core)?;
        fallback::script(
            core,
            "claude",
            json!([
                {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},
                {"state":"working"},{"hook":"SessionStart"},{"await_file":"old-status"},
                {"state":"blocked","kind":"error","msg":"obsolete writer error"},
                {"hook":"StopFailure","fields":{"error":"authentication_failed"}},
                {"run":["sh","-c",r#"echo done > "$HOME/old-status-sent""#]},{"await_file":"hold"}
            ]),
            0,
        )?;
    }
    let (_server, mut c) = control_with(&primary, SHORT_STARTUP_WATCH);
    let manager = setup(&mut c, &primary, "", json!([]));
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let machine = core_id(&worker);
    let target = core_id(&primary);
    add_panes::insert_ssh_machine(&db, &machine, "worker")?;
    add_panes::insert_ssh_machine(&db, &target, "primary")?;
    let remote = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Worker","cli":"claude","model":"remote","flags":[],"machineId":machine}),
    );
    let local = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Primary","cli":"claude","model":"local","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Writers","roles":[
            {"roleId":"role:rd","count":1,"cliOrder":[remote["id"],local["id"]],"overrides":"","skills":[]}
        ]}}),
    );
    fallback::script(
        &primary,
        "codex",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"await_file":"hold"}
        ]),
        0,
    )?;
    start_session(&mut c, &primary, &manager, &team, "sleeping-rd")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    let id = &pane["id"];
    add_panes::wait_delivery(&db, "initial writer delivery", id);
    let source = running_checkout(&primary, &pane);
    let base = git(&source, &["rev-parse", "HEAD"]);
    let expected = if matches!(wake_action, Wake::Delete) {
        let origin = primary.root().join("origin.git");
        git(primary.root(), &["init", "--bare", "origin.git"]);
        git(
            &primary.root().join("repo"),
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        fs::write(source.join("published"), "synced")?;
        git(&source, &["add", "published"]);
        git(
            &source,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=test@example.org",
                "commit",
                "-m",
                "published delivery",
            ],
        );
        git(&source, &["push", origin.to_str().unwrap(), "HEAD"]);
        let pushed = git(&source, &["rev-parse", "HEAD"]);
        assert_ne!(pushed, base);
        pushed
    } else {
        base
    };
    fs::write(source.join("draft"), "private change")?;
    let label = format!("troupe-pane={}", id.as_str().unwrap());
    let stopped = || {
        archive::terminals(&worker, &label)
            .unwrap()
            .iter()
            .all(|t| t["state"] == "finished")
    };
    assert!(!stopped());
    let old_route_active = || {
        db.query_row(
        "SELECT EXISTS(SELECT 1 FROM doc_routes WHERE short=? AND machine='worker' AND token IS NOT NULL)",
        [pane["shortId"].as_str().unwrap()],|r| r.get::<_,bool>(0))
    };
    assert!(old_route_active()?);
    drop(route);
    add_panes::set_ssh_machine_connection(&db, &machine, "offline")?;
    let mut input = json!({"target":{"kind":"pane","paneId":id},"profileId":local["id"]});
    assert!(c.rpc("cliProfile.switch", input.clone())["error"].is_object());
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":id}))["machineId"],
        machine
    );
    input["restartOfflineTerminal"] = pane["terminal"]["hcTerminalId"].clone();
    if matches!(wake_action, Wake::Rollback) {
        let repo = primary.root().join("repo");
        let before = git(&repo, &["worktree", "list", "--porcelain"]);
        let branches = git(&repo, &["for-each-ref", "refs/heads"]);
        db.execute_batch(
            "CREATE TRIGGER fail_takeover BEFORE INSERT ON offline_takeovers
             BEGIN SELECT RAISE(ABORT,'injected takeover failure'); END;",
        )?;
        let failed = c.rpc("cliProfile.switch", input.clone());
        assert!(failed["error"].is_object(), "{failed}");
        db.execute_batch("DROP TRIGGER fail_takeover")?;
        assert_eq!(
            git(&repo, &["worktree", "list", "--porcelain"]),
            before,
            "{failed}"
        );
        assert_eq!(git(&repo, &["for-each-ref", "refs/heads"]), branches);
        assert!(old_route_active()?);
        let _returned = primary.add_remote("worker", &worker)?;
        add_panes::set_ssh_machine_connection(&db, &machine, "online")?;
        input
            .as_object_mut()
            .unwrap()
            .remove("restartOfflineTerminal");
        call(&mut c, "cliProfile.switch", input);
        let moved = wait_within(
            ROLE_LAUNCH_TIMEOUT,
            || call(&mut c, "pane.get", json!({"id":id})),
            |p| p["terminal"]["machineId"] == target && p["transferProgress"].is_null(),
        );
        let restored = running_checkout(&primary, &moved);
        assert_eq!(
            fs::read_to_string(restored.join("draft"))?,
            "private change"
        );
        return Ok(());
    }
    call(&mut c, "cliProfile.switch", input);
    assert!(!old_route_active()?);
    let running = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| p["machineId"] == target && p["state"]["activity"]["kind"] == "working",
    );
    let checkout = running_checkout(&primary, &running);
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), expected);
    if matches!(wake_action, Wake::Delete) {
        assert_eq!(fs::read_to_string(checkout.join("published"))?, "synced");
    }
    assert!(!checkout.join("draft").exists());
    let last_event: i64 = db.query_row("SELECT max(sequence) FROM events", [], |row| row.get(0))?;
    fs::write(worker.root().join("old-status"), "")?;
    fallback::capture(&worker, "old-status-sent");
    let _returned = primary.add_remote("returned", &worker)?;
    let wake = std::time::Instant::now();
    wait_until("old writer stopped", stopped);
    assert!(wake.elapsed() < std::time::Duration::from_secs(5));
    let wt = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":pane["worktreeId"]})),
        |w| w["wakeLeftovers"][0]["path"].is_string(),
    );
    let item = &wt["wakeLeftovers"][0];
    let current = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(current["terminal"], running["terminal"]);
    assert_eq!(current["state"]["activity"]["kind"], "working");
    let stale_blocks: i64 = db.query_row(
        "SELECT count(*) FROM events WHERE sequence>? AND json_extract(event,'$.paneId')=?
         AND json_extract(event,'$.kind')='paneStateChanged'
         AND json_extract(event,'$.state.activity.kind')='blocked'",
        rusqlite::params![last_event, id.as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(stale_blocks, 0);
    let leftover = Path::new(item["path"].as_str().unwrap());
    assert!(!source.exists());
    assert_eq!(
        fs::read_to_string(leftover.join("draft"))?,
        "private change"
    );
    add_panes::set_ssh_machine_connection(&db, &machine, "online")?;
    let files = call(
        &mut c,
        "explorer.list",
        json!({"sessionId":pane["sessionId"],"rootId":format!("leftover:{}",item["id"].as_str().unwrap())}),
    );
    assert!(
        files["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == "draft")
    );
    let delete = json!({"sessionId":pane["sessionId"],"leftoverId":item["id"]});
    if matches!(wake_action, Wake::Archive) {
        let session_id = json!({"id":pane["sessionId"]});
        let session = call(&mut c, "session.get", session_id.clone());
        archive::authorize_abandon(&primary, &mut c, &session)?;
        let worktree = json!({"id":pane["worktreeId"]});
        call(&mut c, "worktree.abandon", worktree.clone());
        assert!(c.rpc("worktree.deleteLeftover", delete.clone())["error"].is_object());
        let archived = wait_within(
            std::time::Duration::from_secs(60),
            || call(&mut c, "worktree.get", worktree.clone()),
            |row| row["archiveProgress"]["status"] != "running",
        );
        assert_eq!(
            archived["archiveProgress"]["status"], "completed",
            "{archived}"
        );
        assert!(
            archived["wakeLeftovers"]
                .as_array()
                .is_none_or(Vec::is_empty)
        );
        assert!(c.rpc("worktree.deleteLeftover", delete.clone())["error"].is_object());
        let record = call(&mut c, "archive.get", session_id.clone());
        assert!(record["leftovers"].as_array().unwrap().contains(item));
        call(&mut c, "archive.deleteLeftover", delete);
        assert!(!leftover.exists());
        let roots = call(
            &mut c,
            "explorer.roots",
            json!({"sessionId":pane["sessionId"]}),
        );
        assert!(
            !roots
                .to_string()
                .contains(&format!("leftover:{}", item["id"].as_str().unwrap()))
        );
        let record = call(&mut c, "archive.get", session_id.clone());
        assert!(!record["leftovers"].as_array().unwrap().contains(item));
        drop(_returned);
        db.execute(
            "INSERT INTO offline_takeovers(id,owner,machine,terminal,worktree,checkout)
             VALUES('pending',?,?, 'gone',?,'{}')",
            rusqlite::params![id.as_str(), machine, pane["worktreeId"].as_str()],
        )?;
        call(&mut c, "session.delete", session_id);
        let _rejoined = primary.add_remote("worker", &worker)?;
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(600));
        assert_eq!(
            db.query_row("SELECT count(*) FROM offline_takeovers", [], |r| r
                .get::<_, u32>(0))?,
            0
        );
        return Ok(());
    }
    call(&mut c, "worktree.deleteLeftover", delete);
    assert!(!leftover.exists());
    assert!(checkout.exists());
    Ok(())
}

#[test]
fn writer_recaptures_source_edits_after_target_preparation_fails() -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    for core in [&primary, &worker] {
        install(core)?;
        fallback::script(
            core,
            "claude",
            json!([
                {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},{"state":"working"},
                {"hook":"SessionStart"},{"await_file":"hold"}
            ]),
            0,
        )?;
    }
    let (_server, mut c) = control_with(&primary, SHORT_STARTUP_WATCH);
    let manager = setup(&mut c, &primary, "", json!([]));
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let target = core_id(&worker);
    add_panes::insert_ssh_machine(&db, &target, "worker")?;
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    config["machineCommands"] = json!({&target:{"kind":"override",
        "prepareCommand":r#"pwd > "$HOME/prepared-checkout"; test -f "$HOME/allow-prepare""#, "cleanupCommand":""}});
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let local = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Source","cli":"claude","model":"local","flags":[]}),
    );
    let remote = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Destination","cli":"claude","model":"remote","flags":[],"machineId":target}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Writers","roles":[{
            "roleId":"role:rd","count":1,"cliOrder":[local["id"],remote["id"]],"overrides":"","skills":[]
        }]}}),
    );
    start_session(&mut c, &primary, &manager, &team, "retry-snapshot")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    let id = &pane["id"];
    add_panes::wait_delivery(&db, "initial writer delivery", id);
    let source = running_checkout(&primary, &pane);
    fs::write(source.join("handoff-work"), "before restore")?;
    let failed = c.rpc("pane.move", json!({"id":id,"machineId":target}));
    assert!(failed["error"].is_object(), "{failed}");
    let destination =
        PathBuf::from(fs::read_to_string(worker.root().join("prepared-checkout"))?.trim());
    assert_eq!(
        fs::read_to_string(destination.join("handoff-work"))?,
        "before restore"
    );
    let paused = call(&mut c, "pane.get", json!({"id":id}));
    assert!(
        paused["transferProgress"]["pauseReason"].is_string(),
        "{paused}"
    );
    assert_eq!(paused["machineId"], pane["machineId"]);
    fs::write(source.join("handoff-work"), "edited after restore")?;
    fs::write(worker.root().join("allow-prepare"), "")?;
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":id},"profileId":remote["id"]}),
    );
    let moved = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| p["terminal"]["machineId"] == target && p["transferProgress"].is_null(),
    );
    assert_eq!(running_checkout(&primary, &moved), destination);
    assert_eq!(
        fs::read_to_string(destination.join("handoff-work"))?,
        "edited after restore"
    );
    assert!(!source.exists());
    Ok(())
}

#[test]
fn writer_moves_with_cli_and_returns_with_profile_after_guard_retry() -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    let target = core_id(&worker);
    let source_id = core_id(&primary);
    for core in [&primary, &worker] {
        install(core)?;
        fallback::script(
            core,
            "claude",
            json!([
                {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-command"},
                {"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}
            ]),
            0,
        )?;
    }
    fallback::script(
        &primary,
        "codex",
        json!([
            {"state":"idle"},
            {"run":["sh","-ec",format!("if mkdir \"$HOME/claim-move\" 2>/dev/null; then while test ! -e \"$HOME/move-now\"; do sleep 0.05; done; trp pane move rd --machine {target} > \"$HOME/move-result\" 2>&1; fi")]},
            {"wait_input":true}
        ]),
        0,
    )?;
    let repo = role_repo(
        &primary,
        &[(".gitignore", "ignored\n"), ("binary", "baseline")],
    )?;
    let (server, mut c) = control_with(&primary, SHORT_STARTUP_WATCH);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, &source_id, "primary")?;
    add_panes::insert_ssh_machine(&db, &target, "worker")?;
    add_panes::set_ssh_cli_health(
        &db,
        &target,
        json!([{"cli":"claude","versionStatus":"supported","version":"1","login":"loggedIn"}]),
    )?;
    let manager = setup(&mut c, &primary, "", json!([]));
    let local = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Primary writer","cli":"claude","model":"local","flags":[]}),
    );
    let remote = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Worker writer","cli":"claude","model":"remote","flags":[],"machineId":target}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Writers","roles":[
            {"roleId":"role:rd","count":1,"cliOrder":[local["id"],remote["id"]],"overrides":"","skills":[]}
        ]}}),
    );
    start_session(&mut c, &primary, &manager, &team, "roundtrip")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    let id = &pane["id"];
    add_panes::wait_delivery(&db, "initial writer delivery", id);
    let source = running_checkout(&primary, &pane);
    let branch = git(&source, &["branch", "--show-current"]);
    fs::write(source.join("committed"), "unpublished")?;
    git(&source, &["add", "committed"]);
    git(
        &source,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-m",
            "local delivery",
        ],
    );
    let head = git(&source, &["rev-parse", "HEAD"]);
    fs::write(source.join("binary"), [0, 251, 4])?;
    git(&source, &["add", "binary"]);
    let index = git(&source, &["ls-files", "--stage"]);
    fs::write(source.join("binary"), [0, 252, 5])?;
    fs::set_permissions(source.join("binary"), fs::Permissions::from_mode(0o755))?;
    fs::write(source.join("new file"), [1, 0, 255])?;
    fs::write(source.join("ignored"), "local cache")?;
    fallback::script(
        &worker,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"target-received"},
            {"await_file":"confirm-target"},{"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}
        ]),
        0,
    )?;
    add_panes::set_ssh_machine_connection(&db, &target, "online")?;
    fs::write(primary.root().join("move-now"), "")?;
    fallback::capture(&worker, "target-received");
    fs::write(source.join("after-snapshot"), "keep on source")?;
    fs::write(worker.root().join("confirm-target"), "")?;
    let cleanup = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| {
            p["transferProgress"]["stage"] == "cleanupSource"
                && p["transferProgress"]["pauseReason"].is_string()
        },
    );
    assert_eq!(cleanup["terminal"]["machineId"], target);
    let go_back = json!({"target":{"kind":"pane","paneId":id},"profileId":local["id"]});
    for (method, input) in [
        ("cliProfile.switch", go_back),
        ("pane.move", json!({"id":id,"machineId":source_id})),
    ] {
        let reply = c.rpc(method, input);
        assert!(
            reply["error"]["message"]
                .as_str()
                .is_some_and(|reason| reason.contains("source checkout")),
            "{reply}"
        );
        let still_running = call(&mut c, "pane.get", json!({"id":id}));
        assert_eq!(still_running["terminal"], cleanup["terminal"]);
        assert_eq!(
            still_running["transferProgress"],
            cleanup["transferProgress"]
        );
        let terminal = add_panes::hc_get(
            &primary,
            still_running["terminal"]["hcTerminalId"].as_str().unwrap(),
        );
        assert_ne!(terminal["state"], "finished");
        assert_eq!(
            fs::read_to_string(source.join("after-snapshot"))?,
            "keep on source"
        );
    }
    fs::remove_file(source.join("after-snapshot"))?;
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":id},"profileId":remote["id"]}),
    );
    let moved = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| p["terminal"]["machineId"] == target && p["transferProgress"].is_null(),
    );
    assert_eq!(moved["currentProfileId"], remote["id"]);
    assert_eq!(moved["automaticModel"], false);
    let dest = running_checkout(&primary, &moved);
    let target_repo = git(
        &dest,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    expect_checkout(&dest, &head, &index, &[0, 252, 5])?;
    assert!(!source.exists());
    assert_eq!(git(&repo, &["branch", "--list", branch.trim()]), "");
    fs::write(dest.join("binary"), [0, 253, 6])?;
    let too_large = dest.join("large");
    fs::File::create(&too_large)?.set_len(50 * 1024 * 1024 + 1)?;
    let temp_local = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Extra local","cli":"claude","model":"local-extra","flags":[],"machineId":source_id}),
    );
    let selection = json!({"target":{"kind":"pane","paneId":id},"profileId":temp_local["id"]});
    let _ = c.rpc("cliProfile.switch", selection.clone());
    let paused = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| p["transferProgress"]["pauseReason"].is_string(),
    );
    assert!(
        paused["transferProgress"]["pauseReason"]
            .as_str()
            .unwrap()
            .contains("50 MiB"),
        "{paused}"
    );
    assert_eq!(paused["machineId"], target);
    let shell_input = json!({"worktreeId":pane["worktreeId"],"role":null,"name":"",
        "machineId":target,"sourcePaneId":id});
    let mut wrong_machine = shell_input.clone();
    wrong_machine["machineId"] = json!(source_id);
    assert!(c.rpc("pane.create", wrong_machine)["error"].is_object());
    let shell = call(&mut c, "pane.create", shell_input.clone());
    assert_eq!(shell["machineId"], target);
    assert_eq!(running_checkout(&primary, &shell), dest);
    call(
        &mut c,
        "pane.close",
        json!({"id":shell["id"],"confirmWorking":true}),
    );
    assert_eq!(fs::read(dest.join("binary"))?, [0, 253, 6]);
    assert!(!source.exists());
    fs::remove_file(too_large)?;
    drop(c);
    drop(server);
    db.execute(
        "UPDATE runtime_entities SET value=json_remove(value,'$.transferProgress.pauseReason') WHERE id=?",
        [id.as_str().unwrap()],
    )?;
    let (_server, mut c) = control(&primary);
    let interrupted = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(
        interrupted["transferProgress"]["targetProfileId"], selection["profileId"],
        "{interrupted}"
    );
    assert!(
        interrupted["transferProgress"]["pauseReason"]
            .as_str()
            .is_some_and(|reason| reason.contains("control plane restarted")),
        "{interrupted}"
    );
    call(&mut c, "cliProfile.switch", selection);
    let returned = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| p["terminal"]["machineId"] == pane["machineId"] && p["transferProgress"].is_null(),
    );
    assert_eq!(returned["currentProfileId"], temp_local["id"], "{returned}");
    expect_checkout(&source, &head, &index, &[0, 253, 6])?;
    assert_eq!(running_checkout(&primary, &returned), source);
    assert!(c.rpc("pane.create", shell_input)["error"].is_object());
    assert!(!dest.exists());
    assert_eq!(
        git(
            Path::new(target_repo.trim()),
            &["branch", "--list", branch.trim()]
        ),
        ""
    );
    let temp_remote = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Extra worker","cli":"claude","model":"remote-extra","flags":[],"machineId":target}),
    );
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":id},"profileId":temp_remote["id"]}),
    );
    let extra = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| p["terminal"]["machineId"] == target && p["transferProgress"].is_null(),
    );
    assert_eq!(extra["currentProfileId"], temp_remote["id"]);
    git(
        &repo,
        &[
            "update-ref",
            "refs/remotes/origin/integration",
            "refs/heads/integration",
        ],
    );
    git(&repo, &["branch", "-m", "integration", "main"]);
    add_panes::move_pane_online(&mut c, &db, id, &source_id)?;
    let back_to_first = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |p| p["terminal"]["machineId"] == source_id && p["transferProgress"].is_null(),
    );
    assert_eq!(back_to_first["currentProfileId"], local["id"]);
    assert_eq!(back_to_first["automaticModel"], false);
    assert_eq!(git(&repo, &["branch", "--list", "integration"]), "");
    expect_checkout(&source, &head, &index, &[0, 253, 6])?;
    Ok(())
}
