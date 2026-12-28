use super::*;
use launch::{cli_name, unix_ms};
use rusqlite::{Connection, OptionalExtension};
use tokio::time::{Instant, sleep};
use troupe_contract::board::{
    BoardEvent, BoardEventKind, BoardFact, BoardReference, BoardReferenceKind,
};
use troupe_contract::conversation::{ConversationContent, ConversationEntry};

const NOTE_WAIT_MS: i64 = 3 * 60 * 1000;
const CONVERSATION_TOKENS: usize = 16_000;
const TAIL_BYTES: usize = 256 * 1024;
const SCREEN_LINES: u32 = 400;
const RECENT_COMMANDS: usize = 10;
const READY_WAIT_SECS: u64 = 30;

fn ready_wait() -> Duration {
    Duration::from_secs(
        std::env::var("TROUPE_HANDOFF_READY_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(READY_WAIT_SECS),
    )
}
const WORKING_WAIT: Duration = Duration::from_secs(5);
pub(super) const NOT_WRITTEN: &str = "Previous CLI left no note";
pub(super) const NOT_READY: &str = "New CLI not ready after Handoff:";
const LEVELS_HEADING: &str = "## Previous and next levels";
const WHY_HEADING: &str = "## Reason for Handoff";
const NOTE_HEADING: &str = "## Handoff note";
const NOTE_PLACEHOLDER: &str = "(Write the Handoff note here)";
const NO_RECORD: &str = "No record";

pub(super) struct Row {
    pub path: String,
    pub number: i64,
    pub from: Option<String>,
    pub to: String,
    pub to_index: usize,
    pub cause: Option<String>,
    pub next_cause: Option<String>,
    pub old_cli: Option<String>,
    pub old_session: Option<String>,
    pub transcript: Option<String>,
    pub terminal: Option<String>,
    pub state: String,
    pub asked_ms: i64,
    pub note: Option<String>,
    pub generation: i64,
}

impl Row {
    pub(super) fn machine_move(&self) -> bool {
        matches!(
            reason(self.cause.as_deref()),
            Some(SwitchReason::MachineMove)
        )
    }
}

fn load(db: &Connection, owner: &str) -> Result<Option<Row>> {
    Ok(db
        .query_row(
            "SELECT path,number,from_profile,to_profile,to_index,cause,next_cause,old_cli,old_session,transcript,terminal,state,asked_ms,note,generation FROM handoffs WHERE owner=?",
            [owner],
            |r| {
                Ok(Row {
                    path: r.get(0)?,
                    number: r.get(1)?,
                    from: r.get(2)?,
                    to: r.get(3)?,
                    to_index: r.get(4)?,
                    cause: r.get(5)?,
                    next_cause: r.get(6)?,
                    old_cli: r.get(7)?,
                    old_session: r.get(8)?,
                    transcript: r.get(9)?,
                    terminal: r.get(10)?,
                    state: r.get(11)?,
                    asked_ms: r.get(12)?,
                    note: r.get(13)?,
                    generation: r.get(14)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn save(tx: &Connection, owner: &str, row: &Row) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO handoffs(owner,path,number,from_profile,to_profile,to_index,cause,next_cause,old_cli,old_session,transcript,terminal,state,asked_ms,note,generation)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            owner,
            row.path,
            row.number,
            row.from,
            row.to,
            row.to_index,
            row.cause,
            row.next_cause,
            row.old_cli,
            row.old_session,
            row.transcript,
            row.terminal,
            row.state,
            row.asked_ms,
            row.note,
            row.generation
        ],
    )?;
    Ok(())
}

pub(super) fn record_start(
    tx: &rusqlite::Transaction,
    pane: &Pane,
    key: &str,
    method: &str,
    from: Option<&str>,
    to: &str,
    cause: Option<&str>,
) -> Result<()> {
    let profile = |label: &str, id: &str| BoardReference {
        kind: BoardReferenceKind::TextSummary,
        label: label.into(),
        source: "cliProfile".into(),
        available: true,
        value: id.into(),
    };
    crate::board::append(tx, &pane.session_id, key, |_| {
        let mut fact = BoardFact::new(BoardEventKind::HandoffStarted, "Handoff started");
        fact.from = Some(pane.id.0.clone());
        fact.to = Some(pane.id.0.clone());
        fact.packet = Some(method.into());
        fact.detail = cause.map(str::to_owned);
        if let Some(from) = from {
            fact.inputs.push(profile("Previous CLI Profile", from));
        }
        fact.outputs.push(profile("Target CLI Profile", to));
        Ok(fact)
    })?;
    Ok(())
}

fn launch_key(db: &Connection, pane: &Pane, generation: i64) -> Result<String> {
    let base = format!("handoff:{}:{generation}", pane.id.0);
    let unconfirmed_ask = db.query_row(
        "SELECT start.source_key FROM board_events AS start
         WHERE start.session_id=?1 AND start.source_key GLOB ?2 AND start.kind='handoffStarted'
         AND NOT EXISTS (SELECT 1 FROM board_events AS outcome
                         WHERE outcome.session_id=?1 AND outcome.source_key=start.source_key||':outcome')
         ORDER BY start.rev DESC LIMIT 1",
        params![pane.session_id.0, format!("{base}:ask:*")], |r| r.get::<_, String>(0),
    ).optional()?;
    Ok(unconfirmed_ask.unwrap_or(base))
}

pub(super) fn start_level(
    tx: &rusqlite::Transaction,
    pane: &Pane,
    target: &CliProfile,
    generation: i64,
) -> Result<()> {
    let PaneState::Switching { from, cause, .. } = &pane.state else {
        return Ok(());
    };
    if pane
        .current_cli_session
        .as_ref()
        .is_some_and(|old| !old.matches_profile(&target.config))
    {
        record_start(
            tx,
            pane,
            &launch_key(tx, pane, generation)?,
            "crossCli",
            Some(&from.0),
            &target.id.0,
            reason_name(cause).as_deref(),
        )?;
    }
    Ok(())
}

pub(super) fn start_role(tx: &rusqlite::Transaction, pane: &Pane, row: &Row) -> Result<()> {
    let key = if row.state == "asking" {
        format!(
            "handoff:{}:{}:ask:{}",
            pane.id.0,
            row.generation,
            crate::db::latest_from(tx)?
        )
    } else {
        launch_key(tx, pane, row.generation)?
    };
    record_start(
        tx,
        pane,
        &key,
        if row.machine_move() {
            "machineMove"
        } else {
            "crossCli"
        },
        row.from.as_deref(),
        &row.to,
        row.next_cause.as_deref().or(row.cause.as_deref()),
    )
}

pub(super) fn record_outcome(
    tx: &rusqlite::Transaction,
    pane: &Pane,
    start_key: &str,
    failure: Option<&str>,
) -> Result<()> {
    if !crate::board::writable(tx, &pane.session_id)? {
        return Ok(());
    }
    let start: Option<String> = tx
        .query_row(
            "SELECT payload_json FROM board_events WHERE session_id=? AND source_key=?",
            params![pane.session_id.0, start_key],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(raw) = start {
        crate::board::append(
            tx,
            &pane.session_id,
            &format!("{start_key}:outcome"),
            |_| {
                let mut fact = serde_json::from_str::<BoardEvent>(&raw)?.fact;
                if let Some(reason) = failure {
                    fact.kind = BoardEventKind::HandoffFailed;
                    fact.title = "Handoff failed".into();
                    fact.detail = Some(format!("{}: {reason}", fact.detail.unwrap_or_default()));
                } else {
                    fact.kind = BoardEventKind::HandoffCompleted;
                    fact.title = "Handoff completed".into();
                }
                Ok(fact)
            },
        )?;
    }
    Ok(())
}

pub(super) fn finish_role(
    tx: &rusqlite::Transaction,
    pane: &Pane,
    generation: i64,
    failure: Option<&str>,
) -> Result<()> {
    record_outcome(tx, pane, &launch_key(tx, pane, generation)?, failure)
}

pub(super) fn retry_unfinished_move(db: &Connection, id: &PaneId) -> Result<()> {
    let sql = format!(
        "UPDATE handoffs SET state='retry' WHERE owner=?1 AND (cause='machineMove' OR EXISTS (SELECT 1 FROM writer_handoffs WHERE pane=?1 AND confirmed=0)) AND state='ready'
         AND generation=(SELECT launch_generation FROM pane_launches WHERE pane=?1
                         AND (delivery IN {} OR (delivery IN (?2,?3) AND attempt=0)))",
        launch::Delivery::sql_in(launch::Delivery::is_launch_failed)
    );
    db.execute(
        &sql,
        params![id.0, launch::Delivery::Pending, launch::Delivery::Complete],
    )?;
    Ok(())
}

pub(super) fn asking(db: &Connection, owner: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=? AND state='asking')",
        [owner],
        |r| r.get(0),
    )?)
}

fn reason_name(cause: &SwitchReason) -> Option<String> {
    serde_json::to_value(cause)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
}

fn reason(name: Option<&str>) -> Option<SwitchReason> {
    serde_json::from_value(json!(name?)).ok()
}

fn cause_text(cause: Option<&SwitchReason>) -> (&'static str, &'static str) {
    match cause {
        Some(SwitchReason::RateLimit) => (
            "Quota exhausted",
            "The previous CLI exhausted its quota. Moving to the next level.",
        ),
        Some(SwitchReason::Crash) => (
            "Crash",
            "The previous CLI crashed twice in 10 minutes. Moving to the next level.",
        ),
        Some(SwitchReason::RepeatedFailure) => (
            "Consecutive failures",
            "Two consecutive failures at this level. Moving to the next level.",
        ),
        Some(SwitchReason::LaunchFailed) => (
            "Startup failed",
            "The previous CLI failed to start twice. Moving to the next level.",
        ),
        Some(SwitchReason::RepeatedError) => (
            "Recurring errors",
            "The previous CLI reported two errors in 15 minutes. Moving to the next level.",
        ),
        Some(SwitchReason::VerificationFailed) => (
            "Switch verification failed",
            "In-place model switch verification failed. Using a Handoff.",
        ),
        Some(SwitchReason::Manual) => (
            "Manual switch",
            "The user manually selected the next level.",
        ),
        Some(SwitchReason::MachineMove) => {
            ("Change Machine", "Restarting the Role on another Machine.")
        }
        None => (NO_RECORD, NO_RECORD),
    }
}

fn level_label(profiles: &[CliProfile], order: &[CliProfileId], id: Option<&str>) -> String {
    let Some(id) = id else {
        return NO_RECORD.into();
    };
    let level = order
        .iter()
        .position(|candidate| candidate.0 == id)
        .map_or(String::new(), |index| format!("Level {} ", index + 1));
    match profiles.iter().find(|profile| profile.id.0 == id) {
        Some(profile) => format!(
            "{level}{} ({} {})",
            profile.config.name,
            cli_name(&profile.config.cli),
            profile.config.model
        ),
        None => format!("{level}{id}"),
    }
}

fn follow_up_label(cause: &SwitchReason) -> &'static str {
    match cause {
        SwitchReason::RateLimit => "Advanced after quota exhaustion",
        SwitchReason::Crash => "Advanced after a crash",
        SwitchReason::RepeatedFailure => "Advanced after consecutive failures",
        SwitchReason::LaunchFailed => "Advanced after startup failure",
        SwitchReason::RepeatedError => "Advanced after recurring errors",
        SwitchReason::VerificationFailed => "Switch verification failed",
        SwitchReason::Manual => "Advanced manually",
        SwitchReason::MachineMove => "Change Machine",
    }
}

fn causes_text(first: Option<&SwitchReason>, follow_up: Option<&SwitchReason>) -> (String, String) {
    match (first, follow_up) {
        (Some(first), Some(next))
            if std::mem::discriminant(first) != std::mem::discriminant(next) =>
        {
            let (first_label, first_why) = cause_text(Some(first));
            let (_, next_why) = cause_text(Some(next));
            (
                format!("{first_label}. {}", follow_up_label(next)),
                format!("{first_why} {next_why}"),
            )
        }
        (None, Some(next)) => {
            let (label, why) = cause_text(Some(next));
            (label.to_owned(), why.to_owned())
        }
        (first, _) => {
            let (label, why) = cause_text(first);
            (label.to_owned(), why.to_owned())
        }
    }
}

fn why_text(row: &Row, why: &str) -> String {
    match (&row.old_cli, &row.old_session) {
        (Some(cli), Some(session)) => format!("{why}\n\nPrevious CLI session: {cli} {session}"),
        _ => why.to_owned(),
    }
}

fn levels_text(
    profiles: &[CliProfile],
    order: &[CliProfileId],
    from: Option<&str>,
    to: &str,
    label: &str,
) -> String {
    format!(
        "{} → {}. Reason: {label}",
        level_label(profiles, order, from),
        level_label(profiles, order, Some(to)),
    )
}

#[derive(Debug, PartialEq, Eq)]
enum SectionUpdate {
    Updated(String),
    Unchanged,
    Missing,
}

fn replace_section(file: &str, heading: &str, body: &str) -> SectionUpdate {
    let prefix = format!("\n{heading}\n\n");
    let Some(heading_at) = file.find(&prefix) else {
        return SectionUpdate::Missing;
    };
    let start = heading_at + prefix.len();
    let Some(next_at) = file[start..].find("\n\n## ") else {
        return SectionUpdate::Missing;
    };
    let end = start + next_at;
    if &file[start..end] == body {
        return SectionUpdate::Unchanged;
    }
    let mut updated = String::with_capacity(file.len() - (end - start) + body.len());
    updated.push_str(&file[..start]);
    updated.push_str(body);
    updated.push_str(&file[end..]);
    SectionUpdate::Updated(updated)
}

fn file_name(agent: &str, number: i64) -> String {
    format!("handoff-{agent}-{number}.md")
}

#[derive(Default)]
pub(super) struct Sections {
    pub agent: String,
    pub levels: String,
    pub files: String,
    pub scene: Option<String>,
    pub panes: Option<String>,
    pub notices: Option<String>,
    pub commands: String,
    pub why: String,
    pub conversation: String,
    pub note: String,
}

pub(super) fn render(s: &Sections) -> String {
    let mut out = format!(
        "# Handoff: {}\n\n{LEVELS_HEADING}\n\n{}\n\n## Task file, Role file and latest dispatch\n\n{}\n\n",
        s.agent, s.levels, s.files
    );
    if let Some(scene) = &s.scene {
        out.push_str(&format!("## Current state\n\n{scene}\n\n"));
    }
    if let Some(panes) = &s.panes {
        out.push_str(&format!("## Active Panes\n\n{panes}\n\n"));
    }
    if let Some(notices) = &s.notices {
        out.push_str(&format!("## Pending notifications\n\n{notices}\n\n"));
    }
    out.push_str(&format!(
        "## Recent commands and test counts\n\n{}\n\n{WHY_HEADING}\n\n{}\n\n## Recent conversation\n\n{}\n\n{NOTE_HEADING}\n\n{}\n",
        s.commands, s.why, s.conversation, s.note
    ));
    out
}

fn skeleton(agent: &str) -> String {
    format!(
        "# Handoff: {agent}\n\nOnce the previous CLI stops, the control plane will fill in the remaining sections. Only the contents of the following section will be kept.\n\n{NOTE_HEADING}\n\n{NOTE_PLACEHOLDER}\n"
    )
}

pub(super) fn same_file_name(expected: &str, reported: &str) -> bool {
    let reported = Path::new(reported.trim());
    reported.file_name().is_some() && Path::new(expected).file_name() == reported.file_name()
}

fn not_asked(reason: &BlockedReason) -> &'static str {
    match reason {
        BlockedReason::Permission => {
            "The previous CLI was waiting for confirmation and could not provide a note"
        }
        BlockedReason::Question => {
            "The previous CLI was waiting for an answer and could not provide a note"
        }
        BlockedReason::Auth => {
            "The previous CLI was waiting for login and could not provide a note"
        }
        BlockedReason::Error => "The previous CLI stopped on error and could not provide a note",
    }
}

