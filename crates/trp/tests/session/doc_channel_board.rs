use super::*;
use std::process::{Output, Stdio};

#[path = "repo_config_export.rs"]
mod repo_config_export;

const WIDGET: &str = "-quality";

struct ManagerCli<'a> {
    machine: &'a HcSession,
    env: [(&'static str, String); 3],
}

impl<'a> ManagerCli<'a> {
    fn new(machine: &'a HcSession, control: &HcSession, session: &Value) -> Result<Self> {
        let db = rusqlite::Connection::open(control.root().join("data/state.sqlite3"))?;
        let short = session["managerShortId"].as_str().unwrap();
        let env = db.query_row(
            "SELECT control_id, token FROM doc_routes WHERE short=? AND token IS NOT NULL",
            [short],
            |r| {
                Ok([
                    ("TROUPE_PANE", short.to_owned()),
                    ("TROUPE_CONTROL_ID", r.get(0)?),
                    ("TROUPE_TOKEN", r.get(1)?),
                ])
            },
        )?;
        Ok(Self { machine, env })
    }

    fn run(&self, args: &[&str], input: Option<&Value>) -> Result<Output> {
        let mut child = self
            .machine
            .command(TRP)
            .args(args)
            .envs(self.env.clone())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(value) = input {
            serde_json::to_writer(child.stdin.take().unwrap(), value)?;
        }
        Ok(child.wait_with_output()?)
    }

    fn json(&self, args: &[&str], input: Option<&Value>) -> Result<Value> {
        let out = self.run(args, input)?;
        anyhow::ensure!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    }

    fn error(&self, args: &[&str], input: Option<&Value>) -> Result<String> {
        let out = self.run(args, input)?;
        anyhow::ensure!(!out.status.success(), "{args:?}: unexpectedly succeeded");
        Ok(String::from_utf8(out.stderr)?)
    }
}

fn widget(script: &str) -> Value {
    json!({"id":WIDGET, "title":"Commit count", "modes":["kpi"], "collector":{
        "command":"/bin/sh", "args":[script], "workingMode":"L2", "envAllowlist":[]
    }})
}

#[test]
fn remote_manager_refreshes_hosting_metrics_before_the_project_board_is_opened() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _link = local.add_remote("manager", &remote)?;
    install(&remote)?;
    let bin = remote.root().join("bin");
    hosting_fixture::install(&bin, "gh")?;
    fs::write(bin.join("runs.json"), "[]")?;
    fs::write(bin.join("merged.json"), "[]")?;
    fs::write(
        bin.join("counts.json"),
        r#"{"data":{"repository":{"pullRequests":{"totalCount":8},"issues":{"totalCount":2}}}}"#,
    )?;
    let (_server, mut client) = control(&local);
    let manager = setup(&mut client, &remote, "", json!([]));
    let project = &manager["projectId"];
    let mut config = call(&mut client, "project.get", json!({"id":project}))["config"].clone();
    config["hostingUrl"] = json!("https://github.com/acme/repo");
    call(
        &mut client,
        "project.update",
        json!({"id":project, "config":config}),
    );
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Hosting","managerId":manager["id"]}),
    );
    let cli = ManagerCli::new(&remote, &local, &draft)?;
    let cadence = "builtin:pr-cadence";
    let observed = call(
        &mut client,
        "projectBoard.get",
        json!({"projectId":project,"observeOnly":true}),
    );
    assert!(observed["snapshots"].get(cadence).is_none());
    let assets = cli.json(&["widget", "list"], None)?;
    assert_eq!(
        assets["widgets"],
        cli.json(&["project", "get"], None)?["widgets"]
    );
    assert!(
        assets["widgets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["id"] == cadence)
    );
    let widget = || cli.json(&["widget", "get", cadence], None);
    assert!(widget()?["snapshot"].is_null());
    assert!(!bin.join("hosting-calls").exists());
    assert_eq!(
        cli.json(&["widget", "refresh", cadence], None)?["status"],
        "scheduled"
    );
    let sampled = wait_within(
        std::time::Duration::from_secs(20),
        || widget().unwrap(),
        |result| result["snapshot"]["kpi"]["headline"] == "8",
    );
    let board = call(
        &mut client,
        "projectBoard.get",
        json!({"projectId":project}),
    );
    assert_eq!(board["snapshots"][cadence], sampled["snapshot"]);
    Ok(())
}

