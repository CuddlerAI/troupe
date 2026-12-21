use super::*;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const PURGE: &str =
    "Purge all unsent drafts and their local files when archiving. Keep sent attachments readable.";
const OFFLINE: &str =
    "deleteAttachment must remove the local copy and DB row when the primary machine is offline";
const CONCURRENT: &str = "Run independent attachment uploads and reads outside session_operations and keep blocking I/O off the control loop";
const RECHECK: &str = "Recheck the session and syncing attachment in finishAttachment's post-transfer transaction, then clean up rejected files";
const METADATA: &str = "Validate name (<=255 bytes), MIME type/subtype (<=128 bytes), and the per-session draft quota in beginAttachment";
const RECOVER: &str =
    "Remove abandoned uploading/deleting rows and .part files during control startup";

fn new_session(c: &mut Client, primary: &HcSession) -> Value {
    let manager = setup(c, primary, "", json!([]));
    call(
        c,
        "session.create",
        json!({"managerId":manager["id"],"name":"attachments"}),
    )
}

fn dir(core: &HcSession, session: &Value) -> PathBuf {
    core.root().join("data/attachments").join(
        session["id"]
            .as_str()
            .unwrap()
            .strip_prefix("session:")
            .unwrap(),
    )
}

fn rows(core: &HcSession, session: &Value) -> Result<Vec<String>> {
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    Ok(db
        .prepare("SELECT id FROM conversation_attachments WHERE session=? ORDER BY id")?
        .query_map([session["id"].as_str().unwrap()], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn read_input(attachment: &Value) -> Value {
    let mut read = attachment.clone();
    read["offset"] = 0.into();
    read["limit"] = 1024.into();
    read
}

pub(super) struct Drafts {
    pub(super) sent: Value,
    unsent: Value,
    partial: Value,
}

pub(super) fn archive_drafts(core: &HcSession, c: &mut Client, session: &Value) -> Result<Drafts> {
    let sent = upload(c, session, "retained.log", b"retained");
    call(c, "conversation.finishAttachment", sent.clone());
    c.call(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"","attachmentIds":[sent["attachmentId"]]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let unsent = upload(c, session, "draft.log", b"draft");
    call(c, "conversation.finishAttachment", unsent.clone());
    let started = call(
        c,
        "conversation.beginAttachment",
        json!({"sessionId":session["id"],"name":"partial","mimeType":"text/plain","sizeBytes":5}),
    );
    let partial = json!({"sessionId":session["id"],"attachmentId":started["attachmentId"]});
    call(
        c,
        "conversation.appendAttachment",
        json!({"sessionId":session["id"],"attachmentId":partial["attachmentId"],"offset":0,"base64":"YQ=="}),
    );
    assert!(
        dir(core, session)
            .join(partial["attachmentId"].as_str().unwrap())
            .with_extension("part")
            .exists()
    );
    Ok(Drafts {
        sent,
        unsent,
        partial,
    })
}

impl Drafts {
    pub(super) fn verify(&self, core: &HcSession, c: &mut Client, session: &Value) -> Result<()> {
        assert_eq!(
            rows(core, session)?,
            vec![self.sent["attachmentId"].as_str().unwrap()],
            "{PURGE}"
        );
        assert_eq!(
            call(c, "conversation.readAttachment", read_input(&self.sent))["base64"],
            STANDARD.encode(b"retained"),
            "{PURGE}"
        );
        for draft in [&self.unsent, &self.partial] {
            let path = dir(core, session).join(draft["attachmentId"].as_str().unwrap());
            assert!(
                !path.exists() && !path.with_extension("part").exists(),
                "{PURGE}"
            );
            assert_eq!(
                c.rpc("conversation.readAttachment", read_input(draft))["error"]["code"],
                -32602,
                "{PURGE}"
            );
        }
        Ok(())
    }
}

#[test]
fn worktree_archive_discards_only_unsent_drafts_and_frozen_worktrees_reject_attachment_mutations()
-> Result<()> {
    use crate::archive;
    let core = HcSession::start()?;
    install(&core)?;
    fs::write(
        core.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"capture_input":"retained-input","through":"retained.log]"},{"state":"idle"},{"await_file":"never"}]}"#,
    )?;
    let (_server, mut c) = control(&core);
    let manager = setup(&mut c, &core, "", json!([]));
    let team = call(
        &mut c,
        "team.create",
        json!({"projectId":manager["projectId"],"config":{"name":"solo","roles":[]}}),
    );
    let session = call(
        &mut c,
        "session.create",
        json!({"name":"archive attachments","managerId":manager["id"],"teamId":team["id"]}),
    );
    let drafts = archive_drafts(&core, &mut c, &session)?;
    let worktree = call(
        &mut c,
        "worktree.create",
        json!({"sessionId":session["id"],"name":"attachment-worktree"}),
    );
    wait_until("worktree prepared", || {
        call(&mut c, "worktree.get", json!({"id":worktree["id"]}))["activity"]["kind"] == "idle"
    });
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let set_progress = |progress: Value| {
        db.execute("UPDATE runtime_entities SET value=json_set(value,'$.archiveProgress',json(?)) WHERE id=?",
        rusqlite::params![progress.to_string(),worktree["id"].as_str()])
    };
    set_progress(json!({"status":"running","step":"preflight"}))?;
    for (method, params) in [
        (
            "conversation.beginAttachment",
            json!({"sessionId":session["id"],"name":"x","mimeType":"text/plain","sizeBytes":1}),
        ),
        (
            "conversation.appendAttachment",
            json!({"sessionId":session["id"],"attachmentId":drafts.partial["attachmentId"],"offset":1,"base64":"YQ=="}),
        ),
        ("conversation.finishAttachment", drafts.unsent.clone()),
        ("conversation.deleteAttachment", drafts.unsent.clone()),
    ] {
        assert_eq!(
            c.rpc(method, params)["error"]["code"],
            -32602,
            "Reject {method} when archive::frozen is true"
        );
    }
    set_progress(worktree["archiveProgress"].clone())?;
    archive::authorize_abandon(&core, &mut c, &session)?;
    call(&mut c, "worktree.withdraw", json!({"id":worktree["id"]}));
    wait_until("worktree archived", || {
        call(&mut c, "session.get", json!({"id":session["id"]}))["phase"] == "archived"
    });
    drafts.verify(&core, &mut c, &session)
}

fn offline_delete(finished: bool) -> Result<()> {
    let local = HcSession::start()?;
    let primary = HcSession::start()?;
    let route = local.add_remote("worker", &primary)?;
    install(&primary)?;
    let (_server, mut c) = control(&local);
    let session = new_session(&mut c, &primary);
    let attachment = upload(&mut c, &session, "upload.log", b"offline");
    if finished {
        call(&mut c, "conversation.finishAttachment", attachment.clone());
    }
    drop(route);
    if !finished {
        assert!(c.rpc("conversation.finishAttachment", attachment.clone())["error"].is_object());
    }
    let path = dir(&local, &session).join(attachment["attachmentId"].as_str().unwrap());
    let response = c.rpc("conversation.deleteAttachment", attachment);
    assert_eq!(
        response.get("result"),
        Some(&Value::Null),
        "{OFFLINE}: {response}"
    );
    assert!(
        !path.exists() && !path.with_extension("part").exists(),
        "{OFFLINE}"
    );
    assert!(rows(&local, &session)?.is_empty(), "{OFFLINE}");
    Ok(())
}

#[test]
fn offline_primary_allows_deleting_a_ready_draft() -> Result<()> {
    offline_delete(true)
}

#[test]
fn offline_primary_allows_deleting_a_failed_finish() -> Result<()> {
    offline_delete(false)
}

#[test]
fn metadata_limits_and_restart_recover_unfinished_drafts() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (server, mut c) = control(&core);
    let session = new_session(&mut c, &core);
    let params = |name: &str, mime: &str| json!({"sessionId":session["id"],"name":name,"mimeType":mime,"sizeBytes":2});
    for invalid in [
        params(&"€".repeat(86), "text/plain"),
        params("x", ""),
        params("x", &format!("a/{}", "b".repeat(127))),
        params("x", "a/ "),
        params("x", "a/\u{0001}"),
        params("x", "a"),
        params("x", "/sub"),
        params("x", "a/"),
        params("x", "a/b/c"),
    ] {
        assert_eq!(
            c.rpc("conversation.beginAttachment", invalid)["error"]["code"],
            -32602,
            "{METADATA}"
        );
    }
    let img = call(
        &mut c,
        "conversation.beginAttachment",
        params(&"€".repeat(85), "IMAGE/png"),
    );
    call(
        &mut c,
        "conversation.appendAttachment",
        json!({"sessionId":session["id"],"attachmentId":img["attachmentId"],"offset":0,"base64":"YWI="}),
    );
    let input = json!({"sessionId":session["id"],"attachmentId":img["attachmentId"]});
    assert_eq!(
        call(&mut c, "conversation.finishAttachment", input)["kind"],
        "image",
        "Classify image MIME types case-insensitively"
    );
    let partial = upload(&mut c, &session, "partial", b"partial");
    let deleting = upload(&mut c, &session, "deleting", b"deleting");
    for _ in 3..32 {
        call(
            &mut c,
            "conversation.beginAttachment",
            params("x", "text/plain"),
        );
    }
    assert_eq!(
        c.rpc(
            "conversation.beginAttachment",
            params("overflow", "text/plain")
        )["error"]["code"],
        -32602,
        "{METADATA}"
    );
    let other = call(
        &mut c,
        "session.create",
        json!({"managerId":session["managerId"],"name":"other"}),
    );
    let mut other_input = params("other", "text/plain");
    other_input["sessionId"] = other["id"].clone();
    call(&mut c, "conversation.beginAttachment", other_input);
    drop(c);
    drop(server);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    db.execute(
        "UPDATE conversation_attachments SET status='deleting' WHERE id=?",
        [deleting["attachmentId"].as_str().unwrap()],
    )?;
    let local = dir(&core, &session);
    let orphan = local.join("attachment:orphan.part");
    fs::write(&orphan, "abandoned")?;
    let (_server, _c) = control(&core);
    assert_eq!(
        rows(&core, &session)?,
        vec![img["attachmentId"].as_str().unwrap()],
        "{RECOVER}"
    );
    for draft in [partial, deleting] {
        assert!(
            !local
                .join(draft["attachmentId"].as_str().unwrap())
                .with_extension("part")
                .exists(),
            "{RECOVER}"
        );
    }
    assert!(!orphan.exists(), "{RECOVER}");
    Ok(())
}

