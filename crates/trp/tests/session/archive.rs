use super::*;
use std::os::unix::fs::PermissionsExt;

const LAST_WORDS: &str = "Final sentence";

#[test]
fn archive_files_keeps_explicit_delivery_inside_skipped_tree() -> Result<()> {
    let root = tempfile::tempdir()?;
    let worktree = root.path().join("panes/rd/worktree");
    fs::create_dir_all(&worktree)?;
    fs::write(worktree.join(".git"), "gitdir: /repo/.git/worktrees/rd")?;
    fs::write(worktree.join("README.md"), "not a result")?;
    let explicit = worktree.join("report.md");
    let result = root.path().join("panes/rd/result.md");
    fs::write(&explicit, "delivered")?;
    fs::write(&result, "done")?;
    let output = Command::new(TRP)
        .arg("archive-files")
        .arg(root.path())
        .arg(&explicit)
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout)?;
    let paths: Vec<_> = rows.iter().map(|row| &row["path"]).collect();
    assert_eq!(paths, [&json!(explicit), &json!(result)]);
    Ok(())
}

#[test]
fn bounded_draft_archive_cli_reports_the_size_of_an_empty_tar() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let source = fixture.path().join("draft");
    let output = fixture.path().join("draft.tar");
    fs::create_dir(&source)?;
    let result = Command::new(TRP)
        .arg("archive-draft")
        .arg(source)
        .arg(&output)
        .output()?;
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stdout)?.trim().parse::<u64>()?,
        output.metadata()?.len()
    );
    let list = Command::new("tar").arg("-tf").arg(output).output()?;
    assert!(list.status.success() && list.stdout.is_empty());
    Ok(())
}

fn draft_with_checkout(
    c: &mut Client,
    local: &HcSession,
    primary: &HcSession,
) -> Result<(Value, std::path::PathBuf, std::path::PathBuf)> {
    let manager = setup(c, primary, "", json!([]));
    let session = call(
        c,
        "session.create",
        json!({"managerId":manager["id"],"name":"draft"}),
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    let source = primary.root().join(c.project_runs("sample")).join(number);
    let output = local
        .root()
        .join("data/archives")
        .join(format!("{number}.tar"));
    let checkout = source.join("scratch/checkout");
    fs::create_dir_all(checkout.join(".venv"))?;
    git(&checkout, &["init", "-q"]);
    fs::write(checkout.join("README.md"), "not the draft")?;
    fs::write(checkout.join(".venv/installed"), "dependency")?;
    fs::write(source.join("task.md"), "Keep draft")?;
    fs::write(source.join("large.bin"), vec![1; 1024 * 1024 + 1])?;
    fs::write(source.join("chunk.bin"), vec![2; 1024 * 1024])?;
    let mktemp = primary.root().join("bin/mktemp");
    fs::write(
        &mktemp,
        r#"#!/bin/sh
if [ "$*" = "-d" ]; then
    touch "$HOME/draft-mktemp"
    exec /usr/bin/mktemp -d "$HOME/draft-temp.XXXXXXXX"
fi
exec /usr/bin/mktemp "$@"
"#,
    )?;
    fs::set_permissions(mktemp, fs::Permissions::from_mode(0o755))?;
    Ok((json!({"id":session["id"]}), source, output))
}

fn check_draft_tar(source: &Path, output: &Path) -> Result<()> {
    assert!(!source.exists());
    let copy = Command::new("tar")
        .arg("-xOf")
        .arg(output)
        .arg("./task.md")
        .output()?;
    assert!(copy.status.success(), "{copy:?}");
    assert_eq!(copy.stdout, b"Keep draft");
    let list = Command::new("tar").arg("-tf").arg(output).output()?;
    assert!(list.status.success());
    let names = String::from_utf8(list.stdout)?;
    assert!(names.lines().any(|name| name == "./chunk.bin"));
    assert!(
        !names.contains("checkout") && !names.contains("large.bin"),
        "{names}"
    );
    Ok(())
}

#[test]
fn bounded_draft_archive_writes_locally_without_a_temporary_machine_archive() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let (input, source, output) = draft_with_checkout(&mut c, &core, &core)?;
    assert_eq!(call(&mut c, "session.archive", input)["phase"], "archived");
    assert!(!core.root().join("draft-mktemp").exists());
    check_draft_tar(&source, &output)
}

#[test]
fn bounded_draft_archive_cleans_remote_files_after_failure_and_retry() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&remote)?;
    let (_server, mut c) = control(&local);
    let (input, source, output) = draft_with_checkout(&mut c, &local, &remote)?;
    let wrapper = remote.root().join("bin/trp");
    fs::remove_file(&wrapper)?;
    fs::write(
        &wrapper,
        format!(
            r#"#!/bin/sh
if [ "$1" = archive-draft ]; then echo "$3" >> "$HOME/draft-paths"; fi
if [ "$1" = transcript ] && [ "$2" = read ] && [ "$(basename "$3")" = draft.tar ]; then
    echo "$5 $7" >> "$HOME/draft-reads"
    if [ "$5" != 0 ] && [ -f "$HOME/fail-read" ]; then
        echo 'injected draft read failure' >&2
        exit 1
    fi
fi
exec '{TRP}' "$@"
"#
        ),
    )?;
    fs::set_permissions(wrapper, fs::Permissions::from_mode(0o755))?;
    let remove = remote.root().join("bin/rm");
    fs::write(
        &remove,
        r#"#!/bin/sh
case "$3" in
    "$HOME"/draft-temp.*)
        if [ -f "$HOME/fail-read" ]; then
            if [ -f "$HOME/cleanup-attempted" ]; then /bin/rm "$@"; fi
            touch "$HOME/cleanup-attempted"
            echo 'injected cleanup failure' >&2
            exit 1
        fi
esac
exec /bin/rm "$@"
"#,
    )?;
    fs::set_permissions(remove, fs::Permissions::from_mode(0o755))?;
    let fail = remote.root().join("fail-read");
    fs::write(&fail, "")?;
    let reply = c.rpc("session.archive", input.clone());
    assert!(
        reply["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("injected draft read failure")),
        "{reply}"
    );
    assert!(source.join("task.md").is_file());
    assert!(remote.root().join("cleanup-attempted").exists());
    assert!(!output.exists());
    assert_eq!(call(&mut c, "session.get", input.clone())["phase"], "draft");
    let check_cleanup = |count| -> Result<()> {
        let paths = fs::read_to_string(remote.root().join("draft-paths"))?;
        assert_eq!(paths.lines().count(), count);
        for path in paths.lines() {
            let temp = Path::new(path).parent().unwrap();
            assert!(
                temp.starts_with(remote.root()) && !temp.exists(),
                "{temp:?}"
            );
        }
        Ok(())
    };
    check_cleanup(1)?;
    fs::remove_file(fail)?;
    assert_eq!(call(&mut c, "session.archive", input)["phase"], "archived");
    check_cleanup(2)?;
    let reads = fs::read_to_string(remote.root().join("draft-reads"))?;
    assert_eq!(reads, "0 1048576\n1048576 1048576\n".repeat(2));
    check_draft_tar(&source, &output)
}

fn progress(c: &mut Client, wt: &Value) -> Value {
    call(c, "worktree.get", json!({"id":wt["id"]}))["archiveProgress"].clone()
}

fn view_delivered_worktree(core: &HcSession, c: &mut Client, session: &Value, wt: &Value) {
    let cursor = super::fallback::events_cursor(core);
    let initial = call(c, "worktree.get", json!({"id":wt["id"]}));
    for at in ["2099-01-01T00:00:00Z", "2000-01-01T00:00:00Z"] {
        call(
            c,
            "client.seen",
            json!({"target":{"kind":"worktree","worktreeId":wt["id"]},"at":at}),
        );
        let viewed = call(c, "worktree.get", json!({"id":wt["id"]}));
        assert!(viewed["seenAt"].is_string());
        assert_ne!(viewed["seenAt"], at);
        assert_eq!(viewed["archiveProgress"], initial["archiveProgress"]);
    }
    assert_eq!(
        call(c, "session.get", json!({"id":session["id"]}))["phase"],
        "delivered"
    );
    assert!(super::fallback::blocked_notifications_since(core, &cursor, &Value::Null).is_empty());
}

fn wait_progress(c: &mut Client, wt: &Value, done: impl Fn(&Value) -> bool) -> Value {
    wait_within(std::time::Duration::from_secs(60), || progress(c, wt), done)
}

fn branch_of(session: &Value, pane: &Value) -> String {
    format!(
        "troupe/{}/{}-launch",
        pane["name"].as_str().unwrap(),
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:")
    )
}

pub(super) fn terminals(core: &HcSession, label: &str) -> Result<Vec<Value>> {
    let listed: Value = serde_json::from_slice(
        &core
            .hc()
            .args(["ls", "--all", "--json", "--label", label])
            .output()?
            .stdout,
    )?;
    Ok(listed["terminals"].as_array().cloned().unwrap_or_default())
}

fn gh(core: &HcSession) -> Result<()> {
    let gh = core.root().join("bin/gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
case "$*" in
 "auth status --hostname github.com --active") exit 0;;
 "pr list -R github.com/team/project --state all --json number,url,state,headRefOid --limit 1") echo '[]';;
 "pr list -R github.com/team/project --state all --json number,url,state,headRefName,headRefOid,baseRefName,mergedAt,closedAt,mergeCommit,isCrossRepository --head "*" --limit 50") cat "$HOME/prs.json";;
 *) exit 4;;
esac
"#,
    )?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn start(core: &HcSession, c: &mut Client) -> Result<(Value, Value, Value)> {
    role_repo(core, &[])?;
    let (session, wt) = start_claude_fixture(c, core, core, "role:rd", json!([]))?;
    wait_until("role task", || core.root().join("task").exists());
    let pane = call(c, "pane.list", json!({}))[0].clone();
    Ok((session, wt, pane))
}

fn run_child(core: &HcSession, parent: &str) -> Result<String> {
    let out = core
        .hc()
        .args(["run", "--bg", "--parent", parent, "--", "sleep", "300"])
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let row: Value = serde_json::from_slice(&out.stdout)?;
    Ok(row["address"].as_str().unwrap().to_owned())
}

fn all_terminals(core: &HcSession) -> Result<Vec<Value>> {
    let listed: Value =
        serde_json::from_slice(&core.hc().args(["ls", "--all", "--json"]).output()?.stdout)?;
    Ok(listed["terminals"].as_array().cloned().unwrap_or_default())
}

fn doc_value(core: &HcSession, name: &str) -> Result<Value> {
    use std::io::{BufRead, BufReader, Write};
    let mut stream = std::os::unix::net::UnixStream::connect(core.socket())?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    writeln!(
        stream,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"doc.get","params":{"name":name}})
    )?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    let reply: Value = serde_json::from_str(&line)?;
    Ok(reply["result"]["value"].clone())
}

fn claude_projects_at(path: &Path) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .map_or(json!({}), |v| v["projects"].clone())
}

