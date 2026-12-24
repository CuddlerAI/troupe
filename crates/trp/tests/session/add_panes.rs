use super::support::MANAGER_LAUNCH_TIMEOUT;
use super::*;
use std::os::unix::fs::PermissionsExt;

const DEBT_RETRY_CAP_SECS: i64 = 300;

struct Crew {
    c: Client,
    _server: support::Process,
    wt: Value,
    number: String,
    rd: Value,
    core: HcSession,
}

fn steps(capture: &str, before: Value, after: Value) -> Value {
    let mut all = vec![json!({"state":"idle"})];
    all.extend(before.as_array().unwrap().iter().cloned());
    all.push(json!({"capture_input":capture}));
    all.push(
        json!({"run":["sh","-c",format!("cp \"$HOME/{capture}\" \"$HOME/input-$TROUPE_PANE.part\"; mv \"$HOME/input-$TROUPE_PANE.part\" \"$HOME/input-$TROUPE_PANE\"")]}),
    );
    all.extend(after.as_array().unwrap().iter().cloned());
    all.push(json!({"wait_input":true}));
    json!({"steps":all})
}

fn first_message(core: &HcSession, pane: &Value) -> String {
    let path = core
        .root()
        .join(format!("input-{}", pane["shortId"].as_str().unwrap()));
    wait_until("first message", || path.exists());
    fs::read_to_string(path).unwrap()
}

fn crew(manager: Value, rd: Value) -> Result<Crew> {
    crew_with(manager, rd, None, &[])
}

type Hold<'a> = &'a dyn Fn(&mut Client, &Value);

fn crew_with(
    manager: Value,
    rd: Value,
    hold: Option<Hold>,
    extra: &[(&str, &str)],
) -> Result<Crew> {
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
        core.root().join("codex.json"),
        steps("codex-input", manager, json!([])).to_string(),
    )?;
    fs::write(
        core.root().join("claude.json"),
        steps("claude-input", json!([]), rd).to_string(),
    )?;
    let (server, mut c) = control_with(&core, extra);
    let prepared = core.root().join("prepared");
    let prepare = match hold {
        Some(_) => format!(
            "while [ ! -e '{}' ]; do sleep 0.1; done",
            prepared.display()
        ),
        None => String::new(),
    };
    let m = setup(&mut c, &core, &prepare, json!([]));
    let team = claude_team(&mut c, &m["projectId"], "role:rd");
    let session = c.call(
        "session.create",
        json!({"name":"crew","managerId":m["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:")
        .to_owned();
    let dir = core.root().join(c.project_runs("sample")).join(&number);
    fs::write(dir.join("task.md"), "Original task")?;
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"name":"crew","sessionId":session["id"]}),
    );
    if let Some(hold) = hold {
        hold(&mut c, &wt);
        fs::write(&prepared, "")?;
    }
    let mut rd = Value::Null;
    wait_until("RD terminal", || {
        rd = call(&mut c, "pane.list", json!({}))[0].clone();
        rd["terminal"].is_object()
    });
    first_message(&core, &rd);
    Ok(Crew {
        c,
        _server: server,
        wt,
        number,
        rd,
        core,
    })
}

fn files(dir: &Path, found: &mut Vec<(std::path::PathBuf, Vec<u8>)>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, found);
        } else {
            found.push((path.clone(), fs::read(&path).unwrap()));
        }
    }
    found.sort();
}

fn delivered(core: &HcSession, pane: &Value) {
    first_message(core, pane);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3")).unwrap();
    wait_until("first message recorded as complete", || {
        db.query_row(
            "SELECT delivery FROM pane_launches WHERE pane=?1",
            [pane["id"].as_str().unwrap()],
            |r| r.get::<_, String>(0),
        )
        .is_ok_and(|d| d == "complete")
    });
}

pub(super) fn hc_get(core: &HcSession, addr: &str) -> Value {
    serde_json::from_slice(&core.hc().args(["get", addr]).output().unwrap().stdout).unwrap()
}

fn leaves(layout: &Value, found: &mut Vec<String>) {
    if layout["kind"] == "leaf" {
        found.push(layout["paneId"].as_str().unwrap().into());
    } else {
        leaves(&layout["first"], found);
        leaves(&layout["second"], found);
    }
}

pub(super) fn insert_ssh_machine(db: &rusqlite::Connection, id: &str, name: &str) -> Result<()> {
    db.execute(
        "INSERT INTO ssh_machines(id,machine) VALUES(?,?)",
        rusqlite::params![
            id,
            json!({
                "id": id,
                "config": {"name": name, "canSleep": false, "profileId": null},
                "address": {"kind": "ssh", "host": name},
                "setup": {"kind": "ready"},
                "connection": "online",
                "hcMachineId": id.trim_start_matches("machine:"),
                "trpVersion": trp_version::trp_build_version(),
                "trpManaged": true,
                "hcVersion": "0.1.22",
                "hcVersionStatus": "supported",
                "cliHealth": [],
                "toolHealth": []
            })
            .to_string()
        ],
    )?;
    Ok(())
}

pub(super) fn set_ssh_machine_connection(
    db: &rusqlite::Connection,
    id: &str,
    connection: &str,
) -> Result<()> {
    db.execute(
        "UPDATE ssh_machines SET machine=json_set(machine,'$.connection',?) WHERE id=?",
        [connection, id],
    )?;
    Ok(())
}

pub(super) fn wait_delivery(db: &rusqlite::Connection, what: &str, pane_id: &Value) {
    wait_until(what, || {
        db.query_row(
            "SELECT delivery FROM pane_launches WHERE pane=?",
            [pane_id.as_str().unwrap()],
            |row| row.get::<_, String>(0),
        )
        .is_ok_and(|value| value == "complete")
    });
}

fn fail_expert_move(
    machines: &TwoMachines,
    c: &mut Client,
    db: &rusqlite::Connection,
    session: &Value,
) -> Result<(Value, std::path::PathBuf, Value)> {
    wait_until("expert first message", || {
        machines.local.root().join("role-input").exists()
    });
    let expert = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(c, "pane.list", json!({})),
        |panes| panes[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    let session_number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    let target_session_dir = machines
        .away
        .root()
        .join(c.project_runs("sample"))
        .join(session_number);
    fs::create_dir_all(target_session_dir.join("panes"))?;
    fs::write(
        target_session_dir.join("panes/expert"),
        "preparation failure",
    )?;
    wait_delivery(db, "expert delivery", &expert["id"]);
    move_pane_online(c, db, &expert["id"], &machines.away_id)?;
    let moved = fs::read_to_string(target_session_dir.join("handoff-expert-1.md"))?;
    assert!(
        handoff::handoff_complete(&moved),
        "the handoff file is not complete when pane.move returns:\n{moved}"
    );
    let after_move = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(c, "pane.get", json!({"id": expert["id"]})),
        |pane| pane["state"]["activity"]["actions"] == json!(["relaunch", "nextLevel"]),
    );
    assert_eq!(
        moved,
        fs::read_to_string(target_session_dir.join("handoff-expert-1.md"))?
    );
    Ok((expert, target_session_dir, after_move))
}

pub(super) fn move_pane_online(
    c: &mut Client,
    db: &rusqlite::Connection,
    pane_id: &Value,
    machine_id: &str,
) -> Result<Value> {
    set_ssh_machine_connection(db, machine_id, "online")?;
    let input = json!({"id": pane_id, "machineId": machine_id});
    for _ in 0..100 {
        let reply = c.rpc("pane.move", input.clone());
        if reply["result"].is_object() {
            let moved = reply["result"].clone();
            assert_eq!(moved["machineId"], machine_id, "{moved}");
            return Ok(moved);
        }
        assert!(
            reply["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("offline")),
            "pane.move: {reply}"
        );
        set_ssh_machine_connection(db, machine_id, "online")?;
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(50));
    }
    anyhow::bail!("pane.move kept reporting the Machine offline")
}

struct TwoMachines {
    local: HcSession,
    away: HcSession,
    away_repo: std::path::PathBuf,
    away_id: String,
}

impl TwoMachines {
    fn start() -> Result<Self> {
        let local = HcSession::start()?;
        let away = HcSession::start()?;
        install(&local)?;
        install(&away)?;
        let away_repo = role_repo(&away, &[])?;
        git(
            &away_repo,
            &["remote", "add", "origin", away_repo.to_str().unwrap()],
        );
        let away_id = core_id(&away);
        Ok(Self {
            local,
            away,
            away_repo,
            away_id,
        })
    }

    fn attach(
        &self,
        hosting_url: Option<&str>,
    ) -> Result<(support::Process, Client, Value, rusqlite::Connection)> {
        self.attach_with(hosting_url, &[])
    }

    fn attach_with(
        &self,
        hosting_url: Option<&str>,
        extra: &[(&str, &str)],
    ) -> Result<(support::Process, Client, Value, rusqlite::Connection)> {
        let (server, mut c) = control_with(&self.local, extra);
        let manager = setup(&mut c, &self.local, "", json!([]));
        let project = call(&mut c, "project.get", json!({"id": manager["projectId"]}));
        let mut config = project["config"].clone();
        config["repositories"].as_array_mut().unwrap().push(json!({
            "machineId": self.away_id,
            "path": self.away_repo,
        }));
        config["worktreeRoot"] = json!(self.local.root().join("worktrees"));
        if let Some(url) = hosting_url {
            config["hostingUrl"] = json!(url);
        }
        call(
            &mut c,
            "project.update",
            json!({"id": manager["projectId"], "config": config}),
        );
        let local_repo = self.local.root().join("repo");
        fs::create_dir_all(&local_repo)?;
        if !local_repo.join(".git").exists() {
            git(&local_repo, &["init", "-b", "integration"]);
        }
        let db = rusqlite::Connection::open(self.local.root().join("data/state.sqlite3"))?;
        insert_ssh_machine(&db, &self.away_id, "away")?;
        Ok((server, c, manager, db))
    }
}

#[test]
fn machine_preparation_skips_an_unconfigured_secondary() -> Result<()> {
    check_machine_preparation(json!({}), None)
}

