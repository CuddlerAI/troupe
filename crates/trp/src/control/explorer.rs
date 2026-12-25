use super::*;
use crate::{
    explorer::{
        ExplorerFileChunk, ExplorerStat, ExplorerStatKind, IMAGE_PREVIEW_MAX_BYTES, MachineError,
        MachineErrorKind, Operation, READ_CHUNK_MAX_BYTES, Request,
    },
    prepare::Plan,
};
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};
use troupe_contract::explorer::*;

const TIMEOUT: Duration = Duration::from_secs(5);
const IMAGE_TIMEOUT: Duration = Duration::from_secs(15);
const PROJECT_ROOT_ID: &str = "project";
const SESSION_ROOT_ID: &str = "session";
const ARCHIVE_NOT_COPIED_REASON: &str = "This file was not copied when the session was archived.";
const ARCHIVE_REMOVED_REASON: &str = "This item was removed when the session was archived.";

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

fn canonical_machine_id(
    db: &rusqlite::Connection,
    machines: &[Machine],
    preferred: Option<&MachineId>,
    core: Option<&str>,
) -> Result<Option<MachineId>> {
    if let Some(mid) = preferred {
        let matches_core = match core.filter(|c| !c.is_empty()) {
            Some(expected) => crate::db::machine_core(db, mid)?.as_deref() == Some(expected),
            None => true,
        };
        if matches_core {
            if let Some(found) = machines.iter().find(|m| m.id == *mid) {
                return Ok(Some(found.id.clone()));
            }
            if let Some(expected) = core.filter(|c| !c.is_empty())
                && let Some(found) = machines
                    .iter()
                    .find(|m| m.hc_machine_id.as_deref() == Some(expected))
            {
                return Ok(Some(found.id.clone()));
            }
            return Ok(Some(mid.clone()));
        }
    }
    Ok(None)
}