pub(super) fn cut_short(db: &Connection, id: &PaneId) -> Result<bool> {
    Ok(db.execute(
        "UPDATE handoffs SET asked_ms=0 WHERE owner=? AND state='asking'",
        [&id.0],
    )? > 0)
}

pub(super) fn manager_ready(db: &Connection, id: &SessionId) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM handoffs WHERE owner=? AND state='ready')",
        [&id.0],
        |r| r.get(0),
    )?)
}

pub(super) fn ready_manager(db: &Connection, session: &Session) -> Result<()> {
    if let PaneState::Switching { from, to, cause } = &session.manager_state {
        db.execute(
            "INSERT INTO handoffs(owner,path,number,from_profile,to_profile,to_index,cause,state)
             VALUES(?1,'',0,?2,?3,0,?4,'ready') ON CONFLICT(owner) DO UPDATE SET
             state='ready',to_profile=excluded.to_profile",
            params![session.id.0, from.0, to.0, reason_name(cause)],
        )?;
    }
    Ok(())
}

fn note_of(file: &str) -> Option<String> {
    let mut lines = file.lines();
    lines.by_ref().find(|line| line.trim() == NOTE_HEADING)?;
    let body: Vec<&str> = lines.take_while(|line| !line.starts_with("## ")).collect();
    let text = body.join("\n").trim().to_owned();
    (!text.is_empty() && text != NOTE_PLACEHOLDER).then_some(text)
}

fn weight(c: char) -> usize {
    if c.is_ascii() { 1 } else { 4 }
}

pub(super) fn tokens(text: &str) -> usize {
    text.chars().map(weight).sum::<usize>().div_ceil(4)
}

fn tail_within(text: &str, budget: usize) -> &str {
    let mut used: usize = 0;
    let mut start = text.len();
    for (index, c) in text.char_indices().rev() {
        used += weight(c);
        if used.div_ceil(4) > budget {
            break;
        }
        start = index;
    }
    &text[start..]
}

pub(super) fn recent(messages: &[(String, String)], budget: usize) -> String {
    let mut kept = Vec::new();
    let mut left = budget;
    for (speaker, text) in messages.iter().rev() {
        let block = format!("**{speaker}**: {text}");
        let separator = usize::from(!kept.is_empty());
        let cost = tokens(&block) + separator;
        if cost <= left {
            left -= cost;
            kept.push(block);
            continue;
        }
        let part = tail_within(&block, left.saturating_sub(separator + tokens("…")));
        if !part.trim().is_empty() {
            kept.push(format!("…{part}"));
        }
        break;
    }
    if kept.is_empty() {
        return NO_RECORD.into();
    }
    kept.reverse();
    kept.join("\n\n")
}

fn count_line(line: &str) -> bool {
    let lower = line.to_lowercase();
    (lower.contains("passed") || lower.contains("failed") || lower.contains("test result"))
        && lower.chars().any(|c| c.is_ascii_digit())
}

pub(super) fn commands(runs: &[(String, String)]) -> String {
    if runs.is_empty() {
        return NO_RECORD.into();
    }
    let start = runs.len().saturating_sub(RECENT_COMMANDS);
    let mut out: Vec<String> = runs[start..]
        .iter()
        .map(|(command, _)| format!("- `{}`", command.replace('\n', " ")))
        .collect();
    let counts: Vec<String> = runs
        .iter()
        .flat_map(|(_, output)| output.lines().filter(|line| count_line(line)))
        .map(|line| format!("- {}", line.trim()))
        .collect();
    out.push(String::new());
    if counts.is_empty() {
        out.push(format!("Test counts: {NO_RECORD}"));
    } else {
        out.push("Test counts:".into());
        out.extend(counts);
    }
    out.join("\n")
}

#[derive(Default)]
struct Transcript {
    messages: Vec<(String, String)>,
    runs: Vec<(String, String)>,
}

fn speaker(text: &str) -> &'static str {
    match crate::transcript::source(text) {
        crate::transcript::Source::User => "User",
        _ => "Troupe",
    }
}

fn read_records(cli: &Cli, bytes: &str) -> Transcript {
    let mut out = Transcript::default();
    let mut tools: Vec<String> = Vec::new();
    for line in bytes.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let key = crate::transcript::key(&record, line.as_bytes());
        let Ok(items) = crate::transcript::parse(cli, &record, &key) else {
            continue;
        };
        for item in items {
            match item {
                crate::transcript::Item::User(text) => {
                    out.messages.push((speaker(&text).into(), text));
                }
                crate::transcript::Item::Manager(text)
                | crate::transcript::Item::Progress { text, .. } => {
                    out.messages.push(("CLI".into(), text))
                }
                crate::transcript::Item::ToolUse { id, command, .. } => {
                    tools.push(id);
                    out.runs.push((command, String::new()));
                }
                crate::transcript::Item::ToolResult { id, output, .. } => {
                    if let Some(index) = tools.iter().rposition(|tool| *tool == id) {
                        out.runs[index].1 = output;
                    }
                }
                crate::transcript::Item::CommandResult {
                    command, output, ..
                } => {
                    if let Some(index) = out.runs.iter().rposition(|(run, _)| *run == command) {
                        out.runs[index].1 = output;
                    }
                }
                crate::transcript::Item::NextToolResult { output, .. } => {
                    if let Some(last) = out.runs.last_mut() {
                        last.1 = output;
                    }
                }
                _ => {}
            }
        }
    }
    out
}

async fn run_in(peer: &mut Peer, on: Option<&str>, cwd: &Path, argv: Value) -> Option<String> {
    let result = peer
        .call(
            "machine.exec",
            json!({"on":on,"cwd":cwd,"argv":argv,"timeout":15}),
        )
        .await
        .ok()?;
    exec_output(result).ok()
}

