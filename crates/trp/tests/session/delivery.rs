use super::support::{MANAGER_LAUNCH_TIMEOUT, reply_timeout};
use super::*;
use std::os::unix::fs::PermissionsExt;

fn rd_worktree(core: &HcSession, c: &mut Client) -> Result<(Value, Value, Value)> {
    role_repo(core, &[])?;
    let (session, wt) = start_claude_fixture(c, core, core, "role:rd", json!([]))?;
    wait_until("role task", || core.root().join("task").exists());
    let pane = call(c, "pane.list", json!({}))[0].clone();
    Ok((session, wt, pane))
}

fn phase(c: &mut Client, session: &Value) -> Value {
    call(c, "session.get", json!({"id":session["id"]}))["phase"].clone()
}

pub(super) fn fake_tools(core: &HcSession) -> Result<()> {
    let gh = core.root().join("bin/gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
echo "$*" >> "$HOME/gh.log"
[ -f "$HOME/gh-login" ] || exit 1
case "$*" in
 *",statusCheckRollup"*) [ ! -f "$HOME/deny-checks" ] || exit 1;;
esac
case "$*" in
 "auth status --hostname github.com --active") exit 0;;
 "pr view "*" -R github.com/team/project --json "*) cat "$HOME/pr-$3.json";;
 "pr close 7 -R github.com/team/project") [ ! -f "$HOME/close-fail" ] || exit 1
  sed -i 's/OPEN/CLOSED/g' "$HOME/prs.json"
  if [ -f "$HOME/hold-close" ]; then touch "$HOME/closed"; while [ ! -f "$HOME/finish-close" ]; do sleep .05; done; fi;;
 "pr list -R github.com/team/project --state all --json number,url,state,headRefOid"*" --limit 1") [ -f "$HOME/gh-list-fail" ] && exit 1; echo '[]';;
 "pr list -R github.com/team/project --state all --json number,url,state,headRefName,headRefOid,baseRefName,mergedAt,closedAt,mergeCommit,isCrossRepository"*" --head "*" --limit 50")
  if [ -f "$HOME/hold-poll" ] && [ ! -f "$HOME/poll-started" ]; then touch "$HOME/poll-started"; while [ ! -f "$HOME/closed" ]; do sleep .05; done; fi
  [ -f "$HOME/head-fail" ] && exit 5
  case "$*" in
   *"--head rd/topic --limit "*) cat "$HOME/topic.json"; exit;;
   *"--head integration --limit "*) echo '[{"isCrossRepository":false,"number":99,"url":"https://github.com/team/project/pull/99","state":"OPEN"}]'; exit;;
  esac
  agent=$(echo "$*" | sed 's|.*--head troupe/\([^/]*\)/.*|\1|')
  if [ -f "$HOME/prs-$agent.json" ]; then cat "$HOME/prs-$agent.json"; else cat "$HOME/prs.json"; fi;;
 *) exit 4;;
esac
"#,
    )?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    let glab = core.root().join("bin/glab");
    fs::write(
        &glab,
        r#"#!/bin/sh
echo "$*" >> "$HOME/glab.log"
[ -f "$HOME/glab-login" ] || exit 1
case "$*" in
 "api --hostname gitlab.example.org projects/group%2Fsub%2Frepo/merge_requests?state=all&per_page=1") echo '[]';;
 "api --hostname gitlab.example.org projects/group%2Fsub%2Frepo/merge_requests?state=all&per_page=50&source_branch="*" --paginate") cat "$HOME/mrs.json";;
 "api --hostname gitlab.example.org projects/group%2Fsub%2Frepo/merge_requests/7/pipelines?per_page=1") cat "$HOME/pipelines.json";;
 *) exit 4;;
