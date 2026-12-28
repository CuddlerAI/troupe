#![cfg(target_os = "linux")]
#[path = "support/desktop_relay.rs"]
pub mod desktop_relay;
#[path = "support/hosting.rs"]
mod hosting_fixture;
mod support;
#[path = "support/trp_version.rs"]
mod trp_version;
use anyhow::Result;
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, process::Command};
use support::{Client, MANAGER_LAUNCH_TIMEOUT, start_command};
use troupe_testkit::HcSession;

const TRP: &str = env!("CARGO_BIN_EXE_trp");
const SHORT_STARTUP_WATCH: &[(&str, &str)] = &[("TROUPE_TEST_STARTUP_WATCH_SECS", "2")];
const ROLE_LAUNCH_TIMEOUT: std::time::Duration = MANAGER_LAUNCH_TIMEOUT;
const HOOK_TIMEOUT: std::time::Duration = MANAGER_LAUNCH_TIMEOUT;
fn call(c: &mut Client, method: &str, input: Value) -> Value {
    c.call(method, input, support::reply_timeout(method))
}
fn install(core: &HcSession) -> Result<()> {
    fs::create_dir_all(core.root().join("bin"))?;
    std::os::unix::fs::symlink(TRP, core.root().join("bin/trp"))?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"wait_input":true}]}"#,
    )?;
    let python = Command::new("sh")
        .args(["-c", "command -v python3.11"])
        .output()?;
    std::os::unix::fs::symlink(
        std::str::from_utf8(&python.stdout)?.trim(),
        core.root().join("bin/python3.11"),
    )?;
    let fake_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../testkit/fakes")
        .canonicalize()?;
    fs::write(
        core.root().join(".profile"),
        format!(
            "export PATH='{}:{}:/usr/bin:/bin'\nexport HERDR_LEAK=1 ORCA_LEAK=1 CLAUDECODE=1 CODEX_THREAD_ID=1\n",
            fake_dir.display(),
            core.root().join("bin").display()
        ),
    )?;
    Ok(())
}
fn control(core: &HcSession) -> (support::Process, Client) {
    control_with(core, &[])
}
fn core_id(core: &HcSession) -> String {
    let status: Value = serde_json::from_slice(
        &core
            .hc()
            .args(["server", "status"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    format!("machine:{}", status["core"]["id"].as_str().unwrap())
}
fn setup(c: &mut Client, primary: &HcSession, prepare: &str, flags: Value) -> Value {
    if !primary.root().join("repo").exists() {
        role_repo(primary, &[]).unwrap();
    }
    setup_with_repository(
        c,
        primary,
        &primary.root().join("repo"),
        "repo",
        prepare,
        flags,
    )
}

fn setup_with_repository(
    c: &mut Client,
    primary: &HcSession,
    repository: &Path,
    name: &str,
    prepare: &str,
    flags: Value,
) -> Value {
    let cli = call(
        c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":flags}),
    );
    let machine = core_id(primary);
    let project = call(
        c,
        "project.create",
        json!({"name":"sample","repository":name,"integrationBranch":"integration","hostingUrl":"","worktreeRoot":primary.root().join("work trees"),"repositories":[{"machineId":machine,"path":repository}],"primaryMachineId":machine,"rules":"","prepareCommand":prepare}),
    );
    let team = call(
        c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"Engineering","roles":[{"roleId":"role:rd","cliOrder":[cli["id"]],"count":2,"overrides":"","skills":[]}]}}),
    );
    call(
        c,
        "manager.create",
        json!({"projectId":project["id"],"config":{"name":"manager","scope":"","defaultTeamId":team["id"],"cliOrder":[cli["id"]],"handbook":""}}),
    )
}
#[test]
fn remote_draft_archive_and_delete_remove_directories_and_manager_terminals() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&remote)?;
    let (_server, mut c) = control(&local);
    let m = setup(&mut c, &remote, "", json!([]));
    let draft = c.call(
        "session.create",
        json!({"managerId":m["id"],"name":"first"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let number = draft["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    let label = format!("troupe-session=session:{number}");
    assert_eq!(archive::terminals(&local, &label)?.len(), 1);
    let dir = remote.root().join(c.project_runs("sample")).join(number);
    assert!(dir.is_dir());
    assert!(
        !local
            .root()
            .join(c.project_runs("sample"))
            .join(number)
            .exists()
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":m["projectId"],"config":{"name":"Second group","roles":[]}}),
    );
    assert_eq!(
        call(
            &mut c,
            "session.update",
            json!({"id":draft["id"],"config":{"name":"new","teamId":team["id"]}})
        )["teamId"],
        team["id"]
    );
    fs::write(dir.join("task.md"), "Keep draft")?;
    let second = c.call(
        "session.create",
        json!({"managerId":m["id"],"name":"direct delete"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let second_label = format!("troupe-session={}", second["id"].as_str().unwrap());
    assert_eq!(
        call(&mut c, "session.archive", json!({"id":draft["id"]}))["phase"],
        "archived"
    );
    assert!(!dir.exists());
    assert!(archive::terminals(&local, &label)?.is_empty());
    assert!(archive::terminals(&remote, &label)?.is_empty());
    let archive = local
        .root()
        .join("data/archives")
        .join(format!("{number}.tar"));
    let copy = Command::new("tar")
        .args(["-xOf"])
        .arg(&archive)
        .arg("./task.md")
        .output()?;
    assert!(copy.status.success());
    assert_eq!(copy.stdout, "Keep draft".as_bytes());
    let record = call(&mut c, "archive.get", json!({"id":draft["id"]}));
    assert!(record["archivedAt"].is_string());
    assert_eq!(record["archivedAt"], record["boardSummary"]["archivedAt"]);
    let replay = call(
        &mut c,
        "board.read",
        json!({"sessionId":draft["id"],"mode":"events"}),
    );
    assert_eq!(replay["events"].as_array().unwrap().len(), 1);
    assert_eq!(replay["events"][0]["kind"], "archived");
    assert_eq!(
        record["boardSummary"]["finalRev"],
        replay["events"][0]["rev"]
    );
    assert_eq!(record["boardSummary"]["eventsPruned"], false);
    call(&mut c, "session.delete", json!({"id":draft["id"]}));
    assert!(c.rpc("archive.get", json!({"id":draft["id"]}))["error"].is_object());
    assert!(!archive.exists());
    assert_eq!(
        archive::terminals(&local, &second_label)?[0]["address"],
        second["managerTerminal"]["hcTerminalId"]
    );
    call(&mut c, "session.delete", json!({"id":second["id"]}));
    assert!(archive::terminals(&local, &second_label)?.is_empty());
    assert!(archive::terminals(&remote, &second_label)?.is_empty());
    assert_eq!(fs::read_dir(dir.parent().unwrap())?.count(), 0);
    Ok(())
}
fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}
fn wait_for(read: impl FnMut() -> Value, ready: impl Fn(&Value) -> bool) -> Value {
    wait_within(std::time::Duration::from_secs(20), read, ready)
}
fn wait_within(
    limit: std::time::Duration,
    mut read: impl FnMut() -> Value,
    ready: impl Fn(&Value) -> bool,
) -> Value {
    let until = std::time::Instant::now() + limit;
    loop {
        let value = read();
        if ready(&value) {
            return value;
        }
        assert!(std::time::Instant::now() < until, "timed out: {value}");
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(40));
    }
}

fn assert_role_block_edges(c: &mut Client, pane: &Value, expected: &[&str]) {
    let board = call(
        c,
        "board.read",
        json!({"sessionId":pane["sessionId"],"mode":"events"}),
    );
    let edges: Vec<_> = board["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["from"] == pane["id"])
        .filter_map(|event| event["kind"].as_str())
        .filter(|kind| matches!(*kind, "blocked" | "unblocked"))
        .collect();
    assert_eq!(edges, expected);
}

fn queued_completion_count(db: &rusqlite::Connection, session: &str, agent: &str) -> i64 {
    db.query_row(
        "SELECT count(*) FROM manager_queue WHERE session=? AND message=?",
        rusqlite::params![session, format!("{agent} Task complete")],
        |r| r.get(0),
    )
    .unwrap()
}

fn pane_turn_completed_count(db: &rusqlite::Connection, pane: &str) -> i64 {
    db.query_row(
        "SELECT count(*) FROM events WHERE json_extract(event,'$.kind')='notification'
         AND json_extract(event,'$.reason.kind')='turnCompleted' AND json_extract(event,'$.paneId')=?",
        [pane],
        |r| r.get(0),
    )
    .unwrap()
}
#[test]
fn manager_starts_one_bound_worktree_in_a_terminal() -> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let _route = local.add_remote("builder", &primary)?;
    install(&primary)?;
    let repo = primary.root().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "integration"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "start",
        ],
    );
    fs::write(
        primary.root().join("codex.json"),
        r#"{"steps":[{"run":["sh","-c","trp worktree start --name feature > worktree-id"]},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&local);
    let m = setup(
        &mut c,
        &primary,
        "printf 'slot-%s\\n' \"$TROUPE_SESSION\"",
        json!([]),
    );
    let mut viewer = Client::connect(&local.root().join("data"));
    viewer.handshake("sidebar", None);
    call(&mut viewer, "events.resume", json!({}));
    let session = c.call(
        "session.create",
        json!({"managerId":m["id"],"name":"task"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    let dir = primary.root().join(c.project_runs("sample")).join(number);
    let wt = wait_for(
        || call(&mut c, "worktree.list", json!({})),
        |items| items[0]["activity"]["kind"] == "idle",
    )[0]
    .clone();
    assert_eq!(
        fs::read_to_string(dir.join("worktree-id"))?.trim(),
        wt["id"].as_str().unwrap()
    );
    for agent in ["rd", "rd2"] {
        let branch = format!("troupe/{agent}/{number}-feature");
        assert!(
            git(&repo, &["worktree", "list", "--porcelain"])
                .contains(&format!("branch refs/heads/{branch}\n"))
        );
    }
    assert!(
        c.rpc(
            "worktree.create",
            json!({"name":"another","sessionId":session["id"]})
        )["error"]
            .is_object()
    );
    let mut saw_card = false;
    let mut saw_worktree = false;
    while !saw_card || !saw_worktree {
        let event = viewer.receive()["params"]["record"]["event"].clone();
        saw_card |= event["kind"] == "conversationAppended"
            && event["entry"]["content"]["worktreeId"] == wt["id"];
        let entity = &event["change"]["entity"];
        saw_worktree |= entity["resource"] == "worktree"
            && entity["value"]["id"] == wt["id"]
            && entity["value"]["activity"]["kind"] == "idle";
    }
    assert_eq!(
        call(
            &mut c,
            "session.update",
            json!({"id":session["id"],"config":{"name":"renamed"}})
        )["name"],
        "renamed"
    );
    let snap = call(&mut c, "events.resume", json!({}));
    assert_eq!(snap["snapshot"]["sessions"][0]["worktreeId"], wt["id"]);
    assert_eq!(
        snap["snapshot"]["worktrees"][0]["frozenTeam"]["team"]["config"]["name"],
        "Engineering"
    );
    Ok(())
}

#[test]
fn failed_preparation_keeps_partial_resources_and_retries_the_same_branches() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = core.root().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "integration"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "start",
        ],
    );
    let (server, mut c) = control(&core);
    let m = setup(
        &mut c,
        &core,
        r#"echo "slot-$TROUPE_SESSION"; if [ ! -f marker ]; then touch marker; exit 19; fi; echo ready"#,
        json!([]),
    );
    let session = c.call(
        "session.create",
        json!({"managerId":m["id"],"name":"retry"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"retry"}),
    );
    let id = json!({"id":wt["id"]});
    let blocked = wait_for(
        || call(&mut c, "worktree.get", id.clone()),
        |w| w["activity"]["kind"] == "blocked",
    );
    assert_eq!(
        blocked["activity"]["actions"],
        json!(["openTerminal", "retryPrepare", "abandon"])
    );
    assert_eq!(blocked["activity"]["reason"], "error");
    let addr = blocked["prepareTerminal"]["hcTerminalId"].as_str().unwrap();
    assert!(core.hc().args(["read", addr]).output()?.status.success());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let resources = || -> Result<Vec<String>> {
        Ok(db.prepare("SELECT value FROM worktree_resources WHERE worktree=? AND kind='project' ORDER BY value")?.query_map([wt["id"].as_str().unwrap()],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
    };
    let slot = format!(
        "slot-{}",
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:")
    );
    assert_eq!(resources()?.as_slice(), std::slice::from_ref(&slot));
    let journal = core
        .root()
        .join(c.project_runs("sample"))
        .join(
            session["id"]
                .as_str()
                .unwrap()
                .trim_start_matches("session:"),
        )
        .join("prepare.jsonl");
    use std::io::Write;
    fs::OpenOptions::new()
        .append(true)
        .open(journal)?
        .write_all(br#"{"kind":"project","value""#)?;
    drop(c);
    drop(server);
    let (_server, mut c) = control(&core);
    let changed = call(
        &mut c,
        "team.update",
        json!({"id":wt["frozenTeam"]["team"]["id"],"config":{"name":"Updated team","roles":[]}}),
    );
    assert_eq!(changed["config"]["name"], "Updated team");
    call(&mut c, "worktree.retryPrepare", id.clone());
    let done = wait_for(
        || call(&mut c, "worktree.get", id.clone()),
        |w| w["activity"]["kind"] == "idle",
    );
    assert_eq!(done["id"], wt["id"]);
    assert_ne!(done["prepareTerminal"], blocked["prepareTerminal"]);
    assert_eq!(done["frozenTeam"], wt["frozenTeam"]);
    assert_eq!(resources()?, ["ready".to_owned(), slot]);
    let entries = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":10}),
    );
    assert_eq!(entries["entries"].as_array().unwrap().len(), 1);
    assert_eq!(
        entries["entries"][0]["content"],
        json!({"kind":"worktreeStarted","worktreeId":wt["id"]})
    );
    Ok(())
}

#[test]
fn explicit_pane_machine_must_match_its_profile() -> Result<()> {
    let core = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = core.add_remote("reader", &remote)?;
    install(&core)?;
    role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let m = setup(&mut c, &core, "", json!([]));
    let draft = c.call(
        "session.create",
        json!({"managerId":m["id"],"name":"placement"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId":draft["id"],"name":"test"}),
    );
    wait_for(
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |worktree| worktree["activity"]["kind"] == "idle",
    );
    call(
        &mut c,
        "role.update",
        json!({"id":"role:qa","config":{"name":"Quality","writesCode":false,"instructions":""}}),
    );
    let remote = core_id(&remote);
    for role in ["role:rd", "role:qa", "role:reviewer"] {
        let error = &c.rpc(
            "pane.create",
            json!({"worktreeId":wt["id"],"role":role,"machineId":remote,"name":"new"}),
        )["error"];
        assert_eq!(error["code"], -32602);
        assert!(error["message"].as_str().unwrap().contains("CLI Profile"));
    }
    let panes = call(&mut c, "pane.list", json!({}));
    assert_eq!(
        c.rpc("pane.move", json!({"id":panes[0]["id"],"machineId":remote}))["error"]["code"],
        -32602
    );
    let rd = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":"role:rd","name":""}),
    );
    let terminal = rd["terminal"].clone();
    let refused = c.rpc("pane.move", json!({"id":rd["id"],"machineId":remote}));
    assert_eq!(refused["error"]["code"], -32602, "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("registered Machine")
    );
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":rd["id"]}))["terminal"],
        terminal
    );
    Ok(())
}

#[test]
fn lost_prepare_status_resumes_the_original_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let proxy_socket = core.root().join("proxy.sock");
    let handler = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/doc_proxy.py");
    let _proxy = support::Process::spawn(
        core.command("python3.11")
            .arg(handler)
            .arg(&proxy_socket)
            .arg(core.socket())
            .arg("lost-prepare-status"),
    )?;
    wait_for(|| json!(proxy_socket.exists()), |v| v == true);
    let repo = core.root().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "integration"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "start",
        ],
    );
    let data = core.root().join("data");
    let _server = start_command(
        &data,
        core.command(TRP)
            .arg("control")
            .env("HC_SOCKET", &proxy_socket)
            .env("TROUPE_DATA_DIR", &data)
            .env("TROUPE_CONFIG_DIR", data.join("config")),
    );
    let mut client = Client::connect(&data);
    client.handshake("test", None);
    let manager = setup(
        &mut client,
        &core,
        "echo invoked >> attempts; echo item",
        json!([]),
    );
    let session = client.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"status"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let wt = call(
        &mut client,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"status"}),
    );
    let id = json!({"id":wt["id"]});
    let blocked = wait_for(
        || call(&mut client, "worktree.get", id.clone()),
        |w| w["activity"]["kind"] == "blocked",
    );
    call(&mut client, "worktree.retryPrepare", id.clone());
    let done = wait_for(
        || call(&mut client, "worktree.get", id.clone()),
        |w| w["activity"]["kind"] == "idle",
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    assert_eq!(
        fs::read_to_string(
            core.root()
                .join("work trees")
                .join(format!("rd-{number}-status/attempts"))
        )?,
        "invoked\n"
    );
    assert_eq!(done["prepareTerminal"], blocked["prepareTerminal"]);
    Ok(())
}

#[test]
fn prepared_worktree_launches_claude_and_delivers_after_first_status() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::OpenOptions::new()
        .append(true)
        .open(core.root().join(".profile"))?
        .write_all(b"echo profile-loaded\nexport CLAUDE_CONFIG_DIR=\"$HOME/custom-claude\"\n")?;
    let repo = core.root().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "integration"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "base",
        ],
    );
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let mut project =
        call(&mut c, "project.get", json!({"id":manager["projectId"]}))["config"].clone();
    project["rules"] = json!("Shared project rule");
    call(
        &mut c,
        "project.update",
        json!({"id":manager["projectId"],"config":project}),
    );
    let mut rd = call(&mut c, "role.get", json!({"id":"role:rd"}))["config"].clone();
    rd["instructions"] = json!("Global RD rule");
    call(&mut c, "role.update", json!({"id":"role:rd","config":rd}));
    let team = claude_team(&mut c, &manager["projectId"], "role:rd");
    let draft = c.call(
        "session.create",
        json!({"name":"launch","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let number = draft["id"].as_str().unwrap().trim_start_matches("session:");
    let dir = core.root().join(c.project_runs("sample")).join(number);
    fs::write(dir.join("task.md"), "Complete test task")?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"capture_launch":"launch.json"},{"await_file":"ready"},{"state":"idle"},{"capture_input":"input.txt"},{"state":"working"},{"wait_input":true}]}"#,
    )?;
    fs::create_dir(core.root().join("custom-claude"))?;
    fs::write(
        core.root().join("custom-claude/.claude.json"),
        r#"{"projects":{"/existing":{"hasTrustDialogAccepted":true,"field":7}}}"#,
    )?;
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"name":"launch","sessionId":draft["id"]}),
    );
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |p| p[0]["terminal"].is_object(),
    )[0]
    .clone();
    let addr = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    let screen =
        || String::from_utf8(core.hc().args(["read", addr]).output().unwrap().stdout).unwrap();
    assert!(!screen().contains("trp report"));
    let info: Value = serde_json::from_slice(&core.hc().args(["get", addr]).output()?.stdout)?;
    assert_eq!(info["labels"]["troupe-worktree"], wt["id"]);
    assert_eq!(info["labels"]["troupe-pane"], pane["id"]);
    wait_for(
        || {
            json!([
                core.root().join("launch.json").exists(),
                screen(),
                call(&mut c, "pane.list", json!({}))[0]["state"]
            ])
        },
        |v| v[0] == true,
    );
    let observed: Value = serde_json::from_slice(&fs::read(core.root().join("launch.json"))?)?;
    assert_eq!(observed["env"]["TROUPE_PANE"], pane["shortId"]);
    assert_eq!(observed["env"]["TROUPE_SESSION"], number);
    assert_eq!(observed["env"]["TROUPE_LAUNCHED"], "1");
    assert_eq!(observed["env"]["DISABLE_AUTOUPDATER"], "1");
    assert_eq!(observed["hasToken"], true);
    for name in ["CLAUDECODE", "CODEX_THREAD_ID", "HERDR_LEAK", "ORCA_LEAK"] {
        assert!(observed["env"][name].is_null());
    }
    let argv = observed["argv"].as_array().unwrap();
    assert!(argv.contains(&json!("--dangerously-skip-permissions")));
    let arg = |flag: &str| {
        argv[argv.iter().position(|v| v == flag).unwrap() + 1]
            .as_str()
            .unwrap()
    };
    assert_eq!(arg("--model"), "fixture-claude");
    let settings: Value = serde_json::from_slice(&fs::read(arg("--settings"))?)?;
    assert_eq!(settings["skipDangerousModePermissionPrompt"], true);
    assert_eq!(settings["statusLine"]["command"], "trp statusline");
    for event in ["SessionStart", "PreToolUse"] {
        assert_eq!(
            settings["hooks"][event][0]["hooks"][0]["command"],
            "trp hook"
        );
    }
    assert_eq!(Path::new(arg("--add-dir")), dir.join("panes/rd/troupe"));
    let role = fs::read_to_string(arg("--append-system-prompt-file"))?;
    assert!(role.starts_with("Global team management instructions do not apply here"));
    assert!(role.contains("Global RD rule\n\nShared project rule\n\nFollow test task"));
    assert_eq!(info["notify"], false);
    assert_eq!(info["die_with_parent"], false);
    assert_eq!(info["parent"], draft["managerTerminal"]["hcTerminalId"]);
    assert!(!core.root().join(".claude.json").exists());
    let trust: Value =
        serde_json::from_slice(&fs::read(core.root().join("custom-claude/.claude.json"))?)?;
    assert_eq!(
        trust["projects"][observed["cwd"].as_str().unwrap()]["hasTrustDialogAccepted"],
        true
    );
    assert_eq!(
        trust["projects"]["/existing"],
        json!({"hasTrustDialogAccepted":true,"field":7})
    );
    assert!(!core.root().join("input.txt").exists());
    fs::write(core.root().join("ready"), "")?;
    wait_for(
        || json!(fs::read_to_string(core.root().join("input.txt")).unwrap_or_default()),
        |v| v.as_str().unwrap().contains("trp report"),
    );
    assert!(
        fs::read_to_string(core.root().join("input.txt"))?
            .contains(dir.join("task.md").to_str().unwrap())
    );
    Ok(())
}

fn claude_team(c: &mut Client, project_id: &Value, role: &str) -> Value {
    let profile = call(
        c,
        "cliProfile.create",
        json!({"name":"Claude","cli":"claude","model":"fixture-claude","flags":[]}),
    );
    call(
        c,
        "team.create",
        json!({"projectId":project_id,"config":{"name":"Claude team","roles":[{"roleId":role,"count":1,"cliOrder":[profile["id"]],"overrides":"Follow test task","skills":[]}]}}),
    )
}

fn start_claude_fixture(
    c: &mut Client,
    manager_core: &HcSession,
    primary: &HcSession,
    role: &str,
    manager_flags: Value,
) -> Result<(Value, Value)> {
    let m = setup(c, manager_core, "", manager_flags);
    start_claude_team(c, manager_core, primary, role, &m)
}

fn start_claude_team(
    c: &mut Client,
    manager_core: &HcSession,
    primary: &HcSession,
    role: &str,
    m: &Value,
) -> Result<(Value, Value)> {
    start_claude_team_with_task(c, manager_core, primary, role, m, Some("Original task"))
}

fn start_claude_team_without_task(
    c: &mut Client,
    manager_core: &HcSession,
    primary: &HcSession,
    role: &str,
    m: &Value,
) -> Result<(Value, Value)> {
    start_claude_team_with_task(c, manager_core, primary, role, m, None)
}

fn start_claude_team_with_task(
    c: &mut Client,
    manager_core: &HcSession,
    primary: &HcSession,
    role: &str,
    m: &Value,
    task_contents: Option<&str>,
) -> Result<(Value, Value)> {
    let project = call(c, "project.get", json!({"id":m["projectId"]}));
    let mut cfg = project["config"].clone();
    if primary.name() != manager_core.name() {
        cfg["repositories"]
            .as_array_mut()
            .unwrap()
            .push(json!({"machineId":core_id(primary),"path":primary.root().join("repo")}));
    }
    cfg["worktreeRoot"] = json!(primary.root().join("worktrees"));
    call(
        c,
        "project.update",
        json!({"id":m["projectId"],"config":cfg}),
    );
    let repo = primary.root().join("repo");
    fs::create_dir_all(&repo)?;
    if !repo.join(".git").exists() {
        git(&repo, &["init", "-b", "integration"]);
    }
    let team = claude_team(c, &m["projectId"], role);
    let draft = c.call(
        "session.create",
        json!({"name":"launch","managerId":m["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let number = draft["id"].as_str().unwrap().trim_start_matches("session:");
    let task = manager_core
        .root()
        .join(c.project_runs("sample"))
        .join(number)
        .join("task.md");
    if let Some(contents) = task_contents {
        fs::write(task, contents)?;
    }
    let wt = call(
        c,
        "worktree.create",
        json!({"name":"launch","sessionId":draft["id"],"primaryMachineId":core_id(primary)}),
    );
    Ok((draft, wt))
}

fn remote_placement(manager_remote: bool, same: bool, task_contents: Option<&str>) -> Result<()> {
    let local = HcSession::start()?;
    let first = HcSession::start()?;
    let _first_route = local.add_remote("first", &first)?;
    let second = if manager_remote && !same {
        Some(HcSession::start()?)
    } else {
        None
    };
    let _second_route = second
        .as_ref()
        .map(|s| local.add_remote("second", s))
        .transpose()?;
    let manager = if manager_remote { &first } else { &local };
    let primary = second.as_ref().unwrap_or(&first);
    install(manager)?;
    if manager.name() != primary.name() {
        install(primary)?;
    }
    fs::write(
        primary.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"input.txt"},{"state":"working"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&local);
    let m = setup(&mut c, manager, "", json!([]));
    let (draft, _) =
        start_claude_team_with_task(&mut c, manager, primary, "role:expert", &m, task_contents)?;
    let p = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |p| p[0]["terminal"].is_object(),
    )[0]
    .clone();
    let addr = p["terminal"]["hcTerminalId"].as_str().unwrap();
    let terminal: Value = serde_json::from_slice(&local.hc().args(["get", addr]).output()?.stdout)?;
    let parent = draft["managerTerminal"]["hcTerminalId"].as_str().unwrap();
    let expected = if manager_remote && !same {
        Value::Null
    } else {
        json!(parent.rsplit('/').next().unwrap())
    };
    let actual = terminal["parent"]
        .as_str()
        .map(|s| json!(s.rsplit('/').next().unwrap()))
        .unwrap_or(Value::Null);
    assert_eq!(actual, expected, "{terminal}");
    assert_eq!(p["machineId"], core_id(primary));
    wait_for(
        || json!(fs::read_to_string(primary.root().join("input.txt")).unwrap_or_default()),
        |v| v.as_str().unwrap().contains("trp report"),
    );
    let dir = Path::new(terminal["cwd"].as_str().unwrap());
    assert!(dir.ends_with("panes/expert"));
    if let Some(contents) = task_contents {
        assert_eq!(fs::read_to_string(dir.join("../../task.md"))?, contents);
    } else {
        assert!(!dir.join("../../task.md").exists());
        let input = fs::read_to_string(primary.root().join("input.txt"))?;
        assert!(!input.contains("task.md"), "{input}");
        assert!(input.contains("no task file"), "{input}");
    }
    Ok(())
}

#[test]
fn role_first_message_omits_a_missing_task_file() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = core.root().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "integration"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "base",
        ],
    );
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"role-input"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let (_, wt) = start_claude_team_without_task(&mut c, &core, &core, "role:rd", &manager)?;
    let input = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || json!(fs::read_to_string(core.root().join("role-input")).unwrap_or_default()),
        |value| !value.as_str().unwrap().is_empty(),
    );
    assert!(!input.as_str().unwrap().contains("task.md"), "{input}");
    assert!(input.as_str().unwrap().contains("trp report"), "{input}");
    assert!(input.as_str().unwrap().contains("no task file"), "{input}");
    let session = call(&mut c, "session.get", json!({"id":wt["sessionId"]}));
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    assert!(
        !core
            .root()
            .join(c.project_runs("sample"))
            .join(number)
            .join("task.md")
            .exists()
    );
    Ok(())
}

#[test]
fn board_items_require_the_manager_and_commit_only_successful_operations() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let role = r#"if trp item create foreign --title Foreign --op foreign > "$HOME/denied" 2>&1; then exit 1; fi
touch "$HOME/role-denied""#;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[{"state":"idle"},{"capture_input":"task"},
        {"run":["sh","-ec",role]},{"wait_input":true}]})
        .to_string(),
    )?;
    let manager = r#"trp item create trial --title Trial --op plan > "$HOME/first"
trp item create trial --title Trial --op plan > "$HOME/replay"
cmp "$HOME/first" "$HOME/replay"
if trp item update trial --op stale --title Wrong --expected-version 0; then exit 1; fi
if trp item link trial --op bad --kind doc --label Notes --provider lab --external-id n --url https://127.0.0.1/n; then exit 1; fi
if trp item link trial --op wrong-repo --kind pr --label PR --provider gh --external-id 5 --url https://github.com/other/repo/pull/5; then exit 1; fi
if trp item update trial --op rollback --title Rollback; then exit 1; fi
trp item upsert trial --op rename --title Round --expected-version 1
trp item link trial --op link --kind doc --label Notes --provider lab --external-id n --url https://lab.example/n
trp item update trial --op block --state blocked
trp item close trial --op finish --expected-version 4
touch "$HOME/items-ready""#;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[{"state":"idle"},{"await_file":"start-items"},
        {"run":["sh","-ec",manager]},{"wait_input":true}]})
        .to_string(),
    )?;
    let (_server, mut client) = control(&core);
    let (session, _) = start_claude_fixture(&mut client, &core, &core, "role:reviewer", json!([]))?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER reject_board_event BEFORE INSERT ON board_events
        WHEN json_extract(NEW.payload_json,'$.title')='Rollback'
        BEGIN SELECT RAISE(ABORT,'injected board write failure'); END;",
    )?;
    let manager = call(
        &mut client,
        "manager.get",
        json!({"id":session["managerId"]}),
    );
    let project = call(
        &mut client,
        "project.get",
        json!({"id":manager["projectId"]}),
    );
    let mut config = project["config"].clone();
    config["hostingUrl"] = json!("https://github.com/team/project.git");
    call(
        &mut client,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    fs::write(core.root().join("start-items"), "")?;
    wait_until("Manager item commands and Role rejection", || {
        core.root().join("items-ready").exists() && core.root().join("role-denied").exists()
    });
    assert!(fs::read_to_string(core.root().join("denied"))?.contains("Invalid Manager identity"));
    let board = call(
        &mut client,
        "board.read",
        json!({"sessionId":session["id"],"mode":"current"}),
    );
    assert_eq!(board["items"].as_array().unwrap().len(), 1);
    let item = &board["items"][0];
    assert_eq!(item["version"], 5);
    assert_eq!(item["title"], "Round");
    assert_eq!(item["state"], "done");
    assert_eq!(item["links"][0]["url"], "https://lab.example/n");
    let changes: Vec<_> = board["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["itemId"] == "trial")
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        changes,
        [
            "itemCreated",
            "itemUpdated",
            "itemLinked",
            "itemUpdated",
            "itemClosed"
        ]
    );
    assert_eq!(
        call(&mut client, "session.get", json!({"id":session["id"]}))["phase"],
        "executing"
    );
    Ok(())
}

#[test]
fn report_help_prints_usage_for_both_help_flags() -> Result<()> {
    for flag in ["--help", "-h"] {
        let output = Command::new(TRP).args(["report", flag]).output()?;
        assert!(output.status.success(), "{flag}: {:?}", output);
        let stdout = String::from_utf8(output.stdout)?;
        assert!(
            stdout.contains("trp report RESULT [--file PATH]"),
            "{flag}: {stdout}"
        );
    }
    Ok(())
}

#[test]
fn report_results_starting_with_a_dash_are_usage_errors() -> Result<()> {
    for args in [
        vec!["report", "--help", "--file", "result.md"],
        vec!["report", "-oops"],
        vec!["report", "-oops", "--file", "result.md"],
    ] {
        let output = Command::new(TRP).args(&args).output()?;
        assert!(!output.status.success(), "{args:?}: {:?}", output);
        let stderr = String::from_utf8(output.stderr)?;
        assert!(
            stderr.contains("trp report RESULT [--file PATH]"),
            "{args:?}: {stderr}"
        );
        assert!(!stderr.contains("connect to"), "{args:?}: {stderr}");
    }
    Ok(())
}

#[test]
fn local_manager_remote_role() -> Result<()> {
    remote_placement(false, false, Some("Original task"))
}

#[test]
fn remote_rd_starts_in_the_custom_worktree_root() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&local)?;
    install(&remote)?;
    let repo = role_repo(&remote, &[])?;
    let root = remote.root().join("custom worktrees");
    fs::write(
        remote.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"rd-input"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &local, "", json!([]));
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    let machine = core_id(&remote);
    config["repositories"]
        .as_array_mut()
        .unwrap()
        .push(json!({"machineId":machine,"path":repo}));
    config["worktreeRoot"] = json!(root);
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let team = claude_team(&mut c, &manager["projectId"], "role:rd");
    let session = c.call(
        "session.create",
        json!({"name":"custom","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    call(
        &mut c,
        "worktree.create",
        json!({"name":"custom","sessionId":session["id"],"primaryMachineId":machine}),
    );
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({}))[0].clone(),
        |p| p["terminal"].is_object() || p["state"]["activity"]["kind"] == "blocked",
    );
    assert!(pane["terminal"].is_object(), "{}", pane["state"]);
    assert_eq!(pane["machineId"], machine);
    let info = add_panes::hc_get(&local, pane["terminal"]["hcTerminalId"].as_str().unwrap());
    let number = session["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    assert_eq!(info["cwd"], json!(root.join(format!("rd-{number}-custom"))));
    wait_until("first RD message", || {
        remote.root().join("rd-input").is_file()
    });
    Ok(())
}
#[test]
fn remote_manager_same_remote_role() -> Result<()> {
    remote_placement(true, true, Some("Original task"))
}
#[test]
fn remote_manager_other_remote_role() -> Result<()> {
    remote_placement(true, false, Some("Original task"))
}

#[test]
fn remote_role_without_task_file_follows_manager_dispatch() -> Result<()> {
    remote_placement(false, false, None)
}

#[test]
fn silent_claude_reports_unknown_at_15s_and_retries_once_at_30s() -> Result<()> {
    use std::time::{Duration, Instant};
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    let first = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| v[0]["terminal"].is_object(),
    )[0]
    .clone();
    let clock = Instant::now();
    let lookup = json!({"id":first["id"]});
    let mut unknown = false;
    let second = loop {
        let p = call(&mut c, "pane.get", lookup.clone());
        if p["state"]["reason"] == "startup" && !unknown {
            assert!(clock.elapsed() >= Duration::from_secs(14));
            unknown = true;
        }
        if p["terminal"] != first["terminal"] {
            break p;
        }
        assert!(clock.elapsed() < Duration::from_secs(38), "{p}");
        troupe_testkit::blocking_sleep(Duration::from_millis(100));
    };
    assert!(unknown && clock.elapsed() >= Duration::from_secs(29));
    let addr = second["terminal"]["hcTerminalId"].as_str().unwrap();
    assert!(core.hc().args(["kill", addr]).output()?.status.success());
    wait_for(
        || call(&mut c, "pane.get", lookup.clone()),
        |v| v["state"]["activity"]["kind"] == "blocked",
    );
    let filter = format!("troupe-pane={}", first["id"].as_str().unwrap());
    let ts: Value = serde_json::from_slice(
        &core
            .hc()
            .args(["ls", "--all", "--label", &filter])
            .output()?
            .stdout,
    )?;
    assert_eq!(ts["terminals"].as_array().unwrap().len(), 2);
    Ok(())
}

