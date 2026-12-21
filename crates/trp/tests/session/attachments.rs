use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::os::unix::fs::PermissionsExt;

pub(super) fn upload(c: &mut Client, session: &Value, name: &str, bytes: &[u8]) -> Value {
    let result = call(
        c,
        "conversation.beginAttachment",
        json!({
            "sessionId":session["id"], "name":name, "mimeType":"application/octet-stream","sizeBytes":bytes.len(),
        }),
    );
    let id = result["attachmentId"].clone();
    let chunk_size = result["chunkSize"].as_u64().unwrap() as usize;
    assert_eq!(chunk_size, 256 * 1024);
    let mut offset = 0;
    for chunk in bytes.chunks(chunk_size) {
        let appended = call(
            c,
            "conversation.appendAttachment",
            json!({
                "sessionId":session["id"],"attachmentId":id,"offset":offset,"base64":STANDARD.encode(chunk)
            }),
        );
        offset += chunk.len();
        assert_eq!(appended["receivedBytes"], offset);
    }
    json!({"sessionId":session["id"],"attachmentId":id})
}

#[path = "attachment_lifecycle.rs"]
mod lifecycle;

#[test]
fn attachment_chunks_require_the_owner_correct_offset_and_declared_size() -> Result<()> {
    let local = HcSession::start()?;
    install(&local)?;
    let (_server, mut c) = control(&local);
    let manager = setup(&mut c, &local, "", json!([]));
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"upload"}),
    );
    let other = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"other"}),
    );
    let begin =
        json!({"sessionId":session["id"],"name":"file.log","mimeType":"text/plain","sizeBytes":3});
    for bytes in [0, 10 * 1024 * 1024 + 1] {
        let mut invalid = begin.clone();
        invalid["sizeBytes"] = bytes.into();
        assert_eq!(
            c.rpc("conversation.beginAttachment", invalid)["error"]["code"],
            -32602
        );
    }
    let id = call(&mut c, "conversation.beginAttachment", begin)["attachmentId"].clone();
    let params = json!({"sessionId":session["id"],"attachmentId":id});
    let append = |owner: &Value, offset: u64, bytes: &[u8]| {
        json!({
            "sessionId":owner["id"],"attachmentId":id,"offset":offset,"base64":STANDARD.encode(bytes)
        })
    };
    for invalid in [
        append(&other, 0, b"x"),
        append(&session, 1, b"x"),
        append(&session, 0, b""),
        append(&session, 0, b"four"),
        append(&session, 0, &vec![0; 256 * 1024 + 1]),
    ] {
        assert!(c.rpc("conversation.appendAttachment", invalid)["error"].is_object());
    }
    call(
        &mut c,
        "conversation.appendAttachment",
        append(&session, 0, b"x"),
    );
    assert_eq!(
        c.rpc("conversation.finishAttachment", params.clone())["error"]["code"],
        -32602
    );
    assert!(c.rpc("conversation.appendAttachment", append(&session, 0, b"y"))["error"].is_object());
    let part_dir = local.root().join("data/attachments").join(
        session["id"]
            .as_str()
            .unwrap()
            .trim_start_matches("session:"),
    );
    let part = part_dir.join(id.as_str().unwrap()).with_extension("part");
    assert_eq!(fs::read(&part)?, b"x");
    assert_eq!(fs::metadata(&part)?.permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::metadata(&part_dir)?.permissions().mode() & 0o777, 0o700);
    call(&mut c, "conversation.deleteAttachment", params.clone());
    call(&mut c, "conversation.deleteAttachment", params);
    assert!(!part.exists());
    Ok(())
}

