use super::*;
use crate::prepare::Plan;
use rusqlite::OptionalExtension;
use std::path::PathBuf;

pub(super) fn source_plan(state: &State, project: &Project, plan: &Plan) -> Result<Plan> {
    let mut source = plan.clone();
    source.core = identity(state, &project.config.primary_machine_id)?;
    source.repository = crate::config::primary_repository(&project.config)
        .context("No repository registered on primary Machine")?
        .path
        .clone()
        .into();
    Ok(source)
}

pub(super) async fn writer(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    plan: &Plan,
    wt: &Worktree,
    pane: &Pane,
) -> Result<()> {
    if plan.plain_directory
        || (pane.machine_id == wt.primary_machine_id && plan.agents.contains(&pane.name))
    {
        return Ok(());
    }
    let restored: bool = state.borrow().store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pane_machine_checkouts WHERE pane=? AND machine=? AND directory=? AND restored=1)",
        params![pane.id.0, pane.machine_id.0, plan.agent_worktree(&pane.name).to_str()], |row| row.get(0))?;
    if restored {
        return Ok(());
    }
    let mut single = plan.clone();
    single.agents = vec![pane.name.clone()];
    single.command = None;
    let directory = single.agent_worktree(&pane.name);
    let branch = single.branch(&pane.name);
    if pane.machine_id != wt.primary_machine_id {
        state.borrow().store.db.execute(
            "INSERT OR IGNORE INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch) VALUES(?,?,?,?,?,?)",
            params![wt.id.0, pane.id.0, pane.machine_id.0, plan.repository.to_str(),directory.to_str(),branch],
        )?;
    }
    exec_output(
        peer.call(
            "machine.exec",
            json!({
                "on":on,"argv":["trp","prepare-worktree",serde_json::to_string(&single)?],
                "env":{"TROUPE_CONTROL_ID":single.control_id}
            }),
        )
        .await?,
    )?;
    if pane.machine_id == wt.primary_machine_id {
        let db = &state.borrow().store.db;
        db.execute("UPDATE preparations SET plan=json_insert(plan,'$.agents[#]',?1) WHERE id=?2 AND NOT EXISTS (SELECT 1 FROM json_each(plan,'$.agents') WHERE value=?1)",params![pane.name,wt.id.0])?;
    } else {
        state.borrow().store.db.execute(
            "INSERT OR IGNORE INTO worktree_resources VALUES(?,'branch',?)",
            params![wt.id.0, branch],
        )?;
        return Ok(());
    }
    worktrees::record_resources(state, peer, on, plan, &wt.id).await
}

