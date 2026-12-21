use super::*;
use crate::control::sync_transfer::{WriterCheckout, check_writer, remove_writer, restore_writer};
use crate::prepare::Plan;
use rusqlite::{Connection, OptionalExtension};
use std::path::PathBuf;

struct Checkout {
    repository: PathBuf,
    directory: PathBuf,
    branch: String,
}

impl Checkout {
    fn on<'a>(&'a self, on: Option<&'a str>) -> WriterCheckout<'a> {
        WriterCheckout {
            on,
            repository: &self.repository,
            directory: &self.directory,
            branch: &self.branch,
        }
    }
}

fn checkout(db: &Connection, pane: &PaneId, machine: &MachineId) -> Result<Checkout> {
    db.query_row(
        "SELECT repository,directory,branch FROM pane_machine_checkouts
         WHERE pane=? AND machine=? AND branch IS NOT NULL",
        params![pane.0, machine.0],
        |row| {
            Ok(Checkout {
                repository: row.get::<_, String>(0)?.into(),
                directory: row.get::<_, String>(1)?.into(),
                branch: row.get(2)?,
            })
        },
    )
    .context("Source writing checkout has not been recorded")
}

pub(super) fn in_flight(db: &Connection, id: &PaneId) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM writer_handoffs WHERE pane=?)",
        [&id.0],
        |row| row.get(0),
    )?)
}

