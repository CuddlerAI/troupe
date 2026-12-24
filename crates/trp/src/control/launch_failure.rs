use super::*;

pub(in crate::control) const STOPPING: &str = "Stopping terminal after failed Role launch";
fn remaining_wait(started_ms: i64, now_ms: i64) -> Duration {
    let elapsed = now_ms.saturating_sub(started_ms).max(0) as u64;
    Duration::from_secs(120).saturating_sub(Duration::from_millis(elapsed))
}

pub(in crate::control) fn cleanup_pending(
    db: &rusqlite::Connection,
    pane: &str,
) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM failed_launch_stops s JOIN pane_launches l
         ON l.pane=s.pane AND l.launch_generation=s.generation WHERE l.pane=?)",
        [pane],
        |r| r.get(0),
    )
}

#[derive(Debug)]
pub(super) struct FailedTwice;

impl std::fmt::Display for FailedTwice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Two launches failed at this level. Role CLI unavailable on Machine.")
    }
}

impl std::error::Error for FailedTwice {}

pub(in crate::control::sessions) struct Stop {
    pane: PaneId,
    generation: i64,
    machine: Option<MachineId>,
    started_ms: i64,
    cli_failed_twice: bool,
}

pub(in crate::control::sessions) fn retained_prompt(pane: &Pane) -> bool {
    pane.terminal.is_some()
        && needs_relaunch(&pane.state)
        && matches!(
            &pane.state, PaneState::Known { activity: Activity::Blocked {actions, ..} }
                if actions.iter().any(|action| matches!(action, RecoveryAction::OpenTerminal))
        )
}

pub(super) async fn timeout(
    state: &Shared,
    id: &PaneId,
    generation: i64,
    limit: Duration,
) -> Result<()> {
    let detail = format!("Exceeded overall limit of {} seconds", limit.as_secs());
    let (pane, session_lock) = {
        let s = state.borrow();
        let pane: Pane = store::get(&s.store.db, "pane", &id.0)?;
        let session: Session = store::get(&s.store.db, "session", &pane.session_id.0)?;
        let lock = s
            .session_operations
            .for_manager(&session.manager_short_id.0);
        (pane, lock)
    };
    if let Some(terminal) = &pane.terminal {
        let mut retry = Duration::from_millis(500);
        loop {
            let output = has_unreported_output(&terminal.hc_terminal_id, id, generation).await;
            let _guard = session_lock.lock().await;
            if !current_generation(state, id, generation)? {
                return Ok(());
            }
            let delivery = match output {
                Ok(false) => return begin(state, id, generation, anyhow::anyhow!(detail)),
                Ok(true) => Delivery::Failed,
                Err(_) => Delivery::CheckingScreen,
            };
            {
                let mut s = state.borrow_mut();
                let tx = s.store.db.transaction()?;
                let update = format!(
                    "UPDATE pane_launches SET delivery=?1,launch_error=NULL WHERE pane=?2 AND launch_generation=?3 AND delivery<>?1 AND delivery IN {}",
                    Delivery::sql_in(Delivery::needs_launch_task)
                );
                if tx.execute(&update, params![delivery, id.0, generation])? > 0 {
                    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
                    if delivery == Delivery::Failed {
                        super::super::handoff::finish_role(&tx, &pane, generation, Some(&detail))?;
                    }
                    set_blocked(
                        &tx,
                        &mut pane,
                        format!("Role CLI launch failed: {detail}"),
                        vec![
                            RecoveryAction::OpenTerminal,
                            RecoveryAction::Relaunch,
                            RecoveryAction::NextLevel,
                        ],
                        BlockedNotice::Send,
                    )?;
                    tx.commit()?;
                    publish(&s)?;
                }
            }
            drop(_guard);
            if delivery == Delivery::Failed {
                return Ok(());
            }
            sleep(retry).await;
            retry = (retry * 2).min(Duration::from_secs(10));
        }
    }
    let _guard = session_lock.lock().await;
    begin(state, id, generation, anyhow::anyhow!(detail))
}

