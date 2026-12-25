#![cfg(target_os = "linux")]
mod support;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use support::{Client, Process, start_command};
use troupe_testkit::HcSession;

struct Rig {
    control: HcSession,
    remote: HcSession,
    dir: PathBuf,
}

impl Rig {
    fn new() -> Self {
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
        let ssh = bin.join("ssh");
        fs::write(
            &ssh,
            format!(
                "#!/bin/sh\nfor last do :; done\nexec env -i {} sh -c \"$last\"\n",
                environment.join(" ")
            ),
        )
        .unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
        for cli in ["claude", "codex", "agy"] {
            fs::write(
                remote.root().join(format!("{cli}.json")),
                json!({"version":"9.9.9","logged_in":true,"steps":[]}).to_string(),
            )
            .unwrap();
        }
        let dir = control.root().join("troupe");
        fs::create_dir(&dir).unwrap();
        Self {
            control,
            remote,
            dir,
        }
    }

    fn start(&self) -> Process {
        let mut cmd = self.control.command("sh");
        cmd.env("TROUPE_DATA_DIR", &self.dir)
            .env("TROUPE_CONFIG_DIR", self.dir.join("config"))
            .args([
                "-c",
                "umask 077; exec \"$0\" control",
                env!("CARGO_BIN_EXE_trp"),
            ]);
        start_command(&self.dir, &mut cmd)
    }

    fn disconnect_remote(&self) {
        let listed = self
            .control
            .hc()
            .args(["machine", "ls", "--json"])
            .output()
            .unwrap();
        let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
        for machine in listed["machines"].as_array().unwrap() {
            let name = machine["name"].as_str().unwrap();
            let removed = self
                .control
                .hc()
                .args(["machine", "rm", name])
                .output()
                .unwrap();
            assert!(removed.status.success(), "{removed:?}");
        }
    }

    fn close(self) {
        self.control.close().unwrap();
        self.remote.close().unwrap();
    }
}

fn ok(client: &mut Client, method: &str, input: Value) -> Value {
    let reply = client.rpc(method, input);
    assert!(reply["error"].is_null(), "{method}: {reply}");
    reply["result"].clone()
}

fn add_machine(client: &mut Client) -> Value {
    let machine = ok(
        client,
        "machine.create",
        json!({"address":{"kind":"ssh","host":"worker"},"config":{"name":"Worker","canSleep":false}}),
    );
    assert_eq!(machine["connection"], "online", "{machine}");
    machine
}