pub(super) fn relaunch_draft_manager(
    core: &HcSession,
    c: &mut Client,
    draft: &Value,
) -> Result<Value> {
    let addr = draft["managerTerminal"]["hcTerminalId"].as_str().unwrap();
    assert!(core.hc().args(["kill", addr]).output()?.status.success());
    wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(c, "session.get", json!({"id":draft["id"]})),
        |s| s["managerTerminal"].is_null(),
    );
    let relaunched = c.call(
        "session.relaunch",
        json!({"id":draft["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert!(relaunched["managerTerminal"].is_object(), "{relaunched}");
    Ok(relaunched["managerTerminal"]["hcTerminalId"].clone())
}

fn tagged_terminal(core: &HcSession, label: &str) -> Result<String> {
    let out = core
        .hc()
        .args(["run", "--bg", "--label", label, "--", "sleep", "300"])
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let row: Value = serde_json::from_slice(&out.stdout)?;
    Ok(row["address"].as_str().unwrap().to_owned())
}

#[test]
fn draft_delete_removes_finished_and_relaunched_manager_terminals() -> Result<()> {
    let core = HcSession::start()?;
    let spare = HcSession::start()?;
    let _route = core.add_remote("spare", &spare)?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let draft = c.call(
        "session.create",
        json!({"name":"relaunch","managerId":manager["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let label = format!("troupe-session={}", draft["id"].as_str().unwrap());
    relaunch_draft_manager(&core, &mut c, &draft)?;
    let foreign = format!("spare/{}", tagged_terminal(&spare, &label)?);
    let rows = terminals(&core, &label)?;
    assert!(
        rows.iter()
            .any(|r| r["address"] == draft["managerTerminal"]["hcTerminalId"]
                && r["state"] == "finished")
    );
    call(&mut c, "session.delete", json!({"id":draft["id"]}));
    let rows = terminals(&core, &label)?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["address"], foreign);
    assert_eq!(rows[0]["state"], "live");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM terminal_stops WHERE owner=?",
            [draft["id"].as_str().unwrap()],
            |row| row.get::<_, i64>(0),
        )?,
        0
    );
    Ok(())
}

#[test]
fn remote_draft_cleanup_leaves_same_label_on_other_machines_alive() -> Result<()> {
    let local = HcSession::start()?;
    let worker = HcSession::start()?;
    let spare = HcSession::start()?;
    let _worker = local.add_remote("worker", &worker)?;
    let _spare = local.add_remote("spare", &spare)?;
    install(&worker)?;
    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &worker, "", json!([]));
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER reject_foreign_stop BEFORE INSERT ON terminal_stops
         WHEN NEW.terminal NOT GLOB 'worker/*'
         BEGIN SELECT RAISE(ABORT, 'Route draft cleanup by Manager Machine first'); END;",
    )?;
    for method in ["session.archive", "session.delete"] {
        let draft = c.call(
            "session.create",
            json!({"name":method,"managerId":manager["id"]}),
            MANAGER_LAUNCH_TIMEOUT,
        );
        let id = draft["id"].as_str().unwrap();
        let label = format!("troupe-session={id}");
        let current = relaunch_draft_manager(&local, &mut c, &draft)?;
        let foreign = [
            tagged_terminal(&local, &label)?,
            format!("spare/{}", tagged_terminal(&spare, &label)?),
        ];
        let rows = terminals(&local, &label)?;
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert!(
            rows.iter()
                .any(|r| r["address"] == draft["managerTerminal"]["hcTerminalId"]
                    && r["state"] == "finished")
        );
        assert!(
            rows.iter()
                .any(|r| r["address"] == current && r["state"] == "live")
        );
        call(&mut c, method, json!({"id":id}));
        assert!(terminals(&worker, &label)?.is_empty());
        let rows = terminals(&local, &label)?;
        assert_eq!(rows.len(), foreign.len(), "{rows:?}");
        for addr in foreign {
            assert!(
                rows.iter()
                    .any(|r| r["address"] == addr && r["state"] == "live"),
                "{addr}: {rows:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn remote_draft_cleanup_requires_a_connected_route_to_the_recorded_core() -> Result<()> {
    let local = HcSession::start()?;
    let worker = HcSession::start()?;
    let _worker = local.add_remote("worker", &worker)?;
    install(&worker)?;
    let (_proxy, _server, mut c) = control_through_proxy(&local, "draft-inventory");
    let manager = setup(&mut c, &worker, "", json!([]));
    let draft = c.call(
        "session.create",
        json!({"name":"offline","managerId":manager["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let machine = core_id(&worker);
    let core = machine.strip_prefix("machine:").unwrap();
    let id = draft["id"].as_str().unwrap();
    let inventory = local.root().join("proxy.sock.trace");
    for machines in [
        json!([{"id":core,"name":"worker","state":"disconnected"}]),
        json!([{"id":"another-core","name":"worker","state":"connected"},{"id":core,"name":"another-route","state":"connected"}]),
    ] {
        fs::write(&inventory, serde_json::to_vec(&machines)?)?;
        let reply = c.rpc("session.delete", json!({"id":id}));
        assert_eq!(
            reply["error"]["message"],
            format!("Machine disconnected: {core}"),
            "{reply}"
        );
        assert_eq!(
            call(&mut c, "session.get", json!({"id":id}))["phase"],
            "draft"
        );
        let rows = terminals(&worker, &format!("troupe-session={id}"))?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["state"], "live");
    }
    fs::remove_file(inventory)?;
    call(&mut c, "session.delete", json!({"id":id}));
    assert!(terminals(&worker, &format!("troupe-session={id}"))?.is_empty());
    Ok(())
}

#[test]
fn a_viewed_delivery_stays_live_until_archived_manually_after_review() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::OpenOptions::new()
        .append(true)
        .open(core.root().join(".profile"))?
        .write_all(b"echo profile-loaded\nexport CLAUDE_CONFIG_DIR=\"$HOME/custom-claude\"\n")?;
    let claude_config = core.root().join("custom-claude/.claude.json");
    fs::create_dir_all(claude_config.parent().unwrap())?;
    gh(&core)?;
    fs::write(
        core.root().join("prs.json"),
        json!([{"isCrossRepository":false,"number":7,"url":"https://github.com/team/project/pull/7","state":"MERGED"}])
            .to_string(),
    )?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"never"}]}"#,
    )?;
    fs::write(core.root().join("codex.json"), json!({"steps":[
        {"state":"idle"},{"hook":"SessionStart"},{"await_file":"deliver"},
        {"run":["sh","-c",r#"printf 'Result\n' > result.md; printf 'Handoff\n' > handoff-manager-1.md; head -c 1100000 /dev/zero | tr '\0' x > big.md; printf s > secret.md; chmod 600 secret.md; trp deliver --file result.md --file big.md --file secret.md > "$HOME/delivered" 2>&1"#]},
        {"state":"working"},{"await_file":"finish"},
        {"assistant":LAST_WORDS},
        {"state":"idle"},
        {"await_file":"never"}
    ]}).to_string())?;
    let retired = core.root().join(".local/share/troupe/retired-docs");
    fs::create_dir_all(&retired)?;
    fs::write(retired.join("b"), "6")?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_DELIVERY_CHECK_SECS", "1")]);
    let (session, wt, pane) = start(&core, &mut c)?;
    assert_eq!(session["managerShortId"], "b");
    let control_id = c.control_id();
    let repo = core.root().join("repo");
    let origin = core.root().join("origin.git");
    git(
        core.root(),
        &["init", "--bare", "-b", "integration", "origin.git"],
    );
    git(
        &repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&repo, &["push", "origin", "integration"]);
    let branch = branch_of(&session, &pane);
    git(&repo, &["push", "origin", &branch]);
    let head = git(&repo, &["rev-parse", &branch]).trim().to_owned();
    fs::write(
        core.root().join("prs.json"),
        json!([{"isCrossRepository":false,"number":7,"url":"https://github.com/team/project/pull/7","state":"MERGED","headRefOid":head}])
            .to_string(),
    )?;
    git(&repo, &["branch", "user/keep"]);
    git(&repo, &["branch", "troupe/other/1-unregistered"]);
    let mine = core.root().join("mine");
    fs::create_dir(&mine)?;
    let mut config: Value = fs::read_to_string(&claude_config)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(json!({}));
    config["projects"][mine.to_str().unwrap()] = json!({"hasTrustDialogAccepted":true});
    fs::write(&claude_config, config.to_string())?;
    let dir = core.root().join("worktrees").join(format!(
        "{}-{}-launch",
        pane["name"].as_str().unwrap(),
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:")
    ));
    assert!(dir.is_dir(), "{}", dir.display());
    let shell = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":null,"name":""}),
    );
    let shell_addr = shell["terminal"]["hcTerminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    let manager_addr = call(&mut c, "session.get", json!({"id":session["id"]}))["managerTerminal"]
        ["hcTerminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    let rd_addr = call(&mut c, "pane.list", json!({}))
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == pane["id"])
        .unwrap()["terminal"]["hcTerminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    let rd_child = run_child(&core, &rd_addr)?;
    let children = [
        run_child(&core, &manager_addr)?,
        run_child(&core, &rd_child)?,
        rd_child,
    ];
    let live = all_terminals(&core)?;
    for child in &children {
        assert!(
            live.iter().any(|t| &t["address"] == child),
            "{child} {live:?}"
        );
    }
    assert!(
        claude_projects_at(&claude_config)
            .get(dir.to_str().unwrap())
            .is_some()
    );
    let manager = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut cfg = project["config"].clone();
    cfg["hostingUrl"] = json!("https://github.com/team/project.git");
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":cfg}),
    );
    let checked = call(&mut c, "project.checkHosting", json!({"id":project["id"]}));
    assert_eq!(checked["hostingAccess"], "ready");
    fs::write(core.root().join("deliver"), "")?;
    wait_until("delivery", || {
        fs::read_to_string(core.root().join("delivered")).is_ok_and(|s| !s.is_empty())
    });
    wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["phase"] == "delivered",
    );
    assert_eq!(progress(&mut c, &wt)["status"], "notStarted");
    view_delivered_worktree(&core, &mut c, &session, &wt);
    for addr in [&manager_addr, &rd_addr, &shell_addr] {
        let live: Value = serde_json::from_slice(&core.hc().args(["get", addr]).output()?.stdout)?;
        assert_eq!(live["state"], "live", "{live}");
    }
    assert!(
        core.hc()
            .args(["send", &shell_addr, "echo shell-before-archive"])
            .output()?
            .status
            .success()
    );
    call(&mut c, "worktree.archive", json!({"id":wt["id"]}));
    wait_progress(&mut c, &wt, |p| {
        p["status"] == "running" && p["step"] == "stopManager"
    });
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(500));
    assert_eq!(progress(&mut c, &wt)["step"], "stopManager");
    fs::write(core.root().join("finish"), "")?;
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    let archived = call(&mut c, "session.get", json!({"id":session["id"]}));
    assert_eq!(archived["phase"], "archived");
    assert!(archived["managerTerminal"].is_null());
    call(&mut c, "project.close", json!({"id":project["id"]}));
    let page = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":50}),
    );
    assert!(page.to_string().contains(LAST_WORDS), "{page}");
    wait_until("manager retirement", || {
        retired.join(&control_id).join("b").is_file()
    });
    assert_eq!(
        fs::read_to_string(retired.join(&control_id).join("b"))?,
        "1"
    );
    assert_eq!(fs::read_to_string(retired.join("b"))?, "6");
    let session_label = format!("troupe-session={}", session["id"].as_str().unwrap());
    let worktree_label = format!("troupe-worktree={}", wt["id"].as_str().unwrap());
    assert_eq!(terminals(&core, &session_label)?, Vec::<Value>::new());
    assert_eq!(terminals(&core, &worktree_label)?, Vec::<Value>::new());
    assert_eq!(all_terminals(&core)?, Vec::<Value>::new());
    for short in [
        &session["managerShortId"],
        &pane["shortId"],
        &shell["shortId"],
    ] {
        let short = short.as_str().unwrap();
        wait_until("doc written empty", || {
            ['h', 'c', 'r'].iter().all(|suffix| {
                doc_value(&core, &format!("trp.{control_id}.{short}.{suffix}"))
                    .is_ok_and(|v| v.is_null() || v.as_array().is_some_and(|a| a.is_empty()))
            })
        });
    }
    assert!(!dir.exists());
    let projects = claude_projects_at(&claude_config);
    assert!(projects.get(dir.to_str().unwrap()).is_none(), "{projects}");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let machine = core_id(&core);
    let machine = machine.strip_prefix("machine:").unwrap();
    let remaining: i64 = db.query_row(
        "SELECT count(*) FROM claude_trust WHERE machine=? AND path=? AND owner=?",
        rusqlite::params![machine, dir.to_str().unwrap(), wt["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(remaining, 0);
    let heads = git(&repo, &["branch", "--format=%(refname:short)"]);
    assert!(!heads.contains(&branch), "{heads}");
    assert!(heads.lines().any(|b| b == "user/keep"), "{heads}");
    assert!(
        heads.lines().any(|b| b == "troupe/other/1-unregistered"),
        "{heads}"
    );
    let remote = git(&repo, &["ls-remote", "--heads", "origin"]);
    assert!(!remote.contains(&branch), "{remote}");
    assert!(projects.get(mine.to_str().unwrap()).is_some(), "{projects}");
    assert!(!core.root().join(".claude.json").exists());
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    let runs = core.root().join(c.project_runs("sample")).join(number);
    assert!(!runs.exists());
    let record = call(&mut c, "archive.get", json!({"id":session["id"]}));
    assert_eq!(record["outcome"], "merged");
    assert!(record["archivedAt"].is_string());
    assert_eq!(record["archivedAt"], record["boardSummary"]["archivedAt"]);
    assert_eq!(record["boardSummary"]["eventsPruned"], false);
    assert!(
        record["boardSummary"]["roleFinalStates"]
            .as_array()
            .is_some_and(|roles| !roles.is_empty())
    );
    assert_eq!(record["prs"][0]["state"], "merged");
    let files = record["files"].as_array().unwrap();
    let find = |name: &str| {
        files
            .iter()
            .find(|f| f["path"].as_str().unwrap().ends_with(name))
            .unwrap_or_else(|| panic!("{name} {record}"))
            .clone()
    };
    let result = find("/result.md");
    assert_eq!(result["copied"], true);
    assert_eq!(find("/task.md")["copied"], true);
    assert_eq!(find("/big.md")["copied"], false);
    assert_eq!(find("/big.md")["byteSize"], "1100000");
    assert_eq!(find("/secret.md")["copied"], false);
    assert!(
        !files
            .iter()
            .any(|f| f["path"].as_str().unwrap().contains("/handoff-")),
        "{record}"
    );
    let chunk = call(
        &mut c,
        "archive.readFile",
        json!({"sessionId":session["id"],"fileId":result["id"],"offset":0,"limit":1024}),
    );
    use base64::Engine;
    assert_eq!(
        base64::engine::general_purpose::STANDARD.decode(chunk["base64"].as_str().unwrap())?,
        "Result\n".as_bytes()
    );
    assert!(chunk["nextOffset"].is_null());
    let screens = record["screens"].as_array().unwrap();
    assert_eq!(screens.len(), 2, "{record}");
    assert!(screens.iter().any(|s| s["paneId"] == pane["id"]));
    let shell_screen = screens.iter().find(|s| s["paneId"] == shell["id"]).unwrap();
    assert!(
        shell_screen["screen"]
            .as_str()
            .unwrap()
            .contains("shell-before-archive"),
        "{record}"
    );
    for id in [&pane["id"], &shell["id"]] {
        let closed = call(&mut c, "pane.get", json!({"id":id}));
        assert_eq!(closed["state"], json!({"kind":"closed"}));
        assert!(closed["terminal"].is_null());
    }
    assert_eq!(record["leftovers"], json!([]));
    assert!(record["managerScreen"].is_string(), "{record}");
    let edit = c.rpc(
        "session.update",
        json!({"id":session["id"],"config":{"name":"x","teamId":null}}),
    );
    assert!(
        edit.to_string().contains("Archived Sessions are read-only"),
        "{edit}"
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    let files = core.root().join("data/archives").join(number);
    assert!(files.is_dir());
    call(&mut c, "session.delete", json!({"id":session["id"]}));
    assert!(!files.exists());
    assert!(c.rpc("archive.get", json!({"id":session["id"]}))["error"].is_object());
    assert!(c.rpc("worktree.get", json!({"id":wt["id"]}))["error"].is_object());
    assert_eq!(call(&mut c, "pane.list", json!({})), json!([]));
    assert_eq!(call(&mut c, "session.list", json!({})), json!([]));
    Ok(())
}

#[test]
fn codex_fast_manager_gets_only_the_close_notice_after_archive_retries_and_abandon() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    manager_archives(
        &core,
        json!([
            {"state":"working"},
            {"run":["sh","-ec",r#"trp wait > "$HOME/checked""#]},
            {"await_file":"release"},
            {"screen":"» Ask Codex to do anything\n  Context 10% used · Fast"},
            {"state":"idle"},
            {"capture_input":"close","through":"</hc>"},
            {"run":["trp","worktree","abandon","--prs-closed"]},
            {"state":"idle"}
        ]),
    )?;
    let (_server, mut c) = control(&core);
    let (session, wt, _) = start(&core, &mut c)?;
    deliver(&core, &mut c, &session);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let queued = || -> rusqlite::Result<Vec<String>> {
        db.prepare("SELECT message FROM manager_queue WHERE session=? ORDER BY sequence")?
            .query_map([session["id"].as_str().unwrap()], |row| row.get(0))?
            .collect()
    };
    let check = "The user requested archival. Verify that all delivery PRs are merged or closed, then run trp archive.";
    let close = "Ask the Manager to close the delivery PRs for this Worktree, then run trp worktree abandon --prs-closed";
    call(&mut c, "worktree.archive", json!({"id":wt["id"]}));
    let checked: Value = serde_json::from_str(&super::fallback::capture(&core, "checked"))?;
    assert_eq!(checked[0]["event"]["message"], check);
    assert!(queued()?.is_empty());

    let cursor = super::fallback::events_cursor(&core);
    for _ in 0..2 {
        let asked = call(&mut c, "worktree.archive", json!({"id":wt["id"]}));
        assert_eq!(asked["archiveProgress"]["status"], "blocked");
        assert_eq!(queued()?, [check]);
    }
    let notices = super::fallback::blocked_notifications_since(&core, &cursor, &Value::Null);
    assert_eq!(notices.len(), 1);
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    assert_eq!(queued()?, [close]);
    fs::write(core.root().join("release"), "")?;
    assert_eq!(
        super::fallback::capture(&core, "close").trim(),
        format!("<hc>{close}</hc>")
    );
    wait_progress(&mut c, &wt, |p| p["status"] == "completed");
    assert_eq!(
        call(&mut c, "archive.get", json!({"id":session["id"]}))["outcome"],
        "abandoned"
    );
    Ok(())
}

#[test]
fn uncommitted_changes_keep_the_worktree_delivered_until_the_manager_archives_again() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"run":["sh","-c","printf x > draft.txt"]},{"await_file":"never"}]}"#,
    )?;
    fs::write(core.root().join("codex.json"), json!({"steps":[
        {"state":"idle"},{"hook":"SessionStart"},{"await_file":"deliver"},
        {"run":["sh","-c",r#"printf 'Result\n' > result.md; trp deliver --file result.md > "$HOME/delivered" 2>&1"#]},
        {"await_file":"archive1"},
        {"run":["sh","-c",r#"trp archive > "$HOME/archive1.out" 2>&1"#]},
        {"await_file":"archive2"},
        {"run":["sh","-c",r#"trp archive > "$HOME/archive2.out" 2>&1"#]},
        {"await_file":"never"}
    ]}).to_string())?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_ARCHIVE_WAIT_SECS", "5")]);
    let (session, wt, pane) = start(&core, &mut c)?;
    let dir = core.root().join("worktrees").join(format!(
        "{}-{}-launch",
        pane["name"].as_str().unwrap(),
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:")
    ));
    wait_until("draft", || dir.join("draft.txt").exists());
    deliver(&core, &mut c, &session);
    assert_eq!(progress(&mut c, &wt)["status"], "notStarted");
    view_delivered_worktree(&core, &mut c, &session, &wt);
    let cursor = super::fallback::events_cursor(&core);
    let asked = call(&mut c, "worktree.archive", json!({"id":wt["id"]}));
    assert_eq!(asked["archiveProgress"]["status"], "blocked", "{asked}");
    assert_eq!(asked["archiveProgress"]["step"], "preflight");
    assert!(
        asked["archiveProgress"]["reason"]
            .as_str()
            .unwrap()
            .contains("trp archive"),
        "{asked}"
    );
    let notices = super::fallback::blocked_notifications_since(&core, &cursor, &Value::Null);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(
        notices[0]["message"],
        "The user requested archival. Verify that all delivery PRs are merged or closed, then run trp archive."
    );
    fs::write(core.root().join("archive1"), "")?;
    let blocked = wait_progress(&mut c, &wt, |p| {
        p["status"] == "blocked"
            && p["reason"]
                .as_str()
                .unwrap()
                .contains("uncommitted changes")
    });
    assert_eq!(blocked["step"], "preflight");
    wait_for(
        || json!(fs::read_to_string(core.root().join("archive1.out")).unwrap_or_default()),
        |text| wt["id"] == text.as_str().unwrap().trim(),
    );
    assert_eq!(
        call(&mut c, "session.get", json!({"id":session["id"]}))["phase"],
        "delivered"
    );
    let addr = call(&mut c, "pane.get", json!({"id":pane["id"]}))["terminal"]["hcTerminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    let live: Value = serde_json::from_slice(&core.hc().args(["get", &addr]).output()?.stdout)?;
    assert_eq!(live["state"], "live", "{live}");
    assert!(dir.join("draft.txt").exists());
    fs::remove_file(dir.join("draft.txt"))?;
    view_delivered_worktree(&core, &mut c, &session, &wt);
    fs::write(core.root().join("archive2"), "")?;
    let done = wait_progress(&mut c, &wt, |p| {
        p["status"] == "completed" || (p["status"] == "blocked" && p["step"] != "preflight")
    });
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert!(!dir.exists());
    let heads = git(
        &core.root().join("repo"),
        &["branch", "--format=%(refname:short)"],
    );
    assert!(!heads.contains("troupe/"), "{heads}");
    let record = call(&mut c, "archive.get", json!({"id":session["id"]}));
    assert_eq!(record["outcome"], "unknown");
    assert_eq!(record["outcomeVerification"], "unverified");
    Ok(())
}

#[test]
fn a_manager_that_keeps_working_stops_the_archive_and_a_restart_resumes_the_wait() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"never"}]}"#,
    )?;
    fs::write(core.root().join("codex.json"), json!({"steps":[
        {"state":"idle"},{"hook":"SessionStart"},{"await_file":"deliver"},
        {"run":["sh","-c",r#"printf 'Result\n' > result.md; trp deliver --file result.md > "$HOME/delivered" 2>&1"#]},
        {"state":"working"},
        {"run":["sh","-c",r#"trp archive > "$HOME/archive1.out" 2>&1"#]},
        {"await_file":"finish"},
        {"assistant":LAST_WORDS},
        {"state":"idle"},
        {"await_file":"archive2"},
        {"run":["sh","-c",r#"trp archive > "$HOME/archive2.out" 2>&1"#]},
        {"await_file":"never"}
    ]}).to_string())?;
    let (server, mut c) = control_with(&core, &[("TROUPE_ARCHIVE_WAIT_SECS", "600")]);
    let (session, wt, _) = start(&core, &mut c)?;
    fs::write(core.root().join("deliver"), "")?;
    wait_progress(&mut c, &wt, |p| {
        p["status"] == "running" && p["step"] == "stopManager"
    });
    drop(c);
    drop(server);
    let (_server, mut c) = control_with(&core, &[("TROUPE_ARCHIVE_WAIT_SECS", "1")]);
    let blocked = wait_progress(&mut c, &wt, |p| p["status"] == "blocked");
    assert_eq!(blocked["step"], "stopManager", "{blocked}");
    assert!(
        blocked["reason"]
            .as_str()
            .unwrap()
            .contains("still working"),
        "{blocked}"
    );
    let current = call(&mut c, "session.get", json!({"id":session["id"]}));
    assert_eq!(current["phase"], "delivered");
    let addr = current["managerTerminal"]["hcTerminalId"].as_str().unwrap();
    let live: Value = serde_json::from_slice(&core.hc().args(["get", addr]).output()?.stdout)?;
    assert_eq!(live["state"], "live", "{live}");
    fs::write(core.root().join("finish"), "")?;
    fs::write(core.root().join("archive2"), "")?;
    let done = wait_progress(&mut c, &wt, |p| p["status"] == "completed");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    let page = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session["id"],"limit":50}),
    );
    assert!(page.to_string().contains(LAST_WORDS), "{page}");
    assert_eq!(all_terminals(&core)?, Vec::<Value>::new());
    Ok(())
}

#[test]
fn archiving_removes_the_session_copy_on_a_remote_primary_machine() -> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let _route = local.add_remote("first", &primary)?;
    install(&local)?;
    install(&primary)?;
    role_repo(&primary, &[])?;
    detached_role(&primary, true)?;
    fs::write(local.root().join("codex.json"), json!({"steps":[
        {"state":"idle"},{"hook":"SessionStart"},{"await_file":"deliver"},
        {"run":["sh","-c",r#"printf 'Result\n' > result.md; trp deliver --file result.md > "$HOME/delivered" 2>&1"#]},
        {"state":"idle"},
        {"await_file":"archive"},
        {"run":["sh","-c",r#"trp archive > "$HOME/archived" 2>&1"#]},
        {"await_file":"never"}
    ]}).to_string())?;
    let (_server, mut c) = control(&local);
    let (session, wt) = start_claude_fixture(&mut c, &local, &primary, "role:expert", json!([]))?;
    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |p| p[0]["terminal"].is_object(),
    )[0]
    .clone();
    let detached = detached_pids(&primary)?;
    assert_eq!(pane["machineId"], core_id(&primary));
    let addr = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    let row: Value = serde_json::from_slice(&local.hc().args(["get", addr]).output()?.stdout)?;
    let copy = Path::new(row["cwd"].as_str().unwrap())
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .to_owned();
    assert!(copy.starts_with(primary.root()), "{}", copy.display());
    assert_eq!(fs::read_to_string(copy.join("task.md"))?, "Original task");
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    let manager_dir = local.root().join(c.project_runs("sample")).join(number);
    assert!(manager_dir.is_dir());
    fs::write(local.root().join("deliver"), "")?;
    wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["phase"] == "delivered",
    );
    fs::write(local.root().join("archive"), "")?;
    wait_until("trp archive", || {
        fs::read_to_string(local.root().join("archived")).is_ok_and(|s| !s.is_empty())
    });
    let done = wait_progress(&mut c, &wt, |p| {
        p["status"] == "completed" || p["status"] == "blocked"
    });
    assert_eq!(
        done,
        json!({"status":"completed","pending":[]}),
        "{}",
        fs::read_to_string(local.root().join("archived")).unwrap_or_default()
    );
    assert!(detached.iter().all(|pid| !process_running(*pid)));
    assert!(!copy.exists(), "{}", copy.display());
    assert!(!manager_dir.exists());
    assert_eq!(all_terminals(&primary)?, Vec::<Value>::new());
    assert_eq!(all_terminals(&local)?, Vec::<Value>::new());
    let record = call(&mut c, "archive.get", json!({"id":session["id"]}));
    assert_eq!(record["outcome"], "unknown");
    assert_eq!(record["outcomeVerification"], "unverified");
    assert!(
        record["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"].as_str().unwrap().ends_with("/result.md")),
        "{record}"
    );
    Ok(())
}

fn detached_tree_step(directory: &str, inherit_session: bool) -> Value {
    let environment = if inherit_session {
        ""
    } else {
        "unset TROUPE_SESSION TROUPE_PANE"
    };
    json!({"run":["sh","-ec",format!(r#"
cd {directory}
{environment}
setsid sh -ec '
    sleep 300 &
    inherited=$!
    env -i /bin/sleep 300 &
    clean=$!
    (trap "" TERM; cd / && exec env -i /bin/sleep 300) &
    printf "%s\n" "$$" "$inherited" "$clean" "$!" > "$HOME/detached.tmp"
    mv "$HOME/detached.tmp" "$HOME/detached.pids"
    wait
' </dev/null >/dev/null 2>&1 &
"#)]})
}

fn detached_role(core: &HcSession, inherit_session: bool) -> Result<()> {
    fs::write(
        core.root().join("claude.json"),
        json!({"steps":[{"state":"idle"},{"capture_input":"task"},detached_tree_step(".", inherit_session),{"await_file":"never"}]}).to_string(),
    )?;
    Ok(())
}

fn detached_pids(core: &HcSession) -> Result<Vec<u32>> {
    let file = core.root().join("detached.pids");
    wait_until("role spawned a detached process tree", || file.is_file());
    let pids = fs::read_to_string(file)?
        .lines()
        .map(str::parse)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(pids.len(), 4);
    Ok(pids)
}

fn process_running(pid: u32) -> bool {
    fs::read_link(format!("/proc/{pid}/cwd")).is_ok()
}

struct Holder(std::process::Child);

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn manager_archives(core: &HcSession, before_archive: Value) -> Result<()> {
    manager_archives_with_after(
        core,
        before_archive,
        json!([{"await_file":"recover"},{"state":"idle"}]),
    )
}

fn manager_archives_with_after(
    core: &HcSession,
    before_archive: Value,
    after_archive: Value,
) -> Result<()> {
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"never"}]}"#,
    )?;
    let mut steps = vec![
        json!({"state":"idle"}),
        json!({"hook":"SessionStart"}),
        json!({"await_file":"deliver"}),
        json!({"run":["sh","-c",r#"printf 'Result\n' > result.md; trp deliver --file result.md > "$HOME/delivered" 2>&1"#]}),
    ];
    steps.extend(before_archive.as_array().cloned().unwrap_or_default());
    steps.extend([
        json!({"await_file":"archive"}),
        json!({"run":["sh","-c",r#"trp archive > "$HOME/archived" 2>&1"#]}),
    ]);
    steps.extend(after_archive.as_array().cloned().unwrap_or_default());
    steps.push(json!({"await_file":"never"}));
    fs::write(
        core.root().join("codex.json"),
        json!({ "steps": steps }).to_string(),
    )?;
    Ok(())
}

fn deliver(core: &HcSession, c: &mut Client, session: &Value) {
    fs::write(core.root().join("deliver"), "").unwrap();
    wait_until("delivery", || {
        fs::read_to_string(core.root().join("delivered")).is_ok_and(|s| !s.is_empty())
    });
    wait_for(
        || call(c, "session.get", json!({"id":session["id"]})),
        |s| s["phase"] == "delivered",
    );
}

fn manager_runs_archive(core: &HcSession) {
    fs::write(core.root().join("archive"), "").unwrap();
    wait_until("trp archive", || {
        fs::read_to_string(core.root().join("archived")).is_ok_and(|s| !s.is_empty())
    });
}

#[test]
fn an_offline_primary_machine_stops_the_archive_with_a_reconnect_reason() -> Result<()> {
    offline_preflight("role:rd", true)
}

fn managed_writer(
    c: &mut Client,
    primary: &HcSession,
    worker: &HcSession,
) -> Result<(Value, Value, std::path::PathBuf, std::path::PathBuf, String)> {
    let manager = setup(c, primary, "", json!([]));
    let team = claude_team(c, &manager["projectId"], "role:rd");
    let session = c.call(
        "session.create",
        json!({"name":"managed","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let wt = call(
        c,
        "worktree.create",
        json!({"name":"managed","sessionId":session["id"],"primaryMachineId":core_id(worker)}),
    );
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(c, "pane.list", json!({})),
        |p| p[0]["terminal"].is_object(),
    );
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let (repo, dir, branch): (String,String,String) = db.query_row(
        "SELECT c.directory,p.directory,p.branch FROM pane_machine_checkouts p JOIN managed_repository_caches c ON c.machine=p.machine AND c.directory=p.repository WHERE p.worktree=?",
        [wt["id"].as_str()], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    Ok((session, wt, repo.into(), dir.into(), branch))
}

#[test]
fn abandoning_a_managed_writer_at_its_baseline_releases_the_cache() -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    manager_archives(&primary, json!([]))?;
    let (_server, mut c) = control(&primary);
    let (session, wt, cache, checkout, branch) = managed_writer(&mut c, &primary, &worker)?;
    authorize_abandon(&primary, &mut c, &session)?;
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert!(!checkout.exists());
    assert!(cache.is_dir());
    assert!(git(&cache, &["branch", "--list", &branch]).is_empty());
    assert!(git(&primary.root().join("repo"), &["branch", "--list", &branch]).is_empty());
    Ok(())
}

#[test]
fn a_hosted_worker_branch_is_archived_after_merge_without_importing_a_local_branch() -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    manager_archives(&primary, json!([]))?;
    let repo = role_repo(&primary, &[])?;
    let hosted = primary.root().join("hosted.git");
    git(
        primary.root(),
        &[
            "clone",
            "--bare",
            repo.to_str().unwrap(),
            hosted.to_str().unwrap(),
        ],
    );
    git(
        &repo,
        &["remote", "add", "origin", hosted.to_str().unwrap()],
    );
    let (_server, mut c) = control(&primary);
    let (session, wt, cache, checkout, branch) = managed_writer(&mut c, &primary, &worker)?;
    authorize_abandon(&primary, &mut c, &session)?;
    git(
        &checkout,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "worker delivery",
        ],
    );
    git(&checkout, &["push", "origin", &branch]);
    git(
        &cache,
        &["update-ref", "-d", &format!("refs/remotes/origin/{branch}")],
    );
    let head = git(&checkout, &["rev-parse", "HEAD"]).trim().to_owned();
    let set_pr = |status: &str| {
        fs::write(primary.root().join("prs.json"), json!([{"isCrossRepository":false,"number":7,"url":"https://github.com/team/project/pull/7","state":status,"headRefOid":head}]).to_string())
    };
    set_pr("OPEN")?;
    deliver(&primary, &mut c, &session);
    assert!(git(&repo, &["branch", "--list", &branch]).is_empty());
    call(&mut c, "worktree.archive", json!({"id":wt["id"]}));
    let blocked = wait_progress(&mut c, &wt, |p| p["status"] == "blocked");
    assert!(
        blocked["reason"]
            .as_str()
            .unwrap()
            .contains("PRs still open"),
        "{blocked}"
    );
    assert!(git(&repo, &["branch", "--list", &branch]).is_empty());
    set_pr("MERGED")?;
    fs::write(primary.root().join("archive"), "")?;
    fs::write(primary.root().join("recover"), "")?;
    call(&mut c, "worktree.archive", json!({"id":wt["id"]}));
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert!(!checkout.exists());
    for repository in [&repo, &cache, &hosted] {
        assert!(
            git(repository, &["branch", "--list", &branch]).is_empty(),
            "{}",
            repository.display()
        );
    }
    Ok(())
}

#[test]
fn an_offline_role_machine_with_no_git_resources_allows_normal_archive() -> Result<()> {
    offline_preflight("role:expert", false)
}

fn offline_preflight(role: &str, requires_git: bool) -> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let route = local.add_remote("first", &primary)?;
    install(&local)?;
    install(&primary)?;
    role_repo(&primary, &[])?;
    fs::write(
        primary.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"never"}]}"#,
    )?;
    manager_archives(&local, json!([]))?;
    let (_server, mut c) = control(&local);
    let (session, wt) = start_claude_fixture(&mut c, &local, &primary, role, json!([]))?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |p| p[0]["terminal"].is_object(),
    );
    deliver(&local, &mut c, &session);
    drop(route);
    manager_runs_archive(&local);
    let blocked = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    if requires_git {
        assert_eq!(
            blocked,
            json!({"status":"blocked","step":"preflight","reason":format!("Waiting for {} to reconnect", core_id(&primary)),"waitingMachineId":core_id(&primary)}),
        );
    } else {
        assert_eq!(blocked["status"], "completed", "{blocked}");
        assert!(!blocked["pending"].as_array().unwrap().is_empty());
    }
    Ok(())
}

#[test]
fn a_later_stop_resumes_where_it_stopped_and_the_manager_is_not_relaunched_meanwhile() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    manager_archives(&core, json!([]))?;
    let (_server, mut c) = control(&core);
    let (session, wt, pane) = start(&core, &mut c)?;
    let dir = core.root().join("worktrees").join(format!(
        "{}-{}-launch",
        pane["name"].as_str().unwrap(),
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:")
    ));
    deliver(&core, &mut c, &session);
    let mut holders = Vec::new();
    for session in [None, Some("00000000000000000000000000000000")] {
        let mut sleep = Command::new("sleep");
        sleep
            .arg("300")
            .current_dir(&dir)
            .env_remove("TROUPE_SESSION")
            .env_remove("TROUPE_PANE");
        if let Some(session) = session {
            sleep.env("TROUPE_SESSION", session);
        }
        holders.push(Holder(sleep.spawn()?));
    }
    manager_runs_archive(&core);
    let blocked = wait_progress(&mut c, &wt, |p| p["status"] == "blocked");
    assert_eq!(blocked["step"], "checkDirectories", "{blocked}");
    for holder in &mut holders {
        assert!(holder.0.try_wait()?.is_none());
        let expected = format!("{} (process {}: sleep 300)", dir.display(), holder.0.id());
        assert!(
            blocked["reason"].as_str().unwrap().contains(&expected),
            "{blocked}"
        );
    }
    let refused = c.rpc("session.relaunch", json!({"id":session["id"]}));
    assert_eq!(
        refused["error"]["message"], "Cannot relaunch Manager during archival",
        "{refused}"
    );
    let manager = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
    let spare = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"spare","cli":"codex","model":"spare-model","flags":[]}),
    );
    let mut config = manager["config"].clone();
    config["cliOrder"]
        .as_array_mut()
        .unwrap()
        .push(spare["id"].clone());
    call(
        &mut c,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    let before = call(&mut c, "session.get", json!({"id":session["id"]}));
    let refused = c.rpc("session.nextLevel", json!({"id":session["id"]}));
    assert_eq!(
        refused["error"]["message"], "Cannot relaunch Manager during archival",
        "{refused}"
    );
    assert_eq!(
        call(&mut c, "session.get", json!({"id":session["id"]})),
        before
    );
    drop(holders);
    let again = call(&mut c, "worktree.archive", json!({"id":wt["id"]}));
    assert_eq!(
        again["archiveProgress"],
        json!({"status":"running","step":"checkDirectories"}),
        "{again}"
    );
    let done = wait_progress(&mut c, &wt, |p| {
        p["status"] == "completed" || p["status"] == "blocked"
    });
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert!(!dir.exists());
    Ok(())
}

#[test]
fn archive_retry_on_an_older_remote_shows_the_original_holder_then_reaps_after_upgrade()
-> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("old", &remote)?;
    install(&local)?;
    install(&remote)?;
    role_repo(&remote, &[])?;
    manager_archives(&local, json!([]))?;
    detached_role(&remote, true)?;
    let trp = remote.root().join("bin/trp");
    fs::remove_file(&trp)?;
    fs::write(
        &trp,
        format!(
            r#"#!/bin/sh
if [ "$1" = archive-reap ] && [ ! -f "$HOME/upgraded" ]; then
    echo 'unknown subcommand archive-reap' >&2
    touch "$HOME/unsupported"
    exit 1
fi
exec '{TRP}' "$@"
"#
        ),
    )?;
    fs::set_permissions(&trp, fs::Permissions::from_mode(0o755))?;
    let (_server, mut c) = control(&local);
    let (session, wt) = start_claude_fixture(&mut c, &local, &remote, "role:rd", json!([]))?;
    let detached = detached_pids(&remote)?;
    deliver(&local, &mut c, &session);
    manager_runs_archive(&local);
    let paused = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(paused["step"], "checkDirectories", "{paused}");
    assert!(
        paused["reason"]
            .as_str()
            .unwrap()
            .contains(&format!("process {}: sleep 300", detached[1])),
        "{paused}"
    );
    assert!(remote.root().join("unsupported").exists());
    assert!(detached.iter().all(|pid| process_running(*pid)));
    fs::write(remote.root().join("upgraded"), "")?;
    call(&mut c, "worktree.archive", json!({"id":wt["id"]}));
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert!(detached.iter().all(|pid| !process_running(*pid)));
    Ok(())
}

fn stop_holders(blocked: &Value) -> Vec<Value> {
    blocked["holders"].as_array().unwrap().iter().map(|holder| {
        json!({"machineId":holder["machineId"], "pid":holder["pid"], "started":holder["started"]})
    }).collect()
}

#[test]
fn confirmed_holders_stop_the_unmarked_remote_tree_after_upgrade() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&local)?;
    install(&remote)?;
    role_repo(&remote, &[])?;
    manager_archives(&local, json!([]))?;
    detached_role(&remote, false)?;
    let trp = remote.root().join("bin/trp");
    fs::remove_file(&trp)?;
    fs::write(
        &trp,
        format!(
            r#"#!/bin/sh
if [ "$1" = archive-stop-holders ] && [ ! -f "$HOME/upgraded" ]; then
    touch "$HOME/unsupported"
    echo 'unknown subcommand archive-stop-holders' >&2
    exit 1
fi
exec '{TRP}' "$@"
"#
        ),
    )?;
    fs::set_permissions(&trp, fs::Permissions::from_mode(0o755))?;
    let (_server, mut c) = control(&local);
    let (session, wt) = start_claude_fixture(&mut c, &local, &remote, "role:rd", json!([]))?;
    let detached = detached_pids(&remote)?;
    let dir = fs::read_link(format!("/proc/{}/cwd", detached[0]))?;
    assert!(dir.starts_with(remote.root()));
    let extra = (0..4)
        .map(|_| {
            remote
                .command("sleep")
                .arg("300")
                .current_dir(&dir)
                .spawn()
                .map(Holder)
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    deliver(&local, &mut c, &session);
    manager_runs_archive(&local);
    let blocked = wait_progress(&mut c, &wt, |p| p["status"] == "blocked");
    assert_eq!(blocked["step"], "checkDirectories", "{blocked}");
    let holders = blocked["holders"].as_array().unwrap();
    let expected: std::collections::BTreeSet<_> = detached[..3]
        .iter()
        .copied()
        .chain(extra.iter().map(|holder| holder.0.id()))
        .collect();
    let found: std::collections::BTreeSet<_> = holders
        .iter()
        .map(|holder| holder["pid"].as_u64().unwrap() as u32)
        .collect();
    assert_eq!(found, expected, "{blocked}");
    assert!(
        blocked["reason"]
            .as_str()
            .unwrap()
            .contains("7 processes total")
    );
    let machine = core_id(&remote);
    for holder in holders {
        assert_eq!(holder["machineId"], machine);
        assert_eq!(holder["cwd"], dir.to_str().unwrap());
        assert!(holder["command"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(holder["started"].as_str().is_some_and(|s| !s.is_empty()));
    }
    let mut targets = stop_holders(&blocked);
    for (field, value) in [
        ("machineId", json!(core_id(&local))),
        ("pid", json!(1)),
        ("started", json!("stale")),
        ("started", json!("")),
    ] {
        let mut forged = targets[0].clone();
        forged[field] = value;
        let refused = c.rpc(
            "worktree.archive",
            json!({"id":wt["id"],"stopHolders":[targets[0],forged]}),
        );
        assert_eq!(refused["error"]["code"], -32602, "{refused}");
        assert_eq!(progress(&mut c, &wt), blocked);
    }
    targets.push(targets[0].clone());
    let request = json!({"id":wt["id"],"stopHolders":targets});
    call(&mut c, "worktree.archive", request.clone());
    let paused = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(paused["step"], "checkDirectories", "{paused}");
    assert_eq!(paused["holders"].as_array().unwrap().len(), expected.len());
    assert!(remote.root().join("unsupported").is_file());
    assert!(expected.iter().all(|pid| process_running(*pid)));
    fs::write(remote.root().join("upgraded"), "")?;
    call(&mut c, "worktree.archive", request);
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert!(
        expected
            .iter()
            .chain(&detached[3..])
            .all(|pid| !process_running(*pid))
    );
    assert!(!dir.exists());
    Ok(())
}

#[test]
fn abandon_confirms_a_holder_then_finishes_removing_the_worktree() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    manager_archives(&core, json!([]))?;
    detached_role(&core, false)?;
    let (_server, mut c) = control(&core);
    let (session, wt, _) = start(&core, &mut c)?;
    let detached = detached_pids(&core)?;
    let dir = fs::read_link(format!("/proc/{}/cwd", detached[0]))?;
    authorize_abandon(&core, &mut c, &session)?;
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    let blocked = wait_progress(&mut c, &wt, |p| p["status"] == "blocked");
    assert_eq!(blocked["step"], "checkDirectories", "{blocked}");
    let parent = stop_holders(&blocked)
        .into_iter()
        .find(|t| t["pid"] == detached[0])
        .unwrap();
    call(
        &mut c,
        "worktree.abandon",
        json!({"id":wt["id"],"stopHolders":[parent]}),
    );
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert_eq!(
        call(&mut c, "archive.get", json!({"id":session["id"]}))["outcome"],
        "abandoned"
    );
    assert!(detached.iter().all(|pid| !process_running(*pid)));
    assert!(!dir.exists());
    Ok(())
}

#[test]
fn a_failed_pull_request_query_stops_the_archive_at_the_first_step() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let gh = core.root().join("bin/gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
case "$*" in
 "auth status --hostname github.com --active") exit 0;;
 "pr list -R github.com/team/project --state all --json "*" --limit 1") echo '[]';;
 *) exit 4;;
esac
"#,
    )?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    manager_archives(&core, json!([]))?;
    let (_server, mut c) = control(&core);
    let (session, wt, _) = start(&core, &mut c)?;
    let manager = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut cfg = project["config"].clone();
    cfg["hostingUrl"] = json!("https://github.com/team/project.git");
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":cfg}),
    );
    let checked = call(&mut c, "project.checkHosting", json!({"id":project["id"]}));
    assert_eq!(checked["hostingAccess"], "ready");
    deliver(&core, &mut c, &session);
    manager_runs_archive(&core);
    let blocked = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(blocked["status"], "blocked", "{blocked}");
    assert_eq!(blocked["step"], "preflight", "{blocked}");
    for method in ["worktree.archive", "worktree.abandon"] {
        let denied = c.rpc(
            method,
            json!({"id":wt["id"],"stopHolders":[{
                "machineId":core_id(&core),"pid":1,"started":"unlisted"
            }]}),
        );
        assert_eq!(denied["error"]["code"], -32602, "{denied}");
        assert_eq!(progress(&mut c, &wt), blocked);
    }
    assert!(
        blocked["reason"]
            .as_str()
            .unwrap()
            .contains("Cannot read delivery PR status"),
        "{blocked}"
    );
    assert_eq!(
        call(&mut c, "session.get", json!({"id":session["id"]}))["phase"],
        "delivered"
    );
    Ok(())
}

