use super::*;

const MANIFEST: &str = r#"{"schemaVersion":1,"roles":[{"role":"rd","writesCode":true}]}"#;

fn project(c: &mut Client, primary: &HcSession) -> Value {
    let id = core_id(primary);
    call(
        c,
        "project.create",
        json!({
            "name":"Status","repository":"repo","integrationBranch":"integration",
            "primaryMachineId":id,"repositories":[{"machineId":id,"path":primary.root().join("repo")}]
        }),
    )
}

fn check(c: &mut Client, project: &Value, state: &str, count: u32) {
    assert_eq!(
        call(
            c,
            "project.repoConfigStatus",
            json!({"projectId":project["id"]})
        ),
        json!({"state":state,"changedFiles":count})
    );
}

fn commit_config(root: &Path) {
    git(root, &["add", ".troupe"]);
    git(
        root,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-m",
            "Remote configuration",
        ],
    );
}

#[test]
fn unset_integration_branch_uses_the_primary_branch_and_rejects_detached_head() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    git(core.root(), &["clone", "--bare", "repo", "upstream"]);
    git(&repo, &["remote", "add", "origin", "../upstream"]);
    let (_server, mut c) = control(&core);
    let id = core_id(&core);
    let project = call(
        &mut c,
        "project.create",
        json!({
            "name":"New","repository":"repo",
            "primaryMachineId":id,"repositories":[{"machineId":id,"path":repo}]
        }),
    );
    check(&mut c, &project, "missing", 0);
    git(&repo, &["switch", "--detach"]);
    check(&mut c, &project, "unavailable", 0);
    Ok(())
}

#[test]
fn fresh_integration_comparison_preserves_primary_checkout_and_index() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let repo = role_repo(&core, &[])?;
    git(core.root(), &["clone", "repo", "upstream"]);
    let upstream = core.root().join("upstream");
    git(&repo, &["remote", "add", "origin", "../upstream"]);
    git(&repo, &["switch", "-c", "other"]);
    let (_server, mut c) = control(&core);
    let project = project(&mut c, &core);
    check(&mut c, &project, "missing", 0);

    for root in [&repo, &upstream] {
        fs::create_dir_all(root.join(".troupe/roles"))?;
        fs::write(root.join(".troupe/project.json"), MANIFEST)?;
        fs::write(root.join(".troupe/roles/rd.md"), "Role\n")?;
        fs::write(root.join(".troupe/rules.md"), "Rules")?;
    }
    fs::write(repo.join(".troupe/roles/unmanaged.md"), "Unlisted")?;
    fs::write(repo.join(".troupe/notes.txt"), "Private")?;
    check(&mut c, &project, "changed", 3);
    commit_config(&upstream);
    check(&mut c, &project, "same", 0);

    git(&repo, &["add", ".troupe/roles/rd.md"]);
    fs::write(repo.join(".troupe/roles/rd.md"), "Role")?;
    fs::write(repo.join(".troupe/manager.md"), "")?;
    fs::remove_file(repo.join(".troupe/rules.md"))?;
    let index = fs::read(repo.join(".git/index"))?;
    check(&mut c, &project, "changed", 3);
    assert_eq!(git(&repo, &["branch", "--show-current"]).trim(), "other");
    assert_eq!(fs::read(repo.join(".git/index"))?, index);
    assert_eq!(
        fs::read_to_string(repo.join(".troupe/roles/rd.md"))?,
        "Role"
    );
    assert_eq!(
        call(&mut c, "project.get", json!({"id":project["id"]}))["repoConfigMode"],
        "local"
    );

    fs::write(repo.join(".troupe/project.json"), "{")?;
    check(&mut c, &project, "invalid", 0);
    fs::rename(repo.join(".troupe"), core.root().join("saved"))?;
    check(&mut c, &project, "available", 0);
    std::os::unix::fs::symlink("rules.md", upstream.join(".troupe/manager.md"))?;
    commit_config(&upstream);
    check(&mut c, &project, "invalid", 0);
    fs::rename(&upstream, core.root().join("offline"))?;
    check(&mut c, &project, "unavailable", 0);
    Ok(())
}

#[test]
fn bound_project_compares_files_on_its_remote_primary_machine() -> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    install(&local)?;
    install(&primary)?;
    let _route = local.add_remote("primary", &primary)?;
    let repo = role_repo(&primary, &[(".troupe/project.json", MANIFEST)])?;
    git(primary.root(), &["clone", "--bare", "repo", "upstream"]);
    git(&repo, &["remote", "add", "origin", "../upstream"]);
    let (_server, mut c) = control(&local);
    let project = project(&mut c, &primary);
    assert_eq!(project["repoConfigMode"], "repo");
    check(&mut c, &project, "same", 0);
    fs::write(repo.join(".troupe/manager.md"), "Run /home/alice/dev/tool")?;
    check(&mut c, &project, "changed", 1);
    fs::write(repo.join(".troupe/manager.md"), "Authorization: Bearer")?;
    check(&mut c, &project, "invalid", 0);
    Ok(())
}
