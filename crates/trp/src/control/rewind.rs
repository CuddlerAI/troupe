use super::*;
use crate::cli_rewind::Resume;
use rusqlite::{Connection, OptionalExtension, Transaction};
use std::{collections::HashSet, path::PathBuf};
use troupe_contract::conversation::{
    ConversationAttachment, ConversationContent, ConversationEntry,
};

enum NativeRewind {
    Codex { thread: String, turn: String },
    Claude { path: PathBuf, previous: String },
}

struct Plan {
    session: Session,
    profile: CliProfile,
    manager: Manager,
    project: Project,
    machine: MachineId,
    core: String,
    directory: PathBuf,
    position: i64,
    original: String,
    text: String,
    files: Vec<ConversationAttachment>,
    history: Option<String>,
    native: Option<NativeRewind>,
}

fn validate(session: &Session) -> Result<(), Fault> {
    if matches!(
        session.phase,
        SessionPhase::Archived | SessionPhase::Abandoning
    ) {
        return Err(Fault::invalid(
            "Archived or abandoning Sessions are read-only".into(),
        ));
    }
    if matches!(
        session.manager_state,
        PaneState::Switching { .. }
            | PaneState::Unknown {
                reason: UnknownReason::Startup,
                ..
            }
    ) || session.transfer_progress.is_some()
    {
        return Err(Fault::invalid(
            "Wait for Manager startup or switching to finish".into(),
        ));
    }
    match session.conversation_state {
        ConversationState::Replying => Err(Fault::invalid(
            "Stop the reply or wait for it to finish before editing".into(),
        )),
        ConversationState::TerminalFallback { .. } => Err(Fault::invalid(
            "Cannot edit during terminal fallback".into(),
        )),
        ConversationState::Ready | ConversationState::Stopped => Ok(()),
    }
}

fn history(db: &Connection, id: &SessionId, position: i64) -> Result<Option<String>> {
    let mut stmt = db.prepare(
        "SELECT entry FROM conversation_entries WHERE session=? AND position<?
         AND json_extract(entry,'$.content.kind') IN ('user','manager') ORDER BY position DESC LIMIT 2000")?;
    let mut messages = Vec::new();
    let mut bytes = 0;
    let mut rows = stmt.query(params![id.0, position])?;
    while let Some(row) = rows.next()? {
        let entry: ConversationEntry = serde_json::from_str(&row.get::<_, String>(0)?)?;
        let (author, text) = match entry.content {
            ConversationContent::User {
                text,
                attachments,
                quote,
            } => (
                "User",
                conversation::with_quote_and_paths(&text, &attachments, quote.as_ref()),
            ),
            ConversationContent::Manager { text, .. } => ("Manager", text),
            _ => continue,
        };
        bytes += text.len();
        messages.push((author.to_owned(), text));
        if bytes >= 256 * 1024 {
            break;
        }
    }
    messages.reverse();
    Ok((!messages.is_empty()).then(|| handoff::recent(&messages, 16_000)))
}

fn context(db: &Connection, session: &Session, history: &str) -> Result<String> {
    let mut body = format!(
        "# Session before the edited message\n\n{history}\n\n## Current Worktree and Panes\n"
    );
    if let Some(id) = &session.worktree_id {
        let wt: Worktree = store::get(db, "worktree", &id.0)?;
        body.push_str(&format!(
            "- Worktree {} ({}) on {} {}\n",
            wt.name,
            id.0,
            wt.primary_machine_id.0,
            json!(wt.activity)
        ));
        for pane in store::list::<Pane>(db, "pane")? {
            if pane.session_id == session.id
                && pane.worktree_id == *id
                && !matches!(pane.state, PaneState::Closed)
            {
                body.push_str(&format!(
                    "- Pane {} ({}) on {} {}\n",
                    pane.name,
                    pane.role
                        .as_ref()
                        .map_or("shell", |role| role.role_id.0.as_str()),
                    pane.machine_id.0,
                    json!(pane.state)
                ));
            }
        }
    } else {
        body.push_str("No bound Worktree.\n");
    }
    Ok(body)
}

fn native_command(
    db: &Connection,
    session: &Session,
    profile: &CliProfile,
    entry: &str,
    position: i64,
) -> Result<Option<NativeRewind>> {
    let Some(active) = session
        .cli_sessions
        .last()
        .filter(|s| s.matches_profile(&profile.config))
    else {
        return Ok(None);
    };
    let point = db
        .query_row(
            "SELECT codex_turn_id,claude_prev_uuid,transcript_path FROM conversation_rewind_points
         WHERE session=? AND entry_id=? AND cli=? AND cli_session_id=?",
            params![
                session.id.0,
                entry,
                cli_name(&active.cli),
                active.session_id
            ],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    Ok(match (&active.cli, point) {
        (Cli::Codex, Some((Some(turn), _, _))) if !turn.is_empty() => {
            let shared_turn: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM conversation_rewind_points p
                 JOIN conversation_entries e ON e.session=p.session AND json_extract(e.entry,'$.id')=p.entry_id
                 WHERE p.session=? AND p.cli='codex' AND p.cli_session_id=?
                 AND p.codex_turn_id=? AND e.position<?)",
                params![session.id.0, active.session_id, turn, position],
                |r| r.get(0),
            )?;
            (!shared_turn).then(|| NativeRewind::Codex {
                thread: active.session_id.clone(),
                turn,
            })
        }
        (Cli::Claude, Some((_, Some(previous), Some(path))))
            if !previous.is_empty() && Path::new(&path).is_absolute() =>
        {
            Some(NativeRewind::Claude {
                path: path.into(),
                previous,
            })
        }
        _ => None,
    })
}

