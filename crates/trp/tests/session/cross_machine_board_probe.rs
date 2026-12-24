use super::*;
use std::{os::unix::fs::PermissionsExt, time::Duration};

const CHURN: &str = "builtin:churn-files";
const REVIEW: &str = "builtin:pr-first-pass";
const ISSUES: &str = "builtin:open-issues";

fn install_probe_gh(core: &HcSession) -> Result<()> {
    let gh = core.root().join("bin/gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
echo "$*" >> "$HOME/gh-probe.log"
[ -f "$HOME/gh-login" ] || exit 1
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

#[test]
fn project_home_board_collects_only_on_primary_machine_even_when_manager_runs_elsewhere()
-> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let manager_box = HcSession::start()?;
    let _route_primary = local.add_remote("board-primary", &primary)?;
    let _route_manager = local.add_remote("board-manager", &manager_box)?;
    install(&local)?;
    install(&primary)?;
    install(&manager_box)?;

    let primary_bin = primary.root().join("bin");
    hosting_fixture::install(&primary_bin, "gh")?;
    std::os::unix::fs::symlink("/bin/false", primary_bin.join("python3"))?;
    fs::write(primary_bin.join("runs.json"), "[]")?;
    fs::write(
        primary_bin.join("counts.json"),
        r#"{"data":{"repository":{"pullRequests":{"totalCount":3},"issues":{"totalCount":9}}}}"#,
    )?;
    fs::write(
        primary_bin.join("merged.json"),
        json!([{"number": 41, "createdAt": "2026-01-01T00:00:00Z", "mergedAt": "2026-01-02T00:00:00Z", "reviewDecision": "APPROVED"}]).to_string(),
    )?;
    fs::write(
        primary_bin.join("review-41.json"),
        r#"{"comments":[],"reviews":[]}"#,
    )?;

    let manager_bin = manager_box.root().join("bin");
    hosting_fixture::install(&manager_bin, "gh")?;
    std::os::unix::fs::symlink("/bin/false", manager_bin.join("python3"))?;
    fs::write(manager_bin.join("runs.json"), "[]")?;
    fs::write(
        manager_bin.join("counts.json"),
        r#"{"data":{"repository":{"pullRequests":{"totalCount":99},"issues":{"totalCount":999}}}}"#,
    )?;
    fs::write(manager_bin.join("merged.json"), "[]")?;

    let primary_repo = role_repo(&primary, &[("primary_only.rs", "fn main() {}\n")])?;
    git(
        &primary_repo,
        &["update-ref", "refs/remotes/origin/integration", "HEAD"],
    );
    let manager_repo = role_repo(&manager_box, &[("manager_only.rs", "fn other() {}\n")])?;
    git(
        &manager_repo,
        &["update-ref", "refs/remotes/origin/integration", "HEAD"],
    );

    fs::write(
        primary.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"hook":"SessionStart"},{"await_file":"exit-primary"}]}"#,
    )?;
    fs::write(
        manager_box.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"hook":"SessionStart"},{"await_file":"never"}]}"#,
    )?;

    let (_server, mut c) = control(&local);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let primary_machine = core_id(&primary);
    let manager_machine = core_id(&manager_box);
    add_panes::insert_ssh_machine(&db, &primary_machine, "board-primary")?;
    add_panes::insert_ssh_machine(&db, &manager_machine, "board-manager")?;

    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[],"machineId":manager_machine}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "Hosted",
            "repository": "acme/repo",
            "integrationBranch": "integration",
            "hostingUrl": "https://github.com/acme/repo",
            "primaryMachineId": primary_machine,
            "repositories": [
                {"machineId": primary_machine, "path": primary_repo},
                {"machineId": manager_machine, "path": manager_repo}
            ]
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"t","roles":[{"roleId":"role:rd","cliOrder":[cli["id"]],"count":1,"overrides":"","skills":[]}]}}),
    );
    let project_id = project["id"].as_str().unwrap();
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": project_id,
            "config": {
                "name": "mgr",
                "scope": "",
                "defaultTeamId": team["id"],
                "cliOrder": [cli["id"]],
                "handbook": ""
            }
        }),
    );
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "board-pinned"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(session["managerTerminal"]["machineId"], manager_machine);

    let board = wait_within(
        Duration::from_secs(25),
        || call(&mut c, "projectBoard.get", json!({"projectId": project_id})),
        |row| {
            row["snapshots"][CHURN]["table"]["rows"].is_array()
                && row["snapshots"][ISSUES]["kpi"]["headline"] == "9"
                && row["snapshots"][REVIEW]["kpi"]["headline"] == "100.0%"
        },
    );
    assert_eq!(
        board["snapshots"][CHURN]["table"]["rows"],
        json!([["primary_only.rs", "1"]])
    );
    assert!(primary_bin.join("hosting-calls").is_file());
    assert!(!manager_bin.join("hosting-calls").exists());
    Ok(())
}

