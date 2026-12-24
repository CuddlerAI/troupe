mod support;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use support::{Client, Process, command, start_command};
use tempfile::TempDir;

fn git(dir: &Path, home: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(key);
        }
    }
    let out = cmd
        .args(args)
        .current_dir(dir)
        .env("HOME", home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "tester")
        .env("GIT_AUTHOR_EMAIL", "tester@example.invalid")
        .env("GIT_COMMITTER_NAME", "tester")
        .env("GIT_COMMITTER_EMAIL", "tester@example.invalid")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn put(root: &Path, files: &[(&str, &str, u32)]) {
    for (path, text, mode) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(*mode)).unwrap();
    }
}

fn commit_all(repo: &Path, home: &Path, message: &str) -> String {
    git(repo, home, &["add", "-A"]);
    git(repo, home, &["commit", "-q", "-m", message]);
    git(repo, home, &["rev-parse", "HEAD"])
}

fn new_repo(repo: &Path, home: &Path, files: &[(&str, &str, u32)]) -> String {
    fs::create_dir_all(repo).unwrap();
    git(repo, home, &["init", "-q", "-b", "main"]);
    put(repo, files);
    commit_all(repo, home, "initial")
}

fn skill(name: &str) -> String {
    format!("---\nname: {name}\ndescription: fixture skill {name}\n---\nUse {name}.\n")
}

fn ok(client: &mut Client, method: &str, input: Value) -> Value {
    let reply = client.rpc(method, input);
    assert!(reply.get("result").is_some(), "{method}: {reply}");
    reply["result"].clone()
}

fn names(pack: &Value) -> Vec<(String, bool, Value)> {
    pack["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["name"].as_str().unwrap().to_owned(),
                s["enabled"] == true,
                s["conflict"].clone(),
            )
        })
        .collect()
}