#[test]
fn the_archive_keeps_waiting_while_the_manager_reports_an_error() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    manager_archives(&core, json!([{"state":"error"}]))?;
    let (_server, mut c) = control(&core);
    let (session, wt, _) = start(&core, &mut c)?;
    deliver(&core, &mut c, &session);
    manager_runs_archive(&core);
    wait_progress(&mut c, &wt, |p| {
        p["status"] == "running" && p["step"] == "stopManager"
    });
    let role = call(&mut c, "pane.list", json!({}))[0].clone();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "UPDATE pane_launches SET pending_cause='\"rateLimit\"',pending_level=profile_index WHERE pane=?",
        [role["id"].as_str().unwrap()],
    )?;
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(3));
    assert_eq!(
        progress(&mut c, &wt),
        json!({"status":"running","step":"stopManager"})
    );
    let pending: Option<String> = db.query_row(
        "SELECT pending_cause FROM pane_launches WHERE pane=?",
        [role["id"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(pending.as_deref(), Some("\"rateLimit\""));
    for method in ["pane.resume", "pane.resumeAutomatic", "pane.nextLevel"] {
        let refused = c.rpc(method, json!({"id":role["id"]}));
        assert_eq!(
            refused["error"]["message"], "Cannot switch or resume this Pane during archival",
            "{method} {refused}"
        );
    }
    assert_eq!(call(&mut c, "pane.get", json!({"id":role["id"]})), role);
    fs::write(core.root().join("recover"), "")?;
    let done = wait_progress(&mut c, &wt, |p| {
        p["status"] == "completed" || p["status"] == "blocked"
    });
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    Ok(())
}

#[test]
fn a_manager_stuck_in_error_is_interrupted_and_the_reason_says_so() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    manager_archives(&core, json!([{"state":"error"}]))?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_ARCHIVE_WAIT_SECS", "2")]);
    let (session, wt, _) = start(&core, &mut c)?;
    deliver(&core, &mut c, &session);
    manager_runs_archive(&core);
    let blocked = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(
        blocked,
        json!({"status":"blocked","step":"stopManager","reason":"Manager remained in an error state for 2 seconds and was interrupted","waitingMachineId":null}),
    );
    Ok(())
}

#[test]
fn an_unexpected_error_stops_at_its_step_and_the_project_cleanup_runs_once() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    manager_archives(&core, json!([]))?;
    let (_server, mut c) = control(&core);
    let (session, wt, _) = start(&core, &mut c)?;
    let cleaned = core.root().join("cleaned");
    let outside = core.root().join("outside.db");
    fs::write(&outside, "x")?;
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "UPDATE preparations SET plan=json_set(plan,'$.cleanup',?1) WHERE id=?2",
        rusqlite::params![
            format!("echo run >> '{}'; echo Cleaned", cleaned.display()),
            wt["id"].as_str().unwrap()
        ],
    )?;
    db.execute(
        "INSERT INTO worktree_resources VALUES(?1,'project',?2)",
        rusqlite::params![wt["id"].as_str().unwrap(), outside.to_str().unwrap()],
    )?;
    db.execute_batch(
        r#"CREATE TRIGGER fail_finalize BEFORE UPDATE ON runtime_entities
           WHEN NEW.kind='worktree' AND NEW.value LIKE '%"step":"finalize"%'
           BEGIN SELECT RAISE(ABORT,'disk I/O error'); END;"#,
    )?;
    deliver(&core, &mut c, &session);
    manager_runs_archive(&core);
    let blocked = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(
        blocked,
        json!({"status":"blocked","step":"cleanup","reason":"This step failed. See the control plane log for details.","waitingMachineId":null}),
    );
    assert_eq!(fs::read_to_string(&cleaned)?, "run\n");
    db.execute_batch("DROP TRIGGER fail_finalize;")?;
    let again = call(&mut c, "worktree.archive", json!({"id":wt["id"]}));
    assert_eq!(
        again["archiveProgress"],
        json!({"status":"running","step":"cleanup"}),
        "{again}"
    );
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert_eq!(fs::read_to_string(&cleaned)?, "run\n");
    assert!(outside.exists());
    let record = call(&mut c, "archive.get", json!({"id":session["id"]}));
    let leftovers = record["leftovers"].as_array().unwrap();
    assert!(
        leftovers
            .iter()
            .any(|l| l["path"] == outside.to_str().unwrap() && l["branch"].is_null()),
        "{record}"
    );
    assert!(
        record["summary"]
            .to_string()
            .contains("Outside Project directory. Nothing deleted."),
        "{record}"
    );
    Ok(())
}

