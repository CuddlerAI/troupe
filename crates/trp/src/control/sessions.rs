#[path = "archive.rs"]
mod archive;
#[path = "artifacts.rs"]
mod artifacts;
#[path = "attachments.rs"]
mod attachments;
#[path = "board_items.rs"]
pub(super) mod board_items;
#[path = "board_links.rs"]
mod board_links;
#[path = "conversation.rs"]
mod conversation;
#[path = "explorer.rs"]
mod explorer;
#[path = "launch.rs"]
mod launch;
#[path = "manager_transcript.rs"]
pub(crate) mod manager_transcript;
#[path = "pane_status.rs"]
mod pane_status;
#[path = "conversation_queue.rs"]
mod queue;
#[path = "reconcile.rs"]
mod reconcile;
#[path = "rewind.rs"]
mod rewind;
pub(crate) use reconcile::raw_list as unmatched_terminals_raw;
#[path = "panes.rs"]
mod panes;
#[path = "plugins.rs"]
mod plugins;
#[path = "profile_order.rs"]
mod profile_order;
#[path = "profile_switch.rs"]
mod profile_switch;
#[path = "quota.rs"]
pub(crate) mod quota;
pub(super) use plugins::{
    before_machine_add, cleanup_machine as cleanup_plugin_machine, reachable as plugin_reachable,
    start_cleanup,
};
#[path = "delivery.rs"]
mod delivery;
#[path = "dispatch.rs"]
mod dispatch;
#[path = "hot_switch.rs"]
pub(crate) mod hot_switch;
pub(crate) use dispatch::send_notice;
#[path = "handoff.rs"]
mod handoff;
#[path = "project_terminals.rs"]
mod project_terminals;
#[path = "projects.rs"]
mod projects;
#[path = "review.rs"]
mod review;
#[path = "takeover.rs"]
mod takeover;
pub(super) use projects::{
    check_profile_edit, check_profile_order, ensure_board_directory, probe_project_change,
};
#[path = "repository_sync.rs"]
pub(super) mod repository_sync;
#[path = "task_checkouts.rs"]
mod task_checkouts;
#[path = "worktrees.rs"]
mod worktrees;
#[path = "writer_handoff.rs"]
mod writer_handoff;
use super::{Fault, State};
use crate::{hc::Peer, runtime_store as store};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
pub(super) use conversation::{
    collector_receipt, read_from as read_history_from, recover_submissions,
};
#[cfg(feature = "test-support")]
pub(crate) use launch::Delivery as LaunchDelivery;
pub(super) use launch::{
    CODEX_SKILLS_INDEX_BUDGET, build_codex_skills_index, cleanup_trust, cli_name,
    write as write_file,
};
use rusqlite::params;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{cell::RefCell, path::Path, rc::Rc, time::Duration};
use troupe_contract::{
    config::{Cli, resolve_profile_machine},
    domain::*,
    events::{Change, Event, NoticeReason},
    ids::*,
    params::*,
};
use trp::channels;
pub(super) fn recover(state: &Shared) -> Result<()> {
    let sessions = store::list::<Session>(&state.borrow().store.db, "session")?;
    for session in sessions.iter().filter(|session| manager_starting(session)) {
        record_manager_launch_error(
            state,
            session,
            &Fault::invalid(
                "Control plane restart interrupted Manager launch. Relaunch the Manager.".into(),
            ),
        )?;
    }
    attachments::recover(state)?;
    queue::start(state);
    reconcile::start(state);
    dispatch::recover_receipts(state)?;
    dispatch::start(state);
    hot_switch::start(state);
    delivery::start(state);
    launch::failure::recover(state)?;
    pane_status::recover(state)?;
    quota::start(state);
    handoff::recover(state)?;
    takeover::start(state);
    worktrees::recover(state)?;
    archive::recover(state)
}
fn machine_id_for_core(state: &State, core: &str) -> Result<MachineId> {
    Ok(state
        .store
        .machines()?
        .into_iter()
        .find(|machine| machine.hc_machine_id.as_deref() == Some(core))
        .map(|machine| machine.id)
        .unwrap_or_else(|| MachineId(format!("machine:{core}"))))
}

const MANAGER_HC_TIMEOUT: Duration = Duration::from_secs(10);
type Shared = Rc<RefCell<State>>;
impl super::KeyedLocks {
    fn for_project(&self, project: &ProjectId) -> Rc<tokio::sync::Mutex<()>> {
        self.for_key(&project.0)
    }

    pub(crate) fn for_manager(&self, short: &str) -> Rc<tokio::sync::Mutex<()>> {
        self.for_key(short)
    }
}
pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "machine.checkHosting"
            | "project.checkHosting"
            | "project.probeDirectory"
            | "project.listBranches"
            | "project.createBranch"
            | "project.pushBranch"
            | "project.listDirectories"
            | "project.createDirectory"
            | "plugin.check"
            | "plugin.login"
            | "plugin.closeLogin"
            | "plugin.delete"
            | "projectTerminal.roots"
            | "projectTerminal.create"
            | "projectTerminal.restart"
            | "projectTerminal.close"
            | "project.close"
            | "project.reopen"
            | "project.delete"
            | "agent.prompt"
            | "pane.answer"
            | "client.seen"
            | "session.create"
            | "session.list"
            | "session.get"
            | "session.update"
            | "session.archive"
            | "session.delete"
            | "session.relaunch"
            | "session.resume"
            | "session.resumeAutomatic"
            | "cliProfile.switch"
            | "session.nextLevel"
            | "worktree.create"
            | "worktree.list"
            | "worktree.get"
            | "worktree.update"
            | "worktree.retryPrepare"
            | "worktree.deliver"
            | "worktree.archive"
            | "worktree.delete"
            | "worktree.abandon"
            | "worktree.withdraw"
            | "archive.deleteLeftover"
            | "worktree.deleteLeftover"
            | "archive.get"
            | "archive.readFile"
            | "conversation.beginAttachment"
            | "conversation.appendAttachment"
            | "conversation.finishAttachment"
            | "conversation.deleteAttachment"
            | "conversation.readAttachment"
            | "conversation.suggestions"
            | "conversation.interrupt"
            | "conversation.send"
            | "conversation.editAndResend"
            | "conversation.queueUpdate"
            | "conversation.queueDelete"
            | "conversation.queueReorder"
            | "conversation.queueSteer"
            | "conversation.queueResume"
            | "conversation.searchFiles"
            | "explorer.roots"
            | "explorer.list"
            | "explorer.search"
            | "explorer.readFile"
            | "explorer.resolvePath"
            | "pane.relaunch"
            | "pane.resume"
            | "pane.nextLevel"
            | "pane.resumeAutomatic"
            | "pane.get"
            | "pane.list"
            | "pane.create"
            | "pane.move"
            | "terminal.resolve"
            | "terminal.unrecognized"
            | "pane.close"
            | "pane.delete"
            | "pane.changeRole"
    )
}
fn decode<T: DeserializeOwned>(value: Value) -> Result<T, Fault> {
    serde_json::from_value(value).map_err(|e| Fault::invalid(e.to_string()))
}
fn publish(state: &State) -> Result<()> {
    state.changes.send_replace(state.store.latest()?);
    Ok(())
}
pub(super) fn exec_output(result: Value) -> Result<String> {
    let bytes = |key: &str| -> Result<String> {
        Ok(String::from_utf8(
            STANDARD.decode(result[key].as_str().unwrap_or(""))?,
        )?)
    };
    ensure!(
        result["code"] == 0,
        "Machine command failed: {}",
        bytes("stderr")?
    );
    ensure!(result["truncated"] != true, "Incomplete Machine output");
    bytes("stdout")
}
async fn exec(peer: &mut Peer, on: Option<&str>, argv: Value) -> Result<String> {
    exec_output(
        peer.call("machine.exec", json!({"on":on,"argv":argv}))
            .await?,
    )
}
pub(super) enum MachineRoute {
    Address(Option<String>),
    Unavailable,
}

async fn lookup_route(peer: &mut Peer, core: &str, connected_only: bool) -> Result<MachineRoute> {
    if peer.local_core_id().await? == core {
        return Ok(MachineRoute::Address(None));
    }
    let rows = peer.call("machine.list", json!({})).await?;
    let route = rows["machines"]
        .as_array()
        .context("Missing Machine inventory")?
        .iter()
        .find(|m| m["id"] == core && (!connected_only || m["state"] == "connected"))
        .and_then(|m| m["name"].as_str());
    Ok(match route {
        Some(name) => MachineRoute::Address(Some(name.to_owned())),
        None => MachineRoute::Unavailable,
    })
}

pub(super) async fn route(peer: &mut Peer, core: &str) -> Result<Option<String>> {
    match lookup_route(peer, core, false).await? {
        MachineRoute::Address(on) => Ok(on),
        MachineRoute::Unavailable => anyhow::bail!("Machine disconnected: {core}"),
    }
}

#[derive(Debug)]
struct WaitingForMachine {
    machine: MachineId,
    name: String,
}

impl std::fmt::Display for WaitingForMachine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Waiting for {} to reconnect", self.name)
    }
}

async fn required_machine_route(
    state: &Shared,
    peer: &mut Peer,
    core: &str,
    machine: &MachineId,
) -> Result<Option<String>> {
    route(peer, core).await.with_context(|| WaitingForMachine {
        machine: machine.clone(),
        name: state
            .borrow()
            .store
            .hc_machine(&machine.0)
            .ok()
            .flatten()
            .map_or_else(|| machine.0.clone(), |m| m.config.name),
    })
}

pub(super) async fn available_route(
    state: &Shared,
    peer: &mut Peer,
    core: &str,
) -> Result<MachineRoute> {
    if state.borrow().store.machines()?.iter().any(|machine| {
        machine.hc_machine_id.as_deref() == Some(core)
            && matches!(machine.connection, Connection::Offline)
    }) {
        return Ok(MachineRoute::Unavailable);
    }
    lookup_route(peer, core, true).await
}