async fn tail(peer: &mut Peer, on: Option<&str>, cwd: &Path, path: &str) -> Option<String> {
    use base64::Engine;
    let result = peer
        .call(
            "machine.exec",
            json!({"on":on,"cwd":cwd,"argv":["tail","-c",TAIL_BYTES.to_string(),"--",path],"timeout":15}),
        )
        .await
        .ok()?;
    if result["code"] != 0 || result["truncated"] == true {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(result["stdout"].as_str()?)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn block(text: Option<String>, empty: &str) -> String {
    match text.map(|t| t.trim_end().to_owned()) {
        None => NO_RECORD.into(),
        Some(t) if t.is_empty() => empty.into(),
        Some(t) => format!("\n\n```text\n{t}\n```"),
    }
}

async fn git_scene(peer: &mut Peer, on: Option<&str>, cwd: &Path, base: &str) -> String {
    let base = format!("origin/{base}");
    let one = |text: Option<String>| text.map_or(NO_RECORD.into(), |t| t.trim().to_owned());
    let branch = one(run_in(
        peer,
        on,
        cwd,
        json!(["git", "rev-parse", "--abbrev-ref", "HEAD"]),
    )
    .await);
    let head = one(run_in(peer, on, cwd, json!(["git", "rev-parse", "HEAD"])).await);
    let status = run_in(peer, on, cwd, json!(["git", "status", "--porcelain"])).await;
    let committed = run_in(
        peer,
        on,
        cwd,
        json!(["git", "diff", "--stat", format!("{base}...HEAD")]),
    )
    .await;
    let working = run_in(peer, on, cwd, json!(["git", "diff", "--stat", "HEAD"])).await;
    let upstream = run_in(
        peer,
        on,
        cwd,
        json!(["git", "log", "--oneline", "@{u}..HEAD"]),
    )
    .await;
    let unpushed = match upstream {
        Some(log) => block(Some(log), "None"),
        None => format!(
            "No upstream branch. Commits relative to {base}: {}",
            block(
                run_in(
                    peer,
                    on,
                    cwd,
                    json!(["git", "log", "--oneline", format!("{base}..HEAD")])
                )
                .await,
                "None"
            )
        ),
    };
    let pr = run_in(
        peer,
        on,
        cwd,
        json!([
            "gh",
            "pr",
            "view",
            "--json",
            "number,state,url,headRefOid",
            "--jq",
            "\"#\\(.number) \\(.state) \\(.url) head \\(.headRefOid)\""
        ]),
    )
    .await
    .map(|t| t.trim().to_owned())
    .filter(|t| !t.is_empty())
    .unwrap_or_else(|| NO_RECORD.into());
    format!(
        "- Branch: {branch}\n- HEAD: {head}\n- Uncommitted changes: {}\n- Changes relative to {base}: {}\n- Uncommitted diff: {}\n- Unpushed commits: {unpushed}\n- PR: {pr}",
        block(status, "None"),
        block(committed, "None"),
        block(working, "None"),
    )
}

struct Dispatched {
    text: Option<String>,
    conclusion: Option<String>,
    review: Option<Value>,
}

fn latest_dispatch(db: &Connection, pane: &str) -> Result<Option<Dispatched>> {
    Ok(db
        .query_row(
            "SELECT text,conclusion,review FROM manager_dispatches WHERE pane=? AND status='sent' ORDER BY rowid DESC LIMIT 1",
            [pane],
            |r| {
                Ok(Dispatched {
                    text: r.get(0)?,
                    conclusion: r.get(1)?,
                    review: r
                        .get::<_, Option<String>>(2)?
                        .and_then(|raw| serde_json::from_str(&raw).ok()),
                })
            },
        )
        .optional()?)
}

pub(super) struct RoleContext<'a> {
    pub pane: &'a Pane,
    pub team: &'a FrozenTeam,
    pub order: &'a [CliProfileId],
    pub session_dir: &'a Path,
    pub cwd: &'a Path,
    pub review_directory: Option<&'a Path>,
    pub local_review: &'a str,
    pub writes_code: bool,
    pub integration: &'a str,
    pub task_exists: bool,
    pub source_online: bool,
}

fn next_cause_for(row: &Row, pane: &Pane) -> Option<String> {
    let current = match &pane.state {
        PaneState::Switching { cause, .. } => reason_name(cause),
        _ => None,
    };
    match current {
        Some(cause) if row.cause.as_deref() != Some(cause.as_str()) => Some(cause),
        _ => row.next_cause.clone(),
    }
}

pub(super) fn adopt(
    state: &Shared,
    pane: &Pane,
    to: &CliProfile,
    to_index: usize,
    generation: i64,
    session_dir: &Path,
    resume: bool,
) -> Result<Option<Row>> {
    let mut s = state.borrow_mut();
    let tx = s
        .store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let row = prepare_role(&tx, pane, to, to_index, generation, session_dir, resume)?;
    if let Some(row) = &row {
        save(&tx, &pane.id.0, row)?;
        start_role(&tx, pane, row)?;
    }
    tx.commit()?;
    publish(&s)?;
    Ok(row)
}

fn last_launch_machine(db: &Connection, pane: &Pane) -> Result<Option<MachineId>> {
    Ok(db
        .query_row(
            "SELECT hook_machine FROM pane_launches WHERE pane=?",
            [&pane.id.0],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten()
        .map(MachineId))
}

pub(super) fn prepare_role(
    db: &Connection,
    pane: &Pane,
    to: &CliProfile,
    to_index: usize,
    generation: i64,
    session_dir: &Path,
    resume: bool,
) -> Result<Option<Row>> {
    let earlier = load(db, &pane.id.0)?;
    let machine_move = matches!(
        pane.state,
        PaneState::Switching {
            cause: SwitchReason::MachineMove,
            ..
        }
    );
    let source = last_launch_machine(db, pane)?;
    let crossed_machines = source.is_some_and(|machine| machine != pane.machine_id);
    let old = pane.current_cli_session.as_ref().filter(|old| {
        machine_move || !old.matches_profile(&to.config) || (resume && crossed_machines)
    });
    let earlier = match earlier {
        Some(mut row)
            if row.state == "retry"
                || (row.state == "ready"
                    && (row.generation == generation
                        || old.is_some_and(|session| {
                            row.old_session.as_ref() == Some(&session.session_id)
                        }))) =>
        {
            row.path = session_dir
                .join(file_name(&pane.name, row.number))
                .display()
                .to_string();
            let next_cause = next_cause_for(&row, pane);
            row.generation = generation;
            row.to = to.id.0.clone();
            row.to_index = to_index;
            row.next_cause = next_cause;
            row.state = "ready".into();
            return Ok(Some(row));
        }
        other => other,
    };
    let Some(old) = old else {
        if resume
            && pane
                .transfer_progress
                .as_ref()
                .is_some_and(|progress| progress.target_machine_id == pane.machine_id)
        {
            return Ok(Some(role_row(pane, to, to_index, generation, session_dir)));
        }
        return Ok(None);
    };
    let (transcript, terminal): (Option<String>, Option<String>) = db.query_row(
        "SELECT transcript,observed_terminal FROM pane_launches WHERE pane=?",
        [&pane.id.0],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let declined = earlier
        .filter(|row| row.state == "declined" && row.old_session.as_ref() == Some(&old.session_id));
    let (note, declined_terminal) = declined.map_or((None, None), |row| (row.note, row.terminal));
    let row = Row {
        transcript,
        terminal: declined_terminal
            .or_else(|| pane.terminal.as_ref().map(|t| t.hc_terminal_id.clone()))
            .or(terminal),
        note,
        ..role_row(pane, to, to_index, generation, session_dir)
    };
    Ok(Some(row))
}

fn role_row(
    pane: &Pane,
    to: &CliProfile,
    to_index: usize,
    generation: i64,
    session_dir: &Path,
) -> Row {
    let number = pane.handoff_history.len() as i64 + 1;
    let (from, cause) = match &pane.state {
        PaneState::Switching { from, cause, .. } => (Some(from.0.clone()), reason_name(cause)),
        _ => (None, None),
    };
    let old = pane.current_cli_session.as_ref();
    Row {
        path: session_dir
            .join(file_name(&pane.name, number))
            .display()
            .to_string(),
        number,
        from,
        to: to.id.0.clone(),
        to_index,
        cause,
        next_cause: None,
        old_cli: old.map(|session| cli_name(&session.cli)),
        old_session: old.map(|session| session.session_id.clone()),
        transcript: None,
        terminal: None,
        state: "ready".into(),
        asked_ms: 0,
        note: None,
        generation,
    }
}

pub(super) fn offline_move(
    pane: &Pane,
    to: &CliProfile,
    to_index: usize,
    generation: i64,
    session_dir: &Path,
) -> Row {
    Row {
        note: Some(
            "Original Machine offline. Previous CLI could not provide a Handoff note.".into(),
        ),
        ..role_row(pane, to, to_index, generation, session_dir)
    }
}

async fn old_record(
    peer: &mut Peer,
    on: Option<&str>,
    cwd: &Path,
    row: &Row,
    last_screen: Option<&str>,
) -> Transcript {
    let cli: Option<Cli> = row
        .old_cli
        .as_deref()
        .and_then(|name| serde_json::from_value(json!(name)).ok());
    if let (Some(cli), Some(path)) = (cli, &row.transcript)
        && let Some(bytes) = tail(peer, on, cwd, path).await
    {
        let record = read_records(&cli, &bytes);
        if !record.messages.is_empty() {
            return record;
        }
    }
    let mut screen = None;
    if let Some(addr) = &row.terminal
        && let Ok(read) = peer
            .call(
                "terminal.read",
                json!({"terminal":addr,"lines":SCREEN_LINES}),
            )
            .await
    {
        screen = read["text"].as_str().map(str::to_owned);
    }
    let screen = screen
        .filter(|s| !s.trim().is_empty())
        .or_else(|| last_screen.map(str::to_owned));
    let mut record = Transcript::default();
    append_screen(
        &mut record,
        "Screen history (CLI transcript unavailable)",
        screen.as_deref(),
    );
    record
}

fn append_screen(record: &mut Transcript, label: &str, screen: Option<&str>) {
    if let Some(screen) = screen.filter(|s| !s.trim().is_empty()) {
        record.messages.push((
            label.into(),
            format!("\n\n```text\n{}\n```", screen.trim_end()),
        ));
    }
}

pub(super) async fn write_role(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    context: &RoleContext<'_>,
    row: &Row,
) -> Result<()> {
    let text = render_role(state, peer, on, context, row).await?;
    let name = artifacts::handoff_name(&row.path)?;
    artifacts::write_authoritative(
        state,
        &context.pane.session_id,
        artifacts::ArtifactKind::Handoff,
        &name,
        text.as_bytes(),
    )?;
    launch::write(peer, on, Path::new(&row.path), text.as_bytes()).await
}

pub(super) async fn render_role(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    context: &RoleContext<'_>,
    row: &Row,
) -> Result<String> {
    let pane = context.pane;
    let dispatched = latest_dispatch(&state.borrow().store.db, &pane.id.0)?;
    let (label, why) = causes_text(
        reason(row.cause.as_deref()).as_ref(),
        reason(row.next_cause.as_deref()).as_ref(),
    );
    let levels = levels_text(
        &context.team.cli_profiles,
        context.order,
        row.from.as_deref(),
        &row.to,
        &label,
    );
    let task = if context.task_exists {
        format!(
            "- Task file: {}\n",
            context.session_dir.join("task.md").display()
        )
    } else {
        "- Task file: none. Follow the Manager's dispatch.\n".to_owned()
    };
    let files = format!(
        "{task}- Role file: {}\n- Latest dispatch (verbatim): {}",
        context
            .session_dir
            .join("panes")
            .join(&pane.name)
            .join("role.md")
            .display(),
        block(dispatched.as_ref().and_then(|d| d.text.clone()), NO_RECORD)
    );
    let scene = if context.writes_code {
        git_scene(peer, on, context.cwd, context.integration).await
    } else {
        let review = dispatched.as_ref().and_then(|d| d.review.as_ref());
        let conclusion = dispatched
            .as_ref()
            .and_then(|d| d.conclusion.as_ref())
            .map_or(NO_RECORD.into(), |c| {
                context.session_dir.join(c).display().to_string()
            });
        match review {
            Some(review) => {
                let directory = context
                    .review_directory
                    .map(|path| format!("- Review directory: {}\n", path.display()))
                    .unwrap_or_default();
                format!(
                    "{directory}- PR under review: {} #{}\n- PR head: {}\n- Result file: {conclusion}",
                    review["repository"].as_str().unwrap_or(NO_RECORD),
                    review["number"],
                    review["sha"].as_str().unwrap_or(NO_RECORD)
                )
            }
            None => {
                let directory = context
                    .review_directory
                    .map(|p| format!("- Code directory: {}\n", p.display()))
                    .unwrap_or_default();
                format!(
                    "{directory}{}- PR under review: {NO_RECORD}\n- Result file: {conclusion}",
                    context.local_review
                )
            }
        }
    };
    let source = last_launch_machine(&state.borrow().store.db, pane)?;
    let source = source.filter(|machine| machine != &pane.machine_id);
    let record = if context.source_online
        && let Some(source) = source
    {
        let core = identity(&state.borrow(), &source)?;
        match available_route(state, peer, &core).await? {
            MachineRoute::Address(source_on) => {
                let directory = if let Some(addr) = &row.terminal {
                    peer.call("terminal.get", json!({"terminal":addr}))
                        .await
                        .ok()
                        .and_then(|t| t["cwd"].as_str().map(str::to_owned))
                } else {
                    None
                };
                old_record(
                    peer,
                    source_on.as_deref(),
                    Path::new(directory.as_deref().unwrap_or("/")),
                    row,
                    pane.last_screen.as_deref(),
                )
                .await
            }
            MachineRoute::Unavailable => {
                let mut record = Transcript::default();
                append_screen(
                    &mut record,
                    "Last screen on original Machine",
                    pane.last_screen.as_deref(),
                );
                record
            }
        }
    } else if context.source_online {
        old_record(peer, on, context.cwd, row, pane.last_screen.as_deref()).await
    } else {
        let entries = conversation_entries(&state.borrow().store.db, &pane.session_id)?;
        let mut record = session_transcript(&entries);
        append_screen(
            &mut record,
            "Last screen on original Machine",
            pane.last_screen.as_deref(),
        );
        record
    };
    let sections = Sections {
        agent: pane.name.clone(),
        levels,
        files,
        scene: Some(scene),
        commands: commands(&record.runs),
        why: why_text(row, &why),
        conversation: recent(&record.messages, CONVERSATION_TOKENS),
        note: row.note.clone().unwrap_or_else(|| NOT_WRITTEN.into()),
        ..Sections::default()
    };
    Ok(render(&sections))
}

pub(super) async fn sync_role(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    context: &RoleContext<'_>,
    row: &Row,
) -> Result<()> {
    if row.machine_move() {
        update_reused(
            state,
            &context.pane.session_id,
            peer,
            on,
            &context.team.cli_profiles,
            context.order,
            row,
        )
        .await
    } else {
        write_role(state, peer, on, context, row).await
    }
}

async fn update_reused(
    state: &Shared,
    session: &SessionId,
    peer: &mut Peer,
    on: Option<&str>,
    profiles: &[CliProfile],
    order: &[CliProfileId],
    row: &Row,
) -> Result<()> {
    let read = match peer
        .call("file.read", json!({"on": on, "path": row.path}))
        .await
    {
        Ok(read) => read,
        Err(error) if crate::hc::file_not_found(&error) => {
            eprintln!("Skipping missing Handoff file {}: {error:#}", row.path);
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    if read["last"] != read["lines"] {
        eprintln!("Skipping incomplete Handoff file read: {}", row.path);
        return Ok(());
    }
    let Some(text) = read["text"].as_str() else {
        eprintln!("Skipping Handoff file with no body: {}", row.path);
        return Ok(());
    };
    let (label, why) = causes_text(
        reason(row.cause.as_deref()).as_ref(),
        reason(row.next_cause.as_deref()).as_ref(),
    );
    let levels = levels_text(profiles, order, row.from.as_deref(), &row.to, &label);
    let why = why_text(row, &why);
    let mut current = text.to_owned();
    let mut changed = false;
    for (heading, body) in [
        (LEVELS_HEADING, levels.as_str()),
        (WHY_HEADING, why.as_str()),
    ] {
        match replace_section(&current, heading, body) {
            SectionUpdate::Updated(updated) => {
                current = updated;
                changed = true;
            }
            SectionUpdate::Unchanged => {}
            SectionUpdate::Missing => {
                eprintln!(
                    "Skipping Handoff file without section {heading}: {}",
                    row.path
                );
            }
        }
    }
    if changed {
        let name = artifacts::handoff_name(&row.path)?;
        artifacts::write_authoritative(
            state,
            session,
            artifacts::ArtifactKind::Handoff,
            &name,
            current.as_bytes(),
        )?;
        launch::write(peer, on, Path::new(&row.path), current.as_bytes()).await?;
    }
    Ok(())
}

pub(super) fn first_message(
    path: &str,
    writes_code: bool,
    task_exists: bool,
    task: &Path,
    conclusion: &Path,
) -> String {
    let scene = if writes_code {
        "Git state (branch, HEAD, uncommitted changes and unpushed commits)"
    } else {
        "review state (PR and SHA)"
    };
    let task_instruction = if task_exists {
        format!("Read the task file {} first.", task.display())
    } else {
        "This Session has no task file. Follow the Manager's dispatch.".to_owned()
    };
    format!(
        "Read the Handoff file {path} first. {task_instruction} Verify the recorded {scene} before proceeding. Stop and report any discrepancy with trp report. Otherwise resume where the previous CLI left off. When done, run trp report <result> --file <result-file> using {} as the result file.",
        conclusion.display()
    )
}

pub(super) struct Expect {
    pub cli: Cli,
    pub model: String,
    pub short: String,
}

pub(super) enum Ready {
    Done,
    Failed(String),
    Exited,
    ExitedAfterSend,
}

pub(super) fn same_model(cli: &Cli, target: &str, reported: &str) -> bool {
    let norm = |s: &str| {
        s.split('[')
            .next()
            .unwrap_or_default()
            .trim()
            .to_lowercase()
    };
    let (target, reported) = (norm(target), norm(reported));
    let alias_of = |alias: &str, full: &str| {
        alias.chars().all(|c| c.is_ascii_alphabetic()) && full.split('-').any(|part| part == alias)
    };
    !target.is_empty()
        && !reported.is_empty()
        && (target == reported
            || alias_of(&target, &reported)
            || alias_of(&reported, &target)
            || (matches!(cli, Cli::Agy)
                && crate::model_default::agy_orchestrator_hook_matches(&reported, &target)))
}

fn session_start(db: &Connection, short: &str) -> Result<Option<String>> {
    let mut stmt =
        db.prepare("SELECT data FROM doc_reports WHERE short=? AND kind='hook' ORDER BY seq DESC")?;
    let rows = stmt
        .query_map([short], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for raw in rows {
        let Ok(body) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if body["hook_event_name"] == "SessionStart" || body["hookEventName"] == "SessionStart" {
            let model = body["model"]
                .as_str()
                .or(body["modelName"].as_str())
                .unwrap_or_default();
            return Ok(Some(model.to_owned()));
        }
    }
    Ok(None)
}

fn finished(error: &anyhow::Error) -> bool {
    crate::hc::kind(error) == Some("finished") || error.to_string().contains("finished")
}

fn session_start_after_input(cli: &Cli) -> bool {
    matches!(cli, Cli::Codex | Cli::Agy)
}

fn blocked_timeout(t: &Value) -> String {
    let message = t["status"]["msg"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Open the terminal to resolve this");
    format!("Timed out waiting for the new CLI. Terminal still blocked: {message}")
}

pub(super) async fn deliver_first(
    state: &Shared,
    peer: &mut Peer,
    addr: &str,
    expect: &Expect,
    current: impl Fn() -> Result<bool>,
    send: impl AsyncFn(&mut Peer, Option<u64>) -> Result<()>,
) -> Result<Ready> {
    let after_input = session_start_after_input(&expect.cli);
    let wait = ready_wait();
    let start = Instant::now();
    let mut timeout_reason = "No initial status within 30 seconds".to_owned();
    let mismatch = |model: &str| {
        Ready::Failed(format!(
            "New CLI reported model {model}, expected {}",
            expect.model
        ))
    };
    let changed = loop {
        let remaining = wait.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Ok(Ready::Failed(timeout_reason));
        }
        let get = peer.call("terminal.get", json!({"terminal":addr}));
        let Ok(status) = tokio::time::timeout(remaining, get).await else {
            return Ok(Ready::Failed(timeout_reason));
        };
        let t = match status {
            Ok(t) => t,
            Err(error) if finished(&error) => return Ok(Ready::Exited),
            Err(error) => return Err(error),
        };
        if t["state"] == "finished" || !current()? {
            return Ok(Ready::Exited);
        }
        let started = if after_input {
            None
        } else {
            session_start(&state.borrow().store.db, &expect.short)?
        };
        if let Some(model) = &started
            && !same_model(&expect.cli, &expect.model, model)
        {
            return Ok(mismatch(model));
        }
        let ready = crate::hc::terminal_ready(&t);
        if t["status"]["state"] == "blocked" {
            timeout_reason = blocked_timeout(&t);
        } else if ready && !after_input && started.is_none() {
            timeout_reason = "No SessionStart from the new process within 30 seconds".into();
        } else if ready && start.elapsed() < wait {
            let changed = t["status_ms"].as_u64();
            timeout_reason = match send(peer, changed).await {
                Ok(()) => break changed,
                Err(e) if crate::hc::kind(&e) == Some("blocked") => blocked_timeout(&t),
                Err(e) if crate::hc::input_unsettled(&e) => {
                    "Timed out waiting for the new CLI. Terminal output did not settle".into()
                }
                Err(e) => return Err(e),
            };
        }
        sleep(conversation::INPUT_POLL.min(wait.saturating_sub(start.elapsed()))).await;
    };
    if !current()? {
        return Ok(Ready::ExitedAfterSend);
    }
    confirm_first(state, peer, addr, expect, changed, Duration::ZERO).await
}

pub(super) async fn confirm_first(
    state: &Shared,
    peer: &mut Peer,
    addr: &str,
    expect: &Expect,
    changed: Option<u64>,
    elapsed: Duration,
) -> Result<Ready> {
    let sent = Instant::now();
    loop {
        let t = match peer.call("terminal.get", json!({"terminal":addr})).await {
            Ok(t) => t,
            Err(error) if finished(&error) => return Ok(Ready::ExitedAfterSend),
            Err(error) => return Err(error),
        };
        let state = t["status"]["state"].as_str();
        if state == Some("working")
            || matches!(state, Some("idle" | "done"))
                && t["status_ms"]
                    .as_u64()
                    .is_some_and(|at| changed.is_none_or(|before| at > before))
        {
            break;
        }
        if t["state"] == "finished" {
            return Ok(Ready::ExitedAfterSend);
        }
        if elapsed + sent.elapsed() >= WORKING_WAIT {
            return Ok(Ready::Failed(
                "Did not enter working within 5 seconds of the first message".into(),
            ));
        }
        sleep(Duration::from_millis(100)).await;
    }
    if session_start_after_input(&expect.cli) {
        loop {
            if let Some(model) = session_start(&state.borrow().store.db, &expect.short)? {
                if !same_model(&expect.cli, &expect.model, &model) {
                    return Ok(Ready::Failed(format!(
                        "New CLI reported model {model}, expected {}",
                        expect.model
                    )));
                }
                break;
            }
            if elapsed + sent.elapsed() >= ready_wait() {
                return Ok(Ready::Failed(
                    "No SessionStart within 30 seconds of the first message".into(),
                ));
            }
            sleep(Duration::from_millis(250)).await;
        }
    }
    Ok(Ready::Done)
}

pub(super) fn not_ready(detail: &str) -> Activity {
    Activity::Blocked {
        reason: BlockedReason::Error,
        message: format!("{NOT_READY} {detail}"),
        actions: vec![RecoveryAction::OpenTerminal],
        quota_exhausted: None,
    }
}

async fn pane_route(
    state: &Shared,
    peer: &mut Peer,
    machine: &MachineId,
) -> Result<Option<String>> {
    let core = identity(&state.borrow(), machine)?;
    route(peer, &core).await
}

async fn alive(peer: &mut Peer, addr: &str) -> bool {
    peer.call("terminal.get", json!({"terminal":addr}))
        .await
        .is_ok_and(|t| t["state"] != "finished")
}

pub(super) enum AskResult {
    Waiting,
    Restart(Option<Box<Row>>),
}

pub(super) async fn ask_first(
    state: &Shared,
    id: &PaneId,
    to_index: usize,
    cause: &SwitchReason,
    manual: Option<&CliProfile>,
) -> Result<AskResult> {
    if matches!(cause, SwitchReason::RateLimit) {
        return Ok(AskResult::Restart(None));
    }
    let (pane, to, crosses_machine) = {
        let s = state.borrow();
        if asking(&s.store.db, &id.0)? {
            return Ok(AskResult::Waiting);
        }
        let pane: Pane = store::get(&s.store.db, "pane", &id.0)?;
        let wt: Worktree = store::get(&s.store.db, "worktree", &pane.worktree_id.0)?;
        if super::archive::frozen(&s.store.db, &wt)? {
            return Ok(AskResult::Restart(None));
        }
        let team = profile_order::role_team(&s.store.db, &wt, &pane)?;
        let Some(order) = super::hot_switch::role_order(&team, &pane) else {
            return Ok(AskResult::Restart(None));
        };
        let Some(to) = manual.or_else(|| {
            order
                .get(to_index)
                .and_then(|id| team.cli_profiles.iter().find(|p| p.id == *id))
        }) else {
            return Ok(AskResult::Restart(None));
        };
        let fallback = profile_order::pane_fallback(&s, &wt, &pane, &team)?;
        let crosses_machine = resolve_profile_machine(&to.config, &fallback) != &pane.machine_id;
        (
            pane,
            CliProfile {
                id: to.id.clone(),
                config: serde_json::from_value(json!(to.config))?,
            },
            crosses_machine,
        )
    };
    let cross = pane
        .current_cli_session
        .as_ref()
        .is_some_and(|old| !old.matches_profile(&to.config) || crosses_machine);
    let blocked = match &pane.state {
        PaneState::Known {
            activity: Activity::Blocked { reason, .. },
        } => Some(not_asked(reason)),
        _ => None,
    };
    let (Some(terminal), true) = (pane.terminal.clone(), cross) else {
        return Ok(AskResult::Restart(None));
    };
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    let on = pane_route(state, &mut peer, &pane.machine_id).await?;
    if !alive(&mut peer, &terminal.hc_terminal_id).await {
        return Ok(AskResult::Restart(None));
    }
    if let Some(note) = blocked {
        return Ok(AskResult::Restart(Some(Box::new(Row {
            path: String::new(),
            number: 0,
            from: None,
            to: to.id.0.clone(),
            to_index,
            cause: None,
            next_cause: None,
            old_cli: None,
            old_session: pane
                .current_cli_session
                .as_ref()
                .map(|o| o.session_id.clone()),
            transcript: None,
            terminal: Some(terminal.hc_terminal_id),
            state: "declined".into(),
            asked_ms: 0,
            note: Some(note.into()),
            generation: 0,
        }))));
    }
    let location = review::role_location(state, &mut peer, &pane).await?;
    let number = pane.handoff_history.len() as i64 + 1;
    let path = location.role_directory.join(file_name(&pane.name, number));
    let from = pane.current_profile_id.clone();
    let transcript: Option<String> = state.borrow().store.db.query_row(
        "SELECT transcript FROM pane_launches WHERE pane=?",
        [&id.0],
        |r| r.get(0),
    )?;
    let old = pane.current_cli_session.as_ref();
    let mut row = Row {
        path: path.display().to_string(),
        number,
        from: from.as_ref().map(|f| f.0.clone()),
        to: to.id.0.clone(),
        to_index,
        cause: reason_name(cause),
        next_cause: None,
        old_cli: old.map(|o| cli_name(&o.cli)),
        old_session: old.map(|o| o.session_id.clone()),
        transcript,
        terminal: Some(terminal.hc_terminal_id.clone()),
        state: "asking".into(),
        asked_ms: unix_ms(),
        note: None,
        generation: 0,
    };
    {
        let mut s = state.borrow_mut();
        let tx = s
            .store
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let wt: Worktree = store::get(&tx, "worktree", &pane.worktree_id.0)?;
        if super::archive::frozen(&tx, &wt)? {
            return Ok(AskResult::Restart(None));
        }
        row.generation = tx.query_row(
            "SELECT launch_generation+1 FROM pane_launches WHERE pane=?",
            [&id.0],
            |r| r.get(0),
        )?;
        save(&tx, &id.0, &row)?;
        launch::clear_standby_boot(&tx, &id.0)?;
        let mut updated: Pane = store::get(&tx, "pane", &id.0)?;
        let previous = json!(updated.state);
        if let Some(profile) = manual {
            profile_switch::pin(&tx, &mut updated, profile)?;
        }
        updated.state = PaneState::Switching {
            from: from.unwrap_or_else(|| to.id.clone()),
            to: to.id.clone(),
            cause: reason(row.cause.as_deref()).context("Cannot parse switch reason")?,
        };
        launch::write_pane_state(&tx, &updated, &previous, launch::BlockedNotice::Suppress)?;
        start_role(&tx, &updated, &row)?;
        tx.commit()?;
        publish(&s)?;
    }
    drive(
        state,
        id.clone(),
        Some(Ask {
            on,
            path,
            agent: pane.name.clone(),
            terminal: terminal.hc_terminal_id,
        }),
    );
    Ok(AskResult::Waiting)
}

struct Ask {
    on: Option<String>,
    path: std::path::PathBuf,
    agent: String,
    terminal: String,
}

async fn send_ask(ask: &Ask) -> Result<()> {
    let mut peer = Peer::bounded(Duration::from_secs(30)).await?;
    launch::write(
        &mut peer,
        ask.on.as_deref(),
        &ask.path,
        skeleton(&ask.agent).as_bytes(),
    )
    .await?;
    peer.call(
        "terminal.send",
        json!({"terminal":ask.terminal,"text":ask_text(&ask.path.display().to_string())}),
    )
    .await?;
    Ok(())
}

pub(super) fn ask_text(path: &str) -> String {
    format!(
        "Troupe is handing this Role over to another CLI. Pause work and edit only the Handoff note section of {path}. Describe progress, next steps and cautions. Then run trp report Handoff-ready --file {path}"
    )
}

pub(super) async fn acknowledge(
    state: &Shared,
    pane: &Pane,
    file: &str,
    result: &str,
) -> Result<bool> {
    let Some(row) = load(&state.borrow().store.db, &pane.id.0)? else {
        return Ok(false);
    };
    if row.state != "asking" || !same_file_name(&row.path, file) {
        return Ok(false);
    }
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    let on = pane_route(state, &mut peer, &pane.machine_id).await?;
    let read = peer
        .call("file.read", json!({"on":on,"path":row.path}))
        .await?;
    let note = read["text"]
        .as_str()
        .and_then(note_of)
        .or_else(|| Some(result.trim().to_owned()).filter(|t| !t.is_empty()))
        .unwrap_or_else(|| NOT_WRITTEN.into());
    state.borrow().store.db.execute(
        "UPDATE handoffs SET note=? WHERE owner=? AND state='asking'",
        params![note, pane.id.0],
    )?;
    Ok(true)
}

pub(super) async fn acknowledge_manager(
    state: &Shared,
    session: &Session,
    file: &str,
    result: &str,
) -> Result<bool> {
    let Some(row) = load(&state.borrow().store.db, &session.id.0)? else {
        return Ok(false);
    };
    if row.state != "asking" || !same_file_name(&row.path, file) {
        return Ok(false);
    }
    let terminal = session
        .manager_terminal
        .as_ref()
        .context("Manager terminal stopped")?;
    let core = identity(&state.borrow(), &terminal.machine_id)?;
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    let on = route(&mut peer, &core).await?;
    let read = peer
        .call("file.read", json!({"on":on,"path":row.path}))
        .await?;
    let note = read["text"]
        .as_str()
        .and_then(note_of)
        .or_else(|| Some(result.trim().to_owned()).filter(|t| !t.is_empty()))
        .unwrap_or_else(|| NOT_WRITTEN.into());
    state.borrow().store.db.execute(
        "UPDATE handoffs SET note=? WHERE owner=? AND state='asking'",
        params![note, session.id.0],
    )?;
    Ok(true)
}

fn current_manager_handoff(
    db: &Connection,
    id: &SessionId,
    addr: &str,
    path: &str,
    stage: &str,
) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM handoffs h JOIN runtime_entities s ON s.id=h.owner
         WHERE h.owner=?1 AND h.state=?2 AND h.path=?3 AND (h.state!='asking' OR h.terminal=?4)
         AND s.kind='session' AND json_extract(s.value,'$.managerTerminal.hcTerminalId')=?4)",
        params![id.0, stage, path, addr],
        |r| r.get(0),
    )?)
}

pub(super) async fn ask_manager(state: &Shared, session: &mut Session) -> Result<bool, Fault> {
    let id = session.id.clone();
    let (manager, profile, directory, terminal) = {
        let s = state.borrow();
        let Some(terminal) = session.manager_terminal.clone() else {
            return Ok(false);
        };
        let manager = s
            .accepted
            .manager(&session.manager_id.0)
            .map_err(|error| anyhow::anyhow!(error.message))?;
        let profile_id = session
            .current_profile_id
            .as_ref()
            .context("Session has no current CLI Profile")?;
        let profile = s
            .accepted
            .profile(&profile_id.0)
            .map_err(|error| anyhow::anyhow!(error.message))?;
        let project = s
            .accepted
            .project(&manager.project_id.0)
            .map_err(|error| anyhow::anyhow!(error.message))?;
        let machine = resolve_profile_machine(&profile.config, &project.config.primary_machine_id);
        if session.cli_sessions.last().is_none_or(|old| {
            old.matches_profile(&profile.config) && terminal.machine_id == *machine
        }) {
            return Ok(false);
        }
        let directory: String = s.store.db.query_row(
            "SELECT directory FROM session_locations WHERE id=?",
            [&id.0],
            |row| row.get(0),
        )?;
        (manager, profile, directory, terminal)
    };
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    let core = identity(&state.borrow(), &terminal.machine_id)?;
    let on = route(&mut peer, &core).await?;
    if !alive(&mut peer, &terminal.hc_terminal_id).await {
        return Ok(false);
    }
    let status = peer
        .call("terminal.get", json!({"terminal":terminal.hc_terminal_id}))
        .await?;
    if status["status"]["state"] == "blocked"
        || status["status"]["state"] == "error"
        || status["records"]
            .as_object()
            .is_some_and(|records| records.values().any(|record| record["state"] == "blocked"))
    {
        return Ok(false);
    }
    let task_exists = artifacts::sync_task_from_manager(state, &mut peer, &id).await?
        || launch::file_exists(
            &mut peer,
            on.as_deref(),
            &Path::new(&directory).join("task.md"),
        )
        .await?;
    let old = session
        .cli_sessions
        .last()
        .context("Missing previous Manager CLI session")?;
    let to_index = manager
        .config
        .cli_order
        .iter()
        .position(|candidate| candidate == &profile.id)
        .unwrap_or(manager.config.cli_order.len());
    let (number, path, text) = manager_document(
        state,
        &ManagerContext {
            session,
            order: &manager.config.cli_order,
            to: &profile.id,
            dir: Path::new(&directory),
            task_exists,
            moved_from: None,
        },
    )?;
    let text = text.replace(
        &format!("{NOTE_HEADING}\n\n{NOT_WRITTEN}\n"),
        &format!("{NOTE_HEADING}\n\n{NOTE_PLACEHOLDER}\n"),
    );
    let handoff_file_name = artifacts::handoff_name(&path)?;
    artifacts::write_authoritative(
        state,
        &id,
        artifacts::ArtifactKind::Handoff,
        &handoff_file_name,
        text.as_bytes(),
    )?;
    launch::write(&mut peer, on.as_deref(), Path::new(&path), text.as_bytes()).await?;
    let row = Row {
        path: path.clone(),
        number,
        from: match &session.manager_state {
            PaneState::Switching { from, .. } => Some(from.0.clone()),
            _ => None,
        },
        to: profile.id.0.clone(),
        to_index,
        cause: match &session.manager_state {
            PaneState::Switching { cause, .. } => reason_name(cause),
            _ => None,
        },
        next_cause: None,
        old_cli: Some(cli_name(&old.cli)),
        old_session: Some(old.session_id.clone()),
        transcript: None,
        terminal: Some(terminal.hc_terminal_id.clone()),
        state: "asking".into(),
        asked_ms: unix_ms(),
        note: None,
        generation: 0,
    };
    let previous_state = {
        let mut s = state.borrow_mut();
        let tx = s
            .store
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (previous_state, source_pin) = refresh_manager_switch(&tx, session)?;
        save(&tx, &id.0, &row)?;
        tx.execute(
            "UPDATE handoffs SET source_manual_profile=? WHERE owner=?",
            params![source_pin.map(|p| p.0), id.0],
        )?;
        put_manager_switch(&tx, session)?;
        tx.commit()?;
        publish(&s)?;
        previous_state
    };
    let ask = format!(
        "Troupe is handing the Manager over to another CLI. Pause work and edit only the Handoff note section of {}. Describe progress, next steps and cautions. Then run trp report Handoff-ready --file {}",
        path, path
    );
    let addr = &terminal.hc_terminal_id;
    let current = || current_manager_handoff(&state.borrow().store.db, &id, addr, &path, "asking");
    let sent = conversation::send_input(
        &mut peer,
        addr,
        &ask,
        ready_wait(),
        conversation::InputRetry::Handoff(&current),
    )
    .await;
    let pending = load(&state.borrow().store.db, &id.0)?.is_some_and(|active| {
        active.state == "asking"
            && active.path == path
            && active.terminal == row.terminal
            && active.asked_ms == row.asked_ms
    });
    if let Err(error) = sent {
        if pending {
            cancel_manager_ask(state, &id, previous_state)?;
        }
        return Err(error.into());
    }
    if pending {
        drive_manager(state, id);
    }
    Ok(true)
}

fn cancel_manager_ask(state: &Shared, id: &SessionId, fallback: PaneState) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    if let Some(row) = load(&tx, &id.0)?
        && row.state == "asking"
    {
        let mut session: Session = store::get(&tx, "session", &id.0)?;
        if matches!(&session.manager_state, PaneState::Switching { to, .. } if to.0 == row.to)
            && session
                .manager_terminal
                .as_ref()
                .is_some_and(|t| Some(&t.hc_terminal_id) == row.terminal.as_ref())
        {
            restore_manager_profile(&tx, &mut session)?;
            session.manager_state = fallback;
            put_session(&tx, &mut session)?;
        }
        tx.execute(
            "DELETE FROM handoffs WHERE owner=? AND state='asking'",
            [&id.0],
        )?;
    }
    tx.commit()?;
    publish(&s)
}

fn drive_manager(state: &Shared, id: SessionId) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        while let Err(error) = wait_manager_note(&state, &id).await {
            if asking(&state.borrow().store.db, &id.0)? && manager_disconnected(&state, &id).await?
            {
                sleep(Duration::from_secs(1)).await;
                continue;
            }
            cancel_manager_ask(
                &state,
                &id,
                PaneState::Known {
                    activity: Activity::Blocked {
                        reason: BlockedReason::Error,
                        message: error.to_string(),
                        actions: vec![RecoveryAction::OpenTerminal, RecoveryAction::NextLevel],
                        quota_exhausted: None,
                    },
                },
            )?;
            break;
        }
        Ok::<(), anyhow::Error>(())
    });
}