#[test]
fn reviewer_dispatch_checks_out_only_same_repository_pr_heads() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let core = HcSession::start()?;
    install(&core)?;
    let repo = core.root().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "integration"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "head",
        ],
    );
    let sha = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
    git(&repo, &["remote", "add", "origin", repo.to_str().unwrap()]);
    git(&repo, &["update-ref", "refs/pull/1/head", &sha]);
    fs::write(
        core.root().join("bin/gh"),
        r#"#!/bin/sh
case "$1" in
 repo) echo 'team/project';;
 api) case "$2" in
  repos/team/project/pulls/1) cat "$HOME/same.json";;
  repos/team/project/pulls/2) cat "$HOME/fork.json";;
  *) exit 3;; esac;;
 *) exit 2;;
esac
"#,
    )?;
    fs::set_permissions(
        core.root().join("bin/gh"),
        fs::Permissions::from_mode(0o755),
    )?;
    for (name, head) in [("same", "team/project"), ("fork", "fork/project")] {
        fs::write(core.root().join(format!("{name}.json")),json!({"base":{"repo":{"full_name":"team/project"}},"head":{"repo":{"full_name":head},"sha":sha}}).to_string())?;
    }
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[{"state":"idle"},{"capture_input":"initial"},{"state":"working"},{"state":"idle"},
            {"capture_input":"same"},{"state":"working"},{"await_file":"dispatch-1"},
            {"run":["sh","-ec",r#"while ! test -s "$HOME/dispatch-1"; do sleep .05; done
id=$(cat "$HOME/dispatch-1")
path=$(cd ../.. && pwd)/pr-1/review.md
mkdir -p "$(dirname "$path")"
echo wrong > "$path"
if trp report Wrong --dispatch "$id" --verdict approved --pr 2 --file "$path"; then exit 1; fi
if trp report Wrong --dispatch "$id" --verdict approved --head ffffffffffffffffffffffffffffffffffffffff; then exit 1; fi
if trp report Wrong --dispatch "$id" --verdict approved --repo another/project; then exit 1; fi
trp report Accepted --dispatch "$id" --verdict approved
touch "$HOME/pending-review""#]},
            {"state":"idle"},{"capture_input":"fork"},{"state":"working"},{"wait_input":true}]}).to_string(),
    )?;
    let (_server, mut c) = control(&core);
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"run":["send-review"]},{"wait_input":true}]}"#,
    )?;
    let script = core.root().join("bin/send-review");
    fs::write(
        &script,
        r#"#!/bin/sh
set -eu
while [ ! -f "$HOME/send-1" ]; do sleep .05; done
trp item create task --title Review --op plan
trp agent prompt reviewer wrong --item task --repo other/project --pr 1 > "$HOME/wrong" 2>&1 && exit 1
for pr in 1 2; do
  while [ ! -f "$HOME/send-$pr" ]; do sleep .05; done
  trp agent prompt reviewer Review --item task --repo team/project --pr "$pr" > "$HOME/dispatch-$pr"
done
while [ ! -f "$HOME/pending-review" ]; do sleep .05; done
if trp pane ok reviewer --dispatch "$(cat "$HOME/dispatch-1")" --pr 2 --verdict approved; then exit 1; fi
trp pane fail reviewer --dispatch "$(cat "$HOME/dispatch-1")" --reason stale
trp pane fail reviewer --dispatch "$(cat "$HOME/dispatch-2")" --reason check-failed
"#,
    )?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
    let (session, _) = start_claude_fixture(&mut c, &core, &core, "role:reviewer", json!([]))?;
    let manager = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
    delivery::set_hosting(&mut c, &manager["projectId"], delivery::GITHUB);
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || json!(core.root().join("initial").is_file()),
        |v| v == true,
    );
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    let config = fs::read_dir(core.root().join(c.project_runs("sample")))?
        .next()
        .unwrap()?
        .path()
        .join("panes/reviewer/settings.json");
    let settings: Value = serde_json::from_slice(&fs::read(&config)?)?;
    assert!(
        settings["permissions"]["deny"]
            .as_array()
            .unwrap()
            .contains(&json!(format!(
                "Edit(/{}/**)",
                core.root().join("worktrees").display()
            )))
    );
    assert!(
        settings["permissions"]["deny"]
            .as_array()
            .unwrap()
            .iter()
            .all(|rule| rule.as_str().is_some_and(
                |rule| !rule.starts_with("Write(") && !rule.starts_with("NotebookEdit(")
            ))
    );
    assert!(
        c.rpc(
            "agent.prompt",
            json!({"paneId":pane["id"],"text":"unauthorized"})
        )["error"]
            .is_object()
    );
    for (pr, name) in [(1, "same"), (2, "fork")] {
        fs::write(core.root().join(format!("send-{pr}")), "")?;
        wait_for(
            || {
                json!(
                    fs::read_to_string(core.root().join(format!("dispatch-{pr}")))
                        .unwrap_or_default()
                )
            },
            |v| v.as_str().unwrap().starts_with("dispatch:"),
        );
        let addr = pane["terminal"]["hcTerminalId"].as_str().unwrap();
        let terminal: Value =
            serde_json::from_slice(&core.hc().args(["get", addr]).output()?.stdout)?;
        assert_eq!(
            Path::new(terminal["cwd"].as_str().unwrap()),
            config.parent().unwrap()
        );
        let capture = core.root().join(name);
        wait_for(
            || json!(fs::read_to_string(&capture).unwrap_or_default()),
            |v| !v.as_str().unwrap().is_empty(),
        );
        let message = fs::read_to_string(&capture)?;
        let conclusion = config
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("pr-{pr}/review.md"));
        assert!(message.contains(conclusion.to_str().unwrap()), "{message}");
        if pr == 1 {
            let path = fs::read_dir(core.root().join("worktrees"))?
                .next()
                .unwrap()?
                .path();
            assert!(message.contains(path.to_str().unwrap()));
            assert_eq!(git(&path, &["rev-parse", "HEAD"]).trim(), sha);
            assert_eq!(git(&path, &["branch", "--show-current"]).trim(), "");
            let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
            let (text, review): (String, String) = db.query_row(
                "SELECT text,review FROM manager_dispatches WHERE conclusion='pr-1/review.md'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            assert_eq!(text, message.trim_end());
            assert_eq!(
                serde_json::from_str::<Value>(&review)?,
                json!({"repository":"team/project","number":1,"sha":sha})
            );
            let trust: Value =
                serde_json::from_slice(&fs::read(core.root().join(".claude.json"))?)?;
            assert_eq!(
                trust["projects"][path.to_str().unwrap()]["hasTrustDialogAccepted"],
                true
            );
        } else {
            assert!(message.contains("gh pr diff 2 --repo team/project"));
            assert_eq!(fs::read_dir(core.root().join("worktrees"))?.count(), 1);
        }
    }
    wait_until("reported dispatch failure", || {
        call(&mut c, "pane.get", json!({"id":pane["id"]}))["dispatch"]["state"] == "failed"
    });
    let board = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"],"mode":"current"}),
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let invalidated: String = db.query_row("SELECT reviewed_head_sha FROM dispatch_reviews WHERE pr_number=1 AND receipt_state='invalidated' AND verdict='approved'", [], |r|r.get(0))?;
    assert_eq!(invalidated, sha);
    let copied: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_artifact_files WHERE name='pr-1/review.md')",
        [],
        |r| r.get(0),
    )?;
    assert!(
        !copied,
        "A rejected verdict cannot publish a review artifact"
    );
    assert!(
        !board["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "reviewApproved" || e["kind"] == "reportAccepted")
    );
    let links = &board["items"][0]["links"];
    assert_eq!(links.as_array().unwrap().len(), 2);
    assert_eq!(links[0]["url"], "https://github.com/team/project/pull/1");
    assert_eq!(links[1]["label"], "PR #2");
    assert!(
        fs::read_to_string(core.root().join("wrong"))?
            .contains("Review repository does not match Project")
    );
    Ok(())
}

fn start_role(core: &HcSession, client: &mut Client, cli: &str, role: &str, flags: Value) -> Value {
    start_role_with_repository(
        core,
        client,
        cli,
        role,
        flags,
        &core.root().join("repo"),
        "repo",
    )
}

fn start_role_with_repository(
    core: &HcSession,
    client: &mut Client,
    cli: &str,
    role: &str,
    flags: Value,
    repository: &Path,
    repository_name: &str,
) -> Value {
    let manager = setup_with_repository(client, core, repository, repository_name, "", json!([]));
    let profile = call(
        client,
        "cliProfile.create",
        json!({"name":"role-profile","cli":cli,"model":"fixture-model","reasoning":"high","flags":flags}),
    );
    let team = call(
        client,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"role-team","roles":[{"roleId":role,"count":1,"cliOrder":[profile["id"]],"overrides":"Follow Role rules","skills":[]}]}}),
    );
    let draft = client.call(
        "session.create",
        json!({"name":"launch","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let dir = core
        .root()
        .join(client.project_runs("sample"))
        .join(draft["id"].as_str().unwrap().trim_start_matches("session:"));
    fs::write(dir.join("task.md"), "Complete Role task").unwrap();
    call(
        client,
        "worktree.create",
        json!({"name":"launch","sessionId":draft["id"]}),
    );
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(client, "pane.list", json!({})),
        |v| v[0]["terminal"].is_object() || v[0]["state"]["activity"]["kind"] == "blocked",
    )
}

fn role_launch(
    core: &HcSession,
    client: &mut Client,
    cli: &str,
    role: &str,
    flags: Value,
) -> Value {
    let panes = start_role(core, client, cli, role, flags);
    assert!(panes[0]["terminal"].is_object(), "{panes}");
    wait_for(
        || {
            fs::read(core.root().join("role-launch.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or(Value::Null)
        },
        Value::is_object,
    )
}

fn role_repo(core: &HcSession, tracked: &[(&str, &str)]) -> Result<std::path::PathBuf> {
    let repo = core.root().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "integration"]);
    for (path, text) in tracked {
        let file = repo.join(path);
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, text)?;
        git(&repo, &["add", path]);
    }
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "base",
        ],
    );
    Ok(repo)
}

struct CodexRoleScripts {
    manager_claude: Value,
    role_codex: Value,
}

fn start_claude_manager_codex_role(
    core: &HcSession,
    extra_env: &[(&str, &str)],
    name: &str,
    scripts: CodexRoleScripts,
) -> Result<(support::Process, Client, Value, Value)> {
    start_claude_manager_codex_role_on(core, core, extra_env, name, scripts)
}

fn start_claude_manager_codex_role_on(
    manager_core: &HcSession,
    role_core: &HcSession,
    extra_env: &[(&str, &str)],
    name: &str,
    scripts: CodexRoleScripts,
) -> Result<(support::Process, Client, Value, Value)> {
    install(manager_core)?;
    if role_core.name() != manager_core.name() {
        install(role_core)?;
    }
    role_repo(role_core, &[])?;
    fs::write(
        manager_core.root().join("claude.json"),
        json!({ "steps": scripts.manager_claude }).to_string(),
    )?;
    fs::write(
        role_core.root().join("codex.json"),
        json!({ "steps": scripts.role_codex }).to_string(),
    )?;
    let (server, mut c) = control_with(manager_core, extra_env);
    let manager = setup(&mut c, manager_core, "", json!([]));
    if role_core.name() != manager_core.name() {
        let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
        let mut cfg = project["config"].clone();
        cfg["repositories"]
            .as_array_mut()
            .unwrap()
            .push(json!({"machineId":core_id(role_core),"path":role_core.root().join("repo")}));
        cfg["worktreeRoot"] = json!(role_core.root().join("work trees"));
        call(
            &mut c,
            "project.update",
            json!({"id":manager["projectId"],"config":cfg}),
        );
    }
    let manager_profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":format!("{name}-manager"),"cli":"claude","model":"fixture-manager","flags":[]}),
    );
    let mut manager_config = manager["config"].clone();
    manager_config["cliOrder"] = json!([manager_profile["id"]]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":manager_config}),
    );
    let role_profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":format!("{name}-role"),"cli":"codex","model":"fixture-role","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":format!("{name}-team"),"roles":[{"roleId":"role:reviewer","count":1,"cliOrder":[role_profile["id"]],"overrides":"","skills":[]}]}}),
    );
    let session = c.call(
        "session.create",
        json!({"name":name,"managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert!(session["managerTerminal"].is_object(), "{session}");
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    fs::write(
        manager_core
            .root()
            .join(c.project_runs("sample"))
            .join(number)
            .join("task.md"),
        name,
    )?;
    call(
        &mut c,
        "worktree.create",
        json!({"name":name,"sessionId":session["id"],"primaryMachineId":core_id(role_core)}),
    );
    let row = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |rows| rows[0]["terminal"].is_object(),
    )[0]
    .clone();
    Ok((server, c, session, row))
}

#[test]
fn codex_rd_receives_task_on_first_status_with_profile_repo_trust() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let cfg = core.root().join("role-codex");
    fs::create_dir_all(&cfg)?;
    let existing = "# user settings\nmodel = 'saved'\n";
    fs::write(cfg.join("work.config.toml"), existing)?;
    use std::io::Write;
    let mut rc = fs::OpenOptions::new()
        .append(true)
        .open(core.root().join(".profile"))?;
    rc.write_all(
        br#"
if [ -f .git ]; then
    export CODEX_HOME="$HOME/role-codex"
    export GIT_DIR="$HOME/stale-git-directory"
else
    export CODEX_HOME="$HOME/other-codex"
fi
echo loaded profile
cd /
"#,
    )?;

    fs::write(
        core.root().join("codex.json"),
        r#"{"only_model":"fixture-model","steps":[{"capture_launch":"role-launch.json"},{"await_file":"first-status"},{"state":"idle"},{"capture_input":"role-input"},{"hook":"SessionStart"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let observed = role_launch(&core, &mut c, "codex", "role:rd", json!(["-p=work"]));
    let argv = observed["argv"].as_array().unwrap();
    for flag in [
        "--dangerously-bypass-approvals-and-sandbox",
        "--no-daemon",
        "check_for_update_on_startup=false",
        "-m",
        "fixture-model",
    ] {
        assert!(argv.contains(&json!(flag)), "{argv:?}");
    }
    assert!(argv.contains(&json!("--dangerously-bypass-hook-trust")));
    assert!(argv.iter().any(|v| {
        v.as_str().is_some_and(|s| {
            s.starts_with("developer_instructions=") && s.contains("Follow Role rules")
        })
    }));
    assert!(argv.iter().any(|v| {
        v.as_str()
            .is_some_and(|s| s.starts_with("model_reasoning_effort=") && s.contains("high"))
    }));
    for event in ["SessionStart", "PreToolUse"] {
        let prefix = format!("hooks.{event}=");
        let hook = argv
            .iter()
            .filter_map(Value::as_str)
            .find(|s| s.starts_with(&prefix))
            .unwrap();
        let hook: toml::Table = toml::from_str(hook)?;
        let command = &hook["hooks"][event][0]["hooks"][0];
        assert_eq!(command["command"].as_str(), Some("trp hook"));
        assert_eq!(command["timeout"].as_integer(), Some(3));
    }
    let config = fs::read_to_string(cfg.join("work.config.toml"))?;
    assert!(config.starts_with(existing));
    let parsed: toml::Table = toml::from_str(&config)?;
    assert_eq!(
        parsed["projects"][repo.to_str().unwrap()]["trust_level"].as_str(),
        Some("trusted")
    );
    assert_eq!(parsed["projects"].as_table().unwrap().len(), 1);
    assert_eq!(parsed["hooks"]["state"].as_table().unwrap().len(), 7);
    assert!(!cfg.join("config.toml").exists());
    assert!(!cfg.join("=work.config.toml").exists());
    assert!(!core.root().join("other-codex/work.config.toml").exists());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM codex_trust WHERE path=? AND config=?",
            rusqlite::params![repo.to_str(), cfg.join("work.config.toml").to_str()],
            |r| r.get::<_, u32>(0)
        )?,
        1
    );
    assert!(!core.root().join("role-input").exists());
    fs::write(core.root().join("first-status"), "")?;
    wait_for(
        || json!(fs::read_to_string(core.root().join("role-input")).unwrap_or_default()),
        |v| v.as_str().unwrap().contains("trp report"),
    );
    Ok(())
}

fn agy_fixture(core: &HcSession, role: &str, tracked: &[(&str, &str)]) -> Result<Value> {
    install(core)?;
    role_repo(core, tracked)?;
    fs::write(
        core.root().join("agy.json"),
        r#"{"steps":[{"capture_launch":"role-launch.json"},{"state":"idle"},{"capture_input":"role-input","through":"trp report"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(core);
    let observed = role_launch(core, &mut c, "agy", role, json!([]));
    let message = wait_for(
        || json!(fs::read_to_string(core.root().join("role-input")).unwrap_or_default()),
        |v| !v.as_str().unwrap().is_empty(),
    );
    assert!(message.as_str().unwrap().contains("task.md"));
    Ok(observed)
}

struct Writable(std::path::PathBuf);
impl Drop for Writable {
    fn drop(&mut self) {
        let _ = Command::new("chmod")
            .arg("-R")
            .arg("u+w")
            .arg(&self.0)
            .status();
    }
}

fn skill_source(root: &Path, names: &[&str], body: &str) -> Result<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let source = root.join("pack-source");
    for name in names {
        let dir = source.join(name);
        fs::create_dir_all(dir.join("scripts"))?;
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\n---\n{body}\n"),
        )?;
        fs::write(dir.join("scripts/run.sh"), "#!/bin/sh\n")?;
        fs::set_permissions(
            dir.join("scripts/run.sh"),
            fs::Permissions::from_mode(0o755),
        )?;
        if !dir.join("alias.md").exists() {
            std::os::unix::fs::symlink("SKILL.md", dir.join("alias.md"))?;
        }
    }
    Ok(source)
}

fn control_with(core: &HcSession, extra: &[(&str, &str)]) -> (support::Process, Client) {
    let data = core.root().join("data");
    let mut cmd = core.command(TRP);
    cmd.arg("control")
        .env("TROUPE_DATA_DIR", &data)
        .env("TROUPE_CONFIG_DIR", data.join("config"));
    for (key, value) in extra {
        cmd.env(key, value);
    }
    let server = start_command(&data, &mut cmd);
    let mut c = Client::connect(&data);
    c.handshake("test", None);
    (server, c)
}

fn skills_manager(c: &mut Client, manager: &Value, claude: &Value, team: &Value) -> Value {
    call(
        c,
        "manager.create",
        json!({"projectId":manager["projectId"],"config":{"name":"claude manager","scope":"","defaultTeamId":team["id"],"cliOrder":[claude["id"]],"handbook":""}}),
    )
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !done() {
        assert!(
            std::time::Instant::now() < until,
            "timed out waiting for {what}"
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(100));
    }
}

fn both_role_launches_failed(pane: &Value) -> bool {
    let activity = &pane["state"]["activity"];
    activity["kind"] == "blocked"
        && activity["actions"] == json!(["relaunch", "nextLevel"])
        && activity["message"]
            .as_str()
            .is_some_and(|message| message.contains("Two launches failed at this level"))
}

fn skill_notices(c: &mut Client, session: &str) -> Vec<Value> {
    let page = call(
        c,
        "conversation.read",
        json!({"sessionId":session,"cursor":null,"limit":200}),
    );
    page["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["content"]["kind"] == "skillsUnavailable")
        .map(|e| e["content"].clone())
        .collect()
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn launched_panes(c: &mut Client, count: usize) -> Vec<Value> {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let panes = call(c, "pane.list", json!({}));
        let rows = panes.as_array().unwrap().clone();
        if rows.len() == count && rows.iter().all(|p| p["terminal"].is_object()) {
            return rows;
        }
        assert!(std::time::Instant::now() < until, "timed out: {panes}");
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(100));
    }
}

fn start_session(
    c: &mut Client,
    core: &HcSession,
    manager: &Value,
    team: &Value,
    name: &str,
) -> Result<std::path::PathBuf> {
    let draft = c.call(
        "session.create",
        json!({"name":name,"managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let dir = core
        .root()
        .join(c.project_runs("sample"))
        .join(draft["id"].as_str().unwrap().trim_start_matches("session:"));
    fs::write(dir.join("task.md"), "Complete Role task")?;
    call(
        c,
        "worktree.create",
        json!({"name":name,"sessionId":draft["id"]}),
    );
    Ok(dir)
}

#[test]
fn the_control_plane_machine_syncs_packs_and_each_role_mounts_only_its_chosen_skills() -> Result<()>
{
    use std::os::unix::fs::PermissionsExt;
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let skills = core.root().join(".local/share/troupe/skills");
    let _writable = Writable(skills.clone());
    let real = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v cp"])
            .output()?
            .stdout,
    )?;
    let slow = core.root().join("bin/cp");
    fs::write(
        &slow,
        format!(
            "#!/bin/sh\ncase \"$2\" in */runs/*/skills/c) sleep 11 ;; esac\nexec '{}' \"$@\"\n",
            real.trim()
        ),
    )?;
    fs::set_permissions(&slow, fs::Permissions::from_mode(0o755))?;
    let source = skill_source(core.root(), &["a", "b", "c"], "first")?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"await_file":"never"}]}"#,
    )?;
    fs::write(
        core.root().join("agy.json"),
        r#"{"steps":[{"capture_launch":"agy-launch.json"},{"state":"idle"},{"await_file":"never"}]}"#,
    )?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_SKILL_PACK_CHECK_SECS", "1")]);
    let manager = setup(&mut c, &core, "", json!([]));
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"P","source":{"kind":"directory","path":source},"lockedCommit":null,"enabledSkills":["a","b","c"]}),
    );
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Claude","cli":"claude","model":"fixture-claude","flags":[]}),
    );
    let agy = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"agy","cli":"agy","model":"fixture-agy","flags":[]}),
    );
    let missing = c.rpc(
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"bad","roles":[{"roleId":"role:rd","count":1,"cliOrder":[claude["id"]],"overrides":"","skills":[{"packId":"skill-pack:gone","skill":"a"}]}]}}),
    );
    assert!(missing.get("error").is_some(), "{missing}");
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"skills","roles":[
            {"roleId":"role:rd","count":1,"cliOrder":[claude["id"]],"overrides":"","skills":[{"packId":pack["id"],"skill":"a"}]},
            {"roleId":"role:expert","count":1,"cliOrder":[agy["id"]],"overrides":"","skills":[{"packId":pack["id"],"skill":"b"}]},
            {"roleId":"role:auditor","count":1,"cliOrder":[claude["id"]],"overrides":"","skills":[]}
        ]}}),
    );
    let manager = skills_manager(&mut c, &manager, &claude, &team);
    assert_eq!(call(&mut c, "machine.list", json!({})), json!([]));
    let first = start_session(&mut c, &core, &manager, &team, "first")?;
    assert_eq!(
        listing(&first.join("manager/troupe/.claude/skills")),
        ["a", "b", "c"]
    );
    for name in ["a", "b", "c"] {
        let copy = skills.join(name);
        assert_eq!(
            fs::read_to_string(copy.join("SKILL.md"))?,
            format!("---\nname: {name}\n---\nfirst\n")
        );
        for path in [copy.clone(), copy.join("SKILL.md"), copy.join("scripts")] {
            assert_eq!(
                fs::metadata(&path)?.permissions().mode() & 0o222,
                0,
                "{}",
                path.display()
            );
        }
    }
    assert!(fs::symlink_metadata(core.root().join(".agents/skills/troupe-a")).is_err());
    let panes = launched_panes(&mut c, 3);
    let mount = |dir: &Path, role: &str, panes: &[Value]| {
        let pane = panes
            .iter()
            .find(|p| p["role"]["roleId"] == role)
            .unwrap_or_else(|| panic!("{role} missing"));
        dir.join("panes")
            .join(pane["name"].as_str().unwrap())
            .join("troupe")
    };
    let rd = mount(&first, "role:rd", &panes);
    let expert = mount(&first, "role:expert", &panes);
    let auditor = mount(&first, "role:auditor", &panes);
    assert_eq!(listing(&rd.join(".claude/skills")), ["a"]);
    assert!(!rd.join(".agents").exists());
    assert_eq!(listing(&expert.join(".agents/skills")), ["b"]);
    assert!(!expert.join(".claude").exists());
    assert_eq!(listing(&auditor.join(".claude/skills")), ["a", "b", "c"]);
    let launch: Value = serde_json::from_slice(&fs::read(core.root().join("agy-launch.json"))?)?;
    let argv = launch["argv"].as_array().unwrap();
    let add_dir = argv[argv.iter().position(|v| v == "--add-dir").unwrap() + 1]
        .as_str()
        .unwrap();
    assert_eq!(Path::new(add_dir), expert);
    let copy = rd.join(".claude/skills/a");
    assert!(fs::symlink_metadata(&copy)?.is_dir());
    assert_eq!(
        fs::read_to_string(copy.join("SKILL.md"))?,
        "---\nname: a\n---\nfirst\n"
    );
    assert_eq!(fs::read_link(copy.join("alias.md"))?, Path::new("SKILL.md"));
    assert_eq!(
        fs::metadata(copy.join("scripts/run.sh"))?
            .permissions()
            .mode()
            & 0o700,
        0o700
    );
    for path in [copy.clone(), copy.join("SKILL.md"), copy.join("scripts")] {
        assert_ne!(
            fs::metadata(&path)?.permissions().mode() & 0o200,
            0,
            "{}",
            path.display()
        );
    }
    for global in [".claude/skills", ".gemini/config/skills"] {
        assert!(!core.root().join(global).exists(), "{global}");
    }
    assert!(skill_notices(&mut c, panes[0]["sessionId"].as_str().unwrap()).is_empty());

    skill_source(core.root(), &["a"], "second")?;
    let mut available = Value::Null;
    wait_until("new pack revision", || {
        available =
            call(&mut c, "skillPack.get", json!({"id":pack["id"]}))["availableCommit"].clone();
        available.is_string()
    });
    call(
        &mut c,
        "skillPack.pin",
        json!({"packId":pack["id"],"commit":available}),
    );
    let mut config = call(&mut c, "skillPack.get", json!({"id":pack["id"]}))["config"].clone();
    config["enabledSkills"] = json!(["a", "b"]);
    call(
        &mut c,
        "skillPack.update",
        json!({"id":pack["id"],"config":config}),
    );
    let second = start_session(&mut c, &core, &manager, &team, "second")?;
    assert_eq!(listing(&skills), ["a", "b"]);
    assert_eq!(
        listing(&second.join("manager/troupe/.claude/skills")),
        ["a", "b"]
    );
    let all = launched_panes(&mut c, 6);
    let later: Vec<Value> = all
        .into_iter()
        .filter(|p| !panes.iter().any(|q| q["id"] == p["id"]))
        .collect();
    let auditor_later = mount(&second, "role:auditor", &later);
    assert_eq!(listing(&auditor_later.join(".claude/skills")), ["a", "b"]);
    assert_eq!(
        fs::read_to_string(auditor_later.join(".claude/skills/a/SKILL.md"))?,
        "---\nname: a\n---\nsecond\n"
    );
    assert_eq!(
        fs::read_to_string(copy.join("SKILL.md"))?,
        "---\nname: a\n---\nfirst\n"
    );
    assert_eq!(listing(&auditor.join(".claude/skills")), ["a", "b", "c"]);
    Ok(())
}

#[test]
fn local_sessions_restore_pack_skills_after_the_control_machine_is_removed() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let skills = core.root().join(".local/share/troupe/skills");
    let _writable = Writable(skills.clone());
    let source = skill_source(core.root(), &["a"], "local")?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"Local","source":{"kind":"directory","path":source},"enabledSkills":["a"]}),
    );
    let launch = |c: &mut Client, name: &str| {
        c.call(
            "session.create",
            json!({"managerId":manager["id"],"name":name}),
            MANAGER_LAUNCH_TIMEOUT,
        );
    };
    launch(&mut c, "before");
    let skill = skills.join("a/SKILL.md");
    let contents = fs::read_to_string(&skill).expect("the first session installs the local Skill");
    let machine = call(
        &mut c,
        "machine.create",
        json!({"address":{"kind":"control"},"config":{"name":"Control","canSleep":false}}),
    );
    assert_eq!(machine["connection"], "online");
    let deleted = call(
        &mut c,
        "machine.delete",
        json!({"id":machine["id"],"confirmOauth":true}),
    );
    assert_eq!(deleted["paths"], json!([]));
    launch(&mut c, "after");
    assert_eq!(
        fs::read_to_string(&skill).expect("the next session restores the removed Skill"),
        contents
    );
    let state = call(&mut c, "skillPack.get", json!({"id":pack["id"]}));
    let installations = state["installations"].as_array().unwrap();
    let local = core_id(&core);
    assert_eq!(installations.len(), 3);
    assert!(
        installations
            .iter()
            .all(|i| i["machineId"] == local && i["status"] == "synced")
    );
    Ok(())
}

