use super::*;

fn suggestions(c: &mut Client, session: &Value) -> Value {
    call(
        c,
        "conversation.suggestions",
        json!({"sessionId":session["id"]}),
    )
}

fn manifest(dir: &Path, name: &str, description: &str) -> Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\nSkill body"),
    )?;
    Ok(())
}

#[test]
fn suggestions_use_remote_project_and_user_skills_and_cache_the_scan() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let _route = local.add_remote("skill-host", &remote)?;
    install(&remote)?;
    let (_server, mut c) = control(&local);
    let session = cli_manager(
        &remote,
        &mut c,
        "codex",
        json!([{"state":"idle"},{"wait_input":true}]),
    )?;
    manifest(
        &local.root().join(".agents/skills/local"),
        "local",
        "Wrong machine",
    )?;
    manifest(
        &remote.root().join(".agents/skills/shared"),
        "shared",
        "User copy",
    )?;
    manifest(
        &remote.root().join(".codex/skills/review"),
        "my-review",
        "User review",
    )?;
    let project = remote.root().join("repo/.agents/skills/shared");
    manifest(&project, "shared", "Project copy")?;
    let result = suggestions(&mut c, &session);
    assert_eq!(result["cli"], "codex");
    assert_eq!(
        result["skills"],
        json!([
            {"name":"my-review","description":"User review","source":"user"},
            {"name":"shared","description":"Project copy","source":"project"},
        ])
    );
    fs::remove_dir_all(project)?;
    assert_eq!(suggestions(&mut c, &session), result);
    Ok(())
}

#[test]
fn scan_timeout_returns_enabled_packs_and_commands_and_a_retry_scans_again() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "claude",
        json!([{"state":"idle"},{"wait_input":true}]),
    )?;
    let pack = core.root().join("packs");
    manifest(&pack.join("tdd"), "tdd", "Test changes incrementally")?;
    manifest(&pack.join("extra"), "extra", "Disabled skill")?;
    let enabled = call(
        &mut c,
        "skillPack.create",
        json!({"name":"P","source":{"kind":"directory","path":pack},"lockedCommit":null,"enabledSkills":["tdd"]}),
    );
    let bin = core.root().join("bin/trp");
    fs::rename(&bin, core.root().join("bin/real-trp"))?;
    fs::write(
        &bin,
        r#"#!/bin/sh
if [ "$1" = list-conversation-skills ] && [ -f "$HOME/stall" ]; then exec sleep 20; fi
exec "$HOME/bin/real-trp" "$@"
"#,
    )?;
    fs::set_permissions(bin, fs::Permissions::from_mode(0o755))?;
    fs::write(core.root().join("stall"), "")?;
    let started = std::time::Instant::now();
    let result = suggestions(&mut c, &session);
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    let pack = json!({"name":"tdd","description":"Test changes incrementally","source":"pack","packName":"P"});
    assert_eq!(result["cli"], "claude");
    assert_eq!(result["skills"], json!([pack]));
    assert!(!result["commands"].as_array().unwrap().is_empty());
    fs::remove_file(core.root().join("stall"))?;
    manifest(
        &core.root().join(".claude/skills/local"),
        "local",
        "User skill",
    )?;
    manifest(
        &core.root().join(".claude/skills/tdd"),
        "tdd",
        "Installed copy",
    )?;
    assert_eq!(
        suggestions(&mut c, &session)["skills"],
        json!([
            {"name":"local","description":"User skill","source":"user"}, pack
        ])
    );
    let profile = call(
        &mut c,
        "machineProfile.create",
        json!({"name":"Offline host","skills":[{"packId":enabled["id"],"skill":"tdd"}]}),
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, "machine:unreachable", "unreachable")?;
    db.execute("UPDATE ssh_machines SET machine=json_set(machine,'$.connection','offline','$.config.profileId',?) WHERE id='machine:unreachable'", [profile["id"].as_str()])?;
    db.execute(
        "UPDATE session_locations SET machine='unreachable' WHERE id=?",
        [session["id"].as_str()],
    )?;
    assert_eq!(suggestions(&mut c, &session)["skills"], json!([pack]));
    Ok(())
}