#[test]
fn machine_preparation_uses_the_secondary_override() -> Result<()> {
    check_machine_preparation(
        json!({"kind":"override","prepareCommand":r#"echo secondary >> "$HOME/setup-runs"; touch build.log"#,
        "cleanupCommand":r#"echo secondary >> "$HOME/cleanup-runs""#}),
        Some("secondary\n"),
    )
}

#[test]
fn machine_preparation_reuses_the_primary_commands_on_request() -> Result<()> {
    check_machine_preparation(json!({"kind":"reusePrimary"}), Some("primary\n"))
}

fn check_machine_preparation(settings: Value, expected: Option<&str>) -> Result<()> {
    let machines = TwoMachines::start()?;
    role_repo(&machines.local, &[(".gitignore", "build.log\n")])?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    fallback::script(
        &machines.local,
        "codex",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    for core in [&machines.local, &machines.away] {
        fallback::script(
            core,
            "claude",
            json!([{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"role-input"},{"wait_input":true}]),
            0,
        )?;
    }
    let (_server, mut c, manager, db) = machines.attach(None)?;
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    config["prepareCommand"] = json!(r#"echo primary >> "$HOME/setup-runs""#);
    config["cleanupCommand"] = json!(r#"echo primary >> "$HOME/cleanup-runs""#);
    config["machineCommands"] = if settings == json!({}) {
        settings
    } else {
        json!({&machines.away_id:settings})
    };
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let (session, wt) = start_claude_team_without_task(
        &mut c,
        &machines.local,
        &machines.local,
        "role:expert",
        &manager,
    )?;
    wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| w["activity"]["kind"] == "idle",
    );
    assert_eq!(
        fs::read_to_string(machines.local.root().join("setup-runs"))?,
        "primary\n"
    );
    let pane = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |p| p[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    wait_delivery(&db, "source expert delivery", &pane["id"]);
    move_pane_online(&mut c, &db, &pane["id"], &machines.away_id)?;
    let executions: Vec<(String,bool)> = db.prepare("SELECT machine,prepare_executed FROM worktree_machine_plans WHERE worktree=? ORDER BY is_primary DESC")?
        .query_map([wt["id"].as_str().unwrap()], |row| Ok((row.get(0)?,row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(
        executions,
        [
            (core_id(&machines.local), true),
            (machines.away_id.clone(), expected.is_some())
        ]
    );
    assert_eq!(
        fs::read_to_string(machines.away.root().join("setup-runs"))
            .ok()
            .as_deref(),
        expected
    );
    if expected.is_none() {
        let hints: i64 = db.query_row(
            "SELECT count(*) FROM conversation_entries WHERE session=? AND json_extract(entry,'$.content.kind')='hcNotice' AND json_extract(entry,'$.content.text') LIKE '%setup command%Skipped%'",
            [session["id"].as_str().unwrap()], |r| r.get(0)
        )?;
        assert_eq!(hints, 1);
    }
    archive::authorize_abandon(&machines.local, &mut c, &session)?;
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    let archived = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| {
            matches!(
                w["archiveProgress"]["status"].as_str(),
                Some("completed" | "blocked")
            )
        },
    );
    assert_eq!(
        archived["archiveProgress"],
        json!({"status":"completed","pending":[]})
    );
    assert_eq!(
        fs::read_to_string(machines.local.root().join("cleanup-runs"))?,
        "primary\n"
    );
    assert_eq!(
        fs::read_to_string(machines.away.root().join("cleanup-runs"))
            .ok()
            .as_deref(),
        expected
    );
    Ok(())
}

#[test]
fn manager_adds_a_reviewer_that_launches_without_changing_the_team() -> Result<()> {
    let add = json!([{"run":["sh","-c","while [ ! -e \"$HOME/add\" ]; do sleep 0.1; done; if [ -f task.md ]; then trp pane add reviewer > \"$HOME/pane-added\" 2> \"$HOME/pane-error\"; while [ ! -e \"$HOME/again\" ]; do sleep 0.1; done; trp pane add rd > \"$HOME/pane-rd\" 2> \"$HOME/pane-rd-error\"; fi; true"]}]);
    let Crew {
        core,
        _server: server,
        mut c,
        wt,
        number,
        rd,
        ..
    } = crew(add, json!([]))?;
    let mut config = Vec::new();
    files(&core.root().join("data/config"), &mut config);
    assert!(
        config
            .iter()
            .any(|(_, bytes)| String::from_utf8_lossy(bytes).contains("Claude team"))
    );
    let frozen = call(&mut c, "worktree.get", json!({"id":wt["id"]}))["frozenTeam"].clone();
    fs::write(core.root().join("add"), "")?;
    let added = core.root().join("pane-added");
    wait_until("trp pane add", || {
        fs::read_to_string(&added).is_ok_and(|s| !s.trim().is_empty())
            || core
                .root()
                .join("pane-error")
                .metadata()
                .is_ok_and(|m| m.len() > 0)
    });
    assert_eq!(
        fs::read_to_string(&added)?.trim(),
        "reviewer",
        "{}",
        fs::read_to_string(core.root().join("pane-error")).unwrap_or_default()
    );
    let panes = call(&mut c, "pane.list", json!({}));
    let reviewer = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "reviewer")
        .unwrap()
        .clone();
    assert_eq!(reviewer["role"]["roleId"], "role:reviewer");
    assert_eq!(reviewer["machineId"], rd["machineId"]);
    let message = first_message(&core, &reviewer);
    assert!(message.contains("trp report"), "{message}");
    assert!(message.contains("task.md"), "{message}");
    let reviewer = call(&mut c, "pane.get", json!({"id":reviewer["id"]}));
    let info = hc_get(
        &core,
        reviewer["terminal"]["hcTerminalId"].as_str().unwrap(),
    );
    assert_eq!(info["labels"]["troupe-pane"], reviewer["id"]);
    assert!(
        Path::new(info["cwd"].as_str().unwrap()).ends_with(format!("{number}/panes/reviewer")),
        "{info}"
    );
    let after = call(&mut c, "worktree.get", json!({"id":wt["id"]}));
    assert_eq!(after["frozenTeam"], frozen);
    let mut ids = Vec::new();
    leaves(&after["layout"], &mut ids);
    assert_eq!(
        ids,
        [rd["id"].as_str().unwrap(), reviewer["id"].as_str().unwrap()]
    );
    let mut unchanged = Vec::new();
    files(&core.root().join("data/config"), &mut unchanged);
    assert!(unchanged == config, "Team template file changed");
    let session = call(&mut c, "session.get", json!({"id":wt["sessionId"]}));
    let manager = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
    let added = after["addedRoles"].as_array().unwrap();
    assert_eq!(added.len(), 1, "{}", after["addedRoles"]);
    assert_eq!(added[0]["role"]["id"], "role:reviewer");
    assert_eq!(
        added[0]["member"],
        json!({"roleId":"role:reviewer","count":1,"cliOrder":manager["config"]["cliOrder"],"overrides":"","skills":[]})
    );
    assert_eq!(
        added[0]["cliProfiles"][0]["id"],
        manager["config"]["cliOrder"][0]
    );
    assert_eq!(
        reviewer["currentProfileId"],
        manager["config"]["cliOrder"][0]
    );

    fs::write(core.root().join("again"), "")?;
    let added_rd = core.root().join("pane-rd");
    wait_until("trp pane add rd", || {
        fs::read_to_string(&added_rd).is_ok_and(|s| !s.trim().is_empty())
            || core
                .root()
                .join("pane-rd-error")
                .metadata()
                .is_ok_and(|m| m.len() > 0)
    });
    assert_eq!(
        fs::read_to_string(&added_rd)?.trim(),
        "rd2",
        "{}",
        fs::read_to_string(core.root().join("pane-rd-error")).unwrap_or_default()
    );
    drop(server);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let short = session["managerShortId"].as_str().unwrap();
    let seq = |db: &rusqlite::Connection| -> rusqlite::Result<i64> {
        db.query_row(
            "SELECT command_seq FROM doc_routes WHERE short=?",
            [short],
            |r| r.get(0),
        )
    };
    let handled = seq(&db)?;
    db.execute(
        "UPDATE doc_routes SET command_seq=? WHERE short=?",
        rusqlite::params![handled - 1, short],
    )?;
    let (_server, mut c) = control(&core);
    wait_until("the request is read again", || {
        seq(&db).is_ok_and(|s| s >= handled)
    });
    let mut names: Vec<String> = call(&mut c, "pane.list", json!({}))
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["rd", "rd2", "reviewer"]);
    let branches = git(&core.root().join("repo"), &["branch", "--list", "troupe/*"]);
    assert!(!branches.contains("troupe/rd3/"), "{branches}");
    Ok(())
}

#[test]
fn shell_pane_stays_out_of_the_summary_and_a_second_rd_gets_its_own_branch() -> Result<()> {
    let Crew {
        core,
        _server,
        mut c,
        wt,
        number,
        rd,
        ..
    } = crew(json!([]), json!([]))?;
    let shell = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":null,"name":""}),
    );
    assert_eq!(shell["name"], "shell");
    assert!(shell["role"].is_null());
    let addr = shell["terminal"]["hcTerminalId"].as_str().unwrap();
    let info = hc_get(&core, addr);
    let rd_info = hc_get(&core, rd["terminal"]["hcTerminalId"].as_str().unwrap());
    assert_eq!(info["cwd"], rd_info["cwd"]);
    let out = core.root().join("shell-out");
    let release = core.root().join("shell-release");
    core.hc()
        .args([
            "send",
            addr,
            &format!(
                "echo \"[${{TROUPE_PANE:-none}}]\" > {}; sh -c 'printf \"\\033]7501;state=working:app=codex\\033\\\\\\\\\"; while [ ! -e {} ]; do sleep 0.1; done'",
                out.display(),
                release.display()
            ),
        ])
        .output()?;
    wait_until("shell command", || {
        fs::metadata(&out).is_ok_and(|meta| meta.len() > 0)
    });
    assert_eq!(fs::read_to_string(&out)?.trim(), "[none]");
    wait_until("hc reads the shell status", || {
        hc_get(&core, addr)["status"]["state"] == "working"
    });
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(2));
    assert_eq!(
        call(&mut c, "worktree.get", json!({"id":wt["id"]}))["activity"]["kind"],
        "idle"
    );
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":shell["id"]}))["state"],
        json!({"kind":"known","activity":{"kind":"idle"}})
    );
    assert_eq!(hc_get(&core, addr)["status"]["state"], "working");
    fs::write(&release, "")?;
    let second = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":"role:rd","name":""}),
    );
    assert_eq!(second["name"], "rd2");
    let message = first_message(&core, &second);
    let team = &call(&mut c, "worktree.get", json!({"id":wt["id"]}));
    assert_eq!(team["addedRoles"], json!([]));
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":second["id"]}))["currentProfileId"],
        team["frozenTeam"]["team"]["config"]["roles"][0]["cliOrder"][0]
    );
    assert!(message.contains("trp report"), "{message}");
    let branch = format!("troupe/rd2/{number}-crew");
    assert!(
        git(
            &core.root().join("repo"),
            &["worktree", "list", "--porcelain"]
        )
        .contains(&format!("branch refs/heads/{branch}\n"))
    );
    let second = call(&mut c, "pane.get", json!({"id":second["id"]}));
    let info = hc_get(&core, second["terminal"]["hcTerminalId"].as_str().unwrap());
    assert!(
        Path::new(info["cwd"].as_str().unwrap()).ends_with(format!("rd2-{number}-crew")),
        "{info}"
    );
    let layout = call(&mut c, "worktree.get", json!({"id":wt["id"]}))["layout"].clone();
    let mut ids = Vec::new();
    leaves(&layout, &mut ids);
    assert_eq!(
        ids,
        [
            rd["id"].as_str().unwrap(),
            shell["id"].as_str().unwrap(),
            second["id"].as_str().unwrap()
        ]
    );
    assert_eq!(layout["ratio"], json!(2.0 / 3.0));
    assert_eq!(layout["first"]["ratio"], json!(0.5));
    Ok(())
}

#[test]
fn change_role_asks_before_stopping_a_working_pane_and_relaunches_in_its_slot() -> Result<()> {
    let Crew {
        core,
        _server,
        mut c,
        wt,
        number,
        rd,
        ..
    } = crew(
        json!([{"run":["sh","-c","case \"$PWD\" in */panes/*) ;; *) while [ ! -e \"$HOME/prompt\" ]; do sleep 0.1; done; trp agent prompt rd Continue > \"$HOME/cold-dispatch\" 2> \"$HOME/prompt-error\"; echo $? > \"$HOME/prompt-exit\" ;; esac; true"]}]),
        json!([{"run":["echo","old-role-final-screen"]},{"state":"working"}]),
    )?;
    let shell = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":null,"name":""}),
    );
    wait_until("RD working", || {
        call(&mut c, "pane.get", json!({"id":rd["id"]}))["state"]["activity"]["kind"] == "working"
    });
    let refused = c.rpc(
        "pane.changeRole",
        json!({"paneId":rd["id"],"roleId":"role:reviewer"}),
    );
    assert_eq!(refused["error"]["code"], 1003, "{refused}");
    assert_eq!(
        refused["error"]["data"]["target"],
        json!({"resource":"pane","id":rd["id"]})
    );
    let old = rd["terminal"]["hcTerminalId"].as_str().unwrap();
    assert_ne!(hc_get(&core, old)["state"], "finished");
    let changed = call(
        &mut c,
        "pane.changeRole",
        json!({"paneId":rd["id"],"roleId":"role:reviewer","confirmWorking":true}),
    );
    assert_eq!(changed["replacedPaneId"], rd["id"]);
    let pane = &changed["pane"];
    assert_ne!(pane["id"], rd["id"]);
    assert_eq!(pane["role"]["roleId"], "role:reviewer");
    assert_eq!(pane["name"], "reviewer");
    assert_eq!(
        changed["layout"],
        json!({"kind":"split","direction":"horizontal","ratio":0.5,
            "first":{"kind":"leaf","paneId":pane["id"]},"second":{"kind":"leaf","paneId":shell["id"]}})
    );
    assert_eq!(
        call(&mut c, "worktree.get", json!({"id":wt["id"]}))["layout"],
        changed["layout"]
    );
    assert!(!core.hc().args(["get", old]).output()?.status.success());
    let closed = call(&mut c, "pane.get", json!({"id":rd["id"]}));
    assert_eq!(closed["state"], json!({"kind":"closed"}));
    assert!(closed["terminal"].is_null());
    assert!(
        closed["lastScreen"]
            .as_str()
            .is_some_and(|s| s.contains("old-role-final-screen")),
        "{closed}"
    );
    let message = first_message(&core, pane);
    assert!(message.contains("trp report"), "{message}");
    let pane = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    let info = hc_get(&core, pane["terminal"]["hcTerminalId"].as_str().unwrap());
    assert!(
        Path::new(info["cwd"].as_str().unwrap()).ends_with(format!("{number}/panes/reviewer")),
        "{info}"
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_secs(1));
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":rd["id"]}))["state"],
        json!({"kind":"closed"})
    );
    fs::write(core.root().join("prompt"), "")?;
    let exit = core.root().join("prompt-exit");
    wait_until("trp agent prompt", || {
        fs::read_to_string(&exit).is_ok_and(|s| !s.trim().is_empty())
    });
    assert_eq!(
        fs::read_to_string(&exit)?.trim(),
        "0",
        "{}",
        fs::read_to_string(core.root().join("prompt-error"))?
    );
    let dispatch = fs::read_to_string(core.root().join("cold-dispatch"))?;
    assert!(dispatch.trim().starts_with("dispatch:"));
    let before = call(&mut c, "worktree.get", json!({"id":wt["id"]}))["layout"].clone();
    let again = c.rpc(
        "pane.changeRole",
        json!({"paneId":rd["id"],"roleId":"role:reviewer","confirmWorking":true}),
    );
    assert_eq!(again["error"]["code"], -32602, "{again}");
    assert_eq!(
        again["error"]["message"],
        "Only running Role Panes can change Role"
    );
    assert_eq!(
        call(&mut c, "worktree.get", json!({"id":wt["id"]}))["layout"],
        before
    );
    let panes = call(&mut c, "pane.list", json!({}));
    let rd2 = panes
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["dispatch"]["id"] == dispatch.trim())
        .expect("dispatch should target the new RD instance");
    assert_eq!(rd2["name"], "rd2");
    first_message(&core, rd2);
    assert!(
        git(
            &core.root().join("repo"),
            &["worktree", "list", "--porcelain"]
        )
        .contains(&format!("branch refs/heads/troupe/rd2/{number}-crew\n"))
    );
    let rd2 = call(&mut c, "pane.get", json!({"id":rd2["id"]}));
    let info = hc_get(&core, rd2["terminal"]["hcTerminalId"].as_str().unwrap());
    assert!(
        Path::new(info["cwd"].as_str().unwrap()).ends_with(format!("rd2-{number}-crew")),
        "{info}"
    );
    Ok(())
}

