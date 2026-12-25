use super::*;
use std::os::unix::fs::PermissionsExt;

fn fake_gh(core: &HcSession) -> Result<()> {
    let gh = core.root().join("bin/gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
case "$*" in
 "auth status --hostname github.com --active") exit 0;;
 "pr list -R github.com/team/project --state all --json number,url,state,headRefOid --limit 1") echo '[]';;
 "pr list -R github.com/team/project --state all --json number,url,state,headRefName,headRefOid,baseRefName,mergedAt,closedAt,mergeCommit,isCrossRepository --head "*" --limit 50")
  branch=$(echo "$*" | sed 's|.*--head \([^ ]*\) .*|\1|')
  python3.11 -c 'import json, os, sys
rows = json.loads(open(os.path.expanduser("~/prs.json")).read())
branch = sys.argv[1]
if isinstance(rows, dict):
    print(json.dumps(rows.get(branch, [])))
else:
    print(json.dumps(rows))' "$branch";;
 *) exit 4;;
esac
"#,
    )?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn wait_archive(c: &mut Client, wt: &Value) -> Value {
    wait_within(
        std::time::Duration::from_secs(60),
        || call(c, "worktree.get", json!({"id": wt["id"]}))["archiveProgress"].clone(),
        |progress| progress["status"] != "running",
    )
}