fn role_instructions(client: &mut Client, name: &str) -> Option<String> {
    ok(client, "role.list", json!({}))
        .as_array()
        .unwrap()
        .iter()
        .find(|role| role["config"]["name"] == name)
        .map(|role| role["config"]["instructions"].as_str().unwrap().to_owned())
}

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn ssh_machine_directory_is_read_through_hc_and_only_copied() {
    let rig = Rig::new();
    let legacy = rig.remote.root().join("legacy");
    let reviewer = legacy.join("reviewer.md");
    put(
        &reviewer,
        "# Reviewer\n\nReview /old/worktree\nrepository=acme/troupe\n",
    );
    put(&legacy.join("nested/qa.MD"), "# QA\n\nTest\n");
    put(&legacy.join("notes.txt"), "Invalid Markdown\n");
    std::os::unix::fs::symlink(&reviewer, legacy.join("alias.md")).unwrap();
    let _control = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("importer", None);
    let machine = add_machine(&mut client);
    let machine_id = machine["id"].clone();

    let candidates = ok(
        &mut client,
        "config.previewImport",
        json!({"machineId":machine_id,"path":legacy}),
    );
    let candidates = candidates.as_array().unwrap();
    assert_eq!(candidates.len(), 2, "{candidates:?}");
    assert_eq!(
        candidates[0]["source"],
        json!({"machineId":machine_id,"path":legacy.join("nested/qa.MD")})
    );
    assert_eq!(
        candidates[1]["source"],
        json!({"machineId":machine_id,"path":reviewer})
    );
    assert!(candidates.iter().all(|c| c["linkAllowed"] == false));
    assert_eq!(candidates[1]["absolutePaths"], json!(["/old/worktree"]));
    assert_eq!(candidates[1]["projectFields"]["repository"], "acme/troupe");
    assert_eq!(
        candidates[1]["suggestedTarget"],
        json!({"kind":"role","name":"Reviewer"})
    );

    let linked = client.rpc(
        "config.import",
        json!({
            "source": candidates[1]["source"],
            "target": {"kind":"role","name":"Old review"},
            "mode":"link",
            "pathReplacements":{}
        }),
    );
    assert_eq!(linked["error"]["code"], -32602, "{linked}");
    assert!(
        linked["error"]["message"]
            .as_str()
            .unwrap()
            .contains("must be copied"),
        "{linked}"
    );
    assert!(fs::symlink_metadata(&reviewer).unwrap().is_file());
    assert_eq!(role_instructions(&mut client, "Old review"), None);

    let directory = client.rpc(
        "config.import",
        json!({
            "source": {"machineId":machine_id,"path":legacy},
            "target": {"kind":"role","name":"Directory"},
            "mode":"copy",
            "pathReplacements":{}
        }),
    );
    assert_eq!(directory["error"]["code"], -32602, "{directory}");

    let key = ok(
        &mut client,
        "config.import",
        json!({
            "source": candidates[1]["source"],
            "target": {"kind":"role","name":"Old review"},
            "mode":"copy",
            "pathReplacements":{"/old/worktree":"/new/worktree"}
        }),
    );
    assert_eq!(key["resource"], "role");
    assert_eq!(
        role_instructions(&mut client, "Old review").as_deref(),
        Some("# Reviewer\n\nReview /new/worktree\nrepository=acme/troupe\n")
    );
    assert!(fs::symlink_metadata(&reviewer).unwrap().is_file());
    let single = ok(
        &mut client,
        "config.previewImport",
        json!({"machineId":machine_id,"path":reviewer}),
    );
    assert_eq!(single.as_array().unwrap().len(), 1);
    assert_eq!(single[0]["linkAllowed"], false);

    let refused = |client: &mut Client, path: &Path| {
        let reply = client.rpc(
            "config.previewImport",
            json!({"machineId":machine_id,"path":path}),
        );
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        reply["error"]["message"].as_str().unwrap().to_owned()
    };
    let missing = refused(&mut client, &legacy.join("missing"));
    assert!(
        missing.contains("Import path must be a file or directory"),
        "{missing}"
    );
    let alias = rig.remote.root().join("legacy-alias");
    std::os::unix::fs::symlink(&legacy, &alias).unwrap();
    let alias = refused(&mut client, &alias);
    assert!(
        alias.contains("Import path must be a file or directory"),
        "{alias}"
    );
    let locked = rig.remote.root().join("locked/secret.md");
    put(&locked, "# Unreadable\n");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = refused(&mut client, locked.parent().unwrap());
    assert!(unreadable.contains("Cannot read"), "{unreadable}");
    assert!(!unreadable.contains("arithmetic"), "{unreadable}");
    let huge = rig.remote.root().join("huge/role.md");
    put(&huge, &"a".repeat(8 * 1024 * 1024 + 1));
    let oversized = refused(&mut client, huge.parent().unwrap());
    assert!(oversized.contains("8 MiB"), "{oversized}");

    rig.disconnect_remote();
    let offline = client.rpc(
        "config.previewImport",
        json!({"machineId":machine_id,"path":legacy}),
    );
    assert_eq!(offline["error"]["code"], -32602, "{offline}");
    assert!(
        offline["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Worker"),
        "{offline}"
    );
    let offline_import = client.rpc(
        "config.import",
        json!({
            "source": candidates[0]["source"],
            "target": {"kind":"role","name":"Old test"},
            "mode":"copy",
            "pathReplacements":{}
        }),
    );
    assert_eq!(offline_import["error"]["code"], -32602, "{offline_import}");
    assert_eq!(role_instructions(&mut client, "Old test"), None);
    drop(client);
    drop(_control);
    rig.close();
}

fn git_repository(core: &HcSession, path: &Path) {
    fs::create_dir(path).unwrap();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-qm",
            "initial",
            "--allow-empty",
        ],
    ] {
        let output = core
            .command("git")
            .current_dir(path)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
}

#[test]
fn project_create_and_same_path_update_retry_missing_directories() {
    let rig = Rig::new();
    let bin = rig.remote.root().join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), bin.join("trp")).unwrap();
    let server = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("projects", None);
    let worker = add_machine(&mut client);
    let path = rig.remote.root().join("repo");
    let probe = json!({"machineId":worker["id"], "path":path});
    let config = json!({
        "name":"worker", "primaryMachineId":worker["id"],
        "repositories":[{"machineId":worker["id"], "path":path}]
    });

    assert_eq!(
        ok(&mut client, "project.probeDirectory", probe.clone())["exists"],
        false
    );
    git_repository(&rig.remote, &path);
    let created = ok(&mut client, "project.create", config.clone());

    let moved = rig.remote.root().join("moved");
    fs::rename(&path, &moved).unwrap();
    assert_eq!(
        ok(&mut client, "project.probeDirectory", probe)["exists"],
        false
    );
    fs::rename(&moved, &path).unwrap();
    let updated = ok(
        &mut client,
        "project.update",
        json!({"id":created["id"], "config":config}),
    );
    assert_eq!(
        json!([created["directoryKind"], updated["directoryKind"]]),
        json!(["git", "git"]),
        "project.create and same-path project.update must retry the missing directory"
    );
    drop(client);
    drop(server);
    rig.close();
}