#[test]
fn restarted_local_control_returns_enabled_packs_when_hc_is_unavailable() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([{"state":"idle"},{"wait_input":true}]),
    )?;
    let source = core.root().join("packs");
    manifest(&source.join("tdd"), "tdd", "Test changes incrementally")?;
    manifest(&source.join("extra"), "extra", "Disabled skill")?;
    call(
        &mut c,
        "skillPack.create",
        json!({"name":"Local pack","source":{"kind":"directory","path":source},"lockedCommit":null,"enabledSkills":["tdd"]}),
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let local = core_id(&core);
    wait_until(
        "enabled pack installation persisted for the local machine",
        || {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM skill_installs WHERE machine=? AND skill='tdd')",
                [&local],
                |row| row.get(0),
            )
            .unwrap()
        },
    );
    drop(c);
    drop(server);
    let missing = core.root().join("unavailable.sock");
    let (_server, mut c) = control_with(&core, &[("HC_SOCKET", missing.to_str().unwrap())]);
    assert_eq!(
        suggestions(&mut c, &session)["skills"],
        json!([{"name":"tdd","description":"Test changes incrementally","source":"pack","packName":"Local pack"}]),
        "Recover the local control-plane machine from skill_installs to offer its enabled packs after an offline restart"
    );
    Ok(())
}

#[test]
fn upgraded_offline_pack_recovers_only_missing_descriptions_from_its_local_git_copy() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([{"state":"idle"},{"wait_input":true}]),
    )?;
    let source = core.root().join("old-pack");
    manifest(&source.join("first"), "first", "Read from the locked tree")?;
    fs::create_dir_all(source.join("second"))?;
    fs::write(
        source.join("second/SKILL.md"),
        "---\nname: second\n---\nNo description.",
    )?;
    let pack = call(
        &mut c,
        "skillPack.create",
        json!({"name":"Legacy","source":{"kind":"directory","path":source},"lockedCommit":null,"enabledSkills":["first","second"]}),
    );
    let profile = call(
        &mut c,
        "machineProfile.create",
        json!({"name":"Offline","skills":[{"packId":pack["id"],"skill":"first"},{"packId":pack["id"],"skill":"second"}]}),
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, "machine:offline", "offline")?;
    db.execute("UPDATE ssh_machines SET machine=json_set(machine,'$.connection','offline','$.config.profileId',?) WHERE id='machine:offline'", [profile["id"].as_str()])?;
    db.execute(
        "UPDATE session_locations SET machine='offline' WHERE id=?",
        [session["id"].as_str()],
    )?;
    drop(c);
    drop(server);
    fs::remove_dir_all(source)?;
    let cached = || -> Result<Value> {
        let raw: String = db.query_row(
            "SELECT skills FROM skill_pack_revisions WHERE pack=? AND revision=?",
            rusqlite::params![pack["id"].as_str(), pack["config"]["lockedCommit"].as_str()],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&raw)?)
    };
    let original = cached()?;
    db.execute("UPDATE skill_pack_revisions SET skills=json_remove(skills,'$[0].description','$[1].description') WHERE pack=?", [pack["id"].as_str()])?;
    let (_restarted, mut c) = control(&core);
    assert_eq!(
        suggestions(&mut c, &session)["skills"],
        json!([
            {"name":"first","description":"Read from the locked tree","source":"pack","packName":"Legacy"},
            {"name":"second","description":"","source":"pack","packName":"Legacy"},
        ])
    );
    assert_eq!(cached()?, original);
    Ok(())
}

#[test]
fn pack_suggestions_include_custom_pack_names_while_user_and_project_omit_pack_name() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "claude",
        json!([{"state":"idle"},{"wait_input":true}]),
    )?;
    let pack_a = core.root().join("pack-a");
    manifest(&pack_a.join("implement"), "implement", "Build from spec")?;
    manifest(&pack_a.join("tdd"), "tdd", "Test first")?;
    let pack_b = core.root().join("pack-b");
    manifest(&pack_b.join("sql-run"), "sql-run", "Run warehouse SQL")?;
    let created_a = call(
        &mut c,
        "skillPack.create",
        json!({"name":"matt-pocock","source":{"kind":"directory","path":pack_a},"lockedCommit":null,"enabledSkills":["implement","tdd"]}),
    );
    call(
        &mut c,
        "skillPack.create",
        json!({"name":"ops-tools","source":{"kind":"directory","path":pack_b},"lockedCommit":null,"enabledSkills":["sql-run"]}),
    );
    manifest(
        &core.root().join(".claude/skills/implement"),
        "implement",
        "User copy",
    )?;
    manifest(
        &core.root().join(".claude/skills/brainstorming"),
        "brainstorming",
        "Personal brainstorm",
    )?;
    manifest(
        &core.root().join("repo/.claude/skills/tdd"),
        "tdd",
        "Repo tdd override",
    )?;
    let initial = suggestions(&mut c, &session)["skills"].clone();
    assert_eq!(
        initial,
        json!([
            {"name":"brainstorming","description":"Personal brainstorm","source":"user"},
            {"name":"implement","description":"Build from spec","source":"pack","packName":"matt-pocock"},
            {"name":"sql-run","description":"Run warehouse SQL","source":"pack","packName":"ops-tools"},
            {"name":"tdd","description":"Repo tdd override","source":"project"},
        ])
    );
    call(
        &mut c,
        "skillPack.update",
        json!({
            "id": created_a["id"],
            "config": {
                "name": "  Matt Custom Pack  ",
                "source": {"kind": "directory", "path": pack_a},
                "lockedCommit": created_a["config"]["lockedCommit"],
                "enabledSkills": ["implement", "tdd"],
            }
        }),
    );
    let renamed = suggestions(&mut c, &session)["skills"].clone();
    assert_eq!(
        renamed,
        json!([
            {"name":"brainstorming","description":"Personal brainstorm","source":"user"},
            {"name":"implement","description":"Build from spec","source":"pack","packName":"Matt Custom Pack"},
            {"name":"sql-run","description":"Run warehouse SQL","source":"pack","packName":"ops-tools"},
            {"name":"tdd","description":"Repo tdd override","source":"project"},
        ])
    );
    Ok(())
}

