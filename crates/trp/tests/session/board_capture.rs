use super::fallback::{capture, script};
use super::*;

#[test]
fn one_session_replays_every_board_capture_anchor_through_retention_and_deletion() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "codex",
        json!([
            {"state":"working"}, {"await_file":"start"},
            {"run":["sh","-ec",r#"trp worktree start --name replay > "$HOME/worktree""#]},
            {"await_file":"issue"},
            {"run":["sh","-ec",r#"trp item create repair --op plan --title Repair
        trp item create repair --op plan --title Repair
        trp agent prompt rd Investigate --item repair > "$HOME/one""#]},
            {"await_file":"answer"},
            {"run":["sh","-ec",r#"trp pane answer rd 2 enter && touch "$HOME/answered""#]},
            {"await_file":"reported"},
            {"run":["sh","-ec",r#"first=$(cat "$HOME/one")
trp pane fail rd --dispatch "$first" --reason "Add evidence"
trp agent prompt rd Retry --after-dispatch "$first" > "$HOME/two""#]},
            {"await_file":"verified"},
            {"run":["sh","-ec",r#"trp pane ok rd --dispatch "$(cat "$HOME/two")"
        trp item close repair --op close && touch "$HOME/accepted""#]},
            {"await_file":"deliver"},
            {"run":["sh","-ec",r#"echo Verified > result.md
        trp deliver --file result.md > "$HOME/delivery-id""#]},
            {"await_file":"archive"},
            {"run":["trp","archive"]}, {"state":"idle"}, {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"}, {"hook":"SessionStart"}, {"capture_input":"initial"}, {"state":"working"},
            {"await_file":"ready"}, {"state":"idle"}, {"capture_input":"assignment"}, {"state":"working"},
            {"await_file":"block"}, {"state":"blocked","kind":"permission","id":"edit","msg":"Allow edit?"},
            {"capture_input":"received-answer"}, {"await_file":"answered"}, {"state":"clear","id":"edit"}, {"state":"idle"},
            {"capture_input":"switch"}, {"hook":"PreModelSwitch","fields":{"requested_model":"second","to_model":"second"}},
            {"wait_input":true}, {"hook":"PostModelSwitch","fields":{"requested_model":"second","to_model":"second"}},
            {"run":["sh","-ec",r#"echo '{"model":{"id":"second"}}' | trp statusline"#]},
            {"await_file":"report"},
            {"run":["sh","-ec",r#"trp report "First attempt" --dispatch "$(cat "$HOME/one")" && touch "$HOME/reported""#]},
            {"capture_input":"retry"}, {"await_file":"retry-ready"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*Use \(.*\) as the result file.*/\1/p' "$HOME/retry")
echo Verified > "$path"
trp report Verified --dispatch "$(cat "$HOME/two")" --file "$path" && touch "$HOME/verified""#]},
            {"state":"done"}, {"await_file":"hold"}
        ]),
        0,
    )?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let profiles: Vec<_> = ["first", "second"]
        .iter()
        .map(|model| {
            call(
                &mut c,
                "cliProfile.create",
                json!({"cli":"claude","name":model,"model":model,"flags":[]}),
            )["id"]
                .clone()
        })
        .collect();
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"replay","roles":[
        {"roleId":"role:rd","count":1,"cliOrder":profiles,"overrides":"","skills":[]}]}}),
    );
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"teamId":team["id"],"name":"Replay"}),
    );
    let signal = |name| fs::write(core.root().join(name), "");
    let pane_now = |c: &mut Client| call(c, "pane.list", json!({}))[0].clone();
    let activity = |c: &mut Client, kind: &str| {
        wait_within(
            ROLE_LAUNCH_TIMEOUT,
            || pane_now(c),
            |p| p["state"]["activity"]["kind"] == kind,
        )
    };
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    fs::write(
        core.root()
            .join(c.project_runs("sample"))
            .join(number)
            .join("task.md"),
        "Repair",
    )?;
    signal("start")?;
    activity(&mut c, "working");
    signal("ready")?;
    let pane = activity(&mut c, "idle");
    signal("issue")?;
    let first = capture(&core, "one").trim().to_owned();
    assert!(capture(&core, "assignment").contains(&first));
    signal("block")?;
    activity(&mut c, "blocked");
    signal("answer")?;
    assert_eq!(capture(&core, "received-answer").trim(), "2");
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || pane_now(&mut c),
        |p| {
            matches!(
                p["state"]["activity"]["kind"].as_str(),
                Some("idle" | "done")
            )
        },
    );
    let switched = c.call(
        "pane.nextLevel",
        json!({"id":pane["id"]}),
        ROLE_LAUNCH_TIMEOUT,
    );
    assert_eq!(capture(&core, "switch").trim(), "/model second");
    assert_eq!(switched["terminal"], pane["terminal"]);
    assert_eq!(switched["currentProfileId"], profiles[1]);
    let data = core.root().join("data");
    let (saved_rev, saved_sequence) = {
        let mut reader = Client::connect(&data);
        reader.handshake("board-reader", None);
        let current = call(
            &mut reader,
            "board.read",
            json!({"sessionId":session["id"],"mode":"summary"}),
        );
        let snapshot = call(&mut reader, "events.resume", json!({}));
        (current["rev"].clone(), snapshot["latest"].clone())
    };
    signal("report")?;
    let retry = capture(&core, "two").trim().to_owned();
    assert!(capture(&core, "retry").contains(&retry));
    signal("retry-ready")?;
    wait_until("Manager accepts the retry", || {
        core.root().join("accepted").is_file()
    });
    assert_eq!(
        call(&mut c, "session.get", json!({"id":session["id"]}))["phase"],
        "executing"
    );

    archive::authorize_abandon(&core, &mut c, &session)?;
    let pr = "https://github.com/team/project/pull/31";
    let sha = git(&core.root().join("repo"), &["rev-parse", "HEAD"]);
    let observe_pr = |state: &str| {
        fs::write(
            core.root().join("prs.json"),
            json!([{"isCrossRepository":false,"number":31,"url":pr,"state":state,"headRefOid":sha.trim()}]).to_string(),
        )
    };
    observe_pr("OPEN")?;
    call(
        &mut c,
        "project.checkHosting",
        json!({"id":manager["projectId"]}),
    );
    signal("deliver")?;
    assert_eq!(
        capture(&core, "delivery-id").trim(),
        pane["worktreeId"].as_str().unwrap()
    );
    assert_eq!(
        call(&mut c, "session.get", json!({"id":session["id"]}))["phase"],
        "delivered"
    );
    observe_pr("MERGED")?;
    signal("archive")?;
    let progress = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || {
            call(&mut c, "worktree.get", json!({"id":pane["worktreeId"]}))["archiveProgress"]
                .clone()
        },
        |p| matches!(p["status"].as_str(), Some("blocked" | "completed")),
    );
    assert_eq!(progress["status"], "completed", "{progress}");

    let board = call(
        &mut c,
        "board.read",
        json!({"mode":"current","sessionId":session["id"]}),
    );
    let events = board["events"].as_array().unwrap();
    let kinds: Vec<_> = events.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "worktreeStarted",
            "itemCreated",
            "dispatchPending",
            "dispatched",
            "blocked",
            "answerSent",
            "unblocked",
            "handoffStarted",
            "handoffCompleted",
            "reported",
            "reworkRequested",
            "dispatchPending",
            "dispatched",
            "reported",
            "reportAccepted",
            "itemClosed",
            "prUpdated",
            "delivered",
            "prUpdated",
            "archived"
        ]
    );
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event["rev"], (index + 1).to_string());
    }
    let attempts: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "dispatched")
        .collect();
    assert_eq!(attempts[0]["dispatchId"], first);
    assert_eq!(attempts[1]["previousDispatchId"], first);
    assert_eq!(attempts[1]["dispatchId"], retry);
    for event in events.iter().filter(|e| e["kind"] == "reported") {
        assert_eq!(event["binding"]["kind"], "exact");
        assert_eq!(event["itemId"], "repair");
    }
    let fact = |kind: &str| events.iter().find(|e| e["kind"] == kind).unwrap();
    assert_eq!(fact("worktreeStarted")["packet"], team["id"]);
    assert_eq!(attempts[0]["inputs"][0]["value"], "Investigate");
    assert_eq!(attempts[1]["inputs"][0]["value"], "Retry");
    assert_eq!(fact("blocked")["detail"], "Allow edit?");
    assert_eq!(fact("answerSent")["inputs"][0]["value"], "Allow edit?");
    assert_eq!(
        fact("answerSent")["outputs"][0]["kind"],
        "conversationEntry"
    );
    assert_eq!(fact("handoffStarted")["inputs"][0]["value"], profiles[0]);
    assert_eq!(fact("handoffCompleted")["outputs"][0]["value"], profiles[1]);
    assert_eq!(fact("reported")["outputs"][0]["value"], "First attempt");
    assert_eq!(
        fact("reworkRequested")["inputs"],
        fact("reported")["outputs"]
    );
    assert_eq!(fact("reworkRequested")["detail"], "Add evidence");
    let verified = events
        .iter()
        .find(|e| e["kind"] == "reported" && e["dispatchId"] == retry)
        .unwrap();
    assert_eq!(verified["outputs"][0]["kind"], "artifactRef");
    assert_eq!(verified["outputs"][1]["value"], "Verified");
    assert_eq!(fact("reportAccepted")["inputs"], verified["outputs"]);
    assert_eq!(fact("delivered")["outputs"][0]["label"], "result.md");
    assert_eq!(fact("archived")["detail"], "merged");
    assert_eq!(board["items"][0]["links"][0]["url"], pr);
    assert_eq!(board["items"][0]["links"][0]["label"], "PR #31 (merged)");
    assert_eq!(board["archiveSummary"]["finalRev"], board["rev"]);

    verify_reconnected_board(&data, &session["id"], &saved_rev, &saved_sequence, &board)?;
    drop(c);
    drop(server);
    verify_archived_retention(&core, &session["id"], &board)
}

fn verify_reconnected_board(
    data: &Path,
    session_id: &Value,
    saved_rev: &Value,
    saved_sequence: &Value,
    board: &Value,
) -> Result<()> {
    let mut reader = Client::connect(data);
    reader.handshake("board-reader", None);
    let delta = call(
        &mut reader,
        "events.resume",
        json!({"lastSequence":saved_sequence}),
    );
    assert_eq!(delta["mode"], "delta");
    let revisions: Vec<_> = delta["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| &record["event"])
        .filter(|e| e["kind"] == "boardChanged" && e["sessionId"] == *session_id)
        .map(|e| e["rev"].clone())
        .collect();
    let mut details = Client::connect(data);
    details.handshake("board-reader", None);
    let gap = call(
        &mut details,
        "board.read",
        json!({"mode":"events","sessionId":session_id, "afterRev":saved_rev,"throughRev":board["rev"]}),
    );
    let events = board["events"].as_array().unwrap();
    let after: usize = saved_rev.as_str().unwrap().parse()?;
    assert_eq!(gap["events"].as_array().unwrap(), &events[after..]);
    assert_eq!(
        revisions,
        events[after..]
            .iter()
            .map(|e| e["rev"].clone())
            .collect::<Vec<_>>()
    );
    Ok(())
}

fn verify_archived_retention(core: &HcSession, session_id: &Value, board: &Value) -> Result<()> {
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.execute(
            "UPDATE archive_records SET record=json_set(record,'$.boardSummary.archivedAt',
         strftime('%Y-%m-%dT%H:%M:%SZ','now','-30 days')) WHERE session=?",
            [session_id.as_str().unwrap()],
        )?,
        1
    );
    drop(db);
    let (_server, mut c) = control(core);
    let retained = call(
        &mut c,
        "board.read",
        json!({"mode":"current","sessionId":session_id}),
    );
    assert_eq!(retained["eventsPruned"], true);
    assert_eq!(retained["events"], json!([]));
    assert_eq!(retained["baselineRev"], board["rev"]);
    assert_eq!(retained["items"], board["items"]);
    for field in ["finalRev", "summary", "roleFinalStates", "keyMilestones"] {
        assert_eq!(
            retained["archiveSummary"][field],
            board["archiveSummary"][field]
        );
    }
    call(&mut c, "session.delete", json!({"id":session_id}));
    assert!(
        c.rpc(
            "board.read",
            json!({"mode":"current","sessionId":session_id})
        )["error"]
            .is_object()
    );
    assert!(c.rpc("archive.get", json!({"id":session_id}))["error"].is_object());
    Ok(())
}

#[test]
fn item_help_describes_each_action_without_a_session() -> Result<()> {
    for action in ["", "create", "upsert", "link", "update", "close"] {
        for flag in ["--help", "-h"] {
            let mut command = Command::new(TRP);
            command.arg("item");
            if !action.is_empty() {
                command.arg(action);
            }
            let output = command.arg(flag).output()?;
            assert!(output.status.success(), "{action} {flag}: {output:?}");
            let text = String::from_utf8(output.stdout)?;
            for part in ["trp item", action, "--op", "--expected-version", "Example"] {
                assert!(text.contains(part), "{text}");
            }
            if !matches!(action, "update" | "close") {
                for flag in ["--url", "--kind", "--provider", "--external-id", "--label"] {
                    assert!(text.contains(flag), "{text}");
                }
            }
        }
    }
    Ok(())
}

fn board_session(
    core: &HcSession,
    client: &mut Client,
    tracker: &str,
    commands: &str,
) -> Result<Value> {
    let manager = setup(client, core, "", json!([]));
    let project = call(client, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    config["hostingUrl"] = json!("https://github.com/team/project.git");
    if !tracker.is_empty() {
        config["trackerUrl"] = json!(tracker);
    }
    call(
        client,
        "project.update",
        json!({"id":project["id"], "config":config}),
    );
    script(
        core,
        "codex",
        json!([
            {"state":"idle"}, {"run":["sh","-c",format!("(set -e\n{commands}\n) > \"$HOME/output\" 2>&1; echo $? > \"$HOME/status.part\"; mv \"$HOME/status.part\" \"$HOME/status\"")]}, {"await_file":"hold"}
        ]),
        0,
    )?;
    let session = client.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"links"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_until("item CLI", || core.root().join("status").exists());
    assert_eq!(
        fs::read_to_string(core.root().join("status"))?.trim(),
        "0",
        "{}",
        fs::read_to_string(core.root().join("output"))?
    );
    Ok(session)
}

#[test]
fn item_cli_infers_links_and_keeps_an_explicit_ticket() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut client) = control(&core);
    let session = board_session(
        &core,
        &mut client,
        "https://linear.app/acme/team/T",
        r#"
trp item create eng-101 --title Links --url https://GitHub.com:443/team/project/pull/47 --op create
trp item upsert eng-101 --url https://docs.example/guide/design --label Notes --op doc
trp item link eng-101 --url https://docs.example/report --op report
trp item link eng-101 --url https://docs.example/other/report --op second-report
trp item create ENG-9 --title Manual --url https://linear.app/acme/issue/ENG-8/slug --op manual
trp item upsert ENG-9 --title Renamed --op rename
trp item create invalid-1x --title Skip --op skip"#,
    )?;
    let board = call(
        &mut client,
        "board.read",
        json!({"sessionId":session["id"],"mode":"current"}),
    );
    let item = &board["items"][0];
    assert_eq!(item["version"], 4);
    assert_eq!(
        item["links"],
        json!([
            {"kind":"pr","provider":"github.com","url":"https://github.com/team/project/pull/47","externalId":"#47","label":"PR #47"},
            {"kind":"ticket","provider":"linear.app","url":"https://linear.app/acme/issue/ENG-101","externalId":"ENG-101","label":"ENG-101"},
            {"kind":"doc","provider":"docs.example","url":"https://docs.example/guide/design","externalId":"design","label":"Notes"},
            {"kind":"doc","provider":"docs.example","url":"https://docs.example/report","externalId":"report","label":"report"},
            {"kind":"doc","provider":"docs.example","url":"https://docs.example/other/report","externalId":"report","label":"report"}
        ])
    );
    let manual = &board["items"][1]["links"];
    assert_eq!(manual.as_array().unwrap().len(), 1);
    assert_eq!(manual[0]["externalId"], "ENG-8");
    assert_eq!(board["items"][2]["links"], json!([]));
    Ok(())
}

