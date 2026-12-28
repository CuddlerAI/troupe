use super::*;
use crate::prepare::{DirectoryKind, DirectoryProbe, Plan, Resource};
use troupe_contract::{
    board::{BoardEventKind, BoardFact, BoardReference, BoardReferenceKind},
    conversation::ConversationContent,
};

#[path = "secondary_preparation.rs"]
mod secondary;
pub(super) use secondary::{SecondaryPreparation, prepare_secondary};

pub(super) use crate::db::{cached_directory_kind, record_directory_kind};

pub(super) async fn probe_plain_directory_on(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
    repository: &Path,
    project_dir: &str,
) -> bool {
    let Ok(raw) = exec(
        peer,
        on,
        json!(["trp", "probe-directory", repository, project_dir]),
    )
    .await
    else {
        return false;
    };
    let Ok(probed) = serde_json::from_str::<DirectoryProbe>(&raw) else {
        return false;
    };
    let _ = record_directory_kind(&state.borrow().store.db, core, repository, probed.kind);
    matches!(probed.kind, DirectoryKind::Plain)
}

pub(super) async fn probe_plain_directory(
    state: &Shared,
    core: &str,
    repository: &Path,
    project_dir: &str,
) -> bool {
    let Ok(mut peer) = Peer::bounded(Duration::from_secs(5)).await else {
        return false;
    };
    let Ok(on) = route(&mut peer, core).await else {
        return false;
    };
    probe_plain_directory_on(
        state,
        &mut peer,
        on.as_deref(),
        core,
        repository,
        project_dir,
    )
    .await
}

pub(super) fn agent_name(role: &Role, index: u16) -> String {
    let name = role.config.name.to_lowercase();
    let stem = if name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        && !name.is_empty()
    {
        name
    } else {
        format!(
            "role-{}",
            role.id
                .0
                .as_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        )
    };
    if index == 1 {
        stem
    } else {
        format!("{stem}{index}")
    }
}
fn layout(ids: &[PaneId]) -> Option<Layout> {
    match ids {
        [] => None,
        [id] => Some(Layout::Leaf {
            pane_id: id.clone(),
        }),
        _ => {
            let (first, second) = ids.split_at(ids.len() / 2);
            Some(Layout::Split {
                direction: SplitDirection::Horizontal,
                ratio: 0.5,
                first: Box::new(layout(first)?),
                second: Box::new(layout(second)?),
            })
        }
    }
}
pub(super) fn first_machine(
    state: &State,
    project: &Project,
    worktree_primary: &MachineId,
    profiles: &[CliProfile],
    order: &[CliProfileId],
) -> Result<MachineId> {
    let fallback = if profiles
        .iter()
        .any(|p| p.config.machine_id.is_some() && order.contains(&p.id))
    {
        &project.config.primary_machine_id
    } else {
        worktree_primary
    };
    let machine = profile_order::select(state, fallback, profiles, order, 0)?
        .selected
        .map_or(fallback, |(_, p)| {
            troupe_contract::config::resolve_profile_machine(&p.config, fallback)
        });
    Ok(if machine != worktree_primary
        && projects::on_primary(state, worktree_primary, machine)?
        && projects::plain_folder(state, project)?
    {
        worktree_primary
    } else {
        machine
    }
    .clone())
}

