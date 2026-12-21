use super::*;
use std::time::Duration;

const CI: &str = "builtin:ci-health";
const REVIEW: &str = "builtin:pr-first-pass";
const CADENCE: &str = "builtin:pr-cadence";
const ISSUES: &str = "builtin:open-issues";

fn pr(number: usize, day: usize) -> Value {
    json!({"number":number, "createdAt":"2026-01-01T00:00:00Z",
        "mergedAt":format!("2026-01-{day:02}T00:00:00Z"), "reviewDecision":"APPROVED"})
}

fn wait_board(client: &mut Client, project: &str, ready: impl Fn(&Value) -> bool) -> Value {
    wait_within(
        Duration::from_secs(20),
        || call(client, "projectBoard.get", json!({"projectId":project})),
        ready,
    )
}

fn includes(board: &Value, field: &str, key: &str, id: &str) -> bool {
    board[field]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item[key] == id)
}

#[test]
fn hosting_metrics_persist_reviews_on_restart_refresh_incrementally_and_respect_tracker()
-> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let _route = local.add_remote("hosting", &primary)?;
    install(&primary)?;
    let bin = primary.root().join("bin");
    hosting_fixture::install(&bin, "gh")?;
    std::os::unix::fs::symlink("/bin/false", bin.join("python3"))?;
    fs::write(bin.join("runs.json"), "[]")?;
    fs::write(
        bin.join("counts.json"),
        r#"{"data":{"repository":{"pullRequests":{"totalCount":4},"issues":{"totalCount":15}}}}"#,
    )?;
    fs::write(bin.join("merged.json"), json!([pr(81, 2)]).to_string())?;
    fs::write(
        bin.join("review-81.json"),
        r#"{"comments":[],"reviews":[]}"#,
    )?;
    let repo = role_repo(&primary, &[("app.rs", "fn main() {}")])?;
    let (server, mut client) = control(&local);
    let machine = core_id(&primary);
    let created = call(
        &mut client,
        "project.create",
        json!({
            "name":"Hosted", "repository":"acme/repo", "integrationBranch":"integration",
            "hostingUrl":"https://github.com/acme/repo", "repositories":[{"machineId":machine, "path":repo}],
            "primaryMachineId":machine
        }),
    );
    let id = created["id"].as_str().unwrap();
    let read = json!({"projectId":id});
    let first = call(&mut client, "projectBoard.get", read.clone());
    for id in [CI, REVIEW, CADENCE] {
        assert!(includes(&first, "layout", "widgetId", id));
        let widget = first["widgets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["id"] == id)
            .unwrap();
        for mode in ["kpi", "line", "bar", "table"] {
            assert!(widget["modes"].as_array().unwrap().contains(&json!(mode)));
        }
    }
    assert!(includes(&first, "widgets", "id", ISSUES));
    assert!(!includes(&first, "layout", "widgetId", ISSUES));
    wait_board(&mut client, id, |board| {
        board["snapshots"][ISSUES]["kpi"]["headline"] == "15"
            && board["snapshots"][REVIEW]["kpi"]["headline"] == "100.0%"
    });
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let resolved_prs = || {
        db.query_row(
            "SELECT count(*) FROM project_pr_cache WHERE project_id=?1 AND hosting_key=?2
             AND json_extract(metadata, '$.pr.reviewPending')=0",
            [id, "github.com/acme/repo"],
            |row| row.get::<_, u32>(0),
        )
    };
    assert_eq!(resolved_prs()?, 1);

    drop((client, server));
    fs::remove_file(bin.join("review-81.json"))?;
    let (_restarted, mut client) = control(&local);
    let stored = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(stored["snapshots"][REVIEW]["kpi"]["headline"], "100.0%");
    fs::write(
        bin.join("incremental.json"),
        json!([pr(82, 3), pr(81, 2)]).to_string(),
    )?;
    fs::write(
        bin.join("review-82.json"),
        r#"{"comments":[],"reviews":[{"state":"CHANGES_REQUESTED","submittedAt":"2026-01-02T00:00:00Z"}]}"#,
    )?;
    let refreshed = call(&mut client, "projectBoard.refresh", read.clone());
    assert!(refreshed.is_null());
    let board = wait_board(&mut client, id, |board| {
        board["snapshots"][REVIEW]["kpi"]["headline"] == "50.0%"
    });
    assert_eq!(board["snapshots"][REVIEW]["status"], "warn");
    assert_eq!(resolved_prs()?, 2);
    let calls = || fs::read_to_string(bin.join("hosting-calls"));
    let history = calls()?;
    assert_eq!(
        history
            .lines()
            .filter(|l| l.starts_with("pr list --repo ") && l.contains("--state merged"))
            .count(),
        2
    );
    assert_eq!(
        history
            .lines()
            .filter(|l| l.contains("r81:pullRequest("))
            .count(),
        1
    );
    assert!(history.contains("merged:>=2026-01-02"));

    fs::write(
        bin.join("counts.json"),
        r#"{"data":{"repository":{"pullRequests":{"totalCount":7},"issues":{"totalCount":15}}}}"#,
    )?;
    let fresh = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(fresh["snapshots"][CADENCE]["kpi"]["headline"], "4");
    db.execute("UPDATE project_widget_snapshots SET collected_at=unixepoch()-901 WHERE project_id=?1 AND widget_id IN (?2,?3,?4,?5)",
        rusqlite::params![id, CI, REVIEW, CADENCE, ISSUES])?;
    let stale = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(stale["snapshots"][CADENCE]["kpi"]["headline"], "4");
    wait_board(&mut client, id, |b| {
        b["snapshots"][CADENCE]["kpi"]["headline"] == "7"
    });
    assert_eq!(
        calls()?
            .lines()
            .filter(|l| l.contains("timelineItems("))
            .count(),
        2
    );

    fs::write(bin.join("hosting-calls"), "")?;
    let mut config = call(&mut client, "project.get", json!({"id":id}))["config"].clone();
    config["trackerUrl"] = json!("https://linear.app/acme");
    call(
        &mut client,
        "project.update",
        json!({"id":id,"config":config}),
    );
    let board = wait_board(&mut client, id, |b| {
        !includes(b, "widgets", "id", ISSUES) && b["snapshots"][CADENCE]["kpi"]["headline"] == "7"
    });
    assert!(board["snapshots"].get(ISSUES).is_none());
    let calls = calls()?;
    assert!(calls.contains("api graphql"));
    assert!(!calls.contains("issues("));

    config["trackerUrl"] = json!("https://github.com/acme/repo/issues");
    call(
        &mut client,
        "project.update",
        json!({"id":id,"config":config}),
    );
    let native = wait_board(&mut client, id, |b| {
        b["snapshots"][ISSUES]["kpi"]["headline"] == "15"
    });
    assert!(includes(&native, "widgets", "id", ISSUES));
    assert!(!includes(&native, "layout", "widgetId", ISSUES));
    Ok(())
}