fn entries(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(dir)
        .map(|d| {
            d.map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

fn persisted_pack_repos(root: &Path) -> Vec<String> {
    entries(&root.join("skill-packs"))
        .into_iter()
        .filter(|name| name != ".preview-cache")
        .collect()
}

fn wait_for(limit: Duration, what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < limit, "timed out waiting for {what}");
        #[allow(clippy::disallowed_methods)]
        thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn timed_out_skill_import_does_not_leave_a_git_process() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    let bin = root.join("bin");
    let pid_file = root.join("git.pid");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let git = bin.join("git");
    fs::write(
        &git,
        format!(
            "#!/bin/sh\necho $$ > '{0}.part'; mv '{0}.part' '{0}'\nsleep 60 &\necho $! > '{0}.child.part'; mv '{0}.child.part' '{0}.child'\nwait\n",
            pid_file.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let _server = control(root, &[("PATH", &path), ("TROUPE_GIT_TIMEOUT_SECS", "1")]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);

    let result = client.rpc(
        "skillPack.preview",
        json!({"kind":"git","url":"https://example.invalid/skills.git"}),
    );
    assert!(
        result["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Command timed out")),
        "{result}"
    );
    wait_for(Duration::from_secs(3), "git child to start", || {
        pid_file.is_file()
    });
    let child_pid_file = root.join("git.pid.child");
    wait_for(Duration::from_secs(3), "git grandchild to start", || {
        child_pid_file.is_file()
    });
    let pids = [&pid_file, &child_pid_file];
    let pid = |path: &Path| fs::read_to_string(path).unwrap();
    wait_for(Duration::from_secs(3), "git process group to exit", || {
        pids.iter().all(|path| {
            !Command::new("kill")
                .args(["-0", pid(path).trim()])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        })
    });
}

#[test]
fn control_exit_kills_in_flight_git_process_group() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    let bin = root.join("bin");
    let pid_file = root.join("git.pid");
    let child_pid_file = root.join("git.pid.child");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let git = bin.join("git");
    fs::write(
        &git,
        format!(
            "#!/bin/sh\necho $$ > '{0}.part'; mv '{0}.part' '{0}'\nsleep 60 &\necho $! > '{1}.part'; mv '{1}.part' '{1}'\nwait\n",
            pid_file.display(),
            child_pid_file.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let mut server = control(root, &[("PATH", &path), ("TROUPE_GIT_TIMEOUT_SECS", "60")]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    client.send(
        "skillPack.preview",
        json!({"kind":"git","url":"https://example.invalid/skills.git"}),
    );
    wait_for(Duration::from_secs(3), "git child to start", || {
        pid_file.is_file() && child_pid_file.is_file()
    });
    assert!(
        Command::new("kill")
            .args(["-INT", &server.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    wait_for(Duration::from_secs(3), "control to exit", || {
        server.try_wait().unwrap().is_some()
    });
    let pids = [&pid_file, &child_pid_file];
    let pid = |path: &Path| fs::read_to_string(path).unwrap();
    wait_for(Duration::from_secs(3), "git process group to exit", || {
        pids.iter().all(|path| {
            !Command::new("kill")
                .args(["-0", pid(path).trim()])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        })
    });
    drop(client);
}

fn control(root: &Path, extra: &[(&str, &str)]) -> Process {
    let mut cmd = command(root);
    cmd.env("HOME", root.join("home"));
    for (key, value) in extra {
        cmd.env(key, value);
    }
    start_command(root, &mut cmd)
}

#[test]
fn multi_skill_repository_expands_into_switchable_skills_and_name_clashes_are_blocked() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let repo = root.join("pack-a");
    let head = new_repo(
        &repo,
        &home,
        &[
            ("skills/engineering/tdd/SKILL.md", &skill("tdd"), 0o644),
            (
                "skills/engineering/tdd/scripts/run.sh",
                "#!/bin/sh\necho ok\n",
                0o755,
            ),
            (
                "skills/engineering/tdd/examples/SKILL.md",
                &skill("nested"),
                0o644,
            ),
            ("skills/writing/grill/SKILL.md", &skill("grill-me"), 0o644),
            ("review/SKILL.md", "# review without front matter\n", 0o644),
            ("ship/SKILL.md", &skill("ship"), 0o644),
            ("scripts/maintain.sh", "#!/bin/sh\n", 0o755),
            ("twins/one/SKILL.md", &skill("twin"), 0o644),
            ("twins/two/SKILL.md", &skill("twin"), 0o644),
        ],
    );
    let _server = control(root, &[]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);

    let source = json!({"kind":"git","url":repo});
    let preview = ok(&mut client, "skillPack.preview", source.clone());
    assert_eq!(preview["commit"], head);
    assert_eq!(
        names(&preview),
        vec![
            ("review".into(), false, Value::Null),
            ("ship".into(), false, json!("reserved")),
            ("tdd".into(), false, Value::Null),
            ("grill-me".into(), false, Value::Null),
            ("twin".into(), false, json!("duplicate")),
            ("twin".into(), false, json!("duplicate")),
        ]
    );
    assert_eq!(preview["skills"][2]["path"], "skills/engineering/tdd");
    let twins = client.rpc(
        "skillPack.create",
        json!({"name":"A","source":source,"lockedCommit":null,"enabledSkills":["twin"]}),
    );
    assert_eq!(twins["error"]["code"], 1004, "{twins}");
    assert_eq!(twins["error"]["data"]["names"], json!(["twin"]));
    assert!(
        persisted_pack_repos(root).is_empty(),
        "preview keeps no persisted pack"
    );

    let reserved = client.rpc(
        "skillPack.create",
        json!({"name":"A","source":source,"lockedCommit":null,"enabledSkills":["tdd","ship"]}),
    );
    assert_eq!(reserved["error"]["code"], 1004, "{reserved}");
    assert_eq!(reserved["error"]["data"]["names"], json!(["ship"]));

    let a = ok(
        &mut client,
        "skillPack.create",
        json!({"name":"A","source":source,"lockedCommit":null,"enabledSkills":["tdd","review"]}),
    );
    let a_id = a["id"].as_str().unwrap().to_owned();
    assert_eq!(a["config"]["lockedCommit"], head);
    assert_eq!(a["availableCommit"], Value::Null);
    assert_eq!(
        names(&a),
        vec![
            ("review".into(), true, Value::Null),
            ("ship".into(), false, json!("reserved")),
            ("tdd".into(), true, Value::Null),
            ("grill-me".into(), false, Value::Null),
            ("twin".into(), false, json!("duplicate")),
            ("twin".into(), false, json!("duplicate")),
        ]
    );
    let files = entries(&root.join("config/skill-packs"));
    assert_eq!(files.len(), 1);
    let saved: Value = serde_json::from_str(
        &fs::read_to_string(root.join("config/skill-packs").join(&files[0])).unwrap(),
    )
    .unwrap();
    assert_eq!(saved["id"], a_id);
    assert_eq!(saved["config"]["lockedCommit"], head);
    assert_eq!(saved["config"]["enabledSkills"], json!(["tdd", "review"]));
    let hex = a_id.strip_prefix("skill-pack:").unwrap();
    assert_eq!(persisted_pack_repos(root), vec![format!("{hex}.git")]);

    let toggled = ok(
        &mut client,
        "skillPack.update",
        json!({"id":a_id,"config":{"name":"A","source":source,"lockedCommit":head,"enabledSkills":["tdd","grill-me"]}}),
    );
    assert_eq!(
        names(&toggled)
            .into_iter()
            .filter(|s| s.1)
            .map(|s| s.0)
            .collect::<Vec<_>>(),
        vec!["tdd", "grill-me"]
    );
    let missing = client.rpc(
        "skillPack.update",
        json!({"id":a_id,"config":{"name":"A","source":source,"lockedCommit":head,"enabledSkills":["nested"]}}),
    );
    assert_eq!(missing["error"]["code"], -32602, "{missing}");

    let plugin = root.join("claude-plugin");
    put(
        &plugin,
        &[
            (
                ".claude-plugin/plugin.json",
                "{\"name\":\"fixture\"}",
                0o644,
            ),
            ("commands/hello.md", "say hello", 0o644),
            ("skills/tdd/SKILL.md", &skill("tdd"), 0o644),
            ("skills/lint/SKILL.md", &skill("lint"), 0o644),
        ],
    );
    let plugin_source = json!({"kind":"directory","path":plugin});
    let preview = ok(&mut client, "skillPack.preview", plugin_source.clone());
    assert_eq!(
        names(&preview),
        vec![
            ("lint".into(), false, Value::Null),
            ("tdd".into(), false, json!(a_id))
        ]
    );
    let blocked = client.rpc(
        "skillPack.create",
        json!({"name":"B","source":plugin_source,"lockedCommit":null,"enabledSkills":["tdd","lint"]}),
    );
    assert_eq!(blocked["error"]["code"], 1004, "{blocked}");
    assert_eq!(blocked["error"]["data"]["names"], json!(["tdd"]));
    assert_eq!(entries(&root.join("config/skill-packs")).len(), 1);
    assert_eq!(persisted_pack_repos(root).len(), 1);

    let b = ok(
        &mut client,
        "skillPack.create",
        json!({"name":"B","source":plugin_source,"lockedCommit":null,"enabledSkills":["lint"]}),
    );
    assert_eq!(
        names(&b),
        vec![
            ("lint".into(), true, Value::Null),
            ("tdd".into(), false, json!(a_id))
        ]
    );
    let enable_clash = client.rpc(
        "skillPack.update",
        json!({"id":b["id"],"config":{"name":"B","source":plugin_source,"lockedCommit":b["config"]["lockedCommit"],"enabledSkills":["lint","tdd"]}}),
    );
    assert_eq!(
        enable_clash["error"]["data"]["names"],
        json!(["tdd"]),
        "{enable_clash}"
    );
    let mut viewer = Client::connect(root);
    viewer.handshake("viewer", None);
    let snapshot = ok(&mut viewer, "events.resume", json!({}));
    assert_eq!(
        snapshot["snapshot"]["skillPacks"].as_array().unwrap().len(),
        2
    );
    drop(viewer);

    ok(&mut client, "skillPack.delete", json!({"id":a_id}));
    assert_eq!(persisted_pack_repos(root).len(), 1);
    let b = ok(&mut client, "skillPack.get", json!({"id":b["id"]}));
    assert_eq!(names(&b)[1], ("tdd".into(), false, Value::Null));
}

#[test]
fn skill_pack_exposes_manual_only_and_recovers_legacy_cache_without_manual_only() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let folder = root.join("pack");
    put(
        &folder,
        &[
            (
                "auto/SKILL.md",
                "---\nname: auto\ndescription: Auto skill\n---\nbody\n",
                0o644,
            ),
            (
                "manual/SKILL.md",
                "---\nname: manual\ndescription: Manual skill\ndisable-model-invocation: true\n---\nbody\n",
                0o644,
            ),
        ],
    );
    let server = control(root, &[]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    let source = json!({"kind":"directory","path":folder});
    let preview = ok(&mut client, "skillPack.preview", source.clone());
    assert_eq!(preview["skills"][0]["name"], "auto");
    assert_eq!(preview["skills"][0]["manualOnly"], false);
    assert_eq!(preview["skills"][1]["name"], "manual");
    assert_eq!(preview["skills"][1]["manualOnly"], true);

    let pack = ok(
        &mut client,
        "skillPack.create",
        json!({"name":"Modes","source":source,"lockedCommit":null,"enabledSkills":["auto","manual"]}),
    );
    assert_eq!(pack["skills"][0]["manualOnly"], false);
    assert_eq!(pack["skills"][1]["manualOnly"], true);
    drop(client);
    drop(server);

    let db = rusqlite::Connection::open(root.join("state.sqlite3")).unwrap();
    db.execute(
        "UPDATE skill_pack_revisions SET skills=json_remove(skills,'$[0].manual_only','$[1].manual_only') WHERE pack=?",
        [pack["id"].as_str()],
    )
    .unwrap();
    let _server = control(root, &[]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    let reloaded = ok(&mut client, "skillPack.get", json!({"id":pack["id"]}));
    assert_eq!(reloaded["skills"][0]["manualOnly"], false);
    assert_eq!(reloaded["skills"][1]["manualOnly"], true);
}

#[test]
fn new_revision_is_offered_and_taken_only_when_pinned() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let repo = root.join("pack");
    let first = new_repo(&repo, &home, &[("tdd/SKILL.md", &skill("tdd"), 0o644)]);
    let folder = root.join("folder");
    put(&folder, &[("lint/SKILL.md", &skill("lint"), 0o644)]);
    let _server = control(root, &[("TROUPE_SKILL_PACK_CHECK_SECS", "1")]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    let pack = ok(
        &mut client,
        "skillPack.create",
        json!({"name":"git","source":{"kind":"git","url":repo},"lockedCommit":null,"enabledSkills":["tdd"]}),
    );
    let local = ok(
        &mut client,
        "skillPack.create",
        json!({"name":"dir","source":{"kind":"directory","path":folder},"lockedCommit":null,"enabledSkills":["lint"]}),
    );
    put(&repo, &[("grill/SKILL.md", &skill("grill"), 0o644)]);
    let second = commit_all(&repo, &home, "add grill");
    put(
        &folder,
        &[("lint/SKILL.md", "---\nname: lint\n---\nnew rules\n", 0o644)],
    );
    let mut offered = Value::Null;
    wait_for(Duration::from_secs(10), "available commits", || {
        let git_pack = ok(&mut client, "skillPack.get", json!({"id":pack["id"]}));
        let dir_pack = ok(&mut client, "skillPack.get", json!({"id":local["id"]}));
        offered = dir_pack["availableCommit"].clone();
        git_pack["availableCommit"] == second && offered.is_string()
    });
    let current = ok(&mut client, "skillPack.get", json!({"id":pack["id"]}));
    assert_eq!(current["config"]["lockedCommit"], first);
    assert_eq!(names(&current), vec![("tdd".into(), true, Value::Null)]);

    let pinned = ok(
        &mut client,
        "skillPack.pin",
        json!({"packId":pack["id"],"commit":second}),
    );
    assert_eq!(pinned["config"]["lockedCommit"], second);
    assert_eq!(pinned["availableCommit"], Value::Null);
    assert_eq!(
        names(&pinned),
        vec![
            ("grill".into(), false, Value::Null),
            ("tdd".into(), true, Value::Null)
        ]
    );
    let saved = entries(&root.join("config/skill-packs"))
        .into_iter()
        .map(|f| fs::read_to_string(root.join("config/skill-packs").join(f)).unwrap())
        .collect::<String>();
    assert!(saved.contains(&second));
    let local_pinned = ok(
        &mut client,
        "skillPack.pin",
        json!({"packId":local["id"],"commit":offered}),
    );
    assert_eq!(local_pinned["config"]["lockedCommit"], offered);
    assert_ne!(
        local_pinned["config"]["lockedCommit"],
        local["config"]["lockedCommit"]
    );
}

#[test]
fn directory_source_takes_skills_inside_nested_git_repositories() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let folder = root.join("folder");
    put(&folder, &[("plain/SKILL.md", &skill("plain"), 0o644)]);
    new_repo(
        &folder.join("cloned"),
        &home,
        &[("SKILL.md", &skill("cloned"), 0o644)],
    );
    put(&folder, &[("cloned/notes.md", "not committed", 0o644)]);
    new_repo(
        &folder.join("vendor/pack"),
        &home,
        &[("skills/deep/SKILL.md", &skill("deep"), 0o644)],
    );
    put(&folder, &[("many/SKILL.md", &skill("many"), 0o644)]);
    for i in 0..6000 {
        let path = folder.join(format!(
            "many/references/section-{i:05}-with-a-fairly-long-name.md"
        ));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }
    let _server = control(root, &[]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    let source = json!({"kind":"directory","path":folder});
    let preview = ok(&mut client, "skillPack.preview", source.clone());
    assert_eq!(
        names(&preview),
        vec![
            ("cloned".into(), false, Value::Null),
            ("many".into(), false, Value::Null),
            ("plain".into(), false, Value::Null),
            ("deep".into(), false, Value::Null),
        ]
    );
    assert_eq!(preview["skills"][3]["path"], "vendor/pack/skills/deep");
    let again = ok(&mut client, "skillPack.preview", source);
    assert_eq!(again["commit"], preview["commit"]);
}

#[test]
fn git_environment_of_the_caller_is_left_alone() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let caller = root.join("caller");
    new_repo(&caller, &home, &[("keep.txt", "keep", 0o644)]);
    let repo = root.join("pack");
    new_repo(&repo, &home, &[("tdd/SKILL.md", &skill("tdd"), 0o644)]);
    let folder = root.join("folder");
    put(&folder, &[("lint/SKILL.md", &skill("lint"), 0o644)]);
    let state = || {
        (
            git(&caller, &home, &["log", "--all", "--format=%H"]),
            git(&caller, &home, &["count-objects", "-v"]),
            git(&caller, &home, &["status", "--porcelain"]),
            fs::read(caller.join(".git/config")).unwrap(),
            fs::read(caller.join(".git/index")).unwrap(),
        )
    };
    let before = state();
    let git_dir = caller.join(".git");
    let index = git_dir.join("index");
    let _server = control(
        root,
        &[
            ("GIT_DIR", git_dir.to_str().unwrap()),
            ("GIT_INDEX_FILE", index.to_str().unwrap()),
            ("GIT_WORK_TREE", caller.to_str().unwrap()),
        ],
    );
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    ok(
        &mut client,
        "skillPack.create",
        json!({"name":"git","source":{"kind":"git","url":repo},"lockedCommit":null,"enabledSkills":["tdd"]}),
    );
    ok(
        &mut client,
        "skillPack.create",
        json!({"name":"dir","source":{"kind":"directory","path":folder},"lockedCommit":null,"enabledSkills":["lint"]}),
    );
    assert_eq!(state(), before);
}

#[test]
fn desktop_machine_is_not_turned_into_an_ssh_machine_by_skill_sync() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let db = rusqlite::Connection::open(root.join("state.sqlite3")).unwrap();
    db.execute_batch(
        "PRAGMA user_version=1;
      CREATE TABLE desktops(client TEXT PRIMARY KEY,machine TEXT NOT NULL);
      CREATE TABLE events(sequence INTEGER PRIMARY KEY AUTOINCREMENT,event TEXT NOT NULL,created INTEGER NOT NULL);",
    )
    .unwrap();
    let desk = json!({"id":"machine:desk","address":{"kind":"desktop","clientId":"desk"},
        "config":{"name":"Desktop","canSleep":true},"setup":{"kind":"ready"},
        "connection":"offline","hcMachineId":"local-hc","hcVersionStatus":"unknown","cliHealth":[],"toolHealth":[]});
    db.execute("INSERT INTO desktops VALUES('desk',?1)", [desk.to_string()])
        .unwrap();
    drop(db);
    let _server = control(root, &[]);
    let mut client = Client::connect(root);
    client.handshake("viewer", None);
    let profile = ok(
        &mut client,
        "machineProfile.create",
        json!({"name":"empty","skills":[]}),
    );
    let synced = ok(
        &mut client,
        "machine.syncSkills",
        json!({"machineId":"machine:desk","profileId":profile["id"]}),
    );
    assert_eq!(synced["config"]["profileId"], profile["id"]);
    let machines = ok(&mut client, "machine.list", json!({}));
    assert_eq!(machines.as_array().unwrap().len(), 1, "{machines}");
    assert_eq!(machines[0]["address"]["kind"], "desktop");
    assert_eq!(machines[0]["config"]["profileId"], profile["id"]);
    let db = rusqlite::Connection::open(root.join("state.sqlite3")).unwrap();
    let ssh: i64 = db
        .query_row("SELECT count(*) FROM ssh_machines", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ssh, 0);
}

#[cfg(target_os = "linux")]
mod remote {
    use super::*;
    use troupe_testkit::HcSession;

    fn script(path: &Path, source: &str) {
        fs::write(path, source).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    struct Writable(PathBuf);
    impl Drop for Writable {
        fn drop(&mut self) {
            let _ = Command::new("chmod")
                .arg("-R")
                .arg("u+w")
                .arg(&self.0)
                .status();
        }
    }

    pub struct Rig {
        writable: Writable,
        pub control: HcSession,
        pub remote: HcSession,
        pub dir: TempDir,
    }

    impl Rig {
        pub fn new() -> Self {
            let control = HcSession::start().unwrap();
            let remote = HcSession::start().unwrap();
            let bin = control.root().join("bin");
            fs::create_dir_all(&bin).unwrap();
            let environment: Vec<_> = remote
                .command("sh")
                .get_envs()
                .map(|(k, v)| {
                    format!(
                        "{}='{}'",
                        k.to_string_lossy(),
                        v.unwrap().to_string_lossy().replace('\'', "'\\''")
                    )
                })
                .collect();
            script(
                &bin.join("ssh"),
                &format!(
                    "#!/bin/sh\nfor last do :; done\nexec env -i {} sh -c \"$last\"\n",
                    environment.join(" ")
                ),
            );
            for cli in ["claude", "codex", "agy"] {
                fs::write(
                    remote.root().join(format!("{cli}.json")),
                    json!({"version":"9.9.9","logged_in":true,"steps":[]}).to_string(),
                )
                .unwrap();
            }
            Self {
                writable: Writable(remote.root().to_owned()),
                control,
                remote,
                dir: TempDir::new().unwrap(),
            }
        }

        pub fn start(&self, extra: &[(&str, &str)]) -> Process {
            let mut cmd = self.control.command("sh");
            cmd.env("TROUPE_DATA_DIR", self.dir.path())
                .env("TROUPE_CONFIG_DIR", self.dir.path().join("config"))
                .args([
                    "-c",
                    "umask 077; exec \"$0\" control",
                    env!("CARGO_BIN_EXE_trp"),
                ]);
            for (key, value) in extra {
                cmd.env(key, value);
            }
            start_command(self.dir.path(), &mut cmd)
        }

        pub fn troupe(&self) -> PathBuf {
            self.remote.root().join(".local/share/troupe")
        }

        pub fn close(self) {
            let Self {
                writable,
                control,
                remote,
                dir,
            } = self;
            drop(writable);
            control.close().unwrap();
            remote.close().unwrap();
            drop(dir);
        }
    }

    pub fn add_machine(client: &mut Client) -> Value {
        let m = ok(
            client,
            "machine.create",
            json!({"address":{"kind":"ssh","host":"worker"},"config":{"name":"Worker","canSleep":false}}),
        );
        assert_eq!(m["connection"], "online", "{m}");
        m
    }

    #[test]
    fn machine_delete_confirms_and_removes_remote_registrations_and_owned_trust() {
        let rig = Rig::new();
        let server = rig.start(&[]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let machine = add_machine(&mut client);
        let home = rig.remote.root();
        let core = machine["hcMachineId"].as_str().unwrap();
        fs::create_dir_all(home.join("bin")).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), home.join("bin/trp")).unwrap();
        for cli in ["claude", "agy", "codex"] {
            script(
                &home.join("bin").join(cli),
                include_str!("support/oauth_cli.py"),
            );
        }
        let mut profile = fs::read_to_string(home.join(".profile")).unwrap_or_default();
        profile.push_str("export PATH=\"$HOME/bin:$PATH\"\n");
        fs::write(home.join(".profile"), profile).unwrap();
        let claude = home.join(".claude.json");
        let agy = home.join(".gemini/config/mcp_config.json");
        let codex = home.join(".codex/config.toml");
        fs::create_dir_all(agy.parent().unwrap()).unwrap();
        fs::create_dir_all(codex.parent().unwrap()).unwrap();
        fs::write(&claude,json!({"mcpServers":{"troupe-one":{},"mine":{}},
            "projects":{"/repo":{"hasTrustDialogAccepted":true,"other":1},"/user":{"hasTrustDialogAccepted":true}}}).to_string()).unwrap();
        fs::write(
            &agy,
            json!({"mcpServers":{"troupe-two":{},"mine":{}}}).to_string(),
        )
        .unwrap();
        fs::write(&codex,"[mcp_servers.troupe-three]\ncommand = 'x'\n[mcp_servers.mine]\ncommand = 'y'\n[projects.'/repo']\ntrust_level = 'trusted' # troupe\n[projects.'/user']\ntrust_level = 'trusted'\n").unwrap();
        let db = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3")).unwrap();
        for owner in ["project:one", "project:two"] {
            db.execute(
                "INSERT INTO claude_trust(machine,path,owner) VALUES(?,?,?)",
                rusqlite::params![core, "/repo", owner],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO codex_trust(machine,config,path,owner) VALUES(?,?,?,?)",
            rusqlite::params![core, codex.to_str().unwrap(), "/repo", "project:one"],
        )
        .unwrap();
        let denied = client.rpc("machine.delete", json!({"id":machine["id"]}));
        assert_eq!(denied["error"]["code"], 1003, "{denied}");
        assert!(
            denied["error"]["data"]["reason"]
                .as_str()
                .unwrap()
                .contains("Worker")
        );
        ok(
            &mut client,
            "machine.delete",
            json!({"id":machine["id"],"confirmOauth":true}),
        );
        let claude: Value = serde_json::from_slice(&fs::read(claude).unwrap()).unwrap();
        assert_eq!(
            claude,
            json!({"mcpServers":{"mine":{}},"projects":{"/repo":{"other":1},"/user":{"hasTrustDialogAccepted":true}}})
        );
        let agy: Value = serde_json::from_slice(&fs::read(agy).unwrap()).unwrap();
        assert_eq!(agy, json!({"mcpServers":{"mine":{}}}));
        let codex = fs::read_to_string(codex).unwrap();
        assert!(!codex.contains("/repo"));
        assert!(codex.contains("/user") && codex.contains("mcp_servers.mine"));
        assert!(!codex.contains("troupe-three"));
        drop(client);
        drop(server);
        rig.close();
    }

    fn offline_deletes(remove_machine: bool) {
        let rig = Rig::new();
        let server = rig.start(&[]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let machine = add_machine(&mut client);
        let core = machine["hcMachineId"].as_str().unwrap();
        let project = ok(
            &mut client,
            "project.create",
            json!({"name":"repo","repository":"team/repo","integrationBranch":"main","hostingUrl":"","worktreeRoot":"/wt","repositories":[{"machineId":machine["id"],"path":"/repo"}],"primaryMachineId":machine["id"],"rules":""}),
        );
        let plugin = ok(
            &mut client,
            "plugin.create",
            json!({"name":"tool","roles":{"kind":"all"},"endpoint":{"kind":"http","url":"http://localhost/mcp","headerEnv":{}},"auth":{"kind":"oauth"}}),
        );
        let name = format!(
            "troupe-{}",
            plugin["id"].as_str().unwrap().trim_start_matches("plugin:")
        );
        let db = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3")).unwrap();
        db.execute(
            "INSERT INTO agy_registrations(machine,name) VALUES(?,?)",
            rusqlite::params![machine["id"].as_str().unwrap(), name],
        )
        .unwrap();
        db.execute(
            "INSERT INTO claude_trust(machine,path,owner) VALUES(?,?,?)",
            rusqlite::params![core, "/repo", project["id"].as_str().unwrap()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO codex_trust(machine,config,path,owner) VALUES(?,?,?,?)",
            rusqlite::params![
                core,
                rig.remote
                    .root()
                    .join(".codex/config.toml")
                    .to_str()
                    .unwrap(),
                "/machine",
                "project:another"
            ],
        )
        .unwrap();
        let home = rig.remote.root();
        fs::create_dir_all(home.join("bin")).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), home.join("bin/trp")).unwrap();
        for cli in ["claude", "agy"] {
            script(
                &home.join("bin").join(cli),
                include_str!("support/oauth_cli.py"),
            );
        }
        let mut profile = fs::read_to_string(home.join(".profile")).unwrap_or_default();
        profile.push_str("export PATH=\"$HOME/bin:$PATH\"\n");
        fs::write(home.join(".profile"), profile).unwrap();
        let claude = home.join(".claude.json");
        let agy = home.join(".gemini/config/mcp_config.json");
        let codex = home.join(".codex/config.toml");
        fs::create_dir_all(agy.parent().unwrap()).unwrap();
        fs::create_dir_all(codex.parent().unwrap()).unwrap();
        fs::write(
            &claude,
            json!({"mcpServers":{"troupe-legacy":{},"mine":{}},"projects":{"/repo":{"hasTrustDialogAccepted":true}}}).to_string(),
        )
        .unwrap();
        fs::write(&agy, json!({"mcpServers":{&name:{}}}).to_string()).unwrap();
        fs::write(
            &codex,
            "[projects.'/machine']\ntrust_level = 'trusted' # troupe\n",
        )
        .unwrap();
        let routes = rig
            .control
            .hc()
            .args(["machine", "ls", "--json"])
            .output()
            .unwrap();
        let routes: Value = serde_json::from_slice(&routes.stdout).unwrap();
        let route = routes["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == core)
            .unwrap()["name"]
            .as_str()
            .unwrap();
        assert!(
            rig.control
                .hc()
                .args(["machine", "rm", "--", route])
                .status()
                .unwrap()
                .success()
        );
        for (method, id) in [
            ("plugin.delete", &plugin["id"]),
            ("project.delete", &project["id"]),
        ] {
            ok(&mut client, method, json!({"id":id}));
        }
        if remove_machine {
            let warning = client.rpc("machine.delete", json!({"id":machine["id"]}));
            assert_eq!(warning["error"]["code"], 1003);
            ok(
                &mut client,
                "machine.delete",
                json!({"id":machine["id"],"confirmOauth":true}),
            );
        }
        for (method, id) in [
            ("plugin.get", &plugin["id"]),
            ("project.get", &project["id"]),
        ] {
            assert!(client.rpc(method, json!({"id":id}))["error"].is_object());
        }
        assert_eq!(
            client.rpc("machine.get", json!({"id":machine["id"]}))["error"].is_object(),
            remove_machine
        );
        assert!(fs::read_to_string(&agy).unwrap().contains(&name));
        assert!(fs::read_to_string(&claude).unwrap().contains("/repo"));
        drop(client);
        drop(server);
        let _route = rig.control.add_remote("back", &rig.remote).unwrap();
        let _server = rig.start(&[]);
        wait_for(Duration::from_secs(15), "deferred cleanup", || {
            !fs::read_to_string(&agy).unwrap().contains(&name)
                && !fs::read_to_string(&claude).unwrap().contains("/repo")
                && fs::read_to_string(&claude)
                    .unwrap()
                    .contains("troupe-legacy")
                    != remove_machine
                && fs::read_to_string(&codex).unwrap().contains("/machine") != remove_machine
                && db
                    .query_row(
                        "SELECT count(*) FROM pending_plugin_cleanup WHERE owner=?1 OR owner=?2",
                        rusqlite::params![
                            project["id"].as_str().unwrap(),
                            plugin["id"].as_str().unwrap()
                        ],
                        |r| r.get::<_, i64>(0),
                    )
                    .unwrap()
                    == 0
        });
    }

    #[test]
    fn offline_deletes_finish_and_reconnect_after_restart_cleans_the_remote() {
        offline_deletes(true);
    }

    #[test]
    fn offline_plugin_and_project_cleanup_preserve_the_registered_machine() {
        offline_deletes(false);
    }

    #[test]
    fn readding_a_machine_can_install_trp_before_replaying_its_cleanup() {
        let rig = Rig::new();
        let artifacts = rig.dir.path().join("bin");
        fs::create_dir(&artifacts).unwrap();
        std::os::unix::fs::symlink(
            env!("CARGO_BIN_EXE_trp"),
            rig.remote.root().join("fixture-trp"),
        )
        .unwrap();
        let arch = std::env::consts::ARCH;
        script(
            &artifacts.join(format!("trp-{arch}-unknown-linux-musl")),
            "#!/bin/sh\nexec \"$HOME/fixture-trp\" \"$@\"\n",
        );
        let server = rig.start(&[("TROUPE_TRP_BIN_DIR", artifacts.to_str().unwrap())]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let original = add_machine(&mut client);
        let core = original["hcMachineId"].as_str().unwrap();
        let config = rig.remote.root().join(".claude.json");
        fs::write(&config, json!({"projects":{"/old":{"hasTrustDialogAccepted":true},"/mine":{"hasTrustDialogAccepted":true}}}).to_string()).unwrap();
        let db = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3")).unwrap();
        db.execute(
            "INSERT INTO claude_trust(machine,path,owner) VALUES(?,?,?)",
            rusqlite::params![core, "/old", "project:removed"],
        )
        .unwrap();
        assert!(
            rig.control
                .hc()
                .args(["machine", "rm", "--", "worker"])
                .output()
                .unwrap()
                .status
                .success()
        );
        ok(
            &mut client,
            "machine.delete",
            json!({"id":original["id"],"confirmOauth":true}),
        );
        let added = add_machine(&mut client);
        assert_ne!(added["id"], original["id"]);
        assert_eq!(added["hcMachineId"], core);
        assert_eq!(added["setup"]["kind"], "confirmInstall");
        let installed = ok(
            &mut client,
            "machine.install",
            json!({"machineId":added["id"],"tools":["trp"]}),
        );
        assert_eq!(installed["setup"]["kind"], "ready");
        assert!(fs::read_to_string(&config).unwrap().contains("/mine"));
        wait_for(Duration::from_secs(15), "cleanup after install", || {
            db.query_row(
                "SELECT count(*) FROM pending_plugin_cleanup WHERE core=?",
                [core],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
                == 0
        });
        assert!(!fs::read_to_string(&config).unwrap().contains("/old"));
        let pending: i64 = db
            .query_row(
                "SELECT count(*) FROM pending_plugin_cleanup WHERE core=?",
                [core],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 0);
        let checked = ok(&mut client, "machine.check", json!({"id":added["id"]}));
        assert_eq!(checked["connection"], "online");
        drop(client);
        drop(server);
        rig.close();
    }

    #[test]
    fn machine_check_still_reports_health_while_a_plugin_removal_is_pending() {
        let rig = Rig::new();
        fs::create_dir_all(rig.remote.root().join(".local/bin")).unwrap();
        std::os::unix::fs::symlink(
            env!("CARGO_BIN_EXE_trp"),
            rig.remote.root().join(".local/bin/trp"),
        )
        .unwrap();
        let server = rig.start(&[]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let machine = add_machine(&mut client);
        let plugin = ok(
            &mut client,
            "plugin.create",
            json!({"name":"example","roles":{"kind":"all"},
            "endpoint":{"kind":"stdio","command":"mcp","args":[]},"auth":{"kind":"none"}}),
        );
        let name = format!(
            "troupe-{}",
            plugin["id"].as_str().unwrap().trim_start_matches("plugin:")
        );
        let db = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3")).unwrap();
        db.execute(
            "INSERT INTO agy_registrations(machine,name) VALUES(?,?)",
            rusqlite::params![machine["id"].as_str().unwrap(), name],
        )
        .unwrap();
        let config = rig.remote.root().join(".gemini/config/mcp_config.json");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, "invalid config").unwrap();
        assert!(
            rig.control
                .hc()
                .args(["machine", "rm", "--", "worker"])
                .output()
                .unwrap()
                .status
                .success()
        );
        ok(&mut client, "plugin.delete", json!({"id":plugin["id"]}));
        let checked = ok(&mut client, "machine.check", json!({"id":machine["id"]}));
        assert_eq!(checked["setup"]["kind"], "ready");
        assert_eq!(checked["connection"], "online");
        assert_eq!(checked["hcMachineId"], machine["hcMachineId"]);
        let owed: i64 = db
            .query_row(
                "SELECT count(*) FROM pending_plugin_cleanup WHERE owner=?",
                [plugin["id"].as_str().unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(owed, 1);
        drop(client);
        drop(server);
        rig.close();
    }

    #[test]
    fn rejoining_with_failed_cleanup_preserves_new_and_replaced_registrations() {
        let rig = Rig::new();
        let home = rig.remote.root();
        fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), home.join(".local/bin/trp")).unwrap();
        fs::create_dir_all(home.join("bin")).unwrap();
        for cli in ["agy", "claude"] {
            script(
                &home.join("bin").join(cli),
                include_str!("support/oauth_cli.py"),
            );
        }
        fs::write(home.join(".profile"), "export PATH=\"$HOME/bin:$PATH\"\n").unwrap();
        let server = rig.start(&[]);
        let mut c = Client::connect(rig.dir.path());
        c.handshake("desk", None);
        let old = add_machine(&mut c);
        let core = old["hcMachineId"].as_str().unwrap();
        let plugin = ok(
            &mut c,
            "plugin.create",
            json!({"name":"Renew","roles":{"kind":"all"},"endpoint":{"kind":"http","url":"http://localhost/mcp","headerEnv":{}},"auth":{"kind":"oauth"}}),
        );
        let login_name = format!(
            "troupe-{}",
            plugin["id"].as_str().unwrap().trim_start_matches("plugin:")
        );
        let retired_plugin = ok(
            &mut c,
            "plugin.create",
            json!({"name":"Old","roles":{"kind":"all"},"endpoint":{"kind":"stdio","command":"mcp","args":[]},"auth":{"kind":"none"}}),
        );
        let replaced = format!(
            "troupe-{}",
            retired_plugin["id"]
                .as_str()
                .unwrap()
                .trim_start_matches("plugin:")
        );
        let claude = home.join(".claude.json");
        fs::write(
            &claude,
            json!({"mcpServers":{&login_name:{"type":"http","url":"http://localhost/mcp"}}})
                .to_string(),
        )
        .unwrap();
        let agy = home.join(".gemini/config/mcp_config.json");
        fs::create_dir_all(agy.parent().unwrap()).unwrap();
        fs::write(&agy,json!({"mcpServers":{"troupe-old":{"command":"old"},&replaced:{"command":"old"},"mine":{}}}).to_string()).unwrap();
        let db = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3")).unwrap();
        db.execute(
            "INSERT INTO oauth_registrations(core,name,url) VALUES(?,?,?)",
            rusqlite::params![core, login_name, "http://localhost/mcp"],
        )
        .unwrap();
        db.execute(
            "INSERT INTO agy_registrations(machine,name) VALUES(?,?)",
            rusqlite::params![old["id"].as_str().unwrap(), replaced],
        )
        .unwrap();
        let profile = home.join(".codex/work.config.toml");
        fs::create_dir_all(profile.parent().unwrap()).unwrap();
        fs::write(&profile, "invalid config").unwrap();
        let trust = |path: &str, owner: &str| {
            db.execute(
                "INSERT INTO codex_trust(machine,config,path,owner) VALUES(?,?,?,?)",
                rusqlite::params![core, profile.to_str().unwrap(), path, owner],
            )
            .unwrap();
        };
        trust("/old", "project:old");
        trust("/shared", "project:old");
        fs::write(home.join("deny-remove"), "").unwrap();
        assert!(
            rig.control
                .hc()
                .args(["machine", "rm", "--", "worker"])
                .output()
                .unwrap()
                .status
                .success()
        );
        ok(&mut c, "plugin.delete", json!({"id":retired_plugin["id"]}));
        ok(
            &mut c,
            "machine.delete",
            json!({"id":old["id"],"confirmOauth":true}),
        );
        let new = add_machine(&mut c);
        assert_ne!(old["id"], new["id"]);
        assert_eq!(new["hcMachineId"], core);
        let terminal = ok(
            &mut c,
            "plugin.login",
            json!({"pluginId":plugin["id"],"machineId":new["id"],"cli":"claude"}),
        );
        let addr = terminal["hcTerminalId"].as_str().unwrap();
        wait_for(Duration::from_secs(10), "callback prompt", || {
            let output = rig.control.hc().args(["read", addr]).output().unwrap();
            String::from_utf8_lossy(&output.stdout).contains("Paste callback")
        });
        assert!(
            rig.control
                .hc()
                .args(["send", addr, "http://localhost/callback?code=fixture"])
                .output()
                .unwrap()
                .status
                .success()
        );
        wait_for(Duration::from_secs(5), "renewed authorization", || {
            home.join("claude-authorized").exists()
        });
        trust("/shared", "project:new");
        trust("/new", "project:new");
        fs::write(
            &profile,
            ["/old", "/shared", "/new"]
                .iter()
                .map(|p| format!("[projects.'{p}']\ntrust_level = 'trusted' # troupe\n"))
                .collect::<String>(),
        )
        .unwrap();
        fs::write(&agy,json!({"mcpServers":{"troupe-old":{"command":"old"},&replaced:{"command":"new"},"troupe-fresh":{},"mine":{}}}).to_string()).unwrap();
        drop(c);
        drop(server);
        fs::remove_file(home.join("deny-remove")).unwrap();
        let server = rig.start(&[]);
        let mut c = Client::connect(rig.dir.path());
        c.handshake("desk", None);
        wait_for(Duration::from_secs(15), "old registrations removed", || {
            db.query_row(
                "SELECT count(*) FROM pending_plugin_cleanup WHERE core=?",
                [core],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
                == 0
        });
        let trust_config = fs::read_to_string(profile).unwrap();
        assert!(!trust_config.contains("/old"));
        assert!(trust_config.contains("/shared") && trust_config.contains("/new"));
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&agy).unwrap()).unwrap()["mcpServers"],
            json!({&replaced:{"command":"new"},"troupe-fresh":{},"mine":{}})
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&claude).unwrap()).unwrap()["mcpServers"]
                [&login_name]["url"],
            "http://localhost/mcp"
        );
        assert_eq!(
            ok(&mut c, "machine.check", json!({"id":new["id"]}))["connection"],
            "online"
        );
        drop(c);
        drop(server);
        rig.close();
    }

    pub fn statuses(client: &mut Client, pack: &Value) -> Vec<(String, String, String)> {
        let pack = ok(client, "skillPack.get", json!({"id":pack["id"]}));
        pack["installations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["skill"].as_str().unwrap().to_owned(),
                    i["cli"].as_str().unwrap().to_owned(),
                    i["status"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    pub fn sha256(path: &Path) -> String {
        let out = Command::new("sha256sum").arg(path).output().unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_owned()
    }

    pub fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
    }

    pub fn tree(root: &Path) -> Vec<(String, u32, String)> {
        let mut out = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.file_name().unwrap() == ".git" {
                    continue;
                }
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                let meta = fs::symlink_metadata(&path).unwrap();
                let content = if meta.is_dir() {
                    pending.push(path.clone());
                    "dir".to_owned()
                } else if meta.file_type().is_symlink() {
                    format!("->{}", fs::read_link(&path).unwrap().display())
                } else {
                    sha256(&path)
                };
                let mode = mode(&path);
                out.push((rel, mode, content));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn synced_copies_match_the_source_are_read_only_and_leave_with_the_machine() {
        let rig = Rig::new();
        let home = rig.dir.path().join("git-home");
        fs::create_dir_all(&home).unwrap();
        let repo = rig.dir.path().join("pack");
        new_repo(
            &repo,
            &home,
            &[
                ("skills/a/SKILL.md", &skill("a"), 0o644),
                ("skills/a/scripts/run.sh", "#!/bin/sh\necho run\n", 0o755),
                (
                    "skills/a/.gitattributes",
                    "crlf.txt text eol=crlf\ndropped.txt export-ignore\n",
                    0o644,
                ),
                ("skills/a/crlf.txt", "one\ntwo\n", 0o644),
                ("skills/a/dropped.txt", "kept", 0o644),
                ("skills/b/SKILL.md", &skill("b"), 0o644),
                ("skills/c/SKILL.md", &skill("c"), 0o644),
            ],
        );
        let big = repo.join("skills/a/data.bin");
        assert!(
            Command::new("head")
                .args(["-c", "9437184", "/dev/urandom"])
                .stdout(fs::File::create(&big).unwrap())
                .status()
                .unwrap()
                .success()
        );
        let first = commit_all(&repo, &home, "large payload");
        let folder = rig.dir.path().join("folder");
        put(
            &folder,
            &[
                ("d/SKILL.md", &skill("d"), 0o644),
                ("d/run.sh", "#!/bin/sh\n", 0o755),
                (
                    "d/.gitattributes",
                    "crlf.txt text eol=crlf\ndropped.txt export-ignore\n",
                    0o644,
                ),
                ("d/crlf.txt", "one\ntwo\n", 0o644),
                ("d/dropped.txt", "kept", 0o644),
            ],
        );
        std::os::unix::fs::symlink("SKILL.md", folder.join("d/alias.md")).unwrap();
        new_repo(
            &folder.join("d/vendored"),
            &home,
            &[("notes.md", "inside a nested repository", 0o644)],
        );
        let user = rig.remote.root();
        put(
            user,
            &[
                (".claude/skills/b/SKILL.md", &skill("b"), 0o644),
                (".agents/skills/mine/SKILL.md", &skill("mine"), 0o644),
            ],
        );
        fs::create_dir_all(user.join(".agents/skills")).unwrap();
        std::os::unix::fs::symlink(
            rig.troupe().join("skills/a"),
            user.join(".agents/skills/troupe-a"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            rig.troupe().join("skills/b"),
            user.join(".agents/skills/troupe-b"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            user.join(".agents/skills/mine"),
            user.join(".agents/skills/troupe-user"),
        )
        .unwrap();

        let _server = rig.start(&[("TROUPE_SKILL_PACK_CHECK_SECS", "1")]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let machine = add_machine(&mut client);
        let pack = ok(
            &mut client,
            "skillPack.create",
            json!({"name":"P","source":{"kind":"git","url":repo},"lockedCommit":null,"enabledSkills":["a","b"]}),
        );
        assert_eq!(pack["config"]["lockedCommit"], first);
        let local = ok(
            &mut client,
            "skillPack.create",
            json!({"name":"L","source":{"kind":"directory","path":folder},"lockedCommit":null,"enabledSkills":["d"]}),
        );
        let profile = ok(
            &mut client,
            "machineProfile.create",
            json!({"name":"dev","skills":[{"packId":pack["id"],"skill":"a"},{"packId":pack["id"],"skill":"b"},{"packId":pack["id"],"skill":"c"},{"packId":local["id"],"skill":"d"}]}),
        );
        let synced = ok(
            &mut client,
            "machine.syncSkills",
            json!({"machineId":machine["id"],"profileId":profile["id"]}),
        );
        assert_eq!(synced["config"]["profileId"], profile["id"]);

        let skills = rig.troupe().join("skills");
        assert_eq!(entries(&skills), vec!["a", "b", "d"]);
        for (source, copy) in [
            (repo.join("skills/a"), skills.join("a")),
            (repo.join("skills/b"), skills.join("b")),
            (folder.join("d"), skills.join("d")),
        ] {
            let expected: Vec<_> = tree(&source)
                .into_iter()
                .map(|(path, mode, content)| {
                    let mode = if content == "dir" {
                        0o555
                    } else if content.starts_with("->") {
                        mode
                    } else {
                        mode & !0o222
                    };
                    (path, mode, content)
                })
                .collect();
            assert_eq!(tree(&copy), expected, "{}", copy.display());
        }
        assert!(skills.join("a/dropped.txt").exists());
        assert!(skills.join("d/vendored/notes.md").exists());
        assert!(!skills.join("d/vendored/.git").exists());
        assert_eq!(
            fs::write(skills.join("a/SKILL.md"), "changed")
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            fs::write(skills.join("a/new.txt"), "x").unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(entries(&rig.troupe().join("uploads")).is_empty());
        assert_eq!(
            statuses(&mut client, &pack),
            [
                ("a", "claude", "synced"),
                ("a", "codex", "synced"),
                ("a", "agy", "synced"),
                ("b", "claude", "conflict"),
                ("b", "codex", "synced"),
                ("b", "agy", "synced")
            ]
            .map(|(s, c, v)| (s.into(), c.into(), v.into()))
            .to_vec()
        );
        assert!(fs::symlink_metadata(user.join(".agents/skills/troupe-a")).is_err());
        assert!(fs::symlink_metadata(user.join(".agents/skills/troupe-b")).is_err());
        assert!(fs::symlink_metadata(user.join(".agents/skills/troupe-d")).is_err());
        assert!(fs::symlink_metadata(user.join(".agents/skills/troupe-user")).is_ok());

        ok(
            &mut client,
            "machineProfile.update",
            json!({"id":profile["id"],"config":{"name":"dev","skills":[{"packId":pack["id"],"skill":"a"},{"packId":local["id"],"skill":"d"}]}}),
        );
        wait_for(Duration::from_secs(15), "copy of b removed", || {
            !skills.join("b").exists() && !rig.troupe().join("skill-revisions/b").exists()
        });
        assert!(fs::symlink_metadata(user.join(".agents/skills/troupe-a")).is_err());
        assert!(fs::symlink_metadata(user.join(".agents/skills/troupe-user")).is_ok());
        assert!(!rig.troupe().join("skill-revisions/b").exists());
        wait_for(Duration::from_secs(10), "b leaves the statuses", || {
            statuses(&mut client, &pack).iter().all(|s| s.0 == "a")
        });
        ok(&mut client, "skillPack.delete", json!({"id":local["id"]}));
        wait_for(Duration::from_secs(15), "copy of d removed", || {
            !skills.join("d").exists()
        });
        assert_eq!(entries(&skills), vec!["a"]);

        put(
            &repo,
            &[(
                "skills/a/SKILL.md",
                "---\nname: a\n---\nsecond revision\n",
                0o644,
            )],
        );
        let second = commit_all(&repo, &home, "update a");
        wait_for(Duration::from_secs(10), "new revision", || {
            ok(&mut client, "skillPack.get", json!({"id":pack["id"]}))["availableCommit"] == second
        });
        assert_eq!(statuses(&mut client, &pack)[0].2, "synced");
        ok(
            &mut client,
            "skillPack.pin",
            json!({"packId":pack["id"],"commit":second}),
        );
        wait_for(Duration::from_secs(15), "updated copy", || {
            fs::read_to_string(skills.join("a/SKILL.md"))
                .unwrap_or_default()
                .contains("second revision")
                && statuses(&mut client, &pack)[0].2 == "synced"
        });
        assert_eq!(mode(&skills.join("a/SKILL.md")), 0o444);
        assert_eq!(mode(&skills.join("a")), 0o555);

        std::os::unix::fs::symlink(
            rig.troupe().join("skills/a"),
            user.join(".agents/skills/troupe-legacy"),
        )
        .unwrap();
        let removed = client.rpc("machine.delete", json!({"id":machine["id"]}));
        assert_eq!(removed["result"]["paths"], json!([]), "{removed}");
        assert!(removed["result"].get("warning").is_none(), "{removed}");
        assert!(!skills.exists());
        assert!(fs::symlink_metadata(user.join(".agents/skills/troupe-legacy")).is_err());
        assert!(fs::symlink_metadata(user.join(".agents/skills/troupe-user")).is_ok());
        assert!(user.join(".agents/skills/mine/SKILL.md").exists());
        assert!(user.join(".claude/skills/b/SKILL.md").exists());
        assert!(statuses(&mut client, &pack).is_empty());
        drop(client);
        drop(_server);
        rig.close();
    }

    #[test]
    fn codex_sync_reclaims_legacy_links_preserves_user_files_and_reports_conflicts() {
        let rig = Rig::new();
        let home = rig.dir.path().join("git-home");
        fs::create_dir_all(&home).unwrap();
        let repo = rig.dir.path().join("pack");
        new_repo(
            &repo,
            &home,
            &[
                ("x/SKILL.md", &skill("x"), 0o644),
                ("y/SKILL.md", &skill("y"), 0o644),
                ("z/SKILL.md", &skill("z"), 0o644),
                ("w/SKILL.md", &skill("w"), 0o644),
            ],
        );
        let user = rig.remote.root();
        put(
            user,
            &[
                (".codex/skills/w/SKILL.md", "user w", 0o644),
                (
                    ".profile",
                    "(i=0; while [ ! -e \"$HOME/release\" ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done) &\n",
                    0o644,
                ),
                (".agents/skills/y/SKILL.md", "user y", 0o644),
                (".agents/skills/troupe-z/SKILL.md", "user z", 0o644),
                (".gemini/config/skills/x/SKILL.md", "user x", 0o644),
            ],
        );
        let links = user.join(".agents/skills");
        let skills = rig.troupe().join("skills");
        std::os::unix::fs::symlink(skills.join("y"), links.join("troupe-y")).unwrap();
        std::os::unix::fs::symlink(skills.join("orphan"), links.join("troupe-orphan")).unwrap();
        std::os::unix::fs::symlink(links.join("y"), links.join("troupe-user-link")).unwrap();

        let _server = rig.start(&[]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let machine = add_machine(&mut client);
        let pack = ok(
            &mut client,
            "skillPack.create",
            json!({"name":"P","source":{"kind":"git","url":repo},"lockedCommit":null,"enabledSkills":["w","x","y","z"]}),
        );
        let profile = ok(
            &mut client,
            "machineProfile.create",
            json!({"name":"dev","skills":(["w","x","y","z"].map(|s| json!({"packId":pack["id"],"skill":s})))}),
        );
        let started = std::time::Instant::now();
        ok(
            &mut client,
            "machine.syncSkills",
            json!({"machineId":machine["id"],"profileId":profile["id"]}),
        );
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "sync waited {:?} for a background process the login profile started",
            started.elapsed()
        );

        assert!(fs::symlink_metadata(links.join("troupe-x")).is_err());
        assert!(fs::symlink_metadata(links.join("troupe-y")).is_err());
        assert!(fs::symlink_metadata(links.join("troupe-w")).is_err());
        assert!(fs::symlink_metadata(links.join("troupe-orphan")).is_err());
        assert_eq!(
            fs::read_link(links.join("troupe-user-link")).unwrap(),
            links.join("y")
        );
        assert_eq!(
            fs::read_to_string(links.join("troupe-z/SKILL.md")).unwrap(),
            "user z"
        );
        assert_eq!(
            statuses(&mut client, &pack),
            [
                ("w", "claude", "synced"),
                ("w", "codex", "conflict"),
                ("w", "agy", "synced"),
                ("x", "claude", "synced"),
                ("x", "codex", "synced"),
                ("x", "agy", "conflict"),
                ("y", "claude", "synced"),
                ("y", "codex", "conflict"),
                ("y", "agy", "synced"),
                ("z", "claude", "synced"),
                ("z", "codex", "synced"),
                ("z", "agy", "synced")
            ]
            .map(|(s, c, v)| (s.into(), c.into(), v.into()))
            .to_vec()
        );

        ok(&mut client, "skillPack.delete", json!({"id":pack["id"]}));
        wait_for(
            Duration::from_secs(15),
            "copies leave with the pack",
            || entries(&skills).is_empty(),
        );
        assert_eq!(entries(&skills), Vec::<String>::new());
        assert_eq!(entries(&links), vec!["troupe-user-link", "troupe-z", "y"]);
        assert_eq!(
            fs::read_to_string(links.join("y/SKILL.md")).unwrap(),
            "user y"
        );
        assert_eq!(
            fs::read_to_string(links.join("troupe-z/SKILL.md")).unwrap(),
            "user z"
        );
        assert_eq!(
            fs::read_link(links.join("troupe-user-link")).unwrap(),
            links.join("y")
        );
        assert!(user.join(".gemini/config/skills/x/SKILL.md").exists());
        assert!(user.join(".codex/skills/w/SKILL.md").exists());
        fs::write(user.join("release"), "").unwrap();
        let removed = client.rpc("machine.delete", json!({"id":machine["id"]}));
        assert_eq!(removed["result"]["paths"], json!([]), "{removed}");
        assert!(removed["result"].get("warning").is_none(), "{removed}");
        drop(client);
        drop(_server);
        rig.close();
    }

    #[test]
    fn offline_machine_delete_reports_all_remaining_skill_locations() {
        let rig = Rig::new();
        let home = rig.dir.path().join("git-home");
        fs::create_dir_all(&home).unwrap();
        let repo = rig.dir.path().join("pack");
        new_repo(&repo, &home, &[("tdd/SKILL.md", &skill("tdd"), 0o644)]);
        let real = String::from_utf8(
            Command::new("sh")
                .args(["-c", "command -v herdr-core"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        assert!(!real.is_empty());
        struct PidFileGuard(PathBuf);
        impl Drop for PidFileGuard {
            fn drop(&mut self) {
                let Ok(contents) = fs::read_to_string(&self.0) else {
                    return;
                };
                let pids: Vec<&str> = contents
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .collect();
                for pid in &pids {
                    let _ = Command::new("kill")
                        .args(["-TERM", pid])
                        .stderr(Stdio::null())
                        .status();
                }
                let term_deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < term_deadline
                    && pids.iter().any(|pid| Path::new("/proc").join(pid).exists())
                {
                    #[allow(clippy::disallowed_methods)]
                    thread::sleep(Duration::from_millis(20));
                }
                for pid in &pids {
                    if Path::new("/proc").join(pid).exists() {
                        let _ = Command::new("kill")
                            .args(["-KILL", pid])
                            .stderr(Stdio::null())
                            .status();
                    }
                }
                let kill_deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < kill_deadline
                    && pids.iter().any(|pid| Path::new("/proc").join(pid).exists())
                {
                    #[allow(clippy::disallowed_methods)]
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
        let silent = rig.dir.path().join("silent");
        let silent_pid = rig.dir.path().join("silent.pid");
        let _silent_guard = PidFileGuard(silent_pid.clone());
        script(
            &rig.control.root().join("bin/herdr-core"),
            &format!(
                "#!/bin/sh\nif [ \"$1\" = connect ] && [ -e '{}' ]; then echo $$ >> '{}'; exec sleep 60; fi\nexec '{real}' \"$@\"\n",
                silent.display(),
                silent_pid.display()
            ),
        );
        let _server = rig.start(&[]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let pack = ok(
            &mut client,
            "skillPack.create",
            json!({"name":"P","source":{"kind":"git","url":repo},"lockedCommit":null,"enabledSkills":["tdd"]}),
        );
        let profile = ok(
            &mut client,
            "machineProfile.create",
            json!({"name":"base","skills":[{"packId":pack["id"],"skill":"tdd"}]}),
        );
        let machine = ok(
            &mut client,
            "machine.create",
            json!({"address":{"kind":"ssh","host":"worker"},"config":{"name":"Worker","canSleep":false,"profileId":profile["id"]}}),
        );
        wait_for(Duration::from_secs(20), "synced", || {
            let rows = statuses(&mut client, &pack);
            rows.len() == 3 && rows.iter().all(|row| row.2 == "synced")
        });
        fs::write(&silent, "").unwrap();
        wait_for(Duration::from_secs(15), "offline", || {
            ok(&mut client, "machine.get", json!({"id":machine["id"]}))["connection"] == "offline"
        });
        let removed = client.rpc(
            "machine.delete",
            json!({"id": machine["id"], "confirmOauth": true}),
        );
        assert_eq!(
            removed["result"]["warning"], "Machine offline. Skill copies remain.",
            "{removed}"
        );
        assert_eq!(
            removed["result"]["paths"],
            json!([
                "~/.local/share/troupe/skills",
                "~/.local/share/troupe/skill-revisions",
                "~/.local/share/troupe/uploads",
                "~/.agents/skills/troupe-*",
                "~/.claude/skills/* (Troupe symlinks)",
                "~/.agents/skills/* (Troupe symlinks)",
                "${CODEX_HOME:-~/.codex}/skills/* (Troupe symlinks)",
                "~/.gemini/config/skills/* (Troupe symlinks)"
            ]),
            "{removed}"
        );
        assert!(rig.troupe().join("skills/tdd/SKILL.md").exists());
        drop(client);
        drop(_server);
        drop(_silent_guard);
        rig.close();
    }

    #[test]
    fn profile_chosen_for_a_new_machine_syncs_and_owed_skills_follow_it_back_online() {
        let rig = Rig::new();
        let home = rig.dir.path().join("git-home");
        fs::create_dir_all(&home).unwrap();
        let repo = rig.dir.path().join("pack");
        new_repo(
            &repo,
            &home,
            &[
                ("tdd/SKILL.md", &skill("tdd"), 0o644),
                ("lint/SKILL.md", &skill("lint"), 0o644),
            ],
        );
        let real = String::from_utf8(
            Command::new("sh")
                .args(["-c", "command -v herdr-core"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        assert!(!real.is_empty());
        let silent = rig.dir.path().join("silent");
        script(
            &rig.control.root().join("bin/herdr-core"),
            &format!(
                "#!/bin/sh\nif [ \"$1\" = connect ] && [ -e '{}' ]; then exec sleep 60; fi\nexec '{real}' \"$@\"\n",
                silent.display()
            ),
        );
        let server = rig.start(&[("TROUPE_SKILL_PACK_CHECK_SECS", "1")]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let pack = ok(
            &mut client,
            "skillPack.create",
            json!({"name":"P","source":{"kind":"git","url":repo},"lockedCommit":null,"enabledSkills":["tdd","lint"]}),
        );
        let base = ok(
            &mut client,
            "machineProfile.create",
            json!({"name":"base","skills":[{"packId":pack["id"],"skill":"tdd"}]}),
        );
        let full = ok(
            &mut client,
            "machineProfile.create",
            json!({"name":"full","skills":[{"packId":pack["id"],"skill":"tdd"},{"packId":pack["id"],"skill":"lint"}]}),
        );
        let mut viewer = Client::connect(rig.dir.path());
        viewer.handshake("viewer", None);
        ok(&mut viewer, "events.resume", json!({}));
        let machine = ok(
            &mut client,
            "machine.create",
            json!({"address":{"kind":"ssh","host":"worker"},"config":{"name":"Worker","canSleep":false,"profileId":base["id"]}}),
        );
        assert_eq!(machine["connection"], "online", "{machine}");
        let tdd = rig.troupe().join("skills/tdd/SKILL.md");
        let lint = rig.troupe().join("skills/lint/SKILL.md");
        let mut pushed = false;
        for _ in 0..200 {
            let push = viewer.receive();
            let entity = &push["params"]["record"]["event"]["change"]["entity"];
            if entity["resource"] == "skillPack"
                && entity["value"]["installations"]
                    .as_array()
                    .is_some_and(|rows| {
                        rows.len() == 3 && rows.iter().all(|r| r["status"] == "synced")
                    })
            {
                pushed = true;
                break;
            }
        }
        assert!(pushed, "viewer never received the synced skillPack upsert");
        drop(viewer);
        assert_eq!(sha256(&tdd), sha256(&repo.join("tdd/SKILL.md")));
        assert!(!lint.exists());

        fs::write(&silent, "").unwrap();
        wait_for(Duration::from_secs(15), "offline", || {
            ok(&mut client, "machine.get", json!({"id":machine["id"]}))["connection"] == "offline"
        });
        ok(
            &mut client,
            "machine.syncSkills",
            json!({"machineId":machine["id"],"profileId":full["id"]}),
        );
        assert!(!lint.exists());
        let owed: Vec<_> = statuses(&mut client, &pack)
            .into_iter()
            .filter(|s| s.0 == "lint")
            .map(|s| s.2)
            .collect();
        assert_eq!(owed, vec!["missing"; 3]);
        put(
            &repo,
            &[(
                "tdd/SKILL.md",
                "---\nname: tdd\n---\nsecond revision\n",
                0o644,
            )],
        );
        let second = commit_all(&repo, &home, "update tdd");
        wait_for(Duration::from_secs(10), "new revision", || {
            ok(&mut client, "skillPack.get", json!({"id":pack["id"]}))["availableCommit"] == second
        });
        ok(
            &mut client,
            "skillPack.pin",
            json!({"packId":pack["id"],"commit":second}),
        );
        let stale: Vec<_> = statuses(&mut client, &pack)
            .into_iter()
            .filter(|s| s.0 == "tdd")
            .map(|s| s.2)
            .collect();
        assert_eq!(stale, vec!["outdated"; 3]);
        drop(client);
        drop(server);
        let _server = rig.start(&[]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        #[allow(clippy::disallowed_methods)]
        thread::sleep(Duration::from_secs(2));
        assert!(!lint.exists());
        fs::remove_file(&silent).unwrap();
        wait_for(Duration::from_secs(20), "catch-up sync", || {
            lint.exists() && statuses(&mut client, &pack).iter().all(|s| s.2 == "synced")
        });
        assert_eq!(statuses(&mut client, &pack).len(), 6);
        assert_eq!(sha256(&lint), sha256(&repo.join("lint/SKILL.md")));
        assert_eq!(sha256(&tdd), sha256(&repo.join("tdd/SKILL.md")));
        let removed = client.rpc("machine.delete", json!({"id":machine["id"]}));
        assert_eq!(removed["result"]["paths"], json!([]), "{removed}");
        assert!(removed["result"].get("warning").is_none(), "{removed}");
        drop(client);
        drop(_server);
        rig.close();
    }

    #[test]
    fn skills_effective_merges_sources_collisions_role_frozen_and_cache() {
        let rig = Rig::new();
        let remote_home = rig.remote.root().to_owned();
        for dir in [remote_home.join("bin"), remote_home.join(".local/bin")] {
            fs::create_dir_all(&dir).unwrap();
            let link = dir.join("trp");
            if !link.exists() {
                std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), link).unwrap();
            }
        }
        let git_home = rig.dir.path().join("git-home");
        fs::create_dir_all(&git_home).unwrap();
        let pack_repo = rig.dir.path().join("pack");
        new_repo(
            &pack_repo,
            &git_home,
            &[
                (
                    "review/SKILL.md",
                    "---\nname: review\ndescription: Pack code review\n---\nReview PRs.\n",
                    0o644,
                ),
                ("review/scripts/check.sh", "#!/bin/sh\necho ok\n", 0o755),
                (
                    "deploy/SKILL.md",
                    "---\nname: deploy\ndescription: Manual release\ndisable-model-invocation: true\n---\nDeploy.\n",
                    0o644,
                ),
                ("deploy/scripts/run.sh", "#!/bin/sh\necho deploy\n", 0o755),
                (
                    "extra/SKILL.md",
                    "---\nname: extra\ndescription: Extra skill not in profile\n---\nExtra.\n",
                    0o644,
                ),
            ],
        );
        let project_repo = remote_home.join("project-repo");
        put(
            &project_repo,
            &[
                (
                    ".claude/skills/repo-lint/SKILL.md",
                    "---\nname: repo-lint\ndescription: Project lint rule\n---\nLint.\n",
                    0o644,
                ),
                (
                    ".agents/skills/repo-lint/SKILL.md",
                    "---\nname: repo-lint\ndescription: Project lint rule\n---\nLint.\n",
                    0o644,
                ),
            ],
        );
        put(
            &remote_home,
            &[
                (
                    ".claude/skills/review/SKILL.md",
                    "---\nname: review\ndescription: User personal review\n---\nUser.\n",
                    0o644,
                ),
                (
                    ".gemini/config/skills/review/SKILL.md",
                    "---\nname: review\ndescription: User agy review\n---\nUser agy.\n",
                    0o644,
                ),
                (
                    ".gemini/config/skills/user-agy/SKILL.md",
                    "---\nname: user-agy\ndescription: Standalone agy skill\n---\nAgy.\n",
                    0o644,
                ),
                (
                    ".agents/skills/review/SKILL.md",
                    "---\nname: review\ndescription: User codex review\n---\nUser codex.\n",
                    0o644,
                ),
            ],
        );

        let server = rig.start(&[]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let pack = ok(
            &mut client,
            "skillPack.create",
            json!({
                "name": "Core Pack",
                "source": {"kind": "git", "url": pack_repo},
                "lockedCommit": null,
                "enabledSkills": ["review", "deploy", "extra"]
            }),
        );
        let pack_id = pack["id"].as_str().unwrap().to_owned();
        let profile = ok(
            &mut client,
            "machineProfile.create",
            json!({
                "name": "Dev",
                "skills": [
                    {"packId": pack_id, "skill": "review"},
                    {"packId": pack_id, "skill": "deploy"}
                ]
            }),
        );
        let machine = ok(
            &mut client,
            "machine.create",
            json!({
                "address": {"kind": "ssh", "host": "worker"},
                "config": {"name": "Worker", "canSleep": false, "profileId": profile["id"]}
            }),
        );
        let machine_id = machine["id"].as_str().unwrap().to_owned();
        wait_for(Duration::from_secs(20), "initial machine sync", || {
            let p = ok(&mut client, "skillPack.get", json!({"id": pack_id}));
            p["installations"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["machineId"] == machine_id)
                .count()
                == 6
                && p["installations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| row["machineId"] == machine_id)
                    .all(|row| row["status"] == "synced" || row["status"] == "conflict")
        });

        let project = ok(
            &mut client,
            "project.create",
            json!({
                "name": "Demo",
                "repository": project_repo,
                "integrationBranch": "main",
                "hostingUrl": "",
                "primaryMachineId": machine_id,
                "repositories": [{"machineId": machine_id, "path": project_repo}],
                "worktreeRoot": remote_home.join("wt"),
                "rules": ""
            }),
        );
        let role_rd = ok(
            &mut client,
            "role.create",
            json!({"name": "RD", "writesCode": true, "instructions": "Code"}),
        );
        let cli_profile = ok(
            &mut client,
            "cliProfile.create",
            json!({"name": "Codex", "cli": "codex", "model": "gpt-5", "reasoning": null, "flags": []}),
        );
        let team = ok(
            &mut client,
            "team.create",
            json!({
                "projectId": project["id"],
                "config": {
                    "name": "Team",
                    "roles": [{
                        "roleId": role_rd["id"],
                        "count": 1,
                        "cliOrder": [cli_profile["id"]],
                        "overrides": "",
                        "skills": [
                            {"packId": pack_id, "skill": "review"},
                            {"packId": pack_id, "skill": "extra"}
                        ]
                    }]
                }
            }),
        );

        let claude = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "claude",
                "projectId": project["id"]
            }),
        );
        assert!(claude.get("scanWarning").is_none(), "{claude}");
        assert!(claude.get("codexIndex").is_none(), "{claude}");
        let claude_items = claude["items"].as_array().unwrap();
        let pack_review = claude_items
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "review")
            .expect("pack review");
        assert_eq!(pack_review["resolution"], "renamedToTroupePrefix");
        assert_eq!(pack_review["deliveryMode"], "addDirCopy");
        assert_eq!(pack_review["scriptPaths"], json!(["scripts/check.sh"]));
        let user_review = claude_items
            .iter()
            .find(|i| i["source"] == "user" && i["name"] == "review")
            .expect("user review");
        assert_eq!(user_review["resolution"], "activeUserWins");
        assert!(
            claude_items
                .iter()
                .any(|i| i["source"] == "project" && i["name"] == "repo-lint")
        );
        assert!(
            claude_items
                .iter()
                .any(|i| i["source"] == "builtInGuide" && i["deliveryMode"] == "onDemandCli")
        );

        let agy = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "agy",
                "projectId": project["id"]
            }),
        );
        let agy_items = agy["items"].as_array().unwrap();
        let agy_pack_review = agy_items
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "review")
            .expect("agy pack review");
        assert_eq!(agy_pack_review["resolution"], "overridesUser");
        assert!(
            !agy_items
                .iter()
                .any(|i| i["source"] == "user" && i["name"] == "review")
        );
        assert!(
            agy_items
                .iter()
                .any(|i| i["source"] == "user" && i["name"] == "user-agy")
        );

        let codex = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "codex",
                "projectId": project["id"]
            }),
        );
        let codex_items = codex["items"].as_array().unwrap();
        let codex_pack_review = codex_items
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "review")
            .expect("codex pack review");
        assert_eq!(codex_pack_review["resolution"], "coexistsWithUser");
        assert_eq!(codex_pack_review["deliveryMode"], "promptIndex");
        let codex_user_review = codex_items
            .iter()
            .find(|i| i["source"] == "user" && i["name"] == "review")
            .expect("codex user review");
        assert_eq!(codex_user_review["resolution"], "coexistsWithUser");
        let codex_index = &codex["codexIndex"];
        assert_eq!(codex_index["budgetChars"], 12_000);
        assert_eq!(codex_index["autoCount"], 1);
        assert_eq!(codex_index["manualCount"], 1);
        assert_eq!(codex_index["truncatedCount"], 0);
        let preview_text = codex_index["previewText"].as_str().unwrap();
        assert!(preview_text.contains("## Assigned Troupe Skills"));
        assert!(preview_text.contains("- review: Pack code review ->"));
        assert!(preview_text.contains("- deploy ->"));

        let role_scoped = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "claude",
                "projectId": project["id"],
                "teamId": team["id"],
                "roleId": role_rd["id"]
            }),
        );
        let role_items = role_scoped["items"].as_array().unwrap();
        assert!(
            !role_items
                .iter()
                .any(|i| i["source"] == "pack" && i["name"] == "deploy"),
            "Role scope must exclude unselected pack skills"
        );
        let role_extra = role_items
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "extra")
            .expect("role selected skill outside machine profile");
        assert_eq!(role_extra["resolution"], "missing");

        let cached_at_before = claude["cachedAt"].as_str().unwrap().to_owned();
        put(
            &remote_home,
            &[(
                ".claude/skills/fresh-user/SKILL.md",
                "---\nname: fresh-user\ndescription: Added after first scan\n---\nFresh.\n",
                0o644,
            )],
        );
        let cached = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "claude",
                "projectId": project["id"]
            }),
        );
        assert_eq!(cached["cachedAt"], cached_at_before);
        assert!(
            !cached["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["name"] == "fresh-user"),
            "30-second cache must serve previous scan without refresh: true"
        );
        let refreshed = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "claude",
                "projectId": project["id"],
                "refresh": true
            }),
        );
        assert!(
            refreshed["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["source"] == "user" && i["name"] == "fresh-user"),
            "refresh: true must bypass the 30-second cache"
        );

        let db = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3")).unwrap();
        let deploy_tree_rev_v1: String = db
            .query_row(
                "SELECT revision FROM skill_installs WHERE machine=?1 AND skill='deploy'",
                [&machine_id],
                |r| r.get(0),
            )
            .unwrap();
        let manager = ok(
            &mut client,
            "manager.create",
            json!({
                "projectId": project["id"],
                "config": {
                    "name": "Mgr",
                    "handbook": "",
                    "scope": "",
                    "cliOrder": [cli_profile["id"]],
                    "defaultTeamId": team["id"]
                }
            }),
        );
        db.execute(
            "INSERT INTO runtime_entities(id,kind,value) VALUES(?1,'session',?2)",
            rusqlite::params![
                "session:frozen-demo",
                json!({
                    "id": "session:frozen-demo",
                    "managerId": manager["id"],
                    "name": "Frozen",
                    "phase": "executing",
                    "teamId": team["id"],
                    "worktreeId": "wt:frozen-demo",
                    "managerShortId": "f1",
                    "managerTerminal": null,
                    "conversationState": {"kind": "ready"},
                    "managerState": {"kind": "known", "activity": {"kind": "idle"}},
                    "currentProfileId": cli_profile["id"],
                    "cliSessions": []
                })
                .to_string()
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO runtime_entities(id,kind,value) VALUES(?1,'pane',?2)",
            rusqlite::params![
                "pane:frozen-rd",
                json!({
                    "id": "pane:frozen-rd",
                    "sessionId": "session:frozen-demo",
                    "worktreeId": "wt:frozen-demo",
                    "name": "RD",
                    "shortId": "r1",
                    "machineId": machine_id,
                    "terminal": null,
                    "state": {"kind": "known", "activity": {"kind": "idle"}},
                    "role": {"roleId": role_rd["id"], "agent": "rd-1"},
                    "currentProfileId": cli_profile["id"],
                    "automaticModel": true,
                    "handoffHistory": []
                })
                .to_string()
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,started_ms,delivery,skills_noted) VALUES('pane:frozen-rd',1,0,'delivered',0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO worktree_skills(worktree,role,skills) VALUES(?1,?2,?3)",
            rusqlite::params![
                "wt:frozen-demo",
                role_rd["id"].as_str().unwrap(),
                json!({
                    "chosen": [{
                        "name": "deploy",
                        "pack": pack_id,
                        "revision": deploy_tree_rev_v1
                    }],
                    "unavailable": [{
                        "packId": "skill-pack:gone",
                        "skill": "vanished",
                        "reason": "packDeleted"
                    }]
                })
                .to_string()
            ],
        )
        .unwrap();

        fs::remove_file(pack_repo.join("deploy/scripts/run.sh")).unwrap();
        put(
            &pack_repo,
            &[(
                "deploy/SKILL.md",
                "---\nname: deploy\ndescription: Upgraded auto deploy\n---\nUpgraded deploy.\n",
                0o644,
            )],
        );
        let commit_v2 = commit_all(&pack_repo, &git_home, "upgrade deploy to auto");
        let pinned_v2 = ok(
            &mut client,
            "skillPack.pin",
            json!({"packId": pack_id, "commit": commit_v2}),
        );
        assert_eq!(pinned_v2["config"]["lockedCommit"], commit_v2);
        let _ = ok(
            &mut client,
            "machine.syncSkills",
            json!({"machineId": machine_id, "profileId": profile["id"]}),
        );

        let frozen_res = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "codex",
                "sessionId": "session:frozen-demo",
                "roleId": role_rd["id"]
            }),
        );
        assert_eq!(frozen_res["frozen"], true);
        let frozen_items = frozen_res["items"].as_array().unwrap();
        let frozen_deploy = frozen_items
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "deploy")
            .expect("frozen deploy skill");
        assert_eq!(frozen_deploy["resolution"], "active");
        assert_eq!(
            frozen_deploy["manualOnly"], true,
            "Frozen older skill tree SHA must preserve v1 manualOnly after pack upgrade: {frozen_deploy}"
        );
        assert_eq!(frozen_deploy["scriptPaths"], json!(["scripts/run.sh"]));
        assert_eq!(frozen_res["codexIndex"]["manualCount"], 1);
        assert_eq!(frozen_res["codexIndex"]["autoCount"], 0);
        let frozen_missing = frozen_items
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "vanished")
            .expect("frozen unavailable skill");
        assert_eq!(frozen_missing["resolution"], "missing");

        db.execute(
            "INSERT INTO conversation_entries(session,entry) VALUES(?1,?2)",
            rusqlite::params![
                "session:frozen-demo",
                json!({
                    "id": "entry:unavail-1",
                    "sessionId": "session:frozen-demo",
                    "createdAt": "2026-01-01T00:00:00Z",
                    "turnId": "turn:1",
                    "content": {
                        "kind": "skillsUnavailable",
                        "paneId": "pane:frozen-rd",
                        "roleId": role_rd["id"],
                        "skills": [{
                            "packId": pack_id,
                            "skill": "deploy",
                            "reason": "notOnMachine"
                        }]
                    }
                })
                .to_string()
            ],
        )
        .unwrap();
        let frozen_not_on_machine = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "codex",
                "sessionId": "session:frozen-demo",
                "roleId": role_rd["id"]
            }),
        );
        let deploy_not_on_machine = frozen_not_on_machine["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "deploy")
            .unwrap();
        assert_eq!(deploy_not_on_machine["resolution"], "missing");
        assert_eq!(frozen_not_on_machine["codexIndex"]["manualCount"], 0);

        let role_all = ok(
            &mut client,
            "role.create",
            json!({"name": "AllSkills", "writesCode": true, "instructions": "All"}),
        );
        db.execute(
            "INSERT INTO worktree_skills(worktree,role,skills) VALUES(?1,?2,?3)",
            rusqlite::params![
                "wt:frozen-demo",
                role_all["id"].as_str().unwrap(),
                json!({"chosen": null, "unavailable": []}).to_string()
            ],
        )
        .unwrap();
        db.execute(
            "DELETE FROM skill_installs WHERE machine=?1 AND skill='deploy'",
            [&machine_id],
        )
        .unwrap();
        db.execute(
            "UPDATE skill_installs SET revision='stale-rev' WHERE machine=?1 AND skill='review'",
            [&machine_id],
        )
        .unwrap();
        let frozen_all = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "codex",
                "sessionId": "session:frozen-demo",
                "roleId": role_all["id"]
            }),
        );
        let frozen_all_items = frozen_all["items"].as_array().unwrap();
        let all_deploy = frozen_all_items
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "deploy")
            .unwrap();
        assert_eq!(
            all_deploy["resolution"], "missing",
            "Frozen chosen=None must check machine installs instead of blindly reporting Active"
        );
        let all_review = frozen_all_items
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "review")
            .unwrap();
        assert_eq!(all_review["resolution"], "outdated");
        assert!(all_review.get("conflictsWith").is_some());
        let all_user_review = frozen_all_items
            .iter()
            .find(|i| i["source"] == "user" && i["name"] == "review")
            .unwrap();
        assert_eq!(all_user_review["resolution"], "coexistsWithUser");

        let pack_now = ok(&mut client, "skillPack.get", json!({"id": pack_id}));
        let review_rev_now: String = {
            let locked = pack_now["config"]["lockedCommit"].as_str().unwrap();
            let raw: String = db
                .query_row(
                    "SELECT skills FROM skill_pack_revisions WHERE pack=?1 AND revision=?2",
                    [&pack_id, locked],
                    |r| r.get(0),
                )
                .unwrap();
            serde_json::from_str::<Vec<Value>>(&raw)
                .unwrap()
                .into_iter()
                .find(|entry| entry["name"] == "review")
                .unwrap()["revision"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        db.execute(
            "UPDATE skill_installs SET revision=?1, claude=1 WHERE machine=?2 AND skill='review'",
            rusqlite::params![review_rev_now, &machine_id],
        )
        .unwrap();
        fs::remove_dir_all(remote_home.join(".claude/skills/review")).unwrap();
        let cleared_conflict = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "claude",
                "projectId": project["id"],
                "refresh": true
            }),
        );
        assert!(cleared_conflict.get("scanWarning").is_none());
        let cleared_pack_review = cleared_conflict["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "review")
            .unwrap();
        assert_eq!(
            cleared_pack_review["resolution"], "active",
            "Live refresh after deleting user skill must clear stale DB recorded_conflict: {cleared_pack_review}"
        );
        assert!(cleared_pack_review.get("conflictsWith").is_none());

        for dir in [remote_home.join("bin"), remote_home.join(".local/bin")] {
            fs::rename(dir.join("trp"), dir.join("trp.disabled")).unwrap();
            let broken = dir.join("trp");
            fs::write(&broken, "#!/bin/sh\nexit 1\n").unwrap();
            fs::set_permissions(&broken, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let failed_refresh = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "claude",
                "projectId": project["id"],
                "refresh": true
            }),
        );
        assert!(
            failed_refresh.get("scanWarning").is_some(),
            "Broken trp scan during refresh must report scanWarning: {failed_refresh}"
        );
        let after_failed_refresh = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "claude",
                "projectId": project["id"]
            }),
        );
        assert!(
            after_failed_refresh.get("scanWarning").is_some(),
            "Failed refresh must invalidate previous cache so subsequent non-refresh calls do not return stale cache: {after_failed_refresh}"
        );
        for dir in [remote_home.join("bin"), remote_home.join(".local/bin")] {
            fs::remove_file(dir.join("trp")).unwrap();
            fs::rename(dir.join("trp.disabled"), dir.join("trp")).unwrap();
        }

        db.execute(
            "UPDATE ssh_machines SET machine=json_set(machine,'$.connection','offline') WHERE id=?1",
            [&machine_id],
        )
        .unwrap();
        db.execute(
            "UPDATE skill_installs SET revision=?1, claude=1 WHERE machine=?2 AND skill='review'",
            rusqlite::params![review_rev_now, &machine_id],
        )
        .unwrap();
        let offline_res = ok(
            &mut client,
            "skills.effective",
            json!({
                "machineId": machine_id,
                "cli": "claude"
            }),
        );
        assert!(
            offline_res["scanWarning"]
                .as_str()
                .unwrap_or_default()
                .contains("offline"),
            "{offline_res}"
        );
        let offline_pack_review = offline_res["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "review")
            .unwrap();
        assert_eq!(
            offline_pack_review["resolution"], "renamedToTroupePrefix",
            "Offline fallback should still surface DB recorded_conflict when live scan is unavailable"
        );
        assert!(
            offline_res["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["source"] == "builtInGuide")
        );

        drop(client);
        drop(server);
        rig.close();
    }

    #[test]
    fn skill_conflict_inspect_resolve_four_modes_and_restore_backup_end_to_end() {
        let rig = Rig::new();
        let git_home = rig.dir.path().join("git-home");
        fs::create_dir_all(&git_home).unwrap();
        let repo = rig.dir.path().join("pack");
        let implement_v1 = "---\nname: implement\ndescription: Implement tasks cleanly\n---\nline 1\nnew rule v1\nline 3\n";
        let code_review_v1 = "---\nname: code-review\ndescription: Review code\n---\nsame body\n";
        let dot_v1 = "---\nname: dot-skill\ndescription: Dotfiles skill\n---\npack dot\n";
        let custom_v1 = "---\nname: custom-local\ndescription: Custom skill\n---\npack custom\n";
        let drop_v1 = "---\nname: drop-me\ndescription: Drop from profile\n---\npack drop\n";
        new_repo(
            &repo,
            &git_home,
            &[
                ("implement/SKILL.md", implement_v1, 0o644),
                ("code-review/SKILL.md", code_review_v1, 0o644),
                ("dot-skill/SKILL.md", dot_v1, 0o644),
                ("custom-local/SKILL.md", custom_v1, 0o644),
                ("drop-me/SKILL.md", drop_v1, 0o644),
            ],
        );

        let user = rig.remote.root();
        let local_implement = "---\nname: implement\ndescription: Implement tasks cleanly\n---\nline 1\nold local rule\nline 3\n";
        put(
            &user.join(".agents/skills/implement"),
            &[("SKILL.md", local_implement, 0o644)],
        );
        fs::create_dir_all(user.join(".claude/skills")).unwrap();
        fs::create_dir_all(user.join(".gemini/config/skills")).unwrap();
        std::os::unix::fs::symlink(
            "../../.agents/skills/implement",
            user.join(".claude/skills/implement"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            user.join(".agents/skills/implement"),
            user.join(".gemini/config/skills/implement"),
        )
        .unwrap();

        put(
            &user.join(".claude/skills/code-review"),
            &[("SKILL.md", code_review_v1, 0o644)],
        );
        let external_dot_dir = user.join("my-dotfiles/dot-skill");
        put(
            &external_dot_dir,
            &[(
                "SKILL.md",
                "---\nname: dot-skill\ndescription: External\n---\nmy dotfiles\n",
                0o644,
            )],
        );
        std::os::unix::fs::symlink(&external_dot_dir, user.join(".claude/skills/dot-skill"))
            .unwrap();
        put(
            &user.join(".agents/skills/custom-local"),
            &[(
                "SKILL.md",
                "---\nname: custom-local\ndescription: Custom\n---\nmy private edit\n",
                0o644,
            )],
        );
        put(
            &user.join(".claude/skills/drop-me"),
            &[(
                "SKILL.md",
                "---\nname: drop-me\ndescription: Local drop\n---\nlocal drop\n",
                0o644,
            )],
        );

        fs::create_dir_all(user.join("bin")).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), user.join("bin/trp")).unwrap();
        let mut profile_sh = fs::read_to_string(user.join(".profile")).unwrap_or_default();
        profile_sh.push_str("export PATH=\"$HOME/bin:$PATH\"\n");
        fs::write(user.join(".profile"), profile_sh).unwrap();

        let _server = rig.start(&[("TROUPE_SKILL_PACK_CHECK_SECS", "3600")]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let machine = add_machine(&mut client);
        let machine_id = machine["id"].as_str().unwrap().to_owned();
        let pack = ok(
            &mut client,
            "skillPack.create",
            json!({
                "name": "Core Pack",
                "source": {"kind": "git", "url": repo},
                "lockedCommit": null,
                "enabledSkills": ["implement", "code-review", "dot-skill", "custom-local", "drop-me"]
            }),
        );
        let profile = ok(
            &mut client,
            "machineProfile.create",
            json!({
                "name": "dev-worker",
                "skills": [
                    {"packId": pack["id"], "skill": "implement"},
                    {"packId": pack["id"], "skill": "code-review"},
                    {"packId": pack["id"], "skill": "dot-skill"},
                    {"packId": pack["id"], "skill": "custom-local"},
                    {"packId": pack["id"], "skill": "drop-me"}
                ]
            }),
        );
        ok(
            &mut client,
            "machine.syncSkills",
            json!({"machineId": machine_id, "profileId": profile["id"]}),
        );

        let inspected = ok(
            &mut client,
            "skillConflict.inspect",
            json!({"machineId": machine_id}),
        );
        assert_eq!(inspected["profileName"], "dev-worker", "{inspected}");
        assert_eq!(inspected["profileSharedMachines"], 1, "{inspected}");
        assert!(
            inspected["manualCommand"]
                .as_str()
                .unwrap()
                .contains("$HOME/.agents/skills/implement"),
            "{inspected}"
        );
        let items = inspected["items"].as_array().unwrap();
        assert_eq!(items.len(), 5, "{inspected}");
        let imp = items.iter().find(|i| i["skill"] == "implement").unwrap();
        assert_eq!(imp["diffKind"], "changed", "{imp}");
        assert_eq!(imp["recommended"], "syncGlobal");
        assert_eq!(imp["paths"].as_array().unwrap().len(), 3, "{imp}");
        assert!(
            imp["diffLines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["kind"] == "del"
                    && l["text"].as_str().unwrap().contains("old local rule")),
            "{imp}"
        );
        assert!(
            imp["diffLines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["kind"] == "add" && l["text"].as_str().unwrap().contains("new rule v1")),
            "{imp}"
        );
        let cr = items.iter().find(|i| i["skill"] == "code-review").unwrap();
        assert_eq!(cr["diffKind"], "identical", "{cr}");
        let ds = items.iter().find(|i| i["skill"] == "dot-skill").unwrap();
        assert_eq!(ds["paths"][0]["kind"], "symlink", "{ds}");

        let resolved = ok(
            &mut client,
            "skillConflict.resolve",
            json!({
                "machineId": machine_id,
                "decisions": [
                    {"skill": "implement", "resolution": "syncGlobal"},
                    {"skill": "dot-skill", "resolution": "syncGlobal"},
                    {"skill": "code-review", "resolution": "troupeOnly"},
                    {"skill": "custom-local", "resolution": "keepLocal"},
                    {"skill": "drop-me", "resolution": "removeFromProfile"}
                ]
            }),
        );
        let backup_id = resolved["backupId"].as_str().unwrap().to_owned();
        let backup_path = PathBuf::from(resolved["backupPath"].as_str().unwrap());
        assert_eq!(
            fs::metadata(&backup_path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(backup_path.join("manifest.tsv").is_file());
        assert_eq!(
            fs::read_to_string(external_dot_dir.join("SKILL.md")).unwrap(),
            "---\nname: dot-skill\ndescription: External\n---\nmy dotfiles\n",
            "External dotfiles symlink target must remain untouched"
        );
        assert_eq!(
            fs::read_to_string(user.join(".agents/skills/custom-local/SKILL.md")).unwrap(),
            "---\nname: custom-local\ndescription: Custom\n---\nmy private edit\n"
        );
        assert_eq!(
            fs::read_to_string(user.join(".claude/skills/drop-me/SKILL.md")).unwrap(),
            "---\nname: drop-me\ndescription: Local drop\n---\nlocal drop\n"
        );
        assert!(fs::symlink_metadata(user.join(".claude/skills/code-review")).is_err());

        let skills_root = rig.troupe().join("skills");
        for link in [
            user.join(".claude/skills/implement"),
            user.join(".agents/skills/implement"),
            user.join(".gemini/config/skills/implement"),
        ] {
            assert_eq!(fs::read_link(&link).unwrap(), skills_root.join("implement"));
        }

        let after_resolve = statuses(&mut client, &pack);
        assert_eq!(
            after_resolve,
            [
                ("code-review", "claude", "synced"),
                ("code-review", "codex", "synced"),
                ("code-review", "agy", "synced"),
                ("custom-local", "claude", "synced"),
                ("custom-local", "codex", "usingLocal"),
                ("custom-local", "agy", "synced"),
                ("dot-skill", "claude", "syncedGlobal"),
                ("dot-skill", "codex", "syncedGlobal"),
                ("dot-skill", "agy", "syncedGlobal"),
                ("implement", "claude", "syncedGlobal"),
                ("implement", "codex", "syncedGlobal"),
                ("implement", "agy", "syncedGlobal"),
            ]
            .map(|(s, c, v)| (s.into(), c.into(), v.into()))
            .to_vec()
        );

        let eff_codex = ok(
            &mut client,
            "skills.effective",
            json!({"machineId": machine_id, "cli": "codex", "refresh": true}),
        );
        let eff_items = eff_codex["items"].as_array().unwrap();
        let eff_imp = eff_items
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "implement")
            .unwrap();
        assert_eq!(eff_imp["resolution"], "active", "{eff_imp}");
        assert!(eff_imp.get("conflictsWith").is_none(), "{eff_imp}");
        let eff_local = eff_items
            .iter()
            .find(|i| i["source"] == "pack" && i["name"] == "custom-local")
            .unwrap();
        assert_eq!(eff_local["resolution"], "activeUserWins", "{eff_local}");
        assert!(eff_local.get("conflictsWith").is_none(), "{eff_local}");

        let implement_v2 = "---\nname: implement\ndescription: Implement tasks v2\n---\nline 1\nupgraded rule v2\n";
        put(&repo, &[("implement/SKILL.md", implement_v2, 0o644)]);
        let commit_v2 = commit_all(&repo, &git_home, "upgrade implement to v2");
        ok(
            &mut client,
            "skillPack.pin",
            json!({"packId": pack["id"], "commit": commit_v2}),
        );
        ok(
            &mut client,
            "machine.syncSkills",
            json!({"machineId": machine_id, "profileId": profile["id"]}),
        );
        assert_eq!(
            fs::read_to_string(user.join(".claude/skills/implement/SKILL.md")).unwrap(),
            implement_v2,
            "Global symlink must immediately read upgraded v2 content"
        );
        assert!(
            statuses(&mut client, &pack)
                .iter()
                .filter(|(s, _, _)| s == "implement")
                .all(|(_, _, st)| st == "syncedGlobal")
        );

        let keep_local_rejected = client.rpc(
            "skillConflict.resolve",
            json!({
                "machineId": machine_id,
                "decisions": [{"skill": "implement", "resolution": "keepLocal"}]
            }),
        );
        assert_eq!(
            keep_local_rejected["error"]["code"], -32602,
            "keepLocal on pure SyncedGlobal must be rejected: {keep_local_rejected}"
        );
        assert!(
            keep_local_rejected["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("no local non-Troupe copy"),
            "{keep_local_rejected}"
        );
        assert_eq!(
            fs::read_link(user.join(".agents/skills/implement")).unwrap(),
            skills_root.join("implement"),
            "Rejected keepLocal must keep existing Troupe symlink intact"
        );

        for bad_id in ["", "../escape", "a/b", "bad id", "a..b"] {
            let reply = client.rpc(
                "skillConflict.restoreBackup",
                json!({"machineId": machine_id, "backupId": bad_id}),
            );
            assert_eq!(reply["error"]["code"], -32602, "{bad_id}: {reply}");
        }

        put(
            &user.join(".claude/skills/code-review"),
            &[("SKILL.md", "blocker", 0o644)],
        );
        let blocked = client.rpc(
            "skillConflict.restoreBackup",
            json!({"machineId": machine_id, "backupId": backup_id}),
        );
        assert_eq!(blocked["error"]["code"], -32602, "{blocked}");
        assert!(
            backup_path.join("manifest.tsv").is_file(),
            "Atomic pre-check failure must keep backup intact"
        );
        assert_eq!(
            fs::read_link(user.join(".agents/skills/implement")).unwrap(),
            skills_root.join("implement"),
            "Atomic pre-check failure must leave existing links untouched"
        );

        fs::remove_dir_all(user.join(".claude/skills/code-review")).unwrap();
        let restored = ok(
            &mut client,
            "skillConflict.restoreBackup",
            json!({"machineId": machine_id, "backupId": backup_id}),
        );
        assert_eq!(restored["backupId"], backup_id);
        assert!(
            !backup_path.exists(),
            "Backup dir must be removed after restore"
        );
        assert_eq!(
            fs::read_to_string(user.join(".agents/skills/implement/SKILL.md")).unwrap(),
            local_implement
        );
        assert_eq!(
            fs::read_link(user.join(".claude/skills/implement")).unwrap(),
            PathBuf::from("../../.agents/skills/implement")
        );
        assert_eq!(
            fs::read_link(user.join(".gemini/config/skills/implement")).unwrap(),
            user.join(".agents/skills/implement")
        );
        assert_eq!(
            fs::read_link(user.join(".claude/skills/dot-skill")).unwrap(),
            external_dot_dir
        );
        assert_eq!(
            fs::read_to_string(user.join(".claude/skills/code-review/SKILL.md")).unwrap(),
            code_review_v1
        );
        let after_restore = statuses(&mut client, &pack);
        assert!(
            after_restore
                .iter()
                .filter(|(s, _, _)| s == "implement")
                .all(|(_, _, st)| st == "conflict"),
            "{after_restore:?}"
        );

        drop(client);
        drop(_server);
        rig.close();
    }

    #[test]
    fn sync_global_symlinks_reclaim_on_cleanup_and_keep_local_clears_when_local_gone() {
        let rig = Rig::new();
        let git_home = rig.dir.path().join("git-home");
        fs::create_dir_all(&git_home).unwrap();
        let repo = rig.dir.path().join("pack");
        new_repo(
            &repo,
            &git_home,
            &[
                ("alpha/SKILL.md", &skill("alpha"), 0o644),
                ("beta/SKILL.md", &skill("beta"), 0o644),
                ("gamma/SKILL.md", &skill("gamma"), 0o644),
            ],
        );

        let user = rig.remote.root();
        put(
            &user.join(".claude/skills/alpha"),
            &[("SKILL.md", "local alpha", 0o644)],
        );
        put(
            &user.join(".claude/skills/beta"),
            &[("SKILL.md", "local beta", 0o644)],
        );
        put(
            &user.join(".agents/skills/gamma"),
            &[("SKILL.md", "local gamma", 0o644)],
        );
        let untouched_dir = user.join(".claude/skills/user-owned");
        put(&untouched_dir, &[("SKILL.md", "mine", 0o644)]);

        let _server = rig.start(&[("TROUPE_SKILL_PACK_CHECK_SECS", "3600")]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let machine = add_machine(&mut client);
        let machine_id = machine["id"].as_str().unwrap().to_owned();
        let pack = ok(
            &mut client,
            "skillPack.create",
            json!({
                "name": "Cleanup Pack",
                "source": {"kind": "git", "url": repo},
                "lockedCommit": null,
                "enabledSkills": ["alpha", "beta", "gamma"]
            }),
        );
        let profile = ok(
            &mut client,
            "machineProfile.create",
            json!({
                "name": "shared",
                "skills": [
                    {"packId": pack["id"], "skill": "alpha"},
                    {"packId": pack["id"], "skill": "beta"},
                    {"packId": pack["id"], "skill": "gamma"}
                ]
            }),
        );
        ok(
            &mut client,
            "machine.syncSkills",
            json!({"machineId": machine_id, "profileId": profile["id"]}),
        );

        ok(
            &mut client,
            "skillConflict.resolve",
            json!({
                "machineId": machine_id,
                "decisions": [
                    {"skill": "alpha", "resolution": "syncGlobal"},
                    {"skill": "beta", "resolution": "syncGlobal"},
                    {"skill": "gamma", "resolution": "keepLocal"}
                ]
            }),
        );
        assert!(fs::symlink_metadata(user.join(".claude/skills/alpha")).is_ok());
        assert!(fs::symlink_metadata(user.join(".claude/skills/beta")).is_ok());
        assert!(
            statuses(&mut client, &pack)
                .iter()
                .any(|(s, c, st)| s == "gamma" && c == "codex" && st == "usingLocal")
        );

        fs::remove_dir_all(user.join(".agents/skills/gamma")).unwrap();
        ok(
            &mut client,
            "machine.syncSkills",
            json!({"machineId": machine_id, "profileId": profile["id"]}),
        );
        assert!(
            statuses(&mut client, &pack)
                .iter()
                .filter(|(s, _, _)| s == "gamma")
                .all(|(_, _, st)| st == "synced"),
            "Stale keep_local override must clear once local conflict disappears"
        );

        ok(
            &mut client,
            "machineProfile.update",
            json!({
                "id": profile["id"],
                "config": {
                    "name": "shared",
                    "skills": [
                        {"packId": pack["id"], "skill": "beta"},
                        {"packId": pack["id"], "skill": "gamma"}
                    ]
                }
            }),
        );
        ok(
            &mut client,
            "machine.syncSkills",
            json!({"machineId": machine_id, "profileId": profile["id"]}),
        );
        for p in [
            user.join(".claude/skills/alpha"),
            user.join(".agents/skills/alpha"),
            user.join(".gemini/config/skills/alpha"),
        ] {
            assert!(
                fs::symlink_metadata(&p).is_err(),
                "Removing alpha from profile must reclaim Troupe symlink {p:?}"
            );
        }
        assert!(fs::symlink_metadata(user.join(".claude/skills/beta")).is_ok());

        let deleted = client.rpc("machine.delete", json!({"id": machine_id}));
        assert_eq!(deleted["result"]["paths"], json!([]), "{deleted}");
        for p in [
            user.join(".claude/skills/beta"),
            user.join(".agents/skills/beta"),
            user.join(".gemini/config/skills/beta"),
        ] {
            assert!(
                fs::symlink_metadata(&p).is_err(),
                "Deleting machine must reclaim Troupe symlink {p:?}"
            );
        }
        assert_eq!(
            fs::read_to_string(untouched_dir.join("SKILL.md")).unwrap(),
            "mine",
            "User-owned directory must remain untouched"
        );

        drop(client);
        drop(_server);
        rig.close();
    }

    #[test]
    fn local_control_plane_skill_conflict_inspect_resolve_restore_and_custom_codex_home() {
        let rig = Rig::new();
        let _local_writable = Writable(rig.control.root().to_owned());
        let git_home = rig.dir.path().join("git-home");
        fs::create_dir_all(&git_home).unwrap();
        let repo = rig.dir.path().join("local-pack");
        let solo_pack = "---\nname: solo-claude\ndescription: Solo\n---\npack solo\n";
        let custom_pack = "---\nname: codex-custom\ndescription: Custom\n---\npack custom\n";
        new_repo(
            &repo,
            &git_home,
            &[
                ("solo-claude/SKILL.md", solo_pack, 0o644),
                ("codex-custom/SKILL.md", custom_pack, 0o644),
            ],
        );

        let local_home = rig.control.root();
        let custom_codex = rig.dir.path().join("custom-codex-home");
        let profile_line = format!("export CODEX_HOME='{}'\n", custom_codex.display());
        for rc in [".profile", ".bash_profile", ".zprofile"] {
            fs::write(local_home.join(rc), &profile_line).unwrap();
        }
        put(
            &local_home.join(".claude/skills/solo-claude"),
            &[("SKILL.md", "local solo edit\n", 0o644)],
        );
        put(
            &custom_codex.join("skills/codex-custom"),
            &[("SKILL.md", custom_pack, 0o644)],
        );

        let _server = rig.start(&[("TROUPE_SKILL_PACK_CHECK_SECS", "3600")]);
        let mut client = Client::connect(rig.dir.path());
        client.handshake("desk", None);
        let control_machine_id = {
            let mut found = String::new();
            wait_for(Duration::from_secs(10), "controlMachineId ready", || {
                let info = ok(&mut client, "control.info", json!({}));
                if let Some(id) = info["controlMachineId"].as_str() {
                    found = id.to_owned();
                    return true;
                }
                false
            });
            found
        };

        ok(
            &mut client,
            "skillPack.create",
            json!({
                "name": "Local Pack",
                "source": {"kind": "git", "url": repo},
                "lockedCommit": null,
                "enabledSkills": ["solo-claude", "codex-custom"]
            }),
        );

        let inspected = ok(
            &mut client,
            "skillConflict.inspect",
            json!({
                "machineId": control_machine_id,
                "skills": ["solo-claude", "codex-custom"]
            }),
        );
        assert!(inspected.get("profileId").is_none(), "{inspected}");
        assert_eq!(inspected["profileSharedMachines"], 0, "{inspected}");
        let items = inspected["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{inspected}");
        let solo_item = items.iter().find(|i| i["skill"] == "solo-claude").unwrap();
        assert_eq!(solo_item["diffKind"], "changed", "{solo_item}");
        let custom_item = items.iter().find(|i| i["skill"] == "codex-custom").unwrap();
        assert_eq!(custom_item["diffKind"], "identical", "{custom_item}");
        assert!(
            custom_item["paths"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["cli"] == "codex"
                    && p["path"]
                        .as_str()
                        .unwrap()
                        .ends_with("/skills/codex-custom")),
            "{custom_item}"
        );

        let remove_err = client.rpc(
            "skillConflict.resolve",
            json!({
                "machineId": control_machine_id,
                "decisions": [{"skill": "solo-claude", "resolution": "removeFromProfile"}]
            }),
        );
        assert_eq!(remove_err["error"]["code"], -32602, "{remove_err}");

        let resolved = ok(
            &mut client,
            "skillConflict.resolve",
            json!({
                "machineId": control_machine_id,
                "decisions": [
                    {"skill": "solo-claude", "resolution": "syncGlobal"},
                    {"skill": "codex-custom", "resolution": "syncGlobal"}
                ]
            }),
        );
        let backup_id = resolved["backupId"].as_str().unwrap().to_owned();
        let local_skills = local_home.join(".local/share/troupe/skills");
        assert_eq!(
            fs::read_link(local_home.join(".claude/skills/solo-claude")).unwrap(),
            local_skills.join("solo-claude")
        );
        assert_eq!(
            fs::read_link(custom_codex.join("skills/codex-custom")).unwrap(),
            local_skills.join("codex-custom")
        );
        assert!(
            !local_home.join(".agents").exists() && !local_home.join(".gemini").exists(),
            "Local control-plane syncGlobal must not create unused ~/.agents or ~/.gemini dirs"
        );

        let keep_err = client.rpc(
            "skillConflict.resolve",
            json!({
                "machineId": control_machine_id,
                "decisions": [{"skill": "solo-claude", "resolution": "keepLocal"}]
            }),
        );
        assert_eq!(keep_err["error"]["code"], -32602, "{keep_err}");

        let restored = ok(
            &mut client,
            "skillConflict.restoreBackup",
            json!({"machineId": control_machine_id, "backupId": backup_id}),
        );
        assert_eq!(restored["backupId"], backup_id);
        assert_eq!(
            fs::read_to_string(local_home.join(".claude/skills/solo-claude/SKILL.md")).unwrap(),
            "local solo edit\n"
        );
        assert_eq!(
            fs::read_to_string(custom_codex.join("skills/codex-custom/SKILL.md")).unwrap(),
            custom_pack
        );
        let reinspected = ok(
            &mut client,
            "skillConflict.inspect",
            json!({"machineId": control_machine_id}),
        );
        assert_eq!(
            reinspected["items"].as_array().unwrap().len(),
            2,
            "Restored local control-plane conflicts must be auto-detected without explicit skills filter: {reinspected}"
        );

        drop(client);
        drop(_server);
        drop(_local_writable);
        rig.close();
    }
}

#[test]
fn preview_and_startup_backfill_expose_audit_metadata_including_disabled_packs() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let repo = root.join("audit-pack");
    let manifest = "---\nname: deploy\ndescription: Deploy services\ndisable-model-invocation: true\n---\nUse [shared](../shared/guide.md) and `../../common.sh`.\n";
    let run_sh = "#!/bin/sh\necho deploy\n";
    let helper = "helper body\n";
    let check_py = "print('check')\n";
    let native = "#!/bin/sh\nexit 0\n";
    new_repo(
        &repo,
        &home,
        &[
            ("skills/deploy/SKILL.md", manifest, 0o644),
            ("skills/deploy/scripts/run.sh", run_sh, 0o755),
            ("skills/deploy/scripts/helper", helper, 0o644),
            ("skills/deploy/tools/check.py", check_py, 0o644),
            ("skills/deploy/bin/native", native, 0o755),
        ],
    );
    let expected_bytes =
        (manifest.len() + run_sh.len() + helper.len() + check_py.len() + native.len()) as u64;

    let server = control(root, &[]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    let source = json!({"kind":"git","url":repo});
    let preview = ok(&mut client, "skillPack.preview", source.clone());
    assert_eq!(preview["skills"].as_array().unwrap().len(), 1);
    let item = &preview["skills"][0];
    assert_eq!(item["name"], "deploy");
    assert_eq!(item["description"], "Deploy services");
    assert_eq!(item["manualOnly"], true);
    assert_eq!(item["fileCount"], 5);
    assert_eq!(item["totalBytes"], expected_bytes);
    assert_eq!(
        item["scriptPaths"],
        json!(["scripts/helper", "scripts/run.sh", "tools/check.py"])
    );
    assert_eq!(
        item["executablePaths"],
        json!(["bin/native", "scripts/run.sh"])
    );
    assert_eq!(
        item["externalRefs"],
        json!(["../../common.sh", "../shared/guide.md"])
    );

    let repo_disabled = root.join("audit-pack-disabled");
    new_repo(
        &repo_disabled,
        &home,
        &[
            ("skills/deploy/SKILL.md", manifest, 0o644),
            ("skills/deploy/scripts/run.sh", run_sh, 0o755),
            ("skills/deploy/scripts/helper", helper, 0o644),
            ("skills/deploy/tools/check.py", check_py, 0o644),
            ("skills/deploy/bin/native", native, 0o755),
        ],
    );
    let enabled_pack = ok(
        &mut client,
        "skillPack.create",
        json!({"name":"Enabled","source":source,"lockedCommit":null,"enabledSkills":["deploy"]}),
    );
    let disabled_pack = ok(
        &mut client,
        "skillPack.create",
        json!({"name":"Disabled","source":{"kind":"git","url":repo_disabled},"lockedCommit":null,"enabledSkills":[]}),
    );
    drop(client);
    drop(server);

    let db = rusqlite::Connection::open(root.join("state.sqlite3")).unwrap();
    for id in [
        enabled_pack["id"].as_str().unwrap(),
        disabled_pack["id"].as_str().unwrap(),
    ] {
        db.execute(
            "UPDATE skill_pack_revisions SET skills=json_remove(skills,'$[0].description','$[0].manual_only','$[0].file_count','$[0].total_bytes','$[0].script_paths','$[0].executable_paths','$[0].external_refs') WHERE pack=?",
            [id],
        )
        .unwrap();
    }
    drop(db);

    let _server = control(root, &[]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    for id in [
        enabled_pack["id"].as_str().unwrap(),
        disabled_pack["id"].as_str().unwrap(),
    ] {
        let reloaded = ok(&mut client, "skillPack.get", json!({"id":id}));
        let skill = &reloaded["skills"][0];
        assert_eq!(skill["description"], "Deploy services", "{id}");
        assert_eq!(skill["manualOnly"], true, "{id}");
        assert_eq!(skill["fileCount"], 5, "{id}");
        assert_eq!(skill["totalBytes"], expected_bytes, "{id}");
        assert_eq!(
            skill["scriptPaths"],
            json!(["scripts/helper", "scripts/run.sh", "tools/check.py"]),
            "{id}"
        );
        assert_eq!(
            skill["executablePaths"],
            json!(["bin/native", "scripts/run.sh"]),
            "{id}"
        );
        assert_eq!(
            skill["externalRefs"],
            json!(["../../common.sh", "../shared/guide.md"]),
            "{id}"
        );
    }
}

#[test]
fn preview_update_reports_diff_impacts_conflicts_and_performs_zero_writes() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();

    let repo_b = root.join("pack-b");
    new_repo(
        &repo_b,
        &home,
        &[("shared/SKILL.md", &skill("shared"), 0o644)],
    );

    let repo_a = root.join("pack-a");
    let v1 = new_repo(
        &repo_a,
        &home,
        &[
            ("keep/SKILL.md", &skill("keep"), 0o644),
            ("ship/SKILL.md", &skill("ship"), 0o644),
            (
                "deploy/SKILL.md",
                "---\nname: deploy\ndescription: Deploy v1\n---\nRun deploy.\n",
                0o644,
            ),
            ("deploy/scripts/run.sh", "#!/bin/sh\necho v1\n", 0o755),
            ("deploy/scripts/old.sh", "#!/bin/sh\necho old\n", 0o755),
            ("legacy/SKILL.md", &skill("legacy"), 0o644),
        ],
    );

    let server = control(root, &[("TROUPE_SKILL_PACK_CHECK_SECS", "1")]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);

    let pack_b = ok(
        &mut client,
        "skillPack.create",
        json!({"name":"B","source":{"kind":"git","url":repo_b},"lockedCommit":null,"enabledSkills":["shared"]}),
    );
    let pack_a = ok(
        &mut client,
        "skillPack.create",
        json!({"name":"A","source":{"kind":"git","url":repo_a},"lockedCommit":null,"enabledSkills":["keep","deploy","legacy"]}),
    );
    let pack_a_id = pack_a["id"].as_str().unwrap().to_owned();
    let pack_b_id = pack_b["id"].as_str().unwrap().to_owned();

    let profile = ok(
        &mut client,
        "machineProfile.create",
        json!({
            "name":"Headless",
            "skills":[
                {"packId":pack_a_id,"skill":"legacy"},
                {"packId":pack_a_id,"skill":"deploy"}
            ]
        }),
    );
    let role_rd = ok(
        &mut client,
        "role.create",
        json!({"name":"RD","writesCode":true,"instructions":"Write code"}),
    );
    let role_rev = ok(
        &mut client,
        "role.create",
        json!({"name":"Reviewer","writesCode":false,"instructions":"Review PRs"}),
    );
    let cli_profile = ok(
        &mut client,
        "cliProfile.create",
        json!({"name":"Claude","cli":"claude","model":"opus","reasoning":null,"flags":[]}),
    );
    let proj_repo = root.join("proj-repo");
    fs::create_dir_all(&proj_repo).unwrap();
    let project = ok(
        &mut client,
        "project.create",
        json!({
            "name": "Alpha Project",
            "repository": proj_repo,
            "integrationBranch": "main",
            "hostingUrl": "",
            "primaryMachineId": "machine:local",
            "repositories": [{"machineId": "machine:local", "path": proj_repo}],
            "worktreeRoot": root.join("wt"),
            "rules": ""
        }),
    );
    let rd_team = ok(
        &mut client,
        "team.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "RD Team",
                "roles": [{
                    "roleId": role_rd["id"],
                    "count": 1,
                    "cliOrder": [cli_profile["id"]],
                    "overrides": "",
                    "skills": [{"packId": pack_a_id, "skill": "legacy"}]
                }]
            }
        }),
    );
    let project_team = ok(
        &mut client,
        "team.create",
        json!({
            "projectId": project["id"],
            "config": {
                "name": "Alpha Team",
                "roles": [{
                    "roleId": role_rev["id"],
                    "count": 1,
                    "cliOrder": [cli_profile["id"]],
                    "overrides": "",
                    "skills": [{"packId": pack_a_id, "skill": "legacy"}]
                }]
            }
        }),
    );

    fs::remove_dir_all(repo_a.join("legacy")).unwrap();
    fs::remove_file(repo_a.join("deploy/scripts/old.sh")).unwrap();
    put(
        &repo_a,
        &[
            (
                "deploy/SKILL.md",
                "---\nname: deploy\ndescription: Deploy v2\n---\nCheck ../outside/secret.md.\n",
                0o644,
            ),
            (
                "deploy/scripts/run.sh",
                "#!/bin/sh\necho v2-changed\n",
                0o755,
            ),
            ("deploy/tools/audit.py", "print('audit')\n", 0o644),
            ("deploy/bin/runner", "#!/bin/sh\nexit 0\n", 0o755),
            (
                "fresh/SKILL.md",
                "---\nname: fresh\ndescription: Fresh skill\n---\nSee ../shared/base.md.\n",
                0o644,
            ),
            ("fresh/scripts/init.sh", "#!/bin/sh\necho init\n", 0o755),
            ("shared/SKILL.md", &skill("shared"), 0o644),
            ("steward/SKILL.md", &skill("steward"), 0o644),
        ],
    );
    let v2 = commit_all(&repo_a, &home, "upgrade pack-a");
    wait_for(Duration::from_secs(10), "available commit v2", || {
        ok(&mut client, "skillPack.get", json!({"id":pack_a_id}))["availableCommit"] == v2
    });

    drop(client);
    drop(server);
    fs::remove_dir_all(&repo_a).unwrap();

    let _server = control(root, &[("TROUPE_SKILL_PACK_CHECK_SECS", "3600")]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    assert_eq!(
        ok(&mut client, "skillPack.get", json!({"id":pack_a_id}))["availableCommit"],
        v2
    );

    let db = rusqlite::Connection::open(root.join("state.sqlite3")).unwrap();
    #[derive(Debug, PartialEq, Eq)]
    struct DbSnapshot {
        max_seq: i64,
        revisions: Vec<(String, String, String)>,
        updates: Vec<(String, String)>,
    }
    let db_snapshot = |conn: &rusqlite::Connection| -> DbSnapshot {
        let max_seq: i64 = conn
            .query_row("SELECT COALESCE(MAX(sequence), 0) FROM events", [], |r| {
                r.get(0)
            })
            .unwrap();
        let revisions: Vec<(String, String, String)> = conn
            .prepare(
                "SELECT pack, revision, skills FROM skill_pack_revisions ORDER BY pack, revision",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let updates: Vec<(String, String)> = conn
            .prepare("SELECT pack, available FROM skill_pack_updates ORDER BY pack")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        DbSnapshot {
            max_seq,
            revisions,
            updates,
        }
    };
    let before_db = db_snapshot(&db);

    let preview = ok(
        &mut client,
        "skillPack.previewUpdate",
        json!({"packId": pack_a_id}),
    );
    assert_eq!(preview["packId"], pack_a_id);
    assert_eq!(preview["currentCommit"], v1);
    assert_eq!(preview["targetCommit"], v2);
    assert_eq!(preview["unchangedCount"], 2);

    let added_names: Vec<&str> = preview["added"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(added_names, vec!["fresh", "shared", "steward"]);
    assert_eq!(
        preview["added"][0]["scriptPaths"],
        json!(["scripts/init.sh"])
    );
    assert_eq!(
        preview["added"][0]["externalRefs"],
        json!(["../shared/base.md"])
    );

    let modified = preview["modified"].as_array().unwrap();
    assert_eq!(modified.len(), 1);
    assert_eq!(modified[0]["skill"]["name"], "deploy");
    assert_eq!(modified[0]["skill"]["description"], "Deploy v2");
    assert_eq!(modified[0]["previousDescription"], "Deploy v1");
    assert_eq!(modified[0]["addedScripts"], json!(["tools/audit.py"]));
    assert_eq!(modified[0]["removedScripts"], json!(["scripts/old.sh"]));
    assert_eq!(modified[0]["modifiedScripts"], json!(["scripts/run.sh"]));
    assert_eq!(modified[0]["addedExecutables"], json!(["bin/runner"]));
    assert_eq!(
        modified[0]["addedExternalRefs"],
        json!(["../outside/secret.md"])
    );

    let removed = preview["removed"].as_array().unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0]["name"], "legacy");

    assert_eq!(
        preview["newScripts"],
        json!([
            {"skill": "deploy", "paths": ["scripts/run.sh", "tools/audit.py"]},
            {"skill": "fresh", "paths": ["scripts/init.sh"]}
        ])
    );
    assert_eq!(
        preview["newExecutables"],
        json!([
            {"skill": "deploy", "paths": ["bin/runner", "scripts/run.sh"]},
            {"skill": "fresh", "paths": ["scripts/init.sh"]}
        ])
    );

    assert_eq!(
        preview["impactedProfiles"],
        json!([{
            "id": profile["id"],
            "name": "Headless",
            "removedSkills": ["legacy"]
        }])
    );
    let impacted = preview["impactedTeams"].as_array().unwrap();
    assert_eq!(impacted.len(), 2);
    for (team, role) in [(&rd_team, &role_rd), (&project_team, &role_rev)] {
        assert!(impacted.contains(&json!({
            "projectId": project["id"],
            "projectName": "Alpha Project",
            "teamId": team["id"],
            "teamName": team["config"]["name"],
            "roleId": role["id"],
            "roleName": role["config"]["name"],
            "removedSkills": ["legacy"]
        })));
    }
    assert_eq!(
        preview["conflicts"],
        json!([
            {"skill": "shared", "path": "shared", "conflict": pack_b_id},
            {"skill": "steward", "path": "steward", "conflict": "reserved"}
        ])
    );

    let after_db = db_snapshot(&db);
    assert_eq!(
        after_db, before_db,
        "skillPack.previewUpdate must not write to SQLite"
    );
    let pack_after = ok(&mut client, "skillPack.get", json!({"id":pack_a_id}));
    assert_eq!(pack_after["config"]["lockedCommit"], v1);
    assert_eq!(pack_after["availableCommit"], v2);

    let same = ok(
        &mut client,
        "skillPack.previewUpdate",
        json!({"packId": pack_a_id, "commit": v1}),
    );
    assert_eq!(same["added"], json!([]));
    assert_eq!(same["modified"], json!([]));
    assert_eq!(same["removed"], json!([]));
    assert_eq!(same["unchangedCount"], 4);
    assert_eq!(same["conflicts"], json!([]));

    let missing_pack = client.rpc(
        "skillPack.previewUpdate",
        json!({"packId": "skill-pack:missing"}),
    );
    assert!(missing_pack.get("error").is_some(), "{missing_pack}");

    let no_update = client.rpc("skillPack.previewUpdate", json!({"packId": pack_b_id}));
    assert_eq!(no_update["error"]["code"], -32602, "{no_update}");

    let invalid_commit = client.rpc(
        "skillPack.previewUpdate",
        json!({"packId": pack_a_id, "commit": "not-a-sha"}),
    );
    assert_eq!(invalid_commit["error"]["code"], -32602, "{invalid_commit}");

    let uncached_commit = client.rpc(
        "skillPack.previewUpdate",
        json!({"packId": pack_a_id, "commit": "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef"}),
    );
    assert_eq!(
        uncached_commit["error"]["code"], -32602,
        "{uncached_commit}"
    );
}

#[test]
fn skills_apply_rolls_back_on_corrupt_archive_and_mid_batch_failure() {
    struct WritableGuard(PathBuf);
    impl Drop for WritableGuard {
        fn drop(&mut self) {
            let _ = Command::new("chmod")
                .args(["-R", "u+w"])
                .arg(&self.0)
                .status();
        }
    }

    let apply_script = include_str!("../src/control/skills_apply.sh");
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let base = home.join(".local/share/troupe");
    let _writable = WritableGuard(base.clone());
    let uploads = base.join("uploads");
    let skills = base.join("skills");
    let revs = base.join("skill-revisions");
    fs::create_dir_all(&uploads).unwrap();
    fs::create_dir_all(&skills).unwrap();
    fs::create_dir_all(&revs).unwrap();

    let seed_skill = |name: &str, body: &str, rev: &str| {
        let skill_dir = skills.join(name);
        put(
            &skill_dir,
            &[
                ("SKILL.md", body, 0o644),
                ("scripts/run.sh", "#!/bin/sh\necho old\n", 0o755),
            ],
        );
        let status = Command::new("chmod")
            .args(["-R", "a-w"])
            .arg(&skill_dir)
            .status()
            .unwrap();
        assert!(status.success());
        fs::write(revs.join(name), rev).unwrap();
    };
    let mode_of = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let run_apply = |upload: &Path, parts: usize, extra: &[&str]| {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(apply_script)
            .arg("trp")
            .arg(&base)
            .arg(upload)
            .arg(parts.to_string())
            .args(extra)
            .env("HOME", &home)
            .env("SHELL", "/bin/sh");
        cmd.output().unwrap()
    };

    seed_skill("alpha", "alpha-v1", "rev-a1");
    seed_skill("gamma", "gamma-v1", "rev-g1");

    let bad_upload = uploads.join("bad");
    fs::write(uploads.join("bad.0"), b"not a gzip archive").unwrap();
    let bad_out = run_apply(
        &bad_upload,
        1,
        &["alpha", "rev-a2", "1", "gamma", "rev-g1", "0"],
    );
    assert!(!bad_out.status.success(), "corrupt tar must fail");
    assert_eq!(
        fs::read_to_string(skills.join("alpha/SKILL.md")).unwrap(),
        "alpha-v1"
    );
    assert_eq!(fs::read_to_string(revs.join("alpha")).unwrap(), "rev-a1");
    assert_eq!(mode_of(&skills.join("alpha")), 0o555);
    assert_eq!(mode_of(&skills.join("alpha/SKILL.md")), 0o444);
    assert_eq!(mode_of(&skills.join("alpha/scripts/run.sh")), 0o555);
    assert!(!uploads.join("bad.0").exists());
    assert!(!base.join(".skill-backup").exists());

    let src = dir.path().join("tar-src");
    put(
        &src,
        &[
            ("alpha/SKILL.md", "alpha-v2", 0o644),
            ("beta/SKILL.md", "beta-v1", 0o644),
        ],
    );
    let partial_upload = uploads.join("partial");
    let tar_out = Command::new("tar")
        .args(["-czf"])
        .arg(uploads.join("partial.0"))
        .arg("-C")
        .arg(&src)
        .args(["alpha", "beta"])
        .output()
        .unwrap();
    assert!(tar_out.status.success());

    let partial_out = run_apply(
        &partial_upload,
        1,
        &[
            "alpha", "rev-a2", "1", "beta", "rev-b1", "1", "gamma", "rev-g2", "1",
        ],
    );
    assert!(
        !partial_out.status.success(),
        "missing gamma in tar must fail"
    );
    assert_eq!(
        fs::read_to_string(skills.join("alpha/SKILL.md")).unwrap(),
        "alpha-v1"
    );
    assert_eq!(fs::read_to_string(revs.join("alpha")).unwrap(), "rev-a1");
    assert_eq!(mode_of(&skills.join("alpha")), 0o555);
    assert_eq!(mode_of(&skills.join("alpha/SKILL.md")), 0o444);
    assert_eq!(mode_of(&skills.join("alpha/scripts/run.sh")), 0o555);
    assert_eq!(
        fs::read_to_string(skills.join("gamma/SKILL.md")).unwrap(),
        "gamma-v1"
    );
    assert_eq!(fs::read_to_string(revs.join("gamma")).unwrap(), "rev-g1");
    assert_eq!(mode_of(&skills.join("gamma")), 0o555);
    assert_eq!(mode_of(&skills.join("gamma/SKILL.md")), 0o444);
    assert!(
        !skills.join("beta").exists(),
        "newly added beta must roll back"
    );
    assert!(
        !revs.join("beta").exists(),
        "newly added beta revision must roll back"
    );
    assert!(!base.join(".skill-backup").exists());
    assert!(!base.join(".skill-backup-revs").exists());
    assert!(!base.join(".skill-backup-new").exists());
    assert!(entries(&uploads).is_empty());

    let ok_upload = uploads.join("good");
    let tar_ok = Command::new("tar")
        .args(["-czf"])
        .arg(uploads.join("good.0"))
        .arg("-C")
        .arg(&src)
        .args(["alpha", "beta"])
        .output()
        .unwrap();
    assert!(tar_ok.status.success());

    let ok_out = run_apply(
        &ok_upload,
        1,
        &["alpha", "rev-a2", "1", "beta", "rev-b1", "1"],
    );
    assert!(
        ok_out.status.success(),
        "valid sync must succeed: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    assert_eq!(
        fs::read_to_string(skills.join("alpha/SKILL.md")).unwrap(),
        "alpha-v2"
    );
    assert_eq!(fs::read_to_string(revs.join("alpha")).unwrap(), "rev-a2");
    assert_eq!(mode_of(&skills.join("alpha")), 0o555);
    assert_eq!(
        fs::read_to_string(skills.join("beta/SKILL.md")).unwrap(),
        "beta-v1"
    );
    assert_eq!(fs::read_to_string(revs.join("beta")).unwrap(), "rev-b1");
    assert!(!skills.join("gamma").exists());
    assert!(!revs.join("gamma").exists());
    assert!(!base.join(".skill-backup").exists());
    assert!(!base.join(".skill-backup-revs").exists());
    assert!(!base.join(".skill-backup-new").exists());
    assert!(entries(&uploads).is_empty());
}

fn real_tool(name: &str) -> String {
    let out = Command::new("sh")
        .args(["-c", &format!("command -v {name}")])
        .output()
        .unwrap();
    assert!(out.status.success(), "missing tool {name}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn seed_read_only_skill(skills: &Path, revs: &Path, name: &str, body: &str, rev: &str) {
    let skill_dir = skills.join(name);
    put(
        &skill_dir,
        &[
            ("SKILL.md", body, 0o644),
            ("scripts/run.sh", "#!/bin/sh\necho old\n", 0o755),
        ],
    );
    let status = Command::new("chmod")
        .args(["-R", "a-w"])
        .arg(&skill_dir)
        .status()
        .unwrap();
    assert!(status.success());
    fs::write(revs.join(name), rev).unwrap();
}

#[test]
fn skills_apply_rolls_back_on_sigterm_interruption() {
    struct WritableGuard(PathBuf);
    impl Drop for WritableGuard {
        fn drop(&mut self) {
            let _ = Command::new("chmod")
                .args(["-R", "u+w"])
                .arg(&self.0)
                .status();
        }
    }

    let apply_script = include_str!("../src/control/skills_apply.sh");
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let base = home.join(".local/share/troupe");
    let _writable = WritableGuard(base.clone());
    let uploads = base.join("uploads");
    let skills = base.join("skills");
    let revs = base.join("skill-revisions");
    fs::create_dir_all(&uploads).unwrap();
    fs::create_dir_all(&skills).unwrap();
    fs::create_dir_all(&revs).unwrap();

    seed_read_only_skill(&skills, &revs, "alpha", "alpha-v1", "rev-a1");
    let src = dir.path().join("tar-src");
    put(
        &src,
        &[
            ("alpha/SKILL.md", "alpha-v2", 0o644),
            ("beta/SKILL.md", "beta-v1", 0o644),
        ],
    );
    let upload = uploads.join("sigterm");
    assert!(
        Command::new("tar")
            .args(["-czf"])
            .arg(uploads.join("sigterm.0"))
            .arg("-C")
            .arg(&src)
            .args(["alpha", "beta"])
            .status()
            .unwrap()
            .success()
    );

    let real_chmod = real_tool("chmod");
    let ready = dir.path().join("beta-ready");
    let go = dir.path().join("beta-go");
    let fake_bin = dir.path().join("bin");
    fs::create_dir_all(&fake_bin).unwrap();
    let chmod_shim = fake_bin.join("chmod");
    fs::write(
        &chmod_shim,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  */skills/beta*)\n    if [ ! -e '{go}' ]; then\n      : > '{ready}.tmp' && mv '{ready}.tmp' '{ready}'\n      while [ ! -e '{go}' ]; do sleep 0.02; done\n    fi\n    ;;\nesac\nexec '{real_chmod}' \"$@\"\n",
            go = go.display(),
            ready = ready.display(),
            real_chmod = real_chmod,
        ),
    )
    .unwrap();
    fs::set_permissions(&chmod_shim, fs::Permissions::from_mode(0o755)).unwrap();
    let path_env = format!("{}:{}", fake_bin.display(), std::env::var("PATH").unwrap());

    let child = Command::new("sh")
        .arg("-c")
        .arg(apply_script)
        .arg("trp")
        .arg(&base)
        .arg(&upload)
        .arg("1")
        .args(["alpha", "rev-a2", "1", "beta", "rev-b1", "1"])
        .env("HOME", &home)
        .env("SHELL", "/bin/sh")
        .env("PATH", &path_env)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    wait_for(Duration::from_secs(5), "beta chmod pause", || {
        ready.is_file()
    });
    assert_eq!(
        fs::read_to_string(skills.join("alpha/SKILL.md")).unwrap(),
        "alpha-v2"
    );
    assert!(base.join(".skill-backup/alpha").exists());

    assert!(
        Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    fs::write(&go, "").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success(), "SIGTERM sync must exit non-zero");

    let mode_of = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let hint = "skills_apply.sh must trap HUP/INT/PIPE/TERM to invoke cleanup and roll back on signal interruption";
    assert_eq!(
        fs::read_to_string(skills.join("alpha/SKILL.md")).unwrap(),
        "alpha-v1",
        "{hint}"
    );
    assert_eq!(
        fs::read_to_string(revs.join("alpha")).unwrap(),
        "rev-a1",
        "{hint}"
    );
    assert_eq!(mode_of(&skills.join("alpha")), 0o555, "{hint}");
    assert_eq!(mode_of(&skills.join("alpha/SKILL.md")), 0o444, "{hint}");
    assert_eq!(
        mode_of(&skills.join("alpha/scripts/run.sh")),
        0o555,
        "{hint}"
    );
    assert!(!skills.join("beta").exists(), "{hint}");
    assert!(!revs.join("beta").exists(), "{hint}");
    assert!(!base.join(".skill-backup").exists(), "{hint}");
    assert!(!base.join(".skill-backup-revs").exists(), "{hint}");
    assert!(!base.join(".skill-backup-new").exists(), "{hint}");
    assert!(entries(&uploads).is_empty(), "{hint}");
}

#[test]
fn skills_apply_backs_up_revisions_atomically_and_restores_on_rev_write_failure() {
    struct WritableGuard(PathBuf);
    impl Drop for WritableGuard {
        fn drop(&mut self) {
            let _ = Command::new("chmod")
                .args(["-R", "u+w"])
                .arg(&self.0)
                .status();
        }
    }

    let apply_script = include_str!("../src/control/skills_apply.sh");
    assert!(
        !apply_script.contains("cp -p \"$revs/"),
        "skills_apply.sh must back up revisions via atomic mv instead of cp -p to prevent ENOSPC deletion"
    );
    assert!(
        apply_script.contains("mv \"$revs/$name\" \"$rev_backup/$name\""),
        "skills_apply.sh must move $revs/$name atomically to $rev_backup/$name"
    );

    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let base = home.join(".local/share/troupe");
    let _writable = WritableGuard(base.clone());
    let uploads = base.join("uploads");
    let skills = base.join("skills");
    let revs = base.join("skill-revisions");
    fs::create_dir_all(&uploads).unwrap();
    fs::create_dir_all(&skills).unwrap();
    fs::create_dir_all(&revs).unwrap();

    seed_read_only_skill(&skills, &revs, "alpha", "alpha-v1", "rev-a1");
    let src = dir.path().join("tar-src");
    put(&src, &[("alpha/SKILL.md", "alpha-v2", 0o644)]);
    let upload = uploads.join("revfail");
    assert!(
        Command::new("tar")
            .args(["-czf"])
            .arg(uploads.join("revfail.0"))
            .arg("-C")
            .arg(&src)
            .args(["alpha"])
            .status()
            .unwrap()
            .success()
    );

    let fake_bin = dir.path().join("bin");
    fs::create_dir_all(&fake_bin).unwrap();
    let cp_shim = fake_bin.join("cp");
    fs::write(
        &cp_shim,
        "#!/bin/sh\necho 'cp: No space left on device' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&cp_shim, fs::Permissions::from_mode(0o755)).unwrap();
    let path_env = format!("{}:{}", fake_bin.display(), std::env::var("PATH").unwrap());

    let rev_blocker = revs.join("alpha.tmp");
    fs::create_dir_all(rev_blocker.join("keep")).unwrap();

    let out = Command::new("sh")
        .arg("-c")
        .arg(apply_script)
        .arg("trp")
        .arg(&base)
        .arg(&upload)
        .arg("1")
        .args(["alpha", "rev-a2", "1"])
        .env("HOME", &home)
        .env("SHELL", "/bin/sh")
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "revision write failure must fail sync"
    );
    fs::remove_dir_all(&rev_blocker).unwrap();

    let mode_of = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        fs::read_to_string(skills.join("alpha/SKILL.md")).unwrap(),
        "alpha-v1"
    );
    assert_eq!(
        fs::read_to_string(revs.join("alpha")).unwrap(),
        "rev-a1",
        "original revision file must survive failed revision write and ENOSPC cp"
    );
    assert_eq!(mode_of(&skills.join("alpha")), 0o555);
    assert_eq!(mode_of(&skills.join("alpha/SKILL.md")), 0o444);
    assert_eq!(mode_of(&skills.join("alpha/scripts/run.sh")), 0o555);
    assert!(!base.join(".skill-backup").exists());
    assert!(!base.join(".skill-backup-revs").exists());
    assert!(!base.join(".skill-backup-new").exists());
    assert!(entries(&uploads).is_empty());
}

