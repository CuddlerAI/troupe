use super::*;
use launch::{cli_name, unix_ms};
use rusqlite::{Connection, OptionalExtension};
use troupe_contract::config::CliProfileConfig;

const UNKNOWN_RESET: i64 = 60 * 60 * 1000;
const ARCHIVE_RETRY_MS: i64 = 30_000;
const RESUME_WINDOW: i64 = 24 * 60 * 60 * 1000;
const STRIKE_WINDOW: i64 = 15 * 60 * 1000;
const CLI_QUOTA_MESSAGES: [&str; 3] = ["额度已用完", "额度用完", "额度不足"];
const SCREEN_LINES: usize = 30;
const IDLE_WAKE: i64 = 60 * 1000;
const CODEX_ROLLOUT_SIGNAL: i64 = -1;
pub(super) const LOGIN_MESSAGE: &str =
    "Sign in to the CLI again to continue or switch to the next level";

pub(super) fn held(activity: &Value) -> bool {
    activity["kind"] == "blocked"
        && (activity["quotaExhausted"].is_object()
            || activity["message"] == LOGIN_MESSAGE
            || activity["message"]
                .as_str()
                .is_some_and(|message| message.starts_with(handoff::NOT_READY)))
}

#[derive(Debug, PartialEq)]
struct Limit {
    model: bool,
    window: Option<&'static str>,
    resets_ms: Option<i64>,
}

fn claude_limit(text: &str) -> Option<Limit> {
    let lower = text.to_lowercase();
    let own = (lower.contains("hit your") && lower.contains("limit"))
        || lower.contains("usage limit reached")
        || (lower.contains("limit reached") && lower.contains("resets"))
        || lower.contains("have exhausted");
    if !own {
        return None;
    }
    let window =
        if lower.contains("session") || lower.contains("5-hour") || lower.contains("five-hour") {
            Some("five_hour")
        } else if lower.contains("weekly") || lower.contains("7-day") || lower.contains("seven-day")
        {
            Some("seven_day")
        } else {
            None
        };
    let resets_ms = text.split_once('|').and_then(|(_, rest)| {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits
            .parse::<i64>()
            .ok()
            .and_then(|seconds| seconds.checked_mul(1000))
    });
    Some(Limit {
        model: lower.contains("opus") || lower.contains("sonnet"),
        window,
        resets_ms,
    })
}

pub(super) fn screen_line(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.trim_end().lines().collect();
    lines[lines.len().saturating_sub(SCREEN_LINES)..]
        .iter()
        .map(|line| line.trim())
        .find(|line| {
            let lower = line.to_lowercase();
            (lower.contains("hit your") && lower.contains("limit"))
                || lower.contains("usage limit")
                || lower.contains("quota exceeded")
                || lower.contains("exceeded your current quota")
                || lower.contains("quota will reset")
                || lower.contains("resource_exhausted")
                || lower.contains("exhausted your")
                || CLI_QUOTA_MESSAGES
                    .iter()
                    .any(|message| line.contains(message))
        })
        .map(str::to_owned)
}

pub(super) fn suspected(line: &str) -> String {
    format!("Possible quota exhaustion: {line}")
}

fn reported_limit(body: &Value) -> Option<Limit> {
    if crate::hook::event_name(body) != Some("StopFailure") || body["error"] != "rate_limit" {
        return None;
    }
    claude_limit(&format!(
        "{}\n{}",
        body["last_assistant_message"].as_str().unwrap_or(""),
        body["error_details"].as_str().unwrap_or("")
    ))
}

pub(super) fn claude_notice(
    db: &Connection,
    short: &str,
    body: &Value,
) -> Result<Option<QuotaLimitNotice>> {
    if crate::hook::event_name(body) != Some("StopFailure") || body["error"] != "rate_limit" {
        return Ok(None);
    }
    let limit = reported_limit(body).unwrap_or(Limit {
        model: false,
        window: None,
        resets_ms: None,
    });
    let message = ["last_assistant_message", "error_details"]
        .iter()
        .filter_map(|key| body[*key].as_str())
        .flat_map(str::lines)
        .find(|line| claude_limit(line).is_some())
        .unwrap_or("Claude request rate limited");
    let resets_at = reported_reset(db, short, &limit, unix_ms())
        .map(|at| rfc3339(db, at))
        .transpose()?;
    Ok(Some(QuotaLimitNotice {
        message: message.into(),
        window: limit.window.map(str::to_owned),
        resets_at,
    }))
}