#[test]
fn a_session_with_a_legacy_delivery_timestamp_stays_delivered_when_viewed() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    gh(&core)?;
    fs::write(
        core.root().join("prs.json"),
        json!([{"isCrossRepository":false,"number":7,"url":"https://github.com/team/project/pull/7","state":"MERGED"}])
            .to_string(),
    )?;
    manager_archives(&core, json!([]))?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_DELIVERY_CHECK_SECS", "1")]);
    let (session, wt, _) = start(&core, &mut c)?;
    let manager = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut cfg = project["config"].clone();
    cfg["hostingUrl"] = json!("https://github.com/team/project.git");
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":cfg}),
    );
    let checked = call(&mut c, "project.checkHosting", json!({"id":project["id"]}));
    assert_eq!(checked["hostingAccess"], "ready");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    deliver(&core, &mut c, &session);
    db.execute(
        "INSERT INTO archive_jobs(worktree,session,delivered_at) VALUES(?,?,'2000-01-01T00:00:00Z')",
        rusqlite::params![wt["id"].as_str().unwrap(), session["id"].as_str().unwrap()],
    )?;
    assert_eq!(progress(&mut c, &wt)["status"], "notStarted");
    view_delivered_worktree(&core, &mut c, &session, &wt);
    Ok(())
}