fn interrupt_fixture(cli: &str, commands: &[&str]) -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let start = if cli == "agy" {
        "PreInvocation"
    } else {
        "UserPromptSubmit"
    };
    let capture = r#"import os, tty, select
from pathlib import Path
tty.setraw(0)
Path.home().joinpath("can-interrupt").touch()
received = os.read(0, 1)
while select.select([0], [], [], 0.1)[0]:
    received += os.read(0, 20)
Path.home().joinpath("interrupt-key").write_bytes(received)
"#;
    let session = cli_manager(
        &core,
        &mut c,
        cli,
        json!([
            {"state":"idle"},{"hook":"SessionStart"},{"await_file":"begin-working"},{"state":"working"},
            {"user":"Working"},{"hook":start},{"run":["python3.11", "-c", capture]}, {"wait_input":true}
        ]),
    )?;
    let input = json!({"sessionId":session["id"]});
    let result = suggestions(&mut c, &session);
    let entries = result["commands"].as_array().unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|v| v["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        commands
    );
    assert!(entries.iter().all(|c| {
        c["description"]
            .as_str()
            .is_some_and(|s| s.is_ascii() && !s.is_empty())
    }));
    assert_eq!(
        call(&mut c, "conversation.interrupt", input.clone()),
        Value::Null
    );
    fs::write(core.root().join("begin-working"), "")?;
    wait_until("CLI ready for the interrupt key", || {
        core.root().join("can-interrupt").exists()
    });
    wait_until("Manager replying", || {
        call(&mut c, "session.get", json!({"id":session["id"]}))["conversationState"]["kind"]
            == "replying"
    });
    assert_eq!(
        call(&mut c, "conversation.interrupt", input.clone()),
        Value::Null
    );
    wait_until("CLI received escape", || {
        core.root().join("interrupt-key").exists()
    });
    assert_eq!(fs::read(core.root().join("interrupt-key"))?, b"\x1b");
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute("UPDATE runtime_entities SET value=json_set(value,'$.managerTerminal',NULL) WHERE kind='session' AND id=?", [session["id"].as_str()])?;
    assert_eq!(
        call(&mut c, "conversation.interrupt", input.clone()),
        Value::Null
    );
    db.execute("UPDATE runtime_entities SET value=json_set(value,'$.phase','archived') WHERE kind='session' AND id=?", [session["id"].as_str()])?;
    assert_eq!(
        c.rpc("conversation.interrupt", input)["error"]["code"],
        -32602
    );
    Ok(())
}

#[test]
fn interrupt_claude_sends_escape_only_while_replying() -> Result<()> {
    interrupt_fixture(
        "claude",
        &[
            "compact", "clear", "context", "review", "init", "cost", "help",
        ],
    )
}

#[test]
fn interrupt_codex_sends_escape_only_while_replying() -> Result<()> {
    interrupt_fixture(
        "codex",
        &[
            "compact", "clear", "review", "init", "status", "diff", "help",
        ],
    )
}

#[test]
fn interrupt_agy_sends_escape_only_while_replying() -> Result<()> {
    interrupt_fixture(
        "agy",
        &[
            "compact", "plan", "grill-me", "boost", "goal", "learn", "teamwork", "browser",
            "schedule",
        ],
    )
}

