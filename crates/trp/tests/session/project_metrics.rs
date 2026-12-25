use super::*;
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

const HEATMAP: &str = "builtin:module-heatmap";
const LOCALITY: &str = "builtin:change-locality";
const CHURN: &str = "builtin:churn-files";
const DEBT_OVERVIEW: &str = "builtin:troupe-debt-overview";
const DEBT_TREND: &str = "builtin:troupe-debt-trend";
const PROTOCOL_TRACE: &str = "builtin:troupe-protocol-trace";

fn watch(data: &Path, id: &str) -> Client {
    let mut client = Client::connect(data);
    client.handshake(id, None);
    call(&mut client, "events.resume", json!({}));
    client
}

fn expect_widget_snapshots(client: &Client, project: &str, expected: &[&str], timeout: Duration) {
    let end = Instant::now() + timeout;
    let mut missing: BTreeSet<&str> = expected.iter().copied().collect();
    while !missing.is_empty() {
        let message = client.receive_with_timeout(end.saturating_duration_since(Instant::now()));
        let event = &message["params"]["record"]["event"];
        if event["kind"] == "projectWidgetSnapshotChanged" && event["projectId"] == project {
            assert_eq!(message["method"], "events.push");
            assert!(
                missing.remove(event["widgetId"].as_str().unwrap()),
                "Unexpected duplicate event: {message}"
            );
        }
    }
}

fn expect_snapshots(client: &Client, project: &str, timeout: Duration) {
    expect_widget_snapshots(client, project, &[HEATMAP, LOCALITY, CHURN], timeout);
}

#[test]
fn repairing_the_missing_integration_branch_refreshes_an_open_board() -> Result<()> {
    for fetch in [false, true] {
        let core = HcSession::start()?;
        install(&core)?;
        let repo = role_repo(&core, &[("app/main.rs", "fn main() {}")])?;
        git(&repo, &["branch", "-m", "integration", "main"]);
        if fetch {
            git(&repo, &["init", "--bare", "../origin.git"]);
            git(&repo, &["remote", "add", "origin", "../origin.git"]);
            git(&repo, &["push", "origin", "HEAD:refs/heads/integration"]);
            git(
                &repo,
                &["update-ref", "-d", "refs/remotes/origin/integration"],
            );
        }
        let (_server, mut client) = control(&core);
        let manager = setup(&mut client, &core, "", json!([]));
        let project = manager["projectId"].as_str().unwrap();
        let events = watch(&core.root().join("data"), "branch-repair");
        let read = json!({"projectId": project});
        call(&mut client, "projectBoard.get", read.clone());
        expect_snapshots(&events, project, Duration::from_secs(10));
        let missing = call(&mut client, "projectBoard.get", read.clone());
        assert_eq!(missing["snapshots"][CHURN]["status"], "neutral");
        if fetch {
            call(
                &mut client,
                "project.listBranches",
                json!({"projectId": project, "fetch":true}),
            );
        } else {
            call(
                &mut client,
                "project.createBranch",
                json!({
                    "projectId": project, "name":"integration", "baseRef":"main", "push":false
                }),
            );
        }
        expect_snapshots(&events, project, Duration::from_secs(10));
        let repaired = call(&mut client, "projectBoard.get", read);
        assert_eq!(
            repaired["snapshots"][CHURN]["table"]["rows"],
            json!([["app/main.rs", "1"]])
        );
    }
    Ok(())
}