fn scripted_hosting(primary: &HcSession) -> Result<(support::Process, Client, String)> {
    use std::os::unix::fs::PermissionsExt;
    install(primary)?;
    let bin = primary.root().join("bin");
    fs::rename(bin.join("trp"), bin.join("real-trp"))?;
    fs::write(
        bin.join("trp"),
        r#"#!/bin/sh
if [ "$1 $2" = "project-collect --hosting" ]; then
    echo run >> "$HOME/hosting-runs"
    run=$(wc -l < "$HOME/hosting-runs")
    while [ -e "$HOME/hold-hosting-$run" ]; do sleep 0.05; done
    exec cat "$HOME/hosting-result-$run"
fi
exec "$HOME/bin/real-trp" "$@"
"#,
    )?;
    fs::set_permissions(bin.join("trp"), fs::Permissions::from_mode(0o755))?;
    let repo = role_repo(primary, &[("app.rs", "fn main() {}")])?;
    let (server, mut client) = control(primary);
    let machine = core_id(primary);
    let config = json!({
        "name":"Scripted hosting", "repository":"acme/repo", "integrationBranch":"integration",
        "hostingUrl":"https://github.com/acme/repo", "repositories":[{"machineId":machine, "path":repo}],
        "primaryMachineId":machine
    });
    let project = call(&mut client, "project.create", config)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    Ok((server, client, project))
}

fn hosting_snapshot(core: &HcSession, run: usize, incomplete_review: bool) -> Result<()> {
    let mut widgets = serde_json::Map::new();
    for widget in [CI, REVIEW, CADENCE, ISSUES] {
        widgets.insert(
            widget.to_owned(),
            json!({"status":"neutral", "kpi":{"headline":run.to_string()}}),
        );
    }
    let mut result = json!({"widgets":widgets,"fresh":[]});
    if incomplete_review {
        result["widgets"][REVIEW] = json!({"status":"neutral","note":"Incomplete reviews."});
        result["retryWidgets"] = json!([REVIEW]);
    }
    fs::write(
        core.root().join(format!("hosting-result-{run}")),
        result.to_string(),
    )?;
    Ok(())
}

fn review_events(db: &rusqlite::Connection, project: &str) -> rusqlite::Result<u32> {
    db.query_row(
        "SELECT count(*) FROM events WHERE json_extract(event,'$.kind')='projectWidgetSnapshotChanged'
         AND json_extract(event,'$.projectId')=?1 AND json_extract(event,'$.widgetId')=?2",
        [project, REVIEW],
        |row| row.get(0),
    )
}

