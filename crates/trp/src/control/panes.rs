use super::*;
use crate::prepare::Plan;
use rusqlite::OptionalExtension;
use troupe_contract::config::TeamRole;
use troupe_contract::domain::AddedRole;

fn copy<T: serde::Serialize + DeserializeOwned>(value: &T) -> Result<T> {
    Ok(serde_json::from_value(json!(value))?)
}

pub(super) fn working_team(wt: &Worktree) -> Result<FrozenTeam> {
    let mut team = copy(&wt.frozen_team)?;
    for added in copy(&wt.added_roles)? {
        for profile in added.cli_profiles {
            if !team.cli_profiles.iter().any(|p| p.id == profile.id) {
                team.cli_profiles.push(profile);
            }
        }
        team.team.config.roles.push(added.member);
        team.roles.push(added.role);
    }
    Ok(team)
}

fn choose(s: &State, wt: &Worktree, id: &RoleId) -> Result<(Role, Option<AddedRole>), Fault> {
    let session: Session = store::get(&s.store.db, "session", &wt.session_id.0)?;
    let manager = s.accepted.manager(&session.manager_id.0)?;
    let team = working_team(wt)?;
    if let Some(role) = team.roles.into_iter().find(|r| r.id == *id) {
        return Ok((role, None));
    }
    if s.accepted
        .unresolved_repo_role(&manager.project_id.0, &id.0)?
        .is_some()
    {
        return Err(Fault::invalid(
            "Resolve this repository Role with Create global, Bind existing, or Project only before launching".into(),
        ));
    }
    let role = s.accepted.role(&id.0)?;
    let mut profiles = Vec::new();
    for profile in &manager.config.cli_order {
        profiles.push(s.accepted.profile(&profile.0)?);
    }
    let member = TeamRole {
        role_id: id.clone(),
        count: 1,
        cli_order: manager.config.cli_order,
        overrides: String::new(),
        skills: vec![],
    };
    Ok((
        copy(&role)?,
        Some(AddedRole {
            role,
            member,
            cli_profiles: profiles,
        }),
    ))
}

fn role_named(s: &State, wt: &Worktree, given: &str) -> Result<RoleId, Fault> {
    if given.starts_with("role:") {
        return Ok(RoleId(given.into()));
    }
    let matches = |id: &RoleId, name: &str| {
        id.0.strip_prefix("role:") == Some(given) || name.eq_ignore_ascii_case(given)
    };
    let mut ids: Vec<RoleId> = working_team(wt)?
        .roles
        .into_iter()
        .filter(|r| matches(&r.id, &r.config.name))
        .map(|r| r.id)
        .collect();
    for row in s.accepted.entities() {
        if let Entity::Role { value } = row?.1
            && matches(&value.id, &value.config.name)
            && !ids.contains(&value.id)
        {
            ids.push(value.id);
        }
    }
    if ids.len() != 1 {
        return Err(Fault::invalid(format!(
            "Ambiguous or missing Role name {given}. Use a Role ID."
        )));
    }
    Ok(ids.remove(0))
}

fn shell_machine(s: &State, id: &MachineId, primary: &MachineId) -> Result<(), Fault> {
    match s.store.machines()?.into_iter().find(|m| m.id == *id) {
        Some(m) if !matches!(m.connection, Connection::Online) => {
            Err(Fault::invalid(format!("{} is offline", id.0)))
        }
        Some(_) => Ok(()),
        None if id != primary => Err(Fault::invalid(format!(
            "{} is not a registered Machine",
            id.0
        ))),
        None => Ok(()),
    }
}

pub(super) fn ready(s: &State, wt: &Worktree) -> Result<(), Fault> {
    if super::archive::frozen(&s.store.db, wt)? {
        return Err(Fault::invalid(
            "Cannot modify Panes during Worktree archival".into(),
        ));
    }
    let prepared: bool = s
        .store
        .db
        .query_row(
            "SELECT status_ready FROM preparations WHERE id=?",
            [&wt.id.0],
            |r| r.get(0),
        )
        .map_err(anyhow::Error::from)?;
    if !prepared {
        return Err(Fault::invalid(
            "Finish Worktree setup before adding a Pane".into(),
        ));
    }
    Ok(())
}

fn pane_name(
    db: &rusqlite::Connection,
    wt: &WorktreeId,
    given: &str,
    stem: impl Fn(u16) -> String,
) -> Result<String, Fault> {
    let taken: std::collections::HashSet<String> = store::list::<Pane>(db, "pane")?
        .into_iter()
        .filter(|p| p.worktree_id == *wt)
        .map(|p| p.name)
        .collect();
    if given.is_empty() {
        return Ok((1..=u16::MAX)
            .map(stem)
            .find(|n| !taken.contains(n))
            .context("No Pane name available")?);
    }
    if given.chars().count() > 32
        || !given
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(Fault::invalid(
            "Pane names accept up to 32 letters, digits, hyphens or underscores".into(),
        ));
    }
    if taken.contains(given) {
        return Err(Fault::invalid(format!(
            "Pane {given} already exists in this Worktree"
        )));
    }
    Ok(given.into())
}

fn count(layout: &Layout) -> usize {
    match layout {
        Layout::Leaf { .. } => 1,
        Layout::Split { first, second, .. } => count(first) + count(second),
    }
}

fn append(layout: Option<Layout>, id: &PaneId) -> Layout {
    let leaf = Layout::Leaf {
        pane_id: id.clone(),
    };
    match layout {
        None => leaf,
        Some(old) => {
            let existing = count(&old) as f64;
            Layout::Split {
                direction: SplitDirection::Horizontal,
                ratio: existing / (existing + 1.0),
                first: Box::new(old),
                second: Box::new(leaf),
            }
        }
    }
}

fn contains(layout: &Layout, id: &PaneId) -> bool {
    match layout {
        Layout::Leaf { pane_id } => pane_id == id,
        Layout::Split { first, second, .. } => contains(first, id) || contains(second, id),
    }
}

fn replace(layout: &mut Layout, old: &PaneId, new: &PaneId) -> bool {
    match layout {
        Layout::Leaf { pane_id } if pane_id == old => {
            *pane_id = new.clone();
            true
        }
        Layout::Leaf { .. } => false,
        Layout::Split { first, second, .. } => {
            replace(first, old, new) || replace(second, old, new)
        }
    }
}

