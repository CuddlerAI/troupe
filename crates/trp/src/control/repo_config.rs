pub(super) mod export;
pub(super) mod status;
mod transfer;

use super::{Catalog, Fault, Kind, State, params};
use crate::{
    config::{
        path_is_local, primary_repository,
        repo::{
            Files, conflict,
            files::{self, Change, Reply},
            fingerprint,
        },
    },
    hc::Peer,
};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{cell::RefCell, path::Path, rc::Rc};
use troupe_contract::{
    config::{MachineCommands, ProjectConfig},
    domain::{Entity, Project},
    ids::MachineId,
    repo_config::RepoConfigMode,
};

pub(crate) fn commands<'a>(
    project: &'a Project,
    machine: &MachineId,
) -> Result<(Option<&'a str>, Option<&'a str>), Fault> {
    let config = &project.config;
    if project.repo_config_mode == RepoConfigMode::Local {
        return Ok(config.commands_for_machine(machine));
    }
    if let Some(MachineCommands::Override {
        prepare_command,
        cleanup_command,
    }) = config.machine_commands.get(&machine.0)
    {
        return Ok((prepare_command.as_deref(), cleanup_command.as_deref()));
    }
    let (prepare, cleanup) = config.commands_for_machine(machine);
    for (kind, command) in [("prepare", prepare), ("cleanup", cleanup)] {
        if let Some(command) = command.filter(|s| !s.trim().is_empty()) {
            let fingerprint = troupe_contract::openrpc::canonical_sha256(&json!(command));
            let approval = project
                .command_approvals
                .iter()
                .find(|approval| crate::config::repo::commands::name(approval.kind) == kind);
            if approval.is_none_or(|approval| {
                approval.fingerprint != fingerprint
                    || !matches!(
                        approval.status,
                        troupe_contract::repo_config::ProjectCommandStatus::Approved
                    )
            }) {
                require_approval(project, kind, command, &fingerprint, approval)?;
            }
        }
    }
    Ok((prepare, cleanup))
}

fn require_approval(
    project: &Project,
    kind: &str,
    command: &str,
    fingerprint: &str,
    approval: Option<&troupe_contract::repo_config::ProjectCommandApproval>,
) -> Result<(), Fault> {
    let status = approval
        .filter(|approval| approval.fingerprint == fingerprint)
        .map(|approval| serde_json::to_value(approval.status).unwrap_or(json!("pending")))
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "pending".into());
    let mut error = Fault::invalid(format!(
        "Repository {kind} command requires local approval ({status})"
    ));
    error.data = Some(
        json!({"projectId":project.id,"kind":kind,"status":status,"fingerprint":fingerprint,"commandPreview":command}),
    );
    Err(error)
}

#[derive(PartialEq)]
struct Target {
    path: String,
    core: Option<String>,
}

impl Target {
    fn new(state: &State, config: &ProjectConfig) -> Result<Option<Self>, Fault> {
        let repo = primary_repository(config)
            .ok_or_else(|| Fault::invalid("Register a primary repository".into()))?;
        let core = if path_is_local(Some(&repo.machine_id)) {
            None
        } else {
            let Some(id) = crate::db::machine_core(&state.store.db, &repo.machine_id)? else {
                return Ok(None);
            };
            let local = state
                .control_machine
                .as_ref()
                .and_then(|machine| machine.0.strip_prefix("machine:"))
                .or_else(|| state.skill_sync.local());
            (Some(id.as_str()) != local).then_some(id)
        };
        Ok(Some(Self {
            path: repo.path.clone(),
            core,
        }))
    }

    async fn remote(&self, core: &str, change: Option<Change>) -> Result<Reply> {
        let mut peer = match transfer::connect(core).await {
            Err(_) if change.is_none() => return Ok(Reply::Missing),
            result => result?,
        };
        transfer::request(&mut peer, core, &self.path, change).await
    }

    async fn read(&self) -> Result<Reply> {
        match &self.core {
            None => Ok(files::execute(Path::new(&self.path), None)),
            Some(core) => self.remote(core, None).await,
        }
    }

