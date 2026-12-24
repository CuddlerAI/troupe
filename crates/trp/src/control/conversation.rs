use super::*;
#[path = "conversation_suggestions.rs"]
mod suggestions;
use rusqlite::{OptionalExtension, Transaction};
pub(super) use suggestions::{search_files, suggestions};
use tokio::time::{Instant, sleep};
use troupe_contract::conversation::{
    AttachmentKind, ConversationAttachment, ConversationContent, ConversationEntry,
    ConversationPage, ConversationQuote, ConversationSendMode,
};

pub(super) fn entry(
    db: &rusqlite::Connection,
    session: &SessionId,
    turn: &str,
    content: ConversationContent,
) -> Result<ConversationEntry> {
    Ok(ConversationEntry {
        id: channels::random_id()?,
        session_id: session.clone(),
        turn_id: turn.into(),
        created_at: db.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |r| {
            r.get(0)
        })?,
        content,
    })
}

pub(super) fn append(tx: &Transaction, entry: &ConversationEntry) -> Result<()> {
    tx.execute(
        "INSERT INTO conversation_entries(session,entry) VALUES(?,?)",
        params![entry.session_id.0, serde_json::to_string(entry)?],
    )?;
    if matches!(entry.content, ConversationContent::User { .. }) {
        tx.execute(
            "INSERT INTO conversation_rewind_points(session,entry_id,cli,cli_session_id,transcript_path)
             SELECT m.session,?2,m.cli,c.cli_session_id,m.transcript_path FROM manager_clis m
             LEFT JOIN transcript_cursors c ON c.session=m.session AND c.path=m.transcript_path
             WHERE m.session=?1",
            params![entry.session_id.0, entry.id],
        )?;
    }
    store::event(
        tx,
        &Event::ConversationAppended {
            entry: entry.clone(),
        },
    )
}

pub(in crate::control) fn collector_receipt(
    tx: &Transaction,
    project: &ProjectId,
    widget: &str,
    fingerprint: &str,
    mut receipt: Value,
) -> Result<()> {
    let mut query = tx.prepare(
        "SELECT DISTINCT s.value FROM project_collector_approvals a,
         json_each(json_insert(a.related_session_ids,'$[#]',a.session_id)) s
         WHERE a.project_id=?1 AND a.widget_id=?2 AND a.spec_sha256=?3 AND s.value IS NOT NULL",
    )?;
    let sessions = query.query_map(params![project.0, widget, fingerprint], |row| {
        row.get::<_, String>(0)
    })?;
    receipt["widgetId"] = json!(widget);
    receipt["fingerprint"] = json!(fingerprint);
    let text = receipt.to_string();
    let body = text
        .replace('&', r"\u0026")
        .replace('<', r"\u003c")
        .replace('>', r"\u003e");
    let message = format!("<troupe from=\"collector\">{body}</troupe>");
    for session in sessions {
        let session = SessionId(session?);
        if crate::board::writable(tx, &session)? {
            let card = entry(
                tx,
                &session,
                &channels::random_id()?,
                ConversationContent::Forwarded { text: text.clone() },
            )?;
            append(tx, &card)?;
            dispatch::enqueue(tx, &session.0, &message, true)?;
        }
    }
    Ok(())
}

fn take_pending(
    tx: &Transaction,
    session: &str,
    entry_id: &str,
) -> Result<Option<ConversationEntry>> {
    tx.query_row(
        "DELETE FROM pending_manager_inputs WHERE session=? AND json_extract(entry,'$.id')=? RETURNING entry",
        params![session, entry_id],
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| Ok(serde_json::from_str(&raw)?))
    .transpose()
}

pub(super) fn flush_pending(tx: &Transaction, session: &str, entry_id: &str) -> Result<()> {
    if let Some(pending) = take_pending(tx, session, entry_id)? {
        append(tx, &pending)?;
    }
    Ok(())
}

pub(super) fn flush_pending_in(tx: &Transaction, session: Option<&str>) -> Result<()> {
    {
        let mut query = tx.prepare("SELECT entry FROM pending_manager_inputs WHERE ?1 IS NULL OR session=?1 ORDER BY rowid")?;
        let mut rows = query.query([session])?;
        while let Some(row) = rows.next()? {
            append(tx, &serde_json::from_str(&row.get::<_, String>(0)?)?)?;
        }
    }
    tx.execute(
        "DELETE FROM pending_manager_inputs WHERE ?1 IS NULL OR session=?1",
        [session],
    )?;
    Ok(())
}

