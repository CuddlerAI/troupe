use super::*;
use std::time::{Duration, Instant};

const WIDGET: &str = "custom:checks";

fn upsert(client: &mut Client, project: &Value, revision: &Value, mode: &str) -> Value {
    call(
        client,
        "projectBoard.upsertWidget",
        json!({
            "projectId":project, "expectedRevision":revision, "pin":true,
            "widget":{"id":WIDGET,"title":"Checks","modes":["kpi"],"collector":{
                "command":"/bin/sh","args":["checks.sh"],"workingMode":mode,"envAllowlist":[]
            }}
        }),
    )
}

fn approve(client: &mut Client, board: &Value) {
    let approval = &board["approvals"][0];
    assert_eq!(approval["status"], "PendingApproval");
    call(
        client,
        "projectBoard.decideApproval",
        json!({
            "projectId":board["projectId"],"expectedRevision":board["revision"],"widgetId":WIDGET,
            "fingerprint":approval["fingerprint"],"approve":true
        }),
    );
}

fn observer(core: &HcSession) -> Client {
    let mut c = Client::connect(&core.root().join("data"));
    c.handshake("custom-observer", None);
    call(&mut c, "events.resume", json!({}));
    c
}

fn snapshot_event(client: &Client, project: &Value) {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let msg = client.receive_with_timeout(until.saturating_duration_since(Instant::now()));
        let event = &msg["params"]["record"]["event"];
        if event["kind"] == "projectWidgetSnapshotChanged"
            && event["projectId"] == *project
            && event["widgetId"] == WIDGET
        {
            assert_eq!(msg["method"], "events.push");
            return;
        }
    }
}

#[test]
fn failed_remote_refresh_keeps_last_good_and_only_persists_clean_diagnostics() -> Result<()> {
    let core = HcSession::start()?;
    let primary = HcSession::start()?;
    let _route = core.add_remote("checks", &primary)?;
    install(&primary)?;
    let repo = role_repo(&primary, &[("checks.sh", "cat answer; cat detail >&2")])?;
    let good = json!({"status":"ok","kpi":{"headline":"9"},"note":"x".repeat(120 * 1024)});
    fs::write(repo.join("answer"), good.to_string())?;
    fs::write(repo.join("detail"), "")?;
    let (_server, mut c) = control(&core);
    let project = setup(&mut c, &primary, "", json!([]))["projectId"].clone();
    let watch = observer(&core);
    let pending = upsert(&mut c, &project, &json!(0), "L2");
    approve(&mut c, &pending);
    snapshot_event(&watch, &project);
    let read = json!({"projectId":project});
    let fresh = call(&mut c, "projectBoard.get", read.clone());
    assert!(
        fresh["snapshots"][WIDGET] == good,
        "Missing complete remote snapshot: {}",
        fresh["diagnostics"]
    );
    let secret = ["ghp_", &"a".repeat(36)].concat();
    for (answer, kind, detail) in [
        ("broken".to_owned(), "invalid_json", "bad input"),
        (
            r#"{"status":"ok","kpi":{}}"#.to_owned(),
            "schema_mismatch",
            "missing headline",
        ),
        (
            json!({"status":"ok","kpi":{"headline":secret}}).to_string(),
            "credential_blocked",
            "",
        ),
    ] {
        fs::write(repo.join("answer"), answer)?;
        fs::write(repo.join("detail"), detail)?;
        call(
            &mut c,
            "projectBoard.refreshWidget",
            json!({"projectId":project,"widgetId":WIDGET}),
        );
        snapshot_event(&watch, &project);
        let board = call(&mut c, "projectBoard.get", read.clone());
        assert!(
            board["snapshots"][WIDGET] == good,
            "Lost previous complete snapshot"
        );
        let diag = &board["diagnostics"][WIDGET];
        assert_eq!(diag["kind"], kind);
        assert_eq!(diag["exitCode"], 0);
        if kind != "credential_blocked" {
            assert_eq!(diag["stderrTail"], detail);
        }
        if kind == "schema_mismatch" {
            assert!(
                diag["missingFields"].to_string().contains("headline"),
                "{diag}"
            );
        }
    }
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let (good_rows, errors, leaks): (i64,i64,i64) = db.query_row(
        "SELECT count(payload),count(last_good_id),sum(instr(coalesce(payload,'')||coalesce(diagnosis,''),?2)>0)
         FROM project_widget_snapshots WHERE widget_id=?1", rusqlite::params![WIDGET,secret],
         |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!((good_rows, errors, leaks), (1, 3, 0));
    Ok(())
}

#[test]
fn closed_project_cancels_inflight_custom_collection_without_publishing_its_result() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[("checks.sh", "cat answer")])?;
    let answer = |headline: &str| json!({"status":"ok","kpi":{"headline":headline}});
    fs::write(repo.join("answer"), answer("stale").to_string())?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-first-custom");
    let project = setup(&mut c, &core, "", json!([]))["projectId"].clone();
    let pending = upsert(&mut c, &project, &json!(0), "L2");
    let watch = observer(&core);
    approve(&mut c, &pending);
    let trace = core.root().join("proxy.sock.trace");
    wait_until("first custom collection response", || trace.exists());
    call(&mut c, "project.close", json!({"id":project}));
    wait_until("project.close to cancel the custom collection RPC", || {
        trace.with_extension("cancelled").exists()
    });
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let snapshots = || {
        db.query_row(
            "SELECT count(*) FROM project_widget_snapshots WHERE project_id=? AND widget_id=?",
            rusqlite::params![project.as_str(), WIDGET],
            |row| row.get::<_, i64>(0),
        )
    };
    assert_eq!(snapshots()?, 0);
    fs::write(repo.join("answer"), answer("fresh").to_string())?;
    call(&mut c, "project.reopen", json!({"id":project}));
    call(
        &mut c,
        "projectBoard.refreshWidget",
        json!({"projectId":project,"widgetId":WIDGET}),
    );
    snapshot_event(&watch, &project);
    let board = call(
        &mut c,
        "projectBoard.get",
        json!({"projectId":project,"observeOnly":true}),
    );
    assert_eq!(board["snapshots"][WIDGET], answer("fresh"));
    assert_eq!(snapshots()?, 1);
    Ok(())
}