#[test]
fn failed_second_remote_chunk_leaves_no_stage_directory() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "fail-attachment-part");
    let session = new_session(&mut c, &core);
    let attachment = upload(&mut c, &session, "multi.bin", &vec![3; 2 * 1024 * 1024 + 1]);
    let response = c.rpc("conversation.finishAttachment", attachment);
    assert!(response["error"].is_object(), "{response}");
    let part = fs::read_to_string(core.root().join("proxy.sock.trace"))?;
    assert!(
        !Path::new(&part).parent().unwrap().exists(),
        "Clean up the remote upload stage after any failed file.write or assembly"
    );
    Ok(())
}

#[test]
fn independent_rpcs_progress_and_archive_wins_during_finish() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-attachment-part");
    let session = new_session(&mut c, &core);
    let ready = upload(&mut c, &session, "ready", b"ready");
    call(&mut c, "conversation.finishAttachment", ready.clone());
    let active = upload(&mut c, &session, "active", b"active");
    fs::write(core.root().join("proxy.sock.arm"), "")?;
    c.send("conversation.finishAttachment", active.clone());
    let trace = core.root().join("proxy.sock.trace");
    wait_until("first remote attachment write pending", || trace.exists());
    let mut second = Client::connect(&core.root().join("data"));
    second.handshake("second", None);
    let start = Instant::now();
    let mut fast = |method, input| {
        second.send(method, input);
        let reply = second
            .try_receive(Duration::from_secs(2).saturating_sub(start.elapsed()))
            .expect(CONCURRENT);
        assert!(reply.get("result").is_some(), "{CONCURRENT}: {reply}");
        reply["result"].clone()
    };
    let staged = fast(
        "conversation.beginAttachment",
        json!({"sessionId":session["id"],"name":"other","mimeType":"text/plain","sizeBytes":2}),
    );
    fast(
        "conversation.appendAttachment",
        json!({"sessionId":session["id"],"attachmentId":staged["attachmentId"],"offset":0,"base64":"YWI="}),
    );
    assert_eq!(
        fast("conversation.readAttachment", read_input(&ready))["base64"],
        STANDARD.encode(b"ready"),
        "{CONCURRENT}"
    );
    let mut duplicate = Client::connect(&core.root().join("data"));
    duplicate.handshake("duplicate", None);
    duplicate.send("conversation.finishAttachment", active);
    assert!(
        duplicate.try_receive(Duration::from_millis(100)).is_none(),
        "Serialize two simultaneous finishes for the same attachment"
    );
    call(&mut second, "session.archive", json!({"id":session["id"]}));
    fs::write(core.root().join("proxy.sock.release"), "")?;
    assert!(c.receive()["error"].is_object(), "{RECHECK}");
    assert!(duplicate.receive()["error"].is_object(), "{RECHECK}");
    assert!(rows(&core, &session)?.is_empty(), "{RECHECK}");
    let part = fs::read_to_string(&trace)?;
    let session_dir = Path::new(&part).ancestors().nth(3).unwrap();
    assert!(
        !session_dir.exists(),
        "{RECHECK}: {}",
        session_dir.display()
    );
    Ok(())
}
