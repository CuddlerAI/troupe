mod support;

use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use support::{Client, command, start, start_command};
use tempfile::TempDir;

#[path = "support/git.rs"]
mod git_fixture;
use git_fixture::git;

struct Repo {
    work: PathBuf,
    remote: PathBuf,
}

impl Repo {
    fn new(root: &Path) -> Self {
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
            r#"{"schemaVersion":1,"orgName":"Workshop"}"#,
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
                    "overrides": "",
                    "skills": []
                }],
                "docs": []
            })
            .to_string(),
        );
        repo.write("README.md", "fixture");
        git(&repo.work, &["add", "-A"]);
        git(&repo.work, &["commit", "-m", "fixture"]);
        git(&repo.work, &["push", "origin", "HEAD"]);
        repo
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.work.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

fn call(client: &mut Client, method: &str, input: Value) -> Value {
    client.call(method, input, Duration::from_secs(30))
}

fn ref_exists(repo: &Path, reference: &str) -> bool {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(key);
        }
    }
    command
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["show-ref", "--verify", reference])
        .output()
        .unwrap()
        .status
        .success()
}

fn setup(root: &Path, instructions: &str) -> (support::Process, Client, Repo, Value, Value) {
    setup_with_branch(root, instructions, None)
}

fn setup_with_branch(
    root: &Path,
    instructions: &str,
    branch: Option<&str>,
) -> (support::Process, Client, Repo, Value, Value) {
    let repo = Repo::new(root);
    if let Some(branch) = branch {
        git(&repo.work, &["branch", branch]);
        git(
            &repo.work,
            &["push", "origin", &format!("HEAD:refs/heads/{branch}")],
        );
    }
    let control = start(root);
    let mut client = Client::connect(root);
    client.handshake("publisher", None);
    let pack_path = root.join("config/skill-packs/local.json");
    fs::write(
        pack_path,
        serde_json::to_vec(&json!({
            "id": "skill-pack:local",
            "config": {
                "name": "Local directory skills",
                "source": {"kind": "directory", "path": "/Users/private/skills"},
                "lockedCommit": null,
                "enabledSkills": ["private"]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let role = call(
        &mut client,
        "role.create",
        json!({"name":"Publisher","instructions":instructions}),
    );
    let profile = call(
        &mut client,
        "cliProfile.create",
        json!({"name":"Codex","cli":"codex","model":"default","flags":["--private-flag"],"machineId":"machine:private"}),
    );
    let team = call(
        &mut client,
        "team.create",
        json!({"config":{"name":"Local Publish","roles":[{
            "roleId":role["id"],"count":1,"cliOrder":[profile["id"],profile["id"]],"overrides":"/Users/private/override",
            "skills":[{"packId":"skill-pack:local","skill":"private"}]
        }]}}),
    );
    let mut source = json!({"kind":"git","url":repo.remote});
    if let Some(branch) = branch {
        source["branch"] = json!(branch);
    }
    let registry = call(
        &mut client,
        "orgRegistry.create",
        json!({"name":"Fixture","source":source}),
    );
    (control, client, repo, team, registry)
}

#[test]
fn preview_publish_projects_preferences_and_blocks_secrets_without_leaking_them() {
    let temp = TempDir::new().unwrap();
    let secret = "ghp_fixture_secret_value";
    let (_control, mut client, _repo, team, registry) = setup(
        temp.path(),
        &format!(
            "Use {secret} and /Users/private/project\nC:\\Users\\private\\workspace\ngho_fixture glpat-fixture sk-fixture AIzaFixture xoxb-fixture AKIAFIXTURE ASIAFIXTURE\n-----BEGIN RSA PRIVATE KEY-----\nAuthorization: Bearer fixture-auth\nhttps://user:password@example.invalid/path\nAPI_TOKEN=fixture-secret-value"
        ),
    );
    let preview = call(
        &mut client,
        "orgRegistry.previewPublish",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "description": "portable",
            "pathReplacements": {}
        }),
    );
    let portable = &preview["portable"];
    let encoded = portable.to_string();
    assert!(!encoded.contains(team["id"].as_str().unwrap()));
    assert!(!encoded.contains("skill-pack:local"));
    assert!(!encoded.contains("--private-flag"));
    assert!(!encoded.contains("machine:private"));
    assert_eq!(portable["roles"][0]["skills"], json!([]));
    assert_eq!(
        portable["roles"][0]["modelPreferences"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        preview["droppedLocalSkills"],
        json!(["Local directory skills"])
    );
    let findings = preview["credentialFindings"].as_array().unwrap();
    assert!(
        findings
            .iter()
            .any(|finding| finding["kind"] == "privateKey")
    );
    assert!(
        findings
            .iter()
            .any(|finding| finding["kind"] == "authorizationHeader")
    );
    assert!(
        findings
            .iter()
            .any(|finding| finding["kind"] == "urlCredential")
    );
    assert!(
        findings
            .iter()
            .any(|finding| finding["kind"] == "sensitiveAssignment")
    );
    assert!(findings.len() >= 10);
    assert!(preview["absolutePathFindings"].as_array().unwrap().len() >= 2);
    assert!(
        preview["absolutePathFindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding["summary"] == "C:\\Users\\private\\workspace")
    );
    assert!(!preview.to_string().contains(secret));
}

#[test]
fn preview_publish_rejects_quoted_and_commented_credentials_without_common_word_false_positives() {
    let temp = TempDir::new().unwrap();
    let quoted = "quoted_secret_value";
    let commented = "comment_secret_value";
    let private_key = "private_key_value_123";
    let api_key = "api_key_value_123";
    let path_secret = "ghp_path_secret_value";
    let aws_key = "AKIAIOSFODNN7EXAMPLE";
    let aws_path_key = "ASIAIOSFODNN7EXAMPLE";
    let (_control, mut client, _repo, team, registry) = setup(
        temp.path(),
        &format!(
            "task-description disk-space ask-user ASIA-EAST\nKeep your secret: everything stays local.\nNote on password: configure ssh-agent locally.\nRegarding token: remember to rotate keys.\n\"API_TOKEN\": \"{quoted}\"\nAPI_TOKEN={commented} # example\nSSH_PRIVATE_KEY={private_key}\nAPI_KEY={api_key}\n\"secret\": \"quoted_secret_value\"\n({aws_key})\n/Users/me/{path_secret}/repo\n/Users/me/{aws_path_key}/repo"
        ),
    );
    let preview = call(
        &mut client,
        "orgRegistry.previewPublish",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "pathReplacements": {}
        }),
    );
    let findings = preview["credentialFindings"].as_array().unwrap();
    assert_eq!(
        findings
            .iter()
            .filter(|finding| finding["kind"] == "sensitiveAssignment")
            .count(),
        5
    );
    assert!(!preview.to_string().contains(quoted));
    assert!(!preview.to_string().contains(commented));
    assert!(!preview.to_string().contains(private_key));
    assert!(!preview.to_string().contains(api_key));
    assert!(!preview.to_string().contains(path_secret));
    assert!(!preview.to_string().contains(aws_key));
    assert!(!preview.to_string().contains(aws_path_key));
    assert!(findings.iter().any(|finding| {
        finding["kind"] == "credential" && finding["summary"] == "AKIA****...****"
    }));
    assert!(findings.iter().any(|finding| {
        finding["kind"] == "credential" && finding["summary"] == "ASIA****...****"
    }));
    assert!(
        preview["absolutePathFindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding["summary"].as_str().unwrap().contains("****...****"))
    );
}

#[test]
fn publish_distinguishes_aws_keys_and_sensitive_assignments_from_english_prose() {
    let temp = TempDir::new().unwrap();
    let (_control, mut client, _repo, team, registry) = setup(temp.path(), "Share this team.");
    let mut input = json!({
        "registryId": registry["id"],
        "teamId": team["id"],
        "teamSlug": "shared",
        "branchName": "troupe/share-prose",
        "pathReplacements": {},
        "allowRemainingPaths": true
    });
    for (description, secret, kind) in [
        (
            "(AKIAIOSFODNN7EXAMPLE)",
            "AKIAIOSFODNN7EXAMPLE",
            "credential",
        ),
        (
            "/Users/me/ASIAIOSFODNN7EXAMPLE/repo",
            "ASIAIOSFODNN7EXAMPLE",
            "credential",
        ),
        (
            "password=fixture_value",
            "fixture_value",
            "sensitiveAssignment",
        ),
        (
            "  - token: fixture_value",
            "fixture_value",
            "sensitiveAssignment",
        ),
    ] {
        input["description"] = json!(description);
        let reply = client.rpc("orgRegistry.publishTeam", input.clone());
        assert_eq!(reply["error"]["code"], 1007);
        assert_eq!(reply["error"]["data"]["credentials"][0]["kind"], kind);
        assert!(!reply.to_string().contains(secret));
        if description.starts_with('/') {
            assert!(
                reply["error"]["data"]["absolutePaths"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|finding| finding["summary"] == "/Users/me/****...****/repo")
            );
        }
    }
    input["description"] = json!(
        "Keep your secret: everything stays local. Note on password: configure ssh-agent locally. Regarding token: remember to rotate keys."
    );
    let published = call(&mut client, "orgRegistry.publishTeam", input);
    assert_eq!(published["branch"], "troupe/share-prose");
}

#[test]
fn preview_publish_reports_deleted_role_and_profile_references() {
    let temp = TempDir::new().unwrap();
    let (_control, mut client, _repo, team, registry) = setup(temp.path(), "portable instructions");
    let role_id = team["config"]["roles"][0]["roleId"].as_str().unwrap();
    let profile_id = team["config"]["roles"][0]["cliOrder"][0].as_str().unwrap();
    let team_file = fs::read_dir(temp.path().join("config/teams"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            fs::read_to_string(path)
                .map(|text| text.contains(team["id"].as_str().unwrap()))
                .unwrap_or(false)
        })
        .unwrap();
    let original = fs::read_to_string(&team_file).unwrap();
    fs::write(&team_file, original.replace(role_id, "role:deleted")).unwrap();
    client.send(
        "orgRegistry.previewPublish",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "pathReplacements": {}
        }),
    );
    let deleted_role = client.receive_with_timeout(Duration::from_secs(30));
    assert_eq!(deleted_role["error"]["code"], -32602);
    assert!(
        deleted_role["error"]["message"]
            .as_str()
            .unwrap()
            .contains("RoleId")
    );

    fs::write(
        &team_file,
        original.replace(profile_id, "cli-profile:deleted"),
    )
    .unwrap();
    client.send(
        "orgRegistry.previewPublish",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "pathReplacements": {}
        }),
    );
    let deleted_profile = client.receive_with_timeout(Duration::from_secs(30));
    assert_eq!(deleted_profile["error"]["code"], -32602);
    assert!(
        deleted_profile["error"]["message"]
            .as_str()
            .unwrap()
            .contains("CliProfileId")
    );
}

