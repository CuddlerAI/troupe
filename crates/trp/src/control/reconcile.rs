use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};

async fn reconcile_startups(
    state: &Shared,
    peer: &mut Peer,
    rows: &[Value],
) -> Result<HashSet<String>> {
    let control = state.borrow().store.control_id()?;
    let mut known = HashSet::new();
    for row in rows {
        let labels = &row["labels"];
        let (Some(owner), Some(generation), Some(addr)) = (
            labels["troupe-session"].as_str(),
            labels["troupe-startup"]
                .as_str()
                .and_then(|label| ManagerStartup::parse_label(label, &control)),
            row["address"].as_str(),
        ) else {
            continue;
        };
        if !owner.starts_with("session:") {
            continue;
        }
        let session = store::get_opt::<Session>(&state.borrow().store.db, "session", owner)?;
        if let Some(session) = session {
            if session
                .manager_terminal
                .as_ref()
                .is_some_and(|t| t.hc_terminal_id == addr)
            {
                continue;
            }
            if (manager_starting(&session) || session.manager_terminal.is_some())
                && ManagerStartup::generation(&state.borrow().store.db, &session)? == generation
            {
                if manager_starting(&session) {
                    known.insert(addr.to_owned());
                }
                continue;
            }
        }
        archive::remove_terminal(peer, addr, true).await?;
        known.insert(addr.to_owned());
    }
    Ok(known)
}