#[test]
fn skills_remove_cleans_read_only_backup_directories() {
    struct WritableGuard(PathBuf);
    impl Drop for WritableGuard {
        fn drop(&mut self) {
            let _ = Command::new("chmod")
                .args(["-R", "u+w"])
                .arg(&self.0)
                .status();
        }
    }

    let remove_script = include_str!("../src/control/skills_remove.sh");
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let xdg = dir.path().join("xdg");
    let base = xdg.join("troupe");
    let _writable = WritableGuard(base.clone());
    let skills = base.join("skills");
    let revs = base.join("skill-revisions");
    let backup = base.join(".skill-backup");
    let rev_backup = base.join(".skill-backup-revs");
    let new_markers = base.join(".skill-backup-new");
    let stage = base.join(".skill-stage.abc123");
    let uploads = base.join("uploads");
    for path in [
        &home,
        &skills,
        &revs,
        &backup,
        &rev_backup,
        &new_markers,
        &stage,
        &uploads,
    ] {
        fs::create_dir_all(path).unwrap();
    }

    seed_read_only_skill(&skills, &revs, "alpha", "alpha-v1", "rev-a1");
    seed_read_only_skill(&backup, &rev_backup, "stale", "stale-v1", "rev-s1");
    fs::write(new_markers.join("half"), "").unwrap();
    put(&stage.join("partial"), &[("SKILL.md", "partial", 0o644)]);
    assert!(
        Command::new("chmod")
            .args(["-R", "a-w"])
            .arg(&stage)
            .status()
            .unwrap()
            .success()
    );
    fs::write(uploads.join("skills.0"), b"chunk").unwrap();

    let out = Command::new("sh")
        .arg("-c")
        .arg(remove_script)
        .arg("trp")
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &xdg)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "skills_remove.sh must clean read-only backup directories: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    for gone in [
        &skills,
        &revs,
        &uploads,
        &backup,
        &rev_backup,
        &new_markers,
        &stage,
    ] {
        assert!(
            !gone.exists(),
            "skills_remove.sh left behind {}",
            gone.display()
        );
    }
}