#[test]
fn preview_publish_reports_new_modified_and_unchanged_files() {
    let temp = TempDir::new().unwrap();
    let (_control, mut client, repo, team, registry) = setup(temp.path(), "Share this team.");
    let preview = call(
        &mut client,
        "orgRegistry.previewPublish",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "pathReplacements": {}
        }),
    );
    assert!(
        preview["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|file| file["status"] == "new")
    );

    repo.write(
        "roles/publisher.md",
        "---\n{\"slug\":\"publisher\",\"name\":\"Publisher\",\"writesCode\":true}\n---\nOld instructions",
    );
    git(&repo.work, &["add", "-A"]);
    git(&repo.work, &["commit", "-m", "Add publisher role"]);
    let modified_commit = git(&repo.work, &["rev-parse", "HEAD"]);
    git(&repo.work, &["push", "origin", "HEAD"]);
    call(
        &mut client,
        "orgRegistry.pin",
        json!({"id":registry["id"],"commit":modified_commit}),
    );
    let modified = call(
        &mut client,
        "orgRegistry.previewPublish",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "pathReplacements": {}
        }),
    );
    assert!(
        modified["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| { file["path"] == "roles/publisher.md" && file["status"] == "modified" })
    );

    repo.write(
        "roles/publisher.md",
        "---\n{\"name\":\"Publisher\",\"slug\":\"publisher\",\"writesCode\":true}\n---\nShare this team.",
    );
    git(&repo.work, &["add", "-A"]);
    git(&repo.work, &["commit", "-m", "Match publisher role"]);
    let unchanged_commit = git(&repo.work, &["rev-parse", "HEAD"]);
    git(&repo.work, &["push", "origin", "HEAD"]);
    call(
        &mut client,
        "orgRegistry.pin",
        json!({"id":registry["id"],"commit":unchanged_commit}),
    );
    let unchanged = call(
        &mut client,
        "orgRegistry.previewPublish",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "pathReplacements": {}
        }),
    );
    assert!(
        unchanged["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| { file["path"] == "roles/publisher.md" && file["status"] == "unchanged" })
    );
}