fn plan(state: &State, input: ConversationEditAndResend) -> Result<Plan, Fault> {
    let db = &state.store.db;
    let session: Session = store::get(db, "session", &input.session_id.0)?;
    validate(&session)?;
    check_manager_archive(db, &session)?;
    if handoff::asking(db, &session.id.0)? || handoff::manager_ready(db, &session.id)? {
        return Err(Fault::invalid(
            "Wait for the Manager Handoff to finish".into(),
        ));
    }
    if input.text.trim().is_empty() && input.attachment_ids.is_empty() {
        return Err(Fault::invalid("Enter a message or retain a file".into()));
    }
    if input.attachment_ids.len() > 5 {
        return Err(Fault::invalid("Retain at most five attachments".into()));
    }
    let (position, raw): (i64, String) = db
        .query_row(
            "SELECT position,entry FROM conversation_entries
             WHERE session=? AND json_extract(entry,'$.id')=?",
            params![session.id.0, input.entry_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| Fault::invalid("Message not found in this Session".into()))?;
    let original: ConversationEntry = serde_json::from_str(&raw).context("Invalid message")?;
    if original.session_id != session.id {
        return Err(Fault::invalid(
            "Message belongs to a different Session".into(),
        ));
    }
    let ConversationContent::User { attachments, .. } = original.content else {
        return Err(Fault::invalid("Only user messages can be edited".into()));
    };
    let mut seen = HashSet::new();
    let mut files = vec![];
    for id in input.attachment_ids {
        if !attachments.iter().any(|file| file.id == id) {
            return Err(Fault::invalid(
                "Retain only attachments from the original message".into(),
            ));
        }
        if seen.insert(id.0.clone()) {
            files.push(attachments::retained(
                state,
                &session.id,
                &input.entry_id,
                &id,
            )?);
        }
    }
    let text = if input.text.trim().is_empty() {
        String::new()
    } else {
        conversation::normalize_newlines(&input.text)
    };
    let unavailable = || Fault::invalid("Manager CLI Profile or Machine is unavailable".into());
    let manager = state
        .accepted
        .manager(&session.manager_id.0)
        .map_err(|_| unavailable())?;
    let project = state
        .accepted
        .project(&manager.project_id.0)
        .map_err(|_| unavailable())?;
    let id = session
        .current_profile_id
        .as_ref()
        .or(session.manual_profile_id.as_ref())
        .ok_or_else(unavailable)?;
    let profile = state.accepted.profile(&id.0).map_err(|_| unavailable())?;
    let machine =
        resolve_profile_machine(&profile.config, &project.config.primary_machine_id).clone();
    let core = identity(state, &machine).map_err(|_| unavailable())?;
    if profile_order::login_required(state, &machine, &profile.config.cli)
        || session
            .manager_terminal
            .as_ref()
            .is_some_and(|t| identity(state, &t.machine_id).ok().as_ref() != Some(&core))
    {
        return Err(unavailable());
    }
    let directory: String = db
        .query_row(
            "SELECT directory FROM session_locations WHERE id=? AND machine=?",
            params![session.id.0, core],
            |row| row.get(0),
        )
        .optional()?
        .filter(|dir: &String| Path::new(dir).is_absolute())
        .ok_or_else(unavailable)?;
    let history = history(db, &session.id, position)?;
    let handoff: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM conversation_entries WHERE session=? AND position>?
         AND json_extract(entry,'$.content.kind')='divider' AND json_extract(entry,'$.content.reason')='handoff')",
        params![session.id.0,position], |row|row.get(0),
    )?;
    let native = if history.is_some() && !handoff {
        native_command(db, &session, &profile, &input.entry_id, position)?
    } else {
        None
    };
    Ok(Plan {
        session,
        profile,
        manager,
        project,
        machine,
        core,
        directory: directory.into(),
        position,
        original: input.entry_id,
        text,
        files,
        history,
        native,
    })
}