fn session_location(state: &State, session: &SessionId) -> Result<Option<(String, String)>> {
    use rusqlite::OptionalExtension;
    Ok(state
        .store
        .db
        .query_row(
            "SELECT machine,project FROM session_locations WHERE id=?",
            [&session.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

pub(super) fn project_repository_on(
    state: &State,
    project: &Project,
    core: &str,
) -> Result<Option<String>> {
    Ok(repository_on(state, project, core)?.map(|repo| repo.path.clone()))
}

fn repository_on<'a>(
    state: &State,
    project: &'a Project,
    core: &str,
) -> Result<Option<&'a troupe_contract::config::RepoLocation>> {
    for repo in &project.config.repositories {
        if crate::db::machine_core(&state.store.db, &repo.machine_id)?.as_deref() == Some(core) {
            return Ok(Some(repo));
        }
    }
    Ok(None)
}

fn identity(state: &State, id: &MachineId) -> Result<String> {
    crate::db::machine_core(&state.store.db, id)?.context("Machine has no hc identity")
}
fn component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.chars().any(char::is_control)
}
fn check_team(
    catalog: &crate::config::Catalog,
    team: &TeamId,
    project: &ProjectId,
) -> Result<(), Fault> {
    if catalog.team(&team.0)?.project_id.as_ref() != Some(project) {
        return Err(Fault::invalid("Team belongs to another Project".into()));
    }
    Ok(())
}
async fn create(state: &Shared, input: NewSession) -> Result<Value, Fault> {
    let project_id = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        s.accepted.manager(&input.manager_id.0)?.project_id
    };
    let project_lock = state.borrow().session_operations.for_project(&project_id);
    let project_guard = project_lock.lock().await;
    let (manager, project, team, profiles, config_epoch) = {
        let s = state.borrow();
        let manager = s.accepted.manager(&input.manager_id.0)?;
        if manager.project_id != project_id {
            return Err(Fault::invalid("Manager Project changed. Try again.".into()));
        }
        let project = s.accepted.require_open_project(&project_id.0)?;
        let team = input
            .team_id
            .unwrap_or_else(|| manager.config.default_team_id.clone());
        check_team(&s.accepted, &team, &manager.project_id)?;
        let profiles = manager
            .config
            .cli_order
            .iter()
            .filter_map(|id| s.accepted.profile(&id.0).ok())
            .collect::<Vec<_>>();
        (manager, project, team, profiles, s.config_epoch)
    };
    let id = SessionId(format!("session:{}", channels::random_id()?));
    let mut peer = Peer::bounded(MANAGER_HC_TIMEOUT).await?;
    let choice = profile_order::select_live(
        state,
        &mut peer,
        &project.config.primary_machine_id,
        &profiles,
        &manager.config.cli_order,
        0,
    )
    .await?;
    let (core, on) = match &choice.selected {
        Some(live) => (live.core.clone(), live.on.as_deref()),
        None => (peer.local_core_id().await?.to_owned(), None),
    };
    let control = state.borrow().store.control_id()?;
    let (directory, _) = create_directory(&mut peer, on, &id, &project, None, &control).await?;
    let initial = choice
        .selected
        .as_ref()
        .map(|live| &live.profile)
        .or_else(|| profiles.first());
    let primary = &project.config.primary_machine_id;
    let (mut session, generation) = {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        tx.execute("INSERT INTO session_locations(id,project,machine,directory,control_id) VALUES(?,?,?,?,?)",
            params![id.0, project.id.0, core, directory, control])?;
        let short = channels::allocate(&tx, channels::Owner::Manager(&id))?;
        let mut session = Session {
            id,
            manager_id: manager.id.clone(),
            name: input.name,
            phase: SessionPhase::Draft,
            team_id: team,
            worktree_id: None,
            manager_short_id: short,
            manual_profile_id: None,
            manager_machine_id: Some(
                initial
                    .map_or(primary, |profile| {
                        resolve_profile_machine(&profile.config, primary)
                    })
                    .clone(),
            ),
            manager_terminal: None,
            transfer_progress: None,
            conversation_state: ConversationState::Stopped,
            queued_messages: vec![],
            queue_paused: false,
            context_usage: None,
            quota_limit: None,
            reply_started_at: None,
            last_activity_at: Some(crate::board::timestamp(&tx)?),
            manager_state: PaneState::Unknown {
                reason: UnknownReason::Startup,
                last_lines: Vec::new(),
                last_known: None,
            },
            current_profile_id: initial.map(|profile| profile.id.clone()),
            cli_sessions: vec![],
        };
        let generation = ManagerStartup::generation(&tx, &session)?;
        put_session(&tx, &mut session)?;
        tx.commit()?;
        publish(&s)?;
        (session, generation)
    };
    drop(project_guard);
    let mut startup = ManagerStartup {
        generation,
        lock: state
            .borrow()
            .session_operations
            .for_manager(&session.manager_short_id.0),
    };
    let reply = json!(session);
    let config_unchanged = state.borrow().config_epoch == config_epoch;
    let state = state.clone();
    tokio::task::spawn_local(async move {
        let result = async {
            let (target, fresh) = if config_unchanged {
                (
                    ManagerTarget {
                        peer,
                        order_len: manager.config.cli_order.len(),
                        manager,
                        project,
                        choice,
                    },
                    Some(directory),
                )
            } else {
                (select_manager(&state, &session).await?, None)
            };
            launch_manager(
                &state,
                &mut session,
                target,
                false,
                fresh,
                Some(&mut startup),
            )
            .await
        }
        .await;
        if let Err(error) = result
            && let Err(failure) = startup.failed(&state, &session, &error).await
        {
            eprintln!(
                "Recording Manager launch failure {}: {failure:#}",
                session.id.0
            );
        }
    });
    Ok(reply)
}

fn manager_starting(session: &Session) -> bool {
    !matches!(session.phase, SessionPhase::Archived)
        && session.manager_terminal.is_none()
        && matches!(
            session.manager_state,
            PaneState::Unknown {
                reason: UnknownReason::Startup,
                ..
            }
        )
}

struct ManagerStartup {
    generation: u64,
    lock: Rc<tokio::sync::Mutex<()>>,
}

impl ManagerStartup {
    fn label(&self, control: &str) -> String {
        format!("{control}:{}", self.generation)
    }

    fn parse_label(label: &str, control: &str) -> Option<u64> {
        label.strip_prefix(control)?.strip_prefix(':')?.parse().ok()
    }

    fn generation(db: &rusqlite::Connection, session: &Session) -> Result<u64> {
        let generation = db.query_row(
            "SELECT generation FROM doc_owners WHERE kind='session' AND owner=? AND short=?",
            params![session.id.0, session.manager_short_id.0],
            |row| row.get(0),
        )?;
        Ok(generation)
    }

    fn current(&self, state: &Shared, session: &Session) -> Result<bool> {
        let s = state.borrow();
        if attachments::check_closing(&s, &session.id).is_err() {
            return Ok(false);
        }
        let db = &s.store.db;
        let Some(latest) = store::get_opt::<Session>(db, "session", &session.id.0)? else {
            return Ok(false);
        };
        Ok(manager_starting(&latest)
            && latest.manager_short_id == session.manager_short_id
            && Self::generation(db, &latest)? == self.generation)
    }

    fn check(&self, state: &Shared, session: &Session) -> Result<()> {
        ensure!(self.current(state, session)?, "Manager launch canceled");
        Ok(())
    }

    async fn failed(&self, state: &Shared, session: &Session, error: &Fault) -> Result<()> {
        let _guard = self.lock.lock().await;
        if self.current(state, session)? {
            record_manager_launch_error(state, session, error)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Default)]
struct StartupCheck<'a>(Option<(&'a ManagerStartup, &'a Shared, &'a Session)>);

impl<'a> StartupCheck<'a> {
    fn new(startup: Option<&'a ManagerStartup>, state: &'a Shared, session: &'a Session) -> Self {
        Self(startup.map(|attempt| (attempt, state, session)))
    }

    fn check(self) -> Result<()> {
        if let Some((attempt, state, session)) = self.0 {
            attempt.check(state, session)?;
        }
        Ok(())
    }
}

async fn startup_guard<'a>(
    state: &Shared,
    session: &Session,
    startup: Option<&'a ManagerStartup>,
) -> Result<Option<tokio::sync::MutexGuard<'a, ()>>> {
    let Some(startup) = startup else {
        return Ok(None);
    };
    let guard = startup.lock.lock().await;
    startup.check(state, session)?;
    Ok(Some(guard))
}

async fn block_launch(
    state: &Shared,
    session: &Session,
    startup: Option<&ManagerStartup>,
    blocked: PaneState,
) -> Result<Value, Fault> {
    let _guard = startup_guard(state, session, startup).await?;
    let mut latest: Session = store::get(&state.borrow().store.db, "session", &session.id.0)?;
    latest
        .manager_machine_id
        .clone_from(&session.manager_machine_id);
    latest
        .current_profile_id
        .clone_from(&session.current_profile_id);
    latest.manager_state = blocked;
    save_session(state, &mut latest, ManagerUpdate::Stopped)?;
    Ok(json!(latest))
}

async fn manager_directory(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
    session: &Session,
    project: &Project,
) -> Result<String> {
    let previous = artifacts::manager_location(state, &session.id)?;
    if let Some((owner, path)) = &previous
        && owner == core
    {
        return Ok(path.clone());
    }
    let control = state.borrow().store.control_id()?;
    let (directory, _) = create_directory(
        peer,
        on,
        &session.id,
        project,
        previous.as_ref().map(|(_, path)| path.as_str()),
        &control,
    )
    .await?;
    state.borrow().store.db.execute(
        "INSERT INTO session_locations(id,project,machine,directory,control_id) VALUES(?,?,?,?,?)
         ON CONFLICT(id) DO UPDATE SET machine=excluded.machine,directory=excluded.directory",
        params![session.id.0, project.id.0, core, directory, control],
    )?;
    Ok(directory)
}

async fn create_directory(
    peer: &mut Peer,
    on: Option<&str>,
    id: &SessionId,
    project: &Project,
    previous: Option<&str>,
    control: &str,
) -> Result<(String, bool)> {
    let number = id.0.trim_start_matches("session:");
    let project_dir = previous
        .and_then(|path| Path::new(path).parent()?.file_name()?.to_str())
        .unwrap_or_else(|| {
            if component(&project.config.name) {
                &project.config.name
            } else {
                &project.id.0
            }
        });
    let mkdir = r#"set -eu
umask 077
base="${XDG_DATA_HOME:-$HOME/.local/share}/troupe/runs/$3/$1"
if [ -e "$base/$2" ] || [ -L "$base/$2" ]; then printf 'existing:'; fi
mkdir -p -- "$base/$2/manager/troupe"
printf %s "$base/$2"
"#;
    let output = exec(
        peer,
        on,
        json!(["sh", "-c", mkdir, "trp", project_dir, number, control]),
    )
    .await?;
    Ok(match output.strip_prefix("existing:") {
        Some(path) => (path.to_owned(), false),
        None => (output, true),
    })
}

fn refuse_while_archiving(state: &Shared, session: &Session) -> Result<(), Fault> {
    check_manager_archive(&state.borrow().store.db, session)
}

fn check_manager_archive(db: &rusqlite::Connection, session: &Session) -> Result<(), Fault> {
    if matches!(session.phase, SessionPhase::Archived) {
        return Err(Fault::invalid("Archived Sessions are read-only".into()));
    }
    if let Some(wt) = &session.worktree_id {
        let wt: Worktree = store::get(db, "worktree", &wt.0)?;
        if archive::frozen(db, &wt)? {
            return Err(Fault::invalid(
                "Cannot relaunch Manager during archival".into(),
            ));
        }
    }
    Ok(())
}
async fn relaunch(state: &Shared, id: SessionId, resume: bool) -> Result<Value, Fault> {
    let mut session: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
    if matches!(session.phase, SessionPhase::Archived) {
        return Err(Fault::invalid("Archived Sessions are read-only".into()));
    }
    let confirming = match (&session.phase, &session.worktree_id) {
        (SessionPhase::Abandoning, Some(id)) => {
            let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &id.0)?;
            matches!(
                wt.archive_progress,
                ArchiveProgress::Blocked {
                    step: ArchiveStep::Preflight,
                    ..
                }
            ) && archive::waiting_for_manager(state, id)?
        }
        _ => false,
    };
    if !confirming {
        refuse_while_archiving(state, &session)?;
    }
    if let Some(terminal) = &session.manager_terminal
        && launch::needs_relaunch(&session.manager_state)
    {
        let core = identity(&state.borrow(), &terminal.machine_id)?;
        let mut peer = Peer::bounded(MANAGER_HC_TIMEOUT).await?;
        if matches!(
            available_route(state, &mut peer, &core).await?,
            MachineRoute::Address(_)
        ) {
            stop_terminal(state, &id.0, Some(terminal), true).await?;
        }
        session = store::get(&state.borrow().store.db, "session", &id.0)?;
        if !confirming {
            refuse_while_archiving(state, &session)?;
        }
    }
    restart_manager(state, &mut session, resume).await
}

