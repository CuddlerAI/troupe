use super::*;

#[test]
fn claude_attachment_pastes_and_line_endings_reconcile_to_one_user_message() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_server, mut c) = control(&core);
    let long = "z".repeat(801);
    let cases = [
        (
            "Two attachments\nRead both",
            vec!["first.log", "last.log"],
            "last.log]",
            true,
        ),
        (long.as_str(), vec![], long.as_str(), true),
        ("line1\r\nline2\rline3", vec![], "line3", false),
        (
            "line1\r\nline2\rline3",
            vec!["lines.log"],
            "lines.log]",
            true,
        ),
        (" \r\n\t ", vec!["blank.log"], "blank.log]", false),
    ];
    let mut steps = vec![json!({"state":"idle"}), json!({"hook":"SessionStart"})];
    for (i, (_, _, end, wrapped)) in cases.iter().enumerate() {
        let capture = format!("wire-{i}");
        let mut user = json!({"user_from_input":capture});
        if *wrapped {
            user["paste_id"] = "8af4".into();
        }
        steps.extend([
            json!({"capture_input":capture,"through":end}),
            user,
            json!({"state":"working"}),
            json!({"hook":"UserPromptSubmit"}),
            json!({"assistant":format!("Received {i}")}),
            json!({"hook":"Stop"}),
            json!({"state":"idle"}),
        ]);
    }
    let forwarded = "<troupe>\nfirst\nsecond\n</troupe>";
    let notice = "<hc>\nfirst\nsecond\n</hc>";
    let literal = "<pasted_content id=\"beef\">\n<hc>literal</hc>\n</pasted_content id=\"abcd\">";
    steps.extend([
        json!({"await_file":"send-notices"}),
        json!({"user":forwarded,"paste_id":"ff01"}),
        json!({"user":notice,"paste_id":"acde"}),
        json!({"user":literal}),
        json!({"hook":"Stop"}),
        json!({"wait_input":true}),
    ]);
    let session = claude_manager(&core, &mut c, json!(steps))?;
    let id = &session["id"];
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let repair = "Normalize CRLF/CR in conversation.send and strip matching <pasted_content> wrappers in crates/trp/src/cli_parsers/transcript.rs before matching input markers";
    for (i, (text, names, _, _)) in cases.into_iter().enumerate() {
        let mut files = Vec::new();
        for name in names {
            let upload = upload(&mut c, &session, name, b"attachment");
            files.push(call(&mut c, "conversation.finishAttachment", upload));
        }
        if i == 3 {
            db.execute("INSERT OR REPLACE INTO manager_message_rules(session,terminal,instructions) VALUES(?,?,?)",
                rusqlite::params![id.as_str(),session["managerTerminal"]["hcTerminalId"].as_str(),"Rules\r\nPart 2\rPart 3"])?;
        }
        let ids: Vec<_> = files.iter().map(|file| &file["id"]).collect();
        call(
            &mut c,
            "conversation.send",
            json!({"sessionId":id,"text":text,"attachmentIds":ids}),
        );
        let entries = history(&mut c, &session, (i + 1) * 2);
        let normalized = if text.trim().is_empty() {
            String::new()
        } else {
            text.replace("\r\n", "\n").replace('\r', "\n")
        };
        let mut expected = said("user", &normalized);
        if !files.is_empty() {
            expected["attachments"] = json!(files);
        }
        assert_eq!(entries.len(), (i + 1) * 2, "{repair}");
        assert_eq!(entries[i * 2]["content"], expected, "{repair}");
        assert_eq!(
            entries[i * 2 + 1]["content"],
            said("manager", &format!("Received {i}")),
            "{repair}"
        );
        let wire = fs::read_to_string(core.root().join(format!("wire-{i}")))?;
        match i {
            0 => assert_eq!(wire.lines().count(), 4, "{repair}"),
            1 => assert_eq!(wire.trim_end(), long, "{repair}"),
            3 => assert!(
                wire.starts_with("Rules\nPart 2\nPart 3\n\nline1\nline2\nline3\n"),
                "{repair}"
            ),
            4 => assert!(wire.starts_with("[Attached file"), "{repair}"),
            _ => assert_eq!(wire.trim_end(), normalized, "{repair}"),
        }
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM manager_input_markers WHERE session=?",
                [id.as_str()],
                |r| r.get::<_, usize>(0)
            )?,
            0,
            "{repair}"
        );
    }
    fs::write(core.root().join("send-notices"), "")?;
    let entries = history(&mut c, &session, 13);
    assert_eq!(
        &contents(&entries)[10..],
        &[
            said("forwarded", forwarded),
            said("hcNotice", notice),
            said("user", literal)
        ],
        "{repair}"
    );
    Ok(())
}