fn refused(c: &mut Client, method: &str, input: Value, message: &str) {
    let reply = c.rpc(method, input);
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains(message),
        "{reply}"
    );
}

#[test]
fn panes_are_refused_before_preparation_finishes() -> Result<()> {
    let hold = |c: &mut Client, wt: &Value| {
        let names = |c: &mut Client| -> Vec<Value> {
            call(c, "pane.list", json!({}))
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["name"].clone())
                .collect()
        };
        assert_eq!(names(c), [json!("rd")]);
        for role in [json!("role:reviewer"), Value::Null] {
            refused(
                c,
                "pane.create",
                json!({"worktreeId":wt["id"],"role":role,"name":""}),
                "Finish Worktree setup before adding a Pane",
            );
        }
        assert_eq!(names(c), [json!("rd")]);
    };
    let mut crew = crew_with(json!([]), json!([]), Some(&hold), &[])?;
    let panes = call(&mut crew.c, "pane.list", json!({}));
    assert_eq!(panes.as_array().unwrap().len(), 1);
    assert_eq!(panes[0]["id"], crew.rd["id"]);
    let leaf = json!({"kind":"leaf","paneId":crew.rd["id"]});
    assert_eq!(
        call(&mut crew.c, "worktree.get", json!({"id":crew.wt["id"]}))["layout"],
        leaf
    );
    Ok(())
}

#[test]
fn refused_pane_changes_leave_panes_and_layout_untouched() -> Result<()> {
    let Crew {
        core,
        _server,
        mut c,
        wt,
        rd,
        ..
    } = crew(json!([]), json!([]))?;
    let layout = |c: &mut Client| call(c, "worktree.get", json!({"id":wt["id"]}))["layout"].clone();
    let count = |c: &mut Client| call(c, "pane.list", json!({})).as_array().unwrap().len();

    let second = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":"role:rd","name":""}),
    );
    let before = layout(&mut c);
    refused(
        &mut c,
        "pane.changeRole",
        json!({"paneId":second["id"],"roleId":"role:reviewer","confirmWorking":true}),
        "Launch in progress",
    );
    assert_eq!(layout(&mut c), before);
    first_message(&core, &second);
    let second = call(&mut c, "pane.get", json!({"id":second["id"]}));
    assert_eq!(second["role"]["roleId"], "role:rd");
    assert_ne!(
        hc_get(&core, second["terminal"]["hcTerminalId"].as_str().unwrap())["state"],
        "finished"
    );

    let shell = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":null,"name":""}),
    );
    let before = layout(&mut c);
    refused(
        &mut c,
        "pane.changeRole",
        json!({"paneId":shell["id"],"roleId":"role:reviewer","confirmWorking":true}),
        "Only running Role Panes can change Role",
    );
    assert_eq!(layout(&mut c), before);
    let shell = call(&mut c, "pane.get", json!({"id":shell["id"]}));
    assert!(shell["role"].is_null());
    assert_ne!(
        hc_get(&core, shell["terminal"]["hcTerminalId"].as_str().unwrap())["state"],
        "finished"
    );

    let panes = count(&mut c);
    for (name, message) in [
        (rd["name"].clone(), "already exists in this Worktree"),
        (json!("a b"), "Pane names accept"),
    ] {
        refused(
            &mut c,
            "pane.create",
            json!({"worktreeId":wt["id"],"role":"role:reviewer","name":name}),
            message,
        );
    }
    refused(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":null,"name":"shell"}),
        "already exists in this Worktree",
    );

    refused(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":null,"name":"","machineId":"machine:nowhere"}),
        "not a registered Machine",
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    let desk = json!({"id":"machine:desk","address":{"kind":"desktop","clientId":"desk"},
        "config":{"name":"Desktop","canSleep":true},"setup":{"kind":"ready"},
        "connection":"offline","hcMachineId":"desk-hc","hcVersionStatus":"unknown","cliHealth":[],"toolHealth":[]});
    db.execute(
        "INSERT INTO desktops(client,machine) VALUES('desk',?1)",
        [desk.to_string()],
    )?;
    refused(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":null,"name":"","machineId":"machine:desk"}),
        "offline",
    );
    let primary = json!({"id":rd["machineId"],"address":{"kind":"desktop","clientId":"primary"},
        "config":{"name":"Primary","canSleep":true},"setup":{"kind":"ready"},
        "connection":"offline","hcMachineId":"primary-hc","hcVersionStatus":"unknown","cliHealth":[],"toolHealth":[]});
    db.execute(
        "INSERT INTO desktops(client,machine) VALUES('primary',?1)",
        [primary.to_string()],
    )?;
    refused(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":null,"name":""}),
        "offline",
    );
    assert_eq!(count(&mut c), panes);
    assert_eq!(layout(&mut c), before);
    Ok(())
}

#[test]
fn panes_are_refused_once_archiving_starts() -> Result<()> {
    let Crew {
        core,
        _server,
        mut c,
        wt,
        rd,
        ..
    } = crew(json!([]), json!([]))?;
    first_message(&core, &rd);
    let layout = |c: &mut Client| call(c, "worktree.get", json!({"id":wt["id"]}))["layout"].clone();
    let panes = |c: &mut Client| call(c, "pane.list", json!({}));
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json('{\"status\":\"running\",\"step\":\"preflight\"}')) WHERE kind='worktree' AND id=?1",
        [wt["id"].as_str().unwrap()],
    )?;
    assert_eq!(
        call(&mut c, "worktree.get", json!({"id":wt["id"]}))["archiveProgress"]["status"],
        "running"
    );
    let before = (layout(&mut c), panes(&mut c));
    refused(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":"role:reviewer","name":""}),
        "Cannot modify Panes during Worktree archival",
    );
    refused(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":null,"name":""}),
        "Cannot modify Panes during Worktree archival",
    );
    refused(
        &mut c,
        "pane.changeRole",
        json!({"paneId":rd["id"],"roleId":"role:reviewer","confirmWorking":true}),
        "Cannot modify Panes during Worktree archival",
    );
    assert_eq!((layout(&mut c), panes(&mut c)), before);
    assert_ne!(
        hc_get(&core, rd["terminal"]["hcTerminalId"].as_str().unwrap())["state"],
        "finished"
    );
    Ok(())
}

#[test]
fn change_role_goes_on_when_hc_no_longer_has_the_old_terminal() -> Result<()> {
    let Crew {
        core,
        _server,
        mut c,
        wt,
        rd,
        ..
    } = crew(json!([]), json!([]))?;
    delivered(&core, &rd);
    let addr = rd["terminal"]["hcTerminalId"].as_str().unwrap().to_string();
    assert!(core.hc().args(["kill", &addr]).status()?.success());
    wait_until("old terminal finished", || {
        hc_get(&core, &addr)["state"] == "finished"
    });
    assert!(core.hc().args(["rm", &addr]).status()?.success());
    let changed = call(
        &mut c,
        "pane.changeRole",
        json!({"paneId":rd["id"],"roleId":"role:reviewer","confirmWorking":true}),
    );
    assert_eq!(changed["replacedPaneId"], rd["id"]);
    let mut found = vec![];
    leaves(&changed["layout"], &mut found);
    assert_eq!(
        found,
        vec![changed["pane"]["id"].as_str().unwrap().to_string()]
    );
    let old = call(&mut c, "pane.get", json!({"id":rd["id"]}));
    assert_eq!(old["state"], json!({"kind":"closed"}));
    assert_eq!(old["terminal"], Value::Null);
    assert_eq!(
        call(&mut c, "worktree.get", json!({"id":wt["id"]}))["layout"],
        changed["layout"]
    );
    Ok(())
}

#[test]
fn change_role_uses_the_new_roles_profile_machine() -> Result<()> {
    let Crew {
        core,
        _server,
        mut c,
        wt,
        ..
    } = crew(json!([]), json!([]))?;
    let reviewer = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":"role:reviewer","name":""}),
    );
    let remote = "machine:remote";
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    wait_delivery(&db, "Reviewer launch before changing role", &reviewer["id"]);
    insert_ssh_machine(&db, remote, "remote")?;
    db.execute(
        "UPDATE runtime_entities SET value=json_set(value,'$.machineId',?) WHERE kind='pane' AND id=?",
        rusqlite::params![remote, reviewer["id"].as_str().unwrap()],
    )?;
    let changed = call(
        &mut c,
        "pane.changeRole",
        json!({"paneId":reviewer["id"],"roleId":"role:rd","confirmWorking":true}),
    );
    assert_eq!(changed["pane"]["machineId"], core_id(&core));
    assert_eq!(changed["pane"]["role"]["roleId"], "role:rd");
    Ok(())
}

#[test]
fn failed_move_preserves_the_source_handoff_and_credentials_on_resume() -> Result<()> {
    let machines = TwoMachines::start()?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    fallback::script(
        &machines.local,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"role-input"},
            {"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c, manager, db) = machines.attach_with(None, SHORT_STARTUP_WATCH)?;
    let (session, _) = start_claude_team_without_task(
        &mut c,
        &machines.local,
        &machines.local,
        "role:expert",
        &manager,
    )?;
    let expert = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| {
            panes[0]["currentCliSession"]["sessionId"].is_string()
                && panes[0]["state"]["activity"]["kind"] == "working"
        },
    )[0]
    .clone();
    let id = expert["id"].as_str().unwrap();
    wait_delivery(&db, "source expert delivery", &expert["id"]);
    let generation = || -> rusqlite::Result<i64> {
        db.query_row(
            "SELECT launch_generation FROM pane_launches WHERE pane=?",
            [id],
            |r| r.get(0),
        )
    };
    let source_token_active = || -> rusqlite::Result<bool> {
        db.query_row("SELECT EXISTS(SELECT 1 FROM doc_routes WHERE short=? AND machine='' AND token IS NOT NULL)",
            [expert["shortId"].as_str().unwrap()], |r| r.get(0))
    };
    let before = generation()?;
    let source_dir = machines.local.root().join(c.project_runs("sample")).join(
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:"),
    );
    let source_file = source_dir.join("handoff-expert-1.md");
    fs::write(&source_file, "previous handoff")?;
    db.execute("INSERT INTO handoffs(owner,path,number,to_profile,to_index,cause,old_session,state,note,generation)
                VALUES(?,?,1,?,0,'manual',?,'declined','previous note',?)",
        rusqlite::params![id,source_file.to_str().unwrap(),expert["currentProfileId"].as_str().unwrap(),
            expert["currentCliSession"]["sessionId"].as_str().unwrap(),before])?;
    let target_file = machines
        .away
        .root()
        .join(c.project_runs("sample"))
        .join(source_dir.file_name().unwrap())
        .join("handoff-expert-1.md");
    fs::create_dir_all(&target_file)?;
    assert!(source_token_active()?);
    set_ssh_machine_connection(&db, &machines.away_id, "online")?;
    let reply = c.rpc("pane.move", json!({"id":id,"machineId":machines.away_id}));
    assert!(
        reply["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("file.write")),
        "{reply}"
    );
    let after = call(&mut c, "pane.get", json!({"id":id}));
    for key in ["machineId", "terminal", "state", "currentCliSession"] {
        assert_eq!(after[key], expert[key], "{key}");
    }
    assert_eq!(generation()?, before);
    assert!(source_token_active()?);
    let previous: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=? AND cause='manual' AND state='declined'
        AND generation=? AND note='previous note')",
        rusqlite::params![id, before],
        |r| r.get(0),
    )?;
    assert!(
        previous,
        "source handoff changed after the target rejected file.write"
    );
    assert_eq!(fs::read_to_string(&source_file)?, "previous handoff");
    fs::remove_file(machines.local.root().join("role-input"))?;
    call(&mut c, "pane.resume", json!({"id":id}));
    let prompt = fallback::capture(&machines.local, "role-input");
    assert!(!prompt.contains("handoff-expert"), "{prompt}");
    wait_delivery(&db, "resumed source expert", &expert["id"]);
    assert_eq!(generation()?, before + 1);
    fs::remove_dir(&target_file)?;
    set_ssh_cli_health(
        &db,
        &machines.away_id,
        json!([{"cli":"claude","versionStatus":"supported","version":"1.0","login":"loggedOut"}]),
    )?;
    move_pane_online(&mut c, &db, &expert["id"], &machines.away_id)?;
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":id})),
        |pane| pane["state"]["activity"]["reason"] == "auth",
    );
    assert_eq!(generation()?, before + 2);
    assert!(!source_token_active()?);
    Ok(())
}