struct ManagerTarget {
    peer: Peer,
    manager: Manager,
    project: Project,
    choice: profile_order::Selection<profile_order::LiveProfile>,
    order_len: usize,
}

async fn restart_manager(
    state: &Shared,
    session: &mut Session,
    resume: bool,
) -> Result<Value, Fault> {
    let target = select_manager(state, session).await?;
    launch_manager(state, session, target, resume, None, None).await
}

async fn select_manager(state: &Shared, session: &Session) -> Result<ManagerTarget, Fault> {
    let (manager, project, launch_order, profiles) = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        let manager = s.accepted.manager(&session.manager_id.0)?;
        let launch_order = session
            .manual_profile_id
            .clone()
            .map(|id| vec![id])
            .unwrap_or_else(|| manager.config.cli_order.clone());
        let project = s.accepted.project(&manager.project_id.0)?;
        let profiles = launch_order
            .iter()
            .filter_map(|id| s.accepted.profile(&id.0).ok())
            .collect::<Vec<_>>();
        (manager, project, launch_order, profiles)
    };
    let mut peer = Peer::bounded(MANAGER_HC_TIMEOUT).await?;
    if let Some(t) = &session.manager_terminal {
        let old_core = identity(&state.borrow(), &t.machine_id)?;
        let old_online = matches!(
            available_route(state, &mut peer, &old_core).await?,
            MachineRoute::Address(_)
        );
        if old_online {
            match peer
                .call("terminal.get", json!({"terminal":t.hc_terminal_id}))
                .await
            {
                Ok(t) if t["state"] != "finished" => {
                    return Err(Fault::invalid(
                        "Manager is still running. No relaunch needed.".into(),
                    ));
                }
                Ok(_) => {}
                Err(e) if crate::hc::kind(&e) == Some("not_found") => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    let start = if manager_starting(session) {
        0
    } else {
        launch_order
            .iter()
            .position(|profile| Some(profile) == session.current_profile_id.as_ref())
            .unwrap_or(0)
    };
    let choice = profile_order::select_live(
        state,
        &mut peer,
        &project.config.primary_machine_id,
        &profiles,
        &launch_order,
        start,
    )
    .await?;
    Ok(ManagerTarget {
        peer,
        manager,
        project,
        choice,
        order_len: launch_order.len(),
    })
}

struct LaunchDirectory {
    core: String,
    path: String,
    uncommitted: bool,
}

impl LaunchDirectory {
    async fn cleanup(
        self,
        state: &Shared,
        session: &Session,
        startup: Option<&ManagerStartup>,
    ) -> Result<()> {
        if let Some(attempt) = startup {
            let _guard = attempt.lock.lock().await;
            let closed =
                store::get_opt::<Session>(&state.borrow().store.db, "session", &session.id.0)?
                    .is_none_or(|latest| matches!(latest.phase, SessionPhase::Archived));
            if !closed {
                let in_use = !self.uncommitted
                    || artifacts::manager_location(state, &session.id)?
                        .is_some_and(|(core, path)| core == self.core && path == self.path);
                if in_use {
                    return Ok(());
                }
            }
        }
        let number = session
            .id
            .0
            .strip_prefix("session:")
            .filter(|n| component(n))
            .context("invalid Session ID")?;
        let path = Path::new(&self.path);
        let project = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|p| p.to_str())
            .filter(|p| component(p))
            .context("invalid Project directory")?;
        let control = state.borrow().store.control_id()?;
        ensure!(
            path.is_absolute()
                && path.ends_with(
                    Path::new("troupe/runs")
                        .join(control)
                        .join(project)
                        .join(number)
                ),
            "invalid Session directory"
        );
        let mut peer = Peer::bounded(MANAGER_HC_TIMEOUT).await?;
        let on = route(&mut peer, &self.core).await?;
        exec(
            &mut peer,
            on.as_deref(),
            json!(["rm", "-rf", "--", self.path]),
        )
        .await?;
        Ok(())
    }
}

async fn launch_manager(
    state: &Shared,
    session: &mut Session,
    target: ManagerTarget,
    resume: bool,
    created_directory: Option<String>,
    mut startup: Option<&mut ManagerStartup>,
) -> Result<Value, Fault> {
    let mut cleanup = None;
    let result = launch_manager_inner(
        state,
        session,
        target,
        resume,
        created_directory,
        startup.as_deref_mut(),
        &mut cleanup,
    )
    .await;
    if let Some(directory) = cleanup
        && let Err(error) = directory.cleanup(state, session, startup.as_deref()).await
    {
        eprintln!(
            "Cleaning Manager launch directory {}: {error:#}",
            session.id.0
        );
    }
    result
}

async fn launch_manager_inner(
    state: &Shared,
    session: &mut Session,
    target: ManagerTarget,
    resume: bool,
    created_directory: Option<String>,
    mut startup: Option<&mut ManagerStartup>,
    cleanup: &mut Option<LaunchDirectory>,
) -> Result<Value, Fault> {
    if let Some(attempt) = &startup {
        attempt.check(state, session)?;
    }
    let ManagerTarget {
        mut peer,
        manager,
        project,
        choice,
        order_len,
    } = target;
    let id = session.id.clone();
    let fresh = created_directory.is_some();
    let previous_location = if fresh {
        None
    } else {
        artifacts::manager_location(state, &id)?
    };
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        choice.notify(&tx, &id, None)?;
        tx.commit()?;
    }
    let Some(profile_order::LiveProfile {
        index,
        profile,
        core,
        on,
    }) = choice.selected
    else {
        if !fresh && previous_location.is_none() {
            let local = peer.local_core_id().await?.to_owned();
            manager_directory(state, &mut peer, None, &local, session, &project).await?;
        }
        let blocked = PaneState::Known {
            activity: Activity::Blocked {
                reason: BlockedReason::Error,
                message: choice.skipped.join("; "),
                actions: vec![RecoveryAction::Relaunch],
                quota_exhausted: None,
            },
        };
        return block_launch(state, session, startup.as_deref(), blocked).await;
    };
    let machine = resolve_profile_machine(&profile.config, &project.config.primary_machine_id);
    if identity(&state.borrow(), machine)? != core {
        return Err(Fault::invalid(
            "Machine identity changed. Try again.".into(),
        ));
    }
    let had_previous = session.manager_terminal.is_some() || !session.cli_sessions.is_empty();
    let relocated = previous_location
        .as_ref()
        .filter(|(old_core, _)| old_core != &core)
        .map(|(old_core, old_dir)| (old_core.as_str(), old_dir.as_str()));
    let old_machine = session.manager_machine_id.replace(machine.clone());
    session.current_profile_id = Some(profile.id.clone());
    let moved =
        had_previous && (relocated.is_some() || old_machine.is_some_and(|id| id != *machine));
    let handoff_pending = handoff::manager_ready(&state.borrow().store.db, &id)?;
    let text_handoff = moved
        || handoff_pending
        || session
            .cli_sessions
            .last()
            .is_some_and(|last| !last.matches_profile(&profile.config));
    if profile_order::login_required(&state.borrow(), machine, &profile.config.cli) {
        if !fresh && previous_location.is_none() {
            manager_directory(state, &mut peer, on.as_deref(), &core, session, &project).await?;
        }
        let blocked =
            profile_order::auth_state(vec![RecoveryAction::Relaunch], index + 1 < order_len);
        return block_launch(state, session, startup.as_deref(), blocked).await;
    }
    if moved && let Some(progress) = &mut session.transfer_progress {
        progress.stage = TransferStage::TransferChanges;
        save_session(state, session, ManagerUpdate::StateChanged)?;
    }
    let attempt = StartupCheck::new(startup.as_deref(), state, session);
    if startup.is_some() {
        let original = previous_location
            .clone()
            .or_else(|| created_directory.clone().map(|path| (core.clone(), path)));
        *cleanup = original.map(|(core, path)| LaunchDirectory {
            core,
            path,
            uncommitted: false,
        });
    }
    let mut mirrored_attachments: Vec<(AttachmentId, String)> = Vec::new();
    let directory = if let Some(directory) = created_directory {
        directory
    } else if let Some((_, old_directory)) = relocated {
        let _ = artifacts::sync_task_from_manager_fresh(state, &id).await;
        attempt.check()?;
        let control = state.borrow().store.control_id()?;
        let (new_dir, created) = create_directory(
            &mut peer,
            on.as_deref(),
            &id,
            &project,
            Some(old_directory),
            &control,
        )
        .await?;
        if created {
            *cleanup = Some(LaunchDirectory {
                core: core.clone(),
                path: new_dir.clone(),
                uncommitted: true,
            });
        }
        attempt.check()?;
        artifacts::mirror_all_to_manager(state, &mut peer, on.as_deref(), &id, Path::new(&new_dir))
            .await?;
        attempt.check()?;
        mirrored_attachments = attachments::mirror_to_target(
            state,
            &id,
            &core,
            &format!("{new_dir}/attachments"),
            true,
        )
        .await?;
        new_dir
    } else {
        let directory =
            manager_directory(state, &mut peer, on.as_deref(), &core, session, &project).await?;
        attempt.check()?;
        let _ = artifacts::sync_task_from_manager_fresh(state, &id).await;
        attempt.check()?;
        let _ = artifacts::mirror_missing_results_fresh(state, &id).await;
        attempt.check()?;
        let _ = attachments::mirror_to_manager(state, &id, false).await;
        directory
    };
    attempt.check()?;
    let handoff_file = if text_handoff {
        let task_exists = artifacts::exists(state, &id, "task.md")?
            || launch::file_exists(
                &mut peer,
                on.as_deref(),
                &Path::new(&directory).join("task.md"),
            )
            .await?;
        attempt.check()?;
        let (path, text) = handoff::write_manager(
            state,
            &handoff::ManagerContext {
                session,
                order: &manager.config.cli_order,
                to: &profile.id,
                dir: Path::new(&directory),
                task_exists,
                moved_from: relocated.map(|(_, old_dir)| old_dir),
            },
        )?;
        let name = artifacts::handoff_name(&path)?;
        artifacts::write_authoritative(
            state,
            &id,
            artifacts::ArtifactKind::Handoff,
            &name,
            text.as_bytes(),
        )?;
        launch::write(&mut peer, on.as_deref(), Path::new(&path), text.as_bytes()).await?;
        Some(path)
    } else {
        None
    };
    let credentials = {
        let guard = startup_guard(state, session, startup.as_deref()).await?;
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
        if let Some(old) = session
            .manager_terminal
            .as_ref()
            .filter(|t| t.machine_id != *machine)
        {
            takeover::record(&tx, &session.id.0, old)?;
        }
        let credentials = channels::launch(&tx, &session.manager_short_id, on.as_deref())?;
        tx.execute(
            "DELETE FROM manager_turn_notices WHERE session=?",
            [&session.id.0],
        )
        .map_err(anyhow::Error::from)?;
        manager_transcript::before_launch(&tx, &session.id)?;
        manager_transcript::remember_cli(
            &tx,
            &session.id,
            &profile.config.cli,
            &profile.config.flags,
        )?;
        let generation = startup
            .as_ref()
            .map(|_| ManagerStartup::generation(&tx, session))
            .transpose()?;
        tx.commit().map_err(anyhow::Error::from)?;
        drop(guard);
        if let (Some(attempt), Some(generation)) = (&mut startup, generation) {
            attempt.generation = generation;
        }
        publish(&s)?;
        credentials
    };
    if let Some(progress) = &mut session.transfer_progress {
        progress.stage = TransferStage::StartTarget;
        save_session(state, session, ManagerUpdate::StateChanged)?;
    }
    let terminal = launch::manager(
        state,
        &mut peer,
        on.as_deref(),
        &core,
        launch::ManagerLaunch {
            rewinding: false,
            startup: startup.as_deref(),
            session,
            fresh,
            project: &project,
            machine,
            handbook: &manager.config.handbook,
            profile: &profile.config,
            dir: Path::new(&directory),
            resume: session
                .cli_sessions
                .last()
                .filter(|s| resume && !moved && !text_handoff && s.matches_profile(&profile.config))
                .map(|s| s.session_id.as_str()),
        },
        credentials,
    )
    .await;
    if startup.is_some()
        && let Err(error) = terminal
    {
        return Err(error.into());
    }
    let _guard = match startup_guard(state, session, startup.as_deref()).await {
        Ok(guard) => guard,
        Err(error) => {
            if let Ok(started) = &terminal {
                let addr = started.terminal["address"]
                    .as_str()
                    .context("hc returned no terminal address")?;
                archive::remove_terminal(&mut peer, addr, true).await?;
            }
            return Err(error.into());
        }
    };
    if terminal.is_ok()
        && let Some((old_core, old_directory)) = relocated
    {
        let old_machine = machine_id_for_core(&state.borrow(), old_core)?;
        let control = state.borrow().store.control_id()?;
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
        tx.execute(
            "INSERT INTO session_locations(id,project,machine,directory,control_id) VALUES(?,?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET machine=excluded.machine,directory=excluded.directory",
            params![session.id.0, project.id.0, core, directory, control],
        )
        .map_err(anyhow::Error::from)?;
        if let Some(wt_id) = &session.worktree_id {
            tx.execute(
                "INSERT OR IGNORE INTO worktree_resources(worktree,kind,value) VALUES(?,'remoteSessionDirectory',?)",
                params![
                    wt_id.0,
                    json!({
                        "machine": old_machine,
                        "core": old_core,
                        "path": old_directory,
                    })
                    .to_string()
                ],
            )
            .map_err(anyhow::Error::from)?;
        }
        attachments::commit_remote_paths(&tx, &id, &mirrored_attachments)?;
        dispatch::rewrite_queued_manager_dir(&tx, &id, old_directory, &directory)?;
        tx.commit().map_err(anyhow::Error::from)?;
    }
    if terminal.is_ok() {
        *cleanup = None;
    }
    let mut latest: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
    latest.current_profile_id = Some(profile.id.clone());
    latest.manager_machine_id = Some(machine.clone());
    latest.transfer_progress = None;
    let update = match terminal {
        Ok(started) => {
            latest.manager_terminal = Some(Terminal {
                machine_id: machine.clone(),
                hc_terminal_id: started.terminal["address"]
                    .as_str()
                    .context("hc returned no terminal address")?
                    .into(),
            });
            latest.conversation_state = ConversationState::Ready;
            latest.reply_started_at = None;
            if let Some(path) = &handoff_file {
                handoff::hold_manager(&state.borrow().store.db, &id, path, &profile.id)?;
            } else {
                latest.manager_state = PaneState::Known {
                    activity: Activity::Idle,
                };
            }
            ManagerUpdate::Launched(started.message_rules)
        }
        Err(e) => {
            latest.manager_state = PaneState::Known {
                activity: Activity::Blocked {
                    reason: BlockedReason::Error,
                    message: e.to_string(),
                    actions: vec![RecoveryAction::Relaunch],
                    quota_exhausted: None,
                },
            };
            ManagerUpdate::Stopped
        }
    };
    let launched = matches!(update, ManagerUpdate::Launched(_));
    save_session(state, &mut latest, update)?;
    if launched {
        pane_status::manager(state, &latest);
        if let (Some(path), Some(terminal)) = (handoff_file, &latest.manager_terminal) {
            handoff::greet_manager(
                state,
                id,
                terminal.hc_terminal_id.clone(),
                handoff::Expect {
                    cli: profile.config.cli.clone(),
                    model: profile.config.model.clone(),
                    short: latest.manager_short_id.0.clone(),
                },
                path,
            );
        }
    }
    Ok(json!(latest))
}

