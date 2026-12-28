use super::delivery::ledger;
use super::*;
pub(super) use crate::archive::COPY_LIMIT;
use crate::prepare::Plan;
use rusqlite::OptionalExtension;
use std::collections::{HashMap, HashSet};
use troupe_contract::board::{
    BoardArchiveSummary, BoardEventKind, BoardFact, BoardMilestone, BoardRoleFinalState,
    BoardRoleState,
};

#[path = "archive_debt.rs"]
mod debt;

const WAIT_SECS: u64 = 120;
pub(super) const COPY_CHUNK: usize = 1024 * 1024;
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
const CHECK_PRS_NOTICE: &str = "The user requested archival. Verify that all delivery PRs are merged or closed, then run trp archive.";
const NO_HOSTING: &str = "No hosting credentials for this Project. The Manager was asked to check PRs and run trp archive.";

pub(super) enum Initiator {
    User,
    Manager,
}

pub(super) fn underway(progress: &ArchiveProgress) -> bool {
    match progress {
        ArchiveProgress::NotStarted => false,
        ArchiveProgress::Blocked { step, .. } => !matches!(
            step,
            ArchiveStep::Preflight | ArchiveStep::CopyFiles | ArchiveStep::StopManager
        ),
        ArchiveProgress::Running { .. } | ArchiveProgress::Completed { .. } => true,
    }
}

pub(super) fn conversation_frozen(session: &Session, wt: &Worktree) -> bool {
    underway(&wt.archive_progress)
        || matches!(session.phase, SessionPhase::Abandoning)
            && matches!(wt.archive_progress, ArchiveProgress::NotStarted)
}

pub(super) fn frozen(db: &rusqlite::Connection, wt: &Worktree) -> Result<bool> {
    if matches!(wt.archive_progress, ArchiveProgress::Blocked { .. })
        && !underway(&wt.archive_progress)
    {
        let session: Session = store::get(db, "session", &wt.session_id.0)?;
        return Ok(matches!(session.phase, SessionPhase::Abandoning));
    }
    Ok(underway(&wt.archive_progress))
}

fn wait_secs() -> u64 {
    std::env::var("TROUPE_ARCHIVE_WAIT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(WAIT_SECS)
}

fn now(tx: &rusqlite::Connection) -> Result<String> {
    Ok(
        tx.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |r| {
            r.get(0)
        })?,
    )
}

struct Job {
    wt: Worktree,
    session: Session,
    plan: Plan,
    project: Project,
    manager_core: String,
    manager_dir: String,
    number: String,
}

