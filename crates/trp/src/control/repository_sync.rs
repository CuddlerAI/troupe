use super::*;
use crate::prepare::Plan;
use serde::Deserialize;
use std::path::PathBuf;

pub(in crate::control) async fn command(
    peer: &mut Peer,
    on: Option<&str>,
    args: Value,
) -> Result<String> {
    let mut argv = vec![json!("trp"), json!("repository-sync")];
    argv.extend(
        args.as_array()
            .context("expected repository-sync arguments")?
            .iter()
            .cloned(),
    );
    Ok(exec_output(
        peer.call("machine.exec", json!({"on":on,"argv":argv,"timeout":60}))
            .await?,
    )?
    .trim_end_matches('\n')
    .into())
}

#[derive(Deserialize)]
pub(in crate::control) struct Revision {
    pub(in crate::control) sha: String,
    branch: Option<String>,
    remote: Option<String>,
}

pub(in crate::control) async fn describe_plan(
    peer: &mut Peer,
    on: Option<&str>,
    plan: &Plan,
) -> Result<Revision> {
    describe(
        peer,
        on,
        &plan.repository,
        plan.baseline.as_deref().unwrap_or(&plan.integration),
        plan.baseline.is_none(),
    )
    .await
}

async fn describe(
    peer: &mut Peer,
    on: Option<&str>,
    repo: &Path,
    revision: &str,
    integration: bool,
) -> Result<Revision> {
    let op = if integration {
        "describe-integration"
    } else {
        "describe"
    };
    Ok(serde_json::from_str(
        &command(peer, on, json!([op, repo, revision])).await?,
    )?)
}

#[derive(Deserialize)]
struct Inventory {
    present: bool,
    bases: Vec<String>,
}

async fn inventory(peer: &mut Peer, on: Option<&str>, repo: &Path, sha: &str) -> Result<Inventory> {
    Ok(serde_json::from_str(
        &command(peer, on, json!(["inventory", repo, sha])).await?,
    )?)
}