async fn stop_pane_terminal(state: &Shared, pane: &Pane) -> Result<(), Fault> {
    stop_terminal(
        state,
        &pane.id.0,
        pane.terminal.as_ref(),
        launch::failure::retained_prompt(pane),
    )
    .await
}

async fn stop_terminal(
    state: &Shared,
    owner: &str,
    terminal: Option<&Terminal>,
    wait: bool,
) -> Result<(), Fault> {
    let Some(terminal) = terminal else {
        return Ok(());
    };
    let core = identity(&state.borrow(), &terminal.machine_id)?;
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    let on = route(&mut peer, &core).await?;
    let running = match peer
        .call("terminal.get", json!({"terminal": terminal.hc_terminal_id}))
        .await
    {
        Ok(value) => value["state"] != "finished",
        Err(error) if crate::hc::kind(&error) == Some("not_found") => false,
        Err(error) => return Err(error.into()),
    };
    if running {
        pane_status::record_stop(state, owner, &terminal.hc_terminal_id, false)?;
        if let Err(error) = peer
            .call(
                "terminal.kill",
                json!({"on": on, "terminal": terminal.hc_terminal_id}),
            )
            .await
        {
            state.borrow().store.db.execute(
                "DELETE FROM terminal_stops WHERE owner=? AND terminal=? AND closing=0",
                params![owner, terminal.hc_terminal_id],
            )?;
            return Err(error.into());
        }
        if wait {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    match peer
                        .call("terminal.get", json!({"terminal":terminal.hc_terminal_id}))
                        .await
                    {
                        Ok(row) if row["state"] == "finished" => return Ok(()),
                        Err(error) if crate::hc::kind(&error) == Some("not_found") => return Ok(()),
                        Err(error) => return Err(error),
                        Ok(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                    }
                }
            })
            .await
            .context("Terminal still running. Try again.")??;
        }
    }
    Ok(())
}

fn next_profile<'a>(
    state: &State,
    profiles: &'a [CliProfile],
    order: &[CliProfileId],
    machine: &MachineId,
    current: Option<&CliProfileId>,
) -> Result<profile_order::Selection<(usize, &'a CliProfile)>> {
    let start = current
        .and_then(|id| order.iter().position(|candidate| candidate == id))
        .map_or(1, |position| position + 1);
    profile_order::select(state, machine, profiles, order, start)
}

fn refuse_pane_while_archiving(state: &Shared, pane: &Pane) -> Result<Worktree, Fault> {
    let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &pane.worktree_id.0)?;
    if archive::frozen(&state.borrow().store.db, &wt)? {
        return Err(Fault::invalid(
            "Cannot switch or resume this Pane during archival".into(),
        ));
    }
    Ok(wt)
}
async fn pane_next_level(state: &Shared, id: PaneId, cause: SwitchReason) -> Result<Value, Fault> {
    let current: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    let wt = refuse_pane_while_archiving(state, &current)?;
    let next_index = {
        let mut s = state.borrow_mut();
        let team = panes::working_team(&wt)?;
        current
            .role
            .as_ref()
            .context("Plain shell Panes do not support switching")?;
        let order = hot_switch::role_order(&team, &current).context("Missing Team Role")?;
        let fallback = profile_order::pane_fallback(&s, &wt, &current, &team)?;
        let last_choice = current
            .transfer_progress
            .as_ref()
            .filter(|p| p.pause_reason.as_deref() == Some(profile_order::SIGN_IN_REQUIRED))
            .and_then(|p| p.target_profile_id.as_ref())
            .or(current.current_profile_id.as_ref());
        let selection = next_profile(&s, &team.cli_profiles, order, &fallback, last_choice)?;
        let tx = s.store.db.transaction()?;
        selection.notify(&tx, &current.session_id, Some(&id))?;
        tx.commit()?;
        publish(&s)?;
        selection
            .selected
            .map(|(index, _)| index)
            .ok_or_else(|| Fault::invalid("No next CLI available in the configured order".into()))?
    };
    pane_switch_level(state, current, next_index, cause, None).await
}

async fn pane_switch_level(
    state: &Shared,
    current: Pane,
    next_index: usize,
    cause: SwitchReason,
    manual: Option<&CliProfile>,
) -> Result<Value, Fault> {
    let id = &current.id;
    refuse_pane_while_archiving(state, &current)?;
    launch::ensure_not_stopping(&state.borrow().store.db, id)?;
    if writer_handoff::in_flight(&state.borrow().store.db, id)? {
        return Err(Fault::invalid(
            "Finish the current writing Role Handoff before switching CLI Profile.".into(),
        ));
    }
    if let Some(result) = hot_switch::same_cli(state, id, &cause, next_index, manual).await? {
        return Ok(result);
    }
    let declined = if launch::failure::retained_prompt(&current) {
        None
    } else {
        match handoff::ask_first(state, id, next_index, &cause, manual).await? {
            handoff::AskResult::Waiting => {
                return Ok(json!(store::get::<Pane>(
                    &state.borrow().store.db,
                    "pane",
                    &id.0
                )?));
            }
            handoff::AskResult::Restart(row) => row,
        }
    };
    restart_level(
        state,
        &current,
        next_index,
        LevelRestart::Select {
            cause,
            manual,
            declined,
        },
    )
    .await
}

enum LevelRestart<'a> {
    Select {
        cause: SwitchReason,
        manual: Option<&'a CliProfile>,
        declined: Option<Box<handoff::Row>>,
    },
    HotFallback(&'a CliProfileId),
}