fn role_pane(
    tx: &rusqlite::Transaction,
    wt: &Worktree,
    role: &RoleId,
    agent: String,
    machine: MachineId,
) -> Result<Pane> {
    let id = PaneId(format!("pane:{}", channels::random_id()?));
    Ok(Pane {
        short_id: channels::allocate(tx, channels::Owner::Pane(&id))?,
        id,
        session_id: wt.session_id.clone(),
        worktree_id: wt.id.clone(),
        name: agent.clone(),
        machine_id: machine,
        terminal: None,
        role: Some(RoleInstance {
            role_id: role.clone(),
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
    })
}

fn remember(wt: &mut Worktree, added: Option<AddedRole>) {
    if let Some(added) = added
        && !wt.added_roles.iter().any(|a| a.role.id == added.role.id)
    {
        wt.added_roles.push(added);
    }
}

pub(super) async fn create(state: &Shared, input: NewPane) -> Result<Value, Fault> {
    if input.source_pane_id.is_some() && input.role.is_some() {
        return Err(Fault::invalid(
            "A Handoff recovery terminal must be a shell Pane".into(),
        ));
    }
    let pane = match &input.role {
        Some(role) => {
            add_role(
                state,
                &input.worktree_id,
                AddRole::ById(role),
                &input.name,
                input.machine_id,
                None,
            )
            .await?
        }
        None => {
            add_shell(
                state,
                &input.worktree_id,
                &input.name,
                input.machine_id,
                input.source_pane_id.as_ref(),
            )
            .await?
        }
    };
    Ok(json!(pane))
}

pub(super) enum AddRole<'a> {
    ById(&'a RoleId),
    ForPrompt(&'a str),
}

pub(super) fn dormant_role(s: &State, wt: &Worktree, agent: &str) -> Result<Role, Fault> {
    let role = matching_team_role(working_team(wt)?.roles, agent)?;
    if let Some(pane) = store::list::<Pane>(&s.store.db, "pane")?
        .into_iter()
        .find(|pane| {
            pane.worktree_id == wt.id
                && !matches!(pane.state, PaneState::Closed)
                && pane.role.as_ref().is_some_and(|r| r.role_id == role.id)
        })
    {
        return Err(Fault::invalid(format!(
            "Role {agent} already has an instance. Dispatch using instance name {}.",
            pane.name
        )));
    }
    Ok(role)
}

fn matching_team_role(roles: Vec<Role>, agent: &str) -> Result<Role, Fault> {
    let name = agent.to_lowercase();
    let mut matches = roles.into_iter().filter(|role| {
        role.id.0.strip_prefix("role:") == Some(agent)
            || role.config.name.to_lowercase() == name
            || worktrees::agent_name(role, 1) == name
    });
    let role = matches
        .next()
        .ok_or_else(|| Fault::invalid(format!("No Role {agent} in this Worktree's Team")))?;
    if matches.next().is_some() {
        return Err(Fault::invalid(format!(
            "Multiple Roles match {agent}. Use a unique Role name."
        )));
    }
    Ok(role)
}

pub(super) fn requested_pane(db: &rusqlite::Connection, request: &str) -> Result<Option<Pane>> {
    let id: Option<String> = db
        .query_row(
            "SELECT pane FROM pane_requests WHERE request=?",
            [request],
            |r| r.get(0),
        )
        .optional()?;
    id.map(|id| store::get(db, "pane", &id)).transpose()
}

fn role_target(
    s: &State,
    wt: &Worktree,
    role: &RoleId,
    added: Option<&AddedRole>,
) -> Result<MachineId, Fault> {
    let session: Session = store::get(&s.store.db, "session", &wt.session_id.0)?;
    let manager = s.accepted.manager(&session.manager_id.0)?;
    let project = s.accepted.project(&manager.project_id.0)?;
    let team = working_team(wt)?;
    let (profiles, member) = if let Some(added) = added {
        (&added.cli_profiles, &added.member)
    } else {
        (
            &team.cli_profiles,
            team.team
                .config
                .roles
                .iter()
                .find(|m| &m.role_id == role)
                .context("missing Team member")?,
        )
    };
    Ok(worktrees::first_machine(
        s,
        &project.config.primary_machine_id,
        &wt.primary_machine_id,
        profiles,
        &member.cli_order,
    )?)
}

pub(super) async fn add_role(
    state: &Shared,
    wt_id: &WorktreeId,
    selection: AddRole<'_>,
    name: &str,
    machine: Option<MachineId>,
    request: Option<&str>,
) -> Result<Pane, Fault> {
    let lock = state.borrow().session_operations.for_manager(&wt_id.0);
    let _guard = lock.lock().await;
    let (role, added, agent, target) = {
        let mut s = state.borrow_mut();
        if let Some(request) = request
            && let Some(pane) = requested_pane(&s.store.db, request)?
        {
            if pane.worktree_id != *wt_id {
                return Err(Fault::invalid(
                    "Request ID belongs to another Worktree".into(),
                ));
            }
            return Ok(pane);
        }
        s.read_config()?;
        let wt: Worktree = store::get(&s.store.db, "worktree", &wt_id.0)?;
        ready(&s, &wt)?;
        let (role, added) = match selection {
            AddRole::ById(id) => choose(&s, &wt, id)?,
            AddRole::ForPrompt(agent) => (dormant_role(&s, &wt, agent)?, None),
        };
        let target = role_target(&s, &wt, &role.id, added.as_ref())?;
        if machine.is_some_and(|requested| requested != target) {
            return Err(Fault::invalid(format!(
                "Select a CLI Profile on the requested Machine (current target: {})",
                target.0
            )));
        }
        let agent = pane_name(&s.store.db, &wt.id, name, |i| {
            worktrees::agent_name(&role, i)
        })?;
        (role, added, agent, target)
    };
    let pane = {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
        let mut wt: Worktree = store::get(&tx, "worktree", &wt_id.0)?;
        let pane = role_pane(&tx, &wt, &role.id, agent, target)?;
        store::put(&tx, "pane", &pane.id.0, &pane)?;
        worktrees::record_pane_checkouts(&tx, &wt.id)?;
        remember(&mut wt, added);
        tx.execute(
            "INSERT INTO pane_launches(pane,attempt) VALUES(?,0)",
            [&pane.id.0],
        )
        .map_err(anyhow::Error::from)?;
        if let Some(request) = request {
            tx.execute(
                "INSERT INTO pane_requests(request,pane) VALUES(?,?)",
                params![request, pane.id.0],
            )
            .map_err(anyhow::Error::from)?;
        }
        wt.layout = Some(append(wt.layout.take(), &pane.id));
        store::put(&tx, "worktree", &wt.id.0, &wt)?;
        tx.commit().map_err(anyhow::Error::from)?;
        publish(&s)?;
        pane
    };
    launch::spawn(state, pane.id.clone());
    Ok(pane)
}

fn recovery_directory(
    db: &rusqlite::Connection,
    worktree: &WorktreeId,
    pane_id: &PaneId,
    machine: &MachineId,
) -> Result<String, Fault> {
    let pane: Pane = store::get(db, "pane", &pane_id.0)?;
    if pane.worktree_id != *worktree
        || !pane.transfer_progress.as_ref().is_some_and(|progress| {
            progress.pause_reason.is_some() && progress.source_machine_id == *machine
        })
    {
        return Err(Fault::invalid(
            "Select a paused Handoff on this Worktree and its source Machine".into(),
        ));
    }
    db.query_row(
        "SELECT directory FROM pane_machine_checkouts WHERE worktree=? AND pane=? AND machine=?
         ORDER BY branch IS NULL, rowid DESC LIMIT 1",
        params![worktree.0, pane_id.0, machine.0],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(|| Fault::invalid("The source checkout is unavailable".into()))
}

async fn add_shell(
    state: &Shared,
    wt_id: &WorktreeId,
    name: &str,
    machine: Option<MachineId>,
    source: Option<&PaneId>,
) -> Result<Pane, Fault> {
    let lock = state.borrow().session_operations.for_manager(&wt_id.0);
    let _guard = lock.lock().await;
    let (name, target, core, plan, manager_core, manager_dir, primary, recovery_dir) = {
        let s = state.borrow();
        let wt: Worktree = store::get(&s.store.db, "worktree", &wt_id.0)?;
        ready(&s, &wt)?;
        let target = machine.unwrap_or_else(|| wt.primary_machine_id.clone());
        shell_machine(&s, &target, &wt.primary_machine_id)?;
        let core = identity(&s, &target)?;
        let name = pane_name(&s.store.db, &wt.id, name, |i| {
            if i == 1 {
                "shell".into()
            } else {
                format!("shell{i}")
            }
        })?;
        let raw: String = s
            .store
            .db
            .query_row(
                "SELECT plan FROM preparations WHERE id=?",
                [&wt.id.0],
                |r| r.get(0),
            )
            .map_err(anyhow::Error::from)?;
        let (dir, manager_core): (String, String) = s
            .store
            .db
            .query_row(
                "SELECT directory,machine FROM session_locations WHERE id=?",
                [&wt.session_id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(anyhow::Error::from)?;
        let plan: Plan = serde_json::from_str(&raw).map_err(anyhow::Error::from)?;
        let primary = target == wt.primary_machine_id;
        let recovery_dir = source
            .map(|id| recovery_directory(&s.store.db, wt_id, id, &target))
            .transpose()?;
        (
            name,
            target,
            core,
            plan,
            manager_core,
            dir,
            primary,
            recovery_dir,
        )
    };
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    let on = route(&mut peer, &core).await?;
    let id = PaneId(format!("pane:{}", channels::random_id()?));
    let mut run =
        json!({"on":on,"no_notify":true,"labels":{"troupe-pane":id.0,"troupe-worktree":wt_id.0}});
    if let Some(dir) = recovery_dir {
        run["cwd"] = json!(dir);
    } else if primary {
        run["cwd"] = json!(if plan.plain_directory {
            plan.repository.clone()
        } else {
            match plan.agents.first() {
                Some(agent) => plan.agent_worktree(agent),
                None => {
                    launch::session_directory(
                        &mut peer,
                        on.as_deref(),
                        &plan,
                        &manager_core,
                        &manager_dir,
                    )
                    .await?
                }
            }
        });
    }
    let t = peer.call("terminal.run", run).await?;
    let addr = t["address"]
        .as_str()
        .context("hc returned no terminal address")?;
    let recorded = record_shell(state, wt_id, id, name, target, addr);
    if recorded.is_err() {
        let _ = peer.call("terminal.kill", json!({"terminal":addr})).await;
    }
    recorded
}

fn record_shell(
    state: &Shared,
    wt_id: &WorktreeId,
    id: PaneId,
    name: String,
    target: MachineId,
    addr: &str,
) -> Result<Pane, Fault> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
    let mut wt: Worktree = store::get(&tx, "worktree", &wt_id.0)?;
    let pane = Pane {
        short_id: channels::allocate(&tx, channels::Owner::Pane(&id))?,
        id,
        session_id: wt.session_id.clone(),
        worktree_id: wt.id.clone(),
        name,
        machine_id: target.clone(),
        terminal: Some(Terminal {
            machine_id: target,
            hc_terminal_id: addr.into(),
        }),
        role: None,
        state: PaneState::Known {
            activity: Activity::Idle,
        },
        last_screen: None,
        current_cli_session: None,
        handoff_history: vec![],
        dispatch: None,
        current_profile_id: None,
        automatic_model: false,
        transfer_progress: None,
        seen_at: None,
    };
    store::put(&tx, "pane", &pane.id.0, &pane)?;
    wt.layout = Some(append(wt.layout.take(), &pane.id));
    store::put(&tx, "worktree", &wt.id.0, &wt)?;
    tx.commit().map_err(anyhow::Error::from)?;
    publish(&s)?;
    Ok(pane)
}

pub(super) async fn change_role(state: &Shared, input: ChangeRole) -> Result<Value, Fault> {
    let old: Pane = store::get(&state.borrow().store.db, "pane", &input.pane_id.0)?;
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&old.worktree_id.0);
    let _guard = lock.lock().await;
    let (old, added, agent, machine) = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        let old: Pane = store::get(&s.store.db, "pane", &input.pane_id.0)?;
        let wt: Worktree = store::get(&s.store.db, "worktree", &old.worktree_id.0)?;
        let (role, added) = choose(&s, &wt, &input.role_id)?;
        if old.role.is_none() || matches!(old.state, PaneState::Closed) {
            return Err(Fault::invalid(
                "Only running Role Panes can change Role".into(),
            ));
        }
        if !wt.layout.as_ref().is_some_and(|l| contains(l, &old.id)) {
            return Err(Fault::invalid("Pane is outside the split view".into()));
        }
        ready(&s, &wt)?;
        let launching = launch::Delivery::is_before_first_sent_for(&s.store.db, &old.id.0)
            .map_err(anyhow::Error::from)?;
        if launching {
            return Err(Fault::invalid("Launch in progress".into()));
        }
        if matches!(
            &old.state,
            PaneState::Known {
                activity: Activity::Working
            }
        ) && !input.confirm_working
        {
            let reason = format!("{} is working. Changing Role will stop it.", old.name);
            return Err(Fault {
                code: 1003,
                subject: None,
                message: reason.clone(),
                data: Some(json!({"target":{"resource":"pane","id":old.id},"reason":reason})),
            });
        }
        let agent = pane_name(&s.store.db, &wt.id, "", |i| worktrees::agent_name(&role, i))?;
        let machine = role_target(&s, &wt, &role.id, added.as_ref())?;
        (old, added, agent, machine)
    };
    stop_pane_instance(state, &old).await?;
    let (pane, layout) = match swap(state, &old, &input.role_id, agent, added, machine) {
        Ok(swapped) => swapped,
        Err(e) => {
            let _ = mark_closed(state, &old.id);
            return Err(e);
        }
    };
    launch::spawn(state, pane.id.clone());
    Ok(json!(ChangedRole {
        replaced_pane_id: old.id,
        pane,
        layout,
    }))
}

struct MoveFile {
    target: std::path::PathBuf,
    text: String,
    artifact_kind: artifacts::ArtifactKind,
    artifact_name: String,
}

struct MoveFiles {
    files: Vec<MoveFile>,
    handoff: Option<handoff::Row>,
}

async fn read_move_conclusion(
    peer: &mut Peer,
    on: Option<&str>,
    path: &Path,
    target: std::path::PathBuf,
    relative: &str,
) -> Result<MoveFile> {
    let file = peer.call("file.read", json!({"on":on,"path":path})).await?;
    ensure!(file["last"] == file["lines"], "Incomplete result file read");
    let text = file["text"]
        .as_str()
        .context("Missing result file body")?
        .to_owned();
    Ok(MoveFile {
        target,
        text,
        artifact_kind: artifacts::ArtifactKind::Result,
        artifact_name: artifacts::normalize_name(relative)?,
    })
}

async fn read_move_files(
    state: &Shared,
    peer: &mut Peer,
    context: &handoff::RoleContext<'_>,
    profile: &CliProfile,
    profile_index: usize,
    generation: i64,
    conclusion: Option<&str>,
) -> Result<MoveFiles> {
    let pane = context.pane;
    let source = review::role_location(state, peer, pane).await?;
    let on = source.route.as_deref();
    let conclusion = if let Some(name) = conclusion {
        match read_move_conclusion(
            peer,
            on,
            &source.role_directory.join(name),
            context.session_dir.join(name),
            name,
        )
        .await
        {
            Ok(file) => Some(file),
            Err(error) if crate::hc::file_not_found(&error) => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let mut files: Vec<_> = conclusion.into_iter().collect();
    let mut handoff = handoff::prepare_role(
        &state.borrow().store.db,
        pane,
        profile,
        profile_index,
        generation,
        context.session_dir,
        true,
    )?;
    if let Some(row) = &mut handoff {
        let source_cwd = if context.writes_code {
            source.plan.agent_worktree(&pane.name)
        } else {
            source.role_directory.join("panes").join(&pane.name)
        };
        let task_exists = if source.manager_core == source.plan.core {
            launch::file_exists(peer, on, &source.role_directory.join("task.md")).await?
        } else {
            context.task_exists
        };
        let text = handoff::render_role(
            state,
            peer,
            on,
            &handoff::RoleContext {
                source_online: true,
                cwd: &source_cwd,
                task_exists,
                ..*context
            },
            row,
        )
        .await?;
        let path = Path::new(&row.path);
        let file_name = path
            .file_name()
            .and_then(|value| value.to_str())
            .context("Missing Handoff filename")?
            .to_owned();
        let target = context.session_dir.join(&file_name);
        row.path = target.display().to_string();
        files.push(MoveFile {
            target,
            text,
            artifact_kind: artifacts::ArtifactKind::Handoff,
            artifact_name: artifacts::normalize_name(&file_name)?,
        });
    }
    Ok(MoveFiles { files, handoff })
}

async fn while_source_available<T>(
    state: &Shared,
    peer: &mut Peer,
    core: &str,
    result: Result<T>,
) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) => {
            *peer = Peer::bounded(Duration::from_secs(60)).await?;
            match available_route(state, peer, core).await? {
                MachineRoute::Address(_) => Err(error),
                MachineRoute::Unavailable => Ok(None),
            }
        }
    }
}

fn check_move_state(db: &rusqlite::Connection, wt: &Worktree, pane: &Pane) -> Result<(), Fault> {
    if super::archive::frozen(db, wt)? {
        return Err(Fault::invalid("Cannot move a Pane during archival".into()));
    }
    if matches!(pane.state, PaneState::Closed) {
        return Err(Fault::invalid("Cannot move a closed Pane".into()));
    }
    Ok(())
}

pub(super) async fn move_pane(state: &Shared, input: MovePane) -> Result<Value, Fault> {
    move_selected(state, input, None, None).await
}

pub(super) async fn move_to_profile(
    state: &Shared,
    input: MovePane,
    profile_id: &CliProfileId,
) -> Result<Value, Fault> {
    move_selected(state, input, Some(profile_id), None).await
}

pub(super) async fn move_selected(
    state: &Shared,
    input: MovePane,
    selected: Option<&CliProfileId>,
    restart: Option<&str>,
) -> Result<Value, Fault> {
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &input.id.0)?;
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&pane.worktree_id.0);
    let _guard = lock.lock().await;
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &input.id.0)?;
    {
        let s = state.borrow();
        let wt = store::get(&s.store.db, "worktree", &pane.worktree_id.0)?;
        check_move_state(&s.store.db, &wt, &pane)?;
        launch::ensure_not_stopping(&s.store.db, &input.id)?;
    }
    writer_handoff::prepare_switch(state, &pane).await?;
    let mut pending = PendingMove::default();
    let mut result = perform_move(state, &input, selected, restart, &mut pending).await;
    if let Err(fault) = &mut result
        && pending.started
    {
        if let Some(checkout) = pending.checkout
            && let Err(error) = checkout.rollback().await
        {
            fault
                .message
                .push_str(&format!(" Could not undo the target checkout: {error:#}"));
        }
        writer_handoff::pause(state, &input.id, &fault.message)?;
    }
    result
}

