use super::launch::unix_ms;
use super::*;
use crate::hook::{CodexHeader, Rollout, rollout};
use crate::transcript::{InterruptScope, Item, Source, ToolOutcome};
use rusqlite::{Connection, OptionalExtension, Transaction};
use std::collections::BTreeSet;
use troupe_contract::conversation::{
    ConversationContent, ConversationEntry, Divider, PromptAction, PromptKind, ToolKind,
};

#[path = "context_usage.rs"]
mod context_usage;

pub(crate) use context_usage::statusline;

const UNREADABLE_LIMIT: u32 = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TurnEnd {
    Normal,
    Interrupted,
    SessionEnded,
}

impl TurnEnd {
    fn code(self) -> i64 {
        match self {
            Self::Normal => 0,
            Self::Interrupted => 1,
            Self::SessionEnded => 2,
        }
    }

    fn from_code(code: i64) -> Self {
        match code {
            0 => Self::Normal,
            1 => Self::Interrupted,
            _ => Self::SessionEnded,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InterruptSource {
    Transcript,
    Hook,
}

pub(crate) struct Transcript {
    pub session: String,
    pub path: String,
    pub cli: Cli,
}

#[derive(Default)]
pub(crate) struct Hooked {
    pub ignored: bool,
    pub transcript: Option<Transcript>,
    pub permission: Option<String>,
    pub ends: bool,
    pub reply: Option<String>,
}

pub(crate) struct Cursor {
    pub offset: u64,
    pub skipping: bool,
    verify_header: bool,
}

fn cli_name(cli: &Cli) -> Result<String> {
    Ok(serde_json::to_value(cli)?
        .as_str()
        .context("invalid CLI name")?
        .to_owned())
}

fn cli_from(name: String) -> Result<Cli> {
    Ok(serde_json::from_value(Value::String(name))?)
}

pub(super) fn remember_cli(
    tx: &Transaction,
    session: &SessionId,
    cli: &Cli,
    flags: &[String],
) -> Result<()> {
    tx.execute(
        "INSERT INTO manager_clis(session,cli,flags,awaiting_agy_start) VALUES(?,?,?,?)
         ON CONFLICT(session) DO UPDATE SET cli=excluded.cli,flags=excluded.flags,transcript_path=NULL,transcript_stopped=0,failure_ms=0,rewind_resume_id=NULL,awaiting_agy_start=excluded.awaiting_agy_start",
        params![session.0, cli_name(cli)?, serde_json::to_string(flags)?, matches!(cli,Cli::Agy)],
    )?;
    Ok(())
}

pub(super) fn rebind_terminal(
    tx: &Transaction,
    session: &SessionId,
    terminal: &Terminal,
) -> Result<()> {
    tx.execute(
        "UPDATE manager_permission_cards SET terminal=? WHERE session=?",
        params![terminal.hc_terminal_id, session.0],
    )?;
    let entries: Vec<(i64, String)> = tx
        .prepare("SELECT position,entry FROM conversation_entries WHERE session=?")?
        .query_map([&session.0], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (position, raw) in entries {
        let mut entry: ConversationEntry = serde_json::from_str(&raw)?;
        let ConversationContent::Prompt {
            prompt_kind: PromptKind::Permission,
            action: PromptAction::OpenTerminal { terminal: current },
            ..
        } = &mut entry.content
        else {
            continue;
        };
        *current = terminal.clone();
        tx.execute(
            "UPDATE conversation_entries SET entry=? WHERE position=?",
            params![serde_json::to_string(&entry)?, position],
        )?;
    }
    Ok(())
}

pub(super) fn forget(tx: &Transaction, session: &SessionId) -> Result<()> {
    for table in [
        "manager_clis",
        "transcript_cursors",
        "transcript_seen",
        "transcript_turns",
        "transcript_tools",
        "transcript_stale_runs",
        "codex_command_origins",
        "codex_agent_paths",
        "transcript_dropped_completions",
        "manager_input_markers",
        "manager_subagents",
        "manager_turns",
        "manager_turn_ends",
        "manager_permission_cards",
        "manager_launch_prompts",
        "manager_launch_fallbacks",
        "manager_message_rules",
        "osc_turn_ends",
    ] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE session=?"),
            [&session.0],
        )?;
    }
    Ok(())
}

pub(super) fn stop_conversation(tx: &Transaction, session: &mut Session) -> Result<()> {
    tx.execute(
        "DELETE FROM transcript_tools WHERE session=? AND kind IN ('question','async_question')",
        [&session.id.0],
    )?;
    interrupt_commands(tx, &session.id.0)?;
    forget_interrupted(tx, &session.id.0)?;
    tx.execute(
        "UPDATE manager_clis SET transcript_stopped=1 WHERE session=?",
        [&session.id.0],
    )?;
    session.conversation_state = ConversationState::Stopped;
    session.reply_started_at = None;
    session.manager_terminal = None;
    Ok(())
}

pub(super) fn before_launch(tx: &Transaction, session: &SessionId) -> Result<()> {
    let mut stored: Session = store::get(tx, "session", &session.0)?;
    stop_conversation(tx, &mut stored)?;
    stored.context_usage = None;
    stored.quota_limit = None;
    store::put(tx, "session", &session.0, &stored)?;
    for table in [
        "manager_turns",
        "manager_turn_ends",
        "manager_launch_prompts",
        "manager_launch_fallbacks",
        "manager_message_rules",
        "manager_permission_cards",
    ] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE session=?"),
            [&session.0],
        )?;
    }
    tx.execute(
        "UPDATE transcript_cursors SET unreadable=0 WHERE session=?",
        [&session.0],
    )?;
    Ok(())
}

fn start_reply(db: &Connection, session: &mut Session) -> Result<()> {
    if session.reply_started_at.is_none() {
        session.reply_started_at = Some(crate::board::timestamp(db)?);
    }
    session.conversation_state = ConversationState::Replying;
    Ok(())
}

pub(super) fn after_launch(tx: &Transaction, session: &mut Session) -> Result<()> {
    let open: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM manager_turns WHERE session=?1) OR EXISTS(SELECT 1 FROM manager_turn_ends WHERE session=?1)",
        [&session.id.0],
        |row| row.get(0),
    )?;
    if open {
        start_reply(tx, session)?;
    }
    let fallback: Option<String> = tx
        .query_row(
            "DELETE FROM manager_launch_fallbacks WHERE session=? RETURNING reason",
            [&session.id.0],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(reason) = fallback {
        session.conversation_state = ConversationState::TerminalFallback { reason };
        session.reply_started_at = None;
    }
    let held: Vec<(String, String, String, bool)> = tx
        .prepare(
            "SELECT kind,text,options,answered FROM manager_launch_prompts WHERE session=? ORDER BY position",
        )?
        .query_map([&session.id.0], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    tx.execute(
        "DELETE FROM manager_launch_prompts WHERE session=?",
        [&session.id.0],
    )?;
    for (kind, text, options, answered) in held {
        match serde_json::from_str(&kind)? {
            PromptKind::Permission if !answered => permission_card(tx, session, text, false)?,
            kind => prompt(
                tx,
                session,
                kind,
                text,
                serde_json::from_str(&options)?,
                false,
            )?,
        }
    }
    tx.execute(
        "UPDATE manager_permission_cards SET launch=1 WHERE session=?",
        [&session.id.0],
    )?;
    Ok(())
}

fn permission_answered(tx: &Transaction, session: &str) -> Result<()> {
    tx.execute(
        "UPDATE manager_launch_prompts SET answered=1 WHERE session=?",
        [session],
    )?;
    tx.execute(
        "UPDATE manager_permission_cards SET answered=1 WHERE session=? AND answered=0",
        [session],
    )?;
    tx.execute(
        "DELETE FROM manager_permission_cards WHERE session=? AND launch=1",
        [session],
    )?;
    Ok(())
}

fn hold_prompt(
    tx: &Transaction,
    session: &SessionId,
    prompt_kind: PromptKind,
    text: String,
    options: Vec<String>,
) -> Result<()> {
    tx.execute(
        "INSERT INTO manager_launch_prompts(session,kind,text,options) VALUES(?,?,?,?)",
        params![
            session.0,
            serde_json::to_string(&prompt_kind)?,
            text,
            serde_json::to_string(&options)?
        ],
    )?;
    Ok(())
}

pub(super) fn keep_imported(db: &Connection, session: &mut Session) -> Result<()> {
    let Some(stored) = store::get_opt::<Session>(db, "session", &session.id.0)? else {
        return Ok(());
    };
    session.queued_messages = stored.queued_messages;
    session.queue_paused = stored.queue_paused;
    session.cli_sessions = stored.cli_sessions;
    session.context_usage = stored.context_usage;
    session.quota_limit = stored.quota_limit;
    match (&session.conversation_state, stored.conversation_state) {
        (ConversationState::Ready | ConversationState::Replying, ConversationState::Replying) => {
            session.reply_started_at = stored.reply_started_at;
            session.conversation_state = ConversationState::Replying;
        }
        (
            ConversationState::Ready | ConversationState::Replying,
            fallback @ ConversationState::TerminalFallback { .. },
        ) => {
            session.conversation_state = fallback;
            session.reply_started_at = None;
        }
        _ => {}
    }
    Ok(())
}

fn manager_session_target(
    db: &Connection,
    short: &str,
) -> Result<Option<(String, Cli, Vec<String>)>> {
    db.query_row(
        "SELECT owner,cli,flags FROM doc_owners JOIN manager_clis ON session=owner WHERE kind='session' AND short=?",
        [short],
        |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?)),
    )
    .optional()?
    .map(|(owner, cli, flags)| Ok((owner, cli_from(cli)?, serde_json::from_str(&flags)?)))
    .transpose()
}

fn manager_session(db: &Connection, short: &str) -> Result<Option<(String, Cli)>> {
    Ok(manager_session_target(db, short)?.map(|(owner, cli, _)| (owner, cli)))
}

fn verified_owner<'a>(
    path: &str,
    claimed: Option<&'a str>,
    header: &'a CodexHeader,
) -> Option<&'a str> {
    let claimed = claimed.filter(|id| !id.is_empty());
    match header {
        CodexHeader::Main(id)
            if claimed.is_none_or(|c| c == id)
                && matches!(rollout(path, Some(id)), Rollout::Main | Rollout::Other) =>
        {
            Some(id)
        }
        CodexHeader::Message if rollout(path, claimed) == Rollout::Main => claimed,
        _ => None,
    }
}

fn main_rollout(db: &Connection, session: &str, cli_session: &str) -> Result<Option<String>> {
    let mut stmt = db.prepare(
        "SELECT path FROM transcript_cursors WHERE session=? AND cli='codex'
         AND cli_session_id=? ORDER BY rowid DESC",
    )?;
    for path in stmt.query_map(params![session, cli_session], |row| row.get::<_, String>(0))? {
        let path = path?;
        if rollout(&path, Some(cli_session)) == Rollout::Main {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn codex_rollout(db: &Connection, session: &str, body: &Value) -> Result<Rollout> {
    if crate::hook::codex_subagent(body) {
        return Ok(Rollout::Child);
    }
    let Some(path) = body["transcript_path"].as_str() else {
        return Ok(Rollout::Other);
    };
    let owner = rollout(path, body["session_id"].as_str());
    if matches!(owner, Rollout::Other | Rollout::Child) {
        return Ok(owner);
    }
    let known = registered_codex_id(db, session, path)?;
    if known.is_none()
        && matches!(
            crate::hook::event_name(body),
            Some("SessionStart" | "UserPromptSubmit")
        )
    {
        return Ok(owner);
    }
    Ok(rollout(path, known.as_deref()))
}

fn registered_codex_id(db: &Connection, session: &str, path: &str) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT cli_session_id FROM transcript_cursors WHERE session=? AND cli='codex'
             AND path=? AND cli_session_id IS NOT NULL",
            params![session, path],
            |row| row.get(0),
        )
        .optional()?)
}

fn message_owner(db: &Connection, session: &str, path: &str) -> Result<Option<String>> {
    if let Some(id) = registered_codex_id(db, session, path)? {
        return Ok(Some(id));
    }
    let current: Session = store::get(db, "session", session)?;
    Ok(current
        .cli_sessions
        .last()
        .filter(|cli| {
            cli.cli == Cli::Codex && rollout(path, Some(&cli.session_id)) == Rollout::Main
        })
        .map(|cli| cli.session_id.clone()))
}

pub(crate) fn pending_message_owner(
    db: &Connection,
    short: &str,
    token: &str,
    path: &str,
) -> Result<Option<String>> {
    let Some((session, Cli::Codex)) = manager_session(db, short)? else {
        return Ok(None);
    };
    if let Some(id) = message_owner(db, &session, path)? {
        return Ok(Some(id));
    }
    let mut stmt = db.prepare(
        "SELECT json_extract(data,'$.session_id') FROM pending_codex_hooks
         WHERE short=? AND token=? AND path=? AND json_type(data,'$.session_id')='text' ORDER BY seq")?;
    for id in stmt.query_map(params![short, token, path], |r| r.get::<_, String>(0))? {
        let id = id?;
        if rollout(path, Some(&id)) == Rollout::Main {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

fn starts_unwritten_rollout(
    db: &Connection,
    short: &str,
    token: &str,
    transcript: &Transcript,
    body: &Value,
) -> Result<bool> {
    let path = transcript.path.as_str();
    if body["rollout_unwritten"] != true
        || rollout(path, body["session_id"].as_str()) != Rollout::Main
    {
        return Ok(false);
    }
    let (active, previous): (Option<String>, Option<String>) = db.query_row(
        "SELECT transcript_path,(SELECT data FROM doc_reports WHERE short=?2 AND kind='hook'
         ORDER BY seq DESC LIMIT 1) FROM manager_clis WHERE session=?1",
        params![transcript.session, short],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    match (crate::hook::event_name(body), active.as_deref(), previous) {
        (Some("SessionStart"), None, None) if body["source"] == "startup" => Ok(db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM transcript_cursors WHERE session=? AND path=?)
             AND NOT EXISTS(SELECT 1 FROM pending_codex_hooks WHERE short=? AND token=?)",
            params![transcript.session, path, short, token],
            |r| r.get(0),
        )?),
        (Some("UserPromptSubmit"), Some(current), Some(previous)) if current == path => {
            let start: Value = serde_json::from_str(&previous)?;
            Ok(crate::hook::event_name(&start) == Some("SessionStart")
                && start["rollout_unwritten"] == true
                && start["transcript_path"] == path
                && start["session_id"] == body["session_id"])
        }
        _ => Ok(false),
    }
}

pub(crate) fn needs_codex_owner(
    db: &Connection,
    short: &str,
    token: &str,
    body: &Value,
) -> Result<bool> {
    let Some(path) = body["transcript_path"].as_str() else {
        return Ok(false);
    };
    if crate::hook::codex_subagent(body)
        || rollout(path, body["session_id"].as_str()) == Rollout::Child
    {
        return Ok(false);
    }
    let Some((session, Cli::Codex)) = manager_session(db, short)? else {
        return Ok(false);
    };
    let t = Transcript {
        session,
        path: path.to_owned(),
        cli: Cli::Codex,
    };
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pending_codex_hooks WHERE short=? AND token=? AND path=?)",
        params![short, token, path],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(true);
    }
    Ok(cursor(db, &t)?.verify_header && !starts_unwritten_rollout(db, short, token, &t, body)?)
}

pub(crate) fn verify_rollout(
    tx: &Transaction,
    short: &str,
    body: &mut Value,
    header: &CodexHeader,
) -> Result<bool> {
    let Some((session, Cli::Codex)) = manager_session(tx, short)? else {
        return Ok(false);
    };
    let Some(path) = body["transcript_path"].as_str() else {
        return Ok(false);
    };
    let registered = registered_codex_id(tx, &session, path)?;
    let claimed = body["session_id"].as_str().or(registered.as_deref());
    let Some(owner) = verified_owner(path, claimed, header) else {
        return Ok(false);
    };
    let updated = tx.execute(
        "INSERT INTO transcript_cursors(session,path,cli,cli_session_id,codex_verified)
         SELECT ?1,?2,'codex',?3,1 FROM manager_clis WHERE session=?1 AND transcript_stopped=0
         ON CONFLICT(session,path) DO UPDATE SET cli_session_id=?3,codex_verified=1
         WHERE cli='codex' AND (cli_session_id IS NULL OR cli_session_id=?3)",
        params![session, path, owner],
    )?;
    body["session_id"] = json!(owner);
    Ok(updated == 1)
}

pub(crate) fn hook(tx: &Transaction, short: &str, body: &Value) -> Result<Hooked> {
    let Some((id, cli, flags)) = manager_session_target(tx, short)? else {
        return Ok(Hooked::default());
    };
    let (stopped, awaiting_agy_start): (bool, bool) = tx.query_row(
        "SELECT transcript_stopped,awaiting_agy_start FROM manager_clis WHERE session=?",
        [&id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if stopped {
        return Ok(Hooked::default());
    }
    if matches!(cli, Cli::Codex)
        && matches!(
            codex_rollout(tx, &id, body)?,
            Rollout::Child | Rollout::Unknown
        )
    {
        return Ok(Hooked {
            ignored: true,
            ..Hooked::default()
        });
    }
    let agy = matches!(cli, Cli::Agy);
    let field = |snake: &str, camel: &str| {
        body[if agy { camel } else { snake }]
            .as_str()
            .filter(|value| !value.is_empty())
    };
    let event = field("hook_event_name", "hookEventName");
    let mut session: Session = store::get(tx, "session", &id)?;
    if agy && let Some(cli_session) = field("session_id", "conversationId") {
        let typed = field("last_user_input", "lastUserInput").is_some_and(|s| !s.trim().is_empty());
        let start = event == Some("SessionStart");
        let known: Option<bool> = tx
            .query_row(
                "SELECT confirmed FROM manager_subagents WHERE session=? AND cli_session=?",
                params![id, cli_session],
                |row| row.get(0),
            )
            .optional()?;
        if known == Some(true) {
            return Ok(Hooked {
                ignored: true,
                ..Hooked::default()
            });
        }
        let resumed = start
            && (matches!(body["source"].as_str(), Some("resume" | "clear"))
                || session
                    .cli_sessions
                    .iter()
                    .any(|prior| prior.cli == cli && prior.session_id == cli_session));
        if typed || resumed || (start && awaiting_agy_start) {
            tx.execute(
                "DELETE FROM manager_subagents WHERE session=? AND cli_session=?",
                params![id, cli_session],
            )?;
        } else {
            let idle_fallback = start
                && matches!(
                    session.conversation_state,
                    ConversationState::TerminalFallback { .. }
                )
                && !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM manager_turns WHERE session=?)",
                    [&id],
                    |row| row.get::<_, bool>(0),
                )?;
            let spawned = !idle_fallback
                && session.cli_sessions.last().is_some_and(|last| {
                    last.matches(&cli, &flags) && last.session_id != cli_session
                });
            if known.is_some() || spawned {
                tx.execute(
                    "INSERT OR IGNORE INTO manager_subagents(session,cli_session) VALUES(?,?)",
                    params![id, cli_session],
                )?;
                return Ok(Hooked {
                    ignored: true,
                    ..Hooked::default()
                });
            }
        }
        if awaiting_agy_start && (start || typed) {
            tx.execute(
                "UPDATE manager_clis SET awaiting_agy_start=0 WHERE session=?",
                [&id],
            )?;
        }
    }
    let starts = if agy {
        "PreInvocation"
    } else {
        "UserPromptSubmit"
    };
    if event == Some(starts) {
        tx.execute(
            "DELETE FROM manager_turn_notices WHERE session=? AND reached_idle=1 AND awaiting_prompt=0",
            [&id],
        )?;
        tx.execute("UPDATE manager_turn_notices SET awaiting_prompt=0 WHERE session=? AND awaiting_prompt=1", [&id])?;
        if finish_turn(tx, &id, false)? {
            session = store::get(tx, "session", &id)?;
        }
        mark_hook_running_background(tx, &id)?;
    }
    let finishing = matches!(
        event,
        Some("Stop" | "StopFailure" | "SessionEnd" | "Interrupt")
    );
    if finishing || event == Some(starts) || matches!(event, Some("PostToolUse" | "PostInvocation"))
    {
        permission_answered(tx, &id)?;
    }
    let mut changed = false;
    let mut seam = None;
    if let Some(cli_session) = field("session_id", "conversationId") {
        match session.cli_sessions.last() {
            Some(last) if last.session_id == cli_session => {
                if event == Some("SessionStart")
                    && !matches!(
                        body["source"].as_str(),
                        Some("startup" | "compact" | "clear")
                    )
                {
                    let rewound = body["source"] == "resume"
                        && tx.execute(
                            "UPDATE manager_clis SET rewind_resume_id=NULL
                             WHERE session=? AND rewind_resume_id=?",
                            params![id, cli_session],
                        )? == 1;
                    if !rewound {
                        seam = Some(Divider::Reconnect);
                    }
                }
            }
            last => {
                if let Some(last) = last {
                    if last.cli == Cli::Codex {
                        forget_codex_agents(tx, &id)?;
                    }
                    let resumed = body["source"] == "resume"
                        || session
                            .cli_sessions
                            .iter()
                            .any(|earlier| earlier.session_id == cli_session);
                    seam = Some(if !last.matches(&cli, &flags) {
                        Divider::Handoff
                    } else if resumed {
                        Divider::Reconnect
                    } else {
                        Divider::NewSession
                    });
                }
                if last.is_some() {
                    session.context_usage = None;
                    session.quota_limit = None;
                }
                session.cli_sessions.push(CliSession {
                    cli: cli.clone(),
                    session_id: cli_session.to_owned(),
                    flags: flags.clone(),
                });
                changed = true;
            }
        }
    }
    if event == Some("SessionStart") && matches!(body["source"].as_str(), Some("compact" | "clear"))
        || event == Some("PostModelSwitch")
    {
        changed |= session.context_usage.take().is_some();
        if body["source"] == "clear" || event == Some("PostModelSwitch") {
            changed |= session.quota_limit.take().is_some();
        }
    }
    if matches!(cli, Cli::Claude)
        && let Some(notice) = super::quota::claude_notice(tx, short, body)?
    {
        session.quota_limit = Some(notice);
        changed = true;
    } else if !matches!(cli, Cli::Codex) && event == Some("Stop") && body["fullyIdle"] != false {
        changed |= session.quota_limit.take().is_some();
    }
    let ends = finishing && body["fullyIdle"] != false;
    let reply = field("last_assistant_message", "lastAssistantMessage")
        .filter(|_| ends && event == Some("Stop"));
    if event == Some(starts) {
        tx.execute("DELETE FROM osc_turn_ends WHERE session=?", [&id])?;
        tx.execute(
            "INSERT OR IGNORE INTO manager_turns(session) VALUES(?)",
            [&id],
        )?;
    } else if ends {
        tx.execute("DELETE FROM manager_turns WHERE session=?", [&id])?;
        let end = match event {
            Some("SessionEnd") => TurnEnd::SessionEnded,
            Some("Interrupt" | "StopFailure") => TurnEnd::Interrupted,
            _ => TurnEnd::Normal,
        };
        record_turn_end_with_reply(tx, &id, end, reply)?;
    }
    if event == Some(starts) && matches!(session.conversation_state, ConversationState::Ready) {
        start_reply(tx, &mut session)?;
        changed = true;
    }
    if changed {
        store::put(tx, "session", &id, &session)?;
    }
    if let Some(reason) = seam {
        if matches!(reason, Divider::Handoff | Divider::NewSession) {
            tx.execute("DELETE FROM transcript_tools WHERE session=? AND kind IN ('question','async_question')", [&id])?;
            permission_answered(tx, &id)?;
            forget_interrupted(tx, &id)?;
        }
        append_entry(tx, &id, ConversationContent::Divider { reason })?;
    }
    let permission = (event == Some("PermissionRequest") && body["tool_name"] != "AskUserQuestion")
        .then(
            || match (body["tool_name"].as_str(), body["command"].as_str()) {
                (Some(tool), Some(command)) => format!("{tool}: {command}"),
                (Some(tool), None) => tool.to_owned(),
                _ => "Manager is waiting for your confirmation".to_owned(),
            },
        );
    let transcript = if let Some(path) = field("transcript_path", "transcriptPath") {
        let cli_session = field("session_id", "conversationId");
        tx.execute(
            "INSERT INTO transcript_cursors(session,path,cli,cli_session_id) VALUES(?,?,?,?)
             ON CONFLICT(session,path) DO UPDATE SET cli_session_id=excluded.cli_session_id
             WHERE cli_session_id IS NULL AND cli=excluded.cli",
            params![id, path, cli_name(&cli)?, cli_session],
        )?;
        let recorded: String = tx.query_row(
            "SELECT cli FROM transcript_cursors WHERE session=? AND path=?",
            params![id, path],
            |row| row.get(0),
        )?;
        tx.execute(
            "UPDATE manager_clis SET transcript_path=? WHERE session=? AND cli=?",
            params![path, id, recorded],
        )?;
        Some(Transcript {
            session: id,
            path: path.to_owned(),
            cli: cli_from(recorded)?,
        })
    } else {
        None
    };
    Ok(Hooked {
        ignored: false,
        transcript,
        permission,
        ends,
        reply: reply.map(str::to_owned),
    })
}

pub(crate) fn replied(db: &Connection, short: &str, reply: &str) -> Result<bool> {
    let Some((session, _)) = manager_session(db, short)? else {
        return Ok(true);
    };
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM conversation_entries WHERE session=?1 AND json_extract(entry,'$.content.kind')='manager' AND json_extract(entry,'$.turnId')=(SELECT turn FROM transcript_turns WHERE session=?1) AND json_extract(entry,'$.content.text')=?2)",
        params![session, crate::transcript::options(reply).0],
        |row| row.get(0),
    )?)
}

pub(crate) fn has_interruptible_commands(db: &Connection, session: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM transcript_tools
             WHERE session=?1
               AND background=0
               AND (
                   kind IN ('command','awaiting_call_output')
                   OR (
                       kind='finished'
                       AND hook_background=0
                       AND result LIKE 'Script running%'
                       AND (
                           (SELECT turn FROM transcript_turns WHERE session=?1) IS NULL
                           OR turn=(SELECT turn FROM transcript_turns WHERE session=?1)
                       )
                   )
               )
         )",
        [session],
        |row| row.get(0),
    )?)
}

pub(crate) fn record_turn_end(tx: &Transaction, session: &str, end: TurnEnd) -> Result<()> {
    record_turn_end_with_reply(tx, session, end, None)
}

fn record_turn_end_with_reply(
    tx: &Transaction,
    session: &str,
    end: TurnEnd,
    reply: Option<&str>,
) -> Result<()> {
    if matches!(end, TurnEnd::Interrupted | TurnEnd::SessionEnded) {
        super::queue::pause(tx, &SessionId(session.to_owned()))?;
    }
    tx.execute(
        "INSERT INTO manager_turn_ends(session,interrupted,reply) VALUES(?1,?2,?3)
         ON CONFLICT(session) DO UPDATE SET
           interrupted=max(interrupted,excluded.interrupted),
           reply=CASE WHEN interrupted=0 AND excluded.interrupted=0 THEN COALESCE(excluded.reply,reply) ELSE NULL END",
        params![session, end.code(), reply],
    )?;
    Ok(())
}

fn reply_turn(tx: &Transaction, session: &str, reply: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT json_extract(entry,'$.turnId') FROM conversation_entries
             WHERE session=?1
               AND json_extract(entry,'$.content.kind')='manager'
               AND json_extract(entry,'$.content.text')=?2
             ORDER BY position DESC LIMIT 1",
            params![session, crate::transcript::options(reply).0],
            |row| row.get(0),
        )
        .optional()?)
}

pub(crate) fn session_stopped(stored: &Session) -> bool {
    matches!(stored.conversation_state, ConversationState::Stopped)
        || matches!(stored.manager_state, PaneState::Closed)
        || matches!(
            &stored.manager_state,
            PaneState::Known {
                activity: Activity::Blocked { actions, .. }
            } if actions
                .iter()
                .any(|action| matches!(action, RecoveryAction::Relaunch | RecoveryAction::Resume))
        )
}

pub(crate) fn forget_interrupted(db: &Connection, session: &str) -> Result<usize> {
    Ok(db.execute(
        "DELETE FROM transcript_tools WHERE session=? AND kind='interrupted'",
        [session],
    )?)
}

pub(crate) fn needs_stopped_cleanup(db: &Connection, short: &str) -> Result<bool> {
    let Some((session, _)) = manager_session(db, short)? else {
        return Ok(false);
    };
    let Some(stored) = store::get_opt::<Session>(db, "session", &session)? else {
        return Ok(false);
    };
    if !session_stopped(&stored) {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM transcript_tools WHERE session=? AND kind='interrupted')",
        [&session],
        |row| row.get(0),
    )?)
}

pub(crate) fn prune_interrupted(
    db: &Connection,
    short: &str,
    retention: Duration,
) -> Result<usize> {
    prune_interrupted_at(db, short, unix_ms(), retention)
}

fn prune_interrupted_at(
    db: &Connection,
    short: &str,
    current_ms: i64,
    retention: Duration,
) -> Result<usize> {
    let Some((session, _)) = manager_session(db, short)? else {
        return Ok(0);
    };
    if store::get_opt::<Session>(db, "session", &session)?
        .as_ref()
        .is_some_and(session_stopped)
    {
        return forget_interrupted(db, &session);
    }
    let retention_ms = i64::try_from(retention.as_millis()).unwrap_or(i64::MAX);
    let cutoff = current_ms.saturating_sub(retention_ms);
    Ok(db.execute(
        "DELETE FROM transcript_tools WHERE session=?1 AND kind='interrupted' AND (interrupted_at_ms IS NULL OR interrupted_at_ms<=?2)",
        params![session, cutoff],
    )?)
}

pub(crate) fn pending_codex_interrupt(
    db: &Connection,
    short: &str,
    window: Duration,
) -> Result<Vec<(String, Duration)>> {
    pending_codex_interrupt_at(db, short, unix_ms(), window)
}

fn pending_codex_interrupt_at(
    db: &Connection,
    short: &str,
    current_ms: i64,
    window: Duration,
) -> Result<Vec<(String, Duration)>> {
    let Some((session, Cli::Codex)) = manager_session(db, short)? else {
        return Ok(Vec::new());
    };
    let Some(stored) = store::get_opt::<Session>(db, "session", &session)? else {
        return Ok(Vec::new());
    };
    if session_stopped(&stored) {
        return Ok(Vec::new());
    }
    let window_ms = i64::try_from(window.as_millis()).unwrap_or(i64::MAX);
    let cutoff = current_ms.saturating_sub(window_ms);
    let rows: Vec<(String, i64)> = db
        .prepare(
            "SELECT tool,interrupted_at_ms FROM transcript_tools
             WHERE session=?1
               AND kind='interrupted'
               AND exec_command=1
               AND interrupted_at_ms IS NOT NULL
               AND interrupted_at_ms>?2
             ORDER BY rowid",
        )?
        .query_map(params![&session, cutoff], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(tool, interrupted_at_ms)| {
            let remaining_ms = interrupted_at_ms
                .saturating_add(window_ms)
                .saturating_sub(current_ms);
            (remaining_ms > 0)
                .then(|| (tool, Duration::from_millis(remaining_ms as u64).min(window)))
        })
        .collect())
}