esac
"#,
    )?;
    fs::set_permissions(&glab, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn hosted(
    core: &HcSession,
    c: &mut Client,
    url: &str,
    login: &str,
) -> Result<(Value, Value, Value)> {
    fake_tools(core)?;
    let (session, wt, pane) = rd_worktree(core, c)?;
    let manager = call(c, "manager.get", json!({"id":session["managerId"]}));
    let project = call(c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    config["hostingUrl"] = json!(url);
    call(
        c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let checked = call(c, "project.checkHosting", json!({"id":project["id"]}));
    assert_eq!(checked["hostingAccess"], "loginRequired");
    fs::write(core.root().join(login), "")?;
    let checked = call(c, "project.checkHosting", json!({"id":project["id"]}));
    assert_eq!(checked["hostingAccess"], "ready");
    Ok((session, wt, pane))
}

pub(super) const GITHUB: &str = "https://github.com/team/project.git";
const CLOSED_NOTICE: &str =
    "All delivery PRs closed without merging. Ask the user whether to abandon or rework.";

fn notices(core: &HcSession) -> Result<i64> {
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    Ok(db.query_row(
        "SELECT count(*) FROM events WHERE json_extract(event,'$.kind')='notification' AND json_extract(event,'$.message')=?",
        [CLOSED_NOTICE],
        |r| r.get(0),
    )?)
}

fn check(c: &mut Client, session: &Value) -> Value {
    let manager = call(c, "session.get", json!({"id":session["id"]}))["managerId"].clone();
    let project = call(c, "manager.get", json!({"id":manager}))["projectId"].clone();
    call(c, "project.checkHosting", json!({"id":project}))
}

pub(super) fn set_hosting(c: &mut Client, project: &Value, url: &str) {
    let project = call(c, "project.get", json!({"id":project}));
    let mut config = project["config"].clone();
    config["hostingUrl"] = json!(url);
    call(
        c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
}

fn branch(session: &Value, pane: &Value) -> String {
    format!(
        "troupe/{}/{}-launch",
        pane["name"].as_str().unwrap(),
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:")
    )
}

#[test]
fn closed_project_skips_polling_and_rejects_new_sessions_until_reopened() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fake_tools(&core)?;
    fs::write(core.root().join("gh-login"), "")?;
    fs::write(core.root().join("glab-login"), "")?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_DELIVERY_CHECK_SECS", "1")]);
    let manager = setup(&mut c, &core, "", json!([]));
    let id = &manager["projectId"];
    let project = json!({"id":id});
    let new_session = json!({"managerId":manager["id"],"name":"new"});
    call(&mut c, "project.close", project.clone());
    set_hosting(&mut c, id, GITHUB);
    let board = json!({"projectId":id});
    for (method, input) in [
        ("session.create", new_session.clone()),
        ("project.checkHosting", project.clone()),
        ("projectBoard.get", board.clone()),
        ("projectBoard.refresh", board),
        (
            "projectBoard.refreshWidget",
            json!({"projectId":id,"widgetId":"checks"}),
        ),
    ] {
        let error = c.rpc(method, input);
        assert!(
            error["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("Reopen")),
            "{method}: {error}"
        );
    }
    call(
        &mut c,
        "projectBoard.get",
        json!({"projectId":id,"observeOnly":true}),
    );
    let mut second = call(&mut c, "project.get", project.clone())["config"].clone();
    second["name"] = json!("Still polling");
    second["hostingUrl"] = json!("https://gitlab.example.org/group/sub/repo");
    call(&mut c, "project.create", second);
    let calls = |file: &str, pattern: &str| {
        fs::read_to_string(core.root().join(file))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(pattern))
            .count()
    };
    wait_until("two delivery polls for the other Project", || {
        calls("glab.log", "merge_requests") >= 2
    });
    assert_eq!(calls("gh.log", "pr list -R github.com/team/project "), 0);
    assert_eq!(
        call(&mut c, "project.get", project.clone())["hostingAccess"],
        "unknown"
    );
    call(&mut c, "project.reopen", project.clone());
    wait_until("resumed hosting checks", || {
        call(&mut c, "project.get", project.clone())["hostingAccess"] == "ready"
    });
    let session = call(&mut c, "session.create", new_session);
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    call(&mut c, "session.archive", json!({"id":session["id"]}));
    let data = core.root().join("data");
    let archive = data.join("archives").join(format!("{number}.tar"));
    assert!(archive.is_file());
    let attachments = data.join("attachments").join(number);
    let artifacts = data.join("sessions").join(number);
    for path in [&attachments, &artifacts] {
        fs::create_dir_all(path)?;
        fs::write(path.join("saved"), "data")?;
    }
    call(&mut c, "project.close", project.clone());
    call(&mut c, "project.delete", project);
    assert!(!archive.exists() && !attachments.exists() && !artifacts.exists());
    assert_eq!(call(&mut c, "session.list", json!({})), json!([]));
    Ok(())
}

#[test]
fn manager_deliver_rejects_an_empty_file_and_delivers_a_non_empty_one() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"wait_input":true}]}"#,
    )?;
    fs::write(core.root().join("codex.json"), json!({"steps":[
        {"state":"idle"},{"await_file":"deliver"},
        {"run":["sh","-c",r#": > empty.md; trp deliver --file empty.md > "$HOME/empty.out" 2>&1; echo $? > "$HOME/empty.code"; trp deliver --file missing.md --file empty.md > "$HOME/missing.out" 2>&1; printf 'Result\n' > result.md; trp deliver --file result.md > "$HOME/delivered" 2>&1; true"#]},
        {"wait_input":true}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, wt, _) = rd_worktree(&core, &mut c)?;
    let reply = c.rpc(
        "worktree.deliver",
        json!({"worktreeId":wt["id"],"files":["/etc/hostname"]}),
    );
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("trp deliver"),
        "{reply}"
    );
    assert_eq!(phase(&mut c, &session), "executing");
    fs::write(core.root().join("deliver"), "")?;
    wait_until("delivery", || {
        fs::read_to_string(core.root().join("delivered")).is_ok_and(|s| !s.is_empty())
    });
    assert_ne!(
        fs::read_to_string(core.root().join("empty.code"))?.trim(),
        "0"
    );
    let empty = fs::read_to_string(core.root().join("empty.out"))?;
    assert!(
        empty.contains("1005") && empty.contains("empty.md is empty"),
        "{empty}"
    );
    let missing = fs::read_to_string(core.root().join("missing.out"))?;
    assert!(
        missing.contains("missing.md not found") && missing.contains("empty.md is empty"),
        "{missing}"
    );
    assert_eq!(
        fs::read_to_string(core.root().join("delivered"))?.trim(),
        wt["id"]
    );
    assert_eq!(phase(&mut c, &session), "delivered");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let files: String = db.query_row(
        "SELECT files FROM worktree_deliveries WHERE worktree=?",
        [wt["id"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    let files: Value = serde_json::from_str(&files)?;
    assert!(
        files[0]["path"].as_str().unwrap().ends_with("/result.md"),
        "{files}"
    );
    assert_eq!(files[0]["size"], "Result\n".len());
    let board = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"],"mode":"events"}),
    );
    let delivered = board["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "delivered")
        .collect::<Vec<_>>();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["outputs"][0]["kind"], "artifactRef");
    assert_eq!(delivered[0]["outputs"][0]["value"], files[0]["path"]);
    wait_for(
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| w["activity"]["kind"] == "done",
    );
    Ok(())
}

#[test]
fn a_role_terminal_cannot_deliver() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("claude.json"), json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},
        {"run":["sh","-c",r#"printf 'x' > role.md; trp deliver --file role.md > "$HOME/role.out" 2>&1; echo $? > "$HOME/role.code.part"; mv "$HOME/role.code.part" "$HOME/role.code""#]},
        {"wait_input":true}
    ]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, _, _) = rd_worktree(&core, &mut c)?;
    wait_until("role deliver", || core.root().join("role.code").exists());
    assert_ne!(
        fs::read_to_string(core.root().join("role.code"))?.trim(),
        "0"
    );
    let out = fs::read_to_string(core.root().join("role.out"))?;
    assert!(out.contains("Invalid Manager identity"), "{out}");
    assert_eq!(phase(&mut c, &session), "executing");
    Ok(())
}

#[test]
fn github_delivery_ci_retries_without_checks_when_rollup_is_denied() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fake_tools(&core)?;
    fs::write(core.root().join("gh-login"), "")?;
    fs::write(core.root().join("deny-checks"), "")?;
    let url = "https://github.com/team/project/pull/7";
    fs::write(
        core.root().join("prs.json"),
        json!([{
            "number":7,"url":url,"state":"OPEN","headRefOid":"abc","isCrossRepository":false
        }])
        .to_string(),
    )?;
    let output = core
        .command(TRP)
        .env(
            "PATH",
            format!("{}/bin:/usr/bin:/bin", core.root().display()),
        )
        .args(["probe-delivery", "github.com", "team/project", "rd/fix"])
        .output()?;
    let probe: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(
        probe["pullRequests"]["rd/fix"],
        json!({
            "branch":"rd/fix","prUrl":url,"state":"open","headSha":"abc"
        })
    );
    let log = fs::read_to_string(core.root().join("gh.log"))?;
    assert!(log.contains(
        "mergedAt,closedAt,mergeCommit,isCrossRepository,statusCheckRollup --head rd/fix"
    ));
    assert!(log.contains("mergedAt,closedAt,mergeCommit,isCrossRepository --head rd/fix"));
    Ok(())
}

#[test]
fn open_pr_delivery_ci_broadcasts_without_repeating_board_events() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"never"}]}"#,
    )?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"idle"},{"await_file":"deliver"},
            {"run":["sh","-c","echo done > result.md && trp deliver --file result.md"]},
            {"await_file":"never"}
        ]})
        .to_string(),
    )?;
    fs::write(core.root().join("prs.json"), "[]")?;
    let (_server, mut c) = control(&core);
    let (session, wt, _) = hosted(&core, &mut c, GITHUB, "gh-login")?;
    let mut observer = Client::connect(&core.root().join("data"));
    observer.handshake("ci", None);
    call(&mut observer, "events.resume", json!({}));
    for (state, ci, activity) in [
        ("PENDING", "running", "working"),
        ("ERROR", "failed", "idle"),
        ("PENDING", "running", "working"),
        ("SUCCESS", "passed", "done"),
    ] {
        fs::write(core.root().join("prs.json"), json!([{
            "number":7,"url":"https://github.com/team/project/pull/7","state":"OPEN",
            "headRefOid":"abc","isCrossRepository":false,"statusCheckRollup":[{"__typename":"StatusContext","state":state}]
        }]).to_string())?;
        assert_eq!(check(&mut c, &session)["hostingAccess"], "ready");
        let read = |c: &mut Client| call(c, "worktree.get", json!({"id":wt["id"]}));
        assert_eq!(read(&mut c)["deliveryBranches"][0]["ciStatus"], ci);
        let timeout = std::time::Duration::from_secs(5);
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let msg = observer.receive_with_timeout(
                deadline.saturating_duration_since(std::time::Instant::now()),
            );
            let event = &msg["params"]["record"]["event"];
            let value = &event["change"]["entity"]["value"];
            if event["kind"] == "domainChanged"
                && value["id"] == wt["id"]
                && value["deliveryBranches"][0]["ciStatus"] == ci
            {
                break;
            }
        }
        wait_within(
            timeout,
            || read(&mut c),
            |w| w["activity"]["kind"] == activity,
        );
        if ci == "failed" {
            fs::write(core.root().join("deliver"), "")?;
            wait_for(|| phase(&mut c, &session), |p| p == "delivered");
        }
    }
    assert_eq!(phase(&mut c, &session), "delivered");
    let read = |c: &mut Client| call(c, "worktree.get", json!({"id":wt["id"]}));
    let current = read(&mut c);
    let branch = current["deliveryBranches"][0]["branch"].as_str().unwrap();
    let mut direct = github_pr(7, branch, "OPEN");
    direct["headRefOid"] = json!("abc");
    direct["statusCheckRollup"] = json!([{"state":"PENDING"}]);
    fs::write(core.root().join("pr-7.json"), direct.to_string())?;
    fs::write(core.root().join("prs.json"), "[]")?;
    assert_eq!(check(&mut c, &session)["hostingAccess"], "ready");
    assert_eq!(read(&mut c)["deliveryBranches"][0]["ciStatus"], "running");
    assert_eq!(phase(&mut c, &session), "delivered");
    direct.as_object_mut().unwrap().remove("statusCheckRollup");
    fs::write(core.root().join("pr-7.json"), direct.to_string())?;
    fs::write(core.root().join("deny-checks"), "")?;
    assert_eq!(check(&mut c, &session)["hostingAccess"], "ready");
    let fallback = read(&mut c);
    assert_eq!(fallback["deliveryBranches"][0]["state"], "open");
    assert!(fallback["deliveryBranches"][0].get("ciStatus").is_none());
    assert_eq!(phase(&mut c, &session), "delivered");
    fs::remove_file(core.root().join("deny-checks"))?;
    let mut lower = github_pr(6, branch, "OPEN");
    lower["statusCheckRollup"] = json!([{"state":"PENDING"}]);
    direct["statusCheckRollup"] = json!([{"state":"SUCCESS"}]);
    fs::write(
        core.root().join("prs.json"),
        json!([lower, direct]).to_string(),
    )?;
    assert_eq!(check(&mut c, &session)["hostingAccess"], "ready");
    let selected = read(&mut c);
    assert_eq!(selected["deliveryBranches"].as_array().unwrap().len(), 1);
    assert_eq!(selected["deliveryBranches"][0]["ciStatus"], "passed");
    assert_eq!(phase(&mut c, &session), "delivered");
    fs::write(core.root().join("pr-6.json"), lower.to_string())?;
    fs::write(core.root().join("pr-7.json"), direct.to_string())?;
    fs::write(core.root().join("prs.json"), json!([lower]).to_string())?;
    assert_eq!(check(&mut c, &session)["hostingAccess"], "ready");
    assert_eq!(
        read(&mut c)["deliveryBranches"],
        selected["deliveryBranches"]
    );
    assert_eq!(phase(&mut c, &session), "delivered");
    fs::write(core.root().join("prs.json"), "[]")?;
    assert_eq!(check(&mut c, &session)["hostingAccess"], "ready");
    assert!(fs::read_to_string(core.root().join("gh.log"))?.contains("pr view 6 "));
    assert_eq!(
        read(&mut c)["deliveryBranches"],
        selected["deliveryBranches"]
    );
    assert_eq!(phase(&mut c, &session), "delivered");
    let history = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"],"mode":"events"}),
    );
    assert_eq!(
        history["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "prUpdated")
            .count(),
        1
    );
    Ok(())
}