#[test]
fn project_board_returns_stale_cache_then_pushes_git_snapshots_to_both_clients_on_head_change()
-> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let _route = local.add_remote("metrics", &primary)?;
    install(&primary)?;
    let repo = role_repo(&primary, &[("app/main.rs", "fn main() {}")])?;
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/integration", "HEAD"],
    );
    let (_server, mut client) = control_with(&local, &[("TROUPE_TEST_FAST_PROJECT_METRICS", "1")]);
    let manager = setup(&mut client, &primary, "", json!([]));
    let project = manager["projectId"].as_str().unwrap();
    let read = json!({"projectId":project});
    let data = local.root().join("data");
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    let first = watch(&data, "metrics-first");
    let second = watch(&data, "metrics-second");
    let uncached = call(&mut client, "projectBoard.get", read.clone());
    assert!(uncached["snapshots"].as_object().unwrap().is_empty());
    expect_snapshots(&first, project, Duration::from_secs(20));
    expect_snapshots(&second, project, Duration::from_secs(20));
    let stale = json!({"status":"neutral","badge":"Previous collection"});
    assert_eq!(
        db.execute(
            "UPDATE project_widget_snapshots SET collected_at=unixepoch()-301,payload=?1 WHERE project_id=?2",
            rusqlite::params![stale.to_string(),project],
        )?,
        3
    );
    let old = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(old["snapshots"][CHURN], stale);
    expect_snapshots(&first, project, Duration::from_secs(20));
    expect_snapshots(&second, project, Duration::from_secs(20));
    let fresh = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(
        fresh["snapshots"][CHURN]["table"]["rows"],
        json!([["app/main.rs", "1"]])
    );
    assert!(fresh["snapshots"][HEATMAP]["heatmap"].is_object());
    assert!(fresh["snapshots"][LOCALITY]["series"].is_object());
    assert!(
        call(
            &mut client,
            "projectBoard.close",
            json!({"projectId":"project:previous"}),
        )
        .is_null()
    );
    fs::write(repo.join("app/main.rs"), "fn main() { println!(\"new\"); }")?;
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-am",
            "new integration",
        ],
    );
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/integration", "HEAD"],
    );
    expect_snapshots(&first, project, Duration::from_secs(85));
    expect_snapshots(&second, project, Duration::from_secs(20));
    let latest = call(&mut client, "projectBoard.get", read);
    assert_eq!(
        latest["snapshots"][CHURN]["table"]["rows"],
        json!([["app/main.rs", "2"]])
    );
    let points: i64 = db.query_row(
        "SELECT count(*) FROM project_widget_snapshots WHERE project_id=?1",
        [project],
        |row| row.get(0),
    )?;
    assert_eq!(points, 9);
    Ok(())
}

#[test]
fn first_board_open_detects_a_git_directory_registered_while_its_machine_was_offline() -> Result<()>
{
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    install(&primary)?;
    let repo = role_repo(&primary, &[("app/main.rs", "fn main() {}")])?;
    let machine = core_id(&primary);
    let (_server, mut client) = control(&local);
    let project = call(
        &mut client,
        "project.create",
        json!({
            "name": "Offline import", "repositories": [{"machineId": machine, "path": repo}],
            "primaryMachineId": machine
        }),
    );
    assert!(project["directoryKind"].is_null());
    let id = project["id"].as_str().unwrap();
    let read = json!({"projectId": id});
    let profile = call(
        &mut client,
        "cliProfile.create",
        json!({"name":"Offline editor","cli":"codex","model":"fixture","flags":[]}),
    );
    let team = call(
        &mut client,
        "team.create",
        json!({"projectId":id,"config":{"name":"Offline team","roles":[]}}),
    );
    let manager = call(
        &mut client,
        "manager.create",
        json!({"projectId":id,"config":{"name":"Offline manager","scope":"","defaultTeamId":team["id"],"cliOrder":[profile["id"]],"handbook":""}}),
    );
    let edited = call(
        &mut client,
        "project.updateTeam",
        json!({"projectId":id,"managerId":manager["id"],"expectedRevision":0,"roles":[{"roleId":"role:rd","count":1,"cliOrder":[profile["id"]],"overrides":"","skills":[]}]}),
    );
    assert_eq!(edited["layout"], json!([]));
    assert_eq!(edited["undoDepth"], 1);
    let linked = local.add_remote("board-source", &primary)?;
    let observer = watch(&local.root().join("data"), "directory-observer");
    let first = call(&mut client, "projectBoard.get", read.clone());
    assert!(first["snapshots"].as_object().unwrap().is_empty());
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let message =
            observer.receive_with_timeout(until.saturating_duration_since(Instant::now()));
        let entity = &message["params"]["record"]["event"]["change"]["entity"];
        if entity["resource"] == "project"
            && entity["value"]["id"] == id
            && entity["value"]["directoryKind"] == "git"
        {
            break;
        }
    }
    expect_snapshots(&observer, id, Duration::from_secs(15));
    let board = call(&mut client, "projectBoard.get", read);
    assert_eq!(board["revision"], edited["revision"]);
    assert_eq!(board["undoDepth"], edited["undoDepth"]);
    assert_eq!(board["layout"].as_array().unwrap().len(), 2);
    assert_eq!(
        board["snapshots"][CHURN]["table"]["rows"],
        json!([["app/main.rs", "1"]])
    );
    let undone = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId":id,"expectedRevision":board["revision"]}),
    );
    assert_eq!(undone["managers"][0]["config"]["defaultTeamId"], team["id"]);
    assert_eq!(undone["layout"], board["layout"]);
    drop(linked);
    Ok(())
}

