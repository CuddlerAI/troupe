use super::*;
use rusqlite::OptionalExtension;

pub(in crate::control::sessions) async fn switch(
    state: &Shared,
    session: &mut Session,
    previous_state: &PaneState,
) -> Result<Option<Value>, Fault> {
    let PaneState::Switching { from, to, cause } = &session.manager_state else {
        return Ok(None);
    };
    let (Some(terminal), Some(current)) = (&session.manager_terminal, session.cli_sessions.last())
    else {
        return Ok(None);
    };
    if session.transfer_progress.is_some()
        || !matches!(
            previous_state,
            PaneState::Known {
                activity: Activity::Idle | Activity::Done
            }
        )
    {
        return Ok(None);
    }

    let target = state.borrow().accepted.profile(&to.0)?;
    if !current.matches_profile(&target.config)
        || !state.borrow().accepted.profile(&from.0).is_ok_and(|old| {
            old.config.cli == target.config.cli && old.config.flags == target.config.flags
        })
        || profile_order::login_required(&state.borrow(), &terminal.machine_id, &target.config.cli)
    {
        return Ok(None);
    }
    let id = session.id.clone();
    let addr = terminal.hc_terminal_id.clone();
    let core = identity(&state.borrow(), &terminal.machine_id)?;
    let (cli, command) = model_command(&target.config)?;
    let lock = state
        .borrow()
        .model_operations
        .for_manager(&format!("{core}/{cli}"));
    let _guard = lock.lock().await;
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    let on = route(&mut peer, &core).await?;
    let model = &target.config.model;
    let saved = read_default(&mut peer, on.as_deref(), cli).await?;
    let record = match peer.call("terminal.get", json!({"terminal":addr})).await {
        Ok(record) if record["state"] != "finished" => record,
        Ok(_) => return Ok(None),
        Err(error) if crate::hc::kind(&error) == Some("not_found") => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let reports = channels::reports(&state.borrow().store.db, &session.manager_short_id)?;
    let latest: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
    let touched: bool = state.borrow().store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM manager_keys WHERE session=? AND touched_ms>unixepoch('subsec')*1000-?)",
        params![id.0, KEYPRESS_GUARD_MS], |r| r.get(0),
    )?;
    if touched
        || !idle_terminal(&reports, &record)
        || matches!(latest.conversation_state, ConversationState::Replying)
        || !latest.queued_messages.is_empty()
    {
        if matches!(cause, SwitchReason::Manual) {
            return Err(Fault::invalid(
                "Manager or its background agents are busy, or the user just typed".into(),
            ));
        }
        return Ok(None);
    }
    let after = reports.last().map_or(0, |r| r.seq);
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        tx.execute(
            "DELETE FROM manager_model_switches WHERE session=? AND hook_after IS NOT NULL",
            [&id.0],
        )?;
        let (_, source_pin) = refresh_manager_switch(&tx, session)?;
        tx.execute("INSERT INTO manager_model_switches(session,machine,cli,terminal,model,saved,target,source_manual_profile) VALUES(?,?,?,?,?,?,?,?)",
            params![id.0,core,cli,addr,model,saved,target.id.0,source_pin.map(|p| p.0)])?;
        put_manager_switch(&tx, session)?;
        tx.commit()?;
        publish(&s)?;
    }
    let console = ModelConsole {
        addr: &addr,
        short: &session.manager_short_id,
        session: session.cli_sessions.last(),
        pane: None,
    };
    let switched = change_model(state, &mut peer, &console, cli, model, after, &command).await;
    restore_default(&mut peer, on.as_deref(), cli, model, saved.as_deref()).await?;
    let verified = match switched {
        Ok(verification) => verification,
        Err(error) => {
            eprintln!(
                "Manager live switch verification failed {}: {error:#}",
                id.0
            );
            let _ = key(&mut peer, &addr, "esc").await;
            let result = manager_handoff_ready(state, id.clone()).await?;
            clear(state, &id)?;
            return Ok(Some(result));
        }
    };
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut latest: Session = store::get(&tx, "session", &id.0)?;
    if matches!(latest.manager_state, PaneState::Switching { .. }) {
        latest.manager_state = previous_state.clone();
    }
    put_session(&tx, &mut latest)?;
    match verified {
        Verification::Confirmed => {
            tx.execute(
                "DELETE FROM manager_model_switches WHERE session=?",
                [&id.0],
            )?;
        }
        Verification::NextHook => {
            tx.execute(
                "UPDATE manager_model_switches SET saved=NULL,hook_after=? WHERE session=?",
                params![after, id.0],
            )?;
        }
    }
    tx.commit()?;
    publish(&s)?;
    Ok(Some(json!(latest)))
}

fn clear(state: &Shared, id: &SessionId) -> Result<()> {
    state.borrow().store.db.execute(
        "DELETE FROM manager_model_switches WHERE session=?",
        [&id.0],
    )?;
    Ok(())
}

pub(super) async fn recover(state: &Shared) -> Result<()> {
    let rows = {
        let s = state.borrow();
        let mut stmt = s
            .store
            .db
            .prepare("SELECT session,machine,cli FROM manager_model_switches")?;
        stmt.query_map([], |r| {
            Ok((
                SessionId(r.get(0)?),
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, core, cli) in rows {
        let lock = state
            .borrow()
            .model_operations
            .for_manager(&format!("{core}/{cli}"));
        let Ok(_guard) = lock.try_lock() else {
            continue;
        };
        if let Err(error) = recover_one(state, &id, &core, &cli).await {
            eprintln!("Restoring Manager model switch {}: {error:#}", id.0);
        }
    }
    Ok(())
}

async fn recover_one(state: &Shared, id: &SessionId, core: &str, cli: &str) -> Result<()> {
    let row = state.borrow().store.db.query_row(
        "SELECT terminal,model,saved,target,hook_after FROM manager_model_switches WHERE session=? AND machine=? AND cli=?",
        params![id.0,core,cli],
        |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,CliProfileId(r.get(3)?),r.get::<_,Option<u64>>(4)?))
    ).optional()?;
    let Some((addr, model, saved, target, after)) = row else {
        return Ok(());
    };
    if saved.is_some() {
        let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
        let on = route(&mut peer, core).await?;
        restore_default(&mut peer, on.as_deref(), cli, &model, saved.as_deref()).await?;
    }
    let Some(session) = store::get_opt::<Session>(&state.borrow().store.db, "session", &id.0)?
    else {
        return clear(state, id);
    };
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&session.manager_short_id.0);
    let Ok(_session_guard) = lock.try_lock() else {
        return Ok(());
    };
    if session
        .manager_terminal
        .as_ref()
        .is_none_or(|t| t.hc_terminal_id != addr)
        || session.current_profile_id.as_ref() != Some(&target)
        || matches!(session.phase, SessionPhase::Archived)
    {
        return clear(state, id);
    }
    if let Some(after) = after {
        let reports = channels::reports(&state.borrow().store.db, &session.manager_short_id)?;
        match confirmed_hook(&reports, session.cli_sessions.last(), after, cli, &model) {
            Ok(false) => return Ok(()),
            Ok(true) => return clear(state, id),
            Err(error) => eprintln!(
                "Manager live switch verification failed {}: {error:#}",
                id.0
            ),
        }
    }
    manager_handoff_ready(state, id.clone())
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    clear(state, id)
}