#[test]
fn manager_cli_moves_an_expert_to_another_machine() -> Result<()> {
    let machines = TwoMachines::start()?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    fs::write(
        machines.away.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"moved-input"},
            {"run":["sh","-c","touch \"$HOME/moved\";"]},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::copy(
        machines.away.root().join("claude.json"),
        machines.away.root().join("codex.json"),
    )?;
    fs::write(
        machines.local.root().join("claude.json"),
        json!({"steps":[{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"role-input"},{"wait_input":true}]}).to_string(),
    )?;
    let away_id = &machines.away_id;
    fs::write(
        machines.local.root().join("codex.json"),
        json!({"steps":[
            {"state":"idle"},
            {"run":["sh","-ec",format!("if mkdir \"$HOME/manager-claim\" 2>/dev/null; then while [ ! -e \"$HOME/move-now\" ]; do sleep 0.05; done; trp pane move expert --machine {away_id} > \"$HOME/move-result\" 2>&1; fi") ]},
            {"wait_input":true}
        ]})
        .to_string(),
    )?;
    let (_server, mut c, manager, db) = machines.attach(None)?;
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    config["repositories"].as_array_mut().unwrap().truncate(1);
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let (session, wt) = start_claude_team_without_task(
        &mut c,
        &machines.local,
        &machines.local,
        "role:reviewer",
        &manager,
    )?;
    let reviewer_pane = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| panes[0]["terminal"].is_object(),
    )[0]
    .clone();
    wait_until("rd first message", || {
        machines.local.root().join("role-input").exists()
    });
    let added = call(
        &mut c,
        "pane.create",
        json!({"worktreeId":wt["id"],"role":"role:expert","name":""}),
    );
    let panes = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| {
            panes.as_array().is_some_and(|panes| {
                panes
                    .iter()
                    .any(|pane| pane["id"] == added["id"] && pane["terminal"].is_object())
            })
        },
    );
    let pane = panes
        .as_array()
        .and_then(|panes| panes.iter().find(|pane| pane["id"] == added["id"]))
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("added Expert Pane missing"))?;
    wait_delivery(&db, "expert delivery", &pane["id"]);
    set_ssh_machine_connection(&db, away_id, "online")?;
    fs::write(machines.local.root().join("move-now"), "")?;
    wait_until("manager pane move", || {
        fs::read_to_string(machines.local.root().join("move-result"))
            .is_ok_and(|text| !text.is_empty())
    });
    let result = fs::read_to_string(machines.local.root().join("move-result"))?;
    assert!(
        result.contains("machineMove") || result.contains("switching"),
        "{result}"
    );
    wait_until("target machine launch", || {
        machines.away.root().join("moved").exists()
    });
    let moved_message = fs::read_to_string(machines.away.root().join("moved-input"))?;
    assert!(moved_message.contains("no task file"), "{moved_message}");
    assert!(!moved_message.contains("task.md"), "{moved_message}");
    let moved = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(moved["machineId"], *away_id);
    assert_eq!(moved["worktreeId"], wt["id"]);
    assert_eq!(reviewer_pane["machineId"], core_id(&machines.local));
    let (cache, checkout): (String, String) = db.query_row(
        "SELECT c.directory, p.directory FROM managed_repository_caches c
         JOIN pane_machine_checkouts p ON c.machine=p.machine AND c.directory=p.repository
         WHERE c.project=? AND p.pane=?",
        rusqlite::params![project["id"].as_str(), pane["id"].as_str()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert!(Path::new(&cache).starts_with(machines.away.root()));
    assert_ne!(cache, checkout);
    assert_eq!(
        git(Path::new(&checkout), &["rev-parse", "HEAD"]),
        git(
            &machines.local.root().join("repo"),
            &["rev-parse", "integration"]
        )
    );
    assert!(session["id"].is_string());
    Ok(())
}

pub(super) fn offline_move_cli_scripts(source: &HcSession, target: &HcSession) -> Result<()> {
    fallback::script(
        source,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"source-task"},
            {"await_file":"stale-status"},{"state":"blocked","kind":"error","msg":"obsolete source error"},
            {"hook":"StopFailure","fields":{"error":"authentication_failed"}},
            {"run":["touch","stale-sent"]},{"await_file":"hold"}
        ]),
        0,
    )?;
    fallback::script(
        target,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},
            {"capture_input":"auth-input","snapshot":{"marker":"/handoff-","to":"auth-handoff"}},
            {"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    fallback::script(
        target,
        "codex",
        json!([
            {"state":"idle"},{"capture_input":"target-input","snapshot":{"marker":"/handoff-","to":"target-handoff"}},
            {"state":"working"},{"hook":"SessionStart"},{"await_file":"hold"}
        ]),
        0,
    )?;
    fallback::script(
        source,
        "codex",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"await_file":"dispatch-now"},
            {"state":"working"},{"user":"Review the recovery plan"},{"hook":"UserPromptSubmit"},
            {"assistant":"The manager approved the recovery plan."},{"hook":"Stop"},{"state":"idle"},
            {"run":["sh","-ec",r#"trp agent prompt expert "continue the recorded assignment" > "$HOME/dispatched""#]},
            {"await_file":"hold"}
        ]),
        0,
    )
}

