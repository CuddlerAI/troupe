use super::*;
use crate::config::{Catalog, primary_repository};
use crate::control::project_metrics;
use crate::prepare::DirectoryResponse;
use crate::project_branches::{Operation, Reply};
use troupe_contract::{
    config::ProjectConfig,
    domain::Entity,
    params::{DotTroupeRoleSummary, DotTroupeSummary},
};

pub(super) fn plain_folder(state: &State, project: &Project) -> Result<bool> {
    if let Some(repo) = primary_repository(&project.config)
        && let Some(core) = crate::db::machine_core(&state.store.db, &repo.machine_id)?
        && let Some(kind) =
            crate::db::cached_directory_kind(&state.store.db, &core, Path::new(&repo.path))?
    {
        return Ok(matches!(kind, crate::prepare::DirectoryKind::Plain));
    }
    Ok(project.directory_kind == Some(DirectoryKind::Plain))
}

pub(super) fn on_primary(state: &State, primary: &MachineId, target: &MachineId) -> Result<bool> {
    if primary == target {
        return Ok(true);
    }
    let db = &state.store.db;
    let core = crate::db::machine_core(db, primary)?;
    Ok(core.is_some() && core == crate::db::machine_core(db, target)?)
}

pub(super) fn check_plain_target(
    state: &State,
    primary: &MachineId,
    target: &MachineId,
) -> Result<(), Fault> {
    if !on_primary(state, primary, target)? {
        return Err(Fault::invalid(format!(
            "Cross-Machine execution requires a Git repository. This plain folder runs on the primary Machine {}. Select a CLI Profile on that Machine instead of {}.",
            primary.0, target.0
        )));
    }
    Ok(())
}

pub(in crate::control) fn check_profile_order(
    state: &State,
    catalog: &Catalog,
    project_id: &ProjectId,
    profiles: impl IntoIterator<Item = CliProfileId>,
) -> Result<(), Fault> {
    let project = catalog.project(&project_id.0)?;
    if plain_folder(state, &project)? {
        let primary = &project.config.primary_machine_id;
        for id in profiles {
            let profile = catalog.profile(&id.0)?;
            check_plain_target(
                state,
                primary,
                resolve_profile_machine(&profile.config, primary),
            )?;
        }
    }
    Ok(())
}

pub(in crate::control) fn check_profile_edit(
    state: &State,
    catalog: &Catalog,
    kind: crate::config::Kind,
    op: &str,
    args: &Value,
) -> Result<(), Fault> {
    use crate::config::Kind;
    if !matches!(kind, Kind::Manager | Kind::Team) || !matches!(op, "create" | "update") {
        return Ok(());
    }
    let project = if op == "create" {
        decode(args["projectId"].clone())?
    } else {
        let id: String = decode(args["id"].clone())?;
        if kind == Kind::Manager {
            catalog.manager(&id)?.project_id
        } else {
            catalog
                .team(&id)?
                .project_id
                .context("Team has no Project")?
        }
    };
    let order = if kind == Kind::Manager {
        decode::<troupe_contract::config::ManagerConfig>(args["config"].clone())?.cli_order
    } else {
        decode::<troupe_contract::config::TeamConfig>(args["config"].clone())?
            .roles
            .into_iter()
            .flat_map(|role| role.cli_order)
            .collect()
    };
    check_profile_order(state, catalog, &project, order)
}

fn archived_sessions(
    state: &State,
    catalog: &Catalog,
    id: &ProjectId,
) -> Result<Vec<(SessionId, ShortId)>, Fault> {
    let managers: Vec<_> = catalog
        .project_managers(id)?
        .into_iter()
        .map(|m| m.id)
        .collect();
    let mut query = state.store.db.prepare(
        "SELECT s.value FROM runtime_entities s LEFT JOIN session_locations l ON l.id=s.id
         WHERE s.kind='session' AND (l.project=?1 OR json_extract(s.value,'$.managerId') IN
            (SELECT value FROM json_each(?2))) ORDER BY s.id",
    )?;
    let mut sessions = Vec::new();
    for row in query.query_map(params![id.0, json!(managers).to_string()], |r| {
        r.get::<_, String>(0)
    })? {
        let session: Session = serde_json::from_str(&row?).map_err(anyhow::Error::from)?;
        if !matches!(session.phase, SessionPhase::Archived) {
            return Err(Fault::invalid(format!(
                "Project has an unarchived Session '{}'. Archive all tasks before closing or removing the Project.",
                session.name
            )));
        }
        sessions.push((session.id, session.manager_short_id));
    }
    Ok(sessions)
}