    async fn read_strict(&self) -> Result<Reply> {
        match &self.core {
            None => Ok(files::execute(Path::new(&self.path), None)),
            Some(core) => {
                let mut peer = transfer::connect(core).await?;
                transfer::request_strict(&mut peer, core, &self.path, None).await
            }
        }
    }

    async fn replace(&self, before: &Files, after: &Files, revision: u64) -> Result<(), Fault> {
        let change = Some(Change {
            expected: fingerprint(before),
            files: after.clone(),
        });
        let reply = if let Some(core) = &self.core {
            self.remote(core, change).await?
        } else {
            files::execute(Path::new(&self.path), change)
        };
        match reply {
            Reply::Saved => Ok(()),
            Reply::Invalid(reason) => Err(Fault::invalid(reason)),
            _ => Err(conflict(revision)),
        }
    }

    async fn create(&self, files: &Files) -> Result<Reply, Fault> {
        let reply = if let Some(core) = &self.core {
            let mut peer = transfer::connect(core).await.map_err(Fault::from)?;
            transfer::create(&mut peer, core, &self.path, files)
                .await
                .map_err(Fault::from)?
        } else {
            files::create(Path::new(&self.path), files).map_err(Fault::from)?
        };
        Ok(reply)
    }

    async fn remove_created(&self, expected: &str) -> Result<Reply, Fault> {
        if let Some(core) = &self.core {
            let mut peer = transfer::connect(core).await.map_err(Fault::from)?;
            transfer::remove(&mut peer, core, &self.path, expected)
                .await
                .map_err(Fault::from)
        } else {
            files::remove(Path::new(&self.path), expected).map_err(Fault::from)
        }
    }
}

pub(super) type Shared = Rc<RefCell<State>>;

type Response<T> = tokio::sync::oneshot::Sender<Result<T, Fault>>;

fn repo_lock(state: &Shared, project: &str) -> Rc<tokio::sync::Mutex<()>> {
    state
        .borrow()
        .session_operations
        .for_key(&format!("repo-config:{project}"))
}

pub(super) async fn serialized<T: 'static>(
    state: &Shared,
    project: String,
    operation: impl AsyncFnOnce(&Shared, &Response<T>) -> Result<T, Fault> + 'static,
) -> Result<T, Fault> {
    let lock = repo_lock(state, &project);
    let state = state.clone();
    let (reply, receiver) = tokio::sync::oneshot::channel();
    tokio::task::spawn_local(async move {
        let _guard = lock.lock().await;
        if !reply.is_closed() {
            let result = operation(&state, &reply).await;
            let _ = reply.send(result);
        }
    });
    receiver
        .await
        .context("Repository configuration operation stopped")?
}

struct Write {
    target: Target,
    project: String,
    baseline: String,
    open: bool,
    old: Files,
    new: Files,
    revision: u64,
}

impl Write {
    fn recheck(
        &self,
        state: &State,
        candidate: &Catalog,
        changed: &[String],
    ) -> Result<Catalog, Fault> {
        let mut latest = Catalog::read(&state.config)?;
        let target = Target::new(state, &candidate.project(&self.project)?.config)?;
        if latest.repo_revision(&self.project) != self.baseline
            || state.accepted.is_project_open(&self.project) != self.open
            || target.as_ref() != Some(&self.target)
        {
            return Err(conflict(self.revision));
        }
        latest.apply_repo_entries(candidate, changed)?;
        latest.validate_reload(&state.accepted)?;
        Ok(latest)
    }
}

pub(super) struct Save {
    catalog: Catalog,
    changed: Vec<String>,
    write: Option<Write>,
}

impl Save {
    pub(super) fn prepare(
        state: &State,
        previous: &Catalog,
        catalog: Catalog,
        changed: Vec<String>,
        project: &str,
        revision: u64,
    ) -> Result<Self, Fault> {
        catalog.validate_reload(&state.accepted)?;
        let write = match (previous.repo_files(project), catalog.repo_files(project)) {
            (Some(old), Some(new)) if old != new => Some(Write {
                target: Target::new(state, &catalog.project(project)?.config)?
                    .context("Primary Machine is not connected")?,
                project: project.to_owned(),
                baseline: previous.repo_revision(project),
                open: state.accepted.is_project_open(project),
                old: old.clone(),
                new: new.clone(),
                revision,
            }),
            _ => None,
        };
        Ok(Self {
            catalog,
            changed,
            write,
        })
    }