#[derive(Default)]
struct PendingMove {
    started: bool,
    checkout: Option<takeover::Reopened>,
}

async fn perform_move(
    state: &Shared,
    input: &MovePane,
    selected: Option<&CliProfileId>,
    restart: Option<&str>,
    pending: &mut PendingMove,
) -> Result<Value, Fault> {
    let (
        pane,
        team,
        writes_code,
        member,
        source_profile_id,
        profile,
        profile_index,
        plan,
        project,
        wt,
        manager_core,
        manager_dir,
    ) = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        let pane: Pane = store::get(&s.store.db, "pane", &input.id.0)?;
        let wt: Worktree = store::get(&s.store.db, "worktree", &pane.worktree_id.0)?;
        let instance = pane
            .role
            .as_ref()
            .ok_or_else(|| Fault::invalid("Only Panes with a Role can move".into()))?;
        let team = profile_order::role_team(&s.store.db, &wt, &pane)?;
        let role = team
            .roles
            .iter()
            .find(|role| role.id == instance.role_id)
            .context("missing Worktree role")?;
        check_move_state(&s.store.db, &wt, &pane)?;
        if input.machine_id == pane.machine_id {
            return Ok(json!(pane));
        }
        let writes_code = launch::in_worktree(role);
        shell_machine(&s, &input.machine_id, &wt.primary_machine_id)?;
        let session: Session = store::get(&s.store.db, "session", &wt.session_id.0)?;
        let manager: Manager = s.accepted.manager(&session.manager_id.0)?;
        let project = s.accepted.project(&manager.project_id.0)?;
        ready(&s, &wt)?;
        let launching = launch::Delivery::is_before_first_sent_for(&s.store.db, &pane.id.0)
            .map_err(anyhow::Error::from)?;
        if launching {
            return Err(Fault::invalid("Launch in progress".into()));
        }
        let member = copy(
            team.team
                .config
                .roles
                .iter()
                .find(|member| member.role_id == instance.role_id)
                .context("missing Worktree role member")?,
        )?;
        let profile_index: usize = s.store.db.query_row(
            "SELECT profile_index FROM pane_launches WHERE pane=?",
            [&pane.id.0],
            |row| row.get(0),
        )?;
        let source_profile_id = pane
            .current_profile_id
            .clone()
            .or_else(|| member.cli_order.get(profile_index).cloned())
            .context("No CLI Profile available for Role")?;
        let has_target_profile = team.cli_profiles.iter().any(|profile| {
            member.cli_order.contains(&profile.id)
                && resolve_profile_machine(&profile.config, &wt.primary_machine_id)
                    == &input.machine_id
        });
        let allow_unbound = selected.is_some() || !has_target_profile;
        let target_profiles = team
            .cli_profiles
            .iter()
            .filter(|p| {
                selected.is_none_or(|id| id == &p.id)
                    && (resolve_profile_machine(&p.config, &wt.primary_machine_id)
                        == &input.machine_id
                        || (allow_unbound && p.config.machine_id.is_none()))
            })
            .map(copy)
            .collect::<Result<Vec<_>, _>>()?;
        let start = if selected.is_none() && !has_target_profile {
            profile_index
        } else {
            0
        };
        let (profile_index, target_profile) = profile_order::select(
            &s,
            &input.machine_id,
            &target_profiles,
            &member.cli_order,
            start,
        )?
        .selected
        .ok_or_else(|| Fault::invalid("No available CLI Profile in the Role order on the target Machine. Select a CLI Profile explicitly.".into()))?;
        let profile = copy(target_profile)?;
        let raw: String = s.store.db.query_row(
            "SELECT plan FROM preparations WHERE id=?",
            [&wt.id.0],
            |r| r.get(0),
        )?;
        let plan: crate::prepare::Plan = serde_json::from_str(&raw).map_err(anyhow::Error::from)?;
        let (manager_dir, manager_core): (String, String) = s.store.db.query_row(
            "SELECT directory,machine FROM session_locations WHERE id=?",
            [&wt.session_id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if plan.plain_directory {
            return Err(Fault::invalid(
                "Cannot move Roles across Machines in plain non-Git directories".into(),
            ));
        }
        (
            pane,
            team,
            writes_code,
            member,
            source_profile_id,
            profile,
            profile_index,
            plan,
            project,
            wt,
            manager_core,
            manager_dir,
        )
    };
    let generation: i64 = state.borrow().store.db.query_row(
        "SELECT launch_generation FROM pane_launches WHERE pane=?",
        [&pane.id.0],
        |row| row.get(0),
    )?;
    if writes_code
        && profile_order::login_required(&state.borrow(), &input.machine_id, &profile.config.cli)
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        let mut paused: Pane = store::get(&tx, "pane", &pane.id.0)?;
        let previous = json!(paused.state);
        paused.automatic_model = pane.automatic_model
            && pane.transfer_progress.as_ref().is_some_and(|p| {
                p.pause_reason.is_some() && p.target_profile_id.as_ref() == Some(&profile.id)
            });
        paused.transfer_progress = Some(TransferProgress {
            source_machine_id: pane.machine_id.clone(),
            target_machine_id: input.machine_id.clone(),
            target_profile_id: Some(profile.id.clone()),
            stage: TransferStage::SyncRepository,
            pause_reason: Some(profile_order::SIGN_IN_REQUIRED.into()),
        });
        paused.state = profile_order::auth_state(
            vec![RecoveryAction::OpenTerminal, RecoveryAction::Relaunch],
            profile_index + 1 < member.cli_order.len(),
        );
        launch::write_pane_state(&tx, &paused, &previous, launch::BlockedNotice::Send)?;
        tx.commit()?;
        publish(&s)?;
        return Ok(json!(paused));
    }
    let mut peer = Peer::bounded(Duration::from_secs(60)).await?;
    let source_core = identity(&state.borrow(), &pane.machine_id)?;
    let target_core = identity(&state.borrow(), &input.machine_id)?;
    let MachineRoute::Address(target_on) = available_route(state, &mut peer, &target_core).await?
    else {
        return Err(Fault::invalid(format!(
            "Machine disconnected: {target_core}"
        )));
    };
    if let Some(old) = restart
        && (!writes_code
            || pane
                .terminal
                .as_ref()
                .is_none_or(|t| t.hc_terminal_id != old)
            || !matches!(
                available_route(state, &mut peer, &source_core).await?,
                MachineRoute::Unavailable
            ))
    {
        return Err(Fault::invalid(
            "The source changed. Check the offline Role again.".into(),
        ));
    }
    writer_handoff::stage(
        state,
        &pane,
        &input.machine_id,
        &profile.id,
        TransferStage::SyncRepository,
    )?;
    pending.started = true;
    if writes_code
        && restart.is_none()
        && matches!(
            available_route(state, &mut peer, &source_core).await?,
            MachineRoute::Unavailable
        )
    {
        let reason = "Source Machine must be online to transfer the writing Role's working changes";
        writer_handoff::pause(state, &pane.id, reason)?;
        return Err(Fault {
            code: 1002,
            subject: None,
            message: reason.into(),
            data: Some(json!({"machineId": input.machine_id, "reason": reason})),
        });
    }
    let (target_plan, baseline) = if plan.core == target_core {
        let sha = exec(
            &mut peer,
            target_on.as_deref(),
            json!([
                "git",
                "-C",
                plan.repository,
                "rev-parse",
                "--verify",
                "--end-of-options",
                format!(
                    "{}^{{commit}}",
                    plan.baseline.as_ref().unwrap_or(&plan.integration)
                )
            ]),
        )
        .await?;
        (plan, sha.trim().to_owned())
    } else {
        let source = task_checkouts::source_plan(&state.borrow(), &project, &plan)?;
        repository_sync::prepare_target(state, &mut peer, &project, &input.machine_id, &source)
            .await?
    };
    let target_session_dir = launch::session_directory(
        &mut peer,
        target_on.as_deref(),
        &target_plan,
        &manager_core,
        &manager_dir,
    )
    .await?;
    state.borrow().store.db.execute(
        "INSERT OR IGNORE INTO worktree_resources(worktree,kind,value) VALUES(?,?,?)",
        params![
            pane.worktree_id.0,
            "remoteSessionDirectory",
            json!({
                "machine": input.machine_id.clone(),
                "core": target_plan.core.clone(),
                "path": target_session_dir.clone(),
            })
            .to_string()
        ],
    )?;
    let target_repo = target_plan.repository.clone();
    let (review_conclusion, review) = state.borrow().store.db.query_row(
        "SELECT conclusion,review FROM manager_dispatches WHERE pane=? AND status='sent' ORDER BY rowid DESC LIMIT 1",
        [&pane.id.0],
        |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
            ))
        },
    )
    .optional()?
    .map(|(conclusion, review)| {
        (
            conclusion,
            review.and_then(|raw| serde_json::from_str::<Value>(&raw).ok()),
        )
    })
    .unwrap_or((None, None));
    let target_review_directory = if let Some(review) = &review {
        let repository = exec_output(
            peer.call(
                "machine.exec",
                json!({
                    "on": target_on,
                    "cwd": target_repo,
                    "argv": ["gh", "repo", "view", "--json", "nameWithOwner", "--jq", ".nameWithOwner"]
                }),
            )
            .await?,
        )?;
        let same_repository = review["repository"]
            .as_str()
            .is_some_and(|name| repository.trim().eq_ignore_ascii_case(name));
        if same_repository {
            let number = review["number"]
                .as_u64()
                .context("Missing Reviewer PR number")?;
            let sha = review["sha"].as_str().context("Missing Reviewer PR head")?;
            exec(
                &mut peer,
                target_on.as_deref(),
                json!([
                    "git",
                    "-C",
                    target_repo.clone(),
                    "fetch",
                    "--no-tags",
                    "origin",
                    format!("refs/pull/{number}/head")
                ]),
            )
            .await?;
            exec(
                &mut peer,
                target_on.as_deref(),
                json!([
                    "git",
                    "-C",
                    target_repo.clone(),
                    "cat-file",
                    "-e",
                    format!("{sha}^{{commit}}")
                ]),
            )
            .await?;
            let source_review: Option<String> = state
                .borrow()
                .store
                .db
                .query_row(
                    "SELECT value FROM worktree_resources WHERE worktree=? AND kind='reviewWorktree' ORDER BY rowid DESC",
                    [&pane.worktree_id.0],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .filter(|value| value["pane"] == pane.id.0)
                .and_then(|value| value["path"].as_str().map(str::to_owned));
            let directory_name = source_review
                .as_deref()
                .and_then(|path| Path::new(path).file_name())
                .and_then(|name| name.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    format!("{}-{}-pr{}-move", pane.name, target_plan.number, number)
                });
            let directory = target_plan.root.join(directory_name);
            let existing = peer
                .call(
                    "machine.exec",
                    json!({
                        "on": target_on,
                        "argv": ["git", "-C", directory, "rev-parse", "HEAD"]
                    }),
                )
                .await
                .ok()
                .and_then(|result| exec_output(result).ok())
                .is_some_and(|head| head.trim() == sha);
            exec(
                &mut peer,
                target_on.as_deref(),
                json!(["mkdir", "-p", "--", target_plan.root]),
            )
            .await?;
            if !existing {
                exec(
                    &mut peer,
                    target_on.as_deref(),
                    json!([
                        "git",
                        "-C",
                        target_repo.clone(),
                        "worktree",
                        "add",
                        "--detach",
                        "--",
                        directory,
                        sha
                    ]),
                )
                .await?;
            }
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
            tx.execute(
                "INSERT OR IGNORE INTO worktree_resources(worktree,kind,value) VALUES(?,?,?)",
                params![
                    pane.worktree_id.0,
                    "remoteGitWorktree",
                    json!({
                        "machine": input.machine_id.clone(),
                        "core": target_plan.core.clone(),
                        "repository": target_repo.clone(),
                        "path": directory.clone(),
                    })
                    .to_string()
                ],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO pane_machine_checkouts(worktree,pane,machine,repository,directory) VALUES(?,?,?,?,?)",
                params![pane.worktree_id.0, pane.id.0, input.machine_id.0, target_repo.to_str(), directory.to_str()],
            ).map_err(anyhow::Error::from)?;
            tx.commit().map_err(anyhow::Error::from)?;
            Some(directory)
        } else {
            None
        }
    } else {
        None
    };
    let code_directory = if writes_code {
        if restart.is_none() {
            writer_handoff::preflight(state, &mut peer, &pane, &input.machine_id, &profile.id)
                .await?;
        }
        target_plan.agent_worktree(&pane.name)
    } else {
        match target_review_directory {
            Some(directory) => directory,
            None => {
                task_checkouts::snapshot(
                    state,
                    &mut peer,
                    target_on.as_deref(),
                    &target_plan,
                    &pane,
                    &input.machine_id,
                    task_checkouts::Snapshot::Preparation(&baseline),
                )
                .await?
            }
        }
    };
    if !writes_code && input.machine_id != wt.primary_machine_id {
        worktrees::prepare_secondary(
            state,
            &wt,
            &input.machine_id,
            &target_plan,
            &code_directory,
            &project,
        )
        .await?;
    }
    let mut moving: Pane = copy(&pane)?;
    moving.state = PaneState::Switching {
        from: source_profile_id,
        to: profile.id.clone(),
        cause: SwitchReason::MachineMove,
    };
    let source_route = available_route(state, &mut peer, &source_core).await?;
    if restart.is_some() && matches!(source_route, MachineRoute::Address(_)) {
        return Err(Fault::invalid(
            "Source Machine reconnected. Use a normal Handoff.".into(),
        ));
    }
    artifacts::sync_task_from_manager(state, &mut peer, &pane.session_id).await?;
    let mirrored_task = artifacts::mirror_task_to_machine(
        state,
        &mut peer,
        target_on.as_deref(),
        &pane.session_id,
        &target_session_dir,
    )
    .await?;
    let manager_route = if manager_core == source_core {
        MachineRoute::Unavailable
    } else {
        available_route(state, &mut peer, &manager_core).await?
    };
    let (task_route, task_directory) = match &manager_route {
        MachineRoute::Address(on) => (on.as_deref(), Path::new(&manager_dir)),
        MachineRoute::Unavailable => (target_on.as_deref(), target_session_dir.as_path()),
    };
    let task_exists = mirrored_task
        || launch::file_exists(&mut peer, task_route, &task_directory.join("task.md")).await?;
    let local_review = if review_conclusion.is_some()
        && review.is_none()
        && pane
            .role
            .as_ref()
            .is_some_and(|r| r.role_id.0 == "role:reviewer")
    {
        task_checkouts::local_review(
            state,
            &mut peer,
            &pane,
            &input.machine_id,
            &target_plan,
            target_on.as_deref(),
        )
        .await?
    } else {
        String::new()
    };
    let context = handoff::RoleContext {
        pane: &moving,
        team: &team,
        order: &member.cli_order,
        session_dir: &target_session_dir,
        cwd: &code_directory,
        review_directory: Some(&code_directory),
        local_review: &local_review,
        writes_code,
        integration: &target_plan.integration,
        task_exists,
        source_online: false,
    };
    let mut target_handoff = None;
    let mut source_stopped = false;
    if matches!(source_route, MachineRoute::Address(_)) {
        let files = read_move_files(
            state,
            &mut peer,
            &context,
            &profile,
            profile_index,
            generation + 1,
            review_conclusion.as_deref(),
        )
        .await;
        if let Some(files) = while_source_available(state, &mut peer, &source_core, files).await? {
            for file in &files.files {
                artifacts::write_authoritative(
                    state,
                    &pane.session_id,
                    file.artifact_kind,
                    &file.artifact_name,
                    file.text.as_bytes(),
                )?;
                exec(
                    &mut peer,
                    target_on.as_deref(),
                    json!([
                        "mkdir",
                        "-p",
                        "--",
                        file.target.parent().context("Missing file directory")?
                    ]),
                )
                .await?;
                launch::write(
                    &mut peer,
                    target_on.as_deref(),
                    &file.target,
                    file.text.as_bytes(),
                )
                .await?;
            }
            target_handoff = files.handoff;
            let stopped = stop_instance(state, &pane, false).await;
            source_stopped = while_source_available(state, &mut peer, &source_core, stopped)
                .await?
                .is_some();
        }
    }
    if let Some(name) = review_conclusion.as_deref()
        && let Ok(normalized) = artifacts::normalize_name(name)
        && let Some(bytes) = artifacts::read_authoritative(state, &pane.session_id, &normalized)?
    {
        let target_file = target_session_dir.join(&normalized);
        if !launch::file_exists(&mut peer, target_on.as_deref(), &target_file).await? {
            artifacts::write_remote_bytes(&mut peer, target_on.as_deref(), &target_file, &bytes)
                .await?;
        }
    }
    if writes_code && restart.is_none() && !source_stopped {
        return Err(Fault::invalid(
            "Source Machine must be online to hand off a writing Role".into(),
        ));
    }
    if writes_code {
        if restart.is_some() {
            ensure_still_offline(state, &mut peer, &source_core).await?;
            pending.checkout = takeover::reopen(
                &mut peer,
                target_on.as_deref(),
                &target_plan,
                &pane,
                &baseline,
                generation,
            )
            .await?;
        } else {
            writer_handoff::restore(
                state,
                &mut peer,
                &pane,
                &input.machine_id,
                &profile.id,
                &target_plan,
            )
            .await?;
        }
        if input.machine_id != wt.primary_machine_id {
            worktrees::prepare_secondary(
                state,
                &wt,
                &input.machine_id,
                &target_plan,
                &code_directory,
                &project,
            )
            .await?;
        }
    }
    let handoff = if source_stopped {
        target_handoff
    } else {
        let row = handoff::offline_move(
            &moving,
            &profile,
            profile_index,
            generation + 1,
            &target_session_dir,
        );
        exec(
            &mut peer,
            target_on.as_deref(),
            json!(["mkdir", "-p", "--", target_session_dir]),
        )
        .await?;
        handoff::write_role(state, &mut peer, target_on.as_deref(), &context, &row).await?;
        Some(row)
    };
    writer_handoff::stage(
        state,
        &pane,
        &input.machine_id,
        &profile.id,
        TransferStage::StartTarget,
    )?;
    if restart.is_some() {
        ensure_still_offline(state, &mut peer, &source_core).await?;
    }
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        let mut current: Pane = store::get(&tx, "pane", &pane.id.0)?;
        let wt = store::get(&tx, "worktree", &current.worktree_id.0)?;
        check_move_state(&tx, &wt, &current)?;
        if let Some(old) = restart
            && current
                .terminal
                .as_ref()
                .is_none_or(|t| t.hc_terminal_id != old || t.machine_id != pane.machine_id)
        {
            return Err(Fault::invalid(
                "The source terminal changed during restart.".into(),
            ));
        }
        if let Some(row) = handoff {
            handoff::save(&tx, &pane.id.0, &row)?;
            handoff::start_role(&tx, &moving, &row)?;
        }
        channels::retire(&tx, &pane.short_id)?;
        if !source_stopped && let Some(terminal) = &pane.terminal {
            let id = takeover::record(&tx, &pane.id.0, terminal)?;
            if restart.is_some() {
                takeover::transfer(&tx, &id, &pane, &input.machine_id, &target_plan)?;
            }
        }
        let retrying_auto = pane.automatic_model
            && pane.transfer_progress.as_ref().is_some_and(|progress| {
                progress.pause_reason.is_some()
                    && progress.target_profile_id.as_ref() == Some(&profile.id)
            });
        current.automatic_model = restart.is_none() && retrying_auto;
        current.machine_id = input.machine_id.clone();
        current.terminal = None;
        current.current_profile_id = Some(profile.id.clone());
        let previous_state = json!(current.state);
        current.state = moving.state;
        launch::write_pane_state(
            &tx,
            &current,
            &previous_state,
            launch::BlockedNotice::Suppress,
        )?;
        let updated = tx.execute(
            "UPDATE pane_launches SET profile_index=?1,attempt=0,started_ms=0,delivery=?2,resume=1,agy_manual_model=NULL,moved_profile=?5,launch_generation=launch_generation+1 WHERE pane=?3 AND launch_generation=?4",
            rusqlite::params![profile_index, launch::Delivery::Pending, pane.id.0, generation, profile.config.machine_id.is_none().then_some(&profile.id.0)],
        )?;
        if updated == 0 {
            return Err(Fault::invalid(
                "Pane restarted during move. Try again.".into(),
            ));
        }
        if source_stopped && let Some(terminal) = &pane.terminal {
            tx.execute(
                "DELETE FROM terminal_stops WHERE owner=? AND terminal=?",
                params![pane.id.0, terminal.hc_terminal_id],
            )?;
        }
        tx.commit()?;
        pending.checkout = None;
        publish(&s)?;
    }
    launch::spawn(state, pane.id.clone());
    Ok(json!(store::get::<Pane>(
        &state.borrow().store.db,
        "pane",
        &pane.id.0
    )?))
}