async fn restart_level(
    state: &Shared,
    source: &Pane,
    index: usize,
    change: LevelRestart<'_>,
) -> Result<Value, Fault> {
    let id = &source.id;
    let manual = match &change {
        LevelRestart::Select { manual, .. } => *manual,
        LevelRestart::HotFallback(_) => None,
    };
    let (from, to, generation) = {
        let s = state.borrow();
        let db = &s.store.db;
        let pane: Pane = store::get(db, "pane", &id.0)?;
        let wt = refuse_pane_while_archiving(state, &pane)?;
        if matches!(pane.state, PaneState::Closed)
            || json!(pane.terminal) != json!(source.terminal)
            || pane.current_profile_id != source.current_profile_id
        {
            return Err(Fault::invalid(
                "Pane changed during profile selection".into(),
            ));
        }
        launch::ensure_not_stopping(db, id)?;
        let team = profile_order::role_team(db, &wt, &pane)?;
        let order = hot_switch::role_order(&team, &pane).context("Missing Team Role")?;
        let target = manual
            .or_else(|| {
                team.cli_profiles
                    .iter()
                    .find(|p| Some(&p.id) == order.get(index))
            })
            .context("Missing target CLI Profile")?;
        if let LevelRestart::HotFallback(expected) = &change
            && *expected != &target.id
        {
            return Err(Fault::invalid(
                "CLI Profile changed during model switch".into(),
            ));
        }
        let from = pane
            .current_profile_id
            .or_else(|| order.first().cloned())
            .context("Missing current CLI Profile")?;
        let generation: i64 = db.query_row(
            "SELECT launch_generation FROM pane_launches WHERE pane=?",
            [&id.0],
            |r| r.get(0),
        )?;
        (from, target.id.clone(), generation)
    };
    stop_pane_terminal(state, source).await?;
    let mut s = state.borrow_mut();
    let stopped_pane = |tx: &rusqlite::Transaction| -> Result<Option<Pane>> {
        let pane: Pane = store::get(tx, "pane", &id.0)?;
        let current = !matches!(pane.state, PaneState::Closed)
            && json!(pane.terminal) == json!(source.terminal)
            && tx.query_row(
                "SELECT launch_generation=? AND delivery<>? FROM pane_launches WHERE pane=?",
                params![generation, launch::Delivery::Stopping, id.0],
                |r| r.get::<_, bool>(0),
            )?;
        Ok(current.then_some(pane))
    };
    let result = (|| -> Result<Pane, Fault> {
        let tx = s.store.db.transaction()?;
        let mut pane = stopped_pane(&tx)?.context("Pane changed while stopping the terminal")?;
        let old_state = json!(pane.state);
        match change {
            LevelRestart::Select {
                cause,
                manual,
                declined,
            } => {
                if let Some(row) = declined {
                    handoff::save(&tx, &id.0, &row)?;
                }
                if let Some(profile) = manual {
                    profile_switch::pin(&tx, &mut pane, profile)?;
                }
                pane.state = PaneState::Switching {
                    from,
                    to: to.clone(),
                    cause,
                };
            }
            LevelRestart::HotFallback(_) => {
                hot_switch::board_outcome(&tx, &pane, Some("Model switch could not be confirmed"))?;
            }
        }
        if let PaneState::Switching { from, cause, .. } = &pane.state
            && pane.current_profile_id.as_ref() != Some(&to)
        {
            hot_switch::notify(&tx, &pane, from, &to, cause)?;
        }
        pane.current_profile_id = Some(to);
        tx.execute(
            "UPDATE pane_launches SET profile_index=?,crash_count=0,last_crash_ms=0,observed_model=NULL,agy_manual_model=NULL,agy_switch_model=NULL,agy_switch_echoes=NULL WHERE pane=?",
            params![index, id.0],
        )?;
        let resume = pane.current_cli_session.is_some();
        launch::restart_in(&tx, &mut pane, resume, &old_state)?;
        tx.commit()?;
        Ok(pane)
    })();
    match result {
        Ok(pane) => {
            publish(&s)?;
            drop(s);
            launch::spawn(state, id.clone());
            Ok(json!(pane))
        }
        Err(error) => {
            if source.terminal.is_some() {
                let tx = s.store.db.transaction()?;
                if let Some(mut pane) = stopped_pane(&tx)? {
                    tx.execute("DELETE FROM pane_model_switches WHERE pane=?", [&id.0])?;
                    pane.terminal = None;
                    launch::failure::interrupted_switch(&tx, &mut pane, error.message.clone())?;
                }
                tx.commit()?;
                publish(&s)?;
            }
            Err(error)
        }
    }
}

async fn pane_resume(state: &Shared, id: PaneId) -> Result<Value, Fault> {
    let pane = {
        let mut s = state.borrow_mut();
        let mut pane: Pane = store::get(&s.store.db, "pane", &id.0)?;
        if pane.role.is_none() {
            return Err(Fault::invalid(
                "Plain shell Panes do not support resume".into(),
            ));
        }
        let old_state = json!(pane.state);
        pane.state = PaneState::Known {
            activity: Activity::Idle,
        };
        let tx = s.store.db.transaction()?;
        launch::write_pane_state(&tx, &pane, &old_state, launch::BlockedNotice::Suppress)?;
        tx.commit()?;
        publish(&s)?;
        pane
    };
    stop_pane_terminal(state, &pane).await?;
    launch::restart(state, id, true)
}

async fn pane_resume_automatic(state: &Shared, id: PaneId) -> Result<Value, Fault> {
    profile_switch::resume_pane(state, id).await
}

async fn session_next_level(state: &Shared, id: SessionId) -> Result<Value, Fault> {
    manager_next_level(state, id, SwitchReason::Manual).await
}

pub(super) async fn manager_next_level(
    state: &Shared,
    id: SessionId,
    cause: SwitchReason,
) -> Result<Value, Fault> {
    let session = {
        let s = state.borrow();
        store::get::<Session>(&s.store.db, "session", &id.0)?
    };
    refuse_while_archiving(state, &session)?;
    if handoff::asking(&state.borrow().store.db, &id.0)? {
        return Err(Fault::invalid("Manager preparing Handoff note".into()));
    }
    if session.manual_profile_id.is_some() && !matches!(cause, SwitchReason::Manual) {
        return Ok(json!(session));
    }
    let next = {
        let mut s = state.borrow_mut();
        let manager = s.accepted.manager(&session.manager_id.0)?;
        let project = s.accepted.project(&manager.project_id.0)?;
        let profiles = manager
            .config
            .cli_order
            .iter()
            .filter_map(|id| s.accepted.profile(&id.0).ok())
            .collect::<Vec<_>>();
        let selection = next_profile(
            &s,
            &profiles,
            &manager.config.cli_order,
            &project.config.primary_machine_id,
            session.current_profile_id.as_ref(),
        )?;
        let tx = s.store.db.transaction()?;
        selection.notify(&tx, &session.id, None)?;
        tx.commit()?;
        publish(&s)?;
        selection.selected.map(|(_, profile)| profile.id.clone())
    };
    let Some(next) = next else {
        if matches!(cause, SwitchReason::RateLimit) {
            quota::hold_manager(state, &session.id)
                .await
                .map_err(|error| Fault {
                    subject: None,
                    code: -32000,
                    message: error.to_string(),
                    data: None,
                })?;
            return Ok(json!(session));
        }
        return Err(Fault::invalid(
            "No next CLI available in the configured order".into(),
        ));
    };
    switch_manager(state, session, next, cause, None).await
}

async fn switch_manager(
    state: &Shared,
    session: Session,
    next: CliProfileId,
    cause: SwitchReason,
    manual: Option<CliProfileId>,
) -> Result<Value, Fault> {
    let id = session.id.clone();
    let previous_state = session.manager_state.clone();
    let mut session = {
        let s = state.borrow();
        let manager = s.accepted.manager(&session.manager_id.0)?;
        let from = session
            .current_profile_id
            .clone()
            .unwrap_or_else(|| manager.config.cli_order[0].clone());
        let project = s.accepted.project(&manager.project_id.0)?;
        let profile = s.accepted.profile(&next.0)?;
        let machine = resolve_profile_machine(&profile.config, &project.config.primary_machine_id);
        let mut updated = session;
        updated.transfer_progress = updated
            .manager_terminal
            .as_ref()
            .map(|terminal| &terminal.machine_id)
            .or(updated.manager_machine_id.as_ref())
            .filter(|source| *source != machine)
            .map(|source| TransferProgress {
                source_machine_id: source.clone(),
                target_machine_id: machine.clone(),
                target_profile_id: Some(next.clone()),
                stage: TransferStage::SyncRepository,
                pause_reason: None,
            });
        updated.manual_profile_id = manual;
        updated.current_profile_id = Some(next.clone());
        updated.manager_state = PaneState::Switching {
            from,
            to: next,
            cause: cause.clone(),
        };
        updated
    };
    if let Some(result) = hot_switch::manager::switch(state, &mut session, &previous_state).await? {
        return Ok(result);
    }
    if matches!(cause, SwitchReason::Manual)
        && session.transfer_progress.is_some()
        && let Some(terminal) = session.manager_terminal.clone()
    {
        let core = identity(&state.borrow(), &terminal.machine_id)?;
        let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
        if matches!(
            available_route(state, &mut peer, &core).await?,
            MachineRoute::Unavailable
        ) {
            {
                let mut s = state.borrow_mut();
                let tx = s.store.db.transaction()?;
                refresh_manager_switch(&tx, &mut session)?;
                takeover::record(&tx, &id.0, &terminal)?;
                channels::retire(&tx, &session.manager_short_id)?;
                manager_transcript::stop_conversation(&tx, &mut session)?;
                handoff::ready_manager(&tx, &session)?;
                put_manager_switch(&tx, &mut session)?;
                tx.commit()?;
                publish(&s)?;
            }
            return manager_handoff_ready(state, id).await;
        }
    }
    if !matches!(cause, SwitchReason::RateLimit)
        && handoff::ask_manager(state, &mut session).await?
    {
        return Ok(json!(session));
    }
    stop_terminal(state, &id.0, session.manager_terminal.as_ref(), false).await?;
    restart_stopped_manager(state, session, true).await
}

fn refresh_manager_switch(
    tx: &rusqlite::Transaction,
    session: &mut Session,
) -> Result<(PaneState, Option<CliProfileId>), Fault> {
    let mut latest: Session = store::get(tx, "session", &session.id.0)?;
    check_manager_archive(tx, &latest)?;
    if json!(latest.manager_terminal) != json!(session.manager_terminal)
        || matches!(&session.manager_state, PaneState::Switching { from, .. }
            if latest.current_profile_id.as_ref().is_some_and(|id| id != from))
    {
        return Err(Fault::invalid(
            "Manager terminal or CLI Profile changed. Refresh and try again.".into(),
        ));
    }
    let source = (latest.manager_state, latest.manual_profile_id);
    latest.manager_state = session.manager_state.clone();
    latest.current_profile_id = session.current_profile_id.take();
    latest.manual_profile_id = session.manual_profile_id.take();
    latest.transfer_progress = session.transfer_progress.take();
    *session = latest;
    Ok(source)
}

fn restore_manager_profile(tx: &rusqlite::Transaction, session: &mut Session) -> Result<()> {
    let PaneState::Switching { from, to, .. } = &session.manager_state else {
        anyhow::bail!("Missing Manager switch source");
    };
    let manual: Option<String> = tx.query_row(
        "SELECT source_manual_profile FROM handoffs WHERE owner=?1 AND state='asking' AND to_profile=?2
         UNION ALL SELECT source_manual_profile FROM manager_model_switches WHERE session=?1 AND target=?2",
        params![session.id.0, to.0], |row| row.get(0),
    )?;
    session.current_profile_id = Some(from.clone());
    session.manual_profile_id = manual.map(CliProfileId);
    session.transfer_progress = None;
    Ok(())
}

fn put_manager_switch(tx: &rusqlite::Transaction, session: &mut Session) -> Result<()> {
    let PaneState::Switching { from, to, cause } = &session.manager_state else {
        anyhow::bail!("Missing Manager switch target");
    };
    store::event(
        tx,
        &Event::Notification {
            reason: NoticeReason::LevelChanged {
                target: InputTarget::Manager {
                    session_id: session.id.clone(),
                },
                from: from.clone(),
                to: to.clone(),
                cause: cause.clone(),
            },
            session_id: Some(session.id.clone()),
            pane_id: None,
            message: "Manager CLI advanced to next level".into(),
        },
    )?;
    put_session(tx, session)
}