pub(super) fn codex_notice(
    db: &Connection,
    limits: &Value,
) -> Result<Option<Option<QuotaLimitNotice>>> {
    let mut observed = false;
    for key in ["primary", "secondary"] {
        let period = &limits[key];
        let Some(used) = period["used_percent"].as_f64() else {
            continue;
        };
        observed = true;
        if used < 100.0 {
            continue;
        }
        let resets_at = match period["resets_at"].as_i64() {
            Some(seconds) => db.query_row(
                "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', ?, 'unixepoch')",
                [seconds],
                |r| r.get(0),
            )?,
            None => None,
        };
        return Ok(Some(Some(QuotaLimitNotice {
            message: "Codex usage limit reached".into(),
            window: Some(match period["window_minutes"].as_u64() {
                Some(300) => "five_hour".into(),
                Some(10080) => "seven_day".into(),
                Some(minutes) => format!("{minutes} min"),
                None => key.into(),
            }),
            resets_at,
        })));
    }
    if limits["rate_limit_reached_type"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
        || limits["spend_control_reached"] == true
    {
        return Ok(Some(Some(QuotaLimitNotice {
            message: "Codex usage limit reached".into(),
            resets_at: None,
            window: None,
        })));
    }
    Ok(observed.then_some(None))
}

pub(super) fn note_codex_rollout(
    db: &Connection,
    session: &Session,
    path: &str,
    notice: &QuotaLimitNotice,
) -> Result<()> {
    db.execute(
        "INSERT INTO manager_signals(session,seq,body)
         SELECT owner,?2,json_object('generation',generation,'path',?3,'profile',?4,'resetsAt',?5)
         FROM doc_owners WHERE kind='session' AND owner=?1
         ON CONFLICT(session,seq) DO UPDATE SET body=excluded.body",
        params![
            session.id.0,
            CODEX_ROLLOUT_SIGNAL,
            path,
            session.current_profile_id.as_ref().map(|id| &id.0),
            notice.resets_at
        ],
    )?;
    Ok(())
}

pub(crate) fn note(db: &Connection, short: &str, seq: u64, body: &Value) -> Result<()> {
    let event = crate::hook::event_name(body);
    if !matches!(event, Some("StopFailure" | "Stop")) {
        return Ok(());
    }
    let owner: Option<(String, String)> = db
        .query_row(
            "SELECT kind,owner FROM doc_owners WHERE short=?",
            [short],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((kind, owner)) = owner {
        match kind.as_str() {
            "pane" => return note_pane(db, &PaneId(owner), seq, body),
            "session" if reported_limit(body).is_some() => {
                db.execute(
                    "INSERT OR IGNORE INTO manager_queue(sequence,session,event,message,report)
                     SELECT sequence,session,event,message,report FROM manager_turn_notices WHERE session=?",
                    [&owner],
                )?;
                db.execute("DELETE FROM manager_turn_notices WHERE session=?", [&owner])?;
                db.execute(
                    "INSERT OR IGNORE INTO manager_signals(session,seq,body) VALUES(?,?,?)",
                    params![owner, seq, body.to_string()],
                )?
            }
            "session"
                if event == Some("StopFailure") && body["error"] != "authentication_failed" =>
            {
                let now = unix_ms();
                let repeated = db.execute("UPDATE manager_clis SET failure_ms=0 WHERE session=? AND failure_ms BETWEEN ? AND ?",params![owner,now-STRIKE_WINDOW,now])?>0;
                if repeated {
                    db.execute(
                        "INSERT OR IGNORE INTO manager_signals(session,seq,body) VALUES(?,?,?)",
                        params![owner, seq, body.to_string()],
                    )?
                } else {
                    db.execute(
                        "UPDATE manager_clis SET failure_ms=? WHERE session=?",
                        params![now, owner],
                    )?
                }
            }
            "session" if event == Some("Stop") && body["fullyIdle"] != false => {
                db.execute(
                    "UPDATE manager_clis SET failure_ms=0 WHERE session=?",
                    [&owner],
                )?;
                db.execute(
                    "DELETE FROM manager_turn_notices WHERE session=? AND awaiting_prompt=0",
                    [&owner],
                )?
            }
            _ => 0,
        };
    }
    Ok(())
}

pub(crate) fn restore_pending_reports(db: &Connection) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT s.pane,s.seq,s.body FROM pane_signals s
         JOIN pane_launches l ON l.pane=s.pane AND l.hook_machine IS NOT NULL
         JOIN doc_owners o ON o.kind='pane' AND o.owner=s.pane
         JOIN doc_reports r ON r.short=o.short AND r.seq=s.seq AND r.kind='hook' AND r.data=s.body",
    )?;
    let pending = stmt
        .query_map([], |r| {
            Ok((
                PaneId(r.get(0)?),
                r.get::<_, u64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, seq, body) in pending {
        note_pane(db, &id, seq, &serde_json::from_str(&body)?)?;
    }
    Ok(())
}

fn note_pane(db: &Connection, id: &PaneId, seq: u64, body: &Value) -> Result<()> {
    if let Some(limit) = reported_limit(body) {
        let source = db.query_row(
            "SELECT hook_machine,hook_profile FROM pane_launches WHERE pane=? AND hook_machine IS NOT NULL",
            [&id.0], |r| Ok((MachineId(r.get(0)?), r.get::<_, usize>(1)?)),
        ).optional()?;
        if let Some((machine, index)) = source
            && let Some(level) = level(db, id)?
            && let Some(profile) = level.profile(index)
        {
            let reset = record(
                db,
                &level.pane.short_id.0,
                &machine,
                &profile.config,
                &limit,
            )?;
            remember_return(db, &id.0, &profile.id, reset)?;
        }
    }
    db.execute(
        "INSERT OR REPLACE INTO pane_signals(pane,seq,body,doc_generation,profile_index)
         SELECT l.pane,?2,?3,o.generation,l.hook_profile FROM pane_launches l
         JOIN doc_owners o ON o.kind='pane' AND o.owner=l.pane
         WHERE l.pane=?1 AND l.hook_generation=l.launch_generation",
        params![id.0, seq, body.to_string()],
    )?;
    Ok(())
}

pub(super) fn exhausted(db: &Connection, machine: &MachineId, profile: &CliProfileConfig) -> bool {
    let now = unix_ms();
    let _ = db.execute("DELETE FROM cli_quota WHERE until_ms<=?", [now]);
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM cli_quota WHERE machine=? AND cli=? AND (scope='' OR scope=?))",
        params![machine.0, cli_name(&profile.cli), profile.model],
        |row| row.get(0),
    )
    .unwrap_or(false)
}

fn known_reset(
    db: &Connection,
    machine: &MachineId,
    profile: &CliProfileConfig,
) -> Result<Option<Option<i64>>> {
    let mut stmt = db.prepare(
        "SELECT resets_ms FROM cli_quota WHERE machine=? AND cli=? AND (scope='' OR scope=?)",
    )?;
    let resets = stmt
        .query_map(
            params![machine.0, cli_name(&profile.cli), profile.model],
            |row| row.get::<_, Option<i64>>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if resets.is_empty() {
        return Ok(None);
    }
    if resets.iter().any(Option::is_none) {
        return Ok(Some(None));
    }
    Ok(Some(resets.into_iter().flatten().max()))
}

fn rfc3339(db: &Connection, ms: i64) -> Result<String> {
    Ok(db.query_row(
        "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', ?/1000, 'unixepoch')",
        [ms],
        |row| row.get(0),
    )?)
}

struct Level {
    pane: Pane,
    worktree: Worktree,
    team: FrozenTeam,
    order: Vec<CliProfileId>,
    current: usize,
    delivery: launch::Delivery,
}

impl Level {
    fn profile(&self, index: usize) -> Option<&CliProfile> {
        let id = self.order.get(index)?;
        self.team
            .cli_profiles
            .iter()
            .find(|profile| profile.id == *id)
    }
}

fn level(db: &Connection, id: &PaneId) -> Result<Option<Level>> {
    let pane: Pane = store::get(db, "pane", &id.0)?;
    let wt: Worktree = store::get(db, "worktree", &pane.worktree_id.0)?;
    let mut team = profile_order::role_team(db, &wt, &pane)?;
    let Some(role) = &pane.role else {
        return Ok(None);
    };
    let Some(order) = team
        .team
        .config
        .roles
        .iter()
        .find(|member| member.role_id == role.role_id)
        .map(|member| member.cli_order.clone())
    else {
        return Ok(None);
    };
    let (current, delivery, moved_profile): (_, _, Option<String>) = db.query_row(
        "SELECT profile_index,delivery,moved_profile FROM pane_launches WHERE pane=?",
        [&id.0],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    profile_order::apply_explicit_move(&mut team, &pane, moved_profile.as_deref());
    Ok(Some(Level {
        pane,
        worktree: wt,
        team,
        order,
        current,
        delivery,
    }))
}

pub(super) fn start(state: &Shared) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        let mut changes = state.borrow().changes.subscribe();
        loop {
            let wait = match tick(&state).await {
                Ok(wait) => wait,
                Err(error) => {
                    eprintln!("Quota and reset time: {error:#}");
                    500
                }
            };
            let wait = Duration::from_millis(wait.clamp(0, IDLE_WAKE) as u64);
            if let Ok(Err(_)) = tokio::time::timeout(wait, changes.changed()).await {
                return;
            }
        }
    });
}

