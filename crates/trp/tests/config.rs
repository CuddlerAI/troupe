mod support;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt};
use support::{Client, start};
use tempfile::TempDir;

fn call(client: &mut Client, method: &str, input: Value) -> Value {
    let reply = client.rpc(method, input);
    assert!(reply["error"].is_null(), "{method}: {reply}");
    reply.get("result").unwrap().clone()
}

#[test]
fn team_edits_round_trip_between_control_and_file() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let owner = call(&mut client, "project.create", project("Example", ""))["id"].clone();
    let team = call(
        &mut client,
        "team.create",
        json!({"projectId":owner,"config":{"name":"Engineering","roles":[]}}),
    );
    let id = &team["id"];
    call(
        &mut client,
        "team.update",
        json!({"id":id,"config":{"name":"Engineering Two","roles":[]}}),
    );
    let path = fs::read_dir(dir.path().join("config/teams"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(file["id"], *id);
    assert_eq!(file["config"]["name"], "Engineering Two");
    file["config"]["name"] = json!("Edit files");
    fs::write(path, serde_json::to_vec(&file).unwrap()).unwrap();
    assert_eq!(
        call(&mut client, "team.list", json!({}))[0]["config"]["name"],
        "Edit files"
    );
}

fn profile(client: &mut Client) -> Value {
    call(
        client,
        "cliProfile.create",
        json!({"name":"Code","cli":"codex","model":"test","flags":[]}),
    )
}
fn member(role: &Value, profile: &Value, overrides: &str) -> Value {
    json!({"roleId":role,"count":1,"cliOrder":[profile],"overrides":overrides,"skills":[]})
}
#[test]
fn on_demand_team_member_round_trips_and_must_be_unique() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let mut rd = member(&json!("role:rd"), &profile(&mut client)["id"], "");
    rd["count"] = json!(0);
    let owner = call(&mut client, "project.create", project("Example", ""))["id"].clone();
    let team = call(
        &mut client,
        "team.create",
        json!({"projectId":owner,"config":{"name":"On call","roles":[rd]}}),
    );
    assert_eq!(team["config"]["roles"][0]["count"], 0);
    let update = |roles: Value| json!({"id":team["id"],"config":{"name":"Edited","roles":roles}});
    let edited = call(&mut client, "team.update", update(json!([rd])));
    assert_eq!(edited["config"]["roles"][0]["count"], 0);
    let rejected = client.rpc("team.update", update(json!([rd, rd])));
    assert_eq!(rejected["error"]["message"], "Duplicate Role in Team");
}

#[test]
fn six_shipped_roles_resolve_by_id_after_rename_and_report_deletion() {
    let dir = TempDir::new().unwrap();
    let control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    let roles = call(&mut c, "role.list", json!({}));
    let p = profile(&mut c);
    let mut members = Vec::new();
    for name in ["RD", "Reviewer", "Expert", "Auditor", "QA", "Proto"] {
        let role = roles
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["config"]["name"] == name)
            .unwrap();
        assert_eq!(
            role["config"]["writesCode"],
            !matches!(name, "Reviewer" | "Expert")
        );
        members.push(member(&role["id"], &p["id"], ""));
    }
    let owner = call(&mut c, "project.create", project("Example", ""))["id"].clone();
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":owner,"config":{"name":"Delivery","roles":members}}),
    );
    let role_id = &members[0]["roleId"];
    let roles_dir = dir.path().join("config/roles");
    let renamed = roles_dir.join("Development.md");
    fs::rename(roles_dir.join("rd.md"), &renamed).unwrap();
    assert_eq!(
        call(&mut c, "role.get", json!({"id":role_id}))["config"]["name"],
        "RD"
    );
    assert_eq!(
        call(&mut c, "team.get", json!({"id":team["id"]}))["config"]["roles"],
        json!(members)
    );
    fs::remove_file(renamed).unwrap();
    drop(c);
    drop(control);
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    let error = c.rpc("role.get", json!({"id":role_id}))["error"].clone();
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("Template deleted"),
        "{error}"
    );
    let role = call(
        &mut c,
        "role.create",
        json!({"name":"Release","instructions":"Responsibilities"}),
    );
    assert_eq!(role["config"]["writesCode"], true);
}

#[test]
fn shipped_rd_and_reviewer_carry_the_approved_check_rules() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    let roles = call(&mut c, "role.list", json!({}));
    let rules = [
        (
            "RD",
            "For each blocker the Reviewer marks as automatable, add a check in the same PR as the fix. Explain how to fix violations in the diagnostic. Track existing violations as debt that can only decrease. Allow no new violations. If a check is infeasible, explain why in the commit message.",
        ),
        (
            "Reviewer",
            "Mark each blocker as automatable, partially automatable or manual. For automated checks, specify the detection rule and diagnostic. For partial checks, explain what they can detect.",
        ),
    ];
    let mut carried = 0;
    for role in roles.as_array().unwrap() {
        let instructions = role["config"]["instructions"].as_str().unwrap();
        match rules
            .iter()
            .find(|(name, _)| role["config"]["name"] == *name)
        {
            Some((name, rule)) => {
                assert!(instructions.contains(rule), "{role}");
                if *name == "Reviewer" {
                    for phrase in [
                        "Avoid redundant full reruns",
                        "## Severity tiers",
                        "**Blocker**",
                        "**Advisory**",
                        "On re-review rounds, verify only that the original blocker list is resolved",
                    ] {
                        assert!(
                            instructions.contains(phrase),
                            "missing {phrase:?} in {role}"
                        );
                    }
                }
                carried += 1;
            }
            None => assert!(!instructions.contains("automatable"), "{role}"),
        }
    }
    assert_eq!(carried, rules.len(), "{roles}");
}

fn project(name: &str, rules: &str) -> Value {
    json!({"name":name,"repository":"repo","integrationBranch":"integration","hostingUrl":"https://example.org/r","worktreeRoot":"/work","repositories":[{"machineId":"machine:one","path":"/repo"}],"primaryMachineId":"machine:one","rules":rules,"prepareCommand":"prepare","cleanupCommand":"clean"})
}
#[test]
fn project_machine_commands_round_trip_and_reject_ambiguous_policies() {
    let dir = TempDir::new().unwrap();
    let control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    let mut input = project("Machine commands", "");
    let old = call(&mut c, "project.create", input.clone());
    assert!(old["config"].get("machineCommands").is_none());
    let update = |input: &Value| json!({"id": old["id"], "config": input});
    for key in ["machine:", "untyped", "machine:one"] {
        input["machineCommands"] = json!({(key): {"kind": "reusePrimary"}});
        let rejected = c.rpc("project.update", update(&input));
        assert_eq!(rejected["error"]["code"], -32602, "{key}: {rejected}");
    }
    input["machineCommands"] = json!({
        "machine:lab": {"kind": "override", "cleanupCommand": "clean lab"},
        "machine:desktop": {"kind": "reusePrimary"}
    });
    call(&mut c, "project.update", update(&input));
    drop(c);
    drop(control);

    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    let config = call(&mut c, "project.get", json!({"id": old["id"]}))["config"].clone();
    assert_eq!(config["machineCommands"], input["machineCommands"]);
    assert_eq!(config["prepareCommand"], "prepare");
    assert_eq!(config["cleanupCommand"], "clean");

    let mut legacy_edit = project("Renamed", "");
    let edited = call(&mut c, "project.update", update(&legacy_edit));
    assert_eq!(
        edited["config"]["machineCommands"],
        input["machineCommands"]
    );
    legacy_edit["primaryMachineId"] = json!("machine:lab");
    legacy_edit["repositories"] = json!([{"machineId":"machine:lab","path":"/lab/repo"}]);
    legacy_edit["prepareCommand"] = json!("prepare lab");
    legacy_edit["cleanupCommand"] = json!("clean new primary");
    let promoted = call(&mut c, "project.update", update(&legacy_edit));
    assert_eq!(promoted["config"]["prepareCommand"], "prepare lab");
    assert_eq!(promoted["config"]["cleanupCommand"], "clean new primary");
    assert_eq!(
        promoted["config"]["machineCommands"],
        json!({"machine:desktop": {"kind":"reusePrimary"}})
    );
    legacy_edit["machineCommands"] = json!({});
    let cleared = call(&mut c, "project.update", update(&legacy_edit));
    assert!(cleared["config"].get("machineCommands").is_none());
}

#[test]
fn project_board_serializes_competing_writes_and_replays_the_winning_revision() {
    let dir = TempDir::new().unwrap();
    let control = start(dir.path());
    let mut first = Client::connect(dir.path());
    first.handshake("first", None);
    let id = call(
        &mut first,
        "project.create",
        project("Board", "Keep the rules"),
    )["id"]
        .clone();
    let read = json!({"projectId":id});
    let board = call(&mut first, "projectBoard.get", read.clone());
    assert_eq!(board["revision"], 0);
    assert_eq!(board["undoDepth"], 0);
    let invalid = first.rpc(
        "project.updateIntegrationBranch",
        json!({"projectId":id,"expectedRevision":0,"integrationBranch":"release..next"}),
    );
    assert_eq!(invalid["error"]["code"], -32602);
    assert_eq!(
        invalid["error"]["message"],
        "integrationBranch must be a valid Git branch name."
    );
    let mut second = Client::connect(dir.path());
    second.handshake("second", None);
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let cursor = call(&mut reader, "events.resume", json!({}))["latest"].clone();
    for (client, branch) in [(&mut first, "alpha"), (&mut second, "beta")] {
        client.send(
            "project.updateIntegrationBranch",
            json!({"projectId":id,"expectedRevision":0,"integrationBranch":branch}),
        );
    }
    let replies = [first.receive(), second.receive()];
    let winner = replies.iter().find_map(|r| r.get("result")).unwrap();
    let error = replies.iter().find_map(|r| r.get("error")).unwrap();
    assert_eq!(error["code"], 1008);
    assert_eq!(error["message"], "The Project board revision has changed.");
    assert_eq!(error["data"]["currentRevision"], 1);
    assert_eq!(winner["revision"], 1);
    assert_eq!(winner["undoDepth"], 1);
    let branch = &winner["integrationBranch"];
    assert!(branch == "alpha" || branch == "beta");
    assert_eq!(
        call(&mut first, "project.get", json!({"id":id}))["config"]["integrationBranch"],
        *branch
    );
    let changed = json!({"kind":"projectBoardChanged","projectId":id,"revision":1});
    loop {
        let pushed = reader.receive();
        assert_eq!(pushed["method"], "events.push");
        if pushed["params"]["record"]["event"] == changed {
            break;
        }
    }
    drop((first, second, reader, control));
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("reopened", None);
    assert_eq!(call(&mut client, "projectBoard.get", read), *winner);
    let replay = call(&mut client, "events.resume", json!({"lastSequence":cursor}));
    assert!(
        replay["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|record| record["event"] == changed)
    );
}

#[test]
fn project_close_and_reopen_persist_and_push_only_state_changes() {
    let dir = TempDir::new().unwrap();
    let connect = |name| {
        let mut c = Client::connect(dir.path());
        c.handshake(name, None);
        c
    };
    let server = start(dir.path());
    let mut c = connect("writer");
    let opened = call(&mut c, "project.create", project("Lifecycle", ""));
    assert!(opened.get("closed").is_none());
    let id = json!({"id":opened["id"]});
    let mut reader = connect("reader");
    call(&mut reader, "events.resume", json!({}));
    let expect_change = |reader: &Client, project: &Value| {
        let pushed = reader.receive();
        assert_eq!(pushed["method"], "events.push");
        assert_eq!(
            pushed["params"]["record"]["event"],
            json!({
                "kind":"domainChanged","change":{"operation":"upsert","entity":{"resource":"project","value":project}}
            })
        );
    };
    let closed = call(&mut c, "project.close", id.clone());
    assert_eq!(closed["closed"], true);
    assert_eq!(closed["config"], opened["config"]);
    expect_change(&reader, &closed);
    assert_eq!(call(&mut c, "project.close", id.clone()), closed);
    let update = json!({"id":opened["id"],"config":opened["config"]});
    assert_eq!(call(&mut c, "project.update", update), closed);
    drop((reader, c, server));

    let server = start(dir.path());
    let mut c = connect("writer");
    let mut reader = connect("reader");
    let resume = call(&mut reader, "events.resume", json!({}));
    assert_eq!(resume["snapshot"]["projects"], json!([closed]));
    assert_eq!(call(&mut c, "project.reopen", id.clone()), opened);
    expect_change(&reader, &opened);
    assert_eq!(call(&mut c, "project.reopen", id.clone()), opened);
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    let changes: i64 = db
        .query_row(
            "SELECT count(*) FROM events WHERE json_extract(event,'$.change.entity.value.id')=?",
            [opened["id"].as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(changes, 3);
    drop((reader, c, server));
    let _server = start(dir.path());
    let mut c = connect("writer");
    assert_eq!(call(&mut c, "project.get", id), opened);
    for method in ["project.close", "project.reopen"] {
        assert_eq!(
            c.rpc(method, json!({"id":"project:missing"}))["error"]["code"],
            -32004
        );
    }
}

const CLOSED_BOARD_GUARD: &str = "Reject subscribed projectBoard.get for closed Projects before project_board::request in control.rs using require_open_project. Neither write project-boards files nor emit projectBoardChanged.";

fn reject_closed_board_subscription(client: &mut Client, id: &str) {
    let reply = client.rpc("projectBoard.get", json!({"projectId":id}));
    assert_eq!(
        reply["error"]["code"], -32602,
        "{CLOSED_BOARD_GUARD}: {reply}"
    );
}

#[test]
fn closed_project_rejects_subscription_without_creating_a_board() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let created = call(&mut client, "project.create", project("Subscription", ""));
    let id = created["id"].as_str().unwrap();
    let board_path = dir
        .path()
        .join("config/project-boards")
        .join(format!("{id}.json"));
    call(&mut client, "project.close", json!({"id":id}));
    assert!(!board_path.exists());
    reject_closed_board_subscription(&mut client, id);
    assert!(!board_path.exists(), "{CLOSED_BOARD_GUARD}");
}

#[test]
fn closed_project_rejects_subscription_without_reconciling_an_external_board_edit() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let created = call(&mut client, "project.create", project("Subscription", ""));
    let id = created["id"].as_str().unwrap();
    let board_path = dir
        .path()
        .join("config/project-boards")
        .join(format!("{id}.json"));
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    let events = || {
        db.query_row(
            "SELECT count(*) FROM events WHERE json_extract(event,'$.kind')='projectBoardChanged'
             AND json_extract(event,'$.projectId')=?",
            [id],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };
    let observe = json!({"projectId":id,"observeOnly":true});
    let snapshot = call(&mut client, "projectBoard.get", observe.clone());
    call(&mut client, "project.close", json!({"id":id}));
    let read = || serde_json::from_slice::<Value>(&fs::read(&board_path).unwrap()).unwrap();
    let mut edited = read();
    edited["externalEdit"] = json!(true);
    let contents = serde_json::to_vec(&edited).unwrap();
    fs::write(&board_path, &contents).unwrap();
    let before = events();
    reject_closed_board_subscription(&mut client, id);
    assert_eq!(
        read()["revision"],
        snapshot["revision"],
        "{CLOSED_BOARD_GUARD}"
    );
    assert_eq!(events(), before, "{CLOSED_BOARD_GUARD}");
    assert!(
        fs::read(&board_path).unwrap() == contents,
        "{CLOSED_BOARD_GUARD}"
    );

    call(&mut client, "project.reopen", json!({"id":id}));
    let reconciled = call(&mut client, "projectBoard.get", observe);
    assert_eq!(
        reconciled["revision"],
        snapshot["revision"].as_u64().unwrap() + 1
    );
    assert_eq!(events(), before + 1);
}

#[test]
fn project_delete_publishes_only_owned_manager_team_and_project_removals() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    let cli = profile(&mut c);
    let roles = call(&mut c, "role.list", json!({}));
    let mut setup = |name| {
        let project = call(&mut c, "project.create", project(name, ""));
        let team = call(
            &mut c,
            "team.create",
            json!({"projectId":project["id"],"config":{"name":name,"roles":[]}}),
        );
        let manager = call(
            &mut c,
            "manager.create",
            json!({
                "projectId":project["id"],"config":{
                    "name":name,"scope":"","defaultTeamId":team["id"],"cliOrder":[cli["id"]],"handbook":""
                }
            }),
        );
        (project, team, manager)
    };
    let (deleted, team, manager) = setup("Removed");
    let (kept, other_team, other_manager) = setup("Kept");
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    call(&mut reader, "events.resume", json!({}));
    call(&mut c, "project.delete", json!({"id":deleted["id"]}));
    let mut changes = Vec::new();
    for _ in 0..3 {
        let event = reader.receive()["params"]["record"]["event"].clone();
        assert_eq!(event["kind"], "domainChanged");
        changes.push(event["change"].clone());
    }
    for (resource, item) in [("manager", manager), ("team", team), ("project", deleted)] {
        assert!(
            changes.contains(
                &json!({"operation":"delete","key":{"resource":resource,"id":item["id"]}})
            ),
            "{changes:?}"
        );
    }
    assert_eq!(call(&mut c, "project.list", json!({})), json!([kept]));
    assert_eq!(
        call(&mut c, "manager.list", json!({})),
        json!([other_manager])
    );
    let teams = call(&mut c, "team.list", json!({}));
    let teams = teams.as_array().unwrap();
    assert_eq!(teams, &[other_team]);
    assert_eq!(call(&mut c, "role.list", json!({})), roles);
    assert_eq!(call(&mut c, "cliProfile.list", json!({})), json!([cli]));
}

#[test]
fn deleting_a_project_removes_only_its_board_file_and_runtime_rows() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    let boards = dir.path().join("config/project-boards");
    let mut create = |name: &str| {
        let project = call(&mut client, "project.create", project(name, ""));
        let id = project["id"].as_str().unwrap().to_owned();
        call(
            &mut client,
            "project.updateIntegrationBranch",
            json!({
                "projectId":id, "expectedRevision":0, "integrationBranch":"release"
            }),
        );
        db.execute("INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,health_status) VALUES(?1,'ci',1,'neutral')", [&id]).unwrap();
        db.execute("INSERT INTO project_pr_cache(project_id,hosting_key,pr_number,metadata) VALUES(?1,'host',1,'{}')", [&id]).unwrap();
        db.execute("INSERT INTO project_collector_approvals(project_id,widget_id,spec_sha256,status,command_preview) VALUES(?1,'ci','hash','PendingApproval','cmd')", [&id]).unwrap();
        db.execute(
            "INSERT INTO project_hosting(project,url,access) VALUES(?1,'url','ready')",
            [&id],
        )
        .unwrap();
        call(&mut client, "project.close", json!({"id":id}));
        id
    };
    let deleted = create("Retired");
    let kept = create("Active");
    let kept_path = boards.join(format!("{kept}.json"));
    let kept_board = fs::read(&kept_path).unwrap();
    let deleted_path = boards.join(format!("{deleted}.json"));
    assert!(deleted_path.is_file());
    call(&mut client, "project.delete", json!({"id":deleted}));
    assert!(!deleted_path.exists());
    assert_eq!(fs::read(kept_path).unwrap(), kept_board);
    assert_eq!(
        db.query_row("SELECT project FROM project_hosting", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        kept
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM project_hosting", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    for table in [
        "project_closed",
        "project_widget_snapshots",
        "project_pr_cache",
        "project_collector_approvals",
        "project_board_undo",
    ] {
        let remaining: Vec<String> = db
            .prepare(&format!("SELECT project_id FROM {table}"))
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(remaining, [kept.as_str()], "{table}");
    }
}

#[test]
fn cold_scan_defers_board_removal_until_it_can_distinguish_missing_and_unreadable_projects() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let server = start(root);
    let mut client = Client::connect(root);
    client.handshake("setup", None);
    let mut create = |name: &str| {
        let project = call(&mut client, "project.create", project(name, ""));
        let id = project["id"].as_str().unwrap();
        call(
            &mut client,
            "project.updateIntegrationBranch",
            json!({
                "projectId":id, "expectedRevision":0, "integrationBranch":"release"
            }),
        );
        let path = fs::read_dir(root.join("config/projects"))
            .unwrap()
            .map(|item| item.unwrap().path())
            .find(|path| fs::read_to_string(path).unwrap().contains(id))
            .unwrap();
        (id.to_owned(), path)
    };
    let (removed, removed_path) = create("Removed");
    let (damaged, damaged_path) = create("Damaged");
    drop((client, server));
    let original = fs::read(&damaged_path).unwrap();
    fs::write(&damaged_path, "broken").unwrap();
    fs::remove_file(removed_path).unwrap();
    let _server = start(root);
    let mut client = Client::connect(root);
    client.handshake("repair", None);
    let boards = root.join("config/project-boards");
    assert!(boards.join(format!("{damaged}.json")).is_file());
    fs::write(damaged_path, original).unwrap();
    let restored = call(
        &mut client,
        "projectBoard.get",
        json!({"projectId":damaged}),
    );
    assert_eq!(restored["revision"], 1);
    assert_eq!(restored["undoDepth"], 1);
    assert!(!boards.join(format!("{removed}.json")).exists());
}