#[test]
fn codex_roles_mount_chosen_skills_reclaim_legacy_links_and_report_user_conflicts() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let skills = core.root().join(".local/share/troupe/skills");
    let _writable = Writable(skills.clone());
    let source = skill_source(core.root(), &["dup", "free", "legacy"], "pack")?;
    let links = core.root().join(".agents/skills");
    let legacy = core.root().join("profile-codex/skills/legacy");
    let unread = core.root().join(".codex/skills/free");
    for (dir, body) in [
        (links.join("dup"), "user dup"),
        (legacy.clone(), "user legacy"),
        (unread.clone(), "user free"),
    ] {
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("SKILL.md"), body)?;
    }
    std::os::unix::fs::symlink(skills.join("free"), links.join("troupe-free"))?;
    {
        use std::io::Write;
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(core.root().join(".profile"))?
            .write_all(b"\nexport CODEX_HOME=\"$HOME/profile-codex\"\necho loaded profile\n")?;
    }
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"await_file":"never"}]}"#,
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"capture_launch":"codex-launch.json"},
            {"state":"idle"},
            {"await_file":"never"}
        ]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT INTO skill_installs(machine,skill,revision,claude,codex,agy) VALUES('machine:stale','free','old',0,1,0)",
        [],
    )?;
    let manager = setup(&mut c, &core, "", json!([]));
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"P","source":{"kind":"directory","path":source},"lockedCommit":null,"enabledSkills":["dup","free","legacy"]}),
    );
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Claude","cli":"claude","model":"fixture-claude","flags":[]}),
    );
    let codex = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex skills","cli":"codex","model":"fixture-codex","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"codex skills","roles":[
            {"roleId":"role:expert","count":1,"cliOrder":[codex["id"]],"overrides":"","skills":[{"packId":pack["id"],"skill":"dup"}]}
        ]}}),
    );
    let manager = skills_manager(&mut c, &manager, &claude, &team);
    assert_eq!(call(&mut c, "machine.list", json!({})), json!([]));
    let dir = start_session(&mut c, &core, &manager, &team, "codex")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    let launch_file = core.root().join("codex-launch.json");
    wait_until("codex launch captured", || launch_file.exists());
    let mounted_dir = dir
        .join("panes")
        .join(pane["name"].as_str().unwrap())
        .join("troupe/.agents/skills");
    assert_eq!(listing(&mounted_dir), ["dup"]);
    assert_eq!(
        fs::read_to_string(mounted_dir.join("dup/SKILL.md"))?,
        "---\nname: dup\n---\npack\n"
    );
    assert_ne!(
        fs::metadata(mounted_dir.join("dup/SKILL.md"))?
            .permissions()
            .mode()
            & 0o200,
        0
    );
    let launch: Value = serde_json::from_slice(&fs::read(&launch_file)?)?;
    let dev_instructions = launch["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .find(|arg| arg.starts_with("developer_instructions="))
        .expect("missing developer_instructions");
    assert!(dev_instructions.contains("## Assigned Troupe Skills"));
    assert!(dev_instructions.contains(&mounted_dir.join("dup/SKILL.md").display().to_string()));
    assert!(!dev_instructions.contains("/free/SKILL.md"));
    assert!(!dev_instructions.contains("/legacy/SKILL.md"));
    assert!(fs::symlink_metadata(links.join("troupe-free")).is_err());
    assert_eq!(listing(&links), ["dup"]);
    assert_eq!(fs::read_to_string(links.join("dup/SKILL.md"))?, "user dup");
    let machine = core_id(&core);
    let mut rows = Vec::new();
    wait_until("codex statuses of the control-plane machine", || {
        rows = call(&mut c, "skillPack.get", json!({"id":pack["id"]}))["installations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["cli"] == "codex")
            .map(|row| {
                (
                    row["machineId"].as_str().unwrap().to_owned(),
                    row["skill"].as_str().unwrap().to_owned(),
                    row["status"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>();
        rows.first().is_some_and(|row| row.0 == machine)
    });
    assert_eq!(
        rows,
        [
            ("dup", "conflict"),
            ("free", "synced"),
            ("legacy", "conflict")
        ]
        .map(|(skill, status)| (machine.clone(), skill.to_owned(), status.to_owned()))
    );
    let kept: Vec<String> = db
        .prepare("SELECT DISTINCT machine FROM skill_installs")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(kept, std::slice::from_ref(&machine));
    db.execute(
        "INSERT INTO skill_installs(machine,skill,revision,claude,codex,agy) VALUES('machine:zzstale','free','old',0,1,0)",
        [],
    )?;
    call(
        &mut c,
        "cliProfile.create",
        json!({"name":"republish","cli":"claude","model":"fixture-claude","flags":[]}),
    );
    let shown: std::collections::BTreeSet<String> =
        call(&mut c, "skillPack.get", json!({"id":pack["id"]}))["installations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["machineId"].as_str().unwrap().to_owned())
            .collect();
    assert_eq!(shown, std::collections::BTreeSet::from([machine.clone()]));

    call(&mut c, "skillPack.delete", json!({"id":pack["id"]}));
    wait_until("copies leave with the pack", || listing(&skills).is_empty());
    assert_eq!(listing(&links), ["dup"]);
    assert_eq!(fs::read_to_string(links.join("dup/SKILL.md"))?, "user dup");
    assert_eq!(fs::read_to_string(legacy.join("SKILL.md"))?, "user legacy");
    assert_eq!(fs::read_to_string(unread.join("SKILL.md"))?, "user free");
    assert_eq!(
        fs::read_to_string(mounted_dir.join("dup/SKILL.md"))?,
        "---\nname: dup\n---\npack\n"
    );
    Ok(())
}

#[test]
fn codex_manager_role_and_handoff_isolate_skills_and_inject_budgeted_index() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let skills = core.root().join(".local/share/troupe/skills");
    let _writable = Writable(skills.clone());
    let source = core.root().join("skill-source");
    for (name, body) in [
        (
            "auto-a",
            "---\nname: auto-a\ndescription: Automate alpha checks\n---\nAlpha workflow\n",
        ),
        (
            "auto-b",
            "---\nname: auto-b\ndescription: Automate beta checks\n---\nBeta workflow\n",
        ),
        (
            "manual-m",
            "---\nname: manual-m\ndescription: Hidden manual description\ndisable-model-invocation: true\n---\nManual workflow\n",
        ),
        (
            "other-z",
            "---\nname: other-z\ndescription: Unassigned skill\n---\nOther workflow\n",
        ),
    ] {
        let dir = source.join(name);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("SKILL.md"), body)?;
    }
    let user_links = core.root().join(".agents/skills");
    fs::create_dir_all(&user_links)?;
    std::os::unix::fs::symlink(skills.join("auto-a"), user_links.join("troupe-auto-a"))?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"claude-input.txt"},
            {"capture_input":"claude-handoff-ask.txt"},
            {"state":"idle"},
            {"hook":"Stop"}
        ]})
        .to_string(),
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"capture_launch":"codex-mgr-launch.json"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"codex-mgr-handoff-ask.txt"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/codex-mgr-handoff-ask.txt"); trp report "outbound note" --file "$path""#]},
            {"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let manager_base = setup(&mut c, &core, "", json!([]));
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"Modes","source":{"kind":"directory","path":source},"lockedCommit":null,"enabledSkills":["auto-a","auto-b","manual-m","other-z"]}),
    );
    let codex_manager = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Codex Manager","cli":"codex","model":"fixture-codex-mgr","flags":[]}),
    );
    let codex_role = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Codex Role","cli":"codex","model":"fixture-codex-role","flags":[]}),
    );
    let claude_role = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Claude Role","cli":"claude","model":"fixture-claude-role","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager_base["projectId"],"config":{"name":"Isolated","roles":[
            {"roleId":"role:expert","count":1,"cliOrder":[codex_role["id"]],"overrides":"","skills":[
                {"packId":pack["id"],"skill":"auto-a"},
                {"packId":pack["id"],"skill":"manual-m"}
            ]},
            {"roleId":"role:auditor","count":1,"cliOrder":[claude_role["id"],codex_role["id"]],"overrides":"","skills":[
                {"packId":pack["id"],"skill":"auto-a"},
                {"packId":pack["id"],"skill":"manual-m"}
            ]}
        ]}}),
    );
    let manager = skills_manager(&mut c, &manager_base, &codex_manager, &team);
    let draft = c.call(
        "session.create",
        json!({"name":"isolated","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let dir = core
        .root()
        .join(c.project_runs("sample"))
        .join(draft["id"].as_str().unwrap().trim_start_matches("session:"));

    assert!(fs::symlink_metadata(user_links.join("troupe-auto-a")).is_err());
    assert!(listing(&user_links).is_empty());

    let mgr_skills = dir.join("manager/troupe/.agents/skills");
    assert_eq!(
        listing(&mgr_skills),
        ["auto-a", "auto-b", "manual-m", "other-z"]
    );
    let mgr_launch = core.root().join("codex-mgr-launch.json");
    wait_until("codex manager launch captured", || mgr_launch.exists());
    let mgr_argv: Value = serde_json::from_slice(&fs::read(&mgr_launch)?)?;
    let mgr_dev = mgr_argv["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .find(|arg| arg.starts_with("developer_instructions="))
        .expect("missing codex manager developer_instructions");
    assert!(mgr_dev.contains("## Assigned Troupe Skills"));
    assert!(mgr_dev.contains("Automate alpha checks"));
    assert!(mgr_dev.contains("Automate beta checks"));
    assert!(mgr_dev.contains("Unassigned skill"));
    assert!(mgr_dev.contains(&mgr_skills.join("manual-m/SKILL.md").display().to_string()));
    assert!(!mgr_dev.contains("Hidden manual description"));
    assert!(mgr_dev.find("- auto-a:").unwrap() < mgr_dev.find("- manual-m ->").unwrap());
    let session_id = draft["id"].as_str().unwrap().to_owned();
    wait_until("codex manager ready for handoff", || {
        let current = call(&mut c, "session.get", json!({"id":session_id}));
        !current["cliSessions"].as_array().unwrap().is_empty()
            && current["managerState"]["activity"]["kind"] == "idle"
    });
    let mgr_claude_launch = core.root().join("claude-mgr-handoff.json");
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"capture_launch":"claude-mgr-handoff.json"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"claude-mgr-first.txt","through":"</troupe>"},
            {"state":"working"},
            {"state":"idle"},
            {"capture_input":"claude-mgr-handoff-ask.txt"},
            {"run":["sh","-ec",r#"path=$(sed -n 's/.*--file //p' "$HOME/claude-mgr-handoff-ask.txt"); trp report "return note" --file "$path""#]},
            {"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"manager","sessionId":session_id},"profileId":claude_role["id"]}),
    );
    wait_until("manager switched to claude", || {
        let current = call(&mut c, "session.get", json!({"id":session_id}));
        current["currentProfileId"] == claude_role["id"]
            && current["managerState"]["kind"] == "known"
            && current["managerState"]["activity"]["kind"] == "idle"
            && mgr_claude_launch.exists()
    });
    assert!(!mgr_skills.exists());
    assert_eq!(
        listing(&dir.join("manager/troupe/.claude/skills")),
        ["auto-a", "auto-b", "manual-m", "other-z"]
    );
    assert!(
        !fs::read_to_string(dir.join("manager/role.md"))?.contains("## Assigned Troupe Skills")
    );
    let mgr_codex_back = core.root().join("codex-mgr-back.json");
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"capture_launch":"codex-mgr-back.json"},
            {"state":"idle"},
            {"capture_input":"codex-mgr-back-first.txt","through":"</troupe>"},
            {"state":"working"},
            {"hook":"SessionStart"},
            {"state":"idle"},
            {"await_file":"never"}
        ]})
        .to_string(),
    )?;
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"manager","sessionId":session_id},"profileId":codex_manager["id"]}),
    );
    wait_until("manager switched back to codex", || {
        let current = call(&mut c, "session.get", json!({"id":session_id}));
        current["currentProfileId"] == codex_manager["id"]
            && current["managerState"]["kind"] == "known"
            && current["managerState"]["activity"]["kind"] == "idle"
            && mgr_codex_back.exists()
    });
    assert!(!dir.join("manager/troupe/.claude/skills").exists());
    assert_eq!(
        listing(&mgr_skills),
        ["auto-a", "auto-b", "manual-m", "other-z"]
    );
    let mgr_back_md = fs::read_to_string(dir.join("manager/role.md"))?;
    assert!(mgr_back_md.contains("## Assigned Troupe Skills"));
    assert!(mgr_back_md.contains(&mgr_skills.join("auto-a/SKILL.md").display().to_string()));
    assert!(!mgr_back_md.contains("Hidden manual description"));
    let mgr_back_argv: Value = serde_json::from_slice(&fs::read(&mgr_codex_back)?)?;
    let mgr_back_dev = mgr_back_argv["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .find(|arg| arg.starts_with("developer_instructions="))
        .expect("missing codex manager handoff developer_instructions");
    assert!(mgr_back_dev.contains("## Assigned Troupe Skills"));
    assert!(mgr_back_dev.contains(&mgr_skills.join("auto-a/SKILL.md").display().to_string()));
    assert!(!mgr_back_dev.contains("Hidden manual description"));

    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"claude-input.txt"},
            {"capture_input":"claude-handoff-ask.txt"},
            {"state":"idle"},
            {"hook":"Stop"}
        ]})
        .to_string(),
    )?;
    let role_launch = core.root().join("codex-role-launch.json");
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"capture_launch":"codex-role-launch.json"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"await_file":"never"}
        ]})
        .to_string(),
    )?;
    fs::write(dir.join("task.md"), "Complete Role task")?;
    call(
        &mut c,
        "worktree.create",
        json!({"name":"isolated","sessionId":draft["id"]}),
    );

    let panes = launched_panes(&mut c, 2);
    wait_until("codex role launch captured", || role_launch.exists());
    let expert = panes
        .iter()
        .find(|p| p["role"]["roleId"] == "role:expert")
        .unwrap();
    let auditor = panes
        .iter()
        .find(|p| p["role"]["roleId"] == "role:auditor")
        .unwrap();
    let expert_dir = dir.join("panes").join(expert["name"].as_str().unwrap());
    let expert_skills = expert_dir.join("troupe/.agents/skills");
    assert_eq!(listing(&expert_skills), ["auto-a", "manual-m"]);
    let expert_role_md = fs::read_to_string(expert_dir.join("role.md"))?;
    assert!(expert_role_md.contains("## Assigned Troupe Skills"));
    assert!(expert_role_md.contains("read its SKILL.md first"));
    assert!(expert_role_md.contains(&format!(
        "- auto-a: Automate alpha checks -> {}",
        expert_skills.join("auto-a/SKILL.md").display()
    )));
    assert!(expert_role_md.contains(&format!(
        "- manual-m -> {}",
        expert_skills.join("manual-m/SKILL.md").display()
    )));
    assert!(!expert_role_md.contains("Hidden manual description"));
    assert!(!expert_role_md.contains("auto-b"));
    assert!(!expert_role_md.contains("other-z"));
    assert!(
        expert_role_md.find("- auto-a:").unwrap() < expert_role_md.find("- manual-m ->").unwrap()
    );
    let role_argv: Value = serde_json::from_slice(&fs::read(&role_launch)?)?;
    let role_dev = role_argv["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .find(|arg| arg.starts_with("developer_instructions="))
        .expect("missing codex role developer_instructions");
    assert!(role_dev.contains("## Assigned Troupe Skills"));
    assert!(role_dev.contains(&expert_skills.join("auto-a/SKILL.md").display().to_string()));
    assert!(!role_dev.contains("auto-b"));
    assert!(!role_dev.contains("other-z"));

    let auditor_dir = dir.join("panes").join(auditor["name"].as_str().unwrap());
    assert_eq!(
        listing(&auditor_dir.join("troupe/.claude/skills")),
        ["auto-a", "manual-m"]
    );
    assert!(!auditor_dir.join("troupe/.agents/skills").exists());
    assert!(
        !fs::read_to_string(auditor_dir.join("role.md"))?.contains("## Assigned Troupe Skills")
    );
    wait_until("auditor claude ready", || {
        let current = call(&mut c, "pane.get", json!({"id":auditor["id"]}));
        current["currentCliSession"]["sessionId"].is_string()
            && current["state"]["activity"]["kind"] == "idle"
            && core.root().join("claude-input.txt").exists()
    });

    call(&mut c, "skillPack.delete", json!({"id":pack["id"]}));
    wait_until("pack copies removed from machine", || {
        listing(&skills).is_empty()
    });

    let before_terminal = auditor["terminal"]["hcTerminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    let handoff_launch = core.root().join("codex-handoff.json");
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"capture_launch":"codex-handoff.json"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"handoff-codex-input.txt"},
            {"state":"working"},
            {"state":"idle"},
            {"hook":"Stop"},
            {"capture_input":"codex-handoff-ask.txt"},
            {"state":"idle"},
            {"hook":"Stop"}
        ]})
        .to_string(),
    )?;
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":auditor["id"]},"profileId":codex_role["id"]}),
    );
    wait_until("auditor switched to codex", || {
        let current = call(&mut c, "pane.get", json!({"id":auditor["id"]}));
        current["terminal"]["hcTerminalId"]
            .as_str()
            .is_some_and(|addr| addr != before_terminal)
            && current["currentCliSession"]["cli"] == "codex"
            && current["state"]["kind"] == "known"
            && current["state"]["activity"]["kind"] == "idle"
            && handoff_launch.exists()
    });
    assert!(!auditor_dir.join("troupe/.claude/skills").exists());
    let auditor_agents = auditor_dir.join("troupe/.agents/skills");
    assert_eq!(listing(&auditor_agents), ["auto-a", "manual-m"]);
    let auditor_codex_md = fs::read_to_string(auditor_dir.join("role.md"))?;
    assert!(auditor_codex_md.contains("## Assigned Troupe Skills"));
    assert!(auditor_codex_md.contains(&format!(
        "- auto-a: Automate alpha checks -> {}",
        auditor_agents.join("auto-a/SKILL.md").display()
    )));
    assert!(auditor_codex_md.contains(&format!(
        "- manual-m -> {}",
        auditor_agents.join("manual-m/SKILL.md").display()
    )));
    assert!(!auditor_codex_md.contains("Hidden manual description"));
    let codex_handoff_argv: Value = serde_json::from_slice(&fs::read(&handoff_launch)?)?;
    let handoff_dev = codex_handoff_argv["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .find(|arg| arg.starts_with("developer_instructions="))
        .expect("missing codex handoff developer_instructions");
    assert!(handoff_dev.contains("## Assigned Troupe Skills"));
    assert!(handoff_dev.contains(&auditor_agents.join("auto-a/SKILL.md").display().to_string()));

    let codex_terminal =
        call(&mut c, "pane.get", json!({"id":auditor["id"]}))["terminal"]["hcTerminalId"]
            .as_str()
            .unwrap()
            .to_owned();
    let claude_back = core.root().join("claude-back.json");
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"capture_launch":"claude-back.json"},
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"capture_input":"claude-back-input.txt"},
            {"state":"working"},
            {"await_file":"never"}
        ]})
        .to_string(),
    )?;
    call(
        &mut c,
        "cliProfile.switch",
        json!({"target":{"kind":"pane","paneId":auditor["id"]},"profileId":claude_role["id"]}),
    );
    wait_until("auditor switched back to claude", || {
        let current = call(&mut c, "pane.get", json!({"id":auditor["id"]}));
        current["terminal"]["hcTerminalId"]
            .as_str()
            .is_some_and(|addr| addr != codex_terminal)
            && claude_back.exists()
    });
    assert!(!auditor_dir.join("troupe/.agents/skills").exists());
    assert_eq!(
        listing(&auditor_dir.join("troupe/.claude/skills")),
        ["auto-a", "manual-m"]
    );
    assert!(
        !fs::read_to_string(auditor_dir.join("role.md"))?.contains("## Assigned Troupe Skills")
    );
    Ok(())
}

#[test]
fn codex_explicit_skill_repairs_an_empty_snapshot_on_a_registered_machine() -> Result<()> {
    codex_empty_snapshot(true)
}

#[test]
fn codex_explicit_skill_reports_an_empty_snapshot_on_an_unregistered_machine() -> Result<()> {
    codex_empty_snapshot(false)
}

fn codex_empty_snapshot(registered: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"version":"0.170.0","logged_in":true,"steps":[{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let source = skill_source(core.root(), &["review"], "locked")?;
    let skills = core.root().join(".local/share/troupe/skills");
    let _writable = Writable(skills.clone());
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"Review","source":{"kind":"directory","path":source},"enabledSkills":["review"]}),
    );
    let chosen = json!([{"packId":pack["id"],"skill":"review"}]);
    if registered {
        let machine = call(
            &mut c,
            "machine.create",
            json!({"address":{"kind":"control"},"config":{"name":"Control","canSleep":false}}),
        );
        let profile = call(
            &mut c,
            "machineProfile.create",
            json!({"name":"Skills","skills":chosen}),
        );
        call(
            &mut c,
            "machine.syncSkills",
            json!({"machineId":machine["id"],"profileId":profile["id"]}),
        );
    }
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Codex","roles":[{
            "roleId":"role:expert","count":1,"cliOrder":manager["config"]["cliOrder"],
            "overrides":"","skills":chosen
        }]}}),
    );
    let draft = c.call(
        "session.create",
        json!({"name":"skills","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let session = draft["id"].as_str().unwrap();
    let dir = core
        .root()
        .join(c.project_runs("sample"))
        .join(session.trim_start_matches("session:"));
    let frozen = if registered {
        dir.join("panes/expert/skills")
    } else {
        dir.join("skills")
    };
    fs::create_dir_all(&frozen)?;
    drop(Writable(skills.join("review")));
    fs::remove_dir_all(skills.join("review"))?;
    fs::write(dir.join("task.md"), "Check Skill")?;
    call(
        &mut c,
        "worktree.create",
        json!({"name":"skills","sessionId":session}),
    );
    let pane = &launched_panes(&mut c, 1)[0];
    assert_eq!(pane["name"], "expert");
    let notices = skill_notices(&mut c, session);
    let message = "Explicit Codex Role Skills missing from an empty snapshot must bypass the empty mount optimization";
    if registered {
        for root in [&skills, &frozen] {
            assert_eq!(
                fs::read_to_string(root.join("review/SKILL.md"))
                    .ok()
                    .as_deref(),
                Some("---\nname: review\n---\nlocked\n"),
                "{message}, expected upload and restore of {}",
                root.display()
            );
        }
        assert!(notices.is_empty(), "{notices:?}");
    } else {
        assert_eq!(
            notices,
            [
                json!({"kind":"skillsUnavailable","paneId":pane["id"],"roleId":"role:expert","skills":[
                    {"packId":pack["id"],"skill":"review","reason":"notOnMachine"}
                ]})
            ],
            "{message}, expected skillsUnavailable"
        );
    }
    Ok(())
}

#[test]
fn unavailable_skill_choices_are_announced_once_and_the_team_still_saves() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let skills = core.root().join(".local/share/troupe/skills");
    let _writable = Writable(skills.clone());
    let source = skill_source(core.root(), &["a", "b", "d"], "first")?;
    let other = core.root().join("other-source/x");
    fs::create_dir_all(&other)?;
    fs::write(other.join("SKILL.md"), "---\nname: x\n---\n")?;
    fs::write(core.root().join("claude.json"), r#"{"steps":[]}"#)?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"P","source":{"kind":"directory","path":source},"lockedCommit":null,"enabledSkills":["a","b"]}),
    );
    let gone = call(
        &mut c,
        "skillPack.create",
        json!({"name":"Q","source":{"kind":"directory","path":other.parent().unwrap()},"lockedCommit":null,"enabledSkills":["x"]}),
    );
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Claude","cli":"claude","model":"fixture-claude","flags":[]}),
    );
    let selections = json!([
        {"packId":pack["id"],"skill":"a"},
        {"packId":pack["id"],"skill":"nosuch"},
        {"packId":pack["id"],"skill":"d"},
        {"packId":pack["id"],"skill":"b"},
        {"packId":gone["id"],"skill":"x"}
    ]);
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"skills","roles":[
            {"roleId":"role:rd","count":1,"cliOrder":[claude["id"]],"overrides":"","skills":selections}
        ]}}),
    );
    let bystander = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"others","roles":[
            {"roleId":"role:rd","count":1,"cliOrder":[claude["id"]],"overrides":"","skills":[{"packId":pack["id"],"skill":"a"}]}
        ]}}),
    );
    let mut users = call(&mut c, "skillPack.get", json!({"id":pack["id"]}))["teamIds"]
        .as_array()
        .unwrap()
        .clone();
    users.sort_by_key(|v| v.as_str().unwrap().to_owned());
    let mut expected = vec![team["id"].clone(), bystander["id"].clone()];
    expected.sort_by_key(|v| v.as_str().unwrap().to_owned());
    assert_eq!(users, expected);
    assert_eq!(
        call(&mut c, "skillPack.get", json!({"id":gone["id"]}))["teamIds"],
        json!([team["id"]])
    );
    call(&mut c, "skillPack.delete", json!({"id":gone["id"]}));

    let mut config = team["config"].clone();
    config["name"] = json!("renamed");
    assert_eq!(
        call(
            &mut c,
            "team.update",
            json!({"id":team["id"],"config":config})
        )["config"]["name"],
        "renamed"
    );
    let mut added = config.clone();
    added["roles"][0]["skills"]
        .as_array_mut()
        .unwrap()
        .push(json!({"packId":gone["id"],"skill":"y"}));
    let refused = c.rpc("team.update", json!({"id":team["id"],"config":added}));
    assert_eq!(refused["error"]["code"], -32004, "{refused}");
    let mut moved = config.clone();
    moved["roles"]
        .as_array_mut()
        .unwrap()
        .push(json!({"roleId":"role:expert","count":1,"cliOrder":[claude["id"]],"overrides":"","skills":[{"packId":gone["id"],"skill":"x"}]}));
    let refused = c.rpc("team.update", json!({"id":team["id"],"config":moved}));
    assert_eq!(refused["error"]["code"], -32004, "{refused}");

    let draft = c.call(
        "session.create",
        json!({"name":"first","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(listing(&skills), ["a", "b"]);
    assert!(
        Command::new("chmod")
            .arg("-R")
            .arg("u+w")
            .arg(skills.join("b"))
            .status()?
            .success()
    );
    fs::remove_dir_all(skills.join("b"))?;
    let session = draft["id"].as_str().unwrap();
    let dir = core
        .root()
        .join(c.project_runs("sample"))
        .join(session.trim_start_matches("session:"));
    fs::write(dir.join("task.md"), "Complete Role task")?;
    call(
        &mut c,
        "worktree.create",
        json!({"name":"first","sessionId":draft["id"]}),
    );
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({}))[0].clone(),
        both_role_launches_failed,
    );
    assert_eq!(
        listing(
            &dir.join("panes")
                .join(pane["name"].as_str().unwrap())
                .join("troupe/.claude/skills")
        ),
        ["a"]
    );
    assert_eq!(
        skill_notices(&mut c, session),
        [
            json!({"kind":"skillsUnavailable","paneId":pane["id"],"roleId":"role:rd","skills":[
                {"packId":pack["id"],"skill":"nosuch","reason":"notInPack"},
                {"packId":pack["id"],"skill":"d","reason":"disabled"},
                {"packId":gone["id"],"skill":"x","reason":"packDeleted"},
                {"packId":pack["id"],"skill":"b","reason":"notOnMachine"}
            ]})
        ]
    );
    assert!(fs::symlink_metadata(core.root().join(".agents/skills/troupe-a")).is_err());
    drop(c);
    drop(_server);
    let (_server, mut c) = control(&core);
    call(&mut c, "skillPack.delete", json!({"id":pack["id"]}));
    wait_until("the copies to leave after a restart", || {
        listing(&skills).is_empty()
    });
    Ok(())
}

#[test]
fn a_started_worktree_keeps_its_frozen_skills_after_the_pack_is_deleted() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let skills = core.root().join(".local/share/troupe/skills");
    let _writable = Writable(skills.clone());
    let source = skill_source(core.root(), &["a"], "first")?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"await_file":"go"}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"P","source":{"kind":"directory","path":source},"lockedCommit":null,"enabledSkills":["a"]}),
    );
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Claude","cli":"claude","model":"fixture-claude","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"skills","roles":[
            {"roleId":"role:rd","count":1,"cliOrder":[claude["id"]],"overrides":"","skills":[{"packId":pack["id"],"skill":"a"}]}
        ]}}),
    );
    let dir = start_session(&mut c, &core, &manager, &team, "first")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    let mounted = dir
        .join("panes")
        .join(pane["name"].as_str().unwrap())
        .join("troupe/.claude/skills");
    assert_eq!(listing(&mounted), ["a"]);
    assert!(fs::symlink_metadata(core.root().join(".agents/skills/troupe-a")).is_err());
    call(&mut c, "skillPack.delete", json!({"id":pack["id"]}));
    wait_until("the machine copy to leave with its pack", || {
        !skills.join("a").exists()
    });
    fs::write(core.root().join("go"), "")?;
    let current = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        both_role_launches_failed,
    );
    assert_ne!(current["terminal"], pane["terminal"]);
    assert_eq!(listing(&mounted), ["a"]);
    assert_eq!(
        fs::read_to_string(mounted.join("a/SKILL.md"))?,
        "---\nname: a\n---\nfirst\n"
    );
    assert!(skill_notices(&mut c, pane["sessionId"].as_str().unwrap()).is_empty());
    Ok(())
}

#[test]
fn a_failed_control_plane_sync_still_launches_and_reports_the_missing_skill() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let skills = core.root().join(".local/share/troupe/skills");
    let _writable = Writable(skills.clone());
    let source = skill_source(core.root(), &["a"], "first")?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"await_file":"never"}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"P","source":{"kind":"directory","path":source},"lockedCommit":null,"enabledSkills":["a"]}),
    );
    fs::remove_dir_all(core.root().join("data/skill-packs").join(format!(
        "{}.git",
        pack["id"].as_str().unwrap().trim_start_matches("skill-pack:")
    )))?;
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Claude","cli":"claude","model":"fixture-claude","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"skills","roles":[
            {"roleId":"role:rd","count":1,"cliOrder":[claude["id"]],"overrides":"","skills":[{"packId":pack["id"],"skill":"a"}]}
        ]}}),
    );
    let manager = skills_manager(&mut c, &manager, &claude, &team);
    let dir = start_session(&mut c, &core, &manager, &team, "first")?;
    let pane = launched_panes(&mut c, 1).remove(0);
    assert!(!skills.join("a").exists());
    assert_eq!(
        listing(
            &dir.join("panes")
                .join(pane["name"].as_str().unwrap())
                .join("troupe/.claude/skills")
        ),
        Vec::<String>::new()
    );
    assert_eq!(
        skill_notices(&mut c, pane["sessionId"].as_str().unwrap()),
        [
            json!({"kind":"skillsUnavailable","paneId":pane["id"],"roleId":"role:rd","skills":[
                {"packId":pack["id"],"skill":"a","reason":"notOnMachine"}
            ]})
        ]
    );
    Ok(())
}

#[test]
fn agy_expert_reads_rules_in_its_non_git_pane() -> Result<()> {
    let core = HcSession::start()?;
    let observed = agy_fixture(&core, "role:expert", &[])?;
    let cwd = Path::new(observed["cwd"].as_str().unwrap());
    assert!(cwd.ends_with("panes/expert"));
    assert!(
        observed["instructions"]
            .as_str()
            .unwrap()
            .contains("Follow Role rules")
    );
    let argv = observed["argv"].as_array().unwrap();
    let arg = |name: &str| {
        argv[argv.iter().position(|v| v == name).unwrap() + 1]
            .as_str()
            .unwrap()
    };
    assert_eq!(observed["env"]["AGY_CLI_OSC7501"], "on");
    assert_eq!(observed["env"]["AGY_CLI_DISABLE_AUTO_UPDATE"], "true");
    assert_eq!(arg("--model"), "fixture-model");
    assert!(argv.contains(&json!("--dangerously-skip-permissions")));
    assert_eq!(
        serde_json::from_str::<Value>(arg("--settings"))?,
        json!({"trustedWorkspaces":[cwd]})
    );
    assert_eq!(Path::new(arg("--add-dir")), cwd.join("troupe"));
    let hooks: Value = serde_json::from_slice(&fs::read(cwd.join(".agents/hooks.json"))?)?;
    assert_eq!(hooks["troupe"]["SessionStart"][0]["timeout"], 3);
    assert_eq!(hooks["troupe"]["PreToolUse"][0]["hooks"][0]["timeout"], 3);
    Ok(())
}

#[test]
fn agy_rd_reads_ignored_rules_and_hooks_at_its_worktree_root() -> Result<()> {
    let core = HcSession::start()?;
    let observed = agy_fixture(&core, "role:rd", &[])?;
    let cwd = Path::new(observed["cwd"].as_str().unwrap());
    assert_eq!(
        Path::new(git(cwd, &["rev-parse", "--show-toplevel"]).trim()),
        cwd
    );
    assert!(
        observed["instructions"]
            .as_str()
            .unwrap()
            .contains("Follow Role rules")
    );
    for path in [".agents/AGENTS.md", ".agents/hooks.json"] {
        assert!(cwd.join(path).is_file());
        assert!(git(cwd, &["check-ignore", "-v", path]).contains("info/exclude"));
    }
    assert!(git(cwd, &["status", "--porcelain"]).is_empty());
    Ok(())
}

#[test]
fn agy_tracked_files_preserved_with_rules_in_first_message_and_scoped_global_hooks() -> Result<()> {
    let core = HcSession::start()?;
    let global = core.root().join(".gemini/config/hooks.json");
    fs::create_dir_all(global.parent().unwrap())?;
    fs::write(&global, r#"{"user":{"Stop":[]}}"#)?;
    let observed = agy_fixture(
        &core,
        "role:rd",
        &[
            (".agents/AGENTS.md", "Repository conventions"),
            (".agents/hooks.json", r#"{"project":{}}"#),
        ],
    )?;
    let cwd = Path::new(observed["cwd"].as_str().unwrap());
    assert_eq!(observed["instructions"], "Repository conventions");
    assert_eq!(
        fs::read_to_string(cwd.join(".agents/hooks.json"))?,
        r#"{"project":{}}"#
    );
    assert!(fs::read_to_string(core.root().join("role-input"))?.contains("Follow Role rules"));
    let hooks: Value = serde_json::from_slice(&fs::read(global)?)?;
    assert_eq!(hooks["user"], json!({"Stop":[]}));
    let command = hooks["troupe"]["SessionStart"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        Command::new("sh")
            .args(["-c", command])
            .env_clear()
            .status()?
            .success()
    );
    assert_eq!(observed["env"]["TROUPE_AGY_GLOBAL_HOOKS"], "1");
    assert!(git(cwd, &["status", "--porcelain"]).is_empty());
    Ok(())
}

#[test]
fn codex_reviewer_allows_pane_inside_an_unrelated_git_repository() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let runs = core.root().join(".local/share/troupe/runs");
    fs::create_dir_all(&runs)?;
    git(&runs, &["init"]);
    let config = core.root().join(".codex/config.toml");
    fs::create_dir_all(config.parent().unwrap())?;
    let user = format!(
        "# user\n[projects.'{}']\ntrust_level = 'untrusted'\n",
        repo.display()
    );
    fs::write(&config, &user)?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"only_model":"fixture-model","steps":[{"capture_launch":"role-launch.json"},{"state":"idle"},{"capture_input":"role-input"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let observed = role_launch(
        &core,
        &mut c,
        "codex",
        "role:reviewer",
        json!([
            "--dangerously-bypass-hook-trust",
            "--sandbox",
            "read-only",
            "--ask-for-approval",
            "never"
        ]),
    );
    let cwd = Path::new(observed["cwd"].as_str().unwrap());
    assert!(cwd.ends_with("panes/reviewer"));
    assert_eq!(
        Path::new(git(cwd, &["rev-parse", "--show-toplevel"]).trim()),
        runs
    );
    let argv = observed["argv"].as_array().unwrap();
    assert!(argv.contains(&json!("--dangerously-bypass-approvals-and-sandbox")));
    assert!(!argv.contains(&json!("--sandbox")));
    assert!(!argv.contains(&json!("read-only")));
    assert!(!argv.contains(&json!("--ask-for-approval")));
    assert!(!argv.contains(&json!("never")));
    let config_text = fs::read_to_string(&config)?;
    assert!(config_text.contains(&user));
    let trusted_hooks: toml::Table = toml::from_str(&config_text)?;
    assert_eq!(trusted_hooks["hooks"]["state"].as_table().unwrap().len(), 7);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM codex_trust", [], |r| r
            .get::<_, u32>(0))?,
        0
    );
    wait_for(
        || json!(fs::read_to_string(core.root().join("role-input")).unwrap_or_default()),
        |v| v.as_str().unwrap().contains("trp report"),
    );
    Ok(())
}

#[test]
fn codex_expert_allows_readonly_pane_inside_an_unrelated_git_repository() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let runs = core.root().join(".local/share/troupe/runs");
    fs::create_dir_all(&runs)?;
    git(&runs, &["init"]);
    let config = core.root().join(".codex/config.toml");
    fs::create_dir_all(config.parent().unwrap())?;
    fs::write(
        &config,
        format!(
            "# user\n[projects.'{}']\ntrust_level = 'untrusted'\n",
            repo.display()
        ),
    )?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"only_model":"fixture-model","steps":[{"capture_launch":"role-launch.json"},{"state":"idle"},{"capture_input":"role-input"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let observed = role_launch(&core, &mut c, "codex", "role:expert", json!([]));
    let cwd = Path::new(observed["cwd"].as_str().unwrap());
    assert!(cwd.ends_with("panes/expert"));
    assert_eq!(
        Path::new(git(cwd, &["rev-parse", "--show-toplevel"]).trim()),
        runs
    );
    let argv = observed["argv"].as_array().unwrap();
    assert!(argv.contains(&json!("--dangerously-bypass-approvals-and-sandbox")));
    assert!(!argv.contains(&json!("--dangerously-bypass-hook-trust")));
    let config_text = fs::read_to_string(&config)?;
    assert!(config_text.contains("trust_level = 'untrusted'"));
    let trusted_hooks: toml::Table = toml::from_str(&config_text)?;
    assert_eq!(trusted_hooks["hooks"]["state"].as_table().unwrap().len(), 7);
    wait_for(
        || json!(fs::read_to_string(core.root().join("role-input")).unwrap_or_default()),
        |v| v.as_str().unwrap().contains("trp report"),
    );
    Ok(())
}

#[test]
fn codex_rd_adds_default_trust_to_an_existing_inline_project() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    let config = core.root().join(".codex/config.toml");
    fs::create_dir_all(config.parent().unwrap())?;
    fs::write(
        &config,
        format!(
            "projects = {{ '{}' = {{ owner = 'user' }} }}\n",
            repo.display()
        ),
    )?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"only_model":"fixture-model","steps":[{"capture_launch":"role-launch.json"},{"state":"idle"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    role_launch(&core, &mut c, "codex", "role:rd", json!([]));
    let config: toml::Table = toml::from_str(&fs::read_to_string(&config)?)?;
    let project = &config["projects"][repo.to_str().unwrap()];
    assert_eq!(project["trust_level"].as_str(), Some("trusted"));
    assert_eq!(project["owner"].as_str(), Some("user"));
    Ok(())
}

fn assert_no_launch_stop_event(core: &HcSession, pane: &Value) -> Result<()> {
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let waiting: i64 = db.query_row(
        "SELECT count(*) FROM events WHERE json_extract(event,'$.paneId')=?
         AND json_extract(event,'$.state.activity.message')='Stopping terminal after failed Role launch'",
        [pane["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(waiting, 0);
    Ok(())
}

#[test]
fn reviewer_cannot_start_inside_the_project_repository() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let project = core.root().join(".local/share/troupe");
    fs::create_dir_all(&project)?;
    git(&project, &["init", "-b", "integration"]);
    git(
        &project,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "base",
        ],
    );
    let (_server, mut client) = control(&core);
    let panes = start_role_with_repository(
        &core,
        &mut client,
        "codex",
        "role:reviewer",
        json!([]),
        &project,
        "project",
    );
    assert_no_launch_stop_event(&core, &panes[0])?;
    assert!(panes[0]["terminal"].is_null());
    assert!(
        panes[0]["state"]["activity"]["message"]
            .as_str()
            .unwrap()
            .contains("Reviewer")
    );
    Ok(())
}

fn manager_handbook(cli: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    fs::write(
        core.root().join(format!("{cli}.json")),
        r#"{"steps":[{"capture_launch":"manager.json"},{"state":"idle"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"manager-cli","cli":cli,"model":"test-model","flags":[]}),
    );
    let mut config = manager["config"].clone();
    config["handbook"] = json!("Confirm deliverables first");
    config["cliOrder"] = json!([profile["id"]]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    let session = c.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"handbook"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(session["conversationState"]["kind"], "ready", "{session}");
    let path = core.root().join("manager.json");
    let observed = wait_for(
        || {
            fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or(Value::Null)
        },
        Value::is_object,
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    let dir = core.root().join(c.project_runs("sample")).join(number);
    assert_eq!(observed["cwd"], json!(dir));
    assert_eq!(observed["env"]["TROUPE_LAUNCHED"], "1");
    assert_eq!(observed["env"]["TROUPE_SESSION"], number);
    assert_eq!(observed["env"]["TROUPE_PANE"], session["managerShortId"]);
    assert_eq!(observed["hasToken"], true);
    let args = observed["argv"].as_array().unwrap();
    let arg = |flag| {
        args.windows(2).find(|v| v[0] == flag).unwrap()[1]
            .as_str()
            .unwrap()
    };
    assert!(
        args.windows(2)
            .any(|p| p[0] == "--add-dir" && p[1] == json!(repo))
    );
    let handbook = match cli {
        "claude" => {
            let settings: Value = serde_json::from_slice(&fs::read(arg("--settings"))?)?;
            assert!(
                settings["permissions"]["deny"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(format!("Edit(/{}/**)", repo.display())))
            );
            assert_eq!(
                observed["env"]["CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD"],
                "1"
            );
            fs::read_to_string(arg("--append-system-prompt-file"))?
        }
        "codex" => {
            let rule = args
                .windows(2)
                .find(|p| {
                    p[0] == "-c"
                        && p[1]
                            .as_str()
                            .unwrap()
                            .starts_with("developer_instructions=")
                })
                .unwrap();
            toml::from_str::<toml::Table>(rule[1].as_str().unwrap())?["developer_instructions"]
                .as_str()
                .unwrap()
                .to_owned()
        }
        "agy" => observed["instructions"].as_str().unwrap().to_owned(),
        _ => unreachable!(),
    };
    assert!(
        handbook.starts_with("You are the Manager launched by Troupe. Global team management instructions do not apply here")
    );
    for required in [
        "git -C",
        "gh",
        "--repo",
        "fetch",
        "integration",
        "read-only",
        "Confirm deliverables first",
        "Options:",
        "trp archive",
        repo.to_str().unwrap(),
    ] {
        assert!(
            handbook.contains(required),
            "missing {required} in {handbook}"
        );
    }
    Ok(())
}

#[test]
fn claude_manager_reads_the_handbook_and_repository_rules() -> Result<()> {
    manager_handbook("claude")
}

#[test]
fn codex_manager_reads_developer_instructions_in_the_session() -> Result<()> {
    manager_handbook("codex")
}

#[test]
fn agy_manager_reads_the_handbook_in_its_session_directory() -> Result<()> {
    manager_handbook("agy")
}

#[test]
fn conversation_send_delivers_user_text_to_the_remote_manager_and_records_it() -> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let _route = local.add_remote("chat", &primary)?;
    install(&primary)?;
    fs::write(
        primary.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"user-input"},{"state":"working"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &primary, "", json!([]));
    let session = c.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"chat"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let id = &session["id"];
    let mut observer = Client::connect(&local.root().join("data"));
    observer.handshake("chat-view", None);
    call(&mut observer, "events.resume", json!({}));
    let message = "Check the previous PR review with gh.";
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":id,"text":message}),
    );
    assert_eq!(
        fs::read_to_string(primary.root().join("user-input"))?.trim_end_matches('\n'),
        message
    );
    let event = loop {
        let event = observer.receive()["params"]["record"]["event"].clone();
        if event["kind"] == "conversationAppended" {
            break event;
        }
        if event["kind"] == "controlMachineChanged" {
            continue;
        }
        assert_eq!(event["kind"], "domainChanged");
    };
    assert_eq!(event["entry"]["sessionId"], *id);
    assert_eq!(
        event["entry"]["content"],
        json!({"kind":"user","text":message})
    );
    let page = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":id,"limit":20}),
    );
    assert_eq!(
        page,
        json!({"entries":[event["entry"]],"nextCursor":null,"totalEntries":1})
    );
    Ok(())
}

#[test]
fn manager_relaunch_waits_for_slow_hc_and_takes_messages_after_its_cli_exits() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"capture_launch":"first-launch"},{"await_file":"quit"}]}"#,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "slow-relaunch");
    let manager = setup(&mut c, &core, "", json!([]));
    let session = c.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"relaunch"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(session["managerMachineId"], core_id(&core));
    let id = session["id"].clone();
    wait_for(
        || json!(core.root().join("first-launch").is_file()),
        |v| v == true,
    );
    let still = "Manager is still running. No relaunch needed.";
    let running = c.rpc("session.relaunch", json!({"id":id}));
    assert_eq!(running["error"]["message"], still, "{running}");
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"capture_launch":"second-launch"},{"capture_input":"after-relaunch"},{"state":"working"},{"wait_input":true}]}"#,
    )?;
    fs::write(core.root().join("quit"), "")?;
    let exited = wait_for(
        || call(&mut c, "session.get", json!({"id":id})),
        |s| {
            s["managerState"]["kind"] == "known"
                && s["managerState"]["activity"]["kind"] == "blocked"
        },
    );
    assert_eq!(
        exited["managerState"]["activity"],
        json!({"kind":"blocked","reason":"error","message":"User exited CLI","actions":["relaunch"],"quotaExhausted":null})
    );
    let relaunched = c.call("session.relaunch", json!({"id":id}), MANAGER_LAUNCH_TIMEOUT);
    assert_ne!(
        relaunched["managerTerminal"]["hcTerminalId"],
        session["managerTerminal"]["hcTerminalId"]
    );
    assert_eq!(relaunched["managerMachineId"], session["managerMachineId"]);
    assert_eq!(
        relaunched["managerTerminal"]["machineId"],
        session["managerMachineId"]
    );
    assert_eq!(relaunched["conversationState"], json!({"kind":"ready"}));
    wait_for(
        || json!(core.root().join("second-launch").is_file()),
        |v| v == true,
    );
    let first: Value =
        serde_json::from_str(&fs::read_to_string(core.root().join("first-launch"))?)?;
    let second: Value =
        serde_json::from_str(&fs::read_to_string(core.root().join("second-launch"))?)?;
    assert_eq!(first["cwd"], second["cwd"]);
    assert_eq!(first["env"]["TROUPE_PANE"], second["env"]["TROUPE_PANE"]);
    assert_eq!(second["hasToken"], true);
    let message = "Resume after relaunch";
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":id,"text":message}),
    );
    assert_eq!(
        fs::read_to_string(core.root().join("after-relaunch"))?.trim_end_matches('\n'),
        message
    );
    wait_for(
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["managerState"] == json!({"kind":"known","activity":{"kind":"working"}}),
    );
    let archived = call(&mut c, "session.archive", json!({"id":id}));
    assert_eq!(archived["phase"], "archived");
    let refused = c.rpc("session.relaunch", json!({"id":id}));
    assert_eq!(
        refused["error"]["message"], "Archived Sessions are read-only",
        "{refused}"
    );
    Ok(())
}