#[test]
fn a_role_that_fails_while_archiving_is_not_switched_to_the_next_level() -> Result<()> {
    frozen_role(
        false,
        &[("claude", "level-claude"), ("agy", "level-agy")],
        "You've hit your session limit · resets 3pm",
    )?;
    Ok(())
}

#[test]
fn abandonment_waiting_for_prs_allows_manager_chat_but_keeps_panes_and_models_frozen() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    let message = "Please check the remaining PR";
    super::fallback::script(
        &core,
        "codex",
        json!([
            {"screen":"» Ask Codex to do anything\n  Context 10% used · Fast"},
            {"state":"idle"},{"capture_input":"notice","through":"--prs-closed"},
            {"state":"working"},{"state":"idle"},{"capture_input":"answer","through":message},
            {"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    super::fallback::script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"task"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, wt, pane) = start(&core, &mut c)?;
    let waiting = call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    assert_eq!(waiting["archiveProgress"]["status"], "blocked");
    assert_eq!(waiting["archiveProgress"]["step"], "preflight");
    assert!(super::fallback::capture(&core, "notice").contains("--prs-closed"));
    let input = json!({"sessionId":session["id"],"text":message});
    call(&mut c, "conversation.send", input.clone());
    assert!(super::fallback::capture(&core, "answer").contains(message));
    for (method, params) in [
        (
            "pane.create",
            json!({"worktreeId":wt["id"],"role":null,"name":""}),
        ),
        ("pane.nextLevel", json!({"id":pane["id"]})),
        (
            "cliProfile.switch",
            json!({"target":{"kind":"manager","sessionId":session["id"]},"profileId":pane["currentProfileId"]}),
        ),
    ] {
        let error = c.rpc(method, params);
        assert_eq!(error["error"]["code"], -32602, "{method}: {error}");
        assert!(
            error["error"]["message"]
                .as_str()
                .unwrap()
                .contains("archiv"),
            "{method}: {error}"
        );
    }
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    for progress in [
        json!({"status":"notStarted"}),
        json!({"status":"running","step":"preflight"}),
        json!({"status":"blocked","step":"readConversation","reason":"Read failed","waitingMachineId":null}),
    ] {
        db.execute(
            "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json(?)) WHERE kind='worktree' AND id=?",
            rusqlite::params![progress.to_string(),wt["id"].as_str()],
        )?;
        let error = c.rpc("conversation.send", input.clone());
        assert_eq!(
            error["error"]["message"], "This session is being archived",
            "{progress}: {error}"
        );
    }
    Ok(())
}

#[test]
fn abandonment_freezes_automatic_switching_while_waiting_for_pr_confirmation() -> Result<()> {
    frozen_role(
        true,
        &[("claude", "level-claude"), ("agy", "level-agy")],
        "You've hit your session limit · resets 3pm",
    )?;
    Ok(())
}

#[test]
fn rate_limit_during_abandonment_explains_the_freeze_and_keeps_the_reset_time() -> Result<()> {
    let pane = frozen_role(
        true,
        &[("claude", "level-claude"), ("agy", "level-agy")],
        "Claude AI usage limit reached|4102444800",
    )?;
    let activity = &pane["state"]["activity"];
    assert_eq!(
        activity["message"],
        "Automatic fallback disabled during archival"
    );
    assert_eq!(
        activity["quotaExhausted"]["resetsAt"],
        "2100-01-01T00:00:00Z"
    );
    Ok(())
}

#[test]
fn exhausted_order_during_abandonment_reports_quota_exhausted_without_auto_resume() -> Result<()> {
    let pane = frozen_role(
        true,
        &[("claude", "level-claude-1"), ("claude", "level-claude-2")],
        "Claude AI usage limit reached|4102444800",
    )?;
    let activity = &pane["state"]["activity"];
    assert_eq!(
        activity["message"],
        "All configured models have reached their usage limits."
    );
    assert_eq!(
        activity["quotaExhausted"]["resetsAt"],
        "2100-01-01T00:00:00Z"
    );
    assert_eq!(activity["actions"], json!(["relaunch"]));
    Ok(())
}

fn frozen_role(abandon: bool, levels: &[(&str, &str)], limit_message: &str) -> Result<Value> {
    let core = HcSession::start()?;
    install(&core)?;
    super::fallback::script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"initial-input"},
            {"await_file":"limit"},
            {"hook":"StopFailure","fields":{"error":"rate_limit","last_assistant_message":limit_message}},
            {"await_file":"hold"}]),
        0,
    )?;
    super::fallback::script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = super::quota::levels_for_role(&core, &mut c, levels, "role:rd")?;
    wait_until("claude got its task", || {
        core.root().join("initial-input").exists()
    });
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    if abandon {
        let wt = call(&mut c, "worktree.abandon", json!({"id":pane["worktreeId"]}));
        assert_eq!(wt["archiveProgress"]["status"], "blocked");
    } else {
        let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
        db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"running\",\"step\":\"stopManager\"}')) WHERE id=?",
        [pane["worktreeId"].as_str().unwrap()],
    )?;
    }
    fs::write(core.root().join("limit"), "")?;
    let held = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "blocked",
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(2));
    assert_eq!(held["currentProfileId"], profiles[0]["id"], "{held}");
    assert!(!core.root().join("next-launch").exists());
    assert!(
        call(&mut c, "pane.get", json!({"id":pane["id"]}))["terminal"].is_null(),
        "{held}"
    );
    Ok(held)
}

struct FrozenRepeatedErrors {
    client: Client,
    _server: support::Process,
    core: HcSession,
    wt: Value,
    pane: Value,
    profiles: Vec<Value>,
    initial_terminal: String,
}

#[test]
fn repeated_errors_during_archive_explain_why_the_role_stopped() -> Result<()> {
    repeated_errors_while_frozen(
        false,
        &[("claude", "level-claude"), ("agy", "level-agy")],
        json!([{"await_file":"recover"},{"state":"idle"}]),
        "Automatic fallback disabled during archival",
    )?;
    Ok(())
}

#[test]
fn repeated_errors_during_abandonment_explain_why_the_role_stopped() -> Result<()> {
    repeated_errors_while_frozen(
        true,
        &[("claude", "level-claude"), ("agy", "level-agy")],
        json!([{"await_file":"recover"},{"state":"idle"}]),
        "Automatic fallback disabled during archival",
    )?;
    Ok(())
}

#[test]
fn single_level_repeated_errors_while_frozen_report_no_available_cli() -> Result<()> {
    repeated_errors_while_frozen(
        true,
        &[("claude", "level-claude")],
        json!([{"await_file":"recover"},{"state":"idle"}]),
        "No CLI available in the configured order",
    )?;
    Ok(())
}

#[test]
fn a_frozen_role_can_be_relaunched_after_ordinary_archive_stops_in_an_early_step() -> Result<()> {
    let mut frozen = repeated_errors_while_frozen(
        false,
        &[("claude", "level-claude"), ("agy", "level-agy")],
        json!([
            {"await_file":"block-manager"},
            {"state":"blocked","kind":"permission","msg":"Confirmation required"}
        ]),
        "Automatic fallback disabled during archival",
    )?;
    fs::write(frozen.core.root().join("block-manager"), "")?;
    let blocked = wait_progress(&mut frozen.client, &frozen.wt, |p| p["status"] == "blocked");
    assert_eq!(blocked["step"], "stopManager", "{blocked}");
    let still_stopped = call(
        &mut frozen.client,
        "pane.get",
        json!({"id":frozen.pane["id"]}),
    );
    assert!(still_stopped["terminal"].is_null(), "{still_stopped}");
    assert_eq!(
        still_stopped["state"]["activity"]["message"],
        "Automatic fallback disabled during archival"
    );
    super::fallback::script(
        &frozen.core,
        "claude",
        json!([{"capture_launch":"relaunch-started"},{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"relaunch-task"},{"await_file":"hold"}]),
        0,
    )?;
    let relaunched = call(
        &mut frozen.client,
        "pane.relaunch",
        json!({"id":frozen.pane["id"]}),
    );
    assert_eq!(relaunched["id"], frozen.pane["id"]);
    super::fallback::capture(&frozen.core, "relaunch-started");
    super::fallback::capture(&frozen.core, "relaunch-task");
    let live = wait_for(
        || {
            call(
                &mut frozen.client,
                "pane.get",
                json!({"id":frozen.pane["id"]}),
            )
        },
        |p| p["terminal"]["hcTerminalId"].is_string() && p["state"]["activity"]["kind"] == "idle",
    );
    assert_ne!(live["terminal"]["hcTerminalId"], frozen.initial_terminal);
    assert_eq!(live["currentProfileId"], frozen.profiles[0]["id"]);
    assert!(!frozen.core.root().join("next-launch").exists());
    Ok(())
}

fn repeated_errors_while_frozen(
    abandon: bool,
    levels: &[(&str, &str)],
    after_archive: Value,
    expected_message: &str,
) -> Result<FrozenRepeatedErrors> {
    let core = HcSession::start()?;
    install(&core)?;
    manager_archives_with_after(&core, json!([{"state":"working"}]), after_archive)?;
    super::fallback::script(
        &core,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"task"},
            {"await_file":"fail"},
            {"hook":"StopFailure","fields":{"error":"server_error"}},
            {"hook":"StopFailure","fields":{"error":"server_error"}},
            {"await_file":"hold"}]),
        0,
    )?;
    super::fallback::script(
        &core,
        "agy",
        json!([{"capture_launch":"next-launch"},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let profiles = super::quota::levels_for_role(&core, &mut c, levels, "role:rd")?;
    super::fallback::capture(&core, "task");
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    let initial_terminal = pane["terminal"]["hcTerminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    let wt = call(&mut c, "worktree.get", json!({"id":pane["worktreeId"]}));
    if abandon {
        let waiting = call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
        assert_eq!(waiting["archiveProgress"]["status"], "blocked");
    } else {
        let session = call(&mut c, "session.get", json!({"id":pane["sessionId"]}));
        deliver(&core, &mut c, &session);
        manager_runs_archive(&core);
        wait_progress(&mut c, &wt, |p| {
            p["status"] == "running" && p["step"] == "stopManager"
        });
    }
    fs::write(core.root().join("fail"), "")?;
    let stopped = wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["terminal"].is_null() && p["state"]["activity"]["kind"] == "blocked",
    );
    assert_eq!(stopped["currentProfileId"], profiles[0]["id"]);
    let activity = &stopped["state"]["activity"];
    assert_eq!(activity["message"], expected_message);
    assert!(activity["quotaExhausted"].is_null());
    assert_eq!(activity["actions"], json!(["relaunch"]));
    let refused = c.rpc("pane.relaunch", json!({"id":pane["id"]}));
    assert_eq!(
        refused["error"]["message"],
        "Cannot relaunch this Pane during archival"
    );
    Ok(FrozenRepeatedErrors {
        core,
        _server,
        client: c,
        wt,
        pane,
        profiles,
        initial_terminal,
    })
}

pub(super) fn authorize_abandon(core: &HcSession, c: &mut Client, session: &Value) -> Result<()> {
    gh(core)?;
    fs::write(core.root().join("prs.json"), "[]")?;
    let m = call(c, "manager.get", json!({"id":session["managerId"]}));
    let project = call(c, "project.get", json!({"id":m["projectId"]}));
    let mut cfg = project["config"].clone();
    cfg["hostingUrl"] = json!("https://github.com/team/project.git");
    call(
        c,
        "project.update",
        json!({"id":m["projectId"],"config":cfg}),
    );
    assert_eq!(
        c.call(
            "project.checkHosting",
            json!({"id":m["projectId"]}),
            std::time::Duration::from_secs(30),
        )["hostingAccess"],
        "ready"
    );
    Ok(())
}

#[test]
fn withdrawing_an_executing_worktree_stops_roles_and_removes_its_clean_branch() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    manager_archives(&core, json!([]))?;
    let (_server, mut c) = control(&core);
    let (session, wt, pane) = start(&core, &mut c)?;
    let branch = branch_of(&session, &pane);
    let repo = core.root().join("repo");
    assert!(git(&repo, &["branch", "--list", &branch]).contains(&branch));
    authorize_abandon(&core, &mut c, &session)?;
    call(&mut c, "worktree.withdraw", json!({"id":wt["id"]}));
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert_eq!(
        call(&mut c, "archive.get", json!({"id":session["id"]}))["outcome"],
        "abandoned"
    );
    let board = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"],"mode":"current"}),
    );
    let milestones = board["archiveSummary"]["keyMilestones"].as_array().unwrap();
    let kinds: Vec<_> = milestones.iter().map(|e| &e["kind"]).collect();
    assert_eq!(
        json!(kinds),
        json!(["worktreeStarted", "abandoned", "archived"])
    );
    assert_eq!(
        board["archiveSummary"]["finalRev"],
        milestones.last().unwrap()["rev"]
    );
    assert_eq!(board["summary"]["latestKind"], "archived");
    assert!(all_terminals(&core)?.is_empty());
    assert!(git(&repo, &["branch", "--list", &branch]).is_empty());
    Ok(())
}

#[test]
fn abandoned_unpushed_work_stays_until_the_selected_leftover_is_deleted() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    manager_archives(&core, json!([]))?;
    let (_server, mut c) = control(&core);
    let (session, wt, pane) = start(&core, &mut c)?;
    let repo = core.root().join("repo");
    let branch = branch_of(&session, &pane);
    let dir = core
        .root()
        .join("worktrees")
        .join(branch.trim_start_matches("troupe/").replace('/', "-"));
    git(
        &dir,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "local work",
        ],
    );
    authorize_abandon(&core, &mut c, &session)?;
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done["status"], "completed", "{done}");
    assert!(dir.is_dir());
    let archive = call(&mut c, "archive.get", json!({"id":session["id"]}));
    let item = &archive["leftovers"][0];
    assert_eq!(item["path"], dir.to_str().unwrap());
    assert_eq!(item["branch"], branch);
    assert_eq!(item["canDelete"], true);
    call(
        &mut c,
        "archive.deleteLeftover",
        json!({"sessionId":session["id"],"leftoverId":item["id"]}),
    );
    assert!(!dir.exists());
    assert!(git(&repo, &["branch", "--list", &branch]).is_empty());
    assert_eq!(
        call(&mut c, "archive.get", json!({"id":session["id"]}))["leftovers"],
        json!([])
    );
    Ok(())
}