fn install_trp(rig: &Rig) {
    for core in [&rig.control, &rig.remote] {
        let bin = core.root().join(".local/bin");
        fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), bin.join("trp")).unwrap();
    }
}

fn stub_trp(core: &HcSession, script: &str) {
    let path = core.root().join(".local/bin/trp-stub");
    put(&path, &format!("#!/bin/sh\n{script}\n"));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(&path, path.with_file_name("trp")).unwrap();
}

fn control_machine_id(client: &mut Client) -> Value {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let info = ok(client, "control.info", json!({}));
        if info["controlMachineId"].is_string() {
            return info["controlMachineId"].clone();
        }
        assert!(
            Instant::now() < until,
            "Timed out waiting for control plane host ID. {info}"
        );
        troupe_testkit::blocking_sleep(Duration::from_millis(100));
    }
}

fn assert_directory_error(reply: &Value, code: i32, expected: &str) {
    assert_eq!(
        reply["error"]["code"], code,
        "Distinguish input errors (-32602) from remote execution or protocol failures (-32603). Avoid treating every nonzero exit as -32602. {reply}"
    );
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(!message.is_empty() && message.contains(expected), "{reply}");
    if code == -32602 {
        assert!(
            !message.contains("Machine command failed")
                && !message.contains("trp:")
                && message.trim() == message,
            "Return user-facing errors without internal command prefixes or trailing newlines. {reply}"
        );
    }
}

#[test]
fn project_directories_prefer_upgraded_trp_on_control_machine() {
    let rig = Rig::new();
    let home = rig.control.root();
    stub_trp(&rig.control, "exit 2");
    let bin = home.join(".local/share/troupe/bin");
    fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), bin.join("trp")).unwrap();
    let server = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("upgraded", None);
    let machine = control_machine_id(&mut client);
    for (method, input, path) in [
        (
            "project.listDirectories",
            json!({"machineId":machine}),
            home.to_owned(),
        ),
        (
            "project.createDirectory",
            json!({"machineId":machine,"parentPath":home,"name":"new project"}),
            home.join("new project"),
        ),
    ] {
        let reply = client.rpc(method, input);
        assert_eq!(
            reply["result"]["path"],
            json!(path),
            "Local machine.exec on the control plane requires on: null to prioritize ~/.local/share/troupe/bin/trp. {method} {reply}"
        );
        assert!(path.is_dir());
    }
    drop(client);
    drop(server);
    rig.close();
}

#[test]
fn project_directories_search_beyond_the_remote_listing_limit() {
    let rig = Rig::new();
    install_trp(&rig);
    let server = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("directory-search", None);
    let machine = add_machine(&mut client)["id"].clone();
    let parent = rig.remote.root().join("Remote Projects");
    fs::create_dir(&parent).unwrap();
    for index in 0..2000 {
        fs::create_dir(parent.join(format!("project-{index:04}"))).unwrap();
    }
    let target = parent.join("Zebra Notebook");
    fs::create_dir(&target).unwrap();
    let method = "project.listDirectories";
    let list = ok(
        &mut client,
        method,
        json!({"machineId":machine,"path":parent}),
    );
    let entries = list["entries"].as_array().unwrap();
    assert_eq!(
        entries.len(),
        2000,
        "machine.exec must return the full page"
    );
    assert_eq!(entries[1999]["name"], "project-1999");
    assert_eq!(list["truncated"], true);
    let filtered = ok(
        &mut client,
        method,
        json!({"machineId":machine,"path":parent,"query":"  BRA no  "}),
    );
    assert_eq!(
        filtered["entries"],
        json!([{"name":"Zebra Notebook","path":target,"kind":"plain"}])
    );
    assert_eq!(filtered["truncated"], false);
    drop(client);
    drop(server);
    rig.close();
}

#[test]
fn project_directories_forward_only_valid_nonempty_arguments_to_remote_trp() {
    let rig = Rig::new();
    let server = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("directory-arguments", None);
    let machine = add_machine(&mut client)["id"].clone();
    let home = rig.remote.root();
    let path = home.join("My Projects");
    fs::create_dir(&path).unwrap();
    let real = env!("CARGO_BIN_EXE_trp");
    stub_trp(
        &rig.remote,
        &format!(
            r#"if [ "$1" = list-directories ]; then
    printf '%s\n' "$@" >> "$HOME/arguments"
fi
exec "{real}" "$@""#
        ),
    );
    let method = "project.listDirectories";
    for input in [
        json!({"machineId":machine,"query":"y PRO"}),
        json!({"machineId":machine,"path":"","query":"  y PRO  "}),
    ] {
        let found = ok(&mut client, method, input);
        assert_eq!(found["path"], json!(home));
        assert_eq!(
            found["entries"],
            json!([{"name":"My Projects","path":path,"kind":"plain"}])
        );
    }
    let invalid = client.rpc(method, json!({"machineId":machine,"query":"abc\n"}));
    assert_directory_error(&invalid, -32602, "control characters");
    assert_eq!(
        fs::read_to_string(home.join("arguments")).unwrap(),
        "list-directories\n--query\ny PRO\n".repeat(2)
    );

    stub_trp(
        &rig.remote,
        &format!(
            r#"if [ "$1" = list-directories ] && [ "$#" -ne 1 ]; then
    [ "$#" -eq 2 ] && [ "$2" = "$HOME/My Projects" ] || exit 2
fi
exec "{real}" "$@""#
        ),
    );
    for input in [
        json!({"machineId":machine}),
        json!({"machineId":machine,"path":"","query":"   "}),
        json!({"machineId":machine,"path":path}),
        json!({"machineId":machine,"path":path,"query":""}),
    ] {
        let expected = if input["path"] == json!(path) {
            &path
        } else {
            home
        };
        assert_eq!(ok(&mut client, method, input)["path"], json!(expected));
    }
    drop(client);
    drop(server);
    rig.close();
}

