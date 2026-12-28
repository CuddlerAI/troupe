use super::*;
use std::os::unix::fs::symlink;

const INIT: &[&str] = &["project", "export-config", "init"];
const UPDATE: &[&str] = &["project", "export-config", "update"];
const CHECK: &[&str] = &["project", "check-config", "candidate/.troupe"];
const MANIFEST: &str = r#"{"schemaVersion":1,"roles":[{"role":"rd","writesCode":true}]}"#;
const PRIVATE: &str = "Authorization: Bearer example-private-value";

fn blocked(cli: &ManagerCli<'_>, args: &[&str], message: &str) -> Result<()> {
    let output = cli.run(args, None)?;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr)?;
    assert!(!error.contains("example-private-value"));
    assert!(error.contains(message), "{error}");
    Ok(())
}

#[test]
fn init_projects_shareable_settings_without_writes_or_approvals() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut client) = control(&core);
    let manager = setup(&mut client, &core, "echo prepare", json!([]));
    let project = json!({"id":manager["projectId"]});
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Init","managerId":manager["id"]}),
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
        Some(&widget("check")),
    )?;
    assert_eq!(pending["status"], "pending_approval");
    let before = call(&mut client, "project.get", project.clone());
    let dot = core.root().join("repo/.troupe");
    let export = cli.json(INIT, None)?;
    let config: Value = serde_json::from_str(export["files"]["project.json"].as_str().unwrap())?;
    assert_eq!(config["roles"][0]["role"], "rd");
    assert_eq!(config["prepareCommand"], "echo prepare");
    assert!(export["files"]["dashboard.json"].is_string());
    let result = cli.json(&["widget", "get", WIDGET], None)?;
    assert_eq!(result["approval"]["status"], "PendingApproval");
    assert_eq!(result["approval"]["fingerprint"], pending["fingerprint"]);
    assert_eq!(export["warnings"], json!([]));
    assert!(!export.to_string().contains(core.root().to_str().unwrap()));
    assert_eq!(call(&mut client, "project.get", project.clone()), before);
    assert!(!dot.exists());
    blocked(&cli, UPDATE, "attached")?;
    fs::create_dir(&dot)?;
    blocked(&cli, INIT, "already exists")?;
    fs::remove_dir(&dot)?;
    let mut config = before["config"].clone();
    config["rules"] = json!("See /Users/dev/workspace");
    call(
        &mut client,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    assert!(
        cli.json(INIT, None)?["warnings"][0]
            .as_str()
            .unwrap()
            .contains(".troupe/rules.md")
    );
    config["rules"] = json!(PRIVATE);
    call(
        &mut client,
        "project.update",
        json!({"id":project["id"],"config":config}),
    );
    blocked(&cli, INIT, ".troupe/rules.md")?;
    assert!(!dot.exists());
    Ok(())
}

#[test]
fn update_reads_remote_primary_files_and_never_reloads_the_binding() -> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let _route = local.add_remote("primary", &primary)?;
    install(&primary)?;
    let (_server, mut client) = control(&local);
    let manager = setup(&mut client, &primary, "", json!([]));
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Update","managerId":manager["id"]}),
    );
    let cli = ManagerCli::new(&primary, &local, &draft)?;
    let dot = primary.root().join("repo/.troupe");
    cli.json(INIT, None)?;
    assert!(!dot.exists());
    let root = primary.root().join("repo");
    let moved = primary.root().join("moved");
    fs::rename(&root, &moved)?;
    blocked(&cli, INIT, "primary Machine")?;
    fs::rename(&moved, &root)?;
    fs::create_dir_all(dot.join("roles"))?;
    blocked(&cli, INIT, "absent")?;
    fs::write(dot.join("project.json"), MANIFEST)?;
    fs::write(dot.join("rules.md"), "Cached rules")?;
    let bound = call(
        &mut client,
        "project.attachRepoConfig",
        json!({"projectId":manager["projectId"]}),
    );
    blocked(&cli, INIT, "attached")?;
    fs::remove_file(dot.join("rules.md"))?;
    fs::write(dot.join("roles/rd.md"), "Current instructions")?;
    fs::write(dot.join("notes.txt"), "Unmanaged")?;
    let update = cli.json(UPDATE, None)?;
    assert_eq!(
        update["files"],
        json!({"project.json":MANIFEST,"roles/rd.md":"Current instructions"})
    );
    assert_eq!(
        call(
            &mut client,
            "project.get",
            json!({"id":manager["projectId"]})
        ),
        bound
    );
    let dashboard = json!({"schemaVersion":1,"widgets":[widget("check"),widget("other")]});
    fs::write(dot.join("dashboard.json"), dashboard.to_string())?;
    blocked(&cli, UPDATE, ".troupe/dashboard.json")?;
    fs::remove_file(dot.join("dashboard.json"))?;
    fs::write(
        dot.join("rules.md"),
        "## Prohibited actions\n- example-private-value",
    )?;
    fs::write(
        dot.join("roles/rd.md"),
        "## Allowed actions\n- example-private-value",
    )?;
    blocked(&cli, UPDATE, "conflicting actions")?;
    fs::write(dot.join("roles/rd.md"), PRIVATE)?;
    blocked(&cli, UPDATE, ".troupe/roles/rd.md")?;
    fs::write(
        dot.join("project.json"),
        r#"{"schemaVersion":1,"example-private-value":true}"#,
    )?;
    blocked(&cli, UPDATE, "Invalid .troupe")?;
    fs::remove_file(dot.join("project.json"))?;
    blocked(&cli, UPDATE, "Missing .troupe/project.json")?;
    Ok(())
}