#[test]
fn merged_delivery_pr_moves_the_session_to_delivered() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"state":"working"},{"state":"idle"},{"capture_input":"assignment"},{"await_file":"hold"}]}"#,
    )?;
    fs::write(core.root().join("codex.json"), json!({"steps":[
        {"state":"idle"},{"await_file":"register"},
        {"run":["sh","-c",r#"trp item create fix --op plan-fix --title Fix && trp agent prompt rd "Fix it" --item fix > "$HOME/issued.part" 2>&1; mv "$HOME/issued.part" "$HOME/issued""#]},
        {"await_file":"deliver"},
        {"run":["sh","-c",r#": > empty.md; trp deliver --file empty.md > "$HOME/empty.out" 2>&1; printf 'x' > result.md; trp deliver --file result.md > "$HOME/delivered" 2>&1; true"#]},
        {"wait_input":true}
    ]}).to_string())?;
    let (_server, mut c) = control_with(&core, &[("TROUPE_DELIVERY_CHECK_SECS", "1")]);
    let (session, wt, pane) = {
        fs::write(
            core.root().join("prs.json"),
            json!([{"isCrossRepository":false,"number":7,"url":"https://github.com/team/project/pull/7","state":"OPEN","headRefOid":"abc7"}])
                .to_string(),
        )?;
        hosted(&core, &mut c, GITHUB, "gh-login")?
    };
    let open = wait_for(
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| {
            w["deliveryBranches"]
                .as_array()
                .is_some_and(|b| !b.is_empty())
        },
    );
    assert_eq!(
        open["deliveryBranches"],
        json!([{"branch":branch(&session, &pane),"prUrl":"https://github.com/team/project/pull/7","state":"open","headSha":"abc7"}])
    );
    let history = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"], "mode":"events"}),
    );
    let events = history["events"].as_array().unwrap();
    let started = events
        .iter()
        .find(|e| e["kind"] == "worktreeStarted")
        .unwrap();
    assert_eq!(started["packet"], wt["frozenTeam"]["team"]["id"]);
    assert!(
        started["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reference| reference["source"] == pane["id"]
                && reference["value"] == pane["role"]["roleId"])
    );
    let first_pr = events.iter().find(|e| e["kind"] == "prUpdated").unwrap();
    assert_eq!(first_pr["itemId"], Value::Null);
    assert_eq!(
        first_pr["outputs"][0]["value"],
        "https://github.com/team/project/pull/7"
    );
    let log = fs::read_to_string(core.root().join("gh.log"))?;
    assert!(
        log.contains(&format!("--head {} --limit 50", branch(&session, &pane))),
        "{log}"
    );
    assert_eq!(phase(&mut c, &session), "executing");
    assert_ne!(open["activity"]["kind"], "done");
    fs::write(
        core.root().join("pr-7.json"),
        github_pr(7, &branch(&session, &pane), "CLOSED").to_string(),
    )?;
    fs::write(core.root().join("head-fail"), "")?;
    let failed_from = fs::read_to_string(core.root().join("gh.log"))?
        .lines()
        .count();
    fs::write(
        core.root().join("prs.json"),
        json!([
            {"isCrossRepository":false,"number":5,"url":"https://github.com/team/project/pull/5","state":"MERGED"},
            {"isCrossRepository":false,"number":9,"url":"https://github.com/team/project/pull/9","state":"OPEN"}
        ])
        .to_string(),
    )?;
    wait_until("a failed branch query", || {
        fs::read_to_string(core.root().join("gh.log")).is_ok_and(|log| {
            log.lines()
                .skip(failed_from)
                .filter(|l| l.contains("--head "))
                .count()
                >= 2
        })
    });
    assert_eq!(phase(&mut c, &session), "executing");
    assert_eq!(
        call(&mut c, "worktree.get", json!({"id":wt["id"]}))["deliveryBranches"],
        open["deliveryBranches"]
    );
    let project = call(&mut c, "session.get", json!({"id":session["id"]}))["managerId"].clone();
    let project = call(&mut c, "manager.get", json!({"id":project}))["projectId"].clone();
    assert_eq!(
        call(&mut c, "project.get", json!({"id":project}))["hostingAccess"],
        "ready"
    );
    fs::write(core.root().join("register"), "")?;
    wait_until("item dispatch", || core.root().join("issued").exists());
    let issued = fs::read_to_string(core.root().join("issued"))?;
    assert!(issued.starts_with("dispatch:"), "{issued}");
    let fixture_db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    fixture_db.execute_batch(
        "CREATE TRIGGER reject_pr BEFORE INSERT ON board_events
        WHEN NEW.kind='prUpdated' BEGIN SELECT RAISE(ABORT,'test observation failure'); END",
    )?;
    fs::remove_file(core.root().join("head-fail"))?;
    let failed = c.rpc("project.checkHosting", json!({"id":project}));
    assert!(failed["error"].is_object(), "{failed}");
    assert_eq!(
        call(&mut c, "worktree.get", json!({"id":wt["id"]}))["deliveryBranches"],
        open["deliveryBranches"]
    );
    let rolled_back = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"], "mode":"current"}),
    );
    assert_eq!(rolled_back["items"][0]["links"], json!([]));
    fixture_db.execute_batch("DROP TRIGGER reject_pr")?;
    let reopened = wait_for(
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| w["deliveryBranches"][0]["prUrl"] == "https://github.com/team/project/pull/9",
    );
    assert_eq!(reopened["deliveryBranches"][0]["state"], "open");
    assert_eq!(phase(&mut c, &session), "executing");
    fs::write(
        core.root().join("prs.json"),
        json!([
            {"isCrossRepository":false,"number":5,"url":"https://github.com/team/project/pull/5","state":"MERGED"},
            {"isCrossRepository":false,"number":9,"url":"https://github.com/team/project/pull/9","state":"CLOSED"}
        ])
        .to_string(),
    )?;
    wait_for(|| json!(phase(&mut c, &session)), |p| p == "delivered");
    let delivered = wait_for(
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| w["activity"]["kind"] == "done",
    );
    assert_eq!(
        delivered["deliveryBranches"][0]["prUrl"],
        "https://github.com/team/project/pull/5"
    );
    assert_eq!(delivered["deliveryBranches"][0]["state"], "merged");
    let board = call(
        &mut c,
        "board.read",
        json!({"sessionId": session["id"], "mode":"current"}),
    );
    let events = board["events"].as_array().unwrap();
    let observed: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "prUpdated")
        .map(|e| (&e["itemId"], &e["outputs"][0]["value"], &e["detail"]))
        .collect();
    assert_eq!(
        json!(observed),
        json!([
            [null, "https://github.com/team/project/pull/7", "open"],
            ["fix", "https://github.com/team/project/pull/9", "open"],
            ["fix", "https://github.com/team/project/pull/5", "merged"]
        ])
    );
    assert_eq!(
        board["items"][0]["links"][1]["url"],
        "https://github.com/team/project/pull/5"
    );
    assert_eq!(board["items"][0]["links"][1]["label"], "PR #5 (merged)");
    assert_eq!(
        events.iter().filter(|e| e["kind"] == "delivered").count(),
        1
    );

    assert_eq!(notices(&core)?, 0);
    fs::write(core.root().join("deliver"), "")?;
    wait_until("delivery after merge", || {
        fs::read_to_string(core.root().join("delivered")).is_ok_and(|s| !s.is_empty())
    });
    let empty = fs::read_to_string(core.root().join("empty.out"))?;
    assert!(empty.contains("empty.md is empty"), "{empty}");
    assert_eq!(
        fs::read_to_string(core.root().join("delivered"))?.trim(),
        wt["id"]
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let files: String = db.query_row(
        "SELECT files FROM worktree_deliveries WHERE worktree=?",
        [wt["id"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert!(files.contains("/result.md"), "{files}");
    assert_eq!(phase(&mut c, &session), "delivered");
    Ok(())
}

#[test]
fn all_closed_delivery_prs_wait_for_the_user_before_a_working_role() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"state":"working"},{"await_file":"pause"},{"state":"idle"},{"await_file":"rework"},{"state":"working"},{"wait_input":true}]}"#,
    )?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"notice","through":"</hc>"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let (session, wt, pane) = {
        fs::write(core.root().join("prs.json"), "[]")?;
        hosted(&core, &mut c, GITHUB, "gh-login")?
    };
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "working",
    );
    wait_for(
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| w["activity"]["kind"] == "working",
    );
    fs::write(
        core.root().join("prs.json"),
        json!([{"isCrossRepository":false,"number":3,"url":"https://github.com/team/project/pull/3","state":"CLOSED"}])
            .to_string(),
    )?;
    check(&mut c, &session);
    let blocked = wait_for(
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| w["activity"]["kind"] == "blocked",
    );
    assert_eq!(blocked["activity"]["reason"], "question");
    assert_eq!(
        blocked["activity"]["message"],
        "All delivery PRs closed. Confirm whether to abandon or rework."
    );
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":pane["id"]}))["state"]["activity"]["kind"],
        "working"
    );
    assert_eq!(phase(&mut c, &session), "executing");
    wait_until("Manager notice", || core.root().join("notice").exists());
    let notice = fs::read_to_string(core.root().join("notice"))?;
    assert!(notice.contains(CLOSED_NOTICE), "{notice}");
    fs::write(
        core.root().join("prs.json"),
        json!([
            {"isCrossRepository":false,"number":3,"url":"https://github.com/team/project/pull/3","state":"CLOSED"},
            {"isCrossRepository":false,"number":6,"url":"https://github.com/team/project/pull/6","state":"CLOSED"}
        ])
        .to_string(),
    )?;
    check(&mut c, &session);
    let still = call(&mut c, "worktree.get", json!({"id":wt["id"]}));
    assert_eq!(
        still["deliveryBranches"][0]["prUrl"],
        "https://github.com/team/project/pull/6"
    );
    assert_eq!(still["activity"]["kind"], "blocked");
    assert_eq!(notices(&core)?, 1);
    fs::write(core.root().join("pause"), "")?;
    wait_for(
        || call(&mut c, "pane.get", json!({"id":pane["id"]})),
        |p| p["state"]["activity"]["kind"] == "idle",
    );
    troupe_testkit::blocking_sleep(std::time::Duration::from_millis(1500));
    assert_eq!(
        call(&mut c, "worktree.get", json!({"id":wt["id"]}))["activity"]["kind"],
        "blocked"
    );
    fs::write(core.root().join("rework"), "")?;
    wait_for(
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| w["activity"]["kind"] == "working",
    );
    assert_eq!(phase(&mut c, &session), "executing");
    assert_eq!(notices(&core)?, 1);
    fs::write(
        core.root().join("prs.json"),
        json!([{"isCrossRepository":false,"number":4,"url":"https://github.com/team/project/pull/4","state":"OPEN"}])
            .to_string(),
    )?;
    check(&mut c, &session);
    wait_for(
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| w["deliveryBranches"][0]["state"] == "open" && w["activity"]["kind"] == "working",
    );
    fs::write(
        core.root().join("prs.json"),
        json!([
            {"isCrossRepository":false,"number":3,"url":"https://github.com/team/project/pull/3","state":"CLOSED"},
            {"isCrossRepository":false,"number":4,"url":"https://github.com/team/project/pull/4","state":"CLOSED"}
        ])
        .to_string(),
    )?;
    check(&mut c, &session);
    let again = wait_for(
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| w["activity"]["kind"] == "blocked",
    );
    assert_eq!(again["activity"]["reason"], "question");
    assert_eq!(
        call(&mut c, "pane.get", json!({"id":pane["id"]}))["state"]["activity"]["kind"],
        "working"
    );
    assert_eq!(notices(&core)?, 2);
    Ok(())
}