#[cfg(feature = "test-support")]
#[test]
fn closed_project_defers_pending_first_collection_until_reopened() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            "checks.sh",
            r#"echo '{"status":"ok","kpi":{"headline":"ready"}}'"#,
        )],
    )?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_TEST_FAST_PROJECT_METRICS", "1")]);
    let create = |c: &mut Client, name| {
        let project =
            setup_with_repository(c, &core, &repo, name, "", json!([]))["projectId"].clone();
        upsert(c, &project, &json!(0), "L2")
    };
    let paused = create(&mut c, "paused");
    let active = create(&mut c, "active");
    let id = &paused["projectId"];
    call(&mut c, "project.close", json!({"id":id}));
    let denied = c.rpc(
        "projectBoard.decideApproval",
        json!({
            "projectId":id, "expectedRevision":paused["revision"], "widgetId":WIDGET,
            "fingerprint":paused["approvals"][0]["fingerprint"],"approve":true
        }),
    );
    assert_eq!(denied["error"]["code"], -32602);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let watch = observer(&core);
    assert_eq!(
        db.execute(
            "UPDATE project_collector_approvals SET status='Approved',receipt_pending=1
         WHERE widget_id=? AND status='PendingApproval'",
            [WIDGET]
        )?,
        2
    );
    snapshot_event(&watch, &active["projectId"]);
    let pending = || {
        db.query_row(
        "SELECT receipt_pending FROM project_collector_approvals WHERE project_id=? AND widget_id=?",
        rusqlite::params![id.as_str(), WIDGET], |r|r.get::<_,bool>(0)
    )
    };
    assert!(pending()?);
    call(&mut c, "project.reopen", json!({"id":id}));
    snapshot_event(&watch, id);
    assert!(!pending()?);
    Ok(())
}