#[test]
fn interrupted_send_preserves_the_users_input_without_replaying_it() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"pending"},{"await_file":"continue"},{"capture_input":"again"}]}"#,
    )?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let session = c.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"interrupt"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let id = session["id"].clone();
    let session_id = id.clone();
    let sender = std::thread::spawn(move || {
        c.rpc(
            "conversation.send",
            json!({"sessionId":session_id,"text":"Keep this message"}),
        )
    });
    wait_for(
        || json!(core.root().join("pending").is_file()),
        |v| v == true,
    );
    drop(server);
    let _ = sender.join();
    let (_server, mut c) = control(&core);
    let page = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":id,"limit":10}),
    );
    assert_eq!(page["entries"].as_array().unwrap().len(), 1);
    assert_eq!(
        page["entries"][0]["content"],
        json!({"kind":"user","text":"Keep this message"})
    );
    Ok(())
}

#[test]
fn oversized_history_page_is_read_in_retryable_chunks() -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let m = setup(&mut c, &core, "", json!([]));
    let draft = c.call(
        "session.create",
        json!({"managerId":m["id"],"name":"history"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let id = draft["id"].as_str().unwrap();
    drop(c);
    drop(server);
    let text = "€".repeat(6 * 1024 * 1024);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    for (key, body) in [("old", "Earlier entry"), ("large", text.as_str())] {
        let entry = json!({"id":key,"sessionId":id,"turnId":key,"createdAt":"2026-01-01T00:00:00Z","content":{"kind":"user","text":body}});
        db.execute(
            "INSERT INTO conversation_entries(session,entry) VALUES(?,?)",
            rusqlite::params![id, entry.to_string()],
        )?;
    }
    drop(db);
    let (_server, mut c) = control(&core);
    let first = c.call(
        "conversation.read",
        json!({"sessionId":id,"limit":1}),
        support::OVERSIZED_REPLY_TIMEOUT,
    );
    assert_eq!(first["mode"], "paged");
    let mut cursor = first["cursor"].clone();
    let refresh = c.call(
        "conversation.read",
        json!({"sessionId":id,"limit":2}),
        support::OVERSIZED_REPLY_TIMEOUT,
    );
    assert_eq!(refresh["mode"], "paged");
    let mut bytes = vec![];
    while !cursor.is_null() {
        let page = call(&mut c, "conversation.readChunk", json!({"cursor":cursor}));
        if bytes.is_empty() {
            assert_eq!(
                call(&mut c, "conversation.readChunk", json!({"cursor":cursor})),
                page
            );
        }
        let chunk = STANDARD.decode(page["base64"].as_str().unwrap())?;
        assert!(chunk.len() <= 3 * 1024 * 1024);
        bytes.extend(chunk);
        cursor = page["nextCursor"].clone();
    }
    let page: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(
        page["entries"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .as_bytes(),
        text.as_bytes()
    );
    let old = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":id,"limit":1,"cursor":page["nextCursor"]}),
    );
    assert_eq!(old["entries"][0]["id"], "old");
    assert!(old["nextCursor"].is_null());
    Ok(())
}
#[test]
fn conversation_recovers_from_a_transient_history_write_failure() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"first-input"},{"state":"working"},{"state":"idle"},{"capture_input":"second-input"},{"state":"working"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut client) = control(&core);
    let manager = setup(&mut client, &core, "", json!([]));
    let session = client.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"Transient failure"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER review_history_failure BEFORE INSERT ON conversation_entries
      BEGIN SELECT RAISE(ABORT,'simulated local history write failure'); END;",
    )?;
    let sent = client.rpc(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"first input"}),
    );
    assert!(sent["error"].is_object());
    assert_eq!(
        fs::read_to_string(core.root().join("first-input"))?.trim(),
        "first input"
    );
    db.execute("DROP TRIGGER review_history_failure", [])?;
    let next = client.rpc(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"second input"}),
    );
    assert!(
        next.get("result").is_some(),
        "a recovered SQLite write should allow the next message"
    );
    assert_eq!(
        fs::read_to_string(core.root().join("second-input"))?.trim(),
        "second input"
    );
    let page = call(
        &mut client,
        "conversation.read",
        json!({"sessionId":session["id"], "limit":10}),
    );
    let messages: Vec<_> = page["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["content"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(messages, ["first input", "second input"]);
    Ok(())
}

fn reviewer_plugin(core: &HcSession, c: &mut Client, mode: u32) -> Result<Value> {
    use std::os::unix::fs::PermissionsExt;
    let path = core.root().join("review.env");
    fs::write(
        &path,
        "# machine secret\nexport REVIEW_PAT='fake-$(echo nope) ${USER}'\nOTHER_PAT=no\n",
    )?;
    fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    Ok(call(
        c,
        "plugin.create",
        json!({
            "name":"review", "roles":{"kind":"selected","roleIds":["role:reviewer"]},
            "endpoint":{"kind":"stdio","command":"review-mcp","args":["--stdio"]},
            "auth":{"kind":"pat","envNames":["REVIEW_PAT"],"credentialFiles":[{"machineId":core_id(core),"path":path}]}
        }),
    ))
}

fn reviewer_plugin_exports_only_allowed_literal_case(role: &str, cli: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    use std::io::Write;
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(core.root().join(".profile"))?,
        "export REVIEW_PAT=ambient"
    )?;
    let allowed = role == "role:reviewer";
    fs::write(core.root().join(format!("{cli}.json")), json!({"only_model":"fixture-model","steps":[
        {"capture_launch":"role-launch.json","env_matches":{"REVIEW_PAT":allowed.then_some("fake-$(echo nope) ${USER}"),"OTHER_PAT":null}},{"state":"idle"},{"wait_input":true}]}).to_string())?;
    let (_server, mut c) = control(&core);
    reviewer_plugin(&core, &mut c, 0o600)?;
    let observed = role_launch(&core, &mut c, cli, role, json!([]));
    assert_eq!(observed["envMatches"], true, "{role}/{cli}");
    let argv = observed["argv"].to_string();
    assert!(!argv.contains("fake-"));
    if cli == "claude" {
        assert!(argv.contains("--mcp-config") && argv.contains("review-mcp"));
    } else {
        assert_eq!(argv.contains("mcp_servers."), allowed);
        assert_eq!(argv.contains("env_vars"), allowed);
    }
    Ok(())
}

#[test]
fn reviewer_plugin_exports_only_allowed_literal_for_claude() -> Result<()> {
    reviewer_plugin_exports_only_allowed_literal_case("role:reviewer", "claude")
}

#[test]
fn reviewer_plugin_exports_only_allowed_literal_for_codex_reviewer() -> Result<()> {
    reviewer_plugin_exports_only_allowed_literal_case("role:reviewer", "codex")
}

#[test]
fn reviewer_plugin_does_not_export_to_codex_rd() -> Result<()> {
    reviewer_plugin_exports_only_allowed_literal_case("role:rd", "codex")
}

#[test]
fn conflicting_plugins_are_skipped_by_manager_and_role_with_conversation_notices() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"only_model":"fixture-model","steps":[{"capture_launch":"role-launch.json"},{"state":"idle"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    for name in ["first", "second"] {
        let config = json!({"name":name,"endpoint":{"kind":"stdio","command":"mcp","args":[]},
            "auth":{"kind":"pat","envNames":["SHARED_PAT"],"credentialFiles":[{"machineId":core_id(&core),"path":format!("/missing/{name}")}]},"roles":{"kind":"all"}});
        fs::write(
            core.root().join(format!("data/config/plugins/{name}.json")),
            json!({"id":format!("plugin:{name}"),"config":config}).to_string(),
        )?;
    }
    let launch = role_launch(&core, &mut c, "codex", "role:rd", json!([]));
    assert!(!launch["argv"].to_string().contains("mcp_servers."));
    let sessions = call(&mut c, "session.list", json!({}));
    let history = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":sessions[0]["id"],"limit":50}),
    );
    let notices = history["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| {
            e["content"]["kind"] == "hcNotice"
                && e["content"]["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("first") && t.contains("second"))
        })
        .count();
    assert_eq!(notices, 2, "{history}");
    Ok(())
}

fn oauth_plugin(c: &mut Client, url: &str) -> Value {
    call(
        c,
        "plugin.create",
        json!({"name":"OAuth", "roles":{"kind":"all"},
        "endpoint":{"kind":"http","url":url,"headerEnv":{}}, "auth":{"kind":"oauth"}}),
    )
}

fn oauth_clis(core: &HcSession) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for cli in ["claude", "codex", "agy"] {
        let path = core.root().join("bin").join(cli);
        fs::write(&path, include_str!("support/oauth_cli.py"))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    }
    fs::OpenOptions::new()
        .append(true)
        .open(core.root().join(".profile"))?
        .write_all(b"export PATH=\"$HOME/bin:$PATH\"\n")?;
    Ok(())
}

#[test]
fn oauth_login_accepts_the_callback_in_both_remote_terminals() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&remote)?;
    oauth_clis(&remote)?;
    let (_server, mut c) = control(&local);
    let plugin = oauth_plugin(&mut c, "http://127.0.0.1:4318/mcp");
    for cli in ["claude", "codex", "claude"] {
        let marker = remote.root().join(format!("{cli}-authorized"));
        let terminal = call(
            &mut c,
            "plugin.login",
            json!({"pluginId":plugin["id"],"machineId":core_id(&remote),"cli":cli}),
        );
        let addr = terminal["hcTerminalId"].as_str().unwrap();
        wait_until("callback prompt", || {
            let screen = local.hc().args(["read", addr]).output().unwrap();
            String::from_utf8_lossy(&screen.stdout).contains("Paste callback")
        });
        assert!(
            local
                .hc()
                .args(["send", addr, "http://localhost/callback?code=fixture"])
                .output()?
                .status
                .success()
        );
        wait_until("completed login", || marker.exists());
        fs::remove_file(marker)?;
    }
    Ok(())
}

fn login_terminals(core: &HcSession, plugin: &Value) -> Result<Vec<(String, String, String)>> {
    let mut found = Vec::new();
    for cli in ["", "claude", "codex"] {
        let mut ls = core.hc();
        ls.args(["ls", "--all", "--json", "--label"])
            .arg(format!("troupe-plugin={}", plugin["id"].as_str().unwrap()));
        if !cli.is_empty() {
            ls.args(["--label", &format!("troupe-plugin-cli={cli}")]);
        }
        let listed: Value = serde_json::from_slice(&ls.output()?.stdout)?;
        for t in listed["terminals"].as_array().unwrap() {
            let entry = (
                t["address"].as_str().unwrap().to_owned(),
                cli.to_owned(),
                t["state"].as_str().unwrap().to_owned(),
            );
            if cli.is_empty() {
                found.push(entry);
            } else {
                let slot = found.iter_mut().find(|e| e.0 == entry.0).unwrap();
                slot.1 = entry.1;
            }
        }
    }
    Ok(found)
}

#[test]
fn closing_the_login_terminal_ends_it_and_a_new_login_replaces_the_old_one() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&remote)?;
    oauth_clis(&remote)?;
    let (_server, mut c) = control(&local);
    let plugin = oauth_plugin(&mut c, "http://127.0.0.1:4318/mcp");
    let access =
        |cli: &str| json!({"pluginId":plugin["id"],"machineId":core_id(&remote),"cli":cli});
    let first = call(&mut c, "plugin.login", access("claude"))["hcTerminalId"].clone();
    let second = call(&mut c, "plugin.login", access("claude"))["hcTerminalId"].clone();
    assert_ne!(first, second);
    let codex = call(&mut c, "plugin.login", access("codex"))["hcTerminalId"].clone();
    let live = |cli: &str, address: &Value| {
        (
            address.as_str().unwrap().to_owned(),
            cli.to_owned(),
            "live".to_owned(),
        )
    };
    assert_eq!(
        login_terminals(&local, &plugin)?,
        [live("claude", &second), live("codex", &codex)]
    );
    assert_eq!(
        call(&mut c, "plugin.closeLogin", access("claude")),
        Value::Null
    );
    assert_eq!(login_terminals(&local, &plugin)?, [live("codex", &codex)]);
    assert_eq!(
        call(&mut c, "plugin.closeLogin", access("codex")),
        Value::Null
    );
    assert_eq!(login_terminals(&local, &plugin)?, []);
    assert_eq!(
        call(&mut c, "plugin.closeLogin", access("codex")),
        Value::Null
    );
    Ok(())
}

#[test]
fn oauth_401_reads_as_logged_in_only_for_the_cli_with_a_login_record() -> Result<()> {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let core = HcSession::start()?;
    install(&core)?;
    oauth_clis(&core)?;
    let (_server, mut c) = control(&core);
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let plugin = oauth_plugin(&mut c, &format!("http://{}/mcp", listener.local_addr()?));
    let checks = 5;
    let responder = std::thread::spawn(move || -> Result<()> {
        for _ in 0..checks {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(std::time::Duration::from_secs(4)))?;
            let mut req = Vec::new();
            while !req.windows(12).any(|p| p == br#""initialize""#) {
                let mut buf = [0; 1024];
                let n = stream.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
            }
            write!(
                stream,
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )?;
        }
        Ok(())
    });
    let machine = core_id(&core);
    let access = |cli: &str| json!({"pluginId":plugin["id"],"machineId":machine,"cli":cli});
    let required = |cli: &str| json!({"machineId":machine,"cli":cli,"status":"loginRequired","httpStatus":401});
    let logged_in = |cli: &str| {
        let mut check = required(cli);
        check["loggedIn"] = json!(true);
        check
    };
    assert_eq!(
        call(&mut c, "plugin.check", access("claude")),
        required("claude")
    );
    call(&mut c, "plugin.login", access("claude"));
    assert_eq!(
        call(&mut c, "plugin.check", access("claude")),
        logged_in("claude")
    );
    assert_eq!(
        call(&mut c, "plugin.check", access("codex")),
        required("codex")
    );
    call(&mut c, "plugin.login", access("codex"));
    assert_eq!(
        call(&mut c, "plugin.check", access("codex")),
        logged_in("codex")
    );
    assert_eq!(
        call(&mut c, "plugin.check", access("claude")),
        logged_in("claude")
    );
    responder.join().unwrap()?;
    let stored = call(&mut c, "plugin.get", json!({"id":plugin["id"]}));
    assert!(
        stored["checks"]
            .as_array()
            .unwrap()
            .contains(&logged_in("codex"))
    );
    let logins = || -> Result<i64> {
        let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
        Ok(db.query_row("SELECT count(*) FROM codex_oauth_logins", [], |r| r.get(0))?)
    };
    assert_eq!(logins()?, 1);
    call(
        &mut c,
        "plugin.delete",
        json!({"id":plugin["id"],"confirmOauth":true}),
    );
    assert_eq!(logins()?, 0);
    Ok(())
}

#[test]
#[ignore = "run with python3 crates/trp/tests/support/oauth_acceptance.py"]
fn real_clis_complete_the_mock_oauth_exchange_in_remote_terminals() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&remote)?;
    let url = std::env::var("TRP_TEST_OAUTH_URL")?;
    let driver = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/oauth_acceptance.py");
    let home = remote.root();
    fs::create_dir(home.join(".claude"))?;
    fs::create_dir(home.join(".codex"))?;
    fs::write(
        home.join(".codex/config.toml"),
        "mcp_oauth_credentials_store = \"file\"\ncheck_for_update_on_startup = false\n",
    )?;
    fs::write(
        home.join(".profile"),
        "export PATH=\"$HOME/bin:/usr/bin:/bin\" CLAUDE_CONFIG_DIR=\"$HOME/.claude\" CODEX_HOME=\"$HOME/.codex\" DISABLE_AUTOUPDATER=1 CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1\n",
    )?;
    let (_server, mut c) = control(&local);
    let plugin = oauth_plugin(&mut c, &format!("{url}/mcp"));
    for cli in ["claude", "codex"] {
        let binary = std::env::var(format!("TRP_TEST_{}", cli.to_uppercase()))?;
        let wrapper = home.join("bin").join(cli);
        let quoted = |s: &str| format!("'{}'", s.replace("'", "'\\''"));
        let executable = quoted(&binary);
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nexport PATH={}:\"$PATH\"\nif [ \"$2\" = login ]; then\n  python3 {} {} {} \"$@\" && touch \"$HOME/{cli}-authorized\"\nelse\n  exec {} \"$@\"\nfi\n",
                quoted(Path::new(&binary).parent().unwrap().to_str().unwrap()),
                quoted(driver.to_str().unwrap()),
                quoted(&url),
                executable,
                executable
            ),
        )?;
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700))?;
        let terminal = call(
            &mut c,
            "plugin.login",
            json!({"pluginId":plugin["id"],"machineId":core_id(&remote),"cli":cli}),
        );
        assert!(
            terminal["hcTerminalId"]
                .as_str()
                .unwrap()
                .starts_with("worker/")
        );
        let until = std::time::Instant::now() + std::time::Duration::from_secs(55);
        while !home.join(format!("{cli}-authorized")).exists() {
            assert!(
                std::time::Instant::now() < until,
                "{cli} did not finish login"
            );
            troupe_testkit::blocking_sleep(std::time::Duration::from_millis(100));
        }
        eprintln!("{cli}: remote terminal / browser redirect / login OK");
    }
    Ok(())
}

#[test]
fn project_delete_revokes_only_troupe_owned_trust_entries() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::OpenOptions::new()
        .append(true)
        .open(core.root().join(".profile"))?
        .write_all(b"echo profile-loaded\nexport CLAUDE_CONFIG_DIR=\"$HOME/custom-claude\"\n")?;
    fs::create_dir_all(core.root().join("custom-claude"))?;
    let (_server, mut c) = control(&core);
    let machine = core_id(&core);
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name":"trusts",
            "repository":"team/repo",
            "integrationBranch":"main",
            "hostingUrl":"",
            "worktreeRoot":core.root().join("worktrees"),
            "repositories":[{"machineId":machine,"path":"/repo"}],
            "primaryMachineId":machine,
            "rules":""
        }),
    );
    fs::write(
        core.root().join("custom-claude/.claude.json"),
        json!({"projects":{
            "/repo":{"hasTrustDialogAccepted":true,"existing":7},
            "/shared":{"hasTrustDialogAccepted":true},
            "/user":{"hasTrustDialogAccepted":true,"field":7}
        }})
        .to_string(),
    )?;
    let codex = core.root().join(".codex/config.toml");
    fs::create_dir_all(codex.parent().unwrap())?;
    fs::write(
        &codex,
        "[projects.\"/repo\"]\ntrust_level = \"trusted\" # troupe\n[projects.\"/user\"]\ntrust_level = \"trusted\"\n",
    )?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT INTO claude_trust(machine,path,owner) VALUES(?,?,?)",
        rusqlite::params![
            machine.strip_prefix("machine:").unwrap(),
            "/repo",
            project["id"].as_str().unwrap()
        ],
    )?;
    db.execute(
        "INSERT INTO codex_trust(machine,config,path,owner) VALUES(?,?,?,?)",
        rusqlite::params![
            machine.strip_prefix("machine:").unwrap(),
            codex.to_str().unwrap(),
            "/repo",
            project["id"].as_str().unwrap()
        ],
    )?;
    let core_id = machine.strip_prefix("machine:").unwrap();
    let owner = project["id"].as_str().unwrap();
    for shared_owner in [owner, "project:two"] {
        db.execute(
            "INSERT INTO claude_trust(machine,path,owner) VALUES(?,?,?)",
            rusqlite::params![core_id, "/shared", shared_owner],
        )?;
    }
    db.execute(
        "INSERT INTO codex_trust(machine,config,path,owner) VALUES(?,?,?,?)",
        rusqlite::params![core_id, codex.to_str().unwrap(), "/user", owner],
    )?;
    drop(db);
    assert_eq!(
        call(&mut c, "project.delete", json!({"id":project["id"]})),
        Value::Null
    );
    let claude: Value = serde_json::from_str(&fs::read_to_string(
        core.root().join("custom-claude/.claude.json"),
    )?)?;
    assert!(!core.root().join(".claude.json").exists());
    assert_eq!(claude["projects"]["/repo"], json!({"existing":7}));
    assert_eq!(
        claude["projects"]["/shared"]["hasTrustDialogAccepted"],
        true
    );
    assert_eq!(
        claude["projects"]["/user"],
        json!({"hasTrustDialogAccepted":true,"field":7})
    );
    let codex = fs::read_to_string(codex)?;
    assert!(!codex.contains("/repo"));
    assert!(codex.contains("/user"));
    Ok(())
}

#[test]
fn plugin_delete_removes_only_its_claude_and_agy_registrations() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    oauth_clis(&core)?;
    let (_server, mut c) = control(&core);
    let machine = core_id(&core);
    let plugin = oauth_plugin(&mut c, "http://127.0.0.1:4318/mcp");
    let name = format!(
        "troupe-{}",
        plugin["id"].as_str().unwrap().trim_start_matches("plugin:")
    );
    let claude = core.root().join(".claude.json");
    let agy = core.root().join(".gemini/config/mcp_config.json");
    fs::create_dir_all(agy.parent().unwrap())?;
    fs::write(&claude, r#"{"mcpServers":{"user":{},"troupe-other":{}}}"#)?;
    fs::write(
        &agy,
        json!({"mcpServers":{"user":{},"troupe-other":{},&name:{}}}).to_string(),
    )?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT INTO agy_registrations(machine,name) VALUES(?,?)",
        rusqlite::params![machine, name],
    )?;
    call(
        &mut c,
        "plugin.login",
        json!({"pluginId":plugin["id"],"machineId":machine,"cli":"claude"}),
    );
    let denied = c.rpc("plugin.delete", json!({"id":plugin["id"]}));
    assert_eq!(denied["error"]["code"], 1003, "{denied}");
    assert!(
        denied["error"]["data"]["reason"]
            .as_str()
            .unwrap()
            .contains("Claude grant")
    );
    assert!(
        denied["error"]["data"]["reason"]
            .as_str()
            .unwrap()
            .contains("Local")
    );
    db.execute(
        "UPDATE oauth_registrations SET url=? WHERE name=?",
        rusqlite::params!["http://different.invalid/", name],
    )?;
    let wrong_url = c.rpc(
        "plugin.login",
        json!({"pluginId":plugin["id"],"machineId":machine,"cli":"claude"}),
    );
    assert_eq!(
        wrong_url["error"]["message"],
        "Claude OAuth registration URL is fixed"
    );
    let mut changed = plugin["config"].clone();
    changed["endpoint"]["url"] = json!("https://elsewhere.invalid/");
    assert!(
        c.rpc("plugin.update", json!({"id":plugin["id"],"config":changed}))["error"].is_object()
    );
    let confirmed = json!({"id":plugin["id"],"confirmOauth":true});
    fs::write(core.root().join("deny-remove"), "")?;
    assert!(c.rpc("plugin.delete", confirmed.clone())["error"].is_object());
    assert_eq!(
        call(&mut c, "plugin.get", json!({"id":plugin["id"]}))["id"],
        plugin["id"]
    );
    fs::remove_file(core.root().join("deny-remove"))?;
    call(&mut c, "plugin.delete", confirmed);
    for path in [claude, agy] {
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(path)?)?,
            json!({"mcpServers":{"user":{},"troupe-other":{}}})
        );
    }
    Ok(())
}

#[test]
fn missing_machine_credentials_skip_the_plugin_and_report_unconfigured() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    fs::OpenOptions::new()
        .append(true)
        .open(core.root().join(".profile"))?
        .write_all(b"export REVIEW_PAT=ambient\n")?;
    fs::write(
        core.root().join("codex.json"),
        json!({"only_model":"fixture-model","steps":[{"capture_launch":"role-launch.json","env_matches":{"REVIEW_PAT":null}},{"state":"idle"},{"wait_input":true}]}).to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let plugin = call(
        &mut c,
        "plugin.create",
        json!({
            "name":"review",
            "roles":{"kind":"all"},
            "endpoint":{"kind":"stdio","command":"review-mcp","args":[]},
            "auth":{"kind":"pat","envNames":["REVIEW_PAT"],"credentialFiles":[{"machineId":"machine:other","path":"/tmp/other.env"}]}
        }),
    );
    let observed = role_launch(&core, &mut c, "codex", "role:rd", json!([]));
    assert_eq!(observed["envMatches"], true);
    assert!(!observed["argv"].to_string().contains("review-mcp"));
    let check = call(
        &mut c,
        "plugin.check",
        json!({"pluginId":plugin["id"],"machineId":core_id(&core),"cli":"codex"}),
    );
    assert_eq!(check["status"], "missing");
    assert_eq!(check["reason"], "No credentials configured on Machine");
    Ok(())
}

#[test]
fn reviewer_launch_refuses_group_readable_credentials() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    reviewer_plugin(&core, &mut c, 0o640)?;
    let panes = start_role(&core, &mut c, "codex", "role:reviewer", json!([]));
    assert_no_launch_stop_event(&core, &panes[0])?;
    assert!(panes[0]["terminal"].is_null());
    assert!(
        panes[0]["state"]["activity"]["message"]
            .as_str()
            .unwrap()
            .contains("600")
    );
    Ok(())
}

#[test]
fn remote_http_plugin_returns_only_status_and_keeps_401_on_reconnect() -> Result<()> {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("pat-worker", &remote)?;
    install(&remote)?;
    let data = local.root().join("data");
    fs::create_dir(&data)?;
    let server = start_command(
        &data,
        local
            .command(TRP)
            .arg("control")
            .env("TROUPE_DATA_DIR", &data)
            .env("TROUPE_CONFIG_DIR", data.join("config"))
            .stderr(fs::File::create(data.join("control.log"))?),
    );
    let mut c = Client::connect(&data);
    c.handshake("pat-health", None);
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let machine = core_id(&remote);
    let sentinel = "troupe-fixture-secret-not-for-control";
    let file = remote.root().join("http.env");
    fs::write(&file, format!("MCP_PAT={sentinel}\n"))?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    let plugin = call(
        &mut c,
        "plugin.create",
        json!({
            "name":"HTTP","endpoint":{"kind":"http","url":format!("http://{addr}/mcp"),"headerEnv":{"Authorization":"MCP_PAT"}},
            "roles":{"kind":"all"},"auth":{"kind":"pat","envNames":["MCP_PAT"],"credentialFiles":[{"machineId":machine,"path":file}]}
        }),
    );
    let args = json!({"machineId":machine,"pluginId":plugin["id"],"cli":"codex"});
    let responder = std::thread::spawn(move || -> Result<bool> {
        let (mut stream, _) = listener.accept()?;
        stream.set_read_timeout(Some(std::time::Duration::from_secs(4)))?;
        let mut req = Vec::new();
        while !req.windows(12).any(|p| p == br#""initialize""#) {
            let mut buf = [0; 1024];
            let n = stream.read(&mut buf)?;
            if n == 0 {
                break;
            }
            req.extend_from_slice(&buf[..n]);
        }
        let body = format!("403 {sentinel}");
        write!(
            stream,
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )?;
        let req = String::from_utf8(req)?;
        Ok(req.starts_with("POST /mcp ")
            && req.contains(&format!("Authorization: Bearer {sentinel}")))
    });
    let status = call(&mut c, "plugin.check", args.clone());
    assert_eq!(
        status,
        json!({"machineId":machine,"cli":"codex","status":"loginRequired","httpStatus":401})
    );
    assert!(responder.join().unwrap()?);
    let mut agy = args;
    agy["cli"] = json!("agy");
    assert_eq!(call(&mut c, "plugin.check", agy)["status"], "unsupported");
    drop(c);
    drop(server);
    let (_server, mut c) = control(&local);
    let p = call(&mut c, "plugin.get", json!({"id":plugin["id"]}));
    assert!(p["checks"].as_array().unwrap().contains(&status));
    assert!(
        !call(&mut c, "events.resume", json!({"lastSequence":"0"}))
            .to_string()
            .contains(sentinel)
    );
    for entry in fs::read_dir(local.root().join("data"))? {
        let f = entry?;
        if f.file_type()?.is_file() {
            assert!(
                !fs::read(f.path())?
                    .windows(sentinel.len())
                    .any(|s| s == sentinel.as_bytes())
            );
        }
    }
    Ok(())
}

#[test]
fn hosting_checks_use_both_tools_on_the_requested_machine() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("hosting-worker", &remote)?;
    install(&remote)?;
    let tools = remote.root().join("login-tools");
    fs::create_dir(&tools)?;
    use std::io::Write;
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(remote.root().join(".profile"))?,
        r#"export PATH="$HOME/login-tools:$PATH""#
    )?;
    for (tool, code) in [("gh", 0), ("glab", 1)] {
        let file = tools.join(tool);
        fs::write(
            &file,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/{tool}-args\"\necho fixture-private-output >&2\nexit {code}\n"
            ),
        )?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700))?;
    }
    let (_server, mut c) = control(&local);
    let statuses = call(
        &mut c,
        "machine.checkHosting",
        json!({"machineId":core_id(&remote),"gitlabHost":"gitlab.example.org"}),
    );
    assert_eq!(
        statuses,
        json!([{"tool":"gh","host":"github.com","status":"loggedIn"},{"tool":"glab","host":"gitlab.example.org","status":"loggedOut"}])
    );
    for (tool, host) in [("gh", "github.com"), ("glab", "gitlab.example.org")] {
        assert_eq!(
            fs::read_to_string(remote.root().join(format!("{tool}-args")))?,
            format!(
                "auth\nstatus\n--hostname\n{host}\n{}",
                if tool == "gh" { "--active\n" } else { "" }
            )
        );
    }
    Ok(())
}