pub(in crate::control) fn recover_submissions(
    store: &mut crate::db::Store,
    session: Option<&str>,
) -> Result<()> {
    let tx = store.db.transaction()?;
    flush_pending_in(&tx, session)?;
    queue::recover(&tx, session)?;
    tx.commit()?;
    Ok(())
}

fn pending_manager_rules(
    db: &rusqlite::Connection,
    session: &str,
    terminal: &str,
) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT instructions FROM manager_message_rules WHERE session=? AND terminal=?",
            params![session, terminal],
            |r| r.get(0),
        )
        .optional()?)
}

pub(super) fn apply_manager_rules(text: String, rules: Option<&str>) -> String {
    let Some(rules) = rules else {
        return text;
    };
    if text.trim_start().starts_with('/') {
        return format!("{}\n\n{}", text.trim_start(), normalize_newlines(rules));
    }
    let rules = normalize_newlines(rules);
    match crate::transcript::source(&text) {
        crate::transcript::Source::HcNotice | crate::transcript::Source::Forwarded => {
            format!("{text}\n\n{rules}")
        }
        crate::transcript::Source::User => format!("{rules}\n\n{text}"),
    }
}

pub(super) fn is_control_command(wire_text: &str) -> bool {
    matches!(
        wire_text.trim(),
        "/compact" | "/clear" | "/context" | "/status" | "/cost" | "/help" | "/diff"
    )
}

pub(super) fn attach_manager_rules(
    db: &rusqlite::Connection,
    session: &str,
    terminal: &str,
    text: String,
) -> Result<(String, bool)> {
    let rules = pending_manager_rules(db, session, terminal)?;
    if rules.is_some() && is_control_command(&text) {
        return Ok((text.trim().to_owned(), false));
    }
    let attached = rules.is_some();
    Ok((apply_manager_rules(text, rules.as_deref()), attached))
}

pub(super) fn clear_manager_rules(
    db: &rusqlite::Connection,
    session: &str,
    terminal: &str,
) -> Result<()> {
    db.execute(
        "DELETE FROM manager_message_rules WHERE session=? AND terminal=?",
        params![session, terminal],
    )?;
    Ok(())
}

pub(super) fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub(super) fn with_quote_and_paths(
    text: &str,
    attachments: &[ConversationAttachment],
    quote: Option<&ConversationQuote>,
) -> String {
    let mut body = text.to_owned();
    if !attachments.is_empty() && text.trim().is_empty() {
        body.clear();
    }
    if let Some(quote) = quote {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        let author = quote
            .author
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        body.push_str(&format!("> [Quote from {author}]"));
        for line in normalize_newlines(&quote.excerpt).split('\n') {
            body.push_str("\n> ");
            body.push_str(line);
        }
    }
    for attachment in attachments {
        let kind = match attachment.kind {
            AttachmentKind::Image => "image",
            AttachmentKind::File => "file",
        };
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&format!(
            "[Attached {kind} {} saved at: {}]",
            json!(attachment.name),
            attachment.remote_path
        ));
    }
    body
}

pub(super) async fn interrupt(state: &Shared, input: ConversationSession) -> Result<Value, Fault> {
    let session: Session = store::get(&state.borrow().store.db, "session", &input.session_id.0)?;
    if matches!(session.phase, SessionPhase::Archived) {
        return Err(Fault::invalid("Archived sessions are read-only".into()));
    }
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        queue::interrupt(&tx, &session.id)?;
        tx.commit()?;
        publish(&s)?;
    }
    if let (ConversationState::Replying, Some(terminal)) =
        (session.conversation_state, session.manager_terminal)
    {
        let mut peer = Peer::bounded(Duration::from_secs(3)).await?;
        if let Err(error) = peer
            .call(
                "terminal.keys",
                json!({"terminal":terminal.hc_terminal_id,"keys":["esc"]}),
            )
            .await
            && !matches!(crate::hc::kind(&error), Some("finished" | "not_found"))
        {
            return Err(error.into());
        }
    }
    Ok(Value::Null)
}

