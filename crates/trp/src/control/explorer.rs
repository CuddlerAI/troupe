use super::*;
use crate::{
    explorer::{MachineError, MachineErrorKind, Operation, Request},
    prepare::Plan,
};
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use troupe_contract::explorer::*;

const TIMEOUT: Duration = Duration::from_secs(5);
const PROJECT_ROOT_ID: &str = "project";

pub(super) struct ResolvedRoot {
    pub(super) entry: ExplorerRoot,
    pub(super) core: Option<String>,
    pub(super) connection_known: bool,
}

fn active_agents(state: &State, worktree: &WorktreeId) -> Result<HashSet<String>> {
    let mut stmt = state.store.db.prepare(
        "SELECT json_extract(value,'$.role.agent') FROM runtime_entities WHERE kind='pane'
         AND json_extract(value,'$.worktreeId')=? AND json_extract(value,'$.role.agent') IS NOT NULL
         AND json_extract(value,'$.state.kind') != 'closed'",
    )?;
    Ok(stmt
        .query_map([&worktree.0], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

struct MachineStatus {
    machine_id: Option<MachineId>,
    core: Option<String>,
    available: bool,
    connection_known: bool,
}

fn machine_status(
    db: &rusqlite::Connection,
    machines: &[Machine],
    machine_id: Option<MachineId>,
    core: Option<String>,
) -> Result<MachineStatus> {
    let core = match core {
        Some(core) if !core.is_empty() => Some(core),
        _ => match &machine_id {
            Some(id) => crate::db::machine_core(db, id)?,
            None => None,
        },
    };
    let machine = machines
        .iter()
        .find(|m| Some(&m.id) == machine_id.as_ref())
        .or_else(|| {
            machines
                .iter()
                .find(|m| core.is_some() && m.hc_machine_id == core)
        });
    let available =
        core.is_some() && machine.is_some_and(|m| !matches!(m.connection, Connection::Offline));
    let resolved_id = machine_id
        .or_else(|| machine.map(|m| m.id.clone()))
        .or_else(|| {
            core.as_ref()
                .map(|core| MachineId(format!("machine:{core}")))
        });
    Ok(MachineStatus {
        machine_id: resolved_id,
        core,
        available,
        connection_known: machine.is_some(),
    })
}

struct RootTarget {
    core: Option<String>,
    machine_id: Option<MachineId>,
    path: std::path::PathBuf,
    branch: Option<String>,
}

fn resolve_repo_root(
    db: &rusqlite::Connection,
    project: &Project,
    repo: &troupe_contract::config::RepoLocation,
) -> Result<RootTarget> {
    let core = crate::db::machine_core(db, &repo.machine_id)?;
    let path = Path::new(&repo.path);
    let kind = match &core {
        Some(core) => crate::db::cached_directory_kind(db, core, path)?,
        None => None,
    };
    Ok(RootTarget {
        core,
        machine_id: Some(repo.machine_id.clone()),
        path: path.to_owned(),
        branch: (!matches!(kind, Some(crate::prepare::DirectoryKind::Plain)))
            .then_some(project.config.integration_branch.clone()),
    })
}

struct CheckoutRow {
    agent: String,
    machine_id: MachineId,
    directory: String,
    branch: String,
    active: bool,
    matches_pane_machine: bool,
}

fn checkout_roots(
    db: &rusqlite::Connection,
    worktree: &WorktreeId,
    active: &HashSet<String>,
) -> Result<Vec<CheckoutRow>> {
    let mut stmt = db.prepare(
        "SELECT c.machine,c.directory,c.branch,
                json_extract(p.value,'$.role.agent'),
                json_extract(p.value,'$.name'),
                json_extract(p.value,'$.machineId'),
                json_extract(p.value,'$.state.kind')
         FROM pane_machine_checkouts c
         LEFT JOIN runtime_entities p ON p.kind='pane' AND p.id=c.pane
         WHERE c.worktree=? AND c.branch IS NOT NULL
         ORDER BY c.rowid",
    )?;
    let mut selected: HashMap<String, CheckoutRow> = HashMap::new();
    for row in stmt.query_map([&worktree.0], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
        ))
    })? {
        let (machine, directory, branch, role_agent, pane_name, pane_machine, pane_state) = row?;
        if directory.is_empty() {
            continue;
        }
        let Some(agent) = role_agent.or(pane_name).or_else(|| {
            branch
                .strip_prefix("troupe/")
                .and_then(|rest| rest.split_once('/'))
                .map(|(name, _)| name.to_owned())
        }) else {
            continue;
        };
        let is_active = pane_state
            .as_deref()
            .map_or_else(|| active.contains(&agent), |kind| kind != "closed");
        let matches_pane_machine = pane_machine.as_deref() == Some(machine.as_str());
        let candidate = CheckoutRow {
            agent: agent.clone(),
            machine_id: MachineId(machine),
            directory,
            branch,
            active: is_active,
            matches_pane_machine,
        };
        let replace = match selected.get(&agent) {
            None => true,
            Some(existing) => candidate.matches_pane_machine || !existing.matches_pane_machine,
        };
        if replace {
            selected.insert(agent, candidate);
        }
    }
    Ok(selected.into_values().collect())
}