async fn transfer(
    peer: &mut Peer,
    source_on: Option<&str>,
    source: &Path,
    target_on: Option<&str>,
    target: &Path,
    sha: &str,
    bases: &[String],
) -> Result<()> {
    let id = channels::random_id()?;
    let result = async {
        let from = command(peer, source_on, json!(["scratch", "open", id])).await?;
        let to = command(peer, target_on, json!(["scratch", "open", id])).await?;
        command(
            peer,
            source_on,
            json!(["pack", source, sha, serde_json::to_string(bases)?, id]),
        )
        .await?;
        crate::control::sync_transfer::copy_file(peer, source_on, &from, target_on, &to).await?;
        command(peer, target_on, json!(["unpack", target, sha, id])).await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let cleaned_source = command(peer, source_on, json!(["scratch", "remove", id])).await;
    let cleaned_target = command(peer, target_on, json!(["scratch", "remove", id])).await;
    result?;
    cleaned_source?;
    cleaned_target?;
    Ok(())
}

pub(in crate::control) async fn sync_commit(
    peer: &mut Peer,
    source_on: Option<&str>,
    source_repo: &Path,
    revision: &str,
    target_on: Option<&str>,
    target_repo: &Path,
) -> Result<String> {
    let sha = describe(peer, source_on, source_repo, revision, false)
        .await?
        .sha;
    let objects = inventory(peer, target_on, target_repo, &sha).await?;
    if !objects.present {
        transfer(
            peer,
            source_on,
            source_repo,
            target_on,
            target_repo,
            &sha,
            &objects.bases,
        )
        .await?;
    }
    Ok(sha)
}

pub(in crate::control) async fn recover_delivery(
    peer: &mut Peer,
    source_on: Option<&str>,
    source_repo: &Path,
    branch: &str,
    primary_on: Option<&str>,
    primary_repo: &Path,
    primary_checkout: Option<&Path>,
) -> Result<String> {
    ensure!(branch.starts_with("troupe/"), "invalid delivery branch");
    let sha = sync_commit(
        peer,
        source_on,
        source_repo,
        &format!("refs/heads/{branch}"),
        primary_on,
        primary_repo,
    )
    .await?;
    command(
        peer,
        primary_on,
        json!([
            "recover",
            primary_repo,
            branch,
            sha,
            primary_checkout.unwrap_or(Path::new(""))
        ]),
    )
    .await?;
    Ok(sha)
}

async fn open_cache(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    project: &ProjectId,
    machine: &MachineId,
    sha: Option<&str>,
) -> Result<PathBuf> {
    let control = state.borrow().store.control_id()?;
    let directory = command(
        peer,
        on,
        json!(["cache", "locate", control, project, "", ""]),
    )
    .await?;
    {
        let s = state.borrow();
        s.store.db.execute("INSERT INTO managed_repository_caches(project,machine,directory) VALUES(?,?,?) ON CONFLICT(project,machine) DO NOTHING", params![project.0,machine.0,directory])?;
        let recorded: String = s.store.db.query_row(
            "SELECT directory FROM managed_repository_caches WHERE project=? AND machine=?",
            params![project.0, machine.0],
            |r| r.get(0),
        )?;
        ensure!(
            directory == recorded,
            "Managed repository directory changed on Machine"
        );
    }
    let format = if sha.is_some_and(|s| s.len() == 64) {
        "sha256"
    } else {
        "sha1"
    };
    command(
        peer,
        on,
        json!(["cache", "open", control, project, directory, format]),
    )
    .await?;
    let core = identity(&state.borrow(), machine)?;
    state.borrow().store.db.execute(
        "DELETE FROM pending_plugin_cleanup WHERE core=? AND json_extract(work,'$.RepositoryCache.control')=?
         AND json_extract(work,'$.RepositoryCache.project')=? AND json_extract(work,'$.RepositoryCache.directory')=?",
        params![core,control,project.0,directory])?;
    Ok(directory.into())
}

pub(in crate::control) async fn prepare_target(
    state: &Shared,
    peer: &mut Peer,
    project: &Project,
    machine: &MachineId,
    primary: &Plan,
) -> Result<(Plan, String)> {
    ensure!(
        !primary.plain_directory,
        "Cross-Machine execution requires a Git repository"
    );
    let (prepare, cleanup) = crate::control::repo_config::commands(project, machine)
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let lock = state.borrow().machine_operations.clone();
    let registration = lock.lock().await;
    let repository_lock = state
        .borrow()
        .session_operations
        .for_manager(&format!("repository:{}:{}", project.id.0, machine.0));
    let _sync = repository_lock.lock().await;
    state
        .borrow()
        .accepted
        .project(&project.id.0)
        .map_err(|f| anyhow::anyhow!(f.message))?;
    let core = identity(&state.borrow(), machine)?;
    let target_on = route(peer, &core).await?;
    let target_on = target_on.as_deref();
    let registered = project
        .config
        .repositories
        .iter()
        .find(|r| r.machine_id == *machine);
    let source_on = available_route(state, peer, &primary.core).await?;
    let source = match &source_on {
        MachineRoute::Address(on) => Some(describe_plan(peer, on.as_deref(), primary).await?),
        MachineRoute::Unavailable => None,
    };
    let mut plan = primary.clone();
    if plan.integration.is_empty() {
        plan.integration = source.as_ref().and_then(|v| v.branch.clone()).context(
            "Cannot detect current Git branch on primary Machine. Configure integrationBranch.",
        )?;
    }
    plan.core = core;
    let kind = if let Some(location) = registered {
        plan.repository = PathBuf::from(&location.path);
        plan.root = plan
            .repository
            .parent()
            .context("repository needs an absolute path")?
            .join("worktrees");
        "registered"
    } else {
        plan.repository = open_cache(
            state,
            peer,
            target_on,
            &project.id,
            machine,
            source.as_ref().map(|s| s.sha.as_str()),
        )
        .await?;
        let raw = exec(
            peer,
            target_on,
            json!([
                "trp",
                "probe-directory",
                &plan.repository,
                &plan.project_dir
            ]),
        )
        .await?;
        let probe: crate::prepare::DirectoryProbe = serde_json::from_str(&raw)?;
        plan.root = probe.default_worktree_root;
        "managed"
    };
    drop(registration);
    plan.command = prepare.map(str::to_owned);
    plan.cleanup = cleanup.map(str::to_owned);
    let expected = source
        .as_ref()
        .map(|s| &s.sha)
        .or(primary.baseline.as_ref());
    let remote = source
        .as_ref()
        .and_then(|s| s.remote.as_ref())
        .map_or("", String::as_str);
    let known = if let Some(sha) = expected {
        inventory(peer, target_on, &plan.repository, sha)
            .await?
            .present
    } else {
        false
    };
    if !known {
        let fetched = command(
            peer,
            target_on,
            json!(["fetch", plan.repository, remote, plan.integration, kind]),
        )
        .await?;
        if let Some(sha) = expected {
            let objects = inventory(peer, target_on, &plan.repository, sha).await?;
            if !objects.present {
                let MachineRoute::Address(on) = source_on else {
                    anyhow::bail!("Primary Machine offline. Cannot sync base commit {sha}.");
                };
                transfer(
                    peer,
                    on.as_deref(),
                    &primary.repository,
                    target_on,
                    &plan.repository,
                    sha,
                    &objects.bases,
                )
                .await?;
            }
        } else {
            ensure!(
                !fetched.is_empty(),
                "Primary Machine offline and target Machine cannot fetch integration branch"
            );
            plan.baseline = Some(fetched);
        }
    }
    let sha = expected
        .or(plan.baseline.as_ref())
        .context("Missing base commit")?
        .clone();
    if kind == "managed" {
        let remote = source.as_ref().map(|s| s.remote.as_deref().unwrap_or(""));
        command(
            peer,
            target_on,
            json!(["pin", plan.repository, sha, serde_json::to_string(&remote)?]),
        )
        .await?;
    }
    plan.baseline = Some(sha.clone());
    Ok((plan, sha))
}

struct Cache {
    project: String,
    machine: MachineId,
    core: String,
    directory: String,
}

pub(in crate::control) struct CacheRemoval {
    owner: String,
    caches: Vec<Cache>,
}

impl CacheRemoval {
    pub(in crate::control) async fn check(
        state: &Shared,
        owner: &str,
        unconfirmed_machine: Option<&troupe_contract::domain::Machine>,
    ) -> Result<Self, Fault> {
        let (rows, control) = {
            let s = state.borrow();
            let mut query = s.store.db.prepare(
                "SELECT project,machine,directory FROM managed_repository_caches
                 WHERE project=?1 OR machine=?1 ORDER BY project,machine",
            )?;
            let rows = query
                .query_map([owner], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        MachineId(r.get(1)?),
                        r.get::<_, String>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            (rows, s.store.control_id()?)
        };
        let mut caches = Vec::new();
        for (project, machine, directory) in rows {
            let lock = state
                .borrow()
                .session_operations
                .for_manager(&format!("repository:{project}:{}", machine.0));
            let _guard = lock.lock().await;
            let core = identity(&state.borrow(), &machine)?;
            let connection = plugins::connected(&core).await;
            if connection.is_none()
                && let Some(machine) = unconfirmed_machine
            {
                return Err(plugins::offline_machine_confirmation(machine));
            }
            let active: bool = state.borrow().store.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM worktree_machine_plans p
                     JOIN session_locations l ON l.id=p.session
                     WHERE l.project=? AND p.machine=? AND p.repository_source='managed'
                     AND NOT EXISTS(SELECT 1 FROM archive_records a WHERE a.session=p.session))",
                params![project, machine.0],
                |r| r.get(0),
            )?;
            if active {
                return Err(Fault::invalid(
                    "Archive Worktrees using the managed repository first".into(),
                ));
            }
            if let Some((mut peer, on)) = connection {
                command(
                    &mut peer,
                    on.as_deref(),
                    json!(["cache", "check-remove", control, project, directory, ""]),
                )
                .await?;
            }
            caches.push(Cache {
                project,
                machine,
                core,
                directory,
            });
        }
        Ok(Self {
            owner: owner.to_owned(),
            caches,
        })
    }

    pub(in crate::control) async fn remove(self, state: &Shared) -> Result<()> {
        for cache in self.caches {
            plugins::remove_cache(
                state,
                &cache.core,
                &self.owner,
                &cache.project,
                &cache.directory,
            )
            .await?;
            state.borrow().store.db.execute(
                "DELETE FROM managed_repository_caches WHERE project=? AND machine=? AND directory=?",
                params![cache.project, cache.machine.0, cache.directory],
            )?;
        }
        Ok(())
    }
}