fn record_collection_calls(core: &HcSession) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let trp = core.root().join("bin/trp");
    fs::rename(&trp, core.root().join("bin/real-trp"))?;
    fs::write(
        &trp,
        r#"#!/bin/sh
if [ "$1" = project-collect ]; then
    printf '%s %s\n' "$3" "${4:-full}" >> "$HOME/metric-calls"
    if [ "$3" = release ] && [ -e "$HOME/hold-release" ]; then
        while [ -e "$HOME/hold-release" ]; do sleep 0.05; done
    fi
fi
exec "$HOME/bin/real-trp" "$@"
"#,
    )?;
    fs::set_permissions(trp, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn count_calls(core: &HcSession, command: &str) -> usize {
    fs::read_to_string(core.root().join("metric-calls"))
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == command)
        .count()
}

#[cfg(feature = "test-support")]
#[test]
fn active_maintenance_probes_unchanged_history_until_the_thirty_minute_inspection() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    record_collection_calls(&core)?;
    role_repo(&core, &[("app/main.rs", "fn main() {}")])?;
    let (_server, mut client) = control_with(&core, &[("TROUPE_TEST_FAST_PROJECT_METRICS", "1")]);
    let manager = setup(&mut client, &core, "", json!([]));
    let project = manager["projectId"].as_str().unwrap();
    let data = core.root().join("data");
    let observer = watch(&data, "metrics-inspections");
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    call(
        &mut client,
        "projectBoard.get",
        json!({"projectId": project}),
    );
    expect_snapshots(&observer, project, Duration::from_secs(10));
    let age = |seconds: i64| {
        db.execute(
            "UPDATE project_widget_snapshots SET collected_at=unixepoch()-?2 WHERE project_id=?1",
            rusqlite::params![project, seconds],
        )
    };
    assert_eq!(age(301)?, 3);
    let probes = count_calls(&core, "integration --head-only");
    wait_within(
        Duration::from_secs(8),
        || json!(count_calls(&core, "integration --head-only")),
        |n| n.as_u64().unwrap() >= probes as u64 + 2,
    );
    assert_eq!(
        count_calls(&core, "integration full"),
        1,
        "An unchanged SHA should only be probed before the 30-minute inspection"
    );
    assert_eq!(age(1801)?, 3);
    expect_snapshots(&observer, project, Duration::from_secs(8));
    assert_eq!(count_calls(&core, "integration full"), 2);
    assert_eq!(age(0)?, 6);
    Ok(())
}

fn commit_on_branch(repo: &Path, branch: &str) {
    git(repo, &["switch", "-c", branch, "integration"]);
    let file = format!("{branch}.rs");
    fs::write(repo.join(&file), "fn main() {}").unwrap();
    git(repo, &["add", &file]);
    git(
        repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-m",
            branch,
        ],
    );
}

fn change_branch(client: &mut Client, project: &str, revision: &Value, branch: &str) -> Value {
    call(
        client,
        "project.updateIntegrationBranch",
        json!({
            "projectId": project, "expectedRevision": revision, "integrationBranch": branch
        }),
    )
}