pub(super) fn start_offline_move_team(
    c: &mut Client,
    source: &HcSession,
    target: &HcSession,
) -> Result<(Value, Value, Value)> {
    let target_id = core_id(target);
    let target_repo = role_repo(target, &[])?;
    git(
        &target_repo,
        &["remote", "add", "origin", target_repo.to_str().unwrap()],
    );
    let manager = setup(c, source, "", json!([]));
    let project = call(c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    config["repositories"]
        .as_array_mut()
        .unwrap()
        .push(json!({"machineId":target_id,"path":target_repo}));
    config["rules"] = json!("Retain the recorded project rules.");
    call(
        c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let first = call(
        c,
        "cliProfile.create",
        json!({"name":"First","cli":"claude","model":"first-claude","flags":[]}),
    );
    let next = call(
        c,
        "cliProfile.create",
        json!({"name":"Second","cli":"codex","model":"second-codex","flags":[]}),
    );
    let mut roles = Vec::new();
    for (role, count) in [("role:expert", 2), ("role:rd", 1), ("role:qa", 1)] {
        roles.push(json!({
            "roleId":role, "count":count, "cliOrder":[first["id"],next["id"]],
            "overrides":"", "skills":[]
        }));
    }
    let team = call(
        c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Remote roles","roles":roles}}),
    );
    let session = c.call(
        "session.create",
        json!({"name":"offline","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    call(
        c,
        "worktree.create",
        json!({"name":"offline","sessionId":session["id"]}),
    );
    Ok((session, first["id"].clone(), next["id"].clone()))
}

pub(super) fn set_ssh_cli_health(db: &rusqlite::Connection, id: &str, health: Value) -> Result<()> {
    db.execute(
        "UPDATE ssh_machines SET machine=json_set(machine,'$.cliHealth',json(?)) WHERE id=?",
        rusqlite::params![health.to_string(), id],
    )?;
    Ok(())
}

fn check_offline_move_rejections(
    c: &mut Client,
    db: &rusqlite::Connection,
    target: &HcSession,
    target_id: &str,
    expert: &Value,
) -> Result<()> {
    let mut reject = |machine: &str, expected: &str| {
        let reply = c.rpc("pane.move", json!({"id":expert["id"],"machineId":machine}));
        assert!(
            reply["error"]["message"]
                .as_str()
                .is_some_and(|msg| msg.contains(expected)),
            "{reply}"
        );
        let pane = call(c, "pane.get", json!({"id":expert["id"]}));
        assert_eq!(pane["machineId"], expert["machineId"]);
        assert_eq!(pane["terminal"], expert["terminal"]);
    };
    let unregistered = "machine:other";
    insert_ssh_machine(db, unregistered, "other")?;
    reject(unregistered, "disconnected");
    let repo = target.root().join("repo");
    fs::rename(repo.join(".git"), repo.join("saved-git"))?;
    reject(target_id, "not a git repository");
    fs::rename(repo.join("saved-git"), repo.join(".git"))?;
    set_ssh_cli_health(
        db,
        target_id,
        json!([
            {"cli":"claude","versionStatus":"missing","version":null,"login":"unknown"},
            {"cli":"codex","versionStatus":"missing","version":null,"login":"unknown"}
        ]),
    )?;
    reject(target_id, "Select a CLI Profile explicitly");
    let worktree = expert["worktreeId"].as_str().unwrap();
    let previous: String = db.query_row(
        "SELECT json_extract(value,'$.archiveProgress') FROM runtime_entities WHERE id=?",
        [worktree],
        |row| row.get(0),
    )?;
    let change =
        "UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json(?)) WHERE id=?";
    db.execute(change, [r#"{"status":"completed","pending":[]}"#, worktree])?;
    reject(target_id, "during archival");
    db.execute(change, [previous.as_str(), worktree])?;
    Ok(())
}

#[test]
fn offline_panes_use_target_cli_health_and_retire_the_source_terminal_on_reconnect() -> Result<()> {
    let machines = TwoMachines::start()?;
    let target = &machines.local;
    let source = &machines.away;
    let route = target.add_remote("away", source)?;
    let target_id = core_id(target);
    offline_move_cli_scripts(source, target)?;
    let (server, mut c) = control(target);
    let (session, first_profile, next_profile) = start_offline_move_team(&mut c, source, target)?;
    let panes = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |rows| {
            rows.as_array().is_some_and(|rows| {
                rows.len() == 4
                    && rows.iter().all(|pane| {
                        pane["currentCliSession"]["sessionId"].is_string()
                            && pane["terminal"].is_object()
                    })
            })
        },
    );
    let panes = panes.as_array().unwrap();
    let expert = panes.iter().find(|pane| pane["name"] == "expert").unwrap();
    let second_expert = panes.iter().find(|pane| pane["name"] == "expert2").unwrap();
    let db = rusqlite::Connection::open(target.root().join("data/state.sqlite3"))?;
    for pane in panes {
        assert_eq!(pane["machineId"], machines.away_id);
        wait_delivery(&db, "source received task", &pane["id"]);
    }
    fs::write(source.root().join("dispatch-now"), "")?;
    fallback::capture(source, "dispatched");
    wait_within(
        HOOK_TIMEOUT,
        || {
            call(
                &mut c,
                "conversation.read",
                json!({"sessionId":session["id"],"limit":10}),
            )
        },
        |page| {
            page["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["content"]["text"] == "The manager approved the recovery plan.")
        },
    );
    let old_address = expert["terminal"]["hcTerminalId"]
        .as_str()
        .unwrap()
        .strip_prefix("away/")
        .unwrap();
    let old_state = || hc_get(source, old_address)["state"].clone();
    assert_ne!(old_state(), "finished");
    insert_ssh_machine(&db, &machines.away_id, "away")?;
    insert_ssh_machine(&db, &target_id, "target")?;
    set_ssh_cli_health(
        &db,
        &target_id,
        json!([{"cli":"claude","versionStatus":"supported","version":"1.0","login":"loggedOut"}]),
    )?;
    assert_eq!(
        call(&mut c, "machine.get", json!({"id":machines.away_id}))["connection"],
        "online"
    );
    let source_test = source.root().join("bin/test");
    fs::write(
        &source_test,
        r#"#!/bin/sh
case "$1:$2" in
    -f:*/task.md)
        touch "$HOME/move-reading-source-task"
        while [ ! -e "$HOME/continue-source-read" ]; do sleep 0.05; done
        ;;
esac
exec /usr/bin/test "$@"
"#,
    )?;
    fs::set_permissions(source_test, fs::Permissions::from_mode(0o755))?;
    std::thread::scope(|scope| -> Result<()> {
        scope.spawn(|| {
            wait_until("online move reading the source task", || {
                source.root().join("move-reading-source-task").exists()
            });
            drop(route);
            fs::write(source.root().join("continue-source-read"), "").unwrap();
        });
        move_pane_online(&mut c, &db, &second_expert["id"], &target_id)?;
        Ok(())
    })?;
    let auth = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":second_expert["id"]})),
        |pane| pane["state"]["activity"]["reason"] == "auth",
    );
    assert_eq!(auth["currentProfileId"], first_profile);
    assert_eq!(
        auth["state"]["activity"]["actions"],
        json!(["openTerminal", "relaunch", "nextLevel"])
    );
    let auth_path: String = db.query_row(
        "SELECT path FROM handoffs WHERE owner=?",
        [second_expert["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    let auth_handoff = fs::read_to_string(&auth_path)?;
    assert!(
        auth_handoff
            .contains("Original Machine offline. Previous CLI could not provide a Handoff note.")
    );
    set_ssh_cli_health(
        &db,
        &target_id,
        json!([{"cli":"claude","versionStatus":"supported","version":"1.0","login":"loggedIn"}]),
    )?;
    call(&mut c, "pane.relaunch", json!({"id":second_expert["id"]}));
    wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":second_expert["id"]})),
        |pane| pane["state"]["activity"]["kind"] == "working",
    );
    let auth_input = fallback::capture(target, "auth-input");
    assert_eq!(handoff::named_file(&auth_input), auth_path, "{auth_input}");
    assert_eq!(fallback::capture(target, "auth-handoff"), auth_handoff);
    set_ssh_machine_connection(&db, &machines.away_id, "offline")?;
    assert_eq!(
        call(&mut c, "machine.get", json!({"id":machines.away_id}))["connection"],
        "offline"
    );
    for role_id in ["role:rd", "role:qa"] {
        let pane = panes
            .iter()
            .find(|pane| pane["role"]["roleId"] == role_id)
            .unwrap();
        let reply = c.rpc("pane.move", json!({"id":pane["id"],"machineId":target_id}));
        assert_eq!(reply["error"]["code"], 1002, "{reply}");
    }
    check_offline_move_rejections(&mut c, &db, target, &target_id, expert)?;
    set_ssh_cli_health(
        &db,
        &target_id,
        json!([{"cli":"claude","versionStatus":"missing","version":null,"login":"unknown"}]),
    )?;
    let moved = move_pane_online(&mut c, &db, &expert["id"], &target_id)?;
    assert_eq!(moved["currentProfileId"], next_profile);
    let running = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":expert["id"]})),
        |pane| {
            pane["currentCliSession"]["cli"] == "codex"
                && pane["state"]["activity"]["kind"] == "working"
        },
    );
    let input = fallback::capture(target, "target-input");
    assert!(
        Path::new(&handoff::named_file(&input)).starts_with(target.root()),
        "{input}"
    );
    let handoff = fallback::capture(target, "target-handoff");
    assert!(
        handoff
            .contains("Original Machine offline. Previous CLI could not provide a Handoff note."),
        "{handoff}"
    );
    assert!(
        handoff.contains("continue the recorded assignment"),
        "{handoff}"
    );
    assert!(
        handoff.contains("The manager approved the recovery plan."),
        "{handoff}"
    );
    let directory = Path::new(&handoff::named_file(&input))
        .parent()
        .unwrap()
        .to_owned();
    assert!(
        fs::read_to_string(directory.join("panes/expert/role.md"))?
            .contains("Retain the recorded project rules.")
    );
    assert_ne!(old_state(), "finished");
    fs::write(source.root().join("stale-status"), "")?;
    let source_cwd = hc_get(source, old_address)["cwd"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_until("old CLI emitted stale status", || {
        Path::new(&source_cwd).join("stale-sent").exists()
    });
    drop(c);
    drop(server);
    let (_server, mut c) = control(target);
    let _reconnected = target.add_remote("returned", source)?;
    let label = format!("troupe-pane={}", expert["id"].as_str().unwrap());
    wait_until("source terminal stopped", || {
        archive::terminals(source, &label)
            .unwrap()
            .iter()
            .all(|t| t["state"] == "finished")
    });
    let resumed = call(&mut c, "pane.get", json!({"id":expert["id"]}));
    assert_eq!(resumed["terminal"], running["terminal"], "{resumed}");
    assert_eq!(
        resumed["currentCliSession"], running["currentCliSession"],
        "{resumed}"
    );
    assert_eq!(resumed["state"]["activity"]["kind"], "working", "{resumed}");
    Ok(())
}

#[test]
fn offline_reviewer_keeps_manager_task_and_pr_across_a_live_reconnect() -> Result<()> {
    let machines = TwoMachines::start()?;
    let manager = &machines.local;
    let source = &machines.away;
    let target = HcSession::start()?;
    install(&target)?;
    let route = manager.add_remote("worker", source)?;
    let _target_route = manager.add_remote("target", &target)?;
    let target_repo = role_repo(&target, &[])?;
    git(
        &target_repo,
        &["remote", "add", "origin", target_repo.to_str().unwrap()],
    );
    let sha = git(&target_repo, &["rev-parse", "HEAD"]).trim().to_owned();
    git(&target_repo, &["update-ref", "refs/pull/7/head", &sha]);
    let gh = target.root().join("bin/gh");
    fs::write(&gh, "#!/bin/sh\necho team/project\n")?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    fallback::script(
        source,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"review-input"},
            {"await_file":"old-status"},{"state":"blocked","kind":"error","msg":"stale review failure"},
            {"hook":"StopFailure","fields":{"error":"authentication_failed"}},
            {"run":["sh","-c",r#"echo done > "$HOME/old-status-sent""#]},{"await_file":"hold"}
        ]),
        0,
    )?;
    fallback::script(
        &target,
        "claude",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},
            {"capture_input":"new-input","snapshot":{"marker":"/handoff-","to":"new-handoff"}},
            {"state":"working"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(manager);
    let m = setup(&mut c, manager, "", json!([]));
    let project = call(&mut c, "project.get", json!({"id":m["projectId"]}));
    let mut config = project["config"].clone();
    let target_id = core_id(&target);
    config["repositories"]
        .as_array_mut()
        .unwrap()
        .push(json!({"machineId":target_id,"path":target_repo}));
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let db = rusqlite::Connection::open(manager.root().join("data/state.sqlite3"))?;
    let (session, _) = start_claude_team_with_task(
        &mut c,
        manager,
        source,
        "role:reviewer",
        &m,
        Some("Original task"),
    )?;
    fallback::capture(source, "review-input");
    let pane = wait_for(
        || call(&mut c, "pane.list", json!({})),
        |rows| rows[0]["currentCliSession"]["sessionId"].is_string(),
    )[0]
    .clone();
    assert_eq!(pane["machineId"], machines.away_id);
    wait_delivery(&db, "source reviewer delivery", &pane["id"]);
    let run = c.project_runs("sample").join(
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:"),
    );
    let conclusion = "pr-7/review.md";
    fs::create_dir_all(source.root().join(&run).join("pr-7"))?;
    fs::write(
        source.root().join(&run).join(conclusion),
        "Unreported source finding",
    )?;
    db.execute(
        "INSERT INTO manager_dispatches(pane,request,status,conclusion,text,review) VALUES(?,?,'sent',?,?,?)",
        rusqlite::params![pane["id"].as_str().unwrap(),"review-request",conclusion,"Review the new patch",
            json!({"repository":"team/project","number":7,"sha":sha}).to_string()],
    )?;
    drop(route);
    insert_ssh_machine(&db, &machines.away_id, "worker")?;
    set_ssh_machine_connection(&db, &machines.away_id, "offline")?;
    insert_ssh_machine(&db, &target_id, "target")?;
    let task = "Manager revised the scope after the worker disconnected.";
    fs::write(manager.root().join(&run).join("task.md"), task)?;
    move_pane_online(&mut c, &db, &pane["id"], &target_id)?;
    let handoff = fallback::capture(&target, "new-handoff");
    for line in [
        "Original Machine offline. Previous CLI could not provide a Handoff note.",
        "Review the new patch",
        "team/project #7",
        &sha,
        conclusion,
        "task.md",
    ] {
        assert!(handoff.contains(line), "{handoff}");
    }
    let target_run = target.root().join(&run);
    assert_eq!(fs::read_to_string(target_run.join("task.md"))?, task);
    assert!(!target_run.join(conclusion).exists());
    assert!(!handoff.contains("Unreported source finding"), "{handoff}");
    let running = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| {
            p["state"]["activity"]["kind"] == "working"
                && p["currentCliSession"]["sessionId"].is_string()
        },
    );
    let last_event: i64 = db.query_row("SELECT max(sequence) FROM events", [], |row| row.get(0))?;
    let _reconnected = manager.add_remote("worker", source)?;
    fs::write(source.root().join("old-status"), "")?;
    fallback::capture(source, "old-status-sent");
    let label = format!("troupe-pane={}", pane["id"].as_str().unwrap());
    set_ssh_machine_connection(&db, &machines.away_id, "online")?;
    wait_until("reconnected source reviewer stopped", || {
        archive::terminals(source, &label)
            .unwrap()
            .iter()
            .all(|row| row["state"] == "finished")
    });
    let current = call(&mut c, "pane.get", json!({"id":pane["id"]}));
    assert_eq!(current["terminal"], running["terminal"], "{current}");
    assert_eq!(
        current["currentCliSession"], running["currentCliSession"],
        "{current}"
    );
    assert_eq!(current["state"]["activity"]["kind"], "working", "{current}");
    let stale_blocks: i64 = db.query_row(
        "SELECT count(*) FROM events WHERE sequence>? AND json_extract(event,'$.paneId')=?
         AND json_extract(event,'$.kind')='paneStateChanged'
         AND json_extract(event,'$.state.activity.kind')='blocked'",
        rusqlite::params![last_event, pane["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    assert_eq!(stale_blocks, 0);
    Ok(())
}

#[test]
fn moved_role_relaunch_keeps_handoff_when_target_preparation_fails() -> Result<()> {
    let machines = TwoMachines::start()?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    fs::write(
        machines.away.root().join("claude.json"),
        json!({"steps":[{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"handoff-input"},{"state":"working"},{"wait_input":true}]}).to_string(),
    )?;
    fs::write(
        machines.local.root().join("claude.json"),
        json!({"steps":[{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"role-input"},{"wait_input":true}]})
            .to_string(),
    )?;
    let (_server, mut c, manager, db) = machines.attach(None)?;
    let (session, _wt) = start_claude_team_without_task(
        &mut c,
        &machines.local,
        &machines.local,
        "role:expert",
        &manager,
    )?;
    let (expert, target_session_dir, after_move) =
        fail_expert_move(&machines, &mut c, &db, &session)?;
    assert_eq!(after_move["machineId"], machines.away_id, "{after_move}");
    let locked: i64 = db.query_row(
        "SELECT count(*) FROM cli_unavailable WHERE machine=? AND cli='claude'",
        [&machines.away_id],
        |row| row.get(0),
    )?;
    assert_eq!(locked, 0);
    let handoff_path = target_session_dir.join("handoff-expert-1.md");
    let old_session = expert["currentCliSession"]["sessionId"].as_str().unwrap();
    let original = handoff::wait_handoff_text(&handoff_path, "the old CLI session", |text| {
        text.contains(old_session)
    });
    fs::remove_file(target_session_dir.join("panes/expert"))?;
    call(&mut c, "pane.relaunch", json!({"id":expert["id"]}));
    wait_until("handoff after relaunch", || {
        machines.away.root().join("handoff-input").is_file()
    });
    let message = fs::read_to_string(machines.away.root().join("handoff-input"))?;
    assert_eq!(Path::new(&handoff::named_file(&message)), handoff_path);
    assert_eq!(
        handoff::wait_handoff_text(&handoff_path, "the complete handoff file", |_| true),
        original
    );
    assert!(!message.contains("task.md"), "{message}");
    Ok(())
}

struct FailedTwoLevelMove {
    _server: support::Process,
    c: Client,
    expert: Value,
    target_session_dir: std::path::PathBuf,
    level_codex: Value,
}

fn start_failed_two_level_expert_move(machines: &TwoMachines) -> Result<FailedTwoLevelMove> {
    fs::write(
        machines.away.root().join("codex.json"),
        json!({"steps":[{"state":"idle"},
            {"capture_input":"handoff-input","snapshot":{"marker":"/handoff-","to":"handoff-at-first-message"}},
            {"state":"working"},{"hook":"SessionStart"},{"wait_input":true}]})
        .to_string(),
    )?;
    fs::write(
        machines.local.root().join("claude.json"),
        json!({"steps":[{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"role-input"},{"wait_input":true}]})
            .to_string(),
    )?;
    let (server, mut c, manager, db) = machines.attach(None)?;
    let level_claude = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"level-claude","cli":"claude","model":"level-claude","flags":[]}),
    );
    let level_codex = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"level-codex","cli":"codex","model":"level-codex","flags":[]}),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Move levels","roles":[{"roleId":"role:expert","count":1,
            "cliOrder":[level_claude["id"], level_codex["id"]],"overrides":"","skills":[]}]}}),
    );
    let session = c.call(
        "session.create",
        json!({"name":"move-level","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    call(
        &mut c,
        "worktree.create",
        json!({"name":"move-level","sessionId":session["id"],"primaryMachineId":core_id(&machines.local)}),
    );
    let (expert, target_session_dir, _) = fail_expert_move(machines, &mut c, &db, &session)?;
    Ok(FailedTwoLevelMove {
        _server: server,
        c,
        expert,
        target_session_dir,
        level_codex,
    })
}

#[test]
fn moved_role_next_level_updates_levels_in_reused_handoff() -> Result<()> {
    let machines = TwoMachines::start()?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    let FailedTwoLevelMove {
        _server,
        mut c,
        expert,
        target_session_dir,
        level_codex,
    } = start_failed_two_level_expert_move(&machines)?;
    let handoff_path = target_session_dir.join("handoff-expert-1.md");
    let original = handoff::wait_handoff_text(
        &handoff_path,
        "the levels after the machine move",
        |text| {
            text.contains("Level 1 level-claude (claude level-claude) → Level 1 level-claude (claude level-claude). Reason: Change Machine")
        },
    );
    fs::remove_file(target_session_dir.join("panes/expert"))?;
    call(&mut c, "pane.nextLevel", json!({"id":expert["id"]}));
    wait_until("handoff after nextLevel", || {
        machines.away.root().join("handoff-input").is_file()
    });
    let message = fs::read_to_string(machines.away.root().join("handoff-input"))?;
    assert_eq!(Path::new(&handoff::named_file(&message)), handoff_path);
    let updated = handoff::wait_handoff_text(&handoff_path, "the levels after nextLevel", |text| {
        text.contains("Level 1 level-claude (claude level-claude) → Level 2 level-codex (codex level-codex). Reason: Change Machine. Advanced manually")
    });
    assert!(!updated.contains("→ Level 1 level-claude"), "{updated}");
    assert!(
        updated.contains("## Reason for Handoff\n\nRestarting the Role on another Machine. The user manually selected the next level.\n\nPrevious CLI session: claude "),
        "{updated}"
    );
    let old_session = expert["currentCliSession"]["sessionId"].as_str().unwrap();
    assert!(updated.contains(old_session), "{updated}");
    let files_marker = "\n\n## Task file, Role file and latest dispatch";
    let why_marker = "\n\n## Reason for Handoff";
    let conv_marker = "\n\n## Recent conversation";
    assert_eq!(
        updated
            .split_once(files_marker)
            .and_then(|(_, rest)| rest.split_once(why_marker))
            .map(|(middle, _)| middle),
        original
            .split_once(files_marker)
            .and_then(|(_, rest)| rest.split_once(why_marker))
            .map(|(middle, _)| middle),
    );
    assert_eq!(
        updated.split_once(conv_marker).map(|(_, rest)| rest),
        original.split_once(conv_marker).map(|(_, rest)| rest),
    );
    let working = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":expert["id"]})),
        |pane| pane["state"]["activity"]["kind"] == "working",
    );
    assert_eq!(working["currentProfileId"], level_codex["id"]);
    Ok(())
}