#[test]
fn item_tracker_only_uses_recognized_paths_and_matching_ids() -> Result<()> {
    for (tracker, expected) in [
        (
            "https://example.atlassian.net/projects/A1",
            ["https://example.atlassian.net/browse/A1-2", ""],
        ),
        (
            "https://github.com/team/project/issues/",
            ["", "https://github.com/team/project/issues/42"],
        ),
        (
            "https://gitlab.example/group/project/-/issues",
            ["", "https://gitlab.example/group/project/-/issues/42"],
        ),
        ("https://tracker.example/random", ["", ""]),
        ("", ["", ""]),
    ] {
        let core = HcSession::start()?;
        install(&core)?;
        let (_server, mut client) = control(&core);
        let session = board_session(
            &core,
            &mut client,
            tracker,
            r#"
trp item upsert a1-2 --title Jira --op one
trp item create '#42' --title Issue --op two"#,
        )?;
        let board = call(
            &mut client,
            "board.read",
            json!({"sessionId":session["id"],"mode":"current"}),
        );
        for (i, url) in expected.iter().enumerate() {
            let links = &board["items"][i]["links"];
            if url.is_empty() {
                assert_eq!(*links, json!([]), "{tracker}");
            } else {
                assert_eq!(links[0]["url"], *url);
                assert_eq!(links[0]["kind"], "ticket");
            }
        }
    }
    Ok(())
}

