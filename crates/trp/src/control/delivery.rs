#[path = "delivery/ledger.rs"]
pub(super) mod ledger;
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use troupe_contract::{
    board::{
        BoardEventKind, BoardFact, BoardItem, BoardLink, BoardLinkKind, BoardReference,
        BoardReferenceKind,
    },
    errors::DeliveryRejected,
};

const PERIOD_SECS: u64 = 60;
const CI_PERIOD_SECS: u64 = 15;

#[derive(serde::Deserialize)]
struct Checked {
    path: String,
    size: u64,
    problem: Option<String>,
}

pub(super) async fn deliver(
    state: &Shared,
    session_id: &str,
    input: &Value,
) -> Result<Value, Fault> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        files: Vec<String>,
    }
    let Input { files } = decode(input.clone())?;
    let session: Session = store::get(&state.borrow().store.db, "session", session_id)?;
    let worktree_id = session
        .worktree_id
        .clone()
        .ok_or_else(|| Fault::invalid("Session has no Worktree yet".into()))?;
    let open =
        |phase: &SessionPhase| matches!(phase, SessionPhase::Executing | SessionPhase::Delivered);
    if !open(&session.phase) {
        return Err(Fault::invalid(
            "Only running or delivered Sessions can submit result files".into(),
        ));
    }
    if files.is_empty() {
        return Err(Fault::invalid("Provide at least one result file".into()));
    }
    let terminal = session
        .manager_terminal
        .clone()
        .ok_or_else(|| Fault::invalid("Manager terminal missing".into()))?;
    let core = identity(&state.borrow(), &terminal.machine_id)?;
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    let on = route(&mut peer, &core).await?;
    let mut argv = vec![json!("trp"), json!("conclusion-files")];
    argv.extend(files.iter().map(|f| json!(f)));
    let output = exec(&mut peer, on.as_deref(), json!(argv)).await?;
    let checked: Vec<Checked> = serde_json::from_str(&output).map_err(anyhow::Error::from)?;
    let rejected: Vec<(&str, &str)> = checked
        .iter()
        .filter_map(|c| Some((c.path.as_str(), c.problem.as_deref()?)))
        .collect();
    if !rejected.is_empty() {
        let reason = rejected
            .iter()
            .map(|(path, problem)| format!("{path} {problem}"))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(Fault {
            subject: None,
            code: 1005,
            message: format!("Cannot deliver result file: {reason}"),
            data: Some(json!(DeliveryRejected {
                worktree_id,
                reason,
                files: rejected.iter().map(|(path, _)| path.to_string()).collect(),
            })),
        });
    }
    let manager = state.borrow().accepted.manager(&session.manager_id.0)?;
    let project = state.borrow().accepted.project(&manager.project_id.0)?;
    let manager_dir: String = state
        .borrow()
        .store
        .db
        .query_row(
            "SELECT directory FROM session_locations WHERE id=?",
            [&session.id.0],
            |row| row.get(0),
        )
        .map_err(anyhow::Error::from)?;
    let delivered_paths: Vec<String> = checked.iter().map(|c| c.path.clone()).collect();
    let synced_artifacts = artifacts::sync_delivered(
        state,
        &mut peer,
        on.as_deref(),
        &session.id,
        &manager_dir,
        &delivered_paths,
    )
    .await?;
    let mut branches = task_checkouts::other_branches(
        &state.borrow(),
        &worktree_id,
        &project.config.primary_machine_id,
    )?;
    let mut observed = None;
    if !branches.is_empty() {
        let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &worktree_id.0)?;
        let names = branches
            .iter()
            .map(|b| b.branch.clone())
            .collect::<Vec<_>>();
        let probe =
            probe_pull_requests(state, &project, Some(&terminal.machine_id), &names, false).await?;
        branches.retain(|b| {
            if let Some(prs) = probe.as_ref().and_then(|p| p["pullRequests"].as_object()) {
                !prs.contains_key(&b.branch)
            } else {
                !wt.delivery_branches.iter().any(|pr| pr.branch == b.branch)
            }
        });
        task_checkouts::recover_deliveries(state, &worktree_id, &project, branches).await?;
        observed = probe.map(|result| (names, result));
    }
    let mut s = state.borrow_mut();
    let tx = s
        .store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut session: Session = store::get(&tx, "session", session_id)?;
    if !open(&session.phase) {
        return Err(Fault::invalid(
            "Only running or delivered Sessions can submit result files".into(),
        ));
    }
    if let Some((names, result)) = observed
        && result["access"] == "ready"
        && result["allPullRequests"].is_array()
    {
        let wt: Worktree = store::get(&tx, "worktree", &worktree_id.0)?;
        ledger::record(
            &tx,
            &wt,
            &project.config.hosting_url,
            &names,
            &result,
            &BTreeMap::new(),
        )?;
    }
    let files: Vec<Value> = checked
        .iter()
        .map(|c| {
            let mut row = json!({"path":c.path,"size":c.size});
            if let Some(artifact) = synced_artifacts.get(&c.path) {
                row["artifact"] = json!(artifact);
            }
            row
        })
        .collect();
    tx.execute(
        "INSERT OR REPLACE INTO worktree_deliveries(worktree,files) VALUES(?,?)",
        params![worktree_id.0, json!(files).to_string()],
    )
    .map_err(anyhow::Error::from)?;
    if matches!(session.phase, SessionPhase::Executing) {
        mark_delivered(
            &tx,
            &mut session,
            "Conclusion files delivered",
            checked
                .iter()
                .map(|file| BoardReference {
                    kind: BoardReferenceKind::ArtifactRef,
                    label: Path::new(&file.path)
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    source: terminal.machine_id.0.clone(),
                    value: file.path.clone(),
                    available: true,
                })
                .collect(),
        )?;
    }
    let wt: Worktree = store::get(&tx, "worktree", &worktree_id.0)?;
    tx.commit().map_err(anyhow::Error::from)?;
    publish(&s)?;
    Ok(json!(wt))
}