#[test]
fn switching_branches_during_collection_discards_the_old_run_and_collects_the_latest_target()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    record_collection_calls(&core)?;
    let repo = role_repo(&core, &[("app/main.rs", "fn main() {}")])?;
    commit_on_branch(&repo, "release");
    commit_on_branch(&repo, "next");
    let (server, mut client) = control(&core);
    let manager = setup(&mut client, &core, "", json!([]));
    let project = manager["projectId"].as_str().unwrap();
    let data = core.root().join("data");
    let observer = watch(&data, "metrics-branches");
    let read = json!({"projectId":project});
    let first = call(&mut client, "projectBoard.get", read.clone());
    expect_snapshots(&observer, project, Duration::from_secs(10));
    fs::write(core.root().join("hold-release"), "")?;
    let release = change_branch(&mut client, project, &first["revision"], "release");
    assert!(
        release["snapshots"].as_object().unwrap().is_empty(),
        "Changing branch exposed another branch's cache: {release}"
    );
    wait_within(
        Duration::from_secs(5),
        || json!(count_calls(&core, "release full")),
        |n| n == 1,
    );
    let next = change_branch(&mut client, project, &release["revision"], "next");
    assert!(next["snapshots"].as_object().unwrap().is_empty());
    fs::remove_file(core.root().join("hold-release"))?;
    expect_snapshots(&observer, project, Duration::from_secs(10));
    let latest = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(
        latest["snapshots"][CHURN]["table"]["rows"],
        json!([["app/main.rs", "1"], ["next.rs", "1"]])
    );
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    let discarded: u32 = db.query_row(
        "SELECT count(*) FROM project_widget_snapshots WHERE project_id=?1 AND commit_sha=?2",
        rusqlite::params![project, git(&repo, &["rev-parse", "release"]).trim()],
        |r| r.get(0),
    )?;
    assert_eq!(discarded, 0);
    let undone = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId":project, "expectedRevision":next["revision"]}),
    );
    assert_eq!(undone["integrationBranch"], "release");
    assert!(undone["snapshots"].as_object().unwrap().is_empty());
    expect_snapshots(&observer, project, Duration::from_secs(10));
    drop((client, observer, server));
    let (_reopened, mut client) = control(&core);
    let persisted = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(
        persisted["snapshots"][CHURN]["table"]["rows"],
        json!([["app/main.rs", "1"], ["release.rs", "1"]])
    );
    let other = core.root().join("other-repository");
    fs::create_dir(&other)?;
    git(&other, &["init", "-b", "release"]);
    fs::write(other.join("other.rs"), "fn main() {}")?;
    git(&other, &["add", "other.rs"]);
    git(
        &other,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-m",
            "other",
        ],
    );
    let events = watch(&data, "metrics-after-restart");
    let calls = count_calls(&core, "release full");
    let mut config = call(&mut client, "project.get", json!({"id":project}))["config"].clone();
    config["repositories"][0]["path"] = json!(other);
    fs::write(core.root().join("hold-release"), "")?;
    call(
        &mut client,
        "project.update",
        json!({"id":project,"config":config}),
    );
    wait_within(
        Duration::from_secs(5),
        || json!(count_calls(&core, "release full")),
        |n| n.as_u64().unwrap() > calls as u64,
    );
    let moved = call(&mut client, "projectBoard.get", read.clone());
    assert!(moved["snapshots"].as_object().unwrap().is_empty());
    fs::remove_file(core.root().join("hold-release"))?;
    expect_snapshots(&events, project, Duration::from_secs(10));
    let collected = call(&mut client, "projectBoard.get", read);
    assert_eq!(
        collected["snapshots"][CHURN]["table"]["rows"],
        json!([["other.rs", "1"]])
    );
    Ok(())
}