#[test]
fn agy_registers_stdio_globally_and_skips_http_pat() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    fs::write(core.root().join("agy.json"), json!({"steps":[{"capture_launch":"role-launch.json","env_matches":{"REVIEW_PAT":null}},{"state":"idle"},{"wait_input":true}]}).to_string())?;
    let (_server, mut c) = control(&core);
    let plugin = reviewer_plugin(&core, &mut c, 0o600)?;
    let mut config = plugin["config"].clone();
    config["endpoint"] = json!({"kind":"http","url":"http://127.0.0.1/unused","headerEnv":{"Authorization":"REVIEW_PAT"}});
    call(&mut c, "plugin.create", config.clone());
    let launch = role_launch(&core, &mut c, "agy", "role:rd", json!([]));
    assert_eq!(launch["envMatches"], true);
    let registrations = fs::read_to_string(core.root().join("agy-mcp-add.jsonl"))?;
    let rows = registrations
        .lines()
        .map(serde_json::from_str::<Vec<String>>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][..3], ["mcp", "add", "--type"]);
    assert_eq!(rows[0][3], "stdio");
    assert!(rows[0][4].starts_with("troupe-"));
    assert_eq!(rows[0][5..], ["--", "review-mcp", "--stdio"]);
    call(
        &mut c,
        "plugin.update",
        json!({"id":plugin["id"], "config":config}),
    );
    let manager = setup(&mut c, &core, "", json!([]));
    let profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"agy","cli":"agy","model":"test","flags":[]}),
    );
    let mut manager_config = manager["config"].clone();
    manager_config["cliOrder"] = json!([profile["id"]]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":manager_config}),
    );
    c.call(
        "session.create",
        json!({"name":"updated","managerId":manager["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let history = fs::read_to_string(core.root().join("agy-mcp-add.jsonl"))?;
    let last: Vec<String> = serde_json::from_str(history.lines().last().unwrap())?;
    assert_eq!(last, ["mcp", "remove", &rows[0][4]]);
    Ok(())
}

#[test]
fn stdio_plugin_check_reports_startup_and_reaps_the_probe() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let plugin = call(
        &mut c,
        "plugin.create",
        json!({"name":"stdio","roles":{"kind":"all"},"auth":{"kind":"none"},
        "endpoint":{"kind":"stdio","command":"sh","args":["-c","echo $$ > \"$HOME/probe.pid\"; exec cat"]}}),
    );
    let input = json!({"pluginId":plugin["id"],"machineId":core_id(&core),"cli":"claude"});
    assert_eq!(
        call(&mut c, "plugin.check", input.clone())["status"],
        "ready"
    );
    let pid = fs::read_to_string(core.root().join("probe.pid"))?;
    assert!(!Path::new("/proc").join(pid.trim()).exists());
    let mut cfg = plugin["config"].clone();
    cfg["endpoint"] = json!({"kind":"stdio","command":"false","args":[]});
    assert_eq!(
        call(
            &mut c,
            "plugin.update",
            json!({"id":plugin["id"],"config":cfg})
        )["checks"],
        json!([])
    );
    assert_eq!(call(&mut c, "plugin.check", input)["status"], "failed");
    Ok(())
}

#[test]
fn plugin_check_reports_an_unanswered_hc_call_as_a_timeout() -> Result<()> {
    let core = HcSession::start()?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "silent-status");
    let plugin = reviewer_plugin(&core, &mut c, 0o600)?;
    let check = c.call(
        "plugin.check",
        json!({"pluginId":plugin["id"],"machineId":core_id(&core),"cli":"codex"}),
        std::time::Duration::from_secs(20),
    );
    assert_eq!(check["status"], "failed");
    assert_eq!(check["reason"], "Health check timed out", "{check}");
    Ok(())
}

#[test]
fn plugin_check_failure_exposes_a_fixed_permission_reason() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let plugin = reviewer_plugin(&core, &mut c, 0o640)?;
    let check = call(
        &mut c,
        "plugin.check",
        json!({"pluginId":plugin["id"],"machineId":core_id(&core),"cli":"codex"}),
    );
    assert_eq!(check["status"], "failed");
    assert_eq!(
        check["reason"], "Incorrect credential file permissions",
        "{check}"
    );
    Ok(())
}

fn manager_launch_selects_its_plugin_case(cli: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let plugin = reviewer_plugin(&core, &mut c, 0o600)?;
    let mut config = plugin["config"].clone();
    config["roles"] = json!({"kind":"selected","roleIds":["role:manager"]});
    call(
        &mut c,
        "plugin.update",
        json!({"id":plugin["id"],"config":config}),
    );
    let manager = setup(&mut c, &core, "", json!([]));
    let profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"manager","cli":cli,"model":"pat-model","flags":[]}),
    );
    let mut manager_config = manager["config"].clone();
    manager_config["cliOrder"] = json!([profile["id"]]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":manager_config}),
    );
    fs::write(core.root().join(format!("{cli}.json")), json!({"only_model":"pat-model","steps":[
        {"capture_launch":"manager-pat.json","env_matches":{"REVIEW_PAT":"fake-$(echo nope) ${USER}","OTHER_PAT":null}},{"wait_input":true}]}).to_string())?;
    let session = c.call(
        "session.create",
        json!({"name":"PAT","managerId":manager["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert!(session["managerTerminal"].is_object(), "{cli}");
    let observed = wait_for(
        || {
            fs::read(core.root().join("manager-pat.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or(Value::Null)
        },
        Value::is_object,
    );
    assert_eq!(observed["envMatches"], true, "{cli}");
    assert_eq!(observed["env"]["TROUPE_PANE"], session["managerShortId"]);
    Ok(())
}

#[test]
fn manager_launch_selects_its_plugin_for_claude() -> Result<()> {
    manager_launch_selects_its_plugin_case("claude")
}

#[test]
fn manager_launch_selects_its_plugin_for_codex() -> Result<()> {
    manager_launch_selects_its_plugin_case("codex")
}

#[test]
fn manager_launch_selects_its_plugin_for_agy() -> Result<()> {
    manager_launch_selects_its_plugin_case("agy")
}

fn claude_manager(core: &HcSession, c: &mut Client, steps: Value) -> Result<Value> {
    cli_manager(core, c, "claude", steps)
}
fn cli_manager(core: &HcSession, c: &mut Client, cli: &str, steps: Value) -> Result<Value> {
    let turn_start = if cli == "agy" {
        "PreInvocation"
    } else {
        "UserPromptSubmit"
    };
    let mut steps = steps.as_array().unwrap().clone();
    if let Some(first) = steps.iter().position(|s| s["hook"] == turn_start) {
        steps.insert(first, json!({"await_file":"manager-launched"}));
    }
    let session = launch_manager(core, c, cli, json!(steps))?;
    fs::write(core.root().join("manager-launched"), "")?;
    Ok(session)
}
fn configure_manager(core: &HcSession, c: &mut Client, cli: &str, steps: Value) -> Result<Value> {
    role_repo(core, &[])?;
    fs::write(
        core.root().join(format!("{cli}.json")),
        json!({ "steps": steps }).to_string(),
    )?;
    let manager = setup(c, core, "", json!([]));
    let profile = call(
        c,
        "cliProfile.create",
        json!({"name":format!("manager-{cli}"),"cli":cli,"model":"test-model","flags":[]}),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([profile["id"]]);
    Ok(call(
        c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    ))
}
fn launch_manager(core: &HcSession, c: &mut Client, cli: &str, steps: Value) -> Result<Value> {
    let manager = configure_manager(core, c, cli, steps)?;
    Ok(c.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"flow"}),
        MANAGER_LAUNCH_TIMEOUT,
    ))
}
fn history(c: &mut Client, session: &Value, count: usize) -> Vec<Value> {
    history_until(c, session, |entries| entries.len() >= count)
}

fn history_until(c: &mut Client, session: &Value, ready: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let page = wait_within(
        HOOK_TIMEOUT,
        || {
            call(
                c,
                "conversation.read",
                json!({"sessionId":session["id"],"limit":50}),
            )
        },
        |page| ready(page["entries"].as_array().unwrap()),
    );
    page["entries"].as_array().unwrap().clone()
}

fn tool_result_history(c: &mut Client, session: &Value, count: usize) -> Vec<Value> {
    let entries = history_until(c, session, |entries| {
        entries
            .iter()
            .filter(|entry| entry["content"]["running"] != true)
            .count()
            >= count
    });
    completed_entries(entries)
}

fn completed_entries(entries: Vec<Value>) -> Vec<Value> {
    let mut starts = std::collections::HashMap::new();
    let mut results = Vec::new();
    for mut entry in entries {
        if entry["content"]["kind"] == "command" {
            let step = entry["content"]["stepId"].as_str().unwrap().to_owned();
            let fields = ["startedAt", "toolName", "toolKind", "target", "command"]
                .map(|key| entry["content"][key].clone());
            let owner = (entry["turnId"].clone(), fields);
            for key in ["startedAt", "toolName", "toolKind"] {
                assert!(entry["content"][key].is_string(), "{key}: {entry}");
            }
            if entry["content"]["running"] == true {
                assert_eq!(entry["content"]["head"], "");
                assert!(entry["content"]["finishedAt"].is_null());
                assert!(
                    starts.insert(step, owner).is_none(),
                    "duplicate tool start: {entry}"
                );
                continue;
            }
            assert_eq!(
                starts.get(&step),
                Some(&owner),
                "result changed the tool or turn: {entry}"
            );
            assert!(
                entry["content"]["finishedAt"].as_str().unwrap()
                    >= entry["content"]["startedAt"].as_str().unwrap()
            );
            let fields = entry["content"].as_object_mut().unwrap();
            fields.remove("startedAt");
            fields.remove("finishedAt");
        }
        results.push(entry);
    }
    results
}

fn contents(entries: &[Value]) -> Vec<Value> {
    entries.iter().map(|e| e["content"].clone()).collect()
}
fn said(kind: &str, text: &str) -> Value {
    if kind == "manager" {
        json!({"kind":kind,"text":text,"options":[]})
    } else {
        json!({"kind":kind,"text":text})
    }
}
fn bash(id: &str, command: &str) -> Value {
    json!({"record":{"type":"assistant","message":{"role":"assistant","content":[
        {"type":"tool_use","id":id,"name":"Bash","input":{"command":command}}]}}})
}
fn bash_output(id: &str, output: &str) -> Value {
    json!({"record":{"type":"user","message":{"role":"user","content":[
        {"type":"tool_result","tool_use_id":id,"content":output}]}}})
}

#[test]
fn claude_transcript_shows_bubbles_and_cards_by_source_in_order() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let typed = "Check build";
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"wait_input":true},
            {"state":"working"},
            {"user":typed},
            {"hook":"UserPromptSubmit"},
            {"await_file":"go"},
            {"record":{"type":"assistant","message":{"role":"assistant","content":[
                {"type":"thinking","thinking":"Check logs first"},
                {"type":"thinking","thinking":"","signature":"sig"}]}}},
            bash("toolu_1", "make check"),
            bash_output("toolu_1", "ok"),
            {"assistant":"Build passed"},
            {"hook":"Stop"},
            {"user":"<hc>t3 finished</hc>"},
            {"assistant":"Received"},
            {"user":"<troupe from=\"tp-rd\">Report</troupe>"},
            {"user":"Typed directly into the terminal"},
            {"hook":"Stop"},
            {"wait_input":true}
        ]),
    )?;
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":session["id"],"text":typed}),
    );
    let replying = session_state(&mut c, &session, "replying");
    let chain = replying["cliSessions"].as_array().unwrap();
    assert_eq!(chain.len(), 1, "{replying}");
    assert_eq!(chain[0]["cli"], "claude");
    assert!(!chain[0]["sessionId"].as_str().unwrap().is_empty());
    fs::write(core.root().join("go"), "")?;
    let entries = tool_result_history(&mut c, &session, 8);
    assert_eq!(
        contents(&entries),
        vec![
            said("user", typed),
            json!({"kind":"thought","stepId":entries[1]["content"]["stepId"],"text":"Check logs first"}),
            json!({"kind":"command","stepId":"toolu_1","command":"make check","toolName":"Bash","toolKind":"command","target":"make check","head":"ok","tail":null,"truncated":false,"omittedBytes":0}),
            said("manager", "Build passed"),
            said("hcNotice", "<hc>t3 finished</hc>"),
            said("manager", "Received"),
            said("forwarded", "<troupe from=\"tp-rd\">Report</troupe>"),
            said("user", "Typed directly into the terminal"),
        ]
    );
    let turn = &entries[0]["turnId"];
    assert!(
        entries[1..4].iter().all(|e| &e["turnId"] == turn),
        "{entries:?}"
    );
    assert_ne!(&entries[4]["turnId"], turn);
    let ready = session_state(&mut c, &session, "ready");
    assert_eq!(ready["cliSessions"], replying["cliSessions"]);
    Ok(())
}

fn codex_item(payload: Value) -> Value {
    json!({"record":{"timestamp":"2026-11-27T02:46:06.559Z","type":"response_item","payload":payload}})
}
fn agy_step(step: Value) -> Value {
    json!({ "record": step })
}
fn session_state(c: &mut Client, session: &Value, kind: &str) -> Value {
    wait_within(
        HOOK_TIMEOUT,
        || call(c, "session.get", json!({"id":session["id"]})),
        |s| s["conversationState"]["kind"] == kind,
    )
}

#[test]
fn codex_transcript_flow_reads_messages_steps_and_seams() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let typed = "Check build";
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            codex_item(json!({"type":"message","role":"developer","content":[{"type":"input_text","text":"developer rules"}]})),
            codex_item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions\n\n<INSTRUCTIONS>\nrules\n</INSTRUCTIONS>"}],
                "internal_chat_message_metadata_passthrough":{"content_item_kinds":["agents_md.instructions","environments.environment_context"]}})),
            {"wait_input":true},
            {"state":"working"},
            {"user":typed},
            {"hook":"SessionStart"},
            {"hook":"UserPromptSubmit"},
            {"await_file":"go"},
            {"record":{"timestamp":"t","type":"event_msg","payload":{"type":"task_started"}}},
            codex_item(json!({"type":"reasoning","summary":[],"encrypted_content":"gAAA"})),
            codex_item(json!({"type":"reasoning","summary":[{"type":"summary_text","text":"Check logs first"}],"encrypted_content":"gAAA"})),
            codex_item(json!({"type":"custom_tool_call","status":"completed","call_id":"call_1","name":"exec",
                "input":"text(await tools.exec_command({cmd:\"make check\"}))\n"})),
            codex_item(json!({"type":"custom_tool_call_output","call_id":"call_1",
                "output":[{"type":"input_text","text":"Script completed\n"},{"type":"input_text","text":"ok"}]})),
            codex_item(json!({"type":"function_call","call_id":"call_2","name":"spawn_agent",
                "arguments":"{\"task_name\":\"Research\",\"message\":\"Read docs\"}"})),
            codex_item(json!({"type":"function_call_output","call_id":"call_2","output":"{\"task_name\":\"/root/Research\"}"})),
            {"record":{"timestamp":"t","type":"inter_agent_communication_metadata","payload":{"trigger_turn":false}}},
            codex_item(json!({"type":"agent_message","author":"/root/Research","recipient":"/root",
                "content":[{"type":"input_text","text":"Message Type: FINAL_ANSWER\nTask name: /root\nSender: /root/Research\nPayload:\nDocs look good"}]})),
            {"assistant":"Build passed"},
            codex_item(json!({"type":"function_call","call_id":"call_3","name":"request_user_input_async",
                "arguments":"{\"questions\":[{\"title\":\"What next?\",\"options\":[\"Fix tests\",\"Write docs\"]}]}"})),
            codex_item(json!({"type":"function_call_output","call_id":"call_3","output":"{\"accepted\":true}"})),
            {"hook":"Stop"},
            {"user":"<hc>t3 finished</hc>"},
            {"record":{"timestamp":"t","type":"compacted","payload":{"message":"","replacement_history":[]}}},
            {"record":{"timestamp":"t","type":"event_msg","payload":{"type":"context_compacted"}}},
            {"assistant":"Received"},
            {"hook":"Stop"},
            {"wait_input":true}
        ]),
    )?;
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":session["id"],"text":typed}),
    );
    let replying = session_state(&mut c, &session, "replying");
    let chain = replying["cliSessions"].as_array().unwrap();
    assert_eq!(chain.len(), 1, "{replying}");
    assert_eq!(chain[0]["cli"], "codex");
    fs::write(core.root().join("go"), "")?;
    let entries = tool_result_history(&mut c, &session, 10);
    assert_eq!(
        contents(&entries),
        vec![
            said("user", typed),
            json!({"kind":"thought","stepId":entries[1]["content"]["stepId"],"text":"Check logs first"}),
            json!({"kind":"command","stepId":"call_1","command":"make check","toolName":"exec","toolKind":"command","target":"make check",
                "head":"Script completed\n\nok","tail":null,"truncated":false,"omittedBytes":0}),
            json!({"kind":"subagent","stepId":"call_2","text":"Research"}),
            json!({"kind":"subagentResult","stepId":"call_2","head":"Docs look good","tail":null,"truncated":false,"omittedBytes":0}),
            said("manager", "Build passed"),
            json!({"kind":"prompt","promptKind":"question","text":"What next?","options":["Fix tests","Write docs"],"action":{"kind":"sendText"}}),
            said("hcNotice", "<hc>t3 finished</hc>"),
            json!({"kind":"divider","reason":"compaction"}),
            said("manager", "Received"),
        ]
    );
    let turn = &entries[0]["turnId"];
    assert!(
        entries[1..7].iter().all(|e| &e["turnId"] == turn),
        "{entries:?}"
    );
    assert_ne!(&entries[7]["turnId"], turn);
    let ready = session_state(&mut c, &session, "ready");
    assert_eq!(ready["cliSessions"], replying["cliSessions"]);
    Ok(())
}

#[test]
fn agy_transcript_flow_strips_the_request_wrapper_and_pairs_results() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let typed = "Check build";
    let session = cli_manager(
        &core,
        &mut c,
        "agy",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"wait_input":true},
            {"state":"working"},
            {"user":typed},
            {"hook":"PreInvocation"},
            {"await_file":"go"},
            agy_step(json!({"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-27T02:53:27Z",
                "thinking":"Run checks first","tool_calls":[{"name":"run_command","args":{"CommandLine":"make check","WaitMsBeforeAsync":5000,"toolSummary":"check"}}]})),
            agy_step(json!({"step_index":3,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-11-27T02:53:30Z",
                "content":"Command exited with code 0."})),
            agy_step(json!({"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-27T02:53:31Z",
                "tool_calls":[{"name":"invoke_subagent","args":{"Prompt":"Research","Role":"Explorer","TypeName":"explorer"}}]})),
            agy_step(json!({"step_index":5,"source":"MODEL","type":"GENERIC","status":"DONE","content":"subagent finished"})),
            agy_step(json!({"step_index":6,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE",
                "tool_calls":[{"name":"ask_question","args":{"questions":[{"is_multi_select":false,"question":"What next?","options":["Fix tests","Write docs"]}]}}]})),
            agy_step(json!({"step_index":7,"source":"MODEL","type":"GENERIC","status":"DONE","content":"answered"})),
            {"assistant":"Build passed"},
            {"hook":"Stop"},
            agy_step(json!({"step_index":9,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","content":"Reminder: work efficiently."})),
            {"user":"<hc>t3 finished</hc>"},
            {"assistant":"Received"},
            {"hook":"Stop"},
            {"wait_input":true}
        ]),
    )?;
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":session["id"],"text":typed}),
    );
    let replying = session_state(&mut c, &session, "replying");
    let chain = replying["cliSessions"].as_array().unwrap();
    assert_eq!(chain.len(), 1, "{replying}");
    assert_eq!(chain[0]["cli"], "agy");
    fs::write(core.root().join("go"), "")?;
    let entries = tool_result_history(&mut c, &session, 9);
    let terminal = &replying["managerTerminal"];
    assert!(terminal.is_object(), "{replying}");
    assert_eq!(
        contents(&entries),
        vec![
            said("user", typed),
            json!({"kind":"thought","stepId":entries[1]["content"]["stepId"],"text":"Run checks first"}),
            json!({"kind":"command","stepId":entries[2]["content"]["stepId"],"command":"make check","toolName":"run_command","toolKind":"command","target":"make check",
                "head":"Command exited with code 0.","tail":null,"truncated":false,"omittedBytes":0}),
            json!({"kind":"subagent","stepId":entries[3]["content"]["stepId"],"text":"Research"}),
            json!({"kind":"subagentResult","stepId":entries[3]["content"]["stepId"],"head":"subagent finished","tail":null,"truncated":false,"omittedBytes":0}),
            json!({"kind":"prompt","promptKind":"question","text":"What next?","options":["Fix tests","Write docs"],
                "action":{"kind":"openTerminal","terminal":terminal}}),
            said("manager", "Build passed"),
            said("hcNotice", "<hc>t3 finished</hc>"),
            said("manager", "Received"),
        ]
    );
    let turn = &entries[0]["turnId"];
    assert!(
        entries[1..7].iter().all(|e| &e["turnId"] == turn),
        "{entries:?}"
    );
    assert_ne!(&entries[7]["turnId"], turn);
    let ready = session_state(&mut c, &session, "ready");
    assert_eq!(ready["cliSessions"], replying["cliSessions"]);
    Ok(())
}

#[test]
fn broken_records_switch_the_conversation_to_the_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"assistant":"Start"},
            {"record":{"timestamp":"t","kind":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"x"}]}}},
            {"record":{"timestamp":"t","type":"response_item","item":{"type":"message","role":"assistant"}}},
            {"record":{"timestamp":"t","type":"event_msg","payload":{"type":"token_count"}}},
            {"raw":"{\"timestamp\":\"t\",\"type\":\"response_item\",\"payload\":{\"type\":\"message\"}}\n"},
            {"raw":"not json\n"},
            {"hook":"SessionStart"},
            {"await_file":"go"},
            {"assistant":"Next"},
            {"hook":"UserPromptSubmit"},
            {"await_file":"stop"},
            {"hook":"Stop"},
            {"wait_input":true}
        ]),
    )?;
    let fallback = session_state(&mut c, &session, "terminalFallback");
    assert_eq!(
        fallback["conversationState"]["reason"],
        "Showing terminal while transcript is unavailable. codex consecutive unreadable entries: 4",
        "{fallback}"
    );
    assert!(fallback["managerTerminal"].is_object());
    let entries = history(&mut c, &session, 2);
    assert_eq!(
        contents(&entries),
        vec![
            said("manager", "Start"),
            json!({"kind":"unrecognized","message":"Unavailable entries: 4. View them in the terminal."}),
        ]
    );
    fs::write(core.root().join("go"), "")?;
    let entries = history(&mut c, &session, 3);
    assert_eq!(contents(&entries)[2], said("manager", "Next"));
    let held = session_state(&mut c, &session, "terminalFallback");
    assert_eq!(held["conversationState"], fallback["conversationState"]);
    fs::write(core.root().join("stop"), "")?;
    session_state(&mut c, &session, "ready");
    Ok(())
}

#[test]
fn chosen_text_option_reaches_the_manager_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"assistant":"Which comes first?\n\nOptions:\n- Fix the build first\n- Write docs first"},
            {"hook":"Stop"},
            {"capture_input":"chosen.txt"},
            {"state":"working"},
            {"wait_input":true}
        ]),
    )?;
    let entries = history(&mut c, &session, 1);
    assert_eq!(
        contents(&entries),
        vec![
            json!({"kind":"manager","text":"Which comes first?","options":["Fix the build first","Write docs first"]})
        ]
    );
    let option = entries[0]["content"]["options"][1].clone();
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":session["id"],"text":option}),
    );
    let path = core.root().join("chosen.txt");
    let typed = wait_for(
        || json!(fs::read_to_string(&path).unwrap_or_default()),
        |text| !text.as_str().unwrap().is_empty(),
    );
    assert_eq!(typed.as_str().unwrap().trim(), "Write docs first");
    let entries = history(&mut c, &session, 2);
    assert_eq!(contents(&entries)[1], said("user", "Write docs first"));
    Ok(())
}

#[test]
fn claude_question_and_permission_cards_open_the_manager_terminal() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"record":{"type":"assistant","message":{"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_q","name":"AskUserQuestion","input":{"questions":[
                    {"question":"Which comes first?","header":"Order","multiSelect":false,"options":[
                        {"label":"Fix the build first","description":"Fix build first"},{"label":"Write docs first","description":"Write docs first"}]}]}}]}}},
            {"hook":"PermissionRequest"},
            {"await_file":"go"},
            {"record":{"type":"user","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_q","content":"User has answered your questions"}]}}},
            {"record":{"type":"system","subtype":"compact_boundary","content":"Conversation compacted","compactMetadata":{"trigger":"auto"}}},
            {"hook":"Stop"},
            {"wait_input":true}
        ]),
    )?;
    let live = call(&mut c, "session.get", json!({"id":session["id"]}));
    let terminal = &live["managerTerminal"];
    assert!(terminal.is_object(), "{live}");
    history(&mut c, &session, 2);
    fs::write(core.root().join("go"), "")?;
    let entries = history(&mut c, &session, 3);
    assert_eq!(
        contents(&entries),
        vec![
            json!({"kind":"prompt","promptKind":"question","text":"Which comes first?","options":["Fix the build first","Write docs first"],
                "action":{"kind":"openTerminal","terminal":terminal}}),
            json!({"kind":"prompt","promptKind":"permission","text":"Bash: echo fixture","options":[],
                "action":{"kind":"openTerminal","terminal":terminal}}),
            json!({"kind":"divider","reason":"compaction"}),
        ]
    );
    Ok(())
}

#[test]
fn long_command_output_keeps_32k_at_each_end() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let output = format!(
        "{}{}{}",
        "a".repeat(32 * 1024),
        "b".repeat(36 * 1024),
        "c".repeat(32 * 1024)
    );
    let session = claude_manager(
        &core,
        &mut c,
        json!([{"state":"idle"}, bash("toolu_big", "cat big.log"), bash_output("toolu_big", &output), {"hook":"Stop"}, {"wait_input":true}]),
    )?;
    let entries = tool_result_history(&mut c, &session, 1);
    assert_eq!(
        contents(&entries),
        vec![json!({
            "kind":"command","stepId":"toolu_big","command":"cat big.log","toolName":"Bash","toolKind":"command","target":"cat big.log",
            "head":"a".repeat(32 * 1024),"tail":"c".repeat(32 * 1024),
            "truncated":true,"omittedBytes":36 * 1024
        })]
    );
    Ok(())
}

#[test]
fn record_landing_after_its_hook_and_half_lines_are_read_later() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let line = json!({"type":"assistant","uuid":"half","message":{"role":"assistant","content":"Second half arrived"}}).to_string();
    let (first, rest) = line.split_at(line.len() / 2);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},
            {"hook":"Stop"},
            {"run":["sleep","0.4"]},
            {"assistant":"Late reply"},
            {"await_file":"half"},
            {"raw":first},
            {"hook":"Stop"},
            {"run":["touch", core.root().join("half-written")]},
            {"await_file":"rest"},
            {"raw":format!("{rest}\n")},
            {"hook":"Stop"},
            {"wait_input":true}
        ]),
    )?;
    let entries = history(&mut c, &session, 1);
    assert_eq!(contents(&entries), vec![said("manager", "Late reply")]);
    fs::write(core.root().join("half"), "")?;
    wait_for(
        || json!(core.root().join("half-written").exists()),
        |v| v == true,
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(1500));
    assert_eq!(history(&mut c, &session, 1).len(), 1);
    fs::write(core.root().join("rest"), "")?;
    let entries = history(&mut c, &session, 2);
    assert_eq!(
        contents(&entries),
        vec![
            said("manager", "Late reply"),
            said("manager", "Second half arrived")
        ]
    );
    Ok(())
}

#[test]
fn transcript_reads_past_one_chunk_and_skips_an_oversized_line() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control(&core);
    let five = "x".repeat(5 * 1024 * 1024);
    let nine = "y".repeat(9 * 1024 * 1024);
    let crossing = "z".repeat(7 * 1024 * 1024 + 512 * 1024);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},
            bash("toolu_a", "make a"),
            bash_output("toolu_a", &five),
            bash("toolu_b", "make b"),
            bash("toolu_c", "make c"),
            bash_output("toolu_b", &nine),
            bash_output("toolu_c", &crossing),
            {"assistant":"All finished"},
            {"hook":"Stop"},
            {"wait_input":true}
        ]),
    )?;
    let events = history_while_reading(&core, &mut c, &session);
    let started: Vec<_> = events
        .iter()
        .filter(|entry| entry["content"]["running"] == true)
        .map(|entry| entry["content"]["command"].as_str().unwrap())
        .collect();
    assert_eq!(started, ["make a", "make b", "make c"]);
    let entries = completed_entries(events);
    let kinds: Vec<_> = entries.iter().map(|e| &e["content"]["command"]).collect();
    assert_eq!(entries.len(), 3, "{kinds:?}");
    for (entry, (command, fill, size)) in entries
        .iter()
        .zip([("make a", "x", five.len()), ("make c", "z", crossing.len())])
    {
        assert_eq!(entry["content"]["command"], command);
        assert_eq!(entry["content"]["head"], fill.repeat(32 * 1024));
        assert_eq!(entry["content"]["omittedBytes"], size - 64 * 1024);
    }
    assert_eq!(entries[2]["content"], said("manager", "All finished"));
    Ok(())
}

fn wrap_trp(core: &HcSession) -> Result<()> {
    let wrapper = core.root().join("bin/trp");
    fs::remove_file(&wrapper)?;
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nif [ \"$1\" = read-hook ] && [ -e \"$HOME/read-hook-failures\" ]; then\n  left=$(cat \"$HOME/read-hook-failures\")\n  if [ \"$left\" -gt 0 ]; then\n    echo $((left - 1)) > \"$HOME/read-hook-failures\"\n    echo 'injected read-hook failure' >&2\n    exit 1\n  fi\nfi\nif [ \"$1\" = read-hook ] && [ -e \"$HOME/hold-reads-after-hook-body\" ]; then\n  '{TRP}' \"$@\"\n  code=$?\n  if [ \"$code\" -eq 0 ]; then\n    : > \"$HOME/hook-body-read\"\n  fi\n  exit $code\nfi\nif [ \"$1\" = transcript ]; then\n  echo \"$5\" >> \"$HOME/transcript-reads\"\n  if [ -e \"$HOME/hook-body-read\" ]; then\n    echo \"$5\" >> \"$HOME/reads-after-hook-body\"\n    if [ \"$(wc -l < \"$HOME/reads-after-hook-body\")\" -gt 1 ]; then\n      while [ ! -e \"$HOME/release-reads\" ]; do sleep 0.05; done\n    fi\n  fi\n  echo \"$7\" >> \"$HOME/transcript-sizes\"\n  if [ -e \"$HOME/transcript-failures\" ]; then\n    left=$(cat \"$HOME/transcript-failures\")\n    if [ \"$left\" -gt 0 ]; then\n      echo $((left - 1)) > \"$HOME/transcript-failures\"\n      date +%s%N >> \"$HOME/failed-read-times\"\n      echo 'injected read failure' >&2\n      exit 1\n    fi\n  fi\n  if [ -e \"$HOME/transcript-delay\" ]; then\n    sleep \"$(cat \"$HOME/transcript-delay\")\"\n  fi\n  if [ -e \"$HOME/bytes-per-second\" ]; then\n    out=\"$HOME/transcript-out.$$\"\n    '{TRP}' \"$@\" > \"$out\"\n    code=$?\n    sleep $(awk -v n=$(wc -c < \"$out\") -v r=$(cat \"$HOME/bytes-per-second\") 'BEGIN{{print n/r}}')\n    cat \"$out\"\n    rm -f \"$out\"\n    exit $code\n  fi\nfi\nexec '{TRP}' \"$@\"\n"
        ),
    )?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))?;
    Ok(())
}
fn read_positions(core: &HcSession) -> Vec<u64> {
    logged(core, "transcript-reads")
}
fn history_while_reading(core: &HcSession, c: &mut Client, session: &Value) -> Vec<Value> {
    let stall = std::time::Duration::from_secs(8);
    let limit = std::time::Duration::from_secs(120);
    let begun = std::time::Instant::now();
    let mut reads = read_positions(core).len();
    let mut until = begun + stall;
    loop {
        let page = call(
            c,
            "conversation.read",
            json!({"sessionId":session["id"],"limit":50}),
        );
        let entries = page["entries"].as_array().unwrap();
        if entries
            .last()
            .is_some_and(|e| e["content"]["kind"] == "manager")
        {
            return entries.clone();
        }
        let latest = read_positions(core).len();
        if latest > reads {
            reads = latest;
            until = std::time::Instant::now() + stall;
        }
        assert!(
            std::time::Instant::now() < until && begun.elapsed() < limit,
            "no new transcript read for {stall:?} or over {limit:?} in all; {reads} reads, {} entries so far",
            entries.len()
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(40));
    }
}
fn logged(core: &HcSession, name: &str) -> Vec<u64> {
    fs::read_to_string(core.root().join(name))
        .unwrap_or_default()
        .lines()
        .map(|line| line.parse().unwrap())
        .collect()
}
fn two_rounds(core: &HcSession, c: &mut Client, second_hook: bool) -> Result<Value> {
    wrap_trp(core)?;
    let mut steps = vec![
        json!({"state":"idle"}),
        json!({"user":"First sentence"}),
        json!({"assistant":"First answer"}),
        json!({"hook":"Stop"}),
        json!({"await_file":"later"}),
        json!({"user":"Second sentence"}),
        json!({"assistant":"Second answer"}),
    ];
    if second_hook {
        steps.push(json!({"hook":"Stop"}));
    }
    steps.push(json!({"run":["touch", core.root().join("written")]}));
    steps.push(json!({"wait_input":true}));
    claude_manager(core, c, json!(steps))
}
fn both_rounds() -> Vec<Value> {
    vec![
        said("user", "First sentence"),
        said("manager", "First answer"),
        said("user", "Second sentence"),
        said("manager", "Second answer"),
    ]
}

#[test]
fn restarted_control_plane_reads_on_from_the_recorded_position() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let session = two_rounds(&core, &mut c, false)?;
    assert_eq!(history(&mut c, &session, 2).len(), 2);
    wait_for(
        || json!(read_positions(&core).last()),
        |v| v.as_u64().is_some_and(|p| p > 0),
    );
    drop(c);
    drop(server);
    let before = read_positions(&core);
    let stopped_at = *before.last().unwrap();
    assert!(stopped_at > 0, "{before:?}");
    fs::write(core.root().join("later"), "")?;
    wait_for(
        || json!(core.root().join("written").exists()),
        |v| v == true,
    );
    let (_server, mut c) = control(&core);
    let entries = history(&mut c, &session, 4);
    assert_eq!(contents(&entries), both_rounds());
    assert_eq!(read_positions(&core)[before.len()], stopped_at);
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(1500));
    assert_eq!(history(&mut c, &session, 4).len(), 4);
    Ok(())
}

#[test]
fn records_written_while_the_machine_was_unreachable_arrive_once_after_reconnecting() -> Result<()>
{
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let route = local.add_remote("chat", &primary)?;
    install(&primary)?;
    let (_server, mut c) = control(&local);
    let session = two_rounds(&primary, &mut c, true)?;
    assert_eq!(history(&mut c, &session, 2).len(), 2);
    wait_for(
        || json!(read_positions(&primary).last()),
        |v| v.as_u64().is_some_and(|p| p > 0),
    );
    drop(route);
    let before = read_positions(&primary);
    fs::write(primary.root().join("later"), "")?;
    wait_for(
        || json!(primary.root().join("written").exists()),
        |v| v == true,
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(500));
    assert_eq!(history(&mut c, &session, 2).len(), 2);
    let _route = local.add_remote("chat", &primary)?;
    let entries = history(&mut c, &session, 4);
    assert_eq!(contents(&entries), both_rounds());
    assert_eq!(
        read_positions(&primary)[before.len()],
        *before.last().unwrap()
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(1500));
    assert_eq!(history(&mut c, &session, 4).len(), 4);
    Ok(())
}

#[test]
fn a_backlog_too_large_for_one_timeout_is_read_in_small_pieces() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    fs::write(core.root().join("bytes-per-second"), "204800")?;
    let (_server, mut c) = control(&core);
    let texts: Vec<String> = (0..6)
        .map(|n| format!("{n}{}", "€".repeat(68 * 1024)))
        .collect();
    let mut steps = vec![json!({"state":"idle"})];
    steps.extend(texts.iter().map(|t| json!({"assistant":t})));
    steps.push(json!({"hook":"Stop"}));
    steps.push(json!({"wait_input":true}));
    let session = claude_manager(&core, &mut c, json!(steps))?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(25);
    let entries = loop {
        let page = call(
            &mut c,
            "conversation.read",
            json!({"sessionId":session["id"],"limit":50}),
        );
        let entries = page["entries"].as_array().unwrap().clone();
        if entries.len() >= texts.len() {
            break entries;
        }
        assert!(
            std::time::Instant::now() < until,
            "{} entries, reads from {:?}",
            entries.len(),
            read_positions(&core)
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(200));
    };
    let expected: Vec<Value> = texts.iter().map(|t| said("manager", t)).collect();
    assert_eq!(contents(&entries), expected);
    Ok(())
}