#[test]
fn skills_apply_rolls_back_pruned_skills_on_prune_failure() {
    struct WritableGuard(PathBuf);
    impl Drop for WritableGuard {
        fn drop(&mut self) {
            let _ = Command::new("chmod")
                .args(["-R", "u+w"])
                .arg(&self.0)
                .status();
        }
    }

    let apply_script = include_str!("../src/control/skills_apply.sh");
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let base = home.join(".local/share/troupe");
    let _writable = WritableGuard(base.clone());
    let uploads = base.join("uploads");
    let skills = base.join("skills");
    let revs = base.join("skill-revisions");
    fs::create_dir_all(&uploads).unwrap();
    fs::create_dir_all(&skills).unwrap();
    fs::create_dir_all(&revs).unwrap();

    seed_read_only_skill(&skills, &revs, "alpha", "alpha-v1", "rev-a1");
    seed_read_only_skill(&skills, &revs, "prune_a", "pa-v1", "rev-pa1");
    seed_read_only_skill(&skills, &revs, "prune_b", "pb-v1", "rev-pb1");

    let src = dir.path().join("tar-src");
    put(&src, &[("alpha/SKILL.md", "alpha-v2", 0o644)]);
    let upload = uploads.join("prunefail");
    assert!(
        Command::new("tar")
            .args(["-czf"])
            .arg(uploads.join("prunefail.0"))
            .arg("-C")
            .arg(&src)
            .args(["alpha"])
            .status()
            .unwrap()
            .success()
    );

    let real_chmod = real_tool("chmod");
    let tripped = dir.path().join("tripped");
    let fake_bin = dir.path().join("bin");
    fs::create_dir_all(&fake_bin).unwrap();
    let chmod_shim = fake_bin.join("chmod");
    fs::write(
        &chmod_shim,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  */skills/prune_b*)\n    if [ ! -e '{tripped}' ]; then\n      : > '{tripped}'\n      exit 1\n    fi\n    ;;\nesac\nexec '{real_chmod}' \"$@\"\n",
            tripped = tripped.display(),
            real_chmod = real_chmod,
        ),
    )
    .unwrap();
    fs::set_permissions(&chmod_shim, fs::Permissions::from_mode(0o755)).unwrap();
    let path_env = format!("{}:{}", fake_bin.display(), std::env::var("PATH").unwrap());

    let out = Command::new("sh")
        .arg("-c")
        .arg(apply_script)
        .arg("trp")
        .arg(&base)
        .arg(&upload)
        .arg("1")
        .args(["alpha", "rev-a2", "1"])
        .env("HOME", &home)
        .env("SHELL", "/bin/sh")
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert!(!out.status.success(), "prune stage failure must fail sync");

    let mode_of = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    for (name, expected_body, expected_rev) in [
        ("alpha", "alpha-v1", "rev-a1"),
        ("prune_a", "pa-v1", "rev-pa1"),
        ("prune_b", "pb-v1", "rev-pb1"),
    ] {
        assert_eq!(
            fs::read_to_string(skills.join(name).join("SKILL.md")).unwrap(),
            expected_body,
            "{name} must roll back on prune failure"
        );
        assert_eq!(
            fs::read_to_string(revs.join(name)).unwrap(),
            expected_rev,
            "{name} revision must roll back on prune failure"
        );
        assert_eq!(mode_of(&skills.join(name)), 0o555);
        assert_eq!(mode_of(&skills.join(name).join("SKILL.md")), 0o444);
        assert_eq!(mode_of(&skills.join(name).join("scripts/run.sh")), 0o555);
    }
    assert!(!base.join(".skill-backup").exists());
    assert!(!base.join(".skill-backup-revs").exists());
    assert!(!base.join(".skill-backup-new").exists());
    assert!(entries(&uploads).is_empty());
}

