use super::*;
use rusqlite::OptionalExtension;

#[test]
fn delete_during_relocation_cleans_the_uncommitted_directory() -> Result<()> {
    relocate(Outcome::Delete)
}

#[test]
fn failed_relocation_keeps_the_original_location_for_relaunch() -> Result<()> {
    relocate(Outcome::Fail)
}

#[test]
fn superseded_relocation_reclaims_only_its_uncommitted_directory() -> Result<()> {
    relocate(Outcome::Supersede)
}

enum Outcome {
    Delete,
    Fail,
    Supersede,
}

fn relocate(outcome: Outcome) -> Result<()> {
    const CLEANUP: &str = "Clean uncommitted Session directory on target Machine after canceled or failed reselection";
    let primary = HcSession::start()?;
    let worker = HcSession::start()?;
    let _route = primary.add_remote("worker", &worker)?;
    install(&primary)?;
    install(&worker)?;
    let (_proxy, _server, mut c) = control_through_proxy(&primary, "relocate-start");
    let manager = setup(&mut c, &primary, "", json!([]));
    let data = primary.root().join("data");
    let db = rusqlite::Connection::open(data.join("state.sqlite3"))?;
    let worker_id = core_id(&worker);
    add_panes::insert_ssh_machine(&db, &worker_id, "worker")?;
    let profile = call(
        &mut c,
        "cliProfile.create",
        json!({"name":"Worker Codex","cli":"codex","model":"fixture","flags":[],"machineId":worker_id}),
    );
    let mut update = observer(&primary);
    c.send(
        "session.create",
        json!({"managerId":manager["id"],"name":"reselect"}),
    );
    let trace = primary.root().join("proxy.sock.trace");
    wait_for(|| json!(trace.is_file()), |v| v == true);
    let mut config = manager["config"].clone();
    config["cliOrder"] = json!([profile["id"]]);
    call(
        &mut update,
        "manager.update",
        json!({"id":manager["id"],"config":config}),
    );
    fs::write(trace.with_extension("release"), "")?;
    let reply = c.receive_with_timeout(support::RPC_TIMEOUT);
    let session = &reply["result"];
    assert_eq!(session["managerState"]["reason"], "startup", "{reply}");
    let id = session["id"].as_str().unwrap();
    let dir = c
        .project_runs("sample")
        .join(id.trim_start_matches("session:"));
    let original = primary.root().join(&dir);
    let target = worker.root().join(&dir);
    let location = || {
        db.query_row(
            "SELECT 'machine:' || machine,directory FROM session_locations WHERE id=?",
            [id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
    };
    let expected = Some((core_id(&primary), original.display().to_string()));
    wait_for(
        || json!(trace.with_extension("target").is_file()),
        |v| v == true,
    );
    assert!(target.join("manager/troupe").is_dir());
    assert_eq!(location()?, expected);
    let marker = original.join("original.txt");
    fs::write(&marker, "preserve")?;
    match outcome {
        Outcome::Delete => {
            call(&mut c, "session.delete", json!({"id":id}));
        }
        Outcome::Supersede => {
            assert_eq!(db.execute(
                "UPDATE doc_owners SET generation=generation+1 WHERE kind='session' AND owner=? AND short=?",
                [id, session["managerShortId"].as_str().unwrap()],
            )?, 1);
        }
        Outcome::Fail => {}
    }
    fs::write(trace.with_extension("target-release"), "")?;
    if matches!(outcome, Outcome::Fail) {
        let blocked = c.wait_for_manager(session.clone(), MANAGER_LAUNCH_TIMEOUT);
        assert_eq!(
            blocked["managerState"]["activity"]["kind"], "blocked",
            "{blocked}"
        );
        assert!(blocked["managerTerminal"].is_null(), "{blocked}");
        assert_eq!(fs::read_to_string(trace.with_extension("rejected"))?, id);
    }
    wait_for(
        || json!({"fix":CLEANUP,"remaining":target.exists()}),
        |v| v["remaining"] == false,
    );
    if matches!(outcome, Outcome::Delete) {
        assert_eq!(location()?, None);
        assert!(!original.exists());
        assert_eq!(call(&mut c, "session.list", json!({})), json!([]));
    } else {
        assert_eq!(location()?, expected);
        assert_eq!(fs::read_to_string(&marker)?, "preserve");
        if matches!(outcome, Outcome::Supersede) {
            assert_eq!(
                call(&mut c, "session.get", json!({"id":id})),
                *session,
                "Older generation must preserve new startup state"
            );
            return Ok(());
        }
        fs::create_dir_all(&target)?;
        let existing = target.join("existing.txt");
        fs::write(&existing, "previous launch")?;
        let retry = call(&mut c, "session.relaunch", json!({"id":id}));
        assert_eq!(
            retry["managerState"]["activity"]["kind"], "blocked",
            "{retry}"
        );
        assert_eq!(location()?, expected);
        assert_eq!(
            fs::read_to_string(existing)?,
            "previous launch",
            "Failure cleanup must remove only newly created directories"
        );
        call(
            &mut c,
            "manager.update",
            json!({"id":manager["id"],"config":manager["config"]}),
        );
        let retried = call(&mut c, "session.relaunch", json!({"id":id}));
        assert_eq!(
            retried["managerTerminal"]["machineId"],
            core_id(&primary),
            "{retried}"
        );
        assert_eq!(location()?, expected);
        assert_eq!(fs::read_to_string(marker)?, "preserve");
    }
    Ok(())
}
