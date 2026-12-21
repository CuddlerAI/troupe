mod support;

use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use support::{Client, Process, command, start_command};
use tempfile::TempDir;

fn git(cwd: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(key);
        }
    }
    let output = cmd
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Troupe",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

struct Repo {
    work: PathBuf,
    remote: PathBuf,
}

impl Repo {
    fn new(root: &Path, overrides: &str) -> Self {
        let work = root.join("author");
        let remote = root.join("remote.git");
        git(root, &["init", "--bare", "-b", "main", "remote.git"]);
        git(root, &["init", "-b", "main", "author"]);
        git(
            &work,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        let repo = Self { work, remote };
        repo.write(
            "troupe-org.json",
            r#"{"schemaVersion":1,"orgName":"Workshop","description":"Internal templates"}"#,
        );
        repo.write(
            "roles/reader.md",
            "---\n{\"slug\":\"reader\",\"name\":\"Reader\"}\n---\nRead carefully.\n",
        );
        repo.write(
            "teams/design.json",
            &json!({
                "schemaVersion": 1,
                "slug": "design",
                "name": "Design",
                "roles": [{
                    "roleSlug": "reader",
                    "count": 1,
                    "modelPreferences": [{"cli": "codex", "model": "default"}],
                    "overrides": overrides,
                    "skills": [{"sourceUrl":"ssh://git@example.org/skills","skill":"review"}]
                }],
                "docs": []
            })
            .to_string(),
        );
        repo.write(
            "skills/review/SKILL.md",
            "---\nname: review\ndescription: fixture skill\n---\nReview carefully.\n",
        );
        repo
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.work.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn push(&self) {
        git(&self.work, &["add", "-A"]);
        git(&self.work, &["commit", "-m", "templates"]);
        git(&self.work, &["push", "origin", "HEAD"]);
    }

    fn config(&self) -> Value {
        json!({"name":"Shared","source":{"kind":"git","url":self.remote}})
    }
}

fn control(root: &Path) -> (Process, Client) {
    fs::write(
        root.join(".gitconfig"),
        format!(
            "[url \"{}\"]\n\tinsteadOf = ssh://git@example.org/skills\n",
            root.join("remote.git").display()
        ),
    )
    .unwrap();
    let mut cmd = command(root);
    cmd.env("HOME", root)
        .env("GIT_DIR", root.join("unused-outer.git"))
        .env("TROUPE_ORG_REGISTRY_CHECK_SECS", "600");
    let server = start_command(root, &mut cmd);
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    (server, client)
}

fn ok(client: &mut Client, method: &str, input: Value) -> Value {
    client.call(method, input, Duration::from_secs(30))
}

fn error(client: &mut Client, method: &str, input: Value) -> Value {
    client.send(method, input);
    client.receive_with_timeout(Duration::from_secs(30))["error"].clone()
}

fn profile(client: &mut Client) -> Value {
    ok(
        client,
        "cliProfile.create",
        json!({"name":"Codex","cli":"codex","model":"test","flags":[]}),
    )
}

fn import_input(registry: &Value, profile: &Value) -> Value {
    json!({
        "registryId": registry["id"],
        "teamSlug": "design",
        "roleResolutions": [],
        "modelBindings": [{"roleSlug":"reader","cliOrder":[profile["id"]]}],
        "skillBindings": []
    })
}

fn project_input(name: &str) -> Value {
    json!({
        "name": name,
        "repository": "repo",
        "integrationBranch": "main",
        "hostingUrl": "https://example.invalid/repo",
        "worktreeRoot": "/work",
        "repositories": [{"machineId":"machine:one","path":"/repo"}],
        "primaryMachineId": "machine:one",
        "rules": "",
        "prepareCommand": null,
        "cleanupCommand": null
    })
}

#[test]
fn on_demand_role_round_trips_through_the_organization_registry() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    let file = "teams/design.json";
    let mut template: Value =
        serde_json::from_slice(&fs::read(repo.work.join(file)).unwrap()).unwrap();
    template["roles"][0]["count"] = json!(0);
    repo.write(file, &template.to_string());
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let imported = ok(
        &mut client,
        "orgRegistry.importTeam",
        import_input(&registry, &profile),
    );
    assert_eq!(imported["team"]["config"]["roles"][0]["count"], 0);
    let published = ok(
        &mut client,
        "orgRegistry.publishTeam",
        json!({
            "registryId":registry["id"], "teamId":imported["team"]["id"], "teamSlug":"exported",
            "branchName":"troupe/share-exported","pathReplacements":{},"allowRemainingPaths":false
        }),
    );
    let encoded = git(
        &repo.remote,
        &[
            "show",
            &format!(
                "{}:teams/exported.json",
                published["branch"].as_str().unwrap()
            ),
        ],
    );
    assert_eq!(
        serde_json::from_str::<Value>(&encoded).unwrap()["roles"][0]["count"],
        0
    );
}

#[test]
fn imports_team_with_auto_matched_skill_and_delete_keeps_local_entities() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let pack = ok(
        &mut client,
        "skillPack.create",
        json!({
            "name":"Local Skills",
            "source":{"kind":"git","url":"ssh://git@example.org/skills"},
            "lockedCommit":null,
            "enabledSkills":["review"]
        }),
    );
    assert_eq!(pack["skills"][0]["name"], "review");
    assert_eq!(pack["skills"][0]["enabled"], true);
    assert_eq!(pack["skills"][0]["conflict"], Value::Null);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let local = ok(
        &mut client,
        "role.create",
        json!({"name":"Reader","instructions":"Local"}),
    );
    let skipped = ok(&mut client, "orgRegistry.importTeam", {
        let mut input = import_input(&registry, &profile);
        input["roleResolutions"] = json!([{
            "kind":"reuseExisting",
            "roleSlug":"reader",
            "roleId":local["id"]
        }]);
        input["skillBindings"] = json!([{
            "roleSlug":"reader",
            "sourceUrl":"ssh://git@example.org/skills",
            "skill":"review",
            "packId":null
        }]);
        input
    });
    assert_eq!(skipped["missingSkills"].as_array().unwrap().len(), 1);
    assert!(
        skipped["team"]["config"]["roles"][0]["skills"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let conflict = error(
        &mut client,
        "orgRegistry.importTeam",
        import_input(&registry, &profile),
    );
    assert_eq!(conflict["code"], 1004);
    let mut resolved = import_input(&registry, &profile);
    resolved["roleResolutions"] =
        json!([{"kind":"reuseExisting","roleSlug":"reader","roleId":local["id"]}]);
    let imported = ok(&mut client, "orgRegistry.importTeam", resolved);
    assert_eq!(imported["team"]["config"]["name"], "Design");
    assert!(imported["missingSkills"].as_array().unwrap().is_empty());
    assert_eq!(
        imported["team"]["config"]["roles"][0]["skills"][0]["packId"],
        pack["id"]
    );
    let explicit = ok(&mut client, "orgRegistry.importTeam", {
        let mut input = import_input(&registry, &profile);
        input["roleResolutions"] = json!([{
            "kind":"reuseExisting",
            "roleSlug":"reader",
            "roleId":local["id"]
        }]);
        input["skillBindings"] = json!([{
            "roleSlug":"reader",
            "sourceUrl":"ssh://git@example.org/skills",
            "skill":"review",
            "packId":pack["id"]
        }]);
        input
    });
    assert_eq!(explicit["missingSkills"].as_array().unwrap().len(), 0);
    assert_eq!(
        explicit["team"]["config"]["roles"][0]["skills"][0]["packId"],
        pack["id"]
    );
    let team_id = imported["team"]["id"].clone();
    let role_id = local["id"].clone();
    let project = ok(&mut client, "project.create", project_input("Project"));
    let mut project_import = import_input(&registry, &profile);
    project_import["targetTeamName"] = json!("Project Design");
    project_import["projectId"] = project["id"].clone();
    project_import["roleResolutions"] =
        json!([{"kind":"reuseExisting","roleSlug":"reader","roleId":local["id"]}]);
    let project_team = ok(&mut client, "orgRegistry.importTeam", project_import);
    assert_eq!(project_team["team"]["projectId"], project["id"]);
    ok(
        &mut client,
        "orgRegistry.delete",
        json!({"id":registry["id"]}),
    );
    assert_eq!(
        ok(&mut client, "team.get", json!({"id":team_id}))["id"],
        team_id
    );
    assert_eq!(
        ok(&mut client, "role.get", json!({"id":role_id}))["id"],
        role_id
    );
}

#[test]
fn imports_missing_skills_without_a_local_skill_pack() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let local = ok(
        &mut client,
        "role.create",
        json!({"name":"Reader","instructions":"Local"}),
    );
    let mut input = import_input(&registry, &profile);
    input["roleResolutions"] = json!([{
        "kind":"reuseExisting",
        "roleSlug":"reader",
        "roleId":local["id"]
    }]);
    let imported = ok(&mut client, "orgRegistry.importTeam", input);
    assert_eq!(imported["missingSkills"].as_array().unwrap().len(), 1);
    assert!(
        imported["team"]["config"]["roles"][0]["skills"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn disabled_and_conflicting_skill_packs_are_missing_and_cannot_be_bound() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.push();
    let (server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let disabled = ok(
        &mut client,
        "skillPack.create",
        json!({
            "name":"Disabled Skills",
            "source":{"kind":"git","url":"ssh://git@example.org/skills"},
            "lockedCommit":null,
            "enabledSkills":[]
        }),
    );
    assert_eq!(disabled["skills"][0]["enabled"], false);
    let conflicting = ok(
        &mut client,
        "skillPack.create",
        json!({
            "name":"Conflicting Skills",
            "source":{"kind":"git","url":"ssh://git@example.org/skills"},
            "lockedCommit":null,
            "enabledSkills":[]
        }),
    );
    drop(client);
    drop(server);
    repo.write(
        "skills/duplicate/SKILL.md",
        "---\nname: review\ndescription: duplicate fixture skill\n---\nDuplicate.\n",
    );
    repo.push();
    let commit = git(&repo.work, &["rev-parse", "HEAD"]);
    let pack_path = fs::read_dir(temp.path().join("config/skill-packs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            fs::read_to_string(path)
                .unwrap()
                .contains(conflicting["id"].as_str().unwrap())
        })
        .unwrap();
    let mut config: Value = serde_json::from_str(&fs::read_to_string(&pack_path).unwrap()).unwrap();
    config["config"]["lockedCommit"] = json!(commit);
    config["config"]["enabledSkills"] = json!(["review"]);
    fs::write(&pack_path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();
    let skills = json!([
        {"name":"review","path":"skills/review","revision":commit},
        {"name":"review","path":"skills/duplicate","revision":commit}
    ]);
    let db = Connection::open(temp.path().join("state.sqlite3")).unwrap();
    db.execute(
        "INSERT OR REPLACE INTO skill_pack_revisions(pack,revision,skills) VALUES(?,?,?)",
        (
            conflicting["id"].as_str().unwrap(),
            config["config"]["lockedCommit"].as_str().unwrap(),
            skills.to_string(),
        ),
    )
    .unwrap();
    drop(db);
    let (_server, mut client) = control(temp.path());
    let conflicting = ok(
        &mut client,
        "skillPack.get",
        json!({"id":conflicting["id"]}),
    );
    assert!(
        conflicting["skills"]
            .as_array()
            .unwrap()
            .iter()
            .all(|skill| skill["conflict"] != Value::Null)
    );
    let local = ok(
        &mut client,
        "role.create",
        json!({"name":"Reader","instructions":"Local"}),
    );
    let mut input = import_input(&registry, &profile);
    input["roleResolutions"] = json!([{
        "kind":"reuseExisting",
        "roleSlug":"reader",
        "roleId":local["id"]
    }]);
    let imported = ok(&mut client, "orgRegistry.importTeam", input.clone());
    assert_eq!(imported["missingSkills"].as_array().unwrap().len(), 1);
    assert!(
        imported["team"]["config"]["roles"][0]["skills"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    input["skillBindings"] = json!([{
        "roleSlug":"reader",
        "sourceUrl":"ssh://git@example.org/skills",
        "skill":"review",
        "packId":disabled["id"]
    }]);
    let failure = error(&mut client, "orgRegistry.importTeam", input);
    assert_eq!(failure["code"], -32602);
}

#[test]
fn import_uses_the_locked_bare_repo_when_the_cached_revision_is_missing() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.push();
    let (server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let locked = registry["config"]["lockedCommit"]
        .as_str()
        .unwrap()
        .to_owned();
    let registry_id = registry["id"].as_str().unwrap().to_owned();
    drop(client);
    drop(server);
    let db = Connection::open(temp.path().join("state.sqlite3")).unwrap();
    db.execute(
        "DELETE FROM org_registry_revisions WHERE registry=? AND revision=?",
        (&registry_id, &locked),
    )
    .unwrap();
    drop(db);
    let (_server, mut client) = control(temp.path());
    let imported = ok(
        &mut client,
        "orgRegistry.importTeam",
        import_input(&registry, &profile),
    );
    assert_eq!(imported["team"]["config"]["name"], "Design");
    let db = Connection::open(temp.path().join("state.sqlite3")).unwrap();
    let cached: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM org_registry_revisions WHERE registry=? AND revision=?",
            (&registry_id, &locked),
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(cached, 1);
}

#[test]
fn create_copy_and_model_validation_are_explicit() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let source = temp.path().join("linked-reader.md");
    fs::write(&source, "Local\n").unwrap();
    let local = ok(
        &mut client,
        "config.import",
        json!({
            "source":{"path":source},
            "target":{"kind":"role","name":"Reader"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    let mut missing_models = import_input(&registry, &profile);
    missing_models["roleResolutions"] = json!([{
        "kind":"reuseExisting",
        "roleSlug":"reader",
        "roleId":local["id"]
    }]);
    missing_models["modelBindings"] = json!([]);
    assert_eq!(
        error(&mut client, "orgRegistry.importTeam", missing_models)["code"],
        -32602
    );
    let mut too_many_models = import_input(&registry, &profile);
    too_many_models["roleResolutions"] = json!([{
        "kind":"reuseExisting",
        "roleSlug":"reader",
        "roleId":local["id"]
    }]);
    too_many_models["modelBindings"][0]["cliOrder"] = json!([
        profile["id"],
        profile["id"],
        profile["id"],
        profile["id"],
        profile["id"],
        profile["id"]
    ]);
    assert_eq!(
        error(&mut client, "orgRegistry.importTeam", too_many_models)["code"],
        -32602
    );
    let mut empty_order = import_input(&registry, &profile);
    empty_order["roleResolutions"] = json!([{
        "kind":"reuseExisting",
        "roleSlug":"reader",
        "roleId":local["id"]
    }]);
    empty_order["modelBindings"][0]["cliOrder"] = json!([]);
    assert_eq!(
        error(&mut client, "orgRegistry.importTeam", empty_order)["code"],
        -32602
    );
    let mut empty_name = import_input(&registry, &profile);
    empty_name["targetTeamName"] = json!(" ");
    assert_eq!(
        error(&mut client, "orgRegistry.importTeam", empty_name)["code"],
        -32602
    );
    let mut input = import_input(&registry, &profile);
    input["roleResolutions"] =
        json!([{"kind":"createCopy","roleSlug":"reader","newName":"Reader"}]);
    let duplicate = error(&mut client, "orgRegistry.importTeam", input.clone());
    assert_eq!(duplicate["code"], 1004);
    input["roleResolutions"] =
        json!([{"kind":"createCopy","roleSlug":"reader","newName":"Reader Copy"}]);
    let imported = ok(&mut client, "orgRegistry.importTeam", input);
    assert_ne!(
        imported["team"]["config"]["roles"][0]["roleId"],
        local["id"]
    );
    let overwritten = ok(
        &mut client,
        "orgRegistry.importTeam",
        json!({
            "registryId": registry["id"],
            "teamSlug": "design",
            "targetTeamName": "Overwrite",
            "roleResolutions": [{"kind":"overwriteExisting","roleSlug":"reader","roleId":local["id"]}],
            "modelBindings": [{"roleSlug":"reader","cliOrder":[profile["id"]]}],
            "skillBindings": []
        }),
    );
    assert_eq!(overwritten["updatedRoles"][0]["id"], local["id"]);
    assert_eq!(
        ok(&mut client, "role.get", json!({"id":local["id"]}))["config"]["instructions"],
        "Read carefully.\n"
    );
    let invalid = error(
        &mut client,
        "orgRegistry.importTeam",
        json!({
            "registryId": registry["id"],
            "teamSlug": "design",
            "roleResolutions": [{"kind":"reuseExisting","roleSlug":"reader","roleId":local["id"]}],
            "modelBindings": [{"roleSlug":"reader","cliOrder":["cli-profile:missing"]}],
            "skillBindings": []
        }),
    );
    assert_eq!(invalid["code"], -32004);
}

#[test]
fn rule_loosened_import_rolls_back_role_and_team_files() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "## Allowed actions\n- Publish");
    repo.write(
        "roles/reader.md",
        "---\n{\"slug\":\"reader\",\"name\":\"Reader\"}\n---\n## Prohibited actions\n- Publish\n",
    );
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let before_roles = fs::read_dir(temp.path().join("config/roles"))
        .unwrap()
        .count();
    let before_teams = fs::read_dir(temp.path().join("config/teams"))
        .unwrap()
        .count();
    let failure = error(
        &mut client,
        "orgRegistry.importTeam",
        import_input(&registry, &profile),
    );
    assert_eq!(failure["code"], 1001);
    assert_eq!(
        fs::read_dir(temp.path().join("config/roles"))
            .unwrap()
            .count(),
        before_roles
    );
    assert_eq!(
        fs::read_dir(temp.path().join("config/teams"))
            .unwrap()
            .count(),
        before_teams
    );
}

#[test]
fn write_failure_rolls_back_prior_role_file() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let roles = temp.path().join("config/roles");
    let teams = temp.path().join("config/teams");
    let before_roles = fs::read_dir(&roles).unwrap().count();
    let before_teams = fs::read_dir(&teams).unwrap().count();
    fs::set_permissions(&teams, fs::Permissions::from_mode(0o500)).unwrap();
    let failure = error(
        &mut client,
        "orgRegistry.importTeam",
        import_input(&registry, &profile),
    );
    fs::set_permissions(&teams, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(failure["code"], -32603);
    assert_eq!(fs::read_dir(&roles).unwrap().count(), before_roles);
    assert_eq!(fs::read_dir(&teams).unwrap().count(), before_teams);
}

#[test]
fn overwrite_rejects_rule_loosening_in_an_existing_project_team() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.write(
        "roles/reader.md",
        "---\n{\"slug\":\"reader\",\"name\":\"Reader\"}\n---\n## Prohibited actions\n- Publish\n",
    );
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let local = ok(
        &mut client,
        "role.create",
        json!({"name":"Reader","instructions":"Local"}),
    );
    let mut project_update = project_input("Project");
    project_update["rules"] = json!("## Allowed actions\n- Publish\n");
    let project = ok(&mut client, "project.create", project_update);
    ok(
        &mut client,
        "team.create",
        json!({
            "projectId": project["id"],
            "config":{"name":"Existing","roles":[{"roleId":local["id"],"count":1,"cliOrder":[profile["id"]],"overrides":"","skills":[]}]}
        }),
    );
    let before_roles = fs::read_dir(temp.path().join("config/roles"))
        .unwrap()
        .count();
    let before_teams = fs::read_dir(temp.path().join("config/teams"))
        .unwrap()
        .count();
    let mut input = import_input(&registry, &profile);
    input["roleResolutions"] =
        json!([{"kind":"overwriteExisting","roleSlug":"reader","roleId":local["id"]}]);
    let failure = error(&mut client, "orgRegistry.importTeam", input);
    assert_eq!(failure["code"], 1001);
    assert_eq!(
        fs::read_dir(temp.path().join("config/roles"))
            .unwrap()
            .count(),
        before_roles
    );
    assert_eq!(
        fs::read_dir(temp.path().join("config/teams"))
            .unwrap()
            .count(),
        before_teams
    );
    assert_eq!(
        ok(&mut client, "role.get", json!({"id":local["id"]}))["config"]["instructions"],
        "Local"
    );
}

#[test]
fn overwrite_global_team_ignores_unrelated_project_rules() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.write(
        "roles/reader.md",
        "---\n{\"slug\":\"reader\",\"name\":\"Reader\"}\n---\n## Prohibited actions\n- Publish\n## Workflow\n- Open a PR\n",
    );
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let project = ok(&mut client, "project.create", {
        let mut input = project_input("Unrelated");
        input["rules"] = json!("## Allowed actions\n- Publish\n");
        input
    });
    let local = ok(
        &mut client,
        "role.create",
        json!({"name":"Reader","instructions":"## Prohibited actions\n- Publish\n"}),
    );
    ok(
        &mut client,
        "team.create",
        json!({
            "projectId":null,
            "config":{"name":"Global","roles":[{"roleId":local["id"],"count":1,"cliOrder":[profile["id"]],"overrides":"- Run tests\n","skills":[]}]}
        }),
    );
    let mut input = import_input(&registry, &profile);
    input["roleResolutions"] = json!([{
        "kind":"overwriteExisting",
        "roleSlug":"reader",
        "roleId":local["id"]
    }]);
    let imported = ok(&mut client, "orgRegistry.importTeam", input);
    assert_eq!(imported["updatedRoles"][0]["id"], local["id"]);
    assert_eq!(project["config"]["name"], "Unrelated");
}

#[test]
fn overwrite_global_team_rejects_manager_selected_project_rules() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.write(
        "roles/reader.md",
        "---\n{\"slug\":\"reader\",\"name\":\"Reader\"}\n---\n## Prohibited actions\n- Publish\n",
    );
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let mut project_config = project_input("Selected");
    project_config["rules"] = json!("## Allowed actions\n- Publish\n");
    let project = ok(&mut client, "project.create", project_config);
    let local = ok(
        &mut client,
        "role.create",
        json!({"name":"Reader","instructions":"Local"}),
    );
    let global_team = ok(
        &mut client,
        "team.create",
        json!({
            "projectId":null,
            "config":{"name":"Global","roles":[{"roleId":local["id"],"count":1,"cliOrder":[profile["id"]],"overrides":"","skills":[]}]}
        }),
    );
    ok(
        &mut client,
        "manager.create",
        json!({
            "projectId":project["id"],
            "config":{"name":"Manager","scope":"","defaultTeamId":global_team["id"],"cliOrder":[profile["id"]],"handbook":""}
        }),
    );
    let mut input = import_input(&registry, &profile);
    input["roleResolutions"] = json!([{
        "kind":"overwriteExisting",
        "roleSlug":"reader",
        "roleId":local["id"]
    }]);
    let failure = error(&mut client, "orgRegistry.importTeam", input);
    assert_eq!(failure["code"], 1001);
    assert_eq!(failure["data"]["rule"], "Publish");
    assert_eq!(
        ok(&mut client, "role.get", json!({"id":local["id"]}))["config"]["instructions"],
        "Local"
    );
}

#[test]
fn overwrite_rejects_existing_team_override_that_allows_the_new_role_rule() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.write(
        "roles/reader.md",
        "---\n{\"slug\":\"reader\",\"name\":\"Reader\"}\n---\n## Prohibited actions\n- Publish\n",
    );
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let local = ok(
        &mut client,
        "role.create",
        json!({"name":"Reader","instructions":"Local"}),
    );
    ok(
        &mut client,
        "team.create",
        json!({
            "projectId":null,
            "config":{"name":"Existing","roles":[{"roleId":local["id"],"count":1,"cliOrder":[profile["id"]],"overrides":"## Allowed actions\n- Publish\n","skills":[]}]}
        }),
    );
    let before_roles = fs::read_dir(temp.path().join("config/roles"))
        .unwrap()
        .count();
    let before_teams = fs::read_dir(temp.path().join("config/teams"))
        .unwrap()
        .count();
    let mut input = import_input(&registry, &profile);
    input["roleResolutions"] = json!([{
        "kind":"overwriteExisting",
        "roleSlug":"reader",
        "roleId":local["id"]
    }]);
    let failure = error(&mut client, "orgRegistry.importTeam", input);
    assert_eq!(failure["code"], 1001);
    assert_eq!(failure["data"]["rule"], "Publish");
    assert_eq!(
        fs::read_dir(temp.path().join("config/roles"))
            .unwrap()
            .count(),
        before_roles
    );
    assert_eq!(
        fs::read_dir(temp.path().join("config/teams"))
            .unwrap()
            .count(),
        before_teams
    );
    assert_eq!(
        ok(&mut client, "role.get", json!({"id":local["id"]}))["config"]["instructions"],
        "Local"
    );
}

#[test]
fn overwrite_rejects_a_replaced_import_link() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let local = ok(
        &mut client,
        "role.create",
        json!({"name":"Reader","instructions":"Local"}),
    );
    let role_path = fs::read_dir(temp.path().join("config/roles"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            fs::read_to_string(path)
                .unwrap()
                .contains(local["id"].as_str().unwrap())
        })
        .unwrap();
    let source = temp.path().join("linked-role.md");
    fs::write(&source, "replacement").unwrap();
    fs::write(
        temp.path().join("config/.import-links.json"),
        json!({local["id"].as_str().unwrap(): {
            "originalPath": source,
            "targetPath": role_path
        }})
        .to_string(),
    )
    .unwrap();
    fs::write(temp.path().join("config/.import-links-state"), "").unwrap();
    let mut input = import_input(&registry, &profile);
    input["roleResolutions"] =
        json!([{"kind":"overwriteExisting","roleSlug":"reader","roleId":local["id"]}]);
    let failure = error(&mut client, "orgRegistry.importTeam", input);
    assert_eq!(failure["code"], -32602);
    assert_eq!(
        ok(&mut client, "role.get", json!({"id":local["id"]}))["config"]["name"],
        "Reader"
    );
}

#[test]
fn overwrite_rejects_when_import_link_index_is_corrupt() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path(), "");
    repo.push();
    let (_server, mut client) = control(temp.path());
    let profile = profile(&mut client);
    let registry = ok(&mut client, "orgRegistry.create", repo.config());
    let source = temp.path().join("linked-reader.md");
    fs::write(&source, "Local\n").unwrap();
    let local = ok(
        &mut client,
        "config.import",
        json!({
            "source":{"path":source},
            "target":{"kind":"role","name":"Reader"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    fs::write(temp.path().join("config/.import-links.json"), b"not-json").unwrap();
    fs::write(temp.path().join("config/.import-links-state"), b"").unwrap();
    let mut input = import_input(&registry, &profile);
    input["roleResolutions"] = json!([{
        "kind":"overwriteExisting",
        "roleSlug":"reader",
        "roleId":local["id"]
    }]);
    let failure = error(&mut client, "orgRegistry.importTeam", input);
    assert_eq!(failure["code"], -32602);
    assert!(
        failure["message"]
            .as_str()
            .unwrap()
            .contains(".import-links.json")
    );
    assert_eq!(
        ok(&mut client, "role.get", json!({"id":local["id"]}))["sourceLink"],
        Value::Null
    );
    assert_eq!(
        ok(&mut client, "role.get", json!({"id":local["id"]}))["config"]["instructions"],
        "Local\n"
    );
}