#[test]
fn abandoned_uncommitted_changes_are_deletable_only_at_the_recorded_head() -> Result<()> {
    for advance in [false, true] {
        let core = HcSession::start()?;
        install(&core)?;
        manager_archives(&core, json!([]))?;
        let (_server, mut c) = control(&core);
        let (session, wt, pane) = start(&core, &mut c)?;
        authorize_abandon(&core, &mut c, &session)?;
        let repo = core.root().join("repo");
        let branch = branch_of(&session, &pane);
        let dir = core
            .root()
            .join("worktrees")
            .join(branch.trim_start_matches("troupe/").replace('/', "-"));
        let head = git(&dir, &["rev-parse", "HEAD"]);
        fs::write(dir.join("work.md"), "Keep changes")?;
        call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
        assert_eq!(
            wait_progress(&mut c, &wt, |p| p["status"] != "running")["status"],
            "completed"
        );
        let record = call(&mut c, "archive.get", json!({"id":session["id"]}));
        let item = &record["leftovers"][0];
        assert_eq!(item["canDelete"], true);
        assert_eq!(item["headSha"], head.trim());
        assert_eq!(item["reason"], "Uncommitted changes");
        assert_eq!(fs::read_to_string(dir.join("work.md"))?, "Keep changes");
        assert!(git(&repo, &["branch", "--list", &branch]).contains(&branch));
        if advance {
            git(
                &dir,
                &[
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@example.org",
                    "commit",
                    "--allow-empty",
                    "-m",
                    "later",
                ],
            );
        }
        let reply = c.rpc(
            "archive.deleteLeftover",
            json!({"sessionId":session["id"],"leftoverId":item["id"]}),
        );
        if advance {
            assert_eq!(
                reply["error"]["message"],
                "New commits since abandonment. Nothing deleted."
            );
            let record = call(&mut c, "archive.get", json!({"id":session["id"]}));
            assert_eq!(
                record["leftovers"][0]["reason"],
                "New commits since abandonment. Nothing deleted."
            );
            assert!(dir.is_dir());
            assert!(git(&repo, &["branch", "--list", &branch]).contains(&branch));
        } else {
            assert!(reply.get("error").is_none(), "{reply}");
            assert!(!dir.exists());
            assert!(git(&repo, &["branch", "--list", &branch]).is_empty());
        }
    }
    Ok(())
}

#[test]
fn abandoning_during_role_launch_stops_the_terminal_without_sending_its_first_message() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"capture_launch":"started"},{"await_file":"ready"},{"state":"idle"},{"capture_input":"first-message"},{"await_file":"never"}]}"#,
    )?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"await_file":"confirm"},{"run":["trp","worktree","abandon","--prs-closed"]},{"state":"idle"},{"await_file":"never"}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let (_, wt) = start_claude_fixture(&mut c, &core, &core, "role:rd", json!([]))?;
    wait_until("role terminal started", || {
        core.root().join("started").exists()
    });
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| panes[0]["terminal"].is_object(),
    );
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    let blocked = wait_progress(&mut c, &wt, |p| p["status"] == "blocked");
    assert!(blocked["reason"].as_str().unwrap().contains("--prs-closed"));
    fs::write(core.root().join("ready"), "")?;
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(10));
    assert!(!core.root().join("first-message").exists());
    fs::write(core.root().join("confirm"), "")?;
    assert_eq!(
        wait_progress(&mut c, &wt, |p| p["status"] == "completed")["pending"],
        json!([])
    );
    assert!(!core.root().join("first-message").exists());
    let left = all_terminals(&core)?;
    assert!(left.is_empty(), "{left:#?}");
    Ok(())
}

#[test]
fn retry_records_a_reason_backs_off_and_continues_with_later_worktrees() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let db_path = core.root().join("data/state.sqlite3");
    let (server, client) = control(&core);
    drop(client);
    drop(server);
    let db = rusqlite::Connection::open(&db_path)?;
    let machine = core_id(&core);
    let core_id = machine.strip_prefix("machine:").unwrap().to_owned();
    db.execute(
        "INSERT INTO archive_debts(worktree,machine,core,action,payload,next_retry)
         VALUES('wt:failed',?1,?2,'Broken task','{',0)",
        rusqlite::params![machine, core_id],
    )?;
    db.execute(
        "INSERT INTO archive_debts(worktree,machine,core,action,payload,next_retry)
         VALUES('wt:later',?1,?2,'Read final conversation',?3,0)",
        rusqlite::params![machine, core_id, json!("Conversation").to_string()],
    )?;
    drop(db);
    let (server, client) = control(&core);
    drop(client);
    wait_until("later Worktree debt", || {
        rusqlite::Connection::open(&db_path)
            .and_then(|db| {
                db.query_row(
                    "SELECT count(*) FROM archive_debts WHERE worktree='wt:later'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
            })
            .is_ok_and(|count| count == 0)
    });
    let db = rusqlite::Connection::open(&db_path)?;
    let (reason, delay): (Option<String>, i64) = db.query_row(
        "SELECT reason,retry_delay FROM archive_debts WHERE worktree='wt:failed'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert!(
        reason
            .as_deref()
            .is_some_and(|r| r.contains("cleanup task")),
        "{reason:?}"
    );
    assert_eq!(delay, 2);
    drop(db);
    drop(server);

    let db = rusqlite::Connection::open(&db_path)?;
    db.execute(
        "UPDATE archive_debts SET payload=?1,next_retry=unixepoch()+60
         WHERE worktree='wt:failed'",
        [json!("Conversation").to_string()],
    )?;
    drop(db);
    let (server, client) = control(&core);
    drop(client);
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(4));
    let db = rusqlite::Connection::open(&db_path)?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM archive_debts WHERE worktree='wt:failed'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    drop(db);
    drop(server);

    let db = rusqlite::Connection::open(&db_path)?;
    db.execute(
        "UPDATE archive_debts SET next_retry=0 WHERE worktree='wt:failed'",
        [],
    )?;
    drop(db);
    let (server, client) = control(&core);
    drop(client);
    wait_until("failed Worktree debt", || {
        rusqlite::Connection::open(&db_path)
            .and_then(|db| {
                db.query_row(
                    "SELECT count(*) FROM archive_debts WHERE worktree='wt:failed'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
            })
            .is_ok_and(|count| count == 0)
    });
    drop(server);
    Ok(())
}

#[test]
fn offline_role_cleanup_survives_archive_and_restart_and_finishes_on_reconnect() -> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let route = local.add_remote("first", &primary)?;
    install(&local)?;
    install(&primary)?;
    role_repo(
        &primary,
        &[("worker-only", "independent integration branch")],
    )?;
    manager_archives(&local, json!([]))?;
    fs::write(
        primary.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"state":"blocked","kind":"permission","msg":"Continue?"},{"await_file":"never"}]}"#,
    )?;
    let (server, mut c) = control(&local);
    let (session, wt) = start_claude_fixture(&mut c, &local, &primary, "role:rd", json!([]))?;
    wait_until("remote role", || primary.root().join("task").exists());
    let pane = wait_for(
        || call(&mut c, "pane.list", json!({}))[0].clone(),
        |pane| pane["state"]["activity"]["kind"] == "blocked",
    );
    authorize_abandon(&local, &mut c, &session)?;
    drop(route);
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done["status"], "completed", "{done}");
    let record = call(&mut c, "archive.get", json!({"id":session["id"]}));
    assert_eq!(
        call(&mut c, "session.get", json!({"id":session["id"]}))["phase"],
        "archived"
    );
    let final_rev = record["boardSummary"]["finalRev"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!record["pending"].as_array().unwrap().is_empty());
    assert!(
        record["pending"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["machineId"] == core_id(&primary))
    );
    assert!(all_terminals(&local)?.is_empty());
    drop(c);
    drop(server);
    let db_path = local.root().join("data/state.sqlite3");
    let db = rusqlite::Connection::open(&db_path)?;
    let (row, payload): (i64, String) = db.query_row(
        "SELECT rowid,payload FROM archive_debts WHERE worktree=? ORDER BY rowid LIMIT 1",
        [&wt["id"].as_str().unwrap()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    db.execute(
        "UPDATE archive_debts SET payload='{',next_retry=0 WHERE rowid=?",
        [row],
    )?;
    drop(db);
    let (server, c) = control(&local);
    let route = local.add_remote("returned-broken", &primary)?;
    wait_until("cleanup reason in archive record", || {
        rusqlite::Connection::open(&db_path)
            .and_then(|db| {
                db.query_row(
                    "SELECT reason FROM archive_debts WHERE rowid=?",
                    [row],
                    |r| r.get::<_, Option<String>>(0),
                )
            })
            .ok()
            .flatten()
            .is_some_and(|reason| reason.contains("Cannot read cleanup task"))
    });
    drop(c);
    drop(server);
    drop(route);
    let (server, mut c) = control(&local);
    let record = call(&mut c, "archive.get", json!({"id":session["id"]}));
    assert!(record["pending"].as_array().unwrap().iter().any(|item| {
        item["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("Cannot read cleanup task"))
    }));
    drop(c);
    drop(server);
    let db = rusqlite::Connection::open(&db_path)?;
    db.execute(
        "UPDATE archive_debts SET payload=?1,next_retry=0 WHERE rowid=?2",
        rusqlite::params![payload, row],
    )?;
    drop(db);
    let (_server, mut c) = control(&local);
    let _route = local.add_remote("returned", &primary)?;
    let done = wait_progress(&mut c, &wt, |p| p["pending"] == json!([]));
    assert_eq!(done["status"], "completed");
    assert_eq!(
        call(&mut c, "archive.get", json!({"id":session["id"]}))["pending"],
        json!([])
    );
    let closed = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(closed["state"]["kind"], "closed");
    let board = call(
        &mut c,
        "board.read",
        json!({"mode":"current","sessionId":session["id"]}),
    );
    assert_eq!(board["archiveSummary"]["finalRev"], final_rev);
    assert_eq!(
        board["events"].as_array().unwrap().last().unwrap()["rev"],
        final_rev
    );
    assert!(all_terminals(&primary)?.is_empty());
    assert!(
        git(
            &primary.root().join("repo"),
            &["branch", "--list", "troupe/*"]
        )
        .is_empty()
    );
    Ok(())
}

#[test]
fn withdrawing_during_preparation_cleans_the_resources_already_created() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    manager_archives(&core, json!([]))?;
    let repo = role_repo(&core, &[])?;
    let (_server, mut c) = control(&core);
    let m = setup(
        &mut c,
        &core,
        r#"touch "$HOME/preparing"; exec sleep 300"#,
        json!([]),
    );
    let (session, wt) = start_claude_team(&mut c, &core, &core, "role:rd", &m)?;
    wait_until("preparation command", || {
        core.root().join("preparing").exists()
    });
    authorize_abandon(&core, &mut c, &session)?;
    call(&mut c, "worktree.withdraw", json!({"id":wt["id"]}));
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert_eq!(
        call(&mut c, "archive.get", json!({"id":session["id"]}))["outcome"],
        "abandoned"
    );
    assert!(git(&repo, &["branch", "--list", "troupe/*"]).is_empty());
    assert!(all_terminals(&core)?.is_empty());
    assert!(!core.root().join("task").exists());
    Ok(())
}

#[test]
fn offline_manager_and_roles_finish_cleanup_even_if_the_archived_session_is_deleted() -> Result<()>
{
    for removal in [None, Some("worktree.delete"), Some("project.delete")] {
        let local = HcSession::start()?;
        let remote = HcSession::start()?;
        let route = local.add_remote("away", &remote)?;
        install(&remote)?;
        install(&local)?;
        role_repo(&remote, &[])?;
        manager_archives(&remote, json!([]))?;
        detached_role(&remote, true)?;
        let (server, mut c) = control(&local);
        let (session, wt) = start_claude_fixture(&mut c, &remote, &remote, "role:rd", json!([]))?;
        wait_until("role task", || remote.root().join("task").exists());
        let detached = detached_pids(&remote)?;
        let parent = session["managerTerminal"]["hcTerminalId"]
            .as_str()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap();
        run_child(&remote, parent)?;
        authorize_abandon(&local, &mut c, &session)?;
        drop(route);
        call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
        let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
        assert_eq!(done["status"], "completed", "{done}");
        assert!(!done["pending"].as_array().unwrap().is_empty());
        let manager = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
        let project = json!({"id":manager["projectId"]});
        call(&mut c, "project.close", project.clone());
        if let Some(method) = removal {
            let input = if method == "project.delete" {
                project
            } else {
                json!({"id":wt["id"]})
            };
            call(&mut c, method, input);
        }
        drop(c);
        drop(server);
        assert!(detached.iter().all(|pid| process_running(*pid)));
        let (_server, mut c) = control(&local);
        let _route = local.add_remote("away", &remote)?;
        if removal.is_none() {
            wait_progress(&mut c, &wt, |p| p["pending"] == json!([]));
            let record = call(&mut c, "archive.get", json!({"id":session["id"]}));
            assert!(
                record["files"].as_array().unwrap().iter().any(
                    |f| f["copied"] == true && f["path"].as_str().unwrap().ends_with("task.md")
                )
            );
            assert!(record["managerScreen"].is_string());
            assert!(!record["screens"].as_array().unwrap().is_empty());
        }
        wait_within(
            std::time::Duration::from_secs(60),
            || {
                json!([
                    all_terminals(&remote).unwrap().len(),
                    git(
                        &remote.root().join("repo"),
                        &["branch", "--list", "troupe/*"]
                    )
                ])
            },
            |r| *r == json!([0, ""]),
        );
        let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
        wait_until("all cleanup debts cleared", || {
            db.query_row(
                "SELECT count(*) FROM archive_debts WHERE worktree=?",
                [wt["id"].as_str().unwrap()],
                |r| r.get::<_, u32>(0),
            )
            .unwrap()
                == 0
        });
        assert!(detached.iter().all(|pid| !process_running(*pid)));
        assert_eq!(
            call(&mut c, "session.list", json!({}))
                .as_array()
                .unwrap()
                .len(),
            if removal.is_some() { 0 } else { 1 }
        );
    }
    Ok(())
}

#[test]
fn deleting_a_leftover_refuses_a_replacement_worktree_at_the_same_path() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    manager_archives(&core, json!([]))?;
    let (_server, mut c) = control(&core);
    let (session, wt, pane) = start(&core, &mut c)?;
    let repo = core.root().join("repo");
    let branch = branch_of(&session, &pane);
    let dir = core
        .root()
        .join("worktrees")
        .join(branch.trim_start_matches("troupe/").replace('/', "-"));
    fs::write(dir.join("user.txt"), "original")?;
    authorize_abandon(&core, &mut c, &session)?;
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done["status"], "completed", "{done}");
    let archive = call(&mut c, "archive.get", json!({"id":session["id"]}));
    let request = json!({"sessionId":session["id"],"leftoverId":archive["leftovers"][0]["id"]});
    assert_eq!(fs::read_to_string(dir.join("user.txt"))?, "original");
    git(&dir, &["switch", "-c", "personal"]);
    assert_eq!(
        c.rpc("archive.deleteLeftover", request.clone())["error"]["message"],
        "Checked-out branch changed"
    );
    git(
        &repo,
        &["worktree", "remove", "--force", dir.to_str().unwrap()],
    );
    git(&repo, &["worktree", "add", dir.to_str().unwrap(), &branch]);
    fs::write(dir.join("user.txt"), "replacement")?;
    assert_eq!(
        c.rpc("archive.deleteLeftover", request)["error"]["message"],
        "Original directory replaced"
    );
    assert_eq!(fs::read_to_string(dir.join("user.txt"))?, "replacement");
    Ok(())
}