pub(crate) fn finish_turn(tx: &Transaction, session: &str, read: bool) -> Result<bool> {
    let Some((end, reply)) = tx
        .query_row(
            "DELETE FROM manager_turn_ends WHERE session=? RETURNING interrupted,reply",
            [session],
            |row| {
                Ok((
                    TurnEnd::from_code(row.get(0)?),
                    row.get::<_, Option<String>>(1)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(false);
    };
    match end {
        TurnEnd::Normal => {
            let target_turn = reply
                .as_deref()
                .map(|text| reply_turn(tx, session, text))
                .transpose()?
                .flatten();
            mark_running_background(tx, session, target_turn.as_deref())?;
            forget_finished(tx, session)?;
            forget_non_exec_interrupted(tx, session)?;
        }
        TurnEnd::Interrupted => {
            if read {
                interrupt_turn(
                    tx,
                    session,
                    InterruptScope::PendingAndRunning,
                    InterruptSource::Hook,
                )?;
            }
        }
        TurnEnd::SessionEnded => {
            forget_codex_agents(tx, session)?;
            if read {
                interrupt_turn(
                    tx,
                    session,
                    InterruptScope::PendingAndRunning,
                    InterruptSource::Hook,
                )?;
                forget_interrupted(tx, session)?;
            }
        }
    }
    let mut stored: Session = store::get(tx, "session", session)?;
    if matches!(end, TurnEnd::Interrupted | TurnEnd::SessionEnded) {
        super::queue::pause(tx, &stored.id)?;
    }
    match stored.conversation_state {
        ConversationState::Ready => return Ok(true),
        ConversationState::Stopped => {
            tx.execute(
                "DELETE FROM manager_launch_fallbacks WHERE session=?",
                [session],
            )?;
        }
        ConversationState::Replying | ConversationState::TerminalFallback { .. } => {
            stored.conversation_state = ConversationState::Ready;
            stored.reply_started_at = None;
            store::put(tx, "session", session, &stored)?;
        }
    }
    tx.execute(
        "UPDATE transcript_cursors SET unreadable=0 WHERE session=?",
        [session],
    )?;
    Ok(true)
}

pub(crate) fn finish_turns(db: &mut Connection, short: &str, read: bool) -> Result<bool> {
    let Some((session, _)) = manager_session(db, short)? else {
        return Ok(false);
    };
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let finished = finish_turn(&tx, &session, read)?;
    tx.commit()?;
    Ok(finished)
}

pub(crate) fn permission(db: &mut Connection, short: &str, text: String) -> Result<()> {
    let Some((id, _)) = manager_session(db, short)? else {
        return Ok(());
    };
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let session: Session = store::get(&tx, "session", &id)?;
    permission_card(&tx, &session, text, false)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn replying_transcript(db: &Connection, short: &str) -> Result<Option<Transcript>> {
    db.query_row(
        "SELECT c.session,c.transcript_path,c.cli FROM doc_owners d
         JOIN manager_clis c ON c.session=d.owner JOIN runtime_entities r ON r.id=c.session
         WHERE d.kind='session' AND d.short=? AND c.transcript_path IS NOT NULL
         AND json_extract(r.value,'$.conversationState.kind')='replying'",
        [short],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()?
    .map(|(session, path, cli)| {
        Ok(Transcript {
            session,
            path,
            cli: cli_from(cli)?,
        })
    })
    .transpose()
}

pub(crate) fn transcripts(db: &Connection, short: &str) -> Result<Vec<Transcript>> {
    let Some((session, _)) = manager_session(db, short)? else {
        return Ok(Vec::new());
    };
    db.prepare("SELECT path,cli FROM transcript_cursors WHERE session=? ORDER BY rowid")?
        .query_map([&session], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .map(|row| {
            let (path, cli) = row?;
            Ok(Transcript {
                session: session.clone(),
                path,
                cli: cli_from(cli)?,
            })
        })
        .collect()
}

pub(crate) fn cursor(db: &Connection, transcript: &Transcript) -> Result<Cursor> {
    let (offset, skipping, verified): (u64, bool, bool) = db
        .query_row(
            "SELECT offset,skipping,codex_verified
             FROM transcript_cursors WHERE session=? AND path=?",
            params![transcript.session, transcript.path],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .unwrap_or_default();
    let verify_header = matches!(transcript.cli, Cli::Codex)
        && !verified
        && (rollout(&transcript.path, None) != Rollout::Other || offset > 0);
    Ok(Cursor {
        offset: if verify_header { 0 } else { offset },
        skipping: skipping && !verify_header,
        verify_header,
    })
}

pub(crate) fn remove_child_rollouts(tx: &Transaction) -> Result<()> {
    let rollouts = tx
        .prepare(
            "SELECT session,path,cli_session_id FROM transcript_cursors
         WHERE cli='codex' AND cli_session_id IS NOT NULL AND length(cli_session_id)=36",
        )?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (session, path, id) in rollouts {
        if rollout(&path, Some(&id)) == Rollout::Child && main_rollout(tx, &session, &id)?.is_some()
        {
            retire_rollout(tx, &session, &path, Some(&id))?;
        }
    }
    Ok(())
}

fn retire_rollout(tx: &Transaction, session: &str, path: &str, parent: Option<&str>) -> Result<()> {
    let Some(id) = tx.query_row(
        "DELETE FROM transcript_cursors WHERE session=? AND path=? AND cli='codex' RETURNING cli_session_id",
        params![session, path], |row| row.get::<_, Option<String>>(0),
    ).optional()? else {
        return Ok(());
    };
    let main = parent
        .or(id.as_deref())
        .map(|id| main_rollout(tx, session, id))
        .transpose()?
        .flatten();
    tx.execute(
        "UPDATE manager_clis SET transcript_path=? WHERE session=? AND cli='codex' AND transcript_path=?",
        params![main, session, path],
    )?;
    Ok(())
}

pub(crate) fn store(
    db: &mut Connection,
    transcript: &Transcript,
    from: &Cursor,
    bytes: &[u8],
    full: bool,
) -> Result<Option<u64>> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let consumed = store_chunk(&tx, transcript, from, bytes, full)?;
    tx.commit()?;
    Ok(consumed)
}

pub(crate) fn store_from_route(
    db: &mut Connection,
    token: &str,
    transcript: &Transcript,
    from: &Cursor,
    bytes: &[u8],
    full: bool,
) -> Result<Option<u64>> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let active: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM doc_routes r JOIN doc_owners o USING(short)
         JOIN manager_clis c ON c.session=o.owner WHERE r.token=? AND o.kind='session'
         AND c.session=? AND c.transcript_stopped=0)",
        params![token, transcript.session],
        |row| row.get(0),
    )?;
    if !active {
        return Ok(None);
    }
    let consumed = store_chunk(&tx, transcript, from, bytes, full)?;
    tx.commit()?;
    Ok(consumed)
}

fn store_chunk(
    tx: &Transaction,
    transcript: &Transcript,
    from: &Cursor,
    bytes: &[u8],
    full: bool,
) -> Result<Option<u64>> {
    if from.verify_header {
        let header = crate::hook::codex_header(bytes);
        let owner = match &header {
            CodexHeader::Pending => return Ok((!full).then_some(0)),
            CodexHeader::Child(parent) => {
                retire_rollout(tx, &transcript.session, &transcript.path, parent.as_deref())?;
                return Ok(None);
            }
            _ => {
                let registered = if header == CodexHeader::Message {
                    message_owner(tx, &transcript.session, &transcript.path)?
                } else {
                    registered_codex_id(tx, &transcript.session, &transcript.path)?
                };
                let Some(owner) = verified_owner(&transcript.path, registered.as_deref(), &header)
                else {
                    return Ok(None);
                };
                owner.to_owned()
            }
        };
        let resume: Option<u64> = tx
            .query_row(
                "UPDATE transcript_cursors SET codex_verified=1,cli_session_id=?3
             WHERE session=?1 AND path=?2 AND cli='codex' AND codex_verified=0
             AND (cli_session_id IS NULL OR cli_session_id=?3) RETURNING offset",
                params![transcript.session, transcript.path, owner],
                |r| r.get(0),
            )
            .optional()?;
        if resume.is_some() {
            tx.execute(
                "UPDATE manager_clis SET transcript_path=?1 WHERE session=?2 AND cli='codex'
                 AND transcript_path IS NULL AND transcript_stopped=0
                 AND EXISTS(SELECT 1 FROM runtime_entities WHERE kind='session' AND id=?2
                   AND json_extract(value,'$.cliSessions[#-1].sessionId')=?3)",
                params![transcript.path, transcript.session, owner],
            )?;
        }
        match resume {
            Some(0) => (),
            Some(_) => return Ok(Some(bytes.len() as u64)),
            None => return Ok(None),
        }
    }
    let mut start = 0;
    let mut skipping = from.skipping;
    if skipping {
        match bytes.iter().position(|byte| *byte == b'\n') {
            Some(end) => {
                start = end + 1;
                skipping = false;
            }
            None => start = bytes.len(),
        }
    }
    let consumed = match bytes[start..].iter().rposition(|byte| *byte == b'\n') {
        Some(end) => start + end + 1,
        None if full && start == 0 && !skipping => {
            eprintln!(
                "skip a transcript line over {} bytes at {} in {}",
                bytes.len() - start,
                from.offset + start as u64,
                transcript.path
            );
            skipping = true;
            bytes.len()
        }
        None => start,
    };
    if consumed == 0 {
        return Ok(Some(0));
    }
    let Some((mut unreadable, mut task_turn)) = tx
        .query_row(
            "SELECT unreadable,codex_task_turn FROM transcript_cursors WHERE session=? AND path=?",
            params![transcript.session, transcript.path],
            |row| Ok((row.get::<_, u32>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let mut telemetry = context_usage::Batch::default();
    let mut hidden = 0;
    let mut broken = false;
    let mut position = from.offset + start as u64;
    for line in bytes[start..consumed].split_inclusive(|byte| *byte == b'\n') {
        let at = position;
        position += line.len() as u64;
        if !line.ends_with(b"\n") {
            break;
        }
        let line = line.trim_ascii_end();
        if line.is_empty() {
            continue;
        }
        let record = serde_json::from_slice::<Value>(line);
        if matches!(transcript.cli, Cli::Codex)
            && let Ok(record) = &record
        {
            if crate::hook::codex_child_meta(record) {
                retire_rollout(
                    tx,
                    &transcript.session,
                    &transcript.path,
                    crate::hook::codex_parent_thread(record),
                )?;
                return Ok(None);
            }
            crate::transcript::update_codex_task_turn(&mut task_turn, record);
        }
        let key = crate::transcript::key(record.as_ref().unwrap_or(&Value::Null), line);
        if tx.execute(
            "INSERT OR IGNORE INTO transcript_seen(session,record) VALUES(?,?)",
            params![transcript.session, key],
        )? == 0
        {
            continue;
        }
        let parsed = match &record {
            Ok(record) => crate::transcript::parse(&transcript.cli, record, &key),
            Err(error) => Err(format!("Invalid JSON: {error}")),
        };
        let items = match parsed {
            Err(reason) => {
                eprintln!(
                    "unrecognized transcript line at {at} in {}: {reason}",
                    transcript.path
                );
                hidden += 1;
                unreadable += 1;
                broken = true;
                continue;
            }
            Ok(items) => items,
        };
        if let Ok(record) = &record {
            telemetry.observe(tx, &transcript.cli, record, &items)?;
        }
        let (unknown, known): (Vec<_>, Vec<_>) = items
            .into_iter()
            .partition(|item| matches!(item, Item::Unknown(_)));
        if !known.is_empty() {
            show_hidden(tx, &transcript.session, &mut hidden)?;
            unreadable = 0;
            if known
                .iter()
                .any(|item| matches!(item, Item::ToolResult { .. } | Item::Interrupted(_)))
            {
                permission_answered(tx, &transcript.session)?;
            }
            if matches!(transcript.cli, Cli::Claude)
                && known
                    .iter()
                    .any(|item| matches!(item, Item::ToolResult { .. }))
            {
                forget_claude_finished(tx, &transcript.session)?;
            }
            for item in known {
                append_item(
                    tx,
                    transcript,
                    &key,
                    item,
                    task_turn.as_deref(),
                    record.as_ref().ok(),
                )?;
            }
        }
        if !unknown.is_empty() {
            let reasons = unknown
                .iter()
                .filter_map(|item| match item {
                    Item::Unknown(reason) => Some(reason.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("; ");
            eprintln!(
                "unrecognized transcript content at {at} in {}: {reasons}",
                transcript.path
            );
            hidden += 1;
        }
    }
    show_hidden(tx, &transcript.session, &mut hidden)?;
    tx.execute(
        "UPDATE transcript_cursors SET offset=?,skipping=?,unreadable=?,codex_task_turn=?,codex_verified=(cli='codex') WHERE session=? AND path=?",
        params![
            from.offset + consumed as u64,
            skipping,
            unreadable,
            task_turn,
            transcript.session,
            transcript.path
        ],
    )?;
    if broken {
        fall_back(tx, transcript, unreadable)?;
    }
    telemetry.save(tx, transcript)?;
    Ok(Some(consumed as u64))
}

fn show_hidden(tx: &Transaction, session: &str, hidden: &mut u32) -> Result<()> {
    if *hidden > 0 {
        append_entry(
            tx,
            session,
            ConversationContent::Unrecognized {
                message: format!("Unavailable entries: {hidden}. View them in the terminal."),
            },
        )?;
        *hidden = 0;
    }
    Ok(())
}

fn fall_back(tx: &Transaction, transcript: &Transcript, unreadable: u32) -> Result<()> {
    if unreadable < UNREADABLE_LIMIT {
        return Ok(());
    }
    let mut session: Session = store::get(tx, "session", &transcript.session)?;
    let reason = format!(
        "Showing terminal while transcript is unavailable. {} consecutive unreadable entries: {unreadable}",
        cli_name(&transcript.cli)?
    );
    match session.conversation_state {
        ConversationState::Ready | ConversationState::Replying => {
            session.conversation_state = ConversationState::TerminalFallback { reason };
            session.reply_started_at = None;
            store::put(tx, "session", &transcript.session, &session)
        }
        ConversationState::Stopped => {
            tx.execute(
                "INSERT OR IGNORE INTO manager_launch_fallbacks(session,reason) VALUES(?,?)",
                params![transcript.session, reason],
            )?;
            Ok(())
        }
        ConversationState::TerminalFallback { .. } => Ok(()),
    }
}

fn current_turn(tx: &Transaction, session: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT turn FROM transcript_turns WHERE session=?",
            [session],
            |row| row.get(0),
        )
        .optional()?)
}

fn append_entry(tx: &Transaction, session: &str, content: ConversationContent) -> Result<()> {
    let turn = match current_turn(tx, session)? {
        Some(turn) => turn,
        None => channels::random_id()?,
    };
    let session = SessionId(session.to_owned());
    super::conversation::append(
        tx,
        &super::conversation::entry(tx, &session, &turn, content)?,
    )
}

pub(super) fn permission_card(
    tx: &Transaction,
    session: &Session,
    text: String,
    osc: bool,
) -> Result<()> {
    let Some(terminal) = &session.manager_terminal else {
        return hold_prompt(tx, &session.id, PromptKind::Permission, text, Vec::new());
    };
    let previous: Option<bool> = tx
        .query_row(
            "SELECT osc FROM manager_permission_cards WHERE session=? AND terminal=?",
            params![session.id.0, terminal.hc_terminal_id],
            |r| r.get(0),
        )
        .optional()?;
    let merged = previous == Some(true) || (osc && previous.is_some());
    tx.execute(
        "INSERT INTO manager_permission_cards(session,terminal,osc) VALUES(?1,?2,?3) ON CONFLICT(session) DO UPDATE SET terminal=?2,osc=?3,answered=0,launch=launch AND terminal=?2 AND ?4",
        params![
            session.id.0,
            terminal.hc_terminal_id,
            osc || previous == Some(true),
            merged
        ],
    )?;
    if merged {
        return Ok(());
    }
    prompt(tx, session, PromptKind::Permission, text, Vec::new(), false)
}

fn prompt(
    tx: &Transaction,
    session: &Session,
    prompt_kind: PromptKind,
    text: String,
    options: Vec<String>,
    send_text: bool,
) -> Result<()> {
    let action = if send_text {
        PromptAction::SendText
    } else {
        let Some(terminal) = &session.manager_terminal else {
            return hold_prompt(tx, &session.id, prompt_kind, text, options);
        };
        PromptAction::OpenTerminal {
            terminal: terminal.clone(),
        }
    };
    append_entry(
        tx,
        &session.id.0,
        ConversationContent::Prompt {
            prompt_kind,
            text,
            options,
            action,
        },
    )
}

fn subagent_result(step_id: String, head: String, duration_ms: Option<u64>) -> ConversationContent {
    ConversationContent::SubagentResult {
        step_id,
        duration_ms,
        head,
        truncated: false,
        tail: None,
        omitted_bytes: 0,
    }
}

fn forget_codex_agents(tx: &Transaction, session: &str) -> Result<()> {
    tx.execute("DELETE FROM codex_agent_paths WHERE session=?", [session])?;
    tx.execute(
        "DELETE FROM transcript_tools WHERE session=? AND codex_owner IS NOT NULL",
        [session],
    )?;
    Ok(())
}

fn codex_owner(tx: &Transaction, t: &Transcript) -> Result<String> {
    Ok(registered_codex_id(tx, &t.session, &t.path)?.unwrap_or_else(|| t.path.clone()))
}

fn remember_agent_path(
    tx: &Transaction,
    session: &str,
    thread: Option<&str>,
    path: &str,
) -> Result<()> {
    if let Some(thread) = thread.filter(|s| !s.is_empty()) {
        tx.execute(
            "INSERT OR REPLACE INTO codex_agent_paths(session,thread_id,path) VALUES(?,?,?)",
            params![session, thread, path],
        )?;
    }
    Ok(())
}

fn step_of(tool: String, step: String) -> String {
    if step.is_empty() { tool } else { step }
}

struct ToolDetails {
    name: Option<String>,
    kind: Option<ToolKind>,
    target: Option<String>,
    started_at: Option<String>,
    failed: bool,
}

impl ToolDetails {
    fn from_row(row: &rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<Self> {
        let kind = row
            .get::<_, Option<String>>(offset + 1)?
            .map(|kind| serde_json::from_value(Value::String(kind)))
            .transpose()
            .map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(
                    offset + 1,
                    rusqlite::types::Type::Text,
                    Box::new(err),
                )
            })?;
        Ok(Self {
            name: row.get(offset)?,
            kind,
            target: row.get(offset + 2)?,
            started_at: row.get(offset + 3)?,
            failed: row.get(offset + 4)?,
        })
    }

    fn command(
        self,
        step_id: String,
        command: String,
        output: &str,
        state: CommandState,
    ) -> ConversationContent {
        let kept = crate::transcript::command_output(output);
        ConversationContent::Command {
            step_id,
            command,
            tool_name: self.name,
            tool_kind: self.kind,
            target: self.target,
            started_at: self.started_at,
            finished_at: None,
            head: kept.head,
            truncated: kept.tail.is_some(),
            tail: kept.tail,
            omitted_bytes: kept.omitted_bytes,
            running: matches!(state, CommandState::Running),
            failed: self.failed
                || matches!(
                    state,
                    CommandState::Finished(
                        ToolOutcome::Failed | ToolOutcome::Rejected | ToolOutcome::NotExecuted
                    )
                ),
            interrupted: !self.failed
                && matches!(state, CommandState::Finished(ToolOutcome::Interrupted)),
            not_executed: matches!(state, CommandState::Finished(ToolOutcome::NotExecuted)),
            background: matches!(state, CommandState::Background),
        }
    }
}

enum CommandState {
    Running,
    Finished(ToolOutcome),
    Background,
}

fn append_in(
    tx: &Transaction,
    session: &str,
    turn: &str,
    content: ConversationContent,
) -> Result<()> {
    let id = SessionId(session.to_owned());
    let mut entry = super::conversation::entry(tx, &id, turn, content)?;
    if matches!(entry.content, ConversationContent::Manager { .. }) {
        entry.reply_duration_ms = tx.query_row(
            "SELECT CAST(max(0,round((unixepoch(?2,'subsec')-unixepoch(json_extract(value,'$.replyStartedAt'),'subsec'))*1000)) AS INTEGER)
             FROM runtime_entities WHERE kind='session' AND id=?1 AND json_extract(value,'$.conversationState.kind')='replying'",
            params![session, entry.created_at], |row| row.get::<_, Option<u64>>(0),
        ).optional()?.flatten();
    }
    if let ConversationContent::Command {
        running: false,
        finished_at,
        ..
    } = &mut entry.content
    {
        *finished_at = Some(entry.created_at.clone());
    }
    super::conversation::append(tx, &entry)
}

fn forget_claude_finished(tx: &Transaction, session: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM transcript_tools WHERE session=? AND kind='finished'",
        [session],
    )?;
    Ok(())
}

fn forget_finished(tx: &Transaction, session: &str) -> Result<()> {
    let rows: Vec<(i64, String, Option<String>)> = tx
        .prepare(
            "SELECT rowid,kind,result FROM transcript_tools
             WHERE session=? AND (kind IN ('finished','rejected','event_completed')
               OR (kind='subagent_result' AND target IS NULL))",
        )?
        .query_map([session], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (rowid, kind, result) in rows {
        let keep = kind == "finished"
            && result.as_deref().is_some_and(|result| {
                result.starts_with("Script running") || command_process_id(result).is_some()
            });
        if !keep {
            if kind == "finished" {
                tx.execute(
                    "INSERT OR IGNORE INTO transcript_stale_runs(session,tool,turn,command,codex_turn)
                     SELECT f.session,f.tool,f.turn,f.command,f.codex_turn FROM transcript_tools f
                     WHERE f.rowid=? AND EXISTS(
                         SELECT 1 FROM transcript_tools r WHERE r.session=f.session AND r.command=f.command
                           AND r.codex_turn<>f.codex_turn AND (r.kind IN ('command','interrupted')
                             OR (r.kind='finished' AND r.result LIKE 'Script running%'))
                         UNION ALL SELECT 1 FROM transcript_stale_runs s WHERE s.session=f.session
                           AND s.command=f.command AND s.codex_turn<>f.codex_turn AND s.turnless_event_only=0)",
                    [rowid],
                )?;
                remember_for_turnless_event(tx, rowid)?;
            }
            tx.execute("DELETE FROM transcript_tools WHERE rowid=?", [rowid])?;
        }
    }
    Ok(())
}

fn remember_for_turnless_event(tx: &Transaction, rowid: i64) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO transcript_stale_runs(session,tool,turn,command,codex_turn,turnless_event_only)
         SELECT t.session,t.tool,t.turn,t.command,t.codex_turn,1 FROM transcript_tools t
         JOIN manager_clis m ON m.session=t.session AND m.cli='codex'
         WHERE t.rowid=? AND t.dropped_competition=0",
        [rowid],
    )?;
    Ok(())
}

#[derive(Clone, Copy)]
struct CommandGroup<'a> {
    session: &'a str,
    command: &'a str,
    codex_turn: &'a str,
}

fn forget_stale_command_rows(tx: &Transaction, group: CommandGroup<'_>) -> Result<()> {
    let mut statement = tx.prepare(
        "SELECT rowid,result FROM transcript_tools
         WHERE session=? AND command=? AND codex_turn=? AND kind='interrupted'",
    )?;
    let rows = statement
        .query_map(
            params![group.session, group.command, group.codex_turn],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let keep_for_numbered_event = has_no_pid_running_runs(tx, group)?;
    for (rowid, result) in rows {
        if result.as_deref().and_then(command_process_id).is_none() {
            if keep_for_numbered_event {
                tx.execute(
                    "INSERT OR REPLACE INTO transcript_stale_runs(session,tool,turn,command,codex_turn)
                     SELECT session,tool,turn,command,codex_turn FROM transcript_tools WHERE rowid=?",
                    [rowid],
                )?;
            } else {
                remember_for_turnless_event(tx, rowid)?;
            }
            tx.execute("DELETE FROM transcript_tools WHERE rowid=?", [rowid])?;
        }
    }
    Ok(())
}

fn mark_running_background(tx: &Transaction, session: &str, turn: Option<&str>) -> Result<()> {
    tx.execute(
        "UPDATE transcript_tools
         SET background=1
         WHERE session=?1
           AND kind='finished'
           AND result LIKE 'Script running%'
           AND (?2 IS NULL OR turn=?2)",
        params![session, turn],
    )?;
    Ok(())
}

fn mark_hook_running_background(tx: &Transaction, session: &str) -> Result<()> {
    tx.execute(
        "UPDATE transcript_tools SET hook_background=1 WHERE session=? AND kind='finished' AND result LIKE 'Script running%'",
        [session],
    )?;
    Ok(())
}

fn forget_non_exec_interrupted(tx: &Transaction, session: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM transcript_tools WHERE session=? AND kind='interrupted' AND exec_command=0",
        [session],
    )?;
    Ok(())
}

fn interrupt_turn(
    tx: &Transaction,
    session: &str,
    scope: InterruptScope,
    source: InterruptSource,
) -> Result<()> {
    interrupt_finished(tx, session, scope, source)?;
    interrupt_commands(tx, session)
}

fn interrupt_finished(
    tx: &Transaction,
    session: &str,
    scope: InterruptScope,
    source: InterruptSource,
) -> Result<()> {
    let turn = current_turn(tx, session)?;
    let row_of = |row: &rusqlite::Row<'_>| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            ToolDetails::from_row(row, 5)?,
        ))
    };
    let finished: Vec<_> = match scope {
        InterruptScope::PendingAndRunning => tx
            .prepare(
                "UPDATE transcript_tools
                 SET kind='interrupted',interrupted_at_ms=?3
                 WHERE session=?1
                   AND kind='finished'
                   AND background=0
                   AND (?4=0 OR hook_background=0)
                   AND result LIKE 'Script running%'
                   AND (?2 IS NULL OR turn=?2)
                 RETURNING tool,turn,command,step,result,tool_name,tool_kind,target,started_at,result_failed",
            )?
            .query_map(
                params![
                    session,
                    turn,
                    unix_ms(),
                    matches!(source, InterruptSource::Hook)
                ],
                row_of,
            )?
            .collect::<rusqlite::Result<_>>()?,
        InterruptScope::IncludeFinished => tx
            .prepare(
                "DELETE FROM transcript_tools
                 WHERE session=?1
                   AND (kind='rejected' OR (kind='finished' AND result_failed=0))
                   AND background=0
                   AND (?2 IS NULL OR turn=?2)
                 RETURNING tool,turn,command,step,result,tool_name,tool_kind,target,started_at,0 AS result_failed",
            )?
            .query_map(params![session, turn], row_of)?
            .collect::<rusqlite::Result<_>>()?,
    };
    for (tool, turn, command, step, output, details) in finished {
        append_in(
            tx,
            session,
            &turn,
            details.command(
                step_of(tool, step),
                command,
                &output,
                CommandState::Finished(ToolOutcome::Interrupted),
            ),
        )?;
    }
    Ok(())
}

fn emit_interrupted_command(
    tx: &Transaction,
    group: CommandGroup<'_>,
    turn: &str,
    content: ConversationContent,
    dropped_competition: bool,
) -> Result<()> {
    if dropped_competition {
        adjust_dropped_completions(tx, group, 1)?;
    }
    append_in(tx, group.session, turn, content)
}

fn interrupt_commands(tx: &Transaction, session: &str) -> Result<()> {
    let pending: Vec<(String, String, String, String, bool, String, ToolDetails)> = tx
        .prepare("SELECT tool,turn,command,step,dropped_competition,codex_turn,tool_name,tool_kind,target,started_at,result_failed FROM transcript_tools WHERE session=? AND kind IN ('command','awaiting_call_output') AND background=0 ORDER BY rowid")?
        .query_map([session], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                ToolDetails::from_row(row, 6)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    tx.execute(
        "UPDATE transcript_tools SET kind=CASE kind WHEN 'awaiting_call_output' THEN 'event_completed' ELSE 'interrupted' END,
                dropped_competition=0,interrupted_at_ms=?2 WHERE session=?1 AND kind IN ('command','awaiting_call_output') AND background=0",
        params![session, unix_ms()],
    )?;
    for (tool, turn, command, step, dropped_competition, codex_turn, details) in pending {
        emit_interrupted_command(
            tx,
            CommandGroup {
                session,
                command: &command,
                codex_turn: &codex_turn,
            },
            &turn,
            details.command(
                step_of(tool, step),
                command.clone(),
                "",
                CommandState::Finished(ToolOutcome::Interrupted),
            ),
            dropped_competition,
        )?;
    }
    Ok(())
}

fn record_point(
    tx: &Transaction,
    transcript: &Transcript,
    entry: &str,
    task_turn: Option<&str>,
    record: Option<&Value>,
) -> Result<()> {
    let claude = record.filter(|_| transcript.cli == Cli::Claude);
    tx.execute(
        "INSERT OR REPLACE INTO conversation_rewind_points(
            session,entry_id,cli,cli_session_id,transcript_path,codex_turn_id,claude_prev_uuid,claude_user_uuid)
         SELECT session,?3,cli,cli_session_id,path,?4,?5,?6 FROM transcript_cursors
         WHERE session=?1 AND path=?2",
        params![transcript.session, transcript.path, entry, task_turn,
            claude.and_then(|r| r["parentUuid"].as_str()), claude.and_then(|r| r["uuid"].as_str())],
    )?;
    Ok(())
}

fn append_item(
    tx: &Transaction,
    transcript: &Transcript,
    key: &str,
    item: Item,
    task_turn: Option<&str>,
    record: Option<&Value>,
) -> Result<()> {
    let session = transcript.session.as_str();
    if !matches!(
        item,
        Item::Unknown(_)
            | Item::Interrupted(_)
            | Item::ToolResult { .. }
            | Item::NextToolResult { .. }
            | Item::SubagentActivity { .. }
            | Item::SubagentReport { .. }
            | Item::CommandResult { .. }
    ) {
        forget_finished(tx, session)?;
    }
    let mut turn = match current_turn(tx, session)? {
        Some(turn) => turn,
        None => {
            if matches!(item, Item::ToolUse { .. }) {
                tx.execute(
                    "INSERT INTO transcript_turns(session,turn) VALUES(?,?)",
                    params![session, key],
                )?;
            }
            key.to_owned()
        }
    };
    let content = match item {
        Item::Unknown(_) => return Ok(()),
        Item::Interrupted(scope) => {
            super::queue::pause(tx, &SessionId(session.to_owned()))?;
            tx.execute("DELETE FROM transcript_tools WHERE session=? AND kind IN ('question','async_question')", [session])?;
            return interrupt_turn(tx, session, scope, InterruptSource::Transcript);
        }
        Item::User(text) => {
            if crate::transcript::source(&text) == Source::User {
                tx.execute(
                    "DELETE FROM transcript_tools WHERE session=? AND kind='async_question'",
                    [session],
                )?;
            }
            interrupt_commands(tx, session)?;
            forget_non_exec_interrupted(tx, session)?;
            let typed: Option<(String, String)> = tx
                .query_row(
                    "SELECT entry,turn FROM manager_input_markers WHERE session=? AND text=? ORDER BY rowid LIMIT 1",
                    params![session, text.trim()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let content = match typed {
                Some((entry, typed_turn)) => {
                    tx.execute(
                        "DELETE FROM manager_input_markers WHERE session=? AND entry=?",
                        params![session, entry],
                    )?;
                    super::conversation::flush_pending(tx, session, &entry)?;
                    record_point(tx, transcript, &entry, task_turn, record)?;
                    turn = typed_turn;
                    None
                }
                None => {
                    turn = key.to_owned();
                    Some(match crate::transcript::source(&text) {
                        Source::User => ConversationContent::User {
                            text,
                            quote: None,
                            attachments: vec![],
                        },
                        Source::HcNotice => ConversationContent::HcNotice { text },
                        Source::Forwarded => ConversationContent::Forwarded { text },
                    })
                }
            };
            tx.execute(
                "INSERT INTO transcript_turns(session,turn) VALUES(?,?) ON CONFLICT(session) DO UPDATE SET turn=excluded.turn",
                params![session, turn],
            )?;
            match content {
                Some(content @ ConversationContent::User { .. }) => {
                    let entry =
                        conversation::entry(tx, &SessionId(session.into()), &turn, content)?;
                    conversation::append(tx, &entry)?;
                    return record_point(tx, transcript, &entry.id, task_turn, record);
                }
                Some(content) => content,
                None => return Ok(()),
            }
        }
        Item::Manager(text) => {
            let (text, options) = crate::transcript::options(&text);
            ConversationContent::Manager { text, options }
        }
        Item::Question {
            text,
            options,
            send_text,
        } => {
            let stored: Session = store::get(tx, "session", session)?;
            return prompt(tx, &stored, PromptKind::Question, text, options, send_text);
        }
        Item::Compaction => ConversationContent::Divider {
            reason: Divider::Compaction,
        },
        Item::Progress { text, block } => ConversationContent::Progress {
            step_id: block.map_or_else(|| key.to_owned(), |n| format!("{key}/{n}")),
            text,
        },
        Item::Thought(text) => ConversationContent::Thought {
            step_id: key.to_owned(),
            text,
        },
        Item::Subagent { id, text, target } => {
            let owner = (transcript.cli == Cli::Codex)
                .then(|| codex_owner(tx, transcript))
                .transpose()?;
            let (target, text, thread) = if let Some(alias) = target {
                let path: Option<String> = tx
                    .query_row(
                        "SELECT path FROM codex_agent_paths WHERE session=? AND thread_id=?",
                        params![session, alias],
                        |r| r.get(0),
                    )
                    .optional()?;
                match path {
                    Some(path) => (Some(path.clone()), path, Some(alias)),
                    None => (Some(crate::transcript::agent_path(&alias)), text, None),
                }
            } else {
                (None, text, None)
            };
            tx.execute(
                "INSERT OR REPLACE INTO transcript_tools(session,tool,turn,command,kind,step,target,codex_owner,agent_thread_id)
                 VALUES(?,?,?,'','subagent',?,?,?,?)",
                params![session, id, turn, id, target, owner, thread],
            )?;
            ConversationContent::Subagent { step_id: id, text }
        }
        Item::SubagentActivity {
            interacted,
            path,
            thread_id,
            started_ms,
            completed_ms,
        } => {
            let owner = codex_owner(tx, transcript)?;
            remember_agent_path(tx, session, thread_id.as_deref(), &path)?;
            if interacted && tx.execute(
                "DELETE FROM transcript_tools WHERE rowid=(
                    SELECT rowid FROM transcript_tools WHERE session=?1 AND codex_owner=?2
                      AND kind='subagent' AND subagent_started_ms IS NULL AND subagent_completed_ms IS NULL
                      AND (target=?3 OR target='/root/'||?4) AND (?4 IS NULL OR agent_thread_id IS NULL OR agent_thread_id=?4)
                      ORDER BY rowid LIMIT 1)
                 AND EXISTS(SELECT 1 FROM transcript_tools WHERE session=?1 AND codex_owner=?2
                      AND kind='subagent' AND target=?3 AND (?4 IS NULL OR agent_thread_id IS NULL OR agent_thread_id=?4)
                      AND subagent_started_ms IS NOT NULL AND subagent_completed_ms IS NULL)",
                params![session,owner,path,thread_id],
            )? > 0 {
                return Ok(());
            }
            tx.execute(
                "UPDATE transcript_tools SET
                   target=?2,subagent_completed_ms=?4,agent_thread_id=coalesce(?5,agent_thread_id),
                   subagent_started_ms=coalesce(subagent_started_ms,?3),
                   subagent_duration_ms=CASE WHEN ?4>coalesce(subagent_started_ms,?3)
                     THEN ?4-coalesce(subagent_started_ms,?3) END
                 WHERE rowid=(SELECT rowid FROM transcript_tools WHERE session=?1 AND kind='subagent'
                   AND codex_owner=?6 AND (?5 IS NULL OR agent_thread_id IS NULL OR agent_thread_id=?5)
                   AND (target=?2 OR tool=?2 OR target='/root/'||?5) AND subagent_completed_ms IS NULL
                   AND (?4 IS NOT NULL OR subagent_started_ms IS NULL)
                   ORDER BY subagent_started_ms IS NULL,rowid LIMIT 1)",
                params![session, path, started_ms, completed_ms, thread_id, owner],
            )?;
            return Ok(());
        }
        Item::Awaiting { id, send_text } => {
            let kind = if send_text {
                "async_question"
            } else {
                "question"
            };
            tx.execute(
                "INSERT OR REPLACE INTO transcript_tools(session,tool,turn,command,kind) VALUES(?,?,?,'',?)",
                params![session, id, turn, kind],
            )?;
            return Ok(());
        }
        Item::SubagentReport { sender, text } => {
            let owner = codex_owner(tx, transcript)?;
            let Some((tool_turn, step_id, duration_ms)) = tx.query_row(
                "UPDATE transcript_tools SET kind='subagent_result',target=?2
                 WHERE rowid=(SELECT rowid FROM transcript_tools
                   WHERE session=?1 AND codex_owner=?3 AND kind IN ('subagent','subagent_result') AND (target=?2 OR tool=?2)
                   ORDER BY kind='subagent' DESC,subagent_completed_ms IS NULL,subagent_completed_ms,rowid LIMIT 1)
                 RETURNING turn,step,subagent_duration_ms",
                params![session, sender,owner],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_,String>(1)?, row.get(2)?)),
            ).optional()? else {
                return Ok(());
            };
            turn = tool_turn;
            tx.execute(
                "DELETE FROM transcript_tools WHERE session=? AND kind='subagent_result' AND target=? AND step<>? AND codex_owner=?",
                params![session,sender,step_id,owner])?;
            subagent_result(step_id, text, duration_ms)
        }
        Item::CommandResult {
            command,
            output,
            process_id,
            codex_turn,
            outcome,
        } => {
            let group = CommandGroup {
                session,
                command: &command,
                codex_turn: codex_turn.as_deref().unwrap_or_default(),
            };
            return append_command_result(tx, group, &output, process_id.as_deref(), outcome);
        }
        Item::ToolUse {
            id,
            command,
            codex_turn,
            exec_command,
            tool_name,
            tool_kind,
            target,
        } => {
            let codex_turn = task_turn.or(codex_turn.as_deref());
            if let Some(origin) = codex_turn {
                tx.execute(
                    "INSERT INTO codex_command_origins(session,codex_turn,command,turn,from_task)
                     VALUES(?,?,?,?,?) ON CONFLICT(session,codex_turn,command,turn)
                     DO UPDATE SET from_task=max(from_task,excluded.from_task)",
                    params![session, origin, command, turn, task_turn.is_some()],
                )?;
            }
            let codex_turn = codex_turn.unwrap_or_default();
            forget_stale_command_rows(
                tx,
                CommandGroup {
                    session,
                    command: &command,
                    codex_turn,
                },
            )?;
            let Some(details) = tx.query_row(
                "INSERT INTO transcript_tools(session,tool,turn,command,codex_turn,exec_command,tool_name,tool_kind,target,started_at)
                 VALUES(?,?,?,?,?,?,?,?,?,strftime('%Y-%m-%dT%H:%M:%fZ','now'))
                 ON CONFLICT(session,tool) DO NOTHING RETURNING tool_name,tool_kind,target,started_at,result_failed",
                params![session, id, turn, command, codex_turn, exec_command, tool_name, json!(tool_kind).as_str(), target],
                |row| ToolDetails::from_row(row, 0),
            ).optional()? else { return Ok(()); };
            details.command(id, command, "", CommandState::Running)
        }
        Item::Background { task } => {
            let Some((row, tool, step, command, details)) = tx
                .query_row(
                    "SELECT rowid,tool,step,command,tool_name,tool_kind,target,started_at,result_failed FROM transcript_tools WHERE session=? AND turn=? AND background=0 AND kind<>'finished' ORDER BY rowid LIMIT 1",
                    params![session, turn],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, ToolDetails::from_row(row, 4)?)),
                )
                .optional()?
            else {
                return Ok(());
            };
            let step_id = step_of(tool, step);
            if tx.execute(
                "UPDATE OR IGNORE transcript_tools SET tool=?,step=?,background=1 WHERE rowid=?",
                params![task, step_id, row],
            )? == 0
            {
                return Ok(());
            }
            details.command(step_id, command, "", CommandState::Background)
        }
        Item::NextToolResult { output, outcome } => {
            let pending: Option<String> = tx
                .query_row(
                    "SELECT tool FROM transcript_tools WHERE session=? AND turn=? AND background=0 AND kind<>'finished' ORDER BY rowid LIMIT 1",
                    params![session, turn],
                    |row| row.get(0),
                )
                .optional()?;
            return match pending {
                Some(id) => {
                    let kind: String = tx.query_row(
                        "SELECT kind FROM transcript_tools WHERE session=? AND tool=?",
                        params![session, id],
                        |row| row.get(0),
                    )?;
                    if kind == "subagent"
                        && let Some(child) = agy_subagent_session(&output)
                    {
                        tx.execute(
                            "INSERT INTO manager_subagents(session,cli_session,confirmed) VALUES(?,?,1)
                             ON CONFLICT(session,cli_session) DO UPDATE SET confirmed=1",
                            params![session,child],
                        )?;
                        tx.execute(
                            "UPDATE transcript_tools SET tool=?,background=1 WHERE session=? AND tool=?",
                            params![child, session, id],
                        )?;
                        Ok(())
                    } else {
                        append_item(
                            tx,
                            transcript,
                            key,
                            Item::ToolResult {
                                id,
                                output,
                                outcome,
                            },
                            None,
                            None,
                        )
                    }
                }
                None => {
                    eprintln!(
                        "drop a tool result in {session}: no call in this turn is waiting for it"
                    );
                    Ok(())
                }
            };
        }
        Item::ToolResult {
            id,
            output,
            outcome,
        } => {
            if outcome == ToolOutcome::Completed {
                let kind = tx
                    .query_row(
                        "SELECT kind FROM transcript_tools WHERE session=? AND tool=?",
                        params![session, id],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?;
                if kind.as_deref() == Some("async_question") {
                    return Ok(());
                }
                if matches!(transcript.cli, Cli::Codex)
                    && matches!(kind.as_deref(), Some("subagent" | "subagent_result"))
                {
                    if output.trim().is_empty() {
                        return Ok(());
                    }
                    if let Ok(ack) = serde_json::from_str::<Value>(&output) {
                        let task = ack["task_name"].as_str().filter(|s| !s.is_empty());
                        let thread = ack["agent_id"].as_str().filter(|s| !s.is_empty());
                        if task.is_some() || thread.is_some() {
                            let path: Option<String> = tx.query_row(
                                "UPDATE transcript_tools SET target=coalesce(?,target),agent_thread_id=coalesce(?,agent_thread_id)
                                 WHERE session=? AND tool=? AND codex_owner=? RETURNING target",
                                params![task.map(crate::transcript::agent_path),thread, session, id, codex_owner(tx,transcript)?],
                                |row| row.get(0),
                            ).optional()?.flatten();
                            if let Some(path) = path {
                                remember_agent_path(tx, session, thread, &path)?;
                            }
                            return Ok(());
                        }
                    }
                }
            }
            let interrupted_output = if crate::transcript::codex_aborted_output(&output) {
                ""
            } else {
                &output
            };
            let interrupted = tx.query_row(
                "SELECT exec_command,turn,command,step,tool_name,tool_kind,target,started_at,result_failed FROM transcript_tools WHERE session=? AND tool=? AND kind='interrupted'",
                params![session, id],
                |row| Ok((row.get::<_,bool>(0)?, row.get::<_,String>(1)?, row.get::<_,String>(2)?, row.get::<_,String>(3)?, ToolDetails::from_row(row, 4)?)),
            ).optional()?;
            if let Some((exec_command, turn, command, step, mut details)) = interrupted
                && outcome != ToolOutcome::NotExecuted
            {
                let failed = outcome == ToolOutcome::Failed
                    || (outcome == ToolOutcome::Rejected && transcript.cli != Cli::Claude);
                let new_failure = failed && !details.failed;
                details.failed |= new_failure;
                if exec_command {
                    tx.execute(
                        "UPDATE transcript_tools SET result=?,result_failed=? WHERE session=? AND tool=?",
                        params![output, details.failed, session, id],
                    )?;
                } else {
                    tx.execute(
                        "DELETE FROM transcript_tools WHERE session=? AND tool=?",
                        params![session, id],
                    )?;
                }
                if new_failure
                    || (outcome == ToolOutcome::Interrupted && !interrupted_output.is_empty())
                {
                    append_in(
                        tx,
                        session,
                        &turn,
                        details.command(
                            step_of(id, step),
                            command,
                            interrupted_output,
                            CommandState::Finished(outcome),
                        ),
                    )?;
                }
                return Ok(());
            }
            let Some((tool_turn, command, kind, step, dropped_competition, codex_turn, exec_command, details)) =
                tx.query_row(
                    "DELETE FROM transcript_tools WHERE session=? AND tool=? RETURNING turn,command,kind,step,dropped_competition,codex_turn,exec_command,tool_name,tool_kind,target,started_at,result_failed",
                    params![session, id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, bool>(4)?,
                            row.get::<_, String>(5)?,
                            row.get::<_, bool>(6)?,
                            ToolDetails::from_row(row, 7)?,
                        ))
                    },
                )
                .optional()?
            else {
                return Ok(());
            };
            turn = tool_turn;
            match kind.as_str() {
                "event_completed"
                    if !details.failed
                        && matches!(outcome, ToolOutcome::Failed | ToolOutcome::Rejected) =>
                {
                    details.command(
                        step_of(id, step),
                        command,
                        &output,
                        CommandState::Finished(outcome),
                    )
                }
                "event_completed" => return Ok(()),
                "awaiting_call_output" => {
                    let output = match outcome {
                        ToolOutcome::NotExecuted => "",
                        ToolOutcome::Interrupted => interrupted_output,
                        _ => output.as_str(),
                    };
                    details.command(
                        step_of(id, step),
                        command,
                        output,
                        CommandState::Finished(outcome),
                    )
                }
                "question" | "async_question" => return Ok(()),
                "subagent" | "subagent_result" => {
                    tx.execute(
                        "INSERT OR REPLACE INTO transcript_tools(session,tool,turn,command,kind,step,result)
                         VALUES(?,?,?,'','subagent_result',?,?)",
                        params![session, id, turn, step, output],
                    )?;
                    subagent_result(step, output, None)
                }
                _ => {
                    let step_id = step_of(id.clone(), step);
                    let kind = match outcome {
                        ToolOutcome::NotExecuted => {
                            return append_in(
                                tx,
                                session,
                                &turn,
                                details.command(
                                    step_id,
                                    command,
                                    "",
                                    CommandState::Finished(outcome),
                                ),
                            );
                        }
                        ToolOutcome::Interrupted => {
                            if exec_command {
                                tx.execute(
                                    "INSERT INTO transcript_tools(session,tool,turn,command,kind,step,dropped_competition,codex_turn,exec_command,interrupted_at_ms,tool_name,tool_kind,target,started_at) VALUES(?,?,?,?,'interrupted',?,0,?,?,?,?,?,?,?)",
                                    params![
                                        session,
                                        id,
                                        turn,
                                        command,
                                        step_id,
                                        codex_turn,
                                        exec_command,
                                        unix_ms(), details.name, json!(details.kind).as_str(), details.target, details.started_at
                                    ],
                                )?;
                            }
                            return emit_interrupted_command(
                                tx,
                                CommandGroup {
                                    session,
                                    command: &command,
                                    codex_turn: &codex_turn,
                                },
                                &turn,
                                details.command(
                                    step_id,
                                    command.clone(),
                                    interrupted_output,
                                    CommandState::Finished(outcome),
                                ),
                                dropped_competition,
                            );
                        }
                        ToolOutcome::Rejected => "rejected",
                        ToolOutcome::Completed | ToolOutcome::Failed => "finished",
                    };
                    let is_running = output.starts_with("Script running");
                    let group = CommandGroup {
                        session,
                        command: &command,
                        codex_turn: &codex_turn,
                    };
                    let no_pid_in_cohort = command_process_id(&output).is_none()
                        && has_no_pid_running_runs(tx, group)?;
                    if no_pid_in_cohort && dropped_competition {
                        adjust_dropped_completions(tx, group, 1)?;
                    }
                    if no_pid_in_cohort && !is_running {
                        tx.execute(
                            "INSERT OR REPLACE INTO transcript_stale_runs(session,tool,turn,command,codex_turn) VALUES(?,?,?,?,?)",
                            params![session, id, turn, command, codex_turn],
                        )?;
                    } else {
                        tx.execute(
                            "INSERT INTO transcript_tools(session,tool,turn,command,kind,step,result,dropped_competition,codex_turn,exec_command,tool_name,tool_kind,target,started_at,result_failed) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                            params![session, id, turn, command, kind, step_id, output, dropped_competition, codex_turn, exec_command, details.name, json!(details.kind).as_str(), details.target, details.started_at, details.failed || matches!(outcome, ToolOutcome::Failed | ToolOutcome::Rejected)],
                        )?;
                    }
                    details.command(
                        step_id,
                        command,
                        &output,
                        if is_running && outcome == ToolOutcome::Completed {
                            CommandState::Background
                        } else {
                            CommandState::Finished(outcome)
                        },
                    )
                }
            }
        }
    };
    append_in(tx, session, &turn, content)
}