#[test]
fn gitlab_delivery_ci_queries_only_the_decisive_open_mr_and_degrades() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fake_tools(&core)?;
    fs::write(core.root().join("glab-login"), "")?;
    let probe = || -> Result<Value> {
        let output = core
            .command(TRP)
            .env(
                "PATH",
                format!("{}/bin:/usr/bin:/bin", core.root().display()),
            )
            .args([
                "probe-delivery",
                "gitlab.example.org",
                "group/sub/repo",
                "rd/fix",
            ])
            .output()?;
        let result: Value = serde_json::from_slice(&output.stdout)?;
        let branch = &result["pullRequests"]["rd/fix"];
        let rows = result["allPullRequests"].as_array().unwrap();
        let selected = rows.iter().find(|pr| pr["number"] == 7).unwrap();
        assert_eq!(selected.get("ciStatus"), branch.get("ciStatus"));
        assert!(
            rows.iter()
                .all(|pr| pr["number"] == 7 || pr.get("ciStatus").is_none())
        );
        Ok(branch.clone())
    };
    let mr = |iid: u64, state: &str| {
        json!({
            "iid":iid,"web_url":format!("https://gitlab.example.org/group/sub/repo/-/merge_requests/{iid}"),
            "state":state,"sha":"abc","source_project_id":1,"target_project_id":1
        })
    };
    let rows = core.root().join("mrs.json");
    let pipelines = core.root().join("pipelines.json");
    fs::write(
        &rows,
        json!([mr(5, "opened"), mr(7, "opened"), mr(9, "merged")]).to_string(),
    )?;
    for (status, expected) in [
        ("created", "running"),
        ("waiting_for_resource", "running"),
        ("preparing", "running"),
        ("pending", "running"),
        ("running", "running"),
        ("scheduled", "running"),
        ("failed", "failed"),
        ("success", "passed"),
    ] {
        fs::write(&pipelines, json!([{"status":status}]).to_string())?;
        assert_eq!(probe()?["ciStatus"], expected, "{status}");
    }
    for value in ["[]", r#"[{"status":"canceled"}]"#, "invalid"] {
        fs::write(&pipelines, value)?;
        assert!(probe()?.get("ciStatus").is_none());
    }
    fs::remove_file(&pipelines)?;
    let open = probe()?;
    assert_eq!(open["state"], "open");
    assert!(open.get("ciStatus").is_none());
    for state in ["merged", "closed"] {
        fs::write(&rows, json!([mr(7, state)]).to_string())?;
        let pr = probe()?;
        assert_eq!(pr["state"], state);
        assert!(pr.get("ciStatus").is_none());
    }
    let log = fs::read_to_string(core.root().join("glab.log"))?;
    let calls: Vec<_> = log.lines().filter(|l| l.contains("/pipelines")).collect();
    assert_eq!(calls.len(), 12);
    assert!(calls.iter().all(|l| l.ends_with("/7/pipelines?per_page=1")));
    Ok(())
}

#[test]
fn a_gitlab_project_reads_merge_requests_with_glab() -> Result<()> {
    gitlab_delivery("https")
}

#[test]
fn a_self_hosted_http_gitlab_still_delivers_without_a_clickable_board_link() -> Result<()> {
    gitlab_delivery("http")
}

fn gitlab_delivery(scheme: &str) -> Result<()> {
    let source = format!("{scheme}://gitlab.example.org/group/sub/repo/-/merge_requests");
    let url = format!("{source}/2");
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"wait_input":true}]}"#,
    )?;
    fs::write(
        core.root().join("mrs.json"),
        json!([
            {"source_project_id":1,"target_project_id":1,"iid":1,"web_url":format!("{source}/1"),"state":"closed"},
            {"source_project_id":1,"target_project_id":1,"iid":2,"web_url":url,"state":"merged","sha":"def2"}
        ])
        .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let (session, wt, pane) = hosted(
        &core,
        &mut c,
        "git@gitlab.example.org:group/sub/repo.git",
        "glab-login",
    )?;
    assert_eq!(phase(&mut c, &session), "delivered");
    let delivered = call(&mut c, "worktree.get", json!({"id":wt["id"]}));
    assert_eq!(
        delivered["deliveryBranches"],
        json!([{"branch":branch(&session, &pane),"prUrl":url,"state":"merged","headSha":"def2"}])
    );
    let page = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"],"mode":"events"}),
    );
    let observed: Vec<_> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "prUpdated" || e["kind"] == "delivered")
        .collect();
    assert_eq!(observed.len(), 2);
    assert_eq!(observed[0]["detail"], "merged");
    assert_eq!(observed[1]["kind"], "delivered");
    for event in observed {
        let urls: Vec<_> = event["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["kind"] == "pr")
            .map(|r| &r["value"])
            .collect();
        if scheme == "https" {
            assert_eq!(json!(urls), json!([url]));
        } else {
            assert!(urls.is_empty());
            assert!(!event.to_string().contains(&url));
        }
    }
    let log = fs::read_to_string(core.root().join("glab.log"))?;
    let encoded = branch(&session, &pane).replace('/', "%2F");
    assert!(
        log.contains(&format!(
            "projects/group%2Fsub%2Frepo/merge_requests?state=all&per_page=50&source_branch={encoded}"
        )),
        "{log}"
    );
    Ok(())
}

#[test]
fn a_logged_in_gh_that_cannot_list_is_failed_even_when_glab_is_logged_out() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let m = setup(&mut c, &core, "", json!([]));
    fake_tools(&core)?;
    fs::write(core.root().join("gh-login"), "")?;
    fs::write(core.root().join("gh-list-fail"), "")?;
    set_hosting(&mut c, &m["projectId"], GITHUB);
    let checked = call(&mut c, "project.checkHosting", json!({"id":m["projectId"]}));
    assert_eq!(checked["hostingAccess"], "failed");
    let glab = fs::read_to_string(core.root().join("glab.log"))?;
    assert!(glab.contains("api --hostname github.com"), "{glab}");
    fs::remove_file(core.root().join("gh-list-fail"))?;
    let checked = call(&mut c, "project.checkHosting", json!({"id":m["projectId"]}));
    assert_eq!(checked["hostingAccess"], "ready");
    Ok(())
}