#[test]
fn ordinary_archive_rechecks_the_detached_head_when_primary_reconnects() -> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let route = local.add_remote("first", &primary)?;
    install(&local)?;
    install(&primary)?;
    role_repo(&primary, &[])?;
    manager_archives(&primary, json!([]))?;
    manager_archives(&local, json!([{"state":"working"}]))?;
    let (_server, mut c) = control(&local);
    let (session, wt) = start_claude_fixture(&mut c, &local, &primary, "role:rd", json!([]))?;
    wait_until("role received task", || {
        primary.root().join("task").exists()
    });
    let pane = call(&mut c, "pane.list", json!({}))[0].clone();
    let branch = branch_of(&session, &pane);
    let dir = primary
        .root()
        .join("worktrees")
        .join(branch.trim_start_matches("troupe/").replace('/', "-"));
    git(&dir, &["switch", "--detach"]);
    deliver(&local, &mut c, &session);
    manager_runs_archive(&local);
    wait_progress(&mut c, &wt, |p| p["step"] == "stopManager");
    drop(route);
    fs::write(local.root().join("recover"), "")?;
    let progress = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(progress["status"], "completed", "{progress}");
    git(
        &dir,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "offline changes",
        ],
    );
    let sha = git(&dir, &["rev-parse", "HEAD"]);
    let _route = local.add_remote("first", &primary)?;
    wait_progress(&mut c, &wt, |p| p["pending"] == json!([]));
    let record = call(&mut c, "archive.get", json!({"id":session["id"]}));
    assert_eq!(record["leftovers"][0]["reason"], "Unpushed commits");
    assert_eq!(record["leftovers"][0]["headSha"], sha.trim());
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), sha);
    Ok(())
}

#[test]
fn worktree_archive_clears_interrupted_rows_read_during_archive() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let aborted = jsonl_lines(&[
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Unread interruption before archival"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"wt_dead","name":"exec","input":"text(await tools.exec_command({cmd:\"sleep 999\"}))"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"wt_dead","output":"aborted by user after 1.5s"}}),
        json!({"type":"event_msg","payload":{"type":"turn_aborted","reason":"interrupted"}}),
    ]);
    manager_archives_with_after(&core, json!([{"raw":aborted}]), json!([]))?;
    let (_server, mut c) = control(&core);
    let (session, wt, _pane) = start(&core, &mut c)?;
    deliver(&core, &mut c, &session);
    manager_runs_archive(&core);
    let done = wait_progress(&mut c, &wt, |p| {
        p["status"] == "completed" || p["status"] == "blocked"
    });
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    let session_id = session["id"].as_str().unwrap();
    let entries = call(
        &mut c,
        "conversation.read",
        json!({"sessionId":session_id,"limit":50}),
    );
    assert!(
        entries["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["content"]["stepId"] == "wt_dead"
                && entry["content"]["interrupted"] == true),
        "{entries}"
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let remaining: i64 = db.query_row(
        "SELECT COUNT(*) FROM transcript_tools WHERE session=? AND kind='interrupted'",
        [session_id],
        |row| row.get(0),
    )?;
    assert_eq!(remaining, 0);
    Ok(())
}

struct HeldRoleLaunch {
    client: Client,
    _server: support::Process,
    _proxy: support::Process,
    core: HcSession,
    session: Value,
    wt: Value,
    pane: Value,
    addr: String,
}

fn hold_role_launch(codex_script: Option<&str>) -> Result<HeldRoleLaunch> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    if let Some(script) = codex_script {
        fs::write(core.root().join("codex.json"), script)?;
    } else {
        manager_archives(&core, json!([]))?;
    }
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"await_file":"never"}]}"#,
    )?;
    let (_proxy, _server, mut client) = control_through_proxy(&core, "hold-role-run");
    let (session, wt) = start_claude_fixture(&mut client, &core, &core, "role:rd", json!([]))?;
    let addr = super::fallback::capture(&core, "proxy.sock.trace");
    assert!(
        all_terminals(&core)?.iter().any(|t| t["address"] == addr),
        "missing {addr}"
    );
    let pane = call(&mut client, "pane.list", json!({}))[0].clone();
    assert!(pane["terminal"].is_null(), "{pane}");
    Ok(HeldRoleLaunch {
        client,
        _server,
        _proxy,
        core,
        session,
        wt,
        pane,
        addr,
    })
}

#[test]
fn abandoning_before_role_terminal_run_replies_removes_the_terminal_from_hc() -> Result<()> {
    let mut held = hold_role_launch(Some(
        r#"{"steps":[{"state":"idle"},{"await_file":"confirm"},{"run":["trp","worktree","abandon","--prs-closed"]},{"state":"idle"},{"await_file":"never"}]}"#,
    ))?;
    call(
        &mut held.client,
        "worktree.abandon",
        json!({"id":held.wt["id"]}),
    );
    let blocked = wait_progress(&mut held.client, &held.wt, |p| p["status"] == "blocked");
    assert!(blocked["reason"].as_str().unwrap().contains("--prs-closed"));
    fs::write(held.core.root().join("proxy.sock.release"), "")?;
    let db_path = held.core.root().join("data/state.sqlite3");
    wait_until("launch finished after abandon", || {
        rusqlite::Connection::open(&db_path)
            .and_then(|db| {
                db.query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [held.pane["id"].as_str().unwrap()],
                    |r| r.get::<_, String>(0),
                )
            })
            .is_ok_and(|delivery| delivery == "complete")
    });
    let before_confirm = all_terminals(&held.core)?;
    fs::write(held.core.root().join("confirm"), "")?;
    assert_eq!(
        wait_progress(&mut held.client, &held.wt, |p| p["status"] == "completed")["pending"],
        json!([])
    );
    let remaining = all_terminals(&held.core)?;
    assert!(remaining.is_empty(), "{remaining:?}");
    assert!(
        !before_confirm.iter().any(|t| t["address"] == held.addr),
        "launch left {}: {before_confirm:?}",
        held.addr
    );
    Ok(())
}

#[test]
fn immediate_abandon_while_role_terminal_run_reply_is_held_removes_the_terminal_from_hc()
-> Result<()> {
    let mut held = hold_role_launch(None)?;
    authorize_abandon(&held.core, &mut held.client, &held.session)?;
    call(
        &mut held.client,
        "worktree.abandon",
        json!({"id":held.wt["id"]}),
    );
    let done = wait_progress(&mut held.client, &held.wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    let remaining = all_terminals(&held.core)?;
    assert!(remaining.is_empty(), "{remaining:?}");
    fs::write(held.core.root().join("proxy.sock.release"), "")?;
    assert_eq!(
        call(
            &mut held.client,
            "session.get",
            json!({"id":held.session["id"]})
        )["phase"],
        "archived"
    );
    assert!(all_terminals(&held.core)?.is_empty());
    Ok(())
}

#[test]
fn abandoning_leaves_relabelled_unknown_pane_and_other_machine_terminals_alive() -> Result<()> {
    let core = HcSession::start()?;
    let other = HcSession::start()?;
    let _route = core.add_remote("other-machine", &other)?;
    install(&core)?;
    manager_archives(&core, json!([]))?;
    detached_role(&core, true)?;
    let (_server, mut c) = control(&core);
    let (session, wt, pane) = start(&core, &mut c)?;
    let detached = detached_pids(&core)?;
    let wt_id = wt["id"].as_str().unwrap();
    let pane_id = pane["id"].as_str().unwrap();
    let relabelled = pane["terminal"]["hcTerminalId"].as_str().unwrap();
    assert!(
        core.hc()
            .args(["label", relabelled, "troupe-pane=other"])
            .output()?
            .status
            .success()
    );
    let bg =
        |session: &HcSession, wt_label: &str, pane_label: &str, cwd: &Path| -> Result<String> {
            let out = session
                .hc()
                .args([
                    "run", "--bg", "--label", wt_label, "--label", pane_label, "--cwd",
                ])
                .arg(cwd)
                .args([
                    "--",
                    "sh",
                    "-c",
                    r#"echo $$ > "$HOME/protected.pid"; exec sleep 300"#,
                ])
                .output()?;
            anyhow::ensure!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let row: Value = serde_json::from_slice(&out.stdout)?;
            Ok(row["address"].as_str().unwrap().to_owned())
        };
    let wt_label = format!("troupe-worktree={wt_id}");
    let held_dir = fs::read_link(format!("/proc/{}/cwd", detached[0]))?;
    let orphan = bg(&core, &wt_label, "troupe-pane=pane:orphan", &held_dir)?;
    let remote_local = bg(
        &other,
        &wt_label,
        &format!("troupe-pane={pane_id}"),
        other.root(),
    )?;
    let wrong_machine = format!("other-machine/{remote_local}");
    wait_until("all tagged terminals visible", || {
        all_terminals(&core).is_ok_and(|rows| {
            [relabelled, orphan.as_str(), wrong_machine.as_str()]
                .iter()
                .all(|addr| {
                    rows.iter()
                        .any(|t| t["address"] == *addr && t["state"] == "live")
                })
        })
    });
    authorize_abandon(&core, &mut c, &session)?;
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert!(detached.iter().all(|pid| process_running(*pid)));
    let live = all_terminals(&core)?;
    for addr in [relabelled, orphan.as_str(), wrong_machine.as_str()] {
        assert!(
            live.iter()
                .any(|t| t["address"] == addr && t["state"] == "live"),
            "archive must not stop relabelled or unknown-pane terminal {addr} (spec §9: only stop terminals owned by known panes in DB): {live:?}"
        );
    }
    assert_eq!(done["status"], "blocked", "{done}");
    assert_eq!(done["step"], "checkDirectories", "{done}");
    let active: u32 = fs::read_to_string(core.root().join("protected.pid"))?
        .trim()
        .parse()?;
    let selected: Vec<_> = stop_holders(&done)
        .into_iter()
        .filter(|t| t["pid"] == detached[0] || t["pid"] == active)
        .collect();
    assert!(selected.iter().any(|t| t["pid"] == active));
    call(
        &mut c,
        "worktree.abandon",
        json!({"id":wt["id"],"stopHolders": selected}),
    );
    let still_blocked = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(still_blocked["step"], "checkDirectories", "{still_blocked}");
    assert!(process_running(active));
    assert!(detached.iter().all(|pid| process_running(*pid)));
    assert!(
        all_terminals(&core)?
            .iter()
            .any(|t| t["address"] == relabelled && t["state"] == "live")
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let bogus_stops: i64 = db.query_row(
        "SELECT COUNT(*) FROM terminal_stops WHERE owner IN ('other', 'pane:orphan') OR terminal=?",
        [&wrong_machine],
        |r| r.get(0),
    )?;
    assert_eq!(bogus_stops, 0);
    Ok(())
}

#[test]
fn plain_directory_manager_only_and_role_archive_preserves_user_files() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let vault = core.root().join("DemoVault");
    fs::create_dir_all(vault.join("nested"))?;
    let note = vault.join("note.md");
    let doc = vault.join("nested/doc.txt");
    fs::write(&note, "keep my vault note")?;
    fs::write(&doc, "keep nested document")?;
    fs::write(
        core.root().join("codex.json"),
        json!({
            "steps": [
                {"capture_launch": "manager-launch.json"},
                {"state": "idle"},
                {"capture_input": "manager-input"},
                {"state": "working"},
                {"state": "idle"},
                {"wait_input": true}
            ]
        })
        .to_string(),
    )?;
    fs::write(
        core.root().join("claude.json"),
        json!({
            "steps": [
                {"capture_launch": "role-launch.json"},
                {"state": "idle"},
                {"capture_input": "role-input"},
                detached_tree_step(r#""$HOME/.local/share/troupe/runs/$TROUPE_CONTROL_ID/DemoVault/$TROUPE_SESSION""#, true),
                {"state": "working"},
                {"wait_input": true}
            ]
        })
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let machine = core_id(&core);
    let codex_cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"gpt-5.4","flags":[]}),
    );
    let claude_cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"claude","cli":"claude","model":"claude-sonnet-4-6","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "DemoVault",
            "primaryMachineId": machine,
            "repositories": [{"machineId": machine, "path": vault}]
        }),
    );
    assert_eq!(project["hostingAccess"], "unsupported");

    let empty_team = call(
        &mut c,
        "team.create",
        json!({"projectId": project["id"], "config": {"name": "ManagerOnly", "roles": []}}),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "VaultManager",
                "scope": "vault",
                "defaultTeamId": empty_team["id"],
                "cliOrder": [codex_cli["id"]],
                "handbook": "assist directly"
            }
        }),
    );
    let session_only = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "solo"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(session_only["conversationState"]["kind"], "ready");
    wait_until("manager launch captured", || {
        core.root().join("manager-launch.json").is_file()
    });
    let manager_launch: Value =
        serde_json::from_slice(&fs::read(core.root().join("manager-launch.json"))?)?;
    assert_eq!(manager_launch["cwd"], json!(vault));
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId": session_only["id"], "text": "hello vault"}),
    );
    wait_until("manager received message", || {
        fs::read_to_string(core.root().join("manager-input"))
            .is_ok_and(|s| s.contains("hello vault"))
    });
    let wt_only = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session_only["id"], "name": "solo-wt"}),
    );
    assert!(wt_only["layout"].is_null());
    wait_for(
        || call(&mut c, "worktree.get", json!({"id": wt_only["id"]})),
        |w| w["activity"]["kind"] == "idle",
    );
    call(&mut c, "worktree.abandon", json!({"id": wt_only["id"]}));
    let solo_done = wait_progress(&mut c, &wt_only, |p| p["status"] != "running");
    assert_eq!(solo_done, json!({"status":"completed","pending":[]}));
    assert_eq!(
        call(&mut c, "session.get", json!({"id": session_only["id"]}))["phase"],
        "archived"
    );

    let rd_team = call(
        &mut c,
        "team.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "WithRD",
                "roles": [{
                    "roleId": "role:rd",
                    "count": 1,
                    "cliOrder": [claude_cli["id"]],
                    "overrides": "",
                    "skills": []
                }]
            }
        }),
    );
    fs::write(
        core.root().join("codex.json"),
        json!({
            "steps": [
                {"capture_launch": "manager-launch-rd.json"},
                {"state": "idle"},
                {"await_file": "deliver-plain"},
                {"run": ["sh", "-ec", r#"file="$HOME/.local/share/troupe/runs/$TROUPE_CONTROL_ID/DemoVault/$TROUPE_SESSION/summary.md"; printf 'plain directory result\n' > "$file"; trp deliver --file "$file" > "$HOME/delivered-plain""#]},
                {"state": "idle"},
                {"wait_input": true}
            ]
        })
        .to_string(),
    )?;
    let session_rd = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "with-rd", "teamId": rd_team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let wt_rd = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session_rd["id"], "name": "plain-rd"}),
    );
    wait_until("role launched in plain directory", || {
        core.root().join("role-launch.json").is_file()
    });
    let role_launch: Value =
        serde_json::from_slice(&fs::read(core.root().join("role-launch.json"))?)?;
    assert_eq!(role_launch["cwd"], json!(vault));
    assert!(!vault.join(".git").exists());
    assert!(!core.root().join(".local/share/troupe/worktrees").exists());

    let number = session_rd["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    let run_dir = core.root().join(c.project_runs("DemoVault")).join(number);
    let detached = detached_pids(&core)?;
    let mut user_process = Holder(
        Command::new("sleep")
            .arg("300")
            .current_dir(&vault)
            .env("TROUPE_SESSION", number)
            .env_remove("TROUPE_PANE")
            .spawn()?,
    );
    fs::write(core.root().join("deliver-plain"), "")?;
    wait_until("plain directory delivered", || {
        fs::read_to_string(core.root().join("delivered-plain")).is_ok_and(|s| !s.is_empty())
    });
    wait_for(
        || call(&mut c, "session.get", json!({"id": session_rd["id"]})),
        |s| s["phase"] == "delivered",
    );
    call(&mut c, "worktree.archive", json!({"id": wt_rd["id"]}));
    let rd_done = wait_progress(&mut c, &wt_rd, |p| p["status"] != "running");
    assert_eq!(rd_done, json!({"status":"completed","pending":[]}));
    assert_eq!(
        call(&mut c, "session.get", json!({"id": session_rd["id"]}))["phase"],
        "archived"
    );
    assert!(user_process.0.try_wait()?.is_none());
    assert!(detached.iter().all(|pid| !process_running(*pid)));
    assert!(!run_dir.exists());
    let record = call(&mut c, "archive.get", json!({"id": session_rd["id"]}));
    assert_eq!(record["outcome"], "conclusionsOnly");
    assert!(record["leftovers"].as_array().unwrap().is_empty());

    assert_eq!(fs::read_to_string(&note)?, "keep my vault note");
    assert_eq!(fs::read_to_string(&doc)?, "keep nested document");
    assert!(!vault.join(".git").exists());
    assert!(!vault.join(".agents").exists());
    Ok(())
}