pub(super) async fn send(state: &Shared, input: ConversationSend) -> Result<Value, Fault> {
    let session: Session = store::get(&state.borrow().store.db, "session", &input.session_id.0)?;
    if matches!(session.phase, SessionPhase::Archived) {
        return Err(Fault::invalid("Archived Sessions are read-only".into()));
    }
    if input.text.trim().is_empty() && input.attachment_ids.is_empty() {
        return Err(Fault::invalid("Enter a message or attach a file".into()));
    }
    if input.attachment_ids.len() > 5 {
        return Err(Fault::invalid(
            "Send at most five attachments per message".into(),
        ));
    }
    let mut attachments = Vec::with_capacity(input.attachment_ids.len());
    let mut seen = std::collections::HashSet::new();
    for id in &input.attachment_ids {
        if seen.insert(&id.0) {
            attachments.push(super::attachments::ready_draft(
                &state.borrow().store.db,
                &session.id,
                id,
            )?);
        }
    }
    let text = if !attachments.is_empty() && input.text.trim().is_empty() {
        String::new()
    } else {
        normalize_newlines(&input.text)
    };
    if manager_starting(&session)
        && matches!(
            input.mode,
            ConversationSendMode::Auto | ConversationSendMode::Queue
        )
    {
        return queue::enqueue(state, &session.id, text, attachments, input.quote);
    }
    if input.mode == ConversationSendMode::Queue {
        if !session.queued_messages.is_empty()
            || matches!(session.conversation_state, ConversationState::Replying)
        {
            return queue::enqueue(state, &session.id, text, attachments, input.quote);
        }
        if !matches!(session.conversation_state, ConversationState::Ready) {
            return Err(Fault::invalid(
                "Wait until the Manager is ready before sending queued messages".into(),
            ));
        }
    }
    deliver(state, session, text, attachments, input.quote, None).await
}

pub(super) const INPUT_WAIT: Duration = Duration::from_secs(15);
pub(super) const INPUT_POLL: Duration = Duration::from_millis(250);

pub(super) async fn wait_ready(
    peer: &mut Peer,
    addr: &str,
    automatic: bool,
) -> Result<bool, Fault> {
    let deadline = Instant::now() + INPUT_WAIT;
    loop {
        let t = peer.call("terminal.get", json!({"terminal":addr})).await?;
        if t["state"] != "live" {
            return Err(Fault::invalid("Manager stopped".into()));
        }
        if t["reported"] == true {
            break;
        }
        if automatic {
            return Ok(false);
        }
        if Instant::now() >= deadline {
            return Err(Fault::invalid("Manager not ready".into()));
        }
        sleep(Duration::from_millis(100)).await;
    }
    Ok(true)
}

pub(super) async fn send_input(
    peer: &mut Peer,
    addr: &str,
    text: &str,
    retry_for: Duration,
    current: impl Fn() -> Result<bool>,
) -> Result<()> {
    let start = Instant::now();
    loop {
        let Err(error) = peer
            .call("terminal.send", json!({"terminal":addr,"text":text}))
            .await
        else {
            return Ok(());
        };
        if !crate::hc::input_unsettled(&error) || start.elapsed() + INPUT_POLL >= retry_for {
            return Err(error);
        }
        sleep(INPUT_POLL).await;
        let get = peer.call("terminal.get", json!({"terminal":addr}));
        let status = tokio::time::timeout(retry_for.saturating_sub(start.elapsed()), get).await;
        if !matches!(status, Ok(Ok(t)) if t["state"] == "live") || start.elapsed() >= retry_for {
            return Err(error);
        }
        match current() {
            Ok(true) => {}
            Ok(false) => return Err(error),
            Err(check) => return Err(error.context(check)),
        }
    }
}