fn control_through_proxy(
    core: &HcSession,
    mode: &str,
) -> (support::Process, support::Process, Client) {
    control_through_proxy_with_env(core, mode, &[])
}

#[track_caller]
fn wait_input_retry_check(core: &HcSession) {
    let checked = core.root().join("proxy.sock.checked");
    let closed = core.root().join("proxy.sock.closed");
    wait_for(|| json!(checked.exists() || closed.exists()), |v| v == true);
    assert!(
        checked.exists(),
        "Check terminal.get before retrying terminal.send"
    );
}

fn control_through_proxy_with_env(
    core: &HcSession,
    mode: &str,
    extra: &[(&str, &str)],
) -> (support::Process, support::Process, Client) {
    let socket = core.root().join("proxy.sock");
    let proxy = support::Process::spawn(
        core.command("python3.11")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/support/doc_proxy.py"
            ))
            .arg(&socket)
            .arg(core.socket())
            .arg(mode),
    )
    .unwrap();
    wait_for(|| json!(socket.exists()), |v| v == true);
    let data = core.root().join("data");
    let server = start_command(
        &data,
        core.command(TRP)
            .arg("control")
            .env("TROUPE_DATA_DIR", &data)
            .env("TROUPE_CONFIG_DIR", data.join("config"))
            .env("HC_SOCKET", &socket)
            .envs(extra.iter().copied()),
    );
    let mut c = Client::connect(&data);
    c.handshake("test", None);
    (proxy, server, c)
}

#[test]
fn session_create_returns_before_a_manager_launch_longer_than_an_ordinary_reply() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"wait_input":true}]}"#,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "slow-body");
    let manager = setup(&mut c, &core, "", json!([]));
    let profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"manager-claude","cli":"claude","model":"test-model","flags":[]}),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([profile["id"]]);
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    let started = std::time::Instant::now();
    let reply = c.rpc(
        "session.create",
        json!({"managerId":manager["id"],"name":"slow"}),
    );
    assert_eq!(
        reply["result"]["managerState"]["reason"], "startup",
        "{reply}"
    );
    let session = c.wait_for_manager(reply["result"].clone(), MANAGER_LAUNCH_TIMEOUT);
    assert!(started.elapsed() > support::RPC_TIMEOUT, "{session}");
    assert!(session["managerTerminal"].is_object(), "{session}");
    assert_eq!(
        session["managerState"]["activity"]["kind"], "idle",
        "{session}"
    );
    Ok(())
}

fn create_session_through_proxy(mode: &str) -> Result<Value> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, mode);
    let manager = setup(&mut c, &core, "", json!([]));
    let mut reply = c.rpc(
        "session.create",
        json!({"managerId": manager["id"], "name": "test session"}),
    );
    if let Some(result) = reply.get_mut("result") {
        *result = c.wait_for_manager(result.take(), MANAGER_LAUNCH_TIMEOUT);
    }
    Ok(reply)
}

#[test]
fn session_creation_waits_for_a_slow_hc_response() -> Result<()> {
    let reply = create_session_through_proxy("slow-status")?;
    assert_eq!(
        reply["result"]["conversationState"]["kind"], "ready",
        "{reply}"
    );
    Ok(())
}

#[test]
fn session_creation_explains_an_unanswered_hc_request() -> Result<()> {
    let reply = create_session_through_proxy("silent-status")?;
    assert_eq!(reply["error"]["code"], -32603, "{reply}");
    let message = reply["error"]["message"].as_str().unwrap();
    assert_eq!(
        message,
        "server.status timed out. hc did not respond within 10 seconds. Check hc service status, target Machine connectivity and load."
    );
    Ok(())
}

#[test]
fn session_creation_reports_which_hc_call_stopped_responding() -> Result<()> {
    let reply = create_session_through_proxy("slow-run")?;
    let activity = &reply["result"]["managerState"]["activity"];
    assert_eq!(activity["kind"], "blocked", "{reply}");
    let message = activity["message"].as_str().unwrap();
    assert!(
        message.contains("terminal.run") && message.contains("Check hc service status"),
        "{message}"
    );
    Ok(())
}

#[test]
fn session_start_during_the_manager_launch_stays_in_the_chain() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "slow-run");
    let mut observer = Client::connect(&core.root().join("data"));
    observer.handshake("observer", None);
    let session = std::thread::scope(|scope| -> Result<Value> {
        let launch = scope.spawn(|| {
            claude_manager(
                &core,
                &mut c,
                json!([{"hook":"SessionStart"}, {"state":"idle"}, {"wait_input":true}]),
            )
        });
        wait_until("SessionStart during Manager launch", || {
            let sessions = call(&mut observer, "session.list", json!({}));
            assert!(
                !launch.is_finished(),
                "Manager launch ended before SessionStart, managerState={}",
                sessions[0]["managerState"]
            );
            sessions[0]["cliSessions"]
                .as_array()
                .is_some_and(|chain| !chain.is_empty())
        });
        fs::write(core.root().join("proxy.sock.release"), "")?;
        launch.join().unwrap()
    })?;
    assert!(session["managerTerminal"].is_object(), "{session}");
    assert!(core.root().join("proxy.sock.trace").exists());
    let stored = call(&mut c, "session.get", json!({"id":session["id"]}));
    assert_eq!(
        stored["cliSessions"].as_array().unwrap().len(),
        1,
        "{stored}"
    );
    assert_eq!(session["cliSessions"], stored["cliSessions"]);
    Ok(())
}

fn state_db(core: &HcSession, query: &str, session: &str) -> bool {
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3")).unwrap();
    db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    db.query_row(query, [session], |row| row.get(0)).unwrap()
}

fn handled_during_the_launch(
    core: &HcSession,
    observer: &mut Client,
    launch: &std::thread::ScopedJoinHandle<'_, Result<Value>>,
    what: &str,
    query: &str,
) {
    let mut session = String::new();
    wait_until(&format!("{what} during Manager launch"), || {
        assert!(!launch.is_finished(), "Manager launch ended before {what}");
        let sessions = call(observer, "session.list", json!({}));
        let Some(id) = sessions[0]["id"].as_str() else {
            return false;
        };
        session = id.to_owned();
        state_db(core, query, &session)
    });
    let sessions = call(observer, "session.list", json!({}));
    assert_eq!(
        sessions[0]["conversationState"],
        json!({"kind":"stopped"}),
        "{sessions}"
    );
}

#[test]
fn a_turn_and_cards_from_the_manager_launch_apply_once_it_is_ready() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "slow-run");
    let mut observer = Client::connect(&core.root().join("data"));
    observer.handshake("observer", None);
    let session = std::thread::scope(|scope| -> Result<Value> {
        let launch = scope.spawn(|| {
            launch_manager(
                &core,
                &mut c,
                "claude",
                json!([
                    {"hook":"SessionStart"},
                    {"record":{"type":"assistant","message":{"role":"assistant","content":[
                        {"type":"tool_use","id":"toolu_q","name":"AskUserQuestion","input":{"questions":[
                            {"question":"Which comes first?","options":[{"label":"Fix the build first"},{"label":"Write docs first"}]}]}}]}}},
                    {"hook":"PermissionRequest"},
                    {"hook":"UserPromptSubmit"},
                    {"await_file":"stop"},
                    {"hook":"Stop"},
                    {"wait_input":true}
                ]),
            )
        });
        handled_during_the_launch(
            &core,
            &mut observer,
            &launch,
            "the turn start and two cards",
            "SELECT EXISTS(SELECT 1 FROM manager_turns WHERE session=?1) AND (SELECT COUNT(*) FROM manager_launch_prompts WHERE session=?1)=2",
        );
        fs::write(core.root().join("proxy.sock.release"), "")?;
        launch.join().unwrap()
    })?;
    assert_eq!(
        session["conversationState"],
        json!({"kind":"replying"}),
        "{session}"
    );
    let terminal = &session["managerTerminal"];
    assert!(terminal.is_object(), "{session}");
    let entries = history(&mut c, &session, 2);
    assert_eq!(
        contents(&entries),
        vec![
            json!({"kind":"prompt","promptKind":"question","text":"Which comes first?","options":["Fix the build first","Write docs first"],
                "action":{"kind":"openTerminal","terminal":terminal}}),
            json!({"kind":"prompt","promptKind":"permission","text":"Bash: echo fixture","options":[],
                "action":{"kind":"openTerminal","terminal":terminal}}),
        ]
    );
    fs::write(core.root().join("stop"), "")?;
    session_state(&mut c, &session, "ready");
    Ok(())
}

fn launched_after(
    core: &HcSession,
    c: &mut Client,
    steps: Value,
    what: &str,
    query: &str,
) -> Result<Value> {
    let mut observer = Client::connect(&core.root().join("data"));
    observer.handshake("observer", None);
    let session = std::thread::scope(|scope| -> Result<Value> {
        let launch = scope.spawn(|| launch_manager(core, c, "claude", steps));
        handled_during_the_launch(core, &mut observer, &launch, what, query);
        fs::write(core.root().join("proxy.sock.release"), "")?;
        launch.join().unwrap()
    })?;
    assert!(session["managerTerminal"].is_object(), "{session}");
    Ok(session)
}

fn permission_card(text: &str, terminal: &Value) -> Value {
    json!({"kind":"prompt","promptKind":"permission","text":text,"options":[],
        "action":{"kind":"openTerminal","terminal":terminal}})
}

fn permission_cards(c: &mut Client, session: &Value, count: usize) -> Vec<Value> {
    let page = wait_within(
        HOOK_TIMEOUT,
        || {
            call(
                c,
                "conversation.read",
                json!({"sessionId":session["id"],"limit":50}),
            )
        },
        |page| {
            page["entries"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["content"]["promptKind"] == "permission")
                .count()
                >= count
        },
    );
    contents(page["entries"].as_array().unwrap())
        .into_iter()
        .filter(|e| e["promptKind"] == "permission")
        .collect()
}

const HELD_PERMISSION: &str =
    "SELECT (SELECT COUNT(*) FROM manager_launch_prompts WHERE session=?1)=1";

#[test]
fn a_permission_answered_during_the_manager_launch_leaves_the_next_osc_permission_its_own_card()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "slow-run");
    let session = launched_after(
        &core,
        &mut c,
        json!([
            {"state":"working"},
            {"hook":"SessionStart"},
            {"hook":"PermissionRequest"},
            {"hook":"PostToolUse"},
            {"await_file":"again"},
            {"state":"blocked","kind":"permission","msg":"Confirm"},
            {"wait_input":true}
        ]),
        "the permission request and the tool result after it",
        "SELECT (SELECT COUNT(*) FROM manager_launch_prompts WHERE session=?1)=1 AND EXISTS(SELECT 1 FROM doc_reports WHERE kind='hook' AND json_extract(data,'$.hook_event_name')='PostToolUse')",
    )?;
    let terminal = &session["managerTerminal"];
    let first = permission_card("Bash: echo fixture", terminal);
    assert_eq!(contents(&history(&mut c, &session, 1)), vec![first.clone()]);
    fs::write(core.root().join("again"), "")?;
    assert_eq!(
        contents(&history(&mut c, &session, 2)),
        vec![first, permission_card("Confirm", terminal)]
    );
    Ok(())
}

#[test]
fn a_tool_result_after_the_manager_launch_frees_the_permission_held_during_the_launch() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "slow-run");
    let session = launched_after(
        &core,
        &mut c,
        json!([
            {"state":"working"},
            {"hook":"SessionStart"},
            {"hook":"PermissionRequest"},
            {"await_file":"go"},
            {"hook":"PostToolUse"},
            {"await_file":"again"},
            {"state":"blocked","kind":"permission","msg":"Confirm"},
            {"wait_input":true}
        ]),
        "the permission request",
        HELD_PERMISSION,
    )?;
    let terminal = &session["managerTerminal"];
    let first = permission_card("Bash: echo fixture", terminal);
    assert_eq!(contents(&history(&mut c, &session, 1)), vec![first.clone()]);
    fs::write(core.root().join("go"), "")?;
    wait_until("the tool result after the launch", || {
        state_db(
            &core,
            "SELECT EXISTS(SELECT 1 FROM doc_reports WHERE kind='hook' AND json_extract(data,'$.hook_event_name')=?1)",
            "PostToolUse",
        )
    });
    fs::write(core.root().join("again"), "")?;
    assert_eq!(
        contents(&history(&mut c, &session, 2)),
        vec![first, permission_card("Confirm", terminal)]
    );
    Ok(())
}

#[test]
fn a_permission_rejected_during_the_manager_launch_leaves_the_next_permission_its_own_card()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "slow-run");
    let session = launched_after(
        &core,
        &mut c,
        json!([
            {"state":"working"},
            {"hook":"SessionStart"},
            bash("toolu_launch", "echo fixture"),
            {"hook":"PermissionRequest"},
            {"await_file":"again"},
            {"state":"blocked","kind":"permission","msg":"Confirm"},
            {"await_file":"rejected"},
            {"record":{"type":"user","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_launch","content":"The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.","is_error":true}]}}},
            {"await_file":"hook"},
            {"hook":"PermissionRequest"},
            {"wait_input":true}
        ]),
        "the permission request",
        HELD_PERMISSION,
    )?;
    let terminal = &session["managerTerminal"];
    let first = permission_card("Bash: echo fixture", terminal);
    assert_eq!(permission_cards(&mut c, &session, 1), vec![first.clone()]);
    fs::write(core.root().join("again"), "")?;
    wait_until("the permission reported by OSC", || {
        state_db(
            &core,
            "SELECT EXISTS(SELECT 1 FROM manager_permission_cards WHERE session=?1 AND osc=1)",
            session["id"].as_str().unwrap(),
        )
    });
    assert_eq!(permission_cards(&mut c, &session, 1), vec![first.clone()]);
    fs::write(core.root().join("rejected"), "")?;
    fs::write(core.root().join("hook"), "")?;
    assert_eq!(
        permission_cards(&mut c, &session, 2),
        vec![first.clone(), first]
    );
    Ok(())
}

#[test]
fn broken_records_from_a_launch_fall_back_and_a_relaunch_applies_only_its_own_events() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "slow-run");
    let mut observer = Client::connect(&core.root().join("data"));
    observer.handshake("observer", None);
    let session = std::thread::scope(|scope| -> Result<Value> {
        let launch = scope.spawn(|| {
            launch_manager(
                &core,
                &mut c,
                "claude",
                json!([
                    {"hook":"SessionStart"},
                    {"raw":"not json 1\n"},
                    {"raw":"not json 2\n"},
                    {"raw":"not json 3\n"},
                    {"hook":"UserPromptSubmit"},
                    {"await_file":"quit"}
                ]),
            )
        });
        handled_during_the_launch(
            &core,
            &mut observer,
            &launch,
            "the turn start and three broken records",
            "SELECT EXISTS(SELECT 1 FROM manager_turns WHERE session=?1) AND (SELECT max(unreadable) FROM transcript_cursors WHERE session=?1)>=3",
        );
        fs::write(core.root().join("proxy.sock.release"), "")?;
        launch.join().unwrap()
    })?;
    assert_eq!(
        session["conversationState"],
        json!({"kind":"terminalFallback","reason":"Showing terminal while transcript is unavailable. claude consecutive unreadable entries: 3"}),
        "{session}"
    );
    let id = session["id"].clone();
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[
            {"hook":"SessionStart"},
            {"record":{"type":"assistant","message":{"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_q","name":"AskUserQuestion","input":{"questions":[
                    {"question":"What next?","options":[{"label":"Build"},{"label":"Docs"}]}]}}]}}},
            {"hook":"PermissionRequest"},
            {"hook":"UserPromptSubmit"},
            {"await_file":"stop"},
            {"hook":"Stop"},
            {"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::remove_file(core.root().join("proxy.sock.release"))?;
    fs::write(core.root().join("quit"), "")?;
    wait_for(
        || call(&mut c, "session.get", json!({"id":id})),
        |s| s["managerState"]["activity"]["kind"] == "blocked",
    );
    let relaunched = std::thread::scope(|scope| -> Result<Value> {
        let launch = scope
            .spawn(|| Ok(c.call("session.relaunch", json!({"id":id}), MANAGER_LAUNCH_TIMEOUT)));
        handled_during_the_launch(
            &core,
            &mut observer,
            &launch,
            "the second CLI session's turn start and two cards",
            "SELECT EXISTS(SELECT 1 FROM manager_turns WHERE session=?1) AND json_array_length((SELECT value FROM runtime_entities WHERE kind='session' AND id=?1),'$.cliSessions')=2 AND (SELECT COUNT(*) FROM manager_launch_prompts WHERE session=?1)=2",
        );
        fs::write(core.root().join("proxy.sock.release"), "")?;
        launch.join().unwrap()
    })?;
    assert_eq!(
        relaunched["conversationState"],
        json!({"kind":"replying"}),
        "{relaunched}"
    );
    let terminal = &relaunched["managerTerminal"];
    assert_ne!(terminal, &session["managerTerminal"], "{relaunched}");
    let entries = history(&mut c, &relaunched, 3);
    assert_eq!(
        contents(&entries)[entries.len() - 2..],
        [
            json!({"kind":"prompt","promptKind":"question","text":"What next?","options":["Build","Docs"],
                "action":{"kind":"openTerminal","terminal":terminal}}),
            json!({"kind":"prompt","promptKind":"permission","text":"Bash: echo fixture","options":[],
                "action":{"kind":"openTerminal","terminal":terminal}}),
        ]
    );
    fs::write(core.root().join("stop"), "")?;
    session_state(&mut c, &relaunched, "ready");
    Ok(())
}

#[test]
fn session_start_during_the_role_launch_keeps_cli_session_and_observed_model() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let model = "gemini-4-neon-high";
    fallback::script(
        &core,
        "agy",
        json!([
            {"hook":"SessionStart","fields":{"modelName":model}},
            {"state":"idle"},
            {"wait_input":true}
        ]),
        0,
    )?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "slow-role-run");
    let profiles = quota::levels(&core, &mut c, &[("agy", "gemini-pro-orchestrator-neon")])?;
    let pane_id = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| panes[0]["id"].is_string(),
    )[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_until("SessionStart recorded during Role launch", || {
        db.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM doc_reports r
                JOIN doc_owners o ON o.short=r.short
                WHERE o.kind='pane' AND o.owner=? AND r.kind='hook'
            )",
            [&pane_id],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    let during = call(&mut c, "pane.get", json!({"id":&pane_id}));
    assert!(
        during["terminal"].is_null(),
        "role launch returned before SessionStart: {during}"
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let launched = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":&pane_id})),
        |pane| pane["terminal"].is_object(),
    );
    assert!(core.root().join("proxy.sock.trace").exists());
    assert_eq!(
        launched["currentProfileId"], profiles[0]["id"],
        "{launched}"
    );
    assert_eq!(launched["currentCliSession"]["cli"], "agy", "{launched}");
    assert!(
        launched["currentCliSession"]["sessionId"].is_string(),
        "{launched}"
    );
    let observed: Option<String> = db.query_row(
        "SELECT observed_model FROM pane_launches WHERE pane=?",
        [&pane_id],
        |row| row.get(0),
    )?;
    assert_eq!(observed.as_deref(), Some(model));
    assert_eq!(launched["automaticModel"], true, "{launched}");
    Ok(())
}

#[test]
fn a_truncated_read_is_dropped_and_read_again_in_a_smaller_piece() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "truncated-once");
    let texts: Vec<String> = (0..3).map(|n| format!("{n}{}", "€".repeat(1024))).collect();
    let mut steps = vec![json!({"state":"idle"})];
    steps.extend(texts.iter().map(|t| json!({"assistant":t})));
    steps.push(json!({"hook":"Stop"}));
    steps.push(json!({"wait_input":true}));
    let session = claude_manager(&core, &mut c, json!(steps))?;
    let entries = history(&mut c, &session, texts.len());
    assert!(core.root().join("proxy.sock.trace").exists());
    let expected: Vec<Value> = texts.iter().map(|t| said("manager", t)).collect();
    assert_eq!(contents(&entries), expected);
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(1500));
    assert_eq!(history(&mut c, &session, texts.len()).len(), texts.len());
    let sizes = logged(&core, "transcript-sizes");
    assert_eq!(sizes[..2], [1024 * 1024, 512 * 1024], "{sizes:?}");
    Ok(())
}

#[test]
fn layout_edits_reach_other_clients_and_survive_a_running_preparation() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = core.root().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "integration"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "start",
        ],
    );
    let gate = core.root().join("go");
    let (_server, mut c) = control(&core);
    let m = setup(
        &mut c,
        &core,
        &format!("while [ ! -e '{}' ]; do sleep 0.05; done", gate.display()),
        json!([]),
    );
    let session = c.call(
        "session.create",
        json!({"managerId":m["id"],"name":"layout"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"layout"}),
    );
    let id = json!({"id":wt["id"]});
    let (first, second) = (
        wt["layout"]["first"]["paneId"].clone(),
        wt["layout"]["second"]["paneId"].clone(),
    );
    assert_eq!(wt["layout"]["direction"], "horizontal");
    wait_for(
        || call(&mut c, "worktree.get", id.clone()),
        |w| w["prepareTerminal"].is_object(),
    );
    let mut other = Client::connect(&core.root().join("data"));
    other.handshake("other", None);
    call(&mut other, "events.resume", json!({}));
    let tree = |direction: &str, ratio: f64, a: &Value, b: &Value| {
        json!({"kind":"split","direction":direction,"ratio":ratio,
            "first":{"kind":"leaf","paneId":a},"second":{"kind":"leaf","paneId":b}})
    };
    let edit = |layout: Value| json!({"id":wt["id"],"config":{"name":"layout","layout":layout}});
    let swapped = tree("vertical", 0.3, &second, &first);
    assert_eq!(
        call(&mut c, "worktree.update", edit(swapped.clone()))["layout"],
        swapped
    );
    loop {
        let entity = other.receive()["params"]["record"]["event"]["change"]["entity"].clone();
        if entity["resource"] == "worktree" && entity["value"]["layout"] == swapped {
            break;
        }
    }
    let latest = tree("vertical", 0.7, &second, &first);
    let mut reply = other.rpc("worktree.update", edit(latest.clone()));
    while reply.get("id").is_none() {
        reply = other.receive();
    }
    assert_eq!(reply["result"]["layout"], latest, "{reply}");
    assert_eq!(call(&mut c, "worktree.get", id.clone())["layout"], latest);
    for (rejected, reason) in [
        (edit(Value::Null), "Split tree"),
        (edit(json!({"kind":"leaf","paneId":first})), "Split tree"),
        (edit(tree("vertical", 0.5, &first, &first)), "Split tree"),
        (
            edit(tree("vertical", 0.5, &first, &json!("pane:other"))),
            "Split tree",
        ),
        (edit(tree("vertical", 0.0, &first, &second)), "ratio"),
        (edit(tree("vertical", 1.0, &first, &second)), "ratio"),
        (
            json!({"id":wt["id"],"config":{"name":"renamed","layout":latest}}),
            "Cannot rename a Worktree",
        ),
    ] {
        let reply = c.rpc("worktree.update", rejected);
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        assert!(
            reply["error"]["message"].as_str().unwrap().contains(reason),
            "{reply}"
        );
    }
    fs::write(&gate, "")?;
    let ready = wait_for(
        || call(&mut c, "worktree.get", id.clone()),
        |w| w["activity"]["kind"] == "idle",
    );
    assert_eq!(ready["layout"], latest);
    assert!(ready["prepareTerminal"].is_object());
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"completed\",\"pending\":[]}')) WHERE id=?",
        [wt["id"].as_str().unwrap()],
    )?;
    let reply = c.rpc("worktree.update", edit(swapped));
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("archiv"),
        "{reply}"
    );
    Ok(())
}

#[test]
fn manager_commands_answer_while_transcript_reads_are_slow() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    fs::write(core.root().join("transcript-delay"), "3")?;
    let (_server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},
            {"assistant":"Answer"},
            {"hook":"Stop"},
            {"run":["sh","-c","sleep 0.5; s=$(date +%s%N); trp version > \"$HOME/version.out\"; echo $? $s $(date +%s%N) > \"$HOME/version.time.part\"; mv \"$HOME/version.time.part\" \"$HOME/version.time\""]},
            {"wait_input":true}
        ]),
    )?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let timing = loop {
        if let Ok(timing) = fs::read_to_string(core.root().join("version.time")) {
            break timing;
        }
        assert!(
            std::time::Instant::now() < until,
            "trp version never returned"
        );
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(40));
    };
    let fields: Vec<u128> = timing
        .split_whitespace()
        .map(|field| field.parse().unwrap())
        .collect();
    assert_eq!(fields[0], 0, "{timing}");
    let took = (fields[2] - fields[1]) / 1_000_000;
    assert!(
        took < 500,
        "trp version took {took} ms while a transcript read was running"
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let page = call(
            &mut c,
            "conversation.read",
            json!({"sessionId":session["id"],"limit":50}),
        );
        if contents(page["entries"].as_array().unwrap()) == vec![said("manager", "Answer")] {
            break;
        }
        assert!(std::time::Instant::now() < until, "{page}");
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

#[test]
fn failed_reads_after_a_restart_are_retried_without_a_new_hook() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let session = two_rounds(&core, &mut c, false)?;
    assert_eq!(history(&mut c, &session, 2).len(), 2);
    wait_for(
        || json!(read_positions(&core).last()),
        |v| v.as_u64().is_some_and(|p| p > 0),
    );
    drop(c);
    drop(server);
    fs::write(core.root().join("later"), "")?;
    wait_for(
        || json!(core.root().join("written").exists()),
        |v| v == true,
    );
    fs::write(core.root().join("transcript-failures"), "3")?;
    let (_server, mut c) = control(&core);
    let entries = history(&mut c, &session, 4);
    assert_eq!(contents(&entries), both_rounds());
    assert_eq!(
        fs::read_to_string(core.root().join("transcript-failures"))?.trim(),
        "0"
    );
    Ok(())
}

fn turn_timeline(cli: &str, turn: Vec<Value>) -> Result<(Vec<(f64, Value)>, f64)> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let mut steps = vec![
        json!({"state":"idle"}),
        json!({"hook":"SessionStart"}),
        json!({"wait_input":true}),
        json!({"state":"working"}),
    ];
    steps.extend(turn);
    steps.push(json!({"wait_input":true}));
    let session = cli_manager(&core, &mut c, cli, json!(steps))?;
    let mut observer = Client::connect(&core.root().join("data"));
    observer.handshake("turn-order", None);
    call(&mut observer, "events.resume", json!({}));
    let sent = std::time::Instant::now();
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":session["id"],"text":TYPED}),
    );
    let mut seen = Vec::new();
    let mut replying = false;
    loop {
        let event =
            observer.receive_with_timeout(HOOK_TIMEOUT)["params"]["record"]["event"].clone();
        let at = sent.elapsed().as_secs_f64();
        let value = &event["change"]["entity"]["value"];
        if event["kind"] == "domainChanged" && value["id"] == session["id"] {
            match value["conversationState"]["kind"].as_str() {
                Some("replying") => replying = true,
                Some("ready") if replying => return Ok((seen, at)),
                _ => {}
            }
        }
        if event["kind"] == "conversationAppended" {
            let content = &event["entry"]["content"];
            let kind = if content["running"] == true {
                "running-command"
            } else {
                content["kind"].as_str().unwrap()
            };
            fs::write(core.root().join(format!("seen-{kind}")), "")?;
            let item = if content["kind"] == "command" {
                json!([kind, content["stepId"], content["failed"] == true])
            } else {
                json!([kind, content["text"]])
            };
            seen.push((at, item));
        }
    }
}

const TYPED: &str = "Check build";

fn stop_with(reply: &str) -> Value {
    json!({"hook":"Stop","fields":{"last_assistant_message":reply,"lastAssistantMessage":reply}})
}

fn reply_then_ready(cli: &str, start: &str, middle: Vec<Value>, lag: bool) -> Result<Vec<Value>> {
    let mut turn = vec![json!({"user":TYPED}), json!({"hook":start})];
    turn.extend(middle);
    let stop = if cli == "agy" {
        json!({"hook":"Stop"})
    } else {
        stop_with("Build passed")
    };
    if lag {
        turn.extend([
            stop,
            json!({"run":["sleep","0.6"]}),
            json!({"assistant":"Build passed"}),
        ]);
    } else {
        turn.extend([json!({"assistant":"Build passed"}), stop]);
    }
    Ok(turn_timeline(cli, turn)?
        .0
        .into_iter()
        .map(|(_, seen)| seen)
        .collect())
}

fn settled() -> Value {
    json!({"run":["sleep","1.5"]})
}

#[test]
fn the_reply_reaches_the_client_before_the_turn_ends() -> Result<()> {
    assert_eq!(
        reply_then_ready("claude", "UserPromptSubmit", vec![settled()], false)?,
        vec![json!(["user", TYPED]), json!(["manager", "Build passed"])]
    );
    Ok(())
}

#[test]
fn a_reply_written_just_after_stop_still_comes_before_ready() -> Result<()> {
    assert_eq!(
        reply_then_ready("claude", "UserPromptSubmit", vec![settled()], true)?,
        vec![json!(["user", TYPED]), json!(["manager", "Build passed"])]
    );
    Ok(())
}

#[test]
fn a_reply_after_stop_waits_even_when_stop_reads_a_thought_first() -> Result<()> {
    let thought = json!({"record":{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"Check logs first"}]}}});
    assert_eq!(
        reply_then_ready("claude", "UserPromptSubmit", vec![settled(), thought], true)?,
        vec![
            json!(["user", TYPED]),
            json!(["thought", "Check logs first"]),
            json!(["manager", "Build passed"])
        ]
    );
    Ok(())
}

#[test]
fn a_reply_after_stop_waits_even_when_the_user_line_lands_just_before_stop() -> Result<()> {
    for cli in ["claude", "codex"] {
        let turn = vec![
            json!({"hook":"UserPromptSubmit"}),
            settled(),
            json!({"user":TYPED}),
            stop_with("Build passed"),
            json!({"run":["sleep","0.6"]}),
            json!({"assistant":"Build passed"}),
        ];
        let seen: Vec<Value> = turn_timeline(cli, turn)?
            .0
            .into_iter()
            .map(|(_, seen)| seen)
            .collect();
        assert_eq!(
            seen,
            vec![json!(["user", TYPED]), json!(["manager", "Build passed"])],
            "{cli}"
        );
    }
    Ok(())
}

#[test]
fn a_codex_reply_reaches_the_client_before_the_turn_ends() -> Result<()> {
    for lag in [false, true] {
        assert_eq!(
            reply_then_ready("codex", "UserPromptSubmit", vec![settled()], lag)?,
            vec![json!(["user", TYPED]), json!(["manager", "Build passed"])],
            "lag {lag}"
        );
    }
    Ok(())
}

#[test]
fn an_agy_reply_reaches_the_client_before_the_turn_ends() -> Result<()> {
    assert_eq!(
        reply_then_ready("agy", "PreInvocation", vec![settled()], false)?,
        vec![json!(["user", TYPED]), json!(["manager", "Build passed"])]
    );
    Ok(())
}

#[test]
fn a_reply_already_read_ends_the_turn_without_waiting() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    fs::write(core.root().join("hold-reads-after-hook-body"), "")?;
    let (_server, mut c) = control(&core);
    let reply = "Build passed".repeat(4000);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},
            {"user":TYPED},
            {"hook":"UserPromptSubmit"},
            {"assistant":reply},
            {"hook":"Notification"},
            {"await_file":"send-stop"},
            stop_with(&reply),
            {"wait_input":true}
        ]),
    )?;
    let page = wait_within(
        HOOK_TIMEOUT,
        || {
            call(
                &mut c,
                "conversation.read",
                json!({"sessionId":session["id"],"limit":50}),
            )
        },
        |page| page["entries"].as_array().unwrap().len() >= 2,
    );
    assert_eq!(
        contents(page["entries"].as_array().unwrap()),
        vec![said("user", TYPED), said("manager", &reply)]
    );
    let open =
        call(&mut c, "session.get", json!({"id":session["id"]}))["conversationState"].clone();
    assert_eq!(
        open["kind"], "replying",
        "the turn must be open before Stop: {open}"
    );
    fs::write(core.root().join("send-stop"), "")?;
    wait_within(
        HOOK_TIMEOUT,
        || json!(logged(&core, "reads-after-hook-body").len()),
        |reads| reads.as_u64() >= Some(2),
    );
    let state =
        call(&mut c, "session.get", json!({"id":session["id"]}))["conversationState"].clone();
    fs::write(core.root().join("release-reads"), "")?;
    assert_eq!(
        state["kind"], "ready",
        "the Stop reply was already read, yet the turn was still open when the transcript was read again: {state}"
    );
    Ok(())
}

#[test]
fn a_line_written_after_a_hook_shows_before_the_next_hook() -> Result<()> {
    let (seen, ready) = turn_timeline(
        "claude",
        vec![
            json!({"user":TYPED}),
            json!({"hook":"UserPromptSubmit"}),
            json!({"run":["sleep","0.3"]}),
            json!({"assistant":"Take a look first"}),
            json!({"await_file":"seen-manager"}),
            json!({"assistant":"Build passed"}),
            stop_with("Build passed"),
        ],
    )?;
    let early = seen
        .iter()
        .find(|(_, seen)| *seen == json!(["manager", "Take a look first"]))
        .map(|(at, _)| *at)
        .unwrap();
    assert!(
        early < ready,
        "Take a look first at {early:.2}s, ready at {ready:.2}s"
    );
    Ok(())
}

#[test]
fn a_hook_body_that_fails_to_load_is_retried_until_the_turn_ends() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    fs::write(core.root().join("read-hook-failures"), "1")?;
    let (_server, mut c) = control(&core);
    let long = "x".repeat(40000);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},
            {"user":"First sentence"},
            {"hook":"UserPromptSubmit"},
            {"run":["sleep","0.1"]},
            {"assistant":long},
            stop_with(&long),
            {"wait_input":true}
        ]),
    )?;
    let entries = history(&mut c, &session, 2);
    assert_eq!(entries[1]["content"]["text"], long.as_str());
    session_state(&mut c, &session, "ready");
    assert_eq!(
        fs::read_to_string(core.root().join("read-hook-failures"))?.trim(),
        "0"
    );
    Ok(())
}

#[test]
fn failed_reads_back_off() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},
            {"user":"First sentence"},
            {"hook":"UserPromptSubmit"},
            {"assistant":"First answer"},
            stop_with("First answer"),
            {"await_file":"go"},
            {"hook":"UserPromptSubmit"},
            {"wait_input":true}
        ]),
    )?;
    session_state(&mut c, &session, "ready");
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(1500));
    fs::write(core.root().join("transcript-failures"), "1000")?;
    fs::write(core.root().join("go"), "")?;
    let failed = || logged(&core, "failed-read-times");
    wait_until("three failed reads", || failed().len() >= 3);
    let window = failed()[0] + 3_500_000_000;
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    };
    wait_until("3.5 s after the first failed read", || now() >= window);
    let tries = failed().iter().filter(|at| **at < window).count();
    assert!(tries <= 7, "{tries} failed reads within 3.5 s of the first");
    Ok(())
}

#[test]
fn a_codex_interrupt_while_a_read_fails_keeps_the_command_output() -> Result<()> {
    for failures in ["1", "2", "3"] {
        codex_interrupt_while_reads_fail(failures)?;
    }
    Ok(())
}