#[test]
fn non_primary_write_machine_dirty_unpushed_and_offline_block_archive() -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let route_worker = primary.add_remote("write-worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    fake_gh(&primary)?;
    fs::write(primary.root().join("prs.json"), "{}")?;

    let origin = primary.root().join("origin.git");
    git(
        primary.root(),
        &["init", "--bare", "-b", "integration", "origin.git"],
    );
    let primary_repo = role_repo(&primary, &[("base.txt", "base\n")])?;
    git(
        &primary_repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&primary_repo, &["push", "origin", "integration"]);

    let worker_repo = role_repo(&worker, &[("base.txt", "base\n")])?;
    git(
        &worker_repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&worker_repo, &["fetch", "origin"]);
    git(&worker_repo, &["reset", "--hard", "origin/integration"]);

    fs::write(
        primary.root().join("codex.json"),
        json!({"steps": [
            {"state": "idle"},
            {"hook": "SessionStart"},
            {"await_file": "deliver"},
            {"run": ["sh", "-ec", r#"printf 'done\n' > result.md
        trp deliver --file result.md > "$HOME/delivered" 2>&1"#]},
            {"state": "idle"},
            {"await_file": "never"}
        ]})
        .to_string(),
    )?;
    fs::write(
        primary.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"never"}]}"#,
    )?;

    let (_server, mut c) = control(&primary);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let primary_machine = core_id(&primary);
    let worker_machine = core_id(&worker);
    add_panes::insert_ssh_machine(&db, &worker_machine, "write-worker")?;

    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[]}),
    );
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"claude","cli":"claude","model":"fixture","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "sample",
            "primaryMachineId": primary_machine,
            "repositories": [
                {"machineId": primary_machine, "path": primary_repo},
                {"machineId": worker_machine, "path": worker_repo}
            ],
            "integrationBranch": "integration",
            "worktreeRoot": primary.root().join("worktrees"),
            "hostingUrl": "https://github.com/team/project.git"
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"multi","roles":[{"roleId":"role:rd","cliOrder":[claude["id"]],"count":2,"overrides":"","skills":[]}]}}),
    );
    assert_eq!(
        call(&mut c, "project.checkHosting", json!({"id": project["id"]}))["hostingAccess"],
        "ready"
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "mgr",
                "scope": "",
                "defaultTeamId": team["id"],
                "cliOrder": [cli["id"]],
                "handbook": ""
            }
        }),
    );
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "multi-write-archive"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let session_id = session["id"].as_str().unwrap();
    let number = session_id.strip_prefix("session:").unwrap();
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session_id, "name": "safe"}),
    );
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id": wt["id"]})),
        |row| row["activity"]["kind"] == "idle",
    );

    let panes = call(&mut c, "pane.list", json!({}));
    let rd2 = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "rd2")
        .unwrap();
    let branch1 = format!("troupe/rd/{number}-safe");
    let branch2 = format!("troupe/rd2/{number}-safe");
    let worker_root = worker.root().join("worktrees");
    fs::create_dir_all(&worker_root)?;
    let worker_dir = worker_root.join(format!("rd2-{number}-safe"));
    git(
        &worker_repo,
        &[
            "worktree",
            "add",
            "-b",
            &branch2,
            worker_dir.to_str().unwrap(),
            "HEAD",
        ],
    );
    git(&primary_repo, &["push", "origin", &branch1]);
    git(&worker_repo, &["push", "origin", &branch2]);
    let head1 = git(&primary_repo, &["rev-parse", &branch1])
        .trim()
        .to_owned();
    let head2 = git(&worker_repo, &["rev-parse", &branch2])
        .trim()
        .to_owned();
    fs::write(
        primary.root().join("prs.json"),
        json!({
            &branch1: [{"isCrossRepository":false,"number": 11, "url": "https://github.com/team/project/pull/11", "state": "MERGED", "headRefOid": head1}],
            &branch2: [{"isCrossRepository":false,"number": 12, "url": "https://github.com/team/project/pull/12", "state": "MERGED", "headRefOid": head2}]
        })
        .to_string(),
    )?;

    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.machineId',?) WHERE kind='pane' AND id=?",
        rusqlite::params![worker_machine, rd2["id"].as_str()],
    )?;
    db.execute(
        "DELETE FROM pane_machine_checkouts WHERE worktree=? AND pane=?",
        rusqlite::params![wt["id"].as_str(), rd2["id"].as_str()],
    )?;
    db.execute(
        "INSERT INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch) VALUES(?,?,?,?,?,?)",
        rusqlite::params![
            wt["id"].as_str(),
            rd2["id"].as_str(),
            worker_machine,
            worker_repo.to_str().unwrap(),
            worker_dir.to_str().unwrap(),
            branch2
        ],
    )?;

    fs::write(primary.root().join("deliver"), "")?;
    wait_until("delivered", || {
        fs::read_to_string(primary.root().join("delivered")).is_ok_and(|s| !s.is_empty())
    });
    wait_for(
        || call(&mut c, "session.get", json!({"id": session_id})),
        |row| row["phase"] == "delivered",
    );

    fs::write(worker_dir.join("dirty.txt"), "uncommitted\n")?;
    call(&mut c, "worktree.archive", json!({"id": wt["id"]}));
    let dirty_block = wait_archive(&mut c, &wt);
    assert_eq!(dirty_block["status"], "blocked", "{dirty_block}");
    assert_eq!(dirty_block["step"], "preflight", "{dirty_block}");
    assert!(
        dirty_block["reason"]
            .as_str()
            .unwrap()
            .contains("uncommitted changes"),
        "{dirty_block}"
    );
    assert!(worker_dir.join("dirty.txt").is_file());

    git(&worker_dir, &["add", "dirty.txt"]);
    git(
        &worker_dir,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-m",
            "extra unpushed commit",
        ],
    );
    call(&mut c, "worktree.archive", json!({"id": wt["id"]}));
    let unpushed_block = wait_archive(&mut c, &wt);
    assert_eq!(unpushed_block["status"], "blocked", "{unpushed_block}");
    assert_eq!(unpushed_block["step"], "preflight", "{unpushed_block}");
    assert!(
        unpushed_block["reason"]
            .as_str()
            .unwrap()
            .contains("unpushed commits"),
        "{unpushed_block}"
    );

    drop(route_worker);
    add_panes::set_ssh_machine_connection(&db, &worker_machine, "offline")?;
    call(&mut c, "worktree.archive", json!({"id": wt["id"]}));
    let offline_block = wait_archive(&mut c, &wt);
    assert_eq!(offline_block["status"], "blocked", "{offline_block}");
    assert_eq!(offline_block["step"], "preflight", "{offline_block}");
    assert_eq!(
        offline_block["waitingMachineId"], worker_machine,
        "{offline_block}"
    );
    assert!(
        offline_block["reason"]
            .as_str()
            .unwrap()
            .contains("write-worker"),
        "{offline_block}"
    );

    let _reconnected = primary.add_remote("write-worker", &worker)?;
    add_panes::set_ssh_machine_connection(&db, &worker_machine, "online")?;
    git(&worker_dir, &["reset", "--hard", &head2]);
    call(&mut c, "worktree.archive", json!({"id": wt["id"]}));
    let done = wait_archive(&mut c, &wt);
    assert_eq!(done, json!({"status": "completed", "pending": []}));
    assert!(!worker_dir.exists());
    assert!(git(&worker_repo, &["branch", "--list", &branch2]).is_empty());
    Ok(())
}