fn poll_period(db: &rusqlite::Connection, explicit: Option<u64>) -> Result<u64> {
    if let Some(period) = explicit {
        return Ok(period);
    }
    let running: bool = db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM runtime_entities w
            JOIN runtime_entities s ON s.kind='session' AND s.id=json_extract(w.value,'$.sessionId')
            JOIN json_each(w.value,'$.deliveryBranches') pr
            WHERE w.kind='worktree' AND json_extract(s.value,'$.phase') IN ('executing','delivered')
              AND json_extract(w.value,'$.archiveProgress.status')='notStarted'
              AND json_extract(pr.value,'$.state')='open' AND json_extract(pr.value,'$.ciStatus')='running'
         )", [], |row| row.get(0),
    )?;
    Ok(if running { CI_PERIOD_SECS } else { PERIOD_SECS })
}

pub(super) fn start(state: &Shared) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        let explicit = std::env::var("TROUPE_DELIVERY_CHECK_SECS")
            .ok()
            .and_then(|v| v.parse().ok());
        loop {
            if let Err(error) = refresh(&state, None).await {
                eprintln!("Delivery PR status: {}", error.message);
            }
            let period = poll_period(&state.borrow().store.db, explicit).unwrap_or_else(|error| {
                eprintln!("Delivery CI status: {error:#}");
                PERIOD_SECS
            });
            tokio::time::sleep(Duration::from_secs(period)).await;
        }
    });
}

pub(super) async fn check(state: &Shared, id: ProjectId) -> Result<Value, Fault> {
    state.borrow().accepted.require_open_project(&id.0)?;
    refresh(state, Some(&id)).await?;
    Ok(json!(state.borrow().accepted.require_open_project(&id.0)?))
}

fn diagnostic_rank(access: Option<&str>) -> u8 {
    match access {
        Some("loginRequired") => 3,
        Some("failed") => 2,
        Some("missing") => 1,
        _ => 0,
    }
}

fn probe_candidates(
    state: &State,
    project: &Project,
    preferred_machine: Option<&MachineId>,
    host: &str,
) -> Result<Vec<String>> {
    let db = &state.store.db;
    let mut cores = Vec::new();
    let mut push_core = |core: Option<String>| {
        if let Some(core) = core
            && !core.is_empty()
            && !cores.contains(&core)
        {
            cores.push(core);
        }
    };
    if let Some(machine) = preferred_machine {
        push_core(crate::db::machine_core(db, machine)?);
    }
    push_core(crate::db::machine_core(
        db,
        &project.config.primary_machine_id,
    )?);
    let machines = state.store.machines()?;
    for machine in &machines {
        if matches!(machine.connection, Connection::Offline) {
            continue;
        }
        let logged_in = machine.tool_health.iter().any(|item| {
            item.host.eq_ignore_ascii_case(host) && matches!(item.status, LoginStatus::LoggedIn)
        });
        if logged_in {
            push_core(machine.hc_machine_id.clone());
        }
    }
    for machine in &machines {
        if !matches!(machine.connection, Connection::Offline) {
            push_core(machine.hc_machine_id.clone());
        }
    }
    Ok(cores)
}

const PROBE_EXEC_TIMEOUT_SECS: u64 = 25;
const PROBE_PEER_TIMEOUT: Duration = Duration::from_secs(30);

fn build_probe_exec_params(on: Option<&str>, argv: &Value) -> Value {
    json!({
        "on": on,
        "argv": argv,
        "timeout": PROBE_EXEC_TIMEOUT_SECS,
    })
}

async fn probe_on_candidate(state: &Shared, core: &str, argv: &Value) -> Result<Option<String>> {
    let mut peer = Peer::bounded(PROBE_PEER_TIMEOUT).await?;
    let on = match available_route(state, &mut peer, core).await? {
        MachineRoute::Address(on) => on,
        MachineRoute::Unavailable => return Ok(None),
    };
    let output = exec_output(
        peer.call("machine.exec", build_probe_exec_params(on.as_deref(), argv))
            .await?,
    )?;
    Ok(Some(output))
}

pub(super) async fn probe_pull_requests(
    state: &Shared,
    project: &Project,
    preferred_machine: Option<&MachineId>,
    branches: &[String],
    close: bool,
) -> Result<Option<Value>> {
    probe_action(
        state,
        project,
        preferred_machine,
        branches,
        if close {
            "close-delivery"
        } else {
            "probe-delivery"
        },
    )
    .await
}

async fn probe_action(
    state: &Shared,
    project: &Project,
    preferred_machine: Option<&MachineId>,
    branches: &[String],
    action: &str,
) -> Result<Option<Value>> {
    let Some((host, path)) = crate::delivery_probe::remote(&project.config.hosting_url) else {
        return Ok(None);
    };
    let mut argv = vec![
        json!("trp"),
        json!("probe-login"),
        json!(action),
        json!(host),
        json!(path),
    ];
    argv.extend(branches.iter().map(|b| json!(b)));
    let argv = json!(argv);
    let mut candidates = probe_candidates(&state.borrow(), project, preferred_machine, &host)?;
    if let Ok(mut status_peer) = Peer::bounded(Duration::from_secs(5)).await
        && let Ok(status) = status_peer.call("server.status", json!({})).await
        && let Some(local) = status["core"]["id"].as_str()
        && !candidates.iter().any(|core| core == local)
    {
        candidates.push(local.to_owned());
    }
    let mut best_failure: Option<Value> = None;
    let mut last_error: Option<anyhow::Error> = None;
    for core in candidates {
        if !state.borrow().accepted.is_project_open(&project.id.0) {
            return Ok(None);
        }
        let output = match probe_on_candidate(state, &core, &argv).await {
            Ok(Some(output)) => output,
            Ok(None) => continue,
            Err(error) => {
                last_error = Some(error);
                continue;
            }
        };
        let parsed: Value = match serde_json::from_str(&output) {
            Ok(parsed) => parsed,
            Err(error) => {
                last_error = Some(error.into());
                continue;
            }
        };
        let ready = parsed["access"] == "ready"
            && (branches.is_empty() || parsed["pullRequests"].is_object());
        if ready {
            return Ok(Some(parsed));
        }
        let replace = match &best_failure {
            None => true,
            Some(current) => {
                diagnostic_rank(parsed["access"].as_str())
                    > diagnostic_rank(current["access"].as_str())
            }
        };
        if replace {
            best_failure = Some(parsed);
        }
    }
    if let Some(failure) = best_failure {
        return Ok(Some(failure));
    }
    if let Some(error) = last_error {
        return Err(error);
    }
    Ok(Some(json!({"access": "failed"})))
}