fn codex_interrupt_while_reads_fail(failures: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control(&core);
    let fail_next_read = format!(
        "echo {failures} > {}",
        core.root().join("transcript-failures").display()
    );
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"user":"First sentence"},
            {"hook":"UserPromptSubmit"},
            settled(),
            codex_item(json!({"type":"custom_tool_call","status":"completed","call_id":"call_1","name":"exec",
                "input":"text(await tools.exec_command({cmd:\"make check\"}))\n"})),
            {"hook":"PreToolUse"},
            settled(),
            codex_item(json!({"type":"custom_tool_call_output","call_id":"call_1",
                "output":[{"type":"input_text","text":"Script completed\n"},{"type":"input_text","text":"ok"}]})),
            {"run":["sh","-c",fail_next_read]},
            {"hook":"Interrupt"},
            {"wait_input":true}
        ]),
    )?;
    let entries = tool_result_history(&mut c, &session, 2);
    session_state(&mut c, &session, "ready");
    assert_eq!(entries[1]["content"]["kind"], "command", "{failures}");
    assert_ne!(entries[1]["content"]["head"], "", "{failures}");
    assert!(
        entries[1]["content"].get("interrupted").is_none(),
        "{failures}: {}",
        entries[1]
    );
    Ok(())
}

fn codex_esc_fixture() -> Result<(String, String)> {
    let fixture = fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/codex_esc/cx1-cx2.jsonl"),
    )?;
    let lines: Vec<&str> = fixture.lines().collect();
    let split = lines
        .iter()
        .rposition(|line| {
            serde_json::from_str::<Value>(line).is_ok_and(|record| {
                record["type"] == "event_msg"
                    && record["payload"]["type"] == "item_completed"
                    && record["payload"]["item"]["type"] == "CommandExecution"
            })
        })
        .expect("missing late CommandExecution line in fixture");
    Ok((
        format!("{}\n", lines[..split].join("\n")),
        format!("{}\n", lines[split..].join("\n")),
    ))
}

fn reads_at_offset(core: &HcSession, offset: u64) -> usize {
    read_positions(core)
        .into_iter()
        .filter(|&pos| pos == offset)
        .count()
}

fn wait_for_reads_to_stop(core: &HcSession, quiet: std::time::Duration) {
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(25);
    let mut last_count = read_positions(core).len();
    let mut stable_since = std::time::Instant::now();
    loop {
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(100));
        let current = read_positions(core).len();
        if current != last_count {
            last_count = current;
            stable_since = std::time::Instant::now();
        } else if stable_since.elapsed() >= quiet {
            return;
        }
        assert!(
            std::time::Instant::now() < limit,
            "transcript reads never stopped (count={last_count})"
        );
    }
}

#[test]
fn replying_manager_imports_progress_without_a_hook_and_stops_polling_when_ready() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_REPLY_POLL_MS", "80")]);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"working"}, {"hook":"UserPromptSubmit"}, {"await_file":"progress"},
            {"assistant":"Still working"}, {"await_file":"finish"}, {"hook":"Stop"}, {"wait_input":true}
        ]),
    )?;
    let replying = session_state(&mut c, &session, "replying");
    assert!(replying["replyStartedAt"].as_str().is_some());
    let initial_reads = read_positions(&core).len();
    wait_until("periodic reads after hook rechecks", || {
        read_positions(&core).len() >= initial_reads + 7
    });
    fs::write(core.root().join("progress"), "")?;
    let page = history(&mut c, &session, 1);
    assert_eq!(contents(&page), [said("manager", "Still working")]);
    assert_eq!(
        session_state(&mut c, &session, "replying")["replyStartedAt"],
        replying["replyStartedAt"]
    );
    fs::write(core.root().join("finish"), "")?;
    assert!(
        session_state(&mut c, &session, "ready")
            .get("replyStartedAt")
            .is_none()
    );
    wait_for_reads_to_stop(&core, std::time::Duration::from_millis(800));
    Ok(())
}

#[test]
fn a_codex_command_interrupted_with_esc_shows_interrupted_then_applies_late_completion()
-> Result<()> {
    let (before_completion, late_completion) = codex_esc_fixture()?;
    let before_offset = before_completion.len() as u64;

    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"await_file":"esc"},
            {"raw":before_completion},
            {"state":"idle"},
            {"await_file":"write-late-completion"},
            {"raw":late_completion},
            {"wait_input":true}
        ]),
    )?;

    session_state(&mut c, &session, "replying");
    fs::write(core.root().join("esc"), "")?;
    let before = tool_result_history(&mut c, &session, 8);
    session_state(&mut c, &session, "ready");
    let cx1: Vec<&Value> = before
        .iter()
        .filter(|entry| {
            entry["content"]["kind"] == "command"
                && matches!(
                    entry["content"]["stepId"].as_str(),
                    Some(
                        "call_f26428c5c1154054b5378b2183a2145f"
                            | "call_30fa36c5092646d2b01a48f2499db4a5"
                    )
                )
        })
        .collect();
    assert!(!cx1.is_empty(), "{before:?}");
    assert!(
        cx1.iter()
            .all(|entry| entry["content"].get("interrupted").is_none()),
        "{cx1:?}"
    );
    let cx2_before: Vec<&Value> = before
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "call_d84aec8bf90a49f0b4c741a173d125e6")
        .collect();
    assert_eq!(cx2_before.len(), 1, "{cx2_before:?}");
    assert_eq!(
        cx2_before[0]["content"]["command"],
        "sh /var/tmp/tp169b/hb.sh CX2 40"
    );
    assert_eq!(cx2_before[0]["content"]["interrupted"], true);
    assert_eq!(cx2_before[0]["content"]["head"], "");

    wait_within(
        std::time::Duration::from_secs(20),
        || json!(reads_at_offset(&core, before_offset)),
        |count| count.as_u64().unwrap_or(0) >= 6,
    );
    fs::write(core.root().join("write-late-completion"), "")?;

    let after = tool_result_history(&mut c, &session, 9);
    let cx2: Vec<&Value> = after
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "call_d84aec8bf90a49f0b4c741a173d125e6")
        .collect();
    assert_eq!(cx2.len(), 2, "{cx2:?}");
    assert_eq!(cx2[0]["turnId"], cx2[1]["turnId"]);
    assert_eq!(cx2[0]["content"]["interrupted"], true);
    assert_eq!(
        cx2[1]["content"]["command"],
        "sh /var/tmp/tp169b/hb.sh CX2 40"
    );
    assert!(cx2[1]["content"].get("interrupted").is_none());
    let head = cx2[1]["content"]["head"].as_str().unwrap();
    assert!(head.starts_with("CX2 tick 0\n"), "{head:?}");
    assert!(head.ends_with("CX2 DONE\n"), "{head:?}");

    wait_for_reads_to_stop(&core, std::time::Duration::from_millis(2200));
    Ok(())
}

#[test]
fn codex_apply_patch_interrupt_does_not_start_late_polling() -> Result<()> {
    let lines = [
        json!({
            "type":"response_item",
            "payload":{
                "type":"message",
                "role":"user",
                "content":[{"type":"input_text","text":"Edit a file"}],
                "internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}
            }
        }),
        json!({
            "type":"response_item",
            "payload":{
                "type":"custom_tool_call",
                "call_id":"patch_1",
                "name":"apply_patch",
                "input":"*** Begin Patch\n*** End Patch"
            }
        }),
        json!({
            "type":"response_item",
            "payload":{
                "type":"custom_tool_call_output",
                "call_id":"patch_1",
                "output":"aborted by user after 1.2s"
            }
        }),
        json!({
            "type":"event_msg",
            "payload":{"type":"turn_aborted","reason":"interrupted"}
        }),
    ];
    let transcript = format!(
        "{}\n",
        lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    );

    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"await_file":"esc"},
            {"raw":transcript},
            {"state":"idle"},
            {"wait_input":true}
        ]),
    )?;

    session_state(&mut c, &session, "replying");
    fs::write(core.root().join("esc"), "")?;
    let shown = tool_result_history(&mut c, &session, 2);
    session_state(&mut c, &session, "ready");
    assert_eq!(shown[1]["content"]["stepId"], "patch_1");
    assert_eq!(shown[1]["content"]["interrupted"], true);
    assert_eq!(shown[1]["content"]["head"], "");

    wait_for_reads_to_stop(&core, std::time::Duration::from_millis(2200));
    Ok(())
}

#[test]
fn codex_late_poll_stops_after_window_and_next_hook_still_applies_late_completion() -> Result<()> {
    let (before_completion, late_completion) = codex_esc_fixture()?;
    let before_offset = before_completion.len() as u64;

    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_LATE_POLL_SECS", "10")]);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"await_file":"esc"},
            {"raw":before_completion},
            {"state":"idle"},
            {"await_file":"next-hook"},
            {"raw":late_completion},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"wait_input":true}
        ]),
    )?;

    session_state(&mut c, &session, "replying");
    fs::write(core.root().join("esc"), "")?;
    let _before = tool_result_history(&mut c, &session, 8);
    session_state(&mut c, &session, "ready");

    wait_within(
        std::time::Duration::from_secs(20),
        || json!(reads_at_offset(&core, before_offset)),
        |count| count.as_u64().unwrap_or(0) >= 6,
    );
    wait_for_reads_to_stop(&core, std::time::Duration::from_millis(2800));

    fs::write(core.root().join("next-hook"), "")?;
    let after = tool_result_history(&mut c, &session, 9);
    let cx2: Vec<&Value> = after
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "call_d84aec8bf90a49f0b4c741a173d125e6")
        .collect();
    assert_eq!(cx2.len(), 2, "{cx2:?}");
    assert_eq!(cx2[0]["turnId"], cx2[1]["turnId"]);
    assert_eq!(cx2[0]["content"]["interrupted"], true);
    assert!(cx2[1]["content"].get("interrupted").is_none());
    assert!(
        cx2[1]["content"]["head"]
            .as_str()
            .unwrap()
            .ends_with("CX2 DONE\n")
    );
    Ok(())
}

fn jsonl_lines(records: &[Value]) -> String {
    format!(
        "{}\n",
        records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    )
}

#[test]
fn codex_esc_keeps_earlier_turn_background_command_and_interrupts_only_current_turn() -> Result<()>
{
    let turn1 = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Background first round"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"bg_1","name":"exec","input":"text(await tools.exec_command({cmd:\"make bg\"}))"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"bg_1","output":"Script running with cell ID 1\n{\"session_id\":1001}"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Running in the background"}]}}),
    ]);
    let turn2_esc = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-2"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Press Esc in round two"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"cur_2","name":"exec","input":"text(await tools.exec_command({cmd:\"make cur\"}))"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"cur_2","output":"Script running with cell ID 2\n{\"session_id\":1002}"}}),
        json!({"type":"event_msg","payload":{"type":"turn_aborted","turn_id":"turn-2","reason":"interrupted"}}),
    ]);
    let late_results = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"turn-2","item":{"type":"CommandExecution","process_id":"1002","command":["/bin/bash","-lc","make cur"],"aggregated_output":"CUR DONE\n"}}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"turn-1","item":{"type":"CommandExecution","process_id":"1001","command":["/bin/bash","-lc","make bg"],"aggregated_output":"BG DONE\n"}}}),
    ]);

    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"raw":turn1},
            {"hook":"Stop","fields":{"last_assistant_message":"Running in the background"}},
            {"state":"idle"},
            {"await_file":"turn2-esc"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"raw":turn2_esc},
            {"hook":"Interrupt"},
            {"state":"idle"},
            {"await_file":"write-late"},
            {"raw":late_results},
            {"wait_input":true}
        ]),
    )?;

    let _t1 = tool_result_history(&mut c, &session, 3);
    session_state(&mut c, &session, "ready");
    fs::write(core.root().join("turn2-esc"), "")?;
    let after_esc = tool_result_history(&mut c, &session, 6);
    session_state(&mut c, &session, "ready");
    let bg_before: Vec<&Value> = after_esc
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "bg_1")
        .collect();
    assert_eq!(bg_before.len(), 1, "{bg_before:?}");
    assert!(bg_before[0]["content"].get("interrupted").is_none());

    let cur_before: Vec<&Value> = after_esc
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "cur_2")
        .collect();
    assert_eq!(cur_before.len(), 2, "{cur_before:?}");
    assert_eq!(cur_before[1]["content"]["interrupted"], true);

    fs::write(core.root().join("write-late"), "")?;
    let after_late = tool_result_history(&mut c, &session, 8);
    let bg_after: Vec<&Value> = after_late
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "bg_1")
        .collect();
    assert_eq!(bg_after.len(), 2, "{bg_after:?}");
    assert_eq!(bg_after[0]["turnId"], bg_after[1]["turnId"]);
    assert!(bg_after[0]["content"].get("interrupted").is_none());
    assert!(bg_after[1]["content"].get("interrupted").is_none());
    assert_eq!(bg_after[1]["content"]["head"], "BG DONE\n");

    let cur_after: Vec<&Value> = after_late
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "cur_2")
        .collect();
    assert_eq!(cur_after.len(), 3, "{cur_after:?}");
    assert_eq!(cur_after[0]["turnId"], cur_after[2]["turnId"]);
    assert_eq!(cur_after[2]["content"]["head"], "CUR DONE\n");
    assert!(cur_after[2]["content"].get("interrupted").is_none());

    wait_for_reads_to_stop(&core, std::time::Duration::from_millis(2200));
    Ok(())
}

#[test]
fn codex_stop_written_during_transcript_read_before_osc_idle_keeps_background_command() -> Result<()>
{
    let turn1 = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Background first round"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"bg_1","name":"exec","input":"text(await tools.exec_command({cmd:\"make bg\"}))"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"bg_1","output":"Script running with cell ID 1\n{\"session_id\":1001}"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Running in the background"}]}}),
    ]);
    let turn2_esc = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-2"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Press Esc in round two"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"cur_2","name":"exec","input":"text(await tools.exec_command({cmd:\"make cur\"}))"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"cur_2","output":"Script running with cell ID 2\n{\"session_id\":1002}"}}),
        json!({"type":"event_msg","payload":{"type":"turn_aborted","turn_id":"turn-2","reason":"interrupted"}}),
    ]);
    let late_results = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"turn-2","item":{"type":"CommandExecution","process_id":"1002","command":["/bin/bash","-lc","make cur"],"aggregated_output":"CUR DONE\n"}}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"turn-1","item":{"type":"CommandExecution","process_id":"1001","command":["/bin/bash","-lc","make bg"],"aggregated_output":"BG DONE\n"}}}),
    ]);

    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"state":"working"},
            {"await_file":"start-turn1"},
            {"hook":"UserPromptSubmit"},
            {"raw":turn1},
            {"hook":"Stop","fields":{"last_assistant_message":"Running in the background"}},
            {"state":"idle"},
            {"await_file":"turn2-esc"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"raw":turn2_esc},
            {"hook":"Interrupt"},
            {"state":"idle"},
            {"await_file":"write-late"},
            {"raw":late_results},
            {"wait_input":true}
        ]),
    )?;
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["kind"] == "working",
    );
    wait_for_reads_to_stop(&core, std::time::Duration::from_millis(1500));
    fs::write(core.root().join("transcript-delay"), "0.3")?;
    fs::write(core.root().join("start-turn1"), "")?;
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["kind"] == "idle",
    );
    let _ = fs::remove_file(core.root().join("transcript-delay"));

    let t1 = tool_result_history(&mut c, &session, 3);
    session_state(&mut c, &session, "ready");
    let bg_t1: Vec<&Value> = t1
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "bg_1")
        .collect();
    assert_eq!(bg_t1.len(), 1, "{bg_t1:?}");
    assert!(bg_t1[0]["content"].get("interrupted").is_none());

    fs::write(core.root().join("turn2-esc"), "")?;
    let after_esc = tool_result_history(&mut c, &session, 6);
    session_state(&mut c, &session, "ready");
    let bg_before: Vec<&Value> = after_esc
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "bg_1")
        .collect();
    assert_eq!(bg_before.len(), 1, "{bg_before:?}");
    assert!(bg_before[0]["content"].get("interrupted").is_none());

    let cur_before: Vec<&Value> = after_esc
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "cur_2")
        .collect();
    assert_eq!(cur_before.len(), 2, "{cur_before:?}");
    assert_eq!(cur_before[1]["content"]["interrupted"], true);

    fs::write(core.root().join("write-late"), "")?;
    let after_late = tool_result_history(&mut c, &session, 8);
    let bg_after: Vec<&Value> = after_late
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "bg_1")
        .collect();
    assert_eq!(bg_after.len(), 2, "{bg_after:?}");
    assert_eq!(bg_after[1]["content"]["head"], "BG DONE\n");
    assert!(bg_after[1]["content"].get("interrupted").is_none());

    let cur_after: Vec<&Value> = after_late
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "cur_2")
        .collect();
    assert_eq!(cur_after.len(), 3, "{cur_after:?}");
    assert_eq!(cur_after[2]["content"]["head"], "CUR DONE\n");
    assert!(cur_after[2]["content"].get("interrupted").is_none());

    wait_for_reads_to_stop(&core, std::time::Duration::from_millis(2200));
    Ok(())
}

#[test]
fn codex_osc_idle_before_stop_hook_keeps_background_command_and_bare_esc_still_interrupts()
-> Result<()> {
    let turn1 = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Background first round"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"bg_1","name":"exec","input":"text(await tools.exec_command({cmd:\"make bg\"}))"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"bg_1","output":"Script running with cell ID 1\n{\"session_id\":1001}"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Running in the background"}]}}),
    ]);
    let turn2_running = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-2"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Bare Esc in round two"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"cur_2","name":"exec","input":"text(await tools.exec_command({cmd:\"make cur\"}))"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"cur_2","output":"Script running with cell ID 2\n{\"session_id\":1002}"}}),
    ]);
    let late_results = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"turn-2","item":{"type":"CommandExecution","process_id":"1002","command":["/bin/bash","-lc","make cur"],"aggregated_output":"CUR DONE\n"}}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"turn-1","item":{"type":"CommandExecution","process_id":"1001","command":["/bin/bash","-lc","make bg"],"aggregated_output":"BG DONE\n"}}}),
    ]);

    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"raw":turn1},
            {"await_file":"emit-idle"},
            {"state":"idle"},
            {"await_file":"send-stop"},
            {"hook":"Stop","fields":{"last_assistant_message":"Running in the background"}},
            {"await_file":"turn2-esc"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"raw":turn2_running},
            {"await_file":"emit-turn2-idle"},
            {"state":"idle"},
            {"await_file":"write-late"},
            {"raw":late_results},
            {"wait_input":true}
        ]),
    )?;

    let _t1_open = tool_result_history(&mut c, &session, 3);
    session_state(&mut c, &session, "replying");
    fs::write(core.root().join("emit-idle"), "")?;
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["kind"] == "idle",
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(120));
    fs::write(core.root().join("send-stop"), "")?;

    session_state(&mut c, &session, "ready");
    let t1_done = tool_result_history(&mut c, &session, 3);
    let bg_t1: Vec<&Value> = t1_done
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "bg_1")
        .collect();
    assert_eq!(bg_t1.len(), 1, "{bg_t1:?}");
    assert!(bg_t1[0]["content"].get("interrupted").is_none());

    fs::write(core.root().join("turn2-esc"), "")?;
    let _t2_open = tool_result_history(&mut c, &session, 5);
    session_state(&mut c, &session, "replying");
    fs::write(core.root().join("emit-turn2-idle"), "")?;

    let after_esc = tool_result_history(&mut c, &session, 6);
    session_state(&mut c, &session, "ready");
    let bg_before: Vec<&Value> = after_esc
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "bg_1")
        .collect();
    assert_eq!(bg_before.len(), 1, "{bg_before:?}");
    assert!(bg_before[0]["content"].get("interrupted").is_none());

    let cur_before: Vec<&Value> = after_esc
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "cur_2")
        .collect();
    assert_eq!(cur_before.len(), 2, "{cur_before:?}");
    assert_eq!(cur_before[1]["content"]["interrupted"], true);

    fs::write(core.root().join("write-late"), "")?;
    let after_late = tool_result_history(&mut c, &session, 8);
    let bg_after: Vec<&Value> = after_late
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "bg_1")
        .collect();
    assert_eq!(bg_after.len(), 2, "{bg_after:?}");
    assert_eq!(bg_after[0]["turnId"], bg_after[1]["turnId"]);
    assert!(bg_after[0]["content"].get("interrupted").is_none());
    assert!(bg_after[1]["content"].get("interrupted").is_none());
    assert_eq!(bg_after[1]["content"]["head"], "BG DONE\n");

    let cur_after: Vec<&Value> = after_late
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "cur_2")
        .collect();
    assert_eq!(cur_after.len(), 3, "{cur_after:?}");
    assert_eq!(cur_after[0]["turnId"], cur_after[2]["turnId"]);
    assert_eq!(cur_after[2]["content"]["head"], "CUR DONE\n");
    assert!(cur_after[2]["content"].get("interrupted").is_none());

    wait_for_reads_to_stop(&core, std::time::Duration::from_millis(2200));
    Ok(())
}

#[test]
fn codex_unanswered_interrupted_command_is_pruned_after_retention_and_on_manager_exit() -> Result<()>
{
    let interrupted_count = |core: &HcSession, session_id: &str| -> i64 {
        let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3")).unwrap();
        db.query_row(
            "SELECT COUNT(*) FROM transcript_tools WHERE session=? AND kind='interrupted'",
            [session_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    let make_interrupt_transcript = |text: &str, call_id: &str, cmd: &str| -> String {
        jsonl_lines(&[
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":call_id,"name":"exec","input":format!("text(await tools.exec_command({{cmd:\"{cmd}\"}}))")}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":call_id,"output":"aborted by user after 1.5s"}}),
            json!({"type":"event_msg","payload":{"type":"turn_aborted","reason":"interrupted"}}),
        ])
    };

    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control_with(
        &core,
        &[
            ("TROUPE_LATE_POLL_SECS", "2"),
            ("TROUPE_INTERRUPTED_RETENTION_SECS", "4"),
        ],
    );
    let first =
        make_interrupt_transcript("Run a command that never returns", "dead_1", "sleep 999");
    let followup = format!(
        "{}\n{}\n",
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Continue next round"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}})
    );
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"await_file":"esc"},
            {"raw":first},
            {"state":"idle"},
            {"await_file":"next-turn"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"raw":followup},
            {"hook":"Stop","fields":{"last_assistant_message":"OK"}},
            {"state":"idle"},
            {"wait_input":true}
        ]),
    )?;
    let session_id = session["id"].as_str().unwrap().to_owned();
    session_state(&mut c, &session, "replying");
    fs::write(core.root().join("esc"), "")?;
    let _before = tool_result_history(&mut c, &session, 2);
    session_state(&mut c, &session, "ready");
    assert_eq!(interrupted_count(&core, &session_id), 1);

    wait_for_reads_to_stop(&core, std::time::Duration::from_millis(2800));
    fs::write(core.root().join("next-turn"), "")?;
    let _after = tool_result_history(&mut c, &session, 4);
    session_state(&mut c, &session, "ready");
    wait_within(
        std::time::Duration::from_secs(20),
        || json!(interrupted_count(&core, &session_id)),
        |count| count == &json!(0),
    );

    let core2 = HcSession::start()?;
    install(&core2)?;
    let (_server2, mut c2) = control_with(
        &core2,
        &[
            ("TROUPE_LATE_POLL_SECS", "120"),
            ("TROUPE_INTERRUPTED_RETENTION_SECS", "3600"),
        ],
    );
    let second = make_interrupt_transcript("Interrupt before exit", "dead_2", "sleep 888");
    let session2 = cli_manager(
        &core2,
        &mut c2,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"raw":second},
            {"hook":"Interrupt"},
            {"state":"idle"},
            {"await_file":"end-session"},
            {"exit":0}
        ]),
    )?;
    let session2_id = session2["id"].as_str().unwrap().to_owned();
    let _before2 = tool_result_history(&mut c2, &session2, 2);
    session_state(&mut c2, &session2, "ready");
    assert_eq!(interrupted_count(&core2, &session2_id), 1);

    fs::write(core2.root().join("end-session"), "")?;
    wait_within(
        std::time::Duration::from_secs(20),
        || json!(interrupted_count(&core2, &session2_id)),
        |count| count == &json!(0),
    );
    Ok(())
}

fn codex_esc_before_next_prompt_entries(
    failures: u32,
    interrupt_hook: bool,
) -> Result<(Vec<Value>, usize)> {
    let turn1 = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-1"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Round one"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"First reply"}]}}),
    ]);
    let turn2 = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-2"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Press Esc in round two"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"cur_2","name":"exec","input":"text(await tools.exec_command({cmd:\"make cur\"}))"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"cur_2","output":"Script running with cell ID 2\n{\"session_id\":1002}"}}),
    ]);
    let aborted = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"turn_aborted","turn_id":"turn-2","reason":"interrupted"}}),
    ]);
    let turn3 = jsonl_lines(&[
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-3"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Round three"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Third reply"}]}}),
    ]);
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_REPLY_POLL_MS", "60000")]);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"raw":turn1},
            {"hook":"Stop","fields":{"last_assistant_message":"First reply"}},
            {"state":"idle"},
            {"await_file":"turn2"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"raw":turn2},
            {"await_file":"esc"},
            {"raw":aborted},
            (if interrupt_hook { json!({"hook":"Interrupt"}) } else { json!({"state":"working"}) }),
            {"hook":"UserPromptSubmit"},
            {"raw":turn3},
            {"hook":"Stop","fields":{"last_assistant_message":"Third reply"}},
            {"state":"idle"},
            {"wait_input":true}
        ]),
    )?;
    let _t1 = tool_result_history(&mut c, &session, 2);
    session_state(&mut c, &session, "ready");
    fs::write(core.root().join("turn2"), "")?;
    let _t2 = tool_result_history(&mut c, &session, 4);
    wait_for_reads_to_stop(&core, std::time::Duration::from_millis(1500));
    if failures > 0 {
        fs::write(
            core.root().join("transcript-failures"),
            failures.to_string(),
        )?;
    }
    fs::write(core.root().join("esc"), "")?;
    let page = wait_within(
        std::time::Duration::from_secs(30),
        || {
            call(
                &mut c,
                "conversation.read",
                json!({"sessionId":session["id"],"limit":50}),
            )
        },
        |page| {
            page["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["content"]["text"] == "Third reply")
        },
    );
    session_state(&mut c, &session, "ready");
    let failed = fs::read_to_string(core.root().join("failed-read-times"))
        .map(|text| text.lines().count())
        .unwrap_or(0);
    Ok((page["entries"].as_array().unwrap().clone(), failed))
}

#[test]
fn codex_esc_read_failure_before_next_prompt_still_marks_interrupted() -> Result<()> {
    let (entries, failed) = codex_esc_before_next_prompt_entries(1, true)?;
    assert_eq!(failed, 1);
    let cur: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "cur_2")
        .collect();
    assert_eq!(cur.len(), 3, "{cur:?}");
    assert_eq!(cur[0]["content"]["running"], true);
    assert_eq!(cur[2]["content"]["interrupted"], true);
    Ok(())
}

#[test]
fn codex_esc_without_interrupt_hook_before_next_prompt_still_marks_interrupted() -> Result<()> {
    let (entries, failed) = codex_esc_before_next_prompt_entries(0, false)?;
    assert_eq!(failed, 0);
    let cur: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["content"]["stepId"] == "cur_2")
        .collect();
    assert_eq!(cur.len(), 3, "{cur:?}");
    assert_eq!(cur[0]["content"]["running"], true);
    assert_eq!(cur[2]["content"]["interrupted"], true);
    Ok(())
}

fn assert_manager_stop_finishes_foreground_commands(archive: bool) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"run":["sh","-c","echo $PPID > \"$HOME/stop-test-manager.pid\""]},
            {"state":"idle"}, {"hook":"SessionStart"}, {"state":"working"},
            {"user":"Run the commands"}, {"hook":"UserPromptSubmit"},
            bash("finished", "pwd"), bash_output("finished","/workspace"),
            bash("foreground-a", "make check"), bash("foreground-b", "cargo test"),
            {"hook":"PreToolUse"}, {"wait_input":true}
        ]),
    )?;
    let initial = history_until(&mut c, &session, |entries| {
        entries.iter().any(|entry| {
            entry["content"]["stepId"] == "foreground-b" && entry["content"]["running"] == true
        })
    });
    let replying = session_state(&mut c, &session, "replying");
    assert!(replying["replyStartedAt"].is_string());
    if archive {
        let archived = call(&mut c, "session.archive", json!({"id":session["id"]}));
        assert_eq!(archived["phase"], "archived");
    } else {
        let pid = fs::read_to_string(core.root().join("stop-test-manager.pid"))?;
        let killed = Command::new("kill").args(["-KILL", pid.trim()]).output()?;
        assert!(
            killed.status.success(),
            "{}",
            String::from_utf8_lossy(&killed.stderr)
        );
    }
    let stopped = session_state(&mut c, &session, "stopped");
    assert!(stopped["replyStartedAt"].is_null());
    assert!(stopped["managerTerminal"].is_null());
    let page = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":50}),
    );
    let mut last = std::collections::BTreeMap::new();
    for entry in page["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["content"]["kind"] == "command")
    {
        last.insert(entry["content"]["stepId"].as_str().unwrap(), entry);
    }
    assert_eq!(last.len(), 3);
    for (step_id, entry) in last {
        let content = &entry["content"];
        assert!(
            content["running"] != true
                && content["finishedAt"]
                    .as_str()
                    .is_some_and(|at| !at.is_empty()),
            "Command still running after Session shutdown or archival (stepId={step_id}). Settle in-flight tools during shutdown."
        );
        let first = initial
            .iter()
            .find(|e| e["content"]["stepId"] == step_id)
            .unwrap();
        assert_eq!(entry["turnId"], first["turnId"]);
        for field in ["toolName", "toolKind", "startedAt", "target"] {
            assert_eq!(
                content[field], first["content"][field],
                "{step_id}: {field}"
            );
        }
        assert_eq!(content["interrupted"] == true, step_id != "finished");
        assert_ne!(content["failed"], true);
    }
    Ok(())
}

#[test]
fn killing_a_manager_finishes_all_running_commands() -> Result<()> {
    assert_manager_stop_finishes_foreground_commands(false)
}

#[test]
fn archiving_a_draft_finishes_all_running_commands() -> Result<()> {
    assert_manager_stop_finishes_foreground_commands(true)
}

#[test]
fn codex_draft_session_archive_clears_interrupted_rows() -> Result<()> {
    let interrupted_count = |core: &HcSession, session_id: &str| -> i64 {
        let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3")).unwrap();
        db.query_row(
            "SELECT COUNT(*) FROM transcript_tools WHERE session=? AND kind='interrupted'",
            [session_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    let first = jsonl_lines(&[
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Interrupt before archival"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"draft_dead","name":"exec","input":"text(await tools.exec_command({cmd:\"sleep 999\"}))"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"draft_dead","output":"aborted by user after 1.5s"}}),
        json!({"type":"event_msg","payload":{"type":"turn_aborted","reason":"interrupted"}}),
    ]);
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (_server, mut c) = control_with(
        &core,
        &[
            ("TROUPE_LATE_POLL_SECS", "120"),
            ("TROUPE_INTERRUPTED_RETENTION_SECS", "3600"),
        ],
    );
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"state":"working"},
            {"hook":"UserPromptSubmit"},
            {"await_file":"esc"},
            {"raw":first},
            {"state":"idle"},
            {"wait_input":true}
        ]),
    )?;
    let session_id = session["id"].as_str().unwrap().to_owned();
    session_state(&mut c, &session, "replying");
    fs::write(core.root().join("esc"), "")?;
    let _before = tool_result_history(&mut c, &session, 2);
    session_state(&mut c, &session, "ready");
    assert_eq!(interrupted_count(&core, &session_id), 1);

    let archived = call(&mut c, "session.archive", json!({"id":session["id"]}));
    assert_eq!(archived["phase"], "archived");
    assert_eq!(interrupted_count(&core, &session_id), 0);
    Ok(())
}

#[test]
fn a_claude_command_stopped_with_esc_shows_as_interrupted() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},
            {"user":"First sentence"},
            {"hook":"UserPromptSubmit"},
            {"record":{"type":"assistant","message":{"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"sleep 100"}}]}}},
            {"record":{"type":"user","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_1","content":""}]}}},
            {"record":{"type":"attachment"}},
            {"record":{"type":"user","message":{"role":"user","content":[
                {"type":"text","text":"[Request interrupted by user for tool use]"}]}}},
            {"user":"Second sentence"},
            {"hook":"UserPromptSubmit"},
            {"wait_input":true}
        ]),
    )?;
    let entries = tool_result_history(&mut c, &session, 4);
    assert_eq!(
        contents(&entries),
        vec![
            said("user", "First sentence"),
            json!({"kind":"command","stepId":"toolu_1","command":"sleep 100","toolName":"Bash","toolKind":"command","target":"sleep 100",
                "head":"","tail":null,"truncated":false,"omittedBytes":0}),
            json!({"kind":"command","stepId":"toolu_1","command":"sleep 100","toolName":"Bash","toolKind":"command","target":"sleep 100",
                "head":"","tail":null,"truncated":false,"omittedBytes":0,"interrupted":true}),
            said("user", "Second sentence"),
        ]
    );
    Ok(())
}

fn claude_reject_steps() -> Value {
    json!([
        {"state":"idle"},
        {"user":"Run this with Bash: touch /var/tmp/tp169b/deny-test.txt"},
        {"hook":"UserPromptSubmit"},
        {"state":"working"},
        {"record":{"type":"assistant","uuid":"239cbffc-bc74-490b-bbbc-3f5bdf4a90e4","isSidechain":false,"message":{"role":"assistant","content":[
            {"type":"tool_use","id":"toolu_012PCvHmpsuye3rTR6o1M7se","name":"Bash","input":{"command":"touch /var/tmp/tp169b/deny-test.txt","description":"Create an empty test file"}}]}}},
        {"hook":"PermissionRequest"},
        {"await_file":"block"},
        {"state":"blocked","kind":"permission","msg":"approve Bash: touch /var/tmp/tp169b/deny-test.txt"},
        {"await_file":"reject"},
        {"state":"idle"},
        {"await_file":"write-denial"},
        {"record":{"type":"user","uuid":"b033b011-12af-4661-b2f4-ce4b2dfabab9","parentUuid":"239cbffc-bc74-490b-bbbc-3f5bdf4a90e4","isSidechain":false,"toolUseResult":"User rejected tool use","toolDenialKind":"user-rejected","toolDenialBeforeRun":true,"sourceToolAssistantUUID":"239cbffc-bc74-490b-bbbc-3f5bdf4a90e4","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"toolu_012PCvHmpsuye3rTR6o1M7se","content":"The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.","is_error":true}]}}},
        {"record":{"type":"user","uuid":"86c20c70-fbf0-4cde-bd23-69d488d0a97b","parentUuid":"b033b011-12af-4661-b2f4-ce4b2dfabab9","isSidechain":false,"rowSource":"harness","message":{"role":"user","content":[
            {"type":"text","text":"[Request interrupted by user for tool use]"}]}}},
        {"wait_input":true}
    ])
}

fn start_claude_reject_fixture() -> Result<(HcSession, support::Process, Client, Value)> {
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let session = claude_manager(&core, &mut c, claude_reject_steps())?;
    tool_result_history(&mut c, &session, 2);
    fs::write(core.root().join("block"), "")?;
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["reason"] == "permission",
    );
    Ok((core, server, c, session))
}

fn expected_denied_command() -> Value {
    json!({
        "kind":"command",
        "stepId":"toolu_012PCvHmpsuye3rTR6o1M7se",
        "command":"touch /var/tmp/tp169b/deny-test.txt",
        "toolName":"Bash","toolKind":"command","target":"touch /var/tmp/tp169b/deny-test.txt","failed":true,
        "head":"",
        "tail":null,
        "truncated":false,
        "omittedBytes":0,
        "notExecuted":true
    })
}

#[test]
fn a_claude_denied_command_flushed_after_osc_idle_shows_as_not_executed() -> Result<()> {
    let (core, _server, mut c, session) = start_claude_reject_fixture()?;
    fs::write(core.root().join("reject"), "")?;
    wait_within(
        HOOK_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["kind"] == "idle",
    );
    fs::write(core.root().join("write-denial"), "")?;
    session_state(&mut c, &session, "ready");
    let entries = tool_result_history(&mut c, &session, 3);
    let commands: Vec<Value> = contents(&entries)
        .into_iter()
        .filter(|entry| entry["kind"] == "command")
        .collect();
    assert_eq!(commands, vec![expected_denied_command()]);
    assert!(
        contents(&entries)
            .iter()
            .all(|entry| entry["text"] != "[Request interrupted by user for tool use]")
    );
    Ok(())
}

#[test]
fn a_claude_denied_command_flushed_after_osc_timeout_replaces_interrupted() -> Result<()> {
    let (core, _server, mut c, session) = start_claude_reject_fixture()?;
    fs::write(core.root().join("reject"), "")?;
    session_state(&mut c, &session, "ready");
    let premature = tool_result_history(&mut c, &session, 3);
    assert_eq!(premature[2]["content"]["interrupted"], true);
    fs::write(core.root().join("write-denial"), "")?;
    let entries = tool_result_history(&mut c, &session, 4);
    let commands: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["content"]["kind"] == "command")
        .collect();
    assert_eq!(commands.len(), 2, "{entries:?}");
    assert_eq!(commands[0]["turnId"], commands[1]["turnId"]);
    assert_eq!(commands[1]["content"], expected_denied_command());
    assert!(
        entries
            .iter()
            .all(|entry| entry["content"]["text"] != "[Request interrupted by user for tool use]")
    );
    Ok(())
}