#[test]
fn plain_directory_agy_manager_receives_handbook_and_rules_without_polluting_directory()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let vault = core.root().join("AgyVault");
    fs::create_dir_all(&vault)?;
    let note = vault.join("note.md");
    fs::write(&note, "keep agy note")?;
    fs::write(
        core.root().join("agy.json"),
        json!({
            "steps": [
                {"capture_launch": "agy-launch.json"},
                {"state": "idle"},
                {"capture_input": "agy-first-input", "through": "hello agy vault", "clear_screen": true},
                {"state": "working"},
                {"state": "idle"},
                {"capture_input": "agy-second-input"},
                {"wait_input": true}
            ]
        })
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let machine = core_id(&core);
    let agy_cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"agy","cli":"agy","model":"gemini-4-neon-high","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "AgyVault",
            "primaryMachineId": machine,
            "repositories": [{"machineId": machine, "path": vault}],
            "rules": "PLAIN_PROJECT_RULE_MARKER"
        }),
    );
    let empty_team = call(
        &mut c,
        "team.create",
        json!({"projectId": project["id"], "config": {"name": "AgyOnly", "roles": []}}),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "AgyManager",
                "scope": "vault",
                "defaultTeamId": empty_team["id"],
                "cliOrder": [agy_cli["id"]],
                "handbook": "PLAIN_MANAGER_HANDBOOK_MARKER"
            }
        }),
    );
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "agy-plain"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(session["conversationState"]["kind"], "ready");
    wait_until("agy manager launch captured", || {
        core.root().join("agy-launch.json").is_file()
    });
    let launch: Value = serde_json::from_slice(&fs::read(core.root().join("agy-launch.json"))?)?;
    assert_eq!(launch["cwd"], json!(vault));
    assert_eq!(launch["env"]["TROUPE_AGY_GLOBAL_HOOKS"], "1");
    assert!(
        !vault.join(".agents").exists(),
        "Plain directory agy Manager missing handbook or created .agents in user directory"
    );

    call(
        &mut c,
        "conversation.send",
        json!({"sessionId": session["id"], "text": "hello agy vault"}),
    );
    wait_until("agy manager received first message with rules", || {
        core.root().join("agy-first-input").is_file()
    });
    let first_input = fs::read_to_string(core.root().join("agy-first-input"))?;
    assert!(
        first_input.contains("PLAIN_MANAGER_HANDBOOK_MARKER")
            && first_input.contains("PLAIN_PROJECT_RULE_MARKER")
            && first_input.contains("hello agy vault"),
        "Plain directory agy Manager missing handbook or polluted user directory: {first_input}"
    );
    let page = call(
        &mut c,
        "conversation.read",
        json!({"sessionId": session["id"], "limit": 20}),
    );
    let entries = page["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e["content"]["kind"] == "user" && e["content"]["text"] == "hello agy vault"),
        "{page}"
    );

    c.call(
        "conversation.send",
        json!({"sessionId": session["id"], "text": "second turn"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_until("agy manager received second message", || {
        core.root().join("agy-second-input").is_file()
    });
    let second_input = fs::read_to_string(core.root().join("agy-second-input"))?;
    assert!(second_input.contains("second turn"), "{second_input}");
    assert!(
        !second_input.contains("PLAIN_MANAGER_HANDBOOK_MARKER"),
        "{second_input}"
    );
    assert!(
        !vault.join(".agents").exists(),
        "Plain directory agy Manager missing handbook or created .agents in user directory"
    );
    assert_eq!(fs::read_to_string(&note)?, "keep agy note");
    Ok(())
}

#[test]
fn plain_directory_abandon_before_prepare_probe_does_not_block_on_prs_or_delete_files() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    let vault = core.root().join("AbandonVault");
    fs::create_dir_all(&vault)?;
    let note = vault.join("note.md");
    fs::write(&note, "keep before probe")?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps": [{"state": "idle"}, {"wait_input": true}]}).to_string(),
    )?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps": [{"state": "idle"}, {"wait_input": true}]}).to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let machine = core_id(&core);
    let codex_cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"gpt-5.4","flags":[]}),
    );
    let claude_cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"claude","cli":"claude","model":"claude-sonnet-4-6","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "AbandonVault",
            "primaryMachineId": machine,
            "repositories": [{"machineId": machine, "path": vault}]
        }),
    );
    let rd_team = call(
        &mut c,
        "team.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "WithRD",
                "roles": [{
                    "roleId": "role:rd",
                    "count": 1,
                    "cliOrder": [claude_cli["id"]],
                    "overrides": "",
                    "skills": []
                }]
            }
        }),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "VaultManager",
                "scope": "vault",
                "defaultTeamId": rd_team["id"],
                "cliOrder": [codex_cli["id"]],
                "handbook": "assist"
            }
        }),
    );
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "abandon-pre-probe"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session["id"], "name": "pre-probe"}),
    );
    wait_for(
        || call(&mut c, "worktree.get", json!({"id": wt["id"]})),
        |w| w["activity"]["kind"] == "idle",
    );

    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let wt_id = wt["id"].as_str().unwrap();
    db.execute("DELETE FROM directory_probes", [])?;
    db.execute(
        "UPDATE preparations SET status_ready=0, plan=json_set(plan,'$.plain_directory',json('false')) WHERE id=?",
        [wt_id],
    )?;
    db.execute(
        "INSERT OR IGNORE INTO worktree_resources(worktree,kind,value) VALUES(?1,'project',?2)",
        rusqlite::params![wt_id, note.to_str().unwrap()],
    )?;

    let abandoned = call(&mut c, "worktree.abandon", json!({"id": wt["id"]}));
    assert_ne!(
        abandoned["archiveProgress"]["status"], "blocked",
        "Abandoning plain directory before setup probe must skip PR checks: {abandoned}"
    );
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert_eq!(
        call(&mut c, "session.get", json!({"id": session["id"]}))["phase"],
        "archived"
    );
    assert_eq!(fs::read_to_string(&note)?, "keep before probe");
    assert!(!vault.join(".git").exists());
    Ok(())
}

#[test]
fn plain_directory_readonly_role_uses_project_dir_as_cwd() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let vault = core.root().join("ReadonlyVault");
    fs::create_dir_all(&vault)?;
    let note = vault.join("note.md");
    fs::write(&note, "keep readonly note")?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps": [{"state": "idle"}, {"wait_input": true}]}).to_string(),
    )?;
    fs::write(
        core.root().join("claude.json"),
        json!({"steps": [{"capture_launch": "reviewer-launch.json"}, {"state": "idle"}, {"capture_input": "reviewer-input"}, {"wait_input": true}]}).to_string(),
    )?;
    fs::write(
        core.root().join("agy.json"),
        json!({"steps": [{"capture_launch": "expert-launch.json"}, {"state": "idle"}, {"capture_input": "expert-input"}, {"wait_input": true}]}).to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let machine = core_id(&core);
    let codex_cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"gpt-5.4","flags":[]}),
    );
    let claude_cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"claude","cli":"claude","model":"claude-sonnet-4-6","flags":[]}),
    );
    let agy_cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"agy","cli":"agy","model":"gemini-4-neon-high","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "ReadonlyVault",
            "primaryMachineId": machine,
            "repositories": [{"machineId": machine, "path": vault}]
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "ReadonlyTeam",
                "roles": [
                    {
                        "roleId": "role:reviewer",
                        "count": 1,
                        "cliOrder": [claude_cli["id"]],
                        "overrides": "",
                        "skills": []
                    },
                    {
                        "roleId": "role:expert",
                        "count": 1,
                        "cliOrder": [agy_cli["id"]],
                        "overrides": "",
                        "skills": []
                    }
                ]
            }
        }),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "VaultManager",
                "scope": "vault",
                "defaultTeamId": team["id"],
                "cliOrder": [codex_cli["id"]],
                "handbook": "assist"
            }
        }),
    );
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "readonly-plain"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session["id"], "name": "readonly-wt"}),
    );
    wait_until("reviewer launch captured", || {
        core.root().join("reviewer-launch.json").is_file()
    });
    wait_until("expert launch captured", || {
        core.root().join("expert-launch.json").is_file()
    });
    let reviewer_launch: Value =
        serde_json::from_slice(&fs::read(core.root().join("reviewer-launch.json"))?)?;
    assert_eq!(
        reviewer_launch["cwd"],
        json!(vault),
        "Read-only Role must use plain Project directory: {reviewer_launch}"
    );
    let expert_launch: Value =
        serde_json::from_slice(&fs::read(core.root().join("expert-launch.json"))?)?;
    assert_eq!(
        expert_launch["cwd"],
        json!(vault),
        "Read-only Role must use plain Project directory: {expert_launch}"
    );
    let argv = reviewer_launch["argv"].as_array().unwrap();
    let settings_pos = argv.iter().position(|v| v == "--settings").unwrap();
    let settings_path = argv[settings_pos + 1].as_str().unwrap();
    let settings: Value = serde_json::from_slice(&fs::read(settings_path)?)?;
    let deny = settings["permissions"]["deny"].as_array().unwrap();
    assert!(
        deny.contains(&json!(format!("Edit(/{}/**)", vault.display()))),
        "{settings}"
    );
    assert!(!vault.join(".agents").exists());
    assert!(!vault.join(".git").exists());
    let moved_vault = core.root().join("MovedVault");
    fs::rename(&vault, &moved_vault)?;
    let added = call(
        &mut c,
        "pane.create",
        json!({"worktreeId": wt["id"], "role": "role:expert", "name": ""}),
    );
    let blocked = wait_for(
        || call(&mut c, "pane.get", json!({"id": added["id"]})),
        |p| p["state"]["activity"]["kind"] == "blocked",
    );
    let message = blocked["state"]["activity"]["message"].as_str().unwrap();
    assert!(message.contains(vault.to_str().unwrap()), "{message}");
    assert!(message.contains(&machine), "{message}");
    assert!(blocked["terminal"].is_null());
    fs::rename(moved_vault, &vault)?;
    call(&mut c, "worktree.abandon", json!({"id": wt["id"]}));
    let done = wait_progress(&mut c, &wt, |p| p["status"] != "running");
    assert_eq!(done, json!({"status":"completed","pending":[]}));
    assert_eq!(fs::read_to_string(&note)?, "keep readonly note");
    Ok(())
}

#[test]
fn git_repository_omitting_worktree_root_denies_default_worktree_root_and_rejects_missing_dir()
-> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = core.root().join("auto-git-repo");
    fs::create_dir_all(&repo)?;
    git(&repo, &["init", "-b", "feature-main"]);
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
            "init",
        ],
    );
    fs::write(
        core.root().join("claude.json"),
        json!({"steps": [{"capture_launch": "git-manager-launch.json"}, {"state": "idle"}, {"wait_input": true}]}).to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let machine = core_id(&core);
    let claude_cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"claude","cli":"claude","model":"claude-sonnet-4-6","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "AutoGit",
            "primaryMachineId": machine,
            "repositories": [{"machineId": machine, "path": repo}]
        }),
    );
    let empty_team = call(
        &mut c,
        "team.create",
        json!({"projectId": project["id"], "config": {"name": "EmptyGit", "roles": []}}),
    );
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "GitManager",
                "scope": "git",
                "defaultTeamId": empty_team["id"],
                "cliOrder": [claude_cli["id"]],
                "handbook": "assist"
            }
        }),
    );
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "auto-git"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(session["conversationState"]["kind"], "ready");
    wait_until("git manager launch captured", || {
        core.root().join("git-manager-launch.json").is_file()
    });
    let launch: Value =
        serde_json::from_slice(&fs::read(core.root().join("git-manager-launch.json"))?)?;
    let argv = launch["argv"].as_array().unwrap();
    let settings_pos = argv.iter().position(|v| v == "--settings").unwrap();
    let settings_path = argv[settings_pos + 1].as_str().unwrap();
    let settings: Value = serde_json::from_slice(&fs::read(settings_path)?)?;
    let deny = settings["permissions"]["deny"].as_array().unwrap();
    let default_worktree_root = core.root().join(".local/share/troupe/worktrees/AutoGit");
    assert!(
        deny.contains(&json!(format!(
            "Edit(/{}/**)",
            default_worktree_root.display()
        ))),
        "Manager read-only guard missed default worktree path when worktreeRoot omitted: {settings}"
    );
    assert!(
        deny.contains(&json!(format!("Edit(/{}/**)", repo.display()))),
        "{settings}"
    );

    let missing_path = core.root().join("missing-project-dir");
    let missing_project = call(
        &mut c,
        "project.create",
        json!({
            "name": "MissingDir",
            "primaryMachineId": machine,
            "integrationBranch": "integration",
            "repositories": [{"machineId": machine, "path": missing_path}]
        }),
    );
    let missing_team = call(
        &mut c,
        "team.create",
        json!({"projectId": missing_project["id"], "config": {"name": "MissingEmpty", "roles": []}}),
    );
    let missing_manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": missing_project["id"],
            "config": {
                "name": "MissingManager",
                "scope": "missing",
                "defaultTeamId": missing_team["id"],
                "cliOrder": [claude_cli["id"]],
                "handbook": "assist"
            }
        }),
    );
    let missing_session = c.call(
        "session.create",
        json!({"managerId": missing_manager["id"], "name": "missing"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        missing_session["managerState"]["activity"]["kind"], "blocked",
        "Missing directory must block Manager launch: {missing_session}"
    );
    let message = missing_session["managerState"]["activity"]["message"]
        .as_str()
        .unwrap();
    assert!(
        message.contains(missing_path.to_str().unwrap()),
        "{message}"
    );
    assert!(message.contains(&machine), "{message}");
    assert!(missing_session["managerTerminal"].is_null());
    let missing_wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": missing_session["id"], "name": "missing-wt"}),
    );
    let missing_state = wait_for(
        || call(&mut c, "worktree.get", json!({"id": missing_wt["id"]})),
        |w| w["activity"]["kind"] == "blocked",
    );
    let message = missing_state["activity"]["message"].as_str().unwrap();
    assert!(
        message.contains(missing_path.to_str().unwrap()),
        "{message}"
    );
    assert!(message.contains(&machine), "{message}");
    Ok(())
}
