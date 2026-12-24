use super::*;
use std::collections::HashSet;
use troupe_contract::explorer::ExplorerRootKind;

pub(super) const KIND: &str = "project_terminal";
pub(super) const LABEL: &str = "troupe-project-terminal";
const LIMIT: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) async fn roots(
    state: &Shared,
    input: ProjectTerminalRootsParams,
) -> Result<Value, Fault> {
    let mut resolved = {
        let s = state.borrow();
        let project = s.accepted.project(&input.project_id.0)?;
        explorer::registered_roots(&s, &project, input.session_id.as_ref())?
    };
    explorer::probe_roots(state, &mut resolved).await;
    let roots: Vec<_> = resolved
        .into_iter()
        .filter_map(|root| {
            let entry = root.entry;
            Some(ProjectTerminalRoot {
                id: entry.id,
                kind: match entry.kind {
                    ExplorerRootKind::Project => ProjectTerminalRootKind::Project,
                    ExplorerRootKind::Agent => ProjectTerminalRootKind::Worktree,
                    ExplorerRootKind::Session => return None,
                },
                label: entry.label,
                machine_id: entry.machine_id?,
                path: entry.path,
                branch: entry.branch,
                available: entry.available,
            })
        })
        .collect();
    Ok(json!(ProjectTerminalRoots {
        default_root_id: roots.first().map(|root| root.id.clone()),
        roots,
    }))
}

fn select_root(
    state: &State,
    project_id: &ProjectId,
    session: Option<&SessionId>,
    id: Option<&str>,
) -> Result<explorer::ResolvedRoot, Fault> {
    let project = state.accepted.require_open_project(&project_id.0)?;
    let root = explorer::registered_roots(state, &project, session)?
        .into_iter()
        .find(|r| match id {
            Some(id) => r.entry.id == id,
            None => {
                r.entry.kind == ExplorerRootKind::Project
                    && r.entry.machine_id.as_ref() == Some(&project.config.primary_machine_id)
            }
        })
        .ok_or_else(|| {
            Fault::invalid(
                "Directory not registered for this Project or Session. Select another directory."
                    .into(),
            )
        })?;
    if root.core.is_none() || (root.connection_known && !root.entry.available) {
        return Err(Fault::invalid(
            "Target Machine offline. Reconnect or choose another directory.".into(),
        ));
    }
    Ok(root)
}

fn get(state: &State, id: &ProjectTerminalId) -> Result<ProjectTerminal, Fault> {
    store::get_opt(&state.store.db, KIND, &id.0)?
        .ok_or_else(|| Fault::from((-32004, "Project terminal not found")))
}

pub(super) fn list(db: &rusqlite::Connection, project: &ProjectId) -> Result<Vec<ProjectTerminal>> {
    db.prepare(
        "SELECT value FROM runtime_entities WHERE kind=? AND json_extract(value,'$.projectId')=?",
    )?
    .query_map(params![KIND, project.0], |row| row.get::<_, String>(0))?
    .map(|raw| Ok(serde_json::from_str(&raw?)?))
    .collect()
}

fn shell_name(existing: &[ProjectTerminal], requested: Option<&str>) -> Result<String, Fault> {
    let used = |name: &str| existing.iter().any(|pt| pt.name == name);
    if let Some(name) = requested {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 32 || name.chars().any(char::is_control) {
            return Err(Fault::invalid(
                "Terminal names must contain 1 to 32 characters without control characters".into(),
            ));
        }
        return Ok(name.into());
    }
    Ok((1..)
        .map(|n| format!("shell {n}"))
        .find(|name| !used(name))
        .unwrap())
}

pub(super) async fn create(state: &Shared, input: CreateProjectTerminal) -> Result<Value, Fault> {
    let lock = state
        .borrow()
        .session_operations
        .for_project(&input.project_id);
    let _project_guard = lock.lock().await;
    let shell = {
        let s = state.borrow();
        let root = select_root(
            &s,
            &input.project_id,
            input.session_id.as_ref(),
            input.root_id.as_deref(),
        )?
        .entry;
        let existing = list(&s.store.db, &input.project_id)?;
        if existing.len() >= LIMIT {
            return Err(Fault::invalid(format!(
                "Each Project supports up to {LIMIT} terminals. Close one first."
            )));
        }
        ProjectTerminal {
            id: ProjectTerminalId(format!("pterm:{}", channels::random_id()?)),
            project_id: input.project_id,
            name: shell_name(&existing, input.name.as_deref())?,
            machine_id: root.machine_id.context("Missing target Machine")?,
            cwd: root.path,
            root_id: Some(root.id),
            branch: root.branch,
            terminal: None,
            created_at: crate::board::timestamp(&s.store.db)?,
        }
    };
    launch(state, shell, input.session_id.as_ref()).await
}

pub(super) async fn restart(state: &Shared, input: RestartProjectTerminal) -> Result<Value, Fault> {
    let project = get(&state.borrow(), &input.id)?.project_id;
    let lock = state.borrow().session_operations.for_project(&project);
    let _project_guard = lock.lock().await;
    let mut shell = get(&state.borrow(), &input.id)?;
    let root = select_root(
        &state.borrow(),
        &project,
        input.session_id.as_ref(),
        input.root_id.as_deref().or(shell.root_id.as_deref()),
    )?
    .entry;
    if input.root_id.is_none() && root.kind == ExplorerRootKind::Agent && shell.cwd != root.path {
        return Err(Fault::invalid(
            "Worktree directory changed. Select the directory again.".into(),
        ));
    }
    shell.machine_id = root.machine_id.context("Missing target Machine")?;
    shell.cwd = root.path;
    shell.root_id = Some(root.id);
    shell.branch = root.branch;
    launch(state, shell, input.session_id.as_ref()).await
}