#[test]
fn preview_cache_reuses_fetched_repo_without_reaccessing_source_and_enforces_cap() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();

    let existing_repo = root.join("existing-pack");
    new_repo(
        &existing_repo,
        &home,
        &[("review/SKILL.md", &skill("review"), 0o644)],
    );

    let target_repo = root.join("target-pack");
    new_repo(
        &target_repo,
        &home,
        &[
            ("review/SKILL.md", &skill("review"), 0o644),
            ("deploy/SKILL.md", &skill("deploy"), 0o644),
        ],
    );

    let server = control(root, &[]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);

    let _existing = ok(
        &mut client,
        "skillPack.create",
        json!({
            "name": "Existing",
            "source": {"kind": "git", "url": existing_repo},
            "lockedCommit": null,
            "enabledSkills": ["review"]
        }),
    );

    let target_source = json!({"kind": "git", "url": format!("file://{}", target_repo.display())});
    let preview = ok(&mut client, "skillPack.preview", target_source.clone());
    let commit = preview["commit"].as_str().unwrap().to_owned();

    fs::remove_dir_all(&target_repo).unwrap();
    assert!(!target_repo.exists());

    let clash = client.rpc(
        "skillPack.create",
        json!({
            "name": "Cached Pack",
            "source": target_source,
            "lockedCommit": commit,
            "enabledSkills": ["review"]
        }),
    );
    assert_eq!(clash["error"]["code"], 1004, "{clash}");

    let created = ok(
        &mut client,
        "skillPack.create",
        json!({
            "name": "Cached Pack",
            "source": target_source,
            "lockedCommit": commit,
            "enabledSkills": ["deploy"]
        }),
    );
    assert_eq!(created["config"]["lockedCommit"], commit);
    assert_eq!(created["config"]["enabledSkills"], json!(["deploy"]));

    let mut last_extra_repo = PathBuf::new();
    let mut last_extra_source = Value::Null;
    let mut last_extra_commit = String::new();
    for i in 0..5 {
        let extra = root.join(format!("extra-{i}"));
        new_repo(
            &extra,
            &home,
            &[(
                &format!("skill-{i}/SKILL.md"),
                &skill(&format!("skill-{i}")),
                0o644,
            )],
        );
        let source = json!({"kind": "git", "url": format!("file://{}", extra.display())});
        let preview = ok(&mut client, "skillPack.preview", source.clone());
        if i == 4 {
            last_extra_repo = extra;
            last_extra_source = source;
            last_extra_commit = preview["commit"].as_str().unwrap().to_owned();
        }
    }
    let cache_dir = root.join("skill-packs/.preview-cache");
    let cached_entries = entries(&cache_dir);
    assert!(
        cached_entries.len() <= 4,
        "preview cache must stay bounded to 4 entries, found {cached_entries:?}"
    );
    assert_eq!(cached_entries.len(), 4);

    fs::remove_dir_all(&last_extra_repo).unwrap();
    assert!(!last_extra_repo.exists());
    let fifth_created = ok(
        &mut client,
        "skillPack.create",
        json!({
            "name": "Fifth Cached Pack",
            "source": last_extra_source,
            "lockedCommit": last_extra_commit,
            "enabledSkills": ["skill-4"]
        }),
    );
    assert_eq!(fifth_created["config"]["lockedCommit"], last_extra_commit);
    assert_eq!(fifth_created["config"]["enabledSkills"], json!(["skill-4"]));

    drop(client);
    drop(server);
}