#[test]
fn preview_publish_accepts_digit_started_team_slugs() {
    let temp = TempDir::new().unwrap();
    let (_control, mut client, _repo, team, registry) = setup(temp.path(), "portable instructions");
    let preview = call(
        &mut client,
        "orgRegistry.previewPublish",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "2fa-team",
            "pathReplacements": {}
        }),
    );
    assert_eq!(preview["portable"]["slug"], "2fa-team");
}

#[test]
fn preview_publish_returns_rule_loosened_without_echoing_sensitive_rule_text() {
    let temp = TempDir::new().unwrap();
    let secret = "ghp_rule_secret_value";
    let (_control, mut client, _repo, team, registry) = setup(temp.path(), "valid instructions");
    let role_file = fs::read_dir(temp.path().join("config/roles"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.extension().is_some_and(|extension| extension == "md")
                && fs::read_to_string(path)
                    .map(|text| text.contains("Publisher"))
                    .unwrap_or(false)
        })
        .unwrap();
    let original = fs::read_to_string(&role_file).unwrap();
    let header = original
        .strip_prefix("---\n")
        .and_then(|text| text.split_once("\n---\n"))
        .map(|(header, _)| header)
        .unwrap();
    fs::write(
        role_file,
        format!(
            "---\n{header}\n---\n## Prohibited actions\n- {secret}\n## Allowed actions\n- {secret}"
        ),
    )
    .unwrap();
    client.send(
        "orgRegistry.previewPublish",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "pathReplacements": {}
        }),
    );
    let reply = client.receive_with_timeout(Duration::from_secs(30));
    assert_eq!(reply["error"]["code"], 1001);
    assert!(!reply.to_string().contains(secret));
    client.send(
        "orgRegistry.publishTeam",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "branchName": "troupe/share-rule-secret",
            "pathReplacements": {"/Users/private/override":"shared/override"},
            "allowRemainingPaths": true
        }),
    );
    let publish_reply = client.receive_with_timeout(Duration::from_secs(30));
    assert_eq!(publish_reply["error"]["code"], 1007);
    assert!(!publish_reply.to_string().contains(secret));
}