pub(super) async fn deliver(
    state: &Shared,
    session: Session,
    text: String,
    mut attachments: Vec<ConversationAttachment>,
    quote: Option<troupe_contract::conversation::ConversationQuote>,
    queued: Option<(&str, bool)>,
) -> Result<Value, Fault> {
    let terminal = session
        .manager_terminal
        .ok_or_else(|| Fault::invalid("Manager has not started".into()))?;
    let addr = &terminal.hc_terminal_id;
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    let automatic = matches!(queued, Some((_, true)));
    if !wait_ready(&mut peer, addr, automatic).await? {
        return Ok(Value::Null);
    }
    if !attachments.is_empty() {
        super::attachments::ensure_on_manager(
            state,
            &session.id,
            &mut attachments,
            super::attachments::Delivery::Send,
        )
        .await?;
    }
    let _ = super::artifacts::sync_task_from_manager_fresh(state, &session.id).await;
    peer.set_io_timeout(Duration::from_secs(90));
    let (wire_text, attached_rules) = attach_manager_rules(
        &state.borrow().store.db,
        &session.id.0,
        addr,
        with_quote_and_paths(&text, &attachments, quote.as_ref()),
    )?;
    let (submission, consumed_turn) = {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
        super::attachments::writable(&tx, &session.id)?;
        let latest: Session = store::get(&tx, "session", &session.id.0)?;
        if latest.manager_terminal.as_ref().map(|t| &t.hc_terminal_id) != Some(addr) {
            return Err(Fault::invalid("Manager terminal changed".into()));
        }
        let entry = entry(
            &tx,
            &session.id,
            &channels::random_id()?,
            ConversationContent::User {
                text,
                attachments: attachments.clone(),
                quote,
            },
        )?;
        if let Some((id, automatic)) = queued
            && !queue::claim(&tx, &session.id, id, automatic, &entry.id)?
        {
            return Ok(Value::Null);
        }
        let consumed_turn = matches!(latest.conversation_state, ConversationState::Ready)
            && !is_control_command(&wire_text)
            && tx.execute(
                "UPDATE conversation_queue_state SET armed=0 WHERE session=? AND armed=1",
                [&session.id.0],
            )? == 1;
        for file in &attachments {
            let changed = tx.execute(
                "UPDATE conversation_attachments SET sent_entry_id=? WHERE session=? AND id=? AND status='ready' AND sent_entry_id IS NULL AND queue_id IS ?",
                params![entry.id, session.id.0, file.id.0, queued.map(|(id,_)|id)],
            )?;
            if changed != 1 {
                return Err(Fault::invalid(
                    "Attachment is not a ready, unsent draft".into(),
                ));
            }
        }
        tx.execute(
            "INSERT INTO pending_manager_inputs(session,entry) VALUES(?,?)",
            params![session.id.0, json!(entry).to_string()],
        )
        .map_err(anyhow::Error::from)?;
        tx.execute(
            "INSERT INTO manager_input_markers(session,entry,turn,text) VALUES(?,?,?,?)",
            params![session.id.0, entry.id, entry.turn_id, wire_text.trim()],
        )
        .map_err(anyhow::Error::from)?;
        tx.commit().map_err(anyhow::Error::from)?;
        (entry, consumed_turn)
    };
    let retry_for = if automatic {
        Duration::ZERO
    } else {
        INPUT_WAIT
    };
    let sent = send_input(&mut peer, addr, &wire_text, retry_for, || {
        let db = &state.borrow().store.db;
        let latest: Session = store::get(db, "session", &session.id.0)?;
        Ok(latest
            .manager_terminal
            .is_some_and(|t| t.hc_terminal_id == *addr && t.machine_id == terminal.machine_id))
    })
    .await;
    let unsettled = sent.as_ref().is_err_and(crate::hc::input_unsettled);
    let rejected = unsettled
        || matches!(
            sent.as_ref().err().and_then(crate::hc::kind),
            Some(
                "blocked"
                    | "finished"
                    | "not_found"
                    | "invalid_params"
                    | "status_mismatch"
                    | "machine_unknown"
            )
        );
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
    if rejected {
        reject_submission(&tx, &session.id, &submission.id, consumed_turn)?;
    } else {
        queue::settle(&tx, &session.id, &submission.id)?;
        if attached_rules {
            clear_manager_rules(&tx, &session.id.0, addr)?;
        }
        flush_pending(&tx, &session.id.0, &submission.id)?;
    }
    tx.commit().map_err(anyhow::Error::from)?;
    if automatic && unsettled {
        return Ok(Value::Null);
    }
    publish(&s)?;
    if let Err(error) = sent {
        return Err(if rejected {
            error
        } else {
            error.context("Delivery uncertain. Check the Manager terminal.")
        }
        .into());
    }
    Ok(Value::Null)
}

fn reject_submission(
    tx: &Transaction,
    session: &SessionId,
    entry_id: &str,
    consumed_turn: bool,
) -> Result<()> {
    if take_pending(tx, &session.0, entry_id)?.is_none() {
        return queue::settle(tx, session, entry_id);
    }
    tx.execute("UPDATE conversation_attachments SET sent_entry_id=NULL WHERE session=? AND sent_entry_id=?", params![session.0,entry_id])?;
    tx.execute(
        "UPDATE conversation_queue SET submission_id=NULL WHERE session=? AND submission_id=?",
        params![session.0, entry_id],
    )?;
    tx.execute(
        "DELETE FROM manager_input_markers WHERE session=? AND entry=?",
        params![session.0, entry_id],
    )?;
    if consumed_turn {
        tx.execute(
            "UPDATE conversation_queue_state SET armed=1 WHERE session=?",
            [&session.0],
        )?;
    }
    Ok(())
}