impl Job {
    fn manager_machine(&self, state: &Shared) -> Result<MachineId> {
        let s = state.borrow();
        let db = &s.store.db;
        if let Some(machine) = &self.session.manager_machine_id
            && crate::db::machine_core(db, machine)?.as_deref() == Some(&self.manager_core)
        {
            return Ok(machine.clone());
        }
        if let Some(terminal) = &self.session.manager_terminal
            && crate::db::machine_core(db, &terminal.machine_id)?.as_deref()
                == Some(&self.manager_core)
        {
            return Ok(terminal.machine_id.clone());
        }
        if let Some(raw) = db
            .query_row(
                "SELECT manager_terminal FROM archive_jobs WHERE worktree=?",
                [&self.wt.id.0],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            && let Ok(terminal) = serde_json::from_str::<Terminal>(&raw)
            && crate::db::machine_core(db, &terminal.machine_id)?.as_deref()
                == Some(&self.manager_core)
        {
            return Ok(terminal.machine_id);
        }
        if crate::db::machine_core(db, &self.project.config.primary_machine_id)?.as_deref()
            == Some(&self.manager_core)
        {
            return Ok(self.project.config.primary_machine_id.clone());
        }
        super::machine_id_for_core(&s, &self.manager_core)
    }
}

fn load_in(
    db: &rusqlite::Connection,
    accepted: &crate::config::Catalog,
    id: &WorktreeId,
) -> Result<Job> {
    let wt: Worktree = store::get(db, "worktree", &id.0)?;
    let session: Session = store::get(db, "session", &wt.session_id.0)?;
    let raw: String = db.query_row("SELECT plan FROM preparations WHERE id=?", [&id.0], |r| {
        r.get(0)
    })?;
    let (project, manager_core, manager_dir): (String, String, String) = db.query_row(
        "SELECT project,machine,directory FROM session_locations WHERE id=?",
        [&session.id.0],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let project = accepted
        .project(&project)
        .map_err(|f| anyhow::anyhow!(f.message))
        .with_context(|| ArchiveReason("Cannot load the Project for this Session".into()))?;
    let number = session
        .id
        .0
        .strip_prefix("session:")
        .with_context(|| ArchiveReason("Invalid Session ID".into()))?
        .to_owned();
    Ok(Job {
        wt,
        session,
        plan: serde_json::from_str(&raw)?,
        project,
        manager_core,
        manager_dir,
        number,
    })
}

fn load(state: &Shared, id: &WorktreeId) -> Result<Job> {
    let s = state.borrow();
    load_in(&s.store.db, &s.accepted, id)
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct SecondaryWritePlan {
    machine_id: MachineId,
    core: String,
    repository: String,
    scope: Value,
}

fn abandoned_branches(state: &State, job: &Job) -> Result<Vec<String>> {
    if job.plan.plain_directory {
        return Ok(Vec::new());
    }
    let wt = &job.wt.id;
    let mut names = resources(state, wt, "branch")?;
    let mut checkouts = state.store.db.prepare(
        "SELECT DISTINCT branch FROM pane_machine_checkouts WHERE worktree=? AND branch IS NOT NULL ORDER BY rowid",
    )?;
    for row in checkouts.query_map([&wt.0], |r| r.get::<_, String>(0))? {
        let row = row?;
        if !names.contains(&row) {
            names.push(row);
        }
    }
    for branch in ledger::branches(&state.store.db, wt)?
        .into_iter()
        .chain(job.wt.delivery_branches.iter().map(|pr| pr.branch.clone()))
    {
        if branch != job.plan.integration
            && !names.contains(&branch)
            && !crate::prepare::invalid_branch_name(&branch)
        {
            names.push(branch);
        }
    }
    Ok(names)
}

fn primary_write_inputs(
    state: &State,
    job: &Job,
    include_plan_branches: bool,
) -> Result<(Vec<String>, Vec<String>)> {
    let mut primary_checkout_dirs = Vec::new();
    let mut primary_checkout_branches = Vec::new();
    let mut primary_stmt = state.store.db.prepare(
        "SELECT directory,branch FROM pane_machine_checkouts
         WHERE worktree=? AND machine=? AND branch IS NOT NULL
         ORDER BY rowid",
    )?;
    for row in primary_stmt.query_map(params![job.wt.id.0, job.wt.primary_machine_id.0], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (directory, branch) = row?;
        if !primary_checkout_dirs.contains(&directory) {
            primary_checkout_dirs.push(directory);
        }
        if !primary_checkout_branches.contains(&branch) {
            primary_checkout_branches.push(branch);
        }
    }
    let mut secondary_dirs = HashSet::new();
    let mut secondary_branches = HashSet::new();
    let mut secondary_stmt = state.store.db.prepare(
        "SELECT directory,branch FROM pane_machine_checkouts
         WHERE worktree=? AND machine<>? AND branch IS NOT NULL",
    )?;
    for row in secondary_stmt.query_map(params![job.wt.id.0, job.wt.primary_machine_id.0], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (directory, branch) = row?;
        if !primary_checkout_dirs.contains(&directory) {
            secondary_dirs.insert(directory);
        }
        if !primary_checkout_branches.contains(&branch) {
            secondary_branches.insert(branch);
        }
    }
    let mut worktrees: Vec<String> = resources(state, &job.wt.id, "gitWorktree")?
        .into_iter()
        .filter(|dir| !secondary_dirs.contains(dir))
        .collect();
    for dir in primary_checkout_dirs {
        if !worktrees.contains(&dir) {
            worktrees.push(dir);
        }
    }
    let mut branches = Vec::new();
    if include_plan_branches {
        for branch in job.plan.branches() {
            if !branches.contains(&branch) {
                branches.push(branch);
            }
        }
    }
    for branch in resources(state, &job.wt.id, "branch")? {
        if !secondary_branches.contains(&branch) && !branches.contains(&branch) {
            branches.push(branch);
        }
    }
    for branch in primary_checkout_branches {
        if !branches.contains(&branch) {
            branches.push(branch);
        }
    }
    Ok((worktrees, branches))
}

struct ScopeSpec<'a> {
    repository: &'a Path,
    root: &'a Path,
    integration: &'a str,
    baseline: Option<&'a str>,
    worktrees: &'a [String],
    branches: &'a [String],
    abandoning: Option<bool>,
    machine_id: &'a MachineId,
    pulls: &'a HashMap<String, &'a str>,
    heads: &'a HashMap<String, String>,
    recovered: &'a HashMap<(String, String), String>,
}

fn build_scope(spec: &ScopeSpec<'_>) -> Value {
    let mut scope = json!({
        "repository": spec.repository,
        "root": spec.root,
        "integration": spec.integration,
        "worktrees": spec.worktrees,
        "branches": spec.branches.iter().map(|b| json!({
            "name": b,
            "pullRequest": spec.pulls.get(b).copied().unwrap_or("unknown"),
            "head": spec.heads.get(b),
            "recoveredHead": spec.recovered.get(&(spec.machine_id.0.clone(), b.clone()))
        })).collect::<Vec<_>>(),
    });
    if let Some(baseline) = spec.baseline {
        scope["baseline"] = json!(baseline);
    }
    if let Some(abandoning) = spec.abandoning {
        scope["abandoning"] = json!(abandoning);
    }
    scope
}

async fn run_archive_check(
    state: &Shared,
    core: &str,
    machine_id: &MachineId,
    scope: &Value,
    description: &str,
) -> Step {
    let (mut peer, on) = connect(state, core, machine_id, Duration::from_secs(30)).await?;
    let checked: Value = serde_json::from_str(
        &on_machine(
            &mut peer,
            on.as_deref(),
            json!(["trp", "archive-check", scope.to_string()]),
            description,
        )
        .await?,
    )
    .map_err(anyhow::Error::from)?;
    let problems: Vec<String> =
        serde_json::from_value(checked["problems"].clone()).map_err(anyhow::Error::from)?;
    if !problems.is_empty() {
        return stop(problems.join("; "));
    }
    Ok(())
}

fn branched_in(db: &rusqlite::Connection, plan: &Plan, wt: &WorktreeId) -> Result<Vec<String>> {
    if plan.plain_directory {
        return Ok(Vec::new());
    }
    let mut names = plan.branches();
    let mut stmt =
        db.prepare("SELECT value FROM worktree_resources WHERE worktree=? AND kind='branch'")?;
    for row in stmt.query_map([&wt.0], |r| r.get::<_, String>(0))? {
        let row = row?;
        if !names.contains(&row) {
            names.push(row);
        }
    }
    let mut checkouts = db.prepare(
        "SELECT DISTINCT branch FROM pane_machine_checkouts WHERE worktree=? AND branch IS NOT NULL ORDER BY rowid",
    )?;
    for row in checkouts.query_map([&wt.0], |r| r.get::<_, String>(0))? {
        let row = row?;
        if !names.contains(&row) {
            names.push(row);
        }
    }
    for branch in ledger::branches(db, wt)? {
        if branch != plan.integration
            && !names.contains(&branch)
            && !crate::prepare::invalid_branch_name(&branch)
        {
            names.push(branch);
        }
    }
    Ok(names)
}

struct SecondaryWriteGroup {
    machine_id: MachineId,
    core: String,
    repository: String,
    root: String,
    worktrees: Vec<String>,
    branches: Vec<String>,
}

fn archive_identity(state: &State, machine: &MachineId) -> Result<String> {
    identity(state, machine).with_context(|| {
        ArchiveReason(format!(
            "Cannot determine the hc identity of Machine {}",
            machine.0
        ))
    })
}

fn secondary_write_groups(state: &State, job: &Job) -> Result<Vec<SecondaryWriteGroup>> {
    let db = &state.store.db;
    let mut stmt = db.prepare(
        "SELECT machine,repository,directory,branch FROM pane_machine_checkouts
         WHERE worktree=? AND branch IS NOT NULL AND machine<>?
         ORDER BY rowid",
    )?;
    let rows = stmt
        .query_map(params![job.wt.id.0, job.wt.primary_machine_id.0], |row| {
            Ok((
                MachineId(row.get(0)?),
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut groups: Vec<SecondaryWriteGroup> = Vec::new();
    for (machine_id, repository, directory, branch) in rows {
        if let Some(existing) = groups
            .iter_mut()
            .find(|group| group.machine_id == machine_id && group.repository == repository)
        {
            if !directory.is_empty() && !existing.worktrees.contains(&directory) {
                existing.worktrees.push(directory);
            }
            if !existing.branches.contains(&branch) {
                existing.branches.push(branch);
            }
            continue;
        }
        let core = archive_identity(state, &machine_id)?;
        let planned_root: Option<String> = db
            .query_row(
                "SELECT json_extract(plan,'$.root') FROM worktree_machine_plans WHERE worktree=? AND machine=?",
                params![job.wt.id.0, machine_id.0],
                |row| row.get(0),
            )
            .optional()?
            .flatten()
            .filter(|root: &String| !root.is_empty());
        let root = planned_root.unwrap_or_else(|| {
            Path::new(&directory)
                .parent()
                .map(|parent| parent.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        let mut worktrees = Vec::new();
        if !directory.is_empty() {
            worktrees.push(directory);
        }
        groups.push(SecondaryWriteGroup {
            machine_id,
            core,
            repository,
            root,
            worktrees,
            branches: vec![branch],
        });
    }
    Ok(groups)
}

fn branched(state: &State, plan: &Plan, wt: &WorktreeId) -> Result<Vec<String>> {
    branched_in(&state.store.db, plan, wt)
}

fn resources(state: &State, wt: &WorktreeId, kind: &str) -> Result<Vec<String>> {
    let mut stmt = state.store.db.prepare(
        "SELECT value FROM worktree_resources WHERE worktree=? AND kind=? ORDER BY rowid",
    )?;
    Ok(stmt
        .query_map(params![wt.0, kind], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn hosting_ready_in(accepted: &crate::config::Catalog, project: &Project) -> bool {
    accepted
        .project(&project.id.0)
        .is_ok_and(|p| matches!(p.hosting_access, Health::Ready))
}

fn hosting_ready(state: &State, project: &Project) -> bool {
    hosting_ready_in(&state.accepted, project)
}

fn set_progress(state: &Shared, id: &WorktreeId, progress: ArchiveProgress) -> Result<Worktree> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut wt: Worktree = store::get(&tx, "worktree", &id.0)?;
    wt.archive_progress = progress;
    store::put(&tx, "worktree", &id.0, &wt)?;
    tx.commit()?;
    publish(&s)?;
    Ok(wt)
}

fn notify_manager(tx: &rusqlite::Transaction, session: &SessionId, message: &str) -> Result<()> {
    store::event(
        tx,
        &Event::Notification {
            reason: NoticeReason::Blocked,
            session_id: Some(session.clone()),
            pane_id: None,
            message: message.into(),
        },
    )?;
    dispatch::enqueue(tx, &session.0, message, false)
}

const CLOSE_PRS: &str = "Ask the Manager to close the delivery PRs for this Worktree, then run trp worktree abandon --prs-closed";

fn waiting_for_manager_in(db: &rusqlite::Connection, id: &WorktreeId) -> Result<bool> {
    let raw: Option<String> = db
        .query_row(
            "SELECT awaiting_pr_close FROM archive_jobs WHERE worktree=?",
            [&id.0],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(raw
        .map(|r| serde_json::from_str::<Value>(&r))
        .transpose()?
        .and_then(|v| v.as_i64())
        == Some(1))
}

pub(super) fn waiting_for_manager(state: &Shared, id: &WorktreeId) -> Result<bool> {
    waiting_for_manager_in(&state.borrow().store.db, id)
}

fn confirmed_holders(
    progress: &ArchiveProgress,
    requested: &[ArchiveStopHolder],
) -> Result<Vec<ArchiveStopHolder>, Fault> {
    if requested.is_empty() {
        return Ok(Vec::new());
    }
    let ArchiveProgress::Blocked {
        step: ArchiveStep::CheckDirectories,
        holders,
        ..
    } = progress
    else {
        return Err(Fault::invalid(
            "Confirm termination only when processes block archival".into(),
        ));
    };
    let mut remaining: HashSet<_> = requested
        .iter()
        .map(|target| {
            (
                target.machine_id.0.as_str(),
                target.pid,
                target.started.as_str(),
            )
        })
        .collect();
    let mut confirmed = Vec::new();
    for holder in holders {
        if let Some(started) = holder.started.as_deref()
            && !started.trim().is_empty()
            && holder.pid > 0
            && remaining.remove(&(holder.machine_id.0.as_str(), holder.pid, started))
        {
            confirmed.push(ArchiveStopHolder {
                machine_id: holder.machine_id.clone(),
                pid: holder.pid,
                started: started.to_owned(),
            });
        }
    }
    if !remaining.is_empty() {
        return Err(Fault::invalid(
            "Process missing from current blocker list. Refresh and confirm again.".into(),
        ));
    }
    Ok(confirmed)
}

async fn abandon_with_probe<F, Fut>(
    state: &Shared,
    id: &WorktreeId,
    prs_closed: bool,
    stop_holders: &[ArchiveStopHolder],
    probe: F,
) -> Result<(Worktree, Option<Vec<ArchiveStopHolder>>), Fault>
where
    F: FnOnce(String, std::path::PathBuf, String) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let probe_target = if !stop_holders.is_empty() {
        None
    } else {
        let job = load(state, id)?;
        if matches!(job.session.phase, SessionPhase::Archived)
            || matches!(job.wt.archive_progress, ArchiveProgress::Running { .. })
        {
            return Ok((job.wt, None));
        }
        if !matches!(job.session.phase, SessionPhase::Abandoning)
            && underway(&job.wt.archive_progress)
        {
            return Err(Fault::invalid("Archive cleanup has started".into()));
        }
        let s = state.borrow();
        if job.plan.plain_directory
            || matches!(
                worktrees::cached_directory_kind(
                    &s.store.db,
                    &job.plan.core,
                    &job.plan.repository
                )?,
                Some(crate::prepare::DirectoryKind::Plain)
            )
        {
            None
        } else {
            let prepared: bool = s
                .store
                .db
                .query_row(
                    "SELECT status_ready FROM preparations WHERE id=?",
                    [&id.0],
                    |r| r.get(0),
                )
                .map_err(anyhow::Error::from)?;
            (!prepared).then_some((job.plan.core, job.plan.repository, job.plan.project_dir))
        }
    };
    let probed_plain = match probe_target {
        Some((core, repository, project_dir)) => probe(core, repository, project_dir).await,
        None => false,
    };
    let mut s = state.borrow_mut();
    let (wt, confirmed_holders) = {
        let State {
            store, accepted, ..
        } = &mut *s;
        let tx = store.db.transaction().map_err(anyhow::Error::from)?;
        let mut job = load_in(&tx, accepted, id)?;
        let confirmed_holders = confirmed_holders(&job.wt.archive_progress, stop_holders)?;
        if matches!(job.session.phase, SessionPhase::Archived)
            || matches!(job.wt.archive_progress, ArchiveProgress::Running { .. })
        {
            return Ok((job.wt, None));
        }
        if !matches!(job.session.phase, SessionPhase::Abandoning)
            && underway(&job.wt.archive_progress)
        {
            return Err(Fault::invalid("Archive cleanup has started".into()));
        }
        if !job.plan.plain_directory
            && (probed_plain
                || matches!(
                    worktrees::cached_directory_kind(&tx, &job.plan.core, &job.plan.repository)?,
                    Some(crate::prepare::DirectoryKind::Plain)
                ))
        {
            job.plan.plain_directory = true;
            tx.execute(
                "UPDATE preparations SET plan=? WHERE id=?",
                params![json!(job.plan).to_string(), id.0],
            )
            .map_err(anyhow::Error::from)?;
        }
        let waiting_for_prs = waiting_for_manager_in(&tx, id)?;
        let confirmed = prs_closed && waiting_for_prs;
        let needs_manager = !confirmed
            && !hosting_ready_in(accepted, &job.project)
            && !job.plan.plain_directory
            && (!branched_in(&tx, &job.plan, id)?.is_empty()
                || !ledger::unresolved(&tx, id, &job.project.config.hosting_url)?.is_empty()
                || job
                    .wt
                    .delivery_branches
                    .iter()
                    .any(|pr| matches!(pr.state, PullRequestState::Open)));
        let resume = match job.wt.archive_progress {
            ArchiveProgress::Blocked { step, .. }
                if matches!(job.session.phase, SessionPhase::Abandoning) =>
            {
                step
            }
            _ => ArchiveStep::Preflight,
        };
        job.session.phase = SessionPhase::Abandoning;
        tx.execute(
            "DELETE FROM manager_queue WHERE session=? AND message=?",
            params![job.session.id.0, CHECK_PRS_NOTICE],
        )
        .map_err(anyhow::Error::from)?;
        tx.execute(
            "INSERT OR IGNORE INTO archive_jobs(worktree,session) VALUES(?,?)",
            params![id.0, job.session.id.0],
        )
        .map_err(anyhow::Error::from)?;
        put_session(&tx, &mut job.session)?;
        if needs_manager && matches!(resume, ArchiveStep::Preflight) {
            let reason = CLOSE_PRS;
            if !waiting_for_prs {
                tx.execute(
                    "UPDATE archive_jobs SET awaiting_pr_close=1 WHERE worktree=?",
                    [&id.0],
                )
                .map_err(anyhow::Error::from)?;
                notify_manager(&tx, &job.session.id, reason)?;
            }
            job.wt.archive_progress = ArchiveProgress::Blocked {
                step: resume,
                reason: reason.into(),
                waiting_machine_id: None,
                holders: Vec::new(),
            };
        } else {
            if confirmed {
                tx.execute(
                    "UPDATE archive_jobs SET awaiting_pr_close=0 WHERE worktree=?",
                    [&id.0],
                )
                .map_err(anyhow::Error::from)?;
                tx.execute("UPDATE worktree_delivery_prs SET state='closed',ci_status=NULL,merged_at=NULL,verified_at=NULL,updated_at=?
                    WHERE worktree=? AND state='open'",params![crate::board::timestamp(&tx)?,id.0])?;
                for pr in &mut job.wt.delivery_branches {
                    if matches!(pr.state, PullRequestState::Open) {
                        pr.state = PullRequestState::Closed;
                        pr.ci_status = None;
                    }
                }
            }
            job.wt.archive_progress = ArchiveProgress::Running { step: resume };
        }
        store::put(&tx, "worktree", &id.0, &job.wt)?;
        tx.commit().map_err(anyhow::Error::from)?;
        (job.wt, confirmed_holders)
    };
    publish(&s)?;
    let should_spawn = matches!(wt.archive_progress, ArchiveProgress::Running { .. });
    Ok((wt, should_spawn.then_some(confirmed_holders)))
}

pub(super) async fn abandon(
    state: &Shared,
    id: &WorktreeId,
    prs_closed: bool,
    stop_holders: &[ArchiveStopHolder],
) -> Result<Worktree, Fault> {
    let (wt, confirmed) =
        abandon_with_probe(state, id, prs_closed, stop_holders, |core, repo, dir| {
            let state = state.clone();
            async move { worktrees::probe_plain_directory(&state, &core, &repo, &dir).await }
        })
        .await?;
    if let Some(confirmed) = confirmed {
        spawn(state, id.clone(), confirmed);
    }
    Ok(wt)
}

pub(super) fn begin(
    state: &Shared,
    id: &WorktreeId,
    by: Initiator,
    stop_holders: &[ArchiveStopHolder],
) -> Result<Worktree, Fault> {
    let job = load(state, id)?;
    let confirmed = confirmed_holders(&job.wt.archive_progress, stop_holders)?;
    if !matches!(job.session.phase, SessionPhase::Delivered) {
        return Err(Fault::invalid(
            "Only delivered Sessions can be archived".into(),
        ));
    }
    let resume = match &job.wt.archive_progress {
        ArchiveProgress::NotStarted => ArchiveStep::Preflight,
        ArchiveProgress::Blocked { step, .. } if underway(&job.wt.archive_progress) => {
            serde_json::from_value(json!(step)).map_err(anyhow::Error::from)?
        }
        ArchiveProgress::Blocked { .. } => ArchiveStep::Preflight,
        ArchiveProgress::Running { .. } | ArchiveProgress::Completed { .. } => return Ok(job.wt),
    };
    let mut s = state.borrow_mut();
    let needs_manager = matches!(by, Initiator::User)
        && matches!(resume, ArchiveStep::Preflight)
        && !hosting_ready(&s, &job.project)
        && !branched(&s, &job.plan, id)?.is_empty();
    let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
    let mut wt = job.wt;
    wt.archive_progress = if needs_manager {
        let queued: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM manager_queue WHERE session=? AND message=?)",
                params![job.session.id.0, CHECK_PRS_NOTICE],
                |row| row.get(0),
            )
            .map_err(anyhow::Error::from)?;
        if !queued {
            notify_manager(&tx, &job.session.id, CHECK_PRS_NOTICE)?;
        }
        ArchiveProgress::Blocked {
            step: ArchiveStep::Preflight,
            reason: NO_HOSTING.into(),
            waiting_machine_id: None,
            holders: Vec::new(),
        }
    } else {
        tx.execute(
            "INSERT OR IGNORE INTO archive_jobs(worktree,session) VALUES(?1,?2)",
            params![id.0, job.session.id.0],
        )
        .map_err(anyhow::Error::from)?;
        ArchiveProgress::Running { step: resume }
    };
    store::put(&tx, "worktree", &id.0, &wt)?;
    tx.commit().map_err(anyhow::Error::from)?;
    publish(&s)?;
    drop(s);
    if !needs_manager {
        spawn(state, id.clone(), confirmed);
    }
    Ok(wt)
}

pub(super) fn recover(state: &Shared) -> Result<()> {
    debt::start(state);
    for wt in store::list::<Worktree>(&state.borrow().store.db, "worktree")? {
        if matches!(wt.archive_progress, ArchiveProgress::Running { .. }) {
            spawn(state, wt.id, Vec::new());
        }
    }
    Ok(())
}

struct Stop {
    reason: String,
    holders: Vec<ArchiveHolder>,
    machine: Option<MachineId>,
}

impl From<anyhow::Error> for Stop {
    fn from(e: anyhow::Error) -> Self {
        eprintln!("Archive: {e:#}");
        Self {
            reason: readable(&e),
            machine: e
                .downcast_ref::<WaitingForMachine>()
                .map(|w| w.machine.clone()),
            holders: Vec::new(),
        }
    }
}

const ARCHIVE_ERROR: &str = "This step failed. See the control plane log for details.";

#[derive(Debug)]
struct ArchiveReason(String);

impl std::fmt::Display for ArchiveReason {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn readable(e: &anyhow::Error) -> String {
    if let Some(waiting) = e.downcast_ref::<WaitingForMachine>() {
        return waiting.to_string();
    }
    e.downcast_ref::<ArchiveReason>()
        .map_or_else(|| ARCHIVE_ERROR.to_owned(), ToString::to_string)
}

async fn on_machine(peer: &mut Peer, on: Option<&str>, argv: Value, what: &str) -> Result<String> {
    exec(peer, on, argv).await.with_context(|| {
        ArchiveReason(format!(
            "{what} failed. See the control plane log for details."
        ))
    })
}

impl From<Fault> for Stop {
    fn from(f: Fault) -> Self {
        eprintln!("Archive: {}", f.message);
        Self {
            reason: match f.message.as_str() {
                "Only delivered Sessions can be archived" | "Archive cleanup has started" => {
                    f.message
                }
                _ => ARCHIVE_ERROR.into(),
            },
            machine: None,
            holders: Vec::new(),
        }
    }
}

fn stop<T>(reason: impl Into<String>) -> std::result::Result<T, Stop> {
    Err(Stop {
        reason: reason.into(),
        machine: None,
        holders: Vec::new(),
    })
}

type Step = std::result::Result<(), Stop>;

fn spawn(state: &Shared, id: WorktreeId, stop_holders: Vec<ArchiveStopHolder>) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        if let Err(e) = run(&state, &id, stop_holders).await {
            eprintln!("Archive {}: {e:#}", id.0);
            let running = store::get::<Worktree>(&state.borrow().store.db, "worktree", &id.0)
                .ok()
                .and_then(|wt| match wt.archive_progress {
                    ArchiveProgress::Running { step } => Some(step),
                    _ => None,
                });
            if let Some(step) = running {
                let _ = set_progress(
                    &state,
                    &id,
                    ArchiveProgress::Blocked {
                        step,
                        reason: readable(&e),
                        waiting_machine_id: None,
                        holders: Vec::new(),
                    },
                );
            }
        }
    });
}

fn next(step: &ArchiveStep) -> Option<ArchiveStep> {
    Some(match step {
        ArchiveStep::Preflight => ArchiveStep::CopyFiles,
        ArchiveStep::CopyFiles => ArchiveStep::StopManager,
        ArchiveStep::StopManager => ArchiveStep::ReadConversation,
        ArchiveStep::ReadConversation => ArchiveStep::SaveScreens,
        ArchiveStep::SaveScreens => ArchiveStep::StopTerminals,
        ArchiveStep::StopTerminals => ArchiveStep::CheckDirectories,
        ArchiveStep::CheckDirectories => ArchiveStep::Cleanup,
        ArchiveStep::Cleanup => ArchiveStep::Finalize,
        ArchiveStep::Finalize => return None,
    })
}

async fn run(
    state: &Shared,
    id: &WorktreeId,
    mut stop_holders: Vec<ArchiveStopHolder>,
) -> Result<()> {
    loop {
        let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &id.0)?;
        let ArchiveProgress::Running { step } = wt.archive_progress else {
            return Ok(());
        };
        let job = load(state, id)?;
        let manager_machine = job.manager_machine(state)?;
        let manager_action = match step {
            ArchiveStep::StopManager => {
                job.session
                    .manager_terminal
                    .clone()
                    .map(|terminal| debt::Action::Manager {
                        terminal,
                        session: job.session.id.clone(),
                    })
            }
            ArchiveStep::ReadConversation => Some(debt::Action::Conversation),
            _ => None,
        };
        let deferred = if let Some(action) = manager_action {
            let queued =
                debt::defer(state, id, &manager_machine, &job.manager_core, &action).await?;
            if queued && let debt::Action::Manager { terminal, .. } = action {
                save_job_value(state, id, "manager_terminal", &json!(terminal))?;
            }
            queued
        } else {
            false
        };
        let outcome = if deferred {
            Ok(())
        } else {
            match step {
                ArchiveStep::Preflight => preflight(state, id).await,
                ArchiveStep::CopyFiles => copy_files(state, id).await,
                ArchiveStep::StopManager => stop_manager(state, id).await,
                ArchiveStep::ReadConversation => read_conversation(state, id).await,
                ArchiveStep::SaveScreens => save_screens(state, id).await,
                ArchiveStep::StopTerminals => stop_terminals(state, id).await,
                ArchiveStep::CheckDirectories => {
                    check_directories(state, id, &std::mem::take(&mut stop_holders)).await
                }
                ArchiveStep::Cleanup => cleanup(state, id).await,
                ArchiveStep::Finalize => {
                    return finalize(state, id).await.or_else(|e| {
                        set_progress(
                            state,
                            id,
                            ArchiveProgress::Blocked {
                                step: ArchiveStep::Finalize,
                                reason: e.reason,
                                waiting_machine_id: e.machine,
                                holders: Vec::new(),
                            },
                        )
                        .map(|_| ())
                    });
                }
            }
        };
        match outcome {
            Ok(()) => {
                let next =
                    next(&step).with_context(|| ArchiveReason("Invalid archive step".into()))?;
                set_progress(state, id, ArchiveProgress::Running { step: next })?;
            }
            Err(e) => {
                let holders = if matches!(step, ArchiveStep::CheckDirectories) {
                    e.holders
                } else {
                    Vec::new()
                };
                set_progress(
                    state,
                    id,
                    ArchiveProgress::Blocked {
                        step,
                        reason: e.reason,
                        waiting_machine_id: e.machine,
                        holders,
                    },
                )?;
                return Ok(());
            }
        }
    }
}

async fn connect(
    state: &Shared,
    core: &str,
    machine: &MachineId,
    limit: Duration,
) -> std::result::Result<(Peer, Option<String>), Stop> {
    let mut peer = Peer::bounded(limit).await?;
    let on = required_machine_route(state, &mut peer, core, machine).await?;
    Ok((peer, on))
}

fn job_value(state: &Shared, id: &WorktreeId, column: &str) -> Result<Option<Value>> {
    let raw: Option<String> = state
        .borrow()
        .store
        .db
        .query_row(
            &format!("SELECT {column} FROM archive_jobs WHERE worktree=?"),
            [&id.0],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(raw.map(|r| serde_json::from_str(&r)).transpose()?)
}

fn save_job_value(state: &Shared, id: &WorktreeId, column: &str, value: &Value) -> Result<()> {
    state.borrow().store.db.execute(
        &format!("UPDATE archive_jobs SET {column}=? WHERE worktree=?"),
        params![value.to_string(), id.0],
    )?;
    Ok(())
}

fn draft(state: &Shared, id: &WorktreeId) -> Result<Value> {
    Ok(job_value(state, id, "record")?.unwrap_or_else(|| json!({})))
}

fn amend_draft(state: &Shared, id: &WorktreeId, key: &str, value: Value) -> Result<()> {
    let mut record = draft(state, id)?;
    record[key] = value;
    save_job_value(state, id, "record", &record)
}

async fn preflight(state: &Shared, id: &WorktreeId) -> Step {
    let job = load(state, id)?;
    if let Some(machine) = state
        .borrow()
        .store
        .db
        .query_row(
            "SELECT machine FROM offline_takeovers WHERE worktree=? AND leftover IS NULL LIMIT 1",
            [&id.0],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(anyhow::Error::from)?
    {
        return Err(Stop {
            reason: format!(
                "Waiting for {machine} to reconnect. Keeping the old working directory."
            ),
            machine: Some(MachineId(machine)),
            holders: Vec::new(),
        });
    }
    let abandoning = matches!(job.session.phase, SessionPhase::Abandoning);
    let branches = if abandoning {
        abandoned_branches(&state.borrow(), &job)?
    } else {
        branched(&state.borrow(), &job.plan, id)?
    };
    let mut pulls: HashMap<String, &str> =
        branches.iter().map(|b| (b.clone(), "unknown")).collect();
    let mut heads: HashMap<String, String> = HashMap::new();
    let hosting = &job.project.config.hosting_url;
    let numbers = ledger::unresolved(&state.borrow().store.db, id, hosting)?;
    let mut verified = job.plan.plain_directory;
    if (!branches.is_empty() || !numbers.is_empty() || !abandoning && !job.plan.plain_directory)
        && hosting_ready(&state.borrow(), &job.project)
    {
        let manager_machine = job.manager_machine(state)?;
        let mut probe = super::delivery::probe_pull_requests(
            state,
            &job.project,
            Some(&manager_machine),
            &branches,
            abandoning,
        )
        .await
        .with_context(|| {
            ArchiveReason("Cannot read delivery PR status. Retry archival later.".into())
        })?
        .with_context(|| ArchiveReason("Invalid hosting address".into()))?;
        if probe["access"] != "ready" {
            return stop("Cannot read delivery PR status. Check hosting credentials.");
        }
        if !probe["pullRequests"].is_object() {
            return stop("Cannot read delivery PR status for some branches. Retry archival later.");
        }
        verified = delivery::verify_missing(
            state,
            &job.project,
            Some(&manager_machine),
            &mut probe,
            numbers,
            abandoning,
        )
        .await;
        if abandoning && !verified {
            return stop("Cannot verify or close all delivery PRs. Retry archival later.");
        }
        for branch in &branches {
            match probe["pullRequests"].get(branch) {
                Some(row) => {
                    let row: DeliveryBranch =
                        serde_json::from_value(row.clone()).map_err(anyhow::Error::from)?;
                    if let Some(head) = &row.head_sha {
                        heads.insert(branch.clone(), head.clone());
                    }
                    pulls.insert(
                        branch.clone(),
                        match row.state {
                            PullRequestState::Merged => "merged",
                            PullRequestState::Closed => "closed",
                            PullRequestState::Open => "open",
                        },
                    );
                }
                None => {
                    pulls.insert(branch.clone(), "none");
                }
            }
        }
        {
            let mut s = state.borrow_mut();
            let tx = s
                .store
                .db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(anyhow::Error::from)?;
            let mut wt: Worktree = store::get(&tx, "worktree", &id.0)?;
            let found = ledger::record(&tx, &wt, hosting, &branches, &probe, &Default::default())?;
            super::delivery::update_branches(&tx, &mut wt, found, hosting)?;
            tx.commit().map_err(anyhow::Error::from)?;
            publish(&s)?;
        }
    }
    let entries = ledger::frozen(&state.borrow().store.db, id)?;
    let open: Vec<_> = entries
        .iter()
        .filter(|pr| pr.state == DeliveryPrState::Open)
        .map(|pr| pr.pr_url.as_str())
        .chain(
            load(state, id)?
                .wt
                .delivery_branches
                .iter()
                .filter(|pr| matches!(pr.state, PullRequestState::Open))
                .map(|pr| pr.pr_url.as_str()),
        )
        .map(str::to_owned)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if !open.is_empty() {
        return stop(format!("Delivery PRs still open: {}", open.join(", ")));
    }
    amend_draft(state, id, "hostingVerified", json!(verified))?;
    let recovered = if abandoning {
        HashMap::new()
    } else {
        let mut candidates = task_checkouts::other_branches(
            &state.borrow(),
            id,
            &job.project.config.primary_machine_id,
        )?;
        let hosted = load(state, id)?.wt.delivery_branches;
        candidates.retain(|b| !hosted.iter().any(|pr| pr.branch == b.branch));
        task_checkouts::recover_deliveries(state, id, &job.project, candidates).await?
    };
    let (worktrees, primary_branches) = primary_write_inputs(&state.borrow(), &job, true)?;
    let scope = build_scope(&ScopeSpec {
        repository: &job.plan.repository,
        root: &job.plan.root,
        integration: &job.plan.integration,
        baseline: job.plan.baseline.as_deref(),
        worktrees: &worktrees,
        branches: &primary_branches,
        abandoning: Some(abandoning),
        machine_id: &job.wt.primary_machine_id,
        pulls: &pulls,
        heads: &heads,
        recovered: &recovered,
    });
    let secondary_groups = secondary_write_groups(&state.borrow(), &job)?;
    let secondary_plans: Vec<SecondaryWritePlan> = secondary_groups
        .into_iter()
        .map(|group| {
            let group_scope = build_scope(&ScopeSpec {
                repository: Path::new(&group.repository),
                root: Path::new(&group.root),
                integration: &job.plan.integration,
                baseline: job.plan.baseline.as_deref(),
                worktrees: &group.worktrees,
                branches: &group.branches,
                abandoning: Some(abandoning),
                machine_id: &group.machine_id,
                pulls: &pulls,
                heads: &heads,
                recovered: &recovered,
            });
            SecondaryWritePlan {
                machine_id: group.machine_id,
                core: group.core,
                repository: group.repository,
                scope: group_scope,
            }
        })
        .collect();
    if abandoning {
        save_job_value(state, id, "scope", &scope)?;
        amend_draft(state, id, "secondaryWrites", json!(secondary_plans))?;
        return Ok(());
    }
    if !job.plan.plain_directory && (!worktrees.is_empty() || !primary_branches.is_empty()) {
        run_archive_check(
            state,
            &job.plan.core,
            &job.wt.primary_machine_id,
            &scope,
            "Check Git worktrees and branches on the primary Machine",
        )
        .await?;
    }
    for entry in &secondary_plans {
        let has_worktrees = entry.scope["worktrees"]
            .as_array()
            .is_some_and(|list| !list.is_empty());
        let has_branches = entry.scope["branches"]
            .as_array()
            .is_some_and(|list| !list.is_empty());
        if !has_worktrees && !has_branches {
            continue;
        }
        run_archive_check(
            state,
            &entry.core,
            &entry.machine_id,
            &entry.scope,
            "Check Git worktrees and branches on the development Machine",
        )
        .await?;
    }
    save_job_value(state, id, "scope", &scope)?;
    amend_draft(state, id, "secondaryWrites", json!(secondary_plans))?;
    Ok(())
}

fn archive_dir(state: &Shared, number: &str) -> std::path::PathBuf {
    state.borrow().data.join("archives").join(number)
}

async fn copy_files(state: &Shared, id: &WorktreeId) -> Step {
    let job = load(state, id)?;
    let delivered_rows: Vec<Value> = {
        let raw: Option<String> = state
            .borrow()
            .store
            .db
            .query_row(
                "SELECT files FROM worktree_deliveries WHERE worktree=?",
                [&id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(anyhow::Error::from)?;
        raw.map(|r| serde_json::from_str(&r))
            .transpose()
            .map_err(anyhow::Error::from)?
            .unwrap_or_default()
    };
    let delivered: Vec<String> = delivered_rows
        .iter()
        .filter_map(|r| r["path"].as_str().map(str::to_owned))
        .collect();
    let target = archive_dir(state, &job.number);
    std::fs::create_dir_all(&target).map_err(anyhow::Error::from)?;
    let mut files = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut seen_artifacts = HashSet::new();
    let mut peer = Peer::bounded(Duration::from_secs(30)).await?;
    let manager_online = match available_route(state, &mut peer, &job.manager_core).await? {
        MachineRoute::Address(on) => {
            let mut argv = vec![json!("trp"), json!("archive-files"), json!(job.manager_dir)];
            argv.extend(delivered.iter().map(|d| json!(d)));
            let rows: Vec<Value> = serde_json::from_str(
                &on_machine(&mut peer, on.as_deref(), json!(argv), "List result files").await?,
            )
            .map_err(anyhow::Error::from)?;
            for row in &rows {
                let path = row["path"]
                    .as_str()
                    .with_context(|| ArchiveReason("Machine returned no file path".into()))?;
                let size = row["size"]
                    .as_u64()
                    .with_context(|| ArchiveReason("Machine returned no file size".into()))?;
                let copy = size <= COPY_LIMIT && row["private"] != true;
                let file_id = format!("file-{}", files.len());
                if copy {
                    let bytes =
                        artifacts::read_remote_bytes(&mut peer, on.as_deref(), path, size).await?;
                    let name = artifacts::artifact_name_for_path(&job.manager_dir, path)?;
                    let kind = if name == "task.md" {
                        artifacts::ArtifactKind::Task
                    } else {
                        artifacts::ArtifactKind::Result
                    };
                    artifacts::write_authoritative(state, &job.session.id, kind, &name, &bytes)?;
                    seen_artifacts.insert(name);
                    std::fs::write(target.join(&file_id), &bytes).map_err(anyhow::Error::from)?;
                }
                seen_paths.insert(path.to_owned());
                files.push(ArchiveFile {
                    id: file_id,
                    path: path.to_owned(),
                    byte_size: size.to_string(),
                    copied: copy,
                });
            }
            true
        }
        MachineRoute::Unavailable => false,
    };
    let artifact_to_delivered: HashMap<String, String> = delivered_rows
        .iter()
        .filter_map(|row| {
            Some((
                row["artifact"].as_str()?.to_owned(),
                row["path"].as_str()?.to_owned(),
            ))
        })
        .collect();
    for item in artifacts::list_for_session(
        state,
        &job.session.id,
        &[
            artifacts::ArtifactKind::Task,
            artifacts::ArtifactKind::Result,
        ],
    )? {
        if seen_artifacts.contains(&item.name) {
            continue;
        }
        let path = artifact_to_delivered
            .get(&item.name)
            .cloned()
            .unwrap_or_else(|| {
                Path::new(&job.manager_dir)
                    .join(&item.name)
                    .display()
                    .to_string()
            });
        if !seen_paths.insert(path.clone()) {
            continue;
        }
        let full = state.borrow().data.join(&item.control_path);
        let Ok(bytes) = std::fs::read(&full) else {
            continue;
        };
        let file_id = format!("file-{}", files.len());
        std::fs::write(target.join(&file_id), &bytes).map_err(anyhow::Error::from)?;
        files.push(ArchiveFile {
            id: file_id,
            path,
            byte_size: bytes.len().to_string(),
            copied: true,
        });
    }
    if !manager_online {
        for row in &delivered_rows {
            let Some(path) = row["path"].as_str() else {
                continue;
            };
            if !seen_paths.insert(path.to_owned()) {
                continue;
            }
            let size = row["size"].as_u64().unwrap_or(0);
            let file_id = format!("file-{}", files.len());
            files.push(ArchiveFile {
                id: file_id,
                path: path.to_owned(),
                byte_size: size.to_string(),
                copied: false,
            });
        }
    }
    amend_draft(state, id, "files", json!(files))?;
    Ok(())
}

fn turn_ended(waited: &Value) -> bool {
    waited["ended"] == true
        && (waited["reason"] == "exit"
            || matches!(waited["status"].as_str(), Some("idle" | "done")))
}

async fn finished(peer: &mut Peer, addr: &str) -> Result<()> {
    tokio::time::timeout(STOP_TIMEOUT, async {
        loop {
            match peer.call("terminal.get", json!({"terminal":addr})).await {
                Ok(row) if row["state"] == "finished" => return Ok(()),
                Ok(_) => {}
                Err(e) if crate::hc::kind(&e) == Some("not_found") => return Ok(()),
                Err(e) => return Err(e),
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .with_context(|| ArchiveReason(format!("Terminal {addr} did not stop")))?
}

pub(super) async fn end_terminal(
    state: &Shared,
    peer: &mut Peer,
    owner: &str,
    addr: &str,
    live: bool,
) -> Result<()> {
    pane_status::record_stop(state, owner, addr, false)?;
    remove_terminal(peer, addr, live).await
}

pub(super) async fn stop_and_wait(peer: &mut Peer, addr: &str) -> Result<()> {
    match peer.call("terminal.kill", json!({"terminal":addr})).await {
        Ok(_) => {}
        Err(e) if matches!(crate::hc::kind(&e), Some("not_found" | "finished")) => {}
        Err(e) => return Err(e),
    }
    finished(peer, addr).await
}

pub(super) async fn remove_terminal(peer: &mut Peer, addr: &str, live: bool) -> Result<()> {
    if live {
        stop_and_wait(peer, addr).await?;
    } else {
        finished(peer, addr).await?;
    }
    match peer.call("terminal.rm", json!({"terminal":addr})).await {
        Ok(_) => Ok(()),
        Err(e) if crate::hc::kind(&e) == Some("not_found") => Ok(()),
        Err(e) => Err(e),
    }
}

pub(super) async fn owned_row(
    peer: &mut Peer,
    addr: &str,
    label: &str,
    owner: &str,
) -> Result<Option<Value>> {
    match peer.call("terminal.get", json!({"terminal":addr})).await {
        Ok(row) if row["labels"][label] == owner => Ok(Some(row)),
        Ok(_) => Ok(None),
        Err(e) if crate::hc::kind(&e) == Some("not_found") => Ok(None),
        Err(e) => Err(e),
    }
}

async fn stop_manager(state: &Shared, id: &WorktreeId) -> Step {
    let job = load(state, id)?;
    let terminal =
        job.session
            .manager_terminal
            .clone()
            .or(job_value(state, id, "manager_terminal")?
                .map(serde_json::from_value)
                .transpose()
                .map_err(anyhow::Error::from)?);
    let Some(terminal) = terminal else {
        return Ok(());
    };
    let wait = wait_secs();
    let (mut peer, on) = connect(
        state,
        &job.manager_core,
        &terminal.machine_id,
        Duration::from_secs(wait + 15),
    )
    .await?;
    let addr = terminal
        .hc_terminal_id
        .rsplit('/')
        .next()
        .with_context(|| ArchiveReason("Invalid terminal ID".into()))?;
    let addr = on.map_or_else(|| addr.to_string(), |route| format!("{route}/{addr}"));
    let Some(row) = owned_row(&mut peer, &addr, "troupe-session", &job.session.id.0).await? else {
        return clear_manager(state, &job, &terminal, None);
    };
    let live = row["state"] != "finished";
    if live {
        let deadline = std::time::Instant::now() + Duration::from_secs(wait);
        let mut ended = false;
        let mut last = String::new();
        loop {
            let left = deadline
                .saturating_duration_since(std::time::Instant::now())
                .as_secs();
            if left == 0 {
                break;
            }
            let waited = peer
                .call("terminal.wait", json!({"terminal":addr,"timeout":left}))
                .await?;
            if turn_ended(&waited) {
                ended = true;
                break;
            }
            if waited["ended"] == true && waited["status"] == "blocked" {
                return stop(
                    "Respond to the Manager confirmation in the conversation before archiving",
                );
            }
            if let Some(status) = waited["status"].as_str() {
                last = status.to_owned();
            }
            if waited["ended"] == true {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        if !ended {
            peer.call("terminal.interrupt", json!({"terminal":addr}))
                .await?;
            let after = peer
                .call("terminal.wait", json!({"terminal":addr,"timeout":10}))
                .await?;
            if after["ended"] == true && after["status"] == "blocked" {
                return stop(
                    "Respond to the Manager confirmation in the conversation before archiving",
                );
            }
            if !turn_ended(&after) {
                if after["status"] == "error" || (after["status"].is_null() && last == "error") {
                    return stop(format!(
                        "Manager remained in an error state for {wait} seconds and was interrupted"
                    ));
                }
                return stop("Manager is still working. Check the conversation before archiving.");
            }
        }
        pane_status::record_stop(state, &job.session.id.0, &addr, false)?;
        match peer.call("terminal.kill", json!({"terminal":addr})).await {
            Ok(_) => {}
            Err(e) if matches!(crate::hc::kind(&e), Some("not_found" | "finished")) => {}
            Err(e) => return Err(e.into()),
        }
    }
    finished(&mut peer, &addr).await?;
    let screen = peer
        .call("terminal.read", json!({"terminal":addr,"source":"screen"}))
        .await?;
    let screen = screen["text"].as_str().map(str::to_owned);
    match peer.call("terminal.rm", json!({"terminal":addr})).await {
        Ok(_) => {}
        Err(e) if crate::hc::kind(&e) == Some("not_found") => {}
        Err(e) => return Err(e.into()),
    }
    clear_manager(state, &job, &terminal, screen)
}

fn clear_manager(state: &Shared, job: &Job, terminal: &Terminal, screen: Option<String>) -> Step {
    save_job_value(state, &job.wt.id, "manager_terminal", &json!(terminal))?;
    if screen.is_some() {
        amend_draft(state, &job.wt.id, "managerScreen", json!(screen))?;
    }
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
    let mut session: Session = store::get(&tx, "session", &job.session.id.0)?;
    session.manager_terminal = None;
    session.manager_state = PaneState::Closed;
    put_session(&tx, &mut session)?;
    tx.commit().map_err(anyhow::Error::from)?;
    publish(&s)?;
    Ok(())
}

async fn read_conversation(state: &Shared, id: &WorktreeId) -> Step {
    let job = load(state, id)?;
    let short = job.session.manager_short_id.0.clone();
    let transcripts = manager_transcript::transcripts(&state.borrow().store.db, &short)?;
    if !transcripts.is_empty() {
        let machine = job.manager_machine(state)?;
        let (mut peer, on) =
            connect(state, &job.manager_core, &machine, Duration::from_secs(30)).await?;
        for t in &transcripts {
            let mut pending = Vec::new();
            loop {
                let cursor = manager_transcript::cursor(&state.borrow().store.db, t)?;
                let result = peer
                    .call(
                        "machine.exec",
                        json!({"on":on,"argv":["trp","transcript","read",t.path,"--from",(cursor.offset + pending.len() as u64).to_string(),"--max",COPY_CHUNK.to_string()]}),
                    )
                    .await?;
                let bytes = artifacts::exec_output_bytes(&result)?;
                if bytes.is_empty() {
                    break;
                }
                pending.extend_from_slice(&bytes);
                let full = pending.len() >= crate::transcript::READ_LIMIT;
                let Some(consumed) = manager_transcript::store(
                    &mut state.borrow_mut().store.db,
                    t,
                    &cursor,
                    &pending,
                    full,
                )?
                else {
                    break;
                };
                pending.drain(..consumed as usize);
            }
        }
    }
    manager_transcript::finish_turns(&mut state.borrow_mut().store.db, &short, true)?;
    publish(&state.borrow())?;
    Ok(())
}

fn worktree_panes(state: &Shared, id: &WorktreeId) -> Result<Vec<Pane>> {
    Ok(store::list::<Pane>(&state.borrow().store.db, "pane")?
        .into_iter()
        .filter(|p| p.worktree_id == *id)
        .collect())
}

fn remember_roots(state: &Shared, id: &WorktreeId) -> Result<()> {
    if job_value(state, id, "roots")?.is_some() {
        return Ok(());
    }
    let mut roots: Vec<String> = worktree_panes(state, id)?
        .into_iter()
        .filter_map(|p| p.terminal.map(|t| t.hc_terminal_id))
        .collect();
    if let Some(t) = job_value(state, id, "manager_terminal")? {
        let t: Terminal = serde_json::from_value(t)?;
        roots.push(t.hc_terminal_id);
    }
    save_job_value(state, id, "roots", &json!(roots))
}

async fn stop_pane(state: &Shared, pane: &Pane) -> Step {
    if let Err(error) = panes::stop_pane_instance(state, pane).await {
        let reason = if error.is::<tokio::time::error::Elapsed>() {
            "Terminal still running. Try again.".into()
        } else {
            format!(
                "Could not stop Pane {}. See the control plane log for details.",
                pane.name
            )
        };
        return Err(error.context(ArchiveReason(reason)).into());
    }
    Ok(())
}

async fn save_screens(state: &Shared, id: &WorktreeId) -> Step {
    remember_roots(state, id)?;
    let lock = state.borrow().session_operations.for_manager(&id.0);
    let guard = lock.lock().await;
    let panes = worktree_panes(state, id)?;
    if draft(state, id)?.get("roleFinalStates").is_none() {
        amend_draft(
            state,
            id,
            "roleFinalStates",
            json!(board_role_states(&panes)),
        )?;
    }
    for pane in panes {
        if let Some(t) = &pane.terminal {
            let core = archive_identity(&state.borrow(), &t.machine_id)?;
            let action = debt::Action::Pane {
                pane: pane.id.clone(),
                address: t.hc_terminal_id.clone(),
            };
            if debt::defer(state, id, &t.machine_id, &core, &action).await? {
                continue;
            }
            stop_pane(state, &pane).await?;
        }
        panes::mark_closed(state, &pane.id)?;
    }
    drop(guard);
    let screens: Vec<ArchivedScreen> = worktree_panes(state, id)?
        .into_iter()
        .filter_map(|pane| {
            Some(ArchivedScreen {
                screen: pane.last_screen?,
                pane_id: pane.id,
            })
        })
        .collect();
    amend_draft(state, id, "screens", json!(screens))?;
    Ok(())
}

fn descendants(rows: &[Value], roots: &HashSet<String>) -> Vec<String> {
    let by_address: HashMap<&str, &Value> = rows
        .iter()
        .filter_map(|r| Some((r["address"].as_str()?, r)))
        .collect();
    let mut found = Vec::new();
    for (address, row) in &by_address {
        if roots.contains(*address) {
            continue;
        }
        let (route, _) = address.split_once('/').unwrap_or(("", address));
        let mut parent = row["parent"].as_str().map(str::to_owned);
        let mut visited = HashSet::new();
        while let Some(mut addr) = parent {
            if !route.is_empty() && !addr.contains('/') {
                addr = format!("{route}/{addr}");
            }
            if roots.contains(&addr) {
                found.push((*address).to_owned());
                break;
            }
            if !visited.insert(addr.clone()) {
                break;
            }
            parent = by_address
                .get(addr.as_str())
                .and_then(|r| r["parent"].as_str())
                .map(str::to_owned);
        }
    }
    found.sort();
    found
}

async fn stop_descendants(
    state: &Shared,
    peer: &mut Peer,
    owner: &str,
    roots: &HashSet<String>,
) -> Step {
    let inventory = peer.call("terminal.list", json!({"all":true})).await?;
    let rows = inventory["terminals"]
        .as_array()
        .with_context(|| ArchiveReason("Missing terminal inventory".into()))?;
    for address in descendants(rows, roots) {
        if let Some(row) = rows.iter().find(|r| r["address"] == address)
            && !row["labels"]["troupe-pane"].is_string()
        {
            end_terminal(state, peer, owner, &address, row["state"] != "finished").await?;
        }
    }
    Ok(())
}

async fn stop_terminal_action(
    state: &Shared,
    id: &WorktreeId,
    machine: &MachineId,
    action: &debt::Action,
    peer: &mut Peer,
    on: Option<&str>,
) -> Step {
    use debt::Action;
    let (address, label, owner) = match action {
        Action::Manager { terminal, session } => {
            (&terminal.hc_terminal_id, "troupe-session", &session.0)
        }
        Action::Pane { pane, address } => (address, "troupe-pane", &pane.0),
        Action::Preparation { address } => (address, "troupe-worktree", &id.0),
        _ => return stop("Cleanup task is not a terminal operation"),
    };
    let addr = address
        .rsplit('/')
        .next()
        .with_context(|| ArchiveReason("Invalid terminal ID".into()))?;
    let addr = on.map_or_else(|| addr.to_owned(), |route| format!("{route}/{addr}"));
    let owned = owned_row(peer, &addr, label, owner).await?;
    if owned.is_some() {
        stop_descendants(state, peer, owner, &HashSet::from([addr.clone()])).await?;
    }
    if matches!(action, Action::Manager { .. })
        && store::get::<Worktree>(&state.borrow().store.db, "worktree", &id.0).is_ok()
    {
        stop_manager(state, id).await?;
    } else {
        let stored = match action {
            Action::Pane { pane, .. } => {
                store::get::<Pane>(&state.borrow().store.db, "pane", &pane.0).ok()
            }
            _ => None,
        };
        if let Some(mut p) = stored {
            if let Some(t) = &mut p.terminal
                && t.hc_terminal_id != addr
            {
                if t.machine_id != *machine
                    || t.hc_terminal_id.rsplit('/').next() != address.rsplit('/').next()
                {
                    return stop("Pane terminal changed");
                }
                t.hc_terminal_id = addr.clone();
                let mut s = state.borrow_mut();
                let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
                store::put(&tx, "pane", &p.id.0, &p)?;
                tx.commit().map_err(anyhow::Error::from)?;
                publish(&s)?;
            }
            stop_pane(state, &p).await?;
            panes::mark_closed(state, &p.id)?;
        } else if let Some(row) = owned {
            end_terminal(state, peer, owner, &addr, row["state"] != "finished").await?;
        }
    }
    Ok(())
}

async fn stop_untracked_panes(
    state: &Shared,
    peer: &mut Peer,
    id: &WorktreeId,
    roots: &mut HashSet<String>,
) -> Step {
    let deferred = debt::deferred_panes(&state.borrow().store.db, id)?;
    let panes: HashMap<String, MachineId> = worktree_panes(state, id)?
        .into_iter()
        .filter(|pane| !deferred.contains(&pane.id.0))
        .map(|pane| (pane.id.0, pane.machine_id))
        .collect();
    if panes.is_empty() {
        return Ok(());
    }
    let inventory = peer
        .call(
            "terminal.list",
            json!({"all":true,"labels":{"troupe-worktree":id.0}}),
        )
        .await?;
    let rows = inventory["terminals"]
        .as_array()
        .with_context(|| ArchiveReason("Missing terminal inventory".into()))?;
    let mut candidates = Vec::new();
    {
        let s = state.borrow();
        for row in rows {
            let Some(pane) = row["labels"]["troupe-pane"].as_str() else {
                continue;
            };
            let Some(machine) = panes.get(pane) else {
                continue;
            };
            let Some(addr) = row["address"].as_str() else {
                continue;
            };
            candidates.push((
                pane.to_owned(),
                archive_identity(&s, machine)?,
                addr.to_owned(),
                row["state"] != "finished",
            ));
        }
    }
    if candidates.is_empty() {
        return Ok(());
    }
    let status = peer.call("server.status", json!({})).await?;
    let local = status["core"]["id"]
        .as_str()
        .with_context(|| ArchiveReason("Missing local hc core".into()))?;
    let machines = peer.call("machine.list", json!({})).await?;
    let mut cores = HashMap::new();
    cores.insert("", local);
    for row in machines["machines"]
        .as_array()
        .with_context(|| ArchiveReason("Missing Machine inventory".into()))?
    {
        if row["state"] == "connected"
            && let (Some(name), Some(core)) = (row["name"].as_str(), row["id"].as_str())
        {
            cores.insert(name, core);
        }
    }
    let mut targets = Vec::new();
    let mut added = false;
    for (pane, expected_core, addr, live) in candidates {
        let route_name = addr.split_once('/').map_or("", |(route, _)| route);
        if cores.get(route_name) != Some(&expected_core.as_str()) {
            continue;
        }
        if roots.insert(addr.clone()) {
            added = true;
        }
        targets.push((pane, addr, live));
    }
    if added {
        let mut saved: Vec<&str> = roots.iter().map(String::as_str).collect();
        saved.sort_unstable();
        save_job_value(state, id, "roots", &json!(saved))?;
    }
    for (pane, addr, live) in targets {
        end_terminal(state, peer, &pane, &addr, live).await?;
    }
    Ok(())
}

async fn stop_terminals(state: &Shared, id: &WorktreeId) -> Step {
    let job = load(state, id)?;
    let Some(roots) = job_value(state, id, "roots")? else {
        return stop("Missing list of terminals to stop. Retry archival.");
    };
    let mut roots: HashSet<String> = serde_json::from_value(roots).map_err(anyhow::Error::from)?;
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    stop_untracked_panes(state, &mut peer, id, &mut roots).await?;
    stop_descendants(state, &mut peer, &id.0, &roots).await?;
    if let Some(t) = &job.wt.prepare_terminal {
        let action = debt::Action::Preparation {
            address: t.hc_terminal_id.clone(),
        };
        if debt::defer(state, id, &t.machine_id, &job.plan.core, &action).await? {
            return Ok(());
        }
        let on = required_machine_route(state, &mut peer, &job.plan.core, &t.machine_id).await?;
        stop_terminal_action(state, id, &t.machine_id, &action, &mut peer, on.as_deref()).await?;
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
        let mut wt: Worktree = store::get(&tx, "worktree", &id.0)?;
        wt.prepare_terminal = None;
        store::put(&tx, "worktree", &id.0, &wt)?;
        tx.commit().map_err(anyhow::Error::from)?;
        publish(&s)?;
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct BusyProcess {
    pid: u32,
    cwd: String,
    command: Option<String>,
    started: Option<String>,
}

async fn busy_processes(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
    machine: &MachineId,
    dirs: &[String],
) -> Result<Vec<ArchiveHolder>> {
    let mut argv = vec!["trp", "archive-busy"];
    argv.extend(dirs.iter().map(String::as_str));
    let output = on_machine(
        peer,
        on,
        json!(argv),
        "Check for processes using these directories",
    )
    .await?;
    let mut rows = serde_json::from_str::<Vec<BusyProcess>>(&output)?;
    if !rows.is_empty() {
        let pids = project_terminals::live_pids(state, peer, on, core).await?;
        rows.retain(|holder| !pids.contains(&holder.pid));
    }
    rows.sort_unstable_by_key(|row| row.pid);
    Ok(rows
        .into_iter()
        .map(|r| ArchiveHolder {
            machine_id: machine.clone(),
            pid: r.pid,
            cwd: r.cwd,
            command: r.command,
            started: r.started,
        })
        .collect())
}

fn live_terminal_pids(inventory: &Value, on: Option<&str>, core: &str) -> Result<Vec<u32>> {
    if let Some(route) = on {
        ensure!(
            inventory["machines"]
                .as_array()
                .context("Missing Machine inventory")?
                .iter()
                .any(|row| row["name"] == route
                    && row["id"] == core
                    && row["state"] == "connected"),
            "Terminal inventory cannot confirm that {route} connects to Machine {core}"
        );
    }
    let mut pids = Vec::new();
    for row in inventory["terminals"]
        .as_array()
        .context("Missing terminal inventory")?
    {
        if row["state"] == "finished" {
            continue;
        }
        let address = row["address"]
            .as_str()
            .context("Missing active terminal address")?;
        let (route, local) = match address.split_once('/') {
            Some((route, local)) => (Some(route), local),
            None => (None, address),
        };
        if route == on && !local.contains('/') {
            let pid = row["pid"]
                .as_u64()
                .and_then(|p| u32::try_from(p).ok())
                .filter(|p| *p > 0)
                .context("Missing active terminal process ID")?;
            pids.push(pid);
        }
    }
    Ok(pids)
}

async fn clean_busy(
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
    mut argv: Vec<String>,
    dirs: &[String],
) -> Result<()> {
    let inventory = peer.call("terminal.list", json!({"all":true})).await?;
    for pid in live_terminal_pids(&inventory, on, core)? {
        argv.extend(["--exclude-pid".into(), pid.to_string()]);
    }
    argv.push("--".into());
    argv.extend_from_slice(dirs);
    on_machine(
        peer,
        on,
        json!(argv),
        "Clean up leftover processes in archive directories",
    )
    .await?;
    Ok(())
}

fn busy_reason(rows: &[ArchiveHolder]) -> String {
    let listed: Vec<String> = rows
        .iter()
        .map(|r| {
            let cwd = &r.cwd;
            let pid = r.pid;
            match r
                .command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(command) => format!("{cwd} (process {pid}: {command})"),
                None => format!("{cwd} (process {pid})"),
            }
        })
        .collect();
    let prefix = "Processes still using these directories: ";
    if listed.len() > 5 {
        eprintln!("{prefix}{}", listed.join(", "));
        format!(
            "{prefix}{} ({} processes total)",
            listed[..5].join(", "),
            listed.len()
        )
    } else {
        format!("{prefix}{}", listed.join(", "))
    }
}

fn cleanup_argv(
    machine: &MachineId,
    rows: &[ArchiveHolder],
    session_number: Option<&str>,
    confirmed: &[ArchiveStopHolder],
) -> Option<Vec<String>> {
    if confirmed.is_empty() {
        return session_number.map(|session| {
            vec![
                "trp".into(),
                "archive-reap".into(),
                "--session".into(),
                session.into(),
            ]
        });
    }
    let mut targets = confirmed
        .iter()
        .filter(|target| {
            &target.machine_id == machine
                && rows.iter().any(|holder| {
                    holder.pid == target.pid && holder.started.as_deref() == Some(&target.started)
                })
        })
        .peekable();
    targets.peek()?;
    let mut argv = vec!["trp".into(), "archive-stop-holders".into()];
    for target in targets {
        argv.extend([
            "--target".into(),
            format!("{}:{}", target.pid, target.started),
        ]);
    }
    Some(argv)
}

async fn busy(
    state: &Shared,
    core: &str,
    machine: &MachineId,
    dirs: &[String],
    session_number: Option<&str>,
    confirmed: &[ArchiveStopHolder],
) -> Step {
    if dirs.is_empty() {
        return Ok(());
    }
    let (mut peer, on) = connect(state, core, machine, Duration::from_secs(30)).await?;
    let on = on.as_deref();
    let mut rows = busy_processes(state, &mut peer, on, core, machine, dirs).await?;
    if !rows.is_empty()
        && let Some(argv) = cleanup_argv(machine, &rows, session_number, confirmed)
    {
        if let Err(e) = clean_busy(&mut peer, on, core, argv, dirs).await {
            eprintln!("Skipping process cleanup ({core}): {e:#}");
        }
        match busy_processes(state, &mut peer, on, core, machine, dirs).await {
            Ok(fresh) => rows = fresh,
            Err(e) => eprintln!("Failed to recheck archive directories ({core}): {e:#}"),
        }
    }
    if rows.is_empty() {
        return Ok(());
    }
    let reason = busy_reason(&rows);
    rows.truncate(200);
    Err(Stop {
        reason,
        machine: None,
        holders: rows,
    })
}

async fn primary_copy(state: &Shared, job: &Job) -> std::result::Result<String, Stop> {
    let (mut peer, on) = connect(
        state,
        &job.plan.core,
        &job.wt.primary_machine_id,
        Duration::from_secs(30),
    )
    .await?;
    let dir = launch::session_directory(
        &mut peer,
        on.as_deref(),
        &job.plan,
        &job.manager_core,
        &job.manager_dir,
    )
    .await?;
    Ok(dir
        .to_str()
        .with_context(|| ArchiveReason("Session directory path is not UTF-8".into()))?
        .to_owned())
}

async fn check_directories(
    state: &Shared,
    id: &WorktreeId,
    confirmed: &[ArchiveStopHolder],
) -> Step {
    let job = load(state, id)?;
    let same_core = job.plan.core == job.manager_core;
    let (mut primary, _) = primary_write_inputs(&state.borrow(), &job, false)?;
    let mut extra_targets: Vec<(MachineId, String, Vec<String>)> = Vec::new();
    let mut add_extra = |machine: MachineId, core: String, dir: String| {
        if dir.is_empty() {
            return;
        }
        if core == job.plan.core {
            if !primary.contains(&dir) {
                primary.push(dir);
            }
            return;
        }
        if let Some((_, _, dirs)) = extra_targets.iter_mut().find(|(_, c, _)| c == &core) {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        } else {
            extra_targets.push((machine, core, vec![dir]));
        }
    };
    for group in secondary_write_groups(&state.borrow(), &job)? {
        for dir in group.worktrees {
            add_extra(group.machine_id.clone(), group.core.clone(), dir);
        }
    }
    for kind in ["remoteSessionDirectory", "remoteGitWorktree"] {
        let rows = resources(&state.borrow(), id, kind)?;
        for raw in rows {
            if let Ok(resource) = serde_json::from_str::<Value>(&raw)
                && let (Some(machine), Some(core), Some(path)) = (
                    resource["machine"].as_str(),
                    resource["core"].as_str(),
                    resource["path"].as_str(),
                )
            {
                add_extra(
                    MachineId(machine.to_owned()),
                    core.to_owned(),
                    path.to_owned(),
                );
            }
        }
    }
    if !same_core {
        let manager = job.manager_machine(state)?;
        add_extra(manager, job.manager_core.clone(), job.manager_dir.clone());
    }
    drop(add_extra);
    if !debt::offline(state, &job.plan.core).await? {
        let session_dir = if same_core {
            job.manager_dir.clone()
        } else {
            primary_copy(state, &job).await?
        };
        if !primary.contains(&session_dir) {
            primary.push(session_dir);
        }
        busy(
            state,
            &job.plan.core,
            &job.wt.primary_machine_id,
            &primary,
            Some(&job.number),
            confirmed,
        )
        .await?;
    }
    for (machine, core, dirs) in extra_targets {
        if debt::offline(state, &core).await? {
            continue;
        }
        busy(state, &core, &machine, &dirs, Some(&job.number), confirmed).await?;
    }
    Ok(())
}

async fn cleanup(state: &Shared, id: &WorktreeId) -> Step {
    let job = load(state, id)?;
    let Some(scope) = job_value(state, id, "scope")? else {
        return stop("Missing verification result");
    };
    let secondary = {
        let s = state.borrow();
        let mut q = s.store.db.prepare(
            "SELECT machine,plan FROM worktree_machine_plans p WHERE worktree=? AND is_primary=0
             AND json_extract(plan,'$.command') IS NOT NULL AND (prepare_executed=1 OR status_ready=0)
             AND NOT EXISTS(SELECT 1 FROM worktree_resources WHERE worktree=p.worktree AND kind='secondaryProjectCleaned' AND value=p.machine)"
        ).map_err(anyhow::Error::from)?;
        q.query_map([&id.0], |r| {
            Ok((MachineId(r.get(0)?), r.get::<_, String>(1)?))
        })
        .map_err(anyhow::Error::from)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(anyhow::Error::from)?
    };
    for (machine, raw) in secondary {
        let preparation: Box<worktrees::SecondaryPreparation> =
            serde_json::from_str(&raw).map_err(anyhow::Error::from)?;
        let core = preparation.plan.core.clone();
        debt::clean_remote(
            state,
            id,
            &machine,
            &core,
            &debt::Action::SecondaryProject { preparation },
        )
        .await?;
    }
    let (prepared, prepare_executed): (bool,bool) = state.borrow().store.db.query_row(
        "SELECT status_ready,prepare_executed FROM worktree_machine_plans WHERE worktree=? AND is_primary=1",
        [&id.0], |r| Ok((r.get(0)?,r.get(1)?))
    ).map_err(anyhow::Error::from)?;
    let action = debt::Action::Primary {
        plan: Box::new(job.plan),
        scope,
        interrupted: !prepared,
        prepare_executed: Some(prepare_executed),
        manager_core: job.manager_core,
        manager_dir: job.manager_dir,
    };
    if !debt::defer(
        state,
        id,
        &job.wt.primary_machine_id,
        action.primary_core(),
        &action,
    )
    .await?
    {
        debt::clean_primary(state, id, &job.wt.primary_machine_id, &action, false).await?;
    }
    let secondary_writes: Vec<SecondaryWritePlan> = draft(state, id)?
        .get("secondaryWrites")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(anyhow::Error::from)?
        .unwrap_or_default();
    for entry in secondary_writes {
        let action = debt::Action::SecondaryWrite {
            repository: entry.repository,
            scope: entry.scope,
        };
        if !debt::defer(state, id, &entry.machine_id, &entry.core, &action).await? {
            debt::clean_secondary_write(state, id, &entry.machine_id, &entry.core, &action, false)
                .await?;
        }
    }
    Ok(())
}

fn key_events(state: &Shared, job: &Job, panes: &[Pane]) -> Result<Vec<String>> {
    let mut summary = Vec::new();
    if job.session.cli_sessions.len() > 1 {
        summary.push(format!(
            "Manager handoffs: {}",
            job.session.cli_sessions.len() - 1
        ));
    }
    let names: HashMap<&str, &str> = panes
        .iter()
        .map(|p| (p.id.0.as_str(), p.name.as_str()))
        .collect();
    let profiles: HashMap<String, String> = job
        .wt
        .frozen_team
        .cli_profiles
        .iter()
        .chain(
            job.wt
                .added_roles
                .iter()
                .flat_map(|r| r.cli_profiles.iter()),
        )
        .map(|p| (p.id.0.clone(), p.config.name.clone()))
        .collect();
    let profile = |id: &str| profiles.get(id).cloned().unwrap_or_else(|| id.to_owned());
    let s = state.borrow();
    let mut stmt = s.store.db.prepare(
        "SELECT json_extract(event,'$.paneId'),json_extract(event,'$.state') FROM events
         WHERE json_extract(event,'$.kind')='paneStateChanged' AND json_extract(event,'$.state.kind')='switching' ORDER BY sequence",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (pane, raw) = row?;
        let Some(name) = names.get(pane.as_str()) else {
            continue;
        };
        let PaneState::Switching { from, to, cause } = serde_json::from_str(&raw)? else {
            continue;
        };
        let cause = match cause {
            SwitchReason::RateLimit => "Quota exhausted",
            SwitchReason::Crash => "Crash",
            SwitchReason::RepeatedFailure => "Repeated failures",
            SwitchReason::LaunchFailed => "Launch failed",
            SwitchReason::RepeatedError => "Repeated errors",
            SwitchReason::VerificationFailed => "Verification failed",
            SwitchReason::Manual => "Manual switch",
            SwitchReason::MachineMove => "Machine changed",
        };
        summary.push(format!(
            "{name} switched from {} to {} ({cause})",
            profile(&from.0),
            profile(&to.0)
        ));
    }
    for pane in panes {
        if !pane.handoff_history.is_empty() {
            summary.push(format!(
                "{} handoffs: {}",
                pane.name,
                pane.handoff_history.len()
            ));
        }
    }
    Ok(summary)
}

async fn finalize(state: &Shared, id: &WorktreeId) -> Step {
    let job = load(state, id)?;
    let manager = job.manager_machine(state)?;
    let action = debt::Action::Directory {
        path: job.manager_dir.clone(),
        manager_short: job.session.manager_short_id.clone(),
    };
    let manager_pending = debt::defer(state, id, &manager, &job.manager_core, &action).await?;
    if !manager_pending {
        let (mut peer, on) =
            connect(state, &job.manager_core, &manager, Duration::from_secs(30)).await?;
        on_machine(
            &mut peer,
            on.as_deref(),
            json!(["rm", "-rf", "--", job.manager_dir]),
            "Remove Session directory",
        )
        .await?;
    }
    for (kind, action_builder) in [
        ("remoteSessionDirectory", "session"),
        ("remoteGitWorktree", "worktree"),
    ] {
        let remote_resources = {
            let state = state.borrow();
            resources(&state, id, kind)?
        };
        for raw in remote_resources {
            let resource: Value = serde_json::from_str(&raw).map_err(anyhow::Error::from)?;
            let machine = MachineId(
                resource["machine"]
                    .as_str()
                    .with_context(|| {
                        ArchiveReason("Missing Machine for remote archive resource".into())
                    })?
                    .to_owned(),
            );
            let core = resource["core"].as_str().with_context(|| {
                ArchiveReason("Missing control plane for remote archive resource".into())
            })?;
            let path = resource["path"]
                .as_str()
                .with_context(|| ArchiveReason("Missing path for remote archive resource".into()))?
                .to_owned();
            let action = if action_builder == "session" {
                debt::Action::SessionDirectory { path }
            } else {
                debt::Action::RemoteWorktree {
                    snapshot: resource["snapshot"].as_str().map(str::to_owned),
                    repository: resource["repository"]
                        .as_str()
                        .with_context(|| {
                            ArchiveReason("Missing repository for remote review directory".into())
                        })?
                        .to_owned(),
                    path,
                }
            };
            debt::clean_remote(state, id, &machine, core, &action).await?;
        }
    }
    let trust_cores: Vec<String> = {
        let s = state.borrow();
        let mut stmt = s
            .store
            .db
            .prepare(
                "SELECT machine FROM claude_trust WHERE owner=?1
                 UNION SELECT machine FROM codex_trust WHERE owner=?1
                 ORDER BY 1",
            )
            .map_err(anyhow::Error::from)?;
        stmt.query_map([&id.0], |row| row.get(0))
            .map_err(anyhow::Error::from)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(anyhow::Error::from)?
    };
    for core in trust_cores {
        let machine = super::machine_id_for_core(&state.borrow(), &core)?;
        debt::clean_remote(
            state,
            id,
            &machine,
            &core,
            &debt::Action::Trust {
                owner: id.0.clone(),
            },
        )
        .await?;
    }
    let panes = worktree_panes(state, id)?;
    let mut draft = draft(state, id)?;
    let mut summary = key_events(state, &job, &panes)?;
    summary.extend(
        draft["kept"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned)),
    );
    let delivery_prs = ledger::frozen(&state.borrow().store.db, id)?;
    let merged = delivery_prs
        .iter()
        .any(|pr| pr.state == DeliveryPrState::Merged && pr.verified_at.is_some());
    let verified = (job.plan.plain_directory || draft["hostingVerified"] == true)
        && delivery_prs
            .iter()
            .all(|pr| pr.state != DeliveryPrState::Unknown && pr.verified_at.is_some());
    let mut record = ArchiveRecord {
        outcome_verification: Some(if verified {
            ArchiveVerification::Verified
        } else {
            ArchiveVerification::Unverified
        }),
        integration_branch: (!job.plan.integration.is_empty())
            .then(|| job.plan.integration.clone()),
        prs: delivery_prs.iter().filter_map(ledger::legacy).collect(),
        delivery_prs: Some(delivery_prs),
        reviews: None,
        session_id: job.session.id.clone(),
        archived_at: None,
        board_summary: None,
        outcome: if matches!(job.session.phase, SessionPhase::Abandoning) {
            ArchiveOutcome::Abandoned
        } else if merged {
            ArchiveOutcome::Merged
        } else if verified {
            ArchiveOutcome::ConclusionsOnly
        } else {
            ArchiveOutcome::Unknown
        },
        files: serde_json::from_value(draft.get("files").cloned().unwrap_or(json!([])))
            .map_err(anyhow::Error::from)?,
        leftovers: serde_json::from_value(draft.get("leftovers").cloned().unwrap_or(json!([])))
            .map_err(anyhow::Error::from)?,
        pending: debt::pending(&state.borrow().store.db, id)?,
        screens: serde_json::from_value(draft["screens"].take()).map_err(anyhow::Error::from)?,
        manager_screen: draft["managerScreen"].as_str().map(str::to_owned),
        summary,
    };
    let mut s = state.borrow_mut();
    let data = s.data.clone();
    let tx = s
        .store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(anyhow::Error::from)?;
    attachments::discard_drafts(&tx, &data, Some(&job.session.id))?;
    conversation::flush_pending_in(&tx, Some(&job.session.id.0))?;
    if manager_pending {
        trp::channels::retire(&tx, &job.session.manager_short_id)?;
    } else {
        trp::channels::remove(&tx, &job.session.manager_short_id)?;
    }
    tx.execute(
        "DELETE FROM manager_signals WHERE session=?",
        [&job.session.id.0],
    )
    .map_err(anyhow::Error::from)?;
    tx.execute(
        "DELETE FROM manager_turn_notices WHERE session=?",
        [&job.session.id.0],
    )
    .map_err(anyhow::Error::from)?;
    let finish_launch = format!(
        "UPDATE pane_launches SET delivery=?1,launch_generation=launch_generation+1 WHERE pane=?2 AND delivery IN {}",
        launch::Delivery::sql_in(launch::Delivery::is_unfinished)
    );
    for pane in &panes {
        trp::channels::remove(&tx, &pane.short_id)?;
        tx.execute(
            &finish_launch,
            params![launch::Delivery::Complete, pane.id.0],
        )
        .map_err(anyhow::Error::from)?;
    }
    let role_states = match draft.get_mut("roleFinalStates") {
        Some(value) => serde_json::from_value(value.take()).map_err(anyhow::Error::from)?,
        None => board_role_states(&panes),
    };
    if matches!(record.outcome, ArchiveOutcome::Abandoned) {
        crate::board::append(&tx, &record.session_id, "worktree:abandoned", |_| {
            let mut fact = BoardFact::new(
                BoardEventKind::Abandoned,
                format!("Abandoned {}", job.wt.name),
            );
            fact.packet = Some(id.0.clone());
            Ok(fact)
        })?;
    }
    tx.execute(
        "DELETE FROM worktree_observed_branches WHERE worktree=?",
        [&id.0],
    )
    .map_err(anyhow::Error::from)?;
    record.reviews = Some(dispatch::verdict::frozen(&tx, &record.session_id)?);
    append_archived(&tx, &record.session_id, &record.outcome)?;
    let frozen = freeze_board(&tx, &record.session_id, role_states)?;
    record.archived_at = Some(frozen.archived_at.clone());
    record.board_summary = Some(frozen);
    let mut wt: Worktree = store::get(&tx, "worktree", &id.0)?;
    record.leftovers.append(&mut wt.wake_leftovers);
    save_record(&tx, record)?;
    wt.archive_progress = ArchiveProgress::Completed {
        pending: debt::pending(&tx, id)?,
    };
    store::put(&tx, "worktree", &id.0, &wt)?;
    let mut session: Session = store::get(&tx, "session", &job.session.id.0)?;
    session.phase = SessionPhase::Archived;
    session.manager_state = PaneState::Closed;
    manager_transcript::stop_conversation(&tx, &mut session)?;
    put_session(&tx, &mut session)?;
    tx.execute("DELETE FROM archive_jobs WHERE worktree=?1 AND NOT EXISTS (SELECT 1 FROM archive_debts WHERE worktree=?1)", [&id.0])
        .map_err(anyhow::Error::from)?;
    #[cfg(feature = "test-support")]
    {
        let pane_refs: Vec<(String, String)> = panes
            .iter()
            .map(|pane| (pane.id.0.clone(), pane.short_id.0.clone()))
            .collect();
        verify_session_terminal(&tx, &session, &pane_refs)?;
    }
    tx.commit().map_err(anyhow::Error::from)?;
    publish(&s)?;
    Ok(())
}

pub(super) fn forget(
    tx: &rusqlite::Transaction,
    session: &SessionId,
    worktree: Option<&WorktreeId>,
) -> Result<()> {
    tx.execute(
        "DELETE FROM dispatch_reviews WHERE session_id=?",
        [&session.0],
    )?;
    tx.execute("DELETE FROM board_events WHERE session_id=?", [&session.0])?;
    tx.execute("DELETE FROM board_items WHERE session_id=?", [&session.0])?;
    tx.execute(
        "DELETE FROM offline_takeovers WHERE owner=? OR worktree=?",
        params![session.0, worktree.map(|id| &id.0)],
    )?;
    if tx.execute("DELETE FROM archive_records WHERE session=?", [&session.0])? > 0 {
        store::event(
            tx,
            &Event::DomainChanged {
                change: Change::Delete {
                    key: EntityKey::Archive {
                        session_id: session.clone(),
                    },
                },
            },
        )?;
    }
    let Some(id) = worktree else {
        tx.execute("DELETE FROM terminal_stops WHERE owner=?", [&session.0])?;
        return Ok(());
    };
    for pane in store::list::<Pane>(tx, "pane")?
        .into_iter()
        .filter(|p| p.worktree_id == *id)
    {
        for table in [
            "pane_launches",
            "pane_signals",
            "pane_requests",
            "manager_dispatches",
            "dispatch_checks",
            "pane_model_switches",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE pane=?"), [&pane.id.0])?;
        }
        tx.execute("DELETE FROM terminal_stops WHERE owner=?", [&pane.id.0])?;
        tx.execute("DELETE FROM offline_takeovers WHERE owner=?", [&pane.id.0])?;
        store::delete(tx, "pane", &pane.id.0)?;
    }
    for table in [
        "worktree_deliveries",
        "worktree_skills",
        "delivery_rework",
        "worktree_observed_branches",
        "worktree_delivery_prs",
    ] {
        tx.execute(&format!("DELETE FROM {table} WHERE worktree=?"), [&id.0])?;
    }
    tx.execute("DELETE FROM archive_jobs WHERE worktree=?1 AND NOT EXISTS(SELECT 1 FROM archive_debts WHERE worktree=?1)",[&id.0])?;
    tx.execute(
        "UPDATE archive_jobs SET record=NULL, manager_terminal=NULL WHERE worktree=?",
        [&id.0],
    )?;
    tx.execute("DELETE FROM worktree_resources WHERE worktree=?1 AND NOT EXISTS(SELECT 1 FROM archive_debts WHERE worktree=?1)",[&id.0])?;
    tx.execute("DELETE FROM preparations WHERE id=?", [&id.0])?;
    tx.execute(
        "DELETE FROM terminal_stops WHERE owner IN (?,?)",
        params![id.0, session.0],
    )?;
    store::delete(tx, "worktree", &id.0)
}

pub(super) fn get(state: &Shared, id: &SessionId) -> Result<Value, Fault> {
    let raw: Option<String> = state
        .borrow()
        .store
        .db
        .query_row(
            "SELECT record FROM archive_records WHERE session=?",
            [&id.0],
            |r| r.get(0),
        )
        .optional()
        .map_err(anyhow::Error::from)?;
    let raw = raw.ok_or_else(|| Fault::invalid("No archive record for this Session".into()))?;
    Ok(serde_json::from_str(&raw).map_err(anyhow::Error::from)?)
}

pub(super) async fn delete_leftover(state: &Shared, input: DeleteLeftover) -> Result<Value, Fault> {
    let record: ArchiveRecord =
        serde_json::from_value(get(state, &input.session_id)?).map_err(anyhow::Error::from)?;
    let item = record
        .leftovers
        .iter()
        .find(|r| r.id == input.leftover_id && r.can_delete == Some(true))
        .ok_or_else(|| Fault::invalid("No removable leftover directory found".into()))?;
    let session: Session = store::get(&state.borrow().store.db, "session", &input.session_id.0)?;
    let id = session.worktree_id.context("No matching Worktree")?;
    let job = load(state, &id)?;
    let empty_pulls = HashMap::new();
    let empty_heads = HashMap::new();
    let empty_recovered = HashMap::new();
    let wake_repo:Option<String> = state.borrow().store.db.query_row(
        "SELECT json_extract(checkout,'$.repository') FROM offline_takeovers WHERE worktree=? AND leftover=?",
        params![id.0,item.id],|row|row.get(0)).optional().map_err(anyhow::Error::from)?;
    let (target_core, scope) = if let Some(repository) = wake_repo {
        (
            identity(&state.borrow(), &item.machine_id)?,
            takeover::scope(&repository, item),
        )
    } else if item.machine_id == job.wt.primary_machine_id {
        let (worktrees, branches) = primary_write_inputs(&state.borrow(), &job, false)?;
        let scope = build_scope(&ScopeSpec {
            repository: &job.plan.repository,
            root: &job.plan.root,
            integration: &job.plan.integration,
            baseline: None,
            worktrees: &worktrees,
            branches: &branches,
            abandoning: None,
            machine_id: &job.wt.primary_machine_id,
            pulls: &empty_pulls,
            heads: &empty_heads,
            recovered: &empty_recovered,
        });
        (job.plan.core.clone(), scope)
    } else {
        let groups = secondary_write_groups(&state.borrow(), &job)?;
        let group = groups
            .into_iter()
            .find(|g| g.machine_id == item.machine_id && g.worktrees.contains(&item.path))
            .ok_or_else(|| {
                Fault::invalid("No development Machine record for leftover directory".into())
            })?;
        let scope = build_scope(&ScopeSpec {
            repository: Path::new(&group.repository),
            root: Path::new(&group.root),
            integration: &job.plan.integration,
            baseline: None,
            worktrees: &group.worktrees,
            branches: &group.branches,
            abandoning: None,
            machine_id: &group.machine_id,
            pulls: &empty_pulls,
            heads: &empty_heads,
            recovered: &empty_recovered,
        });
        (group.core, scope)
    };
    let mut argv = vec![
        "trp".to_owned(),
        "archive-discard".into(),
        scope.to_string(),
        item.path.clone(),
        item.id.clone(),
    ];
    argv.push(item.head_sha.clone().ok_or_else(|| {
        Fault::invalid("Cannot safely delete without the head recorded at abandonment".into())
    })?);
    argv.extend(item.branch.clone());
    let result = async {
        let mut peer = Peer::bounded(Duration::from_secs(30)).await?;
        let on = route(&mut peer, &target_core).await?;
        exec(&mut peer, on.as_deref(), json!(argv)).await
    }
    .await
    .map_err(|e| {
        eprintln!("Removing leftover archive directory: {e:#}");
        let text = e.to_string();
        let reason = text
            .trim()
            .strip_prefix("Machine command failed: trp: ")
            .and_then(crate::archive::discard_reason)
            .unwrap_or("Cannot delete leftover directory. Check Machine connectivity, directory status and the control plane log.");
        Fault::invalid(reason.into())
    })?;
    let mut record: ArchiveRecord =
        serde_json::from_value(get(state, &input.session_id)?).map_err(anyhow::Error::from)?;
    let changed = result.trim() == "headChanged";
    let reason = "New commits since abandonment. Nothing deleted.";
    if changed {
        if let Some(item) = record
            .leftovers
            .iter_mut()
            .find(|r| r.id == input.leftover_id)
        {
            item.reason = Some(reason.into());
        }
    } else {
        record.leftovers.retain(|r| r.id != input.leftover_id);
    }
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction().map_err(anyhow::Error::from)?;
    save_record(&tx, record)?;
    if !changed {
        tx.execute(
            "DELETE FROM offline_takeovers WHERE worktree=? AND leftover=?",
            params![id.0, input.leftover_id],
        )?;
    }
    if !changed
        && let Some(raw_draft) = tx
            .query_row(
                "SELECT record FROM archive_jobs WHERE worktree=?",
                [&id.0],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .map_err(anyhow::Error::from)?
            .flatten()
        && let Ok(mut draft_record) = serde_json::from_str::<Value>(&raw_draft)
        && let Some(list) = draft_record
            .get_mut("leftovers")
            .and_then(Value::as_array_mut)
    {
        list.retain(|entry| entry["id"].as_str() != Some(input.leftover_id.as_str()));
        tx.execute(
            "UPDATE archive_jobs SET record=? WHERE worktree=?",
            params![draft_record.to_string(), id.0],
        )
        .map_err(anyhow::Error::from)?;
    }
    tx.commit().map_err(anyhow::Error::from)?;
    publish(&s)?;
    if changed {
        return Err(Fault::invalid(reason.into()));
    }
    Ok(Value::Null)
}

fn save_record(tx: &rusqlite::Transaction, mut record: ArchiveRecord) -> Result<()> {
    if record.archived_at.is_none() {
        record.archived_at = record
            .board_summary
            .as_ref()
            .map(|board| board.archived_at.clone());
    }
    tx.execute(
        "INSERT OR REPLACE INTO archive_records(session,record) VALUES(?,?)",
        params![record.session_id.0, serde_json::to_string(&record)?],
    )?;
    let mut published = record;
    published.board_summary = None;
    store::event(
        tx,
        &Event::DomainChanged {
            change: Change::Upsert {
                entity: Box::new(Entity::Archive {
                    value: Box::new(published),
                }),
            },
        },
    )
}

pub(super) fn freeze_board(
    tx: &rusqlite::Transaction,
    session: &SessionId,
    role_final_states: Vec<BoardRoleFinalState>,
) -> Result<BoardArchiveSummary> {
    let (rev, summary) = crate::board::latest(tx, session)?;
    let mut stmt = tx.prepare(
        "SELECT json_object('rev',CAST(rev AS TEXT),'kind',kind,
                'title',json_extract(summary_after_json,'$.latestTitle'),'recordedAt',recorded_at)
         FROM board_events WHERE session_id=? AND kind IN
            ('worktreeStarted','handoffCompleted','reviewAccepted','reportAccepted','reviewApproved','reviewChangesRequested','reworkRequested',
             'prUpdated','delivered','archived','abandoned') ORDER BY rev",
    )?;
    let key_milestones = stmt
        .query_map([&session.0], |r| r.get::<_, String>(0))?
        .map(|row| Ok(serde_json::from_str::<BoardMilestone>(&row?)?))
        .collect::<Result<Vec<_>>>()?;
    Ok(BoardArchiveSummary {
        final_rev: Sequence(rev.to_string()),
        archived_at: now(tx)?,
        events_pruned: false,
        role_final_states,
        key_milestones,
        summary,
    })
}

fn board_role_states(panes: &[Pane]) -> Vec<BoardRoleFinalState> {
    panes
        .iter()
        .filter_map(|pane| {
            let role = pane.role.as_ref()?;
            let state = match &pane.state {
                PaneState::Known { activity } => match activity {
                    Activity::Idle => BoardRoleState::Idle,
                    Activity::Working => BoardRoleState::Working,
                    Activity::Done => BoardRoleState::Done,
                    Activity::Blocked { .. } => BoardRoleState::Blocked,
                },
                PaneState::Unknown { .. } => BoardRoleState::Unknown,
                PaneState::Switching { .. } => BoardRoleState::Switching,
                PaneState::Closed => BoardRoleState::Closed,
            };
            Some(BoardRoleFinalState {
                pane_id: pane.id.clone(),
                role_id: role.role_id.clone(),
                state,
            })
        })
        .collect()
}

fn append_archived(
    tx: &rusqlite::Transaction,
    session: &SessionId,
    outcome: &ArchiveOutcome,
) -> Result<()> {
    crate::board::append(tx, session, "session:archived", |_| {
        let mut fact = BoardFact::new(BoardEventKind::Archived, "Archived Session");
        fact.detail = json!(outcome).as_str().map(str::to_owned);
        Ok(fact)
    })?;
    Ok(())
}

pub(super) fn save_draft_record(tx: &rusqlite::Transaction, session: &SessionId) -> Result<()> {
    append_archived(tx, session, &ArchiveOutcome::ConclusionsOnly)?;
    let frozen = freeze_board(tx, session, vec![])?;
    save_record(
        tx,
        ArchiveRecord {
            outcome_verification: Some(ArchiveVerification::Verified),
            integration_branch: None,
            delivery_prs: Some(vec![]),
            reviews: Some(vec![]),
            session_id: session.clone(),
            archived_at: Some(frozen.archived_at.clone()),
            board_summary: Some(frozen),
            outcome: ArchiveOutcome::ConclusionsOnly,
            files: Vec::new(),
            prs: Vec::new(),
            leftovers: Vec::new(),
            pending: Vec::new(),
            screens: Vec::new(),
            manager_screen: None,
            summary: Vec::new(),
        },
    )
}

pub(super) fn read_file(state: &Shared, input: ArchiveFileRead) -> Result<Value, Fault> {
    let record: ArchiveRecord =
        serde_json::from_value(get(state, &input.session_id)?).map_err(anyhow::Error::from)?;
    let file = record
        .files
        .iter()
        .find(|f| f.id == input.file_id && f.copied)
        .ok_or_else(|| Fault::invalid("File was not copied to the control plane".into()))?;
    let number = input
        .session_id
        .0
        .strip_prefix("session:")
        .context("invalid Session ID")?;
    let bytes =
        std::fs::read(archive_dir(state, number).join(&file.id)).map_err(anyhow::Error::from)?;
    let start = (input.offset as usize).min(bytes.len());
    let limit = (input.limit as usize).clamp(1, COPY_CHUNK);
    let end = (start + limit).min(bytes.len());
    Ok(json!(FileChunk {
        base64: STANDARD.encode(&bytes[start..end]),
        next_offset: (end < bytes.len()).then_some(end as u32),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use troupe_contract::board::{BoardEventKind, BoardFact, BoardItem};

    #[tokio::test]
    async fn board_retention_runs_from_archive_completion_and_delete_forgets_owned_data()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        state.borrow_mut().read_config().unwrap();
        let (active, _) = seed_abandon_fixture(&state, dir.path(), "active", "wt:live")?;
        let (archived, wt) = seed_abandon_fixture(&state, dir.path(), "old", "wt:archived")?;
        let archived_at: i64 =
            state
                .borrow()
                .store
                .db
                .query_row("SELECT unixepoch()+60", [], |r| r.get(0))?;
        let deadline = archived_at + 30 * 86400;
        {
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            for id in [&active, &archived] {
                crate::board::append(&tx, id, "e1", |_| {
                    let mut fact = BoardFact::new(BoardEventKind::ReviewAccepted, "Review passed");
                    let item: BoardItem = serde_json::from_value(json!({
                        "sessionId":id,"itemId":"rd","title":"Implement","position":0,"state":"done","version":1,
                        "meta":{},"links":[],"createdAt":"1970-01-01","updatedAt":"1970-01-01"
                    }))?;
                    fact.item_id = Some(item.item_id.clone());
                    fact.item_after = Some(item);
                    Ok(fact)
                })?;
            }
            let pane: Pane = serde_json::from_value(json!({
                "id":"pane:retired","shortId":"p","sessionId":archived,"worktreeId":wt,
                "name":"rd","machineId":"machine:local","role":{"roleId":"role:rd","agent":"rd"},
                "state":{"kind":"closed"},"handoffHistory":[],"automaticModel":false
            }))?;
            store::put(&tx, "pane", &pane.id.0, &pane)?;
            tx.execute("INSERT INTO manager_dispatches(pane,request,status,board_item_id,previous_dispatch_id)
                        VALUES(?1,'dispatch:2','sent','rd','dispatch:1')", [&pane.id.0])?;
            let mut session: Session = store::get(&tx, "session", &archived.0)?;
            session.phase = SessionPhase::Archived;
            store::put(&tx, "session", &archived.0, &session)?;
            let mut frozen = freeze_board(&tx, &archived, board_role_states(&[pane]))?;
            frozen.archived_at = tx.query_row(
                "SELECT strftime('%Y-%m-%dT%H:%M:%fZ',?1,'unixepoch')",
                [archived_at],
                |r| r.get(0),
            )?;
            save_record(
                &tx,
                ArchiveRecord {
                    outcome_verification: None,
                    integration_branch: None,
                    delivery_prs: None,
                    reviews: None,
                    session_id: archived.clone(),
                    archived_at: None,
                    board_summary: Some(frozen),
                    outcome: ArchiveOutcome::Merged,
                    files: vec![],
                    prs: vec![],
                    leftovers: vec![],
                    pending: vec![],
                    screens: vec![],
                    manager_screen: None,
                    summary: vec!["Result".into()],
                },
            )?;
            tx.commit()?;
            s.store.prune_events(deadline - 1)?;
            assert_eq!(crate::board::latest(&s.store.db, &archived)?.0, 1);
        }
        let before = get(&state, &archived).unwrap();
        assert_eq!(before["boardSummary"]["eventsPruned"], false);
        for now in [deadline, deadline + 1] {
            state.borrow_mut().store.prune_events(now)?;
            let after = get(&state, &archived).unwrap();
            assert_eq!(after["boardSummary"]["eventsPruned"], true);
            assert_eq!(after["boardSummary"]["finalRev"], "1");
            assert_eq!(
                after["boardSummary"]["keyMilestones"][0]["title"],
                "Review passed"
            );
            assert_eq!(
                after["boardSummary"]["roleFinalStates"][0]["roleId"],
                "role:rd"
            );
            assert_eq!(after["boardSummary"]["summary"]["doneCount"], 1);
            assert_eq!(after["summary"], json!(["Result"]));
            let s = state.borrow();
            assert_eq!(crate::board::latest(&s.store.db, &active)?.0, 1);
            assert_eq!(crate::board::latest(&s.store.db, &archived)?.0, 0);
            assert_eq!(
                crate::board::items(&s.store.db, &archived)?[0].title,
                "Implement"
            );
            assert!(!store::raw_archives(&s.store.db)?[0].contains("boardSummary"));
        }
        {
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            assert!(
                crate::board::append(&tx, &archived, "later", |_| {
                    Ok(BoardFact::new(BoardEventKind::Reported, "Late"))
                })
                .is_err()
            );
        }
        request(&state, "session.delete", json!({"id":archived}))
            .await
            .unwrap();
        assert!(get(&state, &archived).is_err());
        let s = state.borrow();
        assert!(crate::board::items(&s.store.db, &archived)?.is_empty());
        let count: i64 = s.store.db.query_row(
            "SELECT count(*) FROM manager_dispatches WHERE pane='pane:retired'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(count, 0);
        assert_eq!(crate::board::items(&s.store.db, &active)?.len(), 1);
        Ok(())
    }

    #[test]
    fn reap_protects_live_pids_only_on_the_selected_route() {
        let mut inventory = json!({"machines":[{"name":"east","id":"expected","state":"connected"}],"terminals":[
            {"address":"a","state":"live","pid":2},
            {"address":"east/a","state":"live","pid":3},
            {"address":"east/b/c","state":"live","pid":null},
            {"address":"east/d","state":"finished","pid":null},
            {"address":"eastward/a","state":"live","pid":null}
        ]});
        assert_eq!(live_terminal_pids(&inventory, None, "local").unwrap(), [2]);
        assert_eq!(
            live_terminal_pids(&inventory, Some("east"), "expected").unwrap(),
            [3]
        );
        inventory["terminals"][1]["pid"] = Value::Null;
        assert!(live_terminal_pids(&inventory, Some("east"), "expected").is_err());
        assert_eq!(live_terminal_pids(&inventory, None, "local").unwrap(), [2]);
    }

    const REAP_INVENTORY_GUARD: &str = "live_terminal_pids must fail and skip archive-reap for a disconnected remote, a core ID mismatch or an unfinished terminal without a PID";

    #[test]
    fn reap_requires_a_connected_matching_remote_inventory() {
        for machines in [
            json!([{"name":"east","id":"expected","state":"connecting"}]),
            json!([{"name":"east","id":"expected","state":"unreachable"}]),
            json!([{"name":"west","id":"expected","state":"connected"}]),
            json!([{"name":"east","state":"connected"}]),
            json!([{"name":"east","id":"another","state":"connected"}]),
            json!([]),
            Value::Null,
        ] {
            let inventory = json!({"machines": machines, "terminals":[]});
            assert!(
                live_terminal_pids(&inventory, Some("east"), "expected").is_err(),
                "{REAP_INVENTORY_GUARD}; terminal inventory {inventory}"
            );
        }
        let inventory = json!({"machines":[{"name":"east","id":"expected","state":"connected"}],"terminals":[]});
        assert!(
            live_terminal_pids(&inventory, Some("east"), "expected")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn reap_requires_a_pid_for_every_non_finished_terminal_on_the_target() {
        let mut inventory = json!({"machines":[{"name":"east","id":"expected","state":"connected"}],"terminals":[
            {"address":"east/a","state":"spawn_pending","pid":null}
        ]});
        assert!(
            live_terminal_pids(&inventory, Some("east"), "expected").is_err(),
            "{REAP_INVENTORY_GUARD}"
        );
        inventory["terminals"][0]["pid"] = json!(37);
        assert_eq!(
            live_terminal_pids(&inventory, Some("east"), "expected").unwrap(),
            [37]
        );
    }

    #[test]
    fn busy_reason_limits_the_list_and_supports_older_machines() {
        let mut rows: Vec<_> = (1..=6)
            .map(|pid| ArchiveHolder {
                machine_id: MachineId("machine:local".into()),
                cwd: "/dir".into(),
                pid,
                started: None,
                command: None,
            })
            .collect();
        rows[0].command = Some("sleep 300".into());
        rows[1].command = Some(" ".into());
        let first = "Processes still using these directories: /dir (process 1: sleep 300), /dir (process 2)";
        assert_eq!(busy_reason(&rows[..2]), first);
        assert_eq!(
            busy_reason(&rows),
            format!(
                "{first}, /dir (process 3), /dir (process 4), /dir (process 5) (6 processes total)"
            )
        );
    }

    #[test]
    fn confirmation_is_scoped_to_the_pause_machine_and_process_start() {
        let machine = MachineId("machine:one".into());
        let target = ArchiveStopHolder {
            machine_id: machine.clone(),
            pid: 42,
            started: "12:34".into(),
        };
        let row = ArchiveHolder {
            machine_id: machine.clone(),
            pid: 42,
            cwd: "/dir".into(),
            command: None,
            started: Some(target.started.clone()),
        };
        let progress = ArchiveProgress::Blocked {
            step: ArchiveStep::CheckDirectories,
            reason: "busy".into(),
            waiting_machine_id: None,
            holders: vec![row.clone()],
        };
        let requested = [target.clone(), target.clone()];
        let confirmed = confirmed_holders(&progress, &requested).unwrap();
        assert_eq!(confirmed, std::slice::from_ref(&target));
        assert_eq!(
            cleanup_argv(&machine, std::slice::from_ref(&row), None, &confirmed).unwrap(),
            ["trp", "archive-stop-holders", "--target", "42:12:34"]
        );
        let other = MachineId("machine:two".into());
        let other_machine = ArchiveStopHolder {
            machine_id: other.clone(),
            ..target.clone()
        };
        let reused = ArchiveStopHolder {
            started: "12:35".into(),
            ..target.clone()
        };
        for invalid in [
            other_machine,
            reused,
            ArchiveStopHolder {
                pid: 7,
                ..target.clone()
            },
        ] {
            assert!(confirmed_holders(&progress, &[target.clone(), invalid]).is_err());
        }
        assert!(confirmed_holders(&ArchiveProgress::NotStarted, &confirmed).is_err());
        assert!(cleanup_argv(&other, std::slice::from_ref(&row), None, &confirmed).is_none());
        assert!(cleanup_argv(&machine, &[], None, &confirmed).is_none());
        for started in [None, Some("12:35".into())] {
            assert!(
                cleanup_argv(
                    &machine,
                    &[ArchiveHolder {
                        started,
                        ..row.clone()
                    }],
                    Some("number"),
                    &confirmed
                )
                .is_none()
            );
        }
    }

    #[test]
    fn archive_exposes_only_known_reasons() {
        let internal = Stop::from(Fault::invalid(
            "No such file or directory (os error 2)".into(),
        ));
        assert_eq!(
            internal.reason,
            "This step failed. See the control plane log for details."
        );
        let known = Stop::from(Fault::invalid(
            "Only delivered Sessions can be archived".into(),
        ));
        assert_eq!(known.reason, "Only delivered Sessions can be archived");
        assert_eq!(readable(&anyhow::anyhow!("raw stderr")), ARCHIVE_ERROR);
        let reason =
            anyhow::anyhow!("raw stderr").context(ArchiveReason("Check interrupted setup".into()));
        assert_eq!(readable(&reason), "Check interrupted setup");
        let waiting = anyhow::anyhow!("raw stderr").context(WaitingForMachine {
            machine: MachineId("machine:worker".into()),
            name: "Worker".into(),
        });
        assert_eq!(readable(&waiting), "Waiting for Worker to reconnect");
        let blocked = Stop::from(waiting);
        assert_eq!(blocked.machine.unwrap().0, "machine:worker");
        assert_eq!(blocked.reason, "Waiting for Worker to reconnect");
        assert_eq!(
            crate::archive::discard_reason("Original directory replaced"),
            Some("Original directory replaced")
        );
        assert_eq!(
            crate::archive::discard_reason("Original directory replaced\nraw stderr"),
            None
        );
    }

    #[tokio::test]
    async fn missing_archive_inventory_preserves_the_blocked_step_and_reason() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        state.borrow_mut().read_config().unwrap();
        let (_, id) = seed_abandon_fixture(&state, dir.path(), "missing", "wt:missing")?;
        for (step, message) in [
            (ArchiveStep::Cleanup, "Missing verification result"),
            (
                ArchiveStep::StopTerminals,
                "Missing list of terminals to stop. Retry archival.",
            ),
        ] {
            let expected = json!(step);
            set_progress(&state, &id, ArchiveProgress::Running { step })?;
            run(&state, &id, vec![]).await?;
            let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &id.0)?;
            let ArchiveProgress::Blocked { step, reason, .. } = wt.archive_progress else {
                panic!("Missing inventory must block archival before cleanup");
            };
            assert_eq!(json!(step), expected);
            assert_eq!(reason, message);
        }
        Ok(())
    }

    fn seed_abandon_fixture(
        state: &Shared,
        repo: &Path,
        number: &str,
        wt_id: &str,
    ) -> Result<(SessionId, WorktreeId)> {
        let project = state
            .borrow_mut()
            .accepted
            .run(
                crate::config::Kind::Project,
                "create",
                &json!({
                    "name": format!("Plain-{number}"),
                    "primaryMachineId": "machine:local",
                    "repositories": [{"machineId": "machine:local", "path": repo}]
                }),
            )
            .map_err(|f| anyhow::anyhow!(f.message))?;
        let project_id = project["id"].as_str().unwrap().to_owned();
        let team = state
            .borrow_mut()
            .accepted
            .run(
                crate::config::Kind::Team,
                "create",
                &json!({
                    "projectId": project_id,
                    "config": {"name": format!("Team-{number}"), "roles": []}
                }),
            )
            .map_err(|f| anyhow::anyhow!(f.message))?;
        let team_id = TeamId(team["id"].as_str().unwrap().to_owned());
        let frozen = state
            .borrow()
            .accepted
            .freeze_team(&team_id.0, &project_id)
            .map_err(|f| anyhow::anyhow!(f.message))?;
        let session_id = SessionId(format!("session:{number}"));
        let worktree_id = WorktreeId(wt_id.into());
        let session = Session {
            id: session_id.clone(),
            manager_id: ManagerId("manager:test".into()),
            name: "test".into(),
            phase: SessionPhase::Executing,
            team_id,
            worktree_id: Some(worktree_id.clone()),
            manager_short_id: ShortId(format!("s{number}")),
            manual_profile_id: None,
            manager_machine_id: None,
            manager_terminal: None,
            transfer_progress: None,
            conversation_state: ConversationState::Ready,
            queued_messages: vec![],
            queue_paused: false,
            context_usage: None,
            quota_limit: None,
            reply_started_at: None,
            last_activity_at: None,
            manager_state: PaneState::Known {
                activity: Activity::Idle,
            },
            current_profile_id: None,
            cli_sessions: vec![],
        };
        let wt = Worktree {
            id: worktree_id.clone(),
            session_id: session_id.clone(),
            name: "task".into(),
            primary_machine_id: MachineId("machine:local".into()),
            frozen_team: frozen,
            added_roles: vec![],
            activity: Activity::Working,
            seen_at: None,
            prepare_terminal: None,
            layout: None,
            delivery_branches: vec![],
            wake_leftovers: vec![],
            archive_progress: ArchiveProgress::NotStarted,
        };
        let plan = Plan {
            control_id: String::new(),
            number: number.into(),
            name: "task".into(),
            project_dir: format!("Plain-{number}"),
            core: "local".into(),
            repository: repo.to_path_buf(),
            root: std::path::PathBuf::new(),
            integration: String::new(),
            baseline: None,
            agents: vec!["rd".into()],
            command: None,
            cleanup: None,
            plain_directory: false,
        };
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        tx.execute(
            "INSERT INTO session_locations(id,project,machine,directory) VALUES(?,?,?,?)",
            params![session_id.0, project_id, "local", "/runs/test"],
        )?;
        tx.execute(
            "INSERT INTO worktree_machine_plans(worktree,machine,session,is_primary,plan,status_ready) VALUES(?,'machine:local',?,1,?,0)",
            params![worktree_id.0, session_id.0, json!(plan).to_string()],
        )?;
        store::put(&tx, "session", &session_id.0, &session)?;
        store::put(&tx, "worktree", &worktree_id.0, &wt)?;
        tx.commit()?;
        Ok((session_id, worktree_id))
    }

    #[test]
    fn abandon_reloads_fresh_state_after_await_without_overwriting_prepare_terminal_or_running_archive()
     {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let local = tokio::task::LocalSet::new();
        local.block_on(&runtime, async {
            let dir = tempfile::tempdir().unwrap();
            crate::config::install_defaults(&dir.path().join("config")).unwrap();
            let state = crate::control::test_state(dir.path()).unwrap();
            let repo = dir.path().join("vault");
            std::fs::create_dir_all(&repo).unwrap();

            let (session1, wt1) =
                seed_abandon_fixture(&state, &repo, "00000000000000000000000000000001", "wt:one")
                    .unwrap();
            let injected_terminal = Terminal {
                machine_id: MachineId("machine:local".into()),
                hc_terminal_id: "t-prepare-99".into(),
            };
            let (returned, should_spawn) =
                abandon_with_probe(&state, &wt1, false, &[], |_, _, _| {
                    let state = state.clone();
                    let session1 = session1.clone();
                    let wt1 = wt1.clone();
                    let injected_terminal = injected_terminal.clone();
                    async move {
                        tokio::task::yield_now().await;
                        let mut s = state.borrow_mut();
                        let tx = s.store.db.transaction().unwrap();
                        let mut wt: Worktree = store::get(&tx, "worktree", &wt1.0).unwrap();
                        wt.prepare_terminal = Some(injected_terminal);
                        store::put(&tx, "worktree", &wt1.0, &wt).unwrap();
                        let mut session: Session = store::get(&tx, "session", &session1.0).unwrap();
                        session.cli_sessions.push(CliSession {
                            cli: Cli::Agy,
                            session_id: "cli-sess-1".into(),
                            flags: Vec::new(),
                        });
                        store::put(&tx, "session", &session1.0, &session).unwrap();
                        tx.commit().unwrap();
                        true
                    }
                })
                .await
                .unwrap();
            assert!(
                should_spawn.is_some(),
                "abandon must preserve Worktree and Session updates across await"
            );
            assert_eq!(
                returned
                    .prepare_terminal
                    .as_ref()
                    .map(|t| &t.hc_terminal_id),
                Some(&injected_terminal.hc_terminal_id),
                "abandon lost prepare_terminal across await"
            );
            assert!(
                matches!(
                    returned.archive_progress,
                    ArchiveProgress::Running {
                        step: ArchiveStep::Preflight
                    }
                ),
                "{:?}",
                returned.archive_progress
            );
            let persisted_session: Session =
                store::get(&state.borrow().store.db, "session", &session1.0).unwrap();
            assert_eq!(
                persisted_session.cli_sessions.len(),
                1,
                "abandon lost cli_sessions across await"
            );
            let persisted_plan: Plan = serde_json::from_str(
                &state
                    .borrow()
                    .store
                    .db
                    .query_row("SELECT plan FROM preparations WHERE id=?", [&wt1.0], |r| {
                        r.get::<_, String>(0)
                    })
                    .unwrap(),
            )
            .unwrap();
            assert!(persisted_plan.plain_directory);

            let (_session2, wt2) =
                seed_abandon_fixture(&state, &repo, "00000000000000000000000000000002", "wt:two")
                    .unwrap();
            let (returned2, should_spawn2) =
                abandon_with_probe(&state, &wt2, false, &[], |_, _, _| {
                    let state = state.clone();
                    let wt2 = wt2.clone();
                    async move {
                        tokio::task::yield_now().await;
                        let mut s = state.borrow_mut();
                        let tx = s.store.db.transaction().unwrap();
                        let mut wt: Worktree = store::get(&tx, "worktree", &wt2.0).unwrap();
                        wt.archive_progress = ArchiveProgress::Running {
                            step: ArchiveStep::StopManager,
                        };
                        store::put(&tx, "worktree", &wt2.0, &wt).unwrap();
                        tx.commit().unwrap();
                        true
                    }
                })
                .await
                .unwrap();
            assert!(
                should_spawn2.is_none(),
                "abandon must not respawn a running task after await"
            );
            assert!(
                matches!(
                    returned2.archive_progress,
                    ArchiveProgress::Running {
                        step: ArchiveStep::StopManager
                    }
                ),
                "abandon overwrote Worktree or Session updates across await: {:?}",
                returned2.archive_progress
            );

            let (session3, wt3) = seed_abandon_fixture(
                &state,
                &repo,
                "00000000000000000000000000000003",
                "wt:three",
            )
            .unwrap();
            let err = abandon_with_probe(&state, &wt3, false, &[], |_, _, _| {
                let state = state.clone();
                let session3 = session3.clone();
                let wt3 = wt3.clone();
                async move {
                    tokio::task::yield_now().await;
                    let mut s = state.borrow_mut();
                    let tx = s.store.db.transaction().unwrap();
                    let mut session: Session = store::get(&tx, "session", &session3.0).unwrap();
                    session.phase = SessionPhase::Delivered;
                    store::put(&tx, "session", &session3.0, &session).unwrap();
                    let mut wt: Worktree = store::get(&tx, "worktree", &wt3.0).unwrap();
                    wt.archive_progress = ArchiveProgress::Blocked {
                        step: ArchiveStep::Cleanup,
                        reason: "cleaning".into(),
                        waiting_machine_id: None,
                        holders: Vec::new(),
                    };
                    store::put(&tx, "worktree", &wt3.0, &wt).unwrap();
                    tx.commit().unwrap();
                    true
                }
            })
            .await
            .expect_err("abandon must preserve Worktree and Session updates across await");
            assert_eq!(err.message, "Archive cleanup has started");
        });
    }
}