async fn ensure_still_offline(state: &Shared, peer: &mut Peer, core: &str) -> Result<(), Fault> {
    if matches!(
        available_route(state, peer, core).await?,
        MachineRoute::Address(_)
    ) {
        return Err(Fault::invalid(
            "Source Machine reconnected. Use a normal Handoff.".into(),
        ));
    }
    Ok(())
}

fn remove(layout: Layout, id: &PaneId) -> Option<Layout> {
    match layout {
        Layout::Leaf { ref pane_id } if pane_id == id => None,
        Layout::Leaf { .. } => Some(layout),
        Layout::Split {
            direction,
            ratio,
            first,
            second,
        } => match (remove(*first, id), remove(*second, id)) {
            (Some(first), Some(second)) => Some(Layout::Split {
                direction,
                ratio,
                first: Box::new(first),
                second: Box::new(second),
            }),
            (first, second) => first.or(second),
        },
    }
}

pub(super) async fn close(state: &Shared, input: ClosePane) -> Result<Value, Fault> {
    let id = &input.id;
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&pane.worktree_id.0);
    let _guard = lock.lock().await;
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    if matches!(pane.state, PaneState::Closed) {
        return Ok(Value::Null);
    }
    let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &pane.worktree_id.0)?;
    ready(&state.borrow(), &wt)?;
    if matches!(
        pane.state,
        PaneState::Known {
            activity: Activity::Working
        } | PaneState::Unknown {
            last_known: Some(Activity::Working),
            ..
        } | PaneState::Switching { .. }
    ) && !input.confirm_working
    {
        let reason = format!("{} is working. Closing it will stop it.", pane.name);
        return Err(Fault {
            code: 1003,
            subject: None,
            message: reason.clone(),
            data: Some(json!({"target":{"resource":"pane","id":id},"reason":reason})),
        });
    }
    stop_pane_instance(state, &pane).await?;
    mark_closed(state, id)?;
    Ok(Value::Null)
}

