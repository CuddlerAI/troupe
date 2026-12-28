use super::*;
use rusqlite::{Connection, OptionalExtension, Transaction};
use std::collections::HashSet;
use troupe_contract::conversation::{ConversationAttachment, ConversationQuote, QueuedMessage};

fn changed(tx: &Transaction, id: &SessionId) -> Result<()> {
    let session: Session = store::get(tx, "session", &id.0)?;
    store::put(tx, "session", &id.0, &session)
}

fn prune_state(tx: &Transaction, id: &SessionId) -> Result<()> {
    tx.execute("DELETE FROM conversation_queue_state WHERE session=?1 AND NOT EXISTS(SELECT 1 FROM conversation_queue WHERE session=?1)", [&id.0])?;
    Ok(())
}

pub(super) fn expect_startup_auth(tx: &Transaction, id: &str) -> Result<()> {
    tx.execute(
        "UPDATE conversation_queue_state SET blockers=json_insert(blockers,'$[#]','auth')
         WHERE session=? AND paused=0",
        [id],
    )?;
    Ok(())
}

pub(super) fn pause(tx: &Transaction, id: &SessionId) -> Result<()> {
    if tx.execute(
        "UPDATE conversation_queue_state SET paused=1 WHERE session=? AND paused=0",
        [&id.0],
    )? > 0
    {
        changed(tx, id)?;
    }
    Ok(())
}

pub(super) fn interrupt(tx: &Transaction, id: &SessionId) -> Result<()> {
    tx.execute(
        "UPDATE conversation_queue_state SET startup=0 WHERE session=? AND startup=1",
        [&id.0],
    )?;
    pause(tx, id)
}

pub(super) fn resume_startup(tx: &Transaction, id: &SessionId) -> Result<()> {
    tx.execute(
        "UPDATE conversation_queue_state SET paused=0, armed=1, startup=0 WHERE session=? AND startup=1",
        [&id.0],
    )?;
    Ok(())
}

pub(super) fn settle(tx: &Transaction, id: &SessionId, submission: &str) -> Result<()> {
    if tx.execute(
        "DELETE FROM conversation_queue WHERE session=? AND submission_id=?",
        params![id.0, submission],
    )? > 0
    {
        tx.execute(
            "UPDATE conversation_attachments SET queue_id=NULL WHERE session=? AND sent_entry_id=?",
            params![id.0, submission],
        )?;
        prune_state(tx, id)?;
        changed(tx, id)?;
    }
    Ok(())
}