pub(super) async fn start(
    state: &Shared,
    input: NewWorktree,
    request_id: Option<&str>,
) -> Result<Worktree, Fault> {
    let project_id = {
        let state = state.borrow();
        let session: Session = store::get(&state.store.db, "session", &input.session_id.0)?;
        state.accepted.manager(&session.manager_id.0)?.project_id
    };
    crate::control::repo_config::refresh(state, &project_id.0).await?;
    let mut s = state.borrow_mut();
    let mut session: Session = store::get(&s.store.db, "session", &input.session_id.0)?;
    if manager_starting(&session) {
        return Err(Fault::invalid("Manager starting. Please wait.".into()));
    }
    if let Some(id) = &session.worktree_id {
        if let Some(req) = request_id
            && s.store
                .db
                .query_row(
                    "SELECT request_id IS ? FROM preparations WHERE id=?",
                    params![req, id.0],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(anyhow::Error::from)?
        {
            return Ok(store::get(&s.store.db, "worktree", &id.0)?);
        }
        return Err(Fault::invalid("Session already bound to a Worktree".into()));
    }
    if !matches!(session.phase, SessionPhase::Draft) {
        return Err(Fault::invalid(
            "Only draft Sessions can start a Worktree".into(),
        ));
    }
    if input.name.is_empty()
        || input.name.len() > 64
        || !input
            .name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(Fault::invalid(
            "Short names accept letters, digits, hyphens and underscores (64 bytes maximum)".into(),
        ));
    }
    s.read_config()?;
    let manager = s.accepted.manager(&session.manager_id.0)?;
    let project = s.accepted.project(&manager.project_id.0)?;
    let team_id = input.team_id.unwrap_or_else(|| session.team_id.clone());
    let frozen = s.accepted.freeze_team(&team_id.0, &project.id.0)?;
    let skills = crate::control::skills::resolve_roles(&s.accepted, &frozen);
    let primary = input
        .primary_machine_id
        .unwrap_or_else(|| project.config.primary_machine_id.clone());
    let (prepare, cleanup) = crate::control::repo_config::commands(&project, &primary)?;
    let location = project
        .config
        .repositories
        .iter()
        .find(|r| r.machine_id == primary);
    if location.is_none() && primary == project.config.primary_machine_id {
        return Err(Fault::invalid(
            "Register a repository on the primary Machine".into(),
        ));
    }
    let repository = location
        .map(|r| Path::new(&r.path))
        .unwrap_or(Path::new(""));
    let core = identity(&s, &primary)?;
    let number = session
        .id
        .0
        .strip_prefix("session:")
        .context("invalid Session ID")?
        .to_owned();
    let (session_dir, control_id): (String, String) = s
        .store
        .db
        .query_row(
            "SELECT directory,control_id FROM session_locations WHERE id=?",
            [&session.id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(anyhow::Error::from)?;
    let project_dir = Path::new(&session_dir)
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .context("invalid Session path")?
        .into();
    let id = WorktreeId(format!("wt:{}", channels::random_id()?));
    let mut agents = Vec::new();
    let mut names = std::collections::HashSet::new();
    let mut leaves = Vec::new();
    let plain_directory = matches!(
        cached_directory_kind(&s.store.db, &core, repository)?,
        Some(DirectoryKind::Plain)
    );
    let placements = frozen
        .team
        .config
        .roles
        .iter()
        .map(|member| {
            first_machine(
                &s,
                &project,
                &primary,
                &frozen.cli_profiles,
                &member.cli_order,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let tx = s
        .store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut started = BoardFact::new(
        BoardEventKind::WorktreeStarted,
        format!("Started {}", input.name),
    );
    started.from = Some(session.manager_id.0.clone());
    started.to = Some(id.0.clone());
    started.packet = Some(team_id.0.clone());
    for ((member, role), target) in frozen
        .team
        .config
        .roles
        .iter()
        .zip(&frozen.roles)
        .zip(placements)
    {
        for index in 1..=member.count {
            let agent = agent_name(role, index);
            if !names.insert(agent.clone()) {
                return Err(Fault::invalid(format!(
                    "Duplicate Team Role instance name {agent}"
                )));
            }
            if role.config.writes_code && target == primary {
                agents.push(agent.clone())
            }
            let pane_id = PaneId(format!("pane:{}", channels::random_id()?));
            leaves.push(pane_id.clone());
            let pane = Pane {
                id: pane_id.clone(),
                short_id: channels::allocate(&tx, channels::Owner::Pane(&pane_id))?,
                session_id: session.id.clone(),
                worktree_id: id.clone(),
                name: agent.clone(),
                machine_id: target.clone(),
                terminal: None,
                role: Some(RoleInstance {
                    role_id: role.id.clone(),
                    agent,
                }),
                state: PaneState::Unknown {
                    reason: UnknownReason::Startup,
                    last_known: None,
                    last_lines: vec![],
                },
                last_screen: None,
                current_cli_session: None,
                handoff_history: vec![],
                dispatch: None,
                current_profile_id: None,
                automatic_model: true,
                transfer_progress: None,
                seen_at: None,
            };
            started.outputs.push(BoardReference {
                kind: BoardReferenceKind::TextSummary,
                label: pane.name.clone(),
                source: pane_id.0.clone(),
                available: true,
                value: role.id.0.clone(),
            });
            store::put(&tx, "pane", &pane_id.0, &pane)?;
        }
    }
    let (command, cleanup) = (command_text(prepare), command_text(cleanup));
    let plan = Plan {
        control_id,
        number,
        name: input.name.clone(),
        project_dir,
        core,
        repository: repository.into(),
        root: project.config.worktree_root.into(),
        integration: project.config.integration_branch,
        baseline: None,
        agents,
        command,
        cleanup,
        plain_directory,
    };
    let wt = Worktree {
        id: id.clone(),
        session_id: session.id.clone(),
        name: input.name,
        primary_machine_id: primary,
        frozen_team: frozen,
        added_roles: vec![],
        activity: Activity::Working,
        seen_at: None,
        prepare_terminal: None,
        layout: layout(&leaves),
        delivery_branches: vec![],
        wake_leftovers: vec![],
        archive_progress: ArchiveProgress::NotStarted,
    };
    crate::control::skills::record_roles(&tx, &id, &skills)?;
    tx.execute(
        "INSERT INTO worktree_machine_plans(worktree,machine,session,is_primary,plan,request_id,repository_source) VALUES(?,?,?,1,?,?,?)",
        params![id.0, wt.primary_machine_id.0, session.id.0, json!(plan).to_string(), request_id, if location.is_some() { "registered" } else { "managed" }],
    )
    .map_err(anyhow::Error::from)?;
    session.worktree_id = Some(id.clone());
    session.team_id = team_id;
    session.phase = SessionPhase::Executing;
    super::put_session(&tx, &mut session)?;
    store::put(&tx, "worktree", &id.0, &wt)?;
    let card = conversation::entry(
        &tx,
        &session.id,
        &id.0,
        ConversationContent::WorktreeStarted {
            worktree_id: id.clone(),
        },
    )?;
    conversation::append(&tx, &card)?;
    if wt.primary_machine_id != project.config.primary_machine_id && plan.command.is_none() {
        record_skipped_command(&tx, &wt, &wt.primary_machine_id)?;
    }
    crate::board::append(
        &tx,
        &session.id,
        &format!("worktree:start:{}", id.0),
        |_| Ok(started),
    )?;
    tx.commit().map_err(anyhow::Error::from)?;
    publish(&s)?;
    schedule(state, id);
    Ok(wt)
}
fn amend(state: &Shared, id: &WorktreeId, change: impl FnOnce(&mut Worktree)) -> Result<()> {
    let mut s = state.borrow_mut();
    let mut wt: Worktree = store::get(&s.store.db, "worktree", &id.0)?;
    change(&mut wt);
    let tx = s.store.db.transaction()?;
    store::put(&tx, "worktree", &id.0, &wt)?;
    tx.commit()?;
    publish(&s)
}
fn leaves<'a>(layout: &'a Layout, found: &mut Vec<&'a str>) -> Result<(), Fault> {
    match layout {
        Layout::Leaf { pane_id } => found.push(&pane_id.0),
        Layout::Split {
            ratio,
            first,
            second,
            ..
        } => {
            if !(*ratio > 0.0 && *ratio < 1.0) {
                return Err(Fault::invalid(
                    "Split ratio must be greater than 0 and less than 1".into(),
                ));
            }
            leaves(first, found)?;
            leaves(second, found)?;
        }
    }
    Ok(())
}
pub(super) fn update(
    state: &Shared,
    edit: Update<WorktreeId, EditWorktree>,
) -> Result<Value, Fault> {
    let mut s = state.borrow_mut();
    let mut wt: Worktree = store::get(&s.store.db, "worktree", &edit.id.0)?;
    if edit.config.name != wt.name {
        return Err(Fault::invalid("Cannot rename a Worktree".into()));
    }
    if super::archive::frozen(&s.store.db, &wt)? {
        return Err(Fault::invalid(
            "Cannot change splits during Worktree archival".into(),
        ));
    }
    let (mut current, mut given) = (Vec::new(), Vec::new());
    if let Some(layout) = &wt.layout {
        leaves(layout, &mut current)?;
    }
    if let Some(layout) = &edit.config.layout {
        leaves(layout, &mut given)?;
    }
    current.sort_unstable();
    given.sort_unstable();
    if current != given {
        return Err(Fault::invalid(
            "Split tree must contain each existing Pane of this Worktree exactly once".into(),
        ));
    }
    wt.layout = edit.config.layout;
    let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
    store::put(&tx, "worktree", &wt.id.0, &wt)?;
    tx.commit().map_err(anyhow::Error::from)?;
    publish(&s)?;
    Ok(json!(wt))
}
pub(super) fn retry(state: &Shared, id: WorktreeId) -> Result<Value, Fault> {
    let mut wt: Worktree = store::get(&state.borrow().store.db, "worktree", &id.0)?;
    if super::archive::frozen(&state.borrow().store.db, &wt)? {
        return Err(Fault::invalid("Cannot retry setup during archival".into()));
    }
    if !matches!(&wt.activity,Activity::Blocked{actions,..} if actions.iter().any(|a|matches!(a,RecoveryAction::RetryPrepare)))
    {
        return Err(Fault::invalid("No failed setup to retry".into()));
    }
    wt.activity = Activity::Working;
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
        let new_attempt = tx.execute(
            "UPDATE worktree_machine_plans SET attempt=attempt+1, terminal_failed=0 WHERE worktree=? AND is_primary=1 AND terminal_failed=1",
            [&id.0]
        ).map_err(anyhow::Error::from)?;
        if new_attempt == 1 {
            wt.prepare_terminal = None;
        }
        store::put(&tx, "worktree", &id.0, &wt)?;
        tx.commit().map_err(anyhow::Error::from)?;
        publish(&s)?;
    }
    schedule(state, id);
    Ok(json!(wt))
}
pub(in crate::control) fn recover(state: &Shared) -> Result<()> {
    for wt in store::list::<Worktree>(&state.borrow().store.db, "worktree")? {
        if super::archive::frozen(&state.borrow().store.db, &wt)? {
            continue;
        }
        let prepared: bool = state.borrow().store.db.query_row(
            "SELECT status_ready FROM preparations WHERE id=?",
            [&wt.id.0],
            |r| r.get(0),
        )?;
        if !prepared && matches!(wt.activity, Activity::Working) {
            schedule(state, wt.id)
        } else {
            launch::resume(state, &wt)?;
        }
    }
    Ok(())
}
fn schedule(state: &Shared, id: WorktreeId) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        let result = async {
            let mut wt: Worktree = store::get(&state.borrow().store.db, "worktree", &id.0)?;
            let prepared = prepare(&state, &mut wt).await;
            if !executing(&state, &wt)? {
                return Ok(());
            }
            let activity = match prepared {
                Ok(()) => {
                    launch::schedule(&state, &wt)?;
                    Activity::Idle
                }
                Err(e) => Activity::Blocked {
                    reason: BlockedReason::Error,
                    message: format!("Setup failed: {e:#}"),
                    actions: wt
                        .prepare_terminal
                        .as_ref()
                        .map(|_| RecoveryAction::OpenTerminal)
                        .into_iter()
                        .chain([RecoveryAction::RetryPrepare, RecoveryAction::Abandon])
                        .collect(),
                    quota_exhausted: None,
                },
            };
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            let mut current: Worktree = store::get(&tx, "worktree", &id.0)?;
            tx.execute(
                "UPDATE preparations SET status_ready=? WHERE id=?",
                params![matches!(activity, Activity::Idle), id.0],
            )?;
            current.activity = activity;
            store::put(&tx, "worktree", &id.0, &current)?;
            tx.commit()?;
            publish(&s)
        }
        .await;
        if let Err(e) = result {
            eprintln!("Worktree {}: {e:#}", id.0)
        }
    });
}
fn executing(state: &Shared, wt: &Worktree) -> Result<bool> {
    let session: Session = store::get(&state.borrow().store.db, "session", &wt.session_id.0)?;
    Ok(matches!(session.phase, SessionPhase::Executing))
}

