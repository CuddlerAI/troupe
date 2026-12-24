#[path = "manager_hot_switch.rs"]
pub(super) mod manager;
use super::*;
use crate::control::last_output_line;
use troupe_contract::config::CliProfileConfig;

pub(super) const FAILURE_LIMIT: i64 = 2;
pub(super) const AGY_SCREEN_HISTORY_LINES: usize = 80;
const KEYPRESS_GUARD_MS: i64 = 10_000;

pub(super) fn role_order<'a>(team: &'a FrozenTeam, pane: &Pane) -> Option<&'a [CliProfileId]> {
    let role = pane.role.as_ref()?;
    team.team
        .config
        .roles
        .iter()
        .find(|member| member.role_id == role.role_id)
        .map(|member| member.cli_order.as_slice())
}

pub(super) fn start(state: &Shared) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        let mut changes = state.borrow().changes.subscribe();
        loop {
            if let Err(error) = recover_interrupted(&state).await {
                eprintln!("Restoring model switch: {error:#}");
            }
            match pending(&state) {
                Ok(ids) => {
                    for id in ids {
                        if let Err(e) = try_pending(&state, &id).await {
                            eprintln!("Dispatch fallback failed {}: {}", id.0, e.message);
                        }
                    }
                }
                Err(e) => eprintln!("Reading dispatch failure count: {e}"),
            }
            tokio::select! {
                result = changes.changed() => if result.is_err() {return},
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    });
}