async fn tick(state: &Shared) -> Result<i64> {
    loop {
        let signal: Option<(String, i64, String)> = state
            .borrow()
            .store
            .db
            .query_row(
                "SELECT session,seq,body FROM manager_signals ORDER BY rowid LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((session, seq, body)) = signal else {
            break;
        };
        let parsed = match serde_json::from_str(&body) {
            Ok(body) => body,
            Err(error) => {
                eprintln!("Handling Manager StopFailure: {error:#}");
                state.borrow().store.db.execute(
                    "DELETE FROM manager_signals WHERE session=? AND seq=?",
                    params![session, seq],
                )?;
                continue;
            }
        };
        if let Err(error) =
            manager_signal_received(state, SessionId(session.clone()), seq, parsed).await
        {
            eprintln!("Handling Manager StopFailure: {error:#}");
        }
        state.borrow().store.db.execute(
            "DELETE FROM manager_signals WHERE session=? AND seq=? AND body=?",
            params![session, seq, body],
        )?;
    }
    loop {
        let signal = state
            .borrow()
            .store
            .db
            .query_row(
                "SELECT s.pane,s.seq,s.body,EXISTS(
               SELECT 1 FROM pane_launches l JOIN doc_owners o ON o.kind='pane' AND o.owner=l.pane
               WHERE l.pane=s.pane AND l.hook_generation=l.launch_generation
               AND o.generation=s.doc_generation AND l.profile_index=s.profile_index)
             FROM pane_signals s ORDER BY s.rowid LIMIT 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((pane, seq, body, current)) = signal else {
            break;
        };
        state.borrow().store.db.execute(
            "DELETE FROM pane_signals WHERE pane=? AND seq=?",
            params![pane, seq],
        )?;
        if current
            && let Err(error) =
                signal_received(state, PaneId(pane), serde_json::from_str(&body)?).await
        {
            eprintln!("Handling StopFailure: {error:#}");
        }
    }
    let now = unix_ms();
    state
        .borrow()
        .store
        .db
        .execute("DELETE FROM cli_quota WHERE until_ms<=?", [now])?;
    let continues = due(state, "continue_ms", now)?;
    for (pane, _) in continues {
        if let Err(error) = send_continue(state, PaneId(pane)).await {
            eprintln!("Sending resume prompt: {error:#}");
        }
    }
    for (pane, at) in due(state, "quota_resume_ms", now)? {
        resume_due(state, PaneId(pane), at, now)?;
    }
    return_to_recovered_profiles(state, now).await?;
    let next: Option<i64> = state.borrow().store.db.query_row(
        "SELECT min(t) FROM (SELECT min(until_ms) t FROM cli_quota
            UNION ALL SELECT min(resets_ms) FROM quota_returns WHERE resets_ms>unixepoch('subsec')*1000
            UNION ALL SELECT min(continue_ms) FROM pane_launches WHERE continue_ms>0
            UNION ALL SELECT min(quota_resume_ms) FROM pane_launches WHERE quota_resume_ms>0)",
        [],
        |row| row.get(0),
    )?;
    Ok(next.map_or(IDLE_WAKE, |at| at - now))
}

fn remember_return(
    db: &Connection,
    owner: &str,
    profile: &CliProfileId,
    reset: Option<i64>,
) -> Result<()> {
    let deadline = unix_ms() + RESUME_WINDOW;
    if let Some(at) = reset.filter(|at| *at <= deadline) {
        db.execute("INSERT INTO quota_returns(owner,profile,resets_ms,expires_ms) VALUES(?,?,?,?)
            ON CONFLICT(owner,profile) DO UPDATE SET resets_ms=excluded.resets_ms,expires_ms=excluded.expires_ms",
            params![owner,profile.0,at,deadline])?;
    } else {
        db.execute(
            "DELETE FROM quota_returns WHERE owner=? AND profile=?",
            params![owner, profile.0],
        )?;
    }
    Ok(())
}

