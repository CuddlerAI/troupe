use super::*;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize, Serialize)]
pub(in crate::control::sessions) struct SecondaryPreparation {
    #[serde(flatten)]
    pub plan: Plan,
    pub command_directory: PathBuf,
}

pub(in crate::control::sessions) async fn prepare_secondary(
    state: &Shared,
    wt: &Worktree,
    machine: &MachineId,
    plan: &Plan,
    cwd: &Path,
    project: &Project,
) -> Result<()> {
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&format!("prepare:{}:{}", wt.id.0, machine.0));
    let _guard = lock.lock().await;
    let preparation = {
        let mut s = state.borrow_mut();
        let db = &s.store.db;
        let saved: Option<(String, bool)> = db.query_row(
            "SELECT plan,status_ready FROM worktree_machine_plans WHERE worktree=? AND machine=? AND is_primary=0",
            params![wt.id.0, machine.0], |r| Ok((r.get(0)?, r.get(1)?))
        ).optional()?;
        match saved {
            Some((_, true)) => return Ok(()),
            Some((raw, false)) => serde_json::from_str(&raw)?,
            None => {
                let (prepare, cleanup) = crate::control::repo_config::commands(project, machine)
                    .map_err(|e| anyhow::anyhow!(e.message))?;
                let mut plan = plan.clone();
                plan.command = command_text(prepare);
                plan.cleanup = command_text(cleanup);
                let source = if project.config.repositories.iter().any(|repo| {
                    &repo.machine_id == machine && Path::new(&repo.path) == plan.repository
                }) {
                    "registered"
                } else {
                    "managed"
                };
                let preparation = SecondaryPreparation {
                    plan,
                    command_directory: cwd.to_owned(),
                };
                let skipped = preparation.plan.command.is_none();
                let tx = s.store.db.transaction()?;
                tx.execute(
                    "INSERT INTO worktree_machine_plans(worktree,machine,session,repository_source,plan,status_ready) VALUES(?,?,?,?,?,?)",
                    params![wt.id.0,machine.0,wt.session_id.0,source,serde_json::to_string(&preparation)?,skipped],
                )?;
                if skipped {
                    record_skipped_command(&tx, wt, machine)?;
                }
                tx.commit()?;
                if skipped {
                    return publish(&s);
                }
                preparation
            }
        }
    };
    let mut command = preparation.plan;
    command.agents.clear();
    command.baseline = None;
    command.repository = preparation.command_directory;
    command.root = PathBuf::new();
    let mut peer = Peer::bounded(Duration::from_secs(120)).await?;
    let on = route(&mut peer, &command.core).await?;
    let result = peer
        .call(
            "machine.exec",
            json!({
                "on":on, "argv":["trp","prepare-worktree",serde_json::to_string(&command)?],
                "env":{"TROUPE_CONTROL_ID":command.control_id, (trp::SESSION_ENV):command.number}
            }),
        )
        .await
        .and_then(exec_output);
    let resources = read_resources(&mut peer, on.as_deref(), &command).await?;
    let executed = resources.iter().any(|r| r.kind == "prepareExecuted");
    state.borrow().store.db.execute(
        "UPDATE worktree_machine_plans SET prepare_executed=prepare_executed OR ?,status_ready=?,terminal_failed=? WHERE worktree=? AND machine=?",
        params![executed,result.is_ok(),result.is_err(),wt.id.0,machine.0],
    )?;
    result.context("Secondary Machine setup command failed")?;
    Ok(())
}