fn session_roots(
    db: &rusqlite::Connection,
    machines: &[Machine],
    session: &Session,
) -> Result<Vec<ResolvedRoot>> {
    let mut roots = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let session_dir: Option<(String, String)> = db
        .query_row(
            "SELECT machine, directory FROM session_locations WHERE id=?",
            [&session.id.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((core, directory)) = session_dir
        && !directory.is_empty()
    {
        let core_opt = (!core.is_empty()).then_some(core);
        let preferred = canonical_machine_id(
            db,
            machines,
            session.manager_machine_id.as_ref(),
            core_opt.as_deref(),
        )?;
        let status = machine_status(db, machines, preferred, core_opt)?;
        seen.insert((
            status.core.clone().unwrap_or_default(),
            normalize_root_path(&directory),
        ));
        roots.push(ResolvedRoot {
            entry: ExplorerRoot {
                id: SESSION_ROOT_ID.into(),
                label: "Session".into(),
                kind: ExplorerRootKind::Session,
                path: directory,
                machine_id: status.machine_id,
                branch: None,
                available: status.available,
            },
            core: status.core,
            connection_known: status.connection_known,
        });
    }
    if let Some(wt) = &session.worktree_id {
        let mut stmt = db.prepare(
            "SELECT value FROM worktree_resources
             WHERE worktree=? AND kind='remoteSessionDirectory'
             ORDER BY rowid",
        )?;
        let mut remote_idx = 0usize;
        for row in stmt.query_map([&wt.0], |r| r.get::<_, String>(0))? {
            let raw = row?;
            let Ok(resource) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let Some(path) = resource["path"].as_str().filter(|p| !p.is_empty()) else {
                continue;
            };
            let core_opt = resource["core"]
                .as_str()
                .filter(|c| !c.is_empty())
                .map(str::to_owned);
            let machine_opt = resource["machine"]
                .as_str()
                .filter(|m| !m.is_empty())
                .map(|m| MachineId(m.to_owned()));
            let preferred =
                canonical_machine_id(db, machines, machine_opt.as_ref(), core_opt.as_deref())?;
            let status = machine_status(db, machines, preferred, core_opt)?;
            let key = (
                status.core.clone().unwrap_or_default(),
                normalize_root_path(path),
            );
            if !seen.insert(key) {
                continue;
            }
            roots.push(ResolvedRoot {
                entry: ExplorerRoot {
                    id: format!("session:remote:{remote_idx}"),
                    label: "Session (previous)".into(),
                    kind: ExplorerRootKind::Session,
                    path: path.to_owned(),
                    machine_id: status.machine_id,
                    branch: None,
                    available: status.available,
                },
                core: status.core,
                connection_known: status.connection_known,
            });
            remote_idx += 1;
        }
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
            Some(resolve_repo_root(db, project, repo)?)
        } else {
            Some(RootTarget {
                core: Some(plan.core.clone()),
                machine_id: prepared_machine.clone(),
                path: plan.repository.clone(),
                branch: (!plan.plain_directory).then_some(plan.integration.clone()),
            })
        }
    } else if let Some(project) = &project {
        let fallback = match &location {
            Some((core, _)) => repository_on(state, project, core)?,
            None => None,
        };
        match primary_repo.or(fallback) {
            Some(repo) => Some(resolve_repo_root(db, project, repo)?),
            None => None,
        }
    } else {
        None
    }
    .filter(|target| !target.path.as_os_str().is_empty());
    let machines = state.store.machines()?;
    let mut roots = Vec::new();
    if let Some(target) = target {
        roots.push(project_root(
            db,
            &machines,
            project.as_ref(),
            PROJECT_ROOT_ID.into(),
            target,
        )?);
    }
    if !matches!(session.phase, SessionPhase::Archived) {
        roots.extend(session_roots(db, &machines, &session)?);
        if let (Some(plan), Some(wt)) = (&plan, &session.worktree_id)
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

fn parse_machine_reply<T: DeserializeOwned>(output: &str) -> Result<T, Fault> {
    serde_json::from_str::<Result<T, MachineError>>(output)
        .context("Invalid Explorer result from Machine")?
        .map_err(|error| {
            let code = match error.code {
                MachineErrorKind::InvalidInput => -32602,
                MachineErrorKind::NotFound => -32004,
                MachineErrorKind::Internal => -32603,
            };
            Fault::from((code, error.message.as_str()))
        })
}

async fn exec_explorer<T: DeserializeOwned>(
    peer: &mut Peer,
    on: Option<&str>,
    root: &Path,
    root_id: &str,
    operation: Operation,
) -> Result<T, Fault> {
    let request = Request {
        root: root.to_path_buf(),
        root_id: root_id.to_owned(),
        operation,
    };
    let payload = serde_json::to_string(&request).map_err(anyhow::Error::from)?;
    let output = exec_output(
        peer.call(
            "machine.exec",
            json!({
                "on": on,
                "argv": ["trp", "explorer", payload],
                "timeout": TIMEOUT.as_secs()
            }),
        )
        .await?,
    )?;
    parse_machine_reply(&output)
}

fn select_online_root(
    state: &State,
    session: &SessionId,
    root_id: Option<&str>,
) -> Result<(String, PathBuf, String), Fault> {
    let resolved = resolve(state, session)?;
    let root_id = root_id.unwrap_or(PROJECT_ROOT_ID);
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
    Ok((core, PathBuf::from(&selected.entry.path), selected.entry.id))
}

async fn run<T: DeserializeOwned + Serialize>(
    state: &Shared,
    session: SessionId,
    root_id: Option<String>,
    operation: Operation,
) -> Result<Value, Fault> {
    let (core, root_path, selected_id) =
        select_online_root(&state.borrow(), &session, root_id.as_deref())?;
    let result = tokio::time::timeout(TIMEOUT, async {
        let (mut peer, on) = connect(state, &core).await?;
        exec_explorer::<T>(
            &mut peer,
            on.as_deref(),
            &root_path,
            &selected_id,
            operation,
        )
        .await
    })
    .await
    .map_err(|_| Fault::from((-32603, "Explorer request timed out. Try again.")))??;
    Ok(json!(result))
}

async fn assemble_image_chunks(
    peer: &mut Peer,
    on: Option<&str>,
    root_path: &Path,
    root_id: &str,
    path: &str,
    content: &mut ExplorerFileContent,
) -> Result<(), Fault> {
    let mut raw = Vec::with_capacity(content.size_bytes.min(IMAGE_PREVIEW_MAX_BYTES) as usize);
    let mut offset = 0u64;
    let mut truncated = false;
    while offset < IMAGE_PREVIEW_MAX_BYTES {
        let chunk: ExplorerFileChunk = exec_explorer(
            peer,
            on,
            root_path,
            root_id,
            Operation::ReadChunk {
                path: path.to_owned(),
                offset,
                limit: READ_CHUNK_MAX_BYTES,
            },
        )
        .await?;
        let decoded = STANDARD
            .decode(&chunk.base64)
            .context("Invalid Explorer result from Machine")?;
        if decoded.is_empty() {
            break;
        }
        if raw.len() as u64 + decoded.len() as u64 > IMAGE_PREVIEW_MAX_BYTES {
            content.size_bytes = chunk
                .size_bytes
                .max(raw.len() as u64 + decoded.len() as u64);
            truncated = true;
            break;
        }
        raw.extend_from_slice(&decoded);
        offset += decoded.len() as u64;
        if chunk.size_bytes > IMAGE_PREVIEW_MAX_BYTES {
            content.size_bytes = chunk.size_bytes;
            truncated = true;
            break;
        }
        if offset >= chunk.size_bytes || decoded.len() < READ_CHUNK_MAX_BYTES as usize {
            break;
        }
    }
    if !truncated && offset == IMAGE_PREVIEW_MAX_BYTES {
        let probe: ExplorerFileChunk = exec_explorer(
            peer,
            on,
            root_path,
            root_id,
            Operation::ReadChunk {
                path: path.to_owned(),
                offset,
                limit: 1,
            },
        )
        .await?;
        let extra = STANDARD
            .decode(&probe.base64)
            .context("Invalid Explorer result from Machine")?;
        if !extra.is_empty() || probe.size_bytes > IMAGE_PREVIEW_MAX_BYTES {
            content.size_bytes = probe.size_bytes.max(IMAGE_PREVIEW_MAX_BYTES + 1);
            truncated = true;
        }
    }
    if truncated {
        content.truncated = true;
        content.image_base64 = None;
    } else {
        content.size_bytes = raw.len() as u64;
        content.image_base64 = Some(STANDARD.encode(&raw));
    }
    Ok(())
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
    let (core, root_path, selected_id) =
        select_online_root(&state.borrow(), &input.session_id, input.root_id.as_deref())?;
    let read_path = input.path;
    let max_bytes = input.max_bytes;
    let content = tokio::time::timeout(IMAGE_TIMEOUT, async {
        let (mut peer, on) = connect(state, &core).await?;
        let mut content: ExplorerFileContent = exec_explorer(
            &mut peer,
            on.as_deref(),
            &root_path,
            &selected_id,
            Operation::ReadFile {
                path: read_path.clone(),
                max_bytes,
            },
        )
        .await?;
        if content.image_mime.is_some() && content.image_base64.is_none() && !content.truncated {
            assemble_image_chunks(
                &mut peer,
                on.as_deref(),
                &root_path,
                &selected_id,
                &read_path,
                &mut content,
            )
            .await?;
        }
        Ok::<_, Fault>(content)
    })
    .await
    .map_err(|_| Fault::from((-32603, "Explorer request timed out. Try again.")))??;
    Ok(json!(content))
}

fn trim_trailing_slashes(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() && path.starts_with('/') {
        "/"
    } else {
        trimmed
    }
}

fn normalize_absolute(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        "/".into()
    } else {
        format!("/{}", segments.join("/"))
    }
}

fn normalize_relative_segments(path: &str) -> (usize, Vec<String>) {
    let mut escaped = 0usize;
    let mut segments: Vec<String> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    escaped += 1;
                }
            }
            other => segments.push(other.to_owned()),
        }
    }
    (escaped, segments)
}

fn normalize_root_path(path: &str) -> String {
    if path.starts_with('/') {
        normalize_absolute(path)
    } else {
        trim_trailing_slashes(path).to_owned()
    }
}