pub(super) fn recover(tx: &Transaction, filter: Option<&str>) -> Result<()> {
    let pending: Vec<(String,String)> = tx.prepare("SELECT session,submission_id FROM conversation_queue WHERE submission_id IS NOT NULL AND (?1 IS NULL OR session=?1)")?
        .query_map([filter], |r| Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    for (session, submission) in pending {
        settle(tx, &SessionId(session), &submission)?;
    }
    if filter.is_none() {
        let sessions: Vec<String> = tx
            .prepare("SELECT session FROM conversation_queue_state WHERE paused=0")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in sessions {
            pause(tx, &SessionId(id))?;
        }
    }
    Ok(())
}

pub(super) fn enqueue(
    state: &Shared,
    id: &SessionId,
    text: String,
    attachments: Vec<ConversationAttachment>,
    quote: Option<ConversationQuote>,
) -> Result<Value, Fault> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    attachments::writable(&tx, id)?;
    let message = QueuedMessage {
        id: channels::random_id()?,
        text,
        attachments,
        quote,
        created_at: crate::board::timestamp(&tx)?,
    };
    for file in &message.attachments {
        if tx.execute("UPDATE conversation_attachments SET queue_id=? WHERE session=? AND id=? AND status='ready' AND sent_entry_id IS NULL AND queue_id IS NULL", params![message.id,id.0,file.id.0])? != 1 {
            return Err(Fault::invalid("Attachment already used or unavailable".into()));
        }
    }
    let session: Session = store::get(&tx, "session", &id.0)?;
    let startup = manager_starting(&session);
    tx.execute(
        "INSERT OR IGNORE INTO conversation_queue_state(session,startup,blockers) VALUES(?,?,?)",
        params![id.0, startup, if startup { r#"["stopped"]"# } else { "[]" }],
    )?;
    tx.execute("INSERT INTO conversation_queue(id,session,position,message) SELECT ?1,?2,COALESCE(MAX(position),0)+1,?3 FROM conversation_queue WHERE session=?2", params![message.id,id.0,json!(message).to_string()])?;
    store::put(&tx, "session", &id.0, &session)?;
    tx.commit()?;
    publish(&s)?;
    Ok(Value::Null)
}

fn find(db: &Connection, id: &SessionId, message: Option<&str>) -> Result<QueuedMessage, Fault> {
    let raw: String = db.query_row("SELECT message FROM conversation_queue WHERE session=?1 AND (?2 IS NULL OR id=?2) AND submission_id IS NULL ORDER BY position LIMIT 1", params![id.0,message], |r|r.get(0)).optional()?
        .ok_or_else(|| Fault::invalid("Queued message not found".into()))?;
    Ok(serde_json::from_str(&raw).map_err(anyhow::Error::from)?)
}

pub(super) fn update(state: &Shared, input: ConversationQueueUpdate) -> Result<Value, Fault> {
    edit(
        state,
        input.session_id,
        input.message_id,
        Some((input.text, input.remove_attachment_ids)),
    )
}

pub(super) fn delete(state: &Shared, input: ConversationQueueDelete) -> Result<Value, Fault> {
    edit(state, input.session_id, input.message_id, None)
}

fn edit(
    state: &Shared,
    id: SessionId,
    message_id: String,
    edit: Option<(String, Vec<AttachmentId>)>,
) -> Result<Value, Fault> {
    let removed = {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        attachments::writable(&tx, &id)?;
        let mut item = find(&tx, &id, Some(&message_id))?;
        let removed: Vec<ConversationAttachment> = match edit {
            Some((text, ids)) => {
                let ids: HashSet<_> = ids.into_iter().map(|id| id.0).collect();
                let (removed, keep): (Vec<_>, _) = item
                    .attachments
                    .into_iter()
                    .partition(|file| ids.contains(&file.id.0));
                if ids.len() != removed.len() {
                    return Err(Fault::invalid(
                        "Only remove attachments from this queued message".into(),
                    ));
                }
                if text.trim().is_empty() && keep.is_empty() {
                    return Err(Fault::invalid(
                        "Enter text or keep at least one attachment".into(),
                    ));
                }
                item.text = conversation::normalize_newlines(&text);
                item.attachments = keep;
                tx.execute(
                    "UPDATE conversation_queue SET message=? WHERE id=?",
                    params![json!(item).to_string(), message_id],
                )?;
                removed
            }
            None => {
                tx.execute("DELETE FROM conversation_queue WHERE id=?", [&message_id])?;
                prune_state(&tx, &id)?;
                item.attachments
            }
        };
        for file in &removed {
            tx.execute(
                "UPDATE conversation_attachments SET status='deleting' WHERE id=? AND queue_id=?",
                params![file.id.0, message_id],
            )?;
        }
        changed(&tx, &id)?;
        tx.commit()?;
        publish(&s)?;
        removed
    };
    cleanup_files(state, id, removed.into_iter().map(|file| file.id).collect());
    Ok(Value::Null)
}

pub(super) fn cleanup_files(state: &Shared, session: SessionId, files: Vec<AttachmentId>) {
    if files.is_empty() {
        return;
    }
    let state = state.clone();
    tokio::task::spawn_local(async move {
        for id in files {
            if let Err(error) = attachments::delete_queue_file(&state, &session, &id).await {
                eprintln!("Queued attachments pending cleanup: {error:#}");
            }
        }
    });
}

pub(super) fn reorder(state: &Shared, input: ConversationQueueReorder) -> Result<Value, Fault> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    attachments::writable(&tx, &input.session_id)?;
    let existing: HashSet<String> = tx
        .prepare("SELECT id FROM conversation_queue WHERE session=?")?
        .query_map([&input.session_id.0], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if existing.len() != input.message_ids.len()
        || existing != input.message_ids.iter().cloned().collect()
    {
        return Err(Fault::invalid(
            "Include every queued message exactly once in the new order".into(),
        ));
    }
    for (position, id) in input.message_ids.iter().enumerate() {
        tx.execute(
            "UPDATE conversation_queue SET position=? WHERE session=? AND id=?",
            params![position, input.session_id.0, id],
        )?;
    }
    changed(&tx, &input.session_id)?;
    tx.commit()?;
    publish(&s)?;
    Ok(Value::Null)
}

fn eligible(db: &Connection, id: &SessionId) -> Result<bool> {
    let session: Session = store::get(db, "session", &id.0)?;
    if !matches!(session.conversation_state, ConversationState::Ready)
        || session.queue_paused
        || session.quota_limit.is_some()
        || !matches!(
            session.manager_state,
            PaneState::Known {
                activity: Activity::Idle | Activity::Done | Activity::Working
            }
        )
        || matches!(session.phase, SessionPhase::Archived)
        || session.manager_terminal.is_none()
    {
        return Ok(false);
    }
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM conversation_queue_state WHERE session=?1 AND armed=1 AND paused=0
        AND NOT EXISTS(SELECT 1 FROM pending_manager_inputs WHERE session=?1)
        AND NOT EXISTS(SELECT 1 FROM conversation_queue WHERE session=?1 AND submission_id IS NOT NULL)
        AND NOT EXISTS(SELECT 1 FROM manager_permission_cards WHERE session=?1 AND answered=0)
        AND NOT EXISTS(SELECT 1 FROM transcript_tools WHERE session=?1 AND kind IN ('question','async_question'))
        AND NOT EXISTS(SELECT 1 FROM manager_launch_prompts WHERE session=?1 AND answered=0)
        AND NOT EXISTS(SELECT 1 FROM manager_signals WHERE session=?1))", [&id.0], |r|r.get(0))?)
}

pub(super) fn claim(
    tx: &Transaction,
    id: &SessionId,
    message: &str,
    automatic: bool,
    submission: &str,
) -> Result<bool> {
    if automatic && !eligible(tx, id)? {
        return Ok(false);
    }
    ensure!(tx.execute("UPDATE conversation_queue SET submission_id=? WHERE session=? AND id=? AND submission_id IS NULL",
        params![submission,id.0,message])? == 1, "Queued message already processed");
    Ok(true)
}

async fn deliver(
    state: &Shared,
    id: SessionId,
    message: Option<&str>,
    automatic: bool,
) -> Result<Value, Fault> {
    let session: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
    if automatic && !eligible(&state.borrow().store.db, &id)? {
        return Ok(Value::Null);
    }
    if manager_starting(&session) {
        return Err(Fault::invalid("Manager has not started".into()));
    }
    let item = find(&state.borrow().store.db, &id, message)?;
    let result = conversation::deliver(
        state,
        session,
        item.text,
        item.attachments,
        item.quote,
        Some((&item.id, automatic)),
    )
    .await;
    if result.is_err() {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        pause(&tx, &id)?;
        tx.commit()?;
        publish(&s)?;
    }
    result
}

pub(super) async fn steer(state: &Shared, input: ConversationQueueSteer) -> Result<Value, Fault> {
    deliver(state, input.session_id, input.message_id.as_deref(), false).await
}

fn resume_queue(tx: &Transaction, id: &SessionId) -> Result<()> {
    let unconfirmed: Option<String> = tx
        .query_row(
            "SELECT m.text FROM manager_input_markers m JOIN conversation_entries e
             ON m.session=e.session AND m.entry=json_extract(e.entry,'$.id')
         WHERE e.position=(SELECT MAX(position) FROM conversation_entries WHERE session=?1 AND json_extract(entry,'$.content.kind')='user')
             AND m.session=?1",
            [&id.0],
            |r| r.get(0),
        )
        .optional()?;
    let rearm = unconfirmed
        .as_deref()
        .is_none_or(conversation::is_control_command);
    if tx.execute(
        "UPDATE conversation_queue_state SET paused=0, armed=1
        WHERE session=?1 AND (paused=1 OR (armed=0 AND ?2))",
        params![id.0, rearm],
    )? > 0
    {
        changed(tx, id)?;
    }
    Ok(())
}

pub(super) async fn resume(state: &Shared, input: ConversationSession) -> Result<Value, Fault> {
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        attachments::writable(&tx, &input.session_id)?;
        resume_queue(&tx, &input.session_id)?;
        tx.commit()?;
        publish(&s)?;
    }
    deliver(state, input.session_id, None, true).await
}