pub(super) async fn set_closed(
    state: &Shared,
    id: &ProjectId,
    closed: bool,
) -> Result<Value, Fault> {
    let inventory = state.borrow().inventory_lock.clone();
    let _guard = inventory.lock().await;
    let (project, shells) = {
        let mut s = state.borrow_mut();
        let catalog = Catalog::read(&s.config)?;
        catalog.project(&id.0)?;
        catalog.validate()?;
        let shells = if closed {
            archived_sessions(&s, &catalog, id)?;
            project_terminals::list(&s.store.db, id)?
        } else {
            Vec::new()
        };
        s.publish_config_with(catalog, |tx| {
            if closed {
                tx.execute(
                    "INSERT OR IGNORE INTO project_closed(project_id,closed_at) VALUES(?,unixepoch())",
                    [&id.0],
                )?;
                project_terminals::remove(tx, &shells)?;
            } else {
                tx.execute("DELETE FROM project_closed WHERE project_id=?", [&id.0])?;
            }
            Ok(())
        })?;
        if closed {
            s.stop_project_metrics(id);
        }
        (s.accepted.project(&id.0)?, shells)
    };
    project_terminals::stop_all(&shells).await;
    Ok(json!(project))
}

pub(super) async fn delete(state: &Shared, id: &ProjectId) -> Result<Value, Fault> {
    let sessions = {
        let s = state.borrow();
        let mut catalog = Catalog::read(&s.config)?;
        catalog.project(&id.0)?;
        let sessions = archived_sessions(&s, &catalog, id)?;
        catalog.prepare_project_delete(&id.0)?;
        sessions
    };
    plugins::cleanup_project(state, id).await?;
    for (session_id, short) in sessions {
        delete_archived_session(state, &session_id, &short).await?;
    }
    let inventory = state.borrow().inventory_lock.clone();
    let _guard = inventory.lock().await;
    let shells = {
        let mut s = state.borrow_mut();
        let mut catalog = Catalog::read(&s.config)?;
        let shells = project_terminals::list(&s.store.db, id)?;
        let commit = catalog.delete_project(&id.0)?;
        s.publish_config_with(catalog, |tx| project_terminals::remove(tx, &shells))
            .map_err(|error| commit.revert(error))?;
        s.stop_project_metrics(id);
        shells
    };
    project_terminals::stop_all(&shells).await;
    Ok(Value::Null)
}

fn browser_core(state: &State, machine_id: &MachineId) -> Result<String, Fault> {
    if state.control_machine.as_ref() != Some(machine_id) {
        let machine = state
            .store
            .machines()?
            .into_iter()
            .find(|machine| machine.id == *machine_id)
            .ok_or_else(|| Fault::invalid(format!("Machine {} is not registered", machine_id.0)))?;
        if !matches!(machine.connection, Connection::Online) {
            return Err(Fault::invalid(format!(
                "Machine {} is disconnected",
                machine_id.0
            )));
        }
    }
    Ok(identity(state, machine_id)
        .with_context(|| format!("Machine {} is disconnected", machine_id.0))?)
}

async fn directory_command<T: DeserializeOwned>(
    state: &Shared,
    machine_id: &MachineId,
    core: &str,
    argv: &[&str],
) -> Result<T, Fault> {
    const TIMEOUT: Duration = Duration::from_secs(5);
    let local = state
        .borrow()
        .control_machine
        .as_ref()
        .is_some_and(|id| id == machine_id || id.0.strip_prefix("machine:") == Some(core));
    let on = (!local).then_some(core);
    let offline = || format!("Machine {} is disconnected", machine_id.0);
    let mut peer = Peer::bounded(TIMEOUT).await.with_context(offline)?;
    let output = peer
        .call(
            "machine.exec",
            json!({"on":on, "argv":argv, "timeout":TIMEOUT.as_secs()}),
        )
        .await
        .with_context(offline)?;
    let output = exec_output(output)?;
    Ok(serde_json::from_str(&output).context("Invalid directory command result")?)
}