#[cfg(feature = "test-support")]
#[test]
fn l2_skips_open_and_maintenance_and_concurrent_manual_requests_run_once() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let core = HcSession::start()?;
    install(&core)?;
    let trp = core.root().join("bin/trp");
    fs::rename(&trp, core.root().join("bin/real-trp"))?;
    fs::write(
        &trp,
        r#"#!/bin/sh
if [ "$1" = project-collect ]; then
    printf '%s %s\n' "$3" "${4:-full}" >> "$HOME/calls"
fi
exec "$HOME/bin/real-trp" "$@"
"#,
    )?;
    fs::set_permissions(&trp, fs::Permissions::from_mode(0o755))?;
    let calls = |prefix: &str| {
        fs::read_to_string(core.root().join("calls"))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.starts_with(prefix))
            .count()
    };
    let repo = role_repo(
        &core,
        &[(
            "checks.sh",
            r#"while test -e hold; do sleep 0.05; done
echo '{"status":"ok","kpi":{"headline":"ready"}}'"#,
        )],
    )?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_TEST_FAST_PROJECT_METRICS", "1")]);
    let project = setup(&mut c, &core, "", json!([]))["projectId"].clone();
    let watch = observer(&core);
    let pending = upsert(&mut c, &project, &json!(0), "L2");
    let read = json!({"projectId":project});
    call(&mut c, "projectBoard.get", read.clone());
    wait_for(
        || json!(calls("integration full")),
        |n| n.as_u64().unwrap() > 0,
    );
    assert_eq!(calls("--custom "), 0);
    approve(&mut c, &pending);
    snapshot_event(&watch, &project);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.execute(
            "UPDATE project_widget_snapshots SET collected_at=unixepoch()-3600 WHERE widget_id=?1",
            [WIDGET]
        )?,
        1
    );
    let before = calls("integration --head-only");
    call(&mut c, "projectBoard.get", read);
    wait_for(
        || json!(calls("integration --head-only")),
        |n| n.as_u64().unwrap() >= before as u64 + 2,
    );
    assert_eq!(calls("--custom "), 1);

    fs::write(repo.join("hold"), "")?;
    let req = json!({"projectId":project,"widgetId":WIDGET});
    call(&mut c, "projectBoard.refreshWidget", req.clone());
    wait_for(|| json!(calls("--custom ")), |n| *n == 2);
    let mut other = Client::connect(&core.root().join("data"));
    other.handshake("checks-second", None);
    call(&mut other, "projectBoard.refreshWidget", req);
    fs::remove_file(repo.join("hold"))?;
    snapshot_event(&watch, &project);
    let runs: i64 = db.query_row(
        "SELECT count(*) FROM project_widget_snapshots WHERE widget_id=?1",
        [WIDGET],
        |r| r.get(0),
    )?;
    assert_eq!(runs, 2);
    assert_eq!(calls("--custom "), 2);
    let mut widget = pending["customWidgets"][0].clone();
    widget["collector"]["args"] = json!(["./checks.sh"]);
    let changed = call(
        &mut c,
        "projectBoard.upsertWidget",
        json!({
            "projectId":project, "expectedRevision":pending["revision"], "widget":widget
        }),
    );
    assert_eq!(changed["approvals"][0]["status"], "PendingApproval");
    assert_ne!(
        changed["approvals"][0]["fingerprint"],
        pending["approvals"][0]["fingerprint"]
    );
    let denied = c.rpc(
        "projectBoard.refreshWidget",
        json!({"projectId":project,"widgetId":WIDGET}),
    );
    assert_eq!(denied["error"]["code"], -32602);
    assert_eq!(calls("--custom "), 2);
    approve(&mut c, &changed);
    snapshot_event(&watch, &project);
    assert_eq!(calls("--custom "), 3);
    Ok(())
}

#[test]
fn recreating_a_widget_separates_history_and_discards_the_old_running_collector() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            "checks.sh",
            r#"
answer=$(cat answer)
if test -f hold; then
    touch started
    while test -f hold; do sleep 0.05; done
fi
printf '%s' "$answer"
"#,
        )],
    )?;
    let (_server, mut c) = control(&core);
    let project = setup(&mut c, &core, "", json!([]))["projectId"].clone();
    let watch = observer(&core);
    let good = json!({"status":"ok","kpi":{"headline":"original"}});
    fs::write(repo.join("answer"), good.to_string())?;
    let first = upsert(&mut c, &project, &json!(0), "L2");
    approve(&mut c, &first);
    snapshot_event(&watch, &project);
    fs::write(repo.join("hold"), "")?;
    let refresh = json!({"projectId":project,"widgetId":WIDGET});
    call(&mut c, "projectBoard.refreshWidget", refresh);
    wait_for(
        || json!(repo.join("started").exists()),
        |b| b.as_bool() == Some(true),
    );
    let deleted = call(
        &mut c,
        "projectBoard.deleteWidget",
        json!({"projectId":project,"expectedRevision":first["revision"],"widgetId":WIDGET}),
    );
    let second = upsert(&mut c, &project, &deleted["revision"], "L2");
    assert!(second["snapshots"].get(WIDGET).is_none());
    assert!(second["diagnostics"].get(WIDGET).is_none());
    fs::write(repo.join("answer"), "broken")?;
    approve(&mut c, &second);
    fs::remove_file(repo.join("hold"))?;
    snapshot_event(&watch, &project);
    let now = call(&mut c, "projectBoard.get", json!({"projectId":project}));
    assert_eq!(now["diagnostics"][WIDGET]["kind"], "invalid_json");
    assert!(now["snapshots"].get(WIDGET).is_none());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let counts: (i64, i64, i64) = db.query_row(
        "SELECT count(*), count(payload), count(last_good_id)
         FROM project_widget_snapshots WHERE widget_id=?1",
        [WIDGET],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(counts, (2, 1, 0));
    let undone = call(
        &mut c,
        "projectBoard.undo",
        json!({"projectId":project,"expectedRevision":now["revision"]}),
    );
    let restored = call(
        &mut c,
        "projectBoard.undo",
        json!({"projectId":project,"expectedRevision":undone["revision"]}),
    );
    assert_eq!(restored["snapshots"][WIDGET], good);
    assert!(restored["diagnostics"].get(WIDGET).is_none());
    Ok(())
}