#[test]
fn project_board_preserves_widget_definitions_and_layout_across_edits() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let id = call(
        &mut client,
        "project.create",
        project("Widget library", "Project rules"),
    )["id"]
        .clone();
    call(&mut client, "projectBoard.get", json!({"projectId":id}));
    let file = dir
        .path()
        .join("config/project-boards")
        .join(format!("{}.json", id.as_str().unwrap()));
    let mut declared = serde_json::from_slice::<Value>(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(declared["revision"], 0);
    call(
        &mut client,
        "projectBoard.setPinned",
        json!({"projectId":id,"expectedRevision":0,"widgetId":"builtin:churn-files","pinned":true}),
    );
    declared = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let changes = [
        (
            "customWidgets",
            json!([{"id":"builds","title":"Builds","provider":{"extra":42}}]),
        ),
        (
            "builtinOverrides",
            json!({"builtin:ci-health":{"title":"CI"}, "builtin:change-locality":{"title":"Change scope"}}),
        ),
        (
            "layout",
            json!([{"widgetId":"builds","mode":"kpi","x":0,"y":1,"w":2,"h":1}]),
        ),
        ("extraSettings", json!({"future":true})),
    ];
    for (index, (key, value)) in changes.into_iter().enumerate() {
        let expected = 1 + index as u64;
        declared[key] = value;
        fs::write(&file, serde_json::to_vec(&declared).unwrap()).unwrap();
        let rejected = if index == 0 {
            client.rpc(
                "projectBoard.undo",
                json!({"projectId":id,"expectedRevision":expected}),
            )
        } else {
            client.rpc(
                "projectBoard.setLayout",
                json!({"projectId":id,"expectedRevision":expected,"layout":[]}),
            )
        };
        assert_eq!(
            rejected["error"]["data"]["currentRevision"],
            expected + 1,
            "{key}"
        );
        declared = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    }
    let merged = call(&mut client, "projectBoard.get", json!({"projectId":id}));
    assert_eq!(merged["undoDepth"], 0);
    let widgets = merged["widgets"].as_array().unwrap();
    assert!(
        widgets
            .iter()
            .any(|w| w["id"] == "builds" && w["title"] == "Builds")
    );
    assert!(widgets.iter().any(|w| w["id"] == "builtin:change-locality"
        && w["title"] == "Change scope"
        && w["modes"][0] == "line"));
    for (revision, method, input) in [
        (
            6,
            "project.updateIntegrationBranch",
            json!({"projectId":id,"expectedRevision":5,"integrationBranch":"release"}),
        ),
        (
            7,
            "projectBoard.undo",
            json!({"projectId":id,"expectedRevision":6}),
        ),
    ] {
        call(&mut client, method, input);
        let persisted: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(persisted["revision"], revision);
        for key in [
            "customWidgets",
            "builtinOverrides",
            "layout",
            "extraSettings",
        ] {
            assert_eq!(persisted[key], declared[key], "{key}");
        }
    }
    assert_eq!(
        call(&mut client, "project.get", json!({"id":id}))["config"]["rules"],
        "Project rules"
    );
}