#[test]
fn offline_readonly_machine_records_debts_cleans_trust_and_runs_cleanup_only_where_prepared()
-> Result<()> {
    let primary = HcSession::start()?;
    let observer = HcSession::start()?;
    let builder = HcSession::start()?;
    let route_observer = primary.add_remote("observer-box", &observer)?;
    let _route_builder = primary.add_remote("builder-box", &builder)?;
    install(&primary)?;
    install(&observer)?;
    install(&builder)?;

    let primary_repo = role_repo(&primary, &[("a.txt", "a\n")])?;
    let observer_repo = role_repo(&observer, &[("a.txt", "a\n")])?;
    let builder_repo = role_repo(&builder, &[("a.txt", "a\n")])?;

    fs::write(
        primary.root().join("codex.json"),
        json!({"steps": [
            {"state": "idle"},
            {"hook": "SessionStart"},
            {"await_file": "deliver"},
            {"run": ["sh", "-ec", r#"printf 'done\n' > result.md
        trp deliver --file result.md > "$HOME/delivered" 2>&1"#]},
            {"state": "idle"},
            {"await_file": "archive"},
            {"run": ["trp", "archive"]},
            {"state": "idle"},
            {"await_file": "never"}
        ]})
        .to_string(),
    )?;
    fs::write(
        primary.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"never"}]}"#,
    )?;

    let (_server, mut c) = control(&primary);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let primary_machine = core_id(&primary);
    let observer_machine = core_id(&observer);
    let builder_machine = core_id(&builder);
    add_panes::insert_ssh_machine(&db, &observer_machine, "observer-box")?;
    add_panes::insert_ssh_machine(&db, &builder_machine, "builder-box")?;

    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[]}),
    );
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"claude","cli":"claude","model":"fixture","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "sample",
            "primaryMachineId": primary_machine,
            "repositories": [
                {"machineId": primary_machine, "path": primary_repo},
                {"machineId": observer_machine, "path": observer_repo},
                {"machineId": builder_machine, "path": builder_repo}
            ],
            "integrationBranch": "integration",
            "worktreeRoot": primary.root().join("worktrees"),
            "prepareCommand": r#"touch "$HOME/primary-prepared""#,
            "cleanupCommand": r#"touch "$HOME/primary-cleaned""#
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"t","roles":[{"roleId":"role:rd","cliOrder":[claude["id"]],"count":1,"overrides":"","skills":[]}]}}),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "mgr",
                "scope": "",
                "defaultTeamId": team["id"],
                "cliOrder": [cli["id"]],
                "handbook": ""
            }
        }),
    );
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "debt-and-trust"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let session_id = session["id"].as_str().unwrap();
    let number = session_id.strip_prefix("session:").unwrap();
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session_id, "name": "clean"}),
    );
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id": wt["id"]})),
        |row| row["activity"]["kind"] == "idle",
    );
    let wt_id = wt["id"].as_str().unwrap();
    assert!(primary.root().join("primary-prepared").is_file());

    let control_id = c.control_id();
    let observer_core = observer_machine.strip_prefix("machine:").unwrap();
    let builder_core = builder_machine.strip_prefix("machine:").unwrap();
    let observer_sha = git(&observer_repo, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    let observer_snapshot = observer.root().join("snapshots/review-snap");
    fs::create_dir_all(observer_snapshot.parent().unwrap())?;
    let out = observer
        .hc()
        .args([
            "run",
            "--",
            "trp",
            "repository-sync",
            "snapshot",
            "open",
            observer_repo.to_str().unwrap(),
            observer_snapshot.to_str().unwrap(),
            wt_id,
            &observer_sha,
        ])
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let observer_temp_dir = observer.root().join("temp-session-dir");
    fs::create_dir_all(&observer_temp_dir)?;
    fs::write(observer_temp_dir.join("note.txt"), "temp")?;

    let observer_claude_cfg = observer.root().join(".claude.json");
    let observer_trust_path = observer.root().join("deleted-review-dir");
    fs::write(
        &observer_claude_cfg,
        json!({"projects": {observer_trust_path.to_str().unwrap(): {"hasTrustDialogAccepted": true}}})
            .to_string(),
    )?;
    let observer_codex_cfg = observer.root().join(".codex/config.toml");
    fs::create_dir_all(observer_codex_cfg.parent().unwrap())?;
    fs::write(
        &observer_codex_cfg,
        format!(
            "[projects.\"{}\"]\ntrust_level = \"trusted\" # troupe\n",
            observer_trust_path.display()
        ),
    )?;
    db.execute(
        "INSERT INTO claude_trust(machine,path,owner) VALUES(?,?,?)",
        rusqlite::params![observer_core, observer_trust_path.to_str().unwrap(), wt_id],
    )?;
    db.execute(
        "INSERT INTO codex_trust(machine,config,path,owner) VALUES(?,?,?,?)",
        rusqlite::params![
            observer_core,
            observer_codex_cfg.to_str().unwrap(),
            observer_trust_path.to_str().unwrap(),
            wt_id
        ],
    )?;

    let builder_claude_cfg = builder.root().join(".claude.json");
    let builder_trust_path = builder.root().join("deleted-builder-dir");
    fs::write(
        &builder_claude_cfg,
        json!({"projects": {builder_trust_path.to_str().unwrap(): {"hasTrustDialogAccepted": true}}})
            .to_string(),
    )?;
    let builder_codex_cfg = builder.root().join(".codex/config.toml");
    fs::create_dir_all(builder_codex_cfg.parent().unwrap())?;
    fs::write(
        &builder_codex_cfg,
        format!(
            "[projects.\"{}\"]\ntrust_level = \"trusted\" # troupe\n",
            builder_trust_path.display()
        ),
    )?;
    db.execute(
        "INSERT INTO claude_trust(machine,path,owner) VALUES(?,?,?)",
        rusqlite::params![builder_core, builder_trust_path.to_str().unwrap(), wt_id],
    )?;
    db.execute(
        "INSERT INTO codex_trust(machine,config,path,owner) VALUES(?,?,?,?)",
        rusqlite::params![
            builder_core,
            builder_codex_cfg.to_str().unwrap(),
            builder_trust_path.to_str().unwrap(),
            wt_id
        ],
    )?;

    let builder_journal_dir = builder
        .root()
        .join(".local/share/troupe/runs")
        .join(&control_id)
        .join("sample")
        .join(number);
    fs::create_dir_all(&builder_journal_dir)?;
    fs::write(
        builder_journal_dir.join("prepare.jsonl"),
        format!("{{\"kind\":\"prepareExecuted\",\"value\":\"{builder_core}\"}}\n"),
    )?;
    let builder_plan = json!({
        "control_id": control_id,
        "number": number,
        "name": "clean",
        "project_dir": "sample",
        "core": builder_core,
        "repository": builder_repo,
        "root": builder.root().join("worktrees"),
        "integration": "integration",
        "agents": [],
        "command": "echo prepared",
        "cleanup": r#"touch "$HOME/builder-cleaned""#,
        "plain_directory": false,
        "command_directory": builder_repo
    });
    db.execute(
        "INSERT INTO worktree_machine_plans(worktree,machine,session,is_primary,repository_source,plan,status_ready,prepare_executed) VALUES(?,?,?,0,'registered',?,1,1)",
        rusqlite::params![wt_id, builder_machine, session_id, builder_plan.to_string()],
    )?;
    let observer_plan = json!({
        "control_id": control_id,
        "number": number,
        "name": "clean",
        "project_dir": "sample",
        "core": observer_core,
        "repository": observer_repo,
        "root": observer.root().join("worktrees"),
        "integration": "integration",
        "agents": [],
        "command": null,
        "cleanup": r#"touch "$HOME/observer-should-not-clean""#,
        "plain_directory": false,
        "command_directory": observer_repo
    });
    db.execute(
        "INSERT INTO worktree_machine_plans(worktree,machine,session,is_primary,repository_source,plan,status_ready,prepare_executed) VALUES(?,?,?,0,'registered',?,1,0)",
        rusqlite::params![wt_id, observer_machine, session_id, observer_plan.to_string()],
    )?;
    db.execute(
        "INSERT INTO worktree_resources(worktree,kind,value) VALUES(?,'remoteSessionDirectory',?)",
        rusqlite::params![
            wt_id,
            json!({"machine": observer_machine, "core": observer_core, "path": observer_temp_dir})
                .to_string()
        ],
    )?;
    db.execute(
        "INSERT INTO worktree_resources(worktree,kind,value) VALUES(?,'remoteGitWorktree',?)",
        rusqlite::params![
            wt_id,
            json!({"machine": observer_machine, "core": observer_core, "repository": observer_repo, "path": observer_snapshot, "snapshot": observer_sha})
                .to_string()
        ],
    )?;
    db.execute(
        "INSERT INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch) VALUES(?,'pane:readonly',?,?,?,NULL)",
        rusqlite::params![
            wt_id,
            observer_machine,
            observer_repo.to_str().unwrap(),
            observer_snapshot.to_str().unwrap()
        ],
    )?;

    fs::write(primary.root().join("deliver"), "")?;
    wait_until("delivered", || {
        fs::read_to_string(primary.root().join("delivered")).is_ok_and(|s| !s.is_empty())
    });
    wait_for(
        || call(&mut c, "session.get", json!({"id": session_id})),
        |row| row["phase"] == "delivered",
    );

    db.execute_batch(
        "CREATE TRIGGER hold_observer_offline BEFORE UPDATE ON ssh_machines
        WHEN json_extract(OLD.machine,'$.config.name')='observer-box'
        AND json_extract(NEW.machine,'$.connection')='online' BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    add_panes::set_ssh_machine_connection(&db, &observer_machine, "offline")?;
    fs::write(primary.root().join("archive"), "")?;
    let done = wait_within(
        std::time::Duration::from_secs(60),
        || call(&mut c, "worktree.get", json!({"id": wt["id"]}))["archiveProgress"].clone(),
        |progress| progress["status"] == "completed" || progress["status"] == "blocked",
    );
    assert_eq!(done["status"], "completed", "{done}");
    let pending = done["pending"].as_array().unwrap();
    assert!(!pending.is_empty(), "{done}");
    assert!(
        pending
            .iter()
            .all(|item| item["machineId"] == observer_machine),
        "{done}"
    );
    assert!(
        !pending.iter().any(|item| item["description"]
            .as_str()
            .unwrap_or("")
            .contains("cleanup command")),
        "{done}"
    );
    assert!(primary.root().join("primary-cleaned").is_file());
    assert!(builder.root().join("builder-cleaned").is_file());
    assert!(!observer.root().join("observer-should-not-clean").exists());
    let builder_trust_left: i64 = db.query_row(
        "SELECT (SELECT count(*) FROM claude_trust WHERE machine=?1 AND owner=?2) + (SELECT count(*) FROM codex_trust WHERE machine=?1 AND owner=?2)",
        rusqlite::params![builder_core, wt_id],
        |row| row.get(0),
    )?;
    assert_eq!(builder_trust_left, 0);
    assert!(
        !fs::read_to_string(&builder_codex_cfg)?
            .contains(&builder_trust_path.display().to_string())
    );

    drop(route_observer);
    db.execute_batch("DROP TRIGGER hold_observer_offline")?;
    let _returned = primary.add_remote("observer-box", &observer)?;
    add_panes::set_ssh_machine_connection(&db, &observer_machine, "online")?;
    let drained = wait_within(
        std::time::Duration::from_secs(60),
        || call(&mut c, "worktree.get", json!({"id": wt["id"]}))["archiveProgress"].clone(),
        |progress| progress["pending"] == json!([]),
    );
    assert_eq!(drained["status"], "completed", "{drained}");
    assert!(!observer_temp_dir.exists());
    assert!(!observer_snapshot.exists());
    assert!(!observer.root().join("observer-should-not-clean").exists());
    let observer_trust_left: i64 = db.query_row(
        "SELECT (SELECT count(*) FROM claude_trust WHERE machine=?1 AND owner=?2) + (SELECT count(*) FROM codex_trust WHERE machine=?1 AND owner=?2)",
        rusqlite::params![observer_core, wt_id],
        |row| row.get(0),
    )?;
    assert_eq!(observer_trust_left, 0);
    assert!(
        !fs::read_to_string(&observer_codex_cfg)?
            .contains(&observer_trust_path.display().to_string())
    );
    Ok(())
}

#[test]
fn abandon_preserves_dirty_leftover_on_non_primary_write_machine_and_delete_leftover_routes_there()
-> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route_worker = primary.add_remote("worker-leftover", &worker)?;
    install(&primary)?;
    install(&worker)?;

    let primary_repo = role_repo(&primary, &[("a.txt", "a\n")])?;
    let worker_repo = role_repo(&worker, &[("a.txt", "a\n")])?;

    fs::write(
        primary.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"hook":"SessionStart"},{"await_file":"confirm"},{"run":["trp","worktree","abandon","--prs-closed"]},{"state":"idle"},{"await_file":"never"}]}"#,
    )?;
    fs::write(
        primary.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"never"}]}"#,
    )?;

    let (_server, mut c) = control(&primary);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let primary_machine = core_id(&primary);
    let worker_machine = core_id(&worker);
    add_panes::insert_ssh_machine(&db, &worker_machine, "worker-leftover")?;

    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[]}),
    );
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"claude","cli":"claude","model":"fixture","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "sample",
            "primaryMachineId": primary_machine,
            "repositories": [
                {"machineId": primary_machine, "path": primary_repo},
                {"machineId": worker_machine, "path": worker_repo}
            ],
            "integrationBranch": "integration",
            "worktreeRoot": primary.root().join("worktrees")
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"t","roles":[{"roleId":"role:rd","cliOrder":[claude["id"]],"count":2,"overrides":"","skills":[]}]}}),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "mgr",
                "scope": "",
                "defaultTeamId": team["id"],
                "cliOrder": [cli["id"]],
                "handbook": ""
            }
        }),
    );
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "abandon-secondary"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let session_id = session["id"].as_str().unwrap();
    let number = session_id.strip_prefix("session:").unwrap();
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session_id, "name": "drop"}),
    );
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id": wt["id"]})),
        |row| row["activity"]["kind"] == "idle",
    );
    let panes = call(&mut c, "pane.list", json!({}));
    let rd2 = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "rd2")
        .unwrap();
    let branch2 = format!("troupe/rd2/{number}-drop");
    let worker_root = worker.root().join("worktrees");
    fs::create_dir_all(&worker_root)?;
    let worker_dir = worker_root.join(format!("rd2-{number}-drop"));
    git(
        &worker_repo,
        &[
            "worktree",
            "add",
            "-b",
            &branch2,
            worker_dir.to_str().unwrap(),
            "HEAD",
        ],
    );
    fs::write(worker_dir.join("keep.txt"), "precious dirty work\n")?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.machineId',?) WHERE kind='pane' AND id=?",
        rusqlite::params![worker_machine, rd2["id"].as_str()],
    )?;
    db.execute(
        "DELETE FROM pane_machine_checkouts WHERE worktree=? AND pane=?",
        rusqlite::params![wt["id"].as_str(), rd2["id"].as_str()],
    )?;
    db.execute(
        "INSERT INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch) VALUES(?,?,?,?,?,?)",
        rusqlite::params![
            wt["id"].as_str(),
            rd2["id"].as_str(),
            worker_machine,
            worker_repo.to_str().unwrap(),
            worker_dir.to_str().unwrap(),
            branch2
        ],
    )?;

    call(&mut c, "worktree.abandon", json!({"id": wt["id"]}));
    let blocked = wait_archive(&mut c, &wt);
    assert_eq!(blocked["status"], "blocked", "{blocked}");
    fs::write(primary.root().join("confirm"), "")?;
    let done = wait_within(
        std::time::Duration::from_secs(60),
        || call(&mut c, "worktree.get", json!({"id": wt["id"]}))["archiveProgress"].clone(),
        |progress| progress["status"] == "completed",
    );
    assert_eq!(done, json!({"status": "completed", "pending": []}));
    assert_eq!(
        fs::read_to_string(worker_dir.join("keep.txt"))?,
        "precious dirty work\n"
    );

    let record = call(&mut c, "archive.get", json!({"id": session_id}));
    let leftover = record["leftovers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["machineId"] == worker_machine)
        .unwrap_or_else(|| panic!("missing secondary leftover in {record}"))
        .clone();
    assert_eq!(leftover["path"], worker_dir.to_str().unwrap());
    assert_eq!(leftover["branch"], branch2);
    assert_eq!(leftover["canDelete"], true);

    call(
        &mut c,
        "archive.deleteLeftover",
        json!({"sessionId": session_id, "leftoverId": leftover["id"]}),
    );
    assert!(!worker_dir.exists());
    assert!(git(&worker_repo, &["branch", "--list", &branch2]).is_empty());
    assert_eq!(
        call(&mut c, "archive.get", json!({"id": session_id}))["leftovers"],
        json!([])
    );
    Ok(())
}

