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
        entries(&root.join("skill-packs")).is_empty(),
        "preview keeps nothing"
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
    assert_eq!(
        entries(&root.join("skill-packs")),
        vec![format!("{hex}.git")]
    );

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
    assert_eq!(entries(&root.join("skill-packs")).len(), 1);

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
    assert_eq!(entries(&root.join("skill-packs")).len(), 1);
    let b = ok(&mut client, "skillPack.get", json!({"id":b["id"]}));
    assert_eq!(names(&b)[1], ("tdd".into(), false, Value::Null));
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

        ok(
            &mut client,
            "machineProfile.update",
            json!({"id":profile["id"],"config":{"name":"dev","skills":[{"packId":pack["id"],"skill":"a"},{"packId":local["id"],"skill":"d"}]}}),
        );
        wait_for(Duration::from_secs(15), "copy of b removed", || {
            !skills.join("b").exists()
                && fs::symlink_metadata(user.join(".agents/skills/troupe-b")).is_err()
                && !rig.troupe().join("skill-revisions/b").exists()
        });
        assert!(fs::symlink_metadata(user.join(".agents/skills/troupe-a")).is_ok());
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

        let removed = client.rpc("machine.delete", json!({"id":machine["id"]}));
        assert_eq!(removed["result"]["paths"], json!([]), "{removed}");
        assert!(removed["result"].get("warning").is_none(), "{removed}");
        assert!(!skills.exists());
        assert!(fs::symlink_metadata(user.join(".agents/skills/troupe-a")).is_err());
        assert!(fs::symlink_metadata(user.join(".agents/skills/troupe-user")).is_ok());
        assert!(user.join(".agents/skills/mine/SKILL.md").exists());
        assert!(user.join(".claude/skills/b/SKILL.md").exists());
        assert!(statuses(&mut client, &pack).is_empty());
        drop(client);
        drop(_server);
        rig.close();
    }

    #[test]
    fn codex_links_follow_synced_skills_unless_the_user_holds_the_name_and_leave_with_the_pack() {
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

        assert_eq!(
            fs::read_link(links.join("troupe-x")).unwrap(),
            skills.join("x")
        );
        assert_eq!(
            fs::read_to_string(links.join("troupe-x/SKILL.md")).unwrap(),
            skill("x")
        );
        assert!(fs::symlink_metadata(links.join("troupe-y")).is_err());
        assert!(fs::symlink_metadata(links.join("troupe-w")).is_err());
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
                ("z", "codex", "conflict"),
                ("z", "agy", "synced")
            ]
            .map(|(s, c, v)| (s.into(), c.into(), v.into()))
            .to_vec()
        );

        ok(&mut client, "skillPack.delete", json!({"id":pack["id"]}));
        wait_for(Duration::from_secs(15), "links leave with the pack", || {
            entries(&skills).is_empty() && fs::symlink_metadata(links.join("troupe-x")).is_err()
        });
        assert_eq!(entries(&skills), Vec::<String>::new());
        assert_eq!(entries(&links), vec!["troupe-z", "y"]);
        assert_eq!(
            fs::read_to_string(links.join("y/SKILL.md")).unwrap(),
            "user y"
        );
        assert_eq!(
            fs::read_to_string(links.join("troupe-z/SKILL.md")).unwrap(),
            "user z"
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
                "~/.agents/skills/troupe-*"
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
}
