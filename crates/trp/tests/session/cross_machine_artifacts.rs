use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

const MISSING: &str = "panes/rd/missing dir/report '$*.md";

struct ResultSession {
    client: Client,
    session: Value,
    dir: PathBuf,
    data: PathBuf,
    trace: PathBuf,
    _server: support::Process,
    _proxy: support::Process,
}

impl ResultSession {
    fn start(local: &HcSession, machine: &HcSession) -> Result<Self> {
        let (proxy, server, mut client) = control_through_proxy(local, "trace-results");
        let manager = setup(&mut client, machine, "", json!([]));
        let session = client.call(
            "session.create",
            json!({"name":"results","managerId":manager["id"]}),
            MANAGER_LAUNCH_TIMEOUT,
        );
        let data = local.root().join("data");
        let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
        let dir: String = db.query_row(
            "SELECT directory FROM session_locations WHERE id=?",
            [session["id"].as_str().unwrap()],
            |row| row.get(0),
        )?;
        let trace = local.root().join("proxy.sock.trace");
        fs::write(&trace, "")?;
        Ok(Self {
            client,
            session,
            dir: dir.into(),
            data,
            trace,
            _server: server,
            _proxy: proxy,
        })
    }

    fn seed_results(&self, on_manager: &[String], control_only: &[&str]) -> Result<()> {
        let id = self.session["id"].as_str().unwrap();
        let number = id.strip_prefix("session:").unwrap();
        let mut db = rusqlite::Connection::open(self.data.join("state.sqlite3"))?;
        let tx = db.transaction()?;
        for name in on_manager
            .iter()
            .map(String::as_str)
            .chain(control_only.iter().copied())
        {
            let control = format!("sessions/{number}/{name}");
            let saved = self.data.join(&control);
            for path in [&saved, &self.dir.join(name)] {
                assert!(
                    path.as_os_str().len() < 1024,
                    "Test path exceeds macOS PATH_MAX (1024). Use more short paths to trigger batching: {}",
                    path.display()
                );
            }
            fs::create_dir_all(saved.parent().unwrap())?;
            fs::write(saved, "saved")?;
            tx.execute(
                "INSERT INTO session_artifact_files(session,name,kind,control_path,size_bytes)
                 VALUES(?,?,'result',?,5)",
                rusqlite::params![id, name, control],
            )?;
        }
        for name in on_manager {
            let path = self.dir.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, "edited")?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[test]
fn conversation_send_does_not_probe_or_restore_deleted_results() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&remote)?;
    fs::write(
        remote.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"sent"},{"wait_input":true}]}"#,
    )?;
    let mut fixture = ResultSession::start(&local, &remote)?;
    fixture.seed_results(&["panes/rd/kept.md".into(), MISSING.into()], &[])?;
    fs::remove_file(fixture.dir.join(MISSING))?;
    let task = fixture.dir.join("task.md");
    fs::write(&task, "new task")?;
    fs::set_permissions(task, fs::Permissions::from_mode(0o644))?;
    let id = fixture.session["id"].as_str().unwrap();
    fixture.client.call(
        "conversation.send",
        json!({"sessionId":id,"text":"continue"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        fs::read_to_string(remote.root().join("sent"))?.trim(),
        "continue"
    );
    let number = id.strip_prefix("session:").unwrap();
    let saved = fixture.data.join("sessions").join(number).join("task.md");
    assert_eq!(fs::read_to_string(&saved)?, "new task");
    assert_eq!(saved.metadata()?.permissions().mode() & 0o777, 0o600);
    let trace = fs::read_to_string(&fixture.trace)?;
    assert!(
        !fixture.dir.join(MISSING).exists() && trace.is_empty(),
        "{trace}"
    );
    Ok(())
}

#[test]
fn mirror_missing_results_locally_without_machine_exec() -> Result<()> {
    let local = HcSession::start()?;
    check_mirror(&local, &local, false)
}

#[test]
fn mirror_missing_results_in_one_remote_probe() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    check_mirror(&local, &remote, true)
}

fn check_mirror(local: &HcSession, machine: &HcSession, remote: bool) -> Result<()> {
    install(machine)?;
    let mut fixture = ResultSession::start(local, machine)?;
    let kept: Vec<_> = (0..128)
        .map(|i| format!("panes/rd/kept {i} '$*.md"))
        .collect();
    let delivered = "delivered/other.md";
    fixture.seed_results(&kept, &[MISSING, delivered])?;
    archive::relaunch_draft_manager(local, &mut fixture.client, &fixture.session)?;
    let restored = fixture.dir.join(MISSING);
    assert_eq!(fs::read_to_string(&restored)?, "saved");
    assert!(!fixture.dir.join(delivered).exists());
    for name in kept {
        assert_eq!(fs::read_to_string(fixture.dir.join(name))?, "edited");
    }
    let trace = fs::read_to_string(&fixture.trace)?;
    if remote {
        assert_eq!(trace.lines().count(), 3);
        assert_eq!(
            trace
                .lines()
                .filter(|line| *line == "machine.exec worker sh")
                .count(),
            2
        );
        assert!(trace.contains(&format!("file.write worker {}", restored.display())));
    } else {
        const NON_PRIVATE: &str = "Mirrored result files need group or other read access. trp archive-files skips private files during delivery and archival.";
        assert_eq!(trace.lines().count(), 0);
        let output = local
            .command(TRP)
            .arg("archive-files")
            .arg(&fixture.dir)
            .output()?;
        assert!(output.status.success(), "{output:?}");
        let rows: Vec<Value> = serde_json::from_slice(&output.stdout)?;
        let row = rows
            .iter()
            .find(|row| row["path"] == json!(restored))
            .expect(NON_PRIVATE);
        assert_eq!(row["private"], false, "{NON_PRIVATE}");
        let mode = restored.metadata()?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o644, "{NON_PRIVATE}");
        assert_eq!(
            restored.parent().unwrap().metadata()?.permissions().mode() & 0o777,
            0o700
        );
    }
    Ok(())
}