#[cfg(feature = "test-support")]
#[test]
fn troupe_repo_auto_mounts_debt_widgets_appends_sqlite_trend_and_unmounts_on_plain_branch()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[
            ("scripts/use-effect-debt.json", r#"{"a.tsx":4}"#),
            ("scripts/comment-debt.json", r#"{"x.rs":8}"#),
            (
                "scripts/renderer-boundary-debt.json",
                r#"{"p.ts":["q.ts","r.ts"]}"#,
            ),
            ("scripts/cli-order-debt.json", r#"{"m.tsx":1}"#),
            ("scripts/boundary-debt.json", r#"{}"#),
            (
                "protocol/openrpc.json",
                r#"{"methods":[{"name":"project.get"},{"name":"widget.gap"}],"components":{"schemas":{"Event":{"oneOf":[{"properties":{"kind":{"enum":["projectBoardChanged"]}}}]}}}}"#,
            ),
            (
                "protocol/client.md",
                "# Client\n\nUses project.get.\n\n| kind | desc |\n|---|---|\n| projectBoardChanged | rev |\n",
            ),
            ("app/main.rs", "fn main() {}"),
        ],
    )?;
    git(&repo, &["checkout", "-b", "plain"]);
    git(&repo, &["rm", "-rf", "scripts", "protocol"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-m",
            "plain branch",
        ],
    );
    git(&repo, &["checkout", "integration"]);
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/integration", "HEAD"],
    );

    let (_server, mut client) = control_with(&core, &[("TROUPE_TEST_FAST_PROJECT_METRICS", "1")]);
    let manager = setup(&mut client, &core, "", json!([]));
    let project = manager["projectId"].as_str().unwrap();
    let data = core.root().join("data");
    let observer = watch(&data, "troupe-metrics");
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    let read = json!({"projectId": project});
    let all_six = [
        HEATMAP,
        LOCALITY,
        CHURN,
        DEBT_OVERVIEW,
        DEBT_TREND,
        PROTOCOL_TRACE,
    ];

    let initial = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(initial["revision"], 0);
    expect_widget_snapshots(&observer, project, &all_six, Duration::from_secs(15));

    let board = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(board["revision"], 1);
    let stale_save = client.rpc(
        "projectBoard.setLayout",
        json!({"projectId": project, "expectedRevision": 0, "layout": initial["layout"]}),
    );
    assert_eq!(stale_save["error"]["code"], 1008);
    assert_eq!(stale_save["error"]["data"]["currentRevision"], 1);
    let widget_ids: BTreeSet<&str> = board["widgets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["id"].as_str().unwrap())
        .collect();
    assert_eq!(widget_ids, all_six.into_iter().collect());
    let layout_ids: BTreeSet<&str> = board["layout"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tile| tile["widgetId"].as_str().unwrap())
        .collect();
    assert_eq!(
        layout_ids,
        BTreeSet::from([HEATMAP, LOCALITY, DEBT_OVERVIEW, DEBT_TREND])
    );
    assert!(!layout_ids.contains(PROTOCOL_TRACE));
    assert_eq!(board["snapshots"][DEBT_OVERVIEW]["status"], "warn");
    assert_eq!(board["snapshots"][DEBT_OVERVIEW]["kpi"]["headline"], "15");
    let stored_status: String = db.query_row(
        "SELECT health_status FROM project_widget_snapshots WHERE project_id=?1 AND widget_id=?2 ORDER BY id DESC LIMIT 1",
        rusqlite::params![project, DEBT_OVERVIEW],
        |r| r.get(0),
    )?;
    assert_eq!(stored_status, "warn");

    let unpinned = call(
        &mut client,
        "projectBoard.setPinned",
        json!({"projectId": project, "expectedRevision": board["revision"], "widgetId": DEBT_OVERVIEW, "pinned": false}),
    );
    assert!(
        !unpinned["layout"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tile| tile["widgetId"] == DEBT_OVERVIEW)
    );

    fs::write(repo.join("scripts/comment-debt.json"), r#"{"x.rs":3}"#)?;
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-am",
            "reduce debt\n\nRefs ENG-110",
        ],
    );
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/integration", "HEAD"],
    );
    expect_widget_snapshots(&observer, project, &all_six, Duration::from_secs(15));
    let reduced = call(&mut client, "projectBoard.get", read.clone());
    assert!(
        !reduced["layout"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tile| tile["widgetId"] == DEBT_OVERVIEW)
    );
    assert_eq!(reduced["snapshots"][DEBT_OVERVIEW]["status"], "ok");
    assert_eq!(reduced["snapshots"][DEBT_TREND]["status"], "ok");
    assert_eq!(
        reduced["snapshots"][PROTOCOL_TRACE]["progress"]["items"][2]["cur"],
        1.0
    );
    let pts2: Vec<f64> = reduced["snapshots"][DEBT_TREND]["series"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["y"].as_f64().unwrap())
        .collect();
    assert_eq!(pts2, vec![15.0, 10.0]);

    fs::write(repo.join("app/main.rs"), "fn main() { let _ = 1; }")?;
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-am",
            "flat commit\n\nRefs #110",
        ],
    );
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/integration", "HEAD"],
    );
    expect_widget_snapshots(&observer, project, &all_six, Duration::from_secs(15));
    let flat = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(flat["snapshots"][DEBT_OVERVIEW]["status"], "warn");
    assert_eq!(flat["snapshots"][DEBT_TREND]["status"], "warn");
    assert_eq!(
        flat["snapshots"][PROTOCOL_TRACE]["progress"]["items"][2]["cur"],
        2.0
    );
    let pts3: Vec<f64> = flat["snapshots"][DEBT_TREND]["series"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["y"].as_f64().unwrap())
        .collect();
    assert_eq!(pts3, vec![15.0, 10.0, 10.0]);

    fs::write(repo.join("scripts/comment-debt.json"), r#"{"x.rs":6}"#)?;
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-am",
            "regressed debt\n\nRefs ENG-110",
        ],
    );
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/integration", "HEAD"],
    );
    expect_widget_snapshots(&observer, project, &all_six, Duration::from_secs(15));
    let regressed = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(regressed["snapshots"][DEBT_OVERVIEW]["status"], "error");
    assert_eq!(regressed["snapshots"][DEBT_TREND]["status"], "error");
    let pts4: Vec<f64> = regressed["snapshots"][DEBT_TREND]["series"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["y"].as_f64().unwrap())
        .collect();
    assert_eq!(pts4, vec![15.0, 10.0, 10.0, 13.0]);
    let trend_rows: i64 = db.query_row(
        "SELECT count(*) FROM project_widget_snapshots WHERE project_id=?1 AND widget_id=?2",
        rusqlite::params![project, DEBT_TREND],
        |r| r.get(0),
    )?;
    assert_eq!(trend_rows, 4);

    let restored = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId": project, "expectedRevision": regressed["revision"]}),
    );
    assert!(
        restored["layout"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tile| tile["widgetId"] == DEBT_OVERVIEW)
    );

    let _ = change_branch(&mut client, project, &restored["revision"], "plain");
    expect_snapshots(&observer, project, Duration::from_secs(15));
    let plain_board = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(plain_board["widgets"].as_array().unwrap().len(), 3);
    assert_eq!(plain_board["layout"].as_array().unwrap().len(), 2);
    assert!(
        plain_board["snapshots"]
            .as_object()
            .unwrap()
            .values()
            .all(|snapshot| snapshot["status"] == "neutral")
    );

    let _ = change_branch(
        &mut client,
        project,
        &plain_board["revision"],
        "integration",
    );
    wait_within(
        Duration::from_secs(10),
        || call(&mut client, "projectBoard.get", read.clone())["widgets"].clone(),
        |widgets| widgets.as_array().is_some_and(|items| items.len() == 6),
    );
    let back = call(&mut client, "projectBoard.get", read);
    assert_eq!(back["layout"].as_array().unwrap().len(), 4);
    Ok(())
}