#[test]
fn remote_attachments_survive_disconnection_archive_and_control_restart() -> Result<()> {
    let local = HcSession::start()?;
    let remote = HcSession::start()?;
    let route = local.add_remote("worker", &remote)?;
    install(&remote)?;
    fs::write(
        remote.root().join("codex.json"),
        r#"{"steps":[{"state":"idle"},{"wait_input":true}]}"#,
    )?;
    let (server, mut c) = control(&local);
    let manager = setup(&mut c, &remote, "", json!([]));
    let session = call(
        &mut c,
        "session.create",
        json!({"managerId":manager["id"],"name":"attachments"}),
    );
    let number = session["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    let local_dir = local.root().join("data/attachments").join(number);
    let remote_dir = remote
        .root()
        .join(c.project_runs("sample"))
        .join(number)
        .join("attachments");

    let bytes: Vec<u8> = (0..2 * 1024 * 1024 + 37).map(|i| (i % 251) as u8).collect();
    let input = upload(&mut c, &session, "long file.bin", &bytes);
    drop(route);
    assert!(c.rpc("conversation.finishAttachment", input.clone())["error"].is_object());
    drop(c);
    drop(server);
    let route = local.add_remote("worker", &remote)?;
    let (server, mut c) = control(&local);
    let ready = call(&mut c, "conversation.finishAttachment", input.clone());
    assert_eq!(ready["name"], "long file.bin");
    let remote_path = Path::new(ready["remotePath"].as_str().unwrap());
    assert_eq!(remote_path.parent(), Some(remote_dir.as_path()));
    assert_eq!(fs::read(remote_path)?, bytes);
    assert_eq!(
        fs::metadata(remote_path)?.permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&remote_dir)?.permissions().mode() & 0o777,
        0o700
    );
    let local_file = local_dir.join(input["attachmentId"].as_str().unwrap());
    assert_eq!(fs::read(&local_file)?, bytes);
    assert!(!local_file.with_extension("part").exists());
    assert_eq!(
        call(&mut c, "conversation.finishAttachment", input.clone()),
        ready
    );
    call(&mut c, "conversation.deleteAttachment", input);
    assert!(!remote_path.exists());
    assert!(!local_file.exists());

    let drafts = lifecycle::archive_drafts(&local, &mut c, &session)?;
    let retained = drafts.sent.clone();
    let session_id = json!({"id":session["id"]});
    call(&mut c, "session.archive", session_id.clone());
    assert!(!remote_dir.exists());
    let tar = Command::new("tar")
        .args(["-tf"])
        .arg(
            local
                .root()
                .join("data/archives")
                .join(format!("{number}.tar")),
        )
        .output()?;
    assert!(tar.status.success());
    assert!(
        !String::from_utf8(tar.stdout)?
            .lines()
            .any(|f| f == "./attachments/" || f.starts_with("./attachments/")),
        "Exclude ./attachments from the draft tar before reading it through hc"
    );
    drafts.verify(&local, &mut c, &session)?;
    drop(route);
    drop(c);
    drop(server);
    let (_server, mut c) = control(&local);
    let mut read = retained.clone();
    read["offset"] = 0.into();
    read["limit"] = 3.into();
    assert_eq!(
        call(&mut c, "conversation.readAttachment", read.clone()),
        json!({"base64":STANDARD.encode(b"ret"),"nextOffset":3})
    );
    read["offset"] = 3.into();
    read["limit"] = 100.into();
    assert_eq!(
        call(&mut c, "conversation.readAttachment", read),
        json!({"base64":STANDARD.encode(b"ained"),"nextOffset":null})
    );
    assert_eq!(
        c.rpc("conversation.deleteAttachment", retained)["error"]["code"],
        -32602
    );
    assert_eq!(
        c.rpc(
            "conversation.beginAttachment",
            json!({"sessionId":session["id"],"name":"a","sizeBytes":1,"mimeType":"text/plain"})
        )["error"]["code"],
        -32602
    );
    call(&mut c, "session.delete", session_id);
    assert!(!local_dir.exists());
    let db = rusqlite::Connection::open(local.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM conversation_attachments WHERE session=?",
            [session["id"].as_str().unwrap()],
            |r| r.get::<_, u32>(0)
        )?,
        0
    );
    Ok(())
}