#[test]
fn start_import_runs_asynchronously_without_blocking_other_rpcs_and_pins_zero_enabled_skills() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    let bin = root.join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin).unwrap();

    let repo = root.join("pack-async");
    let head = new_repo(
        &repo,
        &home,
        &[
            ("review/SKILL.md", &skill("review"), 0o644),
            (
                "deploy/SKILL.md",
                "---\nname: deploy\ndescription: Manual deploy\ndisable-model-invocation: true\n---\nDeploy.\n",
                0o644,
            ),
        ],
    );

    let real_git = real_tool("git");
    let ready = root.join("fetch-ready");
    let go = root.join("fetch-go");
    let git_shim = bin.join("git");
    fs::write(
        &git_shim,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  *fetch*)\n    if [ ! -e '{go}' ]; then\n      : > '{ready}.tmp' && mv '{ready}.tmp' '{ready}'\n      while [ ! -e '{go}' ]; do sleep 0.02; done\n    fi\n    ;;\nesac\nexec '{real_git}' \"$@\"\n",
            go = go.display(),
            ready = ready.display(),
            real_git = real_git,
        ),
    )
    .unwrap();
    fs::set_permissions(&git_shim, fs::Permissions::from_mode(0o755)).unwrap();

    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let _server = control(
        root,
        &[("PATH", &path), ("TROUPE_SKILL_PACK_CHECK_SECS", "3600")],
    );
    let mut client = Client::connect(root);
    client.handshake("desk", None);

    let url = format!("file://{}", repo.display());
    let started = ok(
        &mut client,
        "skillPack.startImport",
        json!({"source": {"kind": "git", "url": url}}),
    );
    let job_id = started["id"].as_str().unwrap().to_owned();
    assert!(job_id.starts_with("skill-import:"), "{started}");
    assert_eq!(started["name"], "pack-async");
    assert_eq!(started["stage"], "fetching");

    wait_for(Duration::from_secs(5), "gated git fetch to start", || {
        ready.is_file()
    });

    let list_while_fetching = ok(&mut client, "skillPack.list", json!({}));
    assert_eq!(list_while_fetching, json!([]));

    let mut viewer = Client::connect(root);
    viewer.handshake("viewer", None);
    let resumed = ok(&mut viewer, "events.resume", json!({}));
    let live_imports = resumed["snapshot"]["skillPackImports"].as_array().unwrap();
    assert_eq!(live_imports.len(), 1, "{resumed}");
    assert_eq!(live_imports[0]["id"], job_id);
    assert_eq!(live_imports[0]["stage"], "fetching");
    drop(viewer);

    let dup_start = client.rpc(
        "skillPack.startImport",
        json!({"source": {"kind": "git", "url": format!("file://{}/", repo.display())}}),
    );
    assert_eq!(dup_start["error"]["code"], 1007, "{dup_start}");
    assert_eq!(dup_start["error"]["data"]["existingImportId"], job_id);

    let dup_create = client.rpc(
        "skillPack.create",
        json!({
            "name": "Duplicate",
            "source": {"kind": "git", "url": format!("file://{}.git", repo.display())},
            "lockedCommit": null,
            "enabledSkills": []
        }),
    );
    assert_eq!(dup_create["error"]["code"], 1007, "{dup_create}");
    assert_eq!(dup_create["error"]["data"]["existingImportId"], job_id);

    fs::write(&go, "").unwrap();

    wait_for(Duration::from_secs(10), "async import to finish", || {
        ok(&mut client, "skillPack.list", json!({}))
            .as_array()
            .is_some_and(|list| list.len() == 1)
    });

    let packs = ok(&mut client, "skillPack.list", json!({}));
    let pack = &packs[0];
    assert_eq!(pack["config"]["name"], "pack-async");
    assert_eq!(pack["config"]["lockedCommit"], head);
    assert_eq!(pack["config"]["enabledSkills"], json!([]));
    assert_eq!(
        names(pack),
        vec![
            ("deploy".into(), false, Value::Null),
            ("review".into(), false, Value::Null),
        ]
    );
    assert_eq!(pack["skills"][0]["manualOnly"], true);
    assert_eq!(pack["skills"][1]["manualOnly"], false);

    let mut viewer2 = Client::connect(root);
    viewer2.handshake("viewer2", None);
    let after = ok(&mut viewer2, "events.resume", json!({}));
    assert_eq!(after["snapshot"]["skillPackImports"], json!([]));
    assert!(
        persisted_pack_repos(root)
            .iter()
            .all(|name| !name.starts_with(".import-")),
        "no .import-* scratch dirs should remain"
    );
}