fn prepared_root(
    db: &rusqlite::Connection,
    session: &Session,
) -> Result<(Option<Plan>, Option<String>, Option<MachineId>)> {
    let prepared = db
        .query_row(
            "SELECT p.plan,p.repository_source,json_extract(w.value,'$.primaryMachineId')
             FROM worktree_machine_plans p
             LEFT JOIN runtime_entities w ON w.kind='worktree' AND w.id=p.worktree
             WHERE p.worktree=? AND p.is_primary=1",
            [session.worktree_id.as_ref().map(|wt| &wt.0)],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    Ok(match prepared {
        Some((raw, source, machine)) => (
            Some(serde_json::from_str::<Plan>(&raw).context("Cannot read Worktree setup plan")?),
            Some(source),
            machine.map(MachineId),
        ),
        None => (None, None, None),
    })
}

fn project_root(
    db: &rusqlite::Connection,
    machines: &[Machine],
    project: Option<&Project>,
    id: String,
    target: RootTarget,
) -> Result<ResolvedRoot> {
    let RootTarget {
        core,
        machine_id,
        path,
        branch,
    } = target;
    let project_status = machine_status(db, machines, machine_id, core)?;
    let label = project
        .map(|p| p.config.name.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| path.file_name().and_then(|p| p.to_str()))
        .unwrap_or_else(|| path.to_str().unwrap_or_default());
    Ok(ResolvedRoot {
        entry: ExplorerRoot {
            id,
            label: label.into(),
            kind: ExplorerRootKind::Project,
            path: path.to_string_lossy().into_owned(),
            machine_id: project_status.machine_id,
            branch: branch.filter(|s| !s.is_empty()),
            available: project_status.available,
        },
        core: project_status.core,
        connection_known: project_status.connection_known,
    })
}

fn agent_roots(
    state: &State,
    machines: &[Machine],
    wt: &WorktreeId,
    plan: &Plan,
    prepared_machine: Option<MachineId>,
) -> Result<Vec<ResolvedRoot>> {
    let db = &state.store.db;
    let active = active_agents(state, wt)?;
    let mut by_agent: HashMap<String, (bool, ResolvedRoot)> = HashMap::new();
    for row in checkout_roots(db, wt, &active)? {
        let status = machine_status(db, machines, Some(row.machine_id), None)?;
        by_agent.insert(
            row.agent.clone(),
            (
                row.active,
                ResolvedRoot {
                    entry: ExplorerRoot {
                        id: format!("agent:{}", row.agent),
                        label: row.agent,
                        kind: ExplorerRootKind::Agent,
                        path: row.directory,
                        machine_id: status.machine_id,
                        branch: Some(row.branch),
                        available: status.available,
                    },
                    core: status.core,
                    connection_known: status.connection_known,
                },
            ),
        );
    }
    if !plan.root.as_os_str().is_empty() {
        let plan_status = machine_status(db, machines, prepared_machine, Some(plan.core.clone()))?;
        for agent in &plan.agents {
            if by_agent.contains_key(agent) {
                continue;
            }
            by_agent.insert(
                agent.clone(),
                (
                    active.contains(agent),
                    ResolvedRoot {
                        entry: ExplorerRoot {
                            id: format!("agent:{agent}"),
                            label: agent.clone(),
                            kind: ExplorerRootKind::Agent,
                            path: plan.agent_worktree(agent).to_string_lossy().into_owned(),
                            machine_id: plan_status.machine_id.clone(),
                            branch: Some(plan.branch(agent)),
                            available: plan_status.available,
                        },
                        core: plan_status.core.clone(),
                        connection_known: plan_status.connection_known,
                    },
                ),
            );
        }
    }
    let mut agent_roots: Vec<(bool, ResolvedRoot)> = by_agent.into_values().collect();
    agent_roots.sort_by(|(a_active, a), (b_active, b)| {
        (!*a_active, a.entry.label.as_str()).cmp(&(!*b_active, b.entry.label.as_str()))
    });
    Ok(agent_roots.into_iter().map(|(_, root)| root).collect())
}

pub(super) fn registered_roots(
    state: &State,
    project: &Project,
    session_id: Option<&SessionId>,
) -> Result<Vec<ResolvedRoot>, Fault> {
    let db = &state.store.db;
    let machines = state.store.machines()?;
    let mut repos: Vec<_> = project.config.repositories.iter().collect();
    repos.sort_by_key(|repo| repo.machine_id != project.config.primary_machine_id);
    let mut roots = Vec::new();
    for repo in repos {
        let target = resolve_repo_root(db, project, repo)?;
        let id = format!("project:{}", repo.machine_id.0);
        roots.push(project_root(db, &machines, Some(project), id, target)?);
    }
    let Some(id) = session_id else {
        return Ok(roots);
    };
    let session: Session = store::get_opt(db, "session", &id.0)?
        .ok_or_else(|| Fault::from((-32004, "Session not found")))?;
    let owner = match session_location(state, id)? {
        Some((_, project)) => ProjectId(project),
        None => state.accepted.manager(&session.manager_id.0)?.project_id,
    };
    if owner != project.id {
        return Err(Fault::invalid("Session belongs to another Project".into()));
    }
    if !matches!(
        session.phase,
        SessionPhase::Archived | SessionPhase::Abandoning
    ) && let Some(wt) = &session.worktree_id
        && let Some(worktree) = store::get_opt::<Worktree>(db, "worktree", &wt.0)?
        && worktree.session_id == *id
        && !archive::underway(&worktree.archive_progress)
        && let (Some(plan), _, machine) = prepared_root(db, &session)?
        && !plan.plain_directory
    {
        roots.extend(agent_roots(state, &machines, wt, &plan, machine)?);
    }
    Ok(roots)
}

fn resolve(state: &State, id: &SessionId) -> Result<Vec<ResolvedRoot>, Fault> {
    let db = &state.store.db;
    let session: Session = store::get_opt(db, "session", &id.0)?
        .ok_or_else(|| Fault::from((-32004, "Session not found")))?;
    let location = session_location(state, id)?;
    let project = location
        .as_ref()
        .and_then(|(_, id)| state.accepted.project(id).ok())
        .or_else(|| {
            let manager = state.accepted.manager(&session.manager_id.0).ok()?;
            state.accepted.project(&manager.project_id.0).ok()
        });
    let (plan, repo_source, prepared_machine) = prepared_root(db, &session)?;
    let primary_repo = project
        .as_ref()
        .and_then(|p| crate::config::primary_repository(&p.config));
    let target = if let Some(plan) = &plan {
        if repo_source.as_deref() == Some("managed")
            && let (Some(project), Some(repo)) = (&project, primary_repo)
        {
            resolve_repo_root(db, project, repo)?
        } else {
            RootTarget {
                core: Some(plan.core.clone()),
                machine_id: prepared_machine.clone(),
                path: plan.repository.clone(),
                branch: (!plan.plain_directory).then_some(plan.integration.clone()),
            }
        }
    } else if let Some(project) = &project {
        let fallback = match &location {
            Some((core, _)) => repository_on(state, project, core)?,
            None => None,
        };
        let Some(repo) = primary_repo.or(fallback) else {
            return Ok(Vec::new());
        };
        resolve_repo_root(db, project, repo)?
    } else {
        return Ok(Vec::new());
    };
    if target.path.as_os_str().is_empty() {
        return Ok(Vec::new());
    }
    let machines = state.store.machines()?;
    let mut roots = vec![project_root(
        db,
        &machines,
        project.as_ref(),
        PROJECT_ROOT_ID.into(),
        target,
    )?];
    if let (Some(plan), Some(wt)) = (&plan, &session.worktree_id)
        && !matches!(session.phase, SessionPhase::Archived)
        && !plan.plain_directory
    {
        roots.extend(agent_roots(state, &machines, wt, plan, prepared_machine)?);
        let worktree: Worktree = store::get(db, "worktree", &wt.0)?;
        for item in worktree.wake_leftovers {
            let status = machine_status(db, &machines, Some(item.machine_id), None)?;
            roots.push(ResolvedRoot {
                entry: ExplorerRoot {
                    id: format!("leftover:{}", item.id),
                    label: format!("Leftover · {}", item.path),
                    kind: ExplorerRootKind::Agent,
                    path: item.path,
                    machine_id: status.machine_id,
                    branch: item.branch,
                    available: status.available,
                },
                core: status.core,
                connection_known: status.connection_known,
            });
        }
    }
    Ok(roots)
}

async fn connect(state: &Shared, core: &str) -> Result<(Peer, Option<String>)> {
    let mut peer = Peer::bounded(TIMEOUT)
        .await
        .context("Cannot connect to hc")?;
    let MachineRoute::Address(on) = available_route(state, &mut peer, core).await? else {
        anyhow::bail!("Machine {core} is offline. Reconnect and try again.");
    };
    Ok((peer, on))
}

async fn hc_online_cores(state: &Shared) -> Option<HashSet<String>> {
    let offline: HashSet<String> = state
        .borrow()
        .store
        .machines()
        .ok()?
        .into_iter()
        .filter(|m| matches!(m.connection, Connection::Offline))
        .filter_map(|m| m.hc_machine_id)
        .collect();
    let queried = tokio::time::timeout(TIMEOUT, async {
        let mut peer = Peer::bounded(TIMEOUT).await?;
        let status = peer.call("server.status", json!({})).await?;
        let mut online = HashSet::new();
        if let Some(local) = status["core"]["id"].as_str() {
            online.insert(local.to_owned());
        }
        let rows = peer.call("machine.list", json!({})).await?;
        for row in rows["machines"].as_array().into_iter().flatten() {
            if row["state"] == "connected"
                && let Some(id) = row["id"].as_str()
            {
                online.insert(id.to_owned());
            }
        }
        Ok::<_, anyhow::Error>(online)
    })
    .await;
    match queried {
        Ok(Ok(mut online)) => {
            online.retain(|core| !offline.contains(core));
            Some(online)
        }
        _ => None,
    }
}

fn apply_reachability(
    resolved: &mut [ResolvedRoot],
    cores_to_probe: &HashSet<String>,
    online: Option<&HashSet<String>>,
) {
    for root in resolved {
        if let Some(core) = &root.core
            && cores_to_probe.contains(core)
        {
            root.entry.available = online.is_some_and(|cores| cores.contains(core));
        }
    }
}

pub(super) async fn probe_roots(state: &Shared, resolved: &mut [ResolvedRoot]) {
    let cores_to_probe: HashSet<String> = resolved
        .iter()
        .filter(|root| !root.connection_known || root.entry.available)
        .filter_map(|root| root.core.clone())
        .collect();
    if !cores_to_probe.is_empty() {
        let online = hc_online_cores(state).await;
        apply_reachability(resolved, &cores_to_probe, online.as_ref());
    }
}

pub(super) async fn roots(state: &Shared, input: ExplorerSession) -> Result<Value, Fault> {
    let mut resolved = resolve(&state.borrow(), &input.session_id)?;
    probe_roots(state, &mut resolved).await;
    let entries: Vec<ExplorerRoot> = resolved.into_iter().map(|root| root.entry).collect();
    let default_root_id = entries
        .iter()
        .find(|root| root.available)
        .or_else(|| entries.first())
        .map(|root| root.id.clone());
    Ok(json!(ExplorerRoots {
        default_root_id,
        roots: entries,
    }))
}

async fn run<T: DeserializeOwned + Serialize>(
    state: &Shared,
    session: SessionId,
    root_id: Option<String>,
    operation: Operation,
) -> Result<Value, Fault> {
    let resolved = resolve(&state.borrow(), &session)?;
    let root_id = root_id.as_deref().unwrap_or(PROJECT_ROOT_ID);
    let selected = resolved
        .into_iter()
        .find(|r| r.entry.id == root_id)
        .ok_or_else(|| Fault::from((-32004, "Explorer root not found in this Session")))?;
    let Some(core) = selected.core else {
        return Err((-32603, "Connect the Machine to access this directory").into());
    };
    if selected.connection_known && !selected.entry.available {
        return Err((-32603, "Machine offline. Reconnect and try again.").into());
    }
    let request = Request {
        root: selected.entry.path.into(),
        root_id: selected.entry.id,
        operation,
    };
    let output = tokio::time::timeout(TIMEOUT, async {
        let (mut peer, on) = connect(state, &core).await?;
        let payload = serde_json::to_string(&request)?;
        exec_output(
            peer.call(
                "machine.exec",
                json!({
                    "on":on, "argv":["trp","explorer",payload], "timeout":TIMEOUT.as_secs()
                }),
            )
            .await?,
        )
    })
    .await
    .context("Explorer request timed out. Try again.")??;
    let result = serde_json::from_str::<Result<T, MachineError>>(&output)
        .context("Invalid Explorer result from Machine")?
        .map_err(|error| {
            let code = match error.code {
                MachineErrorKind::InvalidInput => -32602,
                MachineErrorKind::NotFound => -32004,
                MachineErrorKind::Internal => -32603,
            };
            Fault::from((code, error.message.as_str()))
        })?;
    Ok(json!(result))
}

pub(super) async fn list(state: &Shared, input: ExplorerList) -> Result<Value, Fault> {
    run::<ExplorerListResult>(
        state,
        input.session_id,
        input.root_id,
        Operation::List {
            path: input.path.unwrap_or_default(),
        },
    )
    .await
}

pub(super) async fn search(state: &Shared, input: ExplorerSearch) -> Result<Value, Fault> {
    run::<ExplorerSearchResult>(
        state,
        input.session_id,
        input.root_id,
        Operation::Search {
            mode: input.mode,
            query: input.query,
            limit: input.limit,
        },
    )
    .await
}

pub(super) async fn read_file(state: &Shared, input: ExplorerReadFile) -> Result<Value, Fault> {
    run::<ExplorerFileContent>(
        state,
        input.session_id,
        input.root_id,
        Operation::ReadFile {
            path: input.path,
            max_bytes: input.max_bytes,
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_root(id: &str, core: &str, available: bool) -> ResolvedRoot {
        ResolvedRoot {
            entry: ExplorerRoot {
                id: id.into(),
                label: id.into(),
                kind: ExplorerRootKind::Agent,
                path: format!("/tmp/{id}"),
                machine_id: Some(MachineId(format!("machine:{core}"))),
                branch: Some("main".into()),
                available,
            },
            core: Some(core.into()),
            connection_known: true,
        }
    }

    #[test]
    fn unreachable_hc_marks_probed_roots_unavailable() {
        let mut resolved = vec![
            fake_root("project", "core-a", true),
            fake_root("agent:rd", "core-b", true),
        ];
        let probed: HashSet<String> = ["core-a".to_owned(), "core-b".to_owned()].into();
        apply_reachability(&mut resolved, &probed, None);
        assert!(!resolved[0].entry.available);
        assert!(!resolved[1].entry.available);

        let online: HashSet<String> = ["core-a".to_owned()].into();
        apply_reachability(&mut resolved, &probed, Some(&online));
        assert!(resolved[0].entry.available);
        assert!(!resolved[1].entry.available);
    }
}