async fn prepare(state: &Shared, wt: &mut Worktree) -> Result<()> {
    let lock = state.borrow().session_operations.for_manager(&wt.id.0);
    let guard = lock.lock().await;
    ensure!(executing(state, wt)?, "Worktree no longer running");
    let (raw, attempt): (String, i64) = state.borrow().store.db.query_row(
        "SELECT plan,attempt FROM preparations WHERE id=?",
        [&wt.id.0],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut plan: Plan = serde_json::from_str(&raw)?;
    let mut peer = Peer::bounded(Duration::from_secs(60)).await?;
    let raw = if wt.prepare_terminal.is_none() && plan.baseline.is_none() {
        let project_id: String = state.borrow().store.db.query_row(
            "SELECT project FROM session_locations WHERE id=?",
            [&wt.session_id.0],
            |r| r.get(0),
        )?;
        let project = state
            .borrow()
            .accepted
            .project(&project_id)
            .map_err(|f| anyhow::anyhow!(f.message))?;
        if wt.primary_machine_id != project.config.primary_machine_id {
            let source = task_checkouts::source_plan(&state.borrow(), &project, &plan)?;
            let (target, sha) = super::repository_sync::prepare_target(
                state,
                &mut peer,
                &project,
                &wt.primary_machine_id,
                &source,
            )
            .await?;
            if plan.repository.as_os_str().is_empty() || plan.root.as_os_str().is_empty() {
                plan.root = target.root;
            }
            plan.repository = target.repository;
            plan.integration = target.integration;
            plan.baseline = Some(sha);
            let encoded = json!(plan).to_string();
            state.borrow().store.db.execute(
                "UPDATE preparations SET plan=? WHERE id=?",
                params![encoded, wt.id.0],
            )?;
            encoded
        } else {
            raw
        }
    } else {
        raw
    };
    let on = route(&mut peer, &plan.core).await?;
    let (manager_core, manager_dir): (String, String) = state.borrow().store.db.query_row(
        "SELECT machine,directory FROM session_locations WHERE id=?",
        [&wt.session_id.0],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let session_dir =
        launch::session_directory(&mut peer, on.as_deref(), &plan, &manager_core, &manager_dir)
            .await?;
    artifacts::sync_task_from_manager(state, &mut peer, &wt.session_id).await?;
    if plan.core != manager_core {
        artifacts::mirror_task_to_machine(
            state,
            &mut peer,
            on.as_deref(),
            &wt.session_id,
            &session_dir,
        )
        .await?;
    }
    if on.is_none()
        && state
            .borrow()
            .store
            .hc_machine(&wt.primary_machine_id.0)?
            .is_none()
    {
        let roles = crate::control::skills::frozen_roles(state, &wt.frozen_team, &wt.id)?;
        if let Err(error) =
            crate::control::skills::freeze_local(state, &session_dir.join("skills"), &roles).await
        {
            eprintln!("Skill snapshot for {}: {error:#}", wt.id.0);
        }
    }
    let raw = if wt.prepare_terminal.is_none() {
        let probed: DirectoryProbe = serde_json::from_str(
            &exec(
                &mut peer,
                on.as_deref(),
                json!(["trp", "probe-directory", plan.repository, plan.project_dir]),
            )
            .await?,
        )?;
        record_directory_kind(
            &state.borrow().store.db,
            &plan.core,
            &plan.repository,
            probed.kind,
        )?;
        let mut updated = false;
        match probed.kind {
            DirectoryKind::Plain => {
                if !plan.plain_directory {
                    plan.plain_directory = true;
                    updated = true;
                }
            }
            DirectoryKind::Git => {
                if plan.plain_directory {
                    plan.plain_directory = false;
                    updated = true;
                }
                if plan.integration.trim().is_empty() {
                    plan.integration = probed.branch.context(
                        "Cannot detect current Git branch. Configure integrationBranch.",
                    )?;
                    updated = true;
                }
                if plan.root.as_os_str().is_empty() {
                    plan.root = probed.default_worktree_root;
                    updated = true;
                }
            }
            DirectoryKind::Missing => anyhow::bail!(
                "Missing or invalid Project directory on Machine {}: {}",
                wt.primary_machine_id.0,
                plan.repository.display()
            ),
        }
        if updated {
            let encoded = json!(plan).to_string();
            state.borrow().store.db.execute(
                "UPDATE preparations SET plan=? WHERE id=?",
                params![encoded, wt.id.0],
            )?;
            encoded
        } else {
            raw
        }
    } else {
        raw
    };
    let addr = if let Some(t) = &wt.prepare_terminal {
        t.hc_terminal_id.clone()
    } else {
        let labels = json!({"troupe-worktree":wt.id.0,"troupe-prepare":attempt.to_string()});
        let existing = peer
            .call("terminal.list", json!({"all":true,"labels":labels}))
            .await?;
        let t=match existing["terminals"].as_array().and_then(|v|v.first()){
            Some(t)=>t.clone(),
            None=>peer.call("terminal.run",json!({"on":on,"argv":["trp","prepare-worktree",raw],"env":{(trp::SESSION_ENV):plan.number,"TROUPE_CONTROL_ID":plan.control_id},"no_notify":true,"outlive_parent":true,"labels":labels})).await?
        };
        let addr = t["address"]
            .as_str()
            .context("missing preparation terminal")?
            .to_string();
        let terminal = |wt: &Worktree| Terminal {
            machine_id: wt.primary_machine_id.clone(),
            hc_terminal_id: addr.clone(),
        };
        wt.prepare_terminal = Some(terminal(wt));
        amend(state, &wt.id, |wt| wt.prepare_terminal = Some(terminal(wt)))?;
        addr
    };
    drop(guard);
    let status = loop {
        let t = peer.call("terminal.get", json!({"terminal":addr})).await?;
        if t["state"] == "finished" {
            break t;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    };
    if status["exit_code"] != 0 {
        state.borrow().store.db.execute(
            "UPDATE preparations SET terminal_failed=1 WHERE id=?",
            [&wt.id.0],
        )?;
    }
    record_resources(state, &mut peer, on.as_deref(), &plan, &wt.id).await?;
    ensure!(
        status["exit_code"] == 0,
        "Setup terminal {addr} exited with code {}",
        status["exit_code"]
    );
    Ok(())
}

fn record_skipped_command(
    tx: &rusqlite::Transaction,
    wt: &Worktree,
    machine: &MachineId,
) -> Result<()> {
    let entry = conversation::entry(
        tx,
        &wt.session_id,
        &wt.id.0,
        ConversationContent::HcNotice {
            text: format!("No setup command configured for {}. Skipped.", machine.0),
        },
    )?;
    conversation::append(tx, &entry)
}

fn command_text(command: Option<&str>) -> Option<String> {
    command
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
}

pub(super) async fn read_resources(
    peer: &mut Peer,
    on: Option<&str>,
    plan: &Plan,
) -> Result<Vec<Resource>> {
    let mut bytes = Vec::new();
    loop {
        let output=peer.call("machine.exec",json!({"on":on,"argv":["trp","read-preparation",plan.number,plan.project_dir,bytes.len().to_string()],"env":{"TROUPE_CONTROL_ID":plan.control_id}})).await?;
        ensure!(
            output["code"] == 0 && output["truncated"] == false,
            "Cannot read setup terminal resource inventory"
        );
        let chunk = STANDARD.decode(
            output["stdout"]
                .as_str()
                .context("missing resource chunk")?,
        )?;
        let done = chunk.len() < 65536;
        bytes.extend(chunk);
        if done {
            break;
        }
    }
    bytes
        .split_inclusive(|&b| b == b'\n')
        .take_while(|line| line.last() == Some(&b'\n'))
        .map(|line| Ok(serde_json::from_slice(line)?))
        .collect()
}

pub(super) async fn record_resources(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    plan: &Plan,
    wt: &WorktreeId,
) -> Result<()> {
    let resources = read_resources(peer, on, plan).await?;
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        for r in resources {
            if r.kind == "prepareExecuted" || r.kind == "project" {
                tx.execute(
                    "UPDATE worktree_machine_plans SET prepare_executed=1 WHERE worktree=? AND json_extract(plan,'$.core')=?",
                    params![wt.0, plan.core],
                )?;
            }
            if matches!(r.kind.as_str(), "creating" | "prepareSucceeded") {
                continue;
            }
            tx.execute(
                "INSERT OR IGNORE INTO worktree_resources VALUES(?,?,?)",
                params![wt.0, r.kind, r.value],
            )?;
        }
        record_pane_checkouts(&tx, wt)?;
        tx.commit()?;
    }
    Ok(())
}

pub(super) fn record_pane_checkouts(db: &rusqlite::Connection, wt: &WorktreeId) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch)
         SELECT worktree,pane,machine,repository,directory,branch FROM recorded_pane_checkouts WHERE worktree=?",
        [&wt.0],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_directory_kind_missing_clears_stale_probe_cache() {
        let store = crate::db::Store::open_test_in_memory().unwrap();
        let path = Path::new("/tmp/plain-project");
        record_directory_kind(&store.db, "local", path, DirectoryKind::Plain).unwrap();
        assert_eq!(
            cached_directory_kind(&store.db, "local", path).unwrap(),
            Some(DirectoryKind::Plain)
        );
        record_directory_kind(&store.db, "local", path, DirectoryKind::Missing).unwrap();
        assert_eq!(
            cached_directory_kind(&store.db, "local", path).unwrap(),
            None
        );
        store
            .db
            .execute(
                "INSERT INTO directory_probes(core,path,kind) VALUES(?,?,'missing')",
                params!["local", path.to_str().unwrap()],
            )
            .unwrap();
        assert_eq!(
            cached_directory_kind(&store.db, "local", path).unwrap(),
            None
        );
    }
}