async fn return_to_recovered_profiles(state: &Shared, now: i64) -> Result<()> {
    let due = {
        let s = state.borrow();
        s.store.db.execute("DELETE FROM quota_returns WHERE expires_ms<? OR owner NOT IN (SELECT id FROM runtime_entities)", [now])?;
        let mut query = s.store.db.prepare("SELECT r.owner,r.profile,e.kind FROM quota_returns r JOIN runtime_entities e ON e.id=r.owner WHERE r.resets_ms<=? ORDER BY r.resets_ms")?;
        query
            .query_map([now], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    CliProfileId(r.get(1)?),
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (owner, target, kind) in due {
        match recover_owner(state, &owner, &target, &kind).await {
            Ok(true) => {
                state.borrow().store.db.execute(
                    "DELETE FROM quota_returns WHERE owner=? AND profile=?",
                    params![owner, target.0],
                )?;
            }
            Ok(false) => {}
            Err(error) => eprintln!("Restoring CLI Profile for {owner} {}: {error:#}", target.0),
        }
    }
    Ok(())
}

async fn recover_owner(
    state: &Shared,
    owner: &str,
    target: &CliProfileId,
    kind: &str,
) -> Result<bool> {
    let session_id = if kind == "pane" {
        store::get::<Pane>(&state.borrow().store.db, "pane", owner)?.session_id
    } else {
        SessionId(owner.to_owned())
    };
    let session: Session = store::get(&state.borrow().store.db, "session", &session_id.0)?;
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&session.manager_short_id.0);
    let Ok(_guard) = lock.try_lock() else {
        return Ok(false);
    };
    if kind == "pane" {
        recover_running_pane(state, &PaneId(owner.to_owned()), target).await
    } else {
        recover_manager(state, session, target).await
    }
}

fn signed_in_target(
    state: &Shared,
    fallback: &MachineId,
    profile: &CliProfile,
    target: &CliProfileId,
) -> bool {
    profile.id == *target
        && !profile_order::login_required(
            &state.borrow(),
            resolve_profile_machine(&profile.config, fallback),
            &profile.config.cli,
        )
}

fn idle(state: &PaneState) -> bool {
    matches!(
        state,
        PaneState::Known {
            activity: Activity::Idle | Activity::Done
        }
    )
}

async fn recover_running_pane(state: &Shared, id: &PaneId, target: &CliProfileId) -> Result<bool> {
    let Some(level) = level(&state.borrow().store.db, id)? else {
        return Ok(true);
    };
    if !level.pane.automatic_model || matches!(level.pane.state, PaneState::Closed) {
        return Ok(true);
    }
    let Some(index) = level.order.iter().position(|p| p == target) else {
        return Ok(true);
    };
    if index >= level.current {
        return Ok(false);
    }
    let waiting = matches!(
        level.pane.state,
        PaneState::Known {
            activity: Activity::Blocked {
                quota_exhausted: Some(_),
                ..
            }
        }
    );
    if !waiting && (!idle(&level.pane.state) || level.pane.terminal.is_none()) {
        return Ok(false);
    }
    let fallback =
        profile_order::pane_fallback(&state.borrow(), &level.worktree, &level.pane, &level.team)?;
    let choice = profile_order::select(
        &state.borrow(),
        &fallback,
        &level.team.cli_profiles,
        &level.order[..=index],
        0,
    )?;
    if choice
        .selected
        .is_none_or(|(_, p)| !signed_in_target(state, &fallback, p, target))
        || archive::frozen(&state.borrow().store.db, &level.worktree)?
    {
        return Ok(false);
    }
    if let Some(terminal) = &level.pane.terminal {
        let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
        let record = peer
            .call("terminal.get", json!({"terminal":terminal.hc_terminal_id}))
            .await?;
        if !hot_switch::safe_to_type(state, &level.pane, &record)? {
            return Ok(false);
        }
    }
    super::pane_switch_level(state, level.pane, index, SwitchReason::RateLimit, None)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    Ok(true)
}

async fn recover_manager(state: &Shared, session: Session, target: &CliProfileId) -> Result<bool> {
    if session.manual_profile_id.is_some()
        || matches!(
            session.phase,
            SessionPhase::Abandoning | SessionPhase::Archived
        )
    {
        return Ok(true);
    }
    let waiting = matches!(
        session.manager_state,
        PaneState::Known {
            activity: Activity::Blocked {
                quota_exhausted: Some(_),
                ..
            }
        }
    );
    if !waiting
        && !(idle(&session.manager_state)
            && matches!(session.conversation_state, ConversationState::Ready)
            && session.queued_messages.is_empty())
    {
        return Ok(false);
    }
    let manager = state
        .borrow()
        .accepted
        .manager(&session.manager_id.0)
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let order = &manager.config.cli_order;
    let Some(index) = order.iter().position(|p| p == target) else {
        return Ok(true);
    };
    if !waiting
        && order
            .iter()
            .position(|p| Some(p) == session.current_profile_id.as_ref())
            .is_none_or(|i| i <= index)
    {
        return Ok(false);
    }
    let project = state
        .borrow()
        .accepted
        .project(&manager.project_id.0)
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let profiles: Vec<_> = order
        .iter()
        .filter_map(|p| state.borrow().accepted.profile(&p.0).ok())
        .collect();
    let choice = profile_order::select(
        &state.borrow(),
        &project.config.primary_machine_id,
        &profiles,
        &order[..=index],
        0,
    )?;
    if choice.selected.is_none_or(|(_, p)| {
        !signed_in_target(state, &project.config.primary_machine_id, p, target)
    }) || refuse_while_archiving(state, &session).is_err()
    {
        return Ok(false);
    }
    switch_manager(
        state,
        session,
        target.clone(),
        SwitchReason::RateLimit,
        None,
    )
    .await
    .map_err(|e| anyhow::anyhow!(e.message))?;
    Ok(true)
}

async fn manager_signal_received(
    state: &Shared,
    id: SessionId,
    seq: i64,
    body: Value,
) -> Result<()> {
    let session: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&session.manager_short_id.0);
    let _guard = lock.lock().await;
    let rollout = seq == CODEX_ROLLOUT_SIGNAL;
    let limit = if rollout {
        let s = state.borrow();
        if !s.store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM doc_owners o JOIN manager_clis c ON c.session=o.owner
             WHERE o.kind='session' AND o.owner=?1 AND o.generation=?2 AND c.cli='codex'
             AND c.transcript_path=?3 AND c.transcript_stopped=0)",
            params![id.0, body["generation"].as_i64(), body["path"].as_str()],
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        let resets_ms: Option<i64> = s.store.db.query_row(
            "SELECT unixepoch(?)*1000",
            [body["resetsAt"].as_str()],
            |row| row.get(0),
        )?;
        if resets_ms.is_some_and(|at| at <= unix_ms()) {
            return Ok(());
        }
        Some(Limit {
            model: false,
            window: None,
            resets_ms,
        })
    } else {
        reported_limit(&body)
    };
    let Some(limit) = limit else {
        if crate::hook::event_name(&body) == Some("StopFailure") {
            manager_next_level(state, id, SwitchReason::RepeatedFailure)
                .await
                .map_err(|e| anyhow::anyhow!(e.message))?;
        }
        return Ok(());
    };
    let (session, profile, machine) = {
        let s = state.borrow();
        let session: Session = store::get(&s.store.db, "session", &id.0)?;
        let profile_id = session
            .current_profile_id
            .as_ref()
            .context("Manager has no current CLI Profile")?;
        if rollout
            && body["profile"]
                .as_str()
                .is_some_and(|id| id != profile_id.0)
        {
            return Ok(());
        }
        let profile = s
            .accepted
            .profile(&profile_id.0)
            .map_err(|error| anyhow::anyhow!(error.message))?
            .config
            .clone();
        let Some(terminal) = &session.manager_terminal else {
            return Ok(());
        };
        let machine = terminal.machine_id.clone();
        (session, profile, machine)
    };
    if rollout != matches!(profile.cli, Cli::Codex) {
        return Ok(());
    }
    let resets = if rollout {
        record_reset(
            &state.borrow().store.db,
            &machine,
            &profile,
            false,
            limit.resets_ms,
        )?;
        limit.resets_ms
    } else {
        record(
            &state.borrow().store.db,
            &session.manager_short_id.0,
            &machine,
            &profile,
            &limit,
        )?
    };
    if let Some(profile_id) = &session.current_profile_id {
        let s = state.borrow();
        remember_return(&s.store.db, &session.id.0, profile_id, resets)?;
    }
    super::manager_next_level(state, session.id, SwitchReason::RateLimit)
        .await
        .map_err(|error| anyhow::anyhow!(error.message))?;
    Ok(())
}

