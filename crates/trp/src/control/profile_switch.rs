use super::*;

pub(super) async fn select(state: &Shared, input: SwitchProfile) -> Result<Value, Fault> {
    match input.target {
        InputTarget::Pane { pane_id } => {
            select_pane(
                state,
                pane_id,
                &input.profile_id,
                input.restart_offline_terminal.as_deref(),
            )
            .await?;
        }
        InputTarget::Manager { session_id } => {
            let mut session: Session =
                store::get(&state.borrow().store.db, "session", &session_id.0)?;
            refuse_while_archiving(state, &session)?;
            let profile = state.borrow().accepted.profile(&input.profile_id.0)?;
            let manager = state.borrow().accepted.manager(&session.manager_id.0)?;
            let project = state.borrow().accepted.project(&manager.project_id.0)?;
            check_manager_target(&state.borrow(), &project, &profile)?;
            check_target(state, &project.config.primary_machine_id, &profile)?;
            if handoff::asking(&state.borrow().store.db, &session_id.0)?
                || matches!(session.manager_state, PaneState::Switching { .. })
            {
                return Err(Fault::invalid("A Manager Handoff is in progress".into()));
            }
            if session.current_profile_id.as_ref() == Some(&profile.id)
                && session.manager_terminal.is_some()
            {
                session.manual_profile_id = Some(profile.id);
                save_session(state, &mut session, ManagerUpdate::StateChanged)?;
            } else {
                switch_manager(
                    state,
                    session,
                    profile.id.clone(),
                    SwitchReason::Manual,
                    Some(profile.id),
                )
                .await?;
            }
        }
    }
    Ok(Value::Null)
}

fn check_manager_target(
    state: &State,
    project: &Project,
    profile: &CliProfile,
) -> Result<(), Fault> {
    if projects::plain_folder(state, project)? {
        let primary = &project.config.primary_machine_id;
        projects::check_plain_target(
            state,
            primary,
            resolve_profile_machine(&profile.config, primary),
        )?;
    }
    Ok(())
}

fn check_target(state: &Shared, primary: &MachineId, profile: &CliProfile) -> Result<(), Fault> {
    let choice = profile_order::select(
        &state.borrow(),
        primary,
        std::slice::from_ref(profile),
        std::slice::from_ref(&profile.id),
        0,
    )?;
    if choice.selected.is_none() {
        return Err(Fault::invalid(choice.skipped.join("; ")));
    }
    Ok(())
}

async fn keep_source_profile(state: &Shared, pane: &Pane) -> Result<(), Fault> {
    let Some(progress) = &pane.transfer_progress else {
        return Ok(());
    };
    if progress.pause_reason.is_none() || progress.source_machine_id != pane.machine_id {
        return Ok(());
    }
    let activity = if matches!(
        &pane.state,
        PaneState::Known {
            activity: Activity::Blocked { reason: BlockedReason::Auth, message, .. }
        } if message == profile_order::SIGN_IN_REQUIRED
    ) {
        let terminal = pane.terminal.as_ref().context("Missing source terminal")?;
        Some(pane_status::source_activity(&pane.id, terminal).await?)
    } else {
        None
    };
    let current: Pane = store::get(&state.borrow().store.db, "pane", &pane.id.0)?;
    refuse_pane_while_archiving(state, &current)?;
    launch::ensure_not_stopping(&state.borrow().store.db, &pane.id)?;
    if current.machine_id != pane.machine_id
        || current.current_profile_id != pane.current_profile_id
        || json!(current.terminal) != json!(pane.terminal)
        || json!(current.transfer_progress) != json!(progress)
        || matches!(
            current.state,
            PaneState::Closed | PaneState::Switching { .. }
        )
        || writer_handoff::in_flight(&state.borrow().store.db, &pane.id)?
    {
        return Err(Fault::invalid(
            "The source Pane changed during profile selection".into(),
        ));
    }
    launch::change(state, &pane.id, |updated| {
        updated.transfer_progress = None;
        if let Some(activity) = activity
            && json!(updated.state) == json!(pane.state)
        {
            updated.state = PaneState::Known { activity };
        }
    })?;
    Ok(())
}

pub(super) fn pin(tx: &rusqlite::Transaction, pane: &mut Pane, profile: &CliProfile) -> Result<()> {
    tx.execute(
        "UPDATE pane_launches SET manual_profile=?,moved_profile=NULL,pending_level=NULL,pending_cause=NULL WHERE pane=?",
        params![json!(profile).to_string(), pane.id.0],
    )?;
    tx.execute("DELETE FROM quota_returns WHERE owner=?", [&pane.id.0])?;
    pane.automatic_model = false;
    Ok(())
}

fn plain_pane_primary(state: &State, wt: &Worktree) -> Result<Option<MachineId>, Fault> {
    let session: Session = store::get(&state.store.db, "session", &wt.session_id.0)?;
    let manager = state.accepted.manager(&session.manager_id.0)?;
    let project = state.accepted.project(&manager.project_id.0)?;
    Ok(projects::plain_folder(state, &project)?.then_some(project.config.primary_machine_id))
}