async fn browser_command<T: DeserializeOwned>(
    state: &Shared,
    machine_id: &MachineId,
    argv: &[&str],
) -> Result<T, Fault> {
    let core = browser_core(&state.borrow(), machine_id)?;
    match directory_command(state, machine_id, &core, argv).await? {
        DirectoryResponse::Success(value) => Ok(value),
        DirectoryResponse::Invalid { invalid_input } => Err(Fault::invalid(invalid_input)),
    }
}

fn branch_fault(kind: &str, message: &str) -> Fault {
    Fault {
        data: Some(json!({"kind":kind})),
        ..Fault::invalid(message.into())
    }
}

pub(super) async fn list_branches(
    state: &Shared,
    input: ListBranchesParams,
) -> Result<Value, Fault> {
    let project = state.borrow().accepted.project(&input.project_id.0)?;
    let op = Operation::List {
        integration: project.config.integration_branch.clone(),
        fetch: input.fetch,
    };
    branch_command(state, &project, input.machine_id, input.repository, op).await
}

pub(super) async fn create_branch(
    state: &Shared,
    input: CreateBranchParams,
) -> Result<Value, Fault> {
    let project = state.borrow().accepted.project(&input.project_id.0)?;
    let op = Operation::Create {
        name: input.name,
        base_ref: input.base_ref,
        push: input.push,
    };
    branch_command(state, &project, input.machine_id, input.repository, op).await
}

pub(super) async fn push_branch(state: &Shared, input: PushBranchParams) -> Result<Value, Fault> {
    let project = state.borrow().accepted.project(&input.project_id.0)?;
    let op = Operation::Push { name: input.name };
    branch_command(state, &project, input.machine_id, input.repository, op).await
}

async fn branch_command(
    state: &Shared,
    project: &Project,
    machine: Option<MachineId>,
    repository: Option<String>,
    op: Operation,
) -> Result<Value, Fault> {
    let machine = machine
        .as_ref()
        .unwrap_or(&project.config.primary_machine_id);
    let offline = || branch_fault("machineOffline", "Primary machine is offline.");
    let unavailable = || {
        branch_fault(
            "repositoryUnavailable",
            "The selected Git repository is unavailable.",
        )
    };
    let (core, path) = {
        let state = state.borrow();
        let core = crate::db::machine_core(&state.store.db, machine)?;
        let local = state.control_machine.as_ref().is_some_and(|id| {
            id == machine
                || core
                    .as_deref()
                    .is_some_and(|core| id.0.strip_prefix("machine:") == Some(core))
        });
        if !local {
            let machines = state.store.machines()?;
            let target = machines
                .iter()
                .find(|m| &m.id == machine || (core.is_some() && m.hc_machine_id == core));
            if let Some(target) = target {
                if !matches!(target.connection, Connection::Online) {
                    return Err(offline());
                }
            } else if core.is_none()
                || !project
                    .config
                    .repositories
                    .iter()
                    .any(|r| &r.machine_id == machine)
            {
                return Err(Fault::invalid("Machine is not registered.".into()));
            }
        }
        let core = core.ok_or_else(offline)?;
        let path = match repository {
            Some(path) => path,
            None => project_repository_on(&state, project, &core)?.ok_or_else(unavailable)?,
        };
        (core, path)
    };
    if !Path::new(&path).is_absolute() || path.chars().any(char::is_control) {
        return Err(unavailable());
    }
    let mut peer = Peer::bounded(Duration::from_secs(65)).await?;
    let MachineRoute::Address(on) = available_route(state, &mut peer, &core).await? else {
        return Err(offline());
    };
    let argv = [
        "trp",
        "project-branches",
        &path,
        &serde_json::to_string(&op).map_err(anyhow::Error::from)?,
    ];
    let output = peer
        .call("machine.exec", json!({"on":on, "argv":argv, "timeout":60}))
        .await?;
    match serde_json::from_str(&exec_output(output)?).context("Invalid branch command result")? {
        Reply::List(list) => {
            if list.has_origin && matches!(op, Operation::List { fetch: true, .. }) {
                project_metrics::branches_changed(state, &project.id, &core, &path, None);
            }
            Ok(json!(list))
        }
        Reply::Write(result) => {
            if let Operation::Create { name, .. } = &op {
                project_metrics::branches_changed(state, &project.id, &core, &path, Some(name));
            }
            Ok(json!(result))
        }
        Reply::Unavailable => Err(unavailable()),
        Reply::Rejected(reason) => Err(Fault::invalid(reason)),
    }
}