pub(super) async fn verify_missing(
    state: &Shared,
    project: &Project,
    preferred: Option<&MachineId>,
    probe: &mut Value,
    numbers: BTreeSet<u64>,
    close: bool,
) -> bool {
    if probe["access"] != "ready" || !probe["allPullRequests"].is_array() {
        return false;
    }
    let seen: BTreeSet<_> = probe["allPullRequests"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|pr| pr["number"].as_u64())
        .collect();
    let missing: Vec<_> = numbers.difference(&seen).map(u64::to_string).collect();
    if missing.is_empty() {
        return true;
    }
    let action = if close {
        "close-delivery-prs"
    } else {
        "probe-delivery-prs"
    };
    let Ok(Some(direct)) = probe_action(state, project, preferred, &missing, action).await else {
        return false;
    };
    let Some(found) = direct["allPullRequests"].as_array() else {
        return false;
    };
    if direct["access"] != "ready" {
        return false;
    }
    let rows = probe["allPullRequests"].as_array_mut().unwrap();
    rows.extend(found.iter().cloned());
    probe["pullRequests"] = crate::delivery_probe::branch_requests(rows);
    missing.len() == found.len()
}

struct Bound {
    worktree: WorktreeId,
    integration: String,
    branches: Vec<String>,
    checkouts: Vec<Checkout>,
    owners: BTreeMap<String, String>,
    known: Vec<String>,
}

#[derive(Clone, PartialEq)]
struct Checkout {
    pane: String,
    core: String,
    directory: String,
}