fn join_display_path(root_path: &str, relative: &str) -> String {
    let base = trim_trailing_slashes(root_path);
    if relative.is_empty() {
        base.to_owned()
    } else if base == "/" {
        format!("/{relative}")
    } else {
        format!("{base}/{relative}")
    }
}

fn strip_dir_prefix<'a>(target: &'a str, root: &str) -> Option<&'a str> {
    if target == root {
        Some("")
    } else if root == "/" {
        target.strip_prefix('/')
    } else {
        target.strip_prefix(root)?.strip_prefix('/')
    }
}

fn macos_private_alias(path: &str) -> Option<String> {
    for prefix in ["/var", "/tmp"] {
        let private_prefix = format!("/private{prefix}");
        if path == private_prefix || path.starts_with(&format!("{private_prefix}/")) {
            return path.strip_prefix("/private").map(str::to_owned);
        }
        if path == prefix || path.starts_with(&format!("{prefix}/")) {
            return Some(format!("/private{path}"));
        }
    }
    None
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8(input: &str) -> Result<String, Fault> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err(Fault::invalid(
                    "Invalid percent-encoding in file URI".into(),
                ));
            }
            let hi = hex_digit(bytes[index + 1])
                .ok_or_else(|| Fault::invalid("Invalid percent-encoding in file URI".into()))?;
            let lo = hex_digit(bytes[index + 2])
                .ok_or_else(|| Fault::invalid("Invalid percent-encoding in file URI".into()))?;
            let value = (hi << 4) | lo;
            if value == 0 {
                return Err(Fault::invalid("Path cannot contain NUL".into()));
            }
            out.push(value);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).map_err(|_| Fault::invalid("File URI path must be valid UTF-8".into()))
}

enum ParsedTarget {
    Absolute {
        normalized: String,
        display: String,
    },
    Relative {
        escaped_parents: usize,
        segments: Vec<String>,
        display: String,
    },
    OutsideRoots {
        display: String,
    },
}

fn parse_target(raw: &str) -> Result<ParsedTarget, Fault> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(Fault::invalid("Path cannot be empty or contain NUL".into()));
    }
    if raw
        .as_bytes()
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"file://"))
    {
        let rest = &raw[7..];
        let encoded = if rest.starts_with('/') {
            rest
        } else if rest
            .as_bytes()
            .get(..10)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"localhost/"))
        {
            &rest[9..]
        } else {
            return Ok(ParsedTarget::OutsideRoots {
                display: raw.to_owned(),
            });
        };
        let encoded = encoded.split(['?', '#']).next().unwrap_or(encoded);
        let decoded = percent_decode_utf8(encoded)?;
        if decoded.is_empty() || decoded.contains('\0') || !decoded.starts_with('/') {
            return Err(Fault::invalid("Invalid file URI path".into()));
        }
        let normalized = normalize_absolute(&decoded);
        return Ok(ParsedTarget::Absolute {
            display: normalized.clone(),
            normalized,
        });
    }
    let trimmed = trim_trailing_slashes(raw);
    if trimmed.is_empty() {
        return Err(Fault::invalid("Path cannot be empty or contain NUL".into()));
    }
    if trimmed.starts_with('/') {
        let normalized = normalize_absolute(trimmed);
        return Ok(ParsedTarget::Absolute {
            display: normalized.clone(),
            normalized,
        });
    }
    let (escaped_parents, segments) = normalize_relative_segments(trimmed);
    let display = if escaped_parents == 0 && !segments.is_empty() {
        segments.join("/")
    } else {
        trimmed.to_owned()
    };
    Ok(ParsedTarget::Relative {
        escaped_parents,
        segments,
        display,
    })
}

fn base_dir_segments(base_path: Option<&str>) -> Result<Vec<String>, Fault> {
    let Some(raw) = base_path else {
        return Ok(Vec::new());
    };
    if raw.contains('\0') {
        return Err(Fault::invalid("Base path cannot contain NUL".into()));
    }
    if raw.starts_with('/') {
        return Err(Fault::invalid(
            "Base path must be relative to the root".into(),
        ));
    }
    let is_dir = raw.ends_with('/');
    let (escaped, mut segments) = normalize_relative_segments(raw);
    if escaped > 0 {
        return Err(Fault::invalid("Base path cannot escape its root".into()));
    }
    if !is_dir {
        segments.pop();
    }
    Ok(segments)
}

fn apply_relative(
    mut base: Vec<String>,
    escaped_parents: usize,
    segments: Vec<String>,
) -> (usize, Vec<String>) {
    let mut escaped = 0;
    for _ in 0..escaped_parents {
        if base.pop().is_none() {
            escaped += 1;
        }
    }
    base.extend(segments);
    (escaped, base)
}

fn resolve_escaped_absolute(
    root_path: &str,
    escaped_parents: usize,
    segments: &[String],
) -> String {
    let normalized = normalize_root_path(root_path);
    let mut base: Vec<&str> = normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    for _ in 0..escaped_parents {
        base.pop();
    }
    let mut joined: Vec<String> = base.into_iter().map(str::to_owned).collect();
    joined.extend(segments.iter().cloned());
    if joined.is_empty() {
        "/".into()
    } else {
        format!("/{}", joined.join("/"))
    }
}

fn root_priority(root: &ResolvedRoot) -> u8 {
    if root.entry.id == SESSION_ROOT_ID {
        0
    } else if root.entry.kind == ExplorerRootKind::Session {
        1
    } else if root.entry.kind == ExplorerRootKind::Project {
        2
    } else if root.entry.id.starts_with("leftover:") {
        4
    } else {
        3
    }
}