pub(super) async fn prepare_switch(state: &Shared, pane: &Pane) -> Result<()> {
    let row = state.borrow().store.db.query_row(
        "SELECT source,destination,receipt,confirmed,source_snapshot FROM writer_handoffs WHERE pane=?",
        [&pane.id.0],
        |row| {
            Ok((
                MachineId(row.get(0)?),
                MachineId(row.get(1)?),
                row.get::<_, String>(2)?,
                row.get::<_, bool>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        },
    ).optional()?;
    let Some((source, destination, receipt, confirmed, snapshot)) = row else {
        return Ok(());
    };
    ensure!(
        !confirmed,
        "Finish cleaning up the source checkout before switching CLI Profile."
    );
    ensure!(
        pane.transfer_progress
            .as_ref()
            .is_some_and(|p| p.pause_reason.is_some()),
        "A writing Role Handoff is in progress."
    );
    let original = checkout(&state.borrow().store.db, &pane.id, &source)?;
    let staged = checkout(&state.borrow().store.db, &pane.id, &destination)?;
    let mut peer = Peer::bounded(Duration::from_secs(60)).await?;
    let source_core = identity(&state.borrow(), &source)?;
    let source_on = required_machine_route(state, &mut peer, &source_core, &source).await?;
    check_writer(&mut peer, &original.on(source_on.as_deref())).await?;
    let core = identity(&state.borrow(), &destination)?;
    let on = required_machine_route(state, &mut peer, &core, &destination).await?;
    if pane.machine_id == destination && pane.terminal.is_some() {
        stop_pane_terminal(state, pane)
            .await
            .map_err(|error| anyhow::anyhow!(error.message))?;
    }
    remove_writer(&mut peer, &staged.on(on.as_deref()), &receipt).await?;
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut current: Pane = store::get(&tx, "pane", &pane.id.0)?;
    if current.machine_id == destination {
        current.machine_id = source;
        current.terminal = None;
        if let Some(snapshot) = snapshot {
            let origin: Pane = serde_json::from_str(&snapshot)?;
            current.current_profile_id = match origin.state {
                PaneState::Switching { from, .. } => Some(from),
                _ => origin.current_profile_id,
            };
            current.current_cli_session = origin.current_cli_session;
        }
        tx.execute("UPDATE pane_launches SET delivery=?,launch_generation=launch_generation+1 WHERE pane=?", params![launch::Delivery::Complete, pane.id.0])?;
        store::put(&tx, "pane", &current.id.0, &current)?;
    }
    forget_checkout(&tx, &current, &destination, &staged)?;
    tx.execute(
        "DELETE FROM writer_handoffs WHERE pane=? AND confirmed=0",
        [&pane.id.0],
    )?;
    tx.commit()?;
    publish(&s)
}

fn forget_checkout(
    tx: &Connection,
    pane: &Pane,
    machine: &MachineId,
    checkout: &Checkout,
) -> Result<()> {
    tx.execute(
        "DELETE FROM pane_machine_checkouts WHERE pane=? AND machine=? AND directory=?",
        params![pane.id.0, machine.0, checkout.directory.to_str()],
    )?;
    let wt: Worktree = store::get(tx, "worktree", &pane.worktree_id.0)?;
    if machine == &wt.primary_machine_id {
        tx.execute(
            "DELETE FROM worktree_resources WHERE worktree=? AND kind='gitWorktree' AND value=?",
            params![wt.id.0, checkout.directory.to_str()],
        )?;
    }
    Ok(())
}

pub(super) fn stage(
    state: &Shared,
    pane: &Pane,
    target: &MachineId,
    profile: &CliProfileId,
    stage: TransferStage,
) -> Result<()> {
    launch::change(state, &pane.id, |current| {
        current.transfer_progress = Some(TransferProgress {
            source_machine_id: pane.machine_id.clone(),
            target_machine_id: target.clone(),
            target_profile_id: Some(profile.clone()),
            stage,
            pause_reason: None,
        });
    })
}

pub(super) fn pause(state: &Shared, id: &PaneId, reason: &str) -> Result<()> {
    launch::change(state, id, |pane| {
        if let Some(progress) = &mut pane.transfer_progress {
            progress.pause_reason = Some(reason.to_owned());
        }
    })
}

pub(super) async fn preflight(
    state: &Shared,
    peer: &mut Peer,
    pane: &Pane,
    target: &MachineId,
    profile: &CliProfileId,
) -> Result<()> {
    stage(state, pane, target, profile, TransferStage::TransferChanges)?;
    let source = checkout(&state.borrow().store.db, &pane.id, &pane.machine_id)?;
    let core = identity(&state.borrow(), &pane.machine_id)?;
    let on = required_machine_route(state, peer, &core, &pane.machine_id).await?;
    check_writer(peer, &source.on(on.as_deref()))
        .await
        .with_context(|| format!("Source working directory {}", source.directory.display()))
}

pub(super) async fn restore(
    state: &Shared,
    peer: &mut Peer,
    pane: &Pane,
    target: &MachineId,
    profile: &CliProfileId,
    plan: &Plan,
) -> Result<PathBuf> {
    let source = checkout(&state.borrow().store.db, &pane.id, &pane.machine_id)?;
    let target_checkout = Checkout {
        repository: plan.repository.clone(),
        directory: plan.agent_worktree(&pane.name),
        branch: plan.branch(&pane.name),
    };
    let existing = state
        .borrow()
        .store
        .db
        .query_row(
            "SELECT source,destination,confirmed FROM writer_handoffs WHERE pane=?",
            [&pane.id.0],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()?;
    if let Some((from, to, confirmed)) = existing {
        ensure!(
            from == pane.machine_id.0 && to == target.0 && !confirmed,
            "Finish the previous Handoff before moving this checkout again"
        );
    }
    stage(state, pane, target, profile, TransferStage::TransferChanges)?;
    let source_core = identity(&state.borrow(), &pane.machine_id)?;
    let source_on = required_machine_route(state, peer, &source_core, &pane.machine_id).await?;
    let target_on = route(peer, &plan.core).await?;
    let receipt = restore_writer(
        peer,
        &source.on(source_on.as_deref()),
        &target_checkout.on(target_on.as_deref()),
        || stage(state, pane, target, profile, TransferStage::VerifyTarget),
    )
    .await
    .with_context(|| format!("Source working directory {}", source.directory.display()))?;
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    tx.execute(
        "INSERT OR IGNORE INTO writer_handoffs(pane,source,destination,receipt,source_snapshot) VALUES(?,?,?,?,?)",
        params![pane.id.0, pane.machine_id.0, target.0, receipt, serde_json::to_string(pane)?],
    )?;
    tx.execute("INSERT INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch,restored)
        VALUES(?,?,?,?,?,?,1) ON CONFLICT(worktree,pane,machine,directory) DO UPDATE SET branch=excluded.branch,restored=1",
        params![pane.worktree_id.0,pane.id.0,target.0,target_checkout.repository.to_str(),target_checkout.directory.to_str(),target_checkout.branch])?;
    if target == &store::get::<Worktree>(&tx, "worktree", &pane.worktree_id.0)?.primary_machine_id {
        tx.execute("INSERT OR IGNORE INTO worktree_resources(worktree,kind,value) VALUES(?,'gitWorktree',?)",
            params![pane.worktree_id.0,target_checkout.directory.to_str()])?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO worktree_resources(worktree,kind,value) VALUES(?,'branch',?)",
        params![pane.worktree_id.0, target_checkout.branch],
    )?;
    tx.commit()?;
    Ok(target_checkout.directory)
}

pub(super) fn acknowledge(tx: &Connection, pane: &mut Pane) -> Result<bool> {
    let changed = tx.execute(
        "UPDATE writer_handoffs SET confirmed=1 WHERE pane=? AND destination=?",
        params![pane.id.0, pane.machine_id.0],
    )? != 0;
    if changed {
        if let Some(progress) = &mut pane.transfer_progress {
            progress.stage = TransferStage::CleanupSource;
        }
    } else {
        pane.transfer_progress = None;
    }
    Ok(changed)
}

pub(super) async fn cleanup(state: &Shared, id: &PaneId) -> Result<()> {
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&format!("source-cleanup:{}", id.0));
    let _guard = lock.lock().await;
    let row = state
        .borrow()
        .store
        .db
        .query_row(
            "SELECT source,receipt FROM writer_handoffs WHERE pane=? AND confirmed=1",
            [&id.0],
            |row| Ok((MachineId(row.get(0)?), row.get::<_, String>(1)?)),
        )
        .optional()?;
    let Some((machine, receipt)) = row else {
        return Ok(());
    };
    let source = checkout(&state.borrow().store.db, id, &machine)?;
    let mut peer = Peer::bounded(Duration::from_secs(60)).await?;
    let core = identity(&state.borrow(), &machine)?;
    let on = required_machine_route(state, &mut peer, &core, &machine).await?;
    remove_writer(&mut peer, &source.on(on.as_deref()), &receipt).await?;
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
    forget_checkout(&tx, &pane, &machine, &source)?;
    tx.execute("DELETE FROM writer_handoffs WHERE pane=?", [&id.0])?;
    pane.transfer_progress = None;
    store::put(&tx, "pane", &id.0, &pane)?;
    tx.commit()?;
    publish(&s)
}

pub(super) fn schedule_cleanup(state: &Shared, id: PaneId) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        if let Err(error) = cleanup(&state, &id).await {
            let _ = pause(
                &state,
                &id,
                &format!("Source checkout cleanup paused: {error:#}"),
            );
        }
    });
}

pub(super) fn recover(state: &Shared) -> Result<()> {
    let interrupted = {
        let s = state.borrow();
        let sql = format!(
            "SELECT p.id FROM runtime_entities p JOIN pane_launches l ON l.pane=p.id
             WHERE p.kind='pane'
             AND json_extract(p.value,'$.machineId')=json_extract(p.value,'$.transferProgress.sourceMachineId')
             AND json_extract(p.value,'$.transferProgress.pauseReason') IS NULL
             AND l.delivery NOT IN {}",
            launch::Delivery::sql_in(launch::Delivery::is_before_first_sent)
        );
        s.store
            .db
            .prepare(&sql)?
            .query_map([], |row| Ok(PaneId(row.get(0)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for id in interrupted {
        pause(
            state,
            &id,
            "The control plane restarted during Handoff. Retry the target CLI Profile.",
        )?;
    }
    let ids = state
        .borrow()
        .store
        .db
        .prepare("SELECT pane FROM writer_handoffs WHERE confirmed=1")?
        .query_map([], |r| Ok(PaneId(r.get(0)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        schedule_cleanup(state, id);
    }
    Ok(())
}