#[test]
fn send_rechecks_ready_attachments_after_terminal_readiness() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "hold-attachment-send-check");
    let session = claude_manager(
        &core,
        &mut c,
        json!([{"state":"idle"},{"hook":"SessionStart"},{"wait_input":true}]),
    )?;
    let mut other = Client::connect(&core.root().join("data"));
    other.handshake("attachment-editor", None);
    let mut ids = Vec::new();
    for name in ["keep.log", "removed.log"] {
        let input = upload(&mut c, &session, name, b"data");
        let file = call(&mut c, "conversation.finishAttachment", input);
        ids.push(file["id"].clone());
    }
    fs::write(core.root().join("proxy.sock.arm"), "")?;
    c.send(
        "conversation.send",
        json!({"sessionId":session["id"],"text":"Inspect files","attachmentIds":ids}),
    );
    wait_for(
        || json!(core.root().join("proxy.sock.trace").is_file()),
        |v| v == true,
    );
    call(
        &mut other,
        "conversation.deleteAttachment",
        json!({"sessionId":session["id"],"attachmentId":ids[1]}),
    );
    fs::write(core.root().join("proxy.sock.release"), "")?;
    assert_eq!(
        c.receive()["error"]["code"],
        -32602,
        "Recheck the ready, unsent attachment in the transaction after terminal.get"
    );
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    assert_eq!(
        db.query_row(
            "SELECT sent_entry_id FROM conversation_attachments WHERE id=?",
            [ids[0].as_str()],
            |r| r.get::<_, Option<String>>(0)
        )?,
        None
    );
    for table in [
        "pending_manager_inputs",
        "manager_input_markers",
        "conversation_entries",
    ] {
        assert_eq!(
            db.query_row(
                &format!("SELECT count(*) FROM {table} WHERE session=?"),
                [session["id"].as_str()],
                |r| r.get::<_, u32>(0)
            )?,
            0,
            "Roll back all attachment claims and user records together"
        );
    }
    Ok(())
}

#[test]
fn uncertain_terminal_delivery_keeps_the_attached_entry_claimed() -> Result<()> {
    let core = HcSession::start()?;
    install(&core)?;
    let (_proxy, _server, mut c) = control_through_proxy(&core, "uncertain-attachment-send");
    let session = claude_manager(
        &core,
        &mut c,
        json!([{"state":"idle"},{"hook":"SessionStart"},{"wait_input":true}]),
    )?;
    let input = upload(&mut c, &session, "uncertain.log", b"data");
    let file = call(&mut c, "conversation.finishAttachment", input.clone());
    let send = json!({"sessionId":session["id"],"text":"inspect","attachmentIds":[file["id"]]});
    assert!(
        c.rpc("conversation.send", send.clone())["error"]["message"]
            .as_str()
            .is_some_and(|s| s.contains("Delivery uncertain"))
    );
    let entries = history(&mut c, &session, 1);
    let db = rusqlite::Connection::open(core.root().join("data/state.sqlite3"))?;
    let claimed: String = db.query_row(
        "SELECT sent_entry_id FROM conversation_attachments WHERE id=?",
        [file["id"].as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(
        entries[0]["id"], claimed,
        "Keep sent_entry_id claimed when terminal.send acknowledgement is uncertain"
    );
    assert_eq!(c.rpc("conversation.send", send)["error"]["code"], -32602);
    assert_eq!(
        c.rpc("conversation.deleteAttachment", input)["error"]["code"],
        -32602
    );
    Ok(())
}