#[test]
fn plain_directories_cannot_start_a_configuration_pr() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    fs::create_dir(core.root().join("repo"))?;
    let (_server, mut client) = control(&core);
    let manager = setup(&mut client, &core, "", json!([]));
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Plain","managerId":manager["id"]}),
    );
    let cli = ManagerCli::new(&core, &core, &draft)?;
    for args in [INIT, UPDATE, CHECK] {
        blocked(&cli, args, "Git Project")?;
    }
    Ok(())
}

#[test]
fn init_never_exports_a_different_managers_team() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut client) = control(&core);
    let manager = setup(&mut client, &core, "", json!([]));
    let project = json!({"projectId":manager["projectId"]});
    let mut config = manager["config"].clone();
    config["name"] = json!("Another Manager");
    call(
        &mut client,
        "manager.create",
        json!({"projectId":manager["projectId"],"config":config}),
    );
    let board = call(&mut client, "projectBoard.get", project);
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Other","managerId":board["managers"][1]["id"]}),
    );
    let cli = ManagerCli::new(&core, &core, &draft)?;
    blocked(&cli, INIT, "first Manager")?;
    Ok(())
}

#[test]
fn candidate_scan_checks_only_the_manager_machine_and_refuses_unmanaged_files() -> Result<()> {
    let local = HcSession::start()?;
    let core = HcSession::start()?;
    let _route = local.add_remote("primary", &core)?;
    install(&core)?;
    let (_server, mut client) = control(&local);
    let manager = setup(&mut client, &core, "", json!([]));
    let draft = call(
        &mut client,
        "session.create",
        json!({"name":"Check","managerId":manager["id"]}),
    );
    let cli = ManagerCli::new(&core, &local, &draft)?;
    let dot = core.root().join("candidate/.troupe");
    fs::create_dir_all(dot.join("roles"))?;
    fs::write(dot.join("project.json"), MANIFEST)?;
    let rd = dot.join("roles/rd.md");
    fs::write(&rd, "Shared instructions")?;
    assert!(!local.root().join("candidate").exists());
    assert_eq!(cli.json(CHECK, None)?, json!({"status":"ok"}));
    for file in [".env", "roles/unlisted.md"] {
        fs::write(dot.join(file), PRIVATE)?;
        blocked(&cli, CHECK, "unexpected")?;
        fs::remove_file(dot.join(file))?;
    }
    fs::write(&rd, PRIVATE)?;
    blocked(&cli, CHECK, "credentials")?;
    fs::write(&rd, "/home/example-private-value/workspace")?;
    blocked(&cli, CHECK, ".troupe/roles/rd.md")?;
    fs::remove_file(&rd)?;
    symlink(dot.join("project.json"), &rd)?;
    blocked(&cli, CHECK, "Invalid .troupe")?;
    symlink(&dot, core.root().join("link"))?;
    blocked(
        &cli,
        &["project", "check-config", "link/"],
        "real .troupe directory",
    )?;
    Ok(())
}

#[test]
fn role_cannot_export_or_check_a_project() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    role_repo(&core, &[])?;
    let (_server, mut client) = control(&core);
    let panes = start_role(&core, &mut client, "codex", "role:rd", json!([]));
    let cli = ManagerCli::new(&core, &core, &json!({"managerShortId":panes[0]["shortId"]}))?;
    blocked(&cli, INIT, "Manager Session")?;
    blocked(&cli, CHECK, "Manager Session")?;
    Ok(())
}