fn pending(state: &Shared) -> Result<Vec<PaneId>> {
    let s = state.borrow();
    let mut stmt = s.store.db.prepare("SELECT l.pane FROM pane_launches l JOIN runtime_entities p ON p.id=l.pane
        WHERE (l.pending_level=l.profile_index AND l.pending_cause IS NOT NULL OR EXISTS (
        SELECT 1 FROM manager_dispatches d WHERE d.pane=l.pane AND d.failure_level=l.profile_index AND d.failures>=?1))
        AND json_extract(p.value,'$.automaticModel')=1 AND json_extract(p.value,'$.state.activity.kind') IN ('idle','done')
        AND l.touched_ms<=unixepoch('subsec')*1000-?2 AND NOT EXISTS (SELECT 1 FROM pane_model_switches m WHERE m.pane=l.pane)")?;
    let ids: Vec<PaneId> = stmt
        .query_map(params![FAILURE_LIMIT, KEYPRESS_GUARD_MS], |r| {
            Ok(PaneId(r.get(0)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut ready = Vec::new();
    for id in ids {
        let pane: Pane = store::get(&s.store.db, "pane", &id.0)?;
        let wt: Worktree = store::get(&s.store.db, "worktree", &pane.worktree_id.0)?;
        if !super::archive::frozen(&s.store.db, &wt)? {
            ready.push(id);
        }
    }
    Ok(ready)
}

async fn try_pending(state: &Shared, id: &PaneId) -> Result<(), Fault> {
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    let session: Session = store::get(&state.borrow().store.db, "session", &pane.session_id.0)?;
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&session.manager_short_id.0);
    let _guard = lock.lock().await;
    let Some(terminal) = &pane.terminal else {
        return Ok(());
    };
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    let record = peer
        .call("terminal.get", json!({"terminal":terminal.hc_terminal_id}))
        .await?;
    if !safe_to_type(state, &pane, &record)? || !pending(state)?.contains(id) {
        return Ok(());
    }
    let cause: Option<String> = state.borrow().store.db.query_row(
        "SELECT CASE WHEN pending_level=profile_index THEN pending_cause END
         FROM pane_launches WHERE pane=?",
        [&id.0],
        |row| row.get(0),
    )?;
    let cause = cause
        .map(|s| serde_json::from_str(&s))
        .transpose()
        .context("Invalid switch reason")?
        .unwrap_or(SwitchReason::RepeatedFailure);
    let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &pane.worktree_id.0)?;
    let team = panes::working_team(&wt)?;
    let order = role_order(&team, &pane).context("Missing Role order")?;
    let fallback = profile_order::pane_fallback(&state.borrow(), &wt, &pane, &team)?;
    if next_profile(
        &state.borrow(),
        &team.cli_profiles,
        order,
        &fallback,
        pane.current_profile_id.as_ref(),
    )?
    .selected
    .is_none()
    {
        stop_pane_terminal(state, &pane).await?;
        quota::hold(state, id)?;
    } else {
        pane_next_level(state, id.clone(), cause).await?;
    }
    state.borrow().store.db.execute(
        "UPDATE pane_launches SET pending_level=NULL,pending_cause=NULL WHERE pane=?",
        [&id.0],
    )?;
    Ok(())
}

pub(super) fn notify(
    tx: &rusqlite::Transaction,
    pane: &Pane,
    from: &CliProfileId,
    to: &CliProfileId,
    cause: &SwitchReason,
) -> Result<()> {
    store::event(
        tx,
        &Event::Notification {
            reason: NoticeReason::LevelChanged {
                target: InputTarget::Pane {
                    pane_id: pane.id.clone(),
                },
                from: from.clone(),
                to: to.clone(),
                cause: cause.clone(),
            },
            session_id: Some(pane.session_id.clone()),
            pane_id: Some(pane.id.clone()),
            message: format!("{} switched to the next model", pane.name),
        },
    )
}

const VERIFY: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(500);

fn untouched(state: &Shared, id: &PaneId) -> Result<bool> {
    Ok(state.borrow().store.db.query_row(
        "SELECT touched_ms<=unixepoch('subsec')*1000-?2 FROM pane_launches WHERE pane=?1",
        params![id.0, KEYPRESS_GUARD_MS],
        |r| r.get(0),
    )?)
}

pub(super) fn safe_to_type(state: &Shared, pane: &Pane, record: &Value) -> Result<bool> {
    let reports = channels::reports(&state.borrow().store.db, &pane.short_id)?;
    Ok(untouched(state, &pane.id)? && idle_terminal(&reports, record))
}

fn idle_terminal(reports: &[channels::Report], record: &Value) -> bool {
    let mut agents = std::collections::HashSet::new();
    let mut background_work = false;
    for report in reports {
        let data = &report.data;
        if let Some(agent) = data["agent_id"].as_str() {
            match data["hook_event_name"].as_str() {
                Some("SubagentStart") => {
                    agents.insert(agent);
                }
                Some("SubagentStop") => {
                    agents.remove(agent);
                }
                _ => {}
            }
        }
        if data["background_tasks"].is_array() || data["fullyIdle"].is_boolean() {
            background_work = data["fullyIdle"] == false
                || data["background_tasks"]
                    .as_array()
                    .is_some_and(|tasks| !tasks.is_empty());
        }
    }
    agents.is_empty()
        && !background_work
        && matches!(record["status"]["state"].as_str(), Some("idle" | "done"))
        && !record["records"].as_object().is_some_and(|rows| {
            rows.values()
                .any(|r| matches!(r["state"].as_str(), Some("working" | "blocked")))
        })
}

fn model_command(config: &CliProfileConfig) -> Result<(&'static str, String), Fault> {
    let cli = match config.cli {
        Cli::Claude => "claude",
        Cli::Codex => "codex",
        Cli::Agy => "agy",
    };
    let model = &config.model;
    let mut command = format!("/model {model}");
    let argument = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._:/".contains(&c))
    };
    if !argument(model) {
        return Err(Fault::invalid("Invalid model argument".into()));
    }
    if cli == "codex"
        && let Some(effort) = &config.reasoning
    {
        if !argument(effort) {
            return Err(Fault::invalid("Invalid reasoning effort".into()));
        }
        command.push_str(&format!(" --reasoning={effort}"));
    }
    Ok((cli, command))
}

async fn read_default(peer: &mut Peer, on: Option<&str>, cli: &str) -> Result<Option<String>> {
    if cli == "codex" {
        return Ok(None);
    }
    let output = exec(peer, on, json!(["trp", "model-default", cli, "read"])).await?;
    Ok(Some(
        last_output_line(&output, "Missing default model")?.to_owned(),
    ))
}

async fn restore_default(
    peer: &mut Peer,
    on: Option<&str>,
    cli: &str,
    model: &str,
    saved: Option<&str>,
) -> Result<()> {
    if let Some(saved) = saved {
        exec(
            peer,
            on,
            json!(["trp", "model-default", cli, "restore", model, saved.trim()]),
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn same_cli(
    state: &Shared,
    id: &PaneId,
    cause: &SwitchReason,
    index: usize,
    manual: Option<&CliProfile>,
) -> Result<Option<Value>, Fault> {
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    let Some(terminal) = &pane.terminal else {
        return Ok(None);
    };
    let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &pane.worktree_id.0)?;
    let team = profile_order::role_team(&state.borrow().store.db, &wt, &pane)?;
    let Some(order) = role_order(&team, &pane) else {
        return Ok(None);
    };
    let Some(from) = pane.current_profile_id.as_ref() else {
        return Ok(None);
    };
    let fallback = profile_order::pane_fallback(&state.borrow(), &wt, &pane, &team)?;
    let target = manual
        .or_else(|| {
            team.cli_profiles
                .iter()
                .find(|p| Some(&p.id) == order.get(index))
        })
        .context("Missing target CLI Profile")?;
    let next = target.id.clone();
    let accepted;
    let original = match team.cli_profiles.iter().find(|p| p.id == *from) {
        Some(profile) => profile,
        None => {
            let Ok(profile) = state.borrow().accepted.profile(&from.0) else {
                return Ok(None);
            };
            accepted = profile;
            &accepted
        }
    };
    let machine = resolve_profile_machine(&target.config, &fallback);
    if machine != &pane.machine_id
        || profile_order::login_required(&state.borrow(), machine, &target.config.cli)
        || original.config.cli != target.config.cli
        || original.config.flags != target.config.flags
        || pane
            .current_cli_session
            .as_ref()
            .is_some_and(|current| !current.matches_profile(&target.config))
        || (matches!(cause, SwitchReason::Manual)
            && matches!(
                pane.state,
                PaneState::Known {
                    activity: Activity::Blocked { .. }
                }
            ))
    {
        return Ok(None);
    }
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    let addr = &terminal.hc_terminal_id;
    let record = peer.call("terminal.get", json!({"terminal":addr})).await?;
    if record["state"] == "finished" {
        return Ok(None);
    }
    let (cli, command) = model_command(&target.config)?;
    let model = &target.config.model;
    let core = identity(&state.borrow(), &pane.machine_id)?;
    let on = route(&mut peer, &core).await?;
    let machine_lock = state
        .borrow()
        .model_operations
        .for_manager(&format!("{core}/{cli}"));
    let _default_guard = machine_lock.lock().await;
    let saved = read_default(&mut peer, on.as_deref(), cli).await?;
    let prior = json!(pane.state);
    let record = peer.call("terminal.get", json!({"terminal":addr})).await?;
    if !matches!(prior["activity"]["kind"].as_str(), Some("idle" | "done"))
        || !safe_to_type(state, &pane, &record)?
    {
        return Err(Fault::invalid(
            "A Role or background agent is running or awaiting input, or the user just typed"
                .into(),
        ));
    }
    let after = channels::reports(&state.borrow().store.db, &pane.short_id)?
        .last()
        .map_or(0, |r| r.seq);
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        if tx.execute(
            "DELETE FROM pane_model_switches WHERE pane=? AND hook_after IS NOT NULL",
            [&id.0],
        )? > 0
        {
            board_outcome(&tx, &pane, Some("Superseded by another CLI Profile switch"))?;
        }
        tx.execute("INSERT INTO pane_model_switches(pane,machine,cli,terminal,model,saved,target,level) VALUES(?,?,?,?,?,?,?,?)",
            params![id.0,core,cli,addr,model,saved,next.0,index])?;
        let mut updated: Pane = store::get(&tx, "pane", &id.0)?;
        if let Some(profile) = manual {
            profile_switch::pin(&tx, &mut updated, profile)?;
        }
        updated.state = PaneState::Switching {
            from: from.clone(),
            to: next.clone(),
            cause: serde_json::from_value(json!(cause)).context("Invalid switch reason")?,
        };
        store::put(&tx, "pane", &id.0, &updated)?;
        store::event(
            &tx,
            &Event::PaneStateChanged {
                pane_id: id.clone(),
                state: updated.state.clone(),
            },
        )?;
        let key = format!("hot-switch:{}:{}", id.0, crate::db::latest_from(&tx)?);
        handoff::record_start(
            &tx,
            &pane,
            &key,
            "hotSwitch",
            Some(&from.0),
            &next.0,
            json!(cause).as_str(),
        )?;
        tx.commit()?;
        publish(&s)?;
    }
    let console = ModelConsole {
        addr,
        short: &pane.short_id,
        session: pane.current_cli_session.as_ref(),
        pane: Some(id),
    };
    let switched = change_model(state, &mut peer, &console, cli, model, after, &command).await;
    restore_default(&mut peer, on.as_deref(), cli, model, saved.as_deref()).await?;
    if let Err(error) = switched {
        eprintln!("Live switch verification failed {}: {error:#}", id.0);
        let _ = key(&mut peer, addr, "esc").await;
        return restart_level(state, &pane, index, LevelRestart::HotFallback(&next))
            .await
            .map(Some);
    }
    Ok(Some(finish_switch(
        state,
        id,
        &next,
        index,
        pane.state,
        matches!(switched, Ok(Verification::NextHook)).then_some(after),
    )?))
}

pub(super) fn board_outcome(
    tx: &rusqlite::Transaction,
    pane: &Pane,
    failure: Option<&str>,
) -> Result<()> {
    use rusqlite::OptionalExtension;
    let key: Option<String> = tx.query_row(
        "SELECT source_key FROM board_events WHERE session_id=? AND kind='handoffStarted'
         AND json_extract(payload_json,'$.from')=? AND json_extract(payload_json,'$.packet')='hotSwitch'
         ORDER BY rev DESC LIMIT 1", params![pane.session_id.0, pane.id.0], |r| r.get(0)).optional()?;
    if let Some(key) = key {
        handoff::record_outcome(tx, pane, &key, failure)?;
    }
    Ok(())
}

fn finish_switch(
    state: &Shared,
    id: &PaneId,
    target: &CliProfileId,
    level: usize,
    prior: PaneState,
    next_hook_after: Option<u64>,
) -> Result<Value> {
    let mut s = state.borrow_mut();
    let tx = s
        .store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
    if let PaneState::Switching { from, cause, .. } = &pane.state
        && pane.current_profile_id.as_ref() != Some(target)
    {
        notify(&tx, &pane, from, target, cause)?;
    }
    if next_hook_after.is_none() {
        board_outcome(&tx, &pane, None)?;
    }
    pane.current_profile_id = Some(target.clone());
    tx.execute(
        "UPDATE pane_launches SET profile_index=?1,hook_profile=?1,crash_count=0,last_crash_ms=0,agy_manual_model=NULL WHERE pane=?2",
        params![level, id.0],
    )?;
    pane.state = prior;
    tx.execute(
        "UPDATE pane_launches SET agy_switch_model=(
                SELECT model FROM pane_model_switches WHERE pane=?1 AND cli='agy'
             ) WHERE pane=?1",
        [&id.0],
    )?;
    if let Some(after) = next_hook_after {
        tx.execute(
            "UPDATE pane_model_switches SET hook_after=?1,saved=NULL,
                 touch_at_echo=(SELECT touched_ms FROM pane_launches WHERE pane=?2) WHERE pane=?2",
            params![after, id.0],
        )?;
    } else {
        tx.execute("DELETE FROM pane_model_switches WHERE pane=?", [&id.0])?;
    }
    store::event(
        &tx,
        &Event::PaneStateChanged {
            pane_id: id.clone(),
            state: pane.state.clone(),
        },
    )?;
    store::put(&tx, "pane", &id.0, &pane)?;
    tx.commit()?;
    publish(&s)?;
    Ok(json!(pane))
}

async fn recover_interrupted(state: &Shared) -> Result<()> {
    manager::recover(state).await?;
    let rows = {
        let s = state.borrow();
        let mut query = s
            .store
            .db
            .prepare("SELECT pane,machine,cli FROM pane_model_switches")?;
        query
            .query_map([], |r| {
                Ok((
                    PaneId(r.get(0)?),
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, core, cli) in rows {
        let lock = state
            .borrow()
            .model_operations
            .for_manager(&format!("{core}/{cli}"));
        let Ok(_guard) = lock.try_lock() else {
            continue;
        };
        if let Err(error) = recover_pane(state, &id, &core, &cli).await {
            eprintln!("Restoring model switch {}: {error:#}", id.0);
        }
    }
    Ok(())
}

async fn recover_pane(state: &Shared, id: &PaneId, core: &str, cli: &str) -> Result<()> {
    use rusqlite::OptionalExtension;
    let row = state.borrow().store.db.query_row(
        "SELECT terminal,model,saved,target,level,hook_after FROM pane_model_switches WHERE pane=? AND machine=? AND cli=?",
        params![id.0,core,cli], |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,CliProfileId(r.get(3)?),r.get::<_,usize>(4)?,r.get::<_,Option<u64>>(5)?)))
        .optional()?;
    let Some((addr, model, saved, target, level, after)) = row else {
        return Ok(());
    };
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    let session: Session = store::get(&state.borrow().store.db, "session", &pane.session_id.0)?;
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&session.manager_short_id.0);
    let Ok(_guard) = lock.try_lock() else {
        return Ok(());
    };
    if let Some(saved) = saved {
        let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
        let on = route(&mut peer, core).await?;
        exec(
            &mut peer,
            on.as_deref(),
            json!(["trp", "model-default", cli, "restore", model, saved.trim()]),
        )
        .await?;
    }
    if pane
        .terminal
        .as_ref()
        .is_none_or(|t| t.hc_terminal_id != addr)
        || matches!(pane.state, PaneState::Closed)
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        tx.execute("DELETE FROM pane_model_switches WHERE pane=?", [&id.0])?;
        board_outcome(&tx, &pane, Some("Terminal changed before confirmation"))?;
        tx.commit()?;
        publish(&s)?;
        return Ok(());
    }
    if let Some(after) = after {
        let reports = channels::reports(&state.borrow().store.db, &pane.short_id)?;
        match confirmed_hook(
            &reports,
            pane.current_cli_session.as_ref(),
            after,
            cli,
            &model,
        ) {
            Ok(false) => return Ok(()),
            Ok(true) => {
                let mut s = state.borrow_mut();
                let tx = s.store.db.transaction()?;
                tx.execute("DELETE FROM pane_model_switches WHERE pane=?", [&id.0])?;
                board_outcome(&tx, &pane, None)?;
                tx.commit()?;
                publish(&s)?;
                return Ok(());
            }
            Err(error) => eprintln!("Live switch verification failed {}: {error:#}", id.0),
        }
    }
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    let _ = key(&mut peer, &addr, "esc").await;
    restart_level(state, &pane, level, LevelRestart::HotFallback(&target))
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    Ok(())
}

enum Verification {
    Confirmed,
    NextHook,
}

fn hook_matches_model(cli: &str, actual: &str, target: &str) -> bool {
    actual == target
        || (cli == "agy" && crate::model_default::agy_orchestrator_hook_matches(actual, target))
}

fn confirmed_hook(
    reports: &[channels::Report],
    current: Option<&CliSession>,
    after: u64,
    cli: &str,
    model: &str,
) -> Result<bool> {
    let field = if cli == "agy" { "modelName" } else { "model" };
    for report in reports.iter().filter(|r| r.seq > after && r.kind == "hook") {
        let session = report.data["session_id"]
            .as_str()
            .or(report.data["conversationId"].as_str());
        if session
            .zip(current)
            .is_some_and(|(s, current)| s != current.session_id)
        {
            continue;
        }
        if let Some(actual) = report.data[field].as_str() {
            ensure!(
                hook_matches_model(cli, actual, model),
                "Unexpected model in next hook"
            );
            return Ok(true);
        }
    }
    Ok(false)
}

async fn read_screen(peer: &mut Peer, addr: &str, cli: &str) -> Result<String> {
    let lines = if cli == "agy" {
        AGY_SCREEN_HISTORY_LINES
    } else {
        0
    };
    Ok(peer
        .call(
            "terminal.read",
            json!({"terminal":addr,"source":"screen","lines":lines}),
        )
        .await?["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned())
}

async fn key(peer: &mut Peer, addr: &str, key: &str) -> Result<()> {
    peer.call("terminal.keys", json!({"terminal":addr,"keys":[key]}))
        .await?;
    Ok(())
}

struct ModelConsole<'a> {
    addr: &'a str,
    short: &'a ShortId,
    session: Option<&'a CliSession>,
    pane: Option<&'a PaneId>,
}

async fn change_model(
    state: &Shared,
    peer: &mut Peer,
    console: &ModelConsole<'_>,
    cli: &str,
    model: &str,
    after: u64,
    command: &str,
) -> Result<Verification> {
    let addr = console.addr;
    let screen_before = read_screen(peer, addr, cli).await?;
    key(peer, addr, "ctrl+u").await?;
    for ch in command.chars() {
        let code = if ch == ' ' {
            "space".to_owned()
        } else {
            ch.to_string()
        };
        key(peer, addr, &code).await?;
        tokio::time::sleep(Duration::from_millis(16)).await;
    }
    key(peer, addr, "enter").await?;
    verify(state, peer, console, cli, model, after, &screen_before).await
}

async fn verify(
    state: &Shared,
    peer: &mut Peer,
    console: &ModelConsole<'_>,
    cli: &str,
    model: &str,
    after: u64,
    screen_before: &str,
) -> Result<Verification> {
    let addr = console.addr;
    let start = tokio::time::Instant::now();
    let mut confirmed = false;
    loop {
        let reports = channels::reports(&state.borrow().store.db, console.short)?;
        let fresh: Vec<_> = reports.iter().filter(|r| r.seq > after).collect();
        if cli == "claude" {
            let event = |name: &str| fresh.iter().find(|r| r.data["hook_event_name"] == name);
            if let Some(post) = event("PostModelSwitch") {
                let canonical = post.data["to_model"]
                    .as_str()
                    .context("Missing target model")?;
                ensure!(
                    canonical == model || post.data["requested_model"] == model,
                    "Target model mismatch"
                );
                if event("PreModelSwitch").is_some_and(|pre| pre.seq < post.seq)
                    && fresh.iter().any(|r| {
                        r.seq > post.seq
                            && r.kind == "statusline"
                            && r.data["model"]["id"] == canonical
                    })
                {
                    return Ok(Verification::Confirmed);
                }
            } else if !confirmed && start.elapsed() >= Duration::from_millis(1500) {
                key(peer, addr, "enter").await?;
                confirmed = true;
            }
        } else {
            let current = read_screen(peer, addr, cli).await?;
            let count = model_echo_count(&current, cli, model);
            if count > model_echo_count(screen_before, cli, model) {
                if cli == "agy"
                    && let Some(id) = console.pane
                {
                    state.borrow().store.db.execute(
                        "UPDATE pane_launches SET agy_switch_echoes=? WHERE pane=?",
                        params![count, id.0],
                    )?;
                }
                return Ok(
                    if confirmed_hook(&reports, console.session, after, cli, model)? {
                        Verification::Confirmed
                    } else {
                        Verification::NextHook
                    },
                );
            }
        }
        ensure!(
            start.elapsed() < VERIFY,
            "Timed out waiting for model switch signal"
        );
        tokio::time::sleep(POLL).await;
    }
}

pub(super) fn model_echo_count(screen: &str, cli: &str, model: &str) -> usize {
    screen
        .lines()
        .filter(|line| {
            if cli == "agy" {
                line.split_once("Model set to ").is_some_and(|(_, label)| {
                    crate::model_default::agy_echo_matches_model(label, model)
                })
            } else {
                line.split_once("Model changed to ")
                    .and_then(|(_, label)| label.split_whitespace().next())
                    == Some(model)
            }
        })
        .count()
}

enum LaunchKey<'a> {
    Pane(&'a str),
    Short(&'a str),
}

struct ActiveLaunch {
    id: String,
    observed_model: Option<String>,
    delivery: launch::Delivery,
    started_ms: i64,
    hook_profile: Option<usize>,
    hook_cli: Option<String>,
    hook_flags: Option<String>,
    screen_selected: bool,
}

impl ActiveLaunch {
    fn is_pending_started(&self) -> bool {
        self.started_ms > 0 && self.delivery == launch::Delivery::Pending
    }

    fn recorded_target(&self) -> Option<(troupe_contract::config::Cli, Vec<String>)> {
        let cli = serde_json::from_value(Value::String(self.hook_cli.clone()?)).ok()?;
        let flags = serde_json::from_str(self.hook_flags.as_deref()?).ok()?;
        Some((cli, flags))
    }
}

fn active_launch(db: &rusqlite::Connection, key: LaunchKey<'_>) -> Result<Option<ActiveLaunch>> {
    use rusqlite::OptionalExtension;
    let failed = launch::Delivery::sql_in(launch::Delivery::is_launch_failed);
    let (query, value) = match key {
        LaunchKey::Pane(owner) => (
            format!(
                "SELECT pane,observed_model,delivery,started_ms,hook_profile,hook_cli,hook_flags,agy_manual_model IS NOT NULL FROM pane_launches
                 WHERE pane=? AND hook_generation=launch_generation AND delivery NOT IN {failed}"
            ),
            owner,
        ),
        LaunchKey::Short(short) => (
            format!(
                "SELECT owner,observed_model,delivery,started_ms,hook_profile,hook_cli,hook_flags,agy_manual_model IS NOT NULL
                 FROM doc_owners JOIN pane_launches ON owner=pane
                 WHERE kind='pane' AND short=? AND hook_generation=launch_generation AND delivery NOT IN {failed}"
            ),
            short,
        ),
    };
    Ok(db
        .query_row(&query, [value], |row| {
            Ok(ActiveLaunch {
                id: row.get(0)?,
                observed_model: row.get(1)?,
                delivery: row.get(2)?,
                started_ms: row.get(3)?,
                hook_profile: row.get(4)?,
                hook_cli: row.get(5)?,
                hook_flags: row.get(6)?,
                screen_selected: row.get(7)?,
            })
        })
        .optional()?)
}

pub(crate) fn pane_cli_target(
    db: &rusqlite::Connection,
    owner: &str,
    pane: &Pane,
) -> Option<(troupe_contract::config::Cli, Vec<String>)> {
    if matches!(pane.state, PaneState::Closed) {
        return None;
    }
    let launch = active_launch(db, LaunchKey::Pane(owner)).ok().flatten();
    let resolve_from_team = |profile: &CliProfileId, team: &FrozenTeam| {
        team.cli_profiles
            .iter()
            .find(|candidate| candidate.id == *profile)
            .map(|candidate| (candidate.config.cli.clone(), candidate.config.flags.clone()))
    };
    let launch_target =
        |pending_only: bool| -> Option<(troupe_contract::config::Cli, Vec<String>)> {
            let launch = launch.as_ref()?;
            let ready = if pending_only {
                launch.is_pending_started()
            } else {
                launch.started_ms > 0
            };
            if !ready {
                return None;
            }
            if let Some(target) = launch.recorded_target() {
                return Some(target);
            }
            let wt: Worktree = store::get(db, "worktree", &pane.worktree_id.0).ok()?;
            let team = profile_order::role_team(db, &wt, pane).ok()?;
            let profile = role_order(&team, pane)?.get(launch.hook_profile?)?;
            resolve_from_team(profile, &team)
        };
    if pane.terminal.is_none() {
        return launch_target(true);
    }
    if let Some(target) = launch.as_ref().and_then(ActiveLaunch::recorded_target) {
        return Some(target);
    }
    let wt: Worktree = store::get(db, "worktree", &pane.worktree_id.0).ok()?;
    let team = profile_order::role_team(db, &wt, pane).ok()?;
    pane.current_profile_id
        .as_ref()
        .and_then(|profile| resolve_from_team(profile, &team))
        .or_else(|| {
            pane.current_cli_session
                .as_ref()
                .map(|session| (session.cli.clone(), session.flags.clone()))
        })
        .or_else(|| launch_target(false))
}

pub(crate) fn pane_cli(
    db: &rusqlite::Connection,
    owner: &str,
    pane: &Pane,
) -> Option<troupe_contract::config::Cli> {
    pane_cli_target(db, owner, pane).map(|(cli, _)| cli)
}

pub(crate) fn observe(tx: &rusqlite::Transaction, short: &str, body: &Value) -> Result<()> {
    use rusqlite::OptionalExtension;
    let event = crate::hook::event_name(body);
    let post = event == Some("PostModelSwitch");
    let Some(model) = body["to_model"]
        .as_str()
        .filter(|_| post)
        .or_else(|| body["model"].as_str())
        .or_else(|| body["modelName"].as_str())
        .or_else(|| body.pointer("/model/id").and_then(Value::as_str))
    else {
        return Ok(());
    };
    let Some(launch) = active_launch(tx, LaunchKey::Short(short))? else {
        return Ok(());
    };
    let mut pane: Pane = store::get(tx, "pane", &launch.id)?;
    if matches!(pane.state, PaneState::Closed) {
        return Ok(());
    }
    let launching =
        launch.is_pending_started() && (pane.terminal.is_none() || event == Some("SessionStart"));
    let id = launch.id;
    let previous = launch.observed_model;
    let screen_selected = launch.screen_selected;
    if pane.terminal.is_none() && !launching {
        return Ok(());
    }
    if !launching
        && let Some(session) = &pane.current_cli_session
        && let Some(incoming) = body["session_id"]
            .as_str()
            .or(body["conversationId"].as_str())
        && incoming != session.session_id
    {
        return Ok(());
    }
    tx.execute(
        "UPDATE pane_launches SET observed_model=? WHERE pane=?",
        params![model, id],
    )?;
    if launching {
        return Ok(());
    }
    let check: Option<(bool, String, bool, String)> = tx
        .query_row(
            "SELECT hook_after IS NOT NULL AND touch_at_echo IS NOT NULL,model,coalesce(l.touched_ms > s.touch_at_echo,0),s.cli
         FROM pane_model_switches s JOIN pane_launches l USING(pane) WHERE pane=?",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    if let Some((awaiting_hook, target, user_typed, cli)) = &check {
        if !awaiting_hook || !(body["model"].is_string() || body["modelName"].is_string()) {
            return Ok(());
        }
        let matches_target = hook_matches_model(cli, model, target);
        if !matches_target && !user_typed {
            tx.execute(
                "UPDATE pane_model_switches SET touch_at_echo=NULL WHERE pane=?",
                [&id],
            )?;
            return Ok(());
        }
        tx.execute("DELETE FROM pane_model_switches WHERE pane=?", [&id])?;
        board_outcome(
            tx,
            &pane,
            (!matches_target).then_some("Hook reported a different model"),
        )?;
        if matches_target {
            return Ok(());
        }
    } else if matches!(pane.state, PaneState::Switching { .. })
        || (!post && previous.as_deref().is_none_or(|prior| prior == model))
    {
        return Ok(());
    }
    let wt: Worktree = store::get(tx, "worktree", &pane.worktree_id.0)?;
    let team = profile_order::role_team(tx, &wt, &pane)?;
    let Some(order) = role_order(&team, &pane) else {
        return Ok(());
    };
    let current_profile = team
        .cli_profiles
        .iter()
        .find(|p| Some(&p.id) == pane.current_profile_id.as_ref());
    let current_target = pane
        .current_cli_session
        .as_ref()
        .map(|s| (&s.cli, s.flags.as_slice()))
        .or_else(|| current_profile.map(|p| (&p.config.cli, p.config.flags.as_slice())));
    let current_cli = current_target.map(|(cli, _)| cli);
    if check.is_none() && screen_selected && current_cli == Some(&Cli::Agy) {
        return Ok(());
    }
    let matches_orchestrator = |profile: &CliProfile| {
        current_cli == Some(&Cli::Agy)
            && profile.config.cli == Cli::Agy
            && crate::model_default::agy_orchestrator_hook_matches(model, &profile.config.model)
    };
    if current_profile.is_some_and(matches_orchestrator) {
        if check.is_none() {
            return Ok(());
        }
    } else {
        let matching = order.iter().enumerate().find(|(_, id)| {
            team.cli_profiles.iter().any(|p| {
                p.id == **id
                    && current_target.is_some_and(|(cli, flags)| {
                        p.config.cli == *cli && p.config.flags.as_slice() == flags
                    })
                    && (p.config.model == model
                        || body["requested_model"] == p.config.model
                        || matches_orchestrator(p))
            })
        });
        set_manual_profile(tx, &mut pane, matching)?;
    }
    save_manual_selection(tx, &mut pane)
}

fn set_manual_profile(
    tx: &rusqlite::Transaction,
    pane: &mut Pane,
    matching: Option<(usize, &CliProfileId)>,
) -> Result<()> {
    pane.current_profile_id = matching.map(|(_, profile)| profile.clone());
    if let Some((index, _)) = matching {
        tx.execute(
            "UPDATE pane_launches SET profile_index=?1,hook_profile=?1 WHERE pane=?2",
            params![index, pane.id.0],
        )?;
    }
    Ok(())
}

fn save_manual_selection(tx: &rusqlite::Transaction, pane: &mut Pane) -> Result<()> {
    pane.automatic_model = false;
    tx.execute(
        "UPDATE pane_launches SET pending_level=NULL,pending_cause=NULL WHERE pane=?",
        [&pane.id.0],
    )?;
    tx.execute(
        "UPDATE manager_dispatches SET failures=0 WHERE pane=?",
        [&pane.id.0],
    )?;
    store::put(tx, "pane", &pane.id.0, pane)
}

pub(super) async fn wait_for_agy_confirmation(terminal: &str) -> bool {
    let wait = async {
        let mut peer = Peer::bounded(Duration::from_secs(2)).await?;
        peer.set_io_timeout(Duration::from_secs(35));
        peer.call(
            "terminal.wait",
            json!({"terminal":terminal, "output":"Model set to ", "timeout":30}),
        )
        .await
    }
    .await;
    let check_screen =
        wait.is_ok_and(|result| matches!(result["reason"].as_str(), Some("output" | "timeout")));
    tokio::time::sleep(POLL).await;
    check_screen
}

pub(super) fn agy_screen_selection(screen: &str) -> Option<String> {
    let mut lines = screen.trim_end().lines().rev();
    let footer = lines.next()?.trim().rsplit("  ").next()?.trim();
    let selection = footer
        .strip_prefix("auto · ")
        .or_else(|| footer.strip_prefix("plan · "))
        .unwrap_or(footer);
    if !selection.contains(" · ") {
        return None;
    }
    let model = crate::model_default::agy_slug(selection);
    while let Some(line) = lines.next() {
        if let Some(label) = line.trim().strip_prefix("⎿  Model set to ") {
            if lines.next()?.trim() != "> /model" {
                return None;
            }
            if let Some(planner) = label.strip_prefix("Orchestrator: ") {
                let (planner, _) = planner.split_once(" plans,")?;
                if model != format!("orchestrator-{}", crate::model_default::agy_slug(planner)) {
                    return None;
                }
                return Some(
                    crate::model_default::agy_orchestrator_from_echo(label)
                        .unwrap_or(&model)
                        .to_owned(),
                );
            }
            if let Some(id) = crate::model_default::agy_orchestrator_from_echo(label) {
                return selection
                    .starts_with("Orchestrator · ")
                    .then(|| id.to_owned());
            }
            return crate::model_default::agy_echo_matches_model(label, &model).then_some(model);
        }
        if line.trim() == "> /model" || line.trim().starts_with("⎿  Exited /model") {
            return None;
        }
    }
    None
}

fn sync_agy_switch_echoes(
    tx: &rusqlite::Transaction,
    id: &PaneId,
    previous_count: Option<usize>,
    count: usize,
    lower_only: bool,
) -> Result<bool> {
    if count == 0 {
        tx.execute(
            "UPDATE pane_launches SET agy_switch_model=NULL,agy_switch_echoes=NULL WHERE pane=?",
            [&id.0],
        )?;
        return Ok(true);
    }
    let should_update = if lower_only {
        previous_count.is_none_or(|previous| count < previous)
    } else {
        previous_count != Some(count)
    };
    if should_update {
        tx.execute(
            "UPDATE pane_launches SET agy_switch_echoes=? WHERE pane=?",
            params![count, id.0],
        )?;
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn observe_agy_screen(
    state: &Shared,
    id: &PaneId,
    terminal: &Terminal,
    screen: &str,
) -> Result<()> {
    let selection = agy_screen_selection(screen);
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
    if !matches!(pane.state, PaneState::Known { .. })
        || !pane.terminal.as_ref().is_some_and(|t| {
            t.machine_id == terminal.machine_id && t.hc_terminal_id == terminal.hc_terminal_id
        })
    {
        return Ok(());
    }
    let (manual, switched, previous_count): (Option<String>, Option<String>, Option<usize>) = tx
        .query_row(
            "SELECT agy_manual_model,agy_switch_model,agy_switch_echoes FROM pane_launches WHERE pane=?",
            [&id.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
    let Some(model) = selection else {
        if let Some(switched) = switched.as_deref()
            && sync_agy_switch_echoes(
                &tx,
                id,
                previous_count,
                model_echo_count(screen, "agy", switched),
                true,
            )?
        {
            tx.commit()?;
        }
        return Ok(());
    };
    if switched.as_ref() == Some(&model) {
        let count = model_echo_count(screen, "agy", &model);
        if previous_count.is_none_or(|previous| count <= previous) {
            if sync_agy_switch_echoes(&tx, id, previous_count, count, false)? {
                tx.commit()?;
            }
            return Ok(());
        }
    }
    if manual.as_ref() == Some(&model) {
        return Ok(());
    }
    let wt: Worktree = store::get(&tx, "worktree", &pane.worktree_id.0)?;
    let team = profile_order::role_team(&tx, &wt, &pane)?;
    let Some(order) = role_order(&team, &pane) else {
        return Ok(());
    };
    let current_flags = pane
        .current_cli_session
        .as_ref()
        .map(|s| s.flags.as_slice())
        .or_else(|| {
            team.cli_profiles
                .iter()
                .find(|p| Some(&p.id) == pane.current_profile_id.as_ref())
                .map(|p| p.config.flags.as_slice())
        });
    let matching = order.iter().enumerate().find(|(_, id)| {
        team.cli_profiles.iter().any(|p| {
            p.id == **id
                && p.config.cli == Cli::Agy
                && current_flags.is_none_or(|flags| p.config.flags.as_slice() == flags)
                && p.config.model == model
        })
    });
    set_manual_profile(&tx, &mut pane, matching)?;
    tx.execute(
        "UPDATE pane_launches SET agy_manual_model=?,agy_switch_model=NULL,agy_switch_echoes=NULL WHERE pane=?",
        params![model, id.0],
    )?;
    tx.execute("DELETE FROM pane_model_switches WHERE pane=?", [&id.0])?;
    save_manual_selection(&tx, &mut pane)?;
    tx.commit()?;
    publish(&s)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use troupe_contract::config::{CliProfileConfig, RoleConfig, TeamConfig, TeamRole};

    #[test]
    fn cli_corpus_agy_orchestrator_selection_matches_the_footer() {
        let screen = include_str!("../../tests/fixtures/agy/orchestrator-screen.txt");
        assert_eq!(
            agy_screen_selection(screen).as_deref(),
            Some("gemini-pro-orchestrator-neon")
        );
    }

    #[test]
    fn cli_corpus_codex_model_switch_counts_only_the_requested_model() {
        let screen = include_str!("../../tests/fixtures/codex/model-echo-screen.txt");
        assert_eq!(model_echo_count(screen, "codex", "gpt-6.2-astra"), 1);
        assert_eq!(model_echo_count(screen, "codex", "gpt-6.2-sol"), 1);
        assert_eq!(model_echo_count(screen, "codex", "gpt-6"), 0);
    }

    pub(crate) fn seed_pane(
        cli: Cli,
        primary_model: &str,
        attempt: i64,
        delivery: &str,
        current_cli_session: Option<CliSession>,
        observed_model: Option<&str>,
    ) -> (tempfile::TempDir, crate::db::Store) {
        let dir = tempfile::tempdir().unwrap();
        let mut db = crate::db::Store::open_test_file(dir.path()).unwrap();
        let primary = CliProfileId("profile:primary".into());
        let secondary = CliProfileId("profile:secondary".into());
        let role_id = RoleId("role:rd".into());
        let wt = Worktree {
            id: WorktreeId("wt:1".into()),
            session_id: SessionId("session:1".into()),
            name: "w1".into(),
            primary_machine_id: MachineId("machine:m".into()),
            frozen_team: FrozenTeam {
                project_rules: None,
                team: Team {
                    id: TeamId("team:1".into()),
                    project_id: None,
                    config: TeamConfig {
                        name: "t".into(),
                        roles: vec![TeamRole {
                            role_id: role_id.clone(),
                            count: 1,
                            cli_order: vec![primary.clone(), secondary.clone()],
                            overrides: String::new(),
                            skills: Vec::new(),
                        }],
                    },
                },
                roles: vec![Role {
                    id: role_id.clone(),
                    config: RoleConfig {
                        name: "rd".into(),
                        instructions: String::new(),
                        writes_code: true,
                    },
                    source_link: None,
                }],
                cli_profiles: vec![
                    CliProfile {
                        id: primary.clone(),
                        config: CliProfileConfig {
                            name: "primary".into(),
                            cli: cli.clone(),
                            model: primary_model.into(),
                            reasoning: None,
                            flags: Vec::new(),
                            machine_id: None,
                        },
                    },
                    CliProfile {
                        id: secondary,
                        config: CliProfileConfig {
                            name: "secondary".into(),
                            cli,
                            model: "other-model".into(),
                            reasoning: None,
                            flags: Vec::new(),
                            machine_id: None,
                        },
                    },
                ],
            },
            added_roles: Vec::new(),
            activity: Activity::Idle,
            seen_at: None,
            prepare_terminal: None,
            layout: None,
            delivery_branches: Vec::new(),
            wake_leftovers: vec![],
            archive_progress: ArchiveProgress::NotStarted,
        };
        let pane = Pane {
            id: PaneId("pane:1".into()),
            short_id: ShortId("p1".into()),
            session_id: SessionId("session:1".into()),
            worktree_id: WorktreeId("wt:1".into()),
            name: "rd".into(),
            machine_id: MachineId("machine:m".into()),
            terminal: Some(Terminal {
                machine_id: MachineId("machine:m".into()),
                hc_terminal_id: "t1".into(),
            }),
            role: Some(RoleInstance {
                role_id,
                agent: "rd".into(),
            }),
            state: PaneState::Known {
                activity: Activity::Idle,
            },
            last_screen: None,
            current_cli_session,
            handoff_history: Vec::new(),
            dispatch: None,
            current_profile_id: Some(primary),
            automatic_model: true,
            transfer_progress: None,
            seen_at: None,
        };
        let session_row = test_session(&SessionId("session:1".into()), &WorktreeId("wt:1".into()));
        let tx = db.db.transaction().unwrap();
        store::put(&tx, "session", &session_row.id.0, &session_row).unwrap();
        store::put(&tx, "worktree", "wt:1", &wt).unwrap();
        store::put(&tx, "pane", "pane:1", &pane).unwrap();
        tx.execute(
            "INSERT INTO doc_owners(kind,owner,short) VALUES('pane','pane:1','p1')",
            [],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO pane_launches(pane,attempt,started_ms,delivery,observed_model,launch_generation,hook_generation,hook_profile)
             VALUES('pane:1',?,1000,?,?,1,1,0)",
            params![attempt, delivery, observed_model],
        )
        .unwrap();
        tx.commit().unwrap();
        (dir, db)
    }

    #[tokio::test]
    async fn interrupted_hot_switch_on_an_archived_pane_finishes_cleanup() -> Result<()> {
        let (dir, mut store) = seed_pane(Cli::Claude, "first", 1, "complete", None, None);
        let id = PaneId("pane:1".into());
        let tx = store.db.transaction()?;
        let pane: Pane = store::get(&tx, "pane", &id.0)?;
        let session = &pane.session_id;
        let mut session_row: Session = store::get(&tx, "session", &session.0)?;
        session_row.phase = SessionPhase::Executing;
        store::put(&tx, "session", &session.0, &session_row)?;
        handoff::record_start(
            &tx,
            &pane,
            "test:switch",
            "hotSwitch",
            Some("profile:primary"),
            "profile:secondary",
            None,
        )?;
        tx.execute(
            "INSERT INTO pane_model_switches(pane,machine,cli,terminal,model,target,level)
             VALUES(?,'machine:m','claude','t1','other-model','profile:secondary',1)",
            [&id.0],
        )?;
        tx.execute(
            "INSERT INTO archive_records(session,record) VALUES(?,?)",
            params![
                session.0,
                json!({"boardSummary":{"finalRev":"1"}}).to_string()
            ],
        )?;
        session_row.phase = SessionPhase::Archived;
        store::put(&tx, "session", &session.0, &session_row)?;
        tx.commit()?;
        drop(store);
        let state = crate::control::test_state_on_disk(dir.path())?;
        panes::mark_closed(&state, &id)?;
        recover_pane(&state, &id, "machine:m", "claude").await?;
        let state = state.borrow();
        let db = &state.store.db;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM pane_model_switches WHERE pane=?",
                [&id.0],
                |row| row.get::<_, i64>(0)
            )?,
            0
        );
        assert_eq!(crate::board::latest(db, session)?.0, 1);
        Ok(())
    }

    fn run_observe(db: &mut crate::db::Store, body: Value) -> (Option<String>, Pane) {
        let tx = db.db.transaction().unwrap();
        observe(&tx, "p1", &body).unwrap();
        tx.commit().unwrap();
        let observed: Option<String> = db
            .db
            .query_row(
                "SELECT observed_model FROM pane_launches WHERE pane='pane:1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let pane: Pane = store::get(&db.db, "pane", "pane:1").unwrap();
        (observed, pane)
    }

    #[test]
    fn attempt_two_session_start_updates_observed_model_without_disabling_automatic_model() {
        let cases = [
            (
                Cli::Agy,
                "gemini-4-neon-high",
                Some(CliSession {
                    cli: Cli::Agy,
                    session_id: "conv-attempt-1".into(),
                    flags: Vec::new(),
                }),
                json!({
                    "hookEventName": "SessionStart",
                    "conversationId": "conv-attempt-2",
                    "modelName": "gemini-4-neon-high",
                }),
            ),
            (
                Cli::Agy,
                "gemini-4-neon-high",
                None,
                json!({
                    "hookEventName": "SessionStart",
                    "conversationId": "conv-attempt-2",
                    "modelName": "gemini-4-neon-high",
                }),
            ),
            (
                Cli::Claude,
                "claude-opus-5-5",
                Some(CliSession {
                    cli: Cli::Claude,
                    session_id: "sess-attempt-1".into(),
                    flags: Vec::new(),
                }),
                json!({
                    "hook_event_name": "SessionStart",
                    "session_id": "sess-attempt-2",
                    "model": "claude-opus-5-5",
                }),
            ),
            (
                Cli::Codex,
                "gpt-6.2-sol",
                None,
                json!({
                    "hook_event_name": "SessionStart",
                    "session_id": "codex-attempt-2",
                    "model": "gpt-6.2-sol",
                }),
            ),
        ];
        for (cli, expected_model, prior_session, body) in cases {
            let (_dir, mut db) = seed_pane(
                cli,
                expected_model,
                2,
                "pending",
                prior_session,
                Some("old-model"),
            );
            let (observed, pane) = run_observe(&mut db, body);
            assert_eq!(observed.as_deref(), Some(expected_model));
            assert!(pane.automatic_model);
        }
    }

    #[test]
    fn attempt_one_pending_session_start_with_terminal_updates_observed_model_without_manual_switch()
     {
        let cases = [
            (
                Cli::Agy,
                "gemini-4-neon-high",
                "conv-previous",
                json!({
                    "hookEventName": "SessionStart",
                    "conversationId": "conv-relaunch",
                    "modelName": "gemini-4-neon-high",
                }),
            ),
            (
                Cli::Claude,
                "claude-opus-5-5",
                "sess-previous",
                json!({
                    "hook_event_name": "SessionStart",
                    "session_id": "sess-relaunch",
                    "model": "claude-opus-5-5",
                }),
            ),
        ];
        for (cli, expected_model, prior_id, body) in cases {
            let (_dir, mut db) = seed_pane(
                cli.clone(),
                expected_model,
                1,
                "pending",
                Some(CliSession {
                    cli,
                    session_id: prior_id.into(),
                    flags: Vec::new(),
                }),
                Some("old-model"),
            );
            let (observed, pane) = run_observe(&mut db, body);
            assert_eq!(observed.as_deref(), Some(expected_model));
            assert!(pane.automatic_model);
        }
    }

    #[test]
    fn complete_delivery_model_change_still_marks_manual_selection() {
        let cases = [
            (
                Cli::Agy,
                "gemini-4-neon-high",
                "complete",
                "conv-1",
                json!({
                    "hookEventName": "Stop",
                    "conversationId": "conv-1",
                    "modelName": "other-model",
                }),
            ),
            (
                Cli::Claude,
                "claude-opus-5-5",
                "sent",
                "sess-1",
                json!({
                    "hook_event_name": "Stop",
                    "session_id": "sess-1",
                    "model": "other-model",
                }),
            ),
        ];
        for (cli, initial_model, delivery, session_id, body) in cases {
            let (_dir, mut db) = seed_pane(
                cli.clone(),
                initial_model,
                1,
                delivery,
                Some(CliSession {
                    cli,
                    session_id: session_id.into(),
                    flags: Vec::new(),
                }),
                Some(initial_model),
            );
            let (observed, pane) = run_observe(&mut db, body);
            assert_eq!(observed.as_deref(), Some("other-model"));
            assert!(!pane.automatic_model);
            assert_eq!(
                pane.current_profile_id,
                Some(CliProfileId("profile:secondary".into()))
            );
        }
    }

    #[test]
    fn observe_ignores_agy_manual_model_for_non_agy_cli() -> Result<()> {
        let mut store = crate::db::Store::open_test_in_memory()?;
        let claude_id = CliProfileId("cli-profile:claude-1".into());
        let haiku_id = CliProfileId("cli-profile:claude-2".into());
        let p_claude = CliProfile {
            id: claude_id.clone(),
            config: CliProfileConfig {
                name: "claude-1".into(),
                cli: Cli::Claude,
                model: "level-claude".into(),
                reasoning: None,
                flags: vec![],
                machine_id: None,
            },
        };
        let p_haiku = CliProfile {
            id: haiku_id.clone(),
            config: CliProfileConfig {
                name: "claude-2".into(),
                cli: Cli::Claude,
                model: "claude-haiku".into(),
                reasoning: None,
                flags: vec![],
                machine_id: None,
            },
        };
        let role_id = RoleId("role:reviewer".into());
        let wt = Worktree {
            id: WorktreeId("wt:1".into()),
            session_id: SessionId("session:1".into()),
            name: "w".into(),
            primary_machine_id: MachineId("machine:local".into()),
            frozen_team: FrozenTeam {
                project_rules: None,
                team: Team {
                    id: TeamId("team:1".into()),
                    project_id: None,
                    config: TeamConfig {
                        name: "t".into(),
                        roles: vec![TeamRole {
                            role_id: role_id.clone(),
                            count: 1,
                            cli_order: vec![claude_id.clone(), haiku_id.clone()],
                            overrides: String::new(),
                            skills: vec![],
                        }],
                    },
                },
                roles: vec![Role {
                    id: role_id.clone(),
                    source_link: None,
                    config: RoleConfig {
                        name: "reviewer".into(),
                        writes_code: false,
                        instructions: String::new(),
                    },
                }],
                cli_profiles: vec![p_claude, p_haiku],
            },
            added_roles: vec![],
            activity: Activity::Idle,
            seen_at: None,
            prepare_terminal: None,
            layout: None,
            delivery_branches: vec![],
            wake_leftovers: vec![],
            archive_progress: ArchiveProgress::NotStarted,
        };
        let pane = Pane {
            id: PaneId("pane:1".into()),
            short_id: ShortId("a".into()),
            session_id: wt.session_id.clone(),
            worktree_id: wt.id.clone(),
            name: "reviewer".into(),
            machine_id: wt.primary_machine_id.clone(),
            terminal: Some(Terminal {
                machine_id: wt.primary_machine_id.clone(),
                hc_terminal_id: "t2".into(),
            }),
            role: Some(RoleInstance {
                role_id,
                agent: "reviewer".into(),
            }),
            state: PaneState::Known {
                activity: Activity::Idle,
            },
            last_screen: None,
            current_cli_session: Some(CliSession {
                cli: Cli::Claude,
                session_id: "claude-s1".into(),
                flags: Vec::new(),
            }),
            handoff_history: vec![],
            dispatch: None,
            current_profile_id: Some(claude_id),
            automatic_model: true,
            transfer_progress: None,
            seen_at: None,
        };
        let session_row = test_session(&wt.session_id, &wt.id);
        let tx = store.db.transaction()?;
        store::put(&tx, "session", &session_row.id.0, &session_row)?;
        store::put(&tx, "worktree", &wt.id.0, &wt)?;
        store::put(&tx, "pane", &pane.id.0, &pane)?;
        tx.execute(
            "INSERT INTO doc_owners(kind,owner,short,generation) VALUES('pane',?1,'a',0)",
            [&pane.id.0],
        )?;
        tx.execute(
            "INSERT INTO pane_launches(pane,attempt,delivery,launch_generation,hook_generation,agy_manual_model)
             VALUES(?1,1,'complete',1,1,'gemini-pro-orchestrator')",
            [&pane.id.0],
        )?;
        observe(
            &tx,
            "a",
            &json!({"hook_event_name":"PostModelSwitch","session_id":"claude-s1","to_model":"claude-haiku"}),
        )?;
        let updated: Pane = store::get(&tx, "pane", &pane.id.0)?;
        assert!(!updated.automatic_model);
        assert_eq!(updated.current_profile_id, Some(haiku_id));
        Ok(())
    }
}

#[cfg(test)]
#[path = "hot_switch_proptest.rs"]
mod proptest_hot_switch;