#[test]
fn hosting_metrics_update_cold_failure_reason_only_when_it_changes() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut client, id) = scripted_hosting(&core)?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_board(&mut client, &id, |b| {
        b["snapshots"][REVIEW]["note"]
            == "Could not collect hosting metrics on the primary Machine."
    });
    assert_eq!(review_events(&db, &id)?, 1);

    for run in [2, 3] {
        hosting_snapshot(&core, run, true)?;
        call(&mut client, "projectBoard.refresh", json!({"projectId":id}));
        let expected_headline = run.to_string();
        let board = wait_board(&mut client, &id, |b| {
            b["snapshots"][CI]["kpi"]["headline"] == expected_headline.as_str()
        });
        assert_eq!(
            board["snapshots"][REVIEW]["note"], "Incomplete reviews.",
            "The board must show the current failure reason before its first successful collection"
        );
        assert_eq!(
            review_events(&db, &id)?,
            2,
            "Publish each visible reason once"
        );
        let diagnoses: u32 = db.query_row(
            "SELECT count(*) FROM project_widget_snapshots WHERE project_id=?1 AND widget_id=?2
             AND diagnosis='Incomplete reviews.' AND last_good_id IS NULL AND payload IS NOT NULL",
            [&id, REVIEW],
            |row| row.get(0),
        )?;
        assert_eq!(diagnoses, 1, "Persist each new cold failure reason once");
    }
    Ok(())
}

#[test]
fn hosting_metrics_keep_good_data_on_failure_and_retry_when_reopened() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut client, id) = scripted_hosting(&core)?;
    let read = json!({"projectId":id});
    hosting_snapshot(&core, 1, false)?;
    wait_board(&mut client, &id, |b| {
        b["snapshots"][REVIEW]["kpi"]["headline"] == "1"
    });
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let good_id: i64 = db.query_row(
        "SELECT id FROM project_widget_snapshots WHERE project_id=?1 AND widget_id=?2",
        [&id, REVIEW],
        |r| r.get(0),
    )?;
    call(&mut client, "projectBoard.refresh", read.clone());
    wait_for(
        || {
            json!(db.query_row("SELECT count(*) FROM project_widget_snapshots WHERE project_id=?1 AND widget_id=?2",
        rusqlite::params![id, REVIEW], |r| r.get::<_,i64>(0)).unwrap())
        },
        |n| n == 2,
    );
    let failed = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(
        failed["snapshots"][REVIEW]["kpi"]["headline"], "1",
        "Keep the last good snapshot when the remote collector fails"
    );
    hosting_snapshot(&core, 3, true)?;
    call(&mut client, "projectBoard.close", read.clone());
    let partial = wait_board(&mut client, &id, |b| {
        b["snapshots"][CI]["kpi"]["headline"] == "3"
    });
    assert_eq!(
        partial["snapshots"][REVIEW]["kpi"]["headline"], "1",
        "An incomplete review must preserve its last good snapshot"
    );
    let retained: u32 = db.query_row(
        "SELECT count(DISTINCT diagnosis) FROM project_widget_snapshots WHERE project_id=?1 AND widget_id=?2
         AND last_good_id=?3 AND payload IS NULL",
        rusqlite::params![id, REVIEW, good_id], |r| r.get(0),
    )?;
    assert_eq!(
        retained, 2,
        "Both failure reasons must reference the original successful snapshot"
    );
    assert_eq!(
        review_events(&db, &id)?,
        1,
        "Retaining the same visible value must not publish a change"
    );
    hosting_snapshot(&core, 4, false)?;
    call(&mut client, "projectBoard.close", read);
    wait_board(&mut client, &id, |b| {
        b["snapshots"][REVIEW]["kpi"]["headline"] == "4"
    });
    assert_eq!(
        fs::read_to_string(core.root().join("hosting-runs"))?
            .lines()
            .count(),
        4
    );
    Ok(())
}

#[test]
fn hosting_metrics_coalesce_manual_requests_during_collection_into_one_followup() -> Result<()> {
    let core = HcSession::start()?;
    let (_server, mut client, id) = scripted_hosting(&core)?;
    let read = json!({"projectId":id});
    hosting_snapshot(&core, 1, false)?;
    hosting_snapshot(&core, 2, false)?;
    let hold = core.root().join("hold-hosting-1");
    fs::write(&hold, "")?;
    call(&mut client, "projectBoard.get", read.clone());
    let runs = core.root().join("hosting-runs");
    wait_for(|| json!(runs.exists()), |started| started == true);
    for _ in 0..2 {
        call(&mut client, "projectBoard.refresh", read.clone());
    }
    fs::remove_file(hold)?;
    let requirement = "A manual refresh during collection must start one follow-up";
    wait_for(
        || json!({requirement: fs::read_to_string(&runs).unwrap().lines().count()}),
        |state| state[requirement] == 2,
    );
    let board = wait_board(&mut client, &id, |b| {
        b["snapshots"][CI]["kpi"]["headline"] == "2"
    });
    assert_eq!(board["snapshots"][REVIEW]["kpi"]["headline"], "2");
    assert_eq!(fs::read_to_string(runs)?.lines().count(), 2);
    Ok(())
}