async fn prepare_native(on: Option<&str>, dir: &Path, command: &NativeRewind) -> Result<Resume> {
    let mut peer = Peer::bounded(Duration::from_secs(15)).await?;
    let args = match command {
        NativeRewind::Codex { thread, turn } => json!(["trp", "codex-revert", thread, turn]),
        NativeRewind::Claude { path, previous } => {
            json!(["trp", "claude-fork-jsonl", path, previous])
        }
    };
    let result = launch::prepare_cli(&mut peer, on, dir, args).await?;
    let resume: Resume = serde_json::from_value(result)?;
    ensure!(
        !resume.session_id.is_empty() && resume.path.is_absolute(),
        "Invalid CLI rewind result"
    );
    if let NativeRewind::Claude { path, .. } = command {
        ensure!(
            resume.path != *path
                && resume.path.parent() == path.parent()
                && resume.path.file_name().and_then(|name| name.to_str())
                    == Some(&format!("{}.jsonl", resume.session_id)),
            "Invalid Claude fork path"
        );
    }
    Ok(resume)
}

enum CreatedFile {
    Context(String),
    ClaudeFork(PathBuf, String),
}

impl CreatedFile {
    async fn remove(self, plan: &Plan) -> Result<()> {
        let mut peer = Peer::bounded(MANAGER_HC_TIMEOUT).await?;
        let on = route(&mut peer, &plan.core).await?;
        let (dir, kind, id) = match self {
            Self::Context(id) => (plan.directory.clone(), "context", id),
            Self::ClaudeFork(dir, id) => (dir, "claude", id),
        };
        launch::prepare_cli(
            &mut peer,
            on.as_deref(),
            &dir,
            json!(["trp", "rewind-cleanup", kind, id]),
        )
        .await?;
        Ok(())
    }
}