#[test]
fn publish_team_repeats_credential_scan_even_when_remaining_paths_are_allowed() {
    let temp = TempDir::new().unwrap();
    let secret = "sk-proj_fixture_secret_value";
    let path_secret = "ghp_publish_path_secret_value";
    let (_control, mut client, repo, team, registry) = setup(
        temp.path(),
        &format!("credential {secret} at /Users/private/{path_secret}/project"),
    );
    let before = git(&repo.remote, &["rev-parse", "refs/heads/main"]);
    client.send(
        "orgRegistry.publishTeam",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "branchName": "troupe/share-shared-test",
            "pathReplacements": {},
            "allowRemainingPaths": true
        }),
    );
    let reply = client.receive_with_timeout(Duration::from_secs(30));
    assert_eq!(reply["error"]["code"], 1007);
    assert!(!reply.to_string().contains(secret));
    assert!(!reply.to_string().contains(path_secret));
    assert_eq!(git(&repo.remote, &["rev-parse", "refs/heads/main"]), before);
    assert!(!ref_exists(
        &repo.remote,
        "refs/heads/troupe/share-shared-test"
    ));
}

#[test]
fn publish_team_pushes_a_feature_branch_after_path_replacement() {
    let temp = TempDir::new().unwrap();
    let (_control, mut client, repo, team, registry) = setup(
        temp.path(),
        "Use /Users/private/project for the shared workflow",
    );
    let before = git(&repo.remote, &["rev-parse", "refs/heads/main"]);
    client.send(
        "orgRegistry.publishTeam",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "branchName": "HEAD",
            "pathReplacements": {},
            "allowRemainingPaths": true
        }),
    );
    let invalid_branch = client.receive_with_timeout(Duration::from_secs(30));
    assert_eq!(invalid_branch["error"]["code"], -32602);
    assert!(
        invalid_branch["error"]["message"]
            .as_str()
            .unwrap()
            .contains("valid Git branch name")
    );
    client.send(
        "orgRegistry.publishTeam",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "branchName": "troupe/share-unreplaced",
            "pathReplacements": {},
            "allowRemainingPaths": false
        }),
    );
    let blocked_paths = client.receive_with_timeout(Duration::from_secs(30));
    assert_eq!(blocked_paths["error"]["code"], 1007);
    let result = call(
        &mut client,
        "orgRegistry.publishTeam",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "branchName": "troupe/share-shared-test",
            "pathReplacements": {"/Users/private/project":"shared/project","/Users/private/override":"shared/override"},
            "allowRemainingPaths": false
        }),
    );
    assert_eq!(result["branch"], "troupe/share-shared-test");
    assert!(result["commit"].as_str().unwrap().len() >= 40);
    assert!(result["prUrl"].is_null());
    assert!(
        result["fallbackHint"]
            .as_str()
            .unwrap()
            .contains("troupe/share-shared-test")
    );
    assert_eq!(git(&repo.remote, &["rev-parse", "refs/heads/main"]), before);
    let branch = git(
        &repo.remote,
        &["rev-parse", "refs/heads/troupe/share-shared-test"],
    );
    assert_eq!(branch, result["commit"]);
}

