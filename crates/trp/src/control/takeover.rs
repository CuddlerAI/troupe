use super::*;
use crate::prepare::Plan;
use rusqlite::OptionalExtension;
use std::path::Path;

pub(super) struct Reopened {
    core: String,
    undo: Value,
}

impl Reopened {
    pub(super) async fn rollback(self) -> Result<()> {
        let mut peer = Peer::bounded(Duration::from_secs(30)).await?;
        let on = route(&mut peer, &self.core).await?;
        repository_sync::command(&mut peer, on.as_deref(), self.undo).await?;
        Ok(())
    }
}

pub(super) async fn reopen(
    peer: &mut Peer,
    on: Option<&str>,
    plan: &Plan,
    pane: &Pane,
    baseline: &str,
    generation: i64,
) -> Result<Option<Reopened>> {
    let owner = format!("{}:{}:{generation}", plan.control_id, pane.id.0);
    let directory = plan.agent_worktree(&pane.name);
    let branch = plan.branch(&pane.name);
    let receipt = repository_sync::command(
        peer,
        on,
        json!([
            "reopen",
            plan.repository,
            directory,
            branch,
            baseline,
            owner
        ]),
    )
    .await?;
    Ok((!receipt.is_empty()).then(|| Reopened {
        core: plan.core.clone(),
        undo: json!([
            "undo-reopen",
            plan.repository,
            directory,
            branch,
            owner,
            receipt
        ]),
    }))
}

