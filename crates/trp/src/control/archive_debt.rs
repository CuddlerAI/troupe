use super::*;
use crate::control::last_output_line;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub(super) enum Action {
    CopyFiles,
    Manager {
        terminal: Terminal,
        session: SessionId,
    },
    Conversation,
    Directory {
        path: String,
        manager_short: ShortId,
    },
    SessionDirectory {
        path: String,
    },
    RemoteWorktree {
        repository: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot: Option<String>,
    },
    SecondaryProject {
        preparation: Box<worktrees::SecondaryPreparation>,
    },
    SecondaryWrite {
        repository: String,
        scope: Value,
    },
    Trust {
        owner: String,
    },
    Pane {
        pane: PaneId,
        address: String,
    },
    Preparation {
        address: String,
    },
    Primary {
        plan: Box<Plan>,
        scope: Value,
        interrupted: bool,
        #[serde(default)]
        prepare_executed: Option<bool>,
        manager_core: String,
        manager_dir: String,
    },
}
impl Action {
    pub(super) fn primary_core(&self) -> &str {
        match self {
            Self::Primary { plan, .. } => &plan.core,
            _ => unreachable!(),
        }
    }
    fn description(&self) -> String {
        match self {
            Self::CopyFiles => "Copy result files".into(),
            Self::Manager { .. } => "Stop Manager and save final screen".into(),
            Self::Conversation => "Read final conversation".into(),
            Self::Directory { .. } => "Check and remove Session directory".into(),
            Self::SessionDirectory { path } => {
                format!("Remove Session directory {path} on target Machine")
            }
            Self::SecondaryProject { .. } => "Run Project cleanup command on target Machine".into(),
            Self::SecondaryWrite { repository, .. } => {
                format!(
                    "Verify and clean working directory and branch on development Machine {repository}"
                )
            }
            Self::Trust { .. } => "Revoke CLI directory trust on target Machine".into(),
            Self::RemoteWorktree { path, .. } => {
                format!("Remove review directory {path} on target Machine")
            }
            Self::Pane { pane, .. } => format!("Save final screen and stop terminal {}", pane.0),
            Self::Preparation { .. } => "Stop setup terminal".into(),
            Self::Primary { .. } => {
                "Verify and clean working directory and branch on primary Machine".into()
            }
        }
    }
}

pub(super) async fn offline(state: &Shared, core: &str) -> Result<bool> {
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    Ok(matches!(
        available_route(state, &mut peer, core).await?,
        MachineRoute::Unavailable
    ))
}

pub(super) async fn defer(
    state: &Shared,
    id: &WorktreeId,
    machine: &MachineId,
    core: &str,
    action: &Action,
) -> Result<bool> {
    let action_name = action.description();
    let queued: bool = state.borrow().store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM archive_debts WHERE worktree=? AND machine=? AND action=?)",
        params![id.0, machine.0, action_name],
        |r| r.get(0),
    )?;
    if queued {
        return Ok(true);
    }
    let disconnected = offline(state, core).await?;
    let waiting_for_previous: bool = state.borrow().store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM archive_debts WHERE worktree=? AND machine=?)",
        params![id.0, machine.0],
        |r| r.get(0),
    )?;
    if !disconnected && !waiting_for_previous {
        return Ok(false);
    }
    state.borrow().store.db.execute(
        "INSERT OR IGNORE INTO archive_debts(worktree,machine,core,action,payload) VALUES(?,?,?,?,?)",
        params![
            id.0,
            machine.0,
            core,
            action_name,
            json!(action).to_string()
        ],
    )?;
    Ok(true)
}

