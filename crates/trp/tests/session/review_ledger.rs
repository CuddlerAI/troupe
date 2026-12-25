use super::fallback::script;
use super::*;

#[test]
fn review_454_receipts_do_not_turn_rejections_into_approvals() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    delivery::fake_tools(&core)?;
    script(
        &core,
        "codex",
        json!([
            {"state":"working"},{"await_file":"start"},
            {"run":["sh","-ec",r#"trp agent prompt rd First > "$HOME/first"
trp pane fail rd --dispatch "$(cat "$HOME/first")" --reason reassign
trp agent prompt rd2 Replace > "$HOME/second""#]},
            {"await_file":"replacement"},
            {"run":["sh","-ec",r#"trp pane ok rd2 --dispatch "$(cat "$HOME/second")"
        trp agent prompt reviewer Review > "$HOME/one""#]},
            {"await_file":"review1"},
            {"run":["sh","-ec",r#"trp pane ok reviewer --dispatch "$(cat "$HOME/one")"
        trp agent prompt reviewer Recheck > "$HOME/two""#]},
            {"await_file":"review2"},
            {"run":["sh","-ec",r#"trp pane ok reviewer --dispatch "$(cat "$HOME/two")" --verdict changes-requested
        trp agent prompt reviewer Final > "$HOME/three""#]},
            {"await_file":"review3"},{"await_file":"confirm"},
            {"run":["sh","-ec",r#"trp pane ok reviewer --dispatch "$(cat "$HOME/three")"
        touch "$HOME/checked""#]},
            {"await_file":"archive"},{"run":["sh","-ec","echo done > result.md && trp deliver --file result.md && trp archive"]},{"state":"idle"},{"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "agy",
        json!([
            {"state":"idle"},{"wait_input":true},{"state":"working"},{"state":"idle"},{"wait_input":true},
            {"run":["sh","-ec",r#"case "$PWD" in */rd2-*)
if trp report Invalid --verdict approved; then exit 1; fi
trp report https://github.com/team/project/pull/454 --pr 454 && touch "$HOME/replacement"
;; esac"#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"capture_input":"ready"},{"state":"working"},{"state":"idle"},
            {"wait_input":true},{"await_file":"one"},
            {"run":["sh","-ec",r#"trp report Changes --verdict changes-requested --repo Team/PROJECT --pr 454 --head aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa && touch "$HOME/review1""#]},
            {"wait_input":true},{"await_file":"two"},
            {"run":["sh","-ec",r#"trp report Draft --verdict approved --pr 454 --head bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb && touch "$HOME/review2""#]},
            {"wait_input":true},{"await_file":"three"},
            {"run":["sh","-ec",r#"trp report Passed --verdict approved --pr 454 --head cccccccccccccccccccccccccccccccccccccccc && touch "$HOME/review3""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let mut roles = vec![];
    for (role, cli, count) in [("role:rd", "agy", 2), ("role:reviewer", "claude", 1)] {
        let profile = call(
            &mut c,
            "cliProfile.create",
            json!({"name":cli,"cli":cli,"model":"fixture","flags":[]}),
        );
        roles.push(json!({"roleId":role,"count":count,"cliOrder":[profile["id"]],"overrides":"","skills":[]}));
    }
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"review","roles":roles}}),
    );
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"teamId":team["id"],"name":"review"}),
    );
    let id = session["id"].as_str().unwrap();
    fs::write(
        core.root()
            .join(c.project_runs("sample"))
            .join(id.trim_start_matches("session:"))
            .join("task.md"),
        "Review",
    )?;
    call(
        &mut c,
        "worktree.create",
        json!({"sessionId":id,"name":"review","primaryMachineId":core_id(&core)}),
    );
    wait_until("Reviewer ready", || core.root().join("ready").exists());
    delivery::set_hosting(&mut c, &manager["projectId"], delivery::GITHUB);
    fs::write(core.root().join("start"), "")?;
    wait_until("pending verdict", || core.root().join("review3").exists());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let count = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0));
    assert_eq!(
        count(
            "SELECT count(*) FROM dispatch_reviews WHERE receipt_state='pending' AND verdict='approved'"
        )?,
        1
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM board_events WHERE kind IN ('reviewApproved','reviewAccepted')"
        )?,
        0
    );
    fs::write(core.root().join("confirm"), "")?;
    wait_until("confirmed verdict", || core.root().join("checked").exists());
    assert_eq!(
        count(
            "SELECT count(*) FROM dispatch_reviews JOIN manager_dispatches USING(pane,request) WHERE failures=0 AND receipt_state='confirmed'"
        )?,
        3
    );
    assert_eq!(
        count("SELECT count(*) FROM dispatch_reviews WHERE recorded_by='manager'")?,
        1
    );
    let events = call(
        &mut c,
        "board.read",
        json!({"sessionId":id,"mode":"current"}),
    )["events"]
        .clone();
    let events = events.as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["kind"] == "reportAccepted")
            .count(),
        4
    );
    let pairs: Vec<_> = events
        .windows(2)
        .filter(|pair| pair[1]["kind"].as_str().unwrap().starts_with("review"))
        .collect();
    assert_eq!(pairs.len(), 3);
    for (pair, (kind, sha)) in pairs.iter().zip([
        ("reviewChangesRequested", "a"),
        ("reviewChangesRequested", "b"),
        ("reviewApproved", "c"),
    ]) {
        assert_eq!(pair[0]["kind"], "reportAccepted");
        assert_eq!(pair[0]["dispatchId"], pair[1]["dispatchId"]);
        assert_eq!(pair[1]["kind"], kind);
        assert_eq!(pair[1]["inputs"][0]["value"], "team/project#454");
        assert_eq!(pair[1]["inputs"][1]["value"], sha.repeat(40));
    }
    fs::write(core.root().join("archive"), "")?;
    wait_until("archive #454", || {
        call(&mut c, "session.get", json!({"id":id}))["phase"] == "archived"
    });
    let record = call(&mut c, "archive.get", json!({"id":id}));
    let reviews = record["reviews"].as_array().unwrap();
    assert_eq!(
        reviews
            .iter()
            .map(|r| r["verdict"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["changesRequested", "changesRequested", "approved"]
    );
    assert_eq!(reviews[2]["reviewedHeadSha"], "c".repeat(40));
    assert_eq!(record["outcome"], "unknown");
    assert_eq!(record["outcomeVerification"], "unverified");
    assert_eq!(record["deliveryPrs"][0]["number"], 454);
    assert_eq!(record["deliveryPrs"][0]["state"], "unknown");
    assert!(record["deliveryPrs"][0]["verifiedAt"].is_null());
    drop(c);
    drop(server);
    db.execute("UPDATE archive_records SET record=json_set(record,'$.boardSummary.archivedAt',datetime('now','-31 days')) WHERE session=?",[id])?;
    let (_server, mut c) = control(&core);
    let retained = call(&mut c, "archive.get", json!({"id":id}));
    assert_eq!(count("SELECT count(*) FROM board_events")?, 0);
    assert_eq!(retained["boardSummary"]["eventsPruned"], true);
    for key in [
        "outcome",
        "outcomeVerification",
        "deliveryPrs",
        "reviews",
        "integrationBranch",
    ] {
        assert_eq!(retained[key], record[key]);
    }
    call(&mut c, "session.delete", json!({"id":id}));
    assert_eq!(count("SELECT count(*) FROM dispatch_reviews")?, 0);
    assert_eq!(count("SELECT count(*) FROM worktree_delivery_prs")?, 0);
    Ok(())
}