async fn has_unreported_output(addr: &str, id: &PaneId, generation: i64) -> Result<bool> {
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    let terminal = match peer.call("terminal.get", json!({"terminal":addr})).await {
        Ok(terminal) => terminal,
        Err(error) if crate::hc::kind(&error) == Some("not_found") => return Ok(false),
        Err(error) => return Err(error),
    };
    if terminal["state"] != "live"
        || terminal["reported"] == true
        || terminal["labels"]["troupe-pane"] != id.0
        || terminal["labels"]["troupe-generation"].as_str()
            != (generation > 0).then(|| generation.to_string()).as_deref()
    {
        return Ok(false);
    }
    let screen = peer
        .call("terminal.read", json!({"terminal":addr,"lines":80}))
        .await?;
    Ok(screen["text"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty()))
}

pub(super) fn begin(
    state: &Shared,
    id: &PaneId,
    generation: i64,
    error: anyhow::Error,
) -> Result<()> {
    if !current_generation(state, id, generation)? {
        return Ok(());
    }
    let message = format!(
        "Role CLI launch failed: {}",
        single_line(&format!("{error:#}"))
    );
    let cli_failed_twice = error.is::<FailedTwice>();
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let update = format!(
        "UPDATE pane_launches SET delivery=?1,launch_error=?2 WHERE pane=?3 AND launch_generation=?4 AND delivery IN {}",
        Delivery::sql_in(Delivery::needs_launch_task)
    );
    if tx.execute(
        &update,
        params![Delivery::Stopping, message, id.0, generation],
    )? == 0
    {
        return Ok(());
    }
    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
    if let Some(progress) = &mut pane.transfer_progress {
        progress.pause_reason = Some(message.clone());
    }
    super::super::handoff::finish_role(&tx, &pane, generation, Some(&message))?;
    if crate::hc::send_finished(&error) {
        super::super::handoff::retry_unfinished_move(&tx, id)?;
        tx.execute(
            "DELETE FROM handoffs WHERE owner=? AND generation=? AND state='ready'",
            params![id.0, generation],
        )?;
    }
    let attempted: bool = tx.query_row(
        "SELECT started_ms>0 FROM pane_launches WHERE pane=?",
        [&id.0],
        |r| r.get(0),
    )?;
    if !attempted {
        finish_failure(&tx, &mut pane, message, BlockedNotice::Send)?;
        tx.commit()?;
        return publish(&s);
    }
    let stop = Stop::record(&tx, id, generation, &pane.machine_id, cli_failed_twice)?;
    set_blocked(
        &tx,
        &mut pane,
        STOPPING.into(),
        vec![],
        BlockedNotice::Suppress,
    )?;
    tx.commit()?;
    publish(&s)?;
    if let Some(stop) = stop {
        stop.schedule(state);
    }
    Ok(())
}

pub(in crate::control) fn recover(state: &Shared) -> Result<()> {
    let s = state.borrow();
    let mut query = s.store.db.prepare(
        "SELECT pane,generation,machine,started_ms,cli_failed_twice FROM failed_launch_stops",
    )?;
    for row in query.query_map([], |r| {
        Ok(Stop {
            pane: PaneId(r.get(0)?),
            generation: r.get(1)?,
            machine: r.get::<_, Option<String>>(2)?.map(MachineId),
            started_ms: r.get(3)?,
            cli_failed_twice: r.get(4)?,
        })
    })? {
        row?.schedule(state);
    }
    Ok(())
}

fn set_blocked(
    tx: &rusqlite::Transaction,
    pane: &mut Pane,
    message: String,
    actions: Vec<RecoveryAction>,
    notice: BlockedNotice,
) -> Result<()> {
    let old_state = json!(pane.state);
    pane.state = PaneState::Known {
        activity: Activity::Blocked {
            reason: BlockedReason::Error,
            message,
            actions,
            quota_exhausted: None,
        },
    };
    write_pane_state(tx, pane, &old_state, notice)
}