async fn select_pane(
    state: &Shared,
    id: PaneId,
    target_id: &CliProfileId,
    restart: Option<&str>,
) -> Result<Value, Fault> {
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    let wt = refuse_pane_while_archiving(state, &pane)?;
    launch::ensure_not_stopping(&state.borrow().store.db, &id)?;
    let progress = pane
        .transfer_progress
        .as_ref()
        .filter(|p| p.pause_reason.is_some() && p.target_profile_id.as_ref() == Some(target_id));
    let retry = progress.is_some();
    if pane.role.is_none()
        || matches!(pane.state, PaneState::Closed)
        || (!retry
            && (matches!(pane.state, PaneState::Switching { .. })
                || pane
                    .transfer_progress
                    .as_ref()
                    .is_some_and(|p| p.pause_reason.is_none())))
    {
        return Err(Fault::invalid(
            "This Pane cannot switch CLI Profile right now".into(),
        ));
    }
    let plain_primary = plain_pane_primary(&state.borrow(), &wt)?;
    let primary = plain_primary.as_ref().unwrap_or(&wt.primary_machine_id);
    if let (Some(primary), Some(target)) = (&plain_primary, progress) {
        projects::check_plain_target(&state.borrow(), primary, &target.target_machine_id)?;
    }
    if progress.is_some_and(|p| matches!(p.stage, TransferStage::CleanupSource)) {
        writer_handoff::cleanup(state, &id).await?;
        return Ok(json!(store::get::<Pane>(
            &state.borrow().store.db,
            "pane",
            &id.0
        )?));
    }
    let mut team = panes::working_team(&wt)?;
    let profile = match team.cli_profiles.iter().position(|p| p.id == *target_id) {
        Some(index) => team.cli_profiles.remove(index),
        None => state.borrow().accepted.profile(&target_id.0)?,
    };
    let bound = resolve_profile_machine(&profile.config, primary);
    let machine = if let Some(primary) = &plain_primary {
        projects::check_plain_target(&state.borrow(), primary, bound)?;
        primary.clone()
    } else {
        progress.map_or(bound, |p| &p.target_machine_id).clone()
    };
    let pending_writer = writer_handoff::in_flight(&state.borrow().store.db, &id)?;
    if retry
        && !pending_writer
        && (pane.terminal.is_none()
            || pane.current_profile_id.as_ref() != Some(target_id)
            || launch::needs_relaunch(&pane.state))
        && pane
            .transfer_progress
            .as_ref()
            .is_some_and(|p| p.target_machine_id == pane.machine_id)
    {
        if pane.terminal.is_some() {
            stop_pane_terminal(state, &pane).await?;
        }
        return launch::relaunch(state, id).await;
    }
    check_target(state, primary, &profile)?;
    if let Some(old) = restart
        && (pending_writer
            || pane.machine_id == machine
            || pane
                .terminal
                .as_ref()
                .is_none_or(|t| t.hc_terminal_id != old))
    {
        return Err(Fault::invalid(
            "The offline terminal has changed. Refresh the Pane.".into(),
        ));
    }
    if pending_writer {
        writer_handoff::prepare_switch(state, &pane).await?;
    }
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    let order = hot_switch::role_order(&team, &pane).context("Missing Role order")?;
    let index = order
        .iter()
        .position(|p| p == target_id)
        .unwrap_or(order.len());
    let keep_source = pane.machine_id == machine
        && pane.current_profile_id.as_ref() == Some(target_id)
        && pane.terminal.is_some();
    if pane.machine_id == machine {
        if !keep_source {
            let manual = (!retry || !pane.automatic_model).then_some(&profile);
            return pane_switch_level(state, pane, index, SwitchReason::Manual, manual).await;
        }
        keep_source_profile(state, &pane).await?;
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        let mut updated: Pane = store::get(&tx, "pane", &id.0)?;
        if !retry || !updated.automatic_model {
            pin(&tx, &mut updated, &profile)?;
            store::put(&tx, "pane", &id.0, &updated)?;
            tx.commit()?;
            publish(&s)?;
        }
        return Ok(json!(updated));
    }
    let automatic = pane.automatic_model;
    let previous_pin = if !retry || !automatic {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        let previous = tx.query_row(
            "SELECT manual_profile,moved_profile FROM pane_launches WHERE pane=?",
            [&id.0],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                ))
            },
        )?;
        tx.execute(
            "UPDATE pane_launches SET manual_profile=?,moved_profile=NULL WHERE pane=?",
            params![json!(profile).to_string(), id.0],
        )?;
        let mut updated: Pane = store::get(&tx, "pane", &id.0)?;
        updated.automatic_model = false;
        store::put(&tx, "pane", &id.0, &updated)?;
        tx.commit()?;
        Some(previous)
    } else {
        None
    };
    let result = panes::move_selected(
        state,
        MovePane {
            id: id.clone(),
            machine_id: machine,
        },
        Some(target_id),
        restart,
    )
    .await;
    if let Some((manual, moved)) = previous_pin {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        let mut updated: Pane = store::get(&tx, "pane", &id.0)?;
        let paused = updated.transfer_progress.as_ref().is_some_and(|progress| {
            progress.pause_reason.is_some()
                && progress.target_profile_id.as_ref() == Some(target_id)
        });
        let active = matches!(&updated.state, PaneState::Switching { to, .. } if to == target_id)
            || tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=?1 AND to_profile=?2 AND state IN ('asking','ready','retry'))",
                params![id.0, target_id.0],
                |row| row.get::<_, bool>(0),
            )?;
        if result.is_ok() || paused || active {
            tx.execute(
                "UPDATE pane_launches SET pending_level=NULL,pending_cause=NULL WHERE pane=?",
                [&id.0],
            )?;
            tx.execute("DELETE FROM quota_returns WHERE owner=?", [&id.0])?;
        } else {
            tx.execute(
                "UPDATE pane_launches SET manual_profile=?,moved_profile=? WHERE pane=?",
                params![manual, moved, id.0],
            )?;
            updated.automatic_model = automatic;
            store::put(&tx, "pane", &id.0, &updated)?;
        }
        tx.commit()?;
        publish(&s)?;
    }
    result
}

