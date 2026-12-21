mod support;

use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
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
    let out = cmd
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
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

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
            r#"{"schemaVersion":1,"orgName":"Workshop","description":"Internal templates"}"#,
        );
        repo.write(
            "roles/reader.md",
            "---\n{\"slug\":\"reader\",\"name\":\"Reader\"}\n---\nRead carefully.\n",
        );
        repo.write("docs/guide.md", "# Team Guide\nFirst version.\n");
        repo.write("teams/design.json", &json!({
            "schemaVersion": 1, "slug": "design", "name": "Design", "roles": [{
                "roleSlug": "reader", "count": 1, "modelPreferences": [{"cli": "codex", "model": "default"}],
                "overrides": "", "skills": [{"sourceUrl":"ssh://git@example.org/skills","skill":"review"}]
            }], "docs": ["guide"]
        }).to_string());
        repo
    }

    fn write(&self, path: &str, data: &str) {
        let file = self.work.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }

    fn push(&self) -> String {
        git(&self.work, &["add", "-A"]);
        git(&self.work, &["commit", "-m", "Update templates"]);
        git(&self.work, &["push", "origin", "HEAD"]);
        git(&self.work, &["rev-parse", "HEAD"])
    }

    fn config(&self) -> Value {
        json!({"name":"Shared","source":{"kind":"git","url":self.remote}})
    }
}

fn control(root: &Path, interval: &str) -> (Process, Client) {
    let mut cmd = command(root);
    cmd.env("HOME", root)
        .env("GIT_DIR", root.join("unused-outer.git"))
        .env("TROUPE_ORG_REGISTRY_CHECK_SECS", interval);
    let server = start_command(root, &mut cmd);
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    (server, client)
}

fn ok(c: &mut Client, method: &str, input: Value) -> Value {
    c.call(method, input, Duration::from_secs(30))
}

fn error(c: &mut Client, method: &str, input: Value) -> String {
    c.send(method, input);
    let reply = c.receive_with_timeout(Duration::from_secs(30));
    reply["error"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("expected {method} to fail"))
        .to_owned()
}

fn files(dir: &Path) -> Vec<PathBuf> {
    match fs::read_dir(dir) {
        Ok(entries) => entries.map(|entry| entry.unwrap().path()).collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(error) => panic!("{}: {error}", dir.display()),
    }
}