async fn prepare_input(
    state: &Shared,
    plan: &Plan,
    peer: &mut Peer,
    on: Option<&str>,
    created: &mut Option<CreatedFile>,
) -> Result<(Option<Resume>, String)> {
    let message = conversation::with_quote_and_paths(
        conversation::built_in_skill_prompt(&plan.text),
        &plan.files,
        None,
    );
    let Some(history) = &plan.history else {
        return Ok((None, message));
    };
    if let Some(command) = &plan.native {
        match prepare_native(on, &plan.directory, command).await {
            Ok(resume) => {
                if matches!(command, NativeRewind::Claude { .. }) {
                    *created = Some(CreatedFile::ClaudeFork(
                        resume
                            .path
                            .parent()
                            .context("Missing Claude fork directory")?
                            .to_owned(),
                        resume.session_id.clone(),
                    ));
                }
                return Ok((Some(resume), message));
            }
            Err(error) => eprintln!(
                "Manager {} native rewind failed, rebuilding context: {error:#}",
                plan.session.id.0
            ),
        }
    }
    let body = context(&state.borrow().store.db, &plan.session, history)?;
    let id = channels::random_id()?;
    let staged = plan.directory.join(format!(".rewind-{id}.pending"));
    let path = plan.directory.join(format!("rewind-{id}.md"));
    *created = Some(CreatedFile::Context(id.clone()));
    launch::write(peer, on, &staged, body.as_bytes()).await?;
    launch::prepare_cli(
        peer,
        on,
        &plan.directory,
        json!(["trp", "rewind-context", id]),
    )
    .await?;
    let instruction = format!(
        "Read {} for the retained Session context. Worktree, Board and Pane changes still apply.",
        path.display()
    );
    Ok((
        None,
        conversation::apply_manager_rules(message, Some(&instruction)),
    ))
}