pub(in crate::control) struct RawHistory {
    entries: Vec<String>,
    next_cursor: Option<String>,
}

pub(in crate::control) struct SerializedHistory {
    pub bytes: Vec<u8>,
    pub first_id: Option<String>,
    pub last_id: Option<String>,
    pub next_cursor: Option<String>,
}

impl RawHistory {
    pub(in crate::control) fn serialize(mut self) -> Result<SerializedHistory> {
        self.entries.reverse();
        let entries = self
            .entries
            .into_iter()
            .map(|raw| Ok(serde_json::from_str::<ConversationEntry>(&raw)?))
            .collect::<Result<Vec<_>>>()?;
        let first_id = entries.first().map(|entry| entry.id.clone());
        let last_id = entries.last().map(|entry| entry.id.clone());
        let page = ConversationPage {
            entries,
            next_cursor: self.next_cursor,
        };
        let bytes = serde_json::to_vec(&page)?;
        Ok(SerializedHistory {
            bytes,
            first_id,
            last_id,
            next_cursor: page.next_cursor,
        })
    }
}

pub(in crate::control) fn read_from(
    db: &rusqlite::Connection,
    input: ConversationRead,
) -> Result<RawHistory, Fault> {
    let _: Session = store::get(db, "session", &input.session_id.0)?;
    let invalid = || Fault::invalid("Invalid conversation pagination parameters".into());
    if input.limit == 0 {
        return Err(invalid());
    }
    let before = match input.cursor {
        Some(cursor) => {
            let pos = cursor.parse::<i64>().map_err(|_| invalid())?;
            let valid: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM conversation_entries WHERE session=? AND position=?)",params![input.session_id.0,pos],|r|r.get(0)).map_err(anyhow::Error::from)?;
            if !valid {
                return Err(invalid());
            }
            pos
        }
        None => i64::MAX,
    };
    let mut stmt = db.prepare("SELECT position,entry FROM conversation_entries WHERE session=? AND position<? ORDER BY position DESC LIMIT ?").map_err(anyhow::Error::from)?;
    let mut rows = stmt
        .query(params![
            input.session_id.0,
            before,
            i64::from(input.limit) + 1
        ])
        .map_err(anyhow::Error::from)?;
    let mut entries = Vec::new();
    let mut size = 0;
    let mut oldest = None;
    let mut next_cursor = None;
    while let Some(row) = rows.next().map_err(anyhow::Error::from)? {
        let raw: String = row.get(1).map_err(anyhow::Error::from)?;
        if entries.len() == usize::from(input.limit) || size >= crate::protocol::MAX_MESSAGE {
            next_cursor = oldest;
            break;
        }
        size += raw.len();
        oldest = Some(
            row.get::<_, i64>(0)
                .map_err(anyhow::Error::from)?
                .to_string(),
        );
        entries.push(raw);
    }
    Ok(RawHistory {
        entries,
        next_cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Source;

    #[tokio::test]
    async fn queue_mode_requires_ready_to_direct_send_when_the_queue_is_empty() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        for status in [
            json!({"kind":"stopped"}),
            json!({"kind":"terminalFallback","reason":"unreadable"}),
        ] {
            {
                let mut s = state.borrow_mut();
                let tx = s.store.db.transaction()?;
                store::put(
                    &tx,
                    "session",
                    "session:q",
                    &json!({
                        "id":"session:q","name":"q","managerId":"manager:a","teamId":"team:a","phase":"draft",
                        "managerShortId":"q","conversationState":status,"managerState":{"kind":"closed"},"cliSessions":[]
                    }),
                )?;
                tx.commit()?;
            }
            let input = serde_json::from_value(
                json!({"sessionId":"session:q","text":"hold","mode":"queue"}),
            )?;
            let error = send(&state, input).await.unwrap_err();
            assert_eq!(error.code, -32602);
            assert!(
                error.message.contains("ready"),
                "Only direct-send queue mode with an empty queue when the Manager is Ready"
            );
        }
        Ok(())
    }

    #[test]
    fn rejected_send_restores_only_the_turn_it_consumed() -> Result<()> {
        let mut store = crate::db::Store::open_test_in_memory()?;
        let tx = store.db.transaction()?;
        let session = SessionId("session:s".into());
        tx.execute(
            "INSERT INTO conversation_queue_state(session,armed) VALUES(?,0)",
            [&session.0],
        )?;
        let entry = entry(
            &tx,
            &session,
            "turn",
            ConversationContent::User {
                text: "direct".into(),
                attachments: vec![],
                quote: None,
            },
        )?;
        for consumed in [false, true] {
            tx.execute(
                "INSERT INTO pending_manager_inputs(session,entry) VALUES(?,?)",
                params![session.0, json!(entry).to_string()],
            )?;
            reject_submission(&tx, &session, &entry.id, consumed)?;
            assert_eq!(
                tx.query_row(
                    "SELECT armed FROM conversation_queue_state WHERE session=?",
                    [&session.0],
                    |r| r.get::<_, bool>(0)
                )?,
                consumed
            );
        }
        tx.execute(
            "UPDATE conversation_queue_state SET armed=0 WHERE session=?",
            [&session.0],
        )?;
        reject_submission(&tx, &session, &entry.id, true)?;
        assert!(!tx.query_row(
            "SELECT armed FROM conversation_queue_state WHERE session=?",
            [&session.0],
            |r| r.get::<_, bool>(0)
        )?);
        Ok(())
    }

    #[test]
    fn pure_control_commands_leave_rules_for_the_next_regular_message() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE manager_message_rules(session TEXT,terminal TEXT,instructions TEXT);
            INSERT INTO manager_message_rules(session,terminal,instructions) VALUES('s','t','Rules')")?;
        for cmd in [
            "/compact", "/clear", "/context", "/status", "/cost", "/help", "/diff",
        ] {
            assert_eq!(
                attach_manager_rules(&db, "s", "t", format!("  {cmd}  "))?,
                (cmd.to_owned(), false)
            );
        }
        for cmd in ["/plan the work", "/tdd", "/compact focus on tests"] {
            assert_eq!(
                attach_manager_rules(&db, "s", "t", format!(" {cmd}"))?,
                (format!("{cmd}\n\nRules"), true)
            );
        }
        assert_eq!(
            attach_manager_rules(&db, "s", "t", "Hello".into())?,
            ("Rules\n\nHello".into(), true)
        );
        Ok(())
    }

    #[test]
    fn quote_lines_keep_the_message_source_and_first_turn_rules() {
        let quote = ConversationQuote {
            entry_id: None,
            author: "Manager\nA".into(),
            excerpt: "<hc>first</hc>\r\n\r<troupe>last</troupe>".into(),
        };
        for (text, source) in [
            ("reply", Source::User),
            ("<hc>notice</hc>", Source::HcNotice),
            ("<troupe>message</troupe>", Source::Forwarded),
        ] {
            let wire = with_quote_and_paths(text, &[], Some(&quote));
            assert_eq!(
                wire,
                format!(
                    "{text}\n\n> [Quote from Manager A]\n> <hc>first</hc>\n> \n> <troupe>last</troupe>"
                ),
            );
            let with_rules = apply_manager_rules(wire, Some("Manager rules"));
            assert!(with_rules.contains("Manager rules"));
            assert_eq!(crate::transcript::source(&with_rules), source);
        }
    }

    #[test]
    fn manager_rules_preserve_source_classification_for_handoff_and_hc_notices() {
        let rules = "You are the Manager launched by Troupe\nWorking directory: /vault\n\nHANDBOOK";

        let handoff = apply_manager_rules(
            handoff::manager_message("/runs/s/handoff-manager-1.md"),
            Some(rules),
        );
        assert_eq!(
            crate::transcript::source(&handoff),
            Source::Forwarded,
            "manager_message_rules must preserve the origins of <troupe>/<hc> messages: {handoff}"
        );
        assert!(handoff.contains(rules));

        let hc_notice = apply_manager_rules("<hc>rd task complete</hc>".into(), Some(rules));
        assert_eq!(
            crate::transcript::source(&hc_notice),
            Source::HcNotice,
            "manager_message_rules must preserve the origins of <troupe>/<hc> messages: {hc_notice}"
        );
        assert!(hc_notice.contains(rules));

        let report = apply_manager_rules("<troupe from=\"rd\">Done</troupe>".into(), Some(rules));
        assert_eq!(
            crate::transcript::source(&report),
            Source::Forwarded,
            "manager_message_rules must preserve the origins of <troupe>/<hc> messages: {report}"
        );
        assert!(report.contains(rules));

        let user = apply_manager_rules("hello vault".into(), Some(rules));
        assert_eq!(crate::transcript::source(&user), Source::User);
        assert!(user.starts_with(rules));
        assert!(user.ends_with("hello vault"));
    }
}