#[test]
fn readonly_pr_probe_prefers_manager_machine_and_falls_back_to_primary_or_online_hosting_machine()
-> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let manager_box = HcSession::start()?;
    let helper_box = HcSession::start()?;
    let _route_primary = local.add_remote("probe-primary", &primary)?;
    let route_manager = local.add_remote("probe-manager", &manager_box)?;
    let _route_helper = local.add_remote("probe-helper", &helper_box)?;
    install(&local)?;
    install(&primary)?;
    install(&manager_box)?;
    install(&helper_box)?;

    install_probe_gh(&primary)?;
    install_probe_gh(&manager_box)?;
    install_probe_gh(&helper_box)?;
    fs::write(primary.root().join("prs.json"), "[]")?;
    fs::write(manager_box.root().join("prs.json"), "[]")?;
    fs::write(helper_box.root().join("prs.json"), "[]")?;

    let primary_repo = role_repo(&primary, &[("a.txt", "a\n")])?;
    let manager_repo = role_repo(&manager_box, &[("a.txt", "a\n")])?;

    fs::write(
        primary.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"hook":"SessionStart"},{"await_file":"exit-primary"}]}"#,
    )?;
    fs::write(
        manager_box.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"hook":"SessionStart"},{"await_file":"never"}]}"#,
    )?;

    let (_server, mut c) = control(&local);
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    let primary_machine = core_id(&primary);
    let manager_machine = core_id(&manager_box);
    let helper_machine = core_id(&helper_box);
    add_panes::insert_ssh_machine(&db, &primary_machine, "probe-primary")?;
    add_panes::insert_ssh_machine(&db, &manager_machine, "probe-manager")?;
    add_panes::insert_ssh_machine(&db, &helper_machine, "probe-helper")?;

    let cli = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"codex","cli":"codex","model":"fixture","flags":[],"machineId":manager_machine}),
    );
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name": "sample",
            "integrationBranch": "integration",
            "hostingUrl": "https://github.com/team/project.git",
            "primaryMachineId": primary_machine,
            "repositories": [
                {"machineId": primary_machine, "path": primary_repo},
                {"machineId": manager_machine, "path": manager_repo}
            ]
        }),
    );
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":project["id"],"config":{"name":"t","roles":[{"roleId":"role:rd","cliOrder":[cli["id"]],"count":1,"overrides":"","skills":[]}]}}),
    );
    let project_id = project["id"].as_str().unwrap();
    let manager = call(
        &mut c,
        "manager.create",
        json!({
            "projectId": project_id,
            "config": {
                "name": "mgr",
                "scope": "",
                "defaultTeamId": team["id"],
                "cliOrder": [cli["id"]],
                "handbook": ""
            }
        }),
    );
    let session = c.call(
        "session.create",
        json!({"managerId": manager["id"], "name": "probe-fallback"}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    assert_eq!(session["managerTerminal"]["machineId"], manager_machine);

    fs::write(manager_box.root().join("gh-login"), "")?;
    let checked = call(&mut c, "project.checkHosting", json!({"id": project_id}));
    assert_eq!(checked["hostingAccess"], "ready", "{checked}");
    assert!(manager_box.root().join("gh-probe.log").is_file());
    assert!(!primary.root().join("gh-probe.log").exists());
    assert!(!helper_box.root().join("gh-probe.log").exists());

    fs::remove_file(manager_box.root().join("gh-login"))?;
    fs::write(primary.root().join("gh-login"), "")?;
    let checked = call(&mut c, "project.checkHosting", json!({"id": project_id}));
    assert_eq!(checked["hostingAccess"], "ready", "{checked}");
    assert!(primary.root().join("gh-probe.log").is_file());
    assert!(!helper_box.root().join("gh-probe.log").exists());

    drop(route_manager);
    add_panes::set_ssh_machine_connection(&db, &manager_machine, "offline")?;
    fs::remove_file(primary.root().join("gh-login"))?;
    fs::write(helper_box.root().join("gh-login"), "")?;
    let checked = call(&mut c, "project.checkHosting", json!({"id": project_id}));
    assert_eq!(checked["hostingAccess"], "ready", "{checked}");
    assert!(helper_box.root().join("gh-probe.log").is_file());
    Ok(())
}