#[test]
fn sync_and_pin_survive_restart_and_delete_only_the_registry() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let repo = Repo::new(root);
    symlink("/unavailable/secret", repo.work.join("docs/alias.md")).unwrap();
    let initial = repo.push();
    let (server, mut c) = control(root, "600");
    let role = ok(
        &mut c,
        "role.create",
        json!({"name":"Local reader","instructions":"Read locally.","writesCode":false}),
    );
    let team = ok(
        &mut c,
        "team.create",
        json!({"config":{"name":"Local team","roles":[]}}),
    );
    let registry = ok(&mut c, "orgRegistry.create", repo.config());
    let id = registry["id"].as_str().unwrap();
    let by_id = json!({"id":id});
    assert!(id.starts_with("org-registry:"));
    assert_eq!(registry["config"]["lockedCommit"], initial);
    assert!(registry["availableCommit"].is_null());
    assert!(registry["lastSyncedAt"].is_string());
    assert!(registry["syncError"].is_null());
    assert_eq!(registry["orgName"], "Workshop");
    assert_eq!(registry["description"], "Internal templates");
    assert_eq!(registry["docs"].as_array().unwrap().len(), 1);
    assert_eq!(registry["docs"][0]["title"], "Team Guide");
    assert_eq!(registry["teams"][0]["docs"], json!(["guide"]));
    let reader = &registry["teams"][0]["roleDefinitions"][0];
    assert_eq!(reader["slug"], "reader");
    assert_eq!(reader["writesCode"], true);
    assert!(
        reader["instructions"]
            .as_str()
            .unwrap()
            .contains("Read carefully.")
    );
    assert_eq!(ok(&mut c, "orgRegistry.list", json!({})), json!([registry]));
    let mirror = files(&root.join("org-registries")).pop().unwrap();
    assert_eq!(git(&mirror, &["rev-parse", "--is-bare-repository"]), "true");
    assert_eq!(git(&mirror, &["rev-parse", "refs/troupe/locked"]), initial);
    let config = files(&root.join("config/org-registries")).pop().unwrap();
    let persisted: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert_eq!(persisted["config"]["lockedCommit"], initial);
    assert_eq!(persisted["config"]["source"]["kind"], "git");
    assert_eq!(
        persisted["config"]["source"]["url"],
        repo.remote.to_str().unwrap()
    );

    repo.write(
        "docs/guide.md",
        "---\n{\"title\":\"Revised Guide\"}\n---\nSecond version.\n",
    );
    let newest = repo.push();
    let synced = ok(&mut c, "orgRegistry.sync", by_id.clone());
    assert_eq!(synced["availableCommit"], newest);
    assert_eq!(synced["config"]["lockedCommit"], initial);
    assert_eq!(synced["docs"], registry["docs"]);
    let db = Connection::open(root.join("state.sqlite3")).unwrap();
    assert_eq!(
        db.execute(
            "DELETE FROM org_registry_revisions WHERE registry=? AND revision=?",
            [id, &initial]
        )
        .unwrap(),
        1
    );
    git(&mirror, &["update-ref", "refs/troupe/locked", &newest]);
    let repaired = ok(&mut c, "orgRegistry.sync", by_id.clone());
    assert_eq!(repaired["docs"], registry["docs"]);
    assert_eq!(repaired["availableCommit"], newest);
    assert_eq!(git(&mirror, &["rev-parse", "refs/troupe/locked"]), initial);
    drop(db);
    let pinned = ok(&mut c, "orgRegistry.pin", json!({"id":id,"commit":newest}));
    assert_eq!(pinned["config"]["lockedCommit"], newest);
    assert_eq!(pinned["docs"][0]["title"], "Revised Guide");
    assert!(pinned["availableCommit"].is_null());
    assert_eq!(git(&mirror, &["rev-parse", "refs/troupe/locked"]), newest);

    fs::rename(&repo.remote, root.join("offline.git")).unwrap();
    error(&mut c, "orgRegistry.sync", by_id.clone());
    let offline = ok(&mut c, "orgRegistry.get", by_id.clone());
    assert!(offline["syncError"].is_string());
    assert!(
        !offline["syncError"]
            .as_str()
            .unwrap()
            .contains(repo.remote.to_str().unwrap())
    );
    assert_eq!(offline["docs"], pinned["docs"]);
    drop(c);
    drop(server);
    let (_server, mut c) = control(root, "600");
    let restored = ok(&mut c, "orgRegistry.get", by_id.clone());
    assert_eq!(restored["config"], pinned["config"]);
    assert_eq!(restored["docs"], pinned["docs"]);
    assert_eq!(restored["teams"], pinned["teams"]);

    ok(&mut c, "orgRegistry.delete", by_id);
    assert_eq!(ok(&mut c, "orgRegistry.list", json!({})), json!([]));
    assert!(!config.exists());
    assert!(!mirror.exists());
    let db = Connection::open(root.join("state.sqlite3")).unwrap();
    for table in ["org_registry_revisions", "org_registry_updates"] {
        let remaining: i64 = db
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE registry=?"),
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0, "{table}");
    }
    assert_eq!(ok(&mut c, "role.get", json!({"id":role["id"]})), role);
    assert_eq!(ok(&mut c, "team.get", json!({"id":team["id"]})), team);
}