#[test]
fn a_claude_command_without_output_or_that_fails_shows_right_away() -> Result<()> {
    for (output, error) in [("", false), ("Exit code 1", true)] {
        let (seen, _) = turn_timeline(
            "claude",
            vec![
                json!({"user":TYPED}),
                json!({"hook":"UserPromptSubmit"}),
                json!({"record":{"type":"assistant","message":{"role":"assistant","content":[
                    {"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"mkdir out"}}]}}}),
                json!({"hook":"PreToolUse"}),
                json!({"await_file":"seen-running-command"}),
                json!({"record":{"type":"user","message":{"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"toolu_1","content":output,"is_error":error}]}}}),
                json!({"await_file":"seen-command"}),
                json!({"assistant":"Done"}),
                stop_with("Done"),
            ],
        )?;
        let at = |kind: &str| {
            seen.iter()
                .find(|(_, seen)| seen[0] == kind)
                .map(|(at, _)| *at)
                .unwrap()
        };
        let updates: Vec<_> = seen
            .iter()
            .filter(|(_, event)| matches!(event[0].as_str(), Some("running-command" | "command")))
            .map(|(_, event)| event.clone())
            .collect();
        assert_eq!(
            updates,
            [
                json!(["running-command", "toolu_1", false]),
                json!(["command", "toolu_1", error])
            ]
        );
        assert!(
            at("command") < at("manager"),
            "{output:?}: command at {:.2}s, reply at {:.2}s",
            at("command"),
            at("manager")
        );
    }
    Ok(())
}

fn sent_text_leaves_no_marker(cli: &str, start: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let typed = "Check build";
    let session = cli_manager(
        &core,
        &mut c,
        cli,
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"wait_input":true},
            {"state":"working"},
            {"user":typed},
            {"hook":start},
            {"await_file":"go"},
            {"assistant":"Build passed"},
            {"hook":"Stop"},
            {"wait_input":true}
        ]),
    )?;
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":session["id"],"text":typed}),
    );
    session_state(&mut c, &session, "replying");
    fs::write(core.root().join("go"), "")?;
    session_state(&mut c, &session, "ready");
    let entries = history(&mut c, &session, 2);
    assert_eq!(
        contents(&entries),
        vec![said("user", typed), said("manager", "Build passed")]
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let markers: u32 = db.query_row(
        "SELECT count(*) FROM manager_input_markers WHERE session=?",
        [session["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(markers, 0);
    Ok(())
}

#[test]
fn a_codex_run_leaves_no_input_marker() -> Result<()> {
    sent_text_leaves_no_marker("codex", "UserPromptSubmit")
}

#[test]
fn an_agy_run_leaves_no_input_marker() -> Result<()> {
    sent_text_leaves_no_marker("agy", "PreInvocation")
}

fn send_with_delayed_ack(
    core: &HcSession,
    c: &mut Client,
    session: &Value,
    typed: &str,
    client_id: &str,
    before_wait: impl FnOnce() -> Result<()>,
    reply_ready: impl Fn(&Value) -> bool,
) -> Result<Vec<Value>> {
    let data = core.root().join("data");
    let session_id = session["id"].clone();
    let text = typed.to_owned();
    let id = client_id.to_owned();
    let sender = std::thread::spawn(move || {
        let mut client = Client::connect(&data);
        client.handshake(&id, None);
        client.rpc(
            "conversation.send",
            json!({"sessionId":session_id,"text":text}),
        )
    });
    wait_for(
        || json!(core.root().join("proxy.sock.trace").is_file()),
        |v| v == true,
    );
    before_wait()?;
    wait_within(
        HOOK_TIMEOUT,
        || {
            call(
                c,
                "conversation.read",
                json!({"sessionId":session["id"],"limit":50}),
            )
        },
        |page| page["entries"].as_array().unwrap().iter().any(&reply_ready),
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let sent = sender.join().unwrap();
    assert_eq!(sent.get("error"), None, "{sent}");
    assert_eq!(sent["result"], Value::Null, "{sent}");
    Ok(call(
        c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":50}),
    )["entries"]
        .as_array()
        .unwrap()
        .clone())
}

fn delayed_send_ack_keeps_user_before_reply(cli: &str, start: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-input-ack");
    let typed = "Check build";
    let session = cli_manager(
        &core,
        &mut c,
        cli,
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"wait_input":true},
            {"state":"working"},
            {"user":typed},
            {"hook":start},
            {"assistant":"Build passed"},
            {"hook":"Stop"},
            {"wait_input":true}
        ]),
    )?;
    assert!(session["managerTerminal"].is_object(), "{session}");
    let mut observer = Client::connect(&core.root().join("data"));
    observer.handshake("order-observer", None);
    call(&mut observer, "events.resume", json!({}));
    let entries = send_with_delayed_ack(
        &core,
        &mut c,
        &session,
        typed,
        "order-sender",
        || Ok(()),
        |entry| entry["content"]["kind"] == "manager",
    )?;
    assert_eq!(
        contents(&entries),
        vec![said("user", typed), said("manager", "Build passed")],
        "{entries:?}"
    );
    assert_eq!(entries[0]["turnId"], entries[1]["turnId"], "{entries:?}");
    let mut pushed = Vec::new();
    while pushed.len() < 2 {
        let event =
            observer.receive_with_timeout(HOOK_TIMEOUT)["params"]["record"]["event"].clone();
        if event["kind"] == "conversationAppended" {
            pushed.push(event["entry"].clone());
        }
    }
    assert_eq!(pushed, entries);
    Ok(())
}

#[test]
fn codex_user_message_precedes_reply_when_hc_send_ack_is_delayed() -> Result<()> {
    delayed_send_ack_keeps_user_before_reply("codex", "UserPromptSubmit")
}

#[test]
fn agy_user_message_precedes_reply_when_hc_send_ack_is_delayed() -> Result<()> {
    delayed_send_ack_keeps_user_before_reply("agy", "PreInvocation")
}

#[test]
fn claude_user_message_precedes_reply_when_hc_send_ack_is_delayed() -> Result<()> {
    delayed_send_ack_keeps_user_before_reply("claude", "UserPromptSubmit")
}

#[test]
fn repeated_user_message_keeps_turn_order_when_second_hc_ack_is_delayed() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("proxy.sock.release"), "")?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-input-ack");
    let typed = "Continue";
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"wait_input":true},
            {"state":"working"},
            {"await_file":"go-1"},
            {"user":typed},
            {"hook":"UserPromptSubmit"},
            {"assistant":"Round one complete"},
            {"hook":"Stop"},
            {"wait_input":true},
            {"user":typed},
            {"hook":"UserPromptSubmit"},
            {"assistant":"Round two complete"},
            {"hook":"Stop"},
            {"wait_input":true}
        ]),
    )?;
    assert!(session["managerTerminal"].is_object(), "{session}");
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":session["id"],"text":typed}),
    );
    fs::remove_file(core.root().join("proxy.sock.release"))?;
    let _ = fs::remove_file(core.root().join("proxy.sock.trace"));
    let entries = send_with_delayed_ack(
        &core,
        &mut c,
        &session,
        typed,
        "second-sender",
        || {
            fs::write(core.root().join("go-1"), "")?;
            Ok(())
        },
        |entry| entry["content"]["text"] == "Round two complete",
    )?;
    assert_eq!(
        contents(&entries),
        vec![
            said("user", typed),
            said("manager", "Round one complete"),
            said("user", typed),
            said("manager", "Round two complete"),
        ],
        "{entries:?}"
    );
    assert_eq!(entries[0]["turnId"], entries[1]["turnId"], "{entries:?}");
    assert_eq!(entries[2]["turnId"], entries[3]["turnId"], "{entries:?}");
    assert_ne!(entries[0]["turnId"], entries[2]["turnId"], "{entries:?}");
    Ok(())
}

#[test]
fn agy_background_interrupted_and_compacted_steps_reach_the_flow() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let task = "95f11c0c-a573-471f-bec0-7f578b0f58cf/task-4";
    let session = cli_manager(
        &core,
        &mut c,
        "agy",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart"},
            {"user":"Run sleep 15; echo TP25-DONE"},
            {"hook":"PreInvocation"},
            agy_step(json!({"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE",
                "tool_calls":[{"name":"run_command","args":{"CommandLine":"sleep 15; echo TP25-DONE","WaitMsBeforeAsync":10000}}]})),
            agy_step(json!({"step_index":4,"source":"MODEL","type":"GENERIC","status":"RUNNING",
                "content":format!("Created At: 2026-11-27T10:53:34+08:00\nTool is running as a background task with task id: {task}\nTask Description: sleep 15; echo TP25-DONE\n DO NOTHING ELSE.")})),
            {"assistant":"Running command, waiting for completion..."},
            {"hook":"Stop"},
            agy_step(json!({"step_index":6,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE",
                "content":format!("The following is a <SYSTEM_MESSAGE> not actually sent by the user.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-11-27T02:53:50Z sender={task} priority=MESSAGE_PRIORITY_HIGH content=Task id \"{task}\" finished with result:\nCommand exited with code 0.\n\nCommand output:\nTP25-DONE\r\n\nLog: file:///tmp/task-4.log\n</SYSTEM_MESSAGE>")})),
            {"assistant":"ok"},
            {"user":"Run touch b.txt"},
            {"hook":"PreInvocation"},
            agy_step(json!({"step_index":27,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE",
                "tool_calls":[{"name":"run_command","args":{"CommandLine":"touch b.txt","WaitMsBeforeAsync":5000}}]})),
            {"user":"/compact"},
            {"hook":"PreInvocation"},
            agy_step(json!({"step_index":7,"source":"SYSTEM","type":"CHECKPOINT","status":"DONE",
                "content":"# Resuming from a compaction\n\nYou are continuing work on the task described above."})),
            {"assistant":"done"},
            {"hook":"Stop"},
            {"wait_input":true}
        ]),
    )?;
    let entries = tool_result_history(&mut c, &session, 10);
    assert_eq!(
        contents(&entries),
        vec![
            said("user", "Run sleep 15; echo TP25-DONE"),
            json!({"kind":"command","stepId":entries[3]["content"]["stepId"],"command":"sleep 15; echo TP25-DONE","toolName":"run_command","toolKind":"command","target":"sleep 15; echo TP25-DONE",
                "head":"","tail":null,"truncated":false,"omittedBytes":0,"background":true}),
            said("manager", "Running command, waiting for completion..."),
            json!({"kind":"command","stepId":entries[3]["content"]["stepId"],"command":"sleep 15; echo TP25-DONE","toolName":"run_command","toolKind":"command","target":"sleep 15; echo TP25-DONE",
                "head":"Command exited with code 0.\n\nCommand output:\nTP25-DONE","tail":null,"truncated":false,"omittedBytes":0}),
            said("manager", "ok"),
            said("user", "Run touch b.txt"),
            json!({"kind":"command","stepId":entries[6]["content"]["stepId"],"command":"touch b.txt","toolName":"run_command","toolKind":"command","target":"touch b.txt",
                "head":"","tail":null,"truncated":false,"omittedBytes":0,"interrupted":true}),
            said("user", "/compact"),
            json!({"kind":"divider","reason":"compaction"}),
            said("manager", "done"),
        ]
    );
    assert_eq!(entries[1]["turnId"], entries[0]["turnId"]);
    assert_eq!(entries[3]["turnId"], entries[0]["turnId"]);
    assert_eq!(entries[6]["turnId"], entries[5]["turnId"]);
    session_state(&mut c, &session, "ready");
    Ok(())
}

fn restart_finishes_a_turn_left_open(failures: &str) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    wrap_trp(&core)?;
    let (server, mut c) = control(&core);
    let session = claude_manager(
        &core,
        &mut c,
        json!([
            {"state":"idle"},
            {"user":"First sentence"},
            {"hook":"UserPromptSubmit"},
            {"wait_input":true}
        ]),
    )?;
    session_state(&mut c, &session, "replying");
    drop(c);
    drop(server);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT INTO manager_turn_ends(session) VALUES(?)",
        [session["id"].as_str().unwrap()],
    )?;
    drop(db);
    fs::write(core.root().join("transcript-failures"), failures)?;
    let (_server, mut c) = control(&core);
    session_state(&mut c, &session, "ready");
    Ok(())
}

#[test]
fn a_turn_left_open_by_a_restart_ends_after_the_catch_up() -> Result<()> {
    restart_finishes_a_turn_left_open("0")
}

#[test]
fn a_turn_left_open_by_a_restart_ends_even_when_reads_keep_failing() -> Result<()> {
    restart_finishes_a_turn_left_open("1000")
}
#[path = "session/add_panes.rs"]
mod add_panes;
#[path = "session/git_sync_routes.rs"]
mod git_sync_routes;
#[path = "session/local_review.rs"]
mod local_review;
#[path = "session/managed_sync.rs"]
mod managed_sync;
#[path = "session/pane_status.rs"]
mod pane_status;
#[path = "session/profile_launch.rs"]
mod profile_launch;
#[path = "session/startup.rs"]
mod startup;

#[path = "session/doc_channel_board.rs"]
mod doc_channel_board;

#[path = "session/custom_metrics.rs"]
mod custom_metrics;
#[path = "session/dispatch.rs"]
mod dispatch;
#[path = "session/on_demand.rs"]
mod on_demand;
#[path = "session/repo_config.rs"]
mod repo_config;
#[path = "session/repo_config_status.rs"]
mod repo_config_status;
#[path = "session/review_ledger.rs"]
mod review_ledger;

#[path = "session/project_metrics.rs"]
mod project_metrics;

#[path = "session/archive.rs"]
mod archive;
#[path = "session/board_capture.rs"]
mod board_capture;
#[path = "session/delivery.rs"]
mod delivery;
#[path = "session/pane_answer.rs"]
mod pane_answer;

#[path = "session/fallback.rs"]
mod fallback;

#[path = "session/quota.rs"]
mod quota;

#[path = "session/handoff.rs"]
mod handoff;

#[path = "session/attachments.rs"]
mod attachments;
#[path = "session/codex_commands.rs"]
mod codex_commands;
#[path = "session/conversation_controls.rs"]
mod conversation_controls;
#[path = "session/conversation_queue.rs"]
mod conversation_queue;
#[path = "session/explorer.rs"]
mod explorer;
#[path = "session/project_terminals.rs"]
mod project_terminals;
#[path = "session/rewind.rs"]
mod rewind;

#[path = "session/cross_machine_archive.rs"]
mod cross_machine_archive;
#[path = "session/cross_machine_artifacts.rs"]
mod cross_machine_artifacts;
#[path = "session/cross_machine_board_probe.rs"]
mod cross_machine_board_probe;
#[path = "session/hosting_metrics.rs"]
mod hosting_metrics;

#[path = "session/writer_round_trip.rs"]
mod writer_round_trip;

#[path = "session/flags_handoff.rs"]
mod flags_handoff;

#[test]
fn startup_migrates_shared_teams_once_and_preserves_frozen_worktrees() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let team_id = &manager["config"]["defaultTeamId"];
    let mut legacy = call(&mut c, "team.get", json!({"id":team_id}));
    legacy["projectId"] = Value::Null;
    legacy["config"]["roles"][0]["overrides"] = json!("Review carefully");
    legacy["config"]["roles"][0]["skills"] = json!([{"packId":"skill-pack:old","skill":"check"}]);
    let mut project =
        call(&mut c, "project.get", json!({"id":manager["projectId"]}))["config"].clone();
    project["name"] = json!("Second");
    let second = call(&mut c, "project.create", project);
    let mut cursor = call(&mut c, "events.resume", json!({}))["latest"].clone();
    drop(c);
    drop(server);
    let data = core.root().join("data");
    let config = data.join("config");
    let marker = config.join(".migrated-private-teams-v1");
    if marker.exists() {
        fs::remove_file(&marker)?;
    }
    fs::create_dir_all(config.join("org-registries"))?;
    fs::write(config.join("org-registries/broken.json"), b"{")?;
    let original = serde_json::to_vec(&legacy)?;
    let path = fs::read_dir(config.join("teams"))?.next().unwrap()?.path();
    fs::write(&path, &original)?;
    for id in ["only-session", "unused"] {
        fs::write(
            config.join(format!("teams/{id}.json")),
            json!({"id":format!("team:{id}"),"config":{"name":id,"roles":[]}}).to_string(),
        )?;
    }
    for (name, project) in [("same", &manager["projectId"]), ("second", &second["id"])] {
        let mut copy = manager.clone();
        copy["projectId"] = project.clone();
        copy["id"] = json!(format!("manager:{name}"));
        copy["config"].as_object_mut().unwrap().remove("handbook");
        fs::write(
            config.join(format!("managers/{name}.md")),
            format!("---\n{copy}\n---\nExisting handbook"),
        )?;
    }
    let skills = core.root().join("pack");
    fs::create_dir_all(&skills)?;
    fs::write(config.join("skill-packs/old.json"),json!({"id":"skill-pack:old","config":{"name":"Old","source":{"kind":"directory","path":skills},"enabledSkills":[]}}).to_string())?;
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    let mut replayed = std::collections::BTreeMap::new();
    for (id, phase, team) in [
        ("running", "executing", team_id),
        ("draft", "draft", &json!("team:only-session")),
        ("past", "archived", team_id),
    ] {
        let session = json!({
            "id":format!("session:{id}"),"phase":phase,"teamId":team,"name":id,"managerId":manager["id"],
            "managerShortId":id,"worktreeId":(phase=="executing").then_some("worktree:running"),
            "managerState":{"kind":"closed"},"conversationState":{"kind":"stopped"},"cliSessions":[]
        });
        replayed.insert(format!("session:{id}"), team.clone());
        db.execute(
            "INSERT INTO runtime_entities VALUES(?1,'session',?2)",
            rusqlite::params![session["id"].as_str(), session.to_string()],
        )?;
    }
    let frozen = json!({"team":legacy,"roles":[],"cliProfiles":[]});
    let wt = json!({"id":"worktree:running","sessionId":"session:running","name":"Task","primaryMachineId":core_id(&core),
        "frozenTeam":frozen,"activity":{"kind":"idle"},"addedRoles":[],"deliveryBranches":[],"archiveProgress":{"status":"notStarted"}});
    db.execute(
        "INSERT INTO runtime_entities VALUES('worktree:running','worktree',?1)",
        [wt.to_string()],
    )?;
    db.execute("INSERT INTO worktree_machine_plans(worktree,session,is_primary,plan,status_ready) VALUES('worktree:running','session:running',1,?1,1)",[json!({"agents":[]}).to_string()])?;
    let mut before = None;
    for _ in 0..2 {
        let (_server, mut c) = control(&core);
        let mut reader = Client::connect(&data);
        reader.handshake("reader", None);
        let snapshot = call(&mut reader, "events.resume", json!({}))["snapshot"].clone();
        let mut returning = Client::connect(&data);
        returning.handshake("returning", None);
        let delta = call(
            &mut returning,
            "events.resume",
            json!({"lastSequence":cursor}),
        );
        assert_eq!(delta["mode"], "delta");
        cursor = delta["latest"].clone();
        let mut updated = std::collections::BTreeSet::new();
        for record in delta["events"].as_array().unwrap() {
            let change = &record["event"]["change"];
            let entity = &change["entity"];
            if entity["resource"] == "session" {
                assert_eq!(record["event"]["kind"], "domainChanged");
                assert_eq!(change["operation"], "upsert");
                let session = &entity["value"];
                let id = session["id"].as_str().unwrap();
                assert!(
                    updated.insert(id),
                    "duplicate Session upsert for {id}: runtime_store::put already emits the event"
                );
                *replayed.get_mut(id).unwrap() = session["teamId"].clone();
            }
        }
        if before.is_none() {
            assert_eq!(
                updated,
                ["session:draft", "session:running"].into(),
                "use runtime_store::put to publish every migrated Session exactly once"
            );
        } else {
            assert!(
                updated.is_empty(),
                "do not migrate Sessions again on restart"
            );
        }
        let sessions = snapshot["sessions"].as_array().unwrap();
        assert_eq!(replayed.len(), sessions.len());
        for session in sessions {
            let id = session["id"].as_str().unwrap();
            assert_eq!(replayed[id], session["teamId"], "delta diverged for {id}");
        }
        let teams = snapshot["teams"].as_array().unwrap();
        assert_eq!(teams.len(), 3);
        assert!(teams.iter().all(|t| t["projectId"].is_string()));
        assert_eq!(call(&mut c, "team.list", json!({})), snapshot["teams"]);
        let mut team_for = |id: &Value| {
            call(&mut c, "manager.get", json!({"id":id}))["config"]["defaultTeamId"].clone()
        };
        let first = team_for(&manager["id"]);
        let other = team_for(&json!("manager:second"));
        assert_ne!(first, other);
        assert_eq!(team_for(&json!("manager:same")), first);
        for (id, project, name) in [
            (&first, &manager["projectId"], "sample Roles"),
            (&other, &second["id"], "Second Roles"),
        ] {
            let team = teams.iter().find(|t| t["id"] == *id).unwrap();
            assert_eq!(team["projectId"], *project);
            assert_eq!(team["config"]["name"], name);
            assert_eq!(team["config"]["roles"], legacy["config"]["roles"]);
        }
        let session_team = |id: &str| -> Result<String> {
            Ok(db.query_row(
                "SELECT json_extract(value,'$.teamId') FROM runtime_entities WHERE id=?1",
                [format!("session:{id}")],
                |row| row.get(0),
            )?)
        };
        assert_eq!(first, session_team("running")?);
        assert_eq!(team_id, &session_team("past")?);
        let draft = session_team("draft")?;
        assert_ne!(draft, "team:only-session");
        assert_ne!(first, draft);
        assert!(
            teams
                .iter()
                .any(|t| t["id"] == draft && t["projectId"] == manager["projectId"])
        );
        assert_eq!(snapshot["worktrees"][0]["frozenTeam"], frozen);
        let pack = call(&mut c, "skillPack.get", json!({"id":"skill-pack:old"}));
        let ids = pack["teamIds"].as_array().unwrap();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&first) && ids.contains(&other));
        assert!(marker.is_file());
        assert!(!path.exists());
        let retired = config.join(".retired-team-templates");
        assert_eq!(fs::read(retired.join(path.file_name().unwrap()))?, original);
        assert!(retired.join("unused.json").is_file());
        assert_eq!(fs::read(config.join("org-registries/broken.json"))?, b"{");
        if let Some(previous) = before.replace(teams.clone()) {
            assert_eq!(previous, *teams);
        }
    }
    Ok(())
}

#[test]
fn private_team_migration_rolls_back_all_files_and_events_on_commit_failure() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let id = &manager["config"]["defaultTeamId"];
    let mut team = call(&mut c, "team.get", json!({"id":id}));
    drop(c);
    drop(server);
    let data = core.root().join("data");
    let config = data.join("config");
    let marker = config.join(".migrated-private-teams-v1");
    if marker.exists() {
        fs::remove_file(&marker)?;
    }
    team.as_object_mut().unwrap().remove("projectId");
    let path = fs::read_dir(config.join("teams"))?.next().unwrap()?.path();
    let manager_path = fs::read_dir(config.join("managers"))?
        .next()
        .unwrap()?
        .path();
    let original = fs::read(&manager_path)?;
    fs::write(&path, team.to_string())?;
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    let draft = insert_legacy_draft(&db, &manager)?;
    let session_upserts = || {
        db.query_row(
            "SELECT count(*) FROM events WHERE json_extract(event,'$.change.operation')='upsert'
             AND json_extract(event,'$.change.entity.resource')='session'
             AND json_extract(event,'$.change.entity.value.id')='session:draft'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    db.execute_batch(
        "CREATE TABLE reject_retirement(id TEXT REFERENCES config_index(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_team_event AFTER INSERT ON events WHEN json_extract(NEW.event,'$.change.key.resource')='team'
         BEGIN INSERT INTO reject_retirement VALUES('missing'); END;",
    )?;
    let mut cmd = core.command(TRP);
    cmd.arg("control")
        .env("TROUPE_DATA_DIR", &data)
        .env("TROUPE_CONFIG_DIR", &config);
    let mut attempt = support::Process::spawn(&mut cmd)?;
    let status = wait_for(
        || {
            if let Some(status) = attempt.try_wait().unwrap() {
                json!(status.code())
            } else if std::os::unix::net::UnixStream::connect(data.join("control.sock")).is_ok() {
                json!("listening")
            } else {
                Value::Null
            }
        },
        |state| !state.is_null(),
    );
    assert_eq!(status, 1);
    assert!(!marker.exists());
    assert_eq!(fs::read(&manager_path)?, original);
    assert_eq!(fs::read_to_string(&path)?, team.to_string());
    assert_eq!(fs::read_dir(config.join("teams"))?.count(), 1);
    assert_eq!(
        fs::read_dir(config.join(".retired-team-templates"))?.count(),
        0
    );
    let deletes: i64 = db.query_row(
        "SELECT count(*) FROM events WHERE json_extract(event,'$.change.key.resource')='team'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(deletes, 0);
    assert_eq!(
        session_upserts()?,
        0,
        "roll back Session events with the migration"
    );
    let stored: String = db.query_row(
        "SELECT value FROM runtime_entities WHERE id='session:draft'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(serde_json::from_str::<Value>(&stored)?, draft);
    db.execute_batch("DROP TRIGGER reject_team_event")?;
    let (_server, mut c) = control(&core);
    let restored = call(&mut c, "manager.get", json!({"id":manager["id"]}));
    assert_ne!(&restored["config"]["defaultTeamId"], id);
    assert_eq!(session_upserts()?, 1);
    assert_eq!(
        call(&mut c, "session.get", json!({"id":"session:draft"}))["teamId"],
        restored["config"]["defaultTeamId"]
    );
    assert!(marker.is_file());
    Ok(())
}

fn insert_legacy_draft(db: &rusqlite::Connection, manager: &Value) -> Result<Value> {
    let draft = json!({
        "id":"session:draft","phase":"draft","name":"draft","teamId":manager["config"]["defaultTeamId"],"managerId":manager["id"],
        "managerShortId":"draft","managerState":{"kind":"closed"},
        "conversationState":{"kind":"stopped"},"cliSessions":[]
    });
    db.execute(
        "INSERT INTO runtime_entities VALUES('session:draft','session',?1)",
        [draft.to_string()],
    )?;
    Ok(draft)
}

#[test]
fn private_team_migration_preserves_references_when_the_project_file_is_missing() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let team_id = &manager["config"]["defaultTeamId"];
    let mut legacy = call(&mut c, "team.get", json!({"id":team_id}));
    call(
        &mut c,
        "projectBoard.get",
        json!({"projectId":manager["projectId"]}),
    );
    drop((c, server));

    let data = core.root().join("data");
    let config = data.join("config");
    let project = fs::read_dir(config.join("projects"))?
        .next()
        .unwrap()?
        .path();
    let saved = data.join("saved-project.md");
    fs::rename(&project, &saved)?;
    legacy["projectId"] = Value::Null;
    let path = fs::read_dir(config.join("teams"))?.next().unwrap()?.path();
    fs::write(path, legacy.to_string())?;
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    insert_legacy_draft(&db, &manager)?;

    let (server, mut c) = control(&core);
    let updated = call(&mut c, "manager.get", json!({"id":manager["id"]}));
    let private = &updated["config"]["defaultTeamId"];
    assert_ne!(private, team_id);
    let team = call(&mut c, "team.get", json!({"id":private}));
    assert_eq!(team["projectId"], manager["projectId"]);
    assert_eq!(
        team["config"]["name"],
        format!("{} Roles", manager["projectId"].as_str().unwrap())
    );
    assert_eq!(team["config"]["roles"], legacy["config"]["roles"]);
    assert_eq!(
        call(&mut c, "session.get", json!({"id":"session:draft"}))["teamId"],
        *private
    );
    drop((c, server));

    fs::rename(saved, project)?;
    let (_server, mut c) = control(&core);
    let board = call(
        &mut c,
        "projectBoard.get",
        json!({"projectId":manager["projectId"]}),
    );
    assert_eq!(board["teams"], json!([team]));
    Ok(())
}

#[test]
fn codex_rollout_startup_precedes_the_first_write_but_permission_and_stop_wait() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let owner = "11111111-1111-4111-8111-111111111111";
    let path = core.root().join(format!("rollout-{owner}.jsonl"));
    fs::write(&path, "")?;
    let fields = json!({"session_id":owner,"transcript_path":path});
    let child = "22222222-2222-4222-8222-222222222222";
    let child_path = core.root().join(format!("rollout-{child}.jsonl"));
    let other = json!({"session_id":child,"transcript_path":child_path});
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},{"hook":"SessionStart","fields":fields},
            {"state":"working"},{"hook":"UserPromptSubmit","fields":fields},
            {"hook":"SessionStart","fields":other},{"hook":"UserPromptSubmit","fields":other},
            {"hook":"PermissionRequest","fields":fields},
            {"hook":"Stop","fields":fields},{"await_file":"hold"}
        ]),
    )?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_for(
        || {
            json!(
                db.query_row("SELECT max(hook_seq) FROM doc_routes", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap()
            )
        },
        |seq| seq.as_i64().unwrap() >= 6,
    );
    let live = call(&mut c, "session.get", json!({"id":session["id"]}));
    assert_eq!(live["cliSessions"].as_array().unwrap().len(), 1);
    assert_eq!(live["cliSessions"][0]["sessionId"], owner);
    assert_eq!(live["conversationState"]["kind"], "replying");
    assert!(history(&mut c, &session, 0).is_empty());

    fs::write(
        child_path,
        include_str!("fixtures/codex/child-rollout.jsonl"),
    )?;
    let header = include_str!("fixtures/codex/parent-rollout.jsonl")
        .lines()
        .next()
        .unwrap();
    fs::write(&path, format!("{header}\n"))?;
    assert_eq!(
        history(&mut c, &session, 1)[0]["content"]["promptKind"],
        "permission"
    );
    session_state(&mut c, &session, "ready");
    Ok(())
}

#[test]
fn codex_rollout_late_header_replays_callbacks_in_source_order() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let owner = "11111111-1111-4111-8111-111111111111";
    let path = core.root().join(format!("rollout-{owner}.jsonl"));
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},
            {"hook":"SessionStart","fields":{"session_id":owner,"transcript_path":null}},
            {"hook":"UserPromptSubmit","fields":{"session_id":null,"transcript_path":path}},
            {"hook":"PermissionRequest","fields":{"session_id":null,"transcript_path":path}},
            {"await_file":"hold"}
        ]),
    )?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_within(
        std::time::Duration::from_secs(8),
        || {
            json!(
                db.query_row("SELECT max(hook_seq) FROM doc_routes", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap()
            )
        },
        |v| v.as_i64().unwrap() >= 3,
    );
    assert_eq!(
        call(&mut c, "session.get", json!({"id":session["id"]}))["conversationState"]["kind"],
        "ready"
    );
    let header = include_str!("fixtures/codex/parent-rollout.jsonl")
        .lines()
        .next()
        .unwrap();
    fs::write(path, format!("{header}\n"))?;
    wait_within(
        std::time::Duration::from_secs(8),
        || {
            call(&mut c, "session.get", json!({"id":session["id"]}))["conversationState"]["kind"]
                .clone()
        },
        |state| state == "replying",
    );
    let entries = history(&mut c, &session, 1);
    assert_eq!(entries[0]["content"]["promptKind"], "permission");
    let events = db.prepare("SELECT json_extract(data,'$.hook_event_name') FROM doc_reports WHERE kind='hook' ORDER BY seq")?
        .query_map([], |r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(
        events,
        ["SessionStart", "UserPromptSubmit", "PermissionRequest"]
    );
    Ok(())
}

#[test]
fn codex_rollout_unreadable_and_corrupt_paths_do_not_block_the_main_stop() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let directory = core
        .root()
        .join("rollout-11111111-1111-4111-8111-111111111111.jsonl");
    let corrupt = core
        .root()
        .join("rollout-22222222-2222-4222-8222-222222222222.jsonl");
    fs::create_dir(&directory)?;
    fs::write(&corrupt, "{broken\n")?;
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},{"user":"work"},{"hook":"SessionStart"},{"hook":"UserPromptSubmit"},
            {"hook":"PreToolUse","fields":{"session_id":null,"transcript_path":directory}},
            {"hook":"PermissionRequest","fields":{"session_id":null,"transcript_path":corrupt}},
            {"assistant":"Fixture reply"},{"hook":"Stop"},{"await_file":"hold"}
        ]),
    )?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_within(
        std::time::Duration::from_secs(8),
        || {
            json!(db.query_row("SELECT count(*) FROM doc_reports WHERE json_extract(data,'$.hook_event_name')='Stop'",[],|r|r.get::<_,i64>(0)).unwrap())
        },
        |v| v == 1,
    );
    wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["conversationState"]["kind"] == "ready",
    );
    assert_eq!(
        contents(&history(&mut c, &session, 2)),
        [said("user", "work"), said("manager", "Fixture reply")]
    );
    Ok(())
}

#[test]
fn codex_rollout_rejects_an_unregistered_child_even_when_it_claims_its_own_uuid() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let child = "22222222-2222-4222-8222-222222222222";
    let path = core.root().join(format!("rollout-{child}.jsonl"));
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},{"user":"work"},{"hook":"SessionStart"},{"hook":"UserPromptSubmit"},
            {"hook":"Stop","fields":{"session_id":child,"transcript_path":path}},
            {"await_file":"hold"}
        ]),
    )?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_within(
        std::time::Duration::from_secs(8),
        || {
            json!(
                db.query_row("SELECT max(hook_seq) FROM doc_routes", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap()
            )
        },
        |v| v.as_i64().unwrap() >= 3,
    );
    let no_stop = || -> Result<()> {
        assert_eq!(db.query_row("SELECT count(*) FROM doc_reports WHERE json_extract(data,'$.hook_event_name')='Stop'",[],|r|r.get::<_,u64>(0))?,0);
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM transcript_cursors WHERE path=?",
                [path.to_str().unwrap()],
                |r| r.get::<_, u64>(0)
            )?,
            0
        );
        Ok(())
    };
    no_stop()?;
    fs::write(&path, include_str!("fixtures/codex/child-rollout.jsonl"))?;
    wait_within(
        std::time::Duration::from_secs(8),
        || {
            json!(
                db.query_row("SELECT count(*) FROM pending_codex_hooks", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap()
            )
        },
        |v| v == 0,
    );
    no_stop()?;
    assert_eq!(
        call(&mut c, "session.get", json!({"id":session["id"]}))["conversationState"]["kind"],
        "replying"
    );
    Ok(())
}