#[test]
fn every_opened_branch_must_be_merged_or_closed_before_delivery() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"wait_input":true}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let m = setup(&mut c, &core, "", json!([]));
    fake_tools(&core)?;
    fs::write(core.root().join("gh-login"), "")?;
    fs::write(core.root().join("prs.json"), "[]")?;
    let session = c.call(
        "session.create",
        json!({"name":"launch","managerId":m["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerTerminal"].is_object(),
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .trim_start_matches("session:");
    fs::write(
        core.root()
            .join(c.project_runs("sample"))
            .join(number)
            .join("task.md"),
        "Delivery",
    )?;
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"name":"launch","sessionId":session["id"]}),
    );
    let roles = wait_for(
        || call(&mut c, "pane.list", json!({})),
        |rows| rows.as_array().is_some_and(|ps| ps.len() == 2),
    );
    let role = |name: &str| {
        roles
            .as_array()
            .unwrap()
            .iter()
            .find(|pane| pane["name"] == name)
            .unwrap()
    };
    let (first, second) = (role("rd"), role("rd2"));
    let write_prs = |pane: &Value, rows: Value| {
        fs::write(
            core.root()
                .join(format!("prs-{}.json", pane["name"].as_str().unwrap())),
            rows.to_string(),
        )
    };
    write_prs(
        first,
        json!([{"isCrossRepository":false,"number":1,"url":"https://github.com/team/project/pull/1","state":"MERGED"}]),
    )?;
    write_prs(
        second,
        json!([{"isCrossRepository":false,"number":2,"url":"https://github.com/team/project/pull/2","state":"OPEN"}]),
    )?;
    set_hosting(&mut c, &m["projectId"], GITHUB);
    let checked = call(&mut c, "project.checkHosting", json!({"id":m["projectId"]}));
    assert_eq!(checked["hostingAccess"], "ready");
    let both = wait_for(
        || {
            check(&mut c, &session);
            call(&mut c, "worktree.get", json!({"id":wt["id"]}))
        },
        |w| {
            w["deliveryBranches"]
                .as_array()
                .is_some_and(|b| b.len() == 2)
        },
    );
    assert_eq!(phase(&mut c, &session), "executing", "{both}");
    write_prs(second, json!([]))?;
    check(&mut c, &session);
    assert_eq!(phase(&mut c, &session), "executing");
    fs::write(
        core.root().join("pr-2.json"),
        github_pr(2, &branch(&session, second), "CLOSED").to_string(),
    )?;
    check(&mut c, &session);
    let delivered = call(&mut c, "worktree.get", json!({"id":wt["id"]}));
    assert_eq!(
        delivered["deliveryBranches"],
        json!([{"branch":branch(&session, first),"prUrl":"https://github.com/team/project/pull/1","state":"merged","headSha":null},
            {"branch":branch(&session,second),"prUrl":"https://github.com/team/project/pull/2","state":"closed","headSha":"a".repeat(40)}])
    );
    assert_eq!(phase(&mut c, &session), "delivered");
    Ok(())
}

fn abandon_and_wait(c: &mut Client, wt: &Value) -> Value {
    let id = json!({"id":wt["id"]});
    call(c, "worktree.abandon", id.clone());
    wait_within(
        std::time::Duration::from_secs(60),
        || call(c, "worktree.get", id.clone()),
        |w| w["archiveProgress"]["status"] != "running",
    )
}

fn assert_abandoned_delivery(c: &mut Client, session: &Value, wt: &Value) {
    assert_eq!(
        wt["archiveProgress"]["status"], "completed",
        "{}",
        wt["archiveProgress"]
    );
    let record = call(c, "archive.get", json!({"id":session["id"]}));
    assert_eq!(record["outcome"], "abandoned");
    assert_eq!(record["deliveryPrs"][0]["number"], 7);
    for pr in [&record["deliveryPrs"][0], &wt["deliveryBranches"][0]] {
        assert_eq!(pr["branch"], "rd/topic");
        assert_eq!(pr["state"], "closed");
        assert!(pr.get("ciStatus").is_none());
    }
}

#[test]
fn abandon_closes_observed_delivery_after_checkout_moves_away() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fake_tools(&core)?;
    fs::write(core.root().join("gh-login"), "")?;
    fs::write(core.root().join("prs.json"), "[]")?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let team = claude_team(&mut c, &manager["projectId"], "role:rd");
    set_hosting(&mut c, &manager["projectId"], GITHUB);
    let (session, wt, checkout) = branch_session(&core, &mut c, &manager, &team, "custom")?;
    git(&checkout, &["switch", "-c", "rd/topic"]);
    let mut open = github_pr(7, "rd/topic", "OPEN");
    open["statusCheckRollup"] = json!([{"state":"PENDING"}]);
    fs::write(core.root().join("topic.json"), json!([open]).to_string())?;
    check(&mut c, &session);
    let current = call(&mut c, "worktree.get", json!({"id":wt["id"]}));
    assert_eq!(current["deliveryBranches"][0]["ciStatus"], "running");
    git(&checkout, &["switch", "-"]);
    fs::write(core.root().join("gh.log"), "")?;
    let archived = abandon_and_wait(&mut c, &wt);
    assert_abandoned_delivery(&mut c, &session, &archived);
    let log = fs::read_to_string(core.root().join("gh.log"))?;
    assert!(log.contains("--head rd/topic "));
    assert!(log.contains("pr close 7 -R github.com/team/project"));
    assert!(!log.contains("pr view 7 "));
    Ok(())
}

fn branchless_delivery(core: &HcSession, c: &mut Client) -> Result<(Value, Value)> {
    fake_tools(core)?;
    super::fallback::script(
        core,
        "codex",
        json!([{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let manager = setup(c, core, "", json!([]));
    let team = call(
        c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Solo","roles":[]}}),
    );
    set_hosting(c, &manager["projectId"], GITHUB);
    let session = call(
        c,
        "session.create",
        json!({"managerId":manager["id"],"teamId":team["id"],"name":"solo"}),
    );
    let wt = call(
        c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"solo"}),
    );
    wait_for(
        || call(c, "worktree.get", json!({"id":wt["id"]})),
        |w| w["activity"]["kind"] == "idle",
    );
    check(c, &session);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT INTO worktree_delivery_prs(worktree,repository,pr_number,pr_url,state,ci_status,updated_at)
         VALUES(?,'github.com/team/project',7,'https://github.com/team/project/pull/7','open','running',datetime('now'))",
        [wt["id"].as_str().unwrap()],
    )?;
    Ok((session, wt))
}

#[test]
fn abandon_retries_a_failed_close_by_number_before_archiving_a_branchless_pr() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("gh-login"), "")?;
    fs::write(core.root().join("prs.json"), "[]")?;
    fs::write(
        core.root().join("pr-7.json"),
        github_pr(7, "rd/topic", "OPEN").to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let (session, wt) = branchless_delivery(&core, &mut c)?;
    fs::write(core.root().join("gh.log"), "")?;
    let fail = core.root().join("close-fail");
    fs::write(&fail, "")?;
    let blocked = abandon_and_wait(&mut c, &wt);
    assert_eq!(blocked["archiveProgress"]["status"], "blocked");
    assert_eq!(blocked["archiveProgress"]["step"], "preflight");
    let close = "pr close 7 -R github.com/team/project";
    assert!(fs::read_to_string(core.root().join("gh.log"))?.contains(close));
    fs::remove_file(fail)?;
    let archived = abandon_and_wait(&mut c, &wt);
    assert_abandoned_delivery(&mut c, &session, &archived);
    let log = fs::read_to_string(core.root().join("gh.log"))?;
    assert_eq!(log.matches(close).count(), 2);
    assert!(!log.contains("statusCheckRollup"), "{log}");
    Ok(())
}

#[test]
fn abandon_without_hosting_asks_the_manager_about_a_branchless_pr() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let (_, wt) = branchless_delivery(&core, &mut c)?;
    let waiting = call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    let progress = &waiting["archiveProgress"];
    assert_eq!(progress["status"], "blocked", "{progress}");
    assert_eq!(progress["step"], "preflight");
    assert_eq!(
        progress["reason"],
        "Ask the Manager to close the delivery PRs for this Worktree, then run trp worktree abandon --prs-closed"
    );
    Ok(())
}