#[test]
fn first_control_command_preserves_rules_for_the_next_skill_invocation() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},{"capture_input":"first-command"},{"state":"working"},{"state":"idle"},
            {"capture_input":"skill-command","through":"Rules"},{"state":"working"},{"state":"idle"},
            {"capture_input":"third-message"},{"state":"working"},{"wait_input":true}
        ]),
    )?;
    let id = &session["id"];
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "INSERT OR REPLACE INTO manager_message_rules(session,terminal,instructions) VALUES(?,?,?)",
        rusqlite::params![
            id.as_str(),
            session["managerTerminal"]["hcTerminalId"].as_str(),
            "Rules"
        ],
    )?;
    for (text, file, expected) in [
        ("  /compact  ", "first-command", "/compact"),
        ("   /tdd change", "skill-command", "/tdd change\n\nRules"),
        ("Follow up", "third-message", "Follow up"),
    ] {
        call(
            &mut c,
            "conversation.send",
            json!({"sessionId":id,"text":text}),
        );
        wait_until("wire text captured", || core.root().join(file).exists());
        assert_eq!(
            fs::read_to_string(core.root().join(file))?.trim_end(),
            expected
        );
    }
    Ok(())
}

fn search_files(c: &mut Client, session: &Value, query: &str) -> Value {
    call(
        c,
        "conversation.searchFiles",
        json!({"sessionId":session["id"], "query":query}),
    )
}

#[test]
fn file_search_caches_bound_worktree_matches_while_the_machine_is_online() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let route = local.add_remote("files-host", &remote)?;
    install(&local)?;
    install(&remote)?;
    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &local, "", json!([]));
    role_repo(&remote, &[])?;
    fs::write(local.root().join("repo/files-local.ts"), "")?;
    let target = remote.root().join("repo/files-remote.ts");
    fs::write(&target, "")?;
    let (session, _) = start_claude_team(&mut c, &local, &remote, "role:reviewer", &manager)?;
    let expected = json!({"files":[{"path":"files-remote.ts","kind":"file"}],"truncated":false});
    assert_eq!(search_files(&mut c, &session, "files-"), expected);
    assert_eq!(
        call(
            &mut c,
            "conversation.searchFiles",
            json!({"sessionId":session["id"],"query":"files-","limit":0})
        ),
        json!({"files":[],"truncated":true})
    );
    fs::remove_file(target)?;
    assert_eq!(search_files(&mut c, &session, "FILES-"), expected);
    assert_eq!(
        search_files(&mut c, &session, "remote"),
        json!({"files":[],"truncated":false})
    );
    drop(route);
    assert_eq!(
        search_files(&mut c, &session, "files-"),
        json!({"files":[],"truncated":false})
    );
    Ok(())
}

#[test]
fn file_search_returns_empty_on_timeout_then_retries_in_the_draft_repository() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([{"state":"idle"},{"wait_input":true}]),
    )?;
    let bin = core.root().join("bin/trp");
    fs::rename(&bin, core.root().join("bin/real-trp"))?;
    fs::write(
        &bin,
        r#"#!/bin/sh
if [ "$1" = list-conversation-files ] && [ -f "$HOME/stall" ]; then exec sleep 20; fi
exec "$HOME/bin/real-trp" "$@"
"#,
    )?;
    fs::set_permissions(bin, fs::Permissions::from_mode(0o755))?;
    fs::write(core.root().join("repo/scanner.ts"), "")?;
    fs::write(core.root().join("stall"), "")?;
    let empty = json!({"files":[],"truncated":false});
    assert_eq!(search_files(&mut c, &session, "scanner"), empty);
    fs::remove_file(core.root().join("stall"))?;
    assert_eq!(
        search_files(&mut c, &session, "scanner"),
        json!({"files":[{"path":"scanner.ts","kind":"file"}],"truncated":false})
    );
    Ok(())
}

#[test]
fn list_conversation_files_falls_back_when_git_is_missing() -> Result<()> {
    let repo = tempfile::tempdir()?;
    git(repo.path(), &["init"]);
    fs::write(repo.path().join(".gitignore"), "*.log\n")?;
    fs::write(repo.path().join("local.log"), "")?;
    let output = Command::new(TRP)
        .arg("list-conversation-files")
        .arg(repo.path())
        .args(["LOG", "--limit", "1"])
        .env("PATH", "")
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let files: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(
        files,
        json!({"files":[{"path":"local.log","kind":"file"}],"truncated":false})
    );
    Ok(())
}