#[test]
fn publish_team_rejects_tracking_and_remote_default_branch_names() {
    let temp = TempDir::new().unwrap();
    let (_control, mut client, repo, team, registry) =
        setup_with_branch(temp.path(), "portable instructions", Some("release"));
    let main_before = git(&repo.remote, &["rev-parse", "refs/heads/main"]);
    let release_before = git(&repo.remote, &["rev-parse", "refs/heads/release"]);
    for (branch, expected) in [("main", "default branch"), ("release", "tracking branch")] {
        client.send(
            "orgRegistry.publishTeam",
            json!({
                "registryId": registry["id"],
                "teamId": team["id"],
                "teamSlug": "shared",
                "branchName": branch,
                "pathReplacements": {},
                "allowRemainingPaths": true
            }),
        );
        let reply = client.receive_with_timeout(Duration::from_secs(30));
        assert_eq!(reply["error"]["code"], -32602);
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains(expected)
        );
        assert_eq!(
            git(&repo.remote, &["rev-parse", "refs/heads/main"]),
            main_before
        );
        assert_eq!(
            git(&repo.remote, &["rev-parse", "refs/heads/release"]),
            release_before
        );
    }
}

#[test]
fn publish_team_reports_read_only_push_and_cleans_staging_directory() {
    let temp = TempDir::new().unwrap();
    let (_control, mut client, repo, team, registry) = setup(
        temp.path(),
        "Use /Users/private/project for the shared workflow",
    );
    let hook = repo.remote.join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    let mut permissions = fs::metadata(&hook).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&hook, permissions).unwrap();
    let mirror_dir = temp.path().join("org-registries");
    let before: Vec<_> = fs::read_dir(&mirror_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    client.send(
        "orgRegistry.publishTeam",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "branchName": "troupe/share-read-only",
            "pathReplacements": {"/Users/private/project":"shared/project","/Users/private/override":"shared/override"},
            "allowRemainingPaths": false
        }),
    );
    let reply = client.receive_with_timeout(Duration::from_secs(30));
    assert_eq!(reply["error"]["code"], -32602);
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Push rejected")
    );
    let after: Vec<_> = fs::read_dir(&mirror_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(before, after);
}

#[test]
fn publish_team_uses_isolated_gh_to_create_a_pull_request() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let repo = Repo::new(root);
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let ssh = bin.join("ssh");
    fs::write(
        &ssh,
        "#!/bin/sh\ncase \"$*\" in\n  *git-upload-pack*) exec git-upload-pack \"$TROUPE_TEST_REMOTE\";;\n  *git-receive-pack*) exec git-receive-pack \"$TROUPE_TEST_REMOTE\";;\n  *) exit 1;;\nesac\n",
    )
    .unwrap();
    let gh = bin.join("gh");
    fs::write(
        &gh,
        "#!/bin/sh\nif [ \"$1\" = auth ] && [ \"$2\" = status ]; then exit 0; fi\nif [ \"$1\" = pr ] && [ \"$2\" = create ]; then echo https://github.com/owner/repo/pull/42; exit 0; fi\nexit 1\n",
    )
    .unwrap();
    for file in [&ssh, &gh] {
        let mut permissions = fs::metadata(file).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(file, permissions).unwrap();
    }
    let old_path = std::env::var("PATH").unwrap();
    let path = format!("{}:{old_path}", bin.display());
    let mut control_command = command(root);
    control_command
        .env("PATH", path)
        .env("TROUPE_TEST_REMOTE", &repo.remote);
    let _control = start_command(root, &mut control_command);
    let mut client = Client::connect(root);
    client.handshake("publisher-gh", None);
    let role = call(
        &mut client,
        "role.create",
        json!({"name":"Publisher","instructions":"Share this team."}),
    );
    let profile = call(
        &mut client,
        "cliProfile.create",
        json!({"name":"Codex","cli":"codex","model":"default","flags":[],"machineId":null}),
    );
    let team = call(
        &mut client,
        "team.create",
        json!({"config":{"name":"Local Publish","roles":[{
            "roleId":role["id"],"count":1,"cliOrder":[profile["id"]],"overrides":"",
            "skills":[]
        }]}}),
    );
    let registry = call(
        &mut client,
        "orgRegistry.create",
        json!({"name":"Fixture","source":{"kind":"git","url":"git@github.com:owner/repo.git"}}),
    );
    let before = git(&repo.remote, &["rev-parse", "refs/heads/main"]);
    let result = call(
        &mut client,
        "orgRegistry.publishTeam",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "branchName": "troupe/share-gh",
            "pathReplacements": {},
            "allowRemainingPaths": false
        }),
    );
    assert_eq!(result["prUrl"], "https://github.com/owner/repo/pull/42");
    assert!(result["fallbackHint"].is_null());
    assert_eq!(git(&repo.remote, &["rev-parse", "refs/heads/main"]), before);
    assert_eq!(
        git(&repo.remote, &["rev-parse", "refs/heads/troupe/share-gh"]),
        result["commit"]
    );
    assert_eq!(
        git(
            &repo.remote,
            &["log", "-1", "--format=%B", "refs/heads/troupe/share-gh"]
        ),
        "Share team template: shared"
    );
}