pub(super) async fn resume_manager(state: &Shared, id: SessionId) -> Result<Value, Fault> {
    let mut session: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
    refuse_while_archiving(state, &session)?;
    if matches!(session.manager_state, PaneState::Switching { .. }) {
        return Err(Fault::invalid("A Manager Handoff is in progress".into()));
    }
    let manager = state.borrow().accepted.manager(&session.manager_id.0)?;
    let project = state.borrow().accepted.project(&manager.project_id.0)?;
    let profiles: Vec<_> = manager
        .config
        .cli_order
        .iter()
        .filter_map(|id| state.borrow().accepted.profile(&id.0).ok())
        .collect();
    let choice = profile_order::select(
        &state.borrow(),
        &project.config.primary_machine_id,
        &profiles,
        &manager.config.cli_order,
        0,
    )?;
    let (_, target) = choice.selected.context("No available CLI Profile")?;
    check_manager_target(&state.borrow(), &project, target)?;
    if session.current_profile_id.as_ref() == Some(&target.id) && session.manager_terminal.is_some()
    {
        session.manual_profile_id = None;
        save_session(state, &mut session, ManagerUpdate::StateChanged)?;
        return Ok(json!(session));
    }
    switch_manager(
        state,
        session,
        target.id.clone(),
        SwitchReason::Manual,
        None,
    )
    .await
}

pub(super) async fn resume_pane(state: &Shared, id: PaneId) -> Result<Value, Fault> {
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    let wt = refuse_pane_while_archiving(state, &pane)?;
    launch::ensure_not_stopping(&state.borrow().store.db, &id)?;
    if matches!(pane.state, PaneState::Closed | PaneState::Switching { .. })
        || pane
            .transfer_progress
            .as_ref()
            .is_some_and(|p| p.pause_reason.is_none())
        || writer_handoff::in_flight(&state.borrow().store.db, &id)?
    {
        return Err(Fault::invalid(
            "This Pane cannot resume automatic selection during a Handoff".into(),
        ));
    }
    let plain_primary = plain_pane_primary(&state.borrow(), &wt)?;
    let primary = plain_primary.as_ref().unwrap_or(&wt.primary_machine_id);
    let team = panes::working_team(&wt)?;
    let order = hot_switch::role_order(&team, &pane).context("Missing Role order")?;
    let choice = profile_order::select(&state.borrow(), primary, &team.cli_profiles, order, 0)?;
    let (index, target) = choice.selected.context("No available CLI Profile")?;
    let bound = resolve_profile_machine(&target.config, primary);
    let (target_machine, same_machine) = if let Some(primary) = &plain_primary {
        projects::check_plain_target(&state.borrow(), primary, bound)?;
        (
            primary,
            projects::on_primary(&state.borrow(), primary, &pane.machine_id)?,
        )
    } else {
        (bound, bound == &pane.machine_id)
    };
    let previous_progress = json!(pane.transfer_progress);
    if !same_machine {
        panes::move_to_profile(
            state,
            MovePane {
                id: id.clone(),
                machine_id: target_machine.clone(),
            },
            &target.id,
        )
        .await?;
    } else if pane.current_profile_id.as_ref() != Some(&target.id) || pane.terminal.is_none() {
        pane_switch_level(state, pane, index, SwitchReason::Manual, None).await?;
    } else {
        keep_source_profile(state, &pane).await?;
    }

    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    tx.execute(
        "UPDATE pane_launches SET manual_profile=NULL,moved_profile=NULL WHERE pane=?",
        [&id.0],
    )?;
    let mut updated: Pane = store::get(&tx, "pane", &id.0)?;
    updated.automatic_model = true;
    if same_machine
        && json!(updated.transfer_progress) == previous_progress
        && updated
            .transfer_progress
            .as_ref()
            .is_some_and(|p| p.pause_reason.is_some())
    {
        updated.transfer_progress = None;
    }
    store::put(&tx, "pane", &id.0, &updated)?;
    tx.commit()?;
    publish(&s)?;
    Ok(json!(updated))
}
