use super::*;
use crate::control::last_output_line;

pub(in crate::control::sessions) async fn connected(core: &str) -> Option<(Peer, Option<String>)> {
    let mut peer = Peer::bounded(Duration::from_secs(3)).await.ok()?;
    let on = route(&mut peer, core).await.ok()?;
    if on.is_some() {
        peer.call("doc.get", json!({"on": on, "name": "trp.health"}))
            .await
            .ok()?;
    }
    peer.set_io_timeout(Duration::from_secs(12));
    Some((peer, on))
}

pub(crate) async fn reachable(core: &str) -> bool {
    connected(core).await.is_some()
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Cleanup {
    Registration {
        cli: String,
        target: String,
        name: String,
    },
    RetiredRegistration {
        cli: String,
        name: String,
        revision: Option<String>,
    },
    UnverifiedInventory {
        cli: String,
    },
    RepositoryCache {
        control: String,
        project: String,
        directory: String,
    },
    RetiredTrust,
    Project,
    Machine,
    ControlMachine,
    Detach,
}

fn defer(state: &Shared, core: &str, owner: &str, work: &Cleanup) -> Result<()> {
    state.borrow().store.db.execute(
        "INSERT OR IGNORE INTO pending_plugin_cleanup(core,owner,work) VALUES(?,?,?)",
        params![core, owner, serde_json::to_string(work)?],
    )?;
    Ok(())
}

struct TrustEntry {
    core: String,
    path: String,
    config: Option<String>,
    shared: bool,
}

async fn cleanup_trust(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
    owner: Option<&str>,
) -> Result<()> {
    let lock = state.borrow().trust_operations.clone();
    let _guard = lock.lock().await;
    let rows = {
        let s = state.borrow();
        let mut stmt = s.store.db.prepare(
            "WITH trusts AS (
               SELECT machine,path,NULL AS config,owner FROM claude_trust
               UNION ALL SELECT machine,path,config,owner FROM codex_trust)
             SELECT DISTINCT machine,path,config,EXISTS (
                SELECT 1 FROM trusts b WHERE b.machine=a.machine AND b.path=a.path
                  AND b.config IS a.config AND b.owner<>?2)
             FROM trusts a WHERE machine=?1 AND (?2 IS NULL OR owner=?2)",
        )?;
        stmt.query_map(params![core, owner], |r| {
            Ok(TrustEntry {
                core: r.get(0)?,
                path: r.get(1)?,
                config: r.get(2)?,
                shared: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for row in rows {
        if !row.shared {
            let argv = match &row.config {
                Some(config) => json!(["trp", "codex-trust", "remove", config, row.path]),
                None => json!(["trp", "claude-trust", "revoke", row.path]),
            };
            let output = exec(peer, on, argv).await?;
            ensure!(
                last_output_line(&output, "Missing Troupe trust revocation result")? == "removed",
                "Failed to revoke Troupe trust"
            );
        }
        let s = state.borrow();
        match row.config {
            Some(config)=>s.store.db.execute(
                "DELETE FROM codex_trust WHERE machine=?1 AND path=?2 AND config=?3 AND (?4 IS NULL OR owner=?4)",
                params![row.core,row.path,config,owner])?,
            None=>s.store.db.execute(
                "DELETE FROM claude_trust WHERE machine=?1 AND path=?2 AND (?3 IS NULL OR owner=?3)",
                params![row.core,row.path,owner])?,
        };
    }
    Ok(())
}

async fn clean(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
    owner: &str,
    work: &Cleanup,
) -> Result<()> {
    match work {
        Cleanup::Registration { cli, target, name } => {
            exec(peer, on, json!(["trp", "plugin-remove", cli, name])).await?;
            let sql = if cli == "agy" {
                "DELETE FROM agy_registrations WHERE machine=? AND name=?"
            } else {
                "DELETE FROM oauth_registrations WHERE core=? AND name=?"
            };
            state
                .borrow()
                .store
                .db
                .execute(sql, params![target, name])?;
        }
        Cleanup::RetiredRegistration {
            cli,
            name,
            revision,
        } => {
            if let Some(revision) = revision {
                exec(
                    peer,
                    on,
                    json!(["trp", "plugin-remove", cli, name, revision]),
                )
                .await?;
            } else {
                let current = inventory(peer, on, cli).await?;
                ensure!(
                    !current.contains_key(name),
                    "Previous MCP registration lacks comparable configuration. Keeping current entry."
                );
            }
            if cli == "claude" {
                state.borrow().store.db.execute(
                    "DELETE FROM oauth_registrations WHERE core=? AND name=?",
                    params![core, name],
                )?;
            } else if cli == "agy" {
                state.borrow().store.db.execute(
                    "DELETE FROM agy_registrations WHERE machine=? AND name=?",
                    params![owner, name],
                )?;
            }
        }
        Cleanup::UnverifiedInventory { cli } => {
            ensure!(
                inventory(peer, on, cli).await?.is_empty(),
                "Previous {cli} registration lacks a manifest. Keeping unverifiable entries."
            );
        }
        Cleanup::RepositoryCache {
            control,
            project,
            directory,
        } => {
            exec(
                peer,
                on,
                json!([
                    "trp",
                    "repository-sync",
                    "cache",
                    "remove",
                    control,
                    project,
                    directory,
                    ""
                ]),
            )
            .await?;
        }
        Cleanup::RetiredTrust => cleanup_trust(state, peer, on, core, Some(owner)).await?,
        Cleanup::Project => cleanup_trust(state, peer, on, core, Some(owner)).await?,
        Cleanup::Machine | Cleanup::ControlMachine => {
            for cli in ["claude", "codex", "agy"] {
                exec(peer, on, json!(["trp", "plugin-remove", cli])).await?;
            }
            cleanup_trust(state, peer, on, core, None).await?;
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            tx.execute("DELETE FROM agy_registrations WHERE machine=?1 OR machine IN
                (SELECT owner FROM pending_plugin_cleanup WHERE core=?2 AND owner LIKE 'machine:%')",params![owner,core])?;
            tx.execute("DELETE FROM oauth_registrations WHERE core=?", [core])?;
            tx.execute("DELETE FROM codex_oauth_logins WHERE core=?", [core])?;
            tx.execute("DELETE FROM pending_plugin_cleanup WHERE core=? AND owner<>?
                AND json_type(work,'$.RepositoryCache') IS NULL AND owner NOT IN (SELECT id FROM ssh_machines) AND owner NOT IN (SELECT id FROM config_index)",
                params![core,owner])?;
            tx.commit()?;
        }
        Cleanup::Detach => unreachable!(),
    }
    Ok(())
}

async fn clean_or_defer(state: &Shared, core: &str, owner: &str, work: Cleanup) -> Result<()> {
    if let Some((mut peer, on)) = connected(core).await {
        match clean(state, &mut peer, on.as_deref(), core, owner, &work).await {
            Err(error) if crate::hc::kind(&error) == Some("unavailable") => (),
            result => return result,
        }
    }
    defer(state, core, owner, &work)
}

pub(in crate::control::sessions) async fn remove_cache(
    state: &Shared,
    core: &str,
    owner: &str,
    project: &str,
    directory: &str,
) -> Result<()> {
    let control = state.borrow().store.control_id()?;
    clean_or_defer(
        state,
        core,
        owner,
        Cleanup::RepositoryCache {
            control,
            project: project.into(),
            directory: directory.into(),
        },
    )
    .await
}

async fn retry_rows(state: &Shared) -> Result<()> {
    let rows = {
        let s = state.borrow();
        let mut stmt = s.store.db.prepare(
            "SELECT core,owner,work FROM pending_plugin_cleanup p
             WHERE NOT EXISTS (SELECT 1 FROM config_index WHERE id=p.owner)
             AND NOT EXISTS (SELECT 1 FROM ssh_machines WHERE id=p.owner)
             AND NOT EXISTS (SELECT 1 FROM desktops WHERE json_extract(machine,'$.id')=p.owner)
             ORDER BY owner LIKE 'machine:%',rowid",
        )?;
        stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (core, owner, encoded) in rows {
        let pending:bool=state.borrow().store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending_plugin_cleanup WHERE core=? AND owner=? AND work=?)",
            params![core,owner,encoded],|r|r.get(0))?;
        if !pending {
            continue;
        }
        let result = async {
            let work: Cleanup = serde_json::from_str(&encoded)?;
            match &work {
                Cleanup::Detach => {
                    let registered = state.borrow().store.hc_machines()?.iter().any(|machine| {
                        machine.hc_machine_id.as_deref() == Some(core.as_str())
                    });
                    if !registered {
                        let needs_route: bool = state.borrow().store.db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM pending_plugin_cleanup WHERE core=? AND work<>?)",
                            params![core,encoded], |r|r.get(0))?;
                        if needs_route {return Ok(false);}
                        crate::machine::remove_route(&core).await?;
                    }
                }
                _ => {
                    let Some((mut peer, on)) = connected(&core).await else {
                        return Ok::<_, anyhow::Error>(false);
                    };
                    clean(state, &mut peer, on.as_deref(), &core, &owner, &work).await?;
                }
            }
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            tx.execute(
                "DELETE FROM pending_plugin_cleanup WHERE core=? AND owner=? AND work=?",
                params![core, owner, encoded],
            )?;
            if matches!(work, Cleanup::Machine) {
                tx.execute(
                    "INSERT OR IGNORE INTO pending_plugin_cleanup(core,owner,work) VALUES(?,?,?)",
                    params![core, owner, serde_json::to_string(&Cleanup::Detach)?],
                )?;
            }
            tx.commit()?;
            Ok(true)
        }
        .await;
        if let Err(e) = result {
            eprintln!("Cleanup for {owner} ({core}): {e:#}");
        }
    }
    Ok(())
}

pub(crate) fn start_cleanup(state: Shared) {
    let wake = state.borrow().plugin_cleanup.clone();
    tokio::task::spawn_local(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tokio::select! {_=tick.tick()=>{}, _=wake.notified()=>{}}
            let lock = state.borrow().machine_operations.clone();
            let _guard = lock.lock().await;
            let lock = state.borrow().agy_sync.clone();
            let _agy = lock.lock().await;
            if let Err(e) = retry_rows(&state).await {
                eprintln!("Plugin cleanup: {e:#}");
            }
        }
    });
}

pub(super) fn keep_registration(
    db: &rusqlite::Transaction,
    core: &str,
    cli: &str,
    name: &str,
) -> Result<()> {
    if cli == "agy" {
        db.execute("DELETE FROM agy_registrations WHERE name=?3 AND machine IN (
            SELECT owner FROM pending_plugin_cleanup WHERE core=?1 AND
            json_extract(work,'$.RetiredRegistration.cli')=?2 AND json_extract(work,'$.RetiredRegistration.name')=?3)",
            params![core,cli,name])?;
    }
    db.execute("DELETE FROM pending_plugin_cleanup WHERE core=?1 AND json_extract(work,'$.RetiredRegistration.cli')=?2
            AND json_extract(work,'$.RetiredRegistration.name')=?3",params![core,cli,name])?;
    Ok(())
}

async fn inventory(
    peer: &mut Peer,
    on: Option<&str>,
    cli: &str,
) -> Result<BTreeMap<String, String>> {
    let output = exec(peer, on, json!(["trp", "plugin-inventory", cli])).await?;
    Ok(serde_json::from_str(
        output
            .lines()
            .last()
            .context("Missing MCP registration manifest")?,
    )?)
}

fn known_registrations(
    s: &State,
    core: &str,
    owner: &str,
    cli: &str,
) -> Result<BTreeMap<String, Option<String>>> {
    let (sql, id) = match cli {
        "agy" => (
            "SELECT name,revision FROM agy_registrations WHERE machine=?",
            owner,
        ),
        "claude" => (
            "SELECT name,revision FROM oauth_registrations WHERE core=?",
            core,
        ),
        _ => return Ok(BTreeMap::new()),
    };
    Ok(s.store
        .db
        .prepare(sql)?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) async fn before_machine_add(state: &Shared, core: &str) -> Result<()> {
    let lock = state.borrow().agy_sync.clone();
    let _guard = lock.lock().await;
    let owners = {
        let s = state.borrow();
        s.store
            .db
            .prepare(
                "SELECT owner,work FROM pending_plugin_cleanup WHERE core=? AND work IN (?,?)
            AND owner NOT IN (SELECT id FROM ssh_machines UNION ALL SELECT json_extract(machine,'$.id') FROM desktops)",
            )?
            .query_map(
                params![
                    core,
                    serde_json::to_string(&Cleanup::Machine)?,
                    serde_json::to_string(&Cleanup::ControlMachine)?
                ],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (owner, machine_work) in owners {
        let mut connection = connected(core).await;
        let mut targets = Vec::new();
        let mut stale = Vec::new();
        for cli in ["claude", "agy", "codex"] {
            let known = known_registrations(&state.borrow(), core, &owner, cli)?;
            let observed = if let Some((peer, on)) = connection.as_mut() {
                inventory(peer, on.as_deref(), cli).await.ok()
            } else {
                None
            };
            let entries = match observed {
                Some(entries) => {
                    stale.extend(
                        known
                            .keys()
                            .filter(|name| !entries.contains_key(*name))
                            .cloned()
                            .map(|name| (cli, name)),
                    );
                    entries
                        .into_iter()
                        .map(|(name, revision)| (name, Some(revision)))
                        .collect()
                }
                None => {
                    targets.push(Cleanup::UnverifiedInventory {
                        cli: cli.to_owned(),
                    });
                    known
                }
            };
            targets.extend(entries.into_iter().map(|(name, revision)| {
                Cleanup::RetiredRegistration {
                    cli: cli.to_owned(),
                    name,
                    revision,
                }
            }));
        }
        let trust_lock = state.borrow().trust_operations.clone();
        let trust_guard = trust_lock.lock().await;
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        for (cli, name) in stale {
            if cli == "agy" {
                tx.execute(
                    "DELETE FROM agy_registrations WHERE machine=? AND name=?",
                    params![owner, name],
                )?;
            }
            if cli == "claude" {
                tx.execute(
                    "DELETE FROM oauth_registrations WHERE core=? AND name=?",
                    params![core, name],
                )?;
            }
        }
        for work in targets {
            tx.execute(
                "INSERT OR IGNORE INTO pending_plugin_cleanup(core,owner,work) VALUES(?,?,?)",
                params![core, owner, serde_json::to_string(&work)?],
            )?;
        }
        let mut trusts = 0;
        for table in ["claude_trust", "codex_trust"] {
            trusts += tx.execute(
                &format!("UPDATE OR REPLACE {table} SET owner=? WHERE machine=?"),
                params![owner, core],
            )?;
        }
        if trusts > 0 {
            tx.execute(
                "INSERT OR IGNORE INTO pending_plugin_cleanup(core,owner,work) VALUES(?,?,?)",
                params![core, owner, serde_json::to_string(&Cleanup::RetiredTrust)?],
            )?;
        }
        tx.execute("DELETE FROM pending_plugin_cleanup WHERE core=? AND
            (owner LIKE 'plugin:%' OR owner LIKE 'project:%') AND json_type(work,'$.RepositoryCache') IS NULL AND owner NOT IN (SELECT id FROM config_index)",[core])?;
        tx.execute(
            "DELETE FROM pending_plugin_cleanup WHERE core=? AND owner=? AND work=?",
            params![core, owner, machine_work],
        )?;
        tx.commit()?;
        drop(trust_guard);
    }
    let s = state.borrow();
    let pending:bool=s.store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pending_plugin_cleanup WHERE core=? AND owner LIKE 'machine:%')",[core],|r|r.get(0))?;
    if pending {
        s.plugin_cleanup.notify_one();
    }
    Ok(())
}

pub(in crate::control::sessions) fn offline_machine_confirmation(machine: &Machine) -> Fault {
    let reason = format!(
        "{} is offline. Reconnecting will clear MCP entries starting with troupe- on this Machine, including any existing Claude grants.",
        machine.config.name
    );
    Fault {
        code: 1003,
        subject: None,
        message: reason.clone(),
        data: Some(json!({"target":{"resource":"machine","id":machine.id},"reason":reason})),
    }
}

pub(crate) async fn cleanup_machine(
    state: &Shared,
    machine: &Machine,
    confirmed: bool,
) -> Result<bool, Fault> {
    let Some(core) = &machine.hc_machine_id else {
        return Ok(true);
    };
    let lock = state.borrow().agy_sync.clone();
    let _guard = lock.lock().await;
    let confirmation = || {
        super::confirmation(
            "machine",
            &machine.id.0,
            std::slice::from_ref(&machine.config.name),
        )
    };
    let oauth: bool = state.borrow().store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM oauth_registrations WHERE core=?)",
        [core],
        |r| r.get(0),
    )?;
    if oauth && !confirmed {
        return Err(confirmation());
    }
    if !oauth
        && matches!(&machine.setup, MachineSetup::ConfirmInstall {tools}
        if tools.iter().any(|t|matches!(t.tool,Tool::Trp) && t.current_version.is_none()))
    {
        let recorded: bool = state.borrow().store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agy_registrations WHERE machine=?1
                UNION ALL SELECT 1 FROM claude_trust WHERE machine=?2
                UNION ALL SELECT 1 FROM codex_trust WHERE machine=?2)",
            params![machine.id.0, core],
            |r| r.get(0),
        )?;
        if !recorded {
            return Ok(true);
        }
    }
    let work = if matches!(
        machine.address,
        troupe_contract::config::MachineAddress::Control {}
    ) {
        Cleanup::ControlMachine
    } else {
        Cleanup::Machine
    };
    let Some((mut peer, on)) = connected(core).await else {
        if !confirmed {
            return Err(offline_machine_confirmation(machine));
        }
        defer(state, core, &machine.id.0, &work)?;
        return Ok(false);
    };
    if !confirmed && claude_registered(&mut peer, on.as_deref(), None).await? {
        return Err(confirmation());
    }
    match clean(state, &mut peer, on.as_deref(), core, &machine.id.0, &work).await {
        Err(error) if crate::hc::kind(&error) == Some("unavailable") => {
            defer(state, core, &machine.id.0, &work)?;
            Ok(false)
        }
        result => {
            result?;
            Ok(true)
        }
    }
}