#[test]
fn moved_role_next_level_finds_the_updated_handoff_complete_at_its_first_message() -> Result<()> {
    let machines = TwoMachines::start()?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    let FailedTwoLevelMove {
        _server,
        mut c,
        expert,
        target_session_dir,
        ..
    } = start_failed_two_level_expert_move(&machines)?;
    let handoff_path = target_session_dir.join("handoff-expert-1.md");
    fs::remove_file(target_session_dir.join("panes/expert"))?;
    call(&mut c, "pane.nextLevel", json!({"id":expert["id"]}));
    let snapshot = machines.away.root().join("handoff-at-first-message");
    wait_until("handoff snapshot at the first message", || {
        snapshot.exists()
    });
    let at_first_message = fs::read_to_string(&snapshot)?;
    assert!(
        handoff::handoff_complete(&at_first_message),
        "the handoff file is not complete when the next level receives its first message:\n{at_first_message}"
    );
    assert!(
        at_first_message.contains("Level 1 level-claude (claude level-claude) → Level 2 level-codex (codex level-codex). Reason: Change Machine. Advanced manually"),
        "the handoff file is not updated when the next level receives its first message:\n{at_first_message}"
    );
    let updated = handoff::wait_handoff_text(&handoff_path, "the levels after nextLevel", |text| {
        text.contains("Level 1 level-claude (claude level-claude) → Level 2 level-codex (codex level-codex). Reason: Change Machine. Advanced manually")
    });
    assert_eq!(at_first_message, updated);
    Ok(())
}

#[test]
fn moved_role_next_level_launches_when_handoff_file_is_missing() -> Result<()> {
    let machines = TwoMachines::start()?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    let FailedTwoLevelMove {
        _server,
        mut c,
        expert,
        target_session_dir,
        level_codex,
    } = start_failed_two_level_expert_move(&machines)?;
    let handoff_path = target_session_dir.join("handoff-expert-1.md");
    fs::remove_file(&handoff_path)?;
    fs::remove_file(target_session_dir.join("panes/expert"))?;
    call(&mut c, "pane.nextLevel", json!({"id":expert["id"]}));
    let settled = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":expert["id"]})),
        |pane| {
            matches!(
                pane["state"]["activity"]["kind"].as_str(),
                Some("working" | "blocked")
            )
        },
    );
    assert_eq!(settled["state"]["activity"]["kind"], "working", "{settled}");
    assert_eq!(settled["currentProfileId"], level_codex["id"]);
    wait_until("handoff input after nextLevel", || {
        machines.away.root().join("handoff-input").is_file()
    });
    let message = fs::read_to_string(machines.away.root().join("handoff-input"))?;
    assert_eq!(Path::new(&handoff::named_file(&message)), handoff_path);
    Ok(())
}

#[test]
fn moved_role_next_level_launches_when_handoff_levels_heading_is_missing() -> Result<()> {
    let machines = TwoMachines::start()?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    let FailedTwoLevelMove {
        _server,
        mut c,
        expert,
        target_session_dir,
        level_codex,
    } = start_failed_two_level_expert_move(&machines)?;
    let handoff_path = target_session_dir.join("handoff-expert-1.md");
    let edited = handoff::wait_handoff_text(&handoff_path, "the levels heading", |text| {
        text.contains("## Previous and next levels")
    })
    .replace("## Previous and next levels", "## Levels");
    fs::write(&handoff_path, &edited)?;
    fs::remove_file(target_session_dir.join("panes/expert"))?;
    call(&mut c, "pane.nextLevel", json!({"id":expert["id"]}));
    let settled = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.get", json!({"id":expert["id"]})),
        |pane| {
            matches!(
                pane["state"]["activity"]["kind"].as_str(),
                Some("working" | "blocked")
            )
        },
    );
    assert_eq!(settled["state"]["activity"]["kind"], "working", "{settled}");
    assert_eq!(settled["currentProfileId"], level_codex["id"]);
    let after = handoff::wait_handoff_text(&handoff_path, "the reason after nextLevel", |text| {
        text.contains(
            "Restarting the Role on another Machine. The user manually selected the next level.",
        )
    });
    assert!(after.contains("## Levels"), "{after}");
    wait_until("handoff input after nextLevel", || {
        machines.away.root().join("handoff-input").is_file()
    });
    let message = fs::read_to_string(machines.away.root().join("handoff-input"))?;
    assert_eq!(Path::new(&handoff::named_file(&message)), handoff_path);
    Ok(())
}

#[test]
fn moved_reviewer_reports_back_and_archive_cleans_remote_resources() -> Result<()> {
    let machines = TwoMachines::start()?;
    let route = machines.local.add_remote("away", &machines.away)?;
    let local_repo = machines.local.root().join("repo");
    git(
        machines.local.root(),
        &[
            "clone",
            machines.away_repo.to_str().unwrap(),
            local_repo.to_str().unwrap(),
        ],
    );
    git(
        &local_repo,
        &["remote", "set-url", "origin", local_repo.to_str().unwrap()],
    );
    let sha = git(&machines.away_repo, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    git(
        &machines.away_repo,
        &["update-ref", "refs/pull/7/head", &sha],
    );
    fs::write(machines.away.root().join("pr-sha"), &sha)?;
    let gh = machines.away.root().join("bin/gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
case "$*" in
  "repo view --json nameWithOwner --jq .nameWithOwner") echo team/project ;;
  "api repos/team/project/pulls/7 "*) printf '{"base":{"repo":{"full_name":"team/project"}},"head":{"repo":{"full_name":"team/project"},"sha":"%s"}}\n' "$(cat "$HOME/pr-sha")" ;;
  "auth status --hostname github.com --active") exit 0 ;;
  *) exit 0 ;;
esac
"#,
    )?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    fs::write(
        machines.away.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"moved-input"},{"capture_input":"second-input"},
            {"run":["sh","-ec",r#"session_dir=$(find "$HOME/.local/share/troupe/runs/$TROUPE_CONTROL_ID/sample" -mindepth 1 -maxdepth 1 -type d -print -quit); path="$session_dir/pr-7/review.md"; mkdir -p "$(dirname "$path")"; printf 'Pass\n' > "$path"; trp report Pass --file "$path" > "$HOME/reported" 2>&1"#]},
            {"state":"done"},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::write(
        machines.local.root().join("claude.json"),
        json!({"steps":[{"state":"idle"},{"hook":"SessionStart"},{"capture_input":"role-input"},{"wait_input":true}]})
            .to_string(),
    )?;
    fs::write(
        machines.local.root().join("codex.json"),
        json!({"steps":[
            {"state":"idle"},{"hook":"SessionStart"},{"await_file":"dispatch-now"},
            {"run":["sh","-ec","while ! trp agent prompt reviewer Recheck --repo team/project --pr 7 > \"$HOME/dispatch-result\" 2>&1; do sleep 0.05; done; while [ ! -e \"$HOME/archive\" ]; do sleep 0.05; done; trp archive > \"$HOME/archived\" 2>&1"]},{"wait_input":true}
        ]})
        .to_string(),
    )?;
    let (_server, mut c, manager, db) = machines.attach_with(
        Some("https://github.com/team/project.git"),
        SHORT_STARTUP_WATCH,
    )?;
    let (session, wt) = start_claude_team_without_task(
        &mut c,
        &machines.local,
        &machines.local,
        "role:reviewer",
        &manager,
    )?;
    let pane = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| {
            panes[0]["terminal"].is_object()
                && panes[0]["currentCliSession"]["sessionId"].is_string()
        },
    )[0]
    .clone();
    wait_until("reviewer first message", || {
        machines.local.root().join("role-input").exists()
    });
    wait_delivery(&db, "reviewer delivery", &pane["id"]);
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    let source_session = machines
        .local
        .root()
        .join(c.project_runs("sample"))
        .join(number);
    fs::create_dir_all(source_session.join("pr-7"))?;
    let source_review = machines.local.root().join("worktrees/reviewer-manual-pr7");
    git(
        &local_repo,
        &[
            "worktree",
            "add",
            "--detach",
            source_review.to_str().unwrap(),
            &sha,
        ],
    );
    db.execute(
        "INSERT INTO manager_dispatches(pane,request,status,conclusion,text,review) VALUES(?,?, 'sent',?,?,?)",
        rusqlite::params![
            pane["id"].as_str().unwrap(),
            "review-request",
            "pr-7/review.md",
            "Review",
            json!({"repository":"team/project","number":7,"sha":sha,"directory":source_review}).to_string()
        ],
    )?;
    db.execute(
        "INSERT INTO worktree_resources(worktree,kind,value) VALUES(?,?,?)",
        rusqlite::params![
            wt["id"].as_str().unwrap(),
            "reviewWorktree",
            json!({"pane":pane["id"],"path":source_review,"repository":local_repo,"sha":sha})
                .to_string()
        ],
    )?;
    move_pane_online(&mut c, &db, &pane["id"], &machines.away_id)?;
    let target_review = machines.away.root().join("worktrees/reviewer-manual-pr7");
    wait_until("target review directory", || target_review.is_dir());
    let target_session = machines
        .away
        .root()
        .join(c.project_runs("sample"))
        .join(number);
    wait_until("target session directory", || target_session.is_dir());
    let handoff_path: String = db.query_row(
        "SELECT path FROM handoffs WHERE owner=?",
        [pane["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    let handoff = handoff::wait_handoff_text(&handoff_path, "the manager dispatch line", |text| {
        text.contains("- Task file: none. Follow the Manager's dispatch.")
    });
    assert!(!handoff.contains("task.md"), "{handoff}");
    fs::write(machines.local.root().join("dispatch-now"), "")?;
    wait_until("follow-up review dispatch", || {
        fs::read_to_string(machines.local.root().join("dispatch-result"))
            .is_ok_and(|text| text.trim_start().starts_with("dispatch:"))
    });
    let target_root = machines.away.root().join("worktrees");
    let mut follow_up_review = None;
    wait_until("target follow-up review directory", || {
        follow_up_review = fs::read_dir(&target_root).ok().and_then(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .find(|path| path != &target_review && path.is_dir())
        });
        follow_up_review.is_some()
    });
    let follow_up_review = follow_up_review
        .ok_or_else(|| anyhow::anyhow!("target follow-up review directory missing"))?;
    assert!(follow_up_review.is_dir(), "{}", follow_up_review.display());
    wait_until("reviewer reports", || {
        machines.away.root().join("reported").exists()
    });
    wait_until("report reaches manager", || {
        fs::read_to_string(source_session.join("pr-7/review.md")).is_ok_and(|text| text == "Pass\n")
    });
    assert_eq!(
        fs::read_to_string(source_session.join("pr-7/review.md"))?,
        "Pass\n"
    );
    let gh_local = machines.local.root().join("bin/gh");
    fs::write(
        &gh_local,
        r#"#!/bin/sh
case "$*" in
  "auth status --hostname github.com --active") exit 0 ;;
  "pr list "*) echo '[]' ;;
  *) exit 0 ;;
esac
"#,
    )?;
    fs::set_permissions(&gh_local, fs::Permissions::from_mode(0o755))?;
    drop(route);
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    fs::write(machines.local.root().join("archive"), "")?;
    let pending = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]}))["archiveProgress"].clone(),
        |progress| {
            progress["status"] == "completed"
                && progress["pending"]
                    .as_array()
                    .is_some_and(|pending| !pending.is_empty())
        },
    );
    assert_eq!(pending["status"], "completed");
    assert!(
        pending["pending"]
            .as_array()
            .is_some_and(|pending| !pending.is_empty())
    );
    assert!(target_session.exists(), "{}", target_session.display());
    assert!(target_review.exists(), "{}", target_review.display());
    assert!(follow_up_review.exists(), "{}", follow_up_review.display());
    let _route = machines.local.add_remote("returned", &machines.away)?;
    let returned = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let done = loop {
        let progress =
            call(&mut c, "worktree.get", json!({"id":wt["id"]}))["archiveProgress"].clone();
        if progress["status"] == "completed" && progress["pending"] == json!([]) {
            break progress;
        }
        let next_retry: i64 = db.query_row(
            "SELECT COALESCE(MAX(next_retry),0) FROM archive_debts",
            [],
            |r| r.get(0),
        )?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;
        if now
            >= next_retry.max(returned).min(returned + DEBT_RETRY_CAP_SECS)
                + MANAGER_LAUNCH_TIMEOUT.as_secs() as i64
        {
            let mut debts =
                db.prepare("SELECT action,reason,retry_delay,next_retry FROM archive_debts")?;
            let debts: Vec<(String, Option<String>, i64, i64)> = debts
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<_>>()?;
            panic!(
                "timed out: {progress} returned={returned} now={now} debts(action,reason,retry_delay,next_retry)={debts:?}"
            );
        }
        troupe_testkit::blocking_sleep(std::time::Duration::from_millis(100));
    };
    assert_eq!(done["pending"], json!([]));
    assert!(!target_session.exists(), "{}", target_session.display());
    assert!(!target_review.exists(), "{}", target_review.display());
    assert!(!follow_up_review.exists(), "{}", follow_up_review.display());
    assert!(
        !git(&machines.away_repo, &["worktree", "list", "--porcelain"])
            .contains(target_review.to_str().unwrap())
    );
    Ok(())
}