#[test]
fn mirror_missing_results_waits_for_all_batches_before_writing() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&remote)?;
    let mut fixture = ResultSession::start(&local, &remote)?;
    let prefix = "long directory/".repeat(20);
    let names: Vec<_> = (0..112)
        .map(|i| format!("panes/rd/{prefix}{i}.md"))
        .collect();
    fixture.seed_results(&names, &[MISSING])?;
    let first = fixture.dir.join(&names[0]);
    fs::remove_file(&first)?;
    let truncate = fixture.trace.with_extension("truncate");
    fs::write(&truncate, MISSING)?;
    archive::relaunch_draft_manager(&local, &mut fixture.client, &fixture.session)?;
    assert!(!first.exists() && !fixture.dir.join(MISSING).exists());
    assert_eq!(
        fs::read_to_string(&fixture.trace)?,
        "machine.exec worker sh\nmachine.exec worker sh\n"
    );

    fs::remove_file(truncate)?;
    let current = call(
        &mut fixture.client,
        "session.get",
        json!({"id":fixture.session["id"]}),
    );
    archive::relaunch_draft_manager(&local, &mut fixture.client, &current)?;
    assert_eq!(fs::read_to_string(first)?, "saved");
    assert_eq!(fs::read_to_string(fixture.dir.join(MISSING))?, "saved");
    assert_eq!(fs::read_to_string(fixture.dir.join(&names[1]))?, "edited");
    Ok(())
}

fn fake_merged_gh(core: &HcSession) -> Result<()> {
    let gh = core.root().join("bin/gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
case "$*" in
 "auth status --hostname github.com --active") exit 0;;
 "pr list -R github.com/team/project --state all --json number,url,state,headRefOid --limit 1") echo '[]';;
 "pr list -R github.com/team/project --state all --json number,url,state,headRefOid,isCrossRepository --head "*" --limit 50"|"pr list -R github.com/team/project --state all --json number,url,state,headRefOid --head "*" --limit 50") cat "$HOME/prs.json";;
 *) exit 4;;
esac
"#,
    )?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn upload_attachment(c: &mut Client, session_id: &str, name: &str, bytes: &[u8]) -> Value {
    let begun = call(
        c,
        "conversation.beginAttachment",
        json!({
            "sessionId": session_id,
            "name": name,
            "mimeType": "text/plain",
            "sizeBytes": bytes.len(),
        }),
    );
    let id = begun["attachmentId"].as_str().unwrap().to_owned();
    call(
        c,
        "conversation.appendAttachment",
        json!({
            "sessionId": session_id,
            "attachmentId": id,
            "offset": 0,
            "base64": STANDARD.encode(bytes),
        }),
    );
    call(
        c,
        "conversation.finishAttachment",
        json!({
            "sessionId": session_id,
            "attachmentId": id,
        }),
    )
}