#[test]
fn remote_manager_imports_a_local_template_and_exports_it_again() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _link = local.add_remote("manager", &remote)?;
    install(&remote)?;
    role_repo(
        &remote,
        &[(
            "checks.sh",
            r#"echo '{"status":"ok","kpi":{"headline":"Imported"}}'"#,
        )],
    )?;
    let (_server, mut client) = control(&local);
    let manager = setup(&mut client, &remote, "", json!([]));
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Templates","managerId":manager["id"]}),
    );
    let cli = ManagerCli::new(&remote, &local, &draft)?;
    let mut spec = widget("checks.sh");
    spec["collector"]["command"] = json!("sh");
    let mut template = json!({"schemaVersion":1,"widgets":[spec]});
    let file = remote.root().join("template.json");
    fs::write(&file, serde_json::to_vec(&template)?)?;
    let import = |revision: &str, overwrite: bool| {
        let mut args = vec![
            "widget",
            "import",
            "--file",
            "template.json",
            "--expected-revision",
            revision,
        ];
        if overwrite {
            args.push("--overwrite");
        }
        cli.json(&args, None)
    };
    let imported = import("0", false)?;
    assert_eq!(imported["revision"], 1);
    let actual = cli.json(&["widget", "get", WIDGET], None)?;
    assert_eq!(actual["approval"]["status"], "PendingApproval");
    assert_eq!(actual["approval"]["sessionId"], draft["id"]);
    assert!(actual["snapshot"].is_null());
    let single = cli.json(&["widget", "export", "--widget", WIDGET], None)?;
    assert_eq!(single, template);
    let full = cli.json(&["widget", "export"], None)?;
    assert_eq!(full["schemaVersion"], 1);
    assert_eq!(full["widgets"], template["widgets"]);
    assert!(full["layout"].is_array());

    template["widgets"][0]["title"] = json!("Updated quality");
    fs::write(file, serde_json::to_vec(&template)?)?;
    let stale = import("0", true).unwrap_err().to_string();
    assert!(stale.contains(r#""currentRevision":1"#), "{stale}");
    let skipped = import("1", false)?;
    assert_eq!(
        cli.json(&["widget", "get", WIDGET], None)?["definition"]["title"],
        "Commit count"
    );
    let revision = skipped["revision"].as_u64().unwrap().to_string();
    import(&revision, true)?;
    assert_eq!(
        cli.json(&["widget", "export", "--widget", WIDGET], None)?,
        template
    );
    let widget = cli.json(&["widget", "get", WIDGET], None)?;
    let fingerprint = &widget["approval"]["fingerprint"];
    call(
        &mut client,
        "projectBoard.decideApproval",
        json!({
            "projectId":manager["projectId"],"expectedRevision":widget["revision"],
            "widgetId":WIDGET,"fingerprint":fingerprint,"approve":true
        }),
    );
    let sample = receipt(&mut client, &draft, fingerprint, "collected");
    assert_eq!(sample["summary"]["headline"], "Imported");
    Ok(())
}

#[test]
fn remote_manager_controls_its_project_and_widget_layout_in_a_draft() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _link = local.add_remote("manager", &remote)?;
    install(&remote)?;
    let (_server, mut client) = control(&local);
    let manager = setup(&mut client, &remote, "", json!([]));
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Board","managerId":manager["id"]}),
    );
    assert!(draft["worktreeId"].is_null());
    let cli = ManagerCli::new(&remote, &local, &draft)?;
    let project = cli.json(&["project", "get"], None)?;
    assert_eq!(project["project"]["id"], manager["projectId"]);
    assert_eq!(project["managerId"], manager["id"]);
    let team_id = &manager["config"]["defaultTeamId"];
    let initial_team = project["teams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|team| team["id"] == *team_id)
        .unwrap();
    assert!(
        !initial_team["config"]["roles"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        project["roles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == "role:rd")
    );
    assert!(
        project["cliProfiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == manager["config"]["cliOrder"][0])
    );
    assert_eq!(project["revision"], 0);
    let schema = cli.json(&["widget", "schema"], None)?;
    assert!(schema["schema"].is_object());
    for mode in ["kpi", "progress", "line", "bar", "table", "heatmap"] {
        assert!(schema["examples"][mode].is_object(), "{mode}: {schema}");
    }
    let builtin = "builtin:module-heatmap";
    assert_eq!(
        cli.json(&["widget", "list"], None)?["widgets"],
        project["widgets"]
    );
    assert_eq!(
        cli.json(&["widget", "get", builtin], None)?["widget"]["id"],
        builtin
    );
    assert!(
        cli.error(&["project", "set-branch", "release"], None)?
            .contains("--expected-revision")
    );
    cli.json(
        &[
            "project",
            "set-branch",
            "release",
            "--expected-revision",
            "0",
        ],
        None,
    )?;
    assert_eq!(
        cli.json(&["project", "get"], None)?["project"]["config"]["integrationBranch"],
        "release"
    );
    let stale = cli.error(
        &["project", "set-branch", "other", "--expected-revision", "0"],
        None,
    )?;
    assert!(stale.contains(r#""currentRevision":1"#), "{stale}");
    fs::write(remote.root().join("roles.json"), "[]")?;
    cli.json(
        &[
            "project",
            "set-team",
            "--json",
            "roles.json",
            "--expected-revision",
            "1",
        ],
        None,
    )?;
    let edited = call(&mut client, "manager.get", json!({"id":manager["id"]}));
    assert_eq!(edited["config"]["defaultTeamId"], *team_id);
    let team = call(&mut client, "team.get", json!({"id":team_id}));
    assert_eq!(team["projectId"], manager["projectId"]);
    assert_eq!(team["config"]["roles"], json!([]));
    assert!(
        cli.error(
            &["widget", "delete", builtin, "--expected-revision", "2"],
            None
        )?
        .contains("custom")
    );
    for (key, invalid) in [
        ("widget.modes[0]", json!({"modes":["unknown"]})),
        ("widget.autoRefresh", json!({"autoRefresh":true})),
        ("widget.placement.w", json!({"placement":{"w":5,"h":1}})),
    ] {
        let mut spec = widget("checks.sh");
        spec.as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        let error = cli.error(
            &[
                "widget",
                "upsert",
                "--pin",
                "--json",
                "-",
                "--expected-revision",
                "2",
            ],
            Some(&spec),
        )?;
        assert!(error.contains(key), "{error}");
    }
    let mut spec = widget("checks.sh");
    spec["placement"] = json!({"w":2,"h":1});
    let pending = cli.json(
        &[
            "widget",
            "upsert",
            "--expected-revision",
            "2",
            "--pin",
            "--json",
            "-",
        ],
        Some(&spec),
    )?;
    assert_eq!(pending["status"], "pending_approval");
    assert_eq!(pending["sessionId"], draft["id"]);
    let placed = cli.json(&["widget", "get", WIDGET], None)?;
    assert_eq!(
        placed["placement"],
        json!({"widgetId":WIDGET,"mode":"kpi","x":0,"y":2,"w":2,"h":1})
    );
    let layout = json!([{"widgetId":WIDGET,"mode":"kpi","x":1,"y":3,"w":2,"h":1}]);
    let mut invalid = layout.clone();
    invalid[0]["w"] = json!(5);
    let bad = cli.error(
        &[
            "widget",
            "layout",
            "--json",
            "-",
            "--expected-revision",
            "3",
        ],
        Some(&invalid),
    )?;
    assert!(bad.contains("layout[0].w"), "{bad}");
    cli.json(
        &[
            "widget",
            "layout",
            "--json",
            "-",
            "--expected-revision",
            "3",
        ],
        Some(&layout),
    )?;
    assert_eq!(cli.json(&["widget", "list"], None)?["layout"], layout);
    let refresh = cli.json(&["widget", "refresh", WIDGET], None)?;
    assert_eq!(refresh["status"], "pending_approval");
    cli.json(&["widget", "refresh"], None)?;
    cli.json(
        &["widget", "delete", WIDGET, "--expected-revision", "4"],
        None,
    )?;
    let after = cli.json(&["widget", "list"], None)?;
    assert_eq!(after["revision"], 5);
    assert!(
        !after["widgets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["id"] == WIDGET)
    );
    Ok(())
}

fn receipt(client: &mut Client, draft: &Value, fingerprint: &Value, status: &str) -> Value {
    let find = |entries: &[Value]| {
        entries
            .iter()
            .map(|entry| &entry["content"])
            .filter(|content| content["kind"] == "forwarded")
            .filter_map(|content| serde_json::from_str::<Value>(content["text"].as_str()?).ok())
            .find(|message| message["fingerprint"] == *fingerprint && message["status"] == status)
    };
    let entries = history_until(client, draft, |entries| find(entries).is_some());
    find(&entries).unwrap()
}

#[test]
fn remote_draft_manager_receives_decisions_and_first_sample_diagnostics() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _link = local.add_remote("collector", &remote)?;
    install(&remote)?;
    let repo = role_repo(
        &remote,
        &[
            (
                "good.sh",
                "touch ran; printf '%s' '{\"status\":\"ok\",\"kpi\":{\"headline\":\"12\"}}'",
            ),
            (
                "bad.sh",
                "printf '%s' 'no headline' >&2; printf '%s' '{\"status\":\"ok\",\"kpi\":{}}'",
            ),
            ("declined.sh", "touch declined"),
        ],
    )?;
    let (_server, mut client) = control(&local);
    let manager = setup(&mut client, &remote, "", json!([]));
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Approval","managerId":manager["id"]}),
    );
    let cli = ManagerCli::new(&remote, &local, &draft)?;
    let project = &manager["projectId"];
    for (n, (script, approve, expected)) in [
        ("good.sh", true, "collected"),
        ("bad.sh", true, "failed"),
        ("declined.sh", false, "rejected"),
    ]
    .into_iter()
    .enumerate()
    {
        let pending = cli.json(
            &[
                "widget",
                "upsert",
                "--json",
                "-",
                "--expected-revision",
                &n.to_string(),
                "--pin",
            ],
            Some(&widget(script)),
        )?;
        assert_eq!(pending["status"], "pending_approval");
        assert!(pending["approvalId"].is_string());
        assert!(pending["commandPreview"].as_str().unwrap().contains(script));
        assert_eq!(pending["fingerprint"].as_str().unwrap().len(), 64);
        let board = call(
            &mut client,
            "projectBoard.get",
            json!({"projectId":project}),
        );
        let approval = &board["approvals"][0];
        assert_eq!(approval["sessionId"], draft["id"]);
        assert_eq!(approval["status"], "PendingApproval");
        assert_eq!(approval["fingerprint"], pending["fingerprint"]);
        if n == 0 {
            assert!(!repo.join("ran").exists());
        }
        call(
            &mut client,
            "projectBoard.decideApproval",
            json!({"projectId":project,"expectedRevision":board["revision"],"widgetId":WIDGET,"fingerprint":approval["fingerprint"],"approve":approve}),
        );
        let received = receipt(&mut client, &draft, &pending["fingerprint"], expected);
        assert_eq!(received["widgetId"], WIDGET);
        match expected {
            "collected" => {
                assert_eq!(received["summary"]["headline"], "12");
                assert!(repo.join("ran").exists());
            }
            "failed" => {
                let diagnostic = &received["diagnostic"];
                assert_eq!(diagnostic["kind"], "schema_mismatch");
                assert_eq!(diagnostic["exitCode"], 0);
                assert_eq!(diagnostic["stderrTail"], "no headline");
                assert!(diagnostic["missingFields"].to_string().contains("headline"));
                let current = cli.json(&["widget", "get", WIDGET], None)?;
                assert_eq!(current["diagnostic"], *diagnostic);
            }
            _ => assert!(!repo.join("declined").exists()),
        }
    }
    let pending = cli.json(
        &[
            "widget",
            "upsert",
            "--json",
            "-",
            "--expected-revision",
            "3",
        ],
        Some(&widget("archived.sh")),
    )?;
    let archived = call(&mut client, "session.archive", json!({"id":draft["id"]}));
    assert_eq!(archived["phase"], "archived");
    let entries = history(&mut client, &archived, 0);
    let decided = call(
        &mut client,
        "projectBoard.decideApproval",
        json!({
            "projectId":project, "expectedRevision":pending["revision"], "widgetId":WIDGET,
            "fingerprint":pending["fingerprint"], "approve":false
        }),
    );
    assert_eq!(decided["approvals"][0]["status"], "Rejected");
    assert_eq!(history(&mut client, &archived, 0), entries);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let queued: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM manager_queue WHERE session=?1 AND instr(message,?2)>0)",
        rusqlite::params![draft["id"].as_str(), pending["fingerprint"].as_str()],
        |row| row.get(0),
    )?;
    assert!(!queued);
    Ok(())
}

#[test]
fn sessions_sharing_a_pending_fingerprint_each_receive_one_first_sample() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(
        &core,
        &[(
            "checks.sh",
            r#"echo '{"status":"ok","kpi":{"headline":"Shared"}}'"#,
        )],
    )?;
    let (_server, mut client) = control(&core);
    let manager = setup(&mut client, &core, "", json!([]));
    let mut create = |name| {
        call(
            &mut client,
            "session.create",
            json!({"name":name,"managerId":manager["id"]}),
        )
    };
    let first = create("First");
    let second = create("Second");
    let cli_a = ManagerCli::new(&core, &core, &first)?;
    let cli_b = ManagerCli::new(&core, &core, &second)?;
    let register = |cli: &ManagerCli, revision: &str, script: &str| {
        cli.json(
            &[
                "widget",
                "upsert",
                "--json",
                "-",
                "--expected-revision",
                revision,
            ],
            Some(&widget(script)),
        )
    };
    let initial = register(&cli_a, "0", "checks.sh")?;
    let joined = register(&cli_b, "1", "checks.sh")?;
    let repeated = register(&cli_b, "2", "checks.sh")?;
    assert_eq!(initial["fingerprint"], joined["fingerprint"]);
    assert_eq!(joined["status"], "pending_approval");
    let current = cli_a.json(&["widget", "get", WIDGET], None)?;
    assert_eq!(current["approval"]["sessionId"], first["id"]);
    assert_eq!(
        current["approval"]["relatedSessionIds"],
        json!([second["id"]])
    );
    call(
        &mut client,
        "projectBoard.decideApproval",
        json!({
            "projectId":manager["projectId"],"expectedRevision":repeated["revision"],"widgetId":WIDGET,
            "fingerprint":initial["fingerprint"],"approve":true
        }),
    );
    for session in [&first, &second] {
        let sample = receipt(&mut client, session, &initial["fingerprint"], "collected");
        assert_eq!(sample["summary"]["headline"], "Shared");
        let entries = history(&mut client, session, 0);
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry["content"]["kind"] == "forwarded")
                .count(),
            1
        );
    }
    let changed = register(&cli_b, "3", "replacement.sh")?;
    assert_ne!(changed["fingerprint"], initial["fingerprint"]);
    let current = cli_b.json(&["widget", "get", WIDGET], None)?;
    assert_eq!(current["approval"]["sessionId"], second["id"]);
    assert!(current["approval"].get("relatedSessionIds").is_none());
    register(&cli_a, "4", "replacement.sh")?;
    let final_spec = register(&cli_b, "5", "final.sh")?;
    for session in [&first, &second] {
        let outdated = receipt(&mut client, session, &changed["fingerprint"], "failed");
        assert_eq!(outdated["diagnostic"]["kind"], "superseded");
    }
    let joined = register(&cli_a, "6", "final.sh")?;
    call(
        &mut client,
        "projectBoard.decideApproval",
        json!({
            "projectId":manager["projectId"],"expectedRevision":joined["revision"],"widgetId":WIDGET,
            "fingerprint":final_spec["fingerprint"],"approve":false
        }),
    );
    for session in [&first, &second] {
        assert_eq!(
            receipt(&mut client, session, &final_spec["fingerprint"], "rejected")["widgetId"],
            WIDGET
        );
    }
    Ok(())
}