pub(super) async fn stop_pane_instance(state: &Shared, pane: &Pane) -> Result<()> {
    stop_instance(state, pane, true).await
}

async fn stop_instance(state: &Shared, pane: &Pane, closing: bool) -> Result<()> {
    let Some(terminal) = &pane.terminal else {
        return Ok(());
    };
    let addr = &terminal.hc_terminal_id;
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    let row = match peer.call("terminal.get", json!({"terminal":addr})).await {
        Ok(row) => row,
        Err(e) if crate::hc::kind(&e) == Some("not_found") => return Ok(()),
        Err(e) => return Err(e),
    };
    if row["labels"]["troupe-pane"] != pane.id.0 {
        return Ok(());
    }
    pane_status::record_stop(state, &pane.id.0, addr, closing)?;
    let stopped = tokio::time::timeout(Duration::from_secs(10), async {
        if row["state"] != "finished" {
            peer.call("terminal.kill", json!({"terminal":addr})).await?;
        }
        save_finished_screen(state, &mut peer, pane, addr).await
    })
    .await
    .context("Terminal still running. Try again.")
    .and_then(|result| result);
    if stopped.is_err() {
        state.borrow().store.db.execute(
            "DELETE FROM terminal_stops WHERE owner=? AND terminal=? AND closing=?",
            params![pane.id.0, addr, closing],
        )?;
    }
    stopped
}