pub(super) async fn hold_manager(state: &Shared, id: &SessionId) -> Result<()> {
    let (machine, profiles, terminal) = {
        let s = state.borrow();
        let session: Session = store::get(&s.store.db, "session", &id.0)?;
        let manager = s
            .accepted
            .manager(&session.manager_id.0)
            .map_err(|error| anyhow::anyhow!(error.message))?;
        let machine = s
            .accepted
            .project(&manager.project_id.0)
            .map_err(|error| anyhow::anyhow!(error.message))?
            .config
            .primary_machine_id;
        let current = session
            .current_profile_id
            .as_ref()
            .and_then(|current| {
                manager
                    .config
                    .cli_order
                    .iter()
                    .position(|profile| profile == current)
            })
            .unwrap_or(0);
        let profiles = manager
            .config
            .cli_order
            .iter()
            .skip(current)
            .filter_map(|id| s.accepted.profile(&id.0).ok().map(|p| p.config))
            .collect::<Vec<_>>();
        (machine, profiles, session.manager_terminal)
    };

    if let Some(terminal) = terminal {
        let core = identity(&state.borrow(), &terminal.machine_id).ok();
        if let Some(core) = core
            && let Ok(mut peer) = Peer::bounded(Duration::from_secs(5)).await
            && let Ok(on) = route(&mut peer, &core).await
        {
            let running = peer
                .call("terminal.get", json!({"terminal":terminal.hc_terminal_id}))
                .await
                .map(|value| value["state"] != "finished")
                .unwrap_or(false);
            if running {
                super::pane_status::record_stop(state, &id.0, &terminal.hc_terminal_id, false)?;
                let _ = peer
                    .call(
                        "terminal.kill",
                        json!({"on":on,"terminal":terminal.hc_terminal_id}),
                    )
                    .await;
            }
        }
    }

    let mut s = state.borrow_mut();
    let mut any = false;
    let mut earliest = None;
    for profile in &profiles {
        match known_reset(
            &s.store.db,
            resolve_profile_machine(profile, &machine),
            profile,
        )? {
            Some(Some(at)) => {
                any = true;
                earliest = Some(earliest.map_or(at, |current: i64| current.min(at)));
            }
            Some(None) => any = true,
            None => {}
        }
    }
    let resets_at = earliest.map(|at| rfc3339(&s.store.db, at)).transpose()?;
    let message = "All configured models have reached their usage limits.";
    let tx = s.store.db.transaction()?;
    let mut session: Session = store::get(&tx, "session", &id.0)?;
    manager_transcript::stop_conversation(&tx, &mut session)?;
    session.quota_limit = Some(QuotaLimitNotice {
        message: message.into(),
        resets_at: resets_at.clone(),
        window: session.quota_limit.and_then(|notice| notice.window),
    });
    session.manager_state = PaneState::Known {
        activity: Activity::Blocked {
            reason: BlockedReason::Error,
            message: message.into(),
            actions: vec![RecoveryAction::Relaunch],
            quota_exhausted: any.then_some(QuotaExhausted { resets_at }),
        },
    };
    store::event(
        &tx,
        &Event::Notification {
            reason: NoticeReason::Blocked,
            session_id: Some(id.clone()),
            pane_id: None,
            message: message.into(),
        },
    )?;
    store::put(&tx, "session", &id.0, &session)?;
    tx.commit()?;
    publish(&s)
}

fn reported_reset(db: &Connection, short: &str, limit: &Limit, now: i64) -> Option<i64> {
    limit.resets_ms.or_else(|| {
        let raw: String = db
            .query_row(
                "SELECT data FROM doc_reports WHERE short=? AND kind='statusline' ORDER BY seq DESC LIMIT 1",
                [short],
                |row| row.get(0),
            )
            .ok()?;
        let status: Value = serde_json::from_str(&raw).ok()?;
        let windows = status["rate_limits"].as_object()?;
        let seconds = match limit.window {
            Some(window) => windows.get(window)?["resets_at"].as_i64(),
            None => windows
                .values()
                .filter(|window| {
                    window["used_percentage"]
                        .as_f64()
                        .is_some_and(|used| used >= 100.0)
                })
                .filter_map(|window| window["resets_at"].as_i64())
                .max(),
        }?;
        seconds.checked_mul(1000)
    }).filter(|at| *at > now)
}