#[test]
fn interrupted_approved_l2_first_collection_resumes_without_opening_the_board() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            "checks.sh",
            r#"touch started
while test -f hold; do sleep 0.05; done
echo '{"status":"ok","kpi":{"headline":"Recovered"}}'"#,
        )],
    )?;
    fs::write(repo.join("hold"), "")?;
    let (server, mut client) = control(&core);
    let manager = setup(&mut client, &core, "", json!([]));
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Recovery","managerId":manager["id"]}),
    );
    let cli = ManagerCli::new(&core, &core, &draft)?;
    let pending = cli.json(
        &[
            "widget",
            "upsert",
            "--json",
            "-",
            "--expected-revision",
            "0",
        ],
        Some(&widget("checks.sh")),
    )?;
    call(
        &mut client,
        "projectBoard.decideApproval",
        json!({
            "projectId":manager["projectId"], "expectedRevision":pending["revision"], "widgetId":WIDGET,
            "fingerprint":pending["fingerprint"], "approve":true
        }),
    );
    wait_for(|| json!(repo.join("started").exists()), |v| v == true);
    drop(client);
    drop(server);
    fs::remove_file(repo.join("hold"))?;
    let (_server, mut client) = control(&core);
    let first = receipt(&mut client, &draft, &pending["fingerprint"], "collected");
    assert_eq!(first["summary"]["headline"], "Recovered");
    let mut watch = Client::connect(&core.root().join("data"));
    watch.handshake("recovery-observer", None);
    call(&mut watch, "events.resume", json!({}));
    call(
        &mut client,
        "projectBoard.refreshWidget",
        json!({"projectId":manager["projectId"],"widgetId":WIDGET}),
    );
    loop {
        let pushed = watch.receive_with_timeout(std::time::Duration::from_secs(10));
        let event = &pushed["params"]["record"]["event"];
        if event["kind"] == "projectWidgetSnapshotChanged" && event["widgetId"] == WIDGET {
            break;
        }
    }
    let entries = history_until(&mut client, &draft, |_| true);
    let copies = entries
        .iter()
        .filter(|entry| {
            entry["content"]["text"]
                .as_str()
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                == Some(first.clone())
        })
        .count();
    assert_eq!(copies, 1);
    Ok(())
}