    pub(super) async fn commit<T>(
        self,
        state: &Shared,
        reply: &Response<T>,
        local: impl FnOnce(&mut State, Catalog, Vec<String>) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        let Some(write) = self.write else {
            return local(&mut state.borrow_mut(), self.catalog, self.changed);
        };
        write
            .target
            .replace(&write.old, &write.new, write.revision)
            .await?;
        let result = if reply.is_closed() {
            Err(Fault::invalid(
                "Repository configuration edit cancelled".into(),
            ))
        } else {
            let mut state = state.borrow_mut();
            write
                .recheck(&state, &self.catalog, &self.changed)
                .and_then(|latest| local(&mut state, latest, self.changed))
        };
        if let Err(error) = &result
            && let Err(rollback) = write
                .target
                .replace(&write.new, &write.old, write.revision)
                .await
        {
            return Err(Fault::from(anyhow::anyhow!(
                "{}; failed to restore .troupe: {}",
                error.message,
                rollback.message
            )));
        }
        result
    }
}

fn persist(
    state: &mut State,
    catalog: Catalog,
    mut changed: Vec<String>,
    update: impl FnOnce(&rusqlite::Transaction) -> Result<()>,
) -> Result<(), Fault> {
    catalog.validate_reload(&state.accepted)?;
    catalog.changed_repo_entries(&state.accepted, &mut changed);
    let commit = (!changed.is_empty())
        .then(|| catalog.commit_changes(&state.accepted, &changed))
        .transpose()?;
    state
        .publish_config_with(catalog, update)
        .map_err(|error| match commit {
            Some(commit) => commit.revert(error),
            None => error,
        })
}

fn attach(state: &mut State, mut catalog: Catalog, id: &str, reply: Reply) -> Result<(), Fault> {
    let (files, branch) = match reply {
        Reply::Loaded { files, branch } => (files, branch),
        Reply::Invalid(reason) => return Err(Fault::invalid(reason)),
        Reply::Missing => return Err(Fault::invalid("Missing .troupe/project.json".into())),
        _ => return Err(Fault::invalid("Cannot read .troupe/project.json".into())),
    };
    let changed = catalog.bind_repo(id, files, branch)?;
    let widgets = super::project_board::repo_widgets(&catalog, id)?;
    persist(state, catalog, changed, |tx| {
        super::project_board::reconcile_repo_approvals(tx, id, &widgets)
    })
}