fn truncate(
    tx: &Transaction,
    plan: &Plan,
    replacement: &ConversationEntry,
) -> Result<Vec<AttachmentId>> {
    let id = &plan.session.id;
    tx.execute(
        "DELETE FROM conversation_rewind_points WHERE session=?1 AND entry_id IN
         (SELECT json_extract(entry,'$.id') FROM conversation_entries WHERE session=?1 AND position>=?2)",
        params![id.0,plan.position],
    )?;
    ensure!(
        tx.execute(
            "DELETE FROM conversation_entries WHERE session=? AND position>=?",
            params![id.0, plan.position]
        )? > 0,
        "Rewind target disappeared"
    );
    manager_transcript::forget(tx, id)?;
    for table in [
        "conversation_queue",
        "conversation_queue_state",
        "pending_manager_inputs",
        "manager_turn_notices",
        "manager_signals",
        "manager_keys",
    ] {
        tx.execute(&format!("DELETE FROM {table} WHERE session=?"), [&id.0])?;
    }
    let discarded = tx
        .prepare(
            "UPDATE conversation_attachments SET status='deleting'
             WHERE session=? AND queue_id IS NOT NULL AND sent_entry_id IS NULL RETURNING id",
        )?
        .query_map([&id.0], |row| Ok(AttachmentId(row.get(0)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for file in &plan.files {
        ensure!(tx.execute(
            "UPDATE conversation_attachments SET sent_entry_id=NULL WHERE session=? AND id=? AND status='ready' AND sent_entry_id=?",
            params![id.0,file.id.0,plan.original],
        )? == 1,"Retained attachment changed");
        tx.execute("UPDATE conversation_attachments SET sent_entry_id=?,remote_path=? WHERE session=? AND id=?",
            params![replacement.id,file.remote_path,id.0,file.id.0])?;
    }
    store::event(
        tx,
        &Event::ConversationRewound {
            session_id: id.clone(),
            before_entry_id: plan.original.clone(),
        },
    )?;
    Ok(discarded)
}

struct Replacement<'a> {
    launch: channels::PreparedLaunch,
    on: Option<&'a str>,
    terminal: Terminal,
    resume: Option<Resume>,
    entry: ConversationEntry,
    wire: String,
    deferred_rules: Option<String>,
}

fn commit(
    tx: &Transaction,
    plan: &Plan,
    new: &Replacement<'_>,
) -> Result<(Session, Vec<AttachmentId>)> {
    let id = &plan.session.id;
    let mut session: Session = store::get(tx, "session", &id.0)?;
    new.launch.activate(tx, new.on)?;
    let discarded = truncate(tx, plan, &new.entry)?;
    let profile = &plan.profile.config;
    manager_transcript::remember_cli(tx, id, &profile.cli, &profile.flags)?;
    if let Some(resume) = &new.resume {
        let active = session
            .cli_sessions
            .last_mut()
            .context("Missing CLI session")?;
        if profile.cli == Cli::Claude {
            tx.execute(
                "UPDATE conversation_rewind_points SET cli_session_id=?,transcript_path=?
                 WHERE session=? AND cli='claude' AND cli_session_id=?",
                params![
                    resume.session_id,
                    resume.path.to_str(),
                    id.0,
                    active.session_id
                ],
            )?;
        }
        active.session_id.clone_from(&resume.session_id);
        let path = resume
            .path
            .to_str()
            .context("Invalid CLI transcript path")?;
        tx.execute(
            "INSERT INTO transcript_cursors(session,path,offset,cli,cli_session_id) VALUES(?,?,?,?,?)",
            params![id.0,path,resume.offset,cli_name(&profile.cli),resume.session_id],
        )?;
        tx.execute(
            "UPDATE manager_clis SET transcript_path=?,rewind_resume_id=? WHERE session=?",
            params![path, resume.session_id, id.0],
        )?;
    } else {
        session.cli_sessions.clear();
    }
    if let Some(rules) = &new.deferred_rules {
        tx.execute(
            "INSERT INTO manager_message_rules(session,terminal,instructions) VALUES(?,?,?)",
            params![id.0, new.terminal.hc_terminal_id, rules],
        )?;
    }
    session.current_profile_id = Some(plan.profile.id.clone());
    session.manager_machine_id = Some(plan.machine.clone());
    session.manager_terminal = Some(new.terminal.clone());
    session.manager_state = PaneState::Known {
        activity: Activity::Idle,
    };
    session.conversation_state = ConversationState::Ready;
    session.context_usage = None;
    session.quota_limit = None;
    session.reply_started_at = None;
    session.queued_messages.clear();
    session.queue_paused = false;
    tx.execute(
        "INSERT INTO manager_input_markers(session,entry,turn,text) VALUES(?,?,?,?)",
        params![id.0, new.entry.id, new.entry.turn_id, new.wire.trim()],
    )?;
    conversation::append(tx, &new.entry)?;
    store::put(tx, "session", &id.0, &session)?;
    Ok((session, discarded))
}

async fn submit(
    state: &Shared,
    plan: &Plan,
    peer: &mut Peer,
    new: &Replacement<'_>,
) -> Result<Session, Fault> {
    let addr = &new.terminal.hc_terminal_id;
    let mut input = conversation::ManagerInput::new(
        state,
        &plan.session,
        Some(&plan.profile.config.cli),
        false,
    );
    input.wait_ready(peer, addr).await?;
    peer.set_io_timeout(Duration::from_secs(90));
    conversation::send_input(
        peer,
        addr,
        &new.wire,
        conversation::INPUT_WAIT,
        conversation::InputRetry::Manager(input),
    )
    .await?;
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let (session, discarded) = commit(&tx, plan, new)?;
    tx.commit()?;
    queue::cleanup_files(state, session.id.clone(), discarded);
    Ok(session)
}

async fn replace(
    state: &Shared,
    plan: &Plan,
    peer: &mut Peer,
    on: Option<&str>,
    launch: channels::PreparedLaunch,
    created: &mut Option<CreatedFile>,
) -> Result<(Session, ConversationEntry), Fault> {
    let (resume, message) = prepare_input(state, plan, peer, on, created).await?;
    let session = &plan.session;
    let entry = conversation::entry(
        &state.borrow().store.db,
        &session.id,
        &channels::random_id()?,
        ConversationContent::User {
            text: plan.text.clone(),
            attachments: plan.files.clone(),
            quote: None,
        },
    )?;
    let started = launch::manager(
        state,
        peer,
        on,
        &plan.core,
        launch::ManagerLaunch {
            rewinding: true,
            startup: None,
            fresh: false,
            session,
            project: &plan.project,
            machine: &plan.machine,
            handbook: &plan.manager.config.handbook,
            profile: &plan.profile.config,
            dir: &plan.directory,
            resume: resume.as_ref().map(|r| r.session_id.as_str()),
        },
        launch.environment(),
    )
    .await?;
    let addr = started.terminal["address"]
        .as_str()
        .context("Missing replacement terminal")?;
    let (wire, deferred_rules) = if conversation::is_control_command(&message) {
        (message, started.message_rules)
    } else {
        (
            conversation::apply_manager_rules(message, started.message_rules.as_deref()),
            None,
        )
    };
    let new = Replacement {
        launch,
        on,
        terminal: Terminal {
            machine_id: plan.machine.clone(),
            hc_terminal_id: addr.into(),
        },
        resume,
        entry,
        wire,
        deferred_rules,
    };
    match submit(state, plan, peer, &new).await {
        Ok(session) => Ok((session, new.entry)),
        Err(error) => {
            if let Ok(mut cleanup) = Peer::bounded(MANAGER_HC_TIMEOUT).await
                && let Err(e) = archive::remove_terminal(&mut cleanup, addr, true).await
            {
                eprintln!("Removing replacement Manager failed: {e:#}");
            }
            Err(error)
        }
    }
}

pub(super) async fn edit(state: &Shared, input: ConversationEditAndResend) -> Result<Value, Fault> {
    let mut plan = plan(&state.borrow(), input)?;
    let mut peer = Peer::bounded(MANAGER_HC_TIMEOUT).await?;
    let MachineRoute::Address(on) = available_route(state, &mut peer, &plan.core).await? else {
        return Err(Fault::invalid("Manager Machine is offline".into()));
    };
    let on = on.as_deref();
    if let Some(t) = &plan.session.manager_terminal {
        let route = t.hc_terminal_id.split_once('/').map(|(route, _)| route);
        if route != on {
            return Err(Fault::invalid("Manager Machine route changed".into()));
        }
        match peer
            .call("terminal.get", json!({"terminal":t.hc_terminal_id}))
            .await
        {
            Ok(row) if row["labels"]["troupe-session"] == plan.session.id.0 => {}
            Err(e) if crate::hc::kind(&e) == Some("not_found") => {}
            Err(e) => return Err(e.into()),
            Ok(_) => {
                return Err(Fault::invalid(
                    "Manager terminal belongs to another Session".into(),
                ));
            }
        }
    }
    exec(&mut peer, on, json!(["test", "-d", plan.directory])).await?;
    attachments::ensure_on_manager(
        state,
        &plan.session.id,
        &mut plan.files,
        attachments::Delivery::Rewind,
    )
    .await
    .map_err(|_| {
        Fault::invalid("Could not restore the retained attachments on the Manager Machine".into())
    })?;
    let id = &plan.session.id;
    let (pause, launch) = {
        let s = state.borrow();
        let latest: Session = store::get(&s.store.db, "session", &id.0)?;
        validate(&latest)?;
        check_manager_archive(&s.store.db, &latest)?;
        if latest.manager_terminal.as_ref().map(|t| &t.hc_terminal_id)
            != plan
                .session
                .manager_terminal
                .as_ref()
                .map(|t| &t.hc_terminal_id)
            || latest.cli_sessions != plan.session.cli_sessions
        {
            return Err(Fault::invalid("Manager changed. Try editing again.".into()));
        }
        let launch = channels::prepare_launch(&s.store.db, &latest.manager_short_id)?;
        (s.rewinds.pause(&latest.manager_short_id.0), launch)
    };
    if let Some(t) = &plan.session.manager_terminal
        && let Err(error) = archive::stop_and_wait(&mut peer, &t.hc_terminal_id).await
    {
        drop(pause);
        pane_status::manager(state, &plan.session);
        return Err(error.into());
    }
    let mut created = None;
    let result = replace(state, &plan, &mut peer, on, launch, &mut created).await;
    drop(pause);
    match result {
        Ok((session, entry)) => {
            pane_status::manager(state, &session);
            publish(&state.borrow())?;
            Ok(json!(entry))
        }
        Err(error) => {
            let latest = store::get(&state.borrow().store.db, "session", &id.0);
            match latest {
                Ok(session) => pane_status::manager(state, &session),
                Err(e) => eprintln!("Cannot restore Manager monitoring after failed rewind: {e:#}"),
            }
            if let Some(file) = created
                && let Err(e) = file.remove(&plan).await
            {
                eprintln!("Cleaning up failed Manager rewind: {e:#}");
            }
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewind_context_shows_live_worktree_and_panes_only() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = crate::db::Store::open(dir.path())?;
        let session = test_session(
            &SessionId("session:s".into()),
            &WorktreeId("worktree:w".into()),
        );
        let db = &store.db;
        db.execute("INSERT INTO runtime_entities(id,kind,value) VALUES('worktree:w','worktree',?)",[json!({
            "id":"worktree:w","sessionId":session.id,"name":"In progress","primaryMachineId":"machine:primary",
            "frozenTeam":{"team":{"id":"team:t","config":{"name":"Team","roles":[]}},"roles":[],"cliProfiles":[]},
            "addedRoles":[],"activity":{"kind":"working"},"deliveryBranches":[],"archiveProgress":{"status":"notStarted"}
        }).to_string()])?;
        for (name, id, status) in [
            (
                "rd",
                "session:s",
                json!({"kind":"known","activity":{"kind":"working"}}),
            ),
            ("finished", "session:s", json!({"kind":"closed"})),
            (
                "foreign",
                "session:other",
                json!({"kind":"known","activity":{"kind":"idle"}}),
            ),
        ] {
            db.execute("INSERT INTO runtime_entities(id,kind,value) VALUES(?,'pane',?)",params![name,json!({
                "id":name,"shortId":"short","sessionId":id,"worktreeId":"worktree:w","name":name,
                "machineId":"machine:worker","state":status,"handoffHistory":[],"automaticModel":true,
                "role":{"roleId":"role:rd","agent":name}
            }).to_string()])?;
        }
        let text = context(db, &session, "retained")?;
        assert!(
            text.contains("In progress") && text.contains("Pane rd (role:rd) on machine:worker")
        );
        assert!(text.contains("working") && text.contains("retained"));
        assert!(!text.contains("finished") && !text.contains("foreign"));
        Ok(())
    }

    #[test]
    fn rewind_cross_cli_or_earlier_session_never_uses_the_active_thread() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = crate::db::Store::open(dir.path())?;
        let db = &store.db;
        let mut session = test_session(
            &SessionId("session:s".into()),
            &WorktreeId("worktree:w".into()),
        );
        session.cli_sessions.push(CliSession {
            cli: Cli::Codex,
            session_id: "current".into(),
            flags: vec![],
        });
        let profile: CliProfile = serde_json::from_value(json!({
            "id":"profile:codex","config":{"name":"Codex","cli":"codex","model":"fixture","flags":[]}
        }))?;
        for (cli, thread) in [
            ("codex", "earlier"),
            ("claude", "current"),
            ("agy", "current"),
            ("codex", "current"),
        ] {
            db.execute("INSERT OR REPLACE INTO conversation_rewind_points(session,entry_id,cli,cli_session_id,codex_turn_id) VALUES('session:s','target',?,?,'turn')",
                [cli,thread])?;
            assert_eq!(
                native_command(db, &session, &profile, "target", 2)?.is_some(),
                cli == "codex" && thread == "current"
            );
        }
        db.execute(
            "INSERT INTO conversation_entries(session,entry) VALUES('session:s',?)",
            [json!({"id":"earlier"}).to_string()],
        )?;
        db.execute(
            "INSERT INTO conversation_rewind_points(session,entry_id,cli,cli_session_id,codex_turn_id)
             VALUES('session:s','earlier','codex','current','turn')", [],
        )?;
        assert!(native_command(db, &session, &profile, "target", 2)?.is_none());
        Ok(())
    }
}