#[test]
fn replacing_an_approved_running_collector_reports_its_superseded_first_sample() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(
        &core,
        &[(
            "first.sh",
            r#"touch started
while test -f hold; do sleep 0.05; done
echo '{"status":"ok","kpi":{"headline":"Old"}}'"#,
        )],
    )?;
    fs::write(repo.join("hold"), "")?;
    let (_server, mut client) = control(&core);
    let manager = setup(&mut client, &core, "", json!([]));
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Superseded","managerId":manager["id"]}),
    );
    let cli = ManagerCli::new(&core, &core, &draft)?;
    let first = cli.json(
        &[
            "widget",
            "upsert",
            "--json",
            "-",
            "--expected-revision",
            "0",
        ],
        Some(&widget("first.sh")),
    )?;
    call(
        &mut client,
        "projectBoard.decideApproval",
        json!({
            "projectId":manager["projectId"], "expectedRevision":first["revision"], "widgetId":WIDGET,
            "fingerprint":first["fingerprint"], "approve":true
        }),
    );
    wait_for(|| json!(repo.join("started").exists()), |v| v == true);
    let second = cli.json(
        &[
            "widget",
            "upsert",
            "--json",
            "-",
            "--expected-revision",
            "1",
        ],
        Some(&widget("replacement.sh")),
    )?;
    fs::remove_file(repo.join("hold"))?;
    assert_ne!(second["fingerprint"], first["fingerprint"]);
    assert_eq!(second["status"], "pending_approval");
    let failed = receipt(&mut client, &draft, &first["fingerprint"], "failed");
    assert_eq!(failed["diagnostic"]["kind"], "superseded");
    assert!(failed["diagnostic"]["exitCode"].is_null());
    Ok(())
}