fn match_absolute_roots<'a>(
    roots: &'a [ResolvedRoot],
    normalized_abs: &str,
) -> Vec<(&'a ResolvedRoot, String)> {
    let find_matches = |candidate: &str| -> Vec<(&'a ResolvedRoot, String)> {
        let mut best_len = 0usize;
        let mut matched = Vec::new();
        for root in roots {
            let root_norm = normalize_root_path(&root.entry.path);
            if !root_norm.starts_with('/') {
                continue;
            }
            if let Some(rel) = strip_dir_prefix(candidate, &root_norm) {
                let len = root_norm.len();
                if len > best_len {
                    best_len = len;
                    matched.clear();
                    matched.push((root, rel.to_owned()));
                } else if len == best_len {
                    matched.push((root, rel.to_owned()));
                }
            }
        }
        matched
    };
    let mut matches = find_matches(normalized_abs);
    if matches.is_empty()
        && let Some(alias) = macos_private_alias(normalized_abs)
    {
        matches = find_matches(&alias);
    }
    matches.sort_by_key(|(root, _)| {
        let known_offline = root.core.is_none() || (root.connection_known && !root.entry.available);
        (known_offline, root_priority(root))
    });
    matches
}

fn is_offline_error(error: &anyhow::Error) -> bool {
    if matches!(
        crate::hc::kind(error),
        Some("unavailable" | "disconnected" | "not_found" | "timeout")
    ) {
        return true;
    }
    if error.downcast_ref::<std::io::Error>().is_some() {
        return true;
    }
    let msg = error.to_string().to_lowercase();
    msg.contains("hc disconnected")
        || msg.contains("timed out")
        || msg.contains("offline")
        || msg.contains("disconnected")
}

enum StatOutcome {
    File(ExplorerStat),
    Directory(ExplorerStat),
    Missing,
    OutsideRoots,
    Offline,
}

async fn stat_root(
    state: &Shared,
    peer: &mut Option<Peer>,
    root: &ResolvedRoot,
    relative: &str,
) -> Result<StatOutcome, Fault> {
    let Some(core) = root.core.as_deref() else {
        return Ok(StatOutcome::Offline);
    };
    if root.connection_known && !root.entry.available {
        return Ok(StatOutcome::Offline);
    }
    let result = tokio::time::timeout(TIMEOUT, async {
        if peer.is_none() {
            match Peer::bounded(TIMEOUT).await {
                Ok(connected) => *peer = Some(connected),
                Err(_) => return Ok(StatOutcome::Offline),
            }
        }
        let active = peer.as_mut().unwrap();
        let on = match available_route(state, active, core).await {
            Ok(MachineRoute::Address(on)) => on,
            Ok(MachineRoute::Unavailable) => return Ok(StatOutcome::Offline),
            Err(error) if is_offline_error(&error) => {
                *peer = None;
                return Ok(StatOutcome::Offline);
            }
            Err(error) => {
                *peer = None;
                return Err(Fault::from(error));
            }
        };
        let request = Request {
            root: PathBuf::from(&root.entry.path),
            root_id: root.entry.id.clone(),
            operation: Operation::Stat {
                path: relative.to_owned(),
            },
        };
        let payload = serde_json::to_string(&request).map_err(anyhow::Error::from)?;
        let reply = match active
            .call(
                "machine.exec",
                json!({
                    "on": on,
                    "argv": ["trp", "explorer", payload],
                    "timeout": TIMEOUT.as_secs()
                }),
            )
            .await
        {
            Ok(reply) => reply,
            Err(error) if is_offline_error(&error) => {
                *peer = None;
                return Ok(StatOutcome::Offline);
            }
            Err(error) => {
                *peer = None;
                return Err(Fault::from(error));
            }
        };
        let output = exec_output(reply)?;
        match serde_json::from_str::<Result<ExplorerStat, MachineError>>(&output)
            .context("Invalid Explorer result from Machine")?
        {
            Ok(stat) => Ok(match stat.kind {
                ExplorerStatKind::File => StatOutcome::File(stat),
                ExplorerStatKind::Directory => StatOutcome::Directory(stat),
            }),
            Err(error) => match error.code {
                MachineErrorKind::NotFound => Ok(StatOutcome::Missing),
                MachineErrorKind::InvalidInput => Ok(StatOutcome::OutsideRoots),
                MachineErrorKind::Internal => Err(Fault::from((-32603, error.message.as_str()))),
            },
        }
    })
    .await;
    match result {
        Ok(outcome) => outcome,
        Err(_) => {
            *peer = None;
            Ok(StatOutcome::Offline)
        }
    }
}

fn outcome_for_root(
    root: &ResolvedRoot,
    relative: String,
    display_path: String,
    outcome: StatOutcome,
) -> ExplorerResolvedPath {
    match outcome {
        StatOutcome::File(stat) => ExplorerResolvedPath::File {
            root_id: root.entry.id.clone(),
            path: stat.path,
            display_path,
            machine_id: root.entry.machine_id.clone(),
        },
        StatOutcome::Directory(stat) => ExplorerResolvedPath::Directory {
            root_id: root.entry.id.clone(),
            path: stat.path,
            display_path,
            machine_id: root.entry.machine_id.clone(),
        },
        StatOutcome::Missing => ExplorerResolvedPath::Missing {
            root_id: Some(root.entry.id.clone()),
            path: relative,
            display_path,
        },
        StatOutcome::OutsideRoots => ExplorerResolvedPath::OutsideRoots { path: display_path },
        StatOutcome::Offline => ExplorerResolvedPath::Offline {
            root_id: root.entry.id.clone(),
            path: relative,
            display_path,
            machine_id: root.entry.machine_id.clone(),
        },
    }
}

async fn resolve_absolute_in_roots(
    state: &Shared,
    peer: &mut Option<Peer>,
    roots: &[ResolvedRoot],
    normalized_abs: &str,
    display_path: &str,
) -> Result<Option<ExplorerResolvedPath>, Fault> {
    let matches = match_absolute_roots(roots, normalized_abs);
    if matches.is_empty() {
        return Ok(None);
    }
    let mut first_offline = None;
    let mut first_missing = None;
    let mut saw_outside = false;
    for (root, relative) in matches {
        match stat_root(state, peer, root, &relative).await? {
            StatOutcome::File(stat) => {
                return Ok(Some(outcome_for_root(
                    root,
                    relative,
                    display_path.to_owned(),
                    StatOutcome::File(stat),
                )));
            }
            StatOutcome::Directory(stat) => {
                return Ok(Some(outcome_for_root(
                    root,
                    relative,
                    display_path.to_owned(),
                    StatOutcome::Directory(stat),
                )));
            }
            StatOutcome::OutsideRoots => saw_outside = true,
            StatOutcome::Offline => {
                if first_offline.is_none() {
                    first_offline = Some(outcome_for_root(
                        root,
                        relative,
                        display_path.to_owned(),
                        StatOutcome::Offline,
                    ));
                }
            }
            StatOutcome::Missing => {
                if first_missing.is_none() {
                    first_missing = Some(outcome_for_root(
                        root,
                        relative,
                        display_path.to_owned(),
                        StatOutcome::Missing,
                    ));
                }
            }
        }
    }
    if saw_outside {
        return Ok(Some(ExplorerResolvedPath::OutsideRoots {
            path: display_path.to_owned(),
        }));
    }
    if let Some(offline) = first_offline {
        return Ok(Some(offline));
    }
    Ok(first_missing)
}