#[test]
fn project_directories_distinguish_bad_input_from_machine_failures() {
    let rig = Rig::new();
    let home = rig.remote.root();
    let server = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("directory-errors", None);
    let machine = add_machine(&mut client)["id"].clone();
    let real = env!("CARGO_BIN_EXE_trp");
    stub_trp(&rig.remote, &format!(r#"exec "{real}" "$@""#));
    put(&home.join("file"), "");
    for (name, expected) in [
        ("bad\npath", "control characters"),
        ("missing", "does not exist"),
        ("file", "not a directory"),
    ] {
        let path = home.join(name);
        let list = client.rpc(
            "project.listDirectories",
            json!({"machineId":machine,"path":path}),
        );
        assert_directory_error(&list, -32602, expected);
        let create = client.rpc(
            "project.createDirectory",
            json!({"machineId":machine,"parentPath":path,"name":"child"}),
        );
        assert_directory_error(&create, -32602, expected);
    }
    let loop_path = home.join("loop");
    std::os::unix::fs::symlink("loop", &loop_path).unwrap();
    for method in ["project.probeDirectory", "project.listDirectories"] {
        let reply = client.rpc(method, json!({"machineId":machine,"path":loop_path}));
        assert_directory_error(&reply, -32603, "");
    }
    stub_trp(&rig.remote, &format!(r#"unset HOME; exec "{real}" "$@""#));
    let missing_home = client.rpc("project.listDirectories", json!({"machineId":machine}));
    assert_directory_error(&missing_home, -32603, "HOME environment variable is unset");
    for script in [
        "exit 127",
        "echo 'Usage: trp' >&2; exit 2",
        "echo broken",
        r#"printf '\377'"#,
    ] {
        stub_trp(&rig.remote, script);
        for (method, input) in [
            ("project.listDirectories", json!({"machineId":machine})),
            (
                "project.createDirectory",
                json!({"machineId":machine,"parentPath":home,"name":"new"}),
            ),
            (
                "project.probeDirectory",
                json!({"machineId":machine,"path":home}),
            ),
        ] {
            assert_directory_error(&client.rpc(method, input), -32603, "");
        }
    }
    drop(client);
    drop(server);
    rig.close();
}

#[test]
fn project_directories_reject_offline_and_connecting_before_exec() {
    let rig = Rig::new();
    let home = rig.remote.root();
    let server = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("directory-state", None);
    let worker = add_machine(&mut client);
    let id = worker["id"].as_str().unwrap();
    stub_trp(
        &rig.remote,
        &format!(
            r#"case "$1" in list-directories|create-directory) echo "$1" >> "$HOME/commands";; esac
exec "{}" "$@""#,
            env!("CARGO_BIN_EXE_trp")
        ),
    );
    let list = json!({"machineId":id});
    ok(&mut client, "project.listDirectories", list.clone());
    let calls = home.join("commands");
    assert_eq!(fs::read_to_string(&calls).unwrap(), "list-directories\n");
    let db = rusqlite::Connection::open(rig.dir.join("state.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER hold_worker BEFORE UPDATE ON ssh_machines
         WHEN json_extract(OLD.machine,'$.config.name')='Worker'
         AND json_extract(NEW.machine,'$.connection')='online' BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    for connection in ["offline", "connecting"] {
        assert_eq!(
            db.execute(
                "UPDATE ssh_machines SET machine=json_set(machine,'$.connection',?) WHERE id=?",
                [connection, id],
            )
            .unwrap(),
            1
        );
        let current = ok(&mut client, "machine.get", json!({"id":id}));
        assert_eq!(current["connection"], connection);
        assert_eq!(current["hcMachineId"], worker["hcMachineId"]);
        let create = json!({"machineId":id,"parentPath":home,"name":"blocked"});
        for (method, input) in [
            ("project.listDirectories", list.clone()),
            ("project.createDirectory", create),
        ] {
            let reply = client.rpc(method, input);
            assert_eq!(
                fs::read_to_string(&calls).unwrap(),
                "list-directories\n",
                "browser_core must reject Machine with {connection} before {method}"
            );
            assert_directory_error(&reply, -32602, &format!("Machine {id} is disconnected"));
        }
    }
    assert!(!home.join("blocked").exists());
    db.execute_batch("DROP TRIGGER hold_worker").unwrap();
    drop(db);
    drop(client);
    drop(server);
    rig.close();
}

#[test]
fn project_branches_follow_the_primary_machine_and_settings_overrides() {
    let rig = Rig::new();
    install_trp(&rig);
    let repo = rig.remote.root().join("project with spaces");
    git_repository(&rig.remote, &repo);
    let server = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("branches", None);
    let worker = add_machine(&mut client);
    let control = control_machine_id(&mut client);
    let project = ok(
        &mut client,
        "project.create",
        json!({
            "name":"branches", "primaryMachineId":worker["id"], "integrationBranch":"missing",
            "repositories":[{"machineId":worker["id"],"path":repo}]
        }),
    );
    let id = &project["id"];
    let list = "project.listBranches";
    let local = ok(&mut client, list, json!({"projectId":id}));
    assert_eq!(local["hasOrigin"], false);
    assert_eq!(local["defaultBaseRef"], "main");
    assert_eq!(local["branches"][0]["name"], "main");
    assert_eq!(local["branches"][0]["location"], "local");
    assert!(local["branches"][0]["headSha"].as_str().unwrap().len() >= 7);
    assert!(local["branches"][0]["committedAt"].as_i64().unwrap() > 0);
    assert!(local.get("syncedAt").is_none());
    let alias = format!("machine:{}", worker["hcMachineId"].as_str().unwrap());
    let by_alias = ok(&mut client, list, json!({"projectId":id,"machineId":alias}));
    assert_eq!(by_alias["branches"], local["branches"]);

    let target = rig.control.root().join("draft");
    let git = |args: &[&str]| {
        let out = rig.control.command("git").args(args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    git(&["init", "-b", "main", "draft"]);
    let draft = json!({"projectId":id,"machineId":control,"repository":target,"fetch":true});
    let empty = ok(&mut client, list, draft.clone());
    assert_eq!(empty["branches"], json!([]));
    assert!(empty["defaultBaseRef"].is_null());
    git(&[
        "-C",
        "draft",
        "remote",
        "add",
        "origin",
        repo.to_str().unwrap(),
    ]);
    git(&["-C", repo.to_str().unwrap(), "branch", "release/v1"]);
    let before_fetch = ok(
        &mut client,
        list,
        json!({"projectId":id, "machineId":control,"repository":target}),
    );
    assert!(before_fetch.get("syncedAt").is_none());
    let fetched = ok(&mut client, list, draft.clone());
    let sync_time = fs::metadata(target.join(".git/FETCH_HEAD"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    assert_eq!(fetched["syncedAt"], sync_time);
    assert_eq!(fetched["defaultBaseRef"], "origin/main");
    assert_eq!(fetched["branches"][1]["name"], "release/v1");
    assert_eq!(fetched["branches"][1]["location"], "origin");
    git(&["-C", "draft", "remote", "set-head", "origin", "release/v1"]);
    let preferred = ok(
        &mut client,
        list,
        json!({"projectId":id, "machineId":control,"repository":target}),
    );
    assert_eq!(preferred["defaultBaseRef"], "origin/release/v1");
    assert_eq!(preferred["syncedAt"], sync_time);
    assert_eq!(preferred["branches"].as_array().unwrap().len(), 2);
    git(&["-C", "draft", "branch", "main", "origin/main"]);
    git(&[
        "-C",
        "draft",
        "worktree",
        "add",
        "--detach",
        "../linked",
        "main",
    ]);
    let linked =
        json!({"projectId":id,"machineId":control,"repository":rig.control.root().join("linked")});
    assert!(
        ok(&mut client, list, linked.clone())
            .get("syncedAt")
            .is_none()
    );
    git(&["-C", "linked", "fetch", "origin"]);
    let linked_time = fs::metadata(target.join(".git/worktrees/linked/FETCH_HEAD"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    assert_eq!(ok(&mut client, list, linked)["syncedAt"], linked_time);
    git(&["-C", "draft", "remote", "set-head", "origin", "main"]);
    git(&["-C", repo.to_str().unwrap(), "branch", "-d", "release/v1"]);
    let both = ok(&mut client, list, draft);
    assert_eq!(both["branches"].as_array().unwrap().len(), 1);
    assert_eq!(both["branches"][0]["location"], "both");
    assert_eq!(both["defaultBaseRef"], "main");
    let created = ok(
        &mut client,
        "project.createBranch",
        json!({
            "projectId":id, "machineId":control,"repository":target,"name":"draft/local","baseRef":"main","push":false
        }),
    );
    assert_eq!(created["pushed"], false);
    git(&[
        "-C",
        "draft",
        "show-ref",
        "--verify",
        "refs/heads/draft/local",
    ]);
    let original = ok(&mut client, list, json!({"projectId":id}));
    assert_eq!(original["branches"], local["branches"]);
    let plain = client.rpc(list, json!({"projectId":id,"repository":rig.remote.root()}));
    assert_eq!(
        plain["error"]["data"]["kind"], "repositoryUnavailable",
        "{plain}"
    );
    for machine in ["machine:missing", "unknown-id"] {
        let unknown = client.rpc(
            list,
            json!({"projectId":id,"machineId":machine,"repository":repo}),
        );
        assert_eq!(unknown["error"]["code"], -32602);
        assert_eq!(unknown["error"]["message"], "Machine is not registered.");
        assert!(unknown["error"]["data"]["kind"].is_null());
    }
    rig.disconnect_remote();
    let offline = client.rpc(list, json!({"projectId":id}));
    assert_eq!(
        offline["error"]["data"]["kind"], "machineOffline",
        "{offline}"
    );
    let alias_offline = client.rpc(list, json!({"projectId":id,"machineId":alias}));
    assert_eq!(alias_offline["error"]["data"]["kind"], "machineOffline");
    let board = ok(&mut client, "projectBoard.get", json!({"projectId":id}));
    let saved = ok(
        &mut client,
        "project.updateIntegrationBranch",
        json!({
            "projectId":id,"expectedRevision":board["revision"],"integrationBranch":"manual/offline"
        }),
    );
    assert_eq!(saved["integrationBranch"], "manual/offline");
    let mut config = project["config"].clone();
    config["integrationBranch"] = json!("draft/offline");
    let saved = ok(
        &mut client,
        "project.update",
        json!({"id":id,"config":config}),
    );
    assert_eq!(saved["config"]["integrationBranch"], "draft/offline");
    drop(client);
    drop(server);
    rig.close();
}

#[test]
fn project_branch_creation_and_push_retries_leave_the_checkout_and_config_intact() {
    let rig = Rig::new();
    install_trp(&rig);
    let repo = rig.remote.root().join("repo");
    git_repository(&rig.remote, &repo);
    let git = |args: &[&str]| {
        let out = rig
            .remote
            .command("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let server = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("branch-create", None);
    let worker = add_machine(&mut client);
    let project = ok(
        &mut client,
        "project.create",
        json!({
            "name":"branches", "primaryMachineId":worker["id"], "integrationBranch":"main",
            "repositories":[{"machineId":worker["id"],"path":repo}]
        }),
    );
    let id = &project["id"];
    let create = "project.createBranch";
    let push = "project.pushBranch";
    let input =
        |name: &str, base: &str| json!({"projectId":id,"name":name,"baseRef":base,"push":true});
    let local = ok(&mut client, create, input("local", "main"));
    assert_eq!(local, json!({"createdLocally":true,"pushed":false}));
    git(&["remote", "add", "origin", "../missing-origin.git"]);
    let local_only = |name: &str| json!({"projectId":id,"name":name,"baseRef":"main","push":false});
    assert_eq!(ok(&mut client, create, local_only("offline")), local);
    assert_eq!(git(&["rev-parse", "offline"]), git(&["rev-parse", "HEAD"]));
    git(&["update-ref", "refs/remotes/origin/cached", "HEAD"]);
    for conflict in ["offline", "cached"] {
        let reply = client.rpc(create, local_only(conflict));
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains("already exists")
        );
    }
    let denied = client.rpc(create, input("publish-offline", "main"));
    assert_eq!(denied["error"]["code"], -32602, "{denied}");
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Cannot verify")
    );
    assert!(git(&["branch", "--list", "publish-offline", "cached"]).is_empty());
    git(&["remote", "remove", "origin"]);
    git(&["init", "--bare", "../origin.git"]);
    git(&["remote", "add", "origin", "../origin.git"]);
    git(&["push", "origin", "main:refs/heads/release"]);
    git(&["--git-dir=../origin.git", "branch", "uncached", "release"]);
    let base = git(&["rev-parse", "HEAD"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=t@example.org",
        "commit",
        "--allow-empty",
        "-m",
        "other",
    ]);
    let head = git(&["rev-parse", "HEAD"]);
    fs::write(repo.join("draft"), "staged").unwrap();
    git(&["add", "draft"]);
    fs::write(repo.join("draft"), "unstaged").unwrap();
    let status = git(&["status", "--porcelain"]);
    for (name, from) in [
        ("main", "main"),
        ("release", "main"),
        ("uncached", "main"),
        ("bad..name", "main"),
        ("-option", "main"),
        ("new", "unknown"),
        ("new", "main^"),
        ("new", "--help"),
    ] {
        let reply = client.rpc(create, input(name, from));
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    assert!(git(&["branch", "--list", "new"]).is_empty());
    assert_eq!(
        client.rpc(push, json!({"projectId":id,"name":"missing"}))["error"]["code"],
        -32602
    );
    let result = ok(&mut client, create, input("from-origin", "origin/release"));
    assert_eq!(result, json!({"createdLocally":true,"pushed":true}));
    assert_eq!(git(&["rev-parse", "from-origin@{upstream}"]), base);
    let hook = rig.remote.root().join("origin.git/hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    let partial = ok(&mut client, create, input("integration/new", "main"));
    assert_eq!(partial["createdLocally"], true);
    assert_eq!(partial["pushed"], false);
    assert!(!partial["pushError"].as_str().unwrap().is_empty());
    assert_eq!(git(&["rev-parse", "integration/new"]), head);
    let retry = json!({"projectId":id, "name":"integration/new"});
    assert_eq!(ok(&mut client, push, retry.clone())["pushed"], false);
    fs::remove_file(hook).unwrap();
    for _ in 0..2 {
        assert_eq!(ok(&mut client, push, retry.clone())["pushed"], true);
        assert_eq!(git(&["rev-parse", "integration/new@{upstream}"]), head);
    }
    assert_eq!(git(&["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(git(&["rev-parse", "HEAD"]), head);
    assert_eq!(git(&["status", "--porcelain"]), status);
    assert_eq!(git(&["show", ":draft"]), "staged");
    assert_eq!(fs::read_to_string(repo.join("draft")).unwrap(), "unstaged");
    assert_eq!(
        ok(&mut client, "project.get", json!({"id":id}))["config"]["integrationBranch"],
        "main"
    );
    drop(client);
    drop(server);
    rig.close();
}

#[test]
fn project_directories_use_the_selected_online_machine() {
    let rig = Rig::new();
    install_trp(&rig);
    let server = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("directories", None);
    let worker = add_machine(&mut client);
    let control = control_machine_id(&mut client);
    for (machine, core) in [(&control, &rig.control), (&worker["id"], &rig.remote)] {
        let home = core.root();
        let parent = home.join("workspace");
        fs::create_dir(&parent).unwrap();
        let git = parent.join("repo");
        git_repository(core, &git);
        let default = ok(
            &mut client,
            "project.listDirectories",
            json!({"machineId":machine}),
        );
        assert_eq!(default["home"], json!(home));
        assert_eq!(default["path"], json!(home));
        assert!(
            default["shortcuts"]
                .as_array()
                .unwrap()
                .contains(&json!({"label":"workspace","path":parent}))
        );
        let create = json!({"machineId":machine,"parentPath":parent,"name":"new project"});
        let created = ok(&mut client, "project.createDirectory", create.clone());
        let path = parent.join("new project");
        assert!(path.is_dir());
        assert_eq!(
            created,
            json!({"name":"new project","path":path,"kind":"plain"})
        );
        let conflict = client.rpc("project.createDirectory", create);
        assert_directory_error(&conflict, -32602, "already exists");
        for name in ["../escape", "child\0name"] {
            let invalid = client.rpc(
                "project.createDirectory",
                json!({"machineId":machine,"parentPath":parent,"name":name}),
            );
            assert_eq!(invalid["error"]["code"], -32602, "{invalid}");
        }
        assert!(!home.join("escape").exists());
        let list = ok(
            &mut client,
            "project.listDirectories",
            json!({"machineId":machine,"path":parent}),
        );
        assert_eq!(list["parent"], json!(home));
        assert_eq!(
            list["entries"],
            json!([
                created,
                {"name":"repo","path":git,"kind":"git","branch":"main"}
            ])
        );
        let probe = ok(
            &mut client,
            "project.probeDirectory",
            json!({"machineId":machine,"path":git}),
        );
        assert_eq!(
            probe,
            json!({"exists":true,"kind":"git","branch":"main","hasDotTroupe":false})
        );
    }
    rig.disconnect_remote();
    let parent = rig.remote.root();
    for (machine, reason) in [
        (&worker["id"], "disconnected"),
        (&json!("machine:missing"), "not registered"),
    ] {
        for (method, input) in [
            ("project.listDirectories", json!({"machineId":machine})),
            (
                "project.createDirectory",
                json!({"machineId":machine,"parentPath":parent,"name":"blocked"}),
            ),
        ] {
            let reply = client.rpc(method, input);
            let error = reply["error"]["message"].as_str().unwrap();
            assert!(
                error.contains(machine.as_str().unwrap()) && error.contains(reason),
                "{method}: {reply}"
            );
        }
    }
    assert!(!parent.join("blocked").exists());
    drop(client);
    drop(server);
    rig.close();
}

#[test]
fn projects_probe_their_primary_machine_and_publish_directory_kind() {
    let rig = Rig::new();
    install_trp(&rig);
    let git = rig.remote.root().join("repo with spaces");
    let plain = rig.control.root().join("notes");
    let missing = rig.remote.root().join("missing");
    git_repository(&rig.remote, &git);
    fs::create_dir(&plain).unwrap();
    let server = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("projects", None);
    let worker = add_machine(&mut client);
    let worker_id = &worker["id"];
    let local_id = control_machine_id(&mut client);

    let config = |name: &str, machine: &Value, path: &Path| {
        json!({
            "name":name, "primaryMachineId":machine, "repositories":[{"machineId":machine,"path":path}]
        })
    };
    let remote_project = ok(
        &mut client,
        "project.create",
        config("worker", worker_id, &git),
    );
    assert_eq!(remote_project["directoryKind"], "git", "{remote_project}");
    let local_project = ok(
        &mut client,
        "project.create",
        config("control", &local_id, &plain),
    );
    assert_eq!(local_project["directoryKind"], "plain", "{local_project}");

    let probe = |client: &mut Client, machine: &Value, path: &Path| {
        ok(
            client,
            "project.probeDirectory",
            json!({"machineId":machine,"path":path}),
        )
    };
    assert_eq!(
        probe(&mut client, worker_id, &git),
        json!({"exists":true,"kind":"git","branch":"main","hasDotTroupe":false})
    );
    assert_eq!(
        probe(&mut client, &local_id, &plain),
        json!({"exists":true,"kind":"plain","hasDotTroupe":false})
    );
    let absent = probe(&mut client, worker_id, &missing);
    assert_eq!(absent["exists"], false);
    assert!(absent["kind"].is_null());
    assert!(!missing.exists());
    assert_eq!(fs::read_dir(&plain).unwrap().count(), 0);
    for path in ["", " \t ", "sub\npath"] {
        let rejected = client.rpc(
            "project.probeDirectory",
            json!({"machineId":worker_id,"path":path}),
        );
        assert_eq!(rejected["error"]["code"], -32602, "{rejected}");
    }

    let mut watcher = Client::connect(&rig.dir);
    watcher.handshake("watcher", None);
    let cursor = ok(&mut watcher, "events.resume", json!({}))["latest"].clone();
    drop(watcher);
    fs::rename(git.join(".git"), rig.remote.root().join("saved.git")).unwrap();
    let cached = ok(
        &mut client,
        "project.update",
        json!({
            "id":remote_project["id"], "config":config("renamed", worker_id, &git)
        }),
    );
    assert_eq!(cached["directoryKind"], "git", "{cached}");
    assert_eq!(
        probe(&mut client, worker_id, &git),
        json!({"exists":true,"kind":"plain","hasDotTroupe":false})
    );
    let next_path = rig.remote.root().join("notes");
    fs::create_dir(&next_path).unwrap();
    let updated = ok(
        &mut client,
        "project.update",
        json!({
            "id":remote_project["id"], "config":config("worker", worker_id, &next_path)
        }),
    );
    assert_eq!(updated["directoryKind"], "plain", "{updated}");
    let mut watcher = Client::connect(&rig.dir);
    watcher.handshake("watcher", None);
    let changes = ok(
        &mut watcher,
        "events.resume",
        json!({"lastSequence":cursor}),
    );
    for path in [&git, &next_path] {
        assert!(
            changes["events"].as_array().unwrap().iter().any(|record| {
                let value = &record["event"]["change"]["entity"]["value"];
                value["id"] == updated["id"]
                    && value["directoryKind"] == "plain"
                    && value["config"]["repositories"][0]["path"] == json!(path)
            }),
            "{path:?} {changes}"
        );
    }
    drop(watcher);
    rig.disconnect_remote();
    let offline = client.rpc(
        "project.probeDirectory",
        json!({"machineId":worker_id,"path":&next_path}),
    );
    assert!(
        offline["error"]["message"]
            .as_str()
            .is_some_and(|s| s.contains("disconnected") && s.contains(worker_id.as_str().unwrap())),
        "{offline}"
    );
    drop(client);
    drop(server);

    let _server = rig.start();
    let mut client = Client::connect(&rig.dir);
    client.handshake("readback", None);
    let remote = ok(&mut client, "project.get", json!({"id":updated["id"]}));
    assert_eq!(remote["directoryKind"], "plain", "{remote}");
    let list = ok(&mut client, "project.list", json!({}));
    let snapshot = ok(&mut client, "events.resume", json!({}));
    for projects in [list, snapshot["snapshot"]["projects"].clone()] {
        assert!(projects.as_array().unwrap().contains(&remote), "{projects}");
        assert!(
            projects.as_array().unwrap().contains(&local_project),
            "{projects}"
        );
    }
    drop(client);
    drop(_server);
    rig.close();
}