pub(super) fn pending(db: &rusqlite::Connection, id: &WorktreeId) -> Result<Vec<CleanupPending>> {
    Ok(db
        .prepare("SELECT machine,action,reason FROM archive_debts WHERE worktree=? ORDER BY rowid")?
        .query_map([&id.0], |r| {
            Ok(CleanupPending {
                machine_id: MachineId(r.get(0)?),
                description: r.get(1)?,
                reason: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn deferred_panes(
    db: &rusqlite::Connection,
    id: &WorktreeId,
) -> Result<std::collections::HashSet<String>> {
    let mut stmt = db.prepare("SELECT payload FROM archive_debts WHERE worktree=?")?;
    let mut panes = std::collections::HashSet::new();
    for raw in stmt.query_map([&id.0], |r| r.get::<_, String>(0))? {
        if let Ok(Action::Pane { pane, .. }) = serde_json::from_str(&raw?) {
            panes.insert(pane.0);
        }
    }
    Ok(panes)
}

#[derive(Default)]
pub(super) struct CleanOutcome {
    pub leftovers: Vec<Leftover>,
    pub kept: Vec<String>,
}

pub(super) async fn clean_primary(
    state: &Shared,
    id: &WorktreeId,
    machine: &MachineId,
    action: &Action,
    rechecking: bool,
) -> std::result::Result<CleanOutcome, Stop> {
    let Action::Primary {
        plan,
        scope,
        interrupted,
        prepare_executed,
        manager_core,
        manager_dir,
    } = action
    else {
        return stop("Invalid cleanup task");
    };
    let (mut peer, on) = connect(state, &plan.core, machine, Duration::from_secs(120)).await?;
    let mut plan_plain = plan.plain_directory;
    if !plan_plain
        && *interrupted
        && worktrees::probe_plain_directory_on(
            state,
            &mut peer,
            on.as_deref(),
            &plan.core,
            &plan.repository,
            &plan.project_dir,
        )
        .await
    {
        plan_plain = true;
    }
    let mut scope = scope.clone();
    scope["rechecking"] = json!(rechecking);
    if *interrupted && !plan_plain {
        peer.call(
            "machine.exec",
            json!({
                "on":on,"argv":["trp","reconcile-preparation",json!(plan).to_string()],
                "env":{"TROUPE_CONTROL_ID":plan.control_id}
            }),
        )
        .await
        .and_then(exec_output)
        .with_context(|| ArchiveReason("Check interrupted setup".into()))?;
    }
    if *interrupted {
        worktrees::record_resources(state, &mut peer, on.as_deref(), plan, id)
            .await
            .with_context(|| {
                ArchiveReason("Cannot read setup terminal resource inventory".into())
            })?;
    }
    if *interrupted && !plan_plain {
        let dirs = resources(&state.borrow(), id, "gitWorktree")?;
        busy(state, &plan.core, machine, &dirs, Some(&plan.number), &[]).await?;
        scope["worktrees"] = json!(dirs);
        let branches = scope["branches"]
            .as_array_mut()
            .with_context(|| ArchiveReason("Missing branch inventory".into()))?;
        for name in resources(&state.borrow(), id, "branch")? {
            if !branches.iter().any(|b| b["name"] == name) {
                branches.push(json!({"name":name,"pullRequest":"unknown"}));
            }
        }
    }
    let unverified: Vec<Value> = resources(&state.borrow(), id, "unverified")?
        .into_iter()
        .map(|path| json!({"path":path,"reason":"Setup interrupted. Keeping directories and branches because ownership is uncertain."}))
        .collect();
    let resources = resources(&state.borrow(), id, "project")?;
    let mut summary: Vec<String> = Vec::new();
    let mut project_kept = job_value(state, id, "project_cleaned")?;
    let prepare_executed = prepare_executed
        .unwrap_or(!interrupted && plan.command.as_ref().is_some_and(|c| !c.trim().is_empty()))
        || !resources.is_empty()
        || super::resources(&state.borrow(), id, "prepareExecuted")?.contains(&plan.core);
    if project_kept.is_none()
        && prepare_executed
        && (plan
            .cleanup
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty())
            || !resources.is_empty())
    {
        let directory = super::resources(&state.borrow(), id, "prepareDirectory")?
            .into_iter()
            .next();
        let cwd = if let Some(directory) = directory {
            Path::new(&directory).to_owned()
        } else if plan_plain {
            plan.repository.clone()
        } else {
            plan.agents
                .first()
                .map_or(plan.repository.clone(), |a| plan.agent_worktree(a))
        };
        let roots = if plan_plain {
            json!([])
        } else {
            json!([plan.root, plan.repository])
        };
        let input = json!({"command":plan.cleanup,"cwd":cwd,"session":plan.number,"resources":resources,
            "roots":roots});
        let output: Value = serde_json::from_str(
            &on_machine(
                &mut peer,
                on.as_deref(),
                json!(["trp", "archive-project", input.to_string()]),
                "Run Project cleanup command",
            )
            .await?,
        )
        .map_err(anyhow::Error::from)?;
        save_job_value(state, id, "project_cleaned", &output["kept"])?;
        project_kept = Some(output["kept"].clone());
    }

    let removed: Value = if plan_plain {
        json!({"removed":[],"kept":[]})
    } else {
        serde_json::from_str(
            &on_machine(
                &mut peer,
                on.as_deref(),
                json!(["trp", "archive-remove", scope.to_string()]),
                "Remove Git worktree and branch on primary Machine",
            )
            .await?,
        )
        .map_err(anyhow::Error::from)?
    };
    let project_rows = project_kept.unwrap_or_default();
    let kept_rows = removed["kept"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(project_rows.as_array().into_iter().flatten())
        .chain(&unverified);
    let (leftovers, kept_summary) = parse_kept_leftovers(kept_rows, machine, None);
    summary.extend(kept_summary);
    merge_leftovers_draft(state, id, &leftovers, &summary)?;
    if manager_core != &plan.core {
        let dir =
            launch::session_directory(&mut peer, on.as_deref(), plan, manager_core, manager_dir)
                .await?;
        on_machine(
            &mut peer,
            on.as_deref(),
            json!(["rm", "-rf", "--", dir]),
            "Remove Session copy on primary Machine",
        )
        .await?;
    }
    launch::cleanup_trust(state.clone()).await?;
    Ok(CleanOutcome {
        leftovers,
        kept: summary,
    })
}

fn secondary_leftover_prefix(machine: &MachineId, repository: &str) -> String {
    let hash = troupe_contract::openrpc::canonical_json_hash(&json!({
        "machine": machine.0,
        "repository": repository,
    }));
    format!("{}-{}", machine.0, &hash[..8])
}

fn parse_kept_leftovers<'a>(
    rows: impl IntoIterator<Item = &'a Value>,
    machine: &MachineId,
    id_prefix: Option<&str>,
) -> (Vec<Leftover>, Vec<String>) {
    let mut leftovers = Vec::new();
    let mut summary = Vec::new();
    for (index, kept) in rows.into_iter().enumerate() {
        let path = kept["path"].as_str().unwrap_or_default();
        let branch = kept["branch"].as_str();
        summary.push(format!(
            "Kept: {} ({})",
            if kept["canDelete"] == true {
                path
            } else {
                branch.unwrap_or(path)
            },
            kept["reason"].as_str().unwrap_or_default()
        ));
        leftovers.push(Leftover {
            id: kept["id"].as_str().map_or_else(
                || match id_prefix {
                    Some(prefix) => format!("leftover-{prefix}-{index}"),
                    None => format!("leftover-{index}"),
                },
                str::to_owned,
            ),
            head_sha: kept["headSha"].as_str().map(str::to_owned),
            reason: kept["reason"].as_str().map(str::to_owned),
            can_delete: (kept["canDelete"] == true).then_some(true),
            machine_id: machine.clone(),
            path: path.to_owned(),
            branch: branch.map(str::to_owned),
        });
    }
    (leftovers, summary)
}

fn merge_leftover_list(target: &mut Vec<Leftover>, incoming: &[Leftover]) {
    for item in incoming {
        target.retain(|existing| {
            !(existing.machine_id == item.machine_id
                && existing.path == item.path
                && existing.branch == item.branch)
        });
        target.push(item.clone());
    }
}

fn merge_leftovers_draft(
    state: &Shared,
    id: &WorktreeId,
    new_leftovers: &[Leftover],
    new_summary: &[String],
) -> Result<()> {
    let current = draft(state, id)?;
    let mut leftovers: Vec<Leftover> = current
        .get("leftovers")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    merge_leftover_list(&mut leftovers, new_leftovers);
    amend_draft(state, id, "leftovers", json!(leftovers))?;
    let mut kept: Vec<String> = current
        .get("kept")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    for line in new_summary {
        if !kept.contains(line) {
            kept.push(line.clone());
        }
    }
    amend_draft(state, id, "kept", json!(kept))?;
    Ok(())
}

pub(super) async fn clean_secondary_write(
    state: &Shared,
    id: &WorktreeId,
    machine: &MachineId,
    core: &str,
    action: &Action,
    rechecking: bool,
) -> std::result::Result<CleanOutcome, Stop> {
    let Action::SecondaryWrite { repository, scope } = action else {
        return stop("Invalid cleanup task");
    };
    let (mut peer, on) = connect(state, core, machine, Duration::from_secs(120)).await?;
    let mut scope = scope.clone();
    scope["rechecking"] = json!(rechecking);
    let removed: Value = serde_json::from_str(
        &on_machine(
            &mut peer,
            on.as_deref(),
            json!(["trp", "archive-remove", scope.to_string()]),
            "Remove Git worktree and branch on development Machine",
        )
        .await?,
    )
    .map_err(anyhow::Error::from)?;
    let prefix = secondary_leftover_prefix(machine, repository);
    let (leftovers, summary) = parse_kept_leftovers(
        removed["kept"].as_array().into_iter().flatten(),
        machine,
        Some(&prefix),
    );
    merge_leftovers_draft(state, id, &leftovers, &summary)?;
    Ok(CleanOutcome {
        leftovers,
        kept: summary,
    })
}

async fn cleanup_worktree_trust_on(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
    owner: &str,
) -> Result<()> {
    let lock = state.borrow().trust_operations.clone();
    let _guard = lock.lock().await;
    let rows: Vec<(String, Option<String>, bool)> = {
        let s = state.borrow();
        let mut stmt = s.store.db.prepare(
            "WITH trusts AS (
               SELECT machine,path,NULL AS config,owner FROM claude_trust
               UNION ALL SELECT machine,path,config,owner FROM codex_trust)
             SELECT DISTINCT path,config,EXISTS (
                SELECT 1 FROM trusts b WHERE b.machine=a.machine AND b.path=a.path
                  AND b.config IS a.config AND b.owner<>?2)
             FROM trusts a WHERE machine=?1 AND owner=?2",
        )?;
        stmt.query_map(params![core, owner], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (path, config, shared) in rows {
        let delete_row = if shared {
            true
        } else {
            match &config {
                Some(cfg) => {
                    let output =
                        exec(peer, on, json!(["trp", "codex-trust", "remove", cfg, path])).await?;
                    ensure!(
                        last_output_line(&output, "Missing Codex trust revocation result")?.trim()
                            == "removed",
                        "Failed to revoke Codex trust"
                    );
                    true
                }
                None => {
                    let output =
                        exec(peer, on, json!(["trp", "claude-trust", "remove", path])).await?;
                    last_output_line(&output, "Missing Claude trust revocation result")
                        .is_ok_and(|line| line.trim() == "removed")
                }
            }
        };
        if delete_row {
            let s = state.borrow();
            match config {
                Some(cfg) => s.store.db.execute(
                    "DELETE FROM codex_trust WHERE machine=?1 AND path=?2 AND config=?3 AND owner=?4",
                    params![core, path, cfg, owner],
                )?,
                None => s.store.db.execute(
                    "DELETE FROM claude_trust WHERE machine=?1 AND path=?2 AND owner=?3",
                    params![core, path, owner],
                )?,
            };
        }
    }
    Ok(())
}

pub(super) fn start(state: &Shared) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        loop {
            if let Err(e) = retry(&state).await {
                eprintln!("Retrying archive cleanup: {e:#}");
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

async fn retry(state: &Shared) -> Result<()> {
    let tasks = {
        let s = state.borrow();
        let mut q=s.store.db.prepare("SELECT d.rowid,d.worktree,d.machine,d.core,d.payload
            FROM archive_debts d LEFT JOIN runtime_entities w ON w.id=d.worktree
            WHERE (w.id IS NULL OR json_extract(w.value,'$.archiveProgress.status')='completed')
            AND d.next_retry <= unixepoch()
            AND NOT EXISTS (SELECT 1 FROM archive_debts p WHERE p.worktree=d.worktree AND p.machine=d.machine AND p.rowid<d.rowid)
            ORDER BY d.rowid")?;
        q.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                WorktreeId(r.get(1)?),
                MachineId(r.get(2)?),
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (row, id, machine, core, payload) in tasks {
        if let Err(e) = retry_one(state, row, &id, &machine, &core, &payload).await {
            eprintln!("Retrying {}: {e:#}", id.0);
            if let Err(error) = postpone(state, row, &id, &readable(&e)) {
                eprintln!("Recording cleanup failure for {}: {error:#}", id.0);
            }
        }
    }
    Ok(())
}

fn next_retry_delay(previous: i64) -> i64 {
    previous.saturating_mul(2).clamp(2, 300)
}

fn postpone(state: &Shared, row: i64, id: &WorktreeId, reason: &str) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let delay: i64 = tx.query_row(
        "SELECT retry_delay FROM archive_debts WHERE rowid=?",
        [row],
        |r| r.get(0),
    )?;
    let delay = next_retry_delay(delay);
    tx.execute(
        "UPDATE archive_debts SET retry_delay=?,next_retry=unixepoch()+?,reason=? WHERE rowid=?",
        params![delay, delay, reason, row],
    )?;
    let refreshed = update_record(&tx, id, None);
    tx.commit()?;
    publish(&s)?;
    refreshed
}

async fn retry_one(
    state: &Shared,
    row: i64,
    id: &WorktreeId,
    machine: &MachineId,
    core: &str,
    payload: &str,
) -> Result<()> {
    let mut peer = Peer::bounded(Duration::from_secs(30)).await?;
    let MachineRoute::Address(on) = available_route(state, &mut peer, core).await? else {
        return Ok(());
    };
    let action: Action = serde_json::from_str(payload).with_context(|| {
        ArchiveReason("Cannot read cleanup task. See the control plane log for details.".into())
    })?;
    let short:Option<String>=state.borrow().store.db.query_row("SELECT json_extract(s.value,'$.managerShortId') FROM runtime_entities w JOIN runtime_entities s ON s.id=json_extract(w.value,'$.sessionId') WHERE w.id=?",[&id.0],|r|r.get(0)).optional()?;
    let lock = state
        .borrow()
        .session_operations
        .for_manager(short.as_deref().unwrap_or(&id.0));
    let _guard = lock.lock().await;
    let outcome = perform(state, id, machine, &action, &mut peer, on.as_deref(), core)
        .await
        .map_err(|e| anyhow::Error::msg(ArchiveReason(e.reason)))?;
    let draft = draft(state, id).with_context(|| {
        ArchiveReason("Cannot read draft archive. See the control plane log for details.".into())
    })?;
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    tx.execute("DELETE FROM archive_debts WHERE rowid=?", [row])?;
    update_record(&tx, id, Some((&action, &draft, &outcome)))?;
    tx.execute("DELETE FROM archive_jobs WHERE worktree=?1 AND NOT EXISTS(SELECT 1 FROM archive_debts WHERE worktree=?1)",[&id.0])?;
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM runtime_entities WHERE id=?1 UNION ALL SELECT 1 FROM archive_debts WHERE worktree=?1)",[&id.0],|r|r.get::<_,bool>(0))? {
            tx.execute("DELETE FROM worktree_resources WHERE worktree=?", [&id.0])?;
        }
    tx.commit()?;
    publish(&s)?;
    Ok(())
}

fn update_record(
    tx: &rusqlite::Transaction,
    id: &WorktreeId,
    completed: Option<(&Action, &Value, &CleanOutcome)>,
) -> Result<()> {
    let pending = pending(tx, id)?;
    if let Ok(mut wt) = store::get::<Worktree>(tx, "worktree", &id.0) {
        let raw: String = tx.query_row(
            "SELECT record FROM archive_records WHERE session=?",
            [&wt.session_id.0],
            |r| r.get(0),
        )?;
        let mut record: ArchiveRecord = serde_json::from_str(&raw)?;
        record.pending = pending.clone();
        if let Some((action, draft, outcome)) = completed {
            if matches!(action, Action::CopyFiles) {
                record.files = serde_json::from_value(draft["files"].clone())?;
            }
            if matches!(action, Action::Manager { .. }) {
                record.manager_screen = draft["managerScreen"].as_str().map(str::to_owned);
            }
            if matches!(
                action,
                Action::Primary { .. } | Action::SecondaryWrite { .. }
            ) {
                merge_leftover_list(&mut record.leftovers, &outcome.leftovers);
                for line in &outcome.kept {
                    if !record.summary.contains(line) {
                        record.summary.push(line.clone());
                    }
                }
            }
            if let Action::Pane { pane, .. } = action {
                let pane: Pane = store::get(tx, "pane", &pane.0)?;
                if let Some(screen) = pane.last_screen {
                    record.screens.retain(|s| s.pane_id != pane.id);
                    record.screens.push(ArchivedScreen {
                        pane_id: pane.id,
                        screen,
                    });
                }
            }
            if matches!(action, Action::Preparation { .. }) {
                wt.prepare_terminal = None;
            }
        }
        save_record(tx, record)?;
        wt.archive_progress = ArchiveProgress::Completed { pending };
        store::put(tx, "worktree", &id.0, &wt)?;
    }
    Ok(())
}

async fn perform(
    state: &Shared,
    id: &WorktreeId,
    machine: &MachineId,
    action: &Action,
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
) -> std::result::Result<CleanOutcome, Stop> {
    if let Action::Directory { path, .. }
    | Action::SessionDirectory { path }
    | Action::RemoteWorktree { path, .. } = action
    {
        let session: Option<String> = state
            .borrow()
            .store
            .db
            .query_row(
                "SELECT session FROM archive_jobs WHERE worktree=?",
                [&id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(anyhow::Error::from)?;
        let number = session.as_deref().and_then(|s| s.strip_prefix("session:"));
        busy(
            state,
            core,
            machine,
            std::slice::from_ref(path),
            number,
            &[],
        )
        .await?;
    }
    match action {
        Action::CopyFiles | Action::Conversation
            if store::get::<Worktree>(&state.borrow().store.db, "worktree", &id.0).is_ok() =>
        {
            match action {
                Action::CopyFiles => copy_files(state, id).await?,
                _ => read_conversation(state, id).await?,
            }
            Ok(CleanOutcome::default())
        }
        Action::CopyFiles | Action::Conversation => Ok(CleanOutcome::default()),
        Action::Directory {
            path,
            manager_short,
        } => {
            on_machine(
                peer,
                on,
                json!(["rm", "-rf", "--", path]),
                "Remove Session directory",
            )
            .await?;
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
            channels::remove(&tx, manager_short)?;
            tx.commit().map_err(anyhow::Error::from)?;
            Ok(CleanOutcome::default())
        }
        Action::SessionDirectory { path } => {
            on_machine(
                peer,
                on,
                json!(["rm", "-rf", "--", path]),
                "Remove Session directory on target Machine",
            )
            .await?;
            Ok(CleanOutcome::default())
        }
        Action::SecondaryProject { preparation } => {
            let plan = &preparation.plan;
            let journal = worktrees::read_resources(peer, on, plan)
                .await
                .with_context(|| {
                    ArchiveReason("Cannot read setup terminal resource inventory".into())
                })?;
            if !journal.iter().any(|entry| entry.kind == "prepareExecuted") {
                return Ok(CleanOutcome::default());
            }
            let resources: Vec<String> = journal
                .into_iter()
                .filter(|r| r.kind == "project")
                .map(|r| r.value)
                .collect();
            let input = json!({"command":plan.cleanup,"cwd":preparation.command_directory,
                "session":plan.number,"resources":resources,"roots":[preparation.command_directory]});
            on_machine(
                peer,
                on,
                json!(["trp", "archive-project", input.to_string()]),
                "Run Project cleanup command on secondary Machine",
            )
            .await?;
            state.borrow().store.db.execute("INSERT OR IGNORE INTO worktree_resources(worktree,kind,value) VALUES(?,'secondaryProjectCleaned',?)",
                params![id.0,machine.0]).map_err(anyhow::Error::from)?;
            Ok(CleanOutcome::default())
        }
        Action::RemoteWorktree {
            repository,
            path,
            snapshot,
        } => {
            on_machine(
                peer,
                on,
                json!([
                    "trp",
                    "repository-sync",
                    "snapshot",
                    "remove",
                    repository,
                    path,
                    id.0,
                    snapshot.as_deref().unwrap_or("")
                ]),
                "Clean review directory on target Machine",
            )
            .await?;
            Ok(CleanOutcome::default())
        }
        Action::SecondaryWrite { scope, .. } => {
            let dirs: Vec<String> =
                serde_json::from_value(scope["worktrees"].clone()).map_err(anyhow::Error::from)?;
            let session: Option<String> = state
                .borrow()
                .store
                .db
                .query_row(
                    "SELECT session FROM archive_jobs WHERE worktree=?",
                    [&id.0],
                    |r| r.get(0),
                )
                .optional()
                .map_err(anyhow::Error::from)?;
            let number = session.as_deref().and_then(|s| s.strip_prefix("session:"));
            busy(state, core, machine, &dirs, number, &[]).await?;
            clean_secondary_write(state, id, machine, core, action, true).await
        }
        Action::Trust { owner } => {
            cleanup_worktree_trust_on(state, peer, on, core, owner)
                .await
                .with_context(|| {
                    ArchiveReason("Could not revoke Worktree trust. Retry cleanup.".into())
                })?;
            Ok(CleanOutcome::default())
        }
        Action::Primary {
            plan,
            scope,
            manager_core,
            manager_dir,
            ..
        } => {
            let mut dirs: Vec<String> =
                serde_json::from_value(scope["worktrees"].clone()).map_err(anyhow::Error::from)?;
            if &plan.core != manager_core {
                dirs.push(
                    launch::session_directory(peer, on, plan, manager_core, manager_dir)
                        .await?
                        .display()
                        .to_string(),
                );
            }
            busy(state, &plan.core, machine, &dirs, Some(&plan.number), &[]).await?;
            clean_primary(state, id, machine, action, true).await
        }
        _ => {
            super::stop_terminal_action(state, id, machine, action, peer, on).await?;
            Ok(CleanOutcome::default())
        }
    }
}

pub(super) async fn clean_remote(
    state: &Shared,
    id: &WorktreeId,
    machine: &MachineId,
    core: &str,
    action: &Action,
) -> Step {
    if defer(state, id, machine, core, action).await? {
        return Ok(());
    }
    let (mut peer, on) = connect(state, core, machine, Duration::from_secs(30)).await?;
    perform(state, id, machine, action, &mut peer, on.as_deref(), core).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delay_grows_and_caps_at_five_minutes() {
        assert_eq!(next_retry_delay(0), 2);
        assert_eq!(next_retry_delay(2), 4);
        assert_eq!(next_retry_delay(150), 300);
        assert_eq!(next_retry_delay(300), 300);
    }

    #[test]
    fn replaying_another_machine_debt_does_not_revive_deleted_leftover() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let wt_id = WorktreeId("wt:replay".into());
        let session_id = SessionId("session:replay".into());
        let wt: Worktree = serde_json::from_value(json!({
            "id": wt_id,
            "sessionId": session_id,
            "name": "replay",
            "primaryMachineId": "machine:a",
            "frozenTeam": {"team":{"id":"team:1","config":{"name":"t","roles":[]}},"roles":[],"cliProfiles":[]},
            "addedRoles": [],
            "activity": {"kind": "idle"},
            "deliveryBranches": [],
            "archiveProgress": {"status": "completed", "pending": []}
        }))?;
        let deleted_leftover = Leftover {
            id: "leftover-deleted".into(),
            machine_id: MachineId("machine:a".into()),
            path: "/work/a/rd".into(),
            branch: Some("troupe/rd/a".into()),
            head_sha: Some("1111111".into()),
            reason: Some("Uncommitted changes".into()),
            can_delete: Some(true),
        };
        let new_leftover = Leftover {
            id: "leftover-b".into(),
            machine_id: MachineId("machine:b".into()),
            path: "/work/b/rd".into(),
            branch: Some("troupe/rd/b".into()),
            head_sha: Some("2222222".into()),
            reason: Some("Uncommitted changes".into()),
            can_delete: Some(true),
        };
        let stale_draft = json!({
            "leftovers": [deleted_leftover, new_leftover],
            "kept": ["Kept: /work/a/rd (Uncommitted changes)", "Kept: /work/b/rd (Uncommitted changes)"]
        });
        let record = ArchiveRecord {
            outcome_verification: None,
            integration_branch: None,
            delivery_prs: None,
            reviews: None,
            session_id: session_id.clone(),
            archived_at: None,
            board_summary: None,
            outcome: ArchiveOutcome::Abandoned,
            files: vec![],
            prs: vec![],
            leftovers: vec![],
            pending: vec![],
            screens: vec![],
            manager_screen: None,
            summary: vec![],
        };
        let session: Session = serde_json::from_value(json!({
            "id": session_id,
            "managerId": "manager:1",
            "name": "replay",
            "phase": "archived",
            "teamId": "team:1",
            "worktreeId": wt_id,
            "managerShortId": "mreplay1",
            "managerTerminal": null,
            "conversationState": {"kind": "ready"},
            "managerState": {"kind": "closed"},
            "currentProfileId": null,
            "cliSessions": []
        }))?;
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        store::put(&tx, "session", &session_id.0, &session)?;
        store::put(&tx, "worktree", &wt_id.0, &wt)?;
        save_record(&tx, record)?;
        let mut frozen = freeze_board(&tx, &session_id, vec![])?;
        frozen.archived_at = "2025-06-01T07:00:00Z".into();
        tx.execute(
            "UPDATE archive_records SET record=json_set(record,'$.boardSummary',json(?)) WHERE session=?",
            params![serde_json::to_string(&frozen)?, session_id.0],
        )?;
        let action = Action::SecondaryWrite {
            repository: "/repo/b".into(),
            scope: json!({}),
        };
        let outcome = CleanOutcome {
            leftovers: vec![new_leftover.clone()],
            kept: vec!["Kept: /work/b/rd (Uncommitted changes)".into()],
        };
        update_record(&tx, &wt_id, Some((&action, &stale_draft, &outcome)))?;
        tx.commit()?;
        let stored_raw: String = s.store.db.query_row(
            "SELECT record FROM archive_records WHERE session=?",
            [&session_id.0],
            |r| r.get(0),
        )?;
        let stored: ArchiveRecord = serde_json::from_str(&stored_raw)?;
        assert_eq!(json!(stored)["archivedAt"], frozen.archived_at);
        let event: String = s.store.db.query_row(
            "SELECT event FROM events WHERE json_extract(event,'$.change.entity.resource')='archive'
             ORDER BY sequence DESC LIMIT 1", [], |r| r.get(0),
        )?;
        let published = &serde_json::from_str::<Value>(&event)?["change"]["entity"]["value"];
        assert_eq!(published["archivedAt"], frozen.archived_at);
        assert!(published.get("boardSummary").is_none());
        assert_eq!(stored.leftovers.len(), 1);
        assert_eq!(stored.leftovers[0].id, "leftover-b");
        assert!(
            stored
                .leftovers
                .iter()
                .all(|item| item.id != "leftover-deleted")
        );
        Ok(())
    }

    #[test]
    fn same_machine_multiple_repositories_preserve_all_leftovers_with_unique_ids() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let wt_id = WorktreeId("wt:multi-repo".into());
        state.borrow().store.db.execute(
            "INSERT INTO archive_jobs(worktree,session,record) VALUES(?,'session:m','{}')",
            [&wt_id.0],
        )?;
        let machine = MachineId("machine:shared".into());
        let prefix_a = secondary_leftover_prefix(&machine, "/repos/alpha");
        let prefix_b = secondary_leftover_prefix(&machine, "/repos/beta");
        let row_a = json!({"path": "/wt/alpha/rd", "branch": "troupe/rd/alpha", "reason": "dirty", "canDelete": true});
        let row_b = json!({"path": "/wt/beta/rd", "branch": "troupe/rd/beta", "reason": "dirty", "canDelete": true});
        let (leftovers_a, summary_a) = parse_kept_leftovers([&row_a], &machine, Some(&prefix_a));
        let (leftovers_b, summary_b) = parse_kept_leftovers([&row_b], &machine, Some(&prefix_b));
        merge_leftovers_draft(&state, &wt_id, &leftovers_a, &summary_a)?;
        merge_leftovers_draft(&state, &wt_id, &leftovers_b, &summary_b)?;
        let stored = draft(&state, &wt_id)?;
        let merged: Vec<Leftover> = serde_json::from_value(stored["leftovers"].clone())?;
        assert_eq!(merged.len(), 2);
        assert_ne!(merged[0].id, merged[1].id);
        assert!(merged.iter().any(|item| item.path == "/wt/alpha/rd"));
        assert!(merged.iter().any(|item| item.path == "/wt/beta/rd"));
        Ok(())
    }
}