pub(super) async fn manager_handoff_ready(state: &Shared, id: SessionId) -> Result<Value, Fault> {
    let session: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
    if let Err(error) = stop_terminal(state, &id.0, session.manager_terminal.as_ref(), false).await
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        let mut latest: Session = store::get(&tx, "session", &id.0)?;
        if matches!(latest.manager_state, PaneState::Switching { .. })
            && json!(latest.manager_terminal) == json!(session.manager_terminal)
            && latest.current_profile_id == session.current_profile_id
        {
            restore_manager_profile(&tx, &mut latest)?;
            latest.manager_state = PaneState::Known {
                activity: Activity::Blocked {
                    reason: BlockedReason::Error,
                    message: error.message.clone(),
                    actions: vec![RecoveryAction::Relaunch],
                    quota_exhausted: None,
                },
            };
            tx.execute(
                "DELETE FROM handoffs WHERE owner=? AND state='asking'",
                [&id.0],
            )?;
            tx.execute(
                "DELETE FROM manager_model_switches WHERE session=?",
                [&id.0],
            )?;
            put_session(&tx, &mut latest)?;
            tx.commit()?;
            publish(&s)?;
        }
        return Err(error);
    }
    restart_stopped_manager(state, session, false).await
}

async fn restart_stopped_manager(
    state: &Shared,
    session: Session,
    begin_switch: bool,
) -> Result<Value, Fault> {
    let id = session.id.clone();
    let mut latest: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
    if begin_switch {
        latest.manager_state = session.manager_state.clone();
        latest.current_profile_id = session.current_profile_id;
        latest.manual_profile_id = session.manual_profile_id;
        latest.transfer_progress = session.transfer_progress;
    }
    {
        let mut s = state.borrow_mut();
        let mut needs_text = handoff::asking(&s.store.db, &id.0)?;
        if let (Some(current), Some(next)) =
            (latest.cli_sessions.last(), &latest.current_profile_id)
            && let Ok(profile) = s.accepted.profile(&next.0)
        {
            let manager = s.accepted.manager(&latest.manager_id.0)?;
            let project = s.accepted.project(&manager.project_id.0)?;
            let machine =
                resolve_profile_machine(&profile.config, &project.config.primary_machine_id);
            let flags_changed = if let PaneState::Switching { from, .. } = &latest.manager_state {
                s.accepted
                    .profile(&from.0)
                    .is_ok_and(|old| old.config.flags != profile.config.flags)
            } else {
                false
            };
            needs_text |= flags_changed
                || !current.matches_profile(&profile.config)
                || latest
                    .manager_terminal
                    .as_ref()
                    .is_some_and(|terminal| terminal.machine_id != *machine);
        }
        let tx = s.store.db.transaction()?;
        if needs_text {
            handoff::ready_manager(&tx, &latest)?;
        }
        manager_transcript::stop_conversation(&tx, &mut latest)?;
        if begin_switch {
            put_manager_switch(&tx, &mut latest)?;
        } else {
            put_session(&tx, &mut latest)?;
        }
        tx.commit()?;
        publish(&s)?;
    }
    let result = restart_manager(state, &mut latest, true).await;
    if latest.manager_terminal.is_none()
        && handoff::manager_ready(&state.borrow().store.db, &id)?
        && let Some(progress) = latest.transfer_progress.take()
        && match handoff::target_offline(state, &progress.target_machine_id).await {
            Ok(offline) => offline,
            Err(error) => {
                let fault = Fault::from(error);
                record_manager_launch_error(state, &latest, &fault)?;
                return Err(fault);
            }
        }
    {
        let mut paused: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
        paused.manager_state = session.manager_state;
        paused.transfer_progress = Some(progress);
        save_session(state, &mut paused, ManagerUpdate::StateChanged)?;
        handoff::resume_ready(state, id);
        return Ok(json!(paused));
    }
    match result {
        Ok(result) => Ok(result),
        Err(error) => {
            record_manager_launch_error(state, &latest, &error)?;
            Err(error)
        }
    }
}

fn record_manager_launch_error(
    state: &Shared,
    attempted: &Session,
    error: &Fault,
) -> Result<Session> {
    let mut session: Session = store::get(&state.borrow().store.db, "session", &attempted.id.0)?;
    if session.manager_terminal.is_none() {
        session
            .manager_machine_id
            .clone_from(&attempted.manager_machine_id);
        session
            .current_profile_id
            .clone_from(&attempted.current_profile_id);
        session.transfer_progress = None;
        session.manager_state = PaneState::Known {
            activity: Activity::Blocked {
                reason: BlockedReason::Error,
                message: error.message.clone(),
                actions: vec![RecoveryAction::Relaunch],
                quota_exhausted: None,
            },
        };
        save_session(state, &mut session, ManagerUpdate::Stopped)?;
    }
    Ok(session)
}

fn put_session(tx: &rusqlite::Transaction, session: &mut Session) -> Result<()> {
    manager_transcript::keep_imported(tx, session)?;
    if matches!(session.phase, SessionPhase::Archived) {
        session.queued_messages.clear();
        session.queue_paused = false;
    }
    store::put(tx, "session", &session.id.0, session)
}
fn update_session(state: &Shared, edit: Update<SessionId, EditSession>) -> Result<Value, Fault> {
    if edit.config.name.is_none() && edit.config.team_id.is_none() {
        return Err(Fault::invalid("Provide a Session name or Team".into()));
    }
    let mut s = state.borrow_mut();
    let State {
        store, accepted, ..
    } = &mut *s;
    let tx = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(anyhow::Error::from)?;
    let mut session: Session = store::get(&tx, "session", &edit.id.0)?;
    if matches!(session.phase, SessionPhase::Archived) {
        return Err(Fault::invalid("Archived Sessions are read-only".into()));
    }
    if let Some(team) = edit.config.team_id
        && (edit.config.name.is_none() || team != session.team_id)
    {
        if !matches!(session.phase, SessionPhase::Draft) || session.worktree_id.is_some() {
            return Err(Fault::invalid(
                "Only draft Sessions without a Worktree can change Team".into(),
            ));
        }
        let manager = accepted.manager(&session.manager_id.0)?;
        check_team(accepted, &team, &manager.project_id)?;
        session.team_id = team;
    }
    if let Some(name) = edit.config.name {
        session.name = name;
    }
    put_session(&tx, &mut session)?;
    tx.commit().map_err(anyhow::Error::from)?;
    publish(&s)?;
    Ok(json!(session))
}
enum ManagerUpdate {
    StateChanged,
    Launched(Option<String>),
    Stopped,
}

fn save_session(state: &Shared, session: &mut Session, update: ManagerUpdate) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    match update {
        ManagerUpdate::StateChanged => {}
        ManagerUpdate::Stopped => {
            queue::pause(&tx, &session.id)?;
            manager_transcript::stop_conversation(&tx, session)?;
            channels::retire(&tx, &session.manager_short_id)?;
        }
        ManagerUpdate::Launched(message_rules) => {
            manager_transcript::after_launch(&tx, session)?;
            queue::resume_startup(&tx, &session.id)?;
            if let (Some(terminal), Some(rules)) = (&session.manager_terminal, message_rules) {
                tx.execute(
                "INSERT OR REPLACE INTO manager_message_rules(session,terminal,instructions) VALUES(?,?,?)",
                params![session.id.0, terminal.hc_terminal_id, rules],
            )?;
            } else {
                tx.execute(
                    "DELETE FROM manager_message_rules WHERE session=?",
                    [&session.id.0],
                )?;
            }
        }
    }
    put_session(&tx, session)?;
    *session = store::get(&tx, "session", &session.id.0)?;
    if let Some(terminal) = &session.manager_terminal {
        manager_transcript::rebind_terminal(&tx, &session.id, terminal)?;
    }
    tx.commit()?;
    publish(&s)
}