#[test]
fn manager_abandon_closes_the_delivery_pr_without_requesting_rework() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"never"}]}"#,
    )?;
    fs::write(core.root().join("codex.json"),json!({"steps":[{"state":"idle"},{"await_file":"abandon"},
        {"run":["sh","-c",r#"trp worktree abandon > "$HOME/abandoned""#]},{"state":"idle"},{"await_file":"never"}]}).to_string())?;
    fs::write(
        core.root().join("prs.json"),
        json!([{"number":7,"url":"https://github.com/team/project/pull/7","state":"OPEN","isCrossRepository":false,"statusCheckRollup":[{"state":"PENDING"}]},{"number":8,"url":"https://github.com/team/project/pull/8","state":"OPEN","isCrossRepository":true}])
            .to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let (session, wt, _) = hosted(&core, &mut c, GITHUB, "gh-login")?;
    fs::write(core.root().join("hold-close"), "")?;
    fs::write(core.root().join("hold-poll"), "")?;
    let mut second = Client::connect(&core.root().join("data"));
    second.handshake("observer", None);
    let m = call(&mut c, "manager.get", json!({"id":session["managerId"]}));
    second.send("project.checkHosting", json!({"id":m["projectId"]}));
    wait_until("poll captured executing session", || {
        core.root().join("poll-started").exists()
    });
    fs::write(core.root().join("abandon"), "")?;
    wait_until("delivery PR closed", || core.root().join("closed").exists());
    assert_eq!(phase(&mut c, &session), "abandoning");
    assert_eq!(
        second.receive_with_timeout(reply_timeout("project.checkHosting"))["result"]["hostingAccess"],
        "ready"
    );
    assert_eq!(notices(&core)?, 0);
    fs::write(core.root().join("finish-close"), "")?;
    wait_until("Manager abandon", || {
        fs::read_to_string(core.root().join("abandoned"))
            .is_ok_and(|r| r.trim() == wt["id"].as_str().unwrap())
    });
    let progress = wait_within(
        std::time::Duration::from_secs(60),
        || call(&mut c, "worktree.get", json!({"id":wt["id"]}))["archiveProgress"].clone(),
        |p| p["status"] != "running",
    );
    assert_eq!(progress["status"], "completed", "{progress}");
    let record = call(&mut c, "archive.get", json!({"id":session["id"]}));
    assert_eq!(record["prs"][0]["state"], "closed");
    for key in ["prs", "deliveryPrs"] {
        assert!(record[key][0].get("ciStatus").is_none());
    }
    assert!(
        fs::read_to_string(core.root().join("gh.log"))?
            .contains("pr close 7 -R github.com/team/project")
    );
    assert_eq!(notices(&core)?, 0);
    Ok(())
}

#[test]
fn without_hosting_manager_leaves_execution_before_manually_closing_prs() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"never"}]}"#,
    )?;
    fs::write(core.root().join("codex.json"),json!({"steps":[{"state":"idle"},{"await_file":"abandon"},
        {"run":["sh","-c",r#"trp worktree abandon && trp agent prompt rd new-task > "$HOME/dispatch" 2>&1; trp worktree abandon > "$HOME/asked""#]},
        {"await_file":"confirmed"},{"run":["trp","worktree","abandon","--prs-closed"]},{"state":"idle"},{"await_file":"never"}]}).to_string())?;
    let (_server, mut c) = control(&core);
    let (session, wt, pane) = rd_worktree(&core, &mut c)?;

    fs::write(core.root().join("abandon"), "")?;
    wait_until("Manager asked twice", || {
        fs::read_to_string(core.root().join("asked"))
            .is_ok_and(|r| r.trim() == wt["id"].as_str().unwrap())
    });
    assert_eq!(phase(&mut c, &session), "abandoning");
    let wt = call(&mut c, "worktree.get", json!({"id":wt["id"]}));
    assert_eq!(wt["archiveProgress"]["status"], "blocked");
    assert!(
        wt["archiveProgress"]["reason"]
            .as_str()
            .unwrap()
            .contains("--prs-closed")
    );
    assert!(fs::read_to_string(core.root().join("dispatch"))?.contains("archiv"));
    assert!(
        c.rpc("pane.nextLevel", json!({"id":pane["id"]}))["error"]["message"]
            .as_str()
            .unwrap()
            .contains("archiv")
    );
    assert!(
        c.rpc("pane.close", json!({"id":pane["id"],"confirmWorking":true}))["error"]["message"]
            .as_str()
            .unwrap()
            .contains("archiv")
    );
    assert_eq!(
        c.rpc(
            "pane.move",
            json!({"id":pane["id"], "machineId":core_id(&core)})
        )["error"]["message"],
        "Cannot move a Pane during archival"
    );
    assert_eq!(
        c.rpc("worktree.retryPrepare", json!({"id":wt["id"]}))["error"]["message"],
        "Cannot retry setup during archival"
    );
    fs::write(core.root().join("confirmed"), "")?;
    wait_within(
        std::time::Duration::from_secs(60),
        || phase(&mut c, &session),
        |phase| phase == "archived",
    );
    assert_eq!(notices(&core)?, 0);
    Ok(())
}

#[test]
fn a_stopped_manager_can_return_to_confirm_abandonment() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("claude.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"task"},{"await_file":"never"}]}"#,
    )?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"await_file":"quit"}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let (session, wt, pane) = rd_worktree(&core, &mut c)?;
    call(&mut c, "worktree.abandon", json!({"id":wt["id"]}));
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"await_file":"confirm"},{"run":["trp","worktree","abandon","--prs-closed"]},{"state":"idle"},{"await_file":"never"}]}"#,
    )?;
    fs::write(core.root().join("quit"), "")?;
    wait_for(
        || call(&mut c, "session.get", json!({"id":session["id"]})),
        |s| s["managerState"]["activity"]["kind"] == "blocked",
    );
    let restarted = c.call(
        "session.relaunch",
        json!({"id":session["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_ne!(
        restarted["managerTerminal"]["hcTerminalId"],
        session["managerTerminal"]["hcTerminalId"]
    );
    assert_eq!(restarted["phase"], "abandoning");
    assert!(
        c.rpc("pane.nextLevel", json!({"id":pane["id"]}))["error"]["message"]
            .as_str()
            .unwrap()
            .contains("archiv")
    );
    fs::write(core.root().join("confirm"), "")?;
    wait_within(
        std::time::Duration::from_secs(60),
        || phase(&mut c, &session),
        |p| p == "archived",
    );
    Ok(())
}

#[test]
fn checked_out_branch_links_only_the_dispatched_item() -> Result<()> {
    let core = HcSession::start()?;
    checked_out_branch(&core, &core)
}

#[test]
fn remote_checked_out_branch_links_only_the_dispatched_item() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("worker", &remote)?;
    install(&local)?;
    fake_tools(&local)?;
    checked_out_branch(&local, &remote)
}

fn checked_out_branch(local: &HcSession, core: &HcSession) -> Result<()> {
    install(core)?;
    fs::write(core.root().join("claude.json"),json!({"steps":[
        {"state":"idle"},{"capture_input":"task"},{"state":"working"},{"state":"idle"},{"capture_input":"assignment"},
        {"run":["sh","-ec",r#"git switch -c rd/topic && pwd > "$HOME/checkout""#]}, {"await_file":"hold"}
    ]}).to_string())?;
    fs::write(
        core.root().join("codex.json"),
        json!({"steps":[
            {"state":"idle"},{"await_file":"start"},
            {"run":["sh","-ec",r#"trp item create first --op plan --title First
trp item create second --op plan --title Second
trp agent prompt rd Work --item second && touch "$HOME/issued""#]}, {"await_file":"hold"}
        ]})
        .to_string(),
    )?;
    fs::write(core.root().join("prs.json"), "[]")?;
    let url = "https://github.com/team/project/pull/478";
    fs::write(
        core.root().join("topic.json"),
        json!([{"isCrossRepository":false,"number":478,"url":url,"state":"OPEN"}]).to_string(),
    )?;
    let (_server, mut c) = control(local);
    let (session, wt, _) = hosted(core, &mut c, GITHUB, "gh-login")?;
    fs::write(core.root().join("start"), "")?;
    wait_until("RD checkout", || {
        core.root().join("issued").is_file() && core.root().join("checkout").is_file()
    });
    check(&mut c, &session);
    let current = call(&mut c, "worktree.get", json!({"id":wt["id"]}));
    assert_eq!(current["deliveryBranches"][0]["branch"], "rd/topic");
    let board = call(
        &mut c,
        "board.read",
        json!({"sessionId":session["id"],"mode":"current"}),
    );
    assert_eq!(board["items"][0]["links"], json!([]));
    assert_eq!(board["items"][1]["links"][0]["url"], url);
    let checkout = fs::read_to_string(core.root().join("checkout"))?;
    git(
        Path::new(checkout.trim()),
        &["switch", "--ignore-other-worktrees", "integration"],
    );
    check(&mut c, &session);
    git(Path::new(checkout.trim()), &["switch", "--detach"]);
    check(&mut c, &session);
    let log = fs::read_to_string(core.root().join("gh.log"))?;
    assert!(!log.contains("--head HEAD ") && !log.contains("--head integration "));
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    db.execute("UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json(?)) WHERE kind='worktree' AND id=?", rusqlite::params![r#"{"status":"running","step":"preflight"}"#,wt["id"].as_str()])?;
    for method in ["board.linkItem", "board.unlinkItem"] {
        let err = c.rpc(
            method,
            json!({"sessionId":session["id"],"itemId":"second","url":url}),
        );
        assert_eq!(err["error"]["code"], -32602, "{err}");
        assert!(
            err["error"]["message"].as_str().unwrap().contains("archiv"),
            "{err}"
        );
    }
    Ok(())
}

fn branch_session(
    core: &HcSession,
    c: &mut Client,
    manager: &Value,
    team: &Value,
    name: &str,
) -> Result<(Value, Value, std::path::PathBuf)> {
    fs::write(core.root().join("codex.json"),json!({"steps":[
        {"state":"idle"},{"run":["sh","-ec","trp item create task --title Test --op create"]},{"await_file":"hold"}
    ]}).to_string())?;
    fs::write(core.root().join("claude.json"),json!({"steps":[
        {"state":"idle"},{"run":["sh","-ec",format!("pwd > \"$HOME/{name}.part\" && mv \"$HOME/{name}.part\" \"$HOME/{name}\"")]},{"await_file":"hold"}
    ]}).to_string())?;
    let session = c.call(
        "session.create",
        json!({"managerId":manager["id"],"teamId":team["id"],"name":name}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || {
            call(
                c,
                "board.read",
                json!({"sessionId":session["id"],"mode":"current"}),
            )
        },
        |b| b["items"][0]["itemId"] == "task",
    );
    let wt = call(
        c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":name}),
    );
    let checkout = super::fallback::capture(core, name);
    Ok((session, wt, checkout.trim().into()))
}

#[test]
fn new_open_pr_resumes_a_delivered_session_and_records_the_next_delivery() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fake_tools(&core)?;
    fs::write(core.root().join("gh-login"), "")?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let team = claude_team(&mut c, &manager["projectId"], "role:rd");
    set_hosting(&mut c, &manager["projectId"], GITHUB);
    let (session, wt, checkout) = branch_session(&core, &mut c, &manager, &team, "rerun")?;
    let poll = |c: &mut Client, file: &str, number: u32, state: &str| -> Result<()> {
        let url = format!("https://github.com/team/project/pull/{number}");
        fs::write(
            core.root().join(file),
            json!([{"isCrossRepository":false,"number":number,"url":url,"state":state}])
                .to_string(),
        )?;
        assert_eq!(check(c, &session)["hostingAccess"], "ready");
        Ok(())
    };
    let events = |c: &mut Client, kind: &str| {
        call(
            c,
            "board.read",
            json!({"sessionId":session["id"],"mode":"events"}),
        )["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["kind"] == kind)
            .cloned()
            .collect::<Vec<_>>()
    };
    poll(&mut c, "prs.json", 1, "OPEN")?;
    poll(&mut c, "prs.json", 1, "MERGED")?;
    assert_eq!(phase(&mut c, &session), "delivered");
    assert_eq!(events(&mut c, "delivered").len(), 1);

    git(&checkout, &["switch", "-c", "rd/topic"]);
    poll(&mut c, "topic.json", 2, "OPEN")?;
    assert_eq!(phase(&mut c, &session), "executing");
    let current = call(&mut c, "worktree.get", json!({"id":wt["id"]}));
    let url = "https://github.com/team/project/pull/2";
    assert_eq!(current["deliveryBranches"][0]["state"], "merged");
    assert_eq!(
        current["deliveryBranches"][1],
        json!({"branch":"rd/topic","prUrl":url,"state":"open","headSha":null})
    );
    assert!(events(&mut c, "prUpdated").iter().any(|event| {
        event["packet"] == "rd/topic"
            && event["detail"] == "open"
            && event["outputs"][0]["value"] == url
    }));
    poll(&mut c, "topic.json", 2, "MERGED")?;
    assert_eq!(phase(&mut c, &session), "delivered");
    check(&mut c, &session);
    poll(&mut c, "topic.json", 3, "CLOSED")?;
    assert_eq!(phase(&mut c, &session), "delivered");
    assert_eq!(
        call(&mut c, "worktree.get", json!({"id":wt["id"]}))["deliveryBranches"][1]["state"],
        "closed"
    );
    let delivered = events(&mut c, "delivered");
    assert_eq!(delivered.len(), 2);
    assert_eq!(delivered[1]["outputs"][1]["value"], url);
    Ok(())
}

#[test]
fn detected_integration_branch_is_never_probed() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fake_tools(&core)?;
    fs::write(core.root().join("gh-login"), "")?;
    fs::write(core.root().join("prs.json"), "[]")?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let team = claude_team(&mut c, &manager["projectId"], "role:rd");
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    config["integrationBranch"] = json!("");
    config["hostingUrl"] = json!(GITHUB);
    let updated = call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    assert_eq!(updated["config"]["integrationBranch"], "");
    let (session, wt, checkout) = branch_session(&core, &mut c, &manager, &team, "auto")?;
    git(
        &checkout,
        &["switch", "--ignore-other-worktrees", "integration"],
    );
    check(&mut c, &session);
    let log = fs::read_to_string(core.root().join("gh.log"))?;
    assert!(
        log.contains("--head troupe/rd/"),
        "Keep probing precreated branches"
    );
    assert!(
        !log.contains("--head integration "),
        "Exclude detected plan.integration even without configured Project integration branch"
    );
    assert_eq!(
        call(&mut c, "worktree.get", json!({"id":wt["id"]}))["deliveryBranches"],
        json!([]),
        "Exclude integration branch from delivery"
    );
    Ok(())
}

#[test]
fn known_branch_cannot_be_claimed_by_a_second_worktree() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fake_tools(&core)?;
    fs::write(core.root().join("gh-login"), "")?;
    fs::write(core.root().join("prs.json"), "[]")?;
    let url = "https://github.com/team/project/pull/42";
    fs::write(
        core.root().join("topic.json"),
        json!([{"isCrossRepository":false,"number":42,"url":url,"state":"OPEN"}]).to_string(),
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let team = claude_team(&mut c, &manager["projectId"], "role:rd");
    set_hosting(&mut c, &manager["projectId"], GITHUB);
    let (one, w1, path1) = branch_session(&core, &mut c, &manager, &team, "first")?;
    let (two, w2, path2) = branch_session(&core, &mut c, &manager, &team, "second")?;
    let branches = |c: &mut Client, w: &Value| {
        call(c, "worktree.get", json!({"id":w["id"]}))["deliveryBranches"].clone()
    };
    let links = |c: &mut Client, s: &Value| {
        call(
            c,
            "board.read",
            json!({"sessionId":s["id"],"mode":"current"}),
        )["items"][0]["links"]
            .clone()
    };
    git(&path1, &["switch", "-c", "rd/topic"]);
    check(&mut c, &one);
    assert_eq!(branches(&mut c, &w1)[0]["branch"], "rd/topic");
    assert_eq!(links(&mut c, &one)[0]["url"], url);
    git(&path1, &["switch", "--detach"]);
    git(&path2, &["switch", "rd/topic"]);
    let queries = || {
        fs::read_to_string(core.root().join("gh.log"))
            .map(|s| s.matches("--head rd/topic ").count())
    };
    let before = queries()?;
    check(&mut c, &two);
    assert_eq!(
        branches(&mut c, &w2),
        json!([]),
        "Exclude known branches claimed by other Worktrees from deliveryBranches"
    );
    assert_eq!(
        links(&mut c, &two),
        json!([]),
        "Do not link another Worktree's known PR to this Session"
    );
    assert_eq!(branches(&mut c, &w1)[0]["branch"], "rd/topic");
    assert_eq!(queries()? - before, 1, "Query each branch once per probe");
    Ok(())
}

fn github_pr(number: u32, branch: &str, state: &str) -> Value {
    let mut row = json!({"number":number,"state":state,"headRefName":branch,"baseRefName":"main","headRefOid":"a".repeat(40),
        "url":format!("https://github.com/team/project/pull/{number}"),"isCrossRepository":false});
    if state == "MERGED" {
        row["mergedAt"] = json!("2026-12-02T00:00:00Z");
        row["mergeCommit"] = json!({"oid":"b".repeat(40)});
    }
    if state != "OPEN" {
        row["closedAt"] = json!("2026-12-02T00:00:00Z");
    }
    row
}

#[test]
fn delivery_ci_preserves_ledger_metadata_when_listing_or_looking_up_by_number() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fake_tools(&core)?;
    fs::write(core.root().join("gh-login"), "")?;
    let probe = |action: &str, target: &str| -> Result<Value> {
        let output = core
            .command(TRP)
            .env(
                "PATH",
                format!("{}/bin:/usr/bin:/bin", core.root().display()),
            )
            .args([action, "github.com", "team/project", target])
            .output()?;
        assert!(output.status.success(), "{:?}", output.stderr);
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    let mut open = github_pr(7, "rd/fix", "OPEN");
    open["statusCheckRollup"] = json!([{"state":"PENDING"}]);
    let mut merged = github_pr(8, "rd/fix", "MERGED");
    merged["statusCheckRollup"] = json!([{"state":"PENDING"}]);
    fs::write(
        core.root().join("prs.json"),
        json!([open, merged]).to_string(),
    )?;
    fs::write(core.root().join("pr-7.json"), open.to_string())?;
    let listed = probe("probe-delivery", "rd/fix")?;
    let rows = &listed["allPullRequests"];
    assert_eq!(listed["pullRequests"]["rd/fix"]["ciStatus"], "running");
    assert_eq!(rows[0]["ciStatus"], "running");
    assert_eq!(rows[0]["baseRefName"], "main");
    assert!(rows[1].get("ciStatus").is_none());
    assert_eq!(rows[1]["mergeCommit"], merged["mergeCommit"]);
    let direct = probe("probe-delivery-prs", "7")?;
    assert_eq!(direct["allPullRequests"][0], rows[0]);
    assert_eq!(direct["pullRequests"], listed["pullRequests"]);
    fs::write(core.root().join("deny-checks"), "")?;
    open.as_object_mut().unwrap().remove("statusCheckRollup");
    fs::write(core.root().join("pr-7.json"), open.to_string())?;
    let fallback = probe("probe-delivery-prs", "7")?;
    let pr = &fallback["allPullRequests"][0];
    assert_eq!(pr["state"], "open");
    assert_eq!(pr["baseRefName"], "main");
    assert!(pr.get("ciStatus").is_none());
    let log = fs::read_to_string(core.root().join("gh.log"))?;
    assert!(
        log.lines()
            .any(|line| line.starts_with("pr view 7 ") && line.contains("statusCheckRollup"))
    );
    assert!(
        log.lines()
            .any(|line| line.starts_with("pr view 7 ") && !line.contains("statusCheckRollup"))
    );
    Ok(())
}

fn archived_ledger(core: &HcSession, c: &mut Client, session: &Value) -> Result<Value> {
    fs::write(core.root().join("archive"), "")?;
    wait_until("delivery ledger archived", || {
        phase(c, session) == "archived"
    });
    Ok(call(c, "archive.get", json!({"id":session["id"]})))
}

#[test]
fn delivery_432_replaced_by_434_excludes_links_and_rejects_cycles_and_merged_sources() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("prs.json"), "[]")?;
    for (n, state) in [(432, "CLOSED"), (434, "MERGED"), (435, "CLOSED")] {
        fs::write(
            core.root().join(format!("pr-{n}.json")),
            github_pr(n, "rd/old", state).to_string(),
        )?;
    }
    super::fallback::script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"task"},{"await_file":"report"},
        {"run":["sh","-ec",r#"if trp report bad --supersedes 432; then exit 1; fi
if trp report bad --pr 432 --supersedes 432; then exit 1; fi
path=$(sed -n 's/.*Use \(.*\) as the result file.*/\1/p' "$HOME/task")
echo wrong > "$path"
if trp report bad --pr 432 --supersedes 434 --file "$path"; then exit 1; fi
touch "$HOME/rejected""#]},
        {"await_file":"continue-report"},
        {"run":["sh","-ec",r#"path=$(sed -n 's/.*Use \(.*\) as the result file.*/\1/p' "$HOME/task")
echo corrected > "$path"
trp report 'See https://github.com/team/project/pull/409' --pr 434 --supersedes 432 --file "$path"
touch "$HOME/replaced""#]},{"await_file":"hold"}]),
        0,
    )?;
    super::fallback::script(
        &core,
        "codex",
        json!([{"state":"working"},{"await_file":"replaced"},
        {"run":["sh","-ec",r#"if trp delivery supersede 434 --by 432; then exit 1; fi
trp delivery register --pr 435
trp delivery supersede 435 --by 432
if trp delivery supersede 432 --by 435; then exit 1; fi
echo archived > results.md
trp deliver --file results.md && touch "$HOME/managed""#]},
        {"await_file":"archive"},{"run":["trp","archive"]},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, _, _) = hosted(&core, &mut c, GITHUB, "gh-login")?;
    fs::write(core.root().join("report"), "")?;
    wait_until("rejected replacement", || {
        core.root().join("rejected").exists()
    });
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let copied: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_artifact_files WHERE name='panes/rd/result.md')",
        [],
        |r| r.get(0),
    )?;
    assert!(!copied, "A rejected replacement cannot publish a result");
    fs::write(core.root().join("continue-report"), "")?;
    wait_until("replacement chain", || core.root().join("managed").exists());
    let record = archived_ledger(&core, &mut c, &session)?;
    assert_eq!(record["outcome"], "merged");
    let prs = record["deliveryPrs"].as_array().unwrap();
    assert_eq!(
        prs.iter()
            .map(|p| p["number"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [432, 434, 435]
    );
    assert_eq!(prs[0]["supersededBy"]["number"], 434);
    assert_eq!(prs[0]["state"], "closed");
    assert!(prs[0]["mergedAt"].is_null());
    assert_eq!(prs[1]["state"], "merged");
    assert_eq!(prs[1]["targetBranch"], "main");
    assert!(prs[1]["supersededBy"].is_null());
    assert_eq!(prs[2]["supersededBy"]["number"], 432);
    Ok(())
}

#[test]
fn delivery_432_closed_alone_is_verified_conclusions_only() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let mut fork = github_pr(434, "rd/old", "MERGED");
    fork["isCrossRepository"] = json!(true);
    let mut closed = github_pr(432, "rd/old", "CLOSED");
    closed.as_object_mut().unwrap().remove("headRefName");
    fs::write(
        core.root().join("prs.json"),
        json!([closed, fork]).to_string(),
    )?;
    super::fallback::script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"task"},{"await_file":"hold"}]),
        0,
    )?;
    super::fallback::script(
        &core,
        "codex",
        json!([{"state":"working"},{"await_file":"archive"},
        {"run":["sh","-ec","echo archived > result.md && trp deliver --file result.md && trp archive"]},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, _, _) = hosted(&core, &mut c, GITHUB, "gh-login")?;
    let record = archived_ledger(&core, &mut c, &session)?;
    assert_eq!(record["deliveryPrs"].as_array().unwrap().len(), 1);
    assert_eq!(record["deliveryPrs"][0]["state"], "closed");
    assert_eq!(record["outcome"], "conclusionsOnly");
    assert_eq!(record["outcomeVerification"], "verified");
    Ok(())
}

#[test]
fn delivery_460_465_keeps_deleted_custom_branch_seen_only_at_report() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(core.root().join("prs.json"), "[]")?;
    super::fallback::script(
        &core,
        "claude",
        json!([{"state":"idle"},{"capture_input":"task"},{"await_file":"switch"},
        {"run":["sh","-ec",r#"original=$(git branch --show-current)
git switch -c rd/topic
trp report 'custom delivery'
git switch "$original"
git branch -d rd/topic
touch "$HOME/switched""#]},{"await_file":"hold"}]),
        0,
    )?;
    super::fallback::script(
        &core,
        "codex",
        json!([{"state":"working"},{"await_file":"archive"},{"run":["trp","archive"]},{"state":"idle"},{"await_file":"hold"}]),
        0,
    )?;
    let (_server, mut c) = control(&core);
    let (session, wt, _) = hosted(&core, &mut c, GITHUB, "gh-login")?;
    fs::write(core.root().join("switch"), "")?;
    wait_until("brief branch checkout", || {
        core.root().join("switched").exists()
    });
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(db.query_row("SELECT count(*) FROM worktree_observed_branches WHERE worktree=? AND branch='rd/topic'",[wt["id"].as_str().unwrap()],|r|r.get::<_,u32>(0))?,1);
    let first = github_pr(460, "rd/topic", "MERGED");
    let mut second = github_pr(465, "rd/topic", "OPEN");
    second["baseRefName"] = json!("release");
    for rows in [
        json!([first]),
        json!([first, second]),
        json!([first, second]),
    ] {
        fs::write(core.root().join("topic.json"), rows.to_string())?;
        check(&mut c, &session);
    }
    assert_eq!(phase(&mut c, &session), "executing");
    assert_eq!(
        db.query_row("SELECT count(*) FROM worktree_delivery_prs", [], |r| r
            .get::<_, u32>(0))?,
        2
    );
    second = github_pr(465, "rd/topic", "MERGED");
    second["baseRefName"] = json!("release");
    fs::write(core.root().join("topic.json"), "[]")?;
    fs::write(core.root().join("pr-465.json"), second.to_string())?;
    check(&mut c, &session);
    assert_eq!(phase(&mut c, &session), "delivered");
    fs::write(core.root().join("gh.log"), "")?;
    let record = archived_ledger(&core, &mut c, &session)?;
    assert!(fs::read_to_string(core.root().join("gh.log"))?.contains("--head rd/topic "));
    assert_eq!(record["outcome"], "merged");
    assert_eq!(record["outcomeVerification"], "verified");
    assert_eq!(record["integrationBranch"], "integration");
    let prs = record["deliveryPrs"].as_array().unwrap();
    assert_eq!(prs.len(), 2);
    assert_eq!(record["prs"].as_array().unwrap().len(), 2);
    for (pr, (n, target)) in prs.iter().zip([(460, "main"), (465, "release")]) {
        assert_eq!(pr["number"], n);
        assert_eq!(pr["targetBranch"], target);
        assert_eq!(pr["state"], "merged");
        assert_eq!(pr["mergeCommitSha"], "b".repeat(40));
        assert!(pr["verifiedAt"].is_string());
        assert!(pr["mergedAt"].is_string());
    }
    Ok(())
}