fn writer_checkouts(
    db: &rusqlite::Connection,
    wt: &Worktree,
    plan: &crate::prepare::Plan,
) -> Result<Vec<Checkout>> {
    let mut checkouts = Vec::new();
    if plan.plain_directory {
        return Ok(checkouts);
    }
    let team = panes::working_team(wt)?;
    let mut query = db.prepare(
        "SELECT p.value, c.machine, c.directory FROM runtime_entities p
         LEFT JOIN pane_machine_checkouts c ON c.worktree=?1 AND c.pane=p.id AND c.branch IS NOT NULL
         WHERE p.kind='pane' AND json_extract(p.value,'$.worktreeId')=?1
         AND json_extract(p.value,'$.state.kind')<>'closed' ORDER BY p.id,c.rowid")?;
    let mut rows = query.query([&wt.id.0])?;
    while let Some(row) = rows.next()? {
        let pane: Pane = serde_json::from_str(&row.get::<_, String>(0)?)?;
        let Some(role) = &pane.role else { continue };
        if !team
            .roles
            .iter()
            .any(|r| r.id == role.role_id && launch::in_worktree(r))
        {
            continue;
        }
        let Some(core) = crate::db::machine_core(db, &pane.machine_id)? else {
            continue;
        };
        let machine: Option<String> = row.get(1)?;
        let directory = match machine {
            Some(id)
                if crate::db::machine_core(db, &MachineId(id.clone()))?.as_ref() == Some(&core) =>
            {
                row.get(2)?
            }
            _ if plan.core == core && plan.agents.contains(&pane.name) => plan
                .agent_worktree(&pane.name)
                .to_string_lossy()
                .into_owned(),
            _ => continue,
        };
        let checkout = Checkout {
            pane: pane.id.0,
            core,
            directory,
        };
        if !checkouts.contains(&checkout) {
            checkouts.push(checkout);
        }
    }
    Ok(checkouts)
}

async fn checked_out_branch(state: &Shared, checkout: &Checkout) -> Result<Option<String>> {
    let mut peer = Peer::bounded(Duration::from_secs(3)).await?;
    let MachineRoute::Address(on) = available_route(state, &mut peer, &checkout.core).await? else {
        return Ok(None);
    };
    let output = exec_output(peer.call("machine.exec",json!({
        "on":on, "argv":["git","-C",checkout.directory,"symbolic-ref","--quiet","HEAD"], "timeout":2
    })).await?)?;
    Ok(output
        .trim_end_matches(['\r', '\n'])
        .strip_prefix("refs/heads/")
        .filter(|name| !crate::prepare::invalid_branch_name(name))
        .map(str::to_owned))
}

fn remember_branch(
    db: &rusqlite::Connection,
    id: &WorktreeId,
    pane: &str,
    branch: &str,
) -> Result<()> {
    db.execute("INSERT INTO worktree_observed_branches(worktree,branch,pane,observed_at)
        VALUES(?,?,?,?) ON CONFLICT(worktree,branch) DO UPDATE SET pane=excluded.pane,observed_at=excluded.observed_at",
        params![id.0,branch,pane,crate::board::timestamp(db)?])?;
    Ok(())
}

pub(super) async fn report_branch(
    state: &Shared,
    pane: &Pane,
    project: &Project,
) -> Option<String> {
    let bound = tracked_worktrees(&state.borrow().store.db, &project.id).ok()?;
    let current = bound.iter().find(|b| b.worktree == pane.worktree_id)?;
    let checkout = current.checkouts.iter().find(|c| c.pane == pane.id.0)?;
    let branch = tokio::time::timeout(Duration::from_secs(2), checked_out_branch(state, checkout))
        .await
        .ok()?
        .ok()??;
    if branch == current.integration
        || branch == project.config.integration_branch
        || bound.iter().any(|b| {
            b.worktree != current.worktree
                && (b.branches.contains(&branch) || b.known.contains(&branch))
        })
    {
        return None;
    }
    Some(branch)
}

pub(super) fn remember_report(tx: &rusqlite::Transaction, pane: &Pane, branch: &str) -> Result<()> {
    let wt: Worktree = store::get(tx, "worktree", &pane.worktree_id.0)?;
    if !archive::frozen(tx, &wt)? {
        remember_branch(tx, &wt.id, &pane.id.0, branch)?
    }
    Ok(())
}

async fn observe_branches(state: &Shared, bound: &mut [Bound], integration: &str) -> Result<()> {
    let mut reads = tokio::task::JoinSet::new();
    for (index, b) in bound.iter().enumerate() {
        for checkout in &b.checkouts {
            let state = state.clone();
            let checkout = checkout.clone();
            reads.spawn_local(async move {
                let branch = tokio::time::timeout(
                    Duration::from_secs(4),
                    checked_out_branch(&state, &checkout),
                )
                .await;
                (index, checkout.pane, branch)
            });
        }
    }
    let mut observed = BTreeMap::new();
    while let Some(result) = reads.join_next().await {
        if let Ok((index, pane, Ok(Ok(Some(branch))))) = result
            && branch != integration
            && branch != bound[index].integration
            && !bound.iter().enumerate().any(|(i, b)| {
                b.branches.contains(&branch) || (i != index && b.known.contains(&branch))
            })
        {
            observed
                .entry(branch)
                .and_modify(|owner| *owner = None)
                .or_insert(Some((index, pane)));
        }
    }
    for (branch, owner) in observed {
        if let Some((index, pane)) = owner {
            let b = &bound[index];
            let db = &state.borrow().store.db;
            let wt: Worktree = store::get(db, "worktree", &b.worktree.0)?;
            if archive::frozen(db, &wt)? {
                continue;
            }
            let plan: String = db.query_row(
                "SELECT plan FROM preparations WHERE id=?",
                [&b.worktree.0],
                |r| r.get(0),
            )?;
            if writer_checkouts(db, &wt, &serde_json::from_str(&plan)?)? != b.checkouts {
                continue;
            }
            remember_branch(db, &b.worktree, &pane, &branch)?;
            bound[index].branches.push(branch.clone());
            bound[index].owners.insert(branch, pane);
        }
    }
    let mut claimed: BTreeSet<_> = bound
        .iter()
        .flat_map(|b| b.branches.iter().cloned())
        .collect();
    for b in bound {
        for branch in b.known.drain(..) {
            if branch != integration
                && branch != b.integration
                && !crate::prepare::invalid_branch_name(&branch)
                && claimed.insert(branch.clone())
            {
                b.branches.push(branch);
            }
        }
    }
    Ok(())
}

fn active_manager_machine(
    db: &rusqlite::Connection,
    project: &ProjectId,
) -> Result<Option<MachineId>> {
    use rusqlite::OptionalExtension;
    let row: Option<(Option<String>, Option<String>, String)> = db
        .query_row(
            "SELECT json_extract(s.value,'$.managerMachineId'),
                    json_extract(s.value,'$.managerTerminal.machineId'),
                    l.machine
             FROM session_locations l
             JOIN runtime_entities s ON s.kind='session' AND s.id=l.id
             WHERE l.project=? AND json_extract(s.value,'$.phase')!='archived'
             ORDER BY CASE json_extract(s.value,'$.phase')
               WHEN 'executing' THEN 0
               WHEN 'delivered' THEN 1
               ELSE 2
             END, s.rowid DESC LIMIT 1",
            [&project.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((manager_machine, terminal_machine, core)) = row else {
        return Ok(None);
    };
    if let Some(id) = manager_machine.or(terminal_machine) {
        return Ok(Some(MachineId(id)));
    }
    Ok(Some(MachineId(format!("machine:{core}"))))
}

fn tracked_worktrees(db: &rusqlite::Connection, project: &ProjectId) -> Result<Vec<Bound>> {
    let mut query = db.prepare(
        "SELECT w.id,p.plan FROM runtime_entities w
         JOIN preparations p ON p.id=w.id
         JOIN session_locations l ON l.id=json_extract(w.value,'$.sessionId')
         JOIN runtime_entities s ON s.kind='session' AND s.id=l.id
         WHERE w.kind='worktree' AND l.project=? AND json_extract(s.value,'$.phase') IN ('executing','delivered')
           AND json_extract(w.value,'$.archiveProgress.status')='notStarted'",
    )?;
    let rows = query.query_map([&project.0], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut bound = Vec::new();
    for row in rows {
        let (id, plan) = row?;
        let plan: crate::prepare::Plan = serde_json::from_str(&plan)?;
        let mut branches = plan.branches();
        let mut extra = db.prepare(
            "SELECT branch FROM pane_machine_checkouts WHERE worktree=?1 AND branch IS NOT NULL UNION SELECT value FROM worktree_resources WHERE worktree=?1 AND kind='branch'",
        )?;
        for branch in extra.query_map([&id], |r| r.get::<_, String>(0))? {
            let branch = branch?;
            if !branches.contains(&branch) {
                branches.push(branch);
            }
        }
        let wt: Worktree = store::get(db, "worktree", &id)?;
        bound.push(Bound {
            worktree: wt.id.clone(),
            branches,
            checkouts: writer_checkouts(db, &wt, &plan)?,
            integration: plan.integration,
            owners: BTreeMap::new(),
            known: wt
                .delivery_branches
                .into_iter()
                .map(|delivery| delivery.branch)
                .chain(ledger::branches(db, &wt.id)?)
                .collect(),
        });
    }
    Ok(bound)
}

async fn refresh(state: &Shared, only: Option<&ProjectId>) -> Result<(), Fault> {
    let lock = state.borrow().delivery_checks.clone();
    let _guard = lock.lock().await;
    let projects: Vec<Project> = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        let mut projects = Vec::new();
        for row in s.accepted.entities() {
            if let Entity::Project { value } = row?.1
                && !value.closed
                && only.is_none_or(|id| id == &value.id)
            {
                projects.push(value);
            }
        }
        projects
    };
    for project in projects {
        let (mut bound, preferred) = {
            let s = state.borrow();
            if !s.accepted.is_project_open(&project.id.0) {
                continue;
            }
            (
                tracked_worktrees(&s.store.db, &project.id)?,
                active_manager_machine(&s.store.db, &project.id)?,
            )
        };
        if crate::delivery_probe::remote(&project.config.hosting_url).is_some() {
            observe_branches(state, &mut bound, &project.config.integration_branch).await?;
        }
        let mut seen = BTreeSet::new();
        let branches: Vec<_> = bound
            .iter()
            .flat_map(|b| &b.branches)
            .filter(|&branch| seen.insert(branch))
            .cloned()
            .collect();
        match probe_pull_requests(state, &project, preferred.as_ref(), &branches, false).await {
            Ok(Some(mut probe)) => {
                let mut numbers = BTreeSet::new();
                for b in &bound {
                    numbers.extend(ledger::unresolved(
                        &state.borrow().store.db,
                        &b.worktree,
                        &project.config.hosting_url,
                    )?);
                }
                verify_missing(
                    state,
                    &project,
                    preferred.as_ref(),
                    &mut probe,
                    numbers,
                    false,
                )
                .await;
                apply(state, &project, &bound, &probe)?;
            }
            Ok(None) => {}
            Err(error) if only.is_some() => return Err(error.into()),
            Err(error) => eprintln!("Hosting authorization {}: {error:#}", project.id.0),
        }
    }
    Ok(())
}

fn all_closed(branches: &[DeliveryBranch]) -> bool {
    !branches.is_empty()
        && branches
            .iter()
            .all(|b| matches!(b.state, PullRequestState::Closed))
}

fn mark_delivered(
    tx: &rusqlite::Transaction,
    session: &mut Session,
    title: &str,
    outputs: Vec<BoardReference>,
) -> Result<()> {
    session.phase = SessionPhase::Delivered;
    super::put_session(tx, session)?;
    let prior_rev: i64 = tx.query_row(
        "SELECT coalesce(max(rev),0) FROM board_events WHERE session_id=? AND kind='delivered'",
        [&session.id.0],
        |row| row.get(0),
    )?;
    let source_key = if prior_rev == 0 {
        "worktree:delivered".into()
    } else {
        format!("worktree:delivered:after:{prior_rev}")
    };
    crate::board::append(tx, &session.id, &source_key, |_| {
        let mut fact = BoardFact::new(BoardEventKind::Delivered, title);
        fact.outputs = outputs;
        Ok(fact)
    })?;
    Ok(())
}

fn pr_reference(branch: &DeliveryBranch) -> Option<BoardReference> {
    let url = crate::board::board_link_url(&branch.pr_url).ok()?;
    Some(BoardReference {
        kind: BoardReferenceKind::Pr,
        label: branch.branch.clone(),
        source: "delivery".into(),
        value: url.into(),
        available: true,
    })
}

fn pr_item(
    tx: &rusqlite::Transaction,
    session: &SessionId,
    branch: &DeliveryBranch,
    hosting: &str,
    owner: Option<&str>,
) -> Result<Option<BoardItem>> {
    let Ok(root) = board_links::root(hosting) else {
        return Ok(None);
    };
    let Ok(url) = crate::board::board_link_url(&branch.pr_url) else {
        return Ok(None);
    };
    let Some((kind, id)) = board_links::project_pull(&root, &url) else {
        return Ok(None);
    };
    let pr_url = url.as_str();
    let repo = root.path().trim_matches('/');
    let number = if kind == "PR" {
        id.parse::<i64>().ok()
    } else {
        None
    };
    let mut explicit = tx.prepare(
        "SELECT item_id, json_extract(link.value,'$.url') FROM board_items, json_each(links_json) link
         WHERE session_id=?1 AND json_extract(link.value,'$.kind')='pr'
         UNION ALL
         SELECT d.board_item_id, ?2 FROM manager_dispatches d JOIN runtime_entities p ON p.id=d.pane
         WHERE p.kind='pane' AND json_extract(p.value,'$.sessionId')=?1
           AND json_extract(d.review,'$.number')=?3
           AND json_extract(d.review,'$.repository')=?4 COLLATE NOCASE
           AND d.board_item_id IS NOT NULL",
    )?;
    let mut rows = explicit.query(params![session.0, pr_url, number, repo])?;
    let mut matched_id = None;
    while let Some(row) = rows.next()? {
        if !super::board_items::matches_url(&row.get::<_, String>(1)?, pr_url, BoardLinkKind::Pr) {
            continue;
        }
        let id: String = row.get(0)?;
        if matched_id.as_ref().is_some_and(|matched| matched != &id) {
            return Ok(None);
        }
        matched_id = Some(id);
    }
    if matched_id.is_none() {
        matched_id = tx.query_row(
            "SELECT CASE WHEN count(*) FILTER (WHERE d.status='sent')>0
                   AND count(*)=count(d.board_item_id) AND count(DISTINCT d.board_item_id)=1
                 THEN min(d.board_item_id) END
                 FROM manager_dispatches d JOIN runtime_entities p ON p.id=d.pane
                 WHERE p.kind='pane' AND json_extract(p.value,'$.sessionId')=?1
                   AND ((?3 IS NOT NULL AND p.id=?3) OR (?3 IS NULL AND json_extract(p.value,'$.name')=?2))",
            params![
                session.0,
                branch
                    .branch
                    .strip_prefix("troupe/")
                    .and_then(|name| name.split_once('/'))
                    .map(|(agent, _)| agent),
                owner
            ],
            |r| r.get(0),
        )?;
    }
    if matched_id.is_none()
        && !branch.branch.starts_with("troupe/")
        && let Some(owner) = owner
    {
        matched_id = tx.query_row(
            "SELECT CASE WHEN count(*)=1 THEN min(item_id) END FROM board_items WHERE session_id=?1
             AND NOT EXISTS (SELECT 1 FROM manager_dispatches WHERE pane=?2)",
            params![session.0, owner],
            |r| r.get(0),
        )?;
    }
    match matched_id {
        Some(id) => crate::board::item(tx, session, &id),
        None => Ok(None),
    }
}

fn record_pr(
    tx: &rusqlite::Transaction,
    wt: &Worktree,
    branch: &DeliveryBranch,
    hosting: &str,
    owner: Option<&str>,
) -> Result<()> {
    let old = wt
        .delivery_branches
        .iter()
        .find(|b| b.branch == branch.branch);
    if old.is_some_and(|b| b.pr_url == branch.pr_url && b.state == branch.state) {
        return Ok(());
    }
    let state = match branch.state {
        PullRequestState::Open => "open",
        PullRequestState::Closed => "closed",
        PullRequestState::Merged => "merged",
    };
    let prior_rev: i64 = tx.query_row(
        "SELECT coalesce(max(rev),0) FROM board_events WHERE session_id=? AND kind='prUpdated' AND json_extract(payload_json,'$.packet')=?",
        params![wt.session_id.0, branch.branch], |r| r.get(0),
    )?;
    crate::board::append(
        tx,
        &wt.session_id,
        &format!("pr:{}:after:{prior_rev}", branch.branch),
        |tx| {
            let mut fact = BoardFact::new(
                BoardEventKind::PrUpdated,
                format!("PR {state} on {}", branch.branch),
            );
            fact.packet = Some(branch.branch.clone());
            fact.detail = Some(state.into());
            fact.outputs.extend(pr_reference(branch));
            if let Some(sha) = &branch.head_sha {
                fact.outputs.push(BoardReference {
                    kind: BoardReferenceKind::CommitSha,
                    label: "PR head".into(),
                    source: branch.branch.clone(),
                    value: sha.clone(),
                    available: true,
                });
            }
            if let Some(mut item) = pr_item(tx, &wt.session_id, branch, hosting, owner)? {
                fact.item_id = Some(item.item_id.clone());
                let Ok(url) = crate::board::board_link_url(&branch.pr_url) else {
                    return Ok(fact);
                };
                let Some((_, prefix, number)) = board_links::pull(&url) else {
                    return Ok(fact);
                };
                let default_id = format!("#{number}");
                let (provider, external_id) = item
                    .links
                    .iter()
                    .find(|link| {
                        matches!(link.kind, BoardLinkKind::Pr)
                            && super::board_items::matches_url(&link.url, url.as_str(), link.kind)
                    })
                    .map_or(
                        (url.host_str().unwrap_or_default(), default_id.as_str()),
                        |link| (link.provider.as_str(), link.external_id.as_str()),
                    );
                let link = BoardLink {
                    kind: BoardLinkKind::Pr,
                    provider: provider.into(),
                    external_id: external_id.into(),
                    label: format!("{prefix} #{number} ({state})"),
                    url: url.into(),
                };
                super::board_items::upsert_link(&mut item.links, link);
                if item.links.len() > 32 {
                    return Ok(fact);
                }
                item.version = item
                    .version
                    .checked_add(1)
                    .context("WorkItem version overflow")?;
                item.updated_at = crate::board::timestamp(tx)?;
                fact.item_after = Some(item);
            }
            Ok(fact)
        },
    )?;
    Ok(())
}

pub(super) fn update_branches(
    tx: &rusqlite::Transaction,
    wt: &mut Worktree,
    found: Vec<DeliveryBranch>,
    hosting: &str,
) -> Result<bool> {
    update_with_owners(tx, wt, found, hosting, &BTreeMap::new())
}

fn update_with_owners(
    tx: &rusqlite::Transaction,
    wt: &mut Worktree,
    found: Vec<DeliveryBranch>,
    hosting: &str,
    owners: &BTreeMap<String, String>,
) -> Result<bool> {
    if found == wt.delivery_branches {
        return Ok(false);
    }
    for branch in &found {
        record_pr(
            tx,
            wt,
            branch,
            hosting,
            owners.get(&branch.branch).map(String::as_str),
        )?;
    }
    wt.delivery_branches = found;
    store::put(tx, "worktree", &wt.id.0, wt)?;
    Ok(true)
}

fn apply(state: &Shared, project: &Project, bound: &[Bound], probe: &Value) -> Result<(), Fault> {
    let access = probe["access"].as_str().unwrap_or("failed");
    let mut s = state.borrow_mut();
    let Ok(current) = s.accepted.require_open_project(&project.id.0) else {
        return Ok(());
    };
    if current.config.hosting_url != project.config.hosting_url
        || current.config.integration_branch != project.config.integration_branch
    {
        return Ok(());
    }
    let tx = s
        .store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT OR REPLACE INTO project_hosting(project,url,access) VALUES(?,?,?)",
        params![project.id.0, project.config.hosting_url, access],
    )
    .map_err(anyhow::Error::from)?;
    if probe["pullRequests"].is_object() {
        for b in bound {
            let mut wt: Worktree = store::get(&tx, "worktree", &b.worktree.0)?;
            let mut session: Session = store::get(&tx, "session", &wt.session_id.0)?;
            if !matches!(
                session.phase,
                SessionPhase::Executing | SessionPhase::Delivered
            ) || !matches!(wt.archive_progress, ArchiveProgress::NotStarted)
            {
                continue;
            }
            if !b.owners.is_empty() {
                let plan: String = tx.query_row(
                    "SELECT plan FROM preparations WHERE id=?",
                    [&wt.id.0],
                    |row| row.get(0),
                )?;
                let plan = serde_json::from_str(&plan).map_err(anyhow::Error::from)?;
                if writer_checkouts(&tx, &wt, &plan)? != b.checkouts {
                    continue;
                }
            }
            let found = ledger::record(
                &tx,
                &wt,
                &project.config.hosting_url,
                &b.branches,
                probe,
                &b.owners,
            )?;
            let was_closed = all_closed(&wt.delivery_branches);
            let same_delivery = wt.delivery_branches.len() == found.len()
                && wt.delivery_branches.iter().zip(&found).all(|(old, new)| {
                    old.branch == new.branch
                        && old.pr_url == new.pr_url
                        && old.state == new.state
                        && old.head_sha == new.head_sha
                });
            if !update_with_owners(&tx, &mut wt, found, &project.config.hosting_url, &b.owners)? {
                continue;
            }
            if same_delivery {
                continue;
            }
            let has_open = wt
                .delivery_branches
                .iter()
                .any(|b| matches!(b.state, PullRequestState::Open));
            if matches!(session.phase, SessionPhase::Delivered) {
                if has_open {
                    session.phase = SessionPhase::Executing;
                    super::put_session(&tx, &mut session)?;
                }
                continue;
            }
            let merged = wt
                .delivery_branches
                .iter()
                .any(|b| matches!(b.state, PullRequestState::Merged));
            if merged && !has_open {
                mark_delivered(
                    &tx,
                    &mut session,
                    "Delivery PRs completed",
                    wt.delivery_branches
                        .iter()
                        .filter_map(pr_reference)
                        .collect(),
                )?;
            } else if all_closed(&wt.delivery_branches) && !was_closed {
                let message = "All delivery PRs closed without merging. Ask the user whether to abandon or rework.";
                store::event(
                    &tx,
                    &Event::Notification {
                        reason: NoticeReason::Blocked,
                        session_id: Some(session.id.clone()),
                        pane_id: None,
                        message: message.into(),
                    },
                )?;
                dispatch::enqueue(&tx, &session.id.0, message, false)?;
            }
        }
    }
    tx.commit().map_err(anyhow::Error::from)?;
    let catalog = s.accepted.clone();
    s.publish_config(catalog)?;
    Ok(publish(&s)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_ci_shortens_polling_only_for_active_open_prs() -> Result<()> {
        let store = crate::db::Store::open_test_in_memory()?;
        let db = &store.db;
        assert_eq!(poll_period(db, None)?, 60);
        for (phase, archive, state, ci, seconds) in [
            ("executing", "notStarted", "open", "running", 15),
            ("delivered", "notStarted", "open", "running", 15),
            ("executing", "notStarted", "open", "failed", 60),
            ("executing", "notStarted", "open", "passed", 60),
            ("executing", "notStarted", "merged", "running", 60),
            ("executing", "notStarted", "closed", "running", 60),
            ("delivered", "running", "open", "running", 60),
            ("abandoning", "notStarted", "open", "running", 60),
        ] {
            let worktree = json!({"sessionId":"s","archiveProgress":{"status":archive},
                "deliveryBranches":[{"state":"merged"},{"state":state,"ciStatus":ci}]});
            db.execute(
                "INSERT OR REPLACE INTO runtime_entities(id,kind,value) VALUES
                ('s','session',?),('w','worktree',?)",
                params![json!({"phase":phase}).to_string(), worktree.to_string()],
            )?;
            assert_eq!(poll_period(db, Some(1))?, 1);
            assert_eq!(
                poll_period(db, None)?,
                seconds,
                "{phase} {archive} {state} {ci}"
            );
        }
        Ok(())
    }

    #[test]
    fn observed_pr_updates_all_provider_aliases_in_one_work_item() -> Result<()> {
        let mut store = crate::db::Store::open_test_in_memory()?;
        let tx = store
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let session = SessionId("session:pr".into());
        tx.execute("INSERT INTO runtime_entities(id,kind,value) VALUES(?1,'session','{\"phase\":\"executing\"}')", [&session.0])?;
        let wt: Worktree = serde_json::from_value(json!({
            "id":"wt:pr","sessionId":session,"name":"test","primaryMachineId":"local",
            "frozenTeam":{"team":{"id":"team:1","config":{"name":"test","roles":[]}},"roles":[],"cliProfiles":[]},
            "addedRoles":[],"activity":{"kind":"working"},"deliveryBranches":[],
            "archiveProgress":{"status":"notStarted"}
        }))?;
        let url = "https://github.com/team/repo/pull/251";
        let links = json!([
            {"kind":"pr","provider":"github","externalId":"#251","url":"https://GITHUB.COM/team/repo/pull/251","label":"PR #251"},
            {"kind":"pr","provider":"github.com","externalId":"251","url":"https://github.com:443/team/repo/pull/251","label":"PR #251 (open)"}
        ]);
        tx.execute("INSERT INTO board_items(session_id,item_id,position,title,state,version,links_json,meta_json,created_at,updated_at)
            VALUES(?1,'issue',0,'Issue','planned',1,?2,'{}','now','now')", params![session.0, links.to_string()])?;
        let branch = DeliveryBranch {
            branch: "troupe/rd/pr-test".into(),
            pr_url: "https://GitHub.com:443/team/repo/pull/251".into(),
            state: PullRequestState::Merged,
            head_sha: None,
            ci_status: None,
        };
        record_pr(&tx, &wt, &branch, "https://github.com/team/repo.git", None)?;
        let item = crate::board::item(&tx, &session, "issue")?.unwrap();
        assert_eq!(item.links.len(), 1);
        assert_eq!(item.links[0].url, url);
        assert_eq!(item.links[0].label, "PR #251 (merged)");
        assert_eq!(item.links[0].provider, "github");
        assert_eq!(item.links[0].external_id, "#251");
        assert_eq!(item.version, 2);
        Ok(())
    }

    #[test]
    fn ambiguous_delivery_branch_needs_an_explicit_pr_match() -> Result<()> {
        let mut store = crate::db::Store::open_test_in_memory()?;
        let tx = store.db.transaction()?;
        let session = SessionId("session:pr".into());
        let hosting = "https://github.com/team/repo.git";
        let branch = DeliveryBranch {
            branch: "troupe/rd/pr-test".into(),
            pr_url: "https://github.com/team/repo/pull/12".into(),
            state: PullRequestState::Open,
            head_sha: None,
            ci_status: None,
        };
        for (pane, name) in [("pane:rd", "rd"), ("pane:review", "reviewer")] {
            tx.execute(
                "INSERT INTO runtime_entities(id,kind,value) VALUES(?,'pane',?)",
                params![pane, json!({"sessionId":session,"name":name}).to_string()],
            )?;
        }
        for item in ["A", "B"] {
            tx.execute("INSERT INTO board_items(session_id,item_id,position,title,state,version,links_json,meta_json,created_at,updated_at)
                 VALUES(?1,?2,0,?2,'planned',1,'[]','{}','now','now')", params![session.0,item])?;
        }
        tx.execute(
            "INSERT INTO manager_dispatches(pane,request,status,board_item_id) VALUES
            ('pane:rd','a','sent','A'),('pane:rd','b','sending','B')",
            [],
        )?;
        assert!(pr_item(&tx, &session, &branch, hosting, None)?.is_none());
        tx.execute(
            "UPDATE manager_dispatches SET status='uncertain' WHERE request='b'",
            [],
        )?;
        assert!(pr_item(&tx, &session, &branch, hosting, None)?.is_none());
        tx.execute("INSERT INTO manager_dispatches(pane,request,status,board_item_id,review) VALUES('pane:review','target','uncertain','B',?)",
            [json!({"repository":"team/repo","number":12}).to_string()])?;
        assert_eq!(
            pr_item(&tx, &session, &branch, hosting, None)?.map(|item| item.item_id),
            Some("B".into())
        );
        let link = json!([{
            "kind":"pr","provider":"github","externalId":"12","label":"PR #12",
            "url":"https://GitHub.com:443/team/repo/pull/12"
        }]);
        tx.execute(
            "UPDATE board_items SET links_json=?1 WHERE session_id=?2 AND item_id='A'",
            params![link.to_string(), session.0],
        )?;
        assert!(pr_item(&tx, &session, &branch, hosting, None)?.is_none());
        Ok(())
    }

    #[test]
    fn delivery_pr_matches_mixed_case_and_trailing_slashes() -> Result<()> {
        let mut store = crate::db::Store::open_test_in_memory()?;
        let tx = store.db.transaction()?;
        let session = SessionId("session:case".into());
        let links = json!([{"kind":"pr","provider":"github.com","externalId":"#42","url":"https://github.com/team/project/pull/42","label":"PR #42"}]);
        tx.execute("INSERT INTO board_items(session_id,item_id,position,title,state,version,links_json,meta_json,created_at,updated_at)
            VALUES(?1,'task',0,'Test','planned',1,?2,'{}','now','now')", params![session.0, links.to_string()])?;
        let branch = DeliveryBranch {
            branch: "troupe/rd/topic".into(),
            pr_url: "https://github.com/Team/Project/pull/42/".into(),
            state: PullRequestState::Open,
            head_sha: None,
            ci_status: None,
        };
        let item = pr_item(
            &tx,
            &session,
            &branch,
            "https://github.com/team/project.git",
            None,
        )?;
        assert_eq!(
            item.map(|i| i.item_id),
            Some("task".into()),
            "Match existing delivery PRs ignoring ASCII case and trailing slashes in repository paths"
        );
        Ok(())
    }

    #[test]
    fn unbound_dispatch_disables_single_item_fallback() -> Result<()> {
        let mut store = crate::db::Store::open_test_in_memory()?;
        let tx = store.db.transaction()?;
        let session = SessionId("session:single".into());
        tx.execute(
            "INSERT INTO runtime_entities(id,kind,value) VALUES('pane:rd','pane',?)",
            [json!({"sessionId":session,"name":"rd"}).to_string()],
        )?;
        tx.execute("INSERT INTO board_items(session_id,item_id,position,title,state,version,links_json,meta_json,created_at,updated_at)
            VALUES(?1,'only',0,'Only','planned',1,'[]','{}','now','now')", [&session.0])?;
        let branch = DeliveryBranch {
            branch: "rd/topic".into(),
            pr_url: "https://github.com/team/project/pull/42".into(),
            state: PullRequestState::Open,
            head_sha: None,
            ci_status: None,
        };
        let matched = || {
            pr_item(
                &tx,
                &session,
                &branch,
                "https://github.com/team/project.git",
                Some("pane:rd"),
            )
        };
        assert_eq!(matched()?.unwrap().item_id, "only");
        tx.execute(
            "INSERT INTO manager_dispatches(pane,request,status) VALUES('pane:rd','work','sent')",
            [],
        )?;
        assert!(
            matched()?.is_none(),
            "A dispatch without a subtask must prevent automatic assignment to the only subtask"
        );
        Ok(())
    }

    #[test]
    fn probe_exec_params_always_include_bounded_timeout() {
        let params = build_probe_exec_params(
            Some("worker-a"),
            &json!(["trp", "probe-login", "probe-delivery"]),
        );
        assert_eq!(params["on"], "worker-a");
        assert_eq!(params["timeout"], PROBE_EXEC_TIMEOUT_SECS);
        assert!(PROBE_EXEC_TIMEOUT_SECS < PROBE_PEER_TIMEOUT.as_secs());
    }
}