fn verify_target(
    state: &State,
    shell: &ProjectTerminal,
    session: Option<&SessionId>,
    core: &str,
) -> Result<(), Fault> {
    let target = select_root(state, &shell.project_id, session, shell.root_id.as_deref())?;
    if target.core.as_deref() != Some(core)
        || target.entry.path != shell.cwd
        || target.entry.branch != shell.branch
        || target.entry.machine_id.as_ref() != Some(&shell.machine_id)
    {
        return Err(Fault::invalid(
            "Directory or Machine changed. Select again.".into(),
        ));
    }
    Ok(())
}

fn save(state: &mut State, shell: &ProjectTerminal) -> Result<(), Fault> {
    let tx = state.store.db.transaction()?;
    store::put(&tx, KIND, &shell.id.0, shell)?;
    crate::board::commit_and_publish(tx, &state.changes)?;
    Ok(())
}

async fn launch(
    state: &Shared,
    mut shell: ProjectTerminal,
    session: Option<&SessionId>,
) -> Result<Value, Fault> {
    let inventory = state.borrow().inventory_lock.clone();
    let _inventory_guard = inventory.lock().await;
    let core = identity(&state.borrow(), &shell.machine_id)?;
    let mut peer = Peer::bounded(TIMEOUT).await?;
    let MachineRoute::Address(on) = available_route(state, &mut peer, &core).await? else {
        return Err(Fault::invalid(
            "Target Machine offline. Reconnect or choose another directory.".into(),
        ));
    };
    verify_target(&state.borrow(), &shell, session, &core)?;
    let row = peer
        .call(
            "terminal.run",
            json!({
                "cwd":shell.cwd,"on":on,"no_notify":true,
                "labels":{(LABEL):shell.id.0,"troupe-project":shell.project_id.0}
            }),
        )
        .await?;
    let addr = row["address"]
        .as_str()
        .context("hc returned no terminal address")?;
    let previous = shell.terminal.replace(Terminal {
        machine_id: shell.machine_id.clone(),
        hc_terminal_id: addr.to_owned(),
    });
    let saved = {
        let mut s = state.borrow_mut();
        verify_target(&s, &shell, session, &core).and_then(|()| save(&mut s, &shell))
    };
    if let Err(error) = saved {
        if let Err(e) = archive::remove_terminal(&mut peer, addr, true).await {
            eprintln!(
                "Failed to roll back Project terminal {} ({addr}): {e:#}",
                shell.id.0
            );
        }
        return Err(error);
    }
    if let Some(previous) = previous
        && previous.hc_terminal_id != addr
    {
        stop(&mut peer, &shell.id, &previous).await;
    }
    Ok(json!(shell))
}

async fn stop(peer: &mut Peer, id: &ProjectTerminalId, terminal: &Terminal) {
    let addr = &terminal.hc_terminal_id;
    let result = match archive::owned_row(peer, addr, LABEL, &id.0).await {
        Ok(Some(row)) => archive::remove_terminal(peer, addr, row["state"] != "finished").await,
        Ok(None) => return,
        Err(e) => Err(e),
    };
    if let Err(e) = result {
        eprintln!(
            "Failed to clean up Project terminal {} ({addr}): {e:#}",
            id.0
        );
    }
}

pub(super) async fn stop_all(shells: &[ProjectTerminal]) {
    for shell in shells {
        let Some(terminal) = &shell.terminal else {
            continue;
        };
        match Peer::bounded(TIMEOUT).await {
            Ok(mut peer) => stop(&mut peer, &shell.id, terminal).await,
            Err(e) => eprintln!(
                "Cannot connect to hc to clean up Project terminal {} ({}): {e:#}",
                shell.id.0, terminal.hc_terminal_id
            ),
        }
    }
}

pub(super) async fn live_pids(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
) -> Result<HashSet<u32>> {
    let shells = store::list::<ProjectTerminal>(&state.borrow().store.db, KIND)?;
    let mut pids = HashSet::new();
    for shell in shells {
        let Some(terminal) = shell.terminal else {
            continue;
        };
        let addr = &terminal.hc_terminal_id;
        let route = addr.split_once('/').map(|(route, _)| route);
        if route != on
            || identity(&state.borrow(), &terminal.machine_id)
                .as_deref()
                .ok()
                != Some(core)
        {
            continue;
        }
        if let Some(row) = archive::owned_row(peer, addr, LABEL, &shell.id.0).await?
            && row["state"] == "live"
            && let Some(pid) = row["pid"]
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
        {
            pids.insert(pid);
        }
    }
    Ok(pids)
}

pub(super) fn remove(tx: &rusqlite::Transaction, shells: &[ProjectTerminal]) -> Result<()> {
    for shell in shells {
        store::delete(tx, KIND, &shell.id.0)?;
    }
    Ok(())
}

pub(super) async fn close(state: &Shared, id: ProjectTerminalId) -> Result<Value, Fault> {
    let project = get(&state.borrow(), &id)?.project_id;
    let lock = state.borrow().session_operations.for_project(&project);
    let _project_guard = lock.lock().await;
    let shell = get(&state.borrow(), &id)?;
    let inventory = state.borrow().inventory_lock.clone();
    let _inventory_guard = inventory.lock().await;
    stop_all(std::slice::from_ref(&shell)).await;
    let s = &mut *state.borrow_mut();
    let tx = s.store.db.transaction()?;
    store::delete(&tx, KIND, &id.0)?;
    crate::board::commit_and_publish(tx, &s.changes)?;
    Ok(Value::Null)
}