fn record(
    db: &Connection,
    short: &str,
    machine: &MachineId,
    profile: &CliProfileConfig,
    limit: &Limit,
) -> Result<Option<i64>> {
    let resets = reported_reset(db, short, limit, unix_ms());
    record_reset(db, machine, profile, limit.model, resets)?;
    Ok(resets)
}

fn record_reset(
    db: &Connection,
    machine: &MachineId,
    profile: &CliProfileConfig,
    model: bool,
    resets: Option<i64>,
) -> Result<()> {
    let scope = if model { profile.model.as_str() } else { "" };
    db.execute(
        "INSERT INTO cli_quota(machine,cli,scope,until_ms,resets_ms) VALUES(?,?,?,?,?)
         ON CONFLICT(machine,cli,scope) DO UPDATE SET until_ms=excluded.until_ms,resets_ms=excluded.resets_ms",
        params![machine.0, cli_name(&profile.cli), scope, resets.unwrap_or_else(|| unix_ms() + UNKNOWN_RESET), resets],
    )?;
    Ok(())
}

fn due(state: &Shared, column: &str, now: i64) -> Result<Vec<(String, i64)>> {
    let s = state.borrow();
    let mut stmt = s.store.db.prepare(&format!(
        "SELECT pane,{column} FROM pane_launches WHERE {column}>0 AND {column}<=?"
    ))?;
    let rows = stmt
        .query_map([now], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

async fn signal_received(state: &Shared, id: PaneId, body: Value) -> Result<()> {
    if crate::hook::event_name(&body) == Some("Stop") {
        state.borrow().store.db.execute(
            "UPDATE pane_launches SET error_strike_ms=0,continue_ms=0 WHERE pane=?",
            [&id.0],
        )?;
        return Ok(());
    }
    let Some(level) = level(&state.borrow().store.db, &id)? else {
        return Ok(());
    };
    let limit = reported_limit(&body);
    if level.delivery.is_launch_failed()
        || level.pane.terminal.is_none()
        || launch::failure::cleanup_pending(&state.borrow().store.db, &id.0)?
    {
        return Ok(());
    }
    if limit.is_some() {
        return switch_or_hold(state, &level.pane, SwitchReason::RateLimit).await;
    }
    match body["error"].as_str() {
        Some("authentication_failed") => launch::change(state, &id, |pane| {
            pane.state = PaneState::Known {
                activity: Activity::Blocked {
                    reason: BlockedReason::Auth,
                    message: LOGIN_MESSAGE.into(),
                    actions: vec![RecoveryAction::OpenTerminal, RecoveryAction::NextLevel],
                    quota_exhausted: None,
                },
            }
        }),
        _ => match &level.pane.terminal {
            Some(terminal) => strike(state, &level, terminal).await,
            None => Ok(()),
        },
    }
}

async fn switch_or_hold(state: &Shared, pane: &Pane, cause: SwitchReason) -> Result<()> {
    if handoff::cut_short(&state.borrow().store.db, &pane.id)? {
        return Ok(());
    }
    if !pane.automatic_model {
        return Ok(());
    }
    let Some(level) = level(&state.borrow().store.db, &pane.id)? else {
        return Ok(());
    };
    let current = level.profile(level.current);
    let fallback =
        profile_order::pane_fallback(&state.borrow(), &level.worktree, pane, &level.team)?;
    let next = profile_order::select(
        &state.borrow(),
        &fallback,
        &level.team.cli_profiles,
        &level.order,
        level.current + 1,
    )?
    .selected
    .map(|(_, p)| p);
    if current.zip(next).is_some_and(|(from, to)| {
        from.config.cli == to.config.cli
            && from.config.flags == to.config.flags
            && pane
                .current_cli_session
                .as_ref()
                .is_none_or(|session| session.matches_profile(&to.config))
            && resolve_profile_machine(&to.config, &fallback) == &pane.machine_id
            && !profile_order::login_required(&state.borrow(), &pane.machine_id, &to.config.cli)
    }) {
        let s = state.borrow();
        s.store.db.execute(
            "UPDATE pane_launches SET pending_cause=?,pending_level=profile_index WHERE pane=?",
            params![serde_json::to_string(&cause)?, pane.id.0],
        )?;
        publish(&s)?;
        return Ok(());
    }
    let declined = if let Some(next) = launch::next_index(state, &pane.id)? {
        match handoff::ask_first(state, &pane.id, next, &cause, None).await? {
            handoff::AskResult::Waiting => return Ok(()),
            handoff::AskResult::Restart(row) => row,
        }
    } else {
        None
    };
    stop_pane_terminal(state, pane)
        .await
        .map_err(|fault| anyhow::anyhow!(fault.message))?;
    if let Some(row) = declined {
        handoff::save(&state.borrow().store.db, &pane.id.0, &row)?;
    }
    if launch::advance_after_failure(state, &pane.id, cause, false)? {
        launch::spawn(state, pane.id.clone());
        return Ok(());
    }
    hold(state, &pane.id)
}

pub(super) fn hold(state: &Shared, id: &PaneId) -> Result<()> {
    let mut s = state.borrow_mut();
    let Some(level) = level(&s.store.db, id)? else {
        return Ok(());
    };
    let mut any = false;
    let mut earliest: Option<i64> = None;
    let fallback = profile_order::pane_fallback(&s, &level.worktree, &level.pane, &level.team)?;
    for index in level.current..level.order.len() {
        let Some(profile) = level.profile(index) else {
            continue;
        };
        match known_reset(
            &s.store.db,
            resolve_profile_machine(&profile.config, &fallback),
            &profile.config,
        )? {
            Some(Some(at)) => {
                any = true;
                earliest = Some(earliest.map_or(at, |e: i64| e.min(at)));
            }
            Some(None) => any = true,
            None => {}
        }
    }
    let resets_at = earliest.map(|at| rfc3339(&s.store.db, at)).transpose()?;
    let frozen = super::archive::frozen(&s.store.db, &level.worktree)?;
    let switch_suppressed = frozen
        && level.pane.automatic_model
        && profile_order::select(
            &s,
            &fallback,
            &level.team.cli_profiles,
            &level.order,
            level.current + 1,
        )?
        .selected
        .is_some();
    let message = match (switch_suppressed, frozen, any, earliest) {
        (true, _, _, _) => "Automatic fallback disabled during archival",
        (_, false, true, Some(_)) => {
            "All configured models have reached their usage limits. Work will resume after the reset."
        }
        (_, _, true, _) => "All configured models have reached their usage limits.",
        (_, _, false, _) => "No CLI available in the configured order",
    };
    let mut pane = level.pane;
    let old_state = json!(pane.state);
    pane.terminal = None;
    pane.state = PaneState::Known {
        activity: Activity::Blocked {
            reason: BlockedReason::Error,
            message: message.into(),
            actions: vec![RecoveryAction::Relaunch],
            quota_exhausted: any.then_some(QuotaExhausted { resets_at }),
        },
    };
    let tx = s.store.db.transaction()?;
    tx.execute(
        "UPDATE pane_launches SET delivery=?1,quota_resume_ms=?2,launch_generation=launch_generation+1 WHERE pane=?3",
        params![launch::Delivery::Failed, earliest.unwrap_or(0), id.0],
    )?;
    launch::write_pane_state(&tx, &pane, &old_state, launch::BlockedNotice::Send)?;
    tx.commit()?;
    publish(&s)
}

fn resume_due(state: &Shared, id: PaneId, at: i64, now: i64) -> Result<()> {
    let frozen = {
        let s = state.borrow();
        let pane: Pane = store::get(&s.store.db, "pane", &id.0)?;
        let wt: Worktree = store::get(&s.store.db, "worktree", &pane.worktree_id.0)?;
        super::archive::frozen(&s.store.db, &wt)?
    };
    if frozen {
        state.borrow().store.db.execute(
            "UPDATE pane_launches SET quota_resume_ms=? WHERE pane=?",
            params![now + ARCHIVE_RETRY_MS, id.0],
        )?;
        return Ok(());
    }
    let level = {
        let s = state.borrow();
        s.store.db.execute(
            "UPDATE pane_launches SET quota_resume_ms=0 WHERE pane=?",
            [&id.0],
        )?;
        level(&s.store.db, &id)?
    };
    let Some(level) = level else { return Ok(()) };
    let waiting = level.pane.automatic_model
        && level.pane.terminal.is_none()
        && matches!(
            &level.pane.state,
            PaneState::Known {
                activity: Activity::Blocked {
                    quota_exhausted: Some(_),
                    ..
                }
            }
        );
    if !waiting {
        return Ok(());
    }
    if now - at > RESUME_WINDOW {
        return launch::change(state, &id, |pane| {
            if let PaneState::Known {
                activity: Activity::Blocked { message, .. },
            } = &mut pane.state
            {
                *message = "Quota reset over 24 hours ago. No automatic resume.".into();
            }
        });
    }
    let fallback =
        profile_order::pane_fallback(&state.borrow(), &level.worktree, &level.pane, &level.team)?;
    let selection = profile_order::select(
        &state.borrow(),
        &fallback,
        &level.team.cli_profiles,
        &level.order,
        level.current,
    )?;
    let Some((next, _)) = selection.selected else {
        return hold(state, &id);
    };
    let to = level.order[next].clone();
    let from = level
        .pane
        .current_profile_id
        .clone()
        .unwrap_or_else(|| level.order[level.current].clone());
    let mut pane = level.pane;
    let old_state = json!(pane.state);
    let changed = next != level.current;
    pane.state = if changed {
        PaneState::Switching {
            from: from.clone(),
            to: to.clone(),
            cause: SwitchReason::RateLimit,
        }
    } else {
        PaneState::Known {
            activity: Activity::Idle,
        }
    };
    pane.current_profile_id = Some(to.clone());
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        selection.notify(&tx, &pane.session_id, Some(&id))?;
        let generation: i64 = tx.query_row(
            "UPDATE pane_launches SET profile_index=?1,attempt=0,started_ms=0,delivery=?2,resume=1,error_strike_ms=0,continue_ms=0,agy_manual_model=NULL,launch_generation=launch_generation+1 WHERE pane=?3 RETURNING launch_generation",
            params![next, launch::Delivery::Pending, id.0], |row| row.get(0),
        )?;
        launch::write_pane_state(&tx, &pane, &old_state, launch::BlockedNotice::Suppress)?;
        if changed {
            let target = level
                .team
                .cli_profiles
                .iter()
                .find(|p| p.id == to)
                .context("Missing target CLI Profile")?;
            super::handoff::start_level(&tx, &pane, target, generation)?;
            store::event(
                &tx,
                &Event::Notification {
                    reason: NoticeReason::LevelChanged {
                        target: InputTarget::Pane {
                            pane_id: id.clone(),
                        },
                        from,
                        to,
                        cause: SwitchReason::RateLimit,
                    },
                    session_id: Some(pane.session_id.clone()),
                    pane_id: Some(id.clone()),
                    message: "Quota restored. Role CLI resumed at the restored level.".into(),
                },
            )?;
        }
        tx.commit()?;
        publish(&s)?;
    }
    launch::spawn(state, id);
    Ok(())
}

fn continue_after_ms() -> i64 {
    let seconds: u64 = 30;
    #[cfg(feature = "test-support")]
    let seconds = crate::test_timeout_secs("TROUPE_TEST_CONTINUE_SECS", seconds);
    (seconds as i64) * 1000
}

async fn strike(state: &Shared, level: &Level, terminal: &Terminal) -> Result<()> {
    let id = &level.pane.id;
    let now = unix_ms();
    let (at, strike_level): (i64, usize) = state.borrow().store.db.query_row(
        "SELECT error_strike_ms,error_strike_level FROM pane_launches WHERE pane=?",
        [&id.0],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if at > 0 && strike_level == level.current && now - at <= STRIKE_WINDOW {
        state.borrow().store.db.execute(
            "UPDATE pane_launches SET error_strike_ms=0,continue_ms=0 WHERE pane=?",
            [&id.0],
        )?;
        return switch_or_hold(state, &level.pane, SwitchReason::RepeatedError).await;
    }
    state.borrow().store.db.execute(
        "UPDATE pane_launches SET error_strike_ms=?,error_strike_level=?,continue_ms=?,continue_terminal=? WHERE pane=?",
        params![now, level.current, now + continue_after_ms(), terminal.hc_terminal_id, id.0],
    )?;
    Ok(())
}

async fn send_continue(state: &Shared, id: PaneId) -> Result<()> {
    let (addr, pane) = {
        let s = state.borrow();
        let addr: Option<String> = s.store.db.query_row(
            "SELECT continue_terminal FROM pane_launches WHERE pane=?",
            [&id.0],
            |row| row.get(0),
        )?;
        s.store.db.execute(
            "UPDATE pane_launches SET continue_ms=0 WHERE pane=?",
            [&id.0],
        )?;
        (addr, store::get::<Pane>(&s.store.db, "pane", &id.0)?)
    };
    let Some(addr) = addr else { return Ok(()) };
    if pane
        .terminal
        .as_ref()
        .is_none_or(|t| t.hc_terminal_id != addr)
    {
        return Ok(());
    }
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    peer.call("terminal.send", json!({"terminal":addr,"text":"Continue"}))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continue_defaults_to_thirty_seconds() {
        assert_eq!(continue_after_ms(), 30_000);
    }

    #[test]
    fn agy_stop_failure_reports_weekly_limit_and_records_manager_signal() -> Result<()> {
        let store = crate::db::Store::open_test_in_memory()?;
        store.db.execute(
            "INSERT INTO doc_owners(kind,owner,short) VALUES('session','session:s','m1')",
            [],
        )?;
        let message = "You've hit your weekly limit";
        let body = json!({
            "hookEventName": "StopFailure",
            "error": "rate_limit",
            "last_assistant_message": message,
        });
        let notice = claude_notice(&store.db, "m1", &body)?.context("missing weekly notice")?;
        assert_eq!(notice.message, message);
        assert_eq!(notice.window.as_deref(), Some("seven_day"));
        note(&store.db, "m1", 7, &body)?;
        let recorded: String = store.db.query_row(
            "SELECT body FROM manager_signals WHERE session='session:s' AND seq=7",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(serde_json::from_str::<Value>(&recorded)?, body);
        Ok(())
    }

    #[tokio::test]
    async fn agy_stop_clears_pane_strike_and_pending_continue() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let state = crate::control::test_state(directory.path())?;
        let pane = PaneId("pane:p".into());
        state.borrow().store.db.execute(
            "INSERT INTO pane_launches(pane,attempt,error_strike_ms,continue_ms) VALUES(?,1,10,20)",
            [&pane.0],
        )?;
        signal_received(&state, pane.clone(), json!({"hookEventName":"Stop"})).await?;
        let timers: (i64, i64) = state.borrow().store.db.query_row(
            "SELECT error_strike_ms,continue_ms FROM pane_launches WHERE pane=?",
            [&pane.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(timers, (0, 0));
        Ok(())
    }

    #[test]
    fn agy_stop_clears_manager_turn_notices_only_when_fully_idle() -> Result<()> {
        let store = crate::db::Store::open_test_in_memory()?;
        store.db.execute_batch(
            "INSERT INTO doc_owners(kind,owner,short) VALUES('session','session:s','m1');
             INSERT INTO manager_turn_notices(session,event,message,report)
             VALUES('session:s','test','pending',1);",
        )?;
        let pending = || {
            store.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM manager_turn_notices WHERE session='session:s')",
                [],
                |row| row.get::<_, bool>(0),
            )
        };
        note(
            &store.db,
            "m1",
            1,
            &json!({"hookEventName":"Stop","fullyIdle":false}),
        )?;
        assert!(pending()?);
        note(
            &store.db,
            "m1",
            2,
            &json!({"hookEventName":"Stop","fullyIdle":true}),
        )?;
        assert!(!pending()?);
        Ok(())
    }

    #[test]
    fn claude_limit_text_is_told_apart_from_plain_throttling() {
        assert_eq!(
            claude_limit("You've hit your session limit · resets 3pm"),
            Some(Limit {
                model: false,
                window: Some("five_hour"),
                resets_ms: None
            })
        );
        assert_eq!(
            claude_limit("You've hit your weekly limit · resets Dec 2"),
            Some(Limit {
                model: false,
                window: Some("seven_day"),
                resets_ms: None
            })
        );
        assert_eq!(
            claude_limit("Claude AI usage limit reached|1738425600"),
            Some(Limit {
                model: false,
                window: None,
                resets_ms: Some(1_738_425_600_000)
            })
        );
        assert_eq!(
            claude_limit("You've hit your Opus limit · resets Mon 9am"),
            Some(Limit {
                model: true,
                window: None,
                resets_ms: None
            })
        );
        assert!(claude_limit("all available accounts have exhausted their limits").is_some());
        assert_eq!(
            claude_limit("API Error: Rate limit reached\n429 Too Many Requests"),
            None
        );
        assert_eq!(claude_limit(""), None);
    }

    #[test]
    fn screen_text_takes_the_first_quota_line_within_the_last_thirty_lines() {
        let codex = "› Fix tests\n\n■ You've hit your usage limit. Try again at 3:05 PM.\n  Resume prompt\n";
        assert_eq!(
            screen_line(codex).as_deref(),
            Some("■ You've hit your usage limit. Try again at 3:05 PM.")
        );
        assert_eq!(
            screen_line("✕ You have exhausted your capacity on this model. Your quota will reset after 2h31m.").as_deref(),
            Some("✕ You have exhausted your capacity on this model. Your quota will reset after 2h31m.")
        );
        let old = format!("You've hit your usage limit.\n{}", "line\n".repeat(30));
        assert_eq!(screen_line(&old), None);
        assert_eq!(screen_line("error: cannot connect\n"), None);
        assert_eq!(screen_line("let quota = rows;\nQuota table\n"), None);
        for message in CLI_QUOTA_MESSAGES {
            let line = format!("Error: {message}");
            assert_eq!(screen_line(&line).as_deref(), Some(line.as_str()));
        }
        assert_eq!(suspected("x"), "Possible quota exhaustion: x");
    }
}

#[cfg(test)]
#[path = "quota_proptest.rs"]
mod proptest_quota;