pub(super) async fn restore(state: &Rc<RefCell<State>>) {
    let projects = state
        .borrow()
        .accepted
        .entities()
        .filter_map(|entry| match entry.ok()?.1 {
            Entity::Project { value } if value.repo_config_mode == RepoConfigMode::Repo => {
                Some(value)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    for project in projects {
        let target = Target::new(&state.borrow(), &project.config);
        let Ok(Some(target)) = target else { continue };
        let reply = match target.read().await {
            Ok(Reply::Loaded { files, branch }) => Reply::Loaded { files, branch },
            Ok(Reply::Invalid(reason)) => {
                eprintln!("Cannot load .troupe for {}: {reason}", project.id.0);
                continue;
            }
            Err(e) => {
                eprintln!("Cannot read .troupe for {}: {e}", project.id.0);
                continue;
            }
            _ => continue,
        };
        let mut s = state.borrow_mut();
        let catalog = s.accepted.clone();
        if let Err(e) = attach(&mut s, catalog, &project.id.0, reply) {
            eprintln!("Cannot apply .troupe for {}: {}", project.id.0, e.message);
        }
    }
}

pub(super) async fn refresh(state: &Shared, id: &str) -> Result<(), Fault> {
    let lock = repo_lock(state, id);
    let _guard = lock.lock().await;
    if state.borrow().accepted.project(id)?.repo_config_mode != RepoConfigMode::Repo {
        return Ok(());
    }
    read_and_bind(state, id, RepoConfigMode::Repo).await
}

pub(super) async fn reload(
    state: &Shared,
    input: troupe_contract::repo_config::ReloadRepoConfig,
) -> Result<Value, Fault> {
    let id = input.project_id.0.clone();
    let lock = repo_lock(state, &id);
    let _guard = lock.lock().await;
    read_and_bind(state, &id, RepoConfigMode::Repo).await?;
    Ok(json!(state.borrow().accepted.project(&id)?))
}

pub(super) async fn attach_existing(
    state: &Shared,
    input: troupe_contract::repo_config::RepoConfigTarget,
) -> Result<Value, Fault> {
    let id = input.project_id.0;
    serialized(state, id.clone(), async move |state, _| {
        read_and_bind(state, &id, RepoConfigMode::Local).await?;
        Ok(json!(state.borrow().accepted.project(&id)?))
    })
    .await
}

pub(super) async fn detach(
    state: &Shared,
    input: troupe_contract::repo_config::RepoConfigTarget,
) -> Result<Value, Fault> {
    let id = input.project_id;
    serialized(state, id.0.clone(), async move |state, _| {
        let mut state = state.borrow_mut();
        super::project_board::detach_repo_config(&mut state, &id)?;
        Ok(json!(state.accepted.project(&id.0)?))
    })
    .await
}

fn already_exists() -> Fault {
    let mut fault = Fault::invalid(
        "A .troupe directory already exists. Use existing .troupe/ to attach it.".into(),
    );
    fault.data = Some(json!({"hasDotTroupe":true}));
    fault
}

pub(super) async fn init(
    state: &Shared,
    input: troupe_contract::repo_config::InitRepoConfig,
) -> Result<Value, Fault> {
    let id = input.project_id.0.clone();
    serialized(state, id, async move |state, reply| {
        init_inner(state, input, reply).await
    })
    .await
}

async fn init_inner(
    state: &Shared,
    input: troupe_contract::repo_config::InitRepoConfig,
    reply: &Response<Value>,
) -> Result<Value, Fault> {
    let id = input.project_id.0.clone();
    let (target, files, baseline, old_rules) = {
        let state_ref = state.borrow();
        crate::control::project_board_recovery::recover(&state_ref.data, &state_ref.config)
            .map_err(Fault::from)?;
        let current = Catalog::read(&state_ref.config)?;
        let project = current.project(&id)?;
        if project.repo_config_mode != RepoConfigMode::Local {
            return Err(Fault::invalid(
                "Repository configuration is already enabled for this Project".into(),
            ));
        }
        let target = Target::new(&state_ref, &project.config)?
            .context("Primary Machine is not connected")?;
        let files = current.init_repo_files(&id)?;
        crate::config::repo::validate(&files)
            .map_err(|error| Fault::invalid(format!("Invalid .troupe configuration: {error:#}")))?;
        let (trial, _) = current.prepare_repo_binding(&id, files.clone(), None)?;
        super::project_board::repo_widgets(&trial, &id)?;
        let baseline = current.repo_revision(&id);
        let old_rules = current.get_project_rules_bytes(&id)?;
        (target, files, baseline, old_rules)
    };
    let existing = target
        .read_strict()
        .await
        .map_err(|error| Fault::invalid(format!("Cannot read .troupe: {error:#}")))?;
    match existing {
        Reply::Missing => {}
        Reply::Invalid(reason) => return Err(Fault::invalid(reason)),
        _ => return Err(already_exists()),
    }
    let warnings = crate::config::repo::validate(&files)
        .map_err(|error| Fault::invalid(format!("Invalid .troupe configuration: {error:#}")))?;
    if !input.confirm_repo_config_paths && !warnings.is_empty() {
        let mut fault =
            Fault::invalid("Confirm local absolute paths before writing .troupe".into());
        fault.data = Some(json!({"warnings": warnings}));
        return Err(fault);
    }
    let created = target.create(&files).await?;
    let Reply::Created {
        branch,
        fingerprint,
    } = created
    else {
        return Err(match created {
            Reply::Changed => already_exists(),
            Reply::Invalid(reason) => Fault::invalid(reason),
            _ => Fault::invalid("Cannot initialize .troupe".into()),
        });
    };
    let result = (|| -> Result<Value, Fault> {
        let mut state_ref = state.borrow_mut();
        let fresh = Catalog::read(&state_ref.config)?;
        let project = fresh.project(&id)?;
        if project.repo_config_mode != RepoConfigMode::Local || fresh.repo_revision(&id) != baseline
        {
            return Err(Fault::invalid(
                "Project changed while initializing repository configuration".into(),
            ));
        }
        let (catalog, changed) = fresh.prepare_repo_binding(&id, files.clone(), branch.clone())?;
        let widgets = super::project_board::repo_widgets(&catalog, &id)?;
        let config = catalog.project(&id)?.config;
        if reply.is_closed() {
            return Err(Fault::invalid(
                "Repository configuration initialization cancelled".into(),
            ));
        }
        persist(&mut state_ref, catalog, changed, |tx| {
            crate::config::repo::commands::approve_config(tx, &id, &config)?;
            super::project_board::approve_widgets(
                tx,
                &troupe_contract::ids::ProjectId(id.clone()),
                &widgets,
            )?;
            super::project_board::reconcile_repo_approvals(tx, &id, &widgets)
        })?;
        if let Err(error) = state_ref
            .accepted
            .detach_project_rules_link_with_body(&id, &old_rules)
        {
            let rollback = persist(
                &mut state_ref,
                fresh.clone(),
                fresh.project_related_ids(&id),
                |_| Ok(()),
            );
            if let Err(rollback) = rollback {
                return Err(Fault::invalid(format!(
                    "{}; failed to restore Local Project: {}",
                    error.message, rollback.message
                )));
            }
            return Err(error);
        }
        state_ref.changes.send_replace(state_ref.store.latest()?);
        Ok(json!(state_ref.accepted.project(&id)?))
    })();
    if let Err(error) = result {
        let rollback = target.remove_created(&fingerprint).await;
        if let Ok(Reply::Changed) | Err(_) = rollback {
            return Err(Fault::invalid(format!(
                "{}; failed to remove the newly created .troupe safely",
                error.message
            )));
        }
        return Err(error);
    }
    result
}

pub(super) async fn resolve_role(
    state: &Shared,
    input: troupe_contract::repo_config::ResolveRepoRole,
) -> Result<Value, Fault> {
    let id = input.project_id.0.clone();
    let lock = repo_lock(state, &id);
    let _guard = lock.lock().await;
    let mut state_ref = state.borrow_mut();
    let mut catalog = state_ref.accepted.clone();
    let project = catalog.project(&id)?;
    if project.repo_config_mode != RepoConfigMode::Repo {
        return Err(Fault::invalid(
            "Repository Role resolution requires a repository Project".into(),
        ));
    }
    let role = catalog
        .repo_role_statuses(&id)?
        .into_iter()
        .find(|role| role.role == input.role)
        .ok_or_else(|| Fault::invalid(format!("Unknown repository Role {}", input.role)))?;
    let mut created_role = None;
    let role_id = match input.action {
        troupe_contract::repo_config::ResolveRepoRoleAction::CreateGlobal => {
            if matches!(
                role.status,
                troupe_contract::repo_config::RepoRoleResolutionStatus::Matched
                    | troupe_contract::repo_config::RepoRoleResolutionStatus::Bound
            ) {
                return Err(Fault::invalid(
                    "This repository Role is already resolved".into(),
                ));
            }
            let stable = format!("role:{}", role.role);
            if catalog.stable_repo_role_id(&role.role).is_none() {
                catalog.stage_repo_role(
                    &stable,
                    role.name.as_deref().unwrap_or(&role.role),
                    role.writes_code,
                )?;
                created_role = Some(stable.clone());
            }
            Some(stable)
        }
        troupe_contract::repo_config::ResolveRepoRoleAction::BindExisting => {
            input.role_id.map(|id| id.0)
        }
        troupe_contract::repo_config::ResolveRepoRoleAction::ProjectOnly => None,
    };
    let project_only = matches!(
        input.action,
        troupe_contract::repo_config::ResolveRepoRoleAction::ProjectOnly
    );
    let mut changed = catalog.resolve_repo_role(&id, &input.role, role_id, project_only)?;
    if let Some(role_id) = created_role {
        changed.push(role_id);
    }
    persist(&mut state_ref, catalog, changed, |_| Ok(()))?;
    Ok(json!(state_ref.accepted.project(&id)?))
}

async fn read_and_bind(state: &Shared, id: &str, mode: RepoConfigMode) -> Result<(), Fault> {
    let (target, baseline) = {
        let state = state.borrow();
        let current = Catalog::read(&state.config)?;
        let project = current.project(id)?;
        if project.repo_config_mode != mode {
            let message = match mode {
                RepoConfigMode::Local => "Only a local Project can attach .troupe/",
                RepoConfigMode::Repo => "Only a repository Project can reload .troupe/",
            };
            return Err(Fault::invalid(message.into()));
        }
        let target =
            Target::new(&state, &project.config)?.context("Primary Machine is not connected")?;
        (target, current.repo_revision(id))
    };
    let reply = target
        .read_strict()
        .await
        .map_err(|error| Fault::invalid(format!("Cannot read .troupe for {id}: {error:#}")))?;
    let mut state = state.borrow_mut();
    let catalog = Catalog::read(&state.config)?;
    if catalog.repo_revision(id) != baseline || catalog.project(id)?.repo_config_mode != mode {
        return Err(conflict(0));
    }
    attach(&mut state, catalog, id, reply)
}

pub(super) async fn decide(
    state: &Shared,
    input: troupe_contract::repo_config::DecideCommandApproval,
) -> Result<Value, Fault> {
    let project_id = input.project_id.0.clone();
    let lock = repo_lock(state, &project_id);
    let _guard = lock.lock().await;
    decide_inner(state, input, &project_id).await
}

async fn decide_inner(
    state: &Shared,
    input: troupe_contract::repo_config::DecideCommandApproval,
    project_id: &str,
) -> Result<Value, Fault> {
    let target = {
        let state = state.borrow();
        let project = state.accepted.project(&input.project_id.0)?;
        if project.repo_config_mode != RepoConfigMode::Repo {
            return Err(Fault::invalid(
                "Command approvals require a repository Project".into(),
            ));
        }
        Target::new(&state, &project.config)?.context("Primary Machine is not connected")?
    };
    let (files, branch) = match target.read_strict().await.map_err(|error| {
        Fault::invalid(format!(
            "Cannot read .troupe for {}: {error:#}",
            input.project_id.0
        ))
    })? {
        Reply::Loaded { files, branch } => (files, branch),
        Reply::Invalid(reason) => return Err(Fault::invalid(reason)),
        Reply::Missing => {
            return Err(Fault {
                code: 1008,
                subject: None,
                message: "Missing .troupe/project.json. Reload the repository configuration."
                    .into(),
                data: Some(json!({"projectId":input.project_id})),
            });
        }
        _ => return Err(Fault::invalid("Cannot read .troupe/project.json".into())),
    };
    let mut state = state.borrow_mut();
    let mut catalog = Catalog::read(&state.config)?;
    let current = catalog.project(project_id)?;
    if current.repo_config_mode != RepoConfigMode::Repo
        || Target::new(&state, &current.config)?.as_ref() != Some(&target)
    {
        return Err(conflict(0));
    }
    let changed = catalog.bind_repo(project_id, files, branch)?;
    let project = catalog.project(&input.project_id.0)?;
    let command = match input.kind {
        troupe_contract::repo_config::ProjectCommandKind::Prepare => {
            project.config.prepare_command.as_deref()
        }
        troupe_contract::repo_config::ProjectCommandKind::Cleanup => {
            project.config.cleanup_command.as_deref()
        }
    }
    .filter(|command| !command.trim().is_empty());
    let current_fingerprint = command.map(crate::config::repo::commands::fingerprint);
    if current_fingerprint.as_deref() != Some(input.fingerprint.as_str()) {
        return Err(Fault {
            code: 1008,
            subject: None,
            message: "The repository command changed. Reload .troupe before deciding.".into(),
            data: Some(json!({
                "projectId": input.project_id,
                "kind": input.kind,
                "fingerprint": current_fingerprint,
            })),
        });
    }
    let widgets = super::project_board::repo_widgets(&catalog, project_id)?;
    persist(&mut state, catalog, changed, |tx| {
        super::project_board::reconcile_repo_approvals(tx, project_id, &widgets)?;
        crate::config::repo::commands::decide_current(tx, &input, command.unwrap_or_default())
    })?;
    Ok(json!(state.accepted.project(project_id)?))
}

pub(super) async fn create(state: &Rc<RefCell<State>>, req: &Value) -> Result<Value, Fault> {
    let input: troupe_contract::params::NewProject = params(req)?;
    let args = json!(input.config);
    let target = if input.use_repo_config {
        Target::new(&state.borrow(), &input.config)?
    } else {
        None
    };
    let detected = match target {
        Some(target) => target.read().await.map_err(|_| {
            Fault::invalid("Cannot read .troupe. Check trp on the primary Machine.".into())
        })?,
        None => Reply::Missing,
    };
    let mut s = state.borrow_mut();
    let mut catalog = Catalog::read(&s.config)?;
    let id = match detected {
        reply @ Reply::Loaded { .. } => {
            let id = catalog.stage_repo_project(args)?;
            attach(&mut s, catalog, &id, reply)?;
            id
        }
        Reply::Invalid(reason) => return Err(Fault::invalid(reason)),
        Reply::Missing => {
            let created = catalog.run_without_write(Kind::Project, "create", &args)?;
            let id = created["id"]
                .as_str()
                .context("Missing Project ID")?
                .to_owned();
            persist(&mut s, catalog, vec![id.clone()], |_| Ok(()))?;
            id
        }
        _ => return Err(conflict(0)),
    };
    Ok(json!(s.accepted.project(&id)?))
}

pub(super) async fn change(
    state: &Shared,
    kind: Kind,
    op: &str,
    args: &Value,
) -> Result<Option<Value>, Fault> {
    let key = if op == "create" {
        &args["projectId"]
    } else {
        &args["id"]
    };
    let Some(key) = key.as_str() else {
        return Ok(None);
    };
    let project = Catalog::read(&state.borrow().config)?.repo_project_id(key);
    let Some(project) = project else {
        return Ok(None);
    };
    let key = key.to_owned();
    let op = op.to_owned();
    let args = args.clone();
    serialized(state, project.clone(), async move |state, reply| {
        let (id, save, edits) = {
            let mut s = state.borrow_mut();
            let previous = if s.read_config().is_err() {
                Catalog::read(&s.config)?
            } else {
                s.accepted.clone()
            };
            if previous.repo_project_id(&key).as_ref() != Some(&project) {
                return Err(conflict(0));
            }
            let mut catalog = previous.clone();
            super::sessions::check_profile_edit(&s, &catalog, kind, &op, &args)?;
            let saved = catalog.run_without_write(kind, &op, &args)?;
            let (id, changed) = if op == "create" {
                let id = saved["id"]
                    .as_str()
                    .context("Missing created ID")?
                    .to_owned();
                let mut changed = catalog.rebind(&project)?;
                if !changed.contains(&id) {
                    changed.push(id.clone());
                }
                (id, changed)
            } else {
                let id = key;
                let mut changed = vec![id.clone()];
                catalog.project_repo_changes(
                    &previous,
                    &project,
                    &mut changed,
                    None,
                    args["confirmRepoConfigPaths"] == true,
                )?;
                (id, changed)
            };
            let edits = if kind == Kind::Project && op == "update" {
                Some((previous.project(&id)?.config, catalog.project(&id)?.config))
            } else {
                None
            };
            (
                id,
                Save::prepare(&s, &previous, catalog, changed, &project, 0)?,
                edits,
            )
        };
        save.commit(state, reply, move |s, catalog, changed| {
            persist(s, catalog, changed, |tx| {
                if let Some((before, after)) = edits {
                    crate::config::repo::commands::approve_edits(tx, &id, &before, &after)?;
                }
                Ok(())
            })?;
            s.accepted.repo_value(&id).map(Some)
        })
        .await
    })
    .await
}