fn agy_subagent_session(output: &str) -> Option<String> {
    if !output.contains("Created the following subagent:") {
        return None;
    }
    let value = output.split_once("\"conversationId\"")?.1;
    let value = value.split_once(':')?.1.trim().strip_prefix('\"')?;
    Some(value.split('\"').next()?.to_owned())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnresolvedSource {
    Tools,
    StaleRuns,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProcessIdFilter {
    Any,
    WithoutProcessId,
}

impl ProcessIdFilter {
    fn from_event(event_has_process_id: bool) -> Self {
        if event_has_process_id {
            Self::WithoutProcessId
        } else {
            Self::Any
        }
    }

    fn allows(self, result: Option<&str>) -> bool {
        match self {
            Self::Any => true,
            Self::WithoutProcessId => result.and_then(command_process_id).is_none(),
        }
    }
}

struct UnresolvedRun {
    tool: String,
    turn: String,
    has_process_id: bool,
    is_running: bool,
    source: UnresolvedSource,
}

enum Competition {
    None,
    Cohort(Vec<UnresolvedRun>),
    AdjacentForeground(Vec<UnresolvedRun>),
}

fn unresolved_command_runs(
    tx: &Transaction,
    group: CommandGroup<'_>,
    filter: ProcessIdFilter,
) -> Result<Vec<UnresolvedRun>> {
    let mut rows: Vec<UnresolvedRun> = tx
        .prepare(
            "SELECT tool,turn,kind,result FROM transcript_tools
             WHERE session=? AND command=? AND codex_turn=?
               AND kind IN ('finished','interrupted')",
        )?
        .query_map(
            params![group.session, group.command, group.codex_turn],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|(tool, turn, kind, result)| {
            let output = result.as_deref();
            let is_running = output.is_some_and(|text| text.starts_with("Script running"));
            if kind != "interrupted" && !is_running {
                return None;
            }
            if !filter.allows(output) {
                return None;
            }
            Some(UnresolvedRun {
                tool,
                turn,
                has_process_id: output.and_then(command_process_id).is_some(),
                is_running,
                source: UnresolvedSource::Tools,
            })
        })
        .collect();
    let stale: Vec<UnresolvedRun> = tx
        .prepare(
            "SELECT tool,turn FROM transcript_stale_runs
             WHERE session=? AND command=? AND codex_turn=? AND turnless_event_only=0",
        )?
        .query_map(
            params![group.session, group.command, group.codex_turn],
            |row| {
                Ok(UnresolvedRun {
                    tool: row.get(0)?,
                    turn: row.get(1)?,
                    has_process_id: false,
                    is_running: true,
                    source: UnresolvedSource::StaleRuns,
                })
            },
        )?
        .collect::<rusqlite::Result<_>>()?;
    rows.extend(stale);
    Ok(rows)
}

fn has_no_pid_running_runs(tx: &Transaction, group: CommandGroup<'_>) -> Result<bool> {
    Ok(
        unresolved_command_runs(tx, group, ProcessIdFilter::WithoutProcessId)?
            .iter()
            .any(|row| row.is_running),
    )
}

fn row_dropped_competition(tx: &Transaction, session: &str, tool: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT dropped_competition FROM transcript_tools WHERE session=? AND tool=?",
        params![session, tool],
        |row| row.get(0),
    )?)
}

fn adjust_dropped_completions(
    tx: &Transaction,
    group: CommandGroup<'_>,
    delta: i64,
) -> Result<i64> {
    Ok(tx.query_row(
        "INSERT INTO transcript_dropped_completions(session,command,codex_turn,count) VALUES(?,?,?,?)
         ON CONFLICT(session,command,codex_turn) DO UPDATE SET count=count+excluded.count
         RETURNING count",
        params![group.session, group.command, group.codex_turn, delta],
        |row| row.get(0),
    )?)
}

fn clear_dropped_completions(tx: &Transaction, group: CommandGroup<'_>) -> Result<()> {
    tx.execute(
        "DELETE FROM transcript_dropped_completions WHERE session=? AND command=? AND codex_turn=?",
        params![group.session, group.command, group.codex_turn],
    )?;
    Ok(())
}

fn credit_running_cohort(
    tx: &Transaction,
    group: CommandGroup<'_>,
    cohort: &[UnresolvedRun],
) -> Result<()> {
    if !cohort.iter().any(|row| row.is_running) || cohort.iter().any(|row| row.has_process_id) {
        return Ok(());
    }
    let dropped = adjust_dropped_completions(tx, group, 1)?;
    if dropped >= cohort.len() as i64 {
        for row in cohort {
            let table = match row.source {
                UnresolvedSource::Tools => "transcript_tools",
                UnresolvedSource::StaleRuns => "transcript_stale_runs",
            };
            tx.execute(
                &format!("DELETE FROM {table} WHERE session=? AND tool=?"),
                params![group.session, row.tool],
            )?;
        }
        clear_dropped_completions(tx, group)?;
    }
    Ok(())
}

fn consume_orphaned_stale_runs(
    tx: &Transaction,
    group: CommandGroup<'_>,
    filter: ProcessIdFilter,
) -> Result<()> {
    let unresolved = unresolved_command_runs(tx, group, filter)?;
    if !unresolved.is_empty()
        && unresolved
            .iter()
            .all(|row| row.source != UnresolvedSource::Tools)
    {
        credit_running_cohort(tx, group, &unresolved)?;
    }
    Ok(())
}

fn classify_unmatched_competition(
    tx: &Transaction,
    group: CommandGroup<'_>,
    pending_tool: &str,
    pending_turn: &str,
    filter: ProcessIdFilter,
) -> Result<Competition> {
    let unresolved = unresolved_command_runs(tx, group, filter)?;
    let pending_in_cohort = unresolved
        .iter()
        .any(|row| row.source == UnresolvedSource::Tools && row.tool == pending_tool);
    if pending_in_cohort {
        return Ok(if unresolved.len() > 1 {
            Competition::Cohort(unresolved)
        } else {
            Competition::None
        });
    }
    for row in &unresolved {
        if turns_are_adjacent(tx, group.session, &row.turn, pending_turn)? {
            return Ok(Competition::AdjacentForeground(unresolved));
        }
    }
    Ok(Competition::None)
}

fn event_command_turns(
    tx: &Transaction,
    event: CommandGroup<'_>,
    process_id: Option<&str>,
) -> Result<BTreeSet<String>> {
    let mut statement = tx.prepare(
        "WITH origin AS (
             SELECT turn FROM codex_command_origins WHERE session=?1 AND command=?2 AND codex_turn=?3
         ), runs AS (
             SELECT turn,codex_turn,result FROM transcript_tools WHERE session=?1 AND command=?2
                 AND kind IN ('command','finished','interrupted')
             UNION ALL SELECT turn,codex_turn,NULL FROM transcript_stale_runs WHERE session=?1 AND command=?2
               AND turnless_event_only=0
         )
         SELECT codex_turn,result FROM runs
         WHERE ?3='' OR codex_turn=?3 OR (codex_turn='' AND turn IN origin)
            OR (NOT EXISTS(SELECT 1 FROM origin) AND NOT EXISTS(
                SELECT 1 FROM codex_command_origins o WHERE o.session=?1 AND o.command=?2
                    AND o.codex_turn=runs.codex_turn AND o.from_task=1))
         UNION ALL SELECT ?3,NULL FROM origin",
    )?;
    let mut rows = statement.query(params![event.session, event.command, event.codex_turn])?;
    let mut exact = BTreeSet::new();
    let mut possible = BTreeSet::new();
    while let Some(row) = rows.next()? {
        let turn: String = row.get(0)?;
        let result: Option<String> = row.get(1)?;
        match (process_id, result.as_deref().and_then(command_process_id)) {
            (Some(pid), Some(stored)) if pid == stored => {
                exact.insert(turn);
            }
            (Some(_), Some(_)) => {}
            _ => {
                possible.insert(turn);
            }
        }
    }
    Ok(if exact.is_empty() { possible } else { exact })
}

fn consume_turnless_candidate(tx: &Transaction, group: CommandGroup<'_>) -> Result<()> {
    tx.execute(
        "DELETE FROM transcript_stale_runs WHERE rowid=(
             SELECT min(rowid) FROM transcript_stale_runs
             WHERE session=? AND command=? AND codex_turn=? AND turnless_event_only=1)",
        params![group.session, group.command, group.codex_turn],
    )?;
    Ok(())
}

fn competes_with_turnless_candidate(
    tx: &Transaction,
    session: &str,
    tool: &str,
    turn: &str,
) -> Result<bool> {
    let mut statement = tx.prepare(
        "SELECT DISTINCT s.turn, s.codex_turn<>t.codex_turn
                 OR t.kind='interrupted' OR coalesce(t.result LIKE 'Script running%',0)
         FROM transcript_stale_runs s JOIN transcript_tools t ON t.session=s.session AND t.command=s.command
         WHERE s.session=? AND t.tool=? AND s.turnless_event_only=1",
    )?;
    let mut rows = statement.query(params![session, tool])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, bool>(1)?
            || turns_are_adjacent(tx, session, row.get_ref(0)?.as_str()?, turn)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn append_command_result(
    tx: &Transaction,
    group: CommandGroup<'_>,
    output: &str,
    process_id: Option<&str>,
    outcome: ToolOutcome,
) -> Result<()> {
    let turnless_event = group.codex_turn.is_empty();
    let turns = event_command_turns(tx, group, process_id)?;
    if turnless_event && turns.is_empty() {
        tx.execute(
            "DELETE FROM transcript_stale_runs WHERE rowid=(
                 SELECT min(rowid) FROM transcript_stale_runs
                 WHERE session=? AND command=? AND turnless_event_only=1
                 HAVING min(turn)=max(turn) AND min(codex_turn)=max(codex_turn))",
            params![group.session, group.command],
        )?;
    }
    let Some(codex_turn) = turns.first().filter(|_| turns.len() == 1) else {
        return Ok(());
    };
    let same_event_turn = !turnless_event && group.codex_turn == codex_turn.as_str();
    let group = CommandGroup {
        codex_turn,
        ..group
    };
    let matched_process = process_id
        .map(|process_id| find_command_by_process(tx, group, process_id))
        .transpose()?
        .flatten();
    let matched_process_found = matched_process.is_some();
    let event_has_process_id = process_id.is_some();
    let filter = ProcessIdFilter::from_event(event_has_process_id);
    let pending = match matched_process {
        Some(pending) => Some(pending),
        None => find_pending_command(tx, group, event_has_process_id)?,
    };
    let Some((tool, turn, step, kind)) =
        pending.filter(|(_, _, _, kind)| kind != "event_completed")
    else {
        if !matched_process_found {
            if same_event_turn && !has_no_pid_running_runs(tx, group)? {
                consume_turnless_candidate(tx, group)?;
            } else {
                consume_orphaned_stale_runs(tx, group, filter)?;
            }
        }
        return Ok(());
    };
    if !matched_process_found {
        match classify_unmatched_competition(tx, group, &tool, &turn, filter)? {
            Competition::None => {}
            Competition::Cohort(cohort) => {
                credit_running_cohort(tx, group, &cohort)?;
                return Ok(());
            }
            Competition::AdjacentForeground(unresolved) => {
                if row_dropped_competition(tx, group.session, &tool)? {
                    credit_running_cohort(tx, group, &unresolved)?;
                } else {
                    tx.execute(
                        "UPDATE transcript_tools SET dropped_competition=1 WHERE session=? AND tool=?",
                        params![group.session, tool],
                    )?;
                }
                return Ok(());
            }
        }
    }
    if kind == "command" && has_ambiguous_retry(tx, group, &turn)? {
        return Ok(());
    }
    let suppress_output = turnless_event
        && !matched_process_found
        && competes_with_turnless_candidate(tx, group.session, &tool, &turn)?;
    let details = tx.query_row(
        "SELECT tool_name,tool_kind,target,started_at,result_failed FROM transcript_tools WHERE session=? AND tool=?",
        params![group.session, tool],
        |row| ToolDetails::from_row(row, 0),
    )?;
    let had_drop = row_dropped_competition(tx, group.session, &tool)?;
    if kind == "interrupted" {
        tx.execute(
            "DELETE FROM transcript_tools WHERE session=? AND tool=?",
            params![group.session, tool],
        )?;
    } else {
        let next = if suppress_output && kind == "command" {
            "awaiting_call_output"
        } else {
            "event_completed"
        };
        tx.execute(
            "UPDATE transcript_tools SET kind=?,result=?,result_failed=?,dropped_competition=0 WHERE session=? AND tool=?",
            params![next, output, details.failed || (!suppress_output && matches!(outcome, ToolOutcome::Failed | ToolOutcome::Rejected)), group.session, tool],
        )?;
    }
    if had_drop {
        let unresolved = unresolved_command_runs(tx, group, ProcessIdFilter::WithoutProcessId)?;
        credit_running_cohort(tx, group, &unresolved)?;
    }
    if suppress_output {
        return Ok(());
    }
    append_in(
        tx,
        group.session,
        &turn,
        details.command(
            step_of(tool, step),
            group.command.to_owned(),
            output,
            CommandState::Finished(outcome),
        ),
    )
}

fn has_ambiguous_retry(tx: &Transaction, group: CommandGroup<'_>, turn: &str) -> Result<bool> {
    let Some(interrupted_position) = tx
        .query_row(
            "SELECT position
             FROM conversation_entries
             WHERE session=? AND json_extract(entry,'$.content.kind')='command'
               AND json_extract(entry,'$.content.command')=?
               AND json_extract(entry,'$.content.interrupted')=1
               AND (?='' OR json_extract(entry,'$.turnId')=?)
             ORDER BY position DESC LIMIT 1",
            params![group.session, group.command, group.codex_turn, turn],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(false);
    };
    Ok(!tx.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM conversation_entries
             WHERE session=? AND position>?
               AND json_extract(entry,'$.content.kind')='command'
               AND coalesce(json_extract(entry,'$.content.running'),0)=0
         )",
        params![group.session, interrupted_position],
        |row| row.get(0),
    )?)
}

fn turns_are_adjacent(tx: &Transaction, session: &str, first: &str, second: &str) -> Result<bool> {
    let start_of = |turn: &str| -> Result<Option<i64>> {
        Ok(tx.query_row(
            "SELECT MIN(position) FROM conversation_entries
             WHERE session=? AND json_extract(entry,'$.turnId')=?",
            params![session, turn],
            |row| row.get(0),
        )?)
    };
    let (Some(first_start), Some(second_start)) = (start_of(first)?, start_of(second)?) else {
        return Ok(false);
    };
    let (low, high) = if first_start <= second_start {
        (first_start, second_start)
    } else {
        (second_start, first_start)
    };
    Ok(!tx.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM (
                 SELECT MIN(position) AS start_pos
                 FROM conversation_entries
                 WHERE session=? AND json_extract(entry,'$.turnId') NOT IN (?,?)
                 GROUP BY json_extract(entry,'$.turnId')
             )
             WHERE start_pos>? AND start_pos<?
         )",
        params![session, first, second, low, high],
        |row| row.get::<_, bool>(0),
    )?)
}

fn find_command_row<F>(
    tx: &Transaction,
    sql: &str,
    group: CommandGroup<'_>,
    matches: F,
) -> Result<Option<(String, String, String, String)>>
where
    F: Fn(Option<&str>) -> bool,
{
    let mut statement = tx.prepare(sql)?;
    let mut rows = statement.query(params![group.session, group.command, group.codex_turn])?;
    while let Some(row) = rows.next()? {
        let result: Option<String> = row.get(4)?;
        if matches(result.as_deref()) {
            return Ok(Some((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)));
        }
    }
    Ok(None)
}

fn find_pending_command(
    tx: &Transaction,
    group: CommandGroup<'_>,
    event_has_process_id: bool,
) -> Result<Option<(String, String, String, String)>> {
    let filter = ProcessIdFilter::from_event(event_has_process_id);
    find_command_row(
        tx,
        "SELECT tool,turn,step,kind,result FROM transcript_tools
         WHERE session=? AND command=? AND codex_turn=?
           AND kind IN ('command','finished','interrupted','event_completed')
         ORDER BY CASE
             WHEN kind='command' THEN 0
             WHEN kind='finished' AND result LIKE 'Script running%' THEN 1
             WHEN kind='finished' THEN 2
             WHEN kind='interrupted' THEN 3
             ELSE 4
         END, rowid DESC",
        group,
        |result| filter.allows(result),
    )
}

fn find_command_by_process(
    tx: &Transaction,
    group: CommandGroup<'_>,
    process_id: &str,
) -> Result<Option<(String, String, String, String)>> {
    find_command_row(
        tx,
        "SELECT tool,turn,step,kind,result FROM transcript_tools
         WHERE session=? AND command=? AND codex_turn=? AND kind IN ('finished','interrupted')
         ORDER BY rowid",
        group,
        |result| {
            result
                .and_then(command_process_id)
                .is_some_and(|value| value == process_id)
        },
    )
}

fn command_process_id(output: &str) -> Option<String> {
    let start = output.find('{')?;
    serde_json::Deserializer::from_str(&output[start..])
        .into_iter::<Value>()
        .next()?
        .ok()?
        .get("session_id")
        .and_then(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .or_else(|| value.as_i64().map(|value| value.to_string()))
        })
}