pub(super) async fn target_offline(state: &Shared, machine: &MachineId) -> Result<bool> {
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    let core = identity(&state.borrow(), machine)?;
    Ok(matches!(
        available_route(state, &mut peer, &core).await?,
        MachineRoute::Unavailable
    ))
}

pub(super) fn resume_ready(state: &Shared, id: SessionId) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        loop {
            sleep(Duration::from_secs(1)).await;
            let session: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
            let lock = state
                .borrow()
                .session_operations
                .for_manager(&session.manager_short_id.0);
            let _guard = lock.lock().await;
            let current: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
            let Some(progress) = current.transfer_progress.as_ref() else {
                break;
            };
            if !manager_ready(&state.borrow().store.db, &id)?
                || current.manager_terminal.is_some()
                || !matches!(current.manager_state, PaneState::Switching { .. })
                || refuse_while_archiving(&state, &current).is_err()
            {
                break;
            }
            if matches!(
                target_offline(&state, &progress.target_machine_id).await,
                Ok(false)
            ) {
                if let Err(error) = super::manager_handoff_ready(&state, id.clone()).await {
                    eprintln!("Resume Manager Handoff: {}", error.message);
                }
                break;
            }
        }
        Ok::<(), anyhow::Error>(())
    });
}

async fn manager_disconnected(state: &Shared, id: &SessionId) -> Result<bool> {
    let session: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    for machine in session
        .manager_terminal
        .as_ref()
        .map(|t| &t.machine_id)
        .into_iter()
        .chain(
            session
                .transfer_progress
                .as_ref()
                .map(|p| &p.target_machine_id),
        )
    {
        let core = identity(&state.borrow(), machine)?;
        if matches!(
            available_route(state, &mut peer, &core).await?,
            MachineRoute::Unavailable
        ) {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn wait_manager_note(state: &Shared, id: &SessionId) -> Result<()> {
    loop {
        let Some(row) = load(&state.borrow().store.db, &id.0)? else {
            return Ok(());
        };
        if row.state != "asking" {
            return Ok(());
        }
        if manager_disconnected(state, id).await? {
            sleep(Duration::from_secs(1)).await;
            continue;
        }
        if row.note.is_some() || unix_ms() - row.asked_ms >= NOTE_WAIT_MS {
            break;
        }
        if let Some(addr) = &row.terminal {
            let session: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
            let Some(terminal) = session.manager_terminal else {
                break;
            };
            if terminal.hc_terminal_id != *addr {
                break;
            }
            let core = identity(&state.borrow(), &terminal.machine_id)?;
            let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
            let on = route(&mut peer, &core).await?;
            if !alive(&mut peer, addr).await {
                break;
            }
            drop(on);
        }
        sleep(Duration::from_millis(250)).await;
    }
    finish_manager(state, id).await
}

async fn finish_manager(state: &Shared, id: &SessionId) -> Result<()> {
    let session: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&session.manager_short_id.0);
    let _guard = lock.lock().await;
    let session: Session = store::get(&state.borrow().store.db, "session", &id.0)?;
    let Some(row) = load(&state.borrow().store.db, &id.0)? else {
        return Ok(());
    };
    if row.state != "asking" {
        return Ok(());
    }
    let source = session
        .manager_terminal
        .as_ref()
        .filter(|t| Some(&t.hc_terminal_id) == row.terminal.as_ref());
    let Some(terminal) = source.filter(
        |_| matches!(&session.manager_state, PaneState::Switching{to,..} if to.0 == row.to),
    ) else {
        state.borrow().store.db.execute(
            "DELETE FROM handoffs WHERE owner=? AND state='asking'",
            [&id.0],
        )?;
        return Ok(());
    };
    let core = identity(&state.borrow(), &terminal.machine_id)?;
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    let on = route(&mut peer, &core).await?;
    if row.note.is_none() {
        state.borrow().store.db.execute(
            "UPDATE handoffs SET note=? WHERE owner=? AND state='asking'",
            params![NOT_WRITTEN, id.0],
        )?;
    }
    let row = load(&state.borrow().store.db, &id.0)?.context("Manager Handoff record deleted")?;
    let manager = state
        .borrow()
        .accepted
        .manager(&session.manager_id.0)
        .map_err(|error| anyhow::anyhow!(error.message))?;
    let directory: String = state.borrow().store.db.query_row(
        "SELECT directory FROM session_locations WHERE id=?",
        [&id.0],
        |r| r.get(0),
    )?;
    let task_exists = artifacts::sync_task_from_manager(state, &mut peer, id).await?
        || launch::file_exists(
            &mut peer,
            on.as_deref(),
            &Path::new(&directory).join("task.md"),
        )
        .await?;
    let (_, text) = write_manager(
        state,
        &ManagerContext {
            session: &session,
            order: &manager.config.cli_order,
            to: &CliProfileId(row.to.clone()),
            dir: Path::new(&directory),
            task_exists,
            moved_from: None,
        },
    )?;
    let handoff_file_name = artifacts::handoff_name(&row.path)?;
    artifacts::write_authoritative(
        state,
        id,
        artifacts::ArtifactKind::Handoff,
        &handoff_file_name,
        text.as_bytes(),
    )?;
    launch::write(
        &mut peer,
        on.as_deref(),
        Path::new(&row.path),
        text.as_bytes(),
    )
    .await?;
    super::manager_handoff_ready(state, id.clone())
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    Ok(())
}

fn cancel_asking(state: &Shared, id: &PaneId, reason: &str, activity: Activity) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s
        .store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let Some(row) = load(&tx, &id.0)?.filter(|row| row.state == "asking") else {
        return Ok(());
    };
    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
    finish_role(&tx, &pane, row.generation, Some(reason))?;
    tx.execute("DELETE FROM handoffs WHERE owner=?", [&id.0])?;
    if matches!(pane.state, PaneState::Switching { .. }) {
        let previous = json!(pane.state);
        pane.state = PaneState::Known { activity };
        launch::write_pane_state(&tx, &pane, &previous, launch::BlockedNotice::Suppress)?;
    }
    tx.commit()?;
    publish(&s)
}

fn drive(state: &Shared, id: PaneId, ask: Option<Ask>) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        if let Some(ask) = ask
            && let Err(error) = send_ask(&ask).await
        {
            eprintln!("Handoff {}: {error:#}", id.0);
            let _ = state.borrow().store.db.execute(
                "UPDATE handoffs SET asked_ms=0 WHERE owner=? AND state='asking'",
                [&id.0],
            );
        }
        if let Err(error) = wait_note(&state, &id).await {
            eprintln!("Handoff {}: {error:#}", id.0);
            if let Err(cleanup) = cancel_asking(
                &state,
                &id,
                &error.to_string(),
                Activity::Blocked {
                    reason: BlockedReason::Error,
                    message: "Incomplete Handoff".into(),
                    actions: vec![RecoveryAction::OpenTerminal, RecoveryAction::NextLevel],
                    quota_exhausted: None,
                },
            ) {
                eprintln!("Recording Handoff failure {}: {cleanup:#}", id.0);
            }
        }
    });
}