pub(super) enum Snapshot<'a> {
    Preparation(&'a str),
    Source(&'a str),
    Review(&'a str),
}

pub(super) async fn snapshot(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    plan: &Plan,
    pane: &Pane,
    machine: &MachineId,
    revision: Snapshot<'_>,
) -> Result<PathBuf> {
    let (sha, name) = match revision {
        Snapshot::Preparation(sha) => (sha, format!("{}-{}-{sha}", pane.name, plan.number)),
        Snapshot::Source(sha) => (sha, format!("{}-{}-source-{sha}", pane.name, plan.number)),
        Snapshot::Review(sha) => (sha, format!("{}-{}-review-{sha}", pane.name, plan.number)),
    };
    ensure!(
        matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid Git commit"
    );
    let directory = plan.root.join(name);
    let db_path = directory.to_str().context("invalid checkout path")?;
    let worktree = &pane.worktree_id.0;
    let command = |op| {
        json!([
            "trp",
            "repository-sync",
            "snapshot",
            op,
            plan.repository,
            directory,
            worktree,
            sha
        ])
    };
    exec(peer, on, command("check")).await?;
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        let resource = json!({"machine":machine,"core":plan.core,"repository":plan.repository,
            "path":directory,"snapshot":sha})
        .to_string();
        tx.execute("INSERT OR IGNORE INTO worktree_resources(worktree,kind,value) VALUES(?,'remoteGitWorktree',?)",params![worktree,resource])?;
        tx.execute("INSERT OR IGNORE INTO pane_machine_checkouts(worktree,pane,machine,repository,directory) VALUES(?,?,?,?,?)",
            params![worktree,pane.id.0,machine.0,plan.repository.to_str(),db_path])?;
        tx.commit()?;
    }
    exec(peer, on, command("open")).await?;
    Ok(directory)
}

pub(super) struct DeliveryCheckout {
    machine: MachineId,
    repository: PathBuf,
    pub(super) branch: String,
}

pub(super) fn other_branches(
    state: &State,
    id: &WorktreeId,
    target: &MachineId,
) -> Result<Vec<DeliveryCheckout>> {
    let mut query = state.store.db.prepare(
        "SELECT DISTINCT c.machine,c.repository,c.branch FROM pane_machine_checkouts c
         JOIN runtime_entities p ON p.kind='pane' AND p.id=c.pane
         WHERE c.worktree=? AND c.branch IS NOT NULL AND c.machine<>? AND c.machine=json_extract(p.value,'$.machineId')
         ORDER BY c.branch")?;
    Ok(query
        .query_map(params![id.0, target.0], |r| {
            Ok(DeliveryCheckout {
                machine: MachineId(r.get(0)?),
                repository: PathBuf::from(r.get::<_, String>(1)?),
                branch: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) async fn local_review(
    state: &Shared,
    peer: &mut Peer,
    pane: &Pane,
    machine: &MachineId,
    plan: &Plan,
    on: Option<&str>,
) -> Result<String> {
    let branches = other_branches(&state.borrow(), &pane.worktree_id, machine)?;
    let mut instructions = String::new();
    for branch in branches {
        let source = identity(&state.borrow(), &branch.machine)?;
        let source_on = route(peer, &source).await?;
        let sha = repository_sync::sync_commit(
            peer,
            source_on.as_deref(),
            &branch.repository,
            &format!("refs/heads/{}", branch.branch),
            on,
            &plan.repository,
        )
        .await?;
        let path = snapshot(state, peer, on, plan, pane, machine, Snapshot::Review(&sha)).await?;
        use std::fmt::Write;
        writeln!(
            instructions,
            "Local branch {}, commit {sha}, review directory {}.",
            branch.branch,
            path.display()
        )?;
    }
    Ok(instructions)
}

pub(super) async fn recover_deliveries(
    state: &Shared,
    id: &WorktreeId,
    project: &Project,
    branches: Vec<DeliveryCheckout>,
) -> Result<std::collections::HashMap<(String, String), String>> {
    let mut recovered = std::collections::HashMap::new();
    let primary = &project.config.primary_machine_id;
    if branches.is_empty() {
        return Ok(recovered);
    }
    let primary_repo = &crate::config::primary_repository(&project.config)
        .context("No repository registered on primary Machine")?
        .path;
    let core = identity(&state.borrow(), primary)?;
    let mut peer = Peer::bounded(Duration::from_secs(60)).await?;
    for branch in branches {
        let source_core = identity(&state.borrow(), &branch.machine)?;
        let source_on =
            required_machine_route(state, &mut peer, &source_core, &branch.machine).await?;
        let published = exec(
            &mut peer,
            source_on.as_deref(),
            json!([
                "trp",
                "repository-sync",
                "published",
                branch.repository,
                branch.branch
            ]),
        )
        .await?;
        if published.trim() == "true" {
            continue;
        }
        let primary_on = required_machine_route(state, &mut peer, &core, primary).await?;
        let checkout: Option<String> = state.borrow().store.db.query_row(
            "SELECT directory FROM pane_machine_checkouts WHERE worktree=? AND machine=? AND repository=? AND branch=?",
            params![id.0,primary.0,primary_repo,branch.branch], |r| r.get(0)).optional()?;
        let sha = repository_sync::recover_delivery(
            &mut peer,
            source_on.as_deref(),
            &branch.repository,
            &branch.branch,
            primary_on.as_deref(),
            Path::new(primary_repo),
            checkout.as_deref().map(Path::new),
        )
        .await?;
        recovered.insert((branch.machine.0, branch.branch), sha);
    }
    Ok(recovered)
}