#[test]
fn board_link_rpc_checks_ownership_versions_and_archive_before_writing() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut client) = control(&core);
    let session = board_session(
        &core,
        &mut client,
        "https://linear.app/team",
        "trp item create task --title Links --op create",
    )?;
    let current = |c: &mut Client| {
        call(
            c,
            "board.read",
            json!({"sessionId":session["id"],"mode":"current"}),
        )
    };
    let input = |url: &str, version: u32| json!({"sessionId":session["id"],"itemId":"task","url":url,"expectedVersion":version});
    let url = "https://github.com/team/project/pull/19";
    let linked = call(&mut client, "board.linkItem", input(url, 1));
    assert_eq!(linked["version"], 2);
    assert_eq!(linked["links"][0]["label"], "PR #19");
    let before = current(&mut client);
    assert_eq!(before["items"][0], linked);
    let mut custom = input("https://docs.example/other", 2);
    custom["kind"] = json!("ticket");
    for (method, request) in [
        ("board.linkItem", input(url, 1)),
        ("board.unlinkItem", input(url, 1)),
        (
            "board.linkItem",
            input("https://github.com/team/project2/pull/19", 2),
        ),
        (
            "board.linkItem",
            input("https://tracker.example/browse/ABC-1", 2),
        ),
        ("board.linkItem", custom),
        ("board.linkItem", input("http://docs.example/file", 2)),
        ("board.linkItem", input("https://[::1]/file", 2)),
        ("board.unlinkItem", input("https://localhost/file", 2)),
        ("board.unlinkItem", input("https://docs.example/missing", 2)),
    ] {
        let error = client.rpc(method, request);
        assert_eq!(error["error"]["code"], -32602, "{error}");
    }
    assert_eq!(current(&mut client), before);
    let removed = call(
        &mut client,
        "board.unlinkItem",
        input("https://GitHub.com:443/team/project/temp/../pull/19", 2),
    );
    assert_eq!(removed["links"], json!([]));
    assert_eq!(removed["version"], 3);
    let board = current(&mut client);
    assert_eq!(board["items"][0], removed);
    assert_eq!(board["events"][2]["kind"], "itemUpdated");
    let manager = call(
        &mut client,
        "manager.get",
        json!({"id":session["managerId"]}),
    );
    delivery::set_hosting(
        &mut client,
        &manager["projectId"],
        "git@gitlab.example:team/sub/repo.git",
    );
    let mr = "https://gitlab.example/team/sub/repo/-/merge_requests/9";
    let mut request = input(mr, 3);
    request["provider"] = json!("gitlab");
    let linked = call(&mut client, "board.linkItem", request);
    assert_eq!(
        linked["links"][0],
        json!({"url":mr,"kind":"pr","externalId":"#9","provider":"gitlab","label":"MR #9"})
    );
    call(&mut client, "session.archive", json!({"id":session["id"]}));
    assert_eq!(
        client.rpc("board.linkItem", input(mr, 4))["error"]["code"],
        -32602
    );
    Ok(())
}