#[test]
fn remote_manager_reads_complete_snapshots_across_a_full_reply_window() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _link = local.add_remote("metrics", &remote)?;
    install(&remote)?;
    let repo = role_repo(&remote, &[("checks.sh", "cat answer")])?;
    let snapshot =
        json!({"status":"ok","kpi":{"headline":"12"}, "note":"normal sample ".repeat(6000)});
    fs::write(repo.join("answer"), snapshot.to_string())?;
    let (_server, mut client) = control(&local);
    let manager = setup(&mut client, &remote, "", json!([]));
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Snapshot window","managerId":manager["id"]}),
    );
    let cli = ManagerCli::new(&remote, &local, &draft)?;
    let mut spec = widget("checks.sh");
    let write = [
        "widget",
        "upsert",
        "--json",
        "-",
        "--expected-revision",
        "0",
    ];
    spec["title"] = json!("x".repeat(1024 * 1024));
    assert!(cli.error(&write, Some(&spec))?.contains("1 MiB"));
    spec["title"] = json!("Metric ".repeat(8500));
    let pending = cli.json(&write, Some(&spec))?;
    assert_eq!(pending["revision"], 1);
    call(
        &mut client,
        "projectBoard.decideApproval",
        json!({"projectId":manager["projectId"],"expectedRevision":1,"widgetId":WIDGET,"fingerprint":pending["fingerprint"],"approve":true}),
    );
    receipt(&mut client, &draft, &pending["fingerprint"], "collected");
    for _ in 0..21 {
        let result = cli.json(&["widget", "get", WIDGET], None)?;
        assert_eq!(result["snapshot"], snapshot);
        assert_eq!(result["definition"], spec);
    }
    assert_eq!(cli.json(&["project", "get"], None)?["revision"], 1);
    Ok(())
}