fn candidates(db: &Connection) -> Result<Vec<(SessionId, String)>> {
    Ok(db.prepare("SELECT q.session,json_extract(r.value,'$.managerShortId') FROM conversation_queue_state q JOIN runtime_entities r ON r.id=q.session
        WHERE q.paused=0 AND q.armed=1 AND json_extract(r.value,'$.conversationState.kind')='ready'")?
        .query_map([], |row|Ok((SessionId(row.get(0)?),row.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn start(state: &Shared) {
    let cleanup = state.clone();
    tokio::task::spawn_local(async move {
        loop {
            if let Err(error) = attachments::retry_queue_cleanup(&cleanup).await {
                eprintln!("Failed to read queued attachments for cleanup: {error:#}");
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    let state = state.clone();
    tokio::task::spawn_local(async move {
        let mut changes = state.borrow().changes.subscribe();
        loop {
            let ready = candidates(&state.borrow().store.db);
            match ready {
                Ok(sessions) => {
                    for (id, short) in sessions {
                        let lock = state.borrow().session_operations.for_manager(&short);
                        let state = state.clone();
                        tokio::task::spawn_local(async move {
                            let Ok(_guard) = lock.try_lock() else { return };
                            if let Err(error) = deliver(&state, id, None, true).await {
                                eprintln!("Manager queue delivery failed: {}", error.message);
                            }
                        });
                    }
                }
                Err(error) => eprintln!("Failed to read Manager queue: {error:#}"),
            }
            if let Ok(Err(_)) =
                tokio::time::timeout(Duration::from_secs(2), changes.changed()).await
            {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn startup_queue_resumes_after_failure_unless_interrupted() -> Result<()> {
        for interrupted in [false, true] {
            let dir = tempfile::tempdir()?;
            let state = crate::control::test_state(dir.path())?;
            let id = SessionId("session:q".into());
            let mut session: Session = serde_json::from_value(json!({
                "id":id,"name":"q","managerId":"manager:a","teamId":"team:a","phase":"draft",
                "managerShortId":"q","conversationState":{"kind":"stopped"},"cliSessions":[],
                "managerState":{"kind":"unknown","reason":"startup","lastLines":[]}
            }))?;
            save_session(&state, &mut session, ManagerUpdate::StateChanged)?;
            let input = serde_json::from_value(json!({"sessionId":id,"text":"hold"}))?;
            conversation::send(&state, input)
                .await
                .expect("Default sends must enqueue during Manager startup");
            let steer_input =
                serde_json::from_value(json!({"sessionId":id,"text":"now","mode":"steer"}))?;
            assert!(conversation::send(&state, steer_input).await.is_err());
            let request = ConversationQueueSteer {
                session_id: id.clone(),
                message_id: None,
            };
            assert!(steer(&state, request).await.is_err());
            let stored = || store::get::<Session>(&state.borrow().store.db, "session", &id.0);
            let queued = stored()?;
            assert_eq!(
                queued.queued_messages.len(),
                1,
                "Rejected interruptions during startup must leave queue length unchanged"
            );
            assert!(
                !queued.queue_paused,
                "Rejected interruptions during startup must leave queue running"
            );
            assert!(
                state.borrow().store.db.query_row(
                    "SELECT armed AND NOT paused FROM conversation_queue_state WHERE session=?",
                    [&id.0],
                    |row| row.get::<_, bool>(0)
                )?,
                "Startup queue requires armed=1, paused=0"
            );
            if interrupted {
                conversation::interrupt(
                    &state,
                    ConversationSession {
                        session_id: id.clone(),
                    },
                )
                .await
                .unwrap();
            }
            session.manager_state = PaneState::Known {
                activity: Activity::Blocked {
                    reason: BlockedReason::Error,
                    message: "launch failed".into(),
                    actions: vec![RecoveryAction::Relaunch],
                    quota_exhausted: None,
                },
            };
            save_session(&state, &mut session, ManagerUpdate::Stopped)?;
            assert!(
                stored()?.queue_paused,
                "Startup failure must pause the queue"
            );
            session.manager_terminal = Some(Terminal {
                machine_id: MachineId("machine:a".into()),
                hc_terminal_id: "t".into(),
            });
            session.manager_state = PaneState::Known {
                activity: Activity::Idle,
            };
            session.conversation_state = ConversationState::Ready;
            save_session(&state, &mut session, ManagerUpdate::Launched(None))?;
            assert_eq!(
                eligible(&state.borrow().store.db, &id)?,
                !interrupted,
                "Successful retry must resume startup messages while respecting an explicit user pause"
            );
            assert_eq!(stored()?.queued_messages[0].text, "hold");
        }
        Ok(())
    }

    #[test]
    fn queue_gates_pending_cards_and_preserves_only_unsubmitted_items_after_restart() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let id = SessionId("session:q".into());
        let snapshot = json!({
            "id":id,"name":"q","managerId":"manager:a","teamId":"team:a","phase":"draft",
            "managerShortId":"q","conversationState":{"kind":"ready"},"managerState":{"kind":"known","activity":{"kind":"idle"}},
            "managerTerminal":{"machineId":"machine:a","hcTerminalId":"t"},"cliSessions":[]
        });
        {
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            store::put(&tx, "session", &id.0, &snapshot)?;
            tx.commit()?;
        }
        for text in ["sent", "next"] {
            enqueue(&state, &id, text.into(), vec![], None).unwrap();
        }
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        assert!(eligible(&tx, &id)?);
        for stmt in [
            "INSERT INTO pending_manager_inputs(session,entry) VALUES(?,'{}')",
            "UPDATE conversation_queue SET submission_id='in-flight' WHERE session=?",
            "INSERT INTO manager_permission_cards(session,terminal,osc) VALUES(?,'t',1)",
            "INSERT INTO transcript_tools(session,tool,turn,command,kind) VALUES(?,'call','turn','','async_question')",
            "INSERT INTO manager_launch_prompts(session,kind,text,options) VALUES(?,'question','q','[]')",
        ] {
            tx.execute_batch("SAVEPOINT card")?;
            tx.execute(stmt, [&id.0])?;
            assert!(!eligible(&tx, &id)?);
            assert!(!claim(&tx, &id, "missing", true, "entry")?);
            tx.execute_batch("ROLLBACK TO card; RELEASE card")?;
        }
        let mut blocked = snapshot.clone();
        blocked["quotaLimit"] = json!({"message":"limit"});
        store::put(&tx, "session", &id.0, &blocked)?;
        assert!(store::get::<Session>(&tx, "session", &id.0)?.queue_paused);
        tx.execute(
            "UPDATE conversation_queue_state SET paused=0 WHERE session=?",
            [&id.0],
        )?;
        store::put(&tx, "session", &id.0, &blocked)?;
        assert!(!store::get::<Session>(&tx, "session", &id.0)?.queue_paused);
        blocked["conversationState"] = json!({"kind":"stopped"});
        store::put(&tx, "session", &id.0, &blocked)?;
        assert!(store::get::<Session>(&tx, "session", &id.0)?.queue_paused);
        store::put(&tx, "session", &id.0, &snapshot)?;
        assert!(store::get::<Session>(&tx, "session", &id.0)?.queue_paused);
        let first = find(&tx, &id, None).unwrap();
        assert!(claim(&tx, &id, &first.id, false, "uncertain")?);
        tx.execute(
            "UPDATE conversation_queue_state SET paused=0 WHERE session=?",
            [&id.0],
        )?;
        recover(&tx, None)?;
        let session: Session = store::get(&tx, "session", &id.0)?;
        assert_eq!(session.queued_messages.len(), 1);
        assert_eq!(session.queued_messages[0].text, "next");
        assert!(session.queue_paused);
        let previous = conversation::entry(
            &tx,
            &id,
            "previous",
            troupe_contract::conversation::ConversationContent::User {
                text: "previous CLI".into(),
                attachments: vec![],
                quote: None,
            },
        )?;
        conversation::append(&tx, &previous)?;
        tx.execute(
            "INSERT INTO manager_input_markers(session,entry,turn,text) VALUES(?,?,?,?)",
            params![id.0, previous.id, previous.turn_id, "previous CLI"],
        )?;
        tx.execute(
            "UPDATE conversation_queue_state SET armed=0 WHERE session=?",
            [&id.0],
        )?;
        resume_queue(&tx, &id)?;
        assert!(
            eligible(&tx, &id)?,
            "Explicit resume after restart must rearm the queue even if a previous CLI input was never echoed"
        );
        tx.commit()?;
        Ok(())
    }
}