#[test]
fn change_role_marks_the_old_pane_closed_when_saving_fails_after_the_stop() -> Result<()> {
    let Crew {
        core,
        _server,
        mut c,
        rd,
        ..
    } = crew(json!([]), json!([]))?;
    delivered(&core, &rd);
    let panes = call(&mut c, "pane.list", json!({}))
        .as_array()
        .unwrap()
        .len();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER fail_launch BEFORE INSERT ON pane_launches BEGIN SELECT RAISE(ABORT,'injected'); END;",
    )?;
    let failed = c.rpc(
        "pane.changeRole",
        json!({"paneId":rd["id"],"roleId":"role:reviewer","confirmWorking":true}),
    );
    assert!(failed["error"].is_object(), "{failed}");
    let old = call(&mut c, "pane.get", json!({"id":rd["id"]}));
    assert_eq!(old["state"], json!({"kind":"closed"}));
    assert_eq!(old["terminal"], Value::Null);
    assert!(
        !core
            .hc()
            .args(["get", rd["terminal"]["hcTerminalId"].as_str().unwrap()])
            .output()?
            .status
            .success()
    );
    assert_eq!(
        call(&mut c, "pane.list", json!({}))
            .as_array()
            .unwrap()
            .len(),
        panes
    );
    Ok(())
}

#[test]
fn shell_terminal_is_stopped_when_saving_the_pane_fails() -> Result<()> {
    let Crew {
        core,
        _server,
        mut c,
        wt,
        ..
    } = crew(json!([]), json!([]))?;
    let live = || -> Vec<String> {
        let ls: Value =
            serde_json::from_slice(&core.hc().arg("ls").output().unwrap().stdout).unwrap();
        ls["terminals"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["address"].as_str().unwrap().to_string())
            .collect()
    };
    let terminals = live();
    let before = call(&mut c, "worktree.get", json!({"id":wt["id"]}))["layout"].clone();
    let panes = call(&mut c, "pane.list", json!({}))
        .as_array()
        .unwrap()
        .len();
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER fail_shell BEFORE INSERT ON runtime_entities
         WHEN NEW.kind='pane' AND json_extract(NEW.value,'$.role') IS NULL
         BEGIN SELECT RAISE(ABORT,'injected'); END;",
    )?;
    let failed = c.rpc(
        "pane.create",
        json!({"worktreeId":wt["id"],"role":null,"name":""}),
    );
    assert!(failed["error"].is_object(), "{failed}");
    wait_until("the new shell terminal is stopped", || live() == terminals);
    assert_eq!(
        call(&mut c, "pane.list", json!({}))
            .as_array()
            .unwrap()
            .len(),
        panes
    );
    assert_eq!(
        call(&mut c, "worktree.get", json!({"id":wt["id"]}))["layout"],
        before
    );
    Ok(())
}

#[test]
fn close_confirms_working_role_and_preserves_screen_and_worktree() -> Result<()> {
    let Crew {
        core,
        _server,
        mut c,
        wt,
        rd,
        ..
    } = crew(
        json!([]),
        json!([{"run":["echo","close-this-role"]},{"state":"working"}]),
    )?;
    let id = &rd["id"];
    wait_until("working", || {
        call(&mut c, "pane.get", json!({"id":id}))["state"]["activity"]["kind"] == "working"
    });
    let addr = rd["terminal"]["hcTerminalId"].as_str().unwrap();
    let cwd = hc_get(&core, addr)["cwd"].as_str().unwrap().to_owned();
    let refused = c.rpc("pane.close", json!({"id":id,"confirmWorking":false}));
    assert_eq!(refused["error"]["code"], 1003, "{refused}");
    assert_eq!(hc_get(&core, addr)["state"], "live");
    call(
        &mut c,
        "pane.delete",
        json!({"id":id,"confirmWorking":true}),
    );
    call(
        &mut c,
        "pane.close",
        json!({"id":id,"confirmWorking":false}),
    );
    let old = call(&mut c, "pane.get", json!({"id":id}));
    assert_eq!(old["state"]["kind"], "closed");
    assert!(
        old["lastScreen"]
            .as_str()
            .unwrap()
            .contains("close-this-role")
    );
    assert!(call(&mut c, "worktree.get", json!({"id":wt["id"]}))["layout"].is_null());
    assert!(Path::new(&cwd).join(".git").exists());
    Ok(())
}

#[test]
fn restart_lists_only_unmatched_terminals_and_keeps_the_user_choice() -> Result<()> {
    let Crew {
        core,
        _server: server,
        c,
        rd,
        ..
    } = crew(json!([]), json!([]))?;
    let addr = rd["terminal"]["hcTerminalId"].as_str().unwrap();
    let bg = |args: &[&str]| -> Result<Value> {
        let out = core
            .hc()
            .args(["run", "--bg"])
            .args(args)
            .args(["--", "sleep", "600"])
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    drop(c);
    drop(server);
    let tagged = bg(&["--label", "troupe-pane=pane:orphan"])?;
    let plain = bg(&[])?;
    let child = bg(&["--parent", addr])?;
    let (server, mut after) = control(&core);
    let rows = wait_for(
        || call(&mut after, "terminal.unrecognized", json!({})),
        |v| v.as_array().is_some_and(|rows| rows.len() == 2),
    );
    let find = |row: &Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|r| r["terminal"]["hcTerminalId"] == row["address"])
            .unwrap()
            .clone()
    };
    assert_eq!(hc_get(&core, addr)["state"], "live");
    assert_eq!(
        hc_get(&core, child["address"].as_str().unwrap())["state"],
        "live"
    );
    let stale = after.rpc(
        "terminal.resolve",
        json!({"terminal":find(&plain)["terminal"],"decision":"end","createdMs":0}),
    );
    assert!(stale["error"].is_object());
    assert_eq!(
        hc_get(&core, plain["address"].as_str().unwrap())["state"],
        "live"
    );
    call(
        &mut after,
        "terminal.resolve",
        json!({"terminal":find(&tagged)["terminal"],"decision":"keep","createdMs":find(&tagged)["createdMs"]}),
    );
    call(
        &mut after,
        "terminal.resolve",
        json!({"terminal":find(&plain)["terminal"],"decision":"end","createdMs":find(&plain)["createdMs"]}),
    );
    assert_eq!(
        hc_get(&core, tagged["address"].as_str().unwrap())["state"],
        "live"
    );
    assert_eq!(
        hc_get(&core, plain["address"].as_str().unwrap())["state"],
        "finished"
    );
    drop(after);
    drop(server);
    let sentinel = bg(&[])?;
    let (_server, mut after) = control(&core);
    let rows = wait_for(
        || call(&mut after, "terminal.unrecognized", json!({})),
        |v| {
            v.as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|r| r["terminal"]["hcTerminalId"] == sentinel["address"])
            })
        },
    );
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    let forged = after.rpc(
        "terminal.resolve",
        json!({"terminal":rd["terminal"],"decision":"end","createdMs":find(&tagged)["createdMs"]}),
    );
    assert!(forged["error"].is_object());
    assert_eq!(hc_get(&core, addr)["state"], "live");
    Ok(())
}

#[test]
fn restart_with_missing_role_on_online_machine_offers_resume_without_launching() -> Result<()> {
    let Crew {
        core,
        _server: server,
        c,
        rd,
        ..
    } = crew(json!([]), json!([]))?;
    let addr = rd["terminal"]["hcTerminalId"].as_str().unwrap();
    drop(c);
    drop(server);
    assert!(core.hc().args(["kill", addr]).status()?.success());
    assert!(core.hc().args(["rm", addr]).status()?.success());
    let (_server, mut c) = control(&core);
    let pane = wait_for(
        || call(&mut c, "pane.get", json!({"id":rd["id"]})),
        |p| p["state"]["activity"]["reason"] == "error",
    );
    assert!(pane["terminal"].is_null(), "{pane}");
    assert!(
        pane["state"]["activity"]["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("resume"))
    );
    Ok(())
}

#[test]
fn closing_and_changing_role_leave_a_relabelled_terminal_alive() -> Result<()> {
    for change in [false, true] {
        let Crew {
            core,
            _server,
            mut c,
            rd,
            ..
        } = crew_with(
            json!([]),
            json!([{"state":"working"}]),
            None,
            SHORT_STARTUP_WATCH,
        )?;
        delivered(&core, &rd);
        let addr = rd["terminal"]["hcTerminalId"].as_str().unwrap();
        assert!(
            core.hc()
                .args(["label", addr, "troupe-pane=other"])
                .output()?
                .status
                .success()
        );
        if change {
            call(
                &mut c,
                "pane.changeRole",
                json!({"paneId":rd["id"],"roleId":"role:reviewer","confirmWorking":true}),
            );
        } else {
            call(
                &mut c,
                "pane.close",
                json!({"id":rd["id"],"confirmWorking":true}),
            );
        }
        assert_eq!(
            call(&mut c, "pane.get", json!({"id":rd["id"]}))["state"]["kind"],
            "closed"
        );
        assert_eq!(hc_get(&core, addr)["state"], "live");
    }
    Ok(())
}

#[test]
fn a_terminal_that_does_not_stop_offers_retry_and_keeps_the_pane() -> Result<()> {
    for change in [false, true] {
        let Crew {
            core,
            _server: server,
            c,
            rd,
            ..
        } = crew_with(
            json!([]),
            json!([{"state":"working"}]),
            None,
            SHORT_STARTUP_WATCH,
        )?;
        delivered(&core, &rd);

        drop(c);
        drop(server);
        let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-first-stop");
        let (method, input) = if change {
            (
                "pane.changeRole",
                json!({"paneId":rd["id"],"roleId":"role:reviewer","confirmWorking":true}),
            )
        } else {
            ("pane.close", json!({"id":rd["id"],"confirmWorking":true}))
        };
        c.send(method, input.clone());
        let result = c.receive_with_timeout(std::time::Duration::from_secs(15));
        let error = result["error"]["message"].as_str().unwrap();
        assert!(
            error.contains("Terminal still running") && error.contains("Try again"),
            "{error}"
        );
        assert_eq!(
            call(&mut c, "pane.get", json!({"id":rd["id"]}))["terminal"],
            rd["terminal"]
        );
        let addr = rd["terminal"]["hcTerminalId"].as_str().unwrap();
        let wt_id = &rd["worktreeId"];
        let before = call(&mut c, "worktree.get", json!({"id":wt_id}))["layout"].clone();
        assert!(core.hc().args(["kill", addr]).output()?.status.success());
        let after = wait_for(
            || call(&mut c, "pane.get", json!({"id":rd["id"]})),
            |p| p["state"]["kind"] == "closed" || p["state"]["activity"]["kind"] == "blocked",
        );
        assert_eq!(
            after["state"]["activity"]["message"], "User stopped terminal",
            "{after}"
        );
        assert_eq!(
            call(&mut c, "worktree.get", json!({"id":wt_id}))["layout"],
            before
        );
        let retry = call(&mut c, method, input);
        if change {
            let replacement = &retry["pane"]["id"];
            assert!(replacement.is_string());
            assert_eq!(
                call(&mut c, "worktree.get", json!({"id":wt_id}))["layout"]["paneId"],
                *replacement
            );
        }
        assert_eq!(
            call(&mut c, "pane.get", json!({"id":rd["id"]}))["state"]["kind"],
            "closed"
        );
    }
    Ok(())
}

#[test]
fn restart_recognizes_descendants_of_manager_and_preparation_terminals() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let (server, mut c) = control(&core);
    let manager = setup(
        &mut c,
        &core,
        "while [ ! -f ready ]; do sleep 1; done",
        json!([]),
    );
    let (draft, wt) = start_claude_team(&mut c, &core, &core, "role:rd", &manager)?;
    let session = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":draft["id"]})),
        |v| v["managerTerminal"].is_object(),
    );
    let preparing = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |v| v["prepareTerminal"].is_object(),
    );
    drop(c);
    drop(server);
    let run_child = |parent: Option<&str>| -> Result<String> {
        let mut cmd = core.hc();
        cmd.args(["run", "--bg"]);
        if let Some(parent) = parent {
            cmd.args(["--parent", parent]);
        }
        let out = cmd.args(["--", "sleep", "300"]).output()?;
        anyhow::ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let row: Value = serde_json::from_slice(&out.stdout)?;
        Ok(row["address"].as_str().unwrap().to_owned())
    };
    let manager_child = run_child(session["managerTerminal"]["hcTerminalId"].as_str())?;
    let prepare_child = run_child(preparing["prepareTerminal"]["hcTerminalId"].as_str())?;
    let orphan = run_child(None)?;
    let (_server, mut c) = control(&core);
    let rows = wait_for(
        || call(&mut c, "terminal.unrecognized", json!({})),
        |rows| {
            rows.as_array()
                .is_some_and(|rows| rows.iter().any(|r| r["terminal"]["hcTerminalId"] == orphan))
        },
    );
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    for child in [manager_child, prepare_child] {
        assert_eq!(hc_get(&core, &child)["state"], "live");
    }
    Ok(())
}

fn prepare_agy_machines(machines: &TwoMachines) -> Result<()> {
    fs::write(
        machines.local.root().join("agy.json"),
        json!({"steps":[
            {"state":"idle"},{"capture_input":"role-input"},{"state":"working"},
            {"hook":"SessionStart","fields":{"modelName":"gemini-4-neon-high"}},
            {"wait_input":true}
        ]})
        .to_string(),
    )?;
    fs::write(
        machines.away.root().join("agy.json"),
        json!({"steps":[
            {"capture_launch":"away-launch"},{"state":"idle"},
            {"capture_input":"handoff-input"},{"state":"working"},
            {"hook":"SessionStart","fields":{"modelName":"gemini-4-neon-high"}},
            {"wait_input":true}
        ]})
        .to_string(),
    )?;
    Ok(())
}