async fn scan(state: &Shared, peer: &mut Peer) -> Result<Vec<UnknownTerminal>> {
    let status = peer.call("server.status", json!({})).await?;
    let local = status["core"]["id"].as_str().context("missing hc core")?;
    let machines = peer.call("machine.list", json!({})).await?;
    let mut cores = HashMap::new();
    cores.insert("", local);
    for row in machines["machines"]
        .as_array()
        .context("missing hc machines")?
    {
        if row["state"] == "connected"
            && let (Some(name), Some(id)) = (row["name"].as_str(), row["id"].as_str())
        {
            cores.insert(name, id);
        }
    }
    let inventory = peer.call("terminal.list", json!({})).await?;
    let rows = inventory["terminals"]
        .as_array()
        .context("missing hc terminals")?;
    let mut known = reconcile_startups(state, peer, rows).await?;
    let by_address: HashMap<_, _> = rows
        .iter()
        .filter_map(|r| Some((r["address"].as_str()?, r)))
        .collect();
    let s = state.borrow();
    let is_owner = |terminal: &Terminal, key: &str, owner: &str| -> Result<bool> {
        let route = terminal
            .hc_terminal_id
            .split_once('/')
            .map_or("", |(route, _)| route);
        let core = identity(&s, &terminal.machine_id)?;
        Ok(cores.get(route) == Some(&core.as_str())
            && by_address
                .get(terminal.hc_terminal_id.as_str())
                .is_some_and(|row| row["labels"][key] == owner))
    };
    for shell in store::list::<ProjectTerminal>(&s.store.db, project_terminals::KIND)? {
        if let Some(t) = shell.terminal
            && is_owner(&t, project_terminals::LABEL, &shell.id.0)?
        {
            known.insert(t.hc_terminal_id);
        }
    }
    for p in store::list::<Pane>(&s.store.db, "pane")? {
        if let Some(t) = p.terminal
            && is_owner(&t, "troupe-pane", &p.id.0)?
        {
            known.insert(t.hc_terminal_id);
        }
    }
    for session in store::list::<Session>(&s.store.db, "session")? {
        if let Some(t) = session.manager_terminal
            && is_owner(&t, "troupe-session", &session.id.0)?
        {
            known.insert(t.hc_terminal_id);
        }
    }
    for wt in store::list::<Worktree>(&s.store.db, "worktree")? {
        if let Some(t) = wt.prepare_terminal
            && is_owner(&t, "troupe-worktree", &wt.id.0)?
        {
            known.insert(t.hc_terminal_id);
        }
    }
    let mut ids = HashMap::new();
    for m in s.store.hc_machines()? {
        if let Some(core) = m.hc_machine_id {
            ids.insert(core, m.id);
        }
    }
    let mut found = Vec::new();
    for (address, row) in &by_address {
        if known.contains(*address)
            || row["labels"]["troupe-rewind"]
                .as_str()
                .is_some_and(|short| s.rewinds.contains(short))
        {
            continue;
        }
        let (route, _) = address.split_once('/').unwrap_or(("", address));
        let Some(core) = cores.get(route) else {
            continue;
        };
        let mut parent = row["parent"].as_str().map(str::to_owned);
        let mut visited = HashSet::new();
        let mut owned = false;
        while let Some(mut addr) = parent {
            if !route.is_empty() && !addr.contains('/') {
                addr = format!("{route}/{addr}");
            }
            if known.contains(&addr) {
                owned = true;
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
        if owned {
            continue;
        }
        let labels = row["labels"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, v)| format!("{key}={}", v.as_str().unwrap_or("")))
            .collect::<Vec<_>>();
        let machine_id = ids
            .get(*core)
            .cloned()
            .unwrap_or_else(|| MachineId(format!("machine:{core}")));
        found.push(UnknownTerminal {
            terminal: Terminal {
                machine_id,
                hc_terminal_id: (*address).to_owned(),
            },
            label: labels.join(", "),
            created_ms: row["created_ms"]
                .as_i64()
                .context("missing terminal creation time")?,
        });
    }
    Ok(found)
}

pub(crate) fn list(db: &rusqlite::Connection) -> Result<Vec<UnknownTerminal>> {
    raw_list(db)?
        .into_iter()
        .map(|r| Ok(serde_json::from_str(&r)?))
        .collect()
}

pub(crate) fn raw_list(db: &rusqlite::Connection) -> Result<Vec<String>> {
    db.prepare("SELECT value FROM unmatched_terminals WHERE kept=0 ORDER BY machine,address")?
        .query_map([], |r| r.get::<_, String>(0))?
        .map(|r| Ok(r?))
        .collect()
}

fn sync(state: &Shared, found: Vec<UnknownTerminal>) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let before = json!(list(&tx)?);
    let mut previous = tx
        .prepare("SELECT machine,address,created FROM unmatched_terminals")?
        .query_map([], |r| {
            Ok((
                (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    for item in found {
        let t = &item.terminal;
        previous.remove(&(t.machine_id.0.clone(), t.hc_terminal_id.clone()));
        tx.execute("INSERT INTO unmatched_terminals(machine,address,created,value) VALUES(?,?,?,?)
           ON CONFLICT(machine,address) DO UPDATE SET kept=(created=excluded.created AND kept),created=excluded.created,value=excluded.value",
           params![t.machine_id.0,t.hc_terminal_id,item.created_ms,json!(item).to_string()])?;
    }
    for ((machine, address), _) in previous {
        tx.execute(
            "DELETE FROM unmatched_terminals WHERE machine=? AND address=? AND kept=0",
            params![machine, address],
        )?;
    }
    let terminals = list(&tx)?;
    let changed = json!(&terminals) != before;
    if changed {
        store::event(&tx, &Event::UnrecognizedTerminalsChanged { terminals })?;
    }
    tx.commit()?;
    if changed {
        publish(&s)?;
    }
    Ok(())
}

pub(super) fn start(state: &Shared) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        loop {
            let lock = state.borrow().inventory_lock.clone();
            {
                let _guard = lock.lock().await;
                if let Ok(mut peer) = Peer::bounded(Duration::from_secs(3)).await
                    && let Ok(found) = scan(&state, &mut peer).await
                    && let Err(error) = sync(&state, found)
                {
                    eprintln!("Checking hc terminal: {error}");
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

pub(super) async fn resolve(state: &Shared, input: ResolveTerminal) -> Result<Value, Fault> {
    use rusqlite::OptionalExtension;
    let lock = state.borrow().inventory_lock.clone();
    let _guard = lock.lock().await;
    let t = input.terminal;
    let created = state
        .borrow()
        .store
        .db
        .query_row(
            "SELECT created FROM unmatched_terminals WHERE machine=? AND address=? AND kept=0",
            params![t.machine_id.0, t.hc_terminal_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .ok_or_else(|| Fault::invalid("Terminal is not pending".into()))?;
    let mut peer = Peer::bounded(Duration::from_secs(3)).await?;
    let found = scan(state, &mut peer).await?;
    if !found.iter().any(|c| {
        c.created_ms == created
            && input.created_ms == created
            && c.terminal.machine_id == t.machine_id
            && c.terminal.hc_terminal_id == t.hc_terminal_id
    }) {
        sync(state, found)?;
        return Err(Fault::invalid(
            "Terminal changed. Refresh and select again.".into(),
        ));
    }
    if matches!(input.decision, TerminalDecision::End) {
        peer.call("terminal.kill", json!({"terminal":t.hc_terminal_id}))
            .await?;
    }
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    match input.decision {
        TerminalDecision::Keep => tx.execute(
            "UPDATE unmatched_terminals SET kept=1 WHERE machine=? AND address=?",
            params![t.machine_id.0, t.hc_terminal_id],
        )?,
        TerminalDecision::End => tx.execute(
            "DELETE FROM unmatched_terminals WHERE machine=? AND address=?",
            params![t.machine_id.0, t.hc_terminal_id],
        )?,
    };
    store::event(
        &tx,
        &Event::UnrecognizedTerminalsChanged {
            terminals: list(&tx)?,
        },
    )?;
    tx.commit()?;
    publish(&s)?;
    Ok(Value::Null)
}