#[test]
fn publish_team_uses_isolated_glab_to_create_a_merge_request() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let repo = Repo::new(root);
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let ssh = bin.join("ssh");
    fs::write(
        &ssh,
        "#!/bin/sh\ncase \"$*\" in\n  *git-upload-pack*) exec git-upload-pack \"$TROUPE_TEST_REMOTE\";;\n  *git-receive-pack*) exec git-receive-pack \"$TROUPE_TEST_REMOTE\";;\n  *) exit 1;;\nesac\n",
    )
    .unwrap();
    let glab = bin.join("glab");
    fs::write(
        &glab,
        "#!/bin/sh\nif [ \"$1\" = auth ] && [ \"$2\" = status ]; then exit 0; fi\nif [ \"$1\" = mr ] && [ \"$2\" = create ]; then echo https://gitlab.com/owner/repo/-/merge_requests/42; exit 0; fi\nexit 1\n",
    )
    .unwrap();
    for file in [&ssh, &glab] {
        let mut permissions = fs::metadata(file).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(file, permissions).unwrap();
    }
    let old_path = std::env::var("PATH").unwrap();
    let path = format!("{}:{old_path}", bin.display());
    let mut control_command = command(root);
    control_command
        .env("PATH", path)
        .env("TROUPE_TEST_REMOTE", &repo.remote);
    let _control = start_command(root, &mut control_command);
    let mut client = Client::connect(root);
    client.handshake("publisher-glab", None);
    let role = call(
        &mut client,
        "role.create",
        json!({"name":"Publisher","instructions":"Share this team."}),
    );
    let profile = call(
        &mut client,
        "cliProfile.create",
        json!({"name":"Codex","cli":"codex","model":"default","flags":[],"machineId":null}),
    );
    let team = call(
        &mut client,
        "team.create",
        json!({"config":{"name":"Local Publish","roles":[{
            "roleId":role["id"],"count":1,"cliOrder":[profile["id"]],"overrides":"",
            "skills":[]
        }]}}),
    );
    let registry = call(
        &mut client,
        "orgRegistry.create",
        json!({"name":"Fixture","source":{"kind":"git","url":"git@gitlab.com:owner/repo.git"}}),
    );
    let before = git(&repo.remote, &["rev-parse", "refs/heads/main"]);
    let result = call(
        &mut client,
        "orgRegistry.publishTeam",
        json!({
            "registryId": registry["id"],
            "teamId": team["id"],
            "teamSlug": "shared",
            "branchName": "troupe/share-glab",
            "pathReplacements": {},
            "allowRemainingPaths": false
        }),
    );
    assert_eq!(
        result["prUrl"],
        "https://gitlab.com/owner/repo/-/merge_requests/42"
    );
    assert!(result["fallbackHint"].is_null());
    assert_eq!(git(&repo.remote, &["rev-parse", "refs/heads/main"]), before);
    assert_eq!(
        git(&repo.remote, &["rev-parse", "refs/heads/troupe/share-glab"]),
        result["commit"]
    );
}