#[test]
fn attachment_submission_retries_a_rejection_and_reconciles_the_exact_terminal_input() -> Result<()>
{
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "reject-first-send");
    let session = cli_manager(
        &core,
        &mut c,
        "codex",
        json!([
            {"state":"idle"},{"hook":"SessionStart"},
            {"capture_input":"first-input","through":"first.log]"},{"user_from_input":"first-input"},
            {"state":"working"},{"hook":"UserPromptSubmit"},{"assistant":"First received"},{"hook":"Stop"},{"state":"idle"},
            {"capture_input":"mixed-input","through":"second.log]"},{"user_from_input":"mixed-input"},
            {"state":"working"},{"hook":"UserPromptSubmit"},{"assistant":"Both received"},{"hook":"Stop"},{"state":"idle"},{"wait_input":true}
        ]),
    )?;
    let id = &session["id"];
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let rules = "First message instructions";
    db.execute(
        "INSERT OR REPLACE INTO manager_message_rules(session,terminal,instructions) VALUES(?,?,?)",
        rusqlite::params![
            id.as_str(),
            session["managerTerminal"]["hcTerminalId"].as_str(),
            rules
        ],
    )?;
    let first = upload(&mut c, &session, "first.log", b"first");
    let send_first = json!({"sessionId":id,"text":"","attachmentIds":[first["attachmentId"]]});
    for invalid in [
        json!({"sessionId":id,"text":"  "}),
        json!({"sessionId":id,"text":"","attachmentIds":vec![&first["attachmentId"]; 6]}),
        send_first.clone(),
    ] {
        assert_eq!(c.rpc("conversation.send", invalid)["error"]["code"], -32602);
    }
    let ready = call(&mut c, "conversation.finishAttachment", first.clone());
    assert!(c.rpc("conversation.send", send_first.clone())["error"].is_object());
    assert_eq!(
        call(
            &mut c,
            "conversation.read",
            json!({"sessionId":id,"limit":5})
        )["entries"],
        json!([])
    );
    call(&mut c, "conversation.send", send_first.clone());
    let wire = format!(
        "{rules}\n\n[Attached file \"first.log\" saved at: {}]",
        ready["remotePath"].as_str().unwrap()
    );
    assert_eq!(
        fs::read_to_string(core.root().join("first-input"))?.trim_end(),
        wire
    );
    assert_eq!(
        c.rpc("conversation.send", send_first)["error"]["code"],
        -32602
    );
    assert_eq!(
        c.rpc("conversation.deleteAttachment", first)["error"]["code"],
        -32602
    );
    let entries = history(&mut c, &session, 2);
    assert_eq!(
        contents(&entries),
        vec![
            json!({"kind":"user","text":"","attachments":[ready]}),
            said("manager", "First received")
        ]
    );

    let started = call(
        &mut c,
        "conversation.beginAttachment",
        json!({"sessionId":id,"name":"sample.png","mimeType":"image/png","sizeBytes":3}),
    );
    let image_id = &started["attachmentId"];
    call(
        &mut c,
        "conversation.appendAttachment",
        json!({"sessionId":id,"attachmentId":image_id,"offset":0,"base64":"YWJj"}),
    );
    let image = call(
        &mut c,
        "conversation.finishAttachment",
        json!({"sessionId":id,"attachmentId":image_id}),
    );
    let second = upload(&mut c, &session, "second.log", b"second");
    let file = call(&mut c, "conversation.finishAttachment", second.clone());
    call(
        &mut c,
        "conversation.send",
        json!({"sessionId":id,"text":"Inspect these","attachmentIds":[image_id,image_id,second["attachmentId"]]}),
    );
    assert_eq!(
        fs::read_to_string(core.root().join("mixed-input"))?.trim_end(),
        format!(
            "Inspect these\n[Attached image \"sample.png\" saved at: {}]\n[Attached file \"second.log\" saved at: {}]",
            image["remotePath"].as_str().unwrap(),
            file["remotePath"].as_str().unwrap()
        )
    );
    let entries = history(&mut c, &session, 4);
    assert_eq!(entries.len(), 4);
    assert_eq!(
        entries[2]["content"],
        json!({"kind":"user","text":"Inspect these","attachments":[image,file]})
    );
    assert_eq!(entries[3]["content"], said("manager", "Both received"));
    for table in ["manager_input_markers", "pending_manager_inputs"] {
        assert_eq!(
            db.query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE session=?"),
                [id.as_str()],
                |r| r.get::<_, u32>(0)
            )?,
            0
        );
    }
    Ok(())
}

#[path = "attachment_submission.rs"]
mod submission;