#[test]
fn local_only_repo_secondary_write_branch_recovery_archives_without_primary_block() -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("write-worker", &worker)?;
    install(&primary)?;
    install(&worker)?;

    let primary_repo = role_repo(&primary, &[("base.txt", "baseline\n")])?;
    let base_sha = git(&primary_repo, &["rev-parse", "HEAD"]).trim().to_owned();
    let worker_repo = worker.root().join("managed-cache");
    git(
        worker.root(),
        &[
            "clone",
            primary_repo.to_str().unwrap(),
            worker_repo.to_str().unwrap(),
        ],
    );
    git(&worker_repo, &["remote", "remove", "origin"]);

    fs::write(
        primary.root().join("codex.json"),
        json!({"steps": [
            {"state": "idle"},
            {"hook": "SessionStart"},
            {"await_file": "deliver"},
            {"run": ["sh", "-ec", r#"printf 'delivered\n' > result.md
        trp deliver --file result.md > "$HOME/delivered" 2>&1"#]},
            {"state": "idle"},
            {"await_file": "archive"},
            {"run": ["sh", "-ec", r#"trp archive > "$HOME/archived" 2>&1"#]},
            {"state": "idle"},
            {"await_file": "never"}
        ]})
        .to_string(),
    )?;
    fs::write(
        primary.root().join("claude.json"),
        json!({"steps": [{"state": "idle"}, {"capture_input": "task"}, {"await_file": "never"}]})
            .to_string(),
    )?;

    let (_server, mut c) = control(&primary);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let primary_machine = core_id(&primary);
    let worker_machine = core_id(&worker);
    add_panes::insert_ssh_machine(&db, &worker_machine, "write-worker")?;

    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[]}),
    );
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"claude","cli":"claude","model":"fixture","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "sample",
            "primaryMachineId": primary_machine,
            "repositories": [{"machineId": primary_machine, "path": primary_repo}],
            "integrationBranch": "integration",
            "worktreeRoot": primary.root().join("worktrees")
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"local-multi","roles":[{"roleId":"role:rd","cliOrder":[claude["id"]],"count":2,"overrides":"","skills":[]}]}}),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "mgr",
                "scope": "",
                "defaultTeamId": team["id"],
                "cliOrder": [cli["id"]],
                "handbook": "guide"
            }
        }),
    );
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "local-recover"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let session_id = session["id"].as_str().unwrap();
    let number = session_id.strip_prefix("session:").unwrap();
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session_id, "name": "local", "primaryMachineId": primary_machine}),
    );
    let ready = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id": wt["id"]})),
        |row| row["activity"]["kind"] == "idle" || row["activity"]["kind"] == "blocked",
    );
    assert_eq!(ready["activity"]["kind"], "idle", "{ready}");

    let panes = call(&mut c, "pane.list", json!({}));
    let rd2 = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "rd2")
        .unwrap();
    let branch2 = format!("troupe/rd2/{number}-worker");
    let worker_root = worker.root().join("worktrees");
    fs::create_dir_all(&worker_root)?;
    let worker_dir = worker_root.join(format!("rd2-{number}-worker"));
    git(
        &worker_repo,
        &[
            "worktree",
            "add",
            "-b",
            &branch2,
            worker_dir.to_str().unwrap(),
            "HEAD",
        ],
    );
    fs::write(worker_dir.join("worker-feature.txt"), "from secondary\n")?;
    git(&worker_dir, &["add", "worker-feature.txt"]);
    git(
        &worker_dir,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-m",
            "secondary local delivery",
        ],
    );
    let delivered_head = git(&worker_dir, &["rev-parse", "HEAD"]).trim().to_owned();

    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.machineId',?) WHERE kind='pane' AND id=?",
        rusqlite::params![worker_machine, rd2["id"].as_str()],
    )?;
    db.execute(
        "DELETE FROM pane_machine_checkouts WHERE worktree=? AND pane=?",
        rusqlite::params![wt["id"].as_str(), rd2["id"].as_str()],
    )?;
    db.execute(
        "INSERT INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch) VALUES(?,?,?,?,?,?)",
        rusqlite::params![
            wt["id"].as_str(),
            rd2["id"].as_str(),
            worker_machine,
            worker_repo.to_str().unwrap(),
            worker_dir.to_str().unwrap(),
            branch2
        ],
    )?;
    db.execute(
        "INSERT OR IGNORE INTO worktree_resources(worktree,kind,value) VALUES(?,'branch',?)",
        rusqlite::params![wt["id"].as_str(), branch2],
    )?;

    fs::write(primary.root().join("deliver"), "")?;
    wait_until("delivered", || {
        fs::read_to_string(primary.root().join("delivered")).is_ok_and(|s| !s.is_empty())
    });
    wait_for(
        || call(&mut c, "session.get", json!({"id": session_id})),
        |row| row["phase"] == "delivered",
    );
    assert_eq!(
        git(&primary_repo, &["rev-parse", &branch2]).trim(),
        delivered_head
    );
    assert_eq!(git(&primary_repo, &["rev-parse", "HEAD"]).trim(), base_sha);

    let mut holder = Command::new("sleep")
        .arg("60")
        .current_dir(&worker_dir)
        .spawn()?;
    let holder_pid = holder.id();
    fs::write(primary.root().join("archive"), "")?;
    let busy_block = wait_within(
        std::time::Duration::from_secs(60),
        || call(&mut c, "worktree.get", json!({"id": wt["id"]}))["archiveProgress"].clone(),
        |progress| progress["status"] == "blocked" || progress["status"] == "completed",
    );
    assert_eq!(busy_block["status"], "blocked", "{busy_block}");
    assert_eq!(busy_block["step"], "checkDirectories", "{busy_block}");
    assert!(
        busy_block["holders"]
            .as_array()
            .is_some_and(|list| list.iter().any(|h| h["pid"] == holder_pid)),
        "expected non-primary holder pid {holder_pid} in {busy_block}"
    );
    let _ = holder.kill();
    let _ = holder.wait();

    call(&mut c, "worktree.archive", json!({"id": wt["id"]}));
    let done = wait_within(
        std::time::Duration::from_secs(60),
        || call(&mut c, "worktree.get", json!({"id": wt["id"]}))["archiveProgress"].clone(),
        |progress| progress["status"] == "completed" || progress["status"] == "blocked",
    );
    assert_eq!(done["status"], "completed", "{done}");
    assert!(!worker_dir.exists());
    assert!(git(&worker_repo, &["branch", "--list", &branch2]).is_empty());
    assert_eq!(
        git(&primary_repo, &["rev-parse", &branch2]).trim(),
        delivered_head
    );
    Ok(())
}