pub(super) fn transfer(
    tx: &rusqlite::Transaction,
    id: &str,
    pane: &Pane,
    target: &MachineId,
    plan: &Plan,
) -> Result<()> {
    let source: String = tx.query_row(
        "DELETE FROM pane_machine_checkouts WHERE pane=? AND machine=? AND branch IS NOT NULL
        RETURNING json_object('repository',repository,'directory',directory,'branch',branch)",
        params![pane.id.0, pane.machine_id.0],
        |row| row.get(0),
    )?;
    tx.execute(
        "UPDATE offline_takeovers SET worktree=?,checkout=? WHERE id=?",
        params![pane.worktree_id.0, source, id],
    )?;
    let wt: Worktree = store::get(tx, "worktree", &pane.worktree_id.0)?;
    let directory = plan.agent_worktree(&pane.name);
    tx.execute("INSERT INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch,restored)
        VALUES(?,?,?,?,?,?,1)",params![wt.id.0,pane.id.0,target.0,plan.repository.to_str(),directory.to_str(),plan.branch(&pane.name)])?;
    if pane.machine_id == wt.primary_machine_id {
        tx.execute("DELETE FROM worktree_resources WHERE worktree=? AND kind='gitWorktree' AND value=json_extract(?,'$.directory')",params![wt.id.0,source])?;
    }
    if target == &wt.primary_machine_id {
        tx.execute("INSERT OR IGNORE INTO worktree_resources(worktree,kind,value) VALUES(?,'gitWorktree',?)",params![wt.id.0,directory.to_str()])?;
    }
    Ok(())
}

pub(super) fn record(tx: &rusqlite::Transaction, owner: &str, old: &Terminal) -> Result<String> {
    let id = channels::random_id()?;
    pane_status::record_stop_in(tx, owner, &old.hc_terminal_id, false)?;
    tx.execute(
        "INSERT INTO offline_takeovers(id,owner,machine,terminal) VALUES(?,?,?,?)",
        params![id, owner, old.machine_id.0, old.hc_terminal_id],
    )?;
    Ok(id)
}

pub(super) fn start(state: &Shared) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        loop {
            if let Err(error) = retry(&state).await {
                eprintln!("Recover offline takeovers: {error:#}");
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
}

async fn retry(state: &Shared) -> Result<()> {
    let tasks = {
        let s = state.borrow();
        let mut query = s.store.db.prepare(
            "SELECT id,owner,machine,terminal FROM offline_takeovers WHERE leftover IS NULL",
        )?;
        query
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    MachineId(row.get(2)?),
                    row.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, owner, machine, terminal) in tasks {
        if let Err(error) = stop(state, &id, &owner, &machine, &terminal).await {
            eprintln!("Recover {owner}: {error:#}");
        }
    }
    Ok(())
}

async fn stop(
    state: &Shared,
    id: &str,
    owner: &str,
    machine: &MachineId,
    terminal: &str,
) -> Result<()> {
    let core = identity(&state.borrow(), machine)?;
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    let MachineRoute::Address(on) = lookup_route(&mut peer, &core, true).await? else {
        return Ok(());
    };
    let local = terminal.rsplit('/').next().unwrap_or(terminal);
    let address = on
        .as_ref()
        .map_or_else(|| local.to_owned(), |name| format!("{name}/{local}"));
    match peer.call("terminal.get", json!({"terminal":address})).await {
        Ok(t) if t["state"] != "finished" => {
            ensure!(
                t["labels"]["troupe-session"] == owner || t["labels"]["troupe-pane"] == owner,
                "Terminal owner changed"
            );
            peer.call("terminal.kill", json!({"terminal":address}))
                .await?;
            return Ok(());
        }
        Ok(_) => {}
        Err(error) if crate::hc::kind(&error) == Some("not_found") => {}
        Err(error) => return Err(error),
    }
    let checkout: Option<String> = state.borrow().store.db.query_row(
        "SELECT checkout FROM offline_takeovers WHERE id=? AND EXISTS
            (SELECT 1 FROM runtime_entities WHERE kind='worktree' AND id=offline_takeovers.worktree)",
        [id],
        |row| row.get(0),
    ).optional()?.flatten();
    let Some(checkout) = checkout else {
        state
            .borrow()
            .store
            .db
            .execute("DELETE FROM offline_takeovers WHERE id=?", [id])?;
        return Ok(());
    };
    let old: Value = serde_json::from_str(&checkout)?;
    let output = exec(
        &mut peer,
        on.as_deref(),
        json!([
            "trp",
            "retain-checkout",
            old["repository"],
            old["directory"],
            old["branch"],
            id
        ]),
    )
    .await?;
    let mut row: Value = serde_json::from_str(&output)?;
    if row.is_null() {
        state
            .borrow()
            .store
            .db
            .execute("DELETE FROM offline_takeovers WHERE id=?", [id])?;
        return Ok(());
    }
    row["machineId"] = json!(machine);
    let item: Leftover = serde_json::from_value(row)?;
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let Some(worktree): Option<String> = tx
        .query_row(
            "UPDATE offline_takeovers SET leftover=? WHERE id=? RETURNING worktree",
            params![item.id, id],
            |row| row.get(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    let Some(mut wt) = store::get_opt::<Worktree>(&tx, "worktree", &worktree)? else {
        tx.execute("DELETE FROM offline_takeovers WHERE id=?", [id])?;
        tx.commit()?;
        return Ok(());
    };
    wt.wake_leftovers.push(item);
    store::put(&tx, "worktree", &worktree, &wt)?;
    tx.commit()?;
    publish(&s)?;
    Ok(())
}

pub(super) fn scope(repo: &str, item: &Leftover) -> Value {
    let branches: Vec<_> = item
        .branch
        .iter()
        .map(|name| json!({"name":name,"pullRequest":"unknown"}))
        .collect();
    json!({"repository":repo,"root":Path::new(&item.path).parent(),"integration":"",
        "worktrees":[item.path],"branches":branches})
}

pub(super) async fn discard(state: &Shared, input: DeleteLeftover) -> Result<Value, Fault> {
    let session: Session = store::get(&state.borrow().store.db, "session", &input.session_id.0)?;
    let wt_id = session.worktree_id.context("Missing Worktree")?;
    let lock = state.borrow().session_operations.for_manager(&wt_id.0);
    let _guard = lock.lock().await;
    let session: Session = store::get(&state.borrow().store.db, "session", &input.session_id.0)?;
    if matches!(session.phase, SessionPhase::Archived) {
        return Err(Fault::invalid(
            "Use the archive to delete this leftover.".into(),
        ));
    }
    refuse_while_archiving(state, &session)?;
    let mut wt: Worktree = store::get(&state.borrow().store.db, "worktree", &wt_id.0)?;
    let item = wt
        .wake_leftovers
        .iter()
        .find(|r| r.id == input.leftover_id && r.can_delete == Some(true))
        .context("Unknown leftover")?;
    let repo: String = state.borrow().store.db.query_row(
        "SELECT json_extract(checkout,'$.repository') FROM offline_takeovers WHERE worktree=? AND leftover=?",
        params![wt_id.0,item.id],|r|r.get(0)).map_err(anyhow::Error::from)?;
    let core = identity(&state.borrow(), &item.machine_id)?;
    let mut peer = Peer::bounded(Duration::from_secs(30)).await?;
    let MachineRoute::Address(on) = available_route(state, &mut peer, &core).await? else {
        return Err(Fault::invalid("Leftover Machine is offline".into()));
    };
    let mut argv = vec![
        "trp".into(),
        "archive-discard".into(),
        scope(&repo, item).to_string(),
        item.path.clone(),
        item.id.clone(),
        item.head_sha.clone().context("Missing leftover HEAD")?,
    ];
    argv.extend(item.branch.clone());
    let result = exec(&mut peer, on.as_deref(), json!(argv)).await?;
    if result.trim() == "headChanged" {
        return Err(Fault::invalid(
            "Leftover HEAD changed. Review the directory.".into(),
        ));
    }
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    wt = store::get(&tx, "worktree", &wt_id.0)?;
    wt.wake_leftovers.retain(|r| r.id != input.leftover_id);
    store::put(&tx, "worktree", &wt_id.0, &wt)?;
    tx.execute(
        "DELETE FROM offline_takeovers WHERE worktree=? AND leftover=?",
        params![wt_id.0, input.leftover_id],
    )?;
    tx.commit()?;
    publish(&s)?;
    Ok(Value::Null)
}