#[test]
fn cancel_import_aborts_in_flight_git_cleans_scratch_and_is_idempotent() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    let bin = root.join("bin");
    let pid_file = root.join("git.pid");
    let child_pid_file = root.join("git.pid.child");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let git = bin.join("git");
    fs::write(
        &git,
        format!(
            "#!/bin/sh\necho $$ > '{0}.part'; mv '{0}.part' '{0}'\nsleep 60 &\necho $! > '{1}.part'; mv '{1}.part' '{1}'\nwait\n",
            pid_file.display(),
            child_pid_file.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();

    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let _server = control(root, &[("PATH", &path), ("TROUPE_GIT_TIMEOUT_SECS", "60")]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);

    let started = ok(
        &mut client,
        "skillPack.startImport",
        json!({"name": "Hanging", "source": {"kind": "git", "url": "https://example.invalid/hanging.git"}}),
    );
    let job_id = started["id"].as_str().unwrap().to_owned();

    wait_for(
        Duration::from_secs(5),
        "hanging git process to start",
        || pid_file.is_file() && child_pid_file.is_file(),
    );

    assert_eq!(
        ok(&mut client, "skillPack.cancelImport", json!({"id": job_id})),
        Value::Null
    );

    let pids = [&pid_file, &child_pid_file];
    let pid = |path: &Path| fs::read_to_string(path).unwrap();
    wait_for(
        Duration::from_secs(5),
        "cancelled git process group to exit",
        || {
            pids.iter().all(|path| {
                !Command::new("kill")
                    .args(["-0", pid(path).trim()])
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
            })
        },
    );
    wait_for(Duration::from_secs(5), "scratch directory cleanup", || {
        persisted_pack_repos(root)
            .iter()
            .all(|name| !name.starts_with(".import-"))
    });

    let mut viewer = Client::connect(root);
    viewer.handshake("viewer", None);
    let snapshot = ok(&mut viewer, "events.resume", json!({}));
    assert_eq!(snapshot["snapshot"]["skillPackImports"], json!([]));

    assert_eq!(
        ok(&mut client, "skillPack.cancelImport", json!({"id": job_id})),
        Value::Null
    );
}

#[test]
fn failed_import_transitions_to_failed_dismisses_cleanly_and_restart_clears_zombie_imports() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let missing_dir = root.join("does-not-exist");

    let server = control(root, &[("TROUPE_SKILL_PACK_CHECK_SECS", "3600")]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);

    let started = ok(
        &mut client,
        "skillPack.startImport",
        json!({"name": "Missing", "source": {"kind": "directory", "path": missing_dir}}),
    );
    let job_id = started["id"].as_str().unwrap().to_owned();

    let mut seq_with_failed = String::new();
    wait_for(Duration::from_secs(5), "import job to fail", || {
        let mut viewer = Client::connect(root);
        viewer.handshake("viewer", None);
        let resumed = ok(&mut viewer, "events.resume", json!({}));
        let imports = resumed["snapshot"]["skillPackImports"].as_array().unwrap();
        if imports.len() == 1 && imports[0]["id"] == job_id && imports[0]["stage"] == "failed" {
            assert!(
                imports[0]["error"]
                    .as_str()
                    .is_some_and(|msg| !msg.is_empty()),
                "{resumed}"
            );
            seq_with_failed = resumed["latest"].as_str().unwrap().to_owned();
            true
        } else {
            false
        }
    });
    assert!(
        persisted_pack_repos(root)
            .iter()
            .all(|name| !name.starts_with(".import-"))
    );

    drop(client);
    drop(server);

    let _restarted = control(root, &[("TROUPE_SKILL_PACK_CHECK_SECS", "3600")]);
    let mut snap_client = Client::connect(root);
    snap_client.handshake("snap", None);
    let snap = ok(&mut snap_client, "events.resume", json!({}));
    assert_eq!(snap["snapshot"]["skillPackImports"], json!([]));

    let mut delta_client = Client::connect(root);
    delta_client.handshake("delta", None);
    let delta = ok(
        &mut delta_client,
        "events.resume",
        json!({"lastSequence": seq_with_failed}),
    );
    assert_eq!(delta["mode"], "delta", "{delta}");
    let events = delta["events"].as_array().unwrap();
    assert!(
        events.iter().any(|record| {
            record["event"]["kind"] == "skillPackImportsChanged"
                && record["event"]["imports"] == json!([])
        }),
        "delta resume after restart must clear pre-restart imports: {delta}"
    );

    let mut rpc_client = Client::connect(root);
    rpc_client.handshake("rpc2", None);
    let started2 = ok(
        &mut rpc_client,
        "skillPack.startImport",
        json!({"name": "MissingAgain", "source": {"kind": "directory", "path": missing_dir}}),
    );
    let job_id2 = started2["id"].as_str().unwrap().to_owned();
    wait_for(Duration::from_secs(5), "second import job to fail", || {
        let mut viewer = Client::connect(root);
        viewer.handshake("viewer2", None);
        let resumed = ok(&mut viewer, "events.resume", json!({}));
        resumed["snapshot"]["skillPackImports"]
            .as_array()
            .is_some_and(|list| list.len() == 1 && list[0]["stage"] == "failed")
    });
    ok(
        &mut rpc_client,
        "skillPack.cancelImport",
        json!({"id": job_id2}),
    );
    let mut viewer3 = Client::connect(root);
    viewer3.handshake("viewer3", None);
    let after_dismiss = ok(&mut viewer3, "events.resume", json!({}));
    assert_eq!(after_dismiss["snapshot"]["skillPackImports"], json!([]));
}