#[test]
fn invalid_revisions_preserve_locked_data_and_leave_no_partial_registry() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let repo = Repo::new(root);
    let initial = repo.push();
    let (_server, mut c) = control(root, "600");
    let registry = ok(&mut c, "orgRegistry.create", repo.config());
    let id = &registry["id"];
    let by_id = json!({"id":id});
    let mirror = files(&root.join("org-registries")).pop().unwrap();
    let good_team = fs::read_to_string(repo.work.join("teams/design.json")).unwrap();
    let mut duplicate_role: Value = serde_json::from_str(&good_team).unwrap();
    let first_member = duplicate_role["roles"][0].clone();
    duplicate_role["roles"]
        .as_array_mut()
        .unwrap()
        .push(first_member);
    let cases = [
        ("teams/design.json", duplicate_role.to_string()),
        (
            "troupe-org.json",
            r#"{"schemaVersion":2,"orgName":"Workshop"}"#.to_owned(),
        ),
        ("docs/Bad.md", "Invalid slug".to_owned()),
        (
            "teams/design.json",
            good_team.replace("reader", "missing-role"),
        ),
        (
            "teams/design.json",
            good_team.replace("guide", "missing-doc"),
        ),
        (
            "roles/reader.md",
            "---\n{\"slug\":\"wrong\",\"name\":\"Reader\"}\n---\nText".to_owned(),
        ),
        ("docs/large.md", "x".repeat(256 * 1024 + 1)),
    ];
    for (path, text) in cases {
        git(
            &repo.work,
            &[
                "restore",
                "--source",
                &initial,
                "--staged",
                "--worktree",
                ".",
            ],
        );
        repo.write(path, &text);
        let rejected = repo.push();
        error(&mut c, "orgRegistry.sync", by_id.clone());
        error(
            &mut c,
            "orgRegistry.pin",
            json!({"id":id,"commit":rejected}),
        );
        error(&mut c, "orgRegistry.create", repo.config());
        let retained = ok(&mut c, "orgRegistry.get", by_id.clone());
        assert_eq!(retained["config"]["lockedCommit"], initial, "{path}");
        assert_eq!(retained["teams"], registry["teams"], "{path}");
        assert_eq!(git(&mirror, &["rev-parse", "refs/troupe/locked"]), initial);
        assert!(retained["syncError"].is_string(), "{path}");
    }
    git(
        &repo.work,
        &[
            "restore",
            "--source",
            &initial,
            "--staged",
            "--worktree",
            ".",
        ],
    );
    let content = "x".repeat(256 * 1024);
    for n in 0..8 {
        repo.write(&format!("docs/large-{n}.md"), &content);
    }
    repo.push();
    error(&mut c, "orgRegistry.create", repo.config());
    assert_eq!(files(&root.join("org-registries")).len(), 1);
    assert_eq!(files(&root.join("config/org-registries")).len(), 1);
    assert_eq!(
        ok(&mut c, "orgRegistry.list", json!({}))
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn linked_role_definitions_are_ignored_and_cannot_satisfy_a_team_reference() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let repo = Repo::new(root);
    fs::rename(
        repo.work.join("roles/reader.md"),
        repo.work.join("outside.md"),
    )
    .unwrap();
    symlink("../outside.md", repo.work.join("roles/reader.md")).unwrap();
    repo.push();
    let (_server, mut c) = control(root, "600");
    error(&mut c, "orgRegistry.create", repo.config());
    assert_eq!(ok(&mut c, "orgRegistry.list", json!({})), json!([]));
}

#[test]
fn changing_the_alias_and_branch_keeps_the_lock_until_explicit_pin() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let repo = Repo::new(root);
    let first = repo.push();
    repo.write("docs/guide.md", "# Latest main");
    let main = repo.push();
    let (_server, mut c) = control(root, "600");
    let mut config = repo.config();
    config["lockedCommit"] = json!(first);
    let registry = ok(&mut c, "orgRegistry.create", config.clone());
    let id = &registry["id"];
    assert_eq!(registry["config"]["lockedCommit"], first);
    assert_eq!(registry["availableCommit"], main);
    let mut bad = config.clone();
    bad["lockedCommit"] = json!(main);
    error(&mut c, "orgRegistry.update", json!({"id":id,"config":bad}));
    bad = config.clone();
    bad["source"]["url"] = json!(root.join("other.git"));
    error(&mut c, "orgRegistry.update", json!({"id":id,"config":bad}));
    for invalid in ["HEAD", "-invalid", &"0".repeat(40)] {
        error(&mut c, "orgRegistry.pin", json!({"id":id,"commit":invalid}));
    }
    git(&repo.work, &["switch", "-c", "release"]);
    repo.write("docs/guide.md", "# Release Guide\n");
    let release = repo.push();
    config["name"] = json!("Release");
    config["source"]["branch"] = json!("release");
    let amended = ok(
        &mut c,
        "orgRegistry.update",
        json!({"id":id,"config":config}),
    );
    assert_eq!(amended["config"], config);
    let synced = ok(&mut c, "orgRegistry.sync", json!({"id":id}));
    assert_eq!(synced["availableCommit"], release);
    assert_eq!(synced["docs"], registry["docs"]);
    let pinned = ok(&mut c, "orgRegistry.pin", json!({"id":id,"commit":release}));
    assert_eq!(pinned["docs"][0]["title"], "Release Guide");
}