pub(in crate::control::sessions) async fn delete(
    state: &Shared,
    input: RemoveRegistration<PluginId>,
) -> Result<Value, Fault> {
    let machine_lock = state.borrow().machine_operations.clone();
    let _machine_guard = machine_lock.lock().await;
    let lock = state.borrow().agy_sync.clone();
    let _guard = lock.lock().await;
    let name = registration_name(&input.id.0);
    let (oauth, agy) = {
        let s = state.borrow();
        Catalog::read(&s.config)?.prepare_delete(Kind::Plugin, &input.id.0)?;
        let targets = |sql: &str| -> rusqlite::Result<Vec<String>> {
            s.store
                .db
                .prepare(sql)?
                .query_map([&name], |r| r.get(0))?
                .collect()
        };
        (
            targets("SELECT core FROM oauth_registrations WHERE name=? ORDER BY core")?,
            targets("SELECT machine FROM agy_registrations WHERE name=? ORDER BY machine")?,
        )
    };
    if !input.confirm_oauth && !oauth.is_empty() {
        let machines = state.borrow().store.machines()?;
        let mut peer = Peer::bounded(Duration::from_secs(3)).await.ok();
        let local = if let Some(p) = peer.as_mut() {
            p.call("server.status", json!({})).await.ok()
        } else {
            None
        };
        let names = oauth
            .iter()
            .map(|core| {
                if local.as_ref().is_some_and(|v| v["core"]["id"] == *core) {
                    return "Local".to_owned();
                }
                machines
                    .iter()
                    .find(|m| m.hc_machine_id.as_ref() == Some(core))
                    .map(|m| m.config.name.clone())
                    .unwrap_or_else(|| core.clone())
            })
            .collect::<Vec<_>>();
        return Err(confirmation("plugin", &input.id.0, &names));
    }
    for (cli, targets) in [("claude", oauth), ("agy", agy)] {
        for target in targets {
            let core = if cli == "agy" {
                use rusqlite::OptionalExtension;
                let s = state.borrow();
                let retired: Option<String> = s
                    .store
                    .db
                    .query_row(
                        "SELECT core FROM pending_plugin_cleanup WHERE owner=? LIMIT 1",
                        [&target],
                        |r| r.get(0),
                    )
                    .optional()?;
                match retired {
                    Some(core) => core,
                    None => identity(&s, &MachineId(target.clone()))?,
                }
            } else {
                target.clone()
            };
            clean_or_defer(
                state,
                &core,
                &input.id.0,
                Cleanup::Registration {
                    cli: cli.to_owned(),
                    target,
                    name: name.clone(),
                },
            )
            .await?;
        }
    }
    delete_config(state, Kind::Plugin, &input.id.0)
}

pub(in crate::control::sessions) async fn cleanup_project(
    state: &Shared,
    id: &ProjectId,
) -> Result<(), Fault> {
    let lock = state.borrow().machine_operations.clone();
    let _guard = lock.lock().await;
    let cores = {
        let s = state.borrow();
        s.store.db.prepare("SELECT machine FROM claude_trust WHERE owner=?1 UNION SELECT machine FROM codex_trust WHERE owner=?1")?
            .query_map([&id.0],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let caches = super::super::repository_sync::CacheRemoval::check(state, &id.0, None).await?;
    for core in cores {
        clean_or_defer(state, &core, &id.0, Cleanup::Project).await?;
    }
    Ok(caches.remove(state).await?)
}

fn delete_config(state: &Shared, kind: Kind, id: &str) -> Result<Value, Fault> {
    let mut s = state.borrow_mut();
    let mut catalog = Catalog::read(&s.config)?;
    catalog.run(kind, "delete", &json!({"id":id}))?;
    s.publish_config(catalog)?;
    Ok(Value::Null)
}