#[cfg(test)]
#[path = "transcript_input_proptest.rs"]
mod dirty_input;

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, crate::db::Store, Transcript) {
        fixture_for(Cli::Claude)
    }
    pub(super) fn fixture_for(cli: Cli) -> (tempfile::TempDir, crate::db::Store, Transcript) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::db::Store::open_test_in_memory().unwrap();
        let tx = store.db.transaction().unwrap();
        let t = seed_transcript(&tx, cli);
        tx.commit().unwrap();
        (dir, store, t)
    }
    pub(super) fn seed_transcript(tx: &Transaction<'_>, cli: Cli) -> Transcript {
        let session = session(json!({"machineId":"machine:a","hcTerminalId":"t1"}));
        let name = cli_name(&cli).unwrap();
        store::put(tx, "session", "session:s", &session).unwrap();
        tx.execute(
            "INSERT INTO doc_owners(kind,owner,short) VALUES('session','session:s','m1')",
            [],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO manager_clis(session,cli) VALUES('session:s',?)",
            [&name],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO transcript_cursors(session,path,cli) VALUES('session:s','p',?)",
            [&name],
        )
        .unwrap();
        Transcript {
            session: "session:s".into(),
            path: "p".into(),
            cli,
        }
    }
    pub(super) fn session(terminal: Value) -> Session {
        serde_json::from_value(json!({
            "id":"session:s","managerId":"manager:m","name":"n","phase":"executing","teamId":"team:t",
            "worktreeId":null,"managerShortId":"m1","managerTerminal":terminal,
            "conversationState":{"kind":"ready"},"managerState":{"kind":"closed"},
            "currentProfileId":null,"cliSessions":[]}))
        .unwrap()
    }
    pub(super) fn entries_with_turns(db: &Connection) -> Vec<(String, Value)> {
        db.prepare(
            "SELECT json_extract(entry,'$.turnId'), json_extract(entry,'$.content') FROM conversation_entries ORDER BY position",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
        .unwrap()
        .map(|row| {
            let (turn, content) = row.unwrap();
            (turn, serde_json::from_str::<Value>(&content).unwrap())
        })
        .collect()
    }
    pub(super) fn entries(db: &Connection) -> Vec<Value> {
        entries_with_turns(db)
            .into_iter()
            .map(|(_, content)| content)
            .collect()
    }
    fn result_entries(db: &Connection) -> Vec<Value> {
        entries(db)
            .into_iter()
            .filter(|content| content["running"] != true)
            .collect()
    }

    fn result_fields(db: &Connection) -> Vec<Value> {
        result_entries(db)
            .into_iter()
            .map(|mut result| {
                if result["kind"] == "command" {
                    assert!(
                        result["interrupted"] != true || result["failed"] != true,
                        "User interruption must set interrupted: true and clear failed: true. Clear rejected after Esc and ignore late Claude rejections for that step: {result}"
                    );
                    for key in ["toolName", "toolKind", "startedAt", "finishedAt"] {
                        assert!(result[key].is_string(), "{key}: {result}");
                    }
                    let fields = result.as_object_mut().unwrap();
                    for key in ["toolName", "toolKind", "target", "startedAt", "finishedAt"] {
                        fields.remove(key);
                    }
                }
                result
            })
            .collect()
    }
    pub(super) fn state(db: &Connection) -> Value {
        json!(store::get::<Session>(db, "session", "session:s").unwrap())["conversationState"]
            .clone()
    }
    fn line(text: &str) -> String {
        json!({"type":"assistant","uuid":text,"message":{"role":"assistant","content":text}})
            .to_string()
            + "\n"
    }
    fn texts(db: &Connection) -> Vec<String> {
        db.prepare("SELECT json_extract(entry,'$.content.text') FROM conversation_entries ORDER BY position")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }
    pub(super) fn feed(
        store: &mut crate::db::Store,
        t: &Transcript,
        bytes: &str,
        full: bool,
    ) -> (u64, Cursor) {
        let before = cursor(&store.db, t).unwrap();
        let consumed = super::store(&mut store.db, t, &before, bytes.as_bytes(), full).unwrap();
        (consumed.unwrap_or_default(), cursor(&store.db, t).unwrap())
    }

    #[test]
    fn rewind_points_follow_the_actual_transcript_and_delivered_marker() -> Result<()> {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction()?;
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"SessionStart","session_id":"thread","transcript_path":"p"}),
        )?;
        let entry = conversation::entry(
            &tx,
            &SessionId(t.session.clone()),
            "original",
            ConversationContent::User {
                text: "typed".into(),
                attachments: vec![],
                quote: None,
            },
        )?;
        tx.execute(
            "INSERT INTO pending_manager_inputs(session,entry) VALUES(?,?)",
            params![t.session, json!(entry).to_string()],
        )?;
        tx.execute(
            "INSERT INTO manager_input_markers(session,entry,turn,text) VALUES(?,?,?,?)",
            params![t.session, entry.id, entry.turn_id, "typed"],
        )?;
        tx.commit()?;
        feed(&mut store, &t, &task_started("before"), false);
        feed(&mut store, &t, &codex_user("typed"), false);
        feed(
            &mut store,
            &t,
            &(task_started("next") + &codex_user("from terminal")),
            false,
        );
        let points = store.db.prepare("SELECT entry_id,cli,cli_session_id,transcript_path,codex_turn_id FROM conversation_rewind_points ORDER BY rowid")?
            .query_map([],|r|Ok([r.get::<_,String>(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?]))?.collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(points.len(), 2);
        assert_eq!(
            points[0],
            [entry.id.as_str(), "codex", "thread", "p", "before"]
        );
        assert_eq!(&points[1][1..], ["codex", "thread", "p", "next"]);
        assert_eq!(texts(&store.db), ["typed", "from terminal"]);
        Ok(())
    }

    #[test]
    fn tool_start_survives_restart_and_failed_result_finishes_the_same_step() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::db::Store::open(dir.path()).unwrap();
        let tx = store.db.transaction().unwrap();
        let t = seed_transcript(&tx, Cli::Claude);
        tx.commit().unwrap();
        let tx = store.db.transaction().unwrap();
        let hooked = hook(&tx, "m1", &json!({"hook_event_name":"PreToolUse","transcript_path":"p","tool_name":"Read","tool_use_id":"r","target":"src/lib.rs"})).unwrap();
        let path = hooked.transcript.unwrap();
        tx.commit().unwrap();
        let user =
            json!({"type":"user","uuid":"u","message":{"role":"user","content":"Read source"}});
        let call = json!({"type":"assistant","uuid":"a","message":{"role":"assistant","content":[
            {"type":"tool_use","id":"r","name":"Read","input":{"file_path":"src/lib.rs"}}]}});
        feed(&mut store, &path, &jsonl(&[user, call.clone()]), false);
        let initial = entries_with_turns(&store.db);
        assert_eq!(initial.len(), 2);
        let (turn, start) = &initial[1];
        assert_eq!(turn, &initial[0].0);
        assert_eq!(start["stepId"], "r");
        assert_eq!(start["running"], true);
        assert_eq!(start["head"], "");
        assert_eq!(start["toolKind"], "read");
        assert_eq!(start["toolName"], "Read");
        assert_eq!(start["target"], "src/lib.rs");
        assert!(start["startedAt"].as_str().unwrap().ends_with('Z'));
        assert!(start["finishedAt"].is_null());
        drop(store);
        let mut store = crate::db::Store::open(dir.path()).unwrap();
        let result = json!({"type":"user","uuid":"b","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"r","content":"File not found","is_error":true}]}});
        let mut duplicate = call.clone();
        duplicate["uuid"] = json!("repeated-call");
        feed(&mut store, &t, &jsonl(&[call, duplicate, result]), false);
        let final_entries = entries_with_turns(&store.db);
        assert_eq!(final_entries.len(), 3);
        let (result_turn, result) = &final_entries[2];
        assert_eq!(result_turn, turn);
        for field in ["stepId", "toolName", "toolKind", "target", "startedAt"] {
            assert_eq!(result[field], start[field], "{field}");
        }
        assert_ne!(result["running"], true);
        assert_eq!(result["failed"], true);
        assert_eq!(result["head"], "File not found");
        assert!(result["finishedAt"].as_str().unwrap() >= start["startedAt"].as_str().unwrap());
    }

    #[test]
    fn codex_failure_survives_completion_events_in_either_order() {
        for event_first in [false, true] {
            let (_dir, mut store, t) = fixture_for(Cli::Codex);
            let error = codex_item(
                json!({"type":"custom_tool_call_output","call_id":"c","status":"failed","output":"command failed"}),
            );
            let event = codex_command_event_for("ls", None, "missing file");
            let results = if event_first {
                [event, error]
            } else {
                [error, event]
            };
            codex_turn(
                &mut store,
                &t,
                &[codex_user("Check"), codex_exec("c", "ls"), results.concat()],
            );
            let rows = entries(&store.db);
            let last = rows.last().unwrap();
            assert_eq!(last["stepId"], "c");
            assert_eq!(last["failed"], true);
            assert_eq!(
                last["head"],
                if event_first {
                    "command failed"
                } else {
                    "missing file"
                }
            );
            assert_eq!(last["startedAt"], rows[1]["startedAt"]);
            assert_ne!(last["running"], true);
        }
    }

    #[test]
    fn agy_first_tool_without_user_record_finishes_with_the_original_turn_and_target() {
        let (_dir, mut store, t) = fixture_for(Cli::Agy);
        let call = json!({"step_index":1,"type":"PLANNER_RESPONSE","tool_calls":[{"name":"run_command","args":{"CommandLine":"ls missing"}}]});
        let result =
            json!({"step_index":2,"type":"GENERIC","status":"ERROR","content":"not found"});
        feed(&mut store, &t, &jsonl(&[call, result]), false);
        let rows = entries_with_turns(&store.db);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, rows[1].0);
        let (start, end) = (&rows[0].1, &rows[1].1);
        assert_eq!(start["running"], true);
        assert_eq!(start["target"], "ls missing");
        assert_eq!(start["toolKind"], "command");
        assert_eq!(end["stepId"], start["stepId"]);
        assert_eq!(end["target"], start["target"]);
        assert_eq!(end["startedAt"], start["startedAt"]);
        assert_eq!(end["failed"], true);
        assert_eq!(end["head"], "not found");
    }

    #[test]
    fn leaves_a_half_line_for_the_next_read() {
        let (_dir, mut store, t) = fixture();
        let first = line("a");
        let (consumed, after) = feed(&mut store, &t, &format!("{first}{{\"type\":"), false);
        assert_eq!(
            (consumed, after.offset, after.skipping),
            (first.len() as u64, first.len() as u64, false)
        );
        assert_eq!(texts(&store.db), ["a"]);
    }

    #[test]
    fn skips_a_line_longer_than_the_limit_through_its_newline() {
        let (_dir, mut store, t) = fixture();
        let (consumed, after) = feed(&mut store, &t, "xxxx", true);
        assert_eq!((consumed, after.offset, after.skipping), (4, 4, true));
        let (consumed, after) = feed(&mut store, &t, "yyyy", true);
        assert_eq!((consumed, after.offset, after.skipping), (4, 8, true));
        let next = line("b");
        let (_, after) = feed(&mut store, &t, &format!("zz\n{next}{{\"ty"), false);
        assert_eq!(
            (after.offset, after.skipping),
            (8 + 3 + next.len() as u64, false)
        );
        assert_eq!(texts(&store.db), ["b"]);
    }

    #[test]
    fn keeps_a_long_line_that_follows_a_skipped_one() {
        let (_dir, mut store, t) = fixture();
        feed(&mut store, &t, "xxxx", true);
        let (consumed, after) = feed(&mut store, &t, "end\n{\"type\":\"assistant\"", true);
        assert_eq!((consumed, after.offset, after.skipping), (4, 8, false));
        assert!(texts(&store.db).is_empty());
    }

    #[test]
    fn appends_each_record_once() {
        let (_dir, mut store, t) = fixture();
        let record = line("same");
        feed(&mut store, &t, &record, false);
        store
            .db
            .execute("UPDATE transcript_cursors SET offset=0", [])
            .unwrap();
        feed(&mut store, &t, &record, false);
        assert_eq!(texts(&store.db), ["same"]);
    }

    #[test]
    fn unreadable_records_show_one_hint_and_a_run_switches_to_the_terminal() {
        let (_dir, mut store, t) = fixture();
        let bad = "{\"kind\":\"assistant\"}\n";
        feed(
            &mut store,
            &t,
            &format!("{bad}not json\n{}", line("a")),
            false,
        );
        assert_eq!(
            entries(&store.db),
            [
                json!({"kind":"unrecognized","message":"Unavailable entries: 2. View them in the terminal."}),
                json!({"kind":"manager","text":"a","options":[]}),
            ]
        );
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
        let skipped = json!({"type":"file-history-snapshot","n":1}).to_string() + "\n";
        feed(
            &mut store,
            &t,
            &format!("{{\"kind\":1}}\n{skipped}{{\"kind\":2}}\n{{\"kind\":3}}\n"),
            false,
        );
        assert_eq!(
            state(&store.db),
            json!({"kind":"terminalFallback","reason":"Showing terminal while transcript is unavailable. claude consecutive unreadable entries: 3"})
        );
        assert_eq!(
            entries(&store.db)[2],
            json!({"kind":"unrecognized","message":"Unavailable entries: 3. View them in the terminal."})
        );
        feed(&mut store, &t, &line("b"), false);
        assert_eq!(state(&store.db)["kind"], "terminalFallback");
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":"Stop","session_id":"a"}));
        tx.commit().unwrap();
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
        feed(&mut store, &t, "{\"kind\":4}\n", false);
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
    }

    #[test]
    fn terminal_fallback_survives_a_whole_session_save() {
        let (_dir, mut store, t) = fixture();
        feed(
            &mut store,
            &t,
            "{\"kind\":1}\n{\"kind\":2}\n{\"kind\":3}\n",
            false,
        );
        let mut saved = session(Value::Null);
        keep_imported(&store.db, &mut saved).unwrap();
        assert_eq!(
            json!(saved)["conversationState"]["kind"],
            "terminalFallback"
        );
    }

    fn launching(store: &mut crate::db::Store) {
        let tx = store.db.transaction().unwrap();
        let (id, cli, flags) = manager_session_target(&tx, "m1").unwrap().unwrap();
        let session = SessionId(id);
        before_launch(&tx, &session).unwrap();
        remember_cli(&tx, &session, &cli, &flags).unwrap();
        tx.commit().unwrap();
    }

    fn launched(store: &mut crate::db::Store) -> Value {
        let mut ready: Session = store::get(&store.db, "session", "session:s").unwrap();
        ready.manager_terminal = Some(
            serde_json::from_value(json!({"machineId":"machine:a","hcTerminalId":"t2"})).unwrap(),
        );
        ready.conversation_state = ConversationState::Ready;
        let tx = store.db.transaction().unwrap();
        after_launch(&tx, &mut ready).unwrap();
        store::put(&tx, "session", "session:s", &ready).unwrap();
        tx.commit().unwrap();
        assert_eq!(state(&store.db), json!(ready)["conversationState"]);
        state(&store.db)
    }

    fn hooked(store: &mut crate::db::Store, event: &str) {
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":event,"session_id":"a"}));
        tx.commit().unwrap();
    }

    #[test]
    fn a_late_read_cannot_create_commands_after_stop_or_across_launches() -> Result<()> {
        let (_dir, mut store, t) = fixture();
        let short = ShortId("m1".into());
        let tx = store.db.transaction()?;
        let previous = channels::launch(&tx, &short, None)?[1].1.clone();
        tx.commit()?;
        let before = cursor(&store.db, &t)?;
        let records = jsonl(&[
            json!({"type":"user","uuid":"u","message":{"role":"user","content":"Start"}}),
            json!({"type":"assistant","uuid":"a","message":{"role":"assistant","content":[
                {"type":"tool_use","id":"late","name":"Read","input":{"file_path":"late.txt"}}]}}),
        ]);
        let tx = store.db.transaction()?;
        let mut saved: Session = store::get(&tx, "session", &t.session)?;
        stop_conversation(&tx, &mut saved)?;
        store::put(&tx, "session", &t.session, &saved)?;
        assert!(
            hook(
                &tx,
                &short.0,
                &json!({"hook_event_name":"UserPromptSubmit","transcript_path":"p"})
            )?
            .transcript
            .is_none()
        );
        tx.commit()?;
        let import = |db: &mut Connection, token: &str| {
            store_from_route(db, token, &t, &before, records.as_bytes(), false)
        };
        assert_eq!(import(&mut store.db, &previous)?, None);
        assert_eq!(cursor(&store.db, &t)?.offset, before.offset);
        assert!(entries(&store.db).is_empty());
        let tx = store.db.transaction()?;
        let current = channels::launch(&tx, &short, None)?[1].1.clone();
        before_launch(&tx, &saved.id)?;
        remember_cli(&tx, &saved.id, &t.cli, &[])?;
        assert!(
            hook(
                &tx,
                &short.0,
                &json!({"hook_event_name":"UserPromptSubmit","transcript_path":"p"})
            )?
            .transcript
            .is_some()
        );
        tx.commit()?;
        assert_eq!(import(&mut store.db, &previous)?, None);
        assert!(entries(&store.db).is_empty());
        assert_eq!(import(&mut store.db, &current)?, Some(records.len() as u64));
        assert!(
            entries(&store.db)
                .iter()
                .any(|e| e["stepId"] == "late" && e["running"] == true)
        );
        Ok(())
    }

    #[test]
    fn reply_clock_and_polling_follow_the_current_manager_turn() {
        let (_dir, mut store, _) = fixture();
        let clock = |db: &Connection| {
            store::get::<Session>(db, "session", "session:s")
                .unwrap()
                .reply_started_at
        };
        let path = |db: &Connection| replying_transcript(db, "m1").unwrap().map(|t| t.path);
        let prompt = |store: &mut crate::db::Store, event: &str, path: &str| {
            let tx = store.db.transaction().unwrap();
            hook_body(
                &tx,
                json!({"hook_event_name":event,"session_id":"active","transcript_path":path}),
            );
            tx.commit().unwrap();
        };
        prompt(&mut store, "SessionStart", "first");
        assert_eq!(path(&store.db), None);
        prompt(&mut store, "UserPromptSubmit", "second");
        let start = clock(&store.db).unwrap();
        assert!(start.ends_with('Z'));
        let valid: bool = store
            .db
            .query_row("SELECT julianday(?) IS NOT NULL", [&start], |r| r.get(0))
            .unwrap();
        assert!(valid);
        assert_eq!(path(&store.db).as_deref(), Some("second"));
        prompt(&mut store, "PreToolUse", "first");
        assert_eq!(path(&store.db).as_deref(), Some("first"));
        assert_eq!(clock(&store.db).as_deref(), Some(start.as_str()));
        let mut stale = session(Value::Null);
        keep_imported(&store.db, &mut stale).unwrap();
        assert_eq!(stale.reply_started_at, Some(start));
        let tx = store.db.transaction().unwrap();
        before_launch(&tx, &stale.id).unwrap();
        tx.commit().unwrap();
        assert_eq!(clock(&store.db), None);
        assert_eq!(path(&store.db), None);
    }

    #[test]
    fn a_turn_started_during_the_launch_is_replying_once_ready() {
        let (_dir, mut store, _) = fixture();
        launching(&mut store);
        hooked(&mut store, "UserPromptSubmit");
        assert_eq!(state(&store.db), json!({"kind":"stopped"}));
        assert_eq!(launched(&mut store), json!({"kind":"replying"}));
        launching(&mut store);
        assert_eq!(launched(&mut store), json!({"kind":"ready"}));
    }

    #[test]
    fn a_turn_that_ends_during_the_launch_leaves_the_session_ready() {
        let (_dir, mut store, t) = fixture();
        launching(&mut store);
        hooked(&mut store, "UserPromptSubmit");
        feed(
            &mut store,
            &t,
            "{\"kind\":1}\n{\"kind\":2}\n{\"kind\":3}\n",
            false,
        );
        hooked(&mut store, "Stop");
        assert_eq!(launched(&mut store), json!({"kind":"ready"}));
    }

    #[test]
    fn broken_records_during_the_launch_fall_back_once_ready() {
        let (_dir, mut store, t) = fixture();
        launching(&mut store);
        hooked(&mut store, "UserPromptSubmit");
        feed(
            &mut store,
            &t,
            "{\"kind\":1}\n{\"kind\":2}\n{\"kind\":3}\n{\"kind\":4}\n",
            false,
        );
        assert_eq!(state(&store.db), json!({"kind":"stopped"}));
        assert_eq!(
            launched(&mut store),
            json!({"kind":"terminalFallback","reason":"Showing terminal while transcript is unavailable. claude consecutive unreadable entries: 4"})
        );
        launching(&mut store);
        assert_eq!(launched(&mut store), json!({"kind":"ready"}));
    }

    #[test]
    fn cards_held_during_the_launch_open_the_new_terminal() {
        let (_dir, mut store, t) = fixture();
        launching(&mut store);
        let ask = json!({"type":"assistant","uuid":"q","message":{"role":"assistant","content":[
            {"type":"tool_use","id":"q1","name":"AskUserQuestion","input":{"questions":[{"question":"Which one?","options":[{"label":"A"},{"label":"B"}]}]}}]}});
        feed(&mut store, &t, &format!("{ask}\n"), false);
        let tx = store.db.transaction().unwrap();
        let request = hook(&tx, "m1", &json!({"hook_event_name":"PermissionRequest","session_id":"a","tool_name":"Bash","command":"rm -rf build"})).unwrap();
        tx.commit().unwrap();
        permission(&mut store.db, "m1", request.permission.unwrap()).unwrap();
        assert!(entries(&store.db).is_empty());
        launched(&mut store);
        let terminal = json!({"machineId":"machine:a","hcTerminalId":"t2"});
        assert_eq!(
            entries(&store.db),
            [
                json!({"kind":"prompt","promptKind":"question","text":"Which one?","options":["A","B"],
                    "action":{"kind":"openTerminal","terminal":terminal}}),
                json!({"kind":"prompt","promptKind":"permission","text":"Bash: rm -rf build","options":[],
                    "action":{"kind":"openTerminal","terminal":terminal}}),
            ]
        );
        let card: (String, bool) = store
            .db
            .query_row(
                "SELECT terminal,osc FROM manager_permission_cards WHERE session='session:s'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(card, ("t2".into(), false));
        launching(&mut store);
        let cards: u32 = store
            .db
            .query_row("SELECT COUNT(*) FROM manager_permission_cards", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(cards, 0);
        permission(&mut store.db, "m1", "Bash".into()).unwrap();
        launching(&mut store);
        launched(&mut store);
        assert_eq!(entries(&store.db).len(), 2);
    }

    fn permission_entries(store: &crate::db::Store) -> usize {
        entries(&store.db)
            .iter()
            .filter(|e| e["promptKind"] == "permission")
            .count()
    }

    fn osc_permission(store: &mut crate::db::Store) {
        let session: Session = store::get(&store.db, "session", "session:s").unwrap();
        let tx = store.db.transaction().unwrap();
        permission_card(&tx, &session, "Confirm".into(), true).unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn a_permission_answered_during_the_launch_leaves_the_next_osc_permission_its_own_card() {
        let (_dir, mut store, _) = fixture();
        launching(&mut store);
        permission(&mut store.db, "m1", "Bash: make".into()).unwrap();
        hooked(&mut store, "PostToolUse");
        launched(&mut store);
        assert_eq!(permission_entries(&store), 1);
        osc_permission(&mut store);
        assert_eq!(permission_entries(&store), 2);

        let (_dir, mut store, _) = fixture();
        launching(&mut store);
        permission(&mut store.db, "m1", "Bash: make".into()).unwrap();
        launched(&mut store);
        osc_permission(&mut store);
        assert_eq!(permission_entries(&store), 1);
    }

    #[test]
    fn a_tool_result_after_the_launch_frees_the_permission_held_during_the_launch() {
        let (_dir, mut store, _) = fixture();
        launching(&mut store);
        permission(&mut store.db, "m1", "Bash: make".into()).unwrap();
        launched(&mut store);
        hooked(&mut store, "PostToolUse");
        osc_permission(&mut store);
        assert_eq!(permission_entries(&store), 2);
    }

    fn rejected(tool: &str) -> String {
        let used = json!({"type":"assistant","uuid":format!("use-{tool}"),"message":{"role":"assistant","content":[
            {"type":"tool_use","id":tool,"name":"Bash","input":{"command":"make"}}]}});
        let result = json!({"type":"user","uuid":format!("result-{tool}"),"message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":tool,"content":"The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.","is_error":true}]}});
        format!("{used}\n{result}\n")
    }

    #[test]
    fn a_permission_rejected_during_the_launch_leaves_the_next_permission_its_own_card() {
        let (_dir, mut store, t) = fixture();
        launching(&mut store);
        permission(&mut store.db, "m1", "Bash: make".into()).unwrap();
        feed(&mut store, &t, &rejected("p1"), false);
        launched(&mut store);
        osc_permission(&mut store);
        assert_eq!(permission_entries(&store), 2);

        let (_dir, mut store, t) = fixture();
        launching(&mut store);
        permission(&mut store.db, "m1", "Bash: make".into()).unwrap();
        launched(&mut store);
        osc_permission(&mut store);
        assert_eq!(permission_entries(&store), 1);
        feed(&mut store, &t, &rejected("p1"), false);
        permission(&mut store.db, "m1", "Bash: make test".into()).unwrap();
        assert_eq!(permission_entries(&store), 2);
    }

    #[test]
    fn broken_records_during_the_launch_keep_the_terminal_after_a_readable_one() {
        let (_dir, mut store, t) = fixture();
        launching(&mut store);
        hooked(&mut store, "UserPromptSubmit");
        feed(
            &mut store,
            &t,
            "{\"kind\":1}\n{\"kind\":2}\n{\"kind\":3}\n",
            false,
        );
        feed(&mut store, &t, &line("Visible"), false);
        feed(&mut store, &t, "{\"kind\":4}\n", false);
        assert_eq!(
            launched(&mut store),
            json!({"kind":"terminalFallback","reason":"Showing terminal while transcript is unavailable. claude consecutive unreadable entries: 3"})
        );
    }

    #[test]
    fn a_turn_end_left_by_the_previous_run_keeps_broken_records_during_the_launch() {
        let (_dir, mut store, t) = fixture();
        store
            .db
            .execute(
                "INSERT INTO manager_turn_ends(session,interrupted) VALUES('session:s',0)",
                [],
            )
            .unwrap();
        launching(&mut store);
        feed(
            &mut store,
            &t,
            "{\"kind\":1}\n{\"kind\":2}\n{\"kind\":3}\n",
            false,
        );
        hooked(&mut store, "UserPromptSubmit");
        assert_eq!(
            launched(&mut store),
            json!({"kind":"terminalFallback","reason":"Showing terminal while transcript is unavailable. claude consecutive unreadable entries: 3"})
        );
    }

    #[test]
    fn a_turn_ending_during_the_launch_stays_replying_until_finish_turn() {
        let (_dir, mut store, t) = fixture();
        launching(&mut store);
        hooked(&mut store, "UserPromptSubmit");
        feed(&mut store, &t, "{\"kind\":1}\n{\"kind\":2}\n", false);
        let tx = store.db.transaction().unwrap();
        let ended = hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"Stop","session_id":"a"}),
        )
        .unwrap();
        tx.commit().unwrap();
        assert!(ended.ends);
        assert_eq!(launched(&mut store), json!({"kind":"replying"}));
        assert!(finish_turns(&mut store.db, "m1", true).unwrap());
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
        let unreadable: u32 = store
            .db
            .query_row(
                "SELECT unreadable FROM transcript_cursors WHERE session='session:s'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unreadable, 0);
        feed(&mut store, &t, "{\"kind\":3}\n", false);
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
    }

    #[test]
    fn a_permission_after_the_launch_does_not_inherit_the_launch_flag() {
        let (_dir, mut store, _) = fixture();
        launching(&mut store);
        permission(&mut store.db, "m1", "Bash: launch".into()).unwrap();
        launched(&mut store);
        let launch_flag = |db: &Connection| -> bool {
            db.query_row(
                "SELECT launch FROM manager_permission_cards WHERE session='session:s'",
                [],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert_eq!(permission_entries(&store), 1);
        assert!(launch_flag(&store.db));
        permission(&mut store.db, "m1", "Bash: after launch".into()).unwrap();
        assert_eq!(permission_entries(&store), 2);
        assert!(!launch_flag(&store.db));
        hooked(&mut store, "PostToolUse");
        osc_permission(&mut store);
        assert_eq!(permission_entries(&store), 2);
    }

    pub(super) fn hook_body(tx: &Transaction, body: Value) -> Option<Transcript> {
        let hooked = hook(tx, "m1", &body).unwrap();
        if hooked.ends {
            finish_turn(tx, "session:s", true).unwrap();
        }
        hooked.transcript
    }

    #[test]
    fn rewind_skips_only_the_first_matching_resume() -> Result<()> {
        let (_dir, mut store, _) = fixture();
        let tx = store.db.transaction()?;
        let start =
            json!({"hook_event_name":"SessionStart","session_id":"thread","source":"resume"});
        hook_body(&tx, start.clone());
        tx.execute(
            "UPDATE manager_clis SET rewind_resume_id='thread' WHERE session='session:s'",
            [],
        )?;
        hook_body(&tx, start.clone());
        assert!(
            entries(&tx).is_empty(),
            "Skip the native rewind resume divider"
        );
        hook_body(&tx, start);
        assert_eq!(
            entries(&tx),
            [json!({"kind":"divider","reason":"reconnect"})],
            "Consume the rewind marker once so a later reconnect is visible"
        );
        Ok(())
    }

    #[test]
    fn new_cli_sessions_resumes_and_handoffs_add_dividers() {
        let (_dir, mut store, _) = fixture();
        let tx = store.db.transaction().unwrap();
        let start = |id: &str, source: &str| json!({"hook_event_name":"SessionStart","session_id":id,"source":source,"transcript_path":format!("/{id}.jsonl")});
        hook_body(&tx, start("a", "startup"));
        hook_body(&tx, start("a", "compact"));
        hook_body(&tx, start("a", "resume"));
        hook_body(&tx, start("b", "startup"));
        tx.execute("UPDATE manager_clis SET cli='codex'", [])
            .unwrap();
        let late = hook_body(
            &tx,
            json!({"hook_event_name":"Stop","session_id":"b","transcript_path":"/b.jsonl"}),
        )
        .unwrap();
        assert_eq!(late.cli, Cli::Claude);
        tx.execute("UPDATE manager_clis SET cli='agy'", []).unwrap();
        let moved = hook_body(&tx, json!({"hookEventName":"SessionStart","conversationId":"c","transcriptPath":"/c.jsonl"})).unwrap();
        assert!(matches!(moved.cli, Cli::Agy));
        hook_body(
            &tx,
            json!({"hookEventName":"SessionStart","conversationId":"c","transcriptPath":"/c.jsonl"}),
        );
        hook_body(
            &tx,
            json!({"hookEventName":"PreInvocation","conversationId":"c","transcriptPath":"/c.jsonl"}),
        );
        hook_body(
            &tx,
            json!({"hookEventName":"Stop","conversationId":"c","transcriptPath":"/c.jsonl","fullyIdle":false}),
        );
        tx.commit().unwrap();
        assert_eq!(
            entries(&store.db),
            [
                json!({"kind":"divider","reason":"reconnect"}),
                json!({"kind":"divider","reason":"newSession"}),
                json!({"kind":"divider","reason":"handoff"}),
                json!({"kind":"divider","reason":"reconnect"}),
            ]
        );
        let session = json!(store::get::<Session>(&store.db, "session", "session:s").unwrap());
        assert_eq!(
            session["cliSessions"],
            json!([{"cli":"claude","sessionId":"a"},{"cli":"claude","sessionId":"b"},{"cli":"agy","sessionId":"c"}])
        );
        assert_eq!(session["conversationState"], json!({"kind":"replying"}));
        let clis: Vec<String> = store
            .db
            .prepare("SELECT cli FROM transcript_cursors WHERE path!='p' ORDER BY rowid")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(clis, ["claude", "claude", "agy"]);
    }

    #[test]
    fn permission_request_hook_adds_a_card_that_opens_the_terminal() {
        let (_dir, mut store, _) = fixture();
        let tx = store.db.transaction().unwrap();
        let hooked = hook(&tx, "m1", &json!({"hook_event_name":"PermissionRequest","session_id":"a","tool_name":"Bash","command":"rm -rf build"})).unwrap();
        tx.commit().unwrap();
        assert!(entries(&store.db).is_empty());
        permission(&mut store.db, "m1", hooked.permission.unwrap()).unwrap();
        assert_eq!(
            entries(&store.db),
            [
                json!({"kind":"prompt","promptKind":"permission","text":"Bash: rm -rf build","options":[],
                "action":{"kind":"openTerminal","terminal":{"machineId":"machine:a","hcTerminalId":"t1"}}})
            ]
        );
    }

    #[test]
    fn collector_receipt_preserves_forwarded_source_and_pending_async_question() -> Result<()> {
        let (_dir, mut store, transcript) = fixture_for(Cli::Codex);
        let questions = json!({"questions":[{"title":"Which check?","options":["A","B"]}]});
        let ask = json!({"type":"response_item","payload":{"type":"function_call","call_id":"question",
            "name":"request_user_input_async","arguments":questions.to_string()}});
        let accepted = json!({"type":"response_item","payload":{"type":"function_call_output",
            "call_id":"question","output":"{\"accepted\":true}"}});
        feed(&mut store, &transcript, &jsonl(&[ask, accepted]), false);

        let tx = store.db.transaction()?;
        tx.execute(
            "INSERT INTO project_collector_approvals(project_id,widget_id,spec_sha256,status,command_preview,session_id)
             VALUES('project:p','checks','hash','Approved','cmd','session:s')", [],
        )?;
        let details = json!({"status":"collected","summary":{"headline":"<checks> & </troupe>"}});
        crate::control::sessions::collector_receipt(
            &tx,
            &ProjectId("project:p".into()),
            "checks",
            "hash",
            details.clone(),
        )?;
        tx.commit()?;
        let card = entries(&store.db).pop().unwrap();
        assert_eq!(card["kind"], "forwarded");
        let history: Value = serde_json::from_str(card["text"].as_str().unwrap())?;
        assert_eq!(history["summary"], details["summary"]);
        assert_eq!(history["fingerprint"], "hash");
        let queued: String = store.db.query_row(
            "SELECT message FROM manager_queue WHERE session='session:s' AND report=1",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(crate::transcript::source(&queued), Source::Forwarded);
        let body = queued
            .strip_prefix("<troupe from=\"collector\">")
            .unwrap()
            .strip_suffix("</troupe>")
            .unwrap();
        assert!(!body.contains("</troupe>"));
        assert_eq!(serde_json::from_str::<Value>(body)?, history);
        let rules = "Manager rules";
        let wire = super::super::conversation::apply_manager_rules(queued.clone(), Some(rules));
        assert_eq!(wire, format!("{queued}\n\n{rules}"));
        assert_eq!(crate::transcript::source(&wire), Source::Forwarded);
        let echo = json!({"type":"response_item","payload":{"type":"message","role":"user",
            "content":[{"type":"input_text","text":wire}]}});
        feed(&mut store, &transcript, &jsonl(&[echo]), false);
        let pending: bool = store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM transcript_tools WHERE session='session:s' AND kind='async_question')", [], |row| row.get(0),
        )?;
        assert!(pending);
        assert_eq!(entries(&store.db).last().unwrap()["kind"], "forwarded");
        Ok(())
    }

    #[test]
    fn manager_options_and_question_cards() {
        let (_dir, mut store, t) = fixture();
        let reply = json!({"type":"assistant","uuid":"r","message":{"role":"assistant","content":"Which comes first?\n\nOptions:\n- Fix the build first\n- Write docs first"}});
        let ask = json!({"type":"assistant","uuid":"q","message":{"role":"assistant","content":[
            {"type":"tool_use","id":"q1","name":"AskUserQuestion","input":{"questions":[{"question":"Which one?","options":[{"label":"A"},{"label":"B"}]}]}}]}});
        let answer = json!({"type":"user","uuid":"qa","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"q1","content":"A"}]}});
        let pending = |db: &Connection| {
            db.query_row(
            "SELECT COUNT(*) FROM transcript_tools WHERE session='session:s' AND kind IN ('question','async_question')",
            [], |r|r.get::<_,u32>(0)
        ).unwrap()
        };
        let unrelated = json!({"type":"user","uuid":"unrelated","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"other","content":"done"}]}});
        feed(
            &mut store,
            &t,
            &format!("{reply}\n{ask}\n{unrelated}\n"),
            false,
        );
        assert_eq!(pending(&store.db), 1);
        feed(&mut store, &t, &format!("{answer}\n"), false);
        assert_eq!(pending(&store.db), 0);
        assert_eq!(
            entries(&store.db),
            [
                json!({"kind":"manager","text":"Which comes first?","options":["Fix the build first","Write docs first"]}),
                json!({"kind":"prompt","promptKind":"question","text":"Which one?","options":["A","B"],
                    "action":{"kind":"openTerminal","terminal":{"machineId":"machine:a","hcTerminalId":"t1"}}}),
            ]
        );
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let ask = json!({"type":"response_item","payload":{"type":"function_call","call_id":"c","name":"request_user_input_async",
            "arguments":"{\"questions\":[{\"title\":\"Cats or dogs?\",\"options\":[\"Cats\",\"Dogs\"]}]}"}});
        let accepted = json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"c","output":"{\"accepted\":true}"}});
        feed(&mut store, &t, &format!("{ask}\n{accepted}\n"), false);
        assert_eq!(
            entries(&store.db),
            [
                json!({"kind":"prompt","promptKind":"question","text":"Cats or dogs?","options":["Cats","Dogs"],"action":{"kind":"sendText"}})
            ]
        );
        assert_eq!(pending(&store.db), 1);
        let reply = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Cats"}]}});
        feed(&mut store, &t, &format!("{reply}\n"), false);
        assert_eq!(pending(&store.db), 0);
    }

    #[test]
    fn agy_results_pair_with_calls_in_order_within_a_turn() {
        let (_dir, mut store, t) = fixture_for(Cli::Agy);
        let step = |value: Value| value.to_string() + "\n";
        let lines = [
            step(json!({"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>\nCheck\n</USER_REQUEST>"})),
            step(json!({"step_index":1,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"make a"}},{"name":"run_command","args":{"CommandLine":"make b"}}]})),
            step(json!({"step_index":2,"type":"GENERIC","content":"A"})),
            step(json!({"step_index":3,"type":"GENERIC","content":"B"})),
            step(json!({"step_index":4,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"make c"}},{"name":"invoke_subagent","args":{"Prompt":"Research"}},
                {"name":"run_command","args":{"CommandLine":"make d"}}]})),
            step(json!({"step_index":5,"type":"GENERIC","content":"C"})),
            step(json!({"step_index":6,"type":"GENERIC","content":"subagent done"})),
            step(json!({"step_index":7,"type":"GENERIC","content":"D"})),
            step(json!({"step_index":8,"type":"PLANNER_RESPONSE","tool_calls":[{"name":"run_command","args":{"CommandLine":"sleep 9"}}]})),
            step(json!({"step_index":5,"type":"USER_INPUT","content":"<USER_REQUEST>\nStop\n</USER_REQUEST>"})),
            step(json!({"step_index":6,"type":"GENERIC","content":"late"})),
        ]
        .concat();
        feed(&mut store, &t, &lines, false);
        let commands: Vec<(Value, Value)> = result_entries(&store.db)
            .into_iter()
            .filter(|e| e["kind"] == "command")
            .map(|e| (e["command"].clone(), e["head"].clone()))
            .collect();
        assert_eq!(
            commands,
            [
                (json!("make a"), json!("A")),
                (json!("make b"), json!("B")),
                (json!("make c"), json!("C")),
                (json!("make d"), json!("D")),
                (json!("sleep 9"), json!(""))
            ]
        );
    }

    #[test]
    fn an_extra_agy_result_leaves_a_command_that_already_has_its_output_alone() {
        let (_dir, mut store, t) = fixture_for(Cli::Agy);
        let step = |value: Value| value.to_string() + "\n";
        let lines = [
            step(json!({"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>\nCheck\n</USER_REQUEST>"})),
            step(json!({"step_index":1,"type":"PLANNER_RESPONSE","tool_calls":[{"name":"run_command","args":{"CommandLine":"ls"}}]})),
            step(json!({"step_index":2,"type":"GENERIC","content":"a.txt"})),
            step(json!({"step_index":3,"type":"GENERIC","content":"Extra output"})),
        ]
        .concat();
        feed(&mut store, &t, &lines, false);
        let commands: Vec<(Value, Value)> = result_entries(&store.db)
            .into_iter()
            .filter(|e| e["kind"] == "command")
            .map(|e| (e["command"].clone(), e["head"].clone()))
            .collect();
        assert_eq!(commands, [(json!("ls"), json!("a.txt"))]);
    }

    #[test]
    fn agy_subagent_hooks_stay_out_of_the_manager_session() {
        let (_dir, mut store, _) = fixture_for(Cli::Agy);
        let tx = store.db.transaction().unwrap();
        let hook_of = |event: &str, id: &str, extra: Value| {
            let mut body = json!({"hookEventName":event,"conversationId":id,"transcriptPath":format!("/{id}.json"),"lastUserInput":""});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            body
        };
        hook_body(
            &tx,
            hook_of(
                "SessionStart",
                "m",
                json!({"lastUserInput":"Remember the passphrase"}),
            ),
        );
        hook_body(
            &tx,
            hook_of(
                "PreInvocation",
                "m",
                json!({"lastUserInput":"Remember the passphrase"}),
            ),
        );
        hook_body(&tx, hook_of("Stop", "m", json!({"fullyIdle":true})));
        hook_body(
            &tx,
            hook_of(
                "PreInvocation",
                "m",
                json!({"lastUserInput":"Dispatch a subagent"}),
            ),
        );
        assert!(hook_body(&tx, hook_of("SessionStart", "s", json!({}))).is_none());
        for (event, extra) in [
            ("PreInvocation", json!({})),
            ("PreToolUse", json!({})),
            ("Stop", json!({"fullyIdle":false})),
            ("PostToolUse", json!({})),
            ("Stop", json!({"fullyIdle":true})),
        ] {
            assert!(hook_body(&tx, hook_of(event, "s", extra)).is_none());
        }
        hook_body(&tx, hook_of("Stop", "m", json!({"fullyIdle":false})));
        assert_eq!(
            json!(store::get::<Session>(&tx, "session", "session:s").unwrap())["conversationState"],
            json!({"kind":"replying"})
        );
        hook_body(&tx, hook_of("Stop", "m", json!({"fullyIdle":true})));
        let session = json!(store::get::<Session>(&tx, "session", "session:s").unwrap());
        assert_eq!(
            session["cliSessions"],
            json!([{"cli":"agy","sessionId":"m"}])
        );
        assert_eq!(session["conversationState"], json!({"kind":"ready"}));
        hook_body(
            &tx,
            hook_of(
                "SessionStart",
                "n",
                json!({"lastUserInput":"Reply only OK"}),
            ),
        );
        tx.commit().unwrap();
        assert_eq!(
            entries(&store.db),
            [json!({"kind":"divider","reason":"newSession"})]
        );
        let paths: Vec<String> = store
            .db
            .prepare("SELECT path FROM transcript_cursors WHERE path!='p' ORDER BY rowid")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(paths, ["/m.json", "/n.json"]);
    }

    #[test]
    fn codex_child_hooks_cannot_change_the_main_rollout_or_end_a_turn() -> Result<()> {
        let (_dir, mut store, _) = fixture_for(Cli::Codex);
        let tx = store.db.transaction()?;
        let main = "01a230bf-447f-7682-abef-094bae33617e";
        let child = "01a230c0-d656-7971-be01-1903f267ca5f";
        let path = |id| format!("/remote/rollout-2026-12-01T08-36-11-{id}.jsonl");
        let event =
            |name, id| json!({"hook_event_name":name,"session_id":main,"transcript_path":path(id)});
        let mut marked = event("Stop", child);
        marked["parent_thread_id"] = json!(main);
        assert!(hook_body(&tx, marked).is_none());
        assert!(hook_body(&tx, event("UserPromptSubmit", main)).is_some());
        for name in ["Stop", "UserPromptSubmit", "PermissionRequest", "Interrupt"] {
            let ignored = hook(&tx, "m1", &event(name, child))?;
            assert!(ignored.transcript.is_none() && ignored.permission.is_none() && !ignored.ends);
        }
        assert_eq!(state(&tx)["kind"], "replying");
        assert_eq!(replying_transcript(&tx, "m1")?.unwrap().path, path(main));
        assert!(
            !transcripts(&tx, "m1")?
                .iter()
                .any(|t| t.path == path(child))
        );
        assert!(!finish_turn(&tx, "session:s", true)?);
        assert!(hook_body(&tx, event("Stop", main)).is_some());
        assert_eq!(state(&tx)["kind"], "ready");
        Ok(())
    }

    #[test]
    fn codex_child_meta_retires_the_cursor_before_importing_private_items() -> Result<()> {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction()?;
        let child = hook_body(&tx, json!({"hook_event_name":"SessionStart","session_id":"root","transcript_path":"child.jsonl"})).unwrap();
        tx.commit()?;
        let bytes = jsonl(&[
            json!({"type":"session_meta","payload":{"source":{"subagent":{"thread_spawn":{}}}}}),
            json!({"type":"response_item","payload":{"type":"function_call","call_id":"private","name":"exec_command","arguments":"{}"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"Private"}]}}),
        ]);
        feed(&mut store, &child, &bytes, false);
        assert!(entries(&store.db).is_empty());
        assert_eq!(
            transcripts(&store.db, "m1")?
                .iter()
                .map(|t| &t.path)
                .collect::<Vec<_>>(),
            [&t.path]
        );
        Ok(())
    }

    #[test]
    fn agy_child_hooks_are_ignored_even_without_session_start_or_an_active_turn() -> Result<()> {
        let (_dir, mut store, _) = fixture_for(Cli::Agy);
        let tx = store.db.transaction()?;
        let event = |name, id: &str| json!({"hookEventName":name,"conversationId":id,"transcriptPath":format!("/{id}.json")});
        hook_body(&tx, event("SessionStart", "main"));
        for active in [false, true] {
            if active {
                hook_body(&tx, event("PreInvocation", "main"));
            }
            let before = state(&tx);
            for name in [
                "PreInvocation",
                "PreToolUse",
                "PostToolUse",
                "Stop",
                "SessionStart",
            ] {
                let child = format!("child-{active}-{name}");
                assert!(hook_body(&tx, event(name, &child)).is_none(), "{child}");
                assert!(hook_body(&tx, event("SessionStart", &child)).is_none());
                assert_eq!(state(&tx), before);
            }
            assert!(entries(&tx).is_empty());
            assert_eq!(transcripts(&tx, "m1")?.len(), 2);
        }
        hook_body(&tx, event("Stop", "main"));
        let mut new = event("PreInvocation", "child-false-Stop");
        new["lastUserInput"] = json!("/new");
        assert!(hook_body(&tx, new).is_some());
        assert!(hook_body(&tx, event("SessionStart", "main")).is_some());
        let mut resume = event("SessionStart", "resumed");
        resume["source"] = json!("resume");
        assert!(hook_body(&tx, resume).is_some());
        assert_eq!(
            entries(&tx)
                .iter()
                .map(|e| e["reason"].clone())
                .collect::<Vec<_>>(),
            [json!("newSession"), json!("reconnect"), json!("reconnect")]
        );
        Ok(())
    }

    #[test]
    fn codex_followups_keep_reports_and_activity_with_their_own_dispatch() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let activity = |kind, ms| {
            json!({"type":"event_msg","payload":{"type":"item_completed",
            "started_at_ms":ms,"completed_at_ms":ms,"item":{"type":"SubAgentActivity","kind":kind,
            "agent_path":"/root/feedback","agent_thread_id":"child"}}})
            .to_string()
                + "\n"
        };
        let report = |message: &str| {
            codex_item(
                json!({"type":"agent_message","author":"/root/feedback","recipient":"/root",
            "content":[{"type":"input_text","text":format!("Message Type: FINAL_ANSWER\nTask name: /root\nSender: /root/feedback\nPayload:\n{message}")}]}),
            )
        };
        for (n, name, args, ack) in [
            (
                0,
                "spawn_agent",
                json!({"task_name":"feedback"}),
                r#"{"task_name":"/root/feedback"}"#,
            ),
            (1, "followup_task", json!({"target":"feedback"}), ""),
            (2, "followup_task", json!({"target":"/root/feedback"}), ""),
        ] {
            let id = format!("s{n}");
            let start = 100_000 * (n + 1);
            let output = if n == 2 {
                format!("Report {n}\n{}\nEnd", "a".repeat(70_000))
            } else {
                format!("Report {n}")
            };
            let call = codex_item(
                json!({"type":"function_call","name":name,"arguments":args.to_string(),"call_id":id}),
            );
            let ack = codex_item(json!({"type":"function_call_output","call_id":id,"output":ack}));
            let begin = activity(if n == 0 { "started" } else { "interacted" }, start);
            feed(
                &mut store,
                &t,
                &(codex_user(&format!("Request {n}")) + &call + &begin + &ack),
                false,
            );
            let end = activity("completed", start + 5000 + n);
            feed(
                &mut store,
                &t,
                &(end + &codex_user(&format!("Next {n}")) + &report(&output)),
                false,
            );
            let got = entries_with_turns(&store.db);
            let (turn, dispatch) = &got[got.len() - 3];
            assert_eq!(dispatch["kind"], "subagent");
            assert_eq!(dispatch["stepId"], id);
            let (owner, result) = got.last().unwrap();
            assert_eq!(turn, owner);
            assert_eq!(result["kind"], "subagentResult");
            assert_eq!(result["stepId"], id);
            assert_eq!(result["head"], output);
        }
        let got = entries(&store.db);
        assert_eq!(got.len(), 12);
        for (n, result) in got
            .iter()
            .filter(|r| r["kind"] == "subagentResult")
            .enumerate()
        {
            assert_eq!(result["durationMs"], 5000 + n);
            assert_eq!(result["truncated"], false);
        }
    }

    #[test]
    fn progress_is_not_a_manager_reply_for_any_cli() -> Result<()> {
        for (cli, input, progress, reply) in [
            (
                Cli::Codex,
                codex_user("Check"),
                codex_item(
                    json!({"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"Checking"}]}),
                ),
                codex_item(
                    json!({"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"Done"}]}),
                ) + &codex_say("Waiting"),
            ),
            (
                Cli::Agy,
                jsonl(&[json!({"step_index":0,"type":"USER_INPUT","content":"Check"})]),
                jsonl(&[
                    json!({"step_index":1,"type":"PLANNER_RESPONSE","content":"Checking","tool_calls":[{"name":"run_command","args":{"CommandLine":"pwd"}}]}),
                ]),
                jsonl(&[
                    json!({"step_index":2,"type":"PLANNER_RESPONSE","content":"Done","tool_calls":[]}),
                    json!({"step_index":3,"type":"PLANNER_RESPONSE","content":"Waiting","tool_calls":null}),
                ]),
            ),
            (
                Cli::Claude,
                jsonl(&[json!({"type":"user","message":{"content":"Check"}})]),
                jsonl(&[
                    json!({"type":"assistant","message":{"content":[{"type":"text","text":"Checking"},{"type":"tool_use","id":"t","name":"Read","input":{}}]}}),
                ]),
                jsonl(&[
                    json!({"type":"assistant","message":{"content":[{"type":"text","text":"Done"}]}}),
                ]) + &line("Waiting"),
            ),
        ] {
            let (_dir, mut store, t) = fixture_for(cli);
            feed(&mut store, &t, &(input + &progress), false);
            let got = entries(&store.db);
            assert_eq!(got[1]["kind"], "progress", "{:?}", t.cli);
            assert!(got[1]["stepId"].is_string());
            assert_eq!(got[1]["text"], "Checking");
            assert!(!replied(&store.db, "m1", "Checking")?);
            assert_eq!(
                reply_turn(&store.db.transaction()?, &t.session, "Checking")?,
                None
            );
            feed(&mut store, &t, &reply, false);
            assert!(replied(&store.db, "m1", "Done")?);
            assert!(replied(&store.db, "m1", "Waiting")?);
        }
        Ok(())
    }

    #[test]
    fn codex_reply_preserves_elapsed_time_before_stop_clears_the_timer() -> Result<()> {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction()?;
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"main"}),
        );
        let mut session: Session = store::get(&tx, "session", &t.session)?;
        session.reply_started_at = tx.query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now','-59 seconds')",
            [],
            |row| row.get(0),
        )?;
        store::put(&tx, "session", &t.session, &session)?;
        tx.commit()?;
        feed(
            &mut store,
            &t,
            &(codex_user("Check") + &codex_say("Done")),
            false,
        );
        let tx = store.db.transaction()?;
        hook_body(&tx, json!({"hook_event_name":"Stop","session_id":"main"}));
        let duration: Option<u64> = tx.query_row(
            "SELECT json_extract(entry,'$.replyDurationMs') FROM conversation_entries
             WHERE json_extract(entry,'$.content.kind')='manager'",
            [],
            |r| r.get(0),
        )?;
        assert!(duration.is_some_and(|ms| (59000..65000).contains(&ms)));
        Ok(())
    }

    #[test]
    fn codex_interrupt_ends_the_reply() {
        let (_dir, mut store, _) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a","transcript_path":"/a.jsonl"}),
        );
        assert_eq!(
            json!(store::get::<Session>(&tx, "session", "session:s").unwrap())["conversationState"],
            json!({"kind":"replying"})
        );
        hook_body(
            &tx,
            json!({"hook_event_name":"Interrupt","session_id":"a","transcript_path":"/a.jsonl"}),
        );
        tx.commit().unwrap();
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
    }

    #[test]
    fn question_tool_permission_request_adds_no_card() {
        let (_dir, mut store, _) = fixture();
        let tx = store.db.transaction().unwrap();
        let hooked = hook(&tx, "m1", &json!({"hook_event_name":"PermissionRequest","session_id":"a","tool_name":"AskUserQuestion"})).unwrap();
        tx.commit().unwrap();
        assert!(hooked.permission.is_none());
    }

    #[test]
    fn readable_content_beside_an_unknown_block_still_shows() {
        let (_dir, mut store, t) = fixture();
        let mixed = json!({"type":"assistant","uuid":"x","message":{"role":"assistant","content":[
            {"type":"text","text":"Check logs first"},{"type":"mcp_tool_use","id":"u1"}]}});
        let only = |n: u32| {
            json!({"type":"assistant","uuid":format!("o{n}"),"message":{"role":"assistant","content":[{"type":"mcp_tool_use","id":n}]}}).to_string() + "\n"
        };
        feed(&mut store, &t, &format!("{mixed}\n{}", line("a")), false);
        assert_eq!(
            entries(&store.db),
            [
                json!({"kind":"manager","text":"Check logs first","options":[]}),
                json!({"kind":"unrecognized","message":"Unavailable entries: 1. View them in the terminal."}),
                json!({"kind":"manager","text":"a","options":[]}),
            ]
        );
        feed(
            &mut store,
            &t,
            &format!("{}{}{}{}", only(1), only(2), only(3), line("b")),
            false,
        );
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
        assert_eq!(
            entries(&store.db)[3],
            json!({"kind":"unrecognized","message":"Unavailable entries: 3. View them in the terminal."})
        );
    }

    #[test]
    fn codex_and_agy_unreadable_runs_switch_to_the_terminal() {
        for (cli, name) in [(Cli::Codex, "codex"), (Cli::Agy, "agy")] {
            let (_dir, mut store, t) = fixture_for(cli);
            feed(
                &mut store,
                &t,
                "{\"kind\":1}\n{\"kind\":2}\n{\"kind\":3}\n",
                false,
            );
            assert_eq!(
                state(&store.db),
                json!({"kind":"terminalFallback","reason":format!("Showing terminal while transcript is unavailable. {name} consecutive unreadable entries: 3")})
            );
        }
    }

    #[test]
    fn subagent_results_attach_to_their_step() {
        let jsonl = |records: Vec<Value>| {
            records
                .iter()
                .map(|r| r.to_string() + "\n")
                .collect::<String>()
        };
        let (_dir, mut store, t) = fixture();
        feed(
            &mut store,
            &t,
            &jsonl(vec![
                json!({"type":"assistant","uuid":"c1","message":{"role":"assistant","content":[
                {"type":"tool_use","id":"t1","name":"Agent","input":{"description":"Research","prompt":"Search"}}]}}),
                json!({"type":"user","uuid":"c2","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"Found three"}]}]}}),
            ]),
            false,
        );
        assert_eq!(
            result_entries(&store.db),
            [
                json!({"kind":"subagent","stepId":"t1","text":"Research"}),
                json!({"kind":"subagentResult","stepId":"t1","head":"Found three","tail":null,"truncated":false,"omittedBytes":0}),
            ]
        );

        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let item =
            |payload: Value| json!({"timestamp":"t","type":"response_item","payload":payload});
        feed(
            &mut store,
            &t,
            &jsonl(vec![
                item(
                    json!({"type":"function_call","call_id":"s1","name":"spawn_agent","arguments":"{\"task_name\":\"spec\",\"message\":\"Review spec\"}"}),
                ),
                item(
                    json!({"type":"function_call_output","call_id":"s1","output":"{\"task_name\":\"/root/spec\"}"}),
                ),
                item(
                    json!({"type":"function_call","call_id":"s2","name":"spawn_agent","arguments":"{\"message\":\"Start another\"}"}),
                ),
                item(
                    json!({"type":"function_call_output","call_id":"s2","output":"collab spawn failed: agent thread limit reached"}),
                ),
                item(
                    json!({"type":"agent_message","author":"/root/spec","recipient":"/root",
                "content":[{"type":"input_text","text":"Message Type: FINAL_ANSWER\nTask name: /root\nSender: /root/spec\nPayload:\nNo questions"}]}),
                ),
                item(
                    json!({"type":"agent_message","author":"/root/spec","recipient":"/root",
                "content":[{"type":"input_text","text":"Message Type: FINAL_ANSWER\nTask name: /root\nSender: /root/spec\nPayload:\nFinal result"}]}),
                ),
            ]),
            false,
        );
        assert_eq!(
            result_entries(&store.db),
            [
                json!({"kind":"subagent","stepId":"s1","text":"spec"}),
                json!({"kind":"subagent","stepId":"s2","text":"Start another"}),
                json!({"kind":"subagentResult","stepId":"s2","head":"collab spawn failed: agent thread limit reached","tail":null,"truncated":false,"omittedBytes":0}),
                json!({"kind":"subagentResult","stepId":"s1","head":"No questions","tail":null,"truncated":false,"omittedBytes":0}),
                json!({"kind":"subagentResult","stepId":"s1","head":"Final result","tail":null,"truncated":false,"omittedBytes":0}),
            ]
        );

        let (_dir, mut store, t) = fixture_for(Cli::Agy);
        feed(
            &mut store,
            &t,
            &jsonl(vec![
                json!({"step_index":1,"type":"USER_INPUT","content":"<USER_REQUEST>Investigate</USER_REQUEST>"}),
                json!({"step_index":2,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"ls"}},{"name":"invoke_subagent","args":{"Prompt":"Search"}}]}),
                json!({"step_index":3,"type":"GENERIC","content":"a.txt"}),
                json!({"step_index":4,"type":"GENERIC","content":"Subagent finished"}),
            ]),
            false,
        );
        let got = result_entries(&store.db);
        assert_eq!(got[1]["kind"], "subagent");
        assert_eq!(got[2]["kind"], "command");
        assert_eq!(
            got[3],
            json!({"kind":"subagentResult","stepId":got[1]["stepId"],"head":"Subagent finished","tail":null,"truncated":false,"omittedBytes":0})
        );
    }

    #[test]
    fn agy_subagent_metadata_is_kept_until_the_child_reply_arrives() {
        let step = |value: Value| value.to_string() + "\n";
        let child = "6acb0620-8567-4783-bb65-e2d180aef1f7";
        let (_dir, mut store, t) = fixture_for(Cli::Agy);
        let lines = [
            step(json!({"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>Dispatch one subagent</USER_REQUEST>"})),
            step(json!({"step_index":1,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"invoke_subagent","args":{"Prompt":"Reply only SUB-OK"}}
            ]})),
            step(json!({"step_index":2,"type":"GENERIC","status":"DONE","content":format!(
                "Created At: t\nCreated the following subagent:\n{{\n  \"conversationId\":  \"{child}\",\n  \"logAbsoluteUri\": \"file:///tmp/log\"\n}}"
            )})),
            step(json!({"step_index":3,"type":"SYSTEM_MESSAGE","status":"DONE","content":format!(
                "The following is a <SYSTEM_MESSAGE> not actually sent by the user.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=t sender={child} priority=MESSAGE_PRIORITY_HIGH content=SUB-OK\n</SYSTEM_MESSAGE>"
            )})),
            step(json!({"step_index":4,"type":"SYSTEM_MESSAGE","status":"DONE","content":format!(
                "The following is a <SYSTEM_MESSAGE> not actually sent by the user.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=t sender={child} priority=MESSAGE_PRIORITY_HIGH content=SUB-FINAL\n</SYSTEM_MESSAGE>"
            )})),
        ]
        .concat();
        feed(&mut store, &t, &lines, false);
        let got = entries(&store.db);
        let step_id = got[1]["stepId"].clone();
        assert_eq!(
            got,
            [
                json!({"kind":"user","text":"Dispatch one subagent"}),
                json!({"kind":"subagent","stepId":step_id.clone(),"text":"Reply only SUB-OK"}),
                json!({"kind":"subagentResult","stepId":step_id.clone(),"head":"SUB-OK","tail":null,"truncated":false,"omittedBytes":0}),
                json!({"kind":"subagentResult","stepId":step_id,"head":"SUB-FINAL","tail":null,"truncated":false,"omittedBytes":0})
            ]
        );
    }

    #[test]
    fn codex_command_completion_after_interrupt_adds_the_final_output_to_the_same_step() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "parsed_cmd":[{"type":"unknown","cmd":"sh /var/tmp/hb.sh CX2 40"}],
            "aggregated_output":"CX2 DONE\n"
        }}})
        .to_string()
            + "\n";
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Run command"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"sh /var/tmp/hb.sh CX2 40\",yield_time_ms:1000}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Partial output"})),
            ]
            .concat(),
            false,
        );
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":"Interrupt","session_id":"a"}));
        tx.commit().unwrap();
        finish_turns(&mut store.db, "m1", true).unwrap();
        feed(&mut store, &t, &event, false);
        let shown = result_entries(&store.db);
        let commands: Vec<Value> = shown
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect();
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0]["command"], "sh /var/tmp/hb.sh CX2 40");
        assert_eq!(commands[1]["head"], "CX2 DONE\n");
        assert_eq!(commands[0]["stepId"], commands[1]["stepId"]);
    }

    #[test]
    fn codex_completion_events_follow_each_repeated_command() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = |output: &str| {
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{
                "type":"CommandExecution",
                "command":["/bin/bash","-lc","git status"],
                "parsed_cmd":[{"type":"unknown","cmd":"git"}],
                "aggregated_output":output
            }}})
            .to_string()
                + "\n"
        };
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Repeat check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"git status\"}))"})),
                event("FIRST\n"),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"partial first"})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"git status\"}))"})),
                event("SECOND\n"),
                item(json!({"type":"custom_tool_call_output","call_id":"c2","output":"partial second"})),
            ]
            .concat(),
            false,
        );
        let commands: Vec<Value> = result_entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect();
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0]["command"], "git status");
        assert_eq!(commands[0]["head"], "FIRST\n");
        assert_eq!(commands[1]["head"], "SECOND\n");
        assert_ne!(commands[0]["stepId"], commands[1]["stepId"]);
    }

    #[test]
    fn codex_completion_prefers_an_unfinished_repeated_call() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = json!({
            "type":"event_msg",
            "payload":{"type":"item_completed","item":{
                "type":"CommandExecution",
                "command":["/bin/bash","-lc","make check"],
                "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
                "aggregated_output":"FIRST FULL\n"
            }}
        })
        .to_string()
            + "\n";
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Repeat check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c2","output":"SECOND\n"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event, false);
        let commands: Vec<Value> = result_entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect();
        let c1 = commands
            .iter()
            .find(|entry| entry["stepId"] == "c1")
            .unwrap();
        let c2 = commands
            .iter()
            .find(|entry| entry["stepId"] == "c2")
            .unwrap();
        assert_eq!(c1["head"], "FIRST FULL\n");
        assert_eq!(c2["head"], "SECOND\n");
    }

    #[test]
    fn codex_completion_replaces_the_pending_result_in_storage() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "process_id":41,
            "command":["/bin/bash","-lc","make check"],
            "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
            "aggregated_output":"FINAL\n"
        }}})
        .to_string()
            + "\n";
        let completed = item(json!({
            "type":"custom_tool_call_output",
            "call_id":"c1",
            "output":[
                {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                {"type":"input_text","text":json!({
                    "chunk_id":"5cfba1",
                    "wall_time_seconds":1.0,
                    "session_id":41,
                    "original_token_count":14,
                    "output":"PARTIAL\n"
                }).to_string()}
            ]
        }));
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                completed,
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event, false);
        let (kind, result): (String, String) = store
            .db
            .query_row(
                "SELECT kind,result FROM transcript_tools WHERE session=? AND tool='c1'",
                [t.session.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(kind, "event_completed");
        assert_eq!(result, "FINAL\n");
    }

    #[test]
    fn codex_late_tool_result_keeps_the_process_id_for_its_completion_event() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let completed = |id: &str, process_id: i64, output: &str| {
            let chunk = json!({
                "chunk_id":"5cfba1",
                "wall_time_seconds":1.0,
                "session_id":process_id,
                "original_token_count":14,
                "output":output
            })
            .to_string();
            item(json!({
                "type":"custom_tool_call_output",
                "call_id":id,
                "output":[
                    {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                    {"type":"input_text","text":chunk}
                ]
            }))
        };
        let event = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "process_id":41,
            "command":["/bin/bash","-lc","make check"],
            "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
            "aggregated_output":"OLD RUN\n"
        }}})
        .to_string()
            + "\n";
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"First check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":"Interrupt","session_id":"a"}));
        tx.commit().unwrap();
        finish_turns(&mut store.db, "m1", true).unwrap();
        feed(&mut store, &t, &completed("c1", 41, "PARTIAL\n"), false);
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Second check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                completed("c2", 42, "NEW\n"),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event, false);
        let c1 = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command" && entry["stepId"] == "c1")
            .collect::<Vec<_>>();
        assert_eq!(c1.last().unwrap()["head"], "OLD RUN\n");
    }

    #[test]
    fn codex_pipeline_completion_updates_an_interrupted_step_and_keeps_a_late_normal_result() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = |output: &str| {
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{
                "type":"CommandExecution",
                "command":["/bin/bash","-lc","rg -n TODO . | head -80"],
                "parsed_cmd":[{"type":"unknown","cmd":"rg -n TODO ."}],
                "aggregated_output":output
            }}})
            .to_string()
                + "\n"
        };
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Check TODOs"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"rg -n TODO . | head -80\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Script running with cell ID 2\n"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event("TODO DONE\n"), false);
        let commands: Vec<Value> = result_entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect();
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0]["head"], "Script running with cell ID 2\n");
        assert_eq!(commands[1]["command"], "rg -n TODO . | head -80");
        assert_eq!(commands[1]["head"], "TODO DONE\n");
        assert_eq!(commands[0]["stepId"], commands[1]["stepId"]);
    }

    #[test]
    fn codex_pipeline_completion_after_interrupt_matches_the_full_command() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "command":["/bin/bash","-lc","rg -n TODO . | head -80"],
            "parsed_cmd":[{"type":"unknown","cmd":"rg -n TODO ."}],
            "aggregated_output":"TODO DONE\n"
        }}})
        .to_string()
            + "\n";
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Check TODOs"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"rg -n TODO . | head -80\"}))"})),
            ]
            .concat(),
            false,
        );
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":"Interrupt","session_id":"a"}));
        tx.commit().unwrap();
        finish_turns(&mut store.db, "m1", true).unwrap();
        feed(&mut store, &t, &event, false);
        let commands: Vec<Value> = result_entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect();
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0]["command"], "rg -n TODO . | head -80");
        assert_eq!(commands[0]["interrupted"], true);
        assert_eq!(commands[1]["head"], "TODO DONE\n");
        assert_eq!(commands[0]["stepId"], commands[1]["stepId"]);
    }

    #[test]
    fn codex_completion_survives_intervening_user_and_wait_items() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "process_id":17,
            "command":["/bin/bash","-lc","sh /tmp/cx3"],
            "parsed_cmd":[{"type":"unknown","cmd":"sh /tmp/cx3"}],
            "aggregated_output":"CX3 DONE\n"
        }}})
        .to_string()
            + "\n";
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Run command"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"sh /tmp/cx3\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Script running with cell ID 2\nWall time 5.3 seconds\nOutput:\n"})),
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Interrupt"}]})),
                item(json!({"type":"function_call","name":"wait","call_id":"w1","arguments":"{\"cell_id\":\"2\"}"})),
                item(json!({"type":"function_call_output","call_id":"w1","output":"still running"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event, false);
        let commands: Vec<Value> = result_entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command" && entry["command"] == "sh /tmp/cx3")
            .collect();
        assert_eq!(commands.len(), 2);
        assert_eq!(commands.last().unwrap()["head"], "CX3 DONE\n");
        assert_eq!(commands[0]["stepId"], commands[1]["stepId"]);
    }

    #[test]
    fn codex_late_completion_stays_with_the_interrupted_run_after_a_retry() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = |process_id: i64, output: &str| {
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{
                "type":"CommandExecution",
                "process_id":process_id,
                "command":["/bin/bash","-lc","make check"],
                "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
                "aggregated_output":output
            }}})
            .to_string()
                + "\n"
        };
        let completed = |id: &str, process_id: i64, output: &str| {
            let chunk = json!({
                "chunk_id":"5cfba1",
                "wall_time_seconds":1.0,
                "session_id":process_id,
                "original_token_count":14,
                "output":output
            })
            .to_string();
            item(json!({
                "type":"custom_tool_call_output",
                "call_id":id,
                "output":[
                    {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                    {"type":"input_text","text":chunk}
                ]
            }))
        };
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"First check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Script running with cell ID 1\nWall time 5.3 seconds\nOutput:\n"})),
            ]
            .concat(),
            false,
        );
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":"Interrupt","session_id":"a"}));
        tx.commit().unwrap();
        finish_turns(&mut store.db, "m1", true).unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Second check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event(41, "OLD RUN\n"), false);
        feed(&mut store, &t, &completed("c2", 42, "NEW RUN\n"), false);
        feed(&mut store, &t, &event(42, "NEW RUN\n"), false);
        let commands: Vec<Value> = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect();
        let c1: Vec<&Value> = commands
            .iter()
            .filter(|entry| entry["stepId"] == "c1")
            .collect();
        let c2: Vec<&Value> = commands
            .iter()
            .filter(|entry| entry["stepId"] == "c2")
            .collect();
        assert_eq!(c1.last().unwrap()["interrupted"], true);
        assert!(!c1.iter().any(|entry| entry["head"] == "OLD RUN\n"));
        assert_eq!(c2.last().unwrap()["head"], "NEW RUN\n");
        assert_eq!(c2.last().unwrap().get("interrupted"), None);
    }

    #[test]
    fn codex_stale_running_row_cannot_steal_a_later_retry_result() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let completed = item(json!({
            "type":"custom_tool_call_output",
            "call_id":"c2",
            "output":[
                {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                {"type":"input_text","text":json!({
                    "chunk_id":"5cfba1",
                    "wall_time_seconds":1.0,
                    "session_id":7002,
                    "original_token_count":14,
                    "output":"NEW RUN\n"
                }).to_string()}
            ]
        }));
        let event = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "process_id":7002,
            "command":["/bin/bash","-lc","make check"],
            "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
            "aggregated_output":"NEW RUN\n"
        }}})
        .to_string()
            + "\n";
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"First check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Script running with cell ID 1\nWall time 5.3 seconds\nOutput:\n"})),
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Second check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                completed,
                item(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Finished"}]})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event, false);
        let late_old = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "command":["/bin/bash","-lc","make check"],
            "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
            "aggregated_output":"OLD RUN\n"
        }}})
        .to_string()
            + "\n";
        feed(&mut store, &t, &late_old, false);
        let commands: Vec<Value> = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect();
        let c1: Vec<&Value> = commands
            .iter()
            .filter(|entry| entry["stepId"] == "c1")
            .collect();
        let c2: Vec<&Value> = commands
            .iter()
            .filter(|entry| entry["stepId"] == "c2")
            .collect();
        assert!(c1.iter().any(|entry| {
            entry["head"]
                .as_str()
                .is_some_and(|head| head.starts_with("Script running"))
        }));
        assert!(!c1.iter().any(|entry| entry["head"] == "NEW RUN\n"));
        assert_eq!(c1.last().unwrap()["head"], "OLD RUN\n");
        assert_eq!(c2.last().unwrap()["head"], "NEW RUN\n");
    }

    #[test]
    fn codex_late_running_completion_before_retry_output_is_dropped() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = |process_id: i64, output: &str| {
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{
                "type":"CommandExecution",
                "process_id":process_id,
                "command":["/bin/bash","-lc","make check"],
                "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
                "aggregated_output":output
            }}})
            .to_string()
                + "\n"
        };
        let completed = item(json!({
            "type":"custom_tool_call_output",
            "call_id":"c2",
            "output":[
                {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                {"type":"input_text","text":json!({
                    "chunk_id":"5cfba1",
                    "wall_time_seconds":1.0,
                    "session_id":7002,
                    "original_token_count":14,
                    "output":"NEW RUN\n"
                }).to_string()}
            ]
        }));
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"First check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Script running with cell ID 1\nWall time 5.3 seconds\nOutput:\n"})),
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Second check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event(6891, "OLD RUN\n"), false);
        feed(&mut store, &t, &completed, false);
        feed(&mut store, &t, &event(7002, "NEW RUN\n"), false);
        let commands: Vec<Value> = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect();
        let c1: Vec<&Value> = commands
            .iter()
            .filter(|entry| entry["stepId"] == "c1")
            .collect();
        let c2: Vec<&Value> = commands
            .iter()
            .filter(|entry| entry["stepId"] == "c2")
            .collect();
        assert!(c1.iter().any(|entry| {
            entry["head"]
                .as_str()
                .is_some_and(|head| head.starts_with("Script running"))
        }));
        assert!(!c1.iter().any(|entry| entry["head"] == "OLD RUN\n"));
        assert_eq!(c2.last().unwrap()["head"], "NEW RUN\n");
    }

    #[test]
    fn codex_two_running_retries_drop_both_unmatched_completion_events() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = |process_id: i64, output: &str| {
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{
                "type":"CommandExecution",
                "process_id":process_id,
                "command":["/bin/bash","-lc","make check"],
                "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
                "aggregated_output":output
            }}})
            .to_string()
                + "\n"
        };
        let running = |id: &str| {
            item(json!({
                "type":"custom_tool_call_output",
                "call_id":id,
                "output":"Script running with cell ID 1\nWall time 5.3 seconds\nOutput:\n"
            }))
        };
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round one"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                running("c1"),
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round two"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                running("c2"),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event(6891, "OLD RUN\n"), false);
        feed(&mut store, &t, &event(7000, "NEW RUN\n"), false);
        let commands = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect::<Vec<_>>();
        for step in ["c1", "c2"] {
            let command = commands
                .iter()
                .rfind(|entry| entry["stepId"] == step)
                .unwrap();
            assert!(
                command["head"]
                    .as_str()
                    .unwrap()
                    .starts_with("Script running")
            );
            assert_ne!(command["head"], "OLD RUN\n");
            assert_ne!(command["head"], "NEW RUN\n");
        }
    }

    pub(super) fn codex_item(payload: Value) -> String {
        json!({"type":"response_item","payload":payload}).to_string() + "\n"
    }

    pub(super) fn codex_user(text: &str) -> String {
        codex_item(
            json!({"type":"message","role":"user","content":[{"type":"input_text","text":text}]}),
        )
    }

    pub(super) fn codex_say(text: &str) -> String {
        codex_item(
            json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}),
        )
    }

    pub(super) fn codex_exec(id: &str, command: &str) -> String {
        let cmd = serde_json::to_string(command).unwrap();
        codex_item(json!({
            "type":"custom_tool_call",
            "call_id":id,
            "name":"exec",
            "input":format!("text(await tools.exec_command({{cmd:{cmd}}}))")
        }))
    }

    pub(super) fn codex_turn(store: &mut crate::db::Store, t: &Transcript, lines: &[String]) {
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(store, t, &lines.concat(), false);
    }

    pub(super) fn codex_interrupt(store: &mut crate::db::Store) {
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":"Interrupt","session_id":"a"}));
        tx.commit().unwrap();
        finish_turns(&mut store.db, "m1", true).unwrap();
    }

    pub(super) fn codex_command_event_for(
        command: &str,
        process_id: Option<i64>,
        output: &str,
    ) -> String {
        let mut item = json!({
            "type":"CommandExecution",
            "command":["/bin/bash","-lc",command],
            "parsed_cmd":[{"type":"unknown","cmd":command}],
            "aggregated_output":output
        });
        if let Some(process_id) = process_id {
            item["process_id"] = json!(process_id);
        }
        json!({"type":"event_msg","payload":{"type":"item_completed","item":item}}).to_string()
            + "\n"
    }

    fn codex_command_event(process_id: Option<i64>, output: &str) -> String {
        codex_command_event_for("make check", process_id, output)
    }

    pub(super) fn codex_running_output(id: &str, cell: u32, process_id: Option<i64>) -> String {
        let output = match process_id {
            Some(process_id) => format!(
                "Script running with cell ID {cell}\n{}",
                json!({"session_id": process_id})
            ),
            None => {
                format!("Script running with cell ID {cell}\nWall time 5.3 seconds\nOutput:\n")
            }
        };
        codex_item(json!({
            "type":"custom_tool_call_output",
            "call_id":id,
            "output":output
        }))
    }

    fn codex_two_running_turns_fixture(
        c1_pid: Option<i64>,
        c2_pid: Option<i64>,
    ) -> (tempfile::TempDir, crate::db::Store, Transcript) {
        let (dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                codex_item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round one"}]})),
                codex_item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                codex_running_output("c1", 1, c1_pid),
                codex_item(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Running in background"}]})),
                codex_item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round two"}]})),
                codex_item(json!({"type":"custom_tool_call","call_id":"cx","name":"exec","input":"text(await tools.exec_command({cmd:\"ls\"}))"})),
                codex_item(json!({"type":"custom_tool_call_output","call_id":"cx","output":"src\n"})),
                codex_item(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Reviewed"}]})),
                codex_item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round three"}]})),
                codex_item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                codex_running_output("c2", 2, c2_pid),
                codex_item(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Also in background"}]})),
            ]
            .concat(),
            false,
        );
        (dir, store, t)
    }

    pub(super) fn last_command_entry(db: &Connection, step: &str) -> Value {
        entries(db)
            .into_iter()
            .rfind(|entry| entry["kind"] == "command" && entry["stepId"] == step)
            .unwrap()
    }

    #[test]
    fn codex_two_running_rows_across_intervening_turn_drop_both_completion_events() {
        for old_first in [true, false] {
            let (_dir, mut store, t) = codex_two_running_turns_fixture(None, None);
            let arrivals = if old_first {
                [
                    codex_command_event(Some(6891), "OLD RUN\n"),
                    codex_command_event(Some(7000), "NEW RUN\n"),
                ]
            } else {
                [
                    codex_command_event(Some(7000), "NEW RUN\n"),
                    codex_command_event(Some(6891), "OLD RUN\n"),
                ]
            };
            for line in arrivals {
                feed(&mut store, &t, &line, false);
            }
            for (step, cell) in [("c1", 1), ("c2", 2)] {
                let command = last_command_entry(&store.db, step);
                assert!(
                    command["head"]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!("Script running with cell ID {cell}")),
                    "old_first={old_first}, step={step}, head={}",
                    command["head"]
                );
                assert_ne!(command["head"], "OLD RUN\n");
                assert_ne!(command["head"], "NEW RUN\n");
            }
        }
    }

    #[test]
    fn codex_running_rows_with_a_process_id_still_match_their_own_completion_events() {
        for (c1_pid, c2_pid) in [(Some(6891), None), (None, Some(7000))] {
            for old_first in [true, false] {
                let (_dir, mut store, t) = codex_two_running_turns_fixture(c1_pid, c2_pid);
                let arrivals = if old_first {
                    [
                        codex_command_event(Some(6891), "OLD RUN\n"),
                        codex_command_event(Some(7000), "NEW RUN\n"),
                    ]
                } else {
                    [
                        codex_command_event(Some(7000), "NEW RUN\n"),
                        codex_command_event(Some(6891), "OLD RUN\n"),
                    ]
                };
                for line in arrivals {
                    feed(&mut store, &t, &line, false);
                }
                assert_eq!(
                    last_command_entry(&store.db, "c1")["head"],
                    "OLD RUN\n",
                    "c1_pid={c1_pid:?}, c2_pid={c2_pid:?}, old_first={old_first}"
                );
                assert_eq!(
                    last_command_entry(&store.db, "c2")["head"],
                    "NEW RUN\n",
                    "c1_pid={c1_pid:?}, c2_pid={c2_pid:?}, old_first={old_first}"
                );
            }
        }
    }

    #[test]
    fn codex_process_id_less_event_matches_single_running_row_and_drops_when_two_running_rows_exist()
     {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                codex_item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round one"}]})),
                codex_item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                codex_running_output("c1", 1, Some(6891)),
            ]
            .concat(),
            false,
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(None, "ONLY RUN\n"),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "c1")["head"], "ONLY RUN\n");

        let (_dir, mut store, t) = codex_two_running_turns_fixture(None, Some(7000));
        feed(
            &mut store,
            &t,
            &codex_command_event(None, "AMBIGUOUS\n"),
            false,
        );
        for (step, cell) in [("c1", 1), ("c2", 2)] {
            let command = last_command_entry(&store.db, step);
            assert!(
                command["head"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("Script running with cell ID {cell}"))
            );
            assert_ne!(command["head"], "AMBIGUOUS\n");
        }
    }

    #[test]
    fn codex_two_interrupted_running_rows_without_process_ids_drop_both_completion_events() {
        for old_first in [true, false] {
            let (_dir, mut store, t) = fixture_for(Cli::Codex);
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round one"),
                    codex_exec("c1", "make check"),
                    codex_running_output("c1", 1, None),
                ],
            );
            codex_interrupt(&mut store);
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round two"),
                    codex_exec("cx", "ls"),
                    codex_item(
                        json!({"type":"custom_tool_call_output","call_id":"cx","output":"src\n"}),
                    ),
                    codex_say("Reviewed"),
                ],
            );
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round three"),
                    codex_exec("c2", "make check"),
                    codex_running_output("c2", 2, None),
                ],
            );
            codex_interrupt(&mut store);
            let arrivals = if old_first {
                [
                    codex_command_event(Some(6891), "OLD RUN\n"),
                    codex_command_event(Some(7000), "NEW RUN\n"),
                ]
            } else {
                [
                    codex_command_event(Some(7000), "NEW RUN\n"),
                    codex_command_event(Some(6891), "OLD RUN\n"),
                ]
            };
            for line in arrivals {
                feed(&mut store, &t, &line, false);
            }
            for (step, cell) in [("c1", 1), ("c2", 2)] {
                let command = last_command_entry(&store.db, step);
                assert_eq!(command["interrupted"], true);
                assert!(
                    command["head"]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!("Script running with cell ID {cell}")),
                    "old_first={old_first}, step={step}, head={}",
                    command["head"]
                );
                assert_ne!(command["head"], "OLD RUN\n");
                assert_ne!(command["head"], "NEW RUN\n");
            }
        }
    }

    #[test]
    fn codex_later_retry_after_two_stale_running_rows_still_uses_its_event() {
        let (_dir, mut store, t) = codex_two_running_turns_fixture(None, None);
        feed(
            &mut store,
            &t,
            &[
                codex_item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round four"}]})),
                codex_item(json!({"type":"custom_tool_call","call_id":"cy","name":"exec","input":"text(await tools.exec_command({cmd:\"git status\"}))"})),
                codex_item(json!({"type":"custom_tool_call_output","call_id":"cy","output":"clean\n"})),
                codex_item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round five"}]})),
                codex_item(json!({"type":"custom_tool_call","call_id":"c3","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7705), "FIFTH FULL\n"),
            false,
        );
        for (step, cell) in [("c1", 1), ("c2", 2)] {
            let command = last_command_entry(&store.db, step);
            assert!(
                command["head"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("Script running with cell ID {cell}"))
            );
        }
        assert_eq!(last_command_entry(&store.db, "c3")["head"], "FIFTH FULL\n");
    }

    #[test]
    fn codex_late_entry_in_an_earlier_turn_does_not_make_non_adjacent_turns_adjacent() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let other_done = json!({
            "type":"event_msg",
            "payload":{"type":"item_completed","item":{
                "type":"CommandExecution",
                "process_id":6800,
                "command":["/bin/bash","-lc","sleep 5"],
                "parsed_cmd":[{"type":"unknown","cmd":"sleep 5"}],
                "aggregated_output":"OTHER DONE\n"
            }}
        })
        .to_string()
            + "\n";
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("c1", "make check"),
                codex_running_output("c1", 1, None),
                codex_exec("other", "sleep 5"),
                codex_running_output("other", 2, None),
                codex_say("Running in background"),
                codex_user("Round two"),
                codex_exec("cx", "ls"),
                codex_item(
                    json!({"type":"custom_tool_call_output","call_id":"cx","output":"src\n"}),
                ),
                codex_say("Reviewed"),
                codex_user("Round three"),
                codex_exec("c2", "make check"),
            ],
        );
        feed(&mut store, &t, &other_done, false);
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7705), "THIRD FULL\n"),
            false,
        );
        assert_eq!(
            last_command_entry(&store.db, "other")["head"],
            "OTHER DONE\n"
        );
        assert_eq!(last_command_entry(&store.db, "c2")["head"], "THIRD FULL\n");
    }

    #[test]
    fn codex_background_run_after_ambiguous_running_rows_finish_shows_its_own_result() {
        for event_pid in [Some(7300), None] {
            let (_dir, mut store, t) = codex_two_running_turns_fixture(None, None);
            for line in [
                codex_command_event(Some(6891), "OLD RUN\n"),
                codex_command_event(Some(7000), "NEW RUN\n"),
            ] {
                feed(&mut store, &t, &line, false);
            }
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round four"),
                    codex_exec("cy", "ls"),
                    codex_item(
                        json!({"type":"custom_tool_call_output","call_id":"cy","output":"src\n"}),
                    ),
                    codex_say("Reviewed"),
                ],
            );
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round five"),
                    codex_exec("cz", "ls"),
                    codex_item(
                        json!({"type":"custom_tool_call_output","call_id":"cz","output":"src\n"}),
                    ),
                    codex_say("Reviewed"),
                ],
            );
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round six"),
                    codex_exec("c3", "make check"),
                    codex_running_output("c3", 3, None),
                    codex_say("Background"),
                ],
            );
            feed(
                &mut store,
                &t,
                &codex_command_event(event_pid, "THIRD RUN\n"),
                false,
            );
            for (step, cell) in [("c1", 1), ("c2", 2)] {
                let command = last_command_entry(&store.db, step);
                assert!(
                    command["head"]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!("Script running with cell ID {cell}")),
                    "event_pid={event_pid:?}, step={step}, head={}",
                    command["head"]
                );
            }
            assert_eq!(
                last_command_entry(&store.db, "c3")["head"],
                "THIRD RUN\n",
                "event_pid={event_pid:?}"
            );
        }
    }

    #[test]
    fn codex_background_run_while_only_one_of_two_ambiguous_events_arrived_still_drops() {
        let (_dir, mut store, t) = codex_two_running_turns_fixture(None, None);
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(6891), "FIRST RUN\n"),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round four"),
                codex_exec("c3", "make check"),
                codex_running_output("c3", 3, None),
                codex_say("Background"),
            ],
        );
        for line in [
            codex_command_event(Some(7000), "SECOND RUN\n"),
            codex_command_event(Some(7300), "THIRD RUN\n"),
        ] {
            feed(&mut store, &t, &line, false);
        }
        for (step, cell) in [("c1", 1), ("c2", 2), ("c3", 3)] {
            let command = last_command_entry(&store.db, step);
            assert!(
                command["head"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("Script running with cell ID {cell}")),
                "step={step}, head={}",
                command["head"]
            );
        }
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round five"),
                codex_exec("c4", "make check"),
                codex_running_output("c4", 4, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7400), "FOURTH RUN\n"),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "c4")["head"], "FOURTH RUN\n");
    }

    #[test]
    fn codex_background_rerun_after_interrupted_running_row_drops_ambiguous_completions() {
        for gap in [false, true] {
            for old_first in [true, false] {
                let (_dir, mut store, t) = fixture_for(Cli::Codex);
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("Round one"),
                        codex_exec("c1", "make check"),
                        codex_running_output("c1", 1, None),
                    ],
                );
                codex_interrupt(&mut store);
                if gap {
                    codex_turn(
                        &mut store,
                        &t,
                        &[
                            codex_user("Skip a round"),
                            codex_exec("cx", "ls"),
                            codex_item(
                                json!({"type":"custom_tool_call_output","call_id":"cx","output":"src\n"}),
                            ),
                            codex_say("Reviewed"),
                        ],
                    );
                }
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("Run again"),
                        codex_exec("c2", "make check"),
                        codex_running_output("c2", 2, None),
                        codex_say("Background"),
                    ],
                );
                let arrivals = if old_first {
                    [
                        codex_command_event(Some(6891), "OLD RUN\n"),
                        codex_command_event(Some(7000), "NEW RUN\n"),
                    ]
                } else {
                    [
                        codex_command_event(Some(7000), "NEW RUN\n"),
                        codex_command_event(Some(6891), "OLD RUN\n"),
                    ]
                };
                for line in arrivals {
                    feed(&mut store, &t, &line, false);
                }
                let c1 = last_command_entry(&store.db, "c1");
                let c2 = last_command_entry(&store.db, "c2");
                assert_eq!(c1["interrupted"], true, "gap={gap}, old_first={old_first}");
                assert!(
                    c1["head"]
                        .as_str()
                        .unwrap()
                        .starts_with("Script running with cell ID 1"),
                    "gap={gap}, old_first={old_first}, c1={c1}"
                );
                assert!(
                    c2["head"]
                        .as_str()
                        .unwrap()
                        .starts_with("Script running with cell ID 2"),
                    "gap={gap}, old_first={old_first}, c2={c2}"
                );
                assert_ne!(c2["head"], "OLD RUN\n");

                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("Third time"),
                        codex_exec("c3", "make check"),
                        codex_running_output("c3", 3, None),
                        codex_say("Background"),
                    ],
                );
                feed(
                    &mut store,
                    &t,
                    &codex_command_event(Some(7300), "THIRD RUN\n"),
                    false,
                );
                assert_eq!(
                    last_command_entry(&store.db, "c3")["head"],
                    "THIRD RUN\n",
                    "gap={gap}, old_first={old_first}"
                );
            }
        }
    }

    #[test]
    fn codex_late_event_for_interrupted_running_row_after_foreground_retry_retires_stale_run() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("c1", "make check"),
                codex_running_output("c1", 1, None),
            ],
        );
        codex_interrupt(&mut store);
        let completed_c2 = codex_item(json!({
            "type":"custom_tool_call_output",
            "call_id":"c2",
            "output":[
                {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                {"type":"input_text","text":json!({
                    "chunk_id":"5cfba1",
                    "wall_time_seconds":1.0,
                    "session_id":7000,
                    "original_token_count":14,
                    "output":"SECOND\n"
                }).to_string()}
            ]
        }));
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round two"),
                codex_exec("c2", "make check"),
                completed_c2,
                codex_command_event(Some(7000), "SECOND FULL\n"),
                codex_command_event(Some(6891), "OLD RUN\n"),
            ],
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round three"),
                codex_exec("c3", "make check"),
                codex_running_output("c3", 3, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7300), "THIRD RUN\n"),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "c1")["interrupted"], true);
        assert_eq!(last_command_entry(&store.db, "c2")["head"], "SECOND FULL\n");
        assert_eq!(last_command_entry(&store.db, "c3")["head"], "THIRD RUN\n");
    }

    #[test]
    fn codex_background_then_foreground_interrupt_drops_all_twelve_ambiguous_combinations() {
        for place in ["same", "next", "gap"] {
            for order in ["old,new", "new,old", "new only", "old only"] {
                let (_dir, mut store, t) = fixture_for(Cli::Codex);
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("Round one"),
                        codex_exec("c1", "make check"),
                        codex_running_output("c1", 1, None),
                        codex_say("Background"),
                    ],
                );
                match place {
                    "same" => {
                        feed(&mut store, &t, &codex_exec("c2", "make check"), false);
                    }
                    "next" => {
                        codex_turn(
                            &mut store,
                            &t,
                            &[codex_user("Run again"), codex_exec("c2", "make check")],
                        );
                    }
                    _ => {
                        codex_turn(
                            &mut store,
                            &t,
                            &[
                                codex_user("Skip a round"),
                                codex_exec("cx", "ls"),
                                codex_item(
                                    json!({"type":"custom_tool_call_output","call_id":"cx","output":"src\n"}),
                                ),
                                codex_say("Reviewed"),
                            ],
                        );
                        codex_turn(
                            &mut store,
                            &t,
                            &[codex_user("Run again"), codex_exec("c2", "make check")],
                        );
                    }
                }
                codex_interrupt(&mut store);
                if place == "gap" {
                    let tx = store.db.transaction().unwrap();
                    let turn_of = |tool: &str| -> String {
                        tx.query_row(
                            "SELECT turn FROM transcript_tools WHERE session=? AND tool=?",
                            params![t.session, tool],
                            |row| row.get(0),
                        )
                        .unwrap()
                    };
                    let c1_turn = turn_of("c1");
                    let c2_turn = turn_of("c2");
                    assert!(
                        !turns_are_adjacent(&tx, &t.session, &c1_turn, &c2_turn).unwrap(),
                        "order={order}"
                    );
                    assert!(
                        !turns_are_adjacent(&tx, &t.session, &c2_turn, &c1_turn).unwrap(),
                        "order={order}"
                    );
                    assert!(
                        !matches!(
                            classify_unmatched_competition(
                                &tx,
                                CommandGroup {
                                    session: &t.session,
                                    command: "make check",
                                    codex_turn: ""
                                },
                                "c2",
                                &c2_turn,
                                ProcessIdFilter::WithoutProcessId,
                            )
                            .unwrap(),
                            Competition::None
                        ),
                        "order={order}"
                    );
                }
                let old = codex_command_event(Some(6891), "OLD RUN\n");
                let new = codex_command_event(Some(7000), "NEW RUN\n");
                let events = match order {
                    "old,new" => vec![old, new],
                    "new,old" => vec![new, old],
                    "new only" => vec![new],
                    _ => vec![old],
                };
                for event in events {
                    feed(&mut store, &t, &event, false);
                }
                let c1 = last_command_entry(&store.db, "c1");
                let c2 = last_command_entry(&store.db, "c2");
                if place == "same" {
                    assert_eq!(c1["interrupted"], true, "place={place}, order={order}");
                } else {
                    assert_eq!(c1.get("interrupted"), None, "place={place}, order={order}");
                }
                assert!(
                    c1["head"]
                        .as_str()
                        .unwrap()
                        .starts_with("Script running with cell ID 1"),
                    "place={place}, order={order}, c1={c1}"
                );
                assert_eq!(c2["interrupted"], true, "place={place}, order={order}");
                assert_eq!(c2["head"], "", "place={place}, order={order}, c2={c2}");

                if matches!(order, "old,new" | "new,old") {
                    codex_turn(
                        &mut store,
                        &t,
                        &[
                            codex_user("Third time"),
                            codex_exec("c3", "make check"),
                            codex_running_output("c3", 3, None),
                            codex_say("Background"),
                        ],
                    );
                    feed(
                        &mut store,
                        &t,
                        &codex_command_event(Some(7300), "THIRD RUN\n"),
                        false,
                    );
                    assert_eq!(
                        last_command_entry(&store.db, "c3")["head"],
                        "THIRD RUN\n",
                        "place={place}, order={order}"
                    );
                }
            }
        }
    }

    #[test]
    fn codex_interrupted_foreground_retry_after_previous_run_completed_keeps_its_result() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("c1", "make check"),
                codex_running_output("c1", 1, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(6891), "FIRST RUN\n"),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[codex_user("Round two"), codex_exec("c2", "make check")],
        );
        codex_interrupt(&mut store);
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7000), "SECOND RUN\n"),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "c1")["head"], "FIRST RUN\n");
        assert_eq!(last_command_entry(&store.db, "c2")["head"], "SECOND RUN\n");
        assert_eq!(last_command_entry(&store.db, "c2").get("interrupted"), None);

        let (_dir, mut store, t) = codex_two_running_turns_fixture(None, None);
        for line in [
            codex_command_event(Some(6891), "OLD RUN\n"),
            codex_command_event(Some(7000), "NEW RUN\n"),
        ] {
            feed(&mut store, &t, &line, false);
        }
        codex_turn(
            &mut store,
            &t,
            &[codex_user("Round four"), codex_exec("c3", "make check")],
        );
        codex_interrupt(&mut store);
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7300), "THIRD RUN\n"),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "c3")["head"], "THIRD RUN\n");
        assert_eq!(last_command_entry(&store.db, "c3").get("interrupted"), None);
    }

    #[test]
    fn codex_stale_running_row_retires_when_foreground_retry_consumes_its_own_event() {
        let completed_c2 = codex_item(json!({
            "type":"custom_tool_call_output",
            "call_id":"c2",
            "output":[
                {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                {"type":"input_text","text":json!({
                    "chunk_id":"5cfba1",
                    "wall_time_seconds":1.0,
                    "session_id":7000,
                    "original_token_count":14,
                    "output":"NEW RUN\n"
                }).to_string()}
            ]
        }));
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("c1", "make check"),
                codex_running_output("c1", 1, None),
                codex_say("Background"),
            ],
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round two"),
                codex_exec("c2", "make check"),
                codex_command_event(Some(6891), "OLD RUN\n"),
                completed_c2.clone(),
                codex_command_event(Some(7000), "NEW FULL\n"),
                codex_say("Done"),
            ],
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round three"),
                codex_exec("c3", "make check"),
                codex_running_output("c3", 3, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7300), "THIRD RUN\n"),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[codex_user("Round four"), codex_exec("c4", "make check")],
        );
        codex_interrupt(&mut store);
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7400), "FOURTH RUN\n"),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "c2")["head"], "NEW FULL\n");
        assert_eq!(last_command_entry(&store.db, "c3")["head"], "THIRD RUN\n");
        assert_eq!(last_command_entry(&store.db, "c4")["head"], "FOURTH RUN\n");

        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("c1", "make check"),
                codex_running_output("c1", 1, None),
                codex_say("Background"),
            ],
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round two"),
                codex_exec("c2", "make check"),
                codex_command_event(Some(7000), "NEW FULL\n"),
                completed_c2,
                codex_say("Done"),
            ],
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round three"),
                codex_exec("c3", "make check"),
                codex_running_output("c3", 3, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(6891), "OLD RUN\n"),
            false,
        );
        assert!(
            last_command_entry(&store.db, "c3")["head"]
                .as_str()
                .unwrap()
                .starts_with("Script running with cell ID 3")
        );
    }

    #[test]
    fn codex_foreground_nosid_completion_does_not_clear_ambiguous_background_cohort() {
        let fg_output = |id: &str, with_sid: bool, text: &str| {
            if with_sid {
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":id,
                    "output":[
                        {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                        {"type":"input_text","text":json!({
                            "chunk_id":"5cfba1",
                            "wall_time_seconds":1.0,
                            "session_id":7300,
                            "original_token_count":14,
                            "output":text
                        }).to_string()}
                    ]
                }))
            } else {
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":id,
                    "output":format!("Script completed\nWall time 1.2 seconds\nOutput:\n{text}")
                }))
            }
        };
        for with_sid in [false, true] {
            for say_before_event in [false, true] {
                let (_dir, mut store, t) = codex_two_running_turns_fixture(None, None);
                feed(
                    &mut store,
                    &t,
                    &codex_command_event(Some(6891), "OLD RUN\n"),
                    false,
                );
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("Round four"),
                        codex_exec("cx1", "ls"),
                        codex_item(
                            json!({"type":"custom_tool_call_output","call_id":"cx1","output":"src\n"}),
                        ),
                        codex_say("Reviewed"),
                    ],
                );
                let mut turn5 = vec![
                    codex_user("Round five"),
                    codex_exec("c3", "make check"),
                    fg_output("c3", with_sid, "THIRD OUT\n"),
                ];
                if say_before_event {
                    turn5.push(codex_say("Done"));
                    turn5.push(codex_command_event(Some(7300), "THIRD EVENT\n"));
                } else {
                    turn5.push(codex_command_event(Some(7300), "THIRD EVENT\n"));
                    turn5.push(codex_say("Done"));
                }
                codex_turn(&mut store, &t, &turn5);
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("Round six"),
                        codex_exec("cx2", "ls"),
                        codex_item(
                            json!({"type":"custom_tool_call_output","call_id":"cx2","output":"src\n"}),
                        ),
                        codex_say("Reviewed"),
                    ],
                );
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("Round seven"),
                        codex_exec("c4", "make check"),
                        codex_running_output("c4", 4, None),
                        codex_say("Background"),
                    ],
                );
                feed(
                    &mut store,
                    &t,
                    &codex_command_event(Some(7000), "NEW RUN\n"),
                    false,
                );
                let c3 = last_command_entry(&store.db, "c3");
                let c4 = last_command_entry(&store.db, "c4");
                assert!(
                    c4["head"]
                        .as_str()
                        .unwrap()
                        .starts_with("Script running with cell ID 4"),
                    "with_sid={with_sid}, say_before_event={say_before_event}, c4={c4}"
                );
                assert_ne!(c4["head"], "NEW RUN\n");
                if with_sid {
                    assert_eq!(c3["head"], "THIRD EVENT\n");
                } else {
                    assert!(
                        c3["head"].as_str().unwrap().starts_with("Script completed"),
                        "say_before_event={say_before_event}, c3={c3}"
                    );
                }
            }
        }

        let (_dir, mut store, t) = codex_two_running_turns_fixture(None, None);
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(6891), "OLD RUN\n"),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round four"),
                codex_exec("c3", "make check"),
                fg_output("c3", false, "THIRD OUT\n"),
                codex_command_event(Some(7300), "THIRD EVENT\n"),
                codex_say("Done"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7000), "NEW RUN\n"),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round five"),
                codex_exec("c4", "make check"),
                codex_running_output("c4", 4, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7400), "FOURTH RUN\n"),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "c4")["head"], "FOURTH RUN\n");
    }

    #[test]
    fn codex_interrupted_foreground_row_does_not_prematurely_clear_background_cohort() {
        let (_dir, mut store, t) = codex_two_running_turns_fixture(None, None);
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(6891), "FIRST RUN\n"),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[codex_user("Round four"), codex_exec("c3", "make check")],
        );
        codex_interrupt(&mut store);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round five"),
                codex_exec("c4", "make check"),
                codex_running_output("c4", 4, None),
                codex_say("Background"),
            ],
        );
        for line in [
            codex_command_event(Some(7300), "THIRD RUN\n"),
            codex_command_event(Some(7400), "FOURTH RUN\n"),
        ] {
            feed(&mut store, &t, &line, false);
        }
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round six"),
                codex_exec("c5", "make check"),
                codex_running_output("c5", 5, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7000), "SECOND RUN\n"),
            false,
        );
        assert!(
            last_command_entry(&store.db, "c5")["head"]
                .as_str()
                .unwrap()
                .starts_with("Script running with cell ID 5")
        );

        let (_dir, mut store, t) = codex_two_running_turns_fixture(None, None);
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(6891), "FIRST RUN\n"),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[codex_user("Round four"), codex_exec("c3", "make check")],
        );
        codex_interrupt(&mut store);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round five"),
                codex_exec("c4", "make check"),
                codex_running_output("c4", 4, None),
                codex_say("Background"),
            ],
        );
        for line in [
            codex_command_event(Some(7300), "THIRD RUN\n"),
            codex_command_event(Some(7000), "SECOND RUN\n"),
            codex_command_event(Some(7400), "FOURTH RUN\n"),
        ] {
            feed(&mut store, &t, &line, false);
        }
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round six"),
                codex_exec("c5", "make check"),
                codex_running_output("c5", 5, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7500), "FIFTH RUN\n"),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "c5")["head"], "FIFTH RUN\n");
    }

    #[test]
    fn codex_background_then_adjacent_foreground_completed_drops_nosid_and_keeps_sid() {
        let fg_output = |id: &str, with_sid: bool| {
            if with_sid {
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":id,
                    "output":[
                        {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                        {"type":"input_text","text":json!({
                            "chunk_id":"5cfba1",
                            "wall_time_seconds":1.0,
                            "session_id":7000,
                            "original_token_count":14,
                            "output":"FG OUT\n"
                        }).to_string()}
                    ]
                }))
            } else {
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":id,
                    "output":"Script completed\nWall time 1.2 seconds\nOutput:\nFG OUT\n"
                }))
            }
        };
        for with_sid in [false, true] {
            for order in ["old,own", "own,old", "own only", "old only"] {
                let (_dir, mut store, t) = fixture_for(Cli::Codex);
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("Round one"),
                        codex_exec("c1", "make check"),
                        codex_running_output("c1", 1, None),
                        codex_say("Background"),
                    ],
                );
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("Run again"),
                        codex_exec("c2", "make check"),
                        fg_output("c2", with_sid),
                        codex_say("Done"),
                    ],
                );
                let old = codex_command_event(Some(6891), "OLD RUN\n");
                let own = codex_command_event(Some(7000), "FG EVENT\n");
                let events = match order {
                    "old,own" => vec![old, own],
                    "own,old" => vec![own, old],
                    "own only" => vec![own],
                    _ => vec![old],
                };
                for event in events {
                    feed(&mut store, &t, &event, false);
                }
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("Skip a round"),
                        codex_exec("cx", "ls"),
                        codex_item(
                            json!({"type":"custom_tool_call_output","call_id":"cx","output":"src\n"}),
                        ),
                        codex_say("Reviewed"),
                    ],
                );
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("Round five"),
                        codex_exec("c3", "make check"),
                        codex_running_output("c3", 3, None),
                        codex_say("Background"),
                        codex_command_event(Some(7300), "THIRD RUN\n"),
                    ],
                );
                let c1 = last_command_entry(&store.db, "c1");
                let c2 = last_command_entry(&store.db, "c2");
                let c3 = last_command_entry(&store.db, "c3");
                assert_ne!(
                    c1["head"], "FG EVENT\n",
                    "with_sid={with_sid}, order={order}, c1={c1}"
                );
                if !with_sid {
                    assert!(
                        c1["head"]
                            .as_str()
                            .unwrap()
                            .starts_with("Script running with cell ID 1"),
                        "order={order}, c1={c1}"
                    );
                    assert!(
                        c2["head"].as_str().unwrap().starts_with("Script completed"),
                        "order={order}, c2={c2}"
                    );
                    if matches!(order, "old,own" | "own,old") {
                        assert_eq!(c3["head"], "THIRD RUN\n", "order={order}");
                    } else {
                        assert!(
                            c3["head"]
                                .as_str()
                                .unwrap()
                                .starts_with("Script running with cell ID 3"),
                            "order={order}, c3={c3}"
                        );
                    }
                } else {
                    match order {
                        "old,own" | "own,old" => {
                            assert_eq!(c1["head"], "OLD RUN\n", "order={order}");
                            assert_eq!(c2["head"], "FG EVENT\n", "order={order}");
                            assert_eq!(c3["head"], "THIRD RUN\n", "order={order}");
                        }
                        "own only" => {
                            assert!(
                                c1["head"]
                                    .as_str()
                                    .unwrap()
                                    .starts_with("Script running with cell ID 1"),
                                "order={order}"
                            );
                            assert_eq!(c2["head"], "FG EVENT\n", "order={order}");
                            assert!(
                                c3["head"]
                                    .as_str()
                                    .unwrap()
                                    .starts_with("Script running with cell ID 3"),
                                "order={order}"
                            );
                        }
                        _ => {
                            assert_eq!(c1["head"], "OLD RUN\n", "order={order}");
                            assert!(
                                c2["head"].as_str().unwrap().starts_with("Script completed"),
                                "order={order}"
                            );
                            assert_eq!(c3["head"], "THIRD RUN\n", "order={order}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn codex_adjacent_dropped_command_retires_cohort_across_transitions() {
        let nosid_done = |id: &str| {
            codex_item(json!({
                "type":"custom_tool_call_output",
                "call_id":id,
                "output":"Script completed\nWall time 1.2 seconds\nOutput:\nNEW OUT\n"
            }))
        };
        for mode in ["running", "nosid_done", "interrupted", "double_drop"] {
            let (_dir, mut store, t) = fixture_for(Cli::Codex);
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round one"),
                    codex_exec("c1", "make check"),
                    codex_running_output("c1", 1, None),
                    codex_say("Background"),
                ],
            );
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round two"),
                    codex_exec("c2", "make check"),
                    codex_command_event(Some(6891), "OLD RUN\n"),
                ],
            );
            match mode {
                "running" => {
                    feed(
                        &mut store,
                        &t,
                        &[
                            codex_running_output("c2", 2, None),
                            codex_say("Background"),
                            codex_command_event(Some(7000), "NEW RUN\n"),
                        ]
                        .concat(),
                        false,
                    );
                }
                "nosid_done" => {
                    feed(
                        &mut store,
                        &t,
                        &[
                            nosid_done("c2"),
                            codex_command_event(Some(7000), "NEW RUN\n"),
                            codex_say("Done"),
                        ]
                        .concat(),
                        false,
                    );
                }
                "interrupted" => {
                    codex_interrupt(&mut store);
                    feed(
                        &mut store,
                        &t,
                        &codex_command_event(Some(7000), "NEW RUN\n"),
                        false,
                    );
                }
                _ => {
                    feed(
                        &mut store,
                        &t,
                        &[
                            codex_command_event(Some(7000), "NEW RUN\n"),
                            nosid_done("c2"),
                            codex_say("Done"),
                        ]
                        .concat(),
                        false,
                    );
                }
            }
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round three"),
                    codex_exec("c3", "make check"),
                    codex_running_output("c3", 3, None),
                    codex_say("Background"),
                ],
            );
            feed(
                &mut store,
                &t,
                &codex_command_event(Some(7300), "THIRD RUN\n"),
                false,
            );
            assert_eq!(
                last_command_entry(&store.db, "c3")["head"],
                "THIRD RUN\n",
                "mode={mode}"
            );
        }
    }

    #[test]
    fn codex_two_non_running_interrupted_rows_do_not_leave_dropped_count_for_later_background_cohort()
     {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("c1", "make check"),
                codex_exec("c2", "make check"),
            ],
        );
        codex_interrupt(&mut store);
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(6891), "STRAY OLD\n"),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round two"),
                codex_exec("c3", "make check"),
                codex_running_output("c3", 3, None),
                codex_say("Background"),
            ],
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round three"),
                codex_exec("c4", "make check"),
                codex_running_output("c4", 4, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7300), "THIRD RUN\n"),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round four"),
                codex_exec("c5", "make check"),
                codex_running_output("c5", 5, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7400), "FOURTH RUN\n"),
            false,
        );
        assert!(
            last_command_entry(&store.db, "c5")["head"]
                .as_str()
                .unwrap()
                .starts_with("Script running with cell ID 5")
        );
    }

    #[test]
    fn codex_no_pid_events_do_not_retire_cohort_containing_process_id_row() {
        let (_dir, mut store, t) = codex_two_running_turns_fixture(Some(6891), None);
        for line in [
            codex_command_event(None, "STRAY 1\n"),
            codex_command_event(None, "STRAY 2\n"),
        ] {
            feed(&mut store, &t, &line, false);
        }
        for line in [
            codex_command_event(Some(6891), "FIRST RUN\n"),
            codex_command_event(Some(7000), "SECOND RUN\n"),
        ] {
            feed(&mut store, &t, &line, false);
        }
        assert_eq!(last_command_entry(&store.db, "c1")["head"], "FIRST RUN\n");
        assert_eq!(last_command_entry(&store.db, "c2")["head"], "SECOND RUN\n");
    }

    pub(super) fn task_started(turn: &str) -> String {
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":turn}}).to_string()
            + "\n"
    }

    fn completion_in_turn(turn: Option<&str>, pid: i64, output: &str) -> String {
        let event = codex_command_event(Some(pid), output);
        let Some(turn) = turn else { return event };
        let mut event: Value = serde_json::from_str(&event).unwrap();
        event["payload"]["turn_id"] = json!(turn);
        event.to_string() + "\n"
    }

    #[test]
    fn codex_same_turn_foreground_then_background_uses_the_event_turn_id() {
        for (event_turn, foreground_event, expect_background) in [
            (Some("B"), None, true),
            (None, None, false),
            (None, Some(Some("B")), true),
            (None, Some(None), true),
        ] {
            let (_dir, mut store, t) = fixture_for(Cli::Codex);
            codex_turn(
                &mut store,
                &t,
                &[
                    task_started("B"),
                    codex_user("One round"),
                    codex_exec("c0", "make check"),
                    codex_item(
                        json!({"type":"custom_tool_call_output","call_id":"c0","output":"ZERO OUT"}),
                    ),
                    codex_say("One more run"),
                    if let Some(turn) = foreground_event {
                        completion_in_turn(turn, 6000, "from c0")
                    } else {
                        String::new()
                    },
                    codex_exec("c1", "make check"),
                    codex_running_output("c1", 1, None),
                    codex_say("Background"),
                    completion_in_turn(event_turn, 6891, "from c1"),
                ],
            );
            assert_eq!(last_command_entry(&store.db, "c0")["head"], "ZERO OUT");
            let c1 = last_command_entry(&store.db, "c1");
            if expect_background {
                assert_eq!(c1["head"], "from c1");
            } else {
                assert!(
                    c1["head"]
                        .as_str()
                        .unwrap()
                        .starts_with("Script running with cell ID 1")
                );
            }
        }
    }

    fn codex_finished_foreground(id: &str) -> [String; 3] {
        [
            codex_exec(id, "make check"),
            codex_item(json!({"type":"custom_tool_call_output","call_id":id,"output":id})),
            codex_say("Done"),
        ]
    }

    #[test]
    fn codex_ambiguous_event_before_call_output_preserves_the_identified_result() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let mut lines = vec![task_started("B"), codex_user("Rerun")];
        lines.extend(codex_finished_foreground("f0"));
        lines.extend([
            codex_exec("c1", "make check"),
            completion_in_turn(None, 9100, "from f0"),
            codex_say("Waiting for results"),
            codex_item(
                json!({"type":"custom_tool_call_output","call_id":"c1","output":"definitive c1"}),
            ),
            completion_in_turn(Some("B"), 9101, "late event"),
        ]);
        codex_turn(&mut store, &t, &lines);
        let heads: Vec<_> = result_entries(&store.db)
            .into_iter()
            .filter(|entry| entry["stepId"] == "c1")
            .map(|entry| entry["head"].clone())
            .collect();
        assert_eq!(heads, [json!("definitive c1")]);
    }

    #[test]
    fn codex_interrupt_while_waiting_for_call_output_shows_an_empty_interrupted_step() {
        for interruption in [
            codex_turn_aborted(),
            codex_user("Next round"),
            codex_item(
                json!({"type":"custom_tool_call_output","call_id":"c1","output":"aborted by user after 9.1s"}),
            ),
        ] {
            let (_dir, mut store, t) = fixture_for(Cli::Codex);
            let mut lines = vec![task_started("B"), codex_user("Rerun")];
            lines.extend(codex_finished_foreground("f0"));
            lines.extend([
                codex_exec("c1", "make check"),
                completion_in_turn(None, 9100, "from f0"),
                interruption,
            ]);
            codex_turn(&mut store, &t, &lines);
            let entry = last_command_entry(&store.db, "c1");
            assert_eq!(entry["interrupted"], true);
            assert_eq!(entry["head"], "");
        }
    }

    #[test]
    fn codex_numbered_foreground_events_do_not_retire_later_background_runs() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let mut lines = vec![task_started("B"), codex_user("One round")];
        for id in ["f0", "f1", "f2"] {
            lines.extend(codex_finished_foreground(id));
        }
        lines.extend([
            completion_in_turn(Some("B"), 9000, "from f0"),
            completion_in_turn(Some("B"), 9001, "from f1"),
        ]);
        for (id, cell) in [("c1", 1), ("c2", 2), ("c3", 3)] {
            lines.extend([
                codex_exec(id, "make check"),
                codex_running_output(id, cell, None),
                codex_say("Background"),
            ]);
            if id == "c2" {
                lines.push(completion_in_turn(Some("B"), 9002, "from c1"));
            }
        }
        lines.extend([
            completion_in_turn(Some("B"), 9003, "from c2"),
            completion_in_turn(Some("B"), 9004, "from c3"),
        ]);
        codex_turn(&mut store, &t, &lines);
        for (id, cell) in [("c1", 1), ("c2", 2), ("c3", 3)] {
            let history = result_entries(&store.db);
            let mut step = history.iter().filter(|entry| entry["stepId"] == id);
            let output = step.next().unwrap()["head"].as_str().unwrap();
            assert_eq!(
                output.lines().next(),
                Some(format!("Script running with cell ID {cell}").as_str())
            );
            assert!(step.next().is_none(), "{id} received another run's result");
        }
    }

    #[test]
    fn codex_retired_foreground_in_another_turn_cannot_hide_a_numbered_background_result() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let mut first = vec![task_started("A"), codex_user("Previous round")];
        first.extend(codex_finished_foreground("old"));
        codex_turn(&mut store, &t, &first);

        let mut second = vec![task_started("B"), codex_user("Current round")];
        second.extend(codex_finished_foreground("fg"));
        second.extend([
            codex_exec("bg", "make check"),
            codex_running_output("bg", 1, None),
            codex_say("Background"),
            completion_in_turn(Some("B"), 7000, "from bg"),
        ]);
        codex_turn(&mut store, &t, &second);
        assert_eq!(last_command_entry(&store.db, "bg")["head"], "from bg");
    }

    #[test]
    fn codex_numbered_foreground_event_after_a_turnless_event_keeps_the_foreground_output() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let mut lines = vec![task_started("A"), codex_user("Rerun in foreground")];
        lines.extend(codex_finished_foreground("f0"));
        lines.extend(codex_finished_foreground("c2"));
        lines.extend([
            completion_in_turn(None, 9100, "from c2"),
            completion_in_turn(Some("A"), 9101, "from f0"),
        ]);
        codex_turn(&mut store, &t, &lines);
        assert_eq!(last_command_entry(&store.db, "c2")["head"], "c2");
        assert!(
            entries(&store.db)
                .iter()
                .all(|entry| entry["head"] != "from c2" && entry["head"] != "from f0")
        );
    }

    #[test]
    fn codex_intervening_numbered_event_cannot_reassign_a_background_result() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let mut first = vec![task_started("A"), codex_user("Previous round")];
        first.extend(codex_finished_foreground("old"));
        codex_turn(&mut store, &t, &first);
        let mut second = vec![task_started("B"), codex_user("Current round")];
        second.extend(codex_finished_foreground("fg"));
        second.extend([
            codex_exec("bg", "make check"),
            codex_running_output("bg", 1, None),
            codex_say("Background"),
            completion_in_turn(None, 9100, "from bg"),
            completion_in_turn(Some("A"), 9101, "from old"),
            completion_in_turn(Some("B"), 9102, "from fg"),
        ]);
        codex_turn(&mut store, &t, &second);
        let heads: Vec<_> = result_entries(&store.db)
            .into_iter()
            .filter(|entry| entry["stepId"] == "bg")
            .collect();
        assert_eq!(heads.len(), 1, "{heads:?}");
        assert!(
            heads[0]["head"]
                .as_str()
                .unwrap()
                .starts_with("Script running with cell ID 1")
        );
    }

    #[test]
    fn codex_completions_account_for_all_retired_foreground_calls() {
        for event_turn in [Some("B"), None] {
            let (_dir, mut store, t) = fixture_for(Cli::Codex);
            let mut lines = vec![task_started("B"), codex_user("One round")];
            for id in ["first", "second"] {
                lines.extend(codex_finished_foreground(id));
            }
            lines.extend([
                completion_in_turn(event_turn, 6000, "first"),
                completion_in_turn(event_turn, 6001, "second"),
                codex_exec("bg", "make check"),
                codex_running_output("bg", 1, None),
                codex_say("Background"),
                completion_in_turn(None, 6891, "from bg"),
            ]);
            codex_turn(&mut store, &t, &lines);
            assert_eq!(last_command_entry(&store.db, "bg")["head"], "from bg");
        }
    }

    #[test]
    fn codex_numbered_event_after_an_ambiguous_turnless_result_cannot_reuse_the_background_step() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                task_started("B"),
                codex_user("One round"),
                codex_exec("c0", "make check"),
                codex_item(
                    json!({"type":"custom_tool_call_output","call_id":"c0","output":"ZERO OUT"}),
                ),
                codex_say("One more run"),
                codex_exec("c1", "make check"),
                codex_running_output("c1", 1, None),
                codex_say("Background"),
                completion_in_turn(None, 6891, "from c1"),
                completion_in_turn(Some("B"), 6000, "from c0"),
            ],
        );
        assert!(
            entries(&store.db)
                .iter()
                .all(|e| e["stepId"] != "c1" || e["head"] != "from c0")
        );
    }

    fn codex_background_turn(
        store: &mut crate::db::Store,
        t: &Transcript,
        id: &str,
        cell: u32,
        turn: Option<&str>,
    ) {
        codex_turn(
            store,
            t,
            &[
                turn.map(task_started).unwrap_or_default(),
                codex_user(id),
                codex_exec(id, "make check"),
                codex_running_output(id, cell, None),
                codex_say("Background"),
            ],
        );
    }

    fn codex_unrelated_turn(store: &mut crate::db::Store, t: &Transcript, id: &str) {
        codex_turn(
            store,
            t,
            &[
                codex_user(id),
                codex_exec(id, "ls"),
                codex_item(json!({"type":"custom_tool_call_output","call_id":id,"output":"src\n"})),
                codex_say("Reviewed"),
            ],
        );
    }

    #[test]
    fn codex_earlier_event_does_not_retire_two_background_runs_early() {
        for numbered in [false, true] {
            for interrupted in [false, true] {
                for zero_first in [false, true] {
                    let (_dir, mut store, t) = fixture_for(Cli::Codex);
                    codex_turn(
                        &mut store,
                        &t,
                        &[
                            numbered
                                .then_some("A")
                                .map(task_started)
                                .unwrap_or_default(),
                            codex_user("Round zero"),
                            codex_exec("c0", "make check"),
                        ],
                    );
                    if interrupted {
                        codex_interrupt(&mut store);
                    } else {
                        feed(&mut store, &t, &[codex_item(json!({"type":"custom_tool_call_output",
                        "call_id":"c0","output":"Script completed\nWall time 1.2 seconds\nOutput:\nZERO OUT\n"})), codex_say("Done")].concat(), false);
                    }
                    codex_unrelated_turn(&mut store, &t, "gap1");
                    codex_background_turn(&mut store, &t, "c1", 1, numbered.then_some("B"));
                    codex_unrelated_turn(&mut store, &t, "gap2");
                    codex_background_turn(&mut store, &t, "c2", 2, numbered.then_some("D"));
                    let zero = completion_in_turn(numbered.then_some("A"), 6000, "from c0");
                    let first = completion_in_turn(numbered.then_some("B"), 6891, "from c1");
                    for line in if zero_first {
                        [zero, first]
                    } else {
                        [first, zero]
                    } {
                        feed(&mut store, &t, &line, false);
                    }
                    codex_unrelated_turn(&mut store, &t, "gap3");
                    codex_background_turn(&mut store, &t, "c3", 3, numbered.then_some("F"));
                    feed(
                        &mut store,
                        &t,
                        &completion_in_turn(numbered.then_some("D"), 7000, "from c2"),
                        false,
                    );
                    if numbered {
                        let c0 = last_command_entry(&store.db, "c0");
                        if interrupted {
                            assert_eq!(c0["head"], "from c0");
                        } else {
                            assert!(c0["head"].as_str().unwrap().contains("ZERO OUT"));
                        }
                        assert_eq!(last_command_entry(&store.db, "c1")["head"], "from c1");
                        assert_eq!(last_command_entry(&store.db, "c2")["head"], "from c2");
                    }
                    assert!(
                        last_command_entry(&store.db, "c3")["head"]
                            .as_str()
                            .unwrap()
                            .starts_with("Script running with cell ID 3")
                    );
                    for entry in entries(&store.db) {
                        if let Some(owner) = entry["head"]
                            .as_str()
                            .and_then(|head| head.strip_prefix("from "))
                        {
                            assert_eq!(
                                entry["stepId"], owner,
                                "interrupted={interrupted}, zero_first={zero_first}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn codex_earlier_event_cannot_replace_a_single_background_result_after_esc() {
        for numbered in [false, true] {
            for gap in [false, true] {
                for order in [&[0, 1][..], &[1, 0], &[0], &[1]] {
                    let (_dir, mut store, t) = fixture_for(Cli::Codex);
                    codex_turn(
                        &mut store,
                        &t,
                        &[
                            numbered
                                .then_some("A")
                                .map(task_started)
                                .unwrap_or_default(),
                            codex_user("Round zero"),
                            codex_exec("c0", "make check"),
                        ],
                    );
                    codex_interrupt(&mut store);
                    if gap {
                        codex_unrelated_turn(&mut store, &t, "gap");
                    }
                    codex_background_turn(&mut store, &t, "c1", 1, numbered.then_some("B"));
                    let events = [
                        completion_in_turn(numbered.then_some("A"), 6000, "from c0"),
                        completion_in_turn(numbered.then_some("B"), 6891, "from c1"),
                    ];
                    for i in order {
                        feed(&mut store, &t, &events[*i], false);
                    }
                    let c0 = last_command_entry(&store.db, "c0");
                    let c1 = last_command_entry(&store.db, "c1");
                    if numbered && order.contains(&0) {
                        assert_eq!(c0["head"], "from c0");
                    } else {
                        assert_eq!(c0["interrupted"], true);
                    }
                    if numbered && order.contains(&1) {
                        assert_eq!(c1["head"], "from c1");
                    } else {
                        assert!(
                            c1["head"]
                                .as_str()
                                .unwrap()
                                .starts_with("Script running with cell ID 1")
                        );
                    }
                    for e in entries(&store.db) {
                        if let Some(owner) =
                            e["head"].as_str().and_then(|s| s.strip_prefix("from "))
                        {
                            assert!(numbered);
                            assert_eq!(e["stepId"], owner);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn codex_earlier_event_with_known_pid_stays_with_legacy_run() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[codex_user("Round zero"), codex_exec("c0", "make check")],
        );
        codex_interrupt(&mut store);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Old run"),
                codex_exec("old", "make check"),
                codex_running_output("old", 2, Some(6891)),
                codex_say("Background"),
            ],
        );
        codex_turn(
            &mut store,
            &t,
            &[
                task_started("B"),
                codex_user("New run"),
                codex_exec("new", "make check"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(6891), "from old"),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "old")["head"], "from old");
        assert!(
            entries(&store.db)
                .iter()
                .all(|e| e["stepId"] != "new" || e["head"] != "from old")
        );
    }

    #[test]
    fn codex_retiring_one_ambiguous_cohort_resets_dropped_count_for_the_next_cohort() {
        let (_dir, mut store, t) = codex_two_running_turns_fixture(None, None);
        for line in [
            codex_command_event(Some(6891), "FIRST RUN\n"),
            codex_command_event(Some(7000), "SECOND RUN\n"),
        ] {
            feed(&mut store, &t, &line, false);
        }
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round four"),
                codex_exec("c3", "make check"),
                codex_running_output("c3", 3, None),
                codex_say("Background"),
            ],
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round five"),
                codex_exec("c4", "make check"),
                codex_running_output("c4", 4, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7300), "THIRD RUN\n"),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round six"),
                codex_exec("c5", "make check"),
                codex_running_output("c5", 5, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7400), "FOURTH RUN\n"),
            false,
        );
        assert!(
            last_command_entry(&store.db, "c5")["head"]
                .as_str()
                .unwrap()
                .starts_with("Script running with cell ID 5")
        );
    }

    #[test]
    fn codex_interrupted_command_with_late_pid_result_does_not_double_count_earlier_drop() {
        let (_dir, mut store, t) = codex_two_running_turns_fixture(None, None);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round four"),
                codex_exec("c3", "make check"),
                codex_command_event(Some(6891), "FIRST RUN\n"),
            ],
        );
        codex_interrupt(&mut store);
        let late_c3 = codex_item(json!({
            "type":"custom_tool_call_output",
            "call_id":"c3",
            "output":[
                {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                {"type":"input_text","text":json!({
                    "chunk_id":"5cfba1",
                    "wall_time_seconds":1.0,
                    "session_id":7300,
                    "original_token_count":14,
                    "output":"THIRD PARTIAL\n"
                }).to_string()}
            ]
        }));
        feed(
            &mut store,
            &t,
            &[late_c3, codex_command_event(Some(7300), "THIRD FULL\n")].concat(),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round five"),
                codex_exec("c4", "make check"),
                codex_running_output("c4", 4, None),
                codex_say("Background"),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(7000), "SECOND LATE\n"),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "c3")["head"], "THIRD FULL\n");
        assert!(
            last_command_entry(&store.db, "c4")["head"]
                .as_str()
                .unwrap()
                .starts_with("Script running with cell ID 4")
        );
    }

    #[test]
    fn codex_same_turn_reversed_rowid_interrupt_still_drops_both_events() {
        for old_first in [true, false] {
            let (_dir, mut store, t) = fixture_for(Cli::Codex);
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round one"),
                    codex_exec("c1", "make check"),
                    codex_exec("c2", "make check"),
                    codex_running_output("c1", 1, None),
                ],
            );
            codex_interrupt(&mut store);
            let arrivals = if old_first {
                [
                    codex_command_event(Some(6891), "OLD RUN\n"),
                    codex_command_event(Some(7000), "NEW RUN\n"),
                ]
            } else {
                [
                    codex_command_event(Some(7000), "NEW RUN\n"),
                    codex_command_event(Some(6891), "OLD RUN\n"),
                ]
            };
            for line in arrivals {
                feed(&mut store, &t, &line, false);
            }
            let c1 = last_command_entry(&store.db, "c1");
            let c2 = last_command_entry(&store.db, "c2");
            assert_eq!(c1["interrupted"], true, "old_first={old_first}");
            assert!(
                c1["head"]
                    .as_str()
                    .unwrap()
                    .starts_with("Script running with cell ID 1"),
                "old_first={old_first}, c1={c1}"
            );
            assert_eq!(c2["interrupted"], true, "old_first={old_first}");
            assert_eq!(c2["head"], "", "old_first={old_first}, c2={c2}");
        }
    }

    #[test]
    fn codex_late_completion_does_not_use_an_interrupted_row_after_a_retry() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let completed = |id: &str, process_id: i64, output: &str| {
            let chunk = json!({
                "chunk_id":"5cfba1",
                "wall_time_seconds":1.0,
                "session_id":process_id,
                "original_token_count":14,
                "output":output
            })
            .to_string();
            item(json!({
                "type":"custom_tool_call_output",
                "call_id":id,
                "output":[
                    {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                    {"type":"input_text","text":chunk}
                ]
            }))
        };
        let event = |process_id: i64, output: &str| {
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{
                "type":"CommandExecution",
                "process_id":process_id,
                "command":["/bin/bash","-lc","make check"],
                "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
                "aggregated_output":output
            }}})
            .to_string()
                + "\n"
        };
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"First check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Script running with cell ID 1\nWall time 5.3 seconds\nOutput:\n"})),
            ]
            .concat(),
            false,
        );
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":"Interrupt","session_id":"a"}));
        tx.commit().unwrap();
        finish_turns(&mut store.db, "m1", true).unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Second check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        let old_row_count: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM transcript_tools WHERE session=? AND tool='c1'",
                [t.session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_row_count, 0);
        feed(&mut store, &t, &completed("c2", 42, "SECOND\n"), false);
        feed(&mut store, &t, &event(42, "SECOND FULL\n"), false);
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Third check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c3","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event(43, "THIRD FULL\n"), false);
        feed(&mut store, &t, &completed("c3", 43, "THIRD\n"), false);
        let commands: Vec<Value> = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect();
        let c1: Vec<&Value> = commands
            .iter()
            .filter(|entry| entry["stepId"] == "c1")
            .collect();
        let c3: Vec<&Value> = commands
            .iter()
            .filter(|entry| entry["stepId"] == "c3")
            .collect();
        assert_eq!(c1.last().unwrap()["interrupted"], true);
        assert_eq!(c3.last().unwrap()["head"], "THIRD FULL\n");
    }

    #[test]
    fn codex_retry_after_another_command_accepts_its_completion_event() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "process_id":43,
            "command":["/bin/bash","-lc","make check"],
            "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
            "aggregated_output":"THIRD FULL\n"
        }}})
        .to_string()
            + "\n";
        let completed = item(json!({
            "type":"custom_tool_call_output",
            "call_id":"c3",
            "output":[
                {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                {"type":"input_text","text":json!({
                    "chunk_id":"5cfba1",
                    "wall_time_seconds":1.0,
                    "session_id":43,
                    "original_token_count":14,
                    "output":"THIRD\n"
                }).to_string()}
            ]
        }));
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"First check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":"Interrupt","session_id":"a"}));
        tx.commit().unwrap();
        finish_turns(&mut store.db, "m1", true).unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Check status first"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"git status\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c2","output":"clean\n"})),
                item(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Status OK"}]})),
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Third check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c3","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event, false);
        feed(&mut store, &t, &completed, false);
        let c3 = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command" && entry["stepId"] == "c3")
            .collect::<Vec<_>>();
        assert_eq!(c3.last().unwrap()["head"], "THIRD FULL\n");
    }

    #[test]
    fn codex_later_retries_accept_events_after_an_earlier_run_stays_unfinished() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let completed = |id: &str, process_id: i64, output: &str| {
            let chunk = json!({
                "chunk_id":"5cfba1",
                "wall_time_seconds":1.0,
                "session_id":process_id,
                "original_token_count":14,
                "output":output
            })
            .to_string();
            item(json!({
                "type":"custom_tool_call_output",
                "call_id":id,
                "output":[
                    {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                    {"type":"input_text","text":chunk}
                ]
            }))
        };
        let event = |process_id: i64, output: &str| {
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{
                "type":"CommandExecution",
                "process_id":process_id,
                "command":["/bin/bash","-lc","make check"],
                "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
                "aggregated_output":output
            }}})
            .to_string()
                + "\n"
        };
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"First check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                completed("c1", 6800, "FIRST\n"),
                item(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Round one complete"}]})),
            ]
            .concat(),
            false,
        );
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Check status first"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"git status\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c2","output":"clean\n"})),
                item(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Status OK"}]})),
            ]
            .concat(),
            false,
        );
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Check directory next"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c3","name":"exec","input":"text(await tools.exec_command({cmd:\"ls\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c3","output":"src\n"})),
                item(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Directory OK"}]})),
            ]
            .concat(),
            false,
        );
        for (id, process_id, output) in [("c5", 7105, "FIVE FULL\n"), ("c6", 7106, "SIX FULL\n")] {
            feed(
                &mut store,
                &t,
                &[
                    item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Continue checking"}]})),
                    item(json!({"type":"custom_tool_call","call_id":id,"name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                ]
                .concat(),
                false,
            );
            feed(&mut store, &t, &event(process_id, output), false);
            feed(
                &mut store,
                &t,
                &completed(id, process_id, "partial\n"),
                false,
            );
        }
        let commands = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect::<Vec<_>>();
        for (step, output) in [("c5", "FIVE FULL\n"), ("c6", "SIX FULL\n")] {
            let command = commands
                .iter()
                .rfind(|entry| entry["stepId"] == step)
                .unwrap();
            assert_eq!(command["head"], output);
        }
    }

    #[test]
    fn codex_later_retry_ignores_a_stale_running_row_after_two_turns() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "process_id":7404,
            "command":["/bin/bash","-lc","make check"],
            "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
            "aggregated_output":"FOURTH FULL\n"
        }}})
        .to_string()
            + "\n";
        let completed = item(json!({
            "type":"custom_tool_call_output",
            "call_id":"c4",
            "output":[
                {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                {"type":"input_text","text":json!({
                    "chunk_id":"5cfba1",
                    "wall_time_seconds":1.0,
                    "session_id":7404,
                    "original_token_count":14,
                    "output":"partial\n"
                }).to_string()}
            ]
        }));
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round one"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Script running with cell ID 1\nWall time 5.3 seconds\nOutput:\n"})),
            ]
            .concat(),
            false,
        );
        for (user, id, command, output) in [
            ("Round two", "c2", "git status", "clean\n"),
            ("Round three", "c3", "ls", "src\n"),
        ] {
            feed(
                &mut store,
                &t,
                &[
                    item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":user}]})),
                    item(json!({"type":"custom_tool_call","call_id":id,"name":"exec","input":format!("text(await tools.exec_command({{cmd:\"{command}\"}}))")})),
                    item(json!({"type":"custom_tool_call_output","call_id":id,"output":output})),
                    item(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done"}]})),
                ]
                .concat(),
                false,
            );
        }
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round four"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c4","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event, false);
        feed(&mut store, &t, &completed, false);
        let commands = result_entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect::<Vec<_>>();
        let c1 = commands
            .iter()
            .find(|entry| entry["stepId"] == "c1")
            .unwrap();
        let c4 = commands
            .iter()
            .find(|entry| entry["stepId"] == "c4")
            .unwrap();
        assert!(c1["head"].as_str().unwrap().starts_with("Script running"));
        assert_eq!(c4["head"], "FOURTH FULL\n");
    }

    #[test]
    fn codex_retry_after_one_intervening_turn_accepts_its_completion_event() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "process_id":7503,
            "command":["/bin/bash","-lc","make check"],
            "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
            "aggregated_output":"THIRD FULL\n"
        }}})
        .to_string()
            + "\n";
        let completed = item(json!({
            "type":"custom_tool_call_output",
            "call_id":"c3",
            "output":[
                {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                {"type":"input_text","text":json!({
                    "chunk_id":"5cfba1",
                    "wall_time_seconds":1.0,
                    "session_id":7503,
                    "original_token_count":14,
                    "output":"partial\n"
                }).to_string()}
            ]
        }));
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round one"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Script running with cell ID 1\nWall time 5.3 seconds\nOutput:\n"})),
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round two"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"git status\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c2","output":"clean\n"})),
                item(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done"}]})),
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round three"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c3","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event, false);
        feed(&mut store, &t, &completed, false);
        let c3 = result_entries(&store.db)
            .into_iter()
            .find(|entry| entry["kind"] == "command" && entry["stepId"] == "c3")
            .unwrap();
        assert_eq!(c3["head"], "THIRD FULL\n");
    }

    #[test]
    fn codex_retry_one_turn_past_running_row_uses_its_event() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "process_id":7603,
            "command":["/bin/bash","-lc","make check"],
            "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
            "aggregated_output":"THIRD FULL\n"
        }}})
        .to_string()
            + "\n";
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round one"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Script running with cell ID 1\nWall time 5.3 seconds\nOutput:\n"})),
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round two"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"git status\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c2","output":"clean\n"})),
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round three"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c3","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event, false);
        let commands = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect::<Vec<_>>();
        let c1 = commands
            .iter()
            .rfind(|entry| entry["stepId"] == "c1")
            .unwrap();
        let c3 = commands
            .iter()
            .rfind(|entry| entry["stepId"] == "c3")
            .unwrap();
        assert!(c1["head"].as_str().unwrap().starts_with("Script running"));
        assert_eq!(c3["head"], "THIRD FULL\n");
    }

    #[test]
    fn codex_late_event_drops_when_completed_row_without_process_id_still_awaits_event() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution",
            "command":["/bin/bash","-lc","make check"],
            "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
            "aggregated_output":"OLD RUN\n"
        }}})
        .to_string()
            + "\n";
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round one"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Script running with cell ID 1\nWall time 5.3 seconds\nOutput:\n"})),
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round two"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                item(json!({"type":"custom_tool_call_output","call_id":"c2","output":"Script completed\nWall time 1.2 seconds\nOutput:\nNEW RUN\n"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event, false);
        let commands = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect::<Vec<_>>();
        let c1 = commands
            .iter()
            .rfind(|entry| entry["stepId"] == "c1")
            .unwrap();
        let c2 = commands
            .iter()
            .rfind(|entry| entry["stepId"] == "c2")
            .unwrap();
        assert_eq!(
            c1["head"],
            "Script running with cell ID 1\nWall time 5.3 seconds\nOutput:\n"
        );
        assert_eq!(
            c2["head"],
            "Script completed\nWall time 1.2 seconds\nOutput:\nNEW RUN\n"
        );
    }

    #[test]
    fn codex_late_completion_with_a_process_id_stays_with_the_distinguishable_run() {
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        let event = |process_id: i64, output: &str| {
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{
                "type":"CommandExecution",
                "process_id":process_id,
                "command":["/bin/bash","-lc","make check"],
                "parsed_cmd":[{"type":"unknown","cmd":"make check"}],
                "aggregated_output":output
            }}})
            .to_string()
                + "\n"
        };
        let completed = |id: &str, process_id: i64, output: &str| {
            let chunk = json!({
                "chunk_id":"5cfba1",
                "wall_time_seconds":1.0,
                "session_id":process_id,
                "original_token_count":14,
                "output":output
            })
            .to_string();
            item(json!({
                "type":"custom_tool_call_output",
                "call_id":id,
                "output":[
                    {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
                    {"type":"input_text","text":chunk}
                ]
            }))
        };
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"First check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
                completed("c1", 41, "Partial output\n"),
            ]
            .concat(),
            false,
        );
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":"Interrupt","session_id":"a"}));
        tx.commit().unwrap();
        finish_turns(&mut store.db, "m1", true).unwrap();
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Second check"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            ]
            .concat(),
            false,
        );
        feed(&mut store, &t, &event(41, "OLD RUN\n"), false);
        feed(&mut store, &t, &completed("c2", 42, "NEW RUN\n"), false);
        feed(&mut store, &t, &event(42, "NEW RUN\n"), false);
        let commands: Vec<Value> = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "command")
            .collect();
        let c1: Vec<&Value> = commands
            .iter()
            .filter(|entry| entry["stepId"] == "c1")
            .collect();
        let c2: Vec<&Value> = commands
            .iter()
            .filter(|entry| entry["stepId"] == "c2")
            .collect();
        assert_eq!(c1.last().unwrap()["head"], "OLD RUN\n");
        assert_eq!(c2.last().unwrap()["head"], "NEW RUN\n");
    }

    fn claude_deny_records() -> [Value; 2] {
        [
            json!({"type":"user","uuid":"b033b011-12af-4661-b2f4-ce4b2dfabab9","parentUuid":"239cbffc-bc74-490b-bbbc-3f5bdf4a90e4","isSidechain":false,"toolUseResult":"User rejected tool use","toolDenialKind":"user-rejected","toolDenialBeforeRun":true,"sourceToolAssistantUUID":"239cbffc-bc74-490b-bbbc-3f5bdf4a90e4","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_012PCvHmpsuye3rTR6o1M7se","content":"The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.","is_error":true}
            ]}}),
            json!({"type":"user","uuid":"86c20c70-fbf0-4cde-bd23-69d488d0a97b","parentUuid":"b033b011-12af-4661-b2f4-ce4b2dfabab9","isSidechain":false,"rowSource":"harness","message":{"role":"user","content":[
                {"type":"text","text":"[Request interrupted by user for tool use]"}
            ]}}),
        ]
    }

    pub(super) fn jsonl(records: &[Value]) -> String {
        records.iter().map(|line| line.to_string() + "\n").collect()
    }

    pub(super) fn interrupt_turn(db: &mut Connection) {
        let tx = db.transaction().unwrap();
        tx.execute(
            "INSERT INTO manager_turn_ends(session,interrupted) VALUES('session:s',1)",
            [],
        )
        .unwrap();
        finish_turn(&tx, "session:s", true).unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn claude_denied_command_is_marked_as_not_executed() {
        let (_dir, mut store, t) = fixture();
        let [denial, interrupted] = claude_deny_records();
        let lines = jsonl(&[
            json!({"type":"assistant","uuid":"239cbffc-bc74-490b-bbbc-3f5bdf4a90e4","isSidechain":false,"message":{"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_012PCvHmpsuye3rTR6o1M7se","name":"Bash","input":{"command":"touch /var/tmp/tp169b/deny-test.txt","description":"Create an empty test file"}}
            ]}}),
            denial,
            interrupted,
        ]);
        feed(&mut store, &t, &lines, false);
        assert_eq!(
            result_fields(&store.db),
            [
                json!({"kind":"command","stepId":"toolu_012PCvHmpsuye3rTR6o1M7se","command":"touch /var/tmp/tp169b/deny-test.txt","head":"","tail":null,"truncated":false,"omittedBytes":0,"notExecuted":true,"failed":true})
            ]
        );
    }

    #[test]
    fn claude_late_denial_and_interrupt_replaces_premature_interrupted_command() {
        let (_dir, mut store, t) = fixture();
        let before_reject = jsonl(&[
            json!({"type":"user","uuid":"ceec1ab4-ea8f-4029-bb66-ba7775154a2b","isSidechain":false,"message":{"role":"user","content":"Run this with Bash: touch /var/tmp/tp169b/deny-test.txt"}}),
            json!({"type":"assistant","uuid":"239cbffc-bc74-490b-bbbc-3f5bdf4a90e4","parentUuid":"ceec1ab4-ea8f-4029-bb66-ba7775154a2b","isSidechain":false,"message":{"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_012PCvHmpsuye3rTR6o1M7se","name":"Bash","input":{"command":"touch /var/tmp/tp169b/deny-test.txt","description":"Create an empty test file"}}
            ]}}),
        ]);
        feed(&mut store, &t, &before_reject, false);
        interrupt_turn(&mut store.db);
        feed(&mut store, &t, &jsonl(&claude_deny_records()), false);
        assert_eq!(
            result_fields(&store.db),
            [
                json!({"kind":"user","text":"Run this with Bash: touch /var/tmp/tp169b/deny-test.txt"}),
                json!({"kind":"command","stepId":"toolu_012PCvHmpsuye3rTR6o1M7se","command":"touch /var/tmp/tp169b/deny-test.txt","head":"","tail":null,"truncated":false,"omittedBytes":0,"interrupted":true}),
                json!({"kind":"command","stepId":"toolu_012PCvHmpsuye3rTR6o1M7se","command":"touch /var/tmp/tp169b/deny-test.txt","head":"","tail":null,"truncated":false,"omittedBytes":0,"notExecuted":true,"failed":true}),
            ]
        );
        let turns: Vec<String> = store
            .db
            .prepare(
                "SELECT json_extract(entry,'$.turnId') FROM conversation_entries ORDER BY position",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(turns[0], turns[1]);
        assert_eq!(turns[1], turns[2]);
    }

    #[test]
    fn claude_denied_command_after_completed_parallel_command_keeps_earlier_command_normal() {
        let (_dir, mut store, t) = fixture();
        let [denial, interrupted] = claude_deny_records();
        let lines = jsonl(&[
            json!({"type":"assistant","uuid":"call","isSidechain":false,"message":{"role":"assistant","content":[
                {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"echo '{\"session_id\":\"123\"}'"}},
                {"type":"tool_use","id":"toolu_012PCvHmpsuye3rTR6o1M7se","name":"Bash","input":{"command":"touch /var/tmp/tp169b/deny-test.txt"}}
            ]}}),
            json!({"type":"user","uuid":"r1","isSidechain":false,"message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"t1","content":"{\"session_id\":\"123\"}","is_error":false}
            ]}}),
            denial,
            interrupted,
        ]);
        feed(&mut store, &t, &lines, false);
        assert_eq!(
            result_fields(&store.db),
            [
                json!({"kind":"command","stepId":"t1","command":"echo '{\"session_id\":\"123\"}'","head":"{\"session_id\":\"123\"}","tail":null,"truncated":false,"omittedBytes":0}),
                json!({"kind":"command","stepId":"toolu_012PCvHmpsuye3rTR6o1M7se","command":"touch /var/tmp/tp169b/deny-test.txt","head":"","tail":null,"truncated":false,"omittedBytes":0,"notExecuted":true,"failed":true}),
            ]
        );
    }

    #[test]
    fn claude_parallel_esc_keeps_earlier_completed_command_normal() {
        let (_dir, mut store, t) = fixture();
        let lines = jsonl(&[
            json!({"type":"assistant","uuid":"call","isSidechain":false,"message":{"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_fast","name":"Bash","input":{"command":"sh /var/tmp/tp169b/hb.sh FAST 1"}},
                {"type":"tool_use","id":"toolu_slow","name":"Bash","input":{"command":"sh /var/tmp/tp169b/hb.sh SLOW 40"}}
            ]}}),
            json!({"type":"user","uuid":"r_fast","isSidechain":false,"message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_fast","content":"FAST tick 0\nFAST DONE","is_error":false}
            ]}}),
            json!({"type":"user","uuid":"r_slow","isSidechain":false,"toolUseResult":"User rejected tool use","toolDenialKind":"user-rejected","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_slow","content":"The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.","is_error":true}
            ]}}),
            json!({"type":"user","uuid":"r_int","isSidechain":false,"rowSource":"harness","message":{"role":"user","content":[
                {"type":"text","text":"[Request interrupted by user for tool use]"}
            ]}}),
        ]);
        feed(&mut store, &t, &lines, false);
        assert_eq!(
            result_fields(&store.db),
            [
                json!({"kind":"command","stepId":"toolu_fast","command":"sh /var/tmp/tp169b/hb.sh FAST 1","head":"FAST tick 0\nFAST DONE","tail":null,"truncated":false,"omittedBytes":0}),
                json!({"kind":"command","stepId":"toolu_slow","command":"sh /var/tmp/tp169b/hb.sh SLOW 40","head":"","tail":null,"truncated":false,"omittedBytes":0,"failed":true}),
                json!({"kind":"command","stepId":"toolu_slow","command":"sh /var/tmp/tp169b/hb.sh SLOW 40","head":"","tail":null,"truncated":false,"omittedBytes":0,"interrupted":true}),
            ]
        );
    }

    #[test]
    fn claude_parallel_esc_marks_both_interrupted_running_commands() {
        let (_dir, mut store, t) = fixture();
        let rejected = "The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.";
        let lines = jsonl(&[
            json!({"type":"assistant","uuid":"call","isSidechain":false,"message":{"role":"assistant","content":[
                {"type":"tool_use","id":"tA","name":"Bash","input":{"command":"sleep 30"}},
                {"type":"tool_use","id":"tB","name":"Bash","input":{"command":"sleep 40"}}
            ]}}),
            json!({"type":"user","uuid":"rA","isSidechain":false,"toolUseResult":"User rejected tool use","toolDenialKind":"user-rejected","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"tA","content":rejected,"is_error":true}
            ]}}),
            json!({"type":"user","uuid":"rB","isSidechain":false,"toolUseResult":"User rejected tool use","toolDenialKind":"user-rejected","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"tB","content":rejected,"is_error":true}
            ]}}),
            json!({"type":"user","uuid":"rInt","isSidechain":false,"rowSource":"harness","message":{"role":"user","content":[
                {"type":"text","text":"[Request interrupted by user for tool use]"}
            ]}}),
        ]);
        feed(&mut store, &t, &lines, false);
        assert_eq!(
            result_fields(&store.db),
            [
                json!({"kind":"command","stepId":"tA","command":"sleep 30","head":"","tail":null,"truncated":false,"omittedBytes":0,"failed":true}),
                json!({"kind":"command","stepId":"tB","command":"sleep 40","head":"","tail":null,"truncated":false,"omittedBytes":0,"failed":true}),
                json!({"kind":"command","stepId":"tA","command":"sleep 30","head":"","tail":null,"truncated":false,"omittedBytes":0,"interrupted":true}),
                json!({"kind":"command","stepId":"tB","command":"sleep 40","head":"","tail":null,"truncated":false,"omittedBytes":0,"interrupted":true}),
            ]
        );
    }

    #[test]
    fn claude_parallel_esc_with_partial_output_marks_both_running_commands() {
        let (_dir, mut store, t) = fixture();
        let lines = jsonl(&[
            json!({"type":"assistant","uuid":"call","isSidechain":false,"message":{"role":"assistant","content":[
                {"type":"tool_use","id":"tA","name":"Bash","input":{"command":"make a"}},
                {"type":"tool_use","id":"tB","name":"Bash","input":{"command":"make b"}}
            ]}}),
            json!({"type":"user","uuid":"rA","isSidechain":false,"toolUseResult":{"stdout":"PartialA","stderr":"","interrupted":true},"message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"tA","content":"PartialA"}
            ]}}),
            json!({"type":"user","uuid":"rB","isSidechain":false,"toolUseResult":{"stdout":"PartialB","stderr":"","interrupted":true},"message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"tB","content":"PartialB"}
            ]}}),
            json!({"type":"user","uuid":"rInt","isSidechain":false,"rowSource":"harness","message":{"role":"user","content":[
                {"type":"text","text":"[Request interrupted by user for tool use]"}
            ]}}),
        ]);
        feed(&mut store, &t, &lines, false);
        assert_eq!(
            result_fields(&store.db),
            [
                json!({"kind":"command","stepId":"tA","command":"make a","head":"PartialA","tail":null,"truncated":false,"omittedBytes":0,"interrupted":true}),
                json!({"kind":"command","stepId":"tB","command":"make b","head":"PartialB","tail":null,"truncated":false,"omittedBytes":0,"interrupted":true}),
            ]
        );
    }

    #[test]
    fn codex_tool_result_keeps_earlier_running_command_for_its_completion_event() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let lines = [
            codex_item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Round one"}]})),
            codex_item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"})),
            codex_item(json!({"type":"custom_tool_call_output","call_id":"c1","output":"Script running with cell ID 1\n{\"session_id\":6891}"})),
            codex_item(json!({"type":"custom_tool_call","call_id":"c2","name":"exec","input":"text(await tools.exec_command({cmd:\"git status\"}))"})),
            codex_item(json!({"type":"custom_tool_call_output","call_id":"c2","output":"clean\n"})),
            codex_command_event(Some(6891), "BUILD OK\n"),
        ]
        .concat();
        feed(&mut store, &t, &lines, false);
        assert_eq!(last_command_entry(&store.db, "c1")["head"], "BUILD OK\n");
        assert_eq!(last_command_entry(&store.db, "c2")["head"], "clean\n");
    }

    #[test]
    fn claude_denied_command_with_attachment_before_interrupt_is_not_executed() {
        let (_dir, mut store, t) = fixture();
        let lines = jsonl(&[
            json!({"type":"assistant","uuid":"78b5edd7-f00e-458b-b21a-f823ff9bfb5d","isSidechain":false,"message":{"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_013DFfVNJQaiKJbecXL67dif","name":"Bash","input":{"command":"echo TP169-REJ > /var/tmp/tp169/rej.out"}}
            ]}}),
            json!({"type":"user","uuid":"8e3ffe6e-bbf2-4c84-a56f-12b1733aa1e1","isSidechain":false,"toolUseResult":"User rejected tool use","toolDenialKind":"user-rejected","toolDenialBeforeRun":true,"message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_013DFfVNJQaiKJbecXL67dif","content":"The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.","is_error":true}
            ]}}),
            json!({"type":"attachment","uuid":"att-1","isSidechain":false,"attachment":{"type":"prompt_snapshot"}}),
            json!({"type":"user","uuid":"int-1","isSidechain":false,"message":{"role":"user","content":[
                {"type":"text","text":"[Request interrupted by user for tool use]"}
            ]}}),
        ]);
        feed(&mut store, &t, &lines, false);
        assert_eq!(
            result_fields(&store.db),
            [
                json!({"kind":"command","stepId":"toolu_013DFfVNJQaiKJbecXL67dif","command":"echo TP169-REJ > /var/tmp/tp169/rej.out","head":"","tail":null,"truncated":false,"omittedBytes":0,"notExecuted":true,"failed":true})
            ]
        );
    }

    #[test]
    fn claude_late_esc_without_denial_before_run_stays_interrupted() {
        let (_dir, mut store, t) = fixture();
        let before_esc = jsonl(&[
            json!({"type":"user","uuid":"45b30809-a8d4-4c5d-abd5-a80ff13f39e5","isSidechain":false,"message":{"role":"user","content":"Run in the foreground with Bash: sh /var/tmp/tp169b/hb.sh CL1 40"}}),
            json!({"type":"assistant","uuid":"32a9f825-3bdc-4f6c-8dbb-8e09e18cf08c","isSidechain":false,"message":{"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_01Sf1pv2VkefTkDACxpro98t","name":"Bash","input":{"command":"sh /var/tmp/tp169b/hb.sh CL1 40"}}
            ]}}),
        ]);
        feed(&mut store, &t, &before_esc, false);
        interrupt_turn(&mut store.db);
        let after_esc = jsonl(&[
            json!({"type":"user","uuid":"ec52dd32-ea51-487e-b334-bbcf1304e896","isSidechain":false,"toolUseResult":"User rejected tool use","toolDenialKind":"user-rejected","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_01Sf1pv2VkefTkDACxpro98t","content":"The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.","is_error":true}
            ]}}),
            json!({"type":"user","uuid":"4b1cf102-2431-42d8-8678-7ba3a6f4bb96","isSidechain":false,"rowSource":"harness","message":{"role":"user","content":[
                {"type":"text","text":"[Request interrupted by user for tool use]"}
            ]}}),
        ]);
        feed(&mut store, &t, &after_esc, false);
        assert_eq!(
            result_fields(&store.db),
            [
                json!({"kind":"user","text":"Run in the foreground with Bash: sh /var/tmp/tp169b/hb.sh CL1 40"}),
                json!({"kind":"command","stepId":"toolu_01Sf1pv2VkefTkDACxpro98t","command":"sh /var/tmp/tp169b/hb.sh CL1 40","head":"","tail":null,"truncated":false,"omittedBytes":0,"interrupted":true}),
            ]
        );
    }

    #[test]
    fn going_back_to_an_earlier_cli_session_is_a_reconnect() {
        let (_dir, mut store, _) = fixture();
        let tx = store.db.transaction().unwrap();
        let start = |id: &str| json!({"hook_event_name":"SessionStart","session_id":id,"source":"startup","transcript_path":format!("/{id}.jsonl")});
        hook_body(&tx, start("a"));
        hook_body(&tx, start("b"));
        hook_body(&tx, start("a"));
        tx.commit().unwrap();
        assert_eq!(
            entries(&store.db),
            [
                json!({"kind":"divider","reason":"newSession"}),
                json!({"kind":"divider","reason":"reconnect"}),
            ]
        );
    }

    #[test]
    fn unseen_record_types_are_skipped_without_a_hint() {
        for (cli, record) in [
            (Cli::Claude, json!({"type":"brand-new","uuid":"x"})),
            (
                Cli::Codex,
                json!({"timestamp":"t","type":"brand_new","payload":{}}),
            ),
            (Cli::Agy, json!({"step_index":1,"type":"BRAND_NEW"})),
        ] {
            let (_dir, mut store, t) = fixture_for(cli);
            let line = record.to_string() + "\n";
            feed(&mut store, &t, &line.repeat(4), false);
            assert!(entries(&store.db).is_empty(), "{record}");
            assert_eq!(state(&store.db), json!({"kind":"ready"}), "{record}");
        }
    }

    #[test]
    fn agy_subagent_during_terminal_fallback_stays_out() {
        let (_dir, mut store, t) = fixture_for(Cli::Agy);
        let tx = store.db.transaction().unwrap();
        let hook_of = |event: &str, id: &str, extra: Value| {
            let mut body = json!({"hookEventName":event,"conversationId":id,"transcriptPath":format!("/{id}.json"),"lastUserInput":""});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            body
        };
        hook_body(
            &tx,
            hook_of("SessionStart", "m", json!({"lastUserInput":"Start"})),
        );
        hook_body(
            &tx,
            hook_of("PreInvocation", "m", json!({"lastUserInput":"Start"})),
        );
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            "{\"kind\":1}\n{\"kind\":2}\n{\"kind\":3}\n",
            false,
        );
        let fallback = state(&store.db);
        assert_eq!(fallback["kind"], "terminalFallback");
        let tx = store.db.transaction().unwrap();
        for (event, extra) in [
            ("SessionStart", json!({})),
            ("SessionStart", json!({})),
            ("PreInvocation", json!({})),
            ("Stop", json!({"fullyIdle":true})),
        ] {
            assert!(hook_body(&tx, hook_of(event, "s", extra)).is_none());
        }
        tx.commit().unwrap();
        let session = json!(store::get::<Session>(&store.db, "session", "session:s").unwrap());
        assert_eq!(
            session["cliSessions"],
            json!([{"cli":"agy","sessionId":"m"}])
        );
        assert_eq!(session["conversationState"], fallback);
        assert!(entries(&store.db).iter().all(|e| e["kind"] != "divider"));
        let cursors: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM transcript_cursors WHERE path='/s.json'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cursors, 0);
    }

    #[test]
    fn agy_session_with_its_own_user_input_is_not_a_subagent() {
        let (_dir, mut store, _) = fixture_for(Cli::Agy);
        let tx = store.db.transaction().unwrap();
        let start = |id: &str, input: &str| json!({"hookEventName":"SessionStart","conversationId":id,"transcriptPath":format!("/{id}.json"),"lastUserInput":input});
        hook_body(&tx, start("m", "Start"));
        hook_body(
            &tx,
            json!({"hookEventName":"PreInvocation","conversationId":"m","transcriptPath":"/m.json","lastUserInput":"Start"}),
        );
        assert!(hook_body(&tx, start("n", "Restart")).is_some());
        tx.commit().unwrap();
        let session = json!(store::get::<Session>(&store.db, "session", "session:s").unwrap());
        assert_eq!(session["cliSessions"].as_array().unwrap().len(), 2);
        assert_eq!(
            entries(&store.db),
            [json!({"kind":"divider","reason":"newSession"})]
        );
    }

    #[test]
    fn resuming_into_a_new_session_id_is_a_reconnect() {
        let (_dir, mut store, _) = fixture();
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"SessionStart","session_id":"a","source":"startup"}),
        );
        hook_body(
            &tx,
            json!({"hook_event_name":"SessionStart","session_id":"b","source":"resume"}),
        );
        tx.commit().unwrap();
        assert_eq!(
            entries(&store.db),
            [json!({"kind":"divider","reason":"reconnect"})]
        );
    }

    #[test]
    fn the_end_of_a_turn_resets_the_broken_line_count() {
        let (_dir, mut store, t) = fixture();
        feed(
            &mut store,
            &t,
            "{\"kind\":1}\n{\"kind\":2}\n{\"kind\":3}\n",
            false,
        );
        assert_eq!(state(&store.db)["kind"], "terminalFallback");
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":"Stop","session_id":"a"}));
        tx.commit().unwrap();
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
        feed(&mut store, &t, "{\"kind\":4}\n", false);
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
    }

    #[test]
    fn unknown_blocks_read_one_at_a_time_do_not_switch_to_the_terminal() {
        let (_dir, mut store, t) = fixture();
        for n in 1..=4 {
            let only = json!({"type":"assistant","uuid":format!("o{n}"),"message":{"role":"assistant","content":[{"type":"mcp_tool_use","id":n}]}}).to_string() + "\n";
            feed(&mut store, &t, &only, false);
        }
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
    }

    #[test]
    fn a_late_subagent_result_stays_in_the_turn_that_started_it() {
        let (_dir, mut store, t) = fixture();
        let jsonl = |records: Vec<Value>| {
            records
                .iter()
                .map(|r| r.to_string() + "\n")
                .collect::<String>()
        };
        feed(
            &mut store,
            &t,
            &jsonl(vec![
                json!({"type":"user","uuid":"u1","message":{"role":"user","content":"Search"}}),
                json!({"type":"assistant","uuid":"c1","message":{"role":"assistant","content":[
                {"type":"tool_use","id":"t1","name":"Agent","input":{"description":"Research"}}]}}),
                json!({"type":"user","uuid":"u2","message":{"role":"user","content":"Another task"}}),
                json!({"type":"user","uuid":"c2","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"t1","content":"Found it"}]}}),
            ]),
            false,
        );
        let turns: Vec<(String, String)> = store
            .db
            .prepare("SELECT json_extract(entry,'$.content.kind'),json_extract(entry,'$.turnId') FROM conversation_entries ORDER BY position")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let turn_of = |kind: &str| turns.iter().find(|(k, _)| k == kind).unwrap().1.clone();
        assert_eq!(turns.last().unwrap().0, "subagentResult");
        assert_eq!(turn_of("subagentResult"), turn_of("subagent"));
        assert_ne!(turn_of("subagent"), turns[2].1);
    }

    #[test]
    fn a_fresh_agy_session_while_idle_in_terminal_fallback_is_the_manager() {
        let (_dir, mut store, t) = fixture_for(Cli::Agy);
        let hook_of = |event: &str, id: &str, extra: Value| {
            let mut body = json!({"hookEventName":event,"conversationId":id,"transcriptPath":format!("/{id}.json"),"lastUserInput":""});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            body
        };
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            hook_of("SessionStart", "m", json!({"lastUserInput":"Start"})),
        );
        hook_body(
            &tx,
            hook_of("PreInvocation", "m", json!({"lastUserInput":"Start"})),
        );
        hook_body(&tx, hook_of("Stop", "m", json!({"fullyIdle":true})));
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            "{\"kind\":1}\n{\"kind\":2}\n{\"kind\":3}\n",
            false,
        );
        assert_eq!(state(&store.db)["kind"], "terminalFallback");
        let tx = store.db.transaction().unwrap();
        assert!(hook_body(&tx, hook_of("SessionStart", "n", json!({}))).is_some());
        hook_body(
            &tx,
            hook_of("PreInvocation", "n", json!({"lastUserInput":"Restart"})),
        );
        hook_body(&tx, hook_of("Stop", "n", json!({"fullyIdle":true})));
        tx.commit().unwrap();
        let session = json!(store::get::<Session>(&store.db, "session", "session:s").unwrap());
        assert_eq!(
            session["cliSessions"],
            json!([{"cli":"agy","sessionId":"m"},{"cli":"agy","sessionId":"n"}])
        );
        assert_eq!(session["conversationState"], json!({"kind":"ready"}));
        assert!(entries(&store.db).contains(&json!({"kind":"divider","reason":"newSession"})));
    }

    #[test]
    fn a_session_taken_for_a_subagent_recovers_once_it_carries_user_input() {
        let (_dir, mut store, _) = fixture_for(Cli::Agy);
        let hook_of = |event: &str, id: &str, input: &str| json!({"hookEventName":event,"conversationId":id,"transcriptPath":format!("/{id}.json"),"lastUserInput":input});
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, hook_of("SessionStart", "m", "Start"));
        hook_body(&tx, hook_of("PreInvocation", "m", "Start"));
        assert!(hook_body(&tx, hook_of("SessionStart", "n", "")).is_none());
        assert!(hook_body(&tx, hook_of("PreInvocation", "n", "")).is_none());
        assert!(hook_body(&tx, hook_of("PreInvocation", "n", "Started it myself")).is_some());
        assert!(hook_body(&tx, hook_of("Stop", "n", "Started it myself")).is_some());
        tx.commit().unwrap();
        let session = json!(store::get::<Session>(&store.db, "session", "session:s").unwrap());
        assert_eq!(session["cliSessions"].as_array().unwrap().len(), 2);
        let left: i64 = store
            .db
            .query_row("SELECT COUNT(*) FROM manager_subagents", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn a_mid_turn_agy_stop_keeps_the_turn_open_for_subagents() {
        let (_dir, mut store, _) = fixture_for(Cli::Agy);
        let hook_of = |event: &str, id: &str, extra: Value| {
            let mut body = json!({"hookEventName":event,"conversationId":id,"transcriptPath":format!("/{id}.json"),"lastUserInput":""});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            body
        };
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            hook_of("SessionStart", "m", json!({"lastUserInput":"Start"})),
        );
        hook_body(
            &tx,
            hook_of("PreInvocation", "m", json!({"lastUserInput":"Start"})),
        );
        hook_body(&tx, hook_of("Stop", "m", json!({"fullyIdle":false})));
        assert!(hook_body(&tx, hook_of("SessionStart", "s2", json!({}))).is_none());
        tx.commit().unwrap();
        let session = json!(store::get::<Session>(&store.db, "session", "session:s").unwrap());
        assert_eq!(
            session["cliSessions"],
            json!([{"cli":"agy","sessionId":"m"}])
        );
    }

    #[test]
    fn a_turn_ends_only_after_its_transcript_is_read() {
        let (_dir, mut store, _) = fixture();
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        let stop = hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"Stop","session_id":"a"}),
        )
        .unwrap();
        tx.commit().unwrap();
        assert!(stop.ends);
        assert!(stop.reply.is_none());
        assert_eq!(state(&store.db), json!({"kind":"replying"}));
        assert!(finish_turns(&mut store.db, "m1", true).unwrap());
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
        assert!(!finish_turns(&mut store.db, "m1", true).unwrap());
    }

    #[test]
    fn a_new_turn_first_closes_a_turn_left_open_by_a_restart() {
        let (_dir, mut store, _) = fixture();
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"Stop","session_id":"a"}),
        )
        .unwrap();
        tx.execute("UPDATE transcript_cursors SET unreadable=2", [])
            .unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        );
        tx.commit().unwrap();
        assert_eq!(state(&store.db), json!({"kind":"replying"}));
        let unreadable: u32 = store
            .db
            .query_row("SELECT unreadable FROM transcript_cursors", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(unreadable, 0);
        assert!(!finish_turns(&mut store.db, "m1", true).unwrap());
        assert_eq!(state(&store.db), json!({"kind":"replying"}));
    }

    #[test]
    fn agy_background_commands_show_the_output_of_their_task() {
        let (_dir, mut store, t) = fixture_for(Cli::Agy);
        let step = |value: Value| value.to_string() + "\n";
        let task = "95f11c0c-a573-471f-bec0-7f578b0f58cf/task-4";
        let lines = [
            step(json!({"step_index":2,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE",
                "content":"<USER_REQUEST>\nRun sleep 15; echo TP25-DONE and reply only ok.\n</USER_REQUEST>"})),
            step(json!({"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"sleep 15; echo TP25-DONE","WaitMsBeforeAsync":10000}}]})),
            step(json!({"step_index":4,"source":"MODEL","type":"GENERIC","status":"RUNNING",
                "content":format!("Created At: 2026-11-27T10:53:34+08:00\nTool is running as a background task with task id: {task}\nTask Description: sleep 15; echo TP25-DONE\nTask logs are available at: file:///home/u/.gemini/antigravity-cli/brain/x/.system_generated/tasks/task-4.log\nYOU MUST TAKE ONE OF THE FOLLOWING TWO ACTIONS: A) either proceed to other relevant work (if any) or, B) simply update the user with a short message (that you have launched the command and will wait for it to finish) and end the turn.\n DO NOTHING ELSE.")})),
            step(json!({"step_index":5,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE",
                "tool_calls":[{"name":"run_command","args":{"CommandLine":"touch a.txt"}}]})),
            step(json!({"step_index":6,"source":"MODEL","type":"GENERIC","status":"DONE","content":"Command exited with code 0.\n\nNo output from the command."})),
            step(json!({"step_index":7,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"Running command, waiting for completion..."})),
            step(json!({"step_index":8,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE",
                "content":"<USER_REQUEST>\n<hc>t4 nt25 exited (exit 3).</hc>\n</USER_REQUEST>"})),
            step(json!({"step_index":9,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE",
                "content":"The following is a <SYSTEM_MESSAGE> not actually sent by the user. It is provided by the system as important information to pay attention to.\n\n<SYSTEM_MESSAGE>\nReminder: work efficiently.\n</SYSTEM_MESSAGE>"})),
            step(json!({"step_index":10,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE",
                "content":format!("The following is a <SYSTEM_MESSAGE> not actually sent by the user. It is provided by the system as important information to pay attention to.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-11-27T02:53:50Z sender={task} priority=MESSAGE_PRIORITY_HIGH content=Task id \"{task}\" finished with result:\nCommand exited with code 0.\n\nCommand output:\nTP25-DONE\r\n\nLog: file:///home/u/.gemini/antigravity-cli/brain/x/.system_generated/tasks/task-4.log\n</SYSTEM_MESSAGE>")})),
            step(json!({"step_index":11,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"ok"})),
        ]
        .concat();
        feed(&mut store, &t, &lines, false);
        let all = result_entries(&store.db);
        assert_eq!(all[1]["stepId"], all[5]["stepId"]);
        let shown: Vec<Value> = all
            .into_iter()
            .map(|e| match e["kind"].as_str() {
                Some("command") if e["background"] == true => {
                    json!([e["command"], e["head"], "Running in the background"])
                }
                Some("command") => json!([e["command"], e["head"]]),
                _ => e["text"].clone(),
            })
            .collect();
        assert_eq!(
            shown,
            [
                json!("Run sleep 15; echo TP25-DONE and reply only ok."),
                json!(["sleep 15; echo TP25-DONE", "", "Running in the background"]),
                json!([
                    "touch a.txt",
                    "Command exited with code 0.\n\nNo output from the command."
                ]),
                json!("Running command, waiting for completion..."),
                json!("<hc>t4 nt25 exited (exit 3).</hc>"),
                json!([
                    "sleep 15; echo TP25-DONE",
                    "Command exited with code 0.\n\nCommand output:\nTP25-DONE"
                ]),
                json!("ok"),
            ]
        );
        let turns: Vec<String> = store
            .db
            .prepare(
                "SELECT json_extract(entry,'$.turnId') FROM conversation_entries WHERE coalesce(json_extract(entry,'$.content.running'),0)=0 ORDER BY position",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(turns[1], turns[0]);
        assert_eq!(turns[5], turns[0]);
        assert_ne!(turns[4], turns[0]);
    }

    #[test]
    fn a_command_left_without_a_result_shows_as_interrupted() {
        let (_dir, mut store, t) = fixture_for(Cli::Agy);
        let step = |value: Value| value.to_string() + "\n";
        let lines = [
            step(json!({"step_index":25,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE",
                "content":"<USER_REQUEST>\nRun touch b.txt and reply only done4.\n</USER_REQUEST>"})),
            step(json!({"step_index":27,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"touch b.txt","WaitMsBeforeAsync":5000}},
                {"name":"invoke_subagent","args":{"Prompt":"Research"}}]})),
            step(json!({"step_index":29,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE",
                "content":"<USER_REQUEST>\nRun touch c.txt and reply only done5.\n</USER_REQUEST>"})),
        ]
        .concat();
        feed(&mut store, &t, &lines, false);
        let shown = result_fields(&store.db);
        assert_eq!(shown[2]["kind"], "command", "{shown:?}");
        assert_eq!(
            shown[2],
            json!({"kind":"command","stepId":shown[2]["stepId"],"command":"touch b.txt","head":"","tail":null,
                "truncated":false,"omittedBytes":0,"interrupted":true})
        );
        assert_eq!(shown[3]["text"], "Run touch c.txt and reply only done5.");
        assert_eq!(shown.len(), 4, "{shown:?}");
    }

    #[test]
    fn a_turn_cut_short_marks_its_running_command() {
        for event in ["Interrupt", "StopFailure", "SessionEnd"] {
            let (_dir, mut store, t) = fixture_for(Cli::Codex);
            let tx = store.db.transaction().unwrap();
            hook_body(
                &tx,
                json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
            );
            tx.commit().unwrap();
            let call = json!({"type":"response_item","payload":{"type":"function_call","call_id":"call_1","name":"exec_command",
            "arguments":"{\"cmd\":\"cargo test\"}"}})
        .to_string()
            + "\n";
            feed(&mut store, &t, &call, false);
            let tx = store.db.transaction().unwrap();
            hook(
                &tx,
                "m1",
                &json!({"hook_event_name":event,"session_id":"a"}),
            )
            .unwrap();
            tx.commit().unwrap();
            assert!(result_fields(&store.db).is_empty());
            finish_turns(&mut store.db, "m1", true).unwrap();
            let shown = result_fields(&store.db);
            assert_eq!(
                shown,
                [
                    json!({"kind":"command","stepId":"call_1","command":"cargo test","head":"","tail":null,
                "truncated":false,"omittedBytes":0,"interrupted":true})
                ]
            );
            assert_eq!(state(&store.db), json!({"kind":"ready"}));
        }
    }

    #[test]
    fn an_agy_checkpoint_is_a_compaction_divider() {
        let (_dir, mut store, t) = fixture_for(Cli::Agy);
        let step = |value: Value| value.to_string() + "\n";
        let lines = [
            step(json!({"step_index":6,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE",
                "content":"<USER_REQUEST>\n/compact\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-11-27T21:50:20+08:00.\n</ADDITIONAL_METADATA>"})),
            step(json!({"step_index":7,"source":"SYSTEM","type":"CHECKPOINT","status":"DONE","created_at":"2026-11-27T13:50:21Z",
                "input_tokens":3100,"cache_read_tokens":8745,"output_tokens":935,
                "content":"# Resuming from a compaction\n\nYou are continuing work on the task described above, but you have lost access to the full conversation history."})),
            step(json!({"step_index":9,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"1) Troupe handbook passphrase:`TROUPE-5Q8`"})),
        ]
        .concat();
        feed(&mut store, &t, &lines, false);
        assert_eq!(
            entries(&store.db),
            [
                json!({"kind":"user","text":"/compact"}),
                json!({"kind":"divider","reason":"compaction"}),
                json!({"kind":"manager","text":"1) Troupe handbook passphrase:`TROUPE-5Q8`","options":[]}),
            ]
        );
    }

    #[test]
    fn only_a_stop_that_carries_the_reply_waits_for_it() {
        let (_dir, mut store, _) = fixture();
        let tx = store.db.transaction().unwrap();
        let stop = hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"Stop","session_id":"a","last_assistant_message":"Done"}),
        )
        .unwrap();
        assert_eq!(stop.reply.as_deref(), Some("Done"));
        tx.execute("UPDATE manager_clis SET cli='agy'", []).unwrap();
        let agy = hook(
            &tx,
            "m1",
            &json!({"hookEventName":"Stop","conversationId":"a","fullyIdle":true}),
        )
        .unwrap();
        assert!(agy.ends);
        assert!(agy.reply.is_none());
    }

    #[test]
    fn a_reply_counts_as_stored_only_in_the_current_turn() {
        let (_dir, mut store, t) = fixture();
        let said = |role: &str, text: &str, id: &str| {
            json!({"type":role,"uuid":id,"message":{"role":role,"content":[{"type":"text","text":text}]}}).to_string() + "\n"
        };
        feed(
            &mut store,
            &t,
            &[
                said("user", "First sentence", "1"),
                said("assistant", "OK", "2"),
            ]
            .concat(),
            false,
        );
        assert!(replied(&store.db, "m1", "OK").unwrap());
        feed(&mut store, &t, &said("user", "Second sentence", "3"), false);
        assert!(!replied(&store.db, "m1", "OK").unwrap());
        feed(&mut store, &t, &said("assistant", "OK", "4"), false);
        assert!(replied(&store.db, "m1", "OK").unwrap());
        assert!(!replied(&store.db, "m1", "Wrong sentence").unwrap());
    }

    #[test]
    fn claude_esc_marks_the_running_command_and_hides_the_marker() {
        let (_dir, mut store, t) = fixture();
        let record = |role: &str, content: Value| {
            json!({"type":role,"uuid":content.to_string(),"message":{"role":role,"content":content}}).to_string() + "\n"
        };
        let call = |id: &str, command: &str| {
            record(
                "assistant",
                json!([{"type":"tool_use","id":id,"name":"Bash","input":{"command":command}}]),
            )
        };
        let result = |id: &str, output: &str, error: bool| {
            record(
                "user",
                json!([{"type":"tool_result","tool_use_id":id,"content":output,"is_error":error}]),
            )
        };
        let rejected = "The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.";
        let stopped_run = json!({"type":"user","uuid":"t5r","toolUseResult":{"stdout":"Partial","stderr":"","interrupted":true},
            "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t5","content":"Partial"}]}})
        .to_string()
            + "\n";
        let marker = |n: u8| {
            json!({"type":"user","uuid":format!("m{n}"),"message":{"role":"user","content":[
                {"type":"text","text":"[Request interrupted by user for tool use]"}]}})
            .to_string()
                + "\n"
        };
        let lines = [
            record("user", json!([{"type":"text","text":"First sentence"}])),
            call("t1", "true"),
            result("t1", "", false),
            record("assistant", json!([{"type":"text","text":"Finished"}])),
            call("t2", "sleep 100"),
            result("t2", "", false),
            marker(2),
            call("t3", "sleep 200"),
            result("t3", rejected, true),
            marker(3),
            call("t4", "false"),
            result("t4", "Exit code 1", true),
            record("assistant", json!([{"type":"text","text":"Failed"}])),
            call("t5", "make"),
            stopped_run,
            marker(5),
        ]
        .concat();
        feed(&mut store, &t, &lines, false);
        let shown = result_fields(&store.db);
        let command = |id: &str, command: &str, head: &str, interrupted: bool| {
            let mut value = json!({"kind":"command","stepId":id,"command":command,"head":head,"tail":null,
                "truncated":false,"omittedBytes":0});
            if matches!(id, "t3" | "t4") && !interrupted {
                value["failed"] = json!(true);
            }
            if interrupted {
                value["interrupted"] = json!(true);
            }
            value
        };
        assert_eq!(
            shown,
            vec![
                json!({"kind":"user","text":"First sentence"}),
                command("t1", "true", "", false),
                json!({"kind":"manager","text":"Finished","options":[]}),
                command("t2", "sleep 100", "", false),
                command("t2", "sleep 100", "", true),
                command("t3", "sleep 200", "", false),
                command("t3", "sleep 200", "", true),
                command("t4", "false", "Exit code 1", false),
                json!({"kind":"manager","text":"Failed","options":[]}),
                command("t5", "make", "Partial", true),
            ]
        );
    }

    #[test]
    fn an_empty_claude_result_shows_right_away() {
        let (_dir, mut store, t) = fixture();
        let tx = store.db.transaction().unwrap();
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        )
        .unwrap();
        tx.commit().unwrap();
        let lines = [
            json!({"type":"assistant","uuid":"c","message":{"role":"assistant","content":[
                {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"true"}}]}})
            .to_string(),
            json!({"type":"user","uuid":"r","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"t1","content":""}]}})
            .to_string(),
        ]
        .join("\n")
            + "\n";
        feed(&mut store, &t, &lines, false);
        assert_eq!(result_entries(&store.db).len(), 1);
        let tx = store.db.transaction().unwrap();
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"Stop","session_id":"a"}),
        )
        .unwrap();
        tx.commit().unwrap();
        assert!(finish_turns(&mut store.db, "m1", true).unwrap());
        let shown = result_entries(&store.db);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(shown[0].get("interrupted").is_none());
    }

    #[test]
    fn a_turn_cut_short_while_reads_fail_leaves_its_commands_to_the_next_read() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        let item =
            |payload: Value| json!({"type":"response_item","payload":payload}).to_string() + "\n";
        feed(
            &mut store,
            &t,
            &[
                item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"First sentence"}]})),
                item(json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"text(await tools.exec_command({cmd:\"make\"}))\n"})),
            ]
            .concat(),
            false,
        );
        let tx = store.db.transaction().unwrap();
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"Interrupt","session_id":"a"}),
        )
        .unwrap();
        tx.commit().unwrap();
        assert!(finish_turns(&mut store.db, "m1", false).unwrap());
        assert_eq!(state(&store.db), json!({"kind":"ready"}));
        feed(
            &mut store,
            &t,
            &item(
                json!({"type":"custom_tool_call_output","call_id":"c1","output":[{"type":"input_text","text":"ok"}]}),
            ),
            false,
        );
        let shown = result_entries(&store.db);
        assert_eq!(shown.len(), 2, "{shown:?}");
        assert_eq!(shown[1]["head"], "ok");
        assert!(shown[1].get("interrupted").is_none());
    }

    fn codex_esc_fixture() -> (String, String) {
        let fixture = include_str!("../../tests/fixtures/codex_esc/cx1-cx2.jsonl");
        let lines: Vec<&str> = fixture.lines().collect();
        let split = lines
            .iter()
            .rposition(|line| {
                serde_json::from_str::<Value>(line).is_ok_and(|record| {
                    record["type"] == "event_msg"
                        && record["payload"]["type"] == "item_completed"
                        && record["payload"]["item"]["type"] == "CommandExecution"
                })
            })
            .expect("late CommandExecution line");
        (
            format!("{}\n", lines[..split].join("\n")),
            format!("{}\n", lines[split..].join("\n")),
        )
    }

    fn codex_turn_aborted() -> String {
        json!({
            "type":"event_msg",
            "payload":{"type":"turn_aborted","reason":"interrupted"}
        })
        .to_string()
            + "\n"
    }

    #[test]
    fn real_codex_esc_recording_marks_command_interrupted_and_applies_late_completion() {
        let (before_completion, late_completion) = codex_esc_fixture();

        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        feed(&mut store, &t, &before_completion, false);
        codex_interrupt(&mut store);

        let before = result_entries(&store.db);
        let cx1: Vec<&Value> = before
            .iter()
            .filter(|entry| {
                entry["kind"] == "command"
                    && matches!(
                        entry["stepId"].as_str(),
                        Some(
                            "call_f26428c5c1154054b5378b2183a2145f"
                                | "call_30fa36c5092646d2b01a48f2499db4a5"
                        )
                    )
            })
            .collect();
        assert!(!cx1.is_empty());
        assert!(cx1.iter().all(|entry| entry.get("interrupted").is_none()));

        let cx2_before: Vec<&Value> = before
            .iter()
            .filter(|entry| entry["stepId"] == "call_d84aec8bf90a49f0b4c741a173d125e6")
            .collect();
        assert_eq!(cx2_before.len(), 1, "{cx2_before:?}");
        assert_eq!(cx2_before[0]["command"], "sh /var/tmp/tp169b/hb.sh CX2 40");
        assert_eq!(cx2_before[0]["interrupted"], true);
        assert_eq!(cx2_before[0]["head"], "");

        feed(&mut store, &t, &late_completion, false);

        let rows = entries_with_turns(&store.db)
            .into_iter()
            .filter(|(_, entry)| entry["running"] != true)
            .collect::<Vec<_>>();
        let cx2: Vec<&(String, Value)> = rows
            .iter()
            .filter(|(_, content)| content["stepId"] == "call_d84aec8bf90a49f0b4c741a173d125e6")
            .collect();
        assert_eq!(cx2.len(), 2, "{cx2:?}");
        assert_eq!(cx2[0].0, cx2[1].0);
        assert_eq!(cx2[0].1["interrupted"], true);
        assert_eq!(cx2[1].1["command"], "sh /var/tmp/tp169b/hb.sh CX2 40");
        assert!(cx2[1].1.get("interrupted").is_none());
        let head = cx2[1].1["head"].as_str().unwrap();
        assert!(head.starts_with("CX2 tick 0\n"), "{head:?}");
        assert!(head.ends_with("CX2 DONE\n"), "{head:?}");
    }

    #[test]
    fn real_codex_esc_recording_applies_late_completion_after_intervening_turn() {
        let (before_completion, late_completion) = codex_esc_fixture();

        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        feed(&mut store, &t, &before_completion, false);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Continue"),
                codex_say("Check other status first"),
            ],
        );
        feed(&mut store, &t, &late_completion, false);

        let rows = entries_with_turns(&store.db)
            .into_iter()
            .filter(|(_, entry)| entry["running"] != true)
            .collect::<Vec<_>>();
        let cx2: Vec<&(String, Value)> = rows
            .iter()
            .filter(|(_, content)| content["stepId"] == "call_d84aec8bf90a49f0b4c741a173d125e6")
            .collect();
        assert_eq!(cx2.len(), 2, "{cx2:?}");
        assert_eq!(cx2[0].0, cx2[1].0);
        assert_eq!(cx2[0].1["interrupted"], true);
        assert!(cx2[1].1.get("interrupted").is_none());
        assert!(cx2[1].1["head"].as_str().unwrap().ends_with("CX2 DONE\n"));
    }

    #[test]
    fn codex_aborted_output_after_earlier_interrupt_does_not_duplicate_interrupted_entry() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[codex_user("Run CX2"), codex_exec("c1", "make check")],
        );
        codex_interrupt(&mut store);
        feed(
            &mut store,
            &t,
            &codex_item(json!({
                "type":"custom_tool_call_output",
                "call_id":"c1",
                "output":"aborted by user after 9.1s"
            })),
            false,
        );
        let before: Vec<Value> = result_entries(&store.db)
            .into_iter()
            .filter(|entry| entry["stepId"] == "c1")
            .collect();
        assert_eq!(before.len(), 1, "{before:?}");
        assert_eq!(before[0]["interrupted"], true);
        assert_eq!(before[0]["head"], "");

        feed(
            &mut store,
            &t,
            &codex_command_event(Some(1687), "DONE\n"),
            false,
        );
        let after: Vec<Value> = result_entries(&store.db)
            .into_iter()
            .filter(|entry| entry["stepId"] == "c1")
            .collect();
        assert_eq!(after.len(), 2, "{after:?}");
        assert_eq!(after[1]["head"], "DONE\n");
        assert!(after[1].get("interrupted").is_none());
    }

    #[test]
    fn codex_aborted_subagent_preserves_its_output_text() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Dispatch subtask"),
                codex_item(json!({
                    "type":"function_call",
                    "call_id":"s1",
                    "name":"spawn_agent",
                    "arguments":"{\"task_name\":\"Research\"}"
                })),
                codex_item(json!({
                    "type":"function_call_output",
                    "call_id":"s1",
                    "output":"aborted by user after 9.1s"
                })),
            ],
        );
        let results: Vec<Value> = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["kind"] == "subagentResult" && entry["stepId"] == "s1")
            .collect();
        assert_eq!(results.len(), 1, "{results:?}");
        assert_eq!(results[0]["head"], "aborted by user after 9.1s");
    }

    #[test]
    fn codex_turn_aborted_event_interrupts_only_pending_and_running_commands() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        feed(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("done", "echo ok"),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"done",
                    "output":"Script completed\nWall time 0.1 seconds\nOutput:\nok\n"
                })),
                codex_exec("running", "sleep 20"),
                codex_running_output("running", 1, None),
                codex_exec("pending", "sleep 30"),
                codex_turn_aborted(),
            ]
            .concat(),
            false,
        );
        let by_step = |id: &str| -> Vec<Value> {
            result_entries(&store.db)
                .into_iter()
                .filter(|entry| entry["stepId"] == id)
                .collect()
        };
        let done = by_step("done");
        assert_eq!(done.len(), 1, "{done:?}");
        assert!(done[0].get("interrupted").is_none());
        let running = by_step("running");
        assert_eq!(running.len(), 2, "{running:?}");
        assert_eq!(running[1]["interrupted"], true);
        let pending = by_step("pending");
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert_eq!(pending[0]["interrupted"], true);
        assert_eq!(pending[0]["head"], "");
    }

    #[test]
    fn codex_aborted_output_credits_prior_adjacent_competition_drop() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("c1", "make check"),
                codex_running_output("c1", 1, None),
                codex_say("Running in background"),
            ],
        );
        codex_turn(
            &mut store,
            &t,
            &[codex_user("Round two"), codex_exec("c2", "make check")],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(41), "OLD\n"),
            false,
        );
        feed(
            &mut store,
            &t,
            &[
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"c2",
                    "output":"aborted by user after 9.1s"
                })),
                codex_turn_aborted(),
            ]
            .concat(),
            false,
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(42), "NEW\n"),
            false,
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round three"),
                codex_exec("c3", "make check"),
                codex_running_output("c3", 3, None),
            ],
        );
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(43), "THIRD\n"),
            false,
        );
        let c3: Vec<Value> = entries(&store.db)
            .into_iter()
            .filter(|entry| entry["stepId"] == "c3")
            .collect();
        assert_eq!(c3.last().unwrap()["head"], "THIRD\n", "{c3:?}");
    }

    #[test]
    fn pending_codex_interrupt_tracks_only_running_codex_interrupted_commands() {
        let window = Duration::from_secs(120);
        let pending_tools = |db: &Connection, short: &str| -> Vec<String> {
            pending_codex_interrupt(db, short, window)
                .unwrap()
                .into_iter()
                .map(|(tool, _)| tool)
                .collect()
        };
        let set_session_states = |db: &mut Connection,
                                  conversation_state: ConversationState,
                                  manager_state: PaneState| {
            let tx = db.transaction().unwrap();
            let mut stored: Session = store::get(&tx, "session", "session:s").unwrap();
            stored.conversation_state = conversation_state;
            stored.manager_state = manager_state;
            store::put(&tx, "session", "session:s", &stored).unwrap();
            tx.commit().unwrap();
        };

        let (_claude_dir, mut claude_store, _) = fixture_for(Cli::Claude);
        set_session_states(
            &mut claude_store.db,
            ConversationState::Ready,
            PaneState::Known {
                activity: Activity::Idle,
            },
        );
        claude_store
            .db
            .execute(
                "INSERT INTO transcript_tools(session,tool,turn,command,kind,exec_command,interrupted_at_ms) VALUES('session:s','c1','t1','sleep 10','interrupted',1,?)",
                [unix_ms()],
            )
            .unwrap();
        assert!(pending_tools(&claude_store.db, "m1").is_empty());
        assert!(pending_tools(&claude_store.db, "missing").is_empty());

        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        set_session_states(
            &mut store.db,
            ConversationState::Ready,
            PaneState::Known {
                activity: Activity::Idle,
            },
        );
        assert!(pending_tools(&store.db, "m1").is_empty());

        store
            .db
            .execute(
                "INSERT INTO transcript_tools(session,tool,turn,command,kind,interrupted_at_ms) VALUES('session:s','legacy','t0','sleep 5','interrupted',?)",
                [unix_ms()],
            )
            .unwrap();
        assert!(pending_tools(&store.db, "m1").is_empty());

        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Edit files and call MCP"),
                codex_item(json!({
                    "type":"custom_tool_call",
                    "call_id":"patch_1",
                    "name":"apply_patch",
                    "input":"*** Begin Patch\n+text(await tools.exec_command({cmd:\"ls\"}))\n*** End Patch"
                })),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"patch_1",
                    "output":"aborted by user after 1.2s"
                })),
                codex_item(json!({
                    "type":"custom_tool_call",
                    "call_id":"noop_1",
                    "name":"noop",
                    "input":""
                })),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"noop_1",
                    "output":"aborted by user after 0.5s"
                })),
                codex_item(json!({
                    "type":"custom_tool_call",
                    "call_id":"stdin_1",
                    "name":"exec",
                    "input":"text(await tools.write_stdin({session_id:50090,chars:\"\",yield_time_ms:1000}))"
                })),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"stdin_1",
                    "output":"aborted by user after 0.6s"
                })),
                codex_item(json!({
                    "type":"function_call",
                    "call_id":"mcp_1",
                    "name":"mcp__linear__get_issue",
                    "arguments":"{\"cmd\":\"ENG-104\"}"
                })),
                codex_item(json!({
                    "type":"function_call_output",
                    "call_id":"mcp_1",
                    "output":"aborted by user after 0.8s"
                })),
            ],
        );
        assert!(pending_tools(&store.db, "m1").is_empty());
        let non_exec_rows: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM transcript_tools WHERE session='session:s' AND kind='interrupted'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(non_exec_rows, 0);
        let non_exec: Vec<Value> = result_entries(&store.db)
            .into_iter()
            .filter(|entry| {
                matches!(
                    entry["stepId"].as_str(),
                    Some("patch_1" | "noop_1" | "stdin_1" | "mcp_1")
                )
            })
            .collect();
        assert_eq!(non_exec.len(), 4, "{non_exec:?}");
        assert!(non_exec.iter().all(|entry| entry["interrupted"] == true));

        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Background run"),
                codex_exec("bg", "echo bg"),
                codex_running_output("bg", 1, None),
            ],
        );
        assert!(pending_tools(&store.db, "m1").is_empty());

        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Interrupt"),
                codex_exec("c1", "make check"),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"c1",
                    "output":"aborted by user after 9.1s"
                })),
            ],
        );
        assert_eq!(pending_tools(&store.db, "m1"), vec!["c1".to_owned()]);

        set_session_states(
            &mut store.db,
            ConversationState::Stopped,
            PaneState::Known {
                activity: Activity::Idle,
            },
        );
        assert!(pending_tools(&store.db, "m1").is_empty());

        set_session_states(&mut store.db, ConversationState::Ready, PaneState::Closed);
        assert!(pending_tools(&store.db, "m1").is_empty());

        set_session_states(
            &mut store.db,
            ConversationState::Ready,
            PaneState::Known {
                activity: Activity::Blocked {
                    reason: BlockedReason::Error,
                    message: "User exited CLI".into(),
                    actions: vec![RecoveryAction::Relaunch],
                    quota_exhausted: None,
                },
            },
        );
        assert!(pending_tools(&store.db, "m1").is_empty());

        set_session_states(
            &mut store.db,
            ConversationState::Ready,
            PaneState::Known {
                activity: Activity::Idle,
            },
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Interrupt again"),
                codex_exec("c2", "sleep 40"),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"c2",
                    "output":"aborted by user after 2.0s"
                })),
            ],
        );
        assert_eq!(
            pending_tools(&store.db, "m1"),
            vec!["c1".to_owned(), "c2".to_owned()]
        );

        feed(
            &mut store,
            &t,
            &codex_command_event_for("sleep 40", Some(42), "DONE\n"),
            false,
        );
        assert_eq!(pending_tools(&store.db, "m1"), vec!["c1".to_owned()]);
        feed(
            &mut store,
            &t,
            &codex_command_event(Some(41), "DONE\n"),
            false,
        );
        assert!(pending_tools(&store.db, "m1").is_empty());

        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Interrupted while running"),
                codex_exec("c3", "sleep 50"),
                codex_running_output("c3", 2, None),
                codex_turn_aborted(),
            ],
        );
        assert_eq!(pending_tools(&store.db, "m1"), vec!["c3".to_owned()]);
        assert_eq!(last_command_entry(&store.db, "bg").get("interrupted"), None);
        assert_eq!(last_command_entry(&store.db, "c3")["interrupted"], true);

        store
            .db
            .execute(
                "INSERT INTO transcript_tools(session,tool,turn,command,kind,step,exec_command,interrupted_at_ms)
                 VALUES('session:s','legacy_non_exec','t-legacy','apply_patch','interrupted','legacy_non_exec',0,?1)",
                [unix_ms()],
            )
            .unwrap();
        assert_eq!(pending_tools(&store.db, "m1"), vec!["c3".to_owned()]);
    }

    #[test]
    fn codex_esc_keeps_earlier_turn_background_running_command_and_interrupts_only_current_turn() {
        for via_hook in [true, false] {
            let (_dir, mut store, t) = fixture_for(Cli::Codex);
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round one"),
                    codex_exec("bg", "make bg"),
                    codex_running_output("bg", 1, Some(1001)),
                    codex_say("Running in background"),
                ],
            );
            codex_turn(
                &mut store,
                &t,
                &[
                    codex_user("Round two"),
                    codex_exec("cur_running", "sleep 20"),
                    codex_running_output("cur_running", 2, Some(1002)),
                    codex_exec("cur_pending", "sleep 30"),
                ],
            );
            if via_hook {
                codex_interrupt(&mut store);
            } else {
                feed(&mut store, &t, &codex_turn_aborted(), false);
            }

            let bg_entries: Vec<Value> = result_entries(&store.db)
                .into_iter()
                .filter(|entry| entry["stepId"] == "bg")
                .collect();
            assert_eq!(
                bg_entries.len(),
                1,
                "via_hook={via_hook}, bg={bg_entries:?}"
            );
            assert_eq!(
                bg_entries[0].get("interrupted"),
                None,
                "via_hook={via_hook}, bg={bg_entries:?}"
            );

            let cur_running = last_command_entry(&store.db, "cur_running");
            assert_eq!(
                cur_running["interrupted"], true,
                "via_hook={via_hook}, cur_running={cur_running}"
            );
            let cur_pending = last_command_entry(&store.db, "cur_pending");
            assert_eq!(
                cur_pending["interrupted"], true,
                "via_hook={via_hook}, cur_pending={cur_pending}"
            );
            assert_eq!(cur_pending["head"], "");

            feed(
                &mut store,
                &t,
                &codex_command_event_for("make bg", Some(1001), "BG DONE\n"),
                false,
            );
            let bg_after: Vec<(String, Value)> = entries_with_turns(&store.db)
                .into_iter()
                .filter(|(_, entry)| entry["running"] != true)
                .collect::<Vec<_>>()
                .into_iter()
                .filter(|(_, content)| content["stepId"] == "bg")
                .collect();
            assert_eq!(bg_after.len(), 2, "via_hook={via_hook}, bg={bg_after:?}");
            assert_eq!(bg_after[0].0, bg_after[1].0);
            assert_eq!(bg_after[1].1["head"], "BG DONE\n");
            assert_eq!(bg_after[1].1.get("interrupted"), None);
        }

        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("bg", "make bg"),
                codex_running_output("bg", 1, Some(2001)),
                codex_say("Running in background"),
            ],
        );
        let tx = store.db.transaction().unwrap();
        hook_body(&tx, json!({"hook_event_name":"Stop","session_id":"a"}));
        tx.commit().unwrap();
        codex_interrupt(&mut store);
        let bg_entries: Vec<Value> = result_entries(&store.db)
            .into_iter()
            .filter(|entry| entry["stepId"] == "bg")
            .collect();
        assert_eq!(bg_entries.len(), 1, "{bg_entries:?}");
        assert_eq!(bg_entries[0].get("interrupted"), None, "{bg_entries:?}");

        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        feed(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("bg", "make bg"),
                codex_running_output("bg", 1, Some(3001)),
                codex_user("Round two"),
                codex_exec("cur", "sleep 15"),
                codex_running_output("cur", 2, Some(3002)),
                codex_turn_aborted(),
            ]
            .concat(),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "bg").get("interrupted"), None);
        assert_eq!(last_command_entry(&store.db, "cur")["interrupted"], true);
    }

    #[test]
    fn codex_interrupt_hook_read_failure_then_next_prompt_still_interrupts_on_turn_aborted() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("cur", "sleep 20"),
                codex_running_output("cur", 1, Some(1101)),
                codex_say("Still running"),
            ],
        );
        let tx = store.db.transaction().unwrap();
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"Interrupt","session_id":"a"}),
        )
        .unwrap();
        tx.commit().unwrap();
        let tx = store.db.transaction().unwrap();
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        )
        .unwrap();
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[codex_turn_aborted(), codex_user("Round two")].concat(),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "cur")["interrupted"], true);
        let kind: String = store
            .db
            .query_row(
                "SELECT kind FROM transcript_tools WHERE session='session:s' AND tool='cur'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kind, "interrupted");
    }

    #[test]
    fn codex_no_interrupt_hook_next_prompt_before_turn_aborted_still_interrupts() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("cur", "sleep 20"),
                codex_running_output("cur", 1, Some(1102)),
                codex_say("Still running"),
            ],
        );
        let tx = store.db.transaction().unwrap();
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        )
        .unwrap();
        tx.commit().unwrap();
        feed(
            &mut store,
            &t,
            &[codex_turn_aborted(), codex_user("Round two")].concat(),
            false,
        );
        assert_eq!(last_command_entry(&store.db, "cur")["interrupted"], true);
        let kind: String = store
            .db
            .query_row(
                "SELECT kind FROM transcript_tools WHERE session='session:s' AND tool='cur'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kind, "interrupted");
    }

    #[test]
    fn codex_lost_stop_then_next_prompt_hook_and_esc_before_user_item_keeps_earlier_background() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("bg", "make bg"),
                codex_running_output("bg", 1, Some(2101)),
                codex_say("Running in background"),
            ],
        );
        let tx = store.db.transaction().unwrap();
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"UserPromptSubmit","session_id":"a"}),
        )
        .unwrap();
        tx.commit().unwrap();
        codex_interrupt(&mut store);
        assert_eq!(last_command_entry(&store.db, "bg").get("interrupted"), None);
        let kind: String = store
            .db
            .query_row(
                "SELECT kind FROM transcript_tools WHERE session='session:s' AND tool='bg'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kind, "finished");
    }

    #[test]
    fn codex_delayed_previous_turn_stop_hook_does_not_mark_next_turn_running_command_background() {
        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round one"),
                codex_exec("bg_1", "make bg"),
                codex_running_output("bg_1", 1, Some(3101)),
                codex_say("First reply"),
            ],
        );
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Round two"),
                codex_exec("cur_2", "make cur"),
                codex_running_output("cur_2", 2, Some(3102)),
            ],
        );
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"Stop","session_id":"a","last_assistant_message":"First reply"}),
        );
        tx.commit().unwrap();
        feed(&mut store, &t, &codex_turn_aborted(), false);
        assert_eq!(
            last_command_entry(&store.db, "bg_1").get("interrupted"),
            None
        );
        assert_eq!(last_command_entry(&store.db, "cur_2")["interrupted"], true);
    }

    #[test]
    fn interrupted_rows_expire_for_polling_and_are_cleaned_up_on_retention_and_lifecycle_events() {
        let count_interrupted = |db: &Connection| -> i64 {
            db.query_row(
                "SELECT COUNT(*) FROM transcript_tools WHERE session='session:s' AND kind='interrupted'",
                [],
                |row| row.get(0),
            )
            .unwrap()
        };
        let set_running = |db: &mut Connection| {
            let tx = db.transaction().unwrap();
            let mut stored: Session = store::get(&tx, "session", "session:s").unwrap();
            stored.conversation_state = ConversationState::Ready;
            stored.manager_state = PaneState::Known {
                activity: Activity::Idle,
            };
            store::put(&tx, "session", "session:s", &stored).unwrap();
            tx.commit().unwrap();
        };

        let (_dir, mut store, t) = fixture_for(Cli::Codex);
        set_running(&mut store.db);
        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Interrupt command"),
                codex_exec("c1", "make check"),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"c1",
                    "output":"aborted by user after 9.1s"
                })),
            ],
        );
        let interrupted_at: i64 = store
            .db
            .query_row(
                "SELECT interrupted_at_ms FROM transcript_tools WHERE session='session:s' AND tool='c1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let window = Duration::from_secs(120);
        let retention = Duration::from_secs(3600);
        assert_eq!(
            pending_codex_interrupt_at(&store.db, "m1", interrupted_at + 50_000, window).unwrap(),
            vec![("c1".to_owned(), Duration::from_secs(70))]
        );
        assert_eq!(
            pending_codex_interrupt_at(&store.db, "m1", interrupted_at - 5_000, window).unwrap(),
            vec![("c1".to_owned(), window)]
        );
        assert!(
            pending_codex_interrupt_at(&store.db, "m1", interrupted_at + 120_000, window)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            prune_interrupted_at(&store.db, "m1", interrupted_at + 3_599_000, retention).unwrap(),
            0
        );
        assert_eq!(count_interrupted(&store.db), 1);
        assert_eq!(
            prune_interrupted_at(&store.db, "m1", interrupted_at + 3_600_000, retention).unwrap(),
            1
        );
        assert_eq!(count_interrupted(&store.db), 0);

        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Previous interruption"),
                codex_exec("c2_old", "sleep 30"),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"c2_old",
                    "output":"aborted by user after 1.5s"
                })),
            ],
        );
        assert_eq!(count_interrupted(&store.db), 1);
        codex_turn(
            &mut store,
            &t,
            &[codex_user("Before exit"), codex_exec("c2", "sleep 40")],
        );
        let tx = store.db.transaction().unwrap();
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"SessionEnd","session_id":"a"}),
        )
        .unwrap();
        tx.commit().unwrap();
        finish_turns(&mut store.db, "m1", false).unwrap();
        assert_eq!(count_interrupted(&store.db), 1);

        let tx = store.db.transaction().unwrap();
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"SessionEnd","session_id":"a"}),
        )
        .unwrap();
        tx.commit().unwrap();
        finish_turns(&mut store.db, "m1", true).unwrap();
        assert_eq!(last_command_entry(&store.db, "c2")["interrupted"], true);
        assert_eq!(count_interrupted(&store.db), 0);

        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Before reopening"),
                codex_exec("c3", "make test"),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"c3",
                    "output":"aborted by user after 2.0s"
                })),
            ],
        );
        assert_eq!(count_interrupted(&store.db), 1);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"SessionStart","session_id":"a","source":"resume"}),
        );
        tx.commit().unwrap();
        assert_eq!(count_interrupted(&store.db), 1);
        let tx = store.db.transaction().unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"SessionStart","session_id":"b","source":"startup"}),
        );
        tx.commit().unwrap();
        assert_eq!(count_interrupted(&store.db), 0);

        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Before Handoff"),
                codex_exec("c3b", "make lint"),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"c3b",
                    "output":"aborted by user after 1.1s"
                })),
            ],
        );
        assert_eq!(count_interrupted(&store.db), 1);
        let tx = store.db.transaction().unwrap();
        remember_cli(&tx, &SessionId("session:s".into()), &Cli::Claude, &[]).unwrap();
        hook_body(
            &tx,
            json!({"hook_event_name":"SessionStart","session_id":"c","source":"startup"}),
        );
        tx.commit().unwrap();
        assert_eq!(count_interrupted(&store.db), 0);
        let tx = store.db.transaction().unwrap();
        remember_cli(&tx, &SessionId("session:s".into()), &Cli::Codex, &[]).unwrap();
        tx.commit().unwrap();

        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Before archival"),
                codex_exec("c4", "make build"),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"c4",
                    "output":"aborted by user after 1.0s"
                })),
            ],
        );
        assert_eq!(count_interrupted(&store.db), 1);
        assert_eq!(forget_interrupted(&store.db, "session:s").unwrap(), 1);
        assert_eq!(count_interrupted(&store.db), 0);

        codex_turn(
            &mut store,
            &t,
            &[
                codex_user("Process exit cleanup"),
                codex_exec("c5", "sleep 60"),
                codex_item(json!({
                    "type":"custom_tool_call_output",
                    "call_id":"c5",
                    "output":"aborted by user after 1.0s"
                })),
            ],
        );
        assert!(!needs_stopped_cleanup(&store.db, "m1").unwrap());
        let tx = store.db.transaction().unwrap();
        let mut stored: Session = store::get(&tx, "session", "session:s").unwrap();
        stored.manager_state = PaneState::Closed;
        store::put(&tx, "session", "session:s", &stored).unwrap();
        tx.commit().unwrap();
        assert!(needs_stopped_cleanup(&store.db, "m1").unwrap());
        assert_eq!(
            prune_interrupted_at(&store.db, "m1", unix_ms(), retention).unwrap(),
            1
        );
        assert!(!needs_stopped_cleanup(&store.db, "m1").unwrap());
        assert_eq!(count_interrupted(&store.db), 0);

        let tx = store.db.transaction().unwrap();
        let mut stored: Session = store::get(&tx, "session", "session:s").unwrap();
        stored.manager_state = PaneState::Known {
            activity: Activity::Blocked {
                reason: BlockedReason::Error,
                message: "CLI process exited".into(),
                actions: vec![RecoveryAction::Resume, RecoveryAction::NextLevel],
                quota_exhausted: None,
            },
        };
        store::put(&tx, "session", "session:s", &stored).unwrap();
        tx.commit().unwrap();
        assert!(session_stopped(
            &store::get::<Session>(&store.db, "session", "session:s").unwrap()
        ));

        let (_claude_dir, mut claude_store, ct) = fixture();
        let claude_lines = jsonl(&[
            json!({"type":"user","uuid":"u1","message":{"role":"user","content":"Run it"}}),
            json!({"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[
                {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sleep 10"}}
            ]}}),
            json!({"type":"user","uuid":"r1","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"t1","content":""}
            ]}}),
            json!({"type":"user","uuid":"m1","message":{"role":"user","content":[
                {"type":"text","text":"[Request interrupted by user for tool use]"}
            ]}}),
        ]);
        feed(&mut claude_store, &ct, &claude_lines, false);
        assert_eq!(count_interrupted(&claude_store.db), 0);

        let claude_osc = jsonl(&[
            json!({"type":"user","uuid":"u2","message":{"role":"user","content":"Again"}}),
            json!({"type":"assistant","uuid":"a2","message":{"role":"assistant","content":[
                {"type":"tool_use","id":"t2","name":"Bash","input":{"command":"sleep 20"}}
            ]}}),
        ]);
        feed(&mut claude_store, &ct, &claude_osc, false);
        interrupt_turn(&mut claude_store.db);
        assert_eq!(count_interrupted(&claude_store.db), 1);
        let next_user = jsonl(&[
            json!({"type":"user","uuid":"u3","message":{"role":"user","content":"Next round"}}),
        ]);
        feed(&mut claude_store, &ct, &next_user, false);
        assert_eq!(count_interrupted(&claude_store.db), 0);
    }

    #[test]
    fn has_interruptible_commands_matches_pending_and_current_turn_running_only() {
        let (_dir, store, _t) = fixture_for(Cli::Codex);
        let db = &store.db;
        assert!(!has_interruptible_commands(db, "session:s").unwrap());

        db.execute(
            "INSERT INTO transcript_tools(session,tool,turn,command,kind,background,result)
             VALUES('session:s','done','turn-1','echo ok','finished',0,'ok\n'),
                   ('session:s','bg_cmd','turn-1','sleep 10','command',1,NULL),
                   ('session:s','bg_run','turn-1','make bg','finished',1,'Script running with cell ID 1'),
                   ('session:s','interrupted','turn-1','make stop','interrupted',0,'Script running with cell ID 2')",
            [],
        )
        .unwrap();
        assert!(!has_interruptible_commands(db, "session:s").unwrap());

        db.execute(
            "INSERT INTO transcript_tools(session,tool,turn,command,kind,background,hook_background,result)
             VALUES('session:s','hook_bg','turn-1','make old','finished',0,1,'Script running with cell ID 3')",
            [],
        )
        .unwrap();
        assert!(!has_interruptible_commands(db, "session:s").unwrap());

        db.execute(
            "INSERT INTO transcript_turns(session,turn) VALUES('session:s','turn-2')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO transcript_tools(session,tool,turn,command,kind,background,hook_background,result)
             VALUES('session:s','earlier_run','turn-1','make earlier','finished',0,0,'Script running with cell ID 4')",
            [],
        )
        .unwrap();
        assert!(!has_interruptible_commands(db, "session:s").unwrap());

        db.execute(
            "INSERT INTO transcript_tools(session,tool,turn,command,kind,background,hook_background,result)
             VALUES('session:s','cur_run','turn-2','make cur','finished',0,0,'Script running with cell ID 5')",
            [],
        )
        .unwrap();
        assert!(has_interruptible_commands(db, "session:s").unwrap());

        db.execute("DELETE FROM transcript_tools WHERE tool='cur_run'", [])
            .unwrap();
        assert!(!has_interruptible_commands(db, "session:s").unwrap());

        db.execute("DELETE FROM transcript_turns WHERE session='session:s'", [])
            .unwrap();
        assert!(has_interruptible_commands(db, "session:s").unwrap());

        db.execute("DELETE FROM transcript_tools WHERE tool='earlier_run'", [])
            .unwrap();
        assert!(!has_interruptible_commands(db, "session:s").unwrap());

        db.execute(
            "INSERT INTO transcript_tools(session,tool,turn,command,kind,background)
             VALUES('session:s','pending','turn-2','make wait','command',0)",
            [],
        )
        .unwrap();
        assert!(has_interruptible_commands(db, "session:s").unwrap());

        db.execute(
            "UPDATE transcript_tools SET kind='awaiting_call_output' WHERE tool='pending'",
            [],
        )
        .unwrap();
        assert!(has_interruptible_commands(db, "session:s").unwrap());
    }

    #[test]
    fn manager_same_cli_flags_change_records_flags_and_emits_handoff_divider() -> Result<()> {
        let (_dir, mut store, _) = fixture();
        let id = SessionId("session:s".into());
        let tx = store.db.transaction()?;
        remember_cli(&tx, &id, &Cli::Codex, &[])?;
        hook_body(
            &tx,
            json!({"hook_event_name":"SessionStart","session_id":"s1","source":"startup"}),
        );
        tx.commit()?;

        let tx = store.db.transaction()?;
        remember_cli(&tx, &id, &Cli::Codex, &["-p".into(), "custom".into()])?;
        hook_body(&tx, json!({"hook_event_name":"Stop","session_id":"s1"}));
        tx.commit()?;
        let saved: Session = store::get(&store.db, "session", &id.0)?;
        assert_eq!(saved.cli_sessions.len(), 1);
        assert!(saved.cli_sessions[0].flags.is_empty());
        assert!(
            !entries(&store.db)
                .iter()
                .any(|entry| entry["kind"] == "divider" && entry["reason"] == "handoff")
        );

        let tx = store.db.transaction()?;
        hook_body(
            &tx,
            json!({"hook_event_name":"SessionStart","session_id":"s2","source":"startup"}),
        );
        tx.commit()?;
        let saved: Session = store::get(&store.db, "session", &id.0)?;
        assert_eq!(saved.cli_sessions.len(), 2);
        assert!(saved.cli_sessions[0].flags.is_empty());
        assert_eq!(saved.cli_sessions[1].flags, vec!["-p", "custom"]);
        assert!(
            entries(&store.db)
                .iter()
                .any(|entry| entry["kind"] == "divider" && entry["reason"] == "handoff")
        );
        Ok(())
    }
}

#[cfg(test)]
#[path = "transcript_isolation_tests.rs"]
mod isolation;

#[cfg(test)]
#[path = "manager_transcript_proptest.rs"]
mod proptest_attribution;