pub(super) async fn list_directories(
    state: &Shared,
    input: ListDirectoriesParams,
) -> Result<DirectoryListResult, Fault> {
    let mut argv = vec!["trp", "list-directories"];
    if let Some(path) = input.path.as_deref().filter(|path| !path.is_empty()) {
        if path.chars().any(char::is_control) {
            return Err(Fault::invalid(
                "Directory path cannot contain control characters".into(),
            ));
        }
        argv.push(path);
    }
    if let Some(query) = crate::prepare::directory_query(input.query.as_deref())
        .map_err(|error| Fault::invalid(error.to_string()))?
    {
        argv.extend(["--query", query]);
    }
    browser_command(state, &input.machine_id, &argv).await
}

pub(super) async fn create_directory(
    state: &Shared,
    input: CreateDirectoryParams,
) -> Result<DirectoryEntry, Fault> {
    crate::prepare::validate_create_directory(&input.parent_path, &input.name)
        .map_err(|error| Fault::invalid(error.to_string()))?;
    let argv = ["trp", "create-directory", &input.parent_path, &input.name];
    browser_command(state, &input.machine_id, &argv).await
}

pub(super) async fn probe(
    state: &Shared,
    input: ProbeDirectoryParams,
) -> Result<DirectoryProbeResult, Fault> {
    probe_directory(state, input, true).await
}

async fn probe_directory(
    state: &Shared,
    input: ProbeDirectoryParams,
    include_repo_config: bool,
) -> Result<DirectoryProbeResult, Fault> {
    if input.path.trim().is_empty() || input.path.chars().any(char::is_control) {
        return Err(Fault::invalid(
            "Directory path cannot be empty or contain control characters".into(),
        ));
    }
    let offline = || format!("Machine {} is disconnected", input.machine_id.0);
    let core = {
        let state = state.borrow();
        if state.store.machines()?.iter().any(|machine| {
            machine.id == input.machine_id && matches!(machine.connection, Connection::Offline)
        }) {
            return Err(Fault::invalid(offline()));
        }
        identity(&state, &input.machine_id).with_context(offline)?
    };
    let mut argv = vec!["trp", "probe-directory", &input.path, "probe"];
    if !include_repo_config {
        argv.push("--skip-repo-config");
    }
    let probed: crate::prepare::DirectoryProbe =
        directory_command(state, &input.machine_id, &core, &argv).await?;
    crate::db::record_directory_kind(
        &state.borrow().store.db,
        &core,
        Path::new(&input.path),
        probed.kind,
    )?;
    let kind = probed.kind.existing();
    let dot_troupe = probed
        .dot_troupe
        .as_ref()
        .map(|raw| dot_troupe_summary(state, raw));
    Ok(DirectoryProbeResult {
        exists: kind.is_some(),
        kind,
        branch: probed.branch,
        has_dot_troupe: probed.dot_troupe.is_some(),
        dot_troupe,
    })
}