struct ArchiveContext {
    record: Option<ArchiveRecord>,
    session_roots: Vec<(String, String)>,
    historical_dirs: Vec<String>,
}

fn load_archive_context(state: &State, session: &Session) -> Result<ArchiveContext> {
    let db = &state.store.db;
    let record = match db
        .query_row(
            "SELECT record FROM archive_records WHERE session=?",
            [&session.id.0],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        Some(raw) => {
            Some(serde_json::from_str::<ArchiveRecord>(&raw).context("Invalid archive record")?)
        }
        None => None,
    };
    let machines = state.store.machines()?;
    let session_root_entries: Vec<(String, String)> = session_roots(db, &machines, session)?
        .into_iter()
        .map(|root| (root.entry.id, root.entry.path))
        .collect();
    let mut historical_dirs: Vec<String> = session_root_entries
        .iter()
        .map(|(_, path)| path.clone())
        .collect();
    if let Some(wt) = &session.worktree_id {
        let mut stmt = db.prepare(
            "SELECT kind, value FROM worktree_resources
             WHERE worktree=? AND kind IN ('gitWorktree','remoteGitWorktree','reviewWorktree')
             ORDER BY rowid",
        )?;
        for row in stmt.query_map([&wt.0], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (kind, value) = row?;
            if kind == "gitWorktree" {
                if !value.is_empty() {
                    historical_dirs.push(value);
                }
                continue;
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(&value)
                && let Some(path) = parsed["path"].as_str().filter(|p| !p.is_empty())
            {
                historical_dirs.push(path.to_owned());
            }
        }
        let mut checkouts =
            db.prepare("SELECT directory FROM pane_machine_checkouts WHERE worktree=?")?;
        for row in checkouts.query_map([&wt.0], |r| r.get::<_, String>(0))? {
            let dir = row?;
            if !dir.is_empty() {
                historical_dirs.push(dir);
            }
        }
    }
    if let (Some(plan), _, _) = prepared_root(db, session)?
        && !plan.root.as_os_str().is_empty()
    {
        for agent in &plan.agents {
            historical_dirs.push(plan.agent_worktree(agent).to_string_lossy().into_owned());
        }
    }
    if let Some(record) = &record {
        for leftover in &record.leftovers {
            if !leftover.path.is_empty() {
                historical_dirs.push(leftover.path.clone());
            }
        }
    }
    Ok(ArchiveContext {
        record,
        session_roots: session_root_entries,
        historical_dirs,
    })
}

fn archive_file_result(file: &ArchiveFile) -> ExplorerResolvedPath {
    if file.copied {
        ExplorerResolvedPath::ArchiveFile {
            file_id: file.id.clone(),
            path: file.path.clone(),
            size_bytes: file.byte_size.parse::<u64>().unwrap_or(0),
        }
    } else {
        ExplorerResolvedPath::ArchivedUnavailable {
            path: file.path.clone(),
            reason: ARCHIVE_NOT_COPIED_REASON.into(),
        }
    }
}

fn abs_paths_equivalent(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    if let Some(alias) = macos_private_alias(left)
        && alias == right
    {
        return true;
    }
    if let Some(alias) = macos_private_alias(right)
        && alias == left
    {
        return true;
    }
    false
}

fn match_archive_file_abs(
    record: &ArchiveRecord,
    normalized_abs: &str,
) -> Option<ExplorerResolvedPath> {
    for file in &record.files {
        let norm = normalize_root_path(&file.path);
        if abs_paths_equivalent(&norm, normalized_abs) {
            return Some(archive_file_result(file));
        }
    }
    None
}

fn match_archive_file_rel_exact(
    record: &ArchiveRecord,
    anchor_dirs: &[&str],
    rel: &str,
) -> Option<ExplorerResolvedPath> {
    if rel.is_empty() {
        return None;
    }
    for file in &record.files {
        if !file.path.starts_with('/') {
            let (escaped, segments) = normalize_relative_segments(&file.path);
            if escaped == 0 && segments.join("/") == rel {
                return Some(archive_file_result(file));
            }
            continue;
        }
        let file_norm = normalize_root_path(&file.path);
        for sdir in anchor_dirs {
            let candidate = join_display_path(&normalize_root_path(sdir), rel);
            if abs_paths_equivalent(&file_norm, &candidate) {
                return Some(archive_file_result(file));
            }
        }
    }
    None
}

fn match_archive_file_rel_suffix_fallback(
    record: &ArchiveRecord,
    known_session_dirs: &[&str],
    rel: &str,
) -> Option<ExplorerResolvedPath> {
    if rel.is_empty() {
        return None;
    }
    let suffix = format!("/{rel}");
    for file in &record.files {
        if !file.path.starts_with('/') {
            continue;
        }
        let file_norm = normalize_root_path(&file.path);
        if matches_historical_dir(&file_norm, known_session_dirs) {
            continue;
        }
        if file_norm.ends_with(&suffix) {
            return Some(archive_file_result(file));
        }
    }
    None
}

fn matches_historical_dir<S: AsRef<str>>(normalized_abs: &str, dirs: &[S]) -> bool {
    for dir in dirs {
        let norm = normalize_root_path(dir.as_ref());
        if !norm.starts_with('/') {
            continue;
        }
        if strip_dir_prefix(normalized_abs, &norm).is_some() {
            return true;
        }
        if let Some(alias) = macos_private_alias(normalized_abs)
            && strip_dir_prefix(&alias, &norm).is_some()
        {
            return true;
        }
    }
    false
}

async fn resolve_archived_absolute(
    state: &Shared,
    peer: &mut Option<Peer>,
    live_roots: &[ResolvedRoot],
    ctx: &ArchiveContext,
    normalized_abs: &str,
    display_path: &str,
) -> Result<ExplorerResolvedPath, Fault> {
    if let Some(record) = &ctx.record
        && let Some(hit) = match_archive_file_abs(record, normalized_abs)
    {
        return Ok(hit);
    }
    if let Some(resolved) =
        resolve_absolute_in_roots(state, peer, live_roots, normalized_abs, display_path).await?
    {
        return Ok(resolved);
    }
    if matches_historical_dir(normalized_abs, &ctx.historical_dirs) {
        return Ok(ExplorerResolvedPath::ArchivedUnavailable {
            path: display_path.to_owned(),
            reason: ARCHIVE_REMOVED_REASON.into(),
        });
    }
    Ok(ExplorerResolvedPath::OutsideRoots {
        path: display_path.to_owned(),
    })
}

async fn resolve_archived(
    state: &Shared,
    session: &Session,
    live_roots: &[ResolvedRoot],
    parsed: ParsedTarget,
    base_root_id: Option<&str>,
    base_path: Option<&str>,
) -> Result<ExplorerResolvedPath, Fault> {
    let ctx = load_archive_context(&state.borrow(), session)?;
    let mut peer = None;
    match parsed {
        ParsedTarget::OutsideRoots { display } => {
            Ok(ExplorerResolvedPath::OutsideRoots { path: display })
        }
        ParsedTarget::Absolute {
            normalized,
            display,
        } => {
            resolve_archived_absolute(state, &mut peer, live_roots, &ctx, &normalized, &display)
                .await
        }
        ParsedTarget::Relative {
            escaped_parents,
            segments,
            display,
        } => {
            let base_dirs = base_dir_segments(base_path)?;
            let (escaped, combined) = apply_relative(base_dirs, escaped_parents, segments);
            if let Some(rid) = base_root_id {
                if rid == PROJECT_ROOT_ID {
                    let project = live_roots
                        .iter()
                        .find(|r| r.entry.id == PROJECT_ROOT_ID)
                        .ok_or_else(|| {
                            Fault::from((-32004, "Explorer root not found in this Session"))
                        })?;
                    if escaped > 0 {
                        let abs = resolve_escaped_absolute(&project.entry.path, escaped, &combined);
                        return resolve_archived_absolute(
                            state, &mut peer, live_roots, &ctx, &abs, &abs,
                        )
                        .await;
                    }
                    let rel = combined.join("/");
                    let full_display = join_display_path(&project.entry.path, &rel);
                    let outcome = stat_root(state, &mut peer, project, &rel).await?;
                    return Ok(outcome_for_root(project, rel, full_display, outcome));
                }
                let anchor_dir = ctx
                    .session_roots
                    .iter()
                    .find(|(id, _)| id == rid)
                    .map(|(_, path)| path.as_str())
                    .ok_or_else(|| {
                        Fault::from((-32004, "Explorer root not found in this Session"))
                    })?;
                if escaped > 0 {
                    let abs = resolve_escaped_absolute(anchor_dir, escaped, &combined);
                    return resolve_archived_absolute(
                        state, &mut peer, live_roots, &ctx, &abs, &abs,
                    )
                    .await;
                }
                let rel = combined.join("/");
                if let Some(record) = &ctx.record
                    && let Some(hit) = match_archive_file_rel_exact(record, &[anchor_dir], &rel)
                {
                    return Ok(hit);
                }
                let reported = if rel.is_empty() { display } else { rel };
                return Ok(ExplorerResolvedPath::ArchivedUnavailable {
                    path: reported,
                    reason: ARCHIVE_REMOVED_REASON.into(),
                });
            }
            if escaped > 0 {
                return Ok(ExplorerResolvedPath::OutsideRoots { path: display });
            }
            let rel = combined.join("/");
            let all_session_dirs: Vec<&str> = ctx
                .session_roots
                .iter()
                .map(|(_, path)| path.as_str())
                .collect();
            if let Some(record) = &ctx.record
                && let Some(hit) = match_archive_file_rel_exact(record, &all_session_dirs, &rel)
            {
                return Ok(hit);
            }
            if let Some(project) = live_roots.iter().find(|r| r.entry.id == PROJECT_ROOT_ID) {
                let full_display = join_display_path(&project.entry.path, &rel);
                match stat_root(state, &mut peer, project, &rel).await? {
                    StatOutcome::File(stat) => {
                        return Ok(outcome_for_root(
                            project,
                            rel,
                            full_display,
                            StatOutcome::File(stat),
                        ));
                    }
                    StatOutcome::Directory(stat) => {
                        return Ok(outcome_for_root(
                            project,
                            rel,
                            full_display,
                            StatOutcome::Directory(stat),
                        ));
                    }
                    StatOutcome::OutsideRoots => {
                        return Ok(ExplorerResolvedPath::OutsideRoots { path: display });
                    }
                    StatOutcome::Offline => {
                        return Ok(outcome_for_root(
                            project,
                            rel,
                            full_display,
                            StatOutcome::Offline,
                        ));
                    }
                    StatOutcome::Missing => {}
                }
            }
            if let Some(record) = &ctx.record
                && let Some(hit) =
                    match_archive_file_rel_suffix_fallback(record, &all_session_dirs, &rel)
            {
                return Ok(hit);
            }
            let reported = if rel.is_empty() { display } else { rel };
            if ctx.record.is_some() || !ctx.session_roots.is_empty() {
                Ok(ExplorerResolvedPath::ArchivedUnavailable {
                    path: reported,
                    reason: ARCHIVE_REMOVED_REASON.into(),
                })
            } else {
                Ok(ExplorerResolvedPath::Missing {
                    root_id: None,
                    path: reported.clone(),
                    display_path: reported,
                })
            }
        }
    }
}

pub(super) async fn resolve_path(
    state: &Shared,
    input: ExplorerResolvePath,
) -> Result<Value, Fault> {
    if let Some(base_root_id) = &input.base_root_id
        && (base_root_id.is_empty() || base_root_id.contains('\0'))
    {
        return Err(Fault::invalid("Invalid base root ID".into()));
    }
    if let Some(base_path) = &input.base_path
        && base_path.contains('\0')
    {
        return Err(Fault::invalid("Base path cannot contain NUL".into()));
    }
    let parsed = parse_target(&input.target)?;
    let (session, roots) = {
        let s = state.borrow();
        let session: Session = store::get_opt(&s.store.db, "session", &input.session_id.0)?
            .ok_or_else(|| Fault::from((-32004, "Session not found")))?;
        let roots = resolve(&s, &input.session_id)?;
        (session, roots)
    };
    if matches!(session.phase, SessionPhase::Archived) {
        let resolved = resolve_archived(
            state,
            &session,
            &roots,
            parsed,
            input.base_root_id.as_deref(),
            input.base_path.as_deref(),
        )
        .await?;
        return Ok(json!(resolved));
    }
    let mut peer = None;
    let result = match parsed {
        ParsedTarget::OutsideRoots { display } => {
            ExplorerResolvedPath::OutsideRoots { path: display }
        }
        ParsedTarget::Absolute {
            normalized,
            display,
        } => resolve_absolute_in_roots(state, &mut peer, &roots, &normalized, &display)
            .await?
            .unwrap_or(ExplorerResolvedPath::OutsideRoots { path: display }),
        ParsedTarget::Relative {
            escaped_parents,
            segments,
            display,
        } => {
            let base_dirs = base_dir_segments(input.base_path.as_deref())?;
            let (escaped, combined) = apply_relative(base_dirs, escaped_parents, segments);
            if let Some(base_root_id) = input.base_root_id.as_deref() {
                let base_root = roots
                    .iter()
                    .find(|r| r.entry.id == base_root_id)
                    .ok_or_else(|| {
                        Fault::from((-32004, "Explorer root not found in this Session"))
                    })?;
                if escaped > 0 {
                    let abs = resolve_escaped_absolute(&base_root.entry.path, escaped, &combined);
                    resolve_absolute_in_roots(state, &mut peer, &roots, &abs, &abs)
                        .await?
                        .unwrap_or(ExplorerResolvedPath::OutsideRoots { path: abs })
                } else {
                    let rel = combined.join("/");
                    let full_display = join_display_path(&base_root.entry.path, &rel);
                    let outcome = stat_root(state, &mut peer, base_root, &rel).await?;
                    outcome_for_root(base_root, rel, full_display, outcome)
                }
            } else if escaped > 0 {
                ExplorerResolvedPath::OutsideRoots { path: display }
            } else {
                let rel = combined.join("/");
                let mut candidates: Vec<&ResolvedRoot> = roots.iter().collect();
                candidates.sort_by_key(|root| root_priority(root));
                let mut first_offline = None;
                let mut saw_outside = false;
                let mut found = None;
                for root in candidates {
                    let full_display = join_display_path(&root.entry.path, &rel);
                    match stat_root(state, &mut peer, root, &rel).await? {
                        StatOutcome::File(stat) => {
                            found = Some(outcome_for_root(
                                root,
                                rel.clone(),
                                full_display,
                                StatOutcome::File(stat),
                            ));
                            break;
                        }
                        StatOutcome::Directory(stat) => {
                            found = Some(outcome_for_root(
                                root,
                                rel.clone(),
                                full_display,
                                StatOutcome::Directory(stat),
                            ));
                            break;
                        }
                        StatOutcome::OutsideRoots => saw_outside = true,
                        StatOutcome::Offline => {
                            if first_offline.is_none() {
                                first_offline = Some(outcome_for_root(
                                    root,
                                    rel.clone(),
                                    full_display,
                                    StatOutcome::Offline,
                                ));
                            }
                        }
                        StatOutcome::Missing => {}
                    }
                }
                if let Some(hit) = found {
                    hit
                } else if saw_outside {
                    ExplorerResolvedPath::OutsideRoots { path: display }
                } else if let Some(offline) = first_offline {
                    offline
                } else {
                    ExplorerResolvedPath::Missing {
                        root_id: None,
                        path: rel,
                        display_path: display,
                    }
                }
            }
        }
    };
    Ok(json!(result))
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

    #[test]
    fn parse_target_handles_file_uris_encoding_and_invalid_inputs() {
        assert_eq!(parse_target("").err().unwrap().code, -32602);
        assert_eq!(parse_target("a\0b").err().unwrap().code, -32602);
        assert_eq!(parse_target("file:///tmp/%00x").err().unwrap().code, -32602);
        assert_eq!(parse_target("file:///tmp/%ZZ").err().unwrap().code, -32602);

        assert!(matches!(
            parse_target("file://other-host/etc/passwd").unwrap(),
            ParsedTarget::OutsideRoots { display } if display == "file://other-host/etc/passwd"
        ));
        assert!(matches!(
            parse_target("file:///tmp/my%20dir/%C3%A9%CE%A9.md#L10").unwrap(),
            ParsedTarget::Absolute { normalized, .. } if normalized == "/tmp/my dir/éΩ.md"
        ));
        assert!(matches!(
            parse_target("file://localhost/tmp/a/../b/").unwrap(),
            ParsedTarget::Absolute { normalized, .. } if normalized == "/tmp/b"
        ));
        assert!(matches!(
            parse_target("/").unwrap(),
            ParsedTarget::Absolute { normalized, .. } if normalized == "/"
        ));
        assert!(matches!(
            parse_target("../secret").unwrap(),
            ParsedTarget::Relative { escaped_parents: 1, segments, .. } if segments == ["secret"]
        ));
        let han_name = "\u{8bbe}\u{8ba1}\u{6587}\u{6863}.md";
        assert!(matches!(
            parse_target(han_name).unwrap(),
            ParsedTarget::Relative { escaped_parents: 0, segments, display }
                if segments == [han_name] && display == han_name
        ));
        let han_host = "file://\u{4e2d}\u{6587}\u{4e3b}\u{673a}/a";
        assert!(matches!(
            parse_target(han_host).unwrap(),
            ParsedTarget::OutsideRoots { display } if display == han_host
        ));
        assert!(matches!(
            parse_target("FILE://LOCALHOST/tmp/doc.md").unwrap(),
            ParsedTarget::Absolute { normalized, .. } if normalized == "/tmp/doc.md"
        ));
    }

    #[test]
    fn root_priority_preserves_stable_agent_order_without_length_tiebreak() {
        let mut session = fake_root("session", "core-a", true);
        session.entry.kind = ExplorerRootKind::Session;
        let mut project = fake_root("project", "core-a", true);
        project.entry.kind = ExplorerRootKind::Project;
        let reviewer_active = fake_root("agent:reviewer", "core-a", true);
        let rd_closed = fake_root("agent:rd", "core-a", true);
        let leftover = fake_root("leftover:1", "core-a", true);
        let mut roots = [project, session, reviewer_active, rd_closed, leftover];
        roots.sort_by_key(root_priority);
        let ids: Vec<&str> = roots.iter().map(|r| r.entry.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "session",
                "project",
                "agent:reviewer",
                "agent:rd",
                "leftover:1"
            ]
        );
    }

    #[test]
    fn archived_relative_match_does_not_hijack_root_name_with_nested_session_file() {
        let record = ArchiveRecord {
            outcome_verification: None,
            integration_branch: None,
            delivery_prs: None,
            reviews: None,
            session_id: SessionId("session:archived".into()),
            archived_at: None,
            board_summary: None,
            outcome: ArchiveOutcome::Merged,
            files: vec![
                ArchiveFile {
                    id: "file-0".into(),
                    path: "/runs/s1/panes/rd/README.md".into(),
                    byte_size: "42".into(),
                    copied: true,
                },
                ArchiveFile {
                    id: "file-1".into(),
                    path: "/runs/s1/delivery.md".into(),
                    byte_size: "12".into(),
                    copied: true,
                },
            ],
            prs: Vec::new(),
            leftovers: Vec::new(),
            pending: Vec::new(),
            screens: Vec::new(),
            manager_screen: None,
            summary: Vec::new(),
        };
        let session_dirs = ["/runs/s1"];
        assert!(match_archive_file_rel_exact(&record, &session_dirs, "README.md").is_none());
        assert!(
            match_archive_file_rel_suffix_fallback(&record, &session_dirs, "README.md").is_none()
        );
        assert_eq!(
            match_archive_file_rel_exact(&record, &session_dirs, "panes/rd/README.md"),
            Some(ExplorerResolvedPath::ArchiveFile {
                file_id: "file-0".into(),
                path: "/runs/s1/panes/rd/README.md".into(),
                size_bytes: 42,
            })
        );
        assert_eq!(
            match_archive_file_rel_exact(&record, &session_dirs, "delivery.md"),
            Some(ExplorerResolvedPath::ArchiveFile {
                file_id: "file-1".into(),
                path: "/runs/s1/delivery.md".into(),
                size_bytes: 12,
            })
        );
        assert_eq!(
            match_archive_file_rel_suffix_fallback(&record, &[], "delivery.md"),
            Some(ExplorerResolvedPath::ArchiveFile {
                file_id: "file-1".into(),
                path: "/runs/s1/delivery.md".into(),
                size_bytes: 12,
            })
        );
    }

    #[test]
    fn prefix_matching_enforces_directory_boundaries_and_macos_private_fallback() {
        let mut root_a = fake_root("project", "core-a", true);
        root_a.entry.path = "/tmp/app".into();
        let mut root_nested = fake_root("session", "core-a", true);
        root_nested.entry.kind = ExplorerRootKind::Session;
        root_nested.entry.path = "/tmp/app/sub".into();
        let mut root_var = fake_root("agent:rd", "core-a", true);
        root_var.entry.path = "/var/folders/work".into();
        let roots = vec![root_a, root_nested, root_var];

        assert!(match_absolute_roots(&roots, "/tmp/app-secret/key").is_empty());
        let nested = match_absolute_roots(&roots, "/tmp/app/sub/doc.md");
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].0.entry.id, "session");
        assert_eq!(nested[0].1, "doc.md");

        let private_tmp = match_absolute_roots(&roots, "/private/tmp/app/file.txt");
        assert_eq!(private_tmp.len(), 1);
        assert_eq!(private_tmp[0].0.entry.id, "project");
        assert_eq!(private_tmp[0].1, "file.txt");

        let private_var = match_absolute_roots(&roots, "/private/var/folders/work/a.rs");
        assert_eq!(private_var.len(), 1);
        assert_eq!(private_var[0].0.entry.id, "agent:rd");
        assert_eq!(private_var[0].1, "a.rs");

        assert!(match_absolute_roots(&roots, "/private/tmp/app-secret/key").is_empty());
        assert_eq!(macos_private_alias("/home/user/repo"), None);
    }

    #[test]
    fn relative_base_resolution_tracks_in_root_and_escaped_paths() {
        let base = base_dir_segments(Some("oss-snapshot-preview/README.md")).unwrap();
        assert_eq!(base, ["oss-snapshot-preview"]);
        let (esc, segs) = apply_relative(base.clone(), 0, vec!["CONTRIBUTING.md".into()]);
        assert_eq!(esc, 0);
        assert_eq!(segs, ["oss-snapshot-preview", "CONTRIBUTING.md"]);

        let (esc, segs) = apply_relative(
            base,
            2,
            vec!["workspace".into(), "troupe".into(), "README.md".into()],
        );
        assert_eq!(esc, 1);
        assert_eq!(
            resolve_escaped_absolute("/home/u/runs/s1", esc, &segs),
            "/home/u/runs/workspace/troupe/README.md"
        );
        assert_eq!(
            base_dir_segments(Some("../escape")).err().unwrap().code,
            -32602
        );
        assert_eq!(
            base_dir_segments(Some("/abs/path")).err().unwrap().code,
            -32602
        );
    }
}