#[test]
fn background_checks_advertise_the_new_commit_and_publish_the_update() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let repo = Repo::new(root);
    let first = repo.push();
    let (_server, mut c) = control(root, "1");
    let registry = ok(&mut c, "orgRegistry.create", repo.config());
    let mut viewer = Client::connect(root);
    viewer.handshake("viewer", None);
    let snapshot = ok(&mut viewer, "events.resume", json!({}));
    assert_eq!(snapshot["snapshot"]["orgRegistries"], json!([registry]));
    repo.write("docs/guide.md", "# New upstream content");
    let newer = repo.push();
    let deadline = Instant::now() + Duration::from_secs(15);
    let synced_at = loop {
        let event = viewer.receive_with_timeout(deadline.saturating_duration_since(Instant::now()));
        let change = &event["params"]["record"]["event"]["change"];
        let value = &change["entity"]["value"];
        if value["availableCommit"] == newer {
            assert_eq!(change["entity"]["resource"], "orgRegistry");
            assert_eq!(value["id"], registry["id"]);
            assert_eq!(value["config"]["lockedCommit"], first);
            assert_eq!(value["docs"], registry["docs"]);
            break value["lastSyncedAt"].clone();
        }
        assert!(
            Instant::now() < deadline,
            "missing automatic registry update"
        );
    };
    let deadline = Instant::now() + Duration::from_millis(1700);
    while let Some(event) = viewer.try_receive(deadline.saturating_duration_since(Instant::now())) {
        let resource = &event["params"]["record"]["event"]["change"]["entity"]["resource"];
        assert_ne!(
            resource, "orgRegistry",
            "unchanged registry emitted another update"
        );
    }
    let unchanged = ok(&mut c, "orgRegistry.get", json!({"id":registry["id"]}));
    assert_eq!(unchanged["lastSyncedAt"], synced_at);
}

#[test]
fn unknown_sources_and_credentials_are_rejected_before_persistence() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let (_server, mut c) = control(root, "600");
    let contract = troupe_contract::openrpc::document();
    let sources = contract["components"]["schemas"]["OrgSource"]["oneOf"]
        .as_array()
        .unwrap();
    let kinds: Vec<_> = sources
        .iter()
        .flat_map(|source| source["properties"]["kind"]["enum"].as_array().unwrap())
        .map(|kind| kind.as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["git"]);

    let mut assert_invalid_source = |source: Value| {
        let reply = c.rpc(
            "orgRegistry.create",
            json!({"name":"Invalid","source":source}),
        );
        assert_eq!(reply["error"]["code"], -32602, "{source}: {reply}");
        assert_eq!(
            reply["error"]["message"], "Invalid parameters",
            "{source}: {reply}"
        );
    };
    assert_invalid_source(json!({"kind":"unknown","url":root.join("repo.git")}));
    assert_invalid_source(json!({"kind":"git"}));

    for (url, expected) in [
        ("-option", "Invalid organization repository Git URL"),
        (
            "https://reader:fixture-password@example.invalid/repo",
            "Git URL cannot contain embedded credentials",
        ),
        (
            "HtTpS://fixture-token@example.invalid/repo",
            "Git URL cannot contain embedded credentials",
        ),
        (
            "reader:fixture-password@example.invalid:org/repo",
            "Git URL cannot contain embedded credentials",
        ),
    ] {
        assert_eq!(
            error(
                &mut c,
                "orgRegistry.create",
                json!({"name":"Invalid","source":{"kind":"git","url":url}}),
            ),
            expected
        );
    }
    assert_eq!(ok(&mut c, "orgRegistry.list", json!({})), json!([]));
    assert!(files(&root.join("config/org-registries")).is_empty());
    assert!(files(&root.join("org-registries")).is_empty());
}