#[test]
fn manager_and_role_on_different_machines_sync_task_conclusion_and_archive_without_manager_online()
-> Result<()> {
    let local = HcSession::start()?;
    let manager_hc = HcSession::start()?;
    let route = local.add_remote("manager-box", &manager_hc)?;
    install(&local)?;
    install(&manager_hc)?;
    fake_merged_gh(&local)?;
    fs::write(local.root().join("prs.json"), "[]")?;

    let repo = role_repo(&manager_hc, &[("app.txt", "baseline\n")])?;
    let origin = manager_hc.root().join("origin.git");
    git(
        manager_hc.root(),
        &["init", "--bare", "-b", "integration", "origin.git"],
    );
    git(
        &repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&repo, &["push", "origin", "integration"]);

    let local_repo = role_repo(&local, &[("app.txt", "baseline\n")])?;
    git(
        &local_repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&local_repo, &["fetch", "origin"]);
    git(&local_repo, &["reset", "--hard", "origin/integration"]);

    fs::write(
        manager_hc.root().join("codex.json"),
        json!({"steps": [
            {"state": "idle"},
            {"hook": "SessionStart"},
            {"capture_input": "manager-msg", "through": "Attached"},
            {"state": "idle"},
            {"await_file": "dispatch-updated"},
            {"run": ["sh", "-ec", r#"printf 'task v2\n' > task.md
        trp agent prompt rd "Read updated task and report" > "$HOME/prompted" 2>&1"#]},
            {"state": "idle"},
            {"await_file": "deliver-now"},
            {"run": ["sh", "-ec", r#"printf 'final delivery\n' > result.md
        trp deliver --file result.md > "$HOME/delivered" 2>&1"#]},
            {"state": "idle"},
            {"await_file": "never"}
        ]})
        .to_string(),
    )?;
    fs::write(
        local.root().join("agy.json"),
        json!({"steps": [
            {"state": "idle"},
            {"capture_input": "role-handoff-input"},
            {"state": "idle"},
            {"await_file": "never"}
        ]})
        .to_string(),
    )?;
    fs::write(
        local.root().join("claude.json"),
        json!({"steps": [
            {"state": "idle"},
            {"hook": "SessionStart"},
            {"capture_input": "initial-input"},
            {"state": "working"},
            {"state": "idle"},
            {"capture_input": "dispatch-input"},
            {"run": ["python3.11", "-c", r#"import os, pathlib, re, shutil, subprocess
home = pathlib.Path.home()
text = (home / "dispatch-input").read_text()
dispatch = re.search(r"Dispatch (dispatch:[^\s.]+)", text).group(1)
conclusion = pathlib.Path(re.search(r"Use (.+?) as the result file", text).group(1))
session_dir = conclusion.parents[2]
shutil.copyfile(session_dir / "task.md", home / "seen-task.md")
conclusion.parent.mkdir(parents=True, exist_ok=True)
conclusion.write_text("role conclusion body\n")
out = subprocess.run(["trp", "report", "done", "--dispatch", dispatch, "--file", str(conclusion)], capture_output=True, text=True)
(home / "reported").write_text(f"{out.returncode}\n{out.stdout}\n{out.stderr}")"#]},
            {"state": "idle"},
            {"capture_input": "handoff-ask"},
            {"run": ["python3.11", "-c", r#"import pathlib, re, subprocess
home = pathlib.Path.home()
text = (home / "handoff-ask").read_text()
path = pathlib.Path(re.search(r"([^\s]+handoff-[^\s]+\.md)", text).group(1))
content = path.read_text().replace("(Write the Handoff note here)", "Role handoff note from claude")
path.write_text(content)
subprocess.run(["trp", "report", "Handoff-ready", "--file", str(path)], check=True)"#]},
            {"state": "idle"},
            {"await_file": "never"}
        ]})
        .to_string(),
    )?;

    let (_server, mut c) = control(&local);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let manager_machine = core_id(&manager_hc);
    let local_machine = core_id(&local);
    add_panes::insert_ssh_machine(&db, &manager_machine, "manager-box")?;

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
    let agy_role = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"agy-role","cli":"agy","model":"fixture","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "sample",
            "primaryMachineId": manager_machine,
            "repositories": [
                {"machineId": manager_machine, "path": repo},
                {"machineId": local_machine, "path": local_repo}
            ],
            "integrationBranch": "integration",
            "worktreeRoot": local.root().join("worktrees"),
            "hostingUrl": "https://github.com/team/project.git"
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"cross","roles":[{"roleId":"role:rd","cliOrder":[claude["id"], agy_role["id"]],"count":1,"overrides":"","skills":[]}]}}),
    );
    let checked = call(&mut c, "project.checkHosting", json!({"id": project["id"]}));
    assert_eq!(checked["hostingAccess"], "ready", "{checked}");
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
        json!({"managerId": manager["id"], "name": "cross-artifacts"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let session_id = session["id"].as_str().unwrap();
    let number = session_id.strip_prefix("session:").unwrap();
    let manager_dir: String = db.query_row(
        "SELECT directory FROM session_locations WHERE id=?",
        [session_id],
        |row| row.get(0),
    )?;
    fs::write(Path::new(&manager_dir).join("task.md"), "task v1\n")?;

    let attachment = upload_attachment(&mut c, session_id, "spec.txt", b"spec body\n");
    c.call(
        "conversation.send",
        json!({
            "sessionId": session_id,
            "text": "check attachment",
            "attachmentIds": [attachment["id"]]
        }),
        MANAGER_LAUNCH_TIMEOUT,
    );

    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session_id, "name": "run", "primaryMachineId": local_machine}),
    );
    wait_until("initial role input", || {
        local.root().join("initial-input").exists()
    });
    let stored_v1 = fs::read_to_string(
        local
            .root()
            .join("data/sessions")
            .join(number)
            .join("task.md"),
    )?;
    assert_eq!(stored_v1, "task v1\n");

    fs::write(manager_hc.root().join("dispatch-updated"), "")?;
    wait_until("role read updated task", || {
        local.root().join("seen-task.md").exists()
    });
    assert_eq!(
        fs::read_to_string(local.root().join("seen-task.md"))?,
        "task v2\n"
    );
    wait_until("role reported", || {
        fs::read_to_string(local.root().join("reported")).is_ok_and(|s| !s.is_empty())
    });

    let artifact_kinds: Vec<(String, String)> = {
        let mut stmt = db.prepare(
            "SELECT kind, artifact_id FROM session_artifacts WHERE session=? ORDER BY kind, artifact_id",
        )?;
        stmt.query_map([session_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    assert!(
        artifact_kinds
            .iter()
            .any(|(k, name)| k == "task" && name == "task.md"),
        "{artifact_kinds:?}"
    );
    assert!(
        artifact_kinds.iter().any(|(k, _)| k == "result"),
        "{artifact_kinds:?}"
    );
    assert!(
        artifact_kinds.iter().any(|(k, _)| k == "attachment"),
        "{artifact_kinds:?}"
    );

    let pane = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |v| {
            v[0]["currentCliSession"]["sessionId"].is_string()
                && v[0]["state"]["activity"]["kind"] == "idle"
        },
    )[0]
    .clone();
    call(&mut c, "pane.nextLevel", json!({"id": pane["id"]}));
    wait_until("role handoff delivered to agy", || {
        fs::metadata(local.root().join("role-handoff-input")).is_ok_and(|m| m.len() > 0)
    });
    let role_handoff_input = fs::read_to_string(local.root().join("role-handoff-input"))?;
    let role_handoff_path = role_handoff_input
        .split_whitespace()
        .find(|word| word.contains("/handoff-rd-"))
        .map(|word| word.trim_end_matches(['.', ',', ';', ':', '!', '?']))
        .unwrap_or_else(|| panic!("missing role handoff path in {role_handoff_input}"));
    let role_handoff_name = Path::new(role_handoff_path)
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    let role_handoff_disk = fs::read_to_string(role_handoff_path)?;
    assert!(
        role_handoff_disk.contains("Role handoff note from claude"),
        "{role_handoff_disk}"
    );
    let role_handoff_control = fs::read_to_string(
        local
            .root()
            .join("data/sessions")
            .join(number)
            .join(role_handoff_name),
    )?;
    assert_eq!(role_handoff_control, role_handoff_disk);
    let has_role_handoff: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_artifacts WHERE session=? AND kind='handoff' AND artifact_id=?)",
        rusqlite::params![session_id, role_handoff_name],
        |row| row.get(0),
    )?;
    assert!(has_role_handoff);

    let branch = format!("troupe/{}/{number}-run", pane["name"].as_str().unwrap());
    git(&local_repo, &["push", "origin", &branch]);
    let head = git(&local_repo, &["rev-parse", &branch]).trim().to_owned();
    fs::write(
        local.root().join("prs.json"),
        json!([{"number": 9, "url": "https://github.com/team/project/pull/9", "state": "MERGED", "headRefOid": head}])
            .to_string(),
    )?;

    fs::write(manager_hc.root().join("deliver-now"), "")?;
    wait_until("manager delivered", || {
        fs::read_to_string(manager_hc.root().join("delivered")).is_ok_and(|s| !s.is_empty())
    });
    wait_for(
        || call(&mut c, "session.get", json!({"id": session_id})),
        |row| row["phase"] == "delivered",
    );

    drop(route);
    add_panes::set_ssh_machine_connection(&db, &manager_machine, "offline")?;
    call(&mut c, "worktree.archive", json!({"id": wt["id"]}));
    let done = wait_within(
        std::time::Duration::from_secs(60),
        || call(&mut c, "worktree.get", json!({"id": wt["id"]}))["archiveProgress"].clone(),
        |progress| progress["status"] != "running",
    );
    assert_eq!(done["status"], "completed", "{done}");

    let record = call(&mut c, "archive.get", json!({"id": session_id}));
    let files = record["files"].as_array().unwrap();
    let find = |suffix: &str| {
        files
            .iter()
            .find(|file| file["path"].as_str().is_some_and(|p| p.ends_with(suffix)))
            .unwrap_or_else(|| panic!("missing {suffix} in {record}"))
            .clone()
    };
    let archived_task = find("/task.md");
    let archived_result = find("/result.md");
    let archived_role_result = files
        .iter()
        .find(|file| {
            file["copied"] == true
                && file["path"]
                    .as_str()
                    .is_some_and(|p| p.contains("/panes/rd/result-"))
        })
        .unwrap_or_else(|| panic!("missing role conclusion in {record}"))
        .clone();
    assert_eq!(archived_task["copied"], true);
    assert_eq!(archived_result["copied"], true);
    let task_chunk = call(
        &mut c,
        "archive.readFile",
        json!({"sessionId": session_id, "fileId": archived_task["id"], "offset": 0, "limit": 1024}),
    );
    assert_eq!(
        STANDARD.decode(task_chunk["base64"].as_str().unwrap())?,
        b"task v2\n"
    );
    let result_chunk = call(
        &mut c,
        "archive.readFile",
        json!({"sessionId": session_id, "fileId": archived_result["id"], "offset": 0, "limit": 1024}),
    );
    assert_eq!(
        STANDARD.decode(result_chunk["base64"].as_str().unwrap())?,
        b"final delivery\n"
    );
    let role_result_chunk = call(
        &mut c,
        "archive.readFile",
        json!({"sessionId": session_id, "fileId": archived_role_result["id"], "offset": 0, "limit": 1024}),
    );
    assert_eq!(
        STANDARD.decode(role_result_chunk["base64"].as_str().unwrap())?,
        b"role conclusion body\n"
    );
    let attachment_chunk = call(
        &mut c,
        "conversation.readAttachment",
        json!({"sessionId": session_id, "attachmentId": attachment["id"], "offset": 0, "limit": 1024}),
    );
    assert_eq!(
        STANDARD.decode(attachment_chunk["base64"].as_str().unwrap())?,
        b"spec body\n"
    );

    call(&mut c, "session.delete", json!({"id": session_id}));
    assert!(!local.root().join("data/sessions").join(number).exists());
    let remaining: i64 = db.query_row(
        "SELECT count(*) FROM session_artifact_files WHERE session=?",
        [session_id],
        |row| row.get(0),
    )?;
    assert_eq!(remaining, 0);
    Ok(())
}

#[test]
fn offline_manager_accepts_role_report_and_relaunch_on_new_machine_mirrors_artifacts() -> Result<()>
{
    let local = HcSession::start()?;
    let manager_a = HcSession::start()?;
    let worker_b = HcSession::start()?;
    let route_a = local.add_remote("mgr-a", &manager_a)?;
    let _route_b = local.add_remote("worker-b", &worker_b)?;
    install(&local)?;
    install(&manager_a)?;
    install(&worker_b)?;

    let bin_b = worker_b.root().join("bin/trp");
    fs::rename(&bin_b, worker_b.root().join("bin/real-trp"))?;
    fs::write(
        &bin_b,
        r#"#!/bin/sh
if [ "$1" = probe-directory ] && [ -f "$HOME/fail-launch-once" ]; then
    rm -f "$HOME/fail-launch-once"
    echo "injected launch failure" >&2
    exit 1
fi
exec "$HOME/bin/real-trp" "$@"
"#,
    )?;
    fs::set_permissions(&bin_b, fs::Permissions::from_mode(0o755))?;

    let origin = local.root().join("origin.git");
    git(
        local.root(),
        &["init", "--bare", "-b", "integration", "origin.git"],
    );
    let repo_a = role_repo(&manager_a, &[("src.txt", "v1\n")])?;
    git(
        &repo_a,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&repo_a, &["push", "origin", "integration"]);
    let repo_b = worker_b.root().join("repo");
    git(
        worker_b.root(),
        &["clone", origin.to_str().unwrap(), repo_b.to_str().unwrap()],
    );
    git(&repo_b, &["config", "user.email", "t@example.com"]);
    git(&repo_b, &["config", "user.name", "t"]);

    fs::write(
        manager_a.root().join("codex.json"),
        json!({"steps": [
            {"state": "idle"},
            {"hook": "SessionStart", "session_id": "old-manager-a-cli-session"},
            {"capture_input": "manager-msg", "through": "Attached"},
            {"state": "idle"},
            {"await_file": "exit-a"}
        ]})
        .to_string(),
    )?;
    fs::write(
        worker_b.root().join("codex.json"),
        json!({"steps": [
            {"capture_launch": "relocated-launch"},
            {"state": "idle"},
            {"capture_input": "handoff-greeting"},
            {"state": "working"},
            {"hook": "SessionStart"},
            {"state": "idle"},
            {"capture_input": "queued-report", "through": "</troupe>"},
            {"state": "idle"},
            {"await_file": "confirm-abandon"},
            {"run": ["sh", "-ec", r#"trp worktree abandon --prs-closed > "$HOME/abandoned" 2>&1"#]},
            {"state": "idle"},
            {"await_file": "never"}
        ]})
        .to_string(),
    )?;
    fs::write(
        worker_b.root().join("claude.json"),
        json!({"steps": [
            {"state": "idle"},
            {"capture_input": "role-init"},
            {"await_file": "report-now"},
            {"run": ["python3.11", "-c", r#"import pathlib, re, subprocess
home = pathlib.Path.home()
text = (home / "role-init").read_text()
conclusion = pathlib.Path(re.search(r"Use (.+?) as the result file", text).group(1))
conclusion.parent.mkdir(parents=True, exist_ok=True)
conclusion.write_text("offline manager conclusion\n")
out = subprocess.run(["trp", "report", "done offline", "--file", str(conclusion)], capture_output=True, text=True)
(home / "reported.out").write_text(out.stdout + out.stderr)
(home / "reported.code").write_text(str(out.returncode))"#]},
            {"state": "idle"},
            {"await_file": "never"}
        ]})
        .to_string(),
    )?;

    let (_server, mut c) = control(&local);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let machine_a = core_id(&manager_a);
    let machine_b = core_id(&worker_b);
    add_panes::insert_ssh_machine(&db, &machine_a, "mgr-a")?;
    add_panes::insert_ssh_machine(&db, &machine_b, "worker-b")?;

    let cli_a = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex-a","cli":"codex","model":"fixture","flags":[],"machineId":machine_a}),
    );
    let cli_b = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex-b","cli":"codex","model":"fixture","flags":[],"machineId":machine_b}),
    );
    let claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"claude","cli":"claude","model":"fixture","flags":[],"machineId":machine_b}),
    );
    let agy_role = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"agy-role","cli":"agy","model":"fixture","flags":[]}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "sample",
            "primaryMachineId": machine_a,
            "repositories": [
                {"machineId": machine_a, "path": repo_a},
                {"machineId": machine_b, "path": repo_b}
            ],
            "integrationBranch": "integration",
            "worktreeRoot": worker_b.root().join("worktrees")
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"cross","roles":[{"roleId":"role:rd","cliOrder":[claude["id"], agy_role["id"]],"count":1,"overrides":"","skills":[]}]}}),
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
                "cliOrder": [cli_a["id"], cli_b["id"]],
                "handbook": "guide"
            }
        }),
    );
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "relocate-manager"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let session_id = session["id"].as_str().unwrap();
    let old_dir: String = db.query_row(
        "SELECT directory FROM session_locations WHERE id=?",
        [session_id],
        |row| row.get(0),
    )?;
    fs::write(Path::new(&old_dir).join("task.md"), "authoritative task\n")?;
    let attachment = upload_attachment(&mut c, session_id, "diagram.txt", b"diagram bytes\n");
    c.call(
        "conversation.send",
        json!({
            "sessionId": session_id,
            "text": "attached",
            "attachmentIds": [attachment["id"]]
        }),
        MANAGER_LAUNCH_TIMEOUT,
    );

    let wt = call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session_id, "name": "move", "primaryMachineId": machine_b}),
    );
    wait_until("role started", || {
        worker_b.root().join("role-init").exists()
    });

    fs::write(manager_a.root().join("exit-a"), "")?;
    wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id": session_id})),
        |row| row["managerState"]["activity"]["kind"] == "blocked",
    );
    drop(route_a);
    add_panes::set_ssh_machine_connection(&db, &machine_a, "offline")?;

    fs::write(worker_b.root().join("report-now"), "")?;
    wait_until("report while manager offline", || {
        worker_b.root().join("reported.code").exists()
    });
    assert_eq!(
        fs::read_to_string(worker_b.root().join("reported.code"))?.trim(),
        "0",
        "{}",
        fs::read_to_string(worker_b.root().join("reported.out"))?
    );

    let queued_before: String = db.query_row(
        "SELECT message FROM manager_queue WHERE session=? AND report=1 ORDER BY sequence DESC LIMIT 1",
        [session_id],
        |row| row.get(0),
    )?;
    assert!(
        queued_before.contains(&format!("{old_dir}/panes/rd/result.md")),
        "{queued_before}"
    );

    fs::write(worker_b.root().join("fail-launch-once"), "")?;
    let failed_relaunch = c.call(
        "session.resume",
        json!({"id": session_id}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(
        failed_relaunch["managerState"]["activity"]["kind"], "blocked",
        "{failed_relaunch}"
    );
    let (still_core, still_dir): (String, String) = db.query_row(
        "SELECT machine,directory FROM session_locations WHERE id=?",
        [session_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(still_core, machine_a.strip_prefix("machine:").unwrap());
    assert_eq!(still_dir, old_dir);

    let relaunched = c.call(
        "session.resume",
        json!({"id": session_id}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(relaunched["managerMachineId"], machine_b, "{relaunched}");
    assert_eq!(
        relaunched["managerTerminal"]["machineId"], machine_b,
        "{relaunched}"
    );
    wait_until("relocated launch args", || {
        fs::metadata(worker_b.root().join("relocated-launch")).is_ok_and(|m| m.len() > 0)
    });
    let launch_json: Value = serde_json::from_str(&fs::read_to_string(
        worker_b.root().join("relocated-launch"),
    )?)?;
    let launch_argv = launch_json["argv"].as_array().unwrap();
    assert!(
        !launch_argv.contains(&json!("--resume"))
            && !launch_argv.contains(&json!("old-manager-a-cli-session")),
        "relocated retry must not pass old machine --resume: {launch_json}"
    );
    let (new_core, new_dir): (String, String) = db.query_row(
        "SELECT machine,directory FROM session_locations WHERE id=?",
        [session_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(new_core, machine_b.strip_prefix("machine:").unwrap());
    assert_ne!(new_dir, old_dir);
    assert_eq!(
        fs::read_to_string(Path::new(&new_dir).join("task.md"))?,
        "authoritative task\n"
    );
    assert_eq!(
        fs::read_to_string(Path::new(&new_dir).join("panes/rd/result.md"))?,
        "offline manager conclusion\n"
    );
    wait_until("manager received handoff greeting", || {
        fs::metadata(worker_b.root().join("handoff-greeting")).is_ok_and(|m| m.len() > 0)
    });
    let greeting = fs::read_to_string(worker_b.root().join("handoff-greeting"))?;
    let manager_handoff_path = greeting
        .split_whitespace()
        .find(|word| word.contains("/handoff-manager-"))
        .map(|word| word.trim_end_matches(['.', ',', ';', ':', '!', '?']))
        .unwrap_or_else(|| panic!("missing manager handoff path in {greeting}"));
    assert!(
        manager_handoff_path.starts_with(&format!("{new_dir}/")),
        "{manager_handoff_path}"
    );
    let manager_handoff_body = fs::read_to_string(manager_handoff_path)?;
    assert!(
        manager_handoff_body.contains(&format!("{new_dir}/panes/rd/result.md")),
        "{manager_handoff_body}"
    );
    assert!(
        !manager_handoff_body.contains(&old_dir),
        "handoff notices must rewrite old manager_dir: {manager_handoff_body}"
    );
    wait_until("relocated manager received queued report", || {
        fs::metadata(worker_b.root().join("queued-report")).is_ok_and(|m| m.len() > 0)
    });
    let delivered_report = fs::read_to_string(worker_b.root().join("queued-report"))?;
    assert!(
        delivered_report.contains(&format!("{new_dir}/panes/rd/result.md")),
        "{delivered_report}"
    );
    assert!(
        !delivered_report.contains(&old_dir),
        "delivered queued report must rewrite old manager_dir: {delivered_report}"
    );
    let mirrored_attachment: String = db.query_row(
        "SELECT remote_path FROM conversation_attachments WHERE session=? AND id=?",
        rusqlite::params![session_id, attachment["id"].as_str()],
        |row| row.get(0),
    )?;
    assert!(
        mirrored_attachment.starts_with(&format!("{new_dir}/attachments/")),
        "{mirrored_attachment}"
    );
    assert_eq!(fs::read(&mirrored_attachment)?, b"diagram bytes\n");
    let handoffs: i64 = db.query_row(
        "SELECT count(*) FROM session_artifact_files WHERE session=? AND kind='handoff'",
        [session_id],
        |row| row.get(0),
    )?;
    assert!(handoffs >= 1);
    let remote_session_recorded: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM worktree_resources WHERE worktree=? AND kind='remoteSessionDirectory' AND json_extract(value,'$.path')=?)",
        rusqlite::params![wt["id"].as_str(), old_dir],
        |row| row.get(0),
    )?;
    assert!(remote_session_recorded);

    let private_task = Path::new(&new_dir).join("task.md");
    fs::write(&private_task, "private task v3\n")?;
    fs::set_permissions(&private_task, fs::Permissions::from_mode(0o600))?;
    let second = upload_attachment(&mut c, session_id, "same-path.txt", b"same path bytes\n");
    let second_remote = Path::new(second["remotePath"].as_str().unwrap());
    fs::remove_file(second_remote)?;
    assert!(!second_remote.exists());
    c.call(
        "conversation.send",
        json!({
            "sessionId": session_id,
            "text": "re-mirror check",
            "attachmentIds": [second["id"]]
        }),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(fs::read_to_string(&private_task)?, "private task v3\n");
    assert_eq!(fs::read(second_remote)?, b"same path bytes\n");

    fs::set_permissions(&private_task, fs::Permissions::from_mode(0o644))?;
    call(&mut c, "worktree.abandon", json!({"id": wt["id"]}));
    let abandon_wait = wait_within(
        std::time::Duration::from_secs(30),
        || call(&mut c, "worktree.get", json!({"id": wt["id"]}))["archiveProgress"].clone(),
        |progress| progress["status"] == "blocked" || progress["status"] == "completed",
    );
    assert_eq!(abandon_wait["status"], "blocked", "{abandon_wait}");
    fs::write(worker_b.root().join("confirm-abandon"), "")?;
    let archived = wait_within(
        std::time::Duration::from_secs(60),
        || call(&mut c, "worktree.get", json!({"id": wt["id"]}))["archiveProgress"].clone(),
        |progress| progress["status"] == "completed",
    );
    assert_eq!(archived["status"], "completed", "{archived}");
    let record = call(&mut c, "archive.get", json!({"id": session_id}));
    let files = record["files"].as_array().unwrap();
    let archived_task = files
        .iter()
        .find(|f| {
            f["copied"] == true && f["path"].as_str().is_some_and(|p| p.ends_with("/task.md"))
        })
        .unwrap_or_else(|| panic!("missing task.md in {record}"));
    let archived_conclusion = files
        .iter()
        .find(|f| {
            f["copied"] == true
                && f["path"]
                    .as_str()
                    .is_some_and(|p| p.ends_with("/panes/rd/result.md"))
        })
        .unwrap_or_else(|| panic!("missing panes/rd/result.md in {record}"));
    let task_bytes = call(
        &mut c,
        "archive.readFile",
        json!({"sessionId": session_id, "fileId": archived_task["id"], "offset": 0, "limit": 1024}),
    );
    assert_eq!(
        STANDARD.decode(task_bytes["base64"].as_str().unwrap())?,
        b"private task v3\n"
    );
    let conclusion_bytes = call(
        &mut c,
        "archive.readFile",
        json!({"sessionId": session_id, "fileId": archived_conclusion["id"], "offset": 0, "limit": 1024}),
    );
    assert_eq!(
        STANDARD.decode(conclusion_bytes["base64"].as_str().unwrap())?,
        b"offline manager conclusion\n"
    );
    let attachment_bytes = call(
        &mut c,
        "conversation.readAttachment",
        json!({"sessionId": session_id, "attachmentId": attachment["id"], "offset": 0, "limit": 1024}),
    );
    assert_eq!(
        STANDARD.decode(attachment_bytes["base64"].as_str().unwrap())?,
        b"diagram bytes\n"
    );
    Ok(())
}

#[test]
fn offline_manager_reconnect_mirrors_queued_role_report_before_delivery() -> Result<()> {
    let local = HcSession::start()?;
    let manager_hc = HcSession::start()?;
    let route = local.add_remote("manager-box", &manager_hc)?;
    install(&local)?;
    install(&manager_hc)?;

    let manager_repo = role_repo(&manager_hc, &[("app.txt", "v1\n")])?;
    let local_repo = role_repo(&local, &[("app.txt", "v1\n")])?;

    fs::write(
        manager_hc.root().join("codex.json"),
        json!({"steps": [
            {"state": "idle"},
            {"hook": "SessionStart"},
            {"state": "idle"},
            {"capture_input": "delivered-report", "through": "</troupe>"},
            {"run": ["python3.11", "-c", r#"import pathlib, re
home = pathlib.Path.home()
text = (home / "delivered-report").read_text()
match = re.search(r"([^\s<>]+/panes/rd/result\.md)", text)
assert match, text
target = pathlib.Path(match.group(1))
(home / "manager-read-conclusion").write_text(target.read_text())"#]},
            {"state": "idle"},
            {"await_file": "never"}
        ]})
        .to_string(),
    )?;
    fs::write(
        local.root().join("claude.json"),
        json!({"steps": [
            {"state": "idle"},
            {"capture_input": "role-init"},
            {"await_file": "report-now"},
            {"run": ["python3.11", "-c", r#"import pathlib, re, subprocess
home = pathlib.Path.home()
text = (home / "role-init").read_text()
conclusion = pathlib.Path(re.search(r"Use (.+?) as the result file", text).group(1))
conclusion.parent.mkdir(parents=True, exist_ok=True)
conclusion.write_text("report while manager was disconnected\n")
out = subprocess.run(["trp", "report", "while offline", "--file", str(conclusion)], capture_output=True, text=True)
(home / "reported.code").write_text(str(out.returncode))"#]},
            {"state": "idle"},
            {"await_file": "never"}
        ]})
        .to_string(),
    )?;

    let (_server, mut c) = control(&local);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let manager_machine = core_id(&manager_hc);
    let local_machine = core_id(&local);
    add_panes::insert_ssh_machine(&db, &manager_machine, "manager-box")?;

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
            "primaryMachineId": manager_machine,
            "repositories": [
                {"machineId": manager_machine, "path": manager_repo},
                {"machineId": local_machine, "path": local_repo}
            ],
            "integrationBranch": "integration",
            "worktreeRoot": local.root().join("worktrees")
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"cross","roles":[{"roleId":"role:rd","cliOrder":[claude["id"]],"count":1,"overrides":"","skills":[]}]}}),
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
        json!({"managerId": manager["id"], "name": "reconnect-mirror"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let session_id = session["id"].as_str().unwrap();
    let manager_dir: String = db.query_row(
        "SELECT directory FROM session_locations WHERE id=?",
        [session_id],
        |row| row.get(0),
    )?;
    call(
        &mut c,
        "worktree.create",
        json!({"sessionId": session_id, "name": "reconnect", "primaryMachineId": local_machine}),
    );
    wait_until("role started", || local.root().join("role-init").exists());

    drop(route);
    add_panes::set_ssh_machine_connection(&db, &manager_machine, "offline")?;
    fs::write(local.root().join("report-now"), "")?;
    wait_until("role reported offline", || {
        local.root().join("reported.code").exists()
    });
    assert_eq!(
        fs::read_to_string(local.root().join("reported.code"))?.trim(),
        "0"
    );
    assert!(!Path::new(&manager_dir).join("panes/rd/result.md").exists());

    let _reconnected = local.add_remote("manager-box", &manager_hc)?;
    add_panes::set_ssh_machine_connection(&db, &manager_machine, "online")?;
    wait_within(
        std::time::Duration::from_secs(30),
        || {
            json!(
                fs::read_to_string(manager_hc.root().join("manager-read-conclusion"))
                    .unwrap_or_default()
            )
        },
        |value| value.as_str().is_some_and(|text| !text.is_empty()),
    );
    assert_eq!(
        fs::read_to_string(manager_hc.root().join("manager-read-conclusion"))?,
        "report while manager was disconnected\n"
    );
    Ok(())
}