pub(in crate::control::sessions) fn interrupted_switch(
    tx: &rusqlite::Transaction,
    pane: &mut Pane,
    message: String,
) -> Result<()> {
    tx.execute(
        "UPDATE pane_launches SET delivery=?1,resume=0,launch_generation=launch_generation+1 WHERE pane=?2",
        params![Delivery::Failed, pane.id.0],
    )?;
    set_blocked(
        tx,
        pane,
        message,
        vec![RecoveryAction::Relaunch],
        BlockedNotice::Send,
    )
}

fn finish_failure(
    tx: &rusqlite::Transaction,
    pane: &mut Pane,
    error: String,
    notice: BlockedNotice,
) -> Result<()> {
    tx.execute(
        "UPDATE pane_launches SET delivery=?1,launch_error=NULL WHERE pane=?2",
        params![Delivery::Failed, pane.id.0],
    )?;
    set_blocked(
        tx,
        pane,
        error,
        vec![RecoveryAction::Relaunch, RecoveryAction::NextLevel],
        notice,
    )
}

impl Stop {
    pub(in crate::control::sessions) fn record(
        tx: &rusqlite::Transaction<'_>,
        pane: &PaneId,
        generation: i64,
        machine: &MachineId,
        cli_failed_twice: bool,
    ) -> Result<Option<Self>> {
        let started_ms = unix_ms();
        let inserted = tx.execute(
            "INSERT INTO failed_launch_stops(pane,generation,machine,started_ms,cli_failed_twice)
             VALUES(?,?,?,?,?) ON CONFLICT(pane,generation) DO NOTHING",
            params![pane.0, generation, machine.0, started_ms, cli_failed_twice],
        )?;
        Ok((inserted == 1).then(|| Self {
            pane: pane.clone(),
            generation,
            machine: Some(machine.clone()),
            started_ms,
            cli_failed_twice,
        }))
    }

    pub(in crate::control::sessions) fn schedule(self, state: &Shared) {
        let state = state.clone();
        tokio::task::spawn_local(async move {
            if let Err(e) = self.run(&state).await {
                eprintln!("Cleaning up failed Role terminal {}: {e:#}", self.pane.0);
            }
        });
    }

    async fn run(&self, state: &Shared) -> Result<()> {
        if let Some(machine) = &self.machine {
            let remaining = remaining_wait(self.started_ms, unix_ms());
            let mut stop = std::pin::pin!(self.wait_for_exit(state, machine));
            if tokio::time::timeout(remaining, &mut stop).await.is_err() {
                self.timed_out(state)?;
                stop.await;
            }
        }
        self.finish(state)
    }

    async fn wait_for_exit(&self, state: &Shared, machine: &MachineId) {
        let mut delay = Duration::from_millis(500);
        let key = (self.pane.0.clone(), self.generation);
        while state.borrow().role_launches.contains(&key) {
            sleep(delay).await;
        }
        loop {
            match stop_attempts(state, &self.pane, machine, self.generation).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(e) => eprintln!("Stopping failed Role terminal {}: {e:#}", self.pane.0),
            }
            sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    }