async fn fetch_draft_archive(
    peer: &mut Peer,
    on: &str,
    dir: &str,
    file: &mut std::fs::File,
) -> Result<()> {
    use std::io::Write;

    const MAX_DRAFT_TAR_BYTES: u64 = 128 * 1024 * 1024;
    let on = Some(on);
    let temp = exec(peer, on, json!(["mktemp", "-d"])).await?;
    let temp = temp.trim_end();
    ensure!(
        Path::new(temp).is_absolute() && Path::new(temp).file_name().is_some(),
        "Invalid remote archive directory"
    );
    let tar = format!("{temp}/draft.tar");
    let transfer = async {
        let size = exec(peer, on, json!(["trp", "archive-draft", dir, tar]))
            .await?
            .trim()
            .parse::<u64>()
            .context("Invalid draft archive size")?;
        ensure!(
            (1024..=MAX_DRAFT_TAR_BYTES).contains(&size) && size.is_multiple_of(512),
            "Invalid draft archive size"
        );
        let mut offset = 0;
        while offset < size {
            let result = peer
                .call(
                    "machine.exec",
                    json!({
                        "on": on,
                        "argv": ["trp", "transcript", "read", tar, "--from", offset.to_string(),
                            "--max", archive::COPY_CHUNK.to_string()]
                    }),
                )
                .await?;
            let chunk = artifacts::exec_output_bytes(&result)?;
            ensure!(
                chunk.len() as u64 == (size - offset).min(archive::COPY_CHUNK as u64),
                "Incomplete draft archive"
            );
            file.write_all(&chunk)?;
            offset += chunk.len() as u64;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let cleanup = async {
        let remove = json!(["rm", "-rf", "--", temp]);
        if exec(peer, on, remove.clone()).await.is_err() {
            let mut fresh = Peer::bounded(Duration::from_secs(5)).await?;
            exec(&mut fresh, on, remove).await?;
        }
        Ok(())
    }
    .await;
    transfer.and(cleanup)
}

async fn archive_draft(
    peer: &mut Peer,
    on: Option<&str>,
    dir: &str,
    destination: &Path,
) -> Result<()> {
    let parent = destination
        .parent()
        .context("archive directory")?
        .to_owned();
    crate::private_dir(&parent)?;
    let mut file = tempfile::NamedTempFile::new_in(&parent)?;
    let source = if let Some(on) = on {
        fetch_draft_archive(peer, on, dir, file.as_file_mut()).await?;
        None
    } else {
        Some(Path::new(dir).to_owned())
    };
    let destination = destination.to_owned();
    tokio::task::spawn_blocking(move || {
        if let Some(source) = source {
            crate::archive::draft(&source, &mut file)?;
        }
        file.as_file().sync_all()?;
        file.persist(destination)?;
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    })
    .await?
}

async fn delete_archived_session(
    state: &Shared,
    id: &SessionId,
    short: &ShortId,
) -> Result<(), Fault> {
    let lock = state.borrow().session_operations.for_manager(&short.0);
    let _guard = lock.lock().await;
    let Some(session) = store::get_opt::<Session>(&state.borrow().store.db, "session", &id.0)?
    else {
        return Ok(());
    };
    if !matches!(session.phase, SessionPhase::Archived) {
        return Err(Fault::invalid(
            "Archive Sessions before removing the Project".into(),
        ));
    }
    finish_draft(state, session, false).await?;
    Ok(())
}

async fn finish_draft(state: &Shared, mut session: Session, archive: bool) -> Result<Value, Fault> {
    if (session.worktree_id.is_some()
        && (archive || !matches!(session.phase, SessionPhase::Archived)))
        || (archive && !matches!(session.phase, SessionPhase::Draft))
    {
        return Err(Fault::invalid("Session is no longer a draft".into()));
    }
    let closing = state
        .borrow()
        .attachment_operations
        .for_manager(&session.id.0);
    let _closing = closing.lock().await;
    let number = session
        .id
        .0
        .strip_prefix("session:")
        .filter(|number| component(number))
        .context("invalid Session ID")?;
    let archive_path = state.borrow().store.archive_path(number);
    let data = state.borrow().data.clone();
    use rusqlite::OptionalExtension;
    let location: Option<(String, String)> = state
        .borrow()
        .store
        .db
        .query_row(
            "SELECT machine,directory FROM session_locations WHERE id=?",
            [&session.id.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if matches!(session.phase, SessionPhase::Draft)
        && let Some((core, dir)) = location
    {
        let mut peer = Peer::bounded(Duration::from_secs(60)).await?;
        let on = route(&mut peer, &core).await?;
        let inventory = peer
            .call(
                "terminal.list",
                json!({"all":true,"labels":{"troupe-session":session.id.0}}),
            )
            .await?;
        if let Some(name) = &on {
            inventory["machines"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|m| m["id"] == core && m["name"] == *name && m["state"] == "connected")
                .with_context(|| format!("Machine disconnected: {core}"))?;
        }
        for terminal in inventory["terminals"]
            .as_array()
            .context("Missing terminal inventory")?
        {
            let addr = terminal["address"]
                .as_str()
                .context("hc returned no terminal address")?;
            if addr.split_once('/').map(|(route, _)| route) != on.as_deref() {
                continue;
            }
            archive::end_terminal(
                state,
                &mut peer,
                &session.id.0,
                addr,
                terminal["state"] != "finished",
            )
            .await?;
        }
        if archive {
            let source = peer
                .call("machine.exec", json!({"on":on,"argv":["test","-d",dir]}))
                .await?;
            if source["code"] == 0 || !archive_path.is_file() {
                archive_draft(&mut peer, on.as_deref(), &dir, &archive_path).await?;
            }
        }
        exec(&mut peer, on.as_deref(), json!(["rm", "-rf", "--", dir])).await?;
    }
    let mut s = state.borrow_mut();
    let tx = s
        .store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    #[cfg(feature = "test-support")]
    let pane_refs: Vec<(String, String)> = store::list::<Pane>(&tx, "pane")?
        .into_iter()
        .filter(|pane| pane.session_id == session.id)
        .map(|pane| (pane.id.0, pane.short_id.0))
        .collect();
    channels::remove(&tx, &session.manager_short_id)?;
    let reply = if archive {
        archive::save_draft_record(&tx, &session.id)?;
        attachments::discard_drafts(&tx, &data, Some(&session.id))?;
        conversation::flush_pending_in(&tx, Some(&session.id.0))?;
        session.phase = SessionPhase::Archived;
        session.manager_state = PaneState::Closed;
        manager_transcript::stop_conversation(&tx, &mut session)?;
        put_session(&tx, &mut session)?;
        json!(session)
    } else {
        archive::forget(&tx, &session.id, session.worktree_id.as_ref())?;
        if session.worktree_id.is_some() {
            let copied = archive_path.with_extension("");
            if copied.try_exists().map_err(anyhow::Error::from)? {
                std::fs::remove_dir_all(copied).map_err(anyhow::Error::from)?;
            }
        }
        if archive_path.try_exists().map_err(anyhow::Error::from)? {
            std::fs::remove_file(archive_path).map_err(anyhow::Error::from)?;
        }
        attachments::forget(&tx, &data.join("attachments").join(number), &session.id)?;
        artifacts::remove_session_dir(&data, &session.id)?;
        tx.execute("DELETE FROM session_locations WHERE id=?", [&session.id.0])
            .map_err(anyhow::Error::from)?;
        tx.execute(
            "DELETE FROM conversation_entries WHERE session=?",
            [&session.id.0],
        )
        .map_err(anyhow::Error::from)?;
        tx.execute(
            "DELETE FROM pending_manager_inputs WHERE session=?",
            [&session.id.0],
        )
        .map_err(anyhow::Error::from)?;
        dispatch::forget(&tx, &session.id)?;
        manager_transcript::forget(&tx, &session.id)?;
        tx.execute(
            "DELETE FROM conversation_rewind_points WHERE session=?",
            [&session.id.0],
        )?;
        store::delete(&tx, "session", &session.id.0)?;
        Value::Null
    };
    #[cfg(feature = "test-support")]
    verify_session_terminal(&tx, &session, &pane_refs)?;
    tx.commit().map_err(anyhow::Error::from)?;
    publish(&s)?;
    Ok(reply)
}
pub(super) async fn request(state: &Shared, method: &str, input: Value) -> Result<Value, Fault> {
    if method == "machine.checkHosting" {
        return plugins::hosting(state, decode(input)?).await;
    }
    if method == "project.checkHosting" {
        return delivery::check(state, decode::<ById<ProjectId>>(input)?.id).await;
    }
    if method == "project.listBranches" {
        return projects::list_branches(state, decode(input)?).await;
    }
    if method == "project.createBranch" {
        return projects::create_branch(state, decode(input)?).await;
    }
    if method == "project.pushBranch" {
        return projects::push_branch(state, decode(input)?).await;
    }
    if method == "project.listDirectories" {
        return Ok(json!(
            projects::list_directories(state, decode(input)?).await?
        ));
    }
    if method == "project.createDirectory" {
        return Ok(json!(
            projects::create_directory(state, decode(input)?).await?
        ));
    }
    if method == "project.probeDirectory" {
        let result = projects::probe(state, decode(input)?).await?;
        let mut state = state.borrow_mut();
        let catalog = state.accepted.clone();
        state.publish_config(catalog)?;
        return Ok(json!(result));
    }
    if method == "plugin.check" {
        return plugins::check(state, decode(input)?).await;
    }
    if method == "plugin.login" {
        return plugins::login(state, decode(input)?).await;
    }
    if method == "plugin.closeLogin" {
        return plugins::close_login(state, decode(input)?).await;
    }
    if method == "plugin.delete" {
        return plugins::delete(state, decode(input)?).await;
    }
    if matches!(
        method,
        "project.close" | "project.reopen" | "project.delete"
    ) {
        let id = decode::<ById<ProjectId>>(input)?.id;
        let lock = state.borrow().session_operations.for_project(&id);
        let _guard = lock.lock().await;
        return match method {
            "project.delete" => projects::delete(state, &id).await,
            _ => projects::set_closed(state, &id, method == "project.close").await,
        };
    }
    let (method, input) = if method == "worktree.delete" {
        let id: ById<WorktreeId> = decode(input)?;
        let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &id.id.0)?;
        ("session.delete", json!({"id":wt.session_id}))
    } else {
        (method, input)
    };
    let id = match method {
        "cliProfile.switch" => {
            let request: SwitchProfile = decode(input.clone())?;
            Some(match request.target {
                InputTarget::Manager { session_id } => session_id.0,
                InputTarget::Pane { pane_id } => {
                    store::get::<Pane>(&state.borrow().store.db, "pane", &pane_id.0)?
                        .session_id
                        .0
                }
            })
        }
        "session.archive"
        | "session.delete"
        | "session.update"
        | "session.relaunch"
        | "session.resume"
        | "session.resumeAutomatic"
        | "session.nextLevel" => input["id"].as_str().map(str::to_owned),
        "archive.deleteLeftover"
        | "worktree.deleteLeftover"
        | "worktree.create"
        | "conversation.send"
        | "conversation.editAndResend"
        | "conversation.queueUpdate"
        | "conversation.queueDelete"
        | "conversation.queueReorder"
        | "conversation.queueSteer"
        | "conversation.queueResume"
        | "conversation.interrupt" => input["sessionId"].as_str().map(str::to_owned),
        "worktree.abandon" | "worktree.withdraw" | "worktree.archive" => {
            let wt_id = input["id"].as_str().context("Missing Worktree ID")?;
            let s = state.borrow();
            Some(
                s.store
                    .db
                    .query_row(
                        "SELECT json_extract(value,'$.sessionId') FROM runtime_entities WHERE kind='worktree' AND id=?",
                        [wt_id],
                        |row| row.get::<_, String>(0),
                    )
                    .map_err(|_| Fault::invalid(format!("Worktree not found: {wt_id}")))?,
            )
        }
        "pane.close"
        | "pane.delete"
        | "pane.changeRole"
        | "pane.move"
        | "pane.relaunch"
        | "pane.resume"
        | "pane.nextLevel"
        | "pane.resumeAutomatic" => {
            let pane_id = input
                .get("id")
                .or(input.get("paneId"))
                .and_then(Value::as_str)
                .context("Missing Pane ID")?;
            let s = state.borrow();
            Some(
                s.store
                    .db
                    .query_row(
                        "SELECT json_extract(value,'$.sessionId') FROM runtime_entities WHERE kind='pane' AND id=?",
                        [pane_id],
                        |row| row.get::<_, String>(0),
                    )
                    .map_err(anyhow::Error::from)?,
            )
        }
        _ => None,
    };
    let lock = if let Some(ref id) = id {
        let s = state.borrow();
        let session: Session = store::get(&s.store.db, "session", id)?;
        Some(
            s.session_operations
                .for_manager(&session.manager_short_id.0),
        )
    } else {
        None
    };
    let _guard = match &lock {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };
    if method == "conversation.editAndResend" {
        return rewind::edit(state, decode(input)?).await;
    }
    if let Some(id) = id {
        let mut s = state.borrow_mut();
        if matches!(
            method,
            "session.relaunch"
                | "session.resume"
                | "session.resumeAutomatic"
                | "session.nextLevel"
                | "cliProfile.switch"
                | "worktree.create"
        ) && manager_starting(&store::get(&s.store.db, "session", &id)?)
        {
            return Err(Fault::invalid("Manager starting. Please wait.".into()));
        }
        recover_submissions(&mut s.store, Some(&id))?;
        publish(&s)?;
    }
    if matches!(
        method,
        "pane.nextLevel" | "pane.resume" | "pane.resumeAutomatic"
    ) {
        let id: ById<PaneId> = decode(input.clone())?;
        let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.id.0)?;
        launch::ensure_not_stopping(&state.borrow().store.db, &pane.id)?;
        if matches!(pane.state, PaneState::Closed) {
            return Err(Fault::invalid("Pane closed".into()));
        }
        refuse_pane_while_archiving(state, &pane)?;
    }
    match method {
        "agent.prompt" => Err(Fault::invalid(
            "Dispatch through the current Session's Manager channel".into(),
        )),
        "pane.answer" => Err(Fault::invalid(
            "Answer through the current Session's Manager channel".into(),
        )),
        "worktree.deliver" => Err(Fault::invalid(
            "The Manager for this Worktree must announce delivery with trp deliver".into(),
        )),
        "cliProfile.switch" => profile_switch::select(state, decode(input)?).await,
        "session.resumeAutomatic" => {
            profile_switch::resume_manager(state, decode::<ById<SessionId>>(input)?.id).await
        }
        "pane.relaunch" => launch::relaunch(state, decode::<ById<PaneId>>(input)?.id).await,
        "pane.resume" => pane_resume(state, decode::<ById<PaneId>>(input)?.id).await,
        "pane.nextLevel" => {
            pane_next_level(
                state,
                decode::<ById<PaneId>>(input)?.id,
                SwitchReason::Manual,
            )
            .await
        }
        "pane.resumeAutomatic" => {
            pane_resume_automatic(state, decode::<ById<PaneId>>(input)?.id).await
        }
        "client.seen" => pane_status::seen(state, decode(input)?),
        "worktree.archive" => {
            let request: ArchiveRequest = decode(input)?;
            Ok(json!(archive::begin(
                state,
                &request.id,
                archive::Initiator::User,
                &request.stop_holders
            )?))
        }
        "worktree.abandon" => {
            let request: ArchiveRequest = decode(input)?;
            Ok(json!(
                archive::abandon(state, &request.id, false, &request.stop_holders).await?
            ))
        }
        "worktree.withdraw" => Ok(json!(
            archive::abandon(state, &decode::<ById<WorktreeId>>(input)?.id, false, &[]).await?
        )),
        "archive.deleteLeftover" => archive::delete_leftover(state, decode(input)?).await,
        "worktree.deleteLeftover" => takeover::discard(state, decode(input)?).await,
        "archive.get" => archive::get(state, &decode::<ById<SessionId>>(input)?.id),
        "archive.readFile" => archive::read_file(state, decode(input)?),
        "worktree.create" => Ok(json!(worktrees::start(state, decode(input)?, None).await?)),
        "worktree.retryPrepare" => worktrees::retry(state, decode::<ById<WorktreeId>>(input)?.id),
        "worktree.update" => worktrees::update(state, decode(input)?),
        "worktree.list" => {
            let _: Empty = decode(input)?;
            Ok(json!(store::list::<Worktree>(
                &state.borrow().store.db,
                "worktree"
            )?))
        }
        "worktree.get" => Ok(json!(store::get::<Worktree>(
            &state.borrow().store.db,
            "worktree",
            &decode::<ById<WorktreeId>>(input)?.id.0
        )?)),
        "conversation.beginAttachment" => attachments::begin(state, decode(input)?),
        "conversation.appendAttachment" => attachments::append(state, decode(input)?).await,
        "conversation.finishAttachment" => attachments::finish(state, decode(input)?).await,
        "conversation.deleteAttachment" => attachments::delete(state, decode(input)?).await,
        "conversation.readAttachment" => attachments::read(state, decode(input)?).await,
        "projectTerminal.roots" => project_terminals::roots(state, decode(input)?).await,
        "projectTerminal.create" => project_terminals::create(state, decode(input)?).await,
        "projectTerminal.restart" => project_terminals::restart(state, decode(input)?).await,
        "projectTerminal.close" => {
            project_terminals::close(state, decode::<ById<ProjectTerminalId>>(input)?.id).await
        }
        "explorer.roots" => explorer::roots(state, decode(input)?).await,
        "explorer.list" => explorer::list(state, decode(input)?).await,
        "explorer.search" => explorer::search(state, decode(input)?).await,
        "explorer.readFile" => explorer::read_file(state, decode(input)?).await,
        "explorer.resolvePath" => explorer::resolve_path(state, decode(input)?).await,
        "conversation.searchFiles" => conversation::search_files(state, decode(input)?).await,
        "conversation.queueUpdate" => queue::update(state, decode(input)?),
        "conversation.queueDelete" => queue::delete(state, decode(input)?),
        "conversation.queueReorder" => queue::reorder(state, decode(input)?),
        "conversation.queueSteer" => queue::steer(state, decode(input)?).await,
        "conversation.queueResume" => queue::resume(state, decode(input)?).await,
        "conversation.suggestions" => conversation::suggestions(state, decode(input)?).await,
        "conversation.interrupt" => conversation::interrupt(state, decode(input)?).await,
        "conversation.send" => conversation::send(state, decode(input)?).await,
        "pane.list" => {
            let _: Empty = decode(input)?;
            Ok(json!(store::list::<Pane>(
                &state.borrow().store.db,
                "pane"
            )?))
        }
        "pane.get" => Ok(json!(store::get::<Pane>(
            &state.borrow().store.db,
            "pane",
            &decode::<ById<PaneId>>(input)?.id.0
        )?)),
        "pane.create" => panes::create(state, decode(input)?).await,
        "terminal.unrecognized" => {
            decode::<Empty>(input)?;
            Ok(json!(reconcile::list(&state.borrow().store.db)?))
        }
        "terminal.resolve" => reconcile::resolve(state, decode(input)?).await,
        "pane.close" | "pane.delete" => panes::close(state, decode(input)?).await,
        "pane.changeRole" => panes::change_role(state, decode(input)?).await,
        "pane.move" => panes::move_pane(state, decode(input)?).await,
        "session.create" => create(state, decode(input)?).await,
        "session.relaunch" => relaunch(state, decode::<ById<SessionId>>(input)?.id, false).await,
        "session.resume" => relaunch(state, decode::<ById<SessionId>>(input)?.id, true).await,
        "session.nextLevel" => {
            session_next_level(state, decode::<ById<SessionId>>(input)?.id).await
        }
        "session.list" => {
            let _: Empty = decode(input)?;
            Ok(json!(store::list::<Session>(
                &state.borrow().store.db,
                "session"
            )?))
        }
        "session.update" => update_session(state, decode(input)?),
        _ => {
            let id: ById<SessionId> = decode(input)?;
            let session: Session = store::get(&state.borrow().store.db, "session", &id.id.0)?;
            if method == "session.get" {
                Ok(json!(session))
            } else {
                finish_draft(state, session, method == "session.archive").await
            }
        }
    }
}

fn manager_session(state: &Shared, short: &str, on: &str, token: &str) -> Result<String, Fault> {
    state
        .borrow()
        .store
        .db
        .query_row(
            "SELECT owner FROM doc_owners JOIN doc_routes USING(short)
         WHERE kind='session' AND short=? AND machine=? AND token=?",
            params![short, on, token],
            |row| row.get(0),
        )
        .map_err(|_| Fault::invalid("Invalid Manager identity".into()))
}

pub(super) async fn manager_command(
    state: &Shared,
    short: &str,
    on: &str,
    entry: &crate::hc::Entry,
) -> Value {
    let lock = state.borrow().session_operations.for_manager(short);
    let guard = lock.lock().await;
    let command = async {
        if entry.data["method"] == "agent.report" {
            return dispatch::report(state, short, on, entry).await;
        }
        if entry.data["method"] == "agent.prompt" {
            return review::manager_prompt(state, short, on, entry, guard).await;
        }
        let owner = manager_session(state, short, on, &entry.token);
        if let Some(method) = crate::doc_cli::board::command_name(&entry.data["method"]) {
            let session = owner.map_err(|_| {
                Fault::invalid("Permission denied: this command requires a Manager Session".into())
            })?;
            return super::project_board::manager_command(
                state,
                &SessionId(session),
                method,
                &entry.data["input"],
            )
            .await;
        }
        let session_id = owner?;
        if let Some(action) = entry.data["method"]
            .as_str()
            .and_then(|m| m.strip_prefix("item."))
        {
            return board_items::command(
                state,
                &SessionId(session_id),
                action,
                &entry.data["input"],
            );
        }
        if matches!(entry.data["method"].as_str(), Some("pane.fail" | "pane.ok")) {
            return dispatch::check(state, &session_id, entry);
        }
        if entry.data["method"] == "pane.answer" {
            return dispatch::answer(state, &session_id, entry).await;
        }
        if entry.data["method"] == "session.claim" {
            return Ok(dispatch::claim(state, &session_id, short, entry)?);
        }
        if entry.data["method"] == "session.wait" {
            dispatch::register_wait(state, &session_id, short, entry)?;
            return Ok(Value::Null);
        }
        if entry.data["method"] == "pane.add" {
            return panes::manager_add(state, &session_id, entry).await;
        }
        if entry.data["method"] == "pane.move" {
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Move {
                agent: String,
                machine_id: MachineId,
            }
            let args: Move = decode(entry.data["input"].clone())?;
            let pane = review::role(state, &session_id, &args.agent)?;
            return panes::move_pane(
                state,
                MovePane {
                    id: pane.id,
                    machine_id: args.machine_id,
                },
            )
            .await;
        }
        if matches!(
            entry.data["method"].as_str(),
            Some("delivery.register" | "delivery.supersede")
        ) {
            return delivery::ledger::command(state, &session_id, entry).await;
        }
        if entry.data["method"] == "worktree.deliver" {
            return delivery::deliver(state, &session_id, &entry.data["input"]).await;
        }
        if matches!(
            entry.data["method"].as_str(),
            Some("worktree.archive" | "worktree.abandon")
        ) {
            let session: Session = store::get(&state.borrow().store.db, "session", &session_id)?;
            let id = session
                .worktree_id
                .ok_or_else(|| Fault::invalid("This Session has no Worktree yet".into()))?;
            if entry.data["method"] == "worktree.abandon" {
                #[derive(serde::Deserialize)]
                #[serde(rename_all = "camelCase", deny_unknown_fields)]
                struct Abandon {
                    #[serde(default)]
                    prs_closed: bool,
                }
                let input: Abandon = decode(entry.data["input"].clone())?;
                archive::abandon(state, &id, input.prs_closed, &[]).await?;
            } else {
                let _: Empty = decode(entry.data["input"].clone())?;
                archive::begin(state, &id, archive::Initiator::Manager, &[])?;
            }
            return Ok(json!(id));
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Start {
            name: String,
            team: Option<String>,
        }
        let args: Start = decode(entry.data["input"].clone())?;
        let team_id = if let Some(team) = args.team {
            if team.starts_with("team:") {
                Some(TeamId(team))
            } else {
                let mut s = state.borrow_mut();
                s.read_config()?;
                let session: Session = store::get(&s.store.db, "session", &session_id)?;
                let manager = s.accepted.manager(&session.manager_id.0)?;
                let mut ids = Vec::new();
                for row in s.accepted.entities() {
                    if let Entity::Team { value } = row?.1
                        && value.config.name == team
                        && value.project_id.as_ref() == Some(&manager.project_id)
                    {
                        ids.push(value.id)
                    }
                }
                if ids.len() != 1 {
                    return Err(Fault::invalid(format!(
                        "Ambiguous or missing Team name {team}. Use a Team ID."
                    )));
                }
                ids.pop()
            }
        } else {
            None
        };
        let wt = worktrees::start(
            state,
            NewWorktree {
                session_id: SessionId(session_id),
                name: args.name,
                team_id,
                primary_machine_id: None,
            },
            entry.request_id.as_deref(),
        )
        .await?;
        Ok(json!(wt.id))
    };
    match command.await {
        Ok(result) => json!({"result":result}),
        Err(err) => json!({"error":err}),
    }
}

#[cfg(feature = "test-support")]
fn verify_session_terminal(
    tx: &rusqlite::Transaction,
    session: &Session,
    pane_refs: &[(String, String)],
) -> Result<()> {
    let mut shorts: Vec<&str> = vec![session.manager_short_id.0.as_str()];
    shorts.extend(pane_refs.iter().map(|(_, short)| short.as_str()));
    let pane_ids: Vec<&str> = pane_refs.iter().map(|(id, _)| id.as_str()).collect();
    store::assert_session_terminal_invariants(tx, &session.id.0, &shorts, &pane_ids)
}

#[cfg(test)]
fn test_session(id: &SessionId, worktree_id: &WorktreeId) -> Session {
    Session {
        id: id.clone(),
        manager_id: ManagerId("manager:1".into()),
        name: "s1".into(),
        phase: SessionPhase::Executing,
        team_id: TeamId("team:1".into()),
        worktree_id: Some(worktree_id.clone()),
        manager_short_id: ShortId("m1".into()),
        manual_profile_id: None,
        manager_machine_id: None,
        manager_terminal: None,
        transfer_progress: None,
        conversation_state: ConversationState::Ready,
        queued_messages: Vec::new(),
        queue_paused: false,
        context_usage: None,
        quota_limit: None,
        reply_started_at: None,
        last_activity_at: None,
        manager_state: PaneState::Known {
            activity: Activity::Idle,
        },
        current_profile_id: None,
        cli_sessions: Vec::new(),
    }
}

#[cfg(test)]
#[path = "session_update_tests.rs"]
mod session_update_tests;