#[test]
fn duplicate_source_returns_1007_across_rpcs_and_legacy_duplicates_on_disk_still_load_and_update() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();

    let repo_a = root.join("repo-a");
    new_repo(&repo_a, &home, &[("a/SKILL.md", &skill("a"), 0o644)]);
    let repo_b = root.join("repo-b");
    new_repo(&repo_b, &home, &[("b/SKILL.md", &skill("b"), 0o644)]);
    let dir_a = root.join("dir-a");
    put(&dir_a, &[("d/SKILL.md", &skill("d"), 0o644)]);
    let dir_a_link = root.join("dir-a-link");
    std::os::unix::fs::symlink(&dir_a, &dir_a_link).unwrap();

    let server = control(root, &[("TROUPE_SKILL_PACK_CHECK_SECS", "3600")]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);

    let pack_a = ok(
        &mut client,
        "skillPack.create",
        json!({
            "name": "Pack A",
            "source": {"kind": "git", "url": format!("file://{}/", repo_a.display())},
            "lockedCommit": null,
            "enabledSkills": ["a"]
        }),
    );
    let pack_a_id = pack_a["id"].as_str().unwrap().to_owned();

    let dup_start = client.rpc(
        "skillPack.startImport",
        json!({"source": {"kind": "git", "url": format!("file://{}.git", repo_a.display())}}),
    );
    assert_eq!(dup_start["error"]["code"], 1007, "{dup_start}");
    assert_eq!(dup_start["error"]["data"]["existingPackId"], pack_a_id);
    assert!(dup_start["error"]["data"]["canonicalSource"].is_string());

    let dup_create = client.rpc(
        "skillPack.create",
        json!({
            "name": "Pack A Dup",
            "source": {"kind": "git", "url": format!("file://{}", repo_a.display())},
            "lockedCommit": null,
            "enabledSkills": []
        }),
    );
    assert_eq!(dup_create["error"]["code"], 1007, "{dup_create}");
    assert_eq!(dup_create["error"]["data"]["existingPackId"], pack_a_id);

    let pack_d = ok(
        &mut client,
        "skillPack.create",
        json!({
            "name": "Dir A",
            "source": {"kind": "directory", "path": dir_a},
            "lockedCommit": null,
            "enabledSkills": ["d"]
        }),
    );
    let dup_symlink = client.rpc(
        "skillPack.startImport",
        json!({"source": {"kind": "directory", "path": dir_a_link}}),
    );
    assert_eq!(dup_symlink["error"]["code"], 1007, "{dup_symlink}");
    assert_eq!(dup_symlink["error"]["data"]["existingPackId"], pack_d["id"]);

    let pack_b = ok(
        &mut client,
        "skillPack.create",
        json!({
            "name": "Pack B",
            "source": {"kind": "git", "url": format!("file://{}", repo_b.display())},
            "lockedCommit": null,
            "enabledSkills": ["b"]
        }),
    );
    let dup_update = client.rpc(
        "skillPack.update",
        json!({
            "id": pack_b["id"],
            "config": {
                "name": "Pack B",
                "source": {"kind": "git", "url": format!("file://{}.git", repo_a.display())},
                "lockedCommit": pack_b["config"]["lockedCommit"],
                "enabledSkills": ["b"]
            }
        }),
    );
    assert_eq!(dup_update["error"]["code"], 1007, "{dup_update}");
    assert_eq!(dup_update["error"]["data"]["existingPackId"], pack_a_id);

    let updated_b = ok(
        &mut client,
        "skillPack.update",
        json!({
            "id": pack_b["id"],
            "config": {
                "name": "Pack B Renamed",
                "source": pack_b["config"]["source"],
                "lockedCommit": pack_b["config"]["lockedCommit"],
                "enabledSkills": []
            }
        }),
    );
    assert_eq!(updated_b["config"]["name"], "Pack B Renamed");

    drop(client);
    drop(server);

    let legacy_id = "skill-pack:legacydup";
    let legacy_file = root.join("config/skill-packs/legacydup.json");
    fs::write(
        &legacy_file,
        serde_json::to_string_pretty(&json!({
            "id": legacy_id,
            "config": {
                "name": "Legacy Dup A",
                "source": pack_a["config"]["source"],
                "lockedCommit": pack_a["config"]["lockedCommit"],
                "enabledSkills": []
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let pack_a_hex = pack_a_id.strip_prefix("skill-pack:").unwrap();
    let copy_status = Command::new("cp")
        .args(["-R"])
        .arg(root.join(format!("skill-packs/{pack_a_hex}.git")))
        .arg(root.join("skill-packs/legacydup.git"))
        .status()
        .unwrap();
    assert!(copy_status.success());

    let _restarted = control(root, &[("TROUPE_SKILL_PACK_CHECK_SECS", "3600")]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);
    let listed = ok(&mut client, "skillPack.list", json!({}));
    let ids: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&pack_a_id.as_str()), "{listed}");
    assert!(ids.contains(&legacy_id), "{listed}");

    let renamed_a = ok(
        &mut client,
        "skillPack.update",
        json!({
            "id": pack_a_id,
            "config": {
                "name": "Pack A Renamed",
                "source": pack_a["config"]["source"],
                "lockedCommit": pack_a["config"]["lockedCommit"],
                "enabledSkills": ["a"]
            }
        }),
    );
    assert_eq!(renamed_a["config"]["name"], "Pack A Renamed");
}

#[test]
fn check_pack_updates_refreshes_single_pack_and_returns_available_commit() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();

    let repo = root.join("pack-check");
    let first = new_repo(&repo, &home, &[("tdd/SKILL.md", &skill("tdd"), 0o644)]);

    let _server = control(root, &[("TROUPE_SKILL_PACK_CHECK_SECS", "3600")]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);

    let pack = ok(
        &mut client,
        "skillPack.create",
        json!({
            "name": "Checked",
            "source": {"kind": "git", "url": repo},
            "lockedCommit": null,
            "enabledSkills": ["tdd"]
        }),
    );
    assert_eq!(pack["config"]["lockedCommit"], first);
    assert_eq!(pack["availableCommit"], Value::Null);

    put(&repo, &[("grill/SKILL.md", &skill("grill"), 0o644)]);
    let second = commit_all(&repo, &home, "add grill");

    let checked = ok(
        &mut client,
        "skillPack.checkUpdates",
        json!({"packId": pack["id"]}),
    );
    assert_eq!(checked["config"]["lockedCommit"], first);
    assert_eq!(checked["availableCommit"], second);

    ok(
        &mut client,
        "skillPack.pin",
        json!({"packId": pack["id"], "commit": second}),
    );
    let up_to_date = ok(
        &mut client,
        "skillPack.checkUpdates",
        json!({"packId": pack["id"]}),
    );
    assert_eq!(up_to_date["config"]["lockedCommit"], second);
    assert_eq!(up_to_date["availableCommit"], Value::Null);
}

#[test]
fn concurrent_check_pack_updates_serializes_directory_and_git_packs() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    let bin = root.join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin).unwrap();

    let git_repo = root.join("concurrent-git");
    let git_v1 = new_repo(&git_repo, &home, &[("tdd/SKILL.md", &skill("tdd"), 0o644)]);

    let folder = root.join("concurrent-dir");
    put(&folder, &[("lint/SKILL.md", &skill("lint"), 0o644)]);

    let real_git = real_tool("git");
    let fetch_log = root.join("fetch.count");
    let fetch_ready = root.join("fetch-ready");
    let fetch_go = root.join("fetch-go");
    let git_shim = bin.join("git");
    fs::write(
        &git_shim,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  *fetch*|*update-index*)\n    if [ -e '{arm}' ]; then\n      echo x >> '{log}'\n      if [ ! -e '{go}' ]; then\n        : > '{ready}.tmp' && mv '{ready}.tmp' '{ready}'\n        while [ ! -e '{go}' ]; do sleep 0.02; done\n      fi\n    fi\n    ;;\nesac\nexec '{real_git}' \"$@\"\n",
            arm = root.join("arm-gate").display(),
            log = fetch_log.display(),
            go = fetch_go.display(),
            ready = fetch_ready.display(),
            real_git = real_git,
        ),
    )
    .unwrap();
    fs::set_permissions(&git_shim, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());

    let _server = control(
        root,
        &[("PATH", &path), ("TROUPE_SKILL_PACK_CHECK_SECS", "3600")],
    );
    let mut client1 = Client::connect(root);
    client1.handshake("desk1", None);
    let mut client2 = Client::connect(root);
    client2.handshake("desk2", None);

    let git_pack = ok(
        &mut client1,
        "skillPack.create",
        json!({
            "name": "Concurrent Git",
            "source": {"kind": "git", "url": git_repo},
            "lockedCommit": null,
            "enabledSkills": ["tdd"]
        }),
    );
    assert_eq!(git_pack["config"]["lockedCommit"], git_v1);
    let dir_pack = ok(
        &mut client1,
        "skillPack.create",
        json!({
            "name": "Concurrent Dir",
            "source": {"kind": "directory", "path": folder},
            "lockedCommit": null,
            "enabledSkills": ["lint"]
        }),
    );
    let dir_v1 = dir_pack["config"]["lockedCommit"]
        .as_str()
        .unwrap()
        .to_owned();

    put(&git_repo, &[("grill/SKILL.md", &skill("grill"), 0o644)]);
    let git_v2 = commit_all(&git_repo, &home, "add grill");

    fs::write(root.join("arm-gate"), "").unwrap();
    client1.send("skillPack.checkUpdates", json!({"packId": git_pack["id"]}));
    client2.send("skillPack.checkUpdates", json!({"packId": git_pack["id"]}));
    wait_for(Duration::from_secs(5), "first git fetch to pause", || {
        fetch_ready.is_file()
    });
    fs::write(&fetch_go, "").unwrap();

    let git_r1 = client1.receive_with_timeout(Duration::from_secs(15));
    let git_r2 = client2.receive_with_timeout(Duration::from_secs(15));
    assert_eq!(git_r1["result"]["availableCommit"], git_v2, "{git_r1}");
    assert_eq!(git_r2["result"]["availableCommit"], git_v2, "{git_r2}");

    let _ = fs::remove_file(&fetch_ready);
    let _ = fs::remove_file(&fetch_go);
    put(&folder, &[("format/SKILL.md", &skill("format"), 0o644)]);
    client1.send("skillPack.checkUpdates", json!({"packId": dir_pack["id"]}));
    client2.send("skillPack.checkUpdates", json!({"packId": dir_pack["id"]}));
    wait_for(
        Duration::from_secs(5),
        "first directory update-index to pause",
        || fetch_ready.is_file(),
    );
    fs::write(&fetch_go, "").unwrap();

    let dir_r1 = client1.receive_with_timeout(Duration::from_secs(15));
    let dir_r2 = client2.receive_with_timeout(Duration::from_secs(15));
    assert!(
        dir_r1["result"]["availableCommit"]
            .as_str()
            .is_some_and(|commit| commit != dir_v1),
        "{dir_r1}"
    );
    assert_eq!(
        dir_r1["result"]["availableCommit"], dir_r2["result"]["availableCommit"],
        "{dir_r1} vs {dir_r2}"
    );
}

#[test]
fn start_import_accepts_non_ascii_directory_and_git_paths_without_panicking() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();

    let utf8_folder = root.join("\u{6280}\u{80fd}");
    put(
        &utf8_folder,
        &[("review/SKILL.md", &skill("review"), 0o644)],
    );
    let utf8_repo = root.join("\u{4e2d}\u{6587}ab");
    let head = new_repo(
        &utf8_repo,
        &home,
        &[("deploy/SKILL.md", &skill("deploy"), 0o644)],
    );

    let _server = control(root, &[("TROUPE_SKILL_PACK_CHECK_SECS", "3600")]);
    let mut client = Client::connect(root);
    client.handshake("desk", None);

    let dir_job = ok(
        &mut client,
        "skillPack.startImport",
        json!({"source": {"kind": "directory", "path": utf8_folder}}),
    );
    assert_eq!(dir_job["name"], "\u{6280}\u{80fd}");

    let git_job = ok(
        &mut client,
        "skillPack.startImport",
        json!({"source": {"kind": "git", "url": format!("file://{}", utf8_repo.display())}}),
    );
    assert_eq!(git_job["name"], "\u{4e2d}\u{6587}ab");

    wait_for(
        Duration::from_secs(10),
        "both non-ascii imports to finish",
        || {
            ok(&mut client, "skillPack.list", json!({}))
                .as_array()
                .is_some_and(|list| list.len() == 2)
        },
    );
    let packs = ok(&mut client, "skillPack.list", json!({}));
    assert!(
        packs
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["config"]["name"] == "\u{4e2d}\u{6587}ab"
                && p["config"]["lockedCommit"] == head),
        "{packs}"
    );
}
