use super::*;
use std::{io::Read, path::PathBuf};

#[derive(PartialEq)]
enum Removal {
    Project,
    Machine,
    OfflineMachine,
}

fn managed_lifecycle(removal: Removal) -> Result<()> {
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    let machine = core_id(&worker);
    let repo = role_repo(&primary, &[("source", "authoritative baseline")])?;
    let base = git(&repo, &["rev-parse", "HEAD"]);
    fs::write(primary.root().join("codex.json"), json!({"steps":[
        {"state":"idle"},{"hook":"SessionStart"},
        {"run":["sh","-ec",r#"while [ ! -e "$HOME/go-$TROUPE_SESSION" ]; do sleep 0.05; done
printf 'done\n' > result.md
trp deliver --file result.md > "$HOME/delivered-$TROUPE_SESSION" 2>&1"#]},
        {"state":"idle"},
        {"run":["sh","-ec",r#"while [ ! -e "$HOME/archive-$TROUPE_SESSION" ]; do sleep 0.05; done
trp archive > "$HOME/archived-$TROUPE_SESSION" 2>&1"#]},
        {"state":"idle"},{"await_file":"never"}
    ]}).to_string())?;
    fs::write(
        worker.root().join("claude.json"),
        json!({"steps":[{"state":"idle"},{"capture_input":"task"},{"wait_input":true}]})
            .to_string(),
    )?;
    let (server, mut c) = control(&primary);
    let db = rusqlite::Connection::open(primary.root().join("data/state.sqlite3"))?;
    add_panes::insert_ssh_machine(&db, &machine, "worker")?;
    let manager = setup(&mut c, &primary, "", json!([]));
    let team = claude_team(&mut c, &manager["projectId"], "role:rd");
    let mut previous_cache = None;
    let mut archives = Vec::new();
    let tasks = if removal == Removal::Project { 2 } else { 1 };
    for _ in 0..tasks {
        let session = c.call(
            "session.create",
            json!({"name":"local delivery","managerId":manager["id"],"teamId":team["id"]}),
            MANAGER_LAUNCH_TIMEOUT,
        );
        let number = session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:");
        let wt = call(
            &mut c,
            "worktree.create",
            json!({"name":"local","sessionId":session["id"],"primaryMachineId":machine}),
        );
        let wt = wait_within(
            ROLE_LAUNCH_TIMEOUT,
            || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
            |w| w["activity"]["kind"] == "idle" || w["activity"]["kind"] == "blocked",
        );
        assert_eq!(wt["activity"]["kind"], "idle", "{wt}");
        let (repository, directory, branch): (String,String,String) = db.query_row(
            "SELECT c.directory,p.directory,p.branch FROM pane_machine_checkouts p JOIN managed_repository_caches c ON c.machine=p.machine AND c.directory=p.repository WHERE p.worktree=? AND c.project=?",
            rusqlite::params![wt["id"].as_str(),manager["projectId"].as_str()],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let cache = PathBuf::from(repository);
        let checkout = PathBuf::from(directory);
        assert!(cache.starts_with(worker.root()) && checkout.starts_with(worker.root()));
        assert_ne!(cache, checkout);
        if let Some(previous) = &previous_cache {
            assert_eq!(previous, &cache);
            assert!(cache.join(".git/reuse-marker").exists());
        }
        assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), base);
        assert_eq!(git(&cache, &["remote"]), "");
        let mut bytes = vec![0; 3 * 1024 * 1024];
        fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        fs::write(checkout.join("delivered.bin"), &bytes)?;
        git(&checkout, &["add", "delivered.bin"]);
        git(
            &checkout,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.org",
                "commit",
                "-m",
                "local delivery",
            ],
        );
        let head = git(&checkout, &["rev-parse", "HEAD"]);
        fs::write(primary.root().join(format!("go-{number}")), "")?;
        let output = primary.root().join(format!("delivered-{number}"));
        wait_until("delivery response", || {
            fs::metadata(&output).is_ok_and(|m| m.len() > 0)
        });
        assert_eq!(
            call(&mut c, "session.get", json!({"id":session["id"]}))["phase"],
            "delivered",
            "{}",
            fs::read_to_string(output)?
        );
        assert_eq!(git(&repo, &["rev-parse", &branch]), head);
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), base);
        assert_eq!(git(&repo, &["remote"]), "");
        assert_eq!(
            git(&repo, &["rev-parse", &format!("{branch}:delivered.bin")]),
            git(&checkout, &["hash-object", "delivered.bin"])
        );
        fs::write(primary.root().join(format!("archive-{number}")), "")?;
        let done = wait_within(
            std::time::Duration::from_secs(65),
            || call(&mut c, "worktree.get", json!({"id":wt["id"]}))["archiveProgress"].clone(),
            |p| p["status"] == "completed" || p["status"] == "blocked",
        );
        assert_eq!(done["status"], "completed", "{done}");
        assert!(!checkout.exists());
        assert!(git(&cache, &["branch", "--list", &branch]).is_empty());
        assert_eq!(git(&repo, &["rev-parse", &branch]), head);
        fs::write(cache.join(".git/reuse-marker"), "preserved")?;
        previous_cache = Some(cache);
        if removal == Removal::Project {
            archives.push(primary.root().join("data/archives").join(number));
        } else {
            call(&mut c, "session.delete", json!({"id":session["id"]}));
        }
    }
    let cache = previous_cache.unwrap();
    if removal != Removal::OfflineMachine {
        let first_cache = if removal == Removal::Machine {
            let project = "project:00000000000000000000000000000000";
            let path = cache.with_file_name(project);
            fs::create_dir(&path)?;
            git(&path, &["init"]);
            let owner = fs::read_to_string(cache.join(".git/troupe-cache-owner"))?;
            let control = owner.lines().next().unwrap();
            fs::write(
                path.join(".git/troupe-cache-owner"),
                format!("{control}\n{project}\n"),
            )?;
            db.execute(
                "INSERT INTO managed_repository_caches(project,machine,directory) VALUES(?,?,?)",
                rusqlite::params![project, machine, path.to_str()],
            )?;
            Some(path)
        } else {
            None
        };
        let external = worker.root().join("another-worktree");
        git(
            &cache,
            &[
                "worktree",
                "add",
                "--detach",
                external.to_str().unwrap(),
                base.trim(),
            ],
        );
        let core = machine.trim_start_matches("machine:");
        let trust_file = worker.root().join(".claude.json");
        let old_config =
            json!({"projects":{"/trusted":{"hasTrustDialogAccepted":true}}}).to_string();
        fs::write(&trust_file, &old_config)?;
        db.execute(
            "INSERT INTO claude_trust(machine,path,owner) VALUES(?,'/trusted',?)",
            rusqlite::params![core, manager["projectId"].as_str()],
        )?;
        if removal == Removal::Machine {
            db.execute("INSERT INTO oauth_registrations(core,name,url) VALUES(?, 'troupe-managed', 'https://example.org')", [core])?;
        }
        let refusal = match removal {
            Removal::Project => c.rpc("project.delete", json!({"id":manager["projectId"]})),
            _ => c.rpc("machine.delete", json!({"id":machine,"confirmOauth":true})),
        };
        assert!(
            refusal["error"]["message"]
                .as_str()
                .is_some_and(|reason| reason
                    .contains("Archive Worktrees using the managed repository first")),
            "{refusal}"
        );
        if let Some(first_cache) = first_cache {
            assert!(first_cache.join(".git/troupe-cache-owner").is_file());
            assert_eq!(db.query_row("SELECT count(*) FROM oauth_registrations WHERE core=? AND name='troupe-managed'", [core], |r| r.get::<_,i64>(0))?, 1);
        }
        assert_eq!(old_config, fs::read_to_string(trust_file)?);
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM claude_trust WHERE machine=? AND path='/trusted'",
                [core],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        assert!(cache.join(".git/reuse-marker").exists() && external.join(".git").exists());
        git(&cache, &["worktree", "remove", external.to_str().unwrap()]);
    }
    match removal {
        Removal::Machine => {
            call(
                &mut c,
                "machine.delete",
                json!({"id":machine, "confirmOauth":true}),
            );
        }
        Removal::OfflineMachine => {
            drop(route);
            assert_eq!(
                c.rpc("machine.delete", json!({"id":machine}))["error"]["code"],
                1003
            );
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM pending_plugin_cleanup WHERE owner=?",
                    [&machine],
                    |r| r.get::<_, i64>(0)
                )?,
                0
            );
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM managed_repository_caches WHERE machine=?",
                    [&machine],
                    |r| r.get::<_, i64>(0)
                )?,
                1
            );
            call(
                &mut c,
                "machine.delete",
                json!({"id":machine,"confirmOauth":true}),
            );
            assert!(cache.is_dir());
            drop(c);
            drop(server);
            let _returned = primary.add_remote("returned", &worker)?;
            let (_server, _c) = control(&primary);
            wait_until("deferred cache removal", || !cache.exists());
        }
        Removal::Project => {
            assert_eq!(call(&mut c, "manager.list", json!({})), json!([manager]));
            assert_eq!(
                call(&mut c, "session.list", json!({}))
                    .as_array()
                    .unwrap()
                    .len(),
                tasks
            );
            assert!(archives.iter().all(|path| path.is_dir()));
            fs::write(repo.join("user.txt"), "keep")?;
            call(&mut c, "project.delete", json!({"id":manager["projectId"]}));
            assert_eq!(fs::read_to_string(repo.join("user.txt"))?, "keep");
            assert!(archives.iter().all(|path| !path.exists()));
            for method in ["manager.list", "session.list", "worktree.list", "pane.list"] {
                assert_eq!(call(&mut c, method, json!({})), json!([]), "{method}");
            }
            for table in [
                "archive_records",
                "session_locations",
                "conversation_entries",
                "pending_manager_inputs",
                "session_artifact_files",
                "conversation_attachments",
                "worktree_machine_plans",
                "pane_machine_checkouts",
                "board_events",
                "manager_dispatches",
            ] {
                assert_eq!(
                    db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                        .get::<_, i64>(0))?,
                    0,
                    "{table}"
                );
            }
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM ssh_machines WHERE id=?",
                    [&machine],
                    |r| r.get::<_, i64>(0)
                )?,
                1
            );
        }
    }
    assert!(!cache.exists());
    assert_eq!(
        db.query_row("SELECT count(*) FROM managed_repository_caches", [], |r| {
            r.get::<_, i64>(0)
        })?,
        0
    );
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), base);
    Ok(())
}

#[test]
fn local_delivery_survives_archive_and_reuses_cache_until_project_deletion() -> Result<()> {
    managed_lifecycle(Removal::Project)
}

#[test]
fn removing_machine_cleans_its_managed_repository() -> Result<()> {
    managed_lifecycle(Removal::Machine)
}

#[test]
fn confirmed_offline_removal_cleans_the_cache_on_reconnect() -> Result<()> {
    managed_lifecycle(Removal::OfflineMachine)
}