#[cfg(feature = "test-support")]
#[test]
fn non_branch_undo_preserves_detected_troupe_widgets_and_does_not_resurrect_deleted_ones()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[
            ("scripts/use-effect-debt.json", r#"{"a.tsx":2}"#),
            ("scripts/comment-debt.json", r#"{"x.rs":5}"#),
            ("scripts/renderer-boundary-debt.json", r#"{}"#),
            ("scripts/cli-order-debt.json", r#"{}"#),
            ("scripts/boundary-debt.json", r#"{}"#),
            (
                "protocol/openrpc.json",
                r#"{"methods":[{"name":"project.get"}]}"#,
            ),
            ("protocol/client.md", "# Client\n\nUses project.get.\n"),
            ("app/main.rs", "fn main() {}"),
        ],
    )?;
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/integration", "HEAD"],
    );

    let (_server, mut client) = control_with(&core, &[("TROUPE_TEST_FAST_PROJECT_METRICS", "1")]);
    let manager = setup(&mut client, &core, "", json!([]));
    let project = manager["projectId"].as_str().unwrap();
    let manager_id = manager["id"].as_str().unwrap();
    let profile = call(
        &mut client,
        "cliProfile.create",
        json!({"name": "Undo check", "cli": "codex", "model": "fixture", "flags": []}),
    );
    let data = core.root().join("data");
    let observer = watch(&data, "undo-detected");
    let read = json!({"projectId": project});
    let all_six = [
        HEATMAP,
        LOCALITY,
        CHURN,
        DEBT_OVERVIEW,
        DEBT_TREND,
        PROTOCOL_TRACE,
    ];

    let initial_team_id = manager["config"]["defaultTeamId"].as_str().unwrap();
    let initial_roles =
        call(&mut client, "team.get", json!({"id": initial_team_id}))["config"]["roles"].clone();

    let before_open = call(
        &mut client,
        "project.updateTeam",
        json!({
            "projectId": project,
            "managerId": manager_id,
            "expectedRevision": 0,
            "roles": [{"roleId": "role:rd", "count": 1, "cliOrder": [profile["id"]], "overrides": "", "skills": []}]
        }),
    );
    assert_eq!(before_open["widgets"].as_array().unwrap().len(), 3);
    assert_eq!(before_open["undoDepth"], 1);

    call(&mut client, "projectBoard.get", read.clone());
    expect_widget_snapshots(&observer, project, &all_six, Duration::from_secs(15));
    let detected = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(detected["widgets"].as_array().unwrap().len(), 6);
    assert_eq!(detected["layout"].as_array().unwrap().len(), 4);

    let undone_first = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId": project, "expectedRevision": detected["revision"]}),
    );
    assert_eq!(undone_first["widgets"].as_array().unwrap().len(), 6);
    assert_eq!(undone_first["layout"].as_array().unwrap().len(), 4);
    assert_eq!(undone_first["teams"][0]["config"]["roles"], initial_roles);

    let edited_on_troupe = call(
        &mut client,
        "project.updateTeam",
        json!({
            "projectId": project,
            "managerId": manager_id,
            "expectedRevision": undone_first["revision"],
            "roles": [{"roleId": "role:rd", "count": 3, "cliOrder": [profile["id"]], "overrides": "", "skills": []}]
        }),
    );
    assert_eq!(edited_on_troupe["widgets"].as_array().unwrap().len(), 6);

    git(&repo, &["rm", "-rf", "scripts", "protocol"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-m",
            "remove troupe files",
        ],
    );
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/integration", "HEAD"],
    );
    expect_snapshots(&observer, project, Duration::from_secs(15));
    let after_delete = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(after_delete["widgets"].as_array().unwrap().len(), 3);
    assert_eq!(after_delete["layout"].as_array().unwrap().len(), 2);
    assert!(after_delete["snapshots"].get(DEBT_OVERVIEW).is_none());

    let undone_after_delete = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId": project, "expectedRevision": after_delete["revision"]}),
    );
    assert_eq!(undone_after_delete["widgets"].as_array().unwrap().len(), 3);
    assert_eq!(undone_after_delete["layout"].as_array().unwrap().len(), 2);
    assert_eq!(
        undone_after_delete["teams"][0]["config"]["roles"],
        initial_roles
    );
    assert!(
        undone_after_delete["snapshots"]
            .get(DEBT_OVERVIEW)
            .is_none()
    );
    Ok(())
}