#[test]
fn project_board_initializes_old_or_missing_fingerprints_without_losing_history() {
    let dir = TempDir::new().unwrap();
    let control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let created = call(&mut client, "project.create", project("Imported", ""));
    let id = &created["id"];
    let initial = call(
        &mut client,
        "project.updateIntegrationBranch",
        json!({"projectId":id,"expectedRevision":0,"integrationBranch":"release"}),
    );
    let file = dir
        .path()
        .join("config/project-boards")
        .join(format!("{}.json", id.as_str().unwrap()));
    for prior in [
        None,
        Some("1a2b3c4d5e6f7081"),
        Some("sha256:6db14c2748d88929"),
    ] {
        let mut document: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let fields = document.as_object_mut().unwrap();
        if let Some(prior) = prior {
            fields.insert("configFingerprint".into(), json!(prior));
        } else {
            fields.remove("configFingerprint");
        }
        fs::write(&file, serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(
            call(&mut client, "projectBoard.get", json!({"projectId":id})),
            initial
        );
        let migrated: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert!(
            migrated["configFingerprint"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
        assert_ne!(migrated["configFingerprint"], "sha256:6db14c2748d88929");
    }
    drop((client, control));
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("reopened", None);
    let restored = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId":id,"expectedRevision":1}),
    );
    assert_eq!(restored["integrationBranch"], "integration");
    assert_eq!(restored["revision"], 2);
    assert_eq!(restored["undoDepth"], 0);
}

#[test]
fn project_board_rejects_stale_edits_after_settings_change_and_restart() {
    let dir = TempDir::new().unwrap();
    let control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("settings", None);
    let created = call(
        &mut client,
        "project.create",
        project("Concurrent settings", ""),
    );
    let id = &created["id"];
    let old = call(&mut client, "projectBoard.get", json!({"projectId":id}));
    let mut config = created["config"].clone();
    config["integrationBranch"] = json!("configured-in-settings");
    call(
        &mut client,
        "project.update",
        json!({"id":id,"config":config}),
    );
    drop((client, control));
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("home", None);
    let attempted = client.rpc(
        "project.updateIntegrationBranch",
        json!({
            "projectId":id, "expectedRevision":old["revision"], "integrationBranch":"stale-edit"
        }),
    );
    assert_eq!(attempted["error"]["code"], 1008);
    let latest = call(&mut client, "projectBoard.get", json!({"projectId":id}));
    assert_eq!(
        latest["revision"],
        attempted["error"]["data"]["currentRevision"]
    );
    assert_eq!(latest["integrationBranch"], "configured-in-settings");
}

#[test]
fn project_board_limits_undo_to_ten_steps_and_keeps_revisions_monotonic() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let id = call(&mut client, "project.create", project("History", ""))["id"].clone();
    for revision in 0..12 {
        let board = call(
            &mut client,
            "project.updateIntegrationBranch",
            json!({
                "projectId":id,"expectedRevision":revision,"integrationBranch":format!("release-{}",revision+1)
            }),
        );
        assert_eq!(board["revision"], revision + 1);
        assert_eq!(board["undoDepth"], (revision + 1).min(10));
    }
    let undo = |revision| json!({"projectId":id,"expectedRevision":revision});
    assert_eq!(
        client.rpc("projectBoard.undo", undo(11))["error"]["data"]["currentRevision"],
        12
    );
    for step in 1..=10 {
        let board = call(&mut client, "projectBoard.undo", undo(11 + step));
        assert_eq!(board["revision"], 12 + step);
        assert_eq!(board["integrationBranch"], format!("release-{}", 12 - step));
        assert_eq!(board["undoDepth"], 10 - step);
    }
    assert!(client.rpc("projectBoard.undo", undo(22))["error"].is_object());
    assert_eq!(
        call(&mut client, "projectBoard.get", json!({"projectId":id}))["revision"],
        22
    );
}

#[test]
fn project_board_team_save_and_undo_are_atomic_across_config_files_and_sqlite() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let a = call(&mut client, "project.create", project("First", ""))["id"].clone();
    let b = call(&mut client, "project.create", project("Second", ""))["id"].clone();
    let profile_id = profile(&mut client)["id"].clone();
    let rd = member(&json!("role:rd"), &profile_id, "Keep override");
    let mut setup = |id: &Value, name| {
        let team = call(
            &mut client,
            "team.create",
            json!({"projectId":id,"config":{"name":name,"roles":[rd]}}),
        );
        let manager = call(
            &mut client,
            "manager.create",
            json!({"projectId":id,"config":{"name":name,"scope":"","defaultTeamId":team["id"],"cliOrder":[profile_id],"handbook":""}}),
        );
        (team, manager["id"].clone())
    };
    let (original, first) = setup(&a, "First manager");
    let (second, other) = setup(&b, "Second manager");
    let teams = call(&mut client, "team.list", json!({}));
    let mut on_call = rd.clone();
    on_call["count"] = json!(0);
    let update = |id: &Value, rev, role: &Value| json!({"projectId":id,"managerId":first,"expectedRevision":rev,"roles":[role]});
    assert!(client.rpc("project.updateTeam", update(&b, 0, &on_call))["error"].is_object());
    let initial = call(&mut client, "projectBoard.get", json!({"projectId":a}));
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TABLE simulate_commit_failure(project TEXT REFERENCES config_index(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_board_event AFTER INSERT ON events WHEN json_extract(NEW.event,'$.kind')='projectBoardChanged'
         BEGIN INSERT INTO simulate_commit_failure(project) VALUES('missing'); END;",
    ).unwrap();
    assert!(client.rpc("project.updateTeam", update(&a, 0, &on_call))["error"].is_object());
    assert_eq!(
        call(&mut client, "projectBoard.get", json!({"projectId":a})),
        initial
    );
    assert_eq!(call(&mut client, "team.list", json!({})), teams);
    db.execute_batch("DROP TRIGGER reject_board_event").unwrap();
    let updated = call(&mut client, "project.updateTeam", update(&a, 0, &on_call));
    assert_eq!(updated["revision"], 1);
    let private_id = &updated["managers"][0]["config"]["defaultTeamId"];
    assert_eq!(private_id, &original["id"]);
    let private = call(&mut client, "team.get", json!({"id":private_id}));
    assert_eq!(private["projectId"], a);
    assert_eq!(private["config"]["roles"], json!([on_call]));
    assert_eq!(
        call(&mut client, "team.get", json!({"id":second["id"]})),
        second
    );
    assert_eq!(
        call(&mut client, "manager.get", json!({"id":other}))["config"]["defaultTeamId"],
        second["id"]
    );
    assert_eq!(
        client.rpc("project.updateTeam", update(&a, 0, &rd))["error"]["data"]["currentRevision"],
        1
    );
    let edited = call(&mut client, "project.updateTeam", update(&a, 1, &rd));
    assert_eq!(
        edited["managers"][0]["config"]["defaultTeamId"],
        *private_id
    );
    let undo = |rev| json!({"projectId":a,"expectedRevision":rev});
    call(&mut client, "projectBoard.undo", undo(2));
    assert_eq!(
        call(&mut client, "team.get", json!({"id":private_id})),
        private
    );
    let restored = call(&mut client, "projectBoard.undo", undo(3));
    assert_eq!(restored["revision"], 4);
    assert_eq!(restored["undoDepth"], 0);
    assert_eq!(restored["managers"], initial["managers"]);
    assert_eq!(call(&mut client, "team.list", json!({})), teams);
}

#[test]
fn private_team_and_manager_keep_ownership_and_compose_three_rule_layers() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    let p = call(
        &mut c,
        "project.create",
        project(
            "Application",
            "Project notes\n\n## Prohibited actions\n- Publish",
        ),
    );
    let cli = profile(&mut c);
    let role = call(
        &mut c,
        "role.create",
        json!({"name":"Delivery","instructions":"Role notes\n\n## Prohibited actions\n- Merge\n  - Check list"}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":p["id"],"config":{"name":"Application Roles","roles":[member(&role["id"],&cli["id"],"Member notes")]}}),
    );
    assert_eq!(team["projectId"], p["id"]);
    let manager = call(
        &mut c,
        "manager.create",
        json!({"projectId":p["id"],"config":{"name":"Backend","scope":"Server","defaultTeamId":team["id"],"cliOrder":[cli["id"]],"handbook":"Verify requirements first"}}),
    );
    assert_eq!(
        call(&mut c, "manager.get", json!({"id":manager["id"]}))["projectId"],
        p["id"]
    );
    let resolve = json!({"projectId":p["id"],"teamId":team["id"],"roleId":role["id"]});
    let global = role["config"]["instructions"].as_str().unwrap();
    let rules = p["config"]["rules"].as_str().unwrap();
    assert_eq!(
        call(&mut c, "team.resolveRole", resolve.clone()),
        format!("{global}\n\n{rules}\n\nMember notes")
    );
    let update = |overrides: &str| {
        let mut config = team["config"].clone();
        config["roles"][0]["overrides"] = json!(overrides);
        json!({"id":team["id"], "config":config})
    };
    for rule in ["Merge", "Publish"] {
        let error = c.rpc(
            "team.update",
            update(&format!("## Allowed actions\n- {rule}")),
        )["error"]
            .clone();
        assert_eq!(error["code"], 1001);
        assert_eq!(error["data"]["rule"], rule);
    }
    let invalid = project("Application", "## Allowed actions\n+ Merge");
    let error = c.rpc("project.update", json!({"id":p["id"],"config":invalid}))["error"].clone();
    assert_eq!(error["code"], 1001);
    assert_eq!(error["data"]["rule"], "Merge");
    assert_eq!(call(&mut c, "project.get", json!({"id":p["id"]})), p);
    assert_eq!(call(&mut c, "team.get", json!({"id":team["id"]})), team);
    for (project_rules, overrides, expected) in [
        ("Project", "", format!("{global}\n\nProject")),
        ("", "Member", format!("{global}\n\nMember")),
        ("", "", global.to_string()),
        (" \n", "\t", global.to_string()),
    ] {
        call(
            &mut c,
            "project.update",
            json!({"id":p["id"],"config":project("Application",project_rules)}),
        );
        call(&mut c, "team.update", update(overrides));
        assert_eq!(call(&mut c, "team.resolveRole", resolve.clone()), expected);
    }
}

#[test]
fn subscription_and_restart_reconcile_files_at_the_snapshot_watermark() {
    let dir = TempDir::new().unwrap();
    let server = start(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let owner = call(&mut reader, "project.create", project("Example", ""))["id"].clone();
    let snapshot = call(&mut reader, "events.resume", json!({}));
    assert_eq!(snapshot["snapshot"]["roles"].as_array().unwrap().len(), 6);
    let mut writer = Client::connect(dir.path());
    writer.handshake("writer", None);
    let team = call(
        &mut writer,
        "team.create",
        json!({"projectId":owner,"config":{"name":"Original name","roles":[]}}),
    );
    let event = reader.receive()["params"]["record"].clone();
    assert_eq!(event["event"]["change"]["entity"]["value"], team);
    let cursor = event["sequence"].clone();
    drop(reader);
    drop(writer);
    drop(server);
    let path = fs::read_dir(dir.path().join("config/teams"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::remove_file(path).unwrap();
    let _server = start(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    let resumed = call(&mut reader, "events.resume", json!({"lastSequence":cursor}));
    assert_eq!(
        resumed["events"][0]["event"]["change"],
        json!({"operation":"delete","key":{"resource":"team","id":team["id"]}})
    );
}

#[test]
fn file_edits_obey_cli_order_and_project_repository_constraints() {
    let dir = TempDir::new().unwrap();
    let _server = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    let mut invalid = project("Application", "");
    invalid["primaryMachineId"] = json!("machine:missing");
    assert_eq!(c.rpc("project.create", invalid)["error"]["code"], -32602);
    let owner = call(&mut c, "project.create", project("Example", ""))["id"].clone();
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":owner,"config":{"name":"Delivery","roles":[]}}),
    );
    let dir = dir.path().join("config/teams");
    let path = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
    let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    doc["config"]["roles"] =
        json!([{"roleId":"role:rd","count":1,"cliOrder":[],"overrides":"","skills":[]}]);
    fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
    let error = c.rpc("team.get", json!({"id":team["id"]}))["error"].clone();
    assert!(
        error["message"].as_str().unwrap().contains("CLI order"),
        "{error}"
    );
}

#[test]
fn upgrade_replays_defaults_for_clients_with_an_existing_cursor() {
    let dir = TempDir::new().unwrap();
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    db.execute_batch("PRAGMA user_version=2;
        CREATE TABLE desktops(client TEXT PRIMARY KEY,machine TEXT NOT NULL);
        CREATE TABLE events(sequence INTEGER PRIMARY KEY AUTOINCREMENT,event TEXT NOT NULL,created INTEGER NOT NULL);
        CREATE INDEX events_by_date ON events(created);").unwrap();
    drop(db);
    let _server = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("upgraded", None);
    let delta = call(&mut client, "events.resume", json!({"lastSequence":"0"}));
    assert_eq!(
        delta["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["event"]["change"]["entity"]["resource"] == "role")
            .count(),
        6
    );
}

#[test]
fn rejected_manual_edit_keeps_desktop_connected_and_can_be_fixed() {
    let dir = TempDir::new().unwrap();
    let _server = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("writer", None);
    let owner = call(&mut c, "project.create", project("Example", ""))["id"].clone();
    let original = call(
        &mut c,
        "team.create",
        json!({"projectId":owner,"config":{"name":"Delivery","roles":[]}}),
    );
    let path = fs::read_dir(dir.path().join("config/teams"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let renamed = path.with_file_name("Renamed.json");
    fs::rename(&path, &renamed).unwrap();
    let mut bad: Value = serde_json::from_slice(&fs::read(&renamed).unwrap()).unwrap();
    bad["config"]["roles"] =
        json!([{"roleId":"role:rd","count":1,"cliOrder":[],"overrides":"","skills":[]}]);
    fs::write(&renamed, serde_json::to_vec(&bad).unwrap()).unwrap();
    let mut reader = Client::connect(dir.path());
    reader.handshake("recover", None);
    let snapshot = call(&mut reader, "events.resume", json!({}));
    assert_eq!(snapshot["snapshot"]["teams"][0], original);
    assert_eq!(
        call(&mut c, "role.list", json!({}))
            .as_array()
            .unwrap()
            .len(),
        6
    );
    let updated = call(
        &mut c,
        "team.update",
        json!({"id":original["id"],"config":{"name":"Fix","roles":[]}}),
    );
    assert_eq!(updated["config"]["name"], "Fix");
    assert!(!path.exists());
    assert_eq!(
        call(&mut c, "team.get", json!({"id":original["id"]})),
        updated
    );
}

#[test]
fn offline_truncated_file_keeps_snapshot_and_delta_consistent() {
    let dir = TempDir::new().unwrap();
    let server = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("before", None);
    let owner = call(&mut c, "project.create", project("Example", ""))["id"].clone();
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":owner,"config":{"name":"Temporary","roles":[]}}),
    );
    let before = call(&mut c, "events.resume", json!({}));
    drop(c);
    drop(server);
    let path = fs::read_dir(dir.path().join("config/teams"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let valid = fs::read(&path).unwrap();
    fs::write(&path, b"{").unwrap();
    let _server = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("fresh", None);
    let after = call(&mut c, "events.resume", json!({}));
    assert_eq!(after["snapshot"]["roles"], before["snapshot"]["roles"]);
    assert_eq!(after["snapshot"]["teams"], json!([]));
    let mut resumed = Client::connect(dir.path());
    resumed.handshake("returning", None);
    let delta = call(
        &mut resumed,
        "events.resume",
        json!({"lastSequence":before["latest"]}),
    );
    assert_eq!(delta["latest"], after["latest"]);
    assert_eq!(
        delta["events"][0]["event"]["change"],
        json!({"operation":"delete","key":{"resource":"team","id":team["id"]}})
    );
    fs::write(path, valid).unwrap();
    let mut reader = Client::connect(dir.path());
    reader.handshake("restored", None);
    let restored = call(
        &mut reader,
        "events.resume",
        json!({"lastSequence":after["latest"]}),
    );
    assert_eq!(
        restored["events"][0]["event"]["change"]["entity"]["value"],
        team
    );
}

#[test]
fn plugin_config_persists_references_and_rejects_reserved_names() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("plugins", None);
    let mut cfg = json!({"name":"GitLab","endpoint":{"kind":"stdio","command":"gitlab-mcp","args":[]},
        "roles":{"kind":"selected","roleIds":["role:reviewer"]},"auth":{"kind":"pat",
        "credentialFiles":[{"machineId":"machine:test","path":"/machine/pat.env"}],"envNames":["GITLAB_PAT"]}});
    let plugin = call(&mut c, "plugin.create", cfg.clone());
    assert_eq!(plugin["config"], cfg);
    assert_eq!(
        call(&mut c, "plugin.get", json!({"id":plugin["id"]})),
        plugin
    );
    for name in ["ANTHROPIC_AUTH_TOKEN", "NPM_TOKEN", "LD_PRELOAD", "PATH"] {
        cfg["auth"]["envNames"] = json!([name]);
        let err = c.rpc("plugin.update", json!({"id":plugin["id"],"config":cfg}))["error"].clone();
        assert_eq!(err["code"], 1006);
        assert_eq!(err["data"]["variable"], name);
    }
    call(&mut c, "plugin.delete", json!({"id":plugin["id"]}));
    assert_eq!(call(&mut c, "plugin.list", json!({})), json!([]));
}

#[test]
fn plugin_save_rejects_same_machine_variable_in_different_files() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("plugin-conflict", None);
    let first = json!({
        "name":"GitHub",
        "endpoint":{"kind":"stdio","command":"github-mcp","args":[]},
        "roles":{"kind":"all"},
        "auth":{"kind":"pat","envNames":["GITHUB_PAT"],"credentialFiles":[{"machineId":"machine:worker","path":"/machine/github.env"}]}
    });
    call(&mut c, "plugin.create", first);
    let second = json!({
        "name":"GitLab",
        "endpoint":{"kind":"stdio","command":"gitlab-mcp","args":[]},
        "roles":{"kind":"all"},
        "auth":{"kind":"pat","envNames":["GITHUB_PAT"],"credentialFiles":[{"machineId":"machine:worker","path":"/machine/gitlab.env"}]}
    });
    let error = c.rpc("plugin.create", second.clone())["error"].clone();
    assert_eq!(error["code"], -32602);
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("GitHub") && message.contains("GitLab"),
        "{error}"
    );
    let mut first = call(&mut c, "plugin.list", json!({}))[0].clone();
    first["config"]["roles"] = json!({"kind":"selected","roleIds":["role:manager"]});
    call(
        &mut c,
        "plugin.update",
        json!({"id":first["id"],"config":first["config"]}),
    );
    let mut second = second;
    second["roles"] = json!({"kind":"selected","roleIds":["role:rd"]});
    call(&mut c, "plugin.create", second);
}

#[test]
fn manually_conflicting_plugins_remain_visible_for_repair() {
    let dir = TempDir::new().unwrap();
    let plugins = dir.path().join("config/plugins");
    fs::create_dir_all(&plugins).unwrap();
    for (id, name, path) in [
        ("plugin:first", "First", "/machine/first.env"),
        ("plugin:second", "Second", "/machine/second.env"),
    ] {
        fs::write(
            plugins.join(format!("{name}.json")),
            json!({
                "id":id,
                "config":{
                    "name":name,
                    "endpoint":{"kind":"stdio","command":"mcp","args":[]},
                    "roles":{"kind":"all"},
                    "auth":{"kind":"pat","envNames":["SHARED_PAT"],"credentialFiles":[{"machineId":"machine:worker","path":path}]}
                }
            })
            .to_string(),
        )
        .unwrap();
    }
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("reader", None);
    let snapshot = c.rpc("events.resume", json!({}));
    let plugins = &snapshot["result"]["snapshot"]["plugins"];
    assert_eq!(plugins.as_array().unwrap().len(), 2, "{snapshot}");
    assert_eq!(plugins[0]["config"]["name"], "First", "{snapshot}");
}

#[test]
fn import_preview_lists_paths_and_copy_adds_selected_role() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("legacy");
    fs::create_dir(&source).unwrap();
    fs::write(
        source.join("reviewer.md"),
        "# Reviewer\n\nReview /old/worktree\nrepository=acme/troupe\nintegrationBranch=release/next\n",
    )
    .unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("importer", None);

    let candidates = call(
        &mut client,
        "config.previewImport",
        json!({"machineId":"machine:control","path":source}),
    );
    assert_eq!(candidates.as_array().unwrap().len(), 1);
    let candidate = &candidates[0];
    assert_eq!(candidate["projectFields"]["repository"], "acme/troupe");
    assert_eq!(
        candidate["projectFields"]["integrationBranch"],
        "release/next"
    );
    assert_eq!(candidate["absolutePaths"], json!(["/old/worktree"]));
    assert_eq!(candidate["linkAllowed"], true);
    assert_eq!(
        candidate["suggestedTarget"],
        json!({"kind":"role","name":"Reviewer"})
    );

    let role = call(
        &mut client,
        "config.import",
        json!({
            "source": candidate["source"],
            "target": {"kind":"role","name":"Reviewer"},
            "mode":"copy",
            "pathReplacements":{"/old/worktree":"/new/worktree"}
        }),
    );
    assert_eq!(role["resource"], "role");
    assert_eq!(
        call(&mut client, "role.list", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["config"]["name"] == "Reviewer")
            .unwrap()["config"]["instructions"],
        "# Reviewer\n\nReview /new/worktree\nrepository=acme/troupe\nintegrationBranch=release/next\n"
    );
    assert_eq!(
        call(&mut client, "role.list", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["config"]["name"] == "Reviewer")
            .unwrap()["config"]["writesCode"],
        false
    );
}

#[test]
fn linked_import_updates_original_and_reports_replaced_link_after_restart() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("legacy-role.md");
    fs::write(&source, "# Reviewer\n\nOld notes\n").unwrap();
    let server = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("importer", None);
    let candidates = call(
        &mut client,
        "config.previewImport",
        json!({"machineId":"machine:control","path":source}),
    );
    let role = call(
        &mut client,
        "config.import",
        json!({
            "source": candidates[0]["source"],
            "target": {"kind":"role","name":"Reviewer"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    let role_id = role["id"].as_str().unwrap().to_owned();
    let role_path = fs::read_link(&source).unwrap();
    assert_eq!(
        role_path.extension().and_then(|ext| ext.to_str()),
        Some("md")
    );
    assert!(role_path.starts_with(dir.path().join("config/roles")));

    let mut config = call(&mut client, "role.get", json!({"id":role_id}))["config"].clone();
    config["instructions"] = json!("Updated");
    call(
        &mut client,
        "role.update",
        json!({"id":role_id,"config":config}),
    );
    assert!(fs::read_to_string(&source).unwrap().contains("Updated"));

    fs::remove_file(&source).unwrap();
    fs::write(&source, "# Reviewer\n\nReplacement file\n").unwrap();
    drop(client);
    drop(server);
    let _server = start(dir.path());
    let mut restarted = Client::connect(dir.path());
    restarted.handshake("restarted", None);
    let imported = call(&mut restarted, "role.list", json!({}))
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == role_id)
        .unwrap()
        .clone();
    assert!(
        imported["config"]["instructions"]
            .as_str()
            .unwrap()
            .contains("Updated")
    );
    assert_eq!(imported["sourceLink"]["status"], "replaced");
}

#[test]
fn deleting_the_link_source_reports_a_broken_link_after_restart() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("missing-source.md");
    fs::write(&source, "Disconnected Role\n").unwrap();
    let control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("broken-link", None);
    let role = call(
        &mut client,
        "config.import",
        json!({
            "source":{"path":source},
            "target":{"kind":"role","name":"Disconnected Role"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    fs::remove_file(&source).unwrap();
    drop(client);
    drop(control);
    let _restarted = start(dir.path());
    let mut restarted = Client::connect(dir.path());
    restarted.handshake("broken-link-restarted", None);
    let imported = call(&mut restarted, "role.get", json!({"id":role["id"]}));
    assert_eq!(imported["sourceLink"]["status"], "broken");
}

#[test]
fn import_project_rules_preserves_project_fields_and_links_legacy_rules() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("project-rules.md");
    fs::write(&source, "Prohibit publishing /srv/troupe\n").unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("importer", None);
    let project = call(
        &mut client,
        "project.create",
        project("Application", "Original rules"),
    );
    let candidates = call(
        &mut client,
        "config.previewImport",
        json!({"machineId":"machine:control","path":source}),
    );
    let key = call(
        &mut client,
        "config.import",
        json!({
            "source": candidates[0]["source"],
            "target": {"kind":"projectRules","projectId":project["id"]},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    assert_eq!(key, json!({"resource":"project","id":project["id"]}));
    let imported = call(&mut client, "project.get", json!({"id":project["id"]}));
    assert_eq!(imported["config"]["name"], "Application");
    assert_eq!(
        imported["config"]["rules"],
        "Prohibit publishing /srv/troupe\n"
    );
    assert_eq!(imported["rulesLink"]["status"], "intact");

    let mut config = imported["config"].clone();
    config["rules"] = json!("Changed rules");
    call(
        &mut client,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    assert!(
        fs::read_to_string(source)
            .unwrap()
            .contains("Changed rules")
    );
}

#[test]
fn import_replaces_only_selected_paths_once() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("paths.md");
    fs::write(
        &source,
        "A /home/x/workspace/troupe\nB /home/x/workspace/troupe\nC /home/x/workspace/troupe-wt/a\nD /a/x\nE /a/x\nF ~/workspace/troupe\nG /to-spec\nH /tmp\nI /home/x/workspace/troupe-wt/<agent>\nJ /home/x/troupe-review/pr-<number>\nK /home/x/troupe-review/pr-<number>\nL /home/x/Ωé\nM /home/x/path,\nN https://example.com/a/b\nO /data\nP /mnt\nQ /my-command\nR ~/\n",
    )
    .unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("importer", None);
    let candidate = call(
        &mut client,
        "config.previewImport",
        json!({"machineId":"machine:control","path":source}),
    );
    assert_eq!(
        candidate[0]["absolutePaths"],
        json!([
            "/home/x/workspace/troupe",
            "/home/x/workspace/troupe-wt/a",
            "/a/x",
            "~/workspace/troupe",
            "/tmp",
            "/home/x/workspace/troupe-wt/",
            "/home/x/troupe-review/pr-",
            "/home/x/",
            "/home/x/path",
            "/data",
            "/mnt",
            "/my-command"
        ])
    );
    let role = call(
        &mut client,
        "config.import",
        json!({
            "source": candidate[0]["source"],
            "target": {"kind":"role","name":"Path"},
            "mode":"copy",
            "pathReplacements": {"/home/x/workspace/troupe":"/new/troupe","/a/x":"/b/x","/b/x":"/c/x","~/workspace/troupe":"~/new/troupe","/home/x/troupe-review/pr-":"/new/reviews/","/home/x/":"/new/home/","/home/x/path":"/new/home/path","/data":"/new/data","/mnt":"/new/mnt"}
        }),
    );
    let imported = call(&mut client, "role.get", json!({"id":role["id"]}));
    assert_eq!(
        imported["config"]["instructions"],
        "A /new/troupe\nB /new/troupe\nC /home/x/workspace/troupe-wt/a\nD /b/x\nE /b/x\nF ~/new/troupe\nG /to-spec\nH /tmp\nI /home/x/workspace/troupe-wt/<agent>\nJ /new/reviews/<number>\nK /new/reviews/<number>\nL /new/home/Ωé\nM /new/home/path,\nN https://example.com/a/b\nO /new/data\nP /new/mnt\nQ /my-command\nR ~/\n"
    );
}

#[test]
fn invalid_project_rules_import_keeps_existing_config() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("rules.md");
    fs::write(&source, "## Allowed actions\n- Merge\n").unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("importer", None);
    let project = call(
        &mut client,
        "project.create",
        project("Application", "Project notes"),
    );
    let profile = profile(&mut client);
    let role = call(
        &mut client,
        "role.create",
        json!({"name":"Delivery","instructions":"## Prohibited actions\n- Merge"}),
    );
    let team = call(
        &mut client,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"Project group","roles":[member(&role["id"], &profile["id"], "")]}}),
    );
    let reply = client.rpc(
        "config.import",
        json!({
            "source":{"machineId":"machine:control","path":source},
            "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"copy",
            "pathReplacements":{}
        }),
    );
    assert_eq!(reply["error"]["code"], 1001);
    assert_eq!(
        call(&mut client, "project.get", json!({"id":project["id"]}))["config"]["rules"],
        "Project notes"
    );
    let link_reply = client.rpc(
        "config.import",
        json!({
            "source":{"machineId":"machine:control","path":source},
            "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    assert_eq!(link_reply["error"]["code"], 1001);
    assert!(fs::symlink_metadata(&source).unwrap().file_type().is_file());
    assert!(
        client.rpc(
            "team.resolveRole",
            json!({"projectId":project["id"],"teamId":team["id"],"roleId":role["id"]}),
        )["error"]
            .is_null()
    );
}

#[test]
fn deleting_linked_entries_restores_original_files() {
    let dir = TempDir::new().unwrap();
    let role_source = dir.path().join("role.md");
    let rules_source = dir.path().join("rules.md");
    fs::write(&role_source, "Old Role\n").unwrap();
    fs::write(&rules_source, "Old rules\n").unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("importer", None);
    let role = call(
        &mut client,
        "config.import",
        json!({
            "source":{"machineId":"machine:control","path":role_source},
            "target":{"kind":"role","name":"Old Role"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    let mut role_config = call(&mut client, "role.get", json!({"id":role["id"]}))["config"].clone();
    role_config["instructions"] = json!("Current Role body\n");
    call(
        &mut client,
        "role.update",
        json!({"id":role["id"],"config":role_config}),
    );
    call(&mut client, "role.delete", json!({"id":role["id"]}));
    assert!(fs::symlink_metadata(&role_source).unwrap().is_file());
    assert_eq!(
        fs::read_to_string(&role_source).unwrap(),
        "Current Role body\n"
    );

    let project = call(
        &mut client,
        "project.create",
        project("Application", "Original rules"),
    );
    call(
        &mut client,
        "config.import",
        json!({
            "source":{"machineId":"machine:control","path":rules_source},
            "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    let mut project_config =
        call(&mut client, "project.get", json!({"id":project["id"]}))["config"].clone();
    project_config["rules"] = json!("Current Project rules\n");
    call(
        &mut client,
        "project.update",
        json!({"id":project["id"],"config":project_config}),
    );
    call(&mut client, "project.delete", json!({"id":project["id"]}));
    assert!(fs::symlink_metadata(&rules_source).unwrap().is_file());
    assert_eq!(
        fs::read_to_string(&rules_source).unwrap(),
        "Current Project rules\n"
    );
}

#[test]
fn copying_project_rules_detaches_an_existing_link() {
    let dir = TempDir::new().unwrap();
    let linked_source = dir.path().join("linked-rules.md");
    let copied_source = dir.path().join("copied-rules.md");
    fs::write(&linked_source, "Old rules\n").unwrap();
    let relinked_source = dir.path().join("relinked-rules.md");
    fs::write(&relinked_source, "Relink rules\n").unwrap();
    fs::write(&copied_source, "Copy rules\n").unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("importer", None);
    let project = call(
        &mut client,
        "project.create",
        project("Application", "Initial rules"),
    );
    call(
        &mut client,
        "config.import",
        json!({
            "source":{"machineId":"machine:control","path":linked_source},
            "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    call(
        &mut client,
        "config.import",
        json!({
            "source":{"path":relinked_source},
            "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    assert!(fs::symlink_metadata(&linked_source).unwrap().is_file());
    assert_eq!(fs::read_to_string(&linked_source).unwrap(), "Old rules\n");
    assert!(
        fs::symlink_metadata(&relinked_source)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    call(
        &mut client,
        "config.import",
        json!({
            "source":{"machineId":"machine:control","path":copied_source},
            "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"copy",
            "pathReplacements":{}
        }),
    );
    let imported = call(&mut client, "project.get", json!({"id":project["id"]}));
    assert_eq!(imported["config"]["rules"], "Copy rules\n");
    assert_eq!(imported["rulesLink"], Value::Null);
    assert!(fs::symlink_metadata(&linked_source).unwrap().is_file());
    assert_eq!(fs::read_to_string(&linked_source).unwrap(), "Old rules\n");
    assert!(fs::symlink_metadata(&relinked_source).unwrap().is_file());
    assert_eq!(
        fs::read_to_string(&relinked_source).unwrap(),
        "Relink rules\n"
    );
    assert!(fs::symlink_metadata(&copied_source).unwrap().is_file());
    assert_eq!(fs::read_to_string(&copied_source).unwrap(), "Copy rules\n");
}

#[test]
fn import_rejects_remote_machine_and_config_sources() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("role.md");
    fs::write(&source, "Old Role\n").unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("importer", None);
    let remote = client.rpc(
        "config.previewImport",
        json!({"machineId":"machine:other","path":source}),
    );
    assert_eq!(remote["error"]["code"], -32602);
    let remote_import = client.rpc(
        "config.import",
        json!({
            "source":{"machineId":"machine:other","path":source},
            "target":{"kind":"role","name":"Remote"},
            "mode":"copy",
            "pathReplacements":{}
        }),
    );
    assert_eq!(remote_import["error"]["code"], -32602);
    let shipped = dir.path().join("config/roles/reviewer.md");
    let rejected = client.rpc(
        "config.import",
        json!({
            "source":{"machineId":"machine:control","path":shipped},
            "target":{"kind":"role","name":"Nested"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    assert_eq!(rejected["error"]["code"], -32602);
    assert!(fs::symlink_metadata(&shipped).unwrap().is_file());

    let text = dir.path().join("instructions.txt");
    fs::write(&text, "Text").unwrap();
    assert_eq!(
        client.rpc("config.previewImport", json!({"path":text}),)["error"]["code"],
        -32602
    );
    let linked = dir.path().join("linked.md");
    std::os::unix::fs::symlink(&source, &linked).unwrap();
    assert_eq!(
        client.rpc("config.previewImport", json!({"path":linked}),)["error"]["code"],
        -32602
    );
}

#[test]
fn import_without_machine_uses_the_control_plane_filesystem() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("role.md");
    fs::write(&source, "Local Role\n").unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("importer", None);
    let candidates = call(&mut client, "config.previewImport", json!({"path":source}));
    assert_eq!(candidates[0]["linkAllowed"], true);
}

#[test]
fn desktop_files_are_copied_from_the_request_and_never_linked() {
    let dir = TempDir::new().unwrap();
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    db.execute_batch(
        "PRAGMA user_version=2;
         CREATE TABLE desktops(client TEXT PRIMARY KEY,machine TEXT NOT NULL);
         CREATE TABLE events(sequence INTEGER PRIMARY KEY AUTOINCREMENT,event TEXT NOT NULL,created INTEGER NOT NULL);
         CREATE INDEX events_by_date ON events(created);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO desktops VALUES(?1,?2)",
        rusqlite::params![
            "desktop",
            json!({
                "id":"machine:desk",
                "address":{"kind":"desktop","clientId":"desktop"},
                "config":{"name":"Desktop","canSleep":true,"profileId":null},
                "setup":{"kind":"ready"},
                "hcMachineId":null,
                "connection":"offline",
                "hcVersion":null,
                "hcVersionStatus":"unknown",
                "cliHealth":[],
                "toolHealth":[]
            })
            .to_string()
        ],
    )
    .unwrap();
    drop(db);
    let shadowed = dir.path().join("qa.md");
    fs::write(&shadowed, "Same filename on control plane host\n").unwrap();
    let shadowed = shadowed.to_str().unwrap();
    let desktop_text = "# QA\n\nWrite result to /Users/me/runs\nrepository=acme/troupe\n";
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("desktop", None);

    let candidates = call(
        &mut client,
        "config.previewImport",
        json!({"machineId":"machine:desk","path":shadowed,"content":desktop_text}),
    );
    assert_eq!(
        candidates,
        json!([{
            "source":{"machineId":"machine:desk","path":shadowed},
            "absolutePaths":["/Users/me/runs"],
            "linkAllowed":false,
            "suggestedTarget":{"kind":"role","name":"QA"},
            "projectFields":{"name":null,"repository":"acme/troupe","integrationBranch":null,"hostingUrl":null,"trackerUrl":null,"worktreeRoot":null,"prepareCommand":null,"cleanupCommand":null}
        }])
    );
    let unregistered = call(
        &mut client,
        "config.previewImport",
        json!({"path":"/Users/me/roles/qa.md","content":desktop_text}),
    );
    assert_eq!(unregistered[0]["linkAllowed"], false);
    assert_eq!(
        unregistered[0]["source"],
        json!({"machineId":null,"path":"/Users/me/roles/qa.md"})
    );

    let source = json!({"machineId":"machine:desk","path":shadowed,"content":desktop_text});
    let linked = client.rpc(
        "config.import",
        json!({"source":source,"target":{"kind":"role","name":"Desktop test"},"mode":"link","pathReplacements":{}}),
    );
    assert_eq!(linked["error"]["code"], -32602, "{linked}");
    assert!(
        linked["error"]["message"]
            .as_str()
            .unwrap()
            .contains("must be copied"),
        "{linked}"
    );
    assert!(
        fs::symlink_metadata(dir.path().join("qa.md"))
            .unwrap()
            .is_file()
    );

    let key = call(
        &mut client,
        "config.import",
        json!({
            "source":source,
            "target":{"kind":"role","name":"Desktop test"},
            "mode":"copy",
            "pathReplacements":{"/Users/me/runs":"~/.troupe/runs"}
        }),
    );
    assert_eq!(key["resource"], "role");
    let roles = call(&mut client, "role.list", json!({}));
    let role = roles
        .as_array()
        .unwrap()
        .iter()
        .find(|role| role["id"] == key["id"])
        .unwrap();
    assert_eq!(role["config"]["name"], "Desktop test");
    assert_eq!(
        role["config"]["instructions"],
        "# QA\n\nWrite result to ~/.troupe/runs\nrepository=acme/troupe\n"
    );
    assert!(role["sourceLink"].is_null(), "{role}");

    let project = call(
        &mut client,
        "project.create",
        project("Application", "Original rules"),
    );
    call(
        &mut client,
        "config.import",
        json!({
            "source":{"path":"/Users/me/rules.md","content":"Desktop rules\n"},
            "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"copy",
            "pathReplacements":{}
        }),
    );
    let project = call(&mut client, "project.get", json!({"id":project["id"]}));
    assert_eq!(project["config"]["rules"], "Desktop rules\n");
    assert!(project["rulesLink"].is_null(), "{project}");

    for (input, why) in [
        (
            json!({"machineId":"machine:desk","path":shadowed}),
            "Desktop source missing body",
        ),
        (
            json!({"path":"/Users/me/notes.txt","content":"Text"}),
            "Invalid Markdown",
        ),
        (
            json!({"path":"roles/qa.md","content":"Relative path"}),
            "Relative path",
        ),
        (
            json!({"machineId":"machine:control","path":shadowed,"content":"Local"}),
            "Body with local source",
        ),
    ] {
        let reply = client.rpc("config.previewImport", input);
        assert_eq!(reply["error"]["code"], -32602, "{why}: {reply}");
    }
    let oversized = client.rpc(
        "config.previewImport",
        json!({"path":"/Users/me/huge.md","content":"a".repeat(8 * 1024 * 1024 + 1)}),
    );
    assert_eq!(oversized["error"]["code"], -32602, "{oversized}");
    let mut other = Client::connect(dir.path());
    other.handshake("other-desktop", None);
    let foreign = other.rpc(
        "config.previewImport",
        json!({"machineId":"machine:desk","path":"/Users/me/qa.md","content":desktop_text}),
    );
    assert_eq!(foreign["error"]["code"], -32602, "{foreign}");
}

#[test]
fn clients_read_import_link_problems_before_writing_and_after_repair() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let connect = || {
        let mut client = Client::connect(dir.path());
        client.handshake("import-health", None);
        client
    };
    let mut client = connect();
    let status = |c: &mut Client| call(c, "control.info", json!({}))["importLinksProblem"].clone();
    assert!(status(&mut client).is_null());
    let source = dir.path().join("rules.md");
    fs::write(&source, "Project rules").unwrap();
    let project = call(
        &mut client,
        "project.create",
        project("Project", "Initial rules"),
    );
    let target = json!({"kind":"projectRules","projectId":project["id"]});
    call(
        &mut client,
        "config.import",
        json!({
            "source":{"path":source}, "target":target, "mode":"link", "pathReplacements":{}
        }),
    );
    let index = dir.path().join("config/.import-links.json");
    let backup = fs::read(&index).unwrap();
    let snapshot = call(&mut connect(), "events.resume", json!({}));
    let cursor = &snapshot["latest"];
    for (contents, reason) in [(Some("{bad"), "corrupt"), (None, "missing")] {
        match contents {
            Some(text) => fs::write(&index, text).unwrap(),
            None => fs::remove_file(&index).unwrap(),
        }
        let problem = status(&mut client);
        let message = problem
            .as_str()
            .expect("control.info should report the link index problem");
        assert!(
            message.contains(index.to_str().unwrap()) && message.contains(reason),
            "{message}"
        );
        for (params, mode) in [
            (json!({}), "snapshot"),
            (json!({"lastSequence":cursor}), "delta"),
        ] {
            let result = call(&mut connect(), "events.resume", params);
            assert_eq!(result["mode"], mode);
            assert_eq!(result["importLinksProblem"], problem);
        }
        let team = call(
            &mut client,
            "team.create",
            json!({"projectId":project["id"],"config":{"name":"Removable","roles":[]}}),
        );
        call(&mut client, "team.delete", json!({"id":team["id"]}));
        let copy = dir.path().join("copy.md");
        fs::write(&copy, "Different rules").unwrap();
        for (method, input) in [
            ("project.delete", json!({"id":project["id"]})),
            (
                "config.import",
                json!({"target":target,"source":{"path":copy},"mode":"copy","pathReplacements":{}}),
            ),
        ] {
            let reply = client.rpc(method, input);
            assert_eq!(reply["error"]["code"], -32602, "{method}: {reply}");
            assert!(
                reply["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains(index.to_str().unwrap())
            );
        }
        assert_eq!(
            call(&mut client, "project.get", json!({"id":project["id"]}))["config"]["rules"],
            "Project rules"
        );
        assert!(fs::read_link(&source).unwrap().is_file());
        match contents {
            Some(text) => assert_eq!(fs::read_to_string(&index).unwrap(), text),
            None => assert_eq!(
                fs::metadata(&index).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            ),
        }
        fs::write(&index, &backup).unwrap();
        assert!(status(&mut client).is_null());
        assert!(
            call(
                &mut connect(),
                "events.resume",
                json!({"lastSequence":cursor})
            )["importLinksProblem"]
                .is_null()
        );
        assert_eq!(
            call(&mut client, "project.get", json!({"id":project["id"]}))["rulesLink"]["status"],
            "intact"
        );
    }
}

fn next_links_problem(watcher: &Client, started: std::time::Instant) -> (Value, Vec<Value>) {
    let mut before = Vec::new();
    loop {
        let message = watcher.receive();
        assert_eq!(message["method"], "events.push", "{message}");
        let event = message["params"]["record"]["event"].clone();
        if event["kind"] == "importLinksProblemChanged" {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(2),
                "{:?}",
                started.elapsed()
            );
            return (event["problem"].clone(), before);
        }
        before.push(event);
    }
}

#[test]
fn connected_clients_receive_import_link_problems_and_repairs_within_two_seconds() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("import-links-writer", None);
    let source = dir.path().join("rules.md");
    fs::write(&source, "Project rules").unwrap();
    let project = call(
        &mut client,
        "project.create",
        project("Project", "Initial rules"),
    );
    call(
        &mut client,
        "config.import",
        json!({
            "source":{"path":source},
            "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    let index = dir.path().join("config/.import-links.json");
    let backup = fs::read(&index).unwrap();
    let mut watcher = Client::connect(dir.path());
    watcher.handshake("import-links-watcher", None);
    let resumed = call(&mut watcher, "events.resume", json!({}));
    assert!(resumed["importLinksProblem"].is_null(), "{resumed}");
    let rules_link = |events: &[Value]| {
        events
            .iter()
            .rev()
            .find(|event| event["change"]["entity"]["value"]["id"] == project["id"])
            .map(|event| event["change"]["entity"]["value"]["rulesLink"]["status"].clone())
    };

    for (contents, reason) in [(Some("{bad"), "corrupt"), (None, "missing")] {
        let started = std::time::Instant::now();
        match contents {
            Some(text) => fs::write(&index, text).unwrap(),
            None => fs::remove_file(&index).unwrap(),
        }
        let (problem, before) = next_links_problem(&watcher, started);
        let message = problem.as_str().expect("a broken index pushes its problem");
        assert!(
            message.contains(index.to_str().unwrap()) && message.contains(reason),
            "{message}"
        );
        if contents.is_some() {
            assert_eq!(rules_link(&before), Some(Value::Null), "{before:?}");
        }

        let started = std::time::Instant::now();
        let restored = dir.path().join("config/restored-links.tmp");
        fs::write(&restored, &backup).unwrap();
        fs::rename(&restored, &index).unwrap();
        let (problem, before) = next_links_problem(&watcher, started);
        assert!(problem.is_null(), "{problem}");
        assert_eq!(rules_link(&before), Some(json!("intact")), "{before:?}");
    }
}

#[test]
fn corrupt_import_links_do_not_block_configuration_interfaces() {
    let dir = TempDir::new().unwrap();
    let control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("corrupt-links", None);
    let source = dir.path().join("linked.md");
    fs::write(&source, "Linked body\n").unwrap();
    let role = call(
        &mut client,
        "config.import",
        json!({
            "source":{"path":source},
            "target":{"kind":"role","name":"Corrupt record Role"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    fs::write(dir.path().join("config/.import-links.json"), "{broken").unwrap();

    assert!(client.rpc("role.list", json!({}))["error"].is_null());
    let delete = client.rpc("role.delete", json!({"id":role["id"]}));
    assert_eq!(delete["error"]["code"], -32602);
    assert!(
        fs::symlink_metadata(&source)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(fs::read_link(&source).unwrap().exists());
    assert_eq!(
        fs::read_to_string(dir.path().join("config/.import-links.json")).unwrap(),
        "{broken"
    );
    let second_source = dir.path().join("second-linked.md");
    fs::write(&second_source, "Second linked body\n").unwrap();
    let second_import = client.rpc(
        "config.import",
        json!({
            "source":{"path":second_source},
            "target":{"kind":"role","name":"Second corrupt record Role"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    assert_eq!(second_import["error"]["code"], -32602);
    assert!(
        fs::symlink_metadata(&second_source)
            .unwrap()
            .file_type()
            .is_file()
    );
    assert_eq!(
        fs::read_to_string(&second_source).unwrap(),
        "Second linked body\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("config/.import-links.json")).unwrap(),
        "{broken"
    );
    let project = call(
        &mut client,
        "project.create",
        project("Corrupt record Project", "Original rules"),
    );
    let project_source = dir.path().join("project-linked.md");
    fs::write(&project_source, "Project link body\n").unwrap();
    let project_import = client.rpc(
        "config.import",
        json!({
            "source":{"path":project_source},
            "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    assert_eq!(project_import["error"]["code"], -32602);
    assert!(
        fs::symlink_metadata(&project_source)
            .unwrap()
            .file_type()
            .is_file()
    );
    assert_eq!(
        fs::read_to_string(&project_source).unwrap(),
        "Project link body\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("config/.import-links.json")).unwrap(),
        "{broken"
    );
    let team = call(
        &mut client,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"Also broken Team","roles":[]}}),
    );
    let team_path = fs::read_dir(dir.path().join("config/teams"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            fs::read_to_string(path)
                .unwrap_or_default()
                .contains(team["id"].as_str().unwrap())
        })
        .unwrap();
    let team_content = fs::read(&team_path).unwrap();
    fs::write(&team_path, "{broken").unwrap();
    assert!(!client.rpc("team.list", json!({}))["error"].is_null());
    assert!(client.rpc("role.list", json!({}))["error"].is_null());
    fs::write(&team_path, team_content).unwrap();
    let role = client.rpc(
        "role.create",
        json!({"name":"Restored Role","instructions":"Body"}),
    );
    assert!(role["error"].is_null(), "{role}");

    drop(client);
    drop(control);
    let _restarted = start(dir.path());
    let mut restarted = Client::connect(dir.path());
    restarted.handshake("corrupt-links-restarted", None);
    assert!(restarted.rpc("project.list", json!({}))["error"].is_null());
}

#[test]
fn missing_import_links_rejects_link_mutations_without_breaking_sources() {
    let dir = TempDir::new().unwrap();
    let control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("missing-links", None);
    let source = dir.path().join("missing-index.md");
    fs::write(&source, "Missing index body\n").unwrap();
    let role = call(
        &mut client,
        "config.import",
        json!({
            "source":{"path":source},
            "target":{"kind":"role","name":"Missing index Role"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    drop(client);
    drop(control);
    fs::remove_file(dir.path().join("config/.import-links-state")).unwrap();
    let control = start(dir.path());
    fs::remove_file(dir.path().join("config/.import-links.json")).unwrap();
    let mut client = Client::connect(dir.path());
    client.handshake("missing-links", None);

    let delete = client.rpc("role.delete", json!({"id":role["id"]}));
    assert_eq!(delete["error"]["code"], -32602);
    assert!(
        fs::symlink_metadata(&source)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(fs::read_link(&source).unwrap().exists());

    let second_source = dir.path().join("second-missing-index.md");
    fs::write(&second_source, "Second missing index body\n").unwrap();
    let import = client.rpc(
        "config.import",
        json!({
            "source":{"path":second_source},
            "target":{"kind":"role","name":"Second missing index Role"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    assert_eq!(import["error"]["code"], -32602);
    assert!(
        fs::symlink_metadata(&second_source)
            .unwrap()
            .file_type()
            .is_file()
    );
    assert_eq!(
        fs::read_to_string(&second_source).unwrap(),
        "Second missing index body\n"
    );

    drop(client);
    drop(control);
    let _restarted = start(dir.path());
    let mut restarted = Client::connect(dir.path());
    restarted.handshake("missing-links-restarted", None);
    let delete_after_restart = restarted.rpc("role.delete", json!({"id":role["id"]}));
    assert_eq!(delete_after_restart["error"]["code"], -32602);
    assert!(
        fs::symlink_metadata(&source)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn replacing_and_reimporting_the_same_project_rules_reestablishes_the_link() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("relink", None);
    let project = call(&mut c, "project.create", project("Project", "Initial"));
    let source = dir.path().join("legacy.md");
    fs::write(&source, "Old rules").unwrap();
    let import = json!({"source":{"path":source},"target":{"kind":"projectRules","projectId":project["id"]},"mode":"link","pathReplacements":{}});
    call(&mut c, "config.import", import.clone());
    let edited = dir.path().join("edited.md");
    fs::write(&edited, "User-edited rules").unwrap();
    fs::rename(edited, &source).unwrap();
    let args = json!({"id":project["id"]});
    assert_eq!(
        call(&mut c, "project.get", args.clone())["rulesLink"]["status"],
        "replaced"
    );
    call(&mut c, "config.import", import);
    let project = call(&mut c, "project.get", args.clone());
    assert_eq!(project["rulesLink"]["status"], "intact");
    assert_eq!(project["config"]["rules"], "User-edited rules");
    assert!(fs::symlink_metadata(&source).unwrap().is_symlink());
    assert!(
        fs::read_to_string(&source)
            .unwrap()
            .ends_with("User-edited rules")
    );
    let mut config = project["config"].clone();
    config["rules"] = json!("New Troupe rules");
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    assert!(
        fs::read_to_string(&source)
            .unwrap()
            .ends_with("New Troupe rules")
    );
    call(&mut c, "project.delete", args);
    assert_eq!(fs::read_to_string(source).unwrap(), "New Troupe rules");
}

#[test]
fn renamed_imported_role_reports_its_broken_link_and_restores_the_body_on_delete() {
    check_renamed_role(false);
}

#[test]
fn renamed_role_with_a_legacy_path_key_restores_the_body_on_delete() {
    check_renamed_role(true);
}

fn check_renamed_role(legacy_index: bool) {
    let dir = TempDir::new().unwrap();
    let mut control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("renamed", None);
    let source = dir.path().join("old-role.md");
    fs::write(&source, "Role body").unwrap();
    let role = call(
        &mut c,
        "config.import",
        json!({
            "source":{"path":source}, "target":{"kind":"role","name":"Renamed"},
            "mode":"link", "pathReplacements":{}
        }),
    );
    let file = fs::read_link(&source).unwrap();
    if legacy_index {
        let records = json!({(file.to_str().unwrap()):{"originalPath":source,"targetPath":file}});
        fs::write(
            dir.path().join("config/.import-links.json"),
            serde_json::to_vec(&records).unwrap(),
        )
        .unwrap();
    }
    fs::rename(&file, file.with_file_name("renamed.md")).unwrap();
    drop(c);
    drop(control);
    control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("renamed", None);
    let args = json!({"id":role["id"]});
    assert_eq!(
        call(&mut c, "role.get", args.clone())["sourceLink"],
        json!({
            "originalPath":source, "status":"broken"
        })
    );
    call(&mut c, "role.delete", args);
    assert!(fs::symlink_metadata(&source).unwrap().is_file());
    assert_eq!(fs::read_to_string(source).unwrap(), "Role body");
    drop(control);
}

#[test]
fn unwritable_import_index_leaves_both_role_and_project_sources_untouched() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("index-permissions", None);
    let config = dir.path().join("config");
    let project = call(
        &mut c,
        "project.create",
        project("Project", "Original rules"),
    );
    let source = dir.path().join("legacy.md");
    fs::write(&source, "Imported text").unwrap();
    let roles = call(&mut c, "role.list", json!({}));
    let permissions = fs::metadata(&config).unwrap().permissions();
    for target in [
        json!({"kind":"role","name":"New Role"}),
        json!({"kind":"projectRules","projectId":project["id"]}),
    ] {
        fs::set_permissions(&config, fs::Permissions::from_mode(0o500)).unwrap();
        let reply = c.rpc(
            "config.import",
            json!({
                "source":{"path":source}, "target":target, "mode":"link","pathReplacements":{}
            }),
        );
        fs::set_permissions(&config, permissions.clone()).unwrap();
        assert_eq!(reply["error"]["code"], -32602);
        assert!(fs::symlink_metadata(&source).unwrap().is_file());
        assert_eq!(fs::read_to_string(&source).unwrap(), "Imported text");
        assert_eq!(call(&mut c, "role.list", json!({})), roles);
        assert_eq!(
            call(&mut c, "project.get", json!({"id":project["id"]})),
            project
        );
    }
}

#[test]
fn failed_link_import_leaves_configuration_unchanged() {
    let dir = TempDir::new().unwrap();
    let source_dir = dir.path().join("read-only");
    fs::create_dir(&source_dir).unwrap();
    let source = source_dir.join("role.md");
    fs::write(&source, "Must survive\n").unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("link-failure", None);

    let mut permissions = fs::metadata(&source_dir).unwrap().permissions();
    permissions.set_mode(0o500);
    fs::set_permissions(&source_dir, permissions).unwrap();
    let reply = client.rpc(
        "config.import",
        json!({
            "source":{"path":source},
            "target":{"kind":"role","name":"Must survive"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    let mut restored_permissions = fs::metadata(&source_dir).unwrap().permissions();
    restored_permissions.set_mode(0o700);
    fs::set_permissions(&source_dir, restored_permissions).unwrap();

    assert_eq!(reply["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&source).unwrap(), "Must survive\n");
    assert!(
        call(&mut client, "role.list", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .all(|role| role["config"]["name"] != "Must survive")
    );

    let target_failure_source = dir.path().join("target-failure.md");
    fs::write(
        &target_failure_source,
        "Restore after target write failure\n",
    )
    .unwrap();
    let roles_dir = dir.path().join("config/roles");
    let mut roles_permissions = fs::metadata(&roles_dir).unwrap().permissions();
    roles_permissions.set_mode(0o500);
    fs::set_permissions(&roles_dir, roles_permissions).unwrap();
    let target_failure = client.rpc(
        "config.import",
        json!({
            "source":{"path":target_failure_source},
            "target":{"kind":"role","name":"Restore after target write failure"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    let mut roles_restored = fs::metadata(&roles_dir).unwrap().permissions();
    roles_restored.set_mode(0o700);
    fs::set_permissions(&roles_dir, roles_restored).unwrap();
    assert_eq!(target_failure["error"]["code"], -32602);
    assert_eq!(
        fs::read_to_string(&target_failure_source).unwrap(),
        "Restore after target write failure\n"
    );

    let project = call(
        &mut client,
        "project.create",
        project("Link failure Project", "Original rules"),
    );
    let prior_source = dir.path().join("prior-rules.md");
    fs::write(&prior_source, "Original rules").unwrap();
    call(
        &mut client,
        "config.import",
        json!({
            "source":{"path":prior_source}, "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"link","pathReplacements":{}
        }),
    );
    let index = dir.path().join("config/.import-links.json");
    let prior_index = fs::read(&index).unwrap();
    let project_source_dir = dir.path().join("project-read-only");
    fs::create_dir(&project_source_dir).unwrap();
    let project_source = project_source_dir.join("rules.md");
    fs::write(&project_source, "Unwritten Project\n").unwrap();
    let mut project_permissions = fs::metadata(&project_source_dir).unwrap().permissions();
    project_permissions.set_mode(0o500);
    fs::set_permissions(&project_source_dir, project_permissions).unwrap();
    let project_reply = client.rpc(
        "config.import",
        json!({
            "source":{"path":project_source},
            "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    let mut project_restored = fs::metadata(&project_source_dir).unwrap().permissions();
    project_restored.set_mode(0o700);
    fs::set_permissions(&project_source_dir, project_restored).unwrap();
    assert_eq!(project_reply["error"]["code"], -32602);
    assert_eq!(fs::read(&index).unwrap(), prior_index);
    assert!(fs::symlink_metadata(&prior_source).unwrap().is_symlink());
    assert_eq!(
        call(&mut client, "project.get", json!({"id":project["id"]}))["config"]["rules"],
        "Original rules"
    );
    assert!(
        fs::symlink_metadata(&project_source)
            .unwrap()
            .file_type()
            .is_file()
    );

    let project_target_source = dir.path().join("project-target-failure.md");
    fs::write(
        &project_target_source,
        "Restore after Project target write failure\n",
    )
    .unwrap();
    let projects_dir = dir.path().join("config/projects");
    let mut projects_permissions = fs::metadata(&projects_dir).unwrap().permissions();
    projects_permissions.set_mode(0o500);
    fs::set_permissions(&projects_dir, projects_permissions).unwrap();
    let project_target_reply = client.rpc(
        "config.import",
        json!({
            "source":{"path":project_target_source},
            "target":{"kind":"projectRules","projectId":project["id"]},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    let mut projects_restored = fs::metadata(&projects_dir).unwrap().permissions();
    projects_restored.set_mode(0o700);
    fs::set_permissions(&projects_dir, projects_restored).unwrap();
    assert_eq!(project_target_reply["error"]["code"], -32602);
    assert_eq!(fs::read(&index).unwrap(), prior_index);
    assert_eq!(
        fs::read_to_string(&project_target_source).unwrap(),
        "Restore after Project target write failure\n"
    );
}

#[test]
fn deleting_the_invalid_plugin_repairs_the_catalog() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("repair-delete", None);
    let cfg = json!({"name":"Test","endpoint":{"kind":"stdio","command":"mcp","args":[]},"roles":{"kind":"all"},"auth":{"kind":"none"}});
    let good = call(&mut c, "plugin.create", cfg.clone());
    let bad = call(&mut c, "plugin.create", cfg);
    let suffix = bad["id"].as_str().unwrap().strip_prefix("plugin:").unwrap();
    let path = dir.path().join(format!("config/plugins/{suffix}.json"));
    let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    doc["config"]["endpoint"]["command"] = json!("");
    fs::write(&path, doc.to_string()).unwrap();
    assert!(c.rpc("plugin.delete", json!({"id":good["id"]}))["error"].is_object());
    call(&mut c, "plugin.delete", json!({"id":bad["id"]}));
    assert_eq!(call(&mut c, "plugin.list", json!({})), json!([good]));
    assert!(!path.exists());
}

#[test]
fn deleting_the_invalid_project_repairs_its_machine_reference() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("repair-project", None);
    let item = call(&mut c, "project.create", project("Repair", ""));
    let path = fs::read_dir(dir.path().join("config/projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let text = fs::read_to_string(&path).unwrap();
    let changed = text
        .replacen(
            r#""primaryMachineId":"machine:one""#,
            r#""primaryMachineId":"machine:other""#,
            1,
        )
        .replacen(
            r#""primaryMachineId": "machine:one""#,
            r#""primaryMachineId": "machine:other""#,
            1,
        );
    assert_ne!(text, changed);
    fs::write(&path, changed).unwrap();
    assert!(c.rpc("project.list", json!({}))["error"].is_object());
    call(&mut c, "project.delete", json!({"id":item["id"]}));
    assert!(!path.exists());
}

#[test]
fn cli_profile_launch_flags_are_validated_before_create_and_update() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("profiles", None);
    let created = call(
        &mut c,
        "cliProfile.create",
        json!({
            "name":"Work","cli":"codex","model":"gpt-5.4","flags":["-p","work"]
        }),
    );
    assert_eq!(created["config"]["flags"], json!(["-p", "work"]));
    let id = &created["id"];
    for flags in [
        json!(["-p=work"]),
        json!(["--profile", "work"]),
        json!(["-pwork", "--verbose"]),
        json!([
            "--profile=work",
            "--dangerously-bypass-hook-trust",
            "--sandbox",
            "read-only",
            "--ask-for-approval",
            "never"
        ]),
    ] {
        let updated = call(
            &mut c,
            "cliProfile.update",
            json!({
                "id":id,"config":{"name":"Updated","cli":"codex","model":"gpt-5.4","flags":flags}
            }),
        );
        assert_eq!(updated["config"]["flags"], flags);
    }

    let profiles = dir.path().join("config/cli-profiles");
    let path = fs::read_dir(&profiles)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read(&path).unwrap();
    let snapshot = call(&mut c, "events.resume", json!({}));
    for (cli, model, flags, expected) in [
        ("codex", "m", vec!["-C", "/tmp"], "-C"),
        ("codex", "m", vec!["-C/tmp"], "-C"),
        ("codex", "m", vec!["--cd=/tmp"], "--cd"),
        ("codex", "m", vec!["--cd"], "--cd"),
        ("codex", "m", vec!["-m", "override"], "-m"),
        ("codex", "m", vec!["-moverride"], "-m"),
        ("codex", "m", vec!["--model=override"], "--model"),
        ("codex", "m", vec!["--no-daemon"], "--no-daemon"),
        ("codex", "m", vec!["-p"], "-p"),
        ("codex", "m", vec!["-p", ""], "-p"),
        ("codex", "m", vec!["-p", &"x".repeat(65)], "-p"),
        ("codex", "m", vec!["-p", "../x"], "-p"),
        ("codex", "m", vec!["--profile", "-x"], "--profile"),
        ("codex", "m", vec!["--profile="], "--profile"),
        ("codex", "m", vec!["-p=x\\y"], "-p"),
        ("codex", "m", vec!["-px..y"], "-p"),
        ("codex", "m", vec!["-p", "bad/name"], "-p"),
        ("codex", "m", vec!["-p", "$(bad)"], "-p"),
        (
            "codex",
            "m",
            vec!["-p", "work", "--profile=other"],
            "Duplicate",
        ),
        (
            "codex",
            "m",
            vec!["--profile", "work", "-pwork"],
            "Duplicate",
        ),
        ("codex", "m", vec!["-p=work", "-p", "other"], "Duplicate"),
        (
            "codex",
            "m",
            vec!["-pwork", "--profile", "other"],
            "Duplicate",
        ),
        ("codex", "m", vec!["-p", "dev_1.2"], "-p"),
        ("codex", "m", vec!["--profile=a.b"], "--profile"),
        ("codex", "m", vec!["-p.hidden"], "-p"),
        ("claude", "m", vec!["--model"], "--model"),
        ("claude", "m", vec!["--settings"], "--settings"),
        ("claude", "m", vec!["--settings=other"], "--settings"),
        (
            "claude",
            "m",
            vec!["--append-system-prompt-file"],
            "--append-system-prompt-file",
        ),
        ("claude", "m", vec!["--resume=session"], "--resume"),
        ("claude", "m", vec!["-r"], "-r"),
        ("agy", "m", vec!["--model=other"], "--model"),
        ("agy", "m", vec!["--settings"], "--settings"),
        ("agy", "m", vec!["--conversation"], "--conversation"),
        ("agy", "m", vec!["--conversation=other"], "--conversation"),
        ("agy", "m", vec!["-r"], "-r"),
        ("agy", "m", vec!["--resume"], "--resume"),
        ("agy", "m", vec![""], "flags"),
        ("claude", "m", vec!["   "], "flags"),
        ("codex", "m", vec!["--x\0y"], "flags"),
        ("codex", "m", vec!["--x\ny"], "flags"),
        ("codex", "  ", vec![], "model"),
    ] {
        let config = json!({"name":"Rejected","cli":cli,"model":model,"flags":flags});
        for (method, input) in [
            ("cliProfile.create", config.clone()),
            ("cliProfile.update", json!({"id":id,"config":config})),
        ] {
            let reply = c.rpc(method, input);
            assert_eq!(
                reply["error"]["code"], -32602,
                "{method} must reject conflicting or duplicate launch flags {flags:?} before saving: {reply}"
            );
            assert!(
                reply["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains(expected),
                "{method} {flags:?}: {reply}"
            );
        }
    }
    assert_eq!(fs::read_dir(profiles).unwrap().count(), 1);
    assert_eq!(fs::read(&path).unwrap(), saved);
    let after = call(&mut c, "events.resume", json!({}));
    assert_eq!(after["latest"], snapshot["latest"]);
    assert_eq!(
        after["snapshot"]["cliProfiles"],
        snapshot["snapshot"]["cliProfiles"]
    );

    drop(c);
    drop(_control);
    let mut legacy: Value = serde_json::from_slice(&saved).unwrap();
    legacy["config"]["flags"] = json!(["--no-daemon"]);
    fs::write(path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let _control = start(dir.path());
    let mut reader = Client::connect(dir.path());
    reader.handshake("legacy", None);
    let restored = call(&mut reader, "cliProfile.get", json!({"id":id}));
    assert_eq!(restored["config"]["flags"], legacy["config"]["flags"]);
    profile(&mut reader);
}

#[test]
fn cli_profile_machine_id_round_trips_and_remains_backward_compatible() {
    let dir = TempDir::new().unwrap();
    let control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("profiles", None);

    let unbound = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Unbound","cli":"codex","model":"gpt-5.4","flags":[]}),
    );
    assert!(unbound["config"].get("machineId").is_none(), "{unbound}");

    let bound = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Bound","cli":"codex","model":"gpt-6.2-astra","reasoning":"high","flags":[],"machineId":"machine:gpu-box"}),
    );
    assert_eq!(bound["config"]["machineId"], "machine:gpu-box", "{bound}");

    let invalid = c.rpc(
        "cliProfile.create",
        json!({"name":"Bad","cli":"codex","model":"gpt-5.4","flags":[],"machineId":"bad-id"}),
    );
    assert_eq!(invalid["error"]["code"], -32602, "{invalid}");

    let snapshot = call(&mut c, "events.resume", json!({}))["snapshot"]["cliProfiles"].clone();
    let rows = snapshot.as_array().unwrap();
    let found_bound = rows.iter().find(|r| r["id"] == bound["id"]).unwrap();
    let found_unbound = rows.iter().find(|r| r["id"] == unbound["id"]).unwrap();
    assert_eq!(found_bound["config"]["machineId"], "machine:gpu-box");
    assert!(found_unbound["config"].get("machineId").is_none());

    drop(c);
    drop(control);
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("profiles-reload", None);
    assert_eq!(
        call(&mut c, "cliProfile.get", json!({"id":bound["id"]}))["config"]["machineId"],
        "machine:gpu-box"
    );
    assert!(
        call(&mut c, "cliProfile.get", json!({"id":unbound["id"]}))["config"]
            .get("machineId")
            .is_none()
    );
}

#[test]
fn minimal_project_config_creates_and_survives_restart_with_empty_team() {
    let dir = TempDir::new().unwrap();
    let vault = dir.path().join("DemoVault");
    fs::create_dir_all(&vault).unwrap();
    let control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("minimal-project", None);

    let created = call(
        &mut c,
        "project.create",
        json!({
            "name": "DemoVault",
            "primaryMachineId": "machine:local",
            "repositories": [{"machineId": "machine:local", "path": vault}]
        }),
    );
    assert_eq!(created["config"]["name"], "DemoVault");
    assert_eq!(created["config"]["repository"], "");
    assert_eq!(created["config"]["integrationBranch"], "");
    assert_eq!(created["config"]["hostingUrl"], "");
    assert_eq!(created["config"]["worktreeRoot"], "");
    assert_eq!(created["config"]["rules"], "");
    assert_eq!(created["hostingAccess"], "unsupported");

    let empty_name = c.rpc(
        "project.create",
        json!({
            "name": "   ",
            "primaryMachineId": "machine:local",
            "repositories": [{"machineId": "machine:local", "path": vault}]
        }),
    );
    assert_eq!(empty_name["error"]["code"], -32602, "{empty_name}");

    let empty_path = c.rpc(
        "project.create",
        json!({
            "name": "BadPath",
            "primaryMachineId": "machine:local",
            "repositories": [{"machineId": "machine:local", "path": ""}]
        }),
    );
    assert_eq!(empty_path["error"]["code"], -32602, "{empty_path}");

    let cli = profile(&mut c);
    let empty_team = call(
        &mut c,
        "team.create",
        json!({"projectId": created["id"], "config": {"name": "Manager Only", "roles": []}}),
    );
    assert_eq!(empty_team["config"]["roles"], json!([]));
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": created["id"],
            "config": {
                "name": "Vault Manager",
                "scope": "notes",
                "defaultTeamId": empty_team["id"],
                "cliOrder": [cli["id"]],
                "handbook": ""
            }
        }),
    );
    assert_eq!(manager["config"]["defaultTeamId"], empty_team["id"]);

    drop(c);
    drop(control);
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("minimal-project-reload", None);
    let reloaded = call(&mut c, "project.get", json!({"id": created["id"]}));
    assert_eq!(reloaded["config"]["name"], "DemoVault");
    assert_eq!(reloaded["hostingAccess"], "unsupported");
}

#[test]
fn project_board_free_layout_rejects_collisions_and_pins_into_the_first_gap() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("layout", None);
    let id = call(&mut client, "project.create", project("Grid", ""))["id"].clone();
    let read = json!({"projectId":id});
    let initial = call(&mut client, "projectBoard.get", read.clone());
    let mut layout = initial["layout"].as_array().unwrap().clone();
    assert_eq!(layout.len(), 2);
    assert_eq!(initial["widgets"].as_array().unwrap().len(), 3);
    let write = |revision: u64, items: &[Value]| json!({"projectId":id,"expectedRevision":revision,"layout":items});
    let pin = |revision: u64, pinned: bool| json!({"projectId":id,"expectedRevision":revision,"widgetId":"builtin:churn-files","pinned":pinned});
    layout[0]["y"] = json!(4);
    layout[1]["x"] = json!(0);
    layout[1]["w"] = json!(1);
    let moved = call(&mut client, "projectBoard.setLayout", write(0, &layout));
    assert_eq!(moved["layout"], json!(layout));
    for (field, value) in [
        ("y", json!(4)),
        ("x", json!(4)),
        ("h", json!(3)),
        ("w", json!(0)),
        ("mode", json!("heatmap")),
        ("widgetId", layout[0]["widgetId"].clone()),
    ] {
        let mut invalid = layout.clone();
        invalid[1][field] = value;
        assert_eq!(
            client.rpc("projectBoard.setLayout", write(1, &invalid))["error"]["code"],
            -32602
        );
    }
    assert_eq!(
        client.rpc("projectBoard.setPinned", pin(0, true))["error"]["data"]["currentRevision"],
        1
    );
    let pinned = call(&mut client, "projectBoard.setPinned", pin(1, true));
    assert_eq!(pinned["layout"][2]["x"], 1);
    assert_eq!(pinned["layout"][2]["y"], 0);
    assert_eq!(pinned["layout"][2]["widgetId"], "builtin:churn-files");
    let removed = call(&mut client, "projectBoard.setPinned", pin(2, false));
    assert_eq!(removed["layout"], moved["layout"]);
    assert_eq!(removed["widgets"], initial["widgets"]);
    let restored = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId":id,"expectedRevision":3}),
    );
    assert_eq!(restored["layout"], pinned["layout"]);
    assert_eq!(restored["undoDepth"], 2);
    assert_eq!(
        call(&mut client, "projectBoard.get", read)["layout"],
        pinned["layout"]
    );
}

#[test]
fn project_board_upgrades_unconfigured_layout_once_and_preserves_an_empty_canvas() {
    let dir = TempDir::new().unwrap();
    let control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("grid", None);
    let id = call(&mut client, "project.create", project("Upgrade", ""))["id"].clone();
    let file = dir
        .path()
        .join("config/project-boards")
        .join(format!("{}.json", id.as_str().unwrap()));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        &file,
        r#"{"revision":4,"customWidgets":[],"builtinOverrides":{},"layout":[]}"#,
    )
    .unwrap();
    let read = json!({"projectId":id});
    let defaults = call(&mut client, "projectBoard.get", read.clone());
    assert_eq!(defaults["revision"], 4);
    assert_eq!(defaults["layout"][0]["widgetId"], "builtin:module-heatmap");
    assert_eq!(defaults["layout"][1]["widgetId"], "builtin:change-locality");
    call(
        &mut client,
        "projectBoard.setLayout",
        json!({"projectId":id,"expectedRevision":4,"layout":[]}),
    );
    drop((client, control));
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("reopen", None);
    let empty = call(&mut client, "projectBoard.get", read);
    assert_eq!(empty["layout"], json!([]));
    assert_eq!(empty["revision"], 5);
}

#[test]
fn project_board_adds_hosting_defaults_to_an_existing_troupe_default_layout() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("upgrade", None);
    let overview = "builtin:troupe-debt-overview";
    let trend = "builtin:troupe-debt-trend";
    let defaults = json!([
        {"widgetId":"builtin:module-heatmap","mode":"heatmap","x":0,"y":0,"w":2,"h":2},
        {"widgetId":"builtin:change-locality","mode":"line","x":2,"y":0,"w":2,"h":2},
        {"widgetId":overview,"mode":"progress","x":0,"y":2,"w":2,"h":2},
        {"widgetId":trend,"mode":"line","x":2,"y":2,"w":2,"h":2}
    ]);
    let mut moved = defaults.clone();
    moved[2]["y"] = json!(5);
    for (name, layout) in [
        ("Default", &defaults),
        ("Moved", &moved),
        ("Empty", &json!([])),
    ] {
        let mut config = project(name, "");
        config["hostingUrl"] = json!("https://github.com/example/troupe");
        let id = call(&mut client, "project.create", config)["id"].clone();
        let file = dir
            .path()
            .join("config/project-boards")
            .join(format!("{}.json", id.as_str().unwrap()));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            serde_json::to_vec(&json!({
                "revision": 4, "layoutInitialized": true,
                "layout": layout, "detectedBuiltins": [overview, trend]
            }))
            .unwrap(),
        )
        .unwrap();
        let read = json!({"projectId":id});
        let upgraded = call(&mut client, "projectBoard.get", read.clone());
        let mut expected = layout.as_array().unwrap().clone();
        if name == "Default" {
            expected.extend([
                json!({"widgetId":"builtin:ci-health","mode":"kpi","x":0,"y":4,"w":1,"h":1}),
                json!({"widgetId":"builtin:pr-first-pass","mode":"line","x":1,"y":4,"w":1,"h":1}),
                json!({"widgetId":"builtin:pr-cadence","mode":"kpi","x":2,"y":4,"w":1,"h":1}),
            ]);
        }
        assert_eq!(upgraded["layout"], json!(expected), "{name}");
        assert_eq!(
            call(&mut client, "projectBoard.get", read)["layout"],
            upgraded["layout"]
        );
    }
}

#[test]
fn project_board_collector_approval_tracks_exact_spec_through_crud_and_undo() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("collector-editor", None);
    let project_id = call(&mut client, "project.create", project("Collector", ""))["id"].clone();
    let mut widget = json!({
        "id":"coverage", "title":"Coverage", "modes":["kpi"],
        "collector":{"command":"printf","args":["%s","a b"],"workingMode":"L0","envAllowlist":["TZ","CI","TZ"]}
    });
    let upsert = |client: &mut Client, revision: u64, widget: &Value| {
        call(
            client,
            "projectBoard.upsertWidget",
            json!({"projectId":project_id,"expectedRevision":revision,"widget":widget,"pin":true}),
        )
    };
    let board = upsert(&mut client, 0, &widget);
    assert_eq!(
        board["customWidgets"][0]["collector"]["envAllowlist"],
        json!(["CI", "TZ"])
    );
    assert_eq!(board["approvals"][0]["status"], "PendingApproval");
    let fingerprint = board["approvals"][0]["fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        fingerprint,
        "652b7ba50f7571ff40afae41f866a0ac1e511790a5bdfcb658765c12606bb9e5"
    );
    assert!(
        board["approvals"][0]["commandPreview"]
            .as_str()
            .unwrap()
            .contains("a b")
    );
    let decide = |revision: u64, fingerprint: &str| json!({"projectId":project_id,"expectedRevision":revision,"widgetId":"coverage","fingerprint":fingerprint,"approve":false});
    let rejected = call(
        &mut client,
        "projectBoard.decideApproval",
        decide(1, &fingerprint),
    );
    assert_eq!(rejected["approvals"][0]["status"], "Rejected");
    widget["title"] = json!("Coverage by day");
    widget["collector"]["envAllowlist"] = json!(["CI", "TZ"]);
    let same = upsert(&mut client, 1, &widget);
    assert_eq!(same["approvals"], rejected["approvals"]);
    widget["collector"]["args"][1] = json!("a  b");
    let changed = upsert(&mut client, 2, &widget);
    assert_eq!(changed["approvals"][0]["status"], "PendingApproval");
    assert_ne!(changed["approvals"][0]["fingerprint"], fingerprint);
    assert_eq!(
        client.rpc("projectBoard.decideApproval", decide(3, &fingerprint))["error"]["code"],
        -32602
    );
    let delete = |revision: u64, id: &str| json!({"projectId":project_id,"expectedRevision":revision,"widgetId":id});
    assert_eq!(
        client.rpc("projectBoard.deleteWidget", delete(2, "coverage"))["error"]["code"],
        1008
    );
    assert_eq!(
        client.rpc(
            "projectBoard.deleteWidget",
            delete(3, "builtin:churn-files")
        )["error"]["code"],
        -32602
    );
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    let good = json!({"status":"ok","kpi":{"headline":"72"}});
    let diagnostic = json!({"kind":"schema_mismatch","exitCode":0,"stderrTail":"","missingFields":["kpi.headline"],"truncated":false});
    db.execute("INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,health_status,payload,widget_generation) VALUES(?1,'coverage',1,'ok',?2,1)",
        rusqlite::params![project_id.as_str(),good.to_string()]).unwrap();
    db.execute("INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,health_status,diagnosis,widget_generation) VALUES(?1,'coverage',2,'error',?2,1)",
        rusqlite::params![project_id.as_str(),diagnostic.to_string()]).unwrap();
    let removed = call(
        &mut client,
        "projectBoard.deleteWidget",
        delete(3, "coverage"),
    );
    assert_eq!(removed["approvals"], json!([]));
    for view in [
        removed.clone(),
        call(
            &mut client,
            "projectBoard.get",
            json!({"projectId":project_id}),
        ),
    ] {
        assert!(view["diagnostics"].get("coverage").is_none());
        assert!(view["snapshots"].get("coverage").is_none());
    }
    assert!(
        !removed["layout"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["widgetId"] == "coverage")
    );
    let restored = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId":project_id,"expectedRevision":4}),
    );
    assert_eq!(restored["approvals"], changed["approvals"]);
    assert_eq!(restored["diagnostics"]["coverage"], diagnostic);
    assert_eq!(restored["snapshots"]["coverage"], good);
    let original = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId":project_id,"expectedRevision":5}),
    );
    assert_eq!(original["approvals"][0]["fingerprint"], fingerprint);
    assert_eq!(original["approvals"][0]["status"], "PendingApproval");
}

#[test]
fn project_board_rechecks_collector_file_edits_and_publishes_approval_changes() {
    let dir = TempDir::new().unwrap();
    let server = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("collector-editor", None);
    let project_id = call(&mut client, "project.create", project("Collector", ""))["id"].clone();
    let widget = json!({"id":"clock","title":"Clock","modes":["kpi"],
        "collector":{"command":"date","args":[],"workingMode":"L0","envAllowlist":[]}});
    let board = call(
        &mut client,
        "projectBoard.upsertWidget",
        json!({
            "projectId":project_id,"expectedRevision":0,"widget":widget,"pin":false
        }),
    );
    let request = json!({"projectId":project_id});
    let old = board["approvals"][0]["fingerprint"].as_str().unwrap();
    let rejected = call(
        &mut client,
        "projectBoard.decideApproval",
        json!({
            "projectId":project_id,"expectedRevision":1,"widgetId":"clock","fingerprint":old,"approve":false
        }),
    );
    drop((client, server));
    let _server = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("collector-reader", None);
    assert_eq!(
        call(&mut client, "projectBoard.get", request.clone())["approvals"],
        rejected["approvals"]
    );
    let mut observer = Client::connect(dir.path());
    observer.handshake("collector-observer", None);
    call(&mut observer, "events.resume", json!({}));
    let path = dir
        .path()
        .join("config/project-boards")
        .join(format!("{}.json", project_id.as_str().unwrap()));
    let mut spec: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    spec["customWidgets"][0]["collector"]["workingMode"] = json!("L2");
    fs::write(&path, serde_json::to_vec(&spec).unwrap()).unwrap();
    let manual = client.rpc(
        "projectBoard.refreshWidget",
        json!({"projectId":project_id,"widgetId":"clock"}),
    );
    assert_eq!(manual["error"]["code"], -32602);
    let latest = call(&mut client, "projectBoard.get", request);
    let approval = &latest["approvals"][0];
    assert_eq!(approval["status"], "PendingApproval");
    assert_ne!(approval["fingerprint"], old);
    assert_eq!(latest["revision"], 2);
    let expected = json!({
        "kind":"projectCollectorApprovalChanged","projectId":project_id,"widgetId":"clock"
    });
    loop {
        let pushed = observer.receive();
        assert_eq!(pushed["method"], "events.push");
        if pushed["params"]["record"]["event"] == expected {
            break;
        }
    }
}

#[test]
fn project_board_template_credentials_in_display_widgets_reject_the_entire_import() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("template-credentials", None);
    let id = call(&mut client, "project.create", project("Destination", ""))["id"].clone();
    let read = json!({"projectId":id,"observeOnly":true});
    let before = call(&mut client, "projectBoard.get", read.clone());
    let fake = ["ghp_", "simulatedtestvalue"].concat();
    let error = client.rpc(
        "projectBoard.importTemplate",
        json!({"projectId":id,"expectedRevision":before["revision"],"template":{
            "schemaVersion":1,"widgets":[
                {"id":"safe","title":"Safe","modes":["kpi"]},
                {"id":"unsafe","title":fake,"modes":["kpi"]}
            ]
        }}),
    )["error"]
        .clone();
    assert_eq!(error["code"], -32602);
    assert!(!error.to_string().contains(&fake));
    let after = call(&mut client, "projectBoard.get", read);
    for field in ["revision", "undoDepth", "widgets"] {
        assert_eq!(after[field], before[field], "{field}");
    }
}

#[test]
fn project_board_template_credentials_are_checked_after_command_path_conversion() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("template-credentials", None);
    let id = call(&mut client, "project.create", project("Source", ""))["id"].clone();
    call(
        &mut client,
        "projectBoard.upsertWidget",
        json!({"projectId":id,"expectedRevision":0,"widget":{
            "id":"checks","title":"Checks","modes":["kpi"],
            "collector":{"command":"/opt/tools/TOKEN=example","workingMode":"L2"}
        }}),
    );
    let reply = client.rpc("projectBoard.exportTemplate", json!({"projectId":id}));
    assert_eq!(reply["error"]["code"], -32602);
    assert!(!reply.to_string().contains("TOKEN=example"));
}

#[test]
fn project_board_template_export_is_portable_and_rejects_credentials() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("template-export", None);
    let mut config = project("Source", "");
    config["hostingUrl"] = json!("https://github.com/example/source");
    config["repositories"].as_array_mut().unwrap().push(json!({
        "machineId":"machine:two","path":"/repo/quality"
    }));
    let id = call(&mut client, "project.create", config)["id"].clone();
    let widget = json!({"id":"checks","title":"Checks","modes":["kpi"],"collector":{
        "command":"/usr/bin/git","args":["--root=/home/test/private folder","--report=/repo/quality/check","--json"],"workingMode":"L2","envAllowlist":[]
    }});
    let board = call(
        &mut client,
        "projectBoard.upsertWidget",
        json!({
            "projectId":id,"expectedRevision":0,"widget":widget,"pin":true
        }),
    );
    let request = json!({"projectId":id,"widgetId":"checks"});
    let single = call(&mut client, "projectBoard.exportTemplate", request.clone());
    assert_eq!(single["schemaVersion"], 1);
    assert_eq!(single["widgets"][0]["id"], "checks");
    assert!(single.get("layout").is_none());
    assert_eq!(single["widgets"][0]["collector"]["command"], "git");
    assert_eq!(
        single["widgets"][0]["collector"]["args"],
        json!(["--root=<local-path>", "--report=./quality/check", "--json"])
    );
    let whole = call(
        &mut client,
        "projectBoard.exportTemplate",
        json!({"projectId":id}),
    );
    assert_eq!(whole["widgets"], single["widgets"]);
    assert_eq!(whole["layout"], board["layout"]);
    assert!(
        whole["layout"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["widgetId"] == "builtin:ci-health")
    );
    assert_eq!(whole.as_object().unwrap().len(), 3);
    for private in [
        "private folder",
        "/home/test",
        "approval",
        "snapshot",
        "projectId",
        "fingerprint",
    ] {
        assert!(!whole.to_string().contains(private), "{private}");
    }
    let file = dir
        .path()
        .join("config/project-boards")
        .join(format!("{}.json", id.as_str().unwrap()));
    let mut saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    saved["customWidgets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"legacy","title":"","provider":{"private":"/source/machine"}}));
    fs::write(&file, serde_json::to_vec(&saved).unwrap()).unwrap();
    let mixed = call(
        &mut client,
        "projectBoard.exportTemplate",
        json!({"projectId":id}),
    );
    let legacy = json!({"id":"legacy","title":"","modes":["kpi"]});
    assert_eq!(mixed["widgets"][1], legacy);
    let one = call(
        &mut client,
        "projectBoard.exportTemplate",
        json!({"projectId":id,"widgetId":"legacy"}),
    );
    assert_eq!(one["widgets"], json!([legacy]));
    let target = call(&mut client, "project.create", project("Destination", ""))["id"].clone();
    let imported = call(
        &mut client,
        "projectBoard.importTemplate",
        json!({"projectId":target,"expectedRevision":0,"template":mixed}),
    );
    assert!(imported["widgets"].as_array().unwrap().contains(&legacy));
    assert!(
        !imported["layout"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["widgetId"] == "builtin:ci-health")
    );
    assert_eq!(imported["approvals"].as_array().unwrap().len(), 1);
    let fake = ["ghp_", "simulatedtestvalue"].concat();
    saved["customWidgets"][0]["collector"]["args"] = json!([fake]);
    fs::write(&file, serde_json::to_vec(&saved).unwrap()).unwrap();
    let error = client.rpc("projectBoard.exportTemplate", request)["error"].clone();
    assert_eq!(error["code"], -32602);
    assert!(!error.to_string().contains(&fake));
}

#[test]
fn project_board_template_rewrites_local_widget_ids_and_layout_references() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("template-paths", None);
    let id = call(&mut client, "project.create", project("Source paths", ""))["id"].clone();
    let samples = [
        ("-I/home/private/include", "<local-path>"),
        ("--folder=/local", "--folder=<local-path>"),
        ("--config:/home/alice/cfg", "<local-path>"),
        ("~/private", "<local-path>"),
        (r"-IC:\Users\alice\inc", "<local-path>"),
        (r"\\server\private", "<local-path>"),
        ("jq '.done / .total // 0'", "jq '.done / .total // 0'"),
        (r"\\d+", r"\\d+"),
        (r"\\d+\\s+", r"\\d+\\s+"),
        (
            "https://example.org/checks?path=/docs",
            "https://example.org/checks?path=/docs",
        ),
        ("docs/report.json", "docs/report.json"),
    ];
    let widget = json!({"id":"custom:/Users/alice/coverage","title":"CI / CD","modes":["kpi"],
        "collector":{"command":"/repo/scripts/quality","args":samples.map(|(input, _)| input),"workingMode":"L2"}});
    call(
        &mut client,
        "projectBoard.upsertWidget",
        json!({"projectId":id,"expectedRevision":0,"widget":widget,"pin":true}),
    );
    let whole = call(
        &mut client,
        "projectBoard.exportTemplate",
        json!({"projectId":id}),
    );
    let single = call(
        &mut client,
        "projectBoard.exportTemplate",
        json!({"projectId":id,"widgetId":widget["id"]}),
    );
    assert_eq!(whole["widgets"], single["widgets"]);
    let declaration = &whole["widgets"][0];
    assert_ne!(declaration["id"], widget["id"]);
    assert_eq!(declaration["title"], "CI / CD");
    assert_eq!(declaration["collector"]["command"], "./scripts/quality");
    assert_eq!(whole["layout"][2]["widgetId"], declaration["id"]);
    assert_eq!(
        declaration["collector"]["args"],
        json!(samples.map(|(_, portable)| portable))
    );
    assert!(!whole.to_string().contains("/Users/alice"));
}

#[test]
fn project_board_template_copies_have_distinct_titles_across_repeated_imports() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("template-copies", None);
    let project = call(&mut client, "project.create", project("Copies", ""))["id"].clone();
    let widget = |id: &str, title: &str| json!({"id":id,"title":title,"modes":["kpi"]});
    let import = |revision: u64, widgets: Vec<Value>| {
        json!({
            "projectId":project,"expectedRevision":revision,"conflictPolicy":"copy",
            "template":{"schemaVersion":1,"widgets":widgets}
        })
    };
    let handoffs = widget("handoffs", "Team handoffs");
    let mut quality = widget("quality", "Quality");
    quality["collector"] = json!({"command":"date","workingMode":"L2"});
    call(
        &mut client,
        "projectBoard.importTemplate",
        import(
            0,
            vec![
                handoffs.clone(),
                quality.clone(),
                widget("other", "Quality copy"),
            ],
        ),
    );
    call(
        &mut client,
        "projectBoard.importTemplate",
        import(
            1,
            vec![
                handoffs.clone(),
                quality.clone(),
                widget("reserved", "Quality copy 2"),
            ],
        ),
    );
    let board = call(
        &mut client,
        "projectBoard.importTemplate",
        import(2, vec![handoffs, quality]),
    );
    for (id, title) in [
        ("handoffs", "Team handoffs"),
        ("handoffs-copy", "Team handoffs copy"),
        ("handoffs-copy-2", "Team handoffs copy 2"),
        ("quality-copy", "Quality copy 3"),
        ("quality-copy-2", "Quality copy 4"),
    ] {
        let widget = board["widgets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|widget| widget["id"] == id)
            .unwrap();
        assert_eq!(widget["title"], title, "{id}");
    }
}

#[test]
fn project_board_template_import_merges_layout_resets_approval_and_undoes_atomically() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("template-import", None);
    let id = call(&mut client, "project.create", project("Target", ""))["id"].clone();
    let widget = |id: &str, title: &str| {
        json!({"id":id,"title":title,"modes":["kpi"],
        "collector":{"command":"date","workingMode":"L2"}})
    };
    let upserted = call(
        &mut client,
        "projectBoard.upsertWidget",
        json!({"projectId":id,
        "expectedRevision":0,"widget":widget("checks","Local checks"),"pin":true}),
    );
    let original = call(
        &mut client,
        "projectBoard.decideApproval",
        json!({"projectId":id,
        "expectedRevision":1,"widgetId":"checks","fingerprint":upserted["approvals"][0]["fingerprint"],"approve":true}),
    );
    let placement = |id: &str, x: u8| json!({"widgetId":id,"mode":"kpi","x":x,"y":0,"h":1,"w":1});
    let template = json!({"schemaVersion":1,"widgets":[widget("checks","Imported checks"),widget("runs","Runs")],
        "layout":[placement("checks",0),placement("runs",1)]});
    let import =
        |revision: u64| json!({"projectId":id,"expectedRevision":revision,"template":template});
    let skipped = call(&mut client, "projectBoard.importTemplate", import(1));
    assert_eq!(skipped["customWidgets"][0]["title"], "Local checks");
    assert_eq!(skipped["approvals"][0]["status"], "Approved");
    assert_eq!(skipped["approvals"][1]["status"], "PendingApproval");
    let prefix = original["layout"].as_array().unwrap();
    let layout = skipped["layout"].as_array().unwrap();
    assert_eq!(&layout[..prefix.len()], prefix);
    assert_eq!(
        layout.last().unwrap(),
        &json!({"widgetId":"runs","x":1,"y":2,"w":1,"h":1,"mode":"kpi"})
    );
    assert_eq!(skipped["undoDepth"], 2);
    let no_op = call(&mut client, "projectBoard.importTemplate", import(2));
    assert_eq!(no_op["revision"], 2);
    assert_eq!(no_op["undoDepth"], 2);
    assert_eq!(
        client.rpc("projectBoard.importTemplate", import(1))["error"]["code"],
        1008
    );
    let restored = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId":id,"expectedRevision":2}),
    );
    for field in ["customWidgets", "layout", "approvals", "undoDepth"] {
        assert_eq!(restored[field], original[field], "{field}");
    }
    let mut overwrite = import(3);
    overwrite["conflictPolicy"] = json!("overwrite");
    let merged = call(&mut client, "projectBoard.importTemplate", overwrite);
    assert_eq!(merged["customWidgets"][0]["title"], "Imported checks");
    assert_eq!(merged["approvals"][0]["status"], "PendingApproval");
    assert_eq!(
        merged["approvals"][0]["fingerprint"],
        original["approvals"][0]["fingerprint"]
    );
    assert_eq!(merged["layout"], skipped["layout"]);
    assert_eq!(
        client.rpc(
            "projectBoard.refreshWidget",
            json!({"projectId":id,"widgetId":"checks"})
        )["error"]["code"],
        -32602
    );
    let mut copy = import(4);
    copy["conflictPolicy"] = json!("copy");
    let copies = call(&mut client, "projectBoard.importTemplate", copy);
    let definitions = copies["customWidgets"].as_array().unwrap();
    assert_eq!(definitions.len(), 4);
    assert_eq!(copies["layout"].as_array().unwrap().len(), 6);
    for copied in &definitions[2..] {
        assert!(
            copies["layout"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["widgetId"] == copied["id"])
        );
    }
    let mut invalid = import(5);
    invalid["template"]["widgets"][0]["id"] = json!("new");
    invalid["template"]["layout"][0]["w"] = json!(9);
    assert_eq!(
        client.rpc("projectBoard.importTemplate", invalid)["error"]["code"],
        -32602
    );
    let current = call(
        &mut client,
        "projectBoard.get",
        json!({"projectId":id,"observeOnly":true}),
    );
    for field in [
        "revision",
        "undoDepth",
        "customWidgets",
        "layout",
        "approvals",
    ] {
        assert_eq!(current[field], copies[field], "{field}");
    }
}

#[test]
fn project_board_history_persists_labels_across_reopen_and_clears_on_external_edit() {
    let dir = TempDir::new().unwrap();
    let control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let created = call(&mut client, "project.create", project("Typed history", ""));
    let id = created["id"].clone();
    let profile_id = profile(&mut client)["id"].clone();
    let rd = member(&json!("role:rd"), &profile_id, "");
    let team = call(
        &mut client,
        "team.create",
        json!({"projectId":id,"config":{"name":"Core Team","roles":[rd]}}),
    );
    let manager_id = call(
        &mut client,
        "manager.create",
        json!({"projectId":id,"config":{"name":"Lead","scope":"","defaultTeamId":team["id"],"cliOrder":[profile_id],"handbook":""}}),
    )["id"]
        .clone();

    let initial = call(&mut client, "projectBoard.get", json!({"projectId":id}));
    assert_eq!(initial["history"], json!([]));

    let b1 = call(
        &mut client,
        "project.updateIntegrationBranch",
        json!({"projectId":id,"expectedRevision":0,"integrationBranch":"release/v1"}),
    );
    assert_eq!(b1["history"][0]["revision"], 1);
    assert_eq!(b1["history"][0]["kind"], "branch");
    assert_eq!(b1["history"][0]["label"], "Changed branch to release/v1");
    assert!(b1["history"][0]["createdAt"].as_i64().unwrap() > 0);

    let mut on_call = rd.clone();
    on_call["count"] = json!(0);
    let b2 = call(
        &mut client,
        "project.updateTeam",
        json!({"projectId":id,"managerId":manager_id,"expectedRevision":1,"roles":[on_call]}),
    );
    assert_eq!(b2["history"][0]["revision"], 2);
    assert_eq!(b2["history"][0]["kind"], "team");
    assert_eq!(b2["history"][0]["label"], "Updated Team \"Core Team\"");

    let b3 = call(
        &mut client,
        "projectBoard.setPinned",
        json!({"projectId":id,"expectedRevision":2,"widgetId":"builtin:churn-files","pinned":true}),
    );
    assert_eq!(b3["history"][0]["kind"], "layout");
    assert_eq!(b3["history"][0]["label"], "Added \"Top 10 churn files\"");

    let b4 = call(
        &mut client,
        "projectBoard.setPinned",
        json!({"projectId":id,"expectedRevision":3,"widgetId":"builtin:churn-files","pinned":false}),
    );
    assert_eq!(b4["history"][0]["label"], "Removed \"Top 10 churn files\"");

    let b5 = call(
        &mut client,
        "projectBoard.setLayout",
        json!({
            "projectId":id,
            "expectedRevision":4,
            "layout":[
                {"widgetId":"builtin:module-heatmap","x":0,"y":0,"w":2,"h":2,"mode":"table"},
                {"widgetId":"builtin:change-locality","x":2,"y":0,"w":2,"h":2,"mode":"line"}
            ]
        }),
    );
    assert_eq!(
        b5["history"][0]["label"],
        "Changed \"Module heatmap\" view to table"
    );

    let b6 = call(
        &mut client,
        "projectBoard.setLayout",
        json!({
            "projectId":id,
            "expectedRevision":5,
            "layout":[
                {"widgetId":"builtin:module-heatmap","x":0,"y":0,"w":1,"h":1,"mode":"table"},
                {"widgetId":"builtin:change-locality","x":2,"y":0,"w":2,"h":2,"mode":"line"}
            ]
        }),
    );
    assert_eq!(
        b6["history"][0]["label"],
        "Resized \"Module heatmap\" to 1×1"
    );

    let b7 = call(
        &mut client,
        "projectBoard.setLayout",
        json!({
            "projectId":id,
            "expectedRevision":6,
            "layout":[
                {"widgetId":"builtin:module-heatmap","x":1,"y":0,"w":1,"h":1,"mode":"table"},
                {"widgetId":"builtin:change-locality","x":2,"y":0,"w":2,"h":2,"mode":"line"}
            ]
        }),
    );
    assert_eq!(b7["history"][0]["label"], "Moved \"Module heatmap\"");

    let b8 = call(
        &mut client,
        "projectBoard.setLayout",
        json!({
            "projectId":id,
            "expectedRevision":7,
            "layout":[
                {"widgetId":"builtin:module-heatmap","x":2,"y":0,"w":1,"h":1,"mode":"table"},
                {"widgetId":"builtin:change-locality","x":0,"y":0,"w":2,"h":2,"mode":"line"}
            ]
        }),
    );
    assert_eq!(
        b8["history"][0]["label"],
        "Reordered \"Module heatmap\" and \"Change locality\""
    );

    let b9 = call(
        &mut client,
        "projectBoard.setLayout",
        json!({
            "projectId":id,
            "expectedRevision":8,
            "layout":[
                {"widgetId":"builtin:module-heatmap","x":0,"y":2,"w":4,"h":1,"mode":"heatmap"},
                {"widgetId":"builtin:change-locality","x":0,"y":0,"w":3,"h":2,"mode":"bar"}
            ]
        }),
    );
    assert_eq!(b9["history"][0]["label"], "Updated Widget layout");

    let custom_widget = json!({
        "id":"custom:checks",
        "title":"Checks",
        "modes":["kpi"],
        "collector":{"command":"checks","args":[],"workingMode":"L2","envAllowlist":[]}
    });
    let b10 = call(
        &mut client,
        "projectBoard.upsertWidget",
        json!({"projectId":id,"expectedRevision":9,"widget":custom_widget,"pin":false}),
    );
    assert_eq!(b10["history"][0]["label"], "Updated widget \"Checks\"");

    let b11 = call(
        &mut client,
        "projectBoard.deleteWidget",
        json!({"projectId":id,"expectedRevision":10,"widgetId":"custom:checks"}),
    );
    assert_eq!(b11["history"][0]["label"], "Removed widget \"Checks\"");

    let b12 = call(
        &mut client,
        "projectBoard.importTemplate",
        json!({
            "projectId":id,
            "expectedRevision":11,
            "template":{"schemaVersion":1,"widgets":[custom_widget]}
        }),
    );
    assert_eq!(b12["history"][0]["label"], "Imported board template");
    assert_eq!(b12["undoDepth"], 10);
    assert_eq!(b12["history"].as_array().unwrap().len(), 10);
    assert_eq!(b12["history"][9]["revision"], 3);

    drop((client, control));
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("reopened", None);
    let reopened = call(&mut client, "projectBoard.get", json!({"projectId":id}));
    assert_eq!(reopened["undoDepth"], 10);
    assert_eq!(reopened["history"], b12["history"]);

    let mut config = created["config"].clone();
    config["integrationBranch"] = json!("external-change");
    call(
        &mut client,
        "project.update",
        json!({"id":id,"config":config}),
    );
    let cleared = call(&mut client, "projectBoard.get", json!({"projectId":id}));
    assert_eq!(cleared["undoDepth"], 0);
    assert_eq!(cleared["history"], json!([]));
}

#[test]
fn project_board_history_deserializes_legacy_undo_rows_without_metadata() {
    let dir = TempDir::new().unwrap();
    let control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let id = call(&mut client, "project.create", project("Legacy rows", ""))["id"].clone();
    let profile_id = profile(&mut client)["id"].clone();
    let rd = member(&json!("role:rd"), &profile_id, "");
    let team = call(
        &mut client,
        "team.create",
        json!({"projectId":id,"config":{"name":"Legacy Team","roles":[rd]}}),
    );
    let manager_id = call(
        &mut client,
        "manager.create",
        json!({"projectId":id,"config":{"name":"Lead","scope":"","defaultTeamId":team["id"],"cliOrder":[profile_id],"handbook":""}}),
    )["id"]
        .clone();
    call(
        &mut client,
        "project.updateIntegrationBranch",
        json!({"projectId":id,"expectedRevision":0,"integrationBranch":"legacy-branch"}),
    );
    let mut on_call = rd.clone();
    on_call["count"] = json!(0);
    call(
        &mut client,
        "project.updateTeam",
        json!({"projectId":id,"managerId":manager_id,"expectedRevision":1,"roles":[on_call]}),
    );
    call(
        &mut client,
        "projectBoard.setPinned",
        json!({"projectId":id,"expectedRevision":2,"widgetId":"builtin:churn-files","pinned":true}),
    );
    drop((client, control));

    let config = dir.path().join("config");
    let marker = config.join(".migrated-private-teams-v1");
    if marker.exists() {
        fs::remove_file(marker).unwrap();
    }
    fs::write(
        config.join("teams/legacy.json"),
        json!({"id":"team:legacy","config":team["config"]}).to_string(),
    )
    .unwrap();
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    let rows: Vec<(u64, String)> = {
        let mut stmt = db
            .prepare("SELECT revision, snapshot FROM project_board_undo WHERE project_id=?1")
            .unwrap();
        stmt.query_map([id.as_str().unwrap()], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(rows.len(), 3);
    for (rev, raw) in rows {
        let mut value: Value = serde_json::from_str(&raw).unwrap();
        if value["change"]["Roles"].is_object() {
            value["change"] = json!({
                "SharedTeam":{"manager":manager_id,"shared":"team:legacy","copy":team["id"]}
            });
        }
        let object = value.as_object_mut().unwrap();
        object.remove("post_revision");
        object.remove("summary");
        object.remove("created_at");
        db.execute(
            "UPDATE project_board_undo SET snapshot=?1 WHERE project_id=?2 AND revision=?3",
            rusqlite::params![
                serde_json::to_string(&value).unwrap(),
                id.as_str().unwrap(),
                rev
            ],
        )
        .unwrap();
    }
    drop(db);

    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("reopened", None);
    let board = call(&mut client, "projectBoard.get", json!({"projectId":id}));
    assert_eq!(board["undoDepth"], 3);
    assert_eq!(
        board["history"],
        json!([
            {"revision":3,"kind":"layout","label":"Updated board layout"},
            {"revision":2,"kind":"team","label":"Updated Team"},
            {"revision":1,"kind":"branch","label":"Updated integration branch"}
        ])
    );
    let undone = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId":id,"expectedRevision":3,"steps":3}),
    );
    assert_eq!(undone["revision"], 4);
    assert_eq!(undone["undoDepth"], 0);
    assert_eq!(undone["history"], json!([]));
    assert_eq!(undone["integrationBranch"], "integration");
    assert_eq!(undone["managers"][0]["config"]["defaultTeamId"], team["id"]);
    assert_eq!(undone["teams"], json!([team]));
}

#[test]
fn project_board_multi_step_undo_is_atomic_across_layout_branch_and_team() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut client = Client::connect(dir.path());
    client.handshake("editor", None);
    let id = call(&mut client, "project.create", project("Multi step", ""))["id"].clone();
    let profile_id = profile(&mut client)["id"].clone();
    let rd = member(&json!("role:rd"), &profile_id, "Keep rule");
    let original_team = call(
        &mut client,
        "team.create",
        json!({"projectId":id,"config":{"name":"Multi step Roles","roles":[rd]}}),
    );
    let manager_id = call(
        &mut client,
        "manager.create",
        json!({"projectId":id,"config":{"name":"Lead","scope":"","defaultTeamId":original_team["id"],"cliOrder":[profile_id],"handbook":""}}),
    )["id"]
        .clone();
    let initial = call(&mut client, "projectBoard.get", json!({"projectId":id}));

    let mut step1_role = rd.clone();
    step1_role["count"] = json!(0);
    let s1 = call(
        &mut client,
        "project.updateTeam",
        json!({"projectId":id,"managerId":manager_id,"expectedRevision":0,"roles":[step1_role]}),
    );
    let private_team_id = s1["managers"][0]["config"]["defaultTeamId"].clone();
    assert_eq!(private_team_id, original_team["id"]);

    call(
        &mut client,
        "project.updateIntegrationBranch",
        json!({"projectId":id,"expectedRevision":1,"integrationBranch":"release/multi"}),
    );
    let mut step3_role = step1_role.clone();
    step3_role["overrides"] = json!("Keep rule\nExtra check");
    call(
        &mut client,
        "project.updateTeam",
        json!({"projectId":id,"managerId":manager_id,"expectedRevision":2,"roles":[step3_role]}),
    );
    let s4 = call(
        &mut client,
        "projectBoard.setPinned",
        json!({"projectId":id,"expectedRevision":3,"widgetId":"builtin:churn-files","pinned":true}),
    );
    assert_eq!(s4["revision"], 4);
    assert_eq!(s4["undoDepth"], 4);
    assert_eq!(s4["history"].as_array().unwrap().len(), 4);

    assert_eq!(
        client.rpc(
            "projectBoard.undo",
            json!({"projectId":id,"expectedRevision":4,"steps":0})
        )["error"]["code"],
        -32602
    );
    assert_eq!(
        client.rpc(
            "projectBoard.undo",
            json!({"projectId":id,"expectedRevision":4,"steps":5})
        )["error"]["code"],
        -32602
    );
    let unchanged = call(&mut client, "projectBoard.get", json!({"projectId":id}));
    assert_eq!(unchanged["revision"], 4);
    assert_eq!(unchanged["undoDepth"], 4);

    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    let original_snapshot: String = db
        .query_row(
            "SELECT snapshot FROM project_board_undo WHERE project_id=?1 AND revision=0",
            [id.as_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    let mut tampered: Value = serde_json::from_str(&original_snapshot).unwrap();
    tampered["change"]["Roles"]["team"] = json!("team:missing");
    db.execute(
        "UPDATE project_board_undo SET snapshot=?1 WHERE project_id=?2 AND revision=0",
        rusqlite::params![
            serde_json::to_string(&tampered).unwrap(),
            id.as_str().unwrap()
        ],
    )
    .unwrap();
    let failed = client.rpc(
        "projectBoard.undo",
        json!({"projectId":id,"expectedRevision":4,"steps":4}),
    );
    assert_eq!(failed["error"]["code"], -32004);
    assert!(
        failed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("team:missing")
    );
    let after_failed = call(&mut client, "projectBoard.get", json!({"projectId":id}));
    assert_eq!(after_failed["revision"], 4);
    assert_eq!(after_failed["undoDepth"], 4);
    assert_eq!(after_failed["integrationBranch"], "release/multi");
    assert_eq!(
        after_failed["managers"][0]["config"]["defaultTeamId"],
        private_team_id
    );

    db.execute(
        "UPDATE project_board_undo SET snapshot=?1 WHERE project_id=?2 AND revision=0",
        rusqlite::params![original_snapshot, id.as_str().unwrap()],
    )
    .unwrap();
    drop(db);

    let restored = call(
        &mut client,
        "projectBoard.undo",
        json!({"projectId":id,"expectedRevision":4,"steps":4}),
    );
    assert_eq!(restored["revision"], 5);
    assert_eq!(restored["undoDepth"], 0);
    assert_eq!(restored["history"], json!([]));
    assert_eq!(restored["integrationBranch"], "integration");
    assert_eq!(restored["layout"], initial["layout"]);
    assert_eq!(restored["managers"], initial["managers"]);
    assert_eq!(
        call(&mut client, "team.list", json!({})),
        json!([original_team])
    );
}

#[test]
fn team_creation_requires_a_project_and_rejection_writes_nothing() {
    let dir = TempDir::new().unwrap();
    let _control = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    let cursor = call(&mut c, "events.resume", json!({}))["latest"].clone();
    let config = json!({"name":"Example", "roles":[]});
    for input in [
        json!({"config":config}),
        json!({"projectId":null,"config":config}),
    ] {
        assert_eq!(c.rpc("team.create", input)["error"]["code"], -32602);
    }
    for method in ["team.copy", "orgRegistry.list"] {
        assert_eq!(c.rpc(method, json!({}))["error"]["code"], -32601);
    }
    assert!(
        fs::read_dir(dir.path().join("config/teams"))
            .unwrap()
            .next()
            .is_none()
    );
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    assert_eq!(
        call(&mut reader, "events.resume", json!({"lastSequence":cursor}))["events"],
        json!([])
    );
}

#[test]
fn existing_rule_conflict_is_readable_and_can_be_repaired() {
    let dir = TempDir::new().unwrap();
    let server = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    let p = call(
        &mut c,
        "project.create",
        project("Example", "## Prohibited actions\n- Publish"),
    );
    let rd = member(&json!("role:rd"), &profile(&mut c)["id"], "");
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":p["id"], "config":{"name":"Example Roles","roles":[rd]}}),
    );
    call(
        &mut c,
        "project.updateIntegrationBranch",
        json!({"projectId":p["id"],"expectedRevision":0,"integrationBranch":"next"}),
    );
    let path = fs::read_dir(dir.path().join("config/teams"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut old = team.clone();
    old["config"]["roles"][0]["overrides"] = json!("## Allowed actions\n- Publish");
    let original = serde_json::to_vec(&old).unwrap();
    fs::write(&path, &original).unwrap();
    let error = c.rpc(
        "team.resolveRole",
        json!({
            "projectId":p["id"],"teamId":team["id"],"roleId":"role:rd"
        }),
    )["error"]
        .clone();
    assert_eq!(error["code"], 1001);
    let mut reader = Client::connect(dir.path());
    reader.handshake("reader", None);
    assert_eq!(
        call(&mut reader, "events.resume", json!({}))["snapshot"]["teams"],
        json!([team])
    );
    drop((reader, c, server));
    let mut another = old.clone();
    another["id"] = json!("team:another");
    fs::write(path.with_file_name("another.json"), another.to_string()).unwrap();
    let _server = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    assert_eq!(
        call(&mut c, "project.get", json!({"id":p["id"]}))["config"]["name"],
        "Example"
    );
    assert_eq!(call(&mut c, "team.get", json!({"id":team["id"]})), old);
    assert_eq!(
        call(&mut c, "projectBoard.get", json!({"projectId":p["id"]}))["undoDepth"],
        1
    );
    for (method, input) in [
        (
            "team.resolveRole",
            json!({"projectId":p["id"],"teamId":team["id"],"roleId":"role:rd"}),
        ),
        (
            "team.update",
            json!({"id":team["id"],"config":old["config"]}),
        ),
    ] {
        let error = c.rpc(method, input)["error"].clone();
        assert_eq!(error["code"], 1001);
        assert_eq!(error["data"]["rule"], "Publish");
    }
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(
        call(
            &mut c,
            "team.update",
            json!({"id":team["id"],"config":team["config"]})
        ),
        team
    );
    call(
        &mut c,
        "team.update",
        json!({"id":another["id"],"config":team["config"]}),
    );
}

#[test]
fn existing_rule_conflicts_do_not_prevent_deleting_a_team_or_unrelated_role() {
    let dir = TempDir::new().unwrap();
    let server = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    let project = call(
        &mut c,
        "project.create",
        project("Example", "## Prohibited actions\n- Publish"),
    );
    let unrelated = call(
        &mut c,
        "role.create",
        json!({"name":"Unused","instructions":""}),
    );
    let rd = member(
        &json!("role:rd"),
        &profile(&mut c)["id"],
        "## Allowed actions\n- Publish",
    );
    drop((c, server));
    let teams = dir.path().join("config/teams");
    for name in ["first", "second"] {
        fs::write(
            teams.join(format!("{name}.json")),
            json!({"id":format!("team:{name}"),"projectId":project["id"],"config":{"name":name,"roles":[rd]}}).to_string(),
        ).unwrap();
    }
    let _server = start(dir.path());
    let mut c = Client::connect(dir.path());
    c.handshake("editor", None);
    for team in ["team:first", "team:second"] {
        let args = json!({"projectId":project["id"],"teamId":team,"roleId":"role:rd"});
        assert_eq!(c.rpc("team.resolveRole", args)["error"]["code"], 1001);
    }
    let role = c.rpc("role.delete", json!({"id":unrelated["id"]}));
    let team = c.rpc("team.delete", json!({"id":"team:first"}));
    assert_eq!(
        (role.get("result"), team.get("result")),
        (Some(&Value::Null), Some(&Value::Null)),
        "validate entry structure without rechecking unchanged rules on delete: {role} {team}"
    );
    assert!(!teams.join("first.json").exists());
    assert_eq!(call(&mut c, "team.list", json!({}))[0]["id"], "team:second");
    assert_eq!(
        c.rpc("role.get", json!({"id":unrelated["id"]}))["error"]["code"],
        -32004
    );
}