pub(super) fn recover(state: &Shared) -> Result<()> {
    writer_handoff::recover(state)?;
    let pending=state.borrow().store.db.prepare(
        "SELECT h.owner FROM handoffs h JOIN runtime_entities e ON e.id=h.owner
         WHERE h.state='ready' AND e.kind='session' AND json_extract(e.value,'$.managerState.kind')='switching'")?
        .query_map([],|r|Ok(SessionId(r.get(0)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for id in pending {
        resume_ready(state, id);
    }
    let owners: Vec<(String, String)> = {
        let s = state.borrow();
        let mut stmt = s.store.db.prepare(
            "SELECT h.owner,e.kind FROM handoffs h JOIN runtime_entities e ON e.id=h.owner
             WHERE h.state='asking'",
        )?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (owner, kind) in owners {
        if kind == "session" {
            drive_manager(state, SessionId(owner));
        } else {
            drive(state, PaneId(owner), None);
        }
    }
    let mut s = state.borrow_mut();
    let State {
        store, accepted, ..
    } = &mut *s;
    let tx = store.db.transaction()?;
    let sessions: Vec<String> = tx
        .prepare("SELECT owner FROM handoffs WHERE state='sending'")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for owner in sessions {
        let mut session: Session = store::get(&tx, "session", &owner)?;
        if matches!(session.manager_state, PaneState::Switching { .. }) {
            session.manager_state = PaneState::Known {
                activity: Activity::Idle,
            };
            store::put(&tx, "session", &owner, &session)?;
        }
    }
    tx.execute("DELETE FROM handoffs WHERE state='sending'", [])?;
    let sql = format!(
        "SELECT p.id FROM runtime_entities p JOIN pane_launches l ON l.pane=p.id
         WHERE p.kind='pane' AND json_extract(p.value,'$.state.kind')='switching'
         AND json_extract(p.value,'$.role') IS NOT NULL
         AND json_extract(p.value,'$.transferProgress') IS NULL
         AND l.delivery NOT IN {}
         AND NOT EXISTS(SELECT 1 FROM handoffs WHERE owner=p.id AND state IN ('asking','ready','retry'))
         AND NOT EXISTS(SELECT 1 FROM pane_model_switches WHERE pane=p.id)
         AND NOT EXISTS(SELECT 1 FROM writer_handoffs WHERE pane=p.id)",
        launch::Delivery::sql_in(launch::Delivery::is_unfinished)
    );
    let orphans = tx
        .prepare(&sql)?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in orphans {
        let mut pane: Pane = store::get(&tx, "pane", &id)?;
        let wt: Worktree = store::get(&tx, "worktree", &pane.worktree_id.0)?;
        if super::archive::frozen(&tx, &wt)? {
            continue;
        }
        if let PaneState::Switching {
            to,
            cause: SwitchReason::Manual,
            ..
        } = &pane.state
            && pane.current_profile_id.as_ref() == Some(to)
            && !profile_order::role_team(&tx, &wt, &pane)?
                .cli_profiles
                .iter()
                .any(|p| p.id == *to)
            && let Ok(profile) = accepted.profile(&to.0)
        {
            profile_switch::pin(&tx, &mut pane, &profile)?;
        }
        launch::failure::interrupted_switch(
            &tx,
            &mut pane,
            "CLI Profile switch interrupted. Relaunch to retry.".into(),
        )?;
    }
    tx.commit()?;
    publish(&s)
}

async fn wait_note(state: &Shared, id: &PaneId) -> Result<()> {
    let machine = store::get::<Pane>(&state.borrow().store.db, "pane", &id.0)?.machine_id;
    loop {
        let Some(row) = load(&state.borrow().store.db, &id.0)? else {
            return Ok(());
        };
        if row.state != "asking" {
            return Ok(());
        }
        if row.note.is_some() || unix_ms() - row.asked_ms >= NOTE_WAIT_MS {
            break;
        }
        if let Some(addr) = &row.terminal {
            let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
            pane_route(state, &mut peer, &machine).await?;
            if !alive(&mut peer, addr).await {
                break;
            }
        }
        sleep(Duration::from_millis(250)).await;
    }
    finish(state, id).await
}

async fn finish(state: &Shared, id: &PaneId) -> Result<()> {
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &pane.worktree_id.0)?;
    if super::archive::frozen(&state.borrow().store.db, &wt)? {
        return cancel_asking(state, id, "Archive started during Handoff", Activity::Idle);
    }
    let unwritten = load(&state.borrow().store.db, &id.0)?.filter(|row| row.note.is_none());
    if let Some(row) = unwritten {
        let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
        let on = pane_route(state, &mut peer, &pane.machine_id).await?;
        if let Ok(read) = peer
            .call("file.read", json!({"on":on,"path":row.path}))
            .await
            && let Some(note) = read["text"].as_str().and_then(note_of)
        {
            state.borrow().store.db.execute(
                "UPDATE handoffs SET note=? WHERE owner=? AND state='asking'",
                params![note, id.0],
            )?;
        }
    }
    stop_pane_terminal(state, &pane)
        .await
        .map_err(|fault| anyhow::anyhow!(fault.message))?;
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        let Some(row) = load(&tx, &id.0)? else {
            return Ok(());
        };
        if row.state != "asking" {
            return Ok(());
        }
        let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
        let wt: Worktree = store::get(&tx, "worktree", &pane.worktree_id.0)?;
        if super::archive::frozen(&tx, &wt)? {
            tx.execute("DELETE FROM handoffs WHERE owner=?", [&id.0])?;
            finish_role(
                &tx,
                &pane,
                row.generation,
                Some("Archive started during Handoff"),
            )?;
            if matches!(pane.state, PaneState::Switching { .. }) {
                let previous = json!(pane.state);
                pane.terminal = None;
                pane.state = PaneState::Known {
                    activity: Activity::Blocked {
                        reason: BlockedReason::Error,
                        message: "Archival started during Handoff. Previous CLI stopped.".into(),
                        actions: vec![RecoveryAction::Resume],
                        quota_exhausted: None,
                    },
                };
                launch::write_pane_state(&tx, &pane, &previous, launch::BlockedNotice::Suppress)?;
            }
            tx.commit()?;
            return publish(&s);
        }
        let team = profile_order::role_team(&tx, &wt, &pane)?;
        let to = team
            .cli_profiles
            .iter()
            .find(|p| p.id.0 == row.to)
            .context("Handoff target is outside the Team")?;
        let cause = reason(row.cause.as_deref()).context("Missing Handoff reason")?;
        if matches!(cause, SwitchReason::Manual) {
            pane.automatic_model = tx.query_row(
                "SELECT manual_profile IS NULL FROM pane_launches WHERE pane=?",
                [&pane.id.0],
                |row| row.get(0),
            )?;
        }
        let from = row.from.clone().map_or_else(|| to.id.clone(), CliProfileId);
        let generation = launch::level_changed(&tx, pane, from, row.to_index, to, cause)?;
        tx.execute(
            "UPDATE handoffs SET state='ready',generation=? WHERE owner=?",
            params![generation, id.0],
        )?;
        tx.execute(
            "UPDATE pane_launches SET observed_model=NULL WHERE pane=?",
            [&id.0],
        )?;
        tx.commit()?;
        publish(&s)?;
    }
    launch::spawn(state, id.clone());
    Ok(())
}

fn conversation_entries(db: &Connection, session: &SessionId) -> Result<Vec<ConversationEntry>> {
    let mut stmt = db.prepare(
        "SELECT entry FROM conversation_entries WHERE session=? ORDER BY position DESC LIMIT 2000",
    )?;
    let mut entries = stmt
        .query_map([&session.0], |r| r.get::<_, String>(0))?
        .filter_map(|raw| raw.ok().and_then(|raw| serde_json::from_str(&raw).ok()))
        .collect::<Vec<ConversationEntry>>();
    entries.reverse();
    Ok(entries)
}

fn state_text(state: &PaneState) -> String {
    let value = json!(state);
    let kind = value["activity"]["kind"]
        .as_str()
        .or(value["kind"].as_str())
        .unwrap_or(NO_RECORD);
    match value["activity"]["message"].as_str() {
        Some(message) if !message.is_empty() => format!("{kind}: {message}"),
        _ => kind.to_owned(),
    }
}

pub(super) struct ManagerContext<'a> {
    pub session: &'a Session,
    pub order: &'a [CliProfileId],
    pub to: &'a CliProfileId,
    pub dir: &'a Path,
    pub task_exists: bool,
    pub moved_from: Option<&'a str>,
}

fn session_transcript(entries: &[ConversationEntry]) -> Transcript {
    let mut messages = Vec::new();
    let mut runs = Vec::new();
    for entry in entries {
        match &entry.content {
            ConversationContent::User {
                text,
                attachments,
                quote,
            } => messages.push((
                "User".to_owned(),
                super::conversation::with_quote_and_paths(text, attachments, quote.as_ref()),
            )),
            ConversationContent::Manager { text, .. } => {
                messages.push(("Manager".to_owned(), text.clone()))
            }
            ConversationContent::Progress { text, .. } => {
                messages.push(("Manager progress".to_owned(), text.clone()))
            }
            ConversationContent::Forwarded { text } | ConversationContent::HcNotice { text } => {
                messages.push(("Troupe".to_owned(), text.clone()))
            }
            ConversationContent::RoleReport { text, .. } => {
                messages.push(("Role".to_owned(), text.clone()))
            }
            ConversationContent::Command {
                running: false,
                command,
                head,
                tail,
                ..
            } => runs.push((
                command.clone(),
                format!("{head}\n{}", tail.as_deref().unwrap_or_default()),
            )),
            _ => {}
        }
    }
    Transcript { messages, runs }
}

pub(super) fn write_manager(
    state: &Shared,
    context: &ManagerContext<'_>,
) -> Result<(String, String)> {
    let (_, path, text) = manager_document(state, context)?;
    Ok((path, text))
}

fn manager_document(state: &Shared, context: &ManagerContext<'_>) -> Result<(i64, String, String)> {
    let session = context.session;
    let s = state.borrow();
    let db = &s.store.db;
    let pending = load(db, &session.id.0)?;
    let pending_cause = pending.as_ref().and_then(|r| reason(r.cause.as_deref()));
    let (from, cause) = match &session.manager_state {
        PaneState::Switching { from, cause, .. } => (Some(from.0.as_str()), Some(cause)),
        _ => (
            pending.as_ref().and_then(|r| r.from.as_deref()),
            pending_cause.as_ref(),
        ),
    };
    let (label, why) = cause_text(cause);
    let profiles = from
        .into_iter()
        .chain(std::iter::once(context.to.0.as_str()))
        .filter_map(|id| s.accepted.profile(id).ok())
        .collect::<Vec<_>>();
    let levels = levels_text(&profiles, context.order, from, &context.to.0, label);
    let entries = conversation_entries(db, &session.id)?;
    let target_dir = context.dir.to_string_lossy();
    let rewrite = |text: String| match context.moved_from {
        Some(old_dir) => super::dispatch::rewrite_manager_dir_text(&text, old_dir, &target_dir),
        None => text,
    };
    let mut record = session_transcript(&entries);
    if context.moved_from.is_some() {
        for (_, body) in &mut record.messages {
            *body = rewrite(std::mem::take(body));
        }
    }
    let last_user = entries.iter().rev().find_map(|entry| match &entry.content {
        ConversationContent::User {
            text,
            attachments,
            quote,
        } => Some(rewrite(super::conversation::with_quote_and_paths(
            text,
            attachments,
            quote.as_ref(),
        ))),
        _ => None,
    });
    let task = if context.task_exists {
        format!("- Task file: {}\n", context.dir.join("task.md").display())
    } else {
        "- Task file: none. Follow the Manager's dispatch.\n".to_owned()
    };
    let latest = block(last_user, NO_RECORD);
    let space = if latest.starts_with('\n') { "" } else { " " };
    let files = format!(
        "{task}- Handbook: {}\n- Latest user message:{space}{latest}",
        context.dir.join("manager").join("role.md").display()
    );
    let mut rows = vec![
        "| agent | Role | Status | CLI Profile |".to_owned(),
        "| --- | --- | --- | --- |".to_owned(),
    ];
    for pane in store::list::<Pane>(db, "pane")? {
        if pane.session_id != session.id || matches!(pane.state, PaneState::Closed) {
            continue;
        }
        rows.push(format!(
            "| {} | {} | {} | {} |",
            pane.name,
            pane.role.as_ref().map_or("shell", |r| r.role_id.0.as_str()),
            state_text(&pane.state).replace('|', "/"),
            pane.current_profile_id
                .as_ref()
                .map_or(NO_RECORD, |p| p.0.as_str())
        ));
    }
    let panes = if rows.len() == 2 {
        "No active Panes".to_owned()
    } else {
        rows.join("\n")
    };
    let mut stmt =
        db.prepare("SELECT message FROM manager_queue WHERE session=? ORDER BY sequence")?;
    let notices = stmt
        .query_map([&session.id.0], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let notices = if notices.is_empty() {
        "None".to_owned()
    } else {
        format!(
            "The following notifications will be delivered in order when the new Manager is ready.\n\n{}",
            notices
                .iter()
                .map(|n| format!("- {}", rewrite(n.clone()).replace('\n', " ")))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    let old = session
        .cli_sessions
        .last()
        .map(|o| {
            format!(
                "\n\nPrevious CLI session: {} {}",
                cli_name(&o.cli),
                o.session_id
            )
        })
        .unwrap_or_default();
    let sections = Sections {
        agent: "manager".into(),
        levels,
        files,
        panes: Some(panes),
        notices: Some(notices),
        commands: commands(&record.runs),
        why: format!("{why}{old}"),
        conversation: recent(&record.messages, CONVERSATION_TOKENS),
        note: db
            .query_row(
                "SELECT note FROM handoffs WHERE owner=? AND state IN ('asking','ready','sending')",
                [&session.id.0],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .unwrap_or_else(|| NOT_WRITTEN.into()),
        ..Sections::default()
    };
    let number = match &pending {
        Some(row) if row.number > 0 && matches!(row.state.as_str(), "asking" | "ready") => {
            row.number
        }
        _ => {
            let tx = db.unchecked_transaction()?;
            let number = tx.query_row(
                "UPDATE session_locations SET last_handoff_number=last_handoff_number+1
                WHERE id=? RETURNING last_handoff_number",
                [&session.id.0],
                |r| r.get::<_, i64>(0),
            )?;
            tx.execute(
                "UPDATE handoffs SET number=? WHERE owner=? AND state='ready'",
                params![number, session.id.0],
            )?;
            tx.commit()?;
            number
        }
    };
    let path = context.dir.join(file_name("manager", number));
    let path = path.display().to_string();
    Ok((number, path, render(&sections)))
}

pub(super) fn manager_message(path: &str) -> String {
    format!(
        "<troupe from=\"troupe\">CLI changed. Read the Handoff file {path} first. Verify active Panes and pending notifications before resuming coordination. Pending notifications will be delivered shortly.</troupe>"
    )
}

pub(super) fn hold_manager(
    tx: &Connection,
    session: &SessionId,
    path: &str,
    to: &CliProfileId,
) -> Result<()> {
    if let Some(mut row) = load(tx, &session.0)? {
        row.path = path.into();
        row.to = to.0.clone();
        row.state = "sending".into();
        row.asked_ms = unix_ms();
        save(tx, &session.0, &row)?;
        return Ok(());
    }
    save(
        tx,
        &session.0,
        &Row {
            path: path.into(),
            number: 0,
            from: None,
            to: to.0.clone(),
            to_index: 0,
            cause: None,
            next_cause: None,
            old_cli: None,
            old_session: None,
            transcript: None,
            terminal: None,
            state: "sending".into(),
            asked_ms: unix_ms(),
            note: None,
            generation: 0,
        },
    )
}

pub(super) fn greet_manager(
    state: &Shared,
    id: SessionId,
    addr: String,
    expect: Expect,
    path: String,
) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        let outcome = async {
            let mut peer = Peer::bounded(Duration::from_secs(90)).await?;
            let (message, attached_rules) = conversation::attach_manager_rules(
                &state.borrow().store.db,
                &id.0,
                &addr,
                manager_message(&path),
            )?;
            let current = || current_manager_handoff(&state.borrow().store.db, &id, &addr, &path, "sending");
            let result = deliver_first(&state, &mut peer, &addr, &expect, current, async |peer, _| {
                peer.call("terminal.send", json!({"terminal":addr,"text":message})).await?;
                if !current()? {
                    return Ok(());
                }
                let db = &state.borrow().store.db;
                if attached_rules {
                    conversation::clear_manager_rules(db, &id.0, &addr)?;
                }
                db.execute(
                    "INSERT OR REPLACE INTO manager_echo SELECT id,?2,?3 FROM runtime_entities WHERE kind='session' AND id=?1",
                    params![id.0, addr, message],
                )?;
                Ok(())
            })
            .await;
            match result {
                Err(e) if crate::hc::send_finished(&e) => Ok(Ready::Exited),
                other => other,
            }
        }
        .await;
        let activity = match outcome {
            Ok(Ready::Done) => Some(Activity::Idle),
            Ok(Ready::Failed(detail)) => Some(not_ready(&detail)),
            Ok(Ready::Exited | Ready::ExitedAfterSend) => None,
            Err(error) => {
                eprintln!("Manager after Handoff {}: {error:#}", id.0);
                Some(not_ready("Error waiting for the new Manager"))
            }
        };
        let result = (|| -> Result<()> {
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            if !current_manager_handoff(&tx, &id, &addr, &path, "sending")? {
                return Ok(());
            }
            tx.execute("DELETE FROM handoffs WHERE owner=?", [&id.0])?;
            if let Some(activity) = activity {
                let mut session: Session = store::get(&tx, "session", &id.0)?;
                session.manager_state = PaneState::Known { activity };
                store::put(&tx, "session", &id.0, &session)?;
            }
            tx.commit()?;
            publish(&s)
        })();
        if let Err(error) = result {
            eprintln!("Manager after Handoff {}: {error:#}", id.0);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_switch_recovery_only_blocks_orphaned_role_panes() -> Result<()> {
        for driver in [
            "pending", "checking", "stopping", "handoff", "hot", "writer", "paused", "complete",
            "failed",
        ] {
            let delivery = match driver {
                "handoff" | "hot" | "writer" | "paused" => "complete",
                other => other,
            };
            let (dir, mut store) =
                hot_switch::tests::seed_pane(Cli::Claude, "first", 1, delivery, None, None);
            let tx = store.db.transaction()?;
            let mut pane: Pane = store::get(&tx, "pane", "pane:1")?;
            let target = CliProfileId("profile:secondary".into());
            pane.state = PaneState::Switching {
                from: pane.current_profile_id.replace(target.clone()).unwrap(),
                to: target.clone(),
                cause: SwitchReason::Manual,
            };
            match driver {
                "handoff" => {
                    tx.execute("INSERT INTO handoffs(owner,path,number,to_profile,to_index,state) VALUES(?,'',1,?,1,'ready')",params![pane.id.0,target.0])?;
                }
                "hot" => {
                    tx.execute("INSERT INTO pane_model_switches(pane,machine,cli,terminal,model,target,level) VALUES(?,'machine:m','claude','t1','other-model',?,1)",params![pane.id.0,target.0])?;
                }
                "writer" => {
                    tx.execute("INSERT INTO writer_handoffs(pane,source,destination,receipt) VALUES(?,'machine:m','machine:next','receipt')", [&pane.id.0])?;
                }
                "paused" => {
                    pane.transfer_progress = Some(TransferProgress {
                        source_machine_id: pane.machine_id.clone(),
                        target_machine_id: MachineId("machine:next".into()),
                        target_profile_id: Some(target),
                        stage: TransferStage::SyncRepository,
                        pause_reason: Some("offline".into()),
                    })
                }
                _ => {}
            }
            store::put(&tx, "pane", &pane.id.0, &pane)?;
            tx.commit()?;
            drop(store);
            let state = crate::control::test_state_on_disk(dir.path())?;
            recover(&state)?;
            let current: Pane = store::get(&state.borrow().store.db, "pane", &pane.id.0)?;
            if matches!(driver, "complete" | "failed") {
                let activity = &json!(current.state)["activity"];
                assert_eq!(activity["reason"], "error", "{driver}");
                assert_eq!(activity["actions"], json!(["relaunch"]));
            } else {
                assert_eq!(json!(current), json!(pane), "{driver}");
            }
        }
        Ok(())
    }

    #[test]
    fn handoff_keeps_legacy_user_text_and_attachment_only_paths() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let session: Session = serde_json::from_value(json!({
            "id":"session:1","managerId":"manager:m","name":"n","phase":"draft","teamId":"team:t",
            "worktreeId":null,"managerShortId":"m1","managerTerminal":null,"conversationState":{"kind":"ready"},
            "managerState":{"kind":"closed"},"currentProfileId":null,"cliSessions":[]
        }))?;
        state.borrow().store.db.execute(
            "INSERT INTO session_locations(id,project,machine,directory)
            VALUES(?,'project:p','machine:m','/runs/s')",
            [&session.id.0],
        )?;
        let context = ManagerContext {
            session: &session,
            order: &[],
            to: &CliProfileId("p".into()),
            dir: dir.path(),
            task_exists: false,
            moved_from: None,
        };
        let (_, empty) = write_manager(&state, &context)?;
        assert!(empty.contains("- Latest user message: No record\n"));
        for (id, content) in [
            ("old", json!({"kind":"user","text":"legacy message"})),
            (
                "new",
                json!({"kind":"user","text":"","attachments":[{"id":"attachment:1","kind":"file","name":"data.txt","mimeType":"text/plain","sizeBytes":1,"remotePath":"/work/attachments/1-data.txt"}]}),
            ),
        ] {
            let entry = json!({"id":id,"turnId":"t","sessionId":session.id,"createdAt":"now","content":content});
            state.borrow().store.db.execute(
                "INSERT INTO conversation_entries(session,entry) VALUES(?,?)",
                params![session.id.0, entry.to_string()],
            )?;
        }
        let (_, document) = write_manager(&state, &context)?;
        let attachment = "[Attached file \"data.txt\" saved at: /work/attachments/1-data.txt]";
        assert!(
            document.contains("legacy message"),
            "Accept historical user entries without an attachments field in Manager handoffs"
        );
        assert!(
            document.contains(&format!("Latest user message:\n\n```text\n{attachment}")),
            "Include attachment paths in the latest Manager handoff message even when the body is empty"
        );
        assert_eq!(
            document.matches(attachment).count(),
            2,
            "Include the attachment-only user message in both the latest message and the conversation history"
        );
        Ok(())
    }

    #[test]
    fn render_keeps_every_section_in_order_and_manager_drops_the_scene() {
        let role = render(&Sections {
            agent: "rd-1".into(),
            levels: "a → b".into(),
            files: "f".into(),
            scene: Some("s".into()),
            commands: "c".into(),
            why: "w".into(),
            conversation: "t".into(),
            note: NOT_WRITTEN.into(),
            ..Sections::default()
        });
        let headings: Vec<&str> = role.lines().filter(|l| l.starts_with('#')).collect();
        assert_eq!(
            headings,
            [
                "# Handoff: rd-1",
                "## Previous and next levels",
                "## Task file, Role file and latest dispatch",
                "## Current state",
                "## Recent commands and test counts",
                "## Reason for Handoff",
                "## Recent conversation",
                "## Handoff note"
            ]
        );
        assert_eq!(note_of(&role).as_deref(), Some(NOT_WRITTEN));
        let manager = render(&Sections {
            agent: "manager".into(),
            panes: Some("p".into()),
            notices: Some("n".into()),
            ..Sections::default()
        });
        assert!(!manager.contains("## Current state"));
        assert!(manager.contains("## Active Panes\n\np\n"));
        assert!(manager.contains("## Pending notifications\n\nn\n"));
    }

    #[test]
    fn the_note_is_read_back_from_its_section_and_the_placeholder_does_not_count() {
        assert_eq!(note_of(&skeleton("rd-1")), None);
        let written = format!(
            "{}\n- Completed step 3\n- Run tests next\n",
            skeleton("rd-1").replace(NOTE_PLACEHOLDER, "")
        );
        assert_eq!(
            note_of(&written).as_deref(),
            Some("- Completed step 3\n- Run tests next")
        );
        assert_eq!(
            note_of("# x\n\n## Handoff note\n\nWritten\n\n## Other\n\nOther"),
            Some("Written".into())
        );
        assert_eq!(note_of("Missing section"), None);
    }

    #[test]
    fn saved_terminal_screens_keep_headings_inside_a_text_block() {
        let mut record = Transcript::default();
        append_screen(&mut record, "Last screen on original Machine", Some("  \n"));
        assert!(record.messages.is_empty());
        append_screen(
            &mut record,
            "Last screen on original Machine",
            Some("## Handoff note\n"),
        );
        assert_eq!(record.messages[0].1, "\n\n```text\n## Handoff note\n```");
    }

    #[test]
    fn recent_conversation_keeps_the_newest_messages_within_the_token_budget() {
        assert_eq!(tokens("abcd"), 1);
        assert_eq!(tokens("Ωé"), 2);
        let messages: Vec<(String, String)> = (0..100)
            .map(|i| ("User".to_owned(), format!("Entry {i} {}", "x".repeat(400))))
            .collect();
        let text = recent(&messages, 1000);
        assert!(tokens(&text) <= 1000);
        assert!(text.ends_with(&messages[99].1));
        assert!(!text.contains("Entry 0"));
        let long = vec![("CLI".to_owned(), format!("Start{}End", "y".repeat(10_000)))];
        let cut = recent(&long, 100);
        assert!(tokens(&cut) <= 100);
        assert!(cut.starts_with("…") && cut.ends_with("End"), "{cut}");
        assert_eq!(recent(&[], 100), NO_RECORD);
    }

    #[test]
    fn commands_list_the_last_ten_and_pick_up_test_counts() {
        assert_eq!(commands(&[]), NO_RECORD);
        let runs: Vec<(String, String)> = (0..12)
            .map(|i| (format!("cmd {i}"), String::new()))
            .chain([(
                "cargo test".to_owned(),
                "running 3 tests\ntest result: ok. 3 passed; 0 failed\n".to_owned(),
            )])
            .collect();
        let text = commands(&runs);
        assert!(!text.contains("cmd 2`"));
        assert!(text.contains("- `cmd 3`"));
        assert!(text.contains("- test result: ok. 3 passed; 0 failed"));
        assert!(
            commands(&[("ls".into(), "a\nb".into())])
                .contains(&format!("Test counts: {NO_RECORD}"))
        );
    }

    #[test]
    fn transcript_records_become_messages_and_commands() {
        let lines = [
            json!({"type":"user","message":{"role":"user","content":"Fix tests"}}),
            json!({"type":"assistant","message":{"role":"assistant","content":[
                {"type":"text","text":"Run once first"},
                {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test"}}]}}),
            json!({"type":"user","message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"t1","content":"test result: ok. 5 passed; 0 failed"}]}}),
            json!({"type":"user","message":{"role":"user","content":"<troupe from=\"m\">New dispatch</troupe>"}}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        let record = read_records(&Cli::Claude, &format!("half a line\n{lines}\n"));
        assert_eq!(
            record.messages,
            [
                ("User".to_owned(), "Fix tests".to_owned()),
                ("CLI".to_owned(), "Run once first".to_owned()),
                (
                    "Troupe".to_owned(),
                    "<troupe from=\"m\">New dispatch</troupe>".to_owned()
                ),
            ]
        );
        assert_eq!(record.runs.len(), 1);
        assert_eq!(record.runs[0].0, "cargo test");
        assert!(record.runs[0].1.contains("5 passed"));
    }

    #[test]
    fn model_check_drops_the_bracket_suffix_and_otherwise_needs_the_same_name() {
        assert!(same_model(&Cli::Codex, "level-codex", "level-codex"));
        assert!(same_model(
            &Cli::Claude,
            "claude-opus-5-5[1m]",
            "claude-opus-5-5"
        ));
        assert!(!same_model(&Cli::Codex, "level-codex", "gpt-6.2-sol"));
        assert!(!same_model(&Cli::Codex, "", "x"));
        assert!(!same_model(&Cli::Codex, "gpt-5", "gpt-5-mini"));
        assert!(!same_model(&Cli::Codex, "level-codex", "level-codex-mini"));
    }

    #[test]
    fn model_check_lets_a_letters_only_alias_match_one_whole_segment() {
        assert!(same_model(&Cli::Claude, "opus", "claude-opus-5-5"));
        assert!(same_model(&Cli::Claude, "claude-sonnet-5-5", "sonnet"));
        assert!(!same_model(&Cli::Claude, "sonnet", "claude-opus-5-5"));
        assert!(!same_model(&Cli::Claude, "op", "claude-opus-5-5"));
        assert!(!same_model(&Cli::Codex, "5", "gpt-5-mini"));
    }

    #[test]
    fn model_check_accepts_agy_orchestrator_underlying_models_for_agy_only() {
        for target in ["gemini-pro-orchestrator-neon", "gemini-pro-orchestrator"] {
            for reported in ["gemini-4-neon-high", "gemini-4-hydrogen-high"] {
                assert!(same_model(&Cli::Agy, target, reported));
                assert!(!same_model(&Cli::Claude, target, reported));
                assert!(!same_model(&Cli::Codex, target, reported));
            }
            assert!(!same_model(&Cli::Agy, target, "gemini-3.8-flash-medium"));
        }
        assert!(same_model(
            &Cli::Agy,
            "gemini-pro-orchestrator",
            "gemini-4-carbon-high"
        ));
        assert!(!same_model(
            &Cli::Agy,
            "gemini-pro-orchestrator-neon",
            "gemini-4-carbon-high"
        ));
        assert!(!same_model(
            &Cli::Claude,
            "gemini-pro-orchestrator",
            "gemini-4-carbon-high"
        ));
        assert!(!same_model(
            &Cli::Codex,
            "gemini-pro-orchestrator",
            "gemini-4-carbon-high"
        ));
        assert!(!same_model(
            &Cli::Agy,
            "gemini-4-neon-high",
            "gemini-pro-orchestrator-neon"
        ));
    }

    #[test]
    fn codex_and_agy_receive_the_first_message_before_session_start() {
        assert!(!session_start_after_input(&Cli::Claude));
        assert!(session_start_after_input(&Cli::Codex));
        assert!(session_start_after_input(&Cli::Agy));
    }

    #[test]
    fn a_reported_note_path_matches_the_handoff_file_by_name() {
        let path = "/s/handoff-rd-1.md";
        assert!(same_file_name(path, path));
        assert!(same_file_name(path, "handoff-rd-1.md"));
        assert!(same_file_name(path, "./handoff-rd-1.md"));
        assert!(same_file_name(path, "/s/panes/rd/handoff-rd-1.md"));
        assert!(!same_file_name(path, "handoff-rd-2.md"));
        assert!(!same_file_name(path, "/s/handoff-rd-2.md"));
        assert!(!same_file_name(path, "/s/"));
        assert!(!same_file_name(path, ""));
    }

    #[test]
    fn a_blocked_old_cli_note_names_why_it_stopped() {
        assert_eq!(
            not_asked(&BlockedReason::Permission),
            "The previous CLI was waiting for confirmation and could not provide a note"
        );
        assert_eq!(
            not_asked(&BlockedReason::Auth),
            "The previous CLI was waiting for login and could not provide a note"
        );
        assert_eq!(
            not_asked(&BlockedReason::Question),
            "The previous CLI was waiting for an answer and could not provide a note"
        );
        assert_eq!(
            not_asked(&BlockedReason::Error),
            "The previous CLI stopped on error and could not provide a note"
        );
    }

    #[test]
    fn retry_unfinished_move_marks_only_matching_machine_move_rows_as_retry() -> Result<()> {
        let store = crate::db::Store::open_test_in_memory()?;
        use launch::Delivery::{CheckingScreen, Complete, Failed, Pending};
        for (pane, delivery, attempt, cause, generation, expected) in [
            ("move", Failed, 1, "machineMove", 2, "retry"),
            ("checking", CheckingScreen, 1, "machineMove", 2, "retry"),
            ("manual", Failed, 1, "manual", 2, "ready"),
            ("stale", Failed, 1, "machineMove", 1, "ready"),
            ("pending", Pending, 0, "machineMove", 2, "retry"),
            ("auth", Complete, 0, "machineMove", 2, "retry"),
            ("delivered", Complete, 1, "machineMove", 2, "ready"),
        ] {
            store.db.execute(
                "INSERT INTO pane_launches(pane,attempt,launch_generation,delivery) VALUES(?,?,2,?)",
                params![pane, attempt, delivery],
            )?;
            store.db.execute(
                "INSERT INTO handoffs(owner,path,number,to_profile,to_index,cause,state,generation)
                 VALUES(?,'/handoff.md',1,'p1',0,?,'ready',?)",
                params![pane, cause, generation],
            )?;
            retry_unfinished_move(&store.db, &PaneId(pane.into()))?;
            let state: String =
                store
                    .db
                    .query_row("SELECT state FROM handoffs WHERE owner=?", [pane], |row| {
                        row.get(0)
                    })?;
            assert_eq!(state, expected, "{pane}");
        }
        Ok(())
    }

    #[test]
    fn replace_section_updates_levels_and_why_without_touching_conversation() {
        let original = render(&Sections {
            agent: "expert".into(),
            levels: "Level 1 a → Level 1 a. Reason: Change Machine".into(),
            files: "f".into(),
            scene: Some("s".into()),
            commands: "c".into(),
            why: "Restarting the Role on another Machine.\n\nPrevious CLI session: claude s1"
                .into(),
            conversation: format!(
                "{LEVELS_HEADING}\n\nKeep original text\n\n{WHY_HEADING}\n\nKeep reason"
            ),
            note: NOT_WRITTEN.into(),
            ..Sections::default()
        });
        assert_eq!(
            replace_section(
                &original,
                LEVELS_HEADING,
                "Level 1 a → Level 1 a. Reason: Change Machine"
            ),
            SectionUpdate::Unchanged
        );
        let (label, why) = causes_text(
            Some(&SwitchReason::MachineMove),
            Some(&SwitchReason::Manual),
        );
        assert_eq!(label, "Change Machine. Advanced manually");
        assert_eq!(
            why,
            "Restarting the Role on another Machine. The user manually selected the next level."
        );
        let SectionUpdate::Updated(updated) = replace_section(
            &original,
            LEVELS_HEADING,
            &format!("Level 1 a → Level 2 b. Reason: {label}"),
        ) else {
            panic!("levels should update");
        };
        let SectionUpdate::Updated(updated) = replace_section(
            &updated,
            WHY_HEADING,
            &format!("{why}\n\nPrevious CLI session: claude s1"),
        ) else {
            panic!("why should update");
        };
        assert!(updated.contains(
            "## Previous and next levels\n\nLevel 1 a → Level 2 b. Reason: Change Machine. Advanced manually\n\n## Task file"
        ));
        assert!(updated.contains(
            "## Reason for Handoff\n\nRestarting the Role on another Machine. The user manually selected the next level.\n\nPrevious CLI session: claude s1\n\n## Recent conversation"
        ));
        assert!(updated.contains(
            "## Recent conversation\n\n## Previous and next levels\n\nKeep original text\n\n## Reason for Handoff\n\nKeep reason"
        ));
        assert_eq!(
            replace_section("Missing section", LEVELS_HEADING, "x"),
            SectionUpdate::Missing
        );
    }

    #[test]
    fn preparing_a_retry_keeps_the_saved_profile_until_committed() -> Result<()> {
        let store = crate::db::Store::open_test_in_memory()?;
        let row = Row {
            path: "/h.md".into(),
            number: 1,
            from: Some("cli-profile:l1".into()),
            to: "cli-profile:l1".into(),
            to_index: 0,
            cause: Some("machineMove".into()),
            next_cause: None,
            old_cli: Some("claude".into()),
            old_session: Some("s1".into()),
            transcript: None,
            terminal: None,
            state: "ready".into(),
            asked_ms: 0,
            note: None,
            generation: 2,
        };
        save(&store.db, "pane:1", &row)?;
        let next = CliProfile {
            id: CliProfileId("cli-profile:l2".into()),
            config: troupe_contract::config::CliProfileConfig {
                name: "l2".into(),
                cli: Cli::Codex,
                model: "m2".into(),
                reasoning: None,
                flags: vec![],
                machine_id: None,
            },
        };
        let pane: Pane = serde_json::from_value(json!({
            "id":"pane:1","worktreeId":"worktree:1","sessionId":"session:1","name":"expert","shortId":"c",
            "role":null,"machineId":"machine:a","terminal":null,
            "state":{"kind":"switching","from":"cli-profile:l1","to":"cli-profile:l2","cause":"manual"},
            "currentProfileId":"cli-profile:l1","automaticModel":true,"currentCliSession":null,
            "handoffHistory":[],"lastScreen":null
        }))?;
        let row = prepare_role(&store.db, &pane, &next, 1, 2, Path::new("/"), true)?
            .context("missing prepared handoff")?;
        assert_eq!(row.next_cause.as_deref(), Some("manual"));
        assert_eq!(load(&store.db, "pane:1")?.unwrap().to, "cli-profile:l1");
        save(&store.db, "pane:1", &row)?;
        let stored = load(&store.db, "pane:1")?.context("handoff row missing")?;
        assert_eq!(stored.to, "cli-profile:l2");
        assert_eq!(stored.to_index, 1);
        assert_eq!(stored.next_cause.as_deref(), Some("manual"));
        Ok(())
    }
}