    fn timed_out(&self, state: &Shared) -> Result<()> {
        if !current_generation(state, &self.pane, self.generation)? {
            return Ok(());
        }
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        let error: Option<String> = tx
            .query_row(
                "UPDATE pane_launches SET delivery=?1 WHERE pane=?2 AND launch_generation=?3
                 AND delivery=?4 RETURNING launch_error",
                params![
                    Delivery::Failed,
                    self.pane.0,
                    self.generation,
                    Delivery::Stopping
                ],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(error) = error {
            let mut pane: Pane = store::get(&tx, "pane", &self.pane.0)?;
            pane.terminal = None;
            set_blocked(
                &tx,
                &mut pane,
                format!(
                    "{error}. Previous terminal still running after two minutes. Retrying in the background."
                ),
                vec![RecoveryAction::Relaunch, RecoveryAction::NextLevel],
                BlockedNotice::Send,
            )?;
            tx.commit()?;
            publish(&s)?;
        }
        Ok(())
    }

    fn finish(&self, state: &Shared) -> Result<()> {
        let query = format!(
            "SELECT delivery,launch_error FROM pane_launches WHERE pane=? AND launch_generation=?
             AND delivery IN {} AND launch_error IS NOT NULL",
            Delivery::sql_in(Delivery::is_stop_cleanup_state)
        );
        let current: Option<(Delivery, String)> = state
            .borrow()
            .store
            .db
            .query_row(&query, params![self.pane.0, self.generation], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        if let Some((delivery, error)) = current
            && current_generation(state, &self.pane, self.generation)?
        {
            let advance = self.cli_failed_twice
                && delivery == Delivery::Stopping
                && self.machine.is_some()
                && match advance_after_failure(state, &self.pane, SwitchReason::LaunchFailed, true)
                {
                    Ok(advance) => advance,
                    Err(e) => {
                        eprintln!(
                            "Switching levels after Role launch failure {}: {e:#}",
                            self.pane.0
                        );
                        false
                    }
                };
            if advance {
                spawn(state, self.pane.clone());
            } else {
                let mut s = state.borrow_mut();
                let tx = s.store.db.transaction()?;
                let mut pane: Pane = store::get(&tx, "pane", &self.pane.0)?;
                let notice = if delivery == Delivery::Stopping {
                    BlockedNotice::Send
                } else {
                    BlockedNotice::Suppress
                };
                finish_failure(&tx, &mut pane, error, notice)?;
                tx.commit()?;
                publish(&s)?;
            }
        }
        state.borrow().store.db.execute(
            "DELETE FROM failed_launch_stops WHERE pane=? AND generation=?",
            params![self.pane.0, self.generation],
        )?;
        Ok(())
    }
}

async fn stop_attempts(
    state: &Shared,
    id: &PaneId,
    machine: &MachineId,
    generation: i64,
) -> Result<bool> {
    if !current_generation(state, id, generation)?
        && state
            .borrow()
            .store
            .machines()?
            .iter()
            .any(|m| m.id == *machine && !matches!(m.connection, Connection::Online))
    {
        return Ok(false);
    }
    let core = identity(&state.borrow(), machine)?;
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    let on = route(&mut peer, &core).await?;
    let inventory = peer
        .call("terminal.list", json!({"labels":{"troupe-pane":id.0}}))
        .await?;
    if let Some(name) = &on {
        ensure!(
            inventory["machines"]
                .as_array()
                .context("Missing Machine inventory")?
                .iter()
                .any(|m| m["id"] == core && m["name"] == *name && m["state"] == "connected"),
            "Machine disconnected: {core}"
        );
    }
    let rows = inventory["terminals"]
        .as_array()
        .context("Missing terminal inventory")?;
    let generation_label = (generation != 0).then(|| generation.to_string());
    let mut stopped = true;
    for row in rows {
        if row["state"] == "finished"
            || row["labels"]["troupe-pane"] != id.0
            || row["labels"]["troupe-generation"].as_str() != generation_label.as_deref()
        {
            continue;
        }
        let addr = row["address"]
            .as_str()
            .context("Missing Role terminal address")?;
        if addr.split_once('/').map(|(machine, _)| machine) != on.as_deref() {
            continue;
        }
        pane_status::record_stop(state, &id.0, addr, false)?;
        peer.call("terminal.kill", json!({"terminal":addr})).await?;
        stopped = false;
    }
    Ok(stopped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restarted_stop_waits_only_until_the_original_two_minute_deadline() {
        let started_ms = 1_000_000;
        assert_eq!(
            remaining_wait(started_ms, started_ms + 119_999),
            Duration::from_millis(1)
        );
        assert_eq!(
            remaining_wait(started_ms, started_ms + 120_000),
            Duration::ZERO
        );
        assert_eq!(
            remaining_wait(started_ms, started_ms + 130_000),
            Duration::ZERO
        );
    }

    #[test]
    fn single_line_flattens_trailing_and_multiline_error_output() {
        assert_eq!(
            single_line("Machine command failed: mkdir: '/x/troupe': File exists\n"),
            "Machine command failed: mkdir: '/x/troupe': File exists"
        );
        assert_eq!(
            single_line("Machine command failed: first line\r\n  second line \n\n"),
            "Machine command failed: first line second line"
        );
        assert_eq!(single_line("  \n\t "), "");
    }
}