fn start_agy_expert_without_task(
    machines: &TwoMachines,
    c: &mut Client,
    manager: &Value,
    model: &str,
) -> Result<Value> {
    let profile = call(
        c,
        "cliProfile.create",
        json!({"name":model,"cli":"agy","model":model,"flags":[]}),
    );
    let team = call(
        c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Agy expert","roles":[{"roleId":"role:expert","count":1,
            "cliOrder":[profile["id"]],"overrides":"","skills":[]}]}}),
    );
    let session = c.call(
        "session.create",
        json!({"name":"agy-move","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    call(
        c,
        "worktree.create",
        json!({"name":"agy-move","sessionId":session["id"],"primaryMachineId":core_id(&machines.local)}),
    );
    Ok(session)
}

fn assert_moved_agy_working(
    machines: &TwoMachines,
    c: &mut Client,
    db: &rusqlite::Connection,
    expert: &Value,
    before_gen: i64,
    expected_handoff: &Path,
) -> Result<()> {
    let pane_id = &expert["id"];
    let old_session = expert["currentCliSession"]["sessionId"].as_str().unwrap();
    wait_until("moved agy delivery finishes", || {
        db.query_row(
            "SELECT launch_generation > ? AND delivery = 'complete' FROM pane_launches WHERE pane=?",
            rusqlite::params![before_gen, pane_id.as_str().unwrap()],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(false)
    });
    let pane = wait_for(
        || call(c, "pane.get", json!({"id":pane_id})),
        |pane| {
            matches!(
                pane["state"]["activity"]["kind"].as_str(),
                Some("working" | "blocked")
            )
        },
    );
    assert_eq!(pane["state"]["activity"]["kind"], "working", "{pane}");
    assert_eq!(pane["machineId"], machines.away_id);
    assert_eq!(pane["currentCliSession"]["cli"], "agy");
    assert_ne!(pane["currentCliSession"]["sessionId"], old_session);
    assert_eq!(
        pane["automaticModel"], false,
        "An explicit move pins the target CLI Profile"
    );
    let message = fs::read_to_string(machines.away.root().join("handoff-input"))?;
    assert_eq!(Path::new(&handoff::named_file(&message)), expected_handoff);
    assert!(!message.contains("task.md"), "{message}");
    Ok(())
}

#[test]
fn moved_agy_role_receives_handoff_before_session_start() -> Result<()> {
    let machines = TwoMachines::start()?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    prepare_agy_machines(&machines)?;
    let (_server, mut c, manager, db) = machines.attach(None)?;
    let session =
        start_agy_expert_without_task(&machines, &mut c, &manager, "gemini-pro-orchestrator-neon")?;
    wait_until("agy expert first message", || {
        machines.local.root().join("role-input").exists()
    });
    let expert = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| {
            panes[0]["currentCliSession"]["cli"] == "agy"
                && panes[0]["currentCliSession"]["sessionId"].is_string()
        },
    )[0]
    .clone();
    wait_delivery(&db, "agy expert delivery", &expert["id"]);
    let before_gen: i64 = db.query_row(
        "SELECT launch_generation FROM pane_launches WHERE pane=?",
        [expert["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    move_pane_online(&mut c, &db, &expert["id"], &machines.away_id)?;
    let session_number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    let expected_handoff = machines
        .away
        .root()
        .join(c.project_runs("sample"))
        .join(session_number)
        .join("handoff-expert-1.md");
    assert_moved_agy_working(
        &machines,
        &mut c,
        &db,
        &expert,
        before_gen,
        &expected_handoff,
    )
}

#[test]
fn moved_agy_role_relaunch_receives_handoff_before_session_start() -> Result<()> {
    let machines = TwoMachines::start()?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    prepare_agy_machines(&machines)?;
    let (_server, mut c, manager, db) = machines.attach(None)?;
    let session =
        start_agy_expert_without_task(&machines, &mut c, &manager, "gemini-pro-orchestrator")?;
    let (expert, target_session_dir, after_move) =
        fail_expert_move(&machines, &mut c, &db, &session)?;
    assert_eq!(after_move["machineId"], machines.away_id, "{after_move}");
    let handoff_path = target_session_dir.join("handoff-expert-1.md");
    let old_session = expert["currentCliSession"]["sessionId"].as_str().unwrap();
    handoff::wait_handoff_text(&handoff_path, "the old CLI session", |text| {
        text.contains(old_session)
    });
    let before_gen: i64 = db.query_row(
        "SELECT launch_generation FROM pane_launches WHERE pane=?",
        [expert["id"].as_str().unwrap()],
        |row| row.get(0),
    )?;
    fs::remove_file(target_session_dir.join("panes/expert"))?;
    call(&mut c, "pane.relaunch", json!({"id":expert["id"]}));
    assert_moved_agy_working(&machines, &mut c, &db, &expert, before_gen, &handoff_path)
}

#[test]
fn moved_role_without_task_file_still_queues_first_turn_completion() -> Result<()> {
    let machines = TwoMachines::start()?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    fs::write(
        machines.local.root().join("codex.json"),
        json!({"steps":[{"state":"working"},{"await_file":"hold"}]}).to_string(),
    )?;
    fs::write(
        machines.local.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"role-input"},
            {"state":"working"},{"await_file":"finish-boot"},{"state":"done"},{"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    fs::write(
        machines.away.root().join("claude.json"),
        json!({"steps":[
            {"state":"idle"},{"hook":"SessionStart"},{"capture_input":"moved-input"},
            {"state":"working"},{"await_file":"finish-moved"},{"state":"done"},{"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    let (_server, mut c, manager, db) = machines.attach(None)?;
    let (session, _) = start_claude_team_without_task(
        &mut c,
        &machines.local,
        &machines.local,
        "role:expert",
        &manager,
    )?;
    let session_id = session["id"].as_str().unwrap();
    let expert = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| {
            panes[0]["currentCliSession"]["sessionId"].is_string()
                && panes[0]["state"]["activity"]["kind"] == "working"
        },
    )[0]
    .clone();
    let pane_id = expert["id"].as_str().unwrap();
    wait_delivery(&db, "local expert delivery", &expert["id"]);

    fs::write(machines.local.root().join("finish-boot"), "")?;
    wait_until("local boot turnCompleted", || {
        pane_turn_completed_count(&db, pane_id) == 1
    });
    assert_eq!(
        queued_completion_count(&db, session_id, "expert"),
        0,
        "Startup without task.md must suppress standby completion"
    );

    move_pane_online(&mut c, &db, &expert["id"], &machines.away_id)?;
    wait_until("moved expert working", || {
        machines.away.root().join("moved-input").is_file()
            && call(&mut c, "pane.get", json!({"id":expert["id"]}))["state"]["activity"]["kind"]
                == "working"
    });
    let moved_input = fs::read_to_string(machines.away.root().join("moved-input"))?;
    assert!(
        moved_input.contains("handoff-") && !moved_input.contains("task.md"),
        "{moved_input}"
    );
    fs::write(machines.away.root().join("finish-moved"), "")?;
    wait_until("moved first turnCompleted", || {
        pane_turn_completed_count(&db, pane_id) == 2
    });
    assert_eq!(
        queued_completion_count(&db, session_id, "expert"),
        1,
        "First turn after a cross-Machine Handoff must enqueue completion without task.md"
    );
    Ok(())
}

#[test]
fn client_move_serializes_archive_and_rechecks_frozen_worktree_before_commit() -> Result<()> {
    let machines = TwoMachines::start()?;
    let source = &machines.away;
    let target = &machines.local;
    let target_id = core_id(target);
    let route = target.add_remote("away", source)?;
    offline_move_cli_scripts(source, target)?;
    let (_server, mut client) = control(target);
    start_offline_move_team(&mut client, source, target)?;
    let expert =
        wait_within(
            ROLE_LAUNCH_TIMEOUT,
            || call(&mut client, "pane.list", json!({})),
            |panes| {
                panes.as_array().unwrap().iter().any(|p| {
                    p["name"] == "expert" && p["currentCliSession"]["sessionId"].is_string()
                })
            },
        )
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "expert")
        .unwrap()
        .clone();
    let db = rusqlite::Connection::open(target.root().join("data/state.sqlite3"))?;
    wait_delivery(&db, "Expert received first message", &expert["id"]);
    drop(route);
    insert_ssh_machine(&db, &target_id, "target")?;
    let barrier = target.root().join("hold-fetch");
    fs::write(
        &barrier,
        r#"touch "$HOME/move-fetch"
while [ ! -e "$HOME/release-fetch" ]; do sleep 0.05; done
exec git-upload-pack "$@"
"#,
    )?;
    git(
        &target.root().join("repo"),
        &[
            "config",
            "remote.origin.uploadpack",
            &format!("sh {}", barrier.display()),
        ],
    );
    let wt = &expert["worktreeId"];
    let mut archiver = Client::connect(&target.root().join("data"));
    archiver.handshake("archiver", None);
    set_ssh_machine_connection(&db, &target_id, "online")?;
    client.send(
        "pane.move",
        json!({"id":expert["id"],"machineId":target_id}),
    );
    wait_until("move reached target fetch", || {
        target.root().join("move-fetch").exists()
    });
    archiver.send("worktree.archive", json!({"id":wt}));
    let early_archive_reply = archiver.try_receive(std::time::Duration::from_millis(500));
    let progress = json!({"status":"running","step":"saveScreens"});
    db.execute("UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json(?)) WHERE kind='worktree' AND id=?",
        rusqlite::params![progress.to_string(), wt.as_str().unwrap()])?;
    fs::write(target.root().join("release-fetch"), "")?;
    let moved = client.receive_with_timeout(ROLE_LAUNCH_TIMEOUT);
    assert!(early_archive_reply.is_none(), "{early_archive_reply:?}");
    assert_eq!(
        moved["error"]["message"], "Cannot move a Pane during archival",
        "{moved}"
    );
    archiver.receive();
    let pane = call(&mut client, "pane.get", json!({"id":expert["id"]}));
    assert_eq!(pane["machineId"], expert["machineId"]);
    assert_eq!(pane["terminal"], expert["terminal"]);
    Ok(())
}

#[test]
fn readonly_remote_worktree_isolates_prepare_and_cleanup_from_the_registered_repository()
-> Result<()> {
    let machines = TwoMachines::start()?;
    let _route = machines.local.add_remote("away", &machines.away)?;
    fallback::script(
        &machines.local,
        "codex",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    fallback::script(
        &machines.away,
        "claude",
        json!([{"state":"idle"},{"hook":"SessionStart"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c, manager, db) = machines.attach(None)?;
    git(&machines.away_repo, &["checkout", "-b", "user-work"]);
    fs::write(machines.away_repo.join("user-file"), "unfinished user work")?;
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    config["machineCommands"] = json!({&machines.away_id:{
        "kind":"override",
        "prepareCommand":r#"pwd > "$HOME/prepare-cwd"; echo prepared > user-file"#,
        "cleanupCommand":r#"pwd > "$HOME/cleanup-cwd"; rm user-file"#
    }});
    config["worktreeRoot"] = json!(machines.away.root().join("worktrees"));
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let team = claude_team(&mut c, &manager["projectId"], "role:expert");
    let session = call(
        &mut c,
        "session.create",
        json!({"name":"readonly","managerId":manager["id"],"teamId":team["id"]}),
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"name":"readonly","sessionId":session["id"],"primaryMachineId":machines.away_id}),
    );
    let ready = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| matches!(w["activity"]["kind"].as_str(), Some("idle" | "blocked")),
    );
    assert_eq!(ready["activity"]["kind"], "idle", "{ready}");
    assert_eq!(
        fs::read_to_string(machines.away_repo.join("user-file"))?,
        "unfinished user work"
    );
    let prepared = fs::read_to_string(machines.away.root().join("prepare-cwd"))?;
    let cwd = Path::new(prepared.trim_end());
    assert_eq!(fs::read_to_string(cwd.join("user-file"))?, "prepared\n");
    assert_eq!(
        git(cwd, &["rev-parse", "HEAD"]),
        git(
            &machines.local.root().join("repo"),
            &["rev-parse", "integration"]
        )
    );
    assert!(db.query_row("SELECT EXISTS(SELECT 1 FROM worktree_resources WHERE worktree=? AND kind='gitWorktree' AND value=?)",
            rusqlite::params![wt["id"].as_str(),cwd.to_str()], |r|r.get::<_,bool>(0))?);
    archive::authorize_abandon(&machines.local, &mut c, &session)?;
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    let archived = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| {
            matches!(
                w["archiveProgress"]["status"].as_str(),
                Some("completed" | "blocked")
            )
        },
    );
    assert_eq!(
        archived["archiveProgress"]["status"], "completed",
        "{archived}"
    );
    assert_eq!(
        fs::read_to_string(machines.away.root().join("cleanup-cwd"))?,
        prepared
    );
    assert!(!cwd.exists());
    assert_eq!(
        git(&machines.away_repo, &["branch", "--show-current"]),
        "user-work\n"
    );
    assert_eq!(
        fs::read_to_string(machines.away_repo.join("user-file"))?,
        "unfinished user work"
    );
    Ok(())
}