#[test]
fn portable_skill_urls_are_checked_before_registry_data_is_cached() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let repo = Repo::new(root);
    let mut team: Value =
        serde_json::from_slice(&fs::read(repo.work.join("teams/design.json")).unwrap()).unwrap();
    let (_server, mut c) = control(root, "600");
    for source in [
        "https://fixture-token@example.invalid/skills",
        "reader:fixture-password@example.invalid:org/skills",
    ] {
        team["roles"][0]["skills"][0]["sourceUrl"] = json!(source);
        repo.write("teams/design.json", &team.to_string());
        repo.push();
        assert_eq!(
            error(&mut c, "orgRegistry.create", repo.config()),
            "Git URL cannot contain embedded credentials"
        );
        assert!(files(&root.join("config/org-registries")).is_empty());
        assert!(files(&root.join("org-registries")).is_empty());
    }
    let allowed = [
        "git@example.invalid:org/skills",
        "ssh://git@example.invalid:2222/skills",
        "https://example.invalid/org@v1/skills",
    ];
    team["roles"][0]["skills"] =
        json!(allowed.map(|url| json!({"sourceUrl":url,"skill":"review"})));
    repo.write("teams/design.json", &team.to_string());
    repo.push();
    let registry = ok(&mut c, "orgRegistry.create", repo.config());
    let skills = registry["teams"][0]["roles"][0]["skills"]
        .as_array()
        .unwrap();
    let urls: Vec<_> = skills
        .iter()
        .map(|s| s["sourceUrl"].as_str().unwrap())
        .collect();
    assert_eq!(urls, allowed);
}

#[test]
fn unknown_registry_method_returns_method_not_found() {
    let temp = TempDir::new().unwrap();
    let (_server, mut c) = control(temp.path(), "600");
    let method = "orgRegistry.unknown";
    c.send(method, json!({}));
    let reply = c.receive_with_timeout(Duration::from_secs(30));
    assert_eq!(reply["error"]["code"], -32601, "{method}");
    assert_eq!(
        reply["error"]["message"], "Method not implemented",
        "{method}"
    );
}

#[test]
fn an_explicit_valid_lock_can_be_used_while_the_tracked_branch_needs_repair() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path());
    let valid = repo.push();
    repo.write(
        "troupe-org.json",
        r#"{"schemaVersion":2,"orgName":"New format"}"#,
    );
    repo.push();
    let (_server, mut c) = control(temp.path(), "600");
    let mut config = repo.config();
    config["lockedCommit"] = json!(valid);
    let result = ok(&mut c, "orgRegistry.create", config);
    assert_eq!(result["config"]["lockedCommit"], valid);
    assert_eq!(result["orgName"], "Workshop");
    assert_eq!(result["docs"][0]["title"], "Team Guide");
    assert!(
        result["syncError"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );
    let stored = ok(&mut c, "orgRegistry.get", json!({"id":result["id"]}));
    assert_eq!(stored, result);
}

#[test]
fn large_registry_lists_point_to_a_paged_snapshot_on_the_same_connection() {
    let temp = TempDir::new().unwrap();
    let repo = Repo::new(temp.path());
    let instructions = "a".repeat(235 * 1024);
    repo.write(
        "roles/reader.md",
        &format!("---\n{{\"slug\":\"reader\",\"name\":\"Reader\"}}\n---\n{instructions}"),
    );
    let template = fs::read_to_string(repo.work.join("teams/design.json")).unwrap();
    for n in 1..24 {
        let slug = format!("design-{n}");
        repo.write(
            &format!("teams/{slug}.json"),
            &template.replace("\"design\"", &format!("\"{slug}\"")),
        );
    }
    repo.push();
    let (_server, mut c) = control(temp.path(), "600");
    for name in ["One", "Two", "Three"] {
        let mut config = repo.config();
        config["name"] = json!(name);
        ok(&mut c, "orgRegistry.create", config);
    }
    let message = error(&mut c, "orgRegistry.list", json!({}));
    assert!(message.contains("events.resume"), "{message}");
    let resume = ok(&mut c, "events.resume", json!({}));
    assert_eq!(resume["mode"], "paged");
    let page = ok(
        &mut c,
        "events.resumePage",
        json!({"cursor":resume["cursor"]}),
    );
    assert!(page["base64"].as_str().is_some_and(|data| !data.is_empty()));
}
