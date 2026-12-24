use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn manager_dispatches_a_local_rd_commit_to_a_reviewer_on_another_machine() -> Result<()> {
    let primary = HcSession::start()?;
    let away = HcSession::start()?;
    let _route = primary.add_remote("away", &away)?;
    install(&primary)?;
    install(&away)?;
    fallback::script(
        &primary,
        "codex",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"await_file":"start-review"},
            {"run":["sh","-ec",r#"trp agent prompt reviewer inspect-initial-change > "$HOME/initial-dispatch""#]},
            {"await_file":"dispatch"},
            {"run":["sh","-ec",r#"trp agent prompt reviewer inspect-local-change > "$HOME/dispatched" 2> "$HOME/dispatch-error""#]},
            {"await_file":"hold"}
        ]),
        0,
    )?;
    fallback::script(
        &primary,
        "claude",
        json!([
            {"assistant":"The reviewer checked the original session."},{"state":"idle"},{"hook":"SessionStart"},{"wait_input":true},{"state":"working"},{"state":"idle"},{"await_file":"hold"}
        ]),
        0,
    )?;
    fallback::script(
        &away,
        "claude",
        json!([
            {"capture_launch":"reviewer-launch"},{"state":"idle"},{"hook":"SessionStart"},
            {"capture_input":"handoff"},{"state":"working"},{"state":"idle"},
            {"capture_input":"assignment","through":"inspect-local-change"},{"await_file":"hold"}
        ]),
        0,
    )?;
    let (_server, mut c) = control(&primary);
    let manager = setup(&mut c, &primary, "", json!([]));
    let profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Review team","cli":"claude","model":"fixture-claude","flags":[]}),
    );
    let roles = ["role:rd", "role:reviewer"].map(|id| {
        json!({"roleId":id, "count":1, "cliOrder":[profile["id"]], "overrides":"", "skills":[]})
    });
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"Review local change","roles":roles}}),
    );
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    let away_id = core_id(&away);
    add_panes::insert_ssh_machine(&db, &away_id, "away")?;
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    config["machineCommands"] = json!({&away_id:{"kind":"override",
        "prepareCommand":"touch setup-output","cleanupCommand":"rm setup-output"}});
    call(
        &mut c,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    let tail = primary.root().join("bin/tail");
    fs::write(
        &tail,
        "#!/bin/sh\ncase \"$PWD/\" in \"$HOME/\"*) exec /usr/bin/tail \"$@\";; *) exit 1;; esac\n",
    )?;
    fs::set_permissions(tail, fs::Permissions::from_mode(0o755))?;
    let session = c.call(
        "session.create",
        json!({"name":"Review","managerId":manager["id"],"teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    call(
        &mut c,
        "worktree.create",
        json!({"name":"review","sessionId":session["id"]}),
    );
    let panes = wait_within(
        ROLE_LAUNCH_TIMEOUT,
        || call(&mut c, "pane.list", json!({})),
        |panes| {
            panes.as_array().is_some_and(|rows| {
                rows.len() == 2
                    && rows
                        .iter()
                        .all(|p| p["currentCliSession"]["sessionId"].is_string())
            })
        },
    );
    let role = |name: &str| {
        panes
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()
    };
    let rd = role("rd");
    let reviewer = role("reviewer");
    add_panes::wait_delivery(&db, "primary reviewer ready", &reviewer["id"]);
    let terminal = add_panes::hc_get(&primary, rd["terminal"]["hcTerminalId"].as_str().unwrap());
    let checkout = Path::new(terminal["cwd"].as_str().unwrap());
    assert!(git(checkout, &["remote"]).trim().is_empty());
    let branch = git(checkout, &["branch", "--show-current"]);
    let commit = |contents: &str| -> Result<String> {
        fs::write(checkout.join("local-change"), contents)?;
        git(checkout, &["add", "local-change"]);
        git(
            checkout,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.org",
                "commit",
                "-m",
                contents,
            ],
        );
        Ok(git(checkout, &["rev-parse", "HEAD"]))
    };
    let sha = git(checkout, &["rev-parse", "HEAD"]);
    fs::write(primary.root().join("start-review"), "")?;
    fallback::capture(&primary, "initial-dispatch");
    add_panes::move_pane_online(&mut c, &db, &reviewer["id"], &away_id)?;
    add_panes::wait_delivery(&db, "remote reviewer ready", &reviewer["id"]);

    let handoff_message = fallback::capture(&away, "handoff");
    let handoff_file = handoff::named_file(&handoff_message);
    let handoff_text = fs::read_to_string(handoff_file)?;
    assert!(
        handoff_text.contains("**CLI**: The reviewer checked the original session."),
        "{handoff_text}"
    );
    assert!(
        handoff_text.contains(branch.trim()) && handoff_text.contains(sha.trim()),
        "{handoff_text}"
    );
    let (_, checkout_line) = handoff_text
        .split_once("review directory ")
        .expect("moved local review path");
    let checkout_path = checkout_line
        .lines()
        .next()
        .and_then(|line| line.strip_suffix('.'))
        .expect("moved local review path");
    assert!(Path::new(checkout_path).starts_with(away.root()));
    assert_eq!(git(Path::new(checkout_path), &["rev-parse", "HEAD"]), sha);
    assert!(!Path::new(checkout_path).join("setup-output").exists());
    let sha = commit("updated local delivery")?;
    fs::write(primary.root().join("dispatch"), "")?;
    wait_until("Manager dispatch result", || {
        ["dispatched", "dispatch-error"]
            .iter()
            .any(|f| fs::metadata(primary.root().join(f)).is_ok_and(|m| m.len() > 0))
    });
    let dispatched = fs::read_to_string(primary.root().join("dispatched"))?;
    assert!(
        dispatched.trim().starts_with("dispatch:"),
        "{}",
        fs::read_to_string(primary.root().join("dispatch-error"))?
    );
    let instructions = fallback::capture(&away, "assignment");
    assert!(
        instructions.contains(branch.trim()) && instructions.contains(sha.trim()),
        "{instructions}"
    );
    let (_, location) = instructions
        .split_once("review directory ")
        .unwrap_or_else(|| panic!("{instructions}"));
    let location = location
        .lines()
        .next()
        .and_then(|line| line.strip_suffix('.'))
        .unwrap_or_else(|| panic!("{instructions}"));
    let snapshot = Path::new(location);
    assert!(snapshot.starts_with(away.root()), "{snapshot:?}");
    assert_eq!(git(snapshot, &["rev-parse", "HEAD"]), sha);
    assert!(
        git(snapshot, &["branch", "--show-current"])
            .trim()
            .is_empty()
    );
    assert_eq!(
        fs::read(snapshot.join("local-change"))?,
        b"updated local delivery"
    );
    let launch: Value = serde_json::from_slice(&fs::read(away.root().join("reviewer-launch"))?)?;
    let cli_cwd = Path::new(launch["cwd"].as_str().unwrap());
    assert!(
        cli_cwd.starts_with(away.root()) && cli_cwd.ends_with("panes/reviewer"),
        "{cli_cwd:?}"
    );
    assert_ne!(cli_cwd, snapshot);
    Ok(())
}