async fn save_finished_screen(
    state: &Shared,
    peer: &mut Peer,
    pane: &Pane,
    addr: &str,
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let row = match peer.call("terminal.get", json!({"terminal":addr})).await {
                Ok(row) => row,
                Err(e) if crate::hc::kind(&e) == Some("not_found") => return Ok(()),
                Err(e) => return Err(e),
            };
            if row["labels"]["troupe-pane"] != pane.id.0 {
                return Ok(());
            }
            if row["state"] == "finished" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        let screen = peer
            .call("terminal.read", json!({"terminal":addr,"source":"screen"}))
            .await?;
        {
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            let mut current: Pane = store::get(&tx, "pane", &pane.id.0)?;
            ensure!(
                current
                    .terminal
                    .as_ref()
                    .is_some_and(|t| t.hc_terminal_id == addr),
                "Pane terminal changed"
            );
            current.last_screen = Some(
                screen["text"]
                    .as_str()
                    .context("hc returned no final screen")?
                    .into(),
            );
            store::put(&tx, "pane", &pane.id.0, &current)?;
            tx.commit()?;
            publish(&s)?;
        }
        peer.call("terminal.rm", json!({"terminal":addr})).await?;
        Ok(())
    })
    .await
    .context("Terminal still running. Try again.")?
}