#[test]
fn exact_report_links_the_project_mr_once() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    script(
        &core,
        "codex",
        json!([
            {"state":"idle"},{"await_file":"start"},
            {"run":["sh","-ec",r#"trp item create task --title Review --op create
        trp agent prompt rd Implement --item task > "$HOME/dispatch" && touch "$HOME/issued""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    script(
        &core,
        "claude",
        json!([
            {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"state":"idle"},{"capture_input":"assigned"},{"await_file":"issued"},
            {"run":["sh","-ec",r#"trp report 'MR: https://gitlab.example/team/sub/repo/-/merge_requests/8 https://gitlab.example/team/sub/repo/-/merge_requests/8 https://gitlab.example/team/sub/repo/fork/-/merge_requests/9 https://gitlab.example/team/sub/repo/-/merge_requests/12/diffs' --dispatch "$(cat "$HOME/dispatch")" && touch "$HOME/reported""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut client) = control(&core);
    let (session, _) = start_claude_fixture(&mut client, &core, &core, "role:rd", json!([]))?;
    wait_until("role task", || core.root().join("task").exists());
    let manager = call(
        &mut client,
        "manager.get",
        json!({"id":session["managerId"]}),
    );
    delivery::set_hosting(
        &mut client,
        &manager["projectId"],
        "git@gitlab.example:team/sub/repo.git",
    );
    fs::write(core.root().join("start"), "")?;
    wait_until("MR report", || core.root().join("reported").exists());
    let board = call(
        &mut client,
        "board.read",
        json!({"sessionId":session["id"],"mode":"current"}),
    );
    let item = &board["items"][0];
    assert_eq!(item["version"], 3);
    assert_eq!(item["links"].as_array().unwrap().len(), 1);
    assert_eq!(item["links"][0]["label"], "MR #8");
    Ok(())
}

#[test]
fn item_help_anywhere_precedes_option_validation() -> Result<()> {
    for action in ["create", "upsert", "link", "update", "close"] {
        for flag in ["--help", "-h"] {
            for args in [
                ["ABC-1", "--title", "Foo", flag],
                ["ABC-1", flag, "--op", "op"],
            ] {
                let output = Command::new(TRP)
                    .args(["item", action])
                    .args(args)
                    .output()?;
                let help = String::from_utf8(output.stdout)?;
                assert!(
                    output.status.success() && help.contains(&format!("trp item {action} ITEM")),
                    "trp item {action} {args:?} must prioritize help"
                );
                assert!(
                    help.lines().all(|s| s.trim_end() == s),
                    "Help lines must have no trailing spaces"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn board_unlink_after_project_change_broadcasts_both_edits() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = board_session(
        &core,
        &mut c,
        "https://linear.app/acme",
        "trp item create task --title Links --op create",
    )?;
    let mut reader = Client::connect(&core.root().join("data"));
    reader.handshake("board-links", None);
    call(&mut reader, "events.resume", json!({}));
    let expect_change = |rev: &str, kind: &str| {
        let deadline = std::time::Instant::now() + support::RPC_TIMEOUT;
        loop {
            let record = reader.receive_with_timeout(
                deadline.saturating_duration_since(std::time::Instant::now()),
            );
            let event = &record["params"]["record"]["event"];
            if event["kind"] == "boardChanged" && event["sessionId"] == session["id"] {
                assert_eq!(
                    event["rev"], rev,
                    "Link and unlink must each broadcast the committed version once"
                );
                assert_eq!(event["summary"]["latestKind"], kind);
                break;
            }
        }
    };
    let input = |url: &str| json!({"sessionId":session["id"],"itemId":"task","url":url});
    let pr = "https://github.com/team/project/pull/42";
    let ticket = "https://linear.app/acme/issue/ENG-42";
    for (url, rev) in [(pr, "2"), (ticket, "3")] {
        call(&mut c, "board.linkItem", input(url));
        expect_change(rev, "itemLinked");
    }
    let manager = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    config["hostingUrl"] = json!("https://github.com/team/new");
    config["trackerUrl"] = json!("https://jira.example/browse");
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"], "config":config}),
    );
    for (url, rev, remaining) in [(pr, "4", 1), (ticket, "5", 0)] {
        let response = c.rpc("board.unlinkItem", input(url));
        assert_eq!(
            response["result"]["links"].as_array().map(Vec::len),
            Some(remaining),
            "After Project changes board.unlinkItem must remove existing links by normalized URL {url}, got {response}"
        );
        expect_change(rev, "itemUpdated");
    }
    let doc = "https://docs.example/report";
    call(&mut c, "board.linkItem", input(doc));
    call(&mut c, "session.archive", json!({"id":session["id"]}));
    assert_eq!(
        c.rpc("board.unlinkItem", input(doc))["error"]["code"],
        -32602,
        "Reject unlink after archival"
    );
    Ok(())
}

#[test]
fn board_link_pr_repository_aliases_share_one_link() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = board_session(
        &core,
        &mut c,
        "",
        "trp item create task --title Links --op create",
    )?;
    let input = |repo: &str, suffix: &str| json!({"sessionId":session["id"],"itemId":"task","url":format!("https://github.com/{repo}/pull/42{suffix}")});
    for (repo, tail) in [
        ("team/project", ""),
        ("Team/Project", "/"),
        ("TEAM/project", ""),
    ] {
        let result = c.rpc("board.linkItem", input(repo, tail));
        assert_eq!(
            result["result"]["links"].as_array().map(Vec::len),
            Some(1),
            "Match repository paths and deduplicate PRs ignoring ASCII case and trailing slashes, got {result}"
        );
    }
    assert_eq!(
        c.rpc("board.linkItem", input("team/project-other", ""))["error"]["code"],
        -32602
    );
    assert_eq!(
        call(&mut c, "board.unlinkItem", input("team/project", "/"))["links"],
        json!([])
    );
    Ok(())
}

#[test]
fn issues_tracker_distinguishes_project_docs_and_tickets() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = board_session(
        &core,
        &mut c,
        "https://github.com/team/project/issues",
        r#"
trp item create 42 --title Links --url https://github.com/team/project/blob/main/docs/spec.md --op create
trp item create manual --title Issue --url https://github.com/team/project/issues/42 --op manual
trp item link manual --url https://github.com/team/project/issues-other/42 --op sibling
trp item link manual --url https://github.com/team/other/issues/42 --op other
trp item link manual --url https://github.com/team/other/issues/43 --kind ticket --op explicit"#,
    )?;
    let board = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"],"mode":"current"}),
    );
    let links = &board["items"][0]["links"];
    assert_eq!(
        links[0]["kind"], "doc",
        "Treat same-origin code pages as documents. Check trackerUrl path boundaries."
    );
    assert_eq!(links[1]["kind"], "ticket");
    assert_eq!(links[1]["url"], "https://github.com/team/project/issues/42");
    let manual = &board["items"][1]["links"];
    assert_eq!(manual[0]["kind"], "ticket");
    assert_eq!(manual[1]["kind"], "doc");
    assert_eq!(manual[2]["kind"], "doc");
    assert_eq!(manual[3]["kind"], "ticket");
    Ok(())
}

#[test]
fn jira_browse_preserves_its_context_and_skips_zero() -> Result<()> {
    for prefix in ["", "/jira"] {
        let core = HcSession::start()?;
        install(&core)?;
        let (_server, mut c) = control(&core);
        let tracker = format!("https://tracker.example{prefix}/browse");
        let session = board_session(
            &core,
            &mut c,
            &tracker,
            r#"
trp item create eng-42 --title Jira --op valid
trp item upsert ENG-0 --title Zero --op invalid"#,
        )?;
        let board = call(
            &mut c,
            "board.read",
            json!({"sessionId":session["id"],"mode":"current"}),
        );
        assert_eq!(
            board["items"][0]["links"][0]["url"],
            format!("{tracker}/ENG-42"),
            "Preserve Jira browse context path"
        );
        assert_eq!(
            board["items"][1]["links"],
            json!([]),
            "Issue number must be positive"
        );
    }
    Ok(())
}

#[test]
fn tracker_skips_non_jira_projects_and_issue_zero() -> Result<()> {
    for (tracker, ids) in [
        (
            "https://github.com/orgs/team/projects/APP",
            ["APP-1", "app-2"],
        ),
        ("https://github.com/team/project/issues", ["0", "#0"]),
        ("https://gitlab.example/team/project/-/issues", ["#0", "00"]),
    ] {
        let core = HcSession::start()?;
        install(&core)?;
        let (_server, mut c) = control(&core);
        let session = board_session(
            &core,
            &mut c,
            tracker,
            &format!(
                "trp item create '{}' --title First --op a\ntrp item upsert '{}' --title Second --op b",
                ids[0], ids[1]
            ),
        )?;
        let board = call(
            &mut c,
            "board.read",
            json!({"sessionId":session["id"],"mode":"current"}),
        );
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(
                board["items"][i]["links"],
                json!([]),
                "Only link Jira Projects or positive issue numbers. Check {tracker} and {id}."
            );
        }
    }
    Ok(())
}