fn dot_troupe_summary(state: &Shared, raw: &Value) -> DotTroupeSummary {
    let error = raw["error"].as_str().map(str::to_owned);
    let role_values = raw["roles"].as_array().cloned().unwrap_or_default();
    let globals = state
        .borrow()
        .accepted
        .entities()
        .filter_map(|entry| match entry.ok()?.1 {
            Entity::Role { value } => Some(value),
            _ => None,
        })
        .collect::<Vec<_>>();
    let roles = role_values
        .iter()
        .filter_map(|role| {
            let slug = role["role"].as_str()?.to_owned();
            let name = role["name"].as_str().map(str::to_owned);
            let matched = globals
                .iter()
                .find(|global| global.id.0 == format!("role:{slug}"))
                .or_else(|| {
                    let name = name.as_deref().unwrap_or(&slug);
                    globals
                        .iter()
                        .find(|global| global.config.name.eq_ignore_ascii_case(name))
                });
            Some(DotTroupeRoleSummary {
                role: slug,
                name,
                writes_code: role["writesCode"].as_bool().unwrap_or(true),
                has_global_role: matched.is_some(),
                matched_role_id: matched.map(|role| role.id.clone()),
            })
        })
        .collect::<Vec<_>>();
    let mut error = error;
    let mut seen = std::collections::BTreeMap::new();
    for role in &roles {
        if let Some(id) = &role.matched_role_id
            && let Some(previous) = seen.insert(id.0.clone(), role.role.clone())
            && previous != role.role
        {
            error = Some(format!(
                "Repository Role slugs '{}' and '{}' both map to global Role {}",
                previous, role.role, id.0
            ));
        }
    }
    DotTroupeSummary {
        name: raw["name"].as_str().map(str::to_owned),
        integration_branch: raw["integrationBranch"].as_str().map(str::to_owned),
        tracker_url: raw["trackerUrl"].as_str().map(str::to_owned),
        role_count: raw["roleCount"].as_u64().unwrap_or(roles.len() as u64) as usize,
        roles,
        has_rules: raw["hasRules"].as_bool().unwrap_or(false),
        has_manager: raw["hasManager"].as_bool().unwrap_or(false),
        has_dashboard: raw["hasDashboard"].as_bool().unwrap_or(false),
        pending_commands_count: raw["pendingCommandsCount"].as_u64().unwrap_or(0) as usize,
        error,
    }
}

pub(in crate::control) async fn ensure_board_directory(
    state: &Shared,
    project: &ProjectId,
) -> Result<()> {
    let input = {
        let state = state.borrow();
        let Ok(project) = state.accepted.project(&project.0) else {
            return Ok(());
        };
        let Some(repo) = primary_repository(&project.config) else {
            return Ok(());
        };
        let Some(core) = crate::db::machine_core(&state.store.db, &repo.machine_id)? else {
            return Ok(());
        };
        if crate::db::cached_directory_kind(&state.store.db, &core, Path::new(&repo.path))?
            .is_some()
        {
            return Ok(());
        }
        ProbeDirectoryParams {
            machine_id: repo.machine_id.clone(),
            path: repo.path.clone(),
        }
    };
    let result = probe_directory(state, input, false)
        .await
        .map_err(|fault| anyhow::anyhow!(fault.message))?;
    if result.exists {
        state
            .borrow_mut()
            .read_config()
            .map_err(|fault| anyhow::anyhow!(fault.message))?;
    }
    Ok(())
}

pub(in crate::control) async fn probe_project_change(
    state: &Shared,
    method: &str,
    req: &Value,
) -> Result<(), Fault> {
    let (id, config): (Option<ProjectId>, ProjectConfig) = if method == "project.update" {
        let update: troupe_contract::repo_config::RepoConfigUpdate<ProjectId, ProjectConfig> =
            super::super::params(req)?;
        (Some(update.id), update.config)
    } else {
        let create: troupe_contract::params::NewProject = super::super::params(req)?;
        (None, create.config)
    };
    if id.is_some()
        && !config.integration_branch.is_empty()
        && crate::prepare::invalid_branch_name(&config.integration_branch)
    {
        return Err(Fault::invalid(
            "integrationBranch must be a valid Git branch name.".into(),
        ));
    }
    let Some(repo) = primary_repository(&config) else {
        return Ok(());
    };
    if repo.path.trim().is_empty() || repo.path.chars().any(char::is_control) {
        return Err(Fault::invalid(
            "Directory path cannot be empty or contain control characters".into(),
        ));
    }
    {
        let state = state.borrow();
        let Some(core) = crate::db::machine_core(&state.store.db, &repo.machine_id)? else {
            return Ok(());
        };
        let changed = id
            .and_then(|id| state.accepted.project(&id.0).ok())
            .is_some_and(|old| {
                primary_repository(&old.config)
                    .is_none_or(|prev| prev.machine_id != repo.machine_id || prev.path != repo.path)
            });
        if !changed
            && crate::db::cached_directory_kind(&state.store.db, &core, Path::new(&repo.path))?
                .is_some()
        {
            return Ok(());
        }
    }
    let input = ProbeDirectoryParams {
        machine_id: repo.machine_id.clone(),
        path: repo.path.clone(),
    };
    if let Err(fault) = probe_directory(state, input, false).await {
        eprintln!(
            "Directory probe failed while saving Project: {}",
            fault.message
        );
    }
    Ok(())
}