fn close_state(tx: &rusqlite::Transaction, pane: &mut Pane) -> Result<()> {
    let previous = json!(pane.state);
    pane.terminal = None;
    pane.state = PaneState::Closed;
    launch::write_pane_state(tx, pane, &previous, launch::BlockedNotice::Suppress)
}

fn swap(
    state: &Shared,
    old: &Pane,
    role_id: &RoleId,
    agent: String,
    added: Option<AddedRole>,
    machine: MachineId,
) -> Result<(Pane, Layout), Fault> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
    let mut wt: Worktree = store::get(&tx, "worktree", &old.worktree_id.0)?;
    let mut closed: Pane = store::get(&tx, "pane", &old.id.0)?;
    let pane = role_pane(&tx, &wt, role_id, agent, machine)?;
    let mut layout = wt.layout.take().context("Worktree has no split view")?;
    if !replace(&mut layout, &old.id, &pane.id) {
        return Err(Fault::invalid("Pane is outside the split view".into()));
    }
    close_state(&tx, &mut closed)?;
    store::put(&tx, "pane", &pane.id.0, &pane)?;
    worktrees::record_pane_checkouts(&tx, &wt.id)?;
    remember(&mut wt, added);
    tx.execute(
        "INSERT INTO pane_launches(pane,attempt) VALUES(?,0)",
        [&pane.id.0],
    )
    .map_err(anyhow::Error::from)?;
    wt.layout = Some(copy(&layout)?);
    store::put(&tx, "worktree", &wt.id.0, &wt)?;
    tx.commit().map_err(anyhow::Error::from)?;
    publish(&s)?;
    Ok((pane, layout))
}

fn closing_requested(state: &Shared, id: &PaneId, addr: &str) -> Result<bool> {
    Ok(state.borrow().store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM terminal_stops WHERE owner=? AND terminal=? AND closing=1)",
        params![id.0, addr],
        |r| r.get(0),
    )?)
}

pub(super) fn finish_interrupted_close(
    state: &Shared,
    id: &PaneId,
    terminal: &Terminal,
) -> Result<bool> {
    if !closing_requested(state, id, &terminal.hc_terminal_id)? {
        return Ok(false);
    }
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    let state = state.clone();
    let addr = terminal.hc_terminal_id.clone();
    tokio::task::spawn_local(async move {
        let lock = state
            .borrow()
            .session_operations
            .for_manager(&pane.worktree_id.0);
        let _guard = lock.lock().await;
        let current = store::get::<Pane>(&state.borrow().store.db, "pane", &pane.id.0);
        if let Ok(current) = current
            && current
                .terminal
                .as_ref()
                .is_some_and(|t| t.hc_terminal_id == addr)
            && !matches!(
                current.state,
                PaneState::Switching {
                    cause: SwitchReason::MachineMove,
                    ..
                }
            )
        {
            let result = async {
                if !closing_requested(&state, &pane.id, &addr)? {
                    return Ok(());
                }
                let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
                save_finished_screen(&state, &mut peer, &current, &addr).await?;
                mark_closed(&state, &pane.id)
            }
            .await;
            if let Err(e) = result {
                eprintln!("Completing interrupted Pane close: {e}");
            }
        }
    });
    Ok(true)
}

pub(super) fn mark_closed(state: &Shared, id: &PaneId) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
    if matches!(pane.state, PaneState::Closed) {
        return Ok(());
    }
    let mut wt: Worktree = store::get(&tx, "worktree", &pane.worktree_id.0)?;
    wt.layout = wt.layout.and_then(|layout| remove(layout, id));
    store::put(&tx, "worktree", &wt.id.0, &wt)?;
    tx.execute(
        "UPDATE pane_launches SET delivery=?1,launch_generation=launch_generation+1 WHERE pane=?2",
        rusqlite::params![launch::Delivery::Complete, id.0],
    )?;
    close_state(&tx, &mut pane)?;
    tx.commit()?;
    publish(&s)
}

pub(super) async fn manager_add(
    state: &Shared,
    session: &str,
    entry: &crate::hc::Entry,
) -> Result<Value, Fault> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        role: String,
    }
    let input: Input = decode(entry.data["input"].clone())?;
    let (wt, role) = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        let session: Session = store::get(&s.store.db, "session", session)?;
        let id = session
            .worktree_id
            .ok_or_else(|| Fault::invalid("Current Session has no Worktree yet".into()))?;
        let wt: Worktree = store::get(&s.store.db, "worktree", &id.0)?;
        let role = role_named(&s, &wt, &input.role)?;
        (id, role)
    };
    let pane = add_role(
        state,
        &wt,
        AddRole::ById(&role),
        "",
        None,
        entry.request_id.as_deref(),
    )
    .await?;
    Ok(json!(pane.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(id: &str, name: &str) -> Role {
        serde_json::from_value(json!({"id":id,"config":{"name":name,"instructions":""}})).unwrap()
    }

    #[test]
    fn on_demand_names_match_one_team_role_by_id_display_or_instance_name() {
        for agent in ["qa", "RÉVISION QA", "ROLE-726F6C653A7161"] {
            let matched = matching_team_role(vec![role("role:qa", "Révision QA")], agent).unwrap();
            assert_eq!(matched.id.0, "role:qa");
        }
        let ambiguous = matching_team_role(
            vec![role("role:qa", "Tester"), role("role:expert", "QA")],
            "qa",
        )
        .unwrap_err();
        assert!(ambiguous.message.contains("Multiple Roles"));
    }
}
