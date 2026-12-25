#[path = "dispatch/capture.rs"]
pub(super) mod capture;
#[path = "dispatch/verdict.rs"]
pub(super) mod verdict;
use super::*;
use crate::hc::Entry;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use troupe_contract::{
    board::{BoardBinding, BoardEvent, BoardEventKind, BoardFact, BoardReferenceKind},
    conversation::ConversationContent,
};
use trp::screen::empty_input;

pub(super) async fn report(
    state: &Shared,
    short: &str,
    on: &str,
    entry: &Entry,
) -> Result<Value, Fault> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        result: String,
        file: Option<String>,
        dispatch: Option<DispatchId>,
        supersedes: Option<u32>,
        #[serde(flatten)]
        review: verdict::Input,
    }
    let mut input: Input = decode(entry.data["input"].clone())?;
    let request = entry
        .request_id
        .as_deref()
        .context("Missing report request ID")?;
    let route_owner = |db: &Connection| -> Result<(String, String), Fault> {
        db.query_row(
            "SELECT kind,owner FROM doc_owners JOIN doc_routes USING(short)
            WHERE short=? AND machine=? AND token=?",
            params![short, on, entry.token],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|_| Fault::invalid("Invalid Role identity".into()))
    };
    let (kind, owner) = route_owner(&state.borrow().store.db)?;
    if kind == "session" {
        if input.dispatch.is_some() || input.review.supplied() || input.supersedes.is_some() {
            return Err(Fault::invalid(
                "Dispatch ID does not belong to this Pane".into(),
            ));
        }
        let session: Session = store::get(&state.borrow().store.db, "session", &owner)?;
        if handoff::acknowledge_manager(
            state,
            &session,
            input.file.as_deref().unwrap_or(""),
            &input.result,
        )
        .await?
        {
            return Ok(Value::Null);
        }
        return Err(Fault::invalid(
            "Manager is not waiting for a Handoff note".into(),
        ));
    }
    let id = owner;
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id)?;
    let session: Session = store::get(&state.borrow().store.db, "session", &pane.session_id.0)?;
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&session.manager_short_id.0);
    let _guard = lock.lock().await;
    let validate_owner = |db: &Connection| -> Result<(), Fault> {
        let (kind, owner) = route_owner(db)?;
        if kind != "pane" || owner != id {
            return Err(Fault::invalid("Invalid Role identity".into()));
        }
        Ok(())
    };
    validate_owner(&state.borrow().store.db)?;
    if state.borrow().store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM role_reports WHERE pane=? AND request=?)",
        params![id, request],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(Value::Null);
    }
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id)?;
    let reviewer = verdict::reviewer(&pane);
    if !reviewer
        && (input.review.verdict.is_some()
            || input.review.head.is_some()
            || input.review.repo.is_some())
    {
        return Err(Fault::invalid(
            "Only a Reviewer can report a review verdict, repository or HEAD".into(),
        ));
    }
    if input.supersedes.is_some() && (reviewer || input.review.pr.is_none()) {
        return Err(Fault::invalid(
            "A coding Role must specify --pr NEW with --supersedes OLD".into(),
        ));
    }
    let mut fact = BoardFact::new(BoardEventKind::Reported, &input.result);
    fact.from = Some(pane.id.0.clone());
    fact.to = Some(session.manager_id.0.clone());
    if input.dispatch.is_some() {
        capture::reported_dispatch(
            &state.borrow().store.db,
            &pane,
            input.dispatch.as_ref(),
            None,
            &mut fact,
        )?;
    }
    let registration = if let Some(pr) = input.review.pr
        && !reviewer
    {
        let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &pane.worktree_id.0)?;
        if !panes::working_team(&wt)?.roles.iter().any(|r| {
            pane.role.as_ref().is_some_and(|role| role.role_id == r.id) && launch::in_worktree(r)
        }) {
            return Err(Fault::invalid(
                "Only coding Roles can register delivery PRs".into(),
            ));
        }
        Some(delivery::ledger::registration(state, &session, pr, input.supersedes).await?)
    } else {
        None
    };
    if !input.review.supplied()
        && let Some(file) = &input.file
        && handoff::acknowledge(state, &pane, file, &input.result).await?
    {
        return Ok(Value::Null);
    }
    let project = board_items::item_project(&state.borrow().accepted, &session.manager_id)?;
    let mut body = escape(&input.result);
    let relative = if let Some(file) = input.file {
        let (destination, relative) = conclusion(state, &pane, &file, |relative| {
            if let Some(delivery) = &registration {
                let s = state.borrow();
                delivery.validate(&s.store.db, &s.accepted)?;
            }
            if reviewer && input.review.supplied() {
                let db = &state.borrow().store.db;
                if input.dispatch.is_none() {
                    capture::reported_dispatch(db, &pane, None, Some(relative), &mut fact)?;
                }
                input
                    .review
                    .resolve(db, &pane, verdict::request_id(&fact)?, &project)?;
            }
            Ok(())
        })
        .await?;
        fact.outputs.push(capture::reference(
            BoardReferenceKind::ArtifactRef,
            "Conclusion",
            &session.manager_id.0,
            &destination,
        ));
        body.push(' ');
        body.push_str(&escape(&destination));
        Some(relative)
    } else {
        None
    };
    let branch = if reviewer {
        None
    } else {
        delivery::report_branch(state, &pane, &project).await
    };
    let message = format!("<troupe from=\"{}\">{body}</troupe>", escape(&pane.name));
    let mut s = state.borrow_mut();
    let State {
        store, accepted, ..
    } = &mut *s;
    let tx = store
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    validate_owner(&tx)?;
    if fact.dispatch_id.is_none() {
        capture::reported_dispatch(&tx, &pane, None, relative.as_deref(), &mut fact)?;
    }
    if let Some(dispatch) = &fact.dispatch_id
        && tx.execute(
            "UPDATE manager_dispatches SET reported=1 WHERE pane=? AND request=?
             AND status IN ('sent','uncertain') AND reported=0 AND failure IS NULL",
            params![id, dispatch.0.trim_start_matches("dispatch:")],
        )? == 0
    {
        return Err(Fault::invalid(
            "Dispatch ID does not match a pending dispatch for this Pane".into(),
        ));
    }
    if let Some(registration) = registration {
        registration.save(&tx, accepted, fact.item_id.as_deref())?;
    }
    if let Some(branch) = branch {
        delivery::remember_report(&tx, &pane, &branch)?;
    }
    if reviewer && input.review.supplied() {
        let project = board_items::item_project(accepted, &session.manager_id)?;
        input.review.pending(&tx, &pane, &fact, &project)?;
    }
    let mut current: Pane = store::get(&tx, "pane", &id)?;
    if let Some(dispatch) = &mut current.dispatch
        && Some(&dispatch.id) == fact.dispatch_id.as_ref()
    {
        dispatch.state = DispatchState::Reported;
        store::put(&tx, "pane", &id, &current)?;
    }
    let card = conversation::entry(
        &tx,
        &pane.session_id,
        request,
        ConversationContent::Forwarded {
            text: message.clone(),
        },
    )?;
    conversation::append(&tx, &card)?;
    enqueue(&tx, &session.id.0, &message, true)?;
    fact.outputs.push(capture::reference(
        BoardReferenceKind::TextSummary,
        "Result",
        &id,
        &input.result,
    ));
    fact.outputs.push(capture::reference(
        BoardReferenceKind::ConversationEntry,
        "Forwarded report",
        &session.id.0,
        &card.id,
    ));
    crate::board::append(&tx, &session.id, &format!("report:{id}:{request}"), |tx| {
        if let (Some(item_id), Some(BoardBinding::Exact)) = (&fact.item_id, &fact.binding)
            && let Some(mut item) = crate::board::item(tx, &session.id, item_id)?
        {
            let project = board_items::item_project(accepted, &session.manager_id)?;
            let before = item.links.len();
            for link in board_links::reported(&project.config, &input.result) {
                board_items::attach_pr(&mut item, link);
            }
            if item.links.len() > before {
                item.version = item
                    .version
                    .checked_add(1)
                    .context("WorkItem version limit exceeded")?;
                item.updated_at = crate::board::timestamp(tx)?;
                fact.item_after = Some(item);
            }
        }
        Ok(fact)
    })?;
    tx.execute(
        "INSERT INTO role_reports(session,pane,request) VALUES(?,?,?)",
        params![session.id.0, id, request],
    )?;
    let outstanding: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM manager_dispatches WHERE pane=? AND status='sent' AND reported=0 AND failure IS NULL
         AND turn_ended=0)",
        [&id],
        |r| r.get(0),
    )?;
    if turn_in_progress(&current.state) && !outstanding {
        tx.execute(
            "INSERT OR REPLACE INTO pane_turn_reports(pane,session) VALUES(?,?)",
            params![id, session.id.0],
        )?;
    }
    tx.commit()?;
    publish(&s)?;
    Ok(Value::Null)
}

pub(super) fn recover_receipts(state: &Shared) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s
        .store
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let pending = tx.prepare("SELECT d.pane,d.request FROM manager_dispatches d JOIN runtime_entities p ON p.kind='pane' AND p.id=d.pane
        JOIN runtime_entities s ON s.id=json_extract(p.value,'$.sessionId') AND s.kind='session'
        WHERE d.status='sending' AND json_extract(s.value,'$.phase')<>'archived'
        AND NOT EXISTS(SELECT 1 FROM archive_records a WHERE a.session=s.id)")?
        .query_map([], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (pane, request) in pending {
        let pane = store::get(&tx, "pane", &pane)?;
        capture::dispatch_receipt(&tx, &pane, &request, false, None)?;
    }
    let answers = tx.prepare("SELECT a.pane,a.request,json_extract(a.receipt_input,'$.prompt'),json_extract(a.receipt_input,'$.option')
        FROM pane_answers a JOIN runtime_entities p ON p.id=a.pane AND p.kind='pane'
        JOIN runtime_entities s ON s.id=a.session AND s.kind='session' AND s.id=json_extract(p.value,'$.sessionId')
        WHERE a.status='sending' AND a.receipt_input IS NOT NULL AND json_extract(s.value,'$.phase')<>'archived'
        AND NOT EXISTS(SELECT 1 FROM archive_records ar WHERE ar.session=s.id)")?
        .query_map([],|r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (pane, request, prompt, option) in answers {
        let pane = store::get(&tx, "pane", &pane)?;
        capture::answer_receipt(&tx, &pane, &request, prompt, option, false)?;
    }
    tx.commit()?;
    publish(&s)
}

pub(super) fn end_turn(db: &Connection, pane: &str) -> rusqlite::Result<usize> {
    db.execute(
        "UPDATE manager_dispatches SET turn_ended=1 WHERE pane=? AND status='sent' AND reported=0 AND turn_ended=0",
        [pane],
    )
}

fn turn_in_progress(state: &PaneState) -> bool {
    let busy =
        |activity: &Activity| matches!(activity, Activity::Working | Activity::Blocked { .. });
    match state {
        PaneState::Known { activity } => busy(activity),
        PaneState::Unknown { last_known, .. } => last_known.as_ref().is_some_and(busy),
        PaneState::Switching { .. } | PaneState::Closed => false,
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

async fn conclusion(
    state: &Shared,
    pane: &Pane,
    file: &str,
    validate: impl FnOnce(&str) -> Result<(), Fault>,
) -> Result<(String, String), Fault> {
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    let location = review::role_location(state, &mut peer, pane).await?;
    let path = Path::new(file);
    let relative = path
        .strip_prefix(&location.role_directory)
        .context("Result must be in the Role's Session directory")?;
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(Fault::invalid("Invalid result path".into()));
    }
    let relative_text = relative.to_str().context("Result path must be UTF-8")?;
    let issued:bool=state.borrow().store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM manager_dispatches WHERE pane=? AND status IN ('sent','uncertain') AND conclusion=?)",
        params![pane.id.0,relative_text],|r|r.get(0))?;
    if !issued && relative != launch::initial_conclusion(&pane.name) {
        return Err(Fault::invalid(
            "Result file path does not match dispatch".into(),
        ));
    }
    validate(relative_text)?;
    let dest = Path::new(&location.manager_directory).join(relative);
    exec(
        &mut peer,
        location.route.as_deref(),
        json!([
            "trp",
            "conclusion-path",
            "read",
            &location.role_directory,
            relative
        ]),
    )
    .await?;
    let read = peer
        .call("file.read", json!({"on":location.route,"path":path}))
        .await?;
    if read["last"] != read["lines"] {
        return Err(anyhow::anyhow!("Incomplete result file read").into());
    }
    let bytes = read["text"].as_str().context("Missing result content")?;
    artifacts::write_authoritative(
        state,
        &pane.session_id,
        artifacts::ArtifactKind::Result,
        relative_text,
        bytes.as_bytes(),
    )?;
    if location.plan.core != location.manager_core
        && let MachineRoute::Address(target) =
            available_route(state, &mut peer, &location.manager_core).await?
    {
        exec(
            &mut peer,
            target.as_deref(),
            json!([
                "trp",
                "conclusion-path",
                "write",
                &location.manager_directory,
                relative
            ]),
        )
        .await?;
        peer.call(
            "file.write",
            json!({"on":target,"path":dest,"data":STANDARD.encode(bytes)}),
        )
        .await?;
    }
    Ok((
        dest.to_string_lossy().into_owned(),
        relative_text.to_owned(),
    ))
}

pub(super) fn check(state: &Shared, session: &str, entry: &Entry) -> Result<Value, Fault> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        agent: String,
        dispatch: String,
        reason: Option<String>,
        #[serde(flatten)]
        review: verdict::Input,
    }
    let input: Input = decode(entry.data["input"].clone())?;
    let failed = entry.data["method"] == "pane.fail";
    let check_id = entry
        .request_id
        .as_deref()
        .context("Missing verification request ID")?;
    let mut pane = review::role(state, session, &input.agent)?;
    if input.review.supplied() && (failed || !verdict::reviewer(&pane)) {
        return Err(Fault::invalid(
            "Review options require pane ok for a Reviewer".into(),
        ));
    }
    let request = input
        .dispatch
        .strip_prefix("dispatch:")
        .context("Invalid dispatch ID")?;
    if failed && input.reason.as_deref().is_none_or(|r| r.trim().is_empty()) {
        return Err(Fault::invalid("Missing failure reason".into()));
    }
    let mut s = state.borrow_mut();
    let State {
        store, accepted, ..
    } = &mut *s;
    let tx = store
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx.execute(
        "INSERT OR IGNORE INTO dispatch_checks(pane,request) VALUES(?,?)",
        params![pane.id.0, check_id],
    )? == 0
    {
        return Ok(Value::Null);
    }
    let level: usize = tx.query_row(
        "SELECT profile_index FROM pane_launches WHERE pane=?",
        [&pane.id.0],
        |row| row.get(0),
    )?;
    let item: Option<Option<String>> = tx
        .query_row(
            "UPDATE manager_dispatches SET failure=?1, failure_level=?2, reported=1,
        failures=CASE WHEN ?3=0 THEN 0 WHEN failure_level=?2 THEN min(?6, failures+1) ELSE 1 END
        WHERE pane=?4 AND request=?5 AND status IN ('sent','uncertain') RETURNING board_item_id",
            params![
                input.reason,
                level,
                failed && pane.automatic_model,
                pane.id.0,
                request,
                hot_switch::FAILURE_LIMIT
            ],
            |r| r.get(0),
        )
        .optional()?;
    let Some(item) = item else {
        return Err(Fault::invalid(
            "Dispatch ID does not belong to this Role".into(),
        ));
    };
    let kind = if failed {
        BoardEventKind::ReworkRequested
    } else {
        BoardEventKind::ReportAccepted
    };
    let title = if failed {
        "Rework requested"
    } else {
        "Report accepted"
    };
    let mut fact = capture::manager_fact(&tx, &pane, kind, title)?;
    fact.item_id = item;
    fact.dispatch_id = Some(DispatchId(input.dispatch.clone()));
    fact.binding = Some(BoardBinding::Exact);
    fact.detail = input.reason;
    let last: Option<String> = tx.query_row("SELECT payload_json FROM board_events WHERE session_id=? AND dispatch_id=? AND kind='reported' ORDER BY rev DESC LIMIT 1",
        params![session,input.dispatch], |r| r.get(0)).optional()?;
    if let Some(last) = last {
        fact.inputs = serde_json::from_str::<BoardEvent>(&last)
            .map_err(anyhow::Error::from)?
            .fact
            .outputs;
    }
    crate::board::append(
        &tx,
        &pane.session_id,
        &format!("check:{}:{check_id}", pane.id.0),
        |_| Ok(fact.clone()),
    )?;
    if failed {
        tx.execute("UPDATE dispatch_reviews SET receipt_state='invalidated' WHERE pane=? AND request=? AND receipt_state='pending'",params![pane.id.0,request])?;
    } else if verdict::reviewer(&pane) {
        let session: Session = store::get(&tx, "session", session)?;
        let project = board_items::item_project(accepted, &session.manager_id)?;
        verdict::confirm(&tx, &pane, request, input.review, &project, &fact)?;
    }
    if let Some(dispatch) = &mut pane.dispatch
        && dispatch.id.0 == input.dispatch
    {
        dispatch.state = if failed {
            DispatchState::Failed
        } else {
            DispatchState::Reported
        };
        store::put(&tx, "pane", &pane.id.0, &pane)?;
    }
    tx.commit()?;
    publish(&s)?;
    Ok(Value::Null)
}

fn waiting_prompt(status: &Value) -> Option<String> {
    let root = &status["status"];
    let record = if root["state"] == "blocked" {
        root
    } else {
        status["records"]
            .as_object()?
            .values()
            .find(|r| r["state"] == "blocked")?
    };
    Some(record["msg"].as_str().unwrap_or("").to_owned())
}

const ANSWER_HOLD_MS: i64 = 3000;

pub(super) async fn answer(state: &Shared, session: &str, entry: &Entry) -> Result<Value, Fault> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        agent: String,
        option: String,
    }
    let input: Input = decode(entry.data["input"].clone())?;
    let mut keys: Vec<String> = input.option.split_whitespace().map(str::to_owned).collect();
    if keys.is_empty() {
        return Err(Fault::invalid("Missing option".into()));
    }
    let request = entry
        .request_id
        .as_deref()
        .context("Missing answer request ID")?;
    let pane = review::role(state, session, &input.agent)?;
    let previous: Option<(String, i64)> = state
        .borrow()
        .store
        .db
        .query_row(
            "SELECT status,prompt FROM pane_answers WHERE pane=? AND request=?",
            params![pane.id.0, request],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((status, shown)) = previous {
        if status == "sent" {
            return Ok(Value::Null);
        }
        if status == "sending" {
            let mut s = state.borrow_mut();
            let tx = s
                .store
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let prompt: Option<String> = tx.query_row(
                "SELECT json_extract(event,'$.state.activity.message') FROM events WHERE sequence=? AND json_extract(event,'$.paneId')=?",
                params![shown,pane.id.0], |r| r.get(0)).optional()?.flatten();
            let prompt = prompt.unwrap_or_else(|| format!("Confirmation {shown}"));
            capture::answer_receipt(&tx, &pane, request, prompt, input.option, false)?;
            tx.commit()?;
            publish(&s)?;
        }
        return Err(Fault::invalid("Previous answer delivery uncertain".into()));
    }
    let terminal = pane
        .terminal
        .as_ref()
        .ok_or_else(|| Fault::invalid("Role has not started".into()))?;
    let addr = &terminal.hc_terminal_id;
    let mut peer = Peer::bounded(Duration::from_secs(30)).await?;
    let status = peer.call("terminal.get", json!({"terminal":addr})).await?;
    let prompt = if let Some(prompt) = waiting_prompt(&status) {
        prompt
    } else {
        let codex = pane
            .current_profile_id
            .as_ref()
            .and_then(|id| state.borrow().accepted.profile(&id.0).ok())
            .is_some_and(|profile| profile.config.cli == troupe_contract::config::Cli::Codex);
        if !codex {
            return Err(Fault::invalid("Role is not awaiting confirmation".into()));
        }
        let screen = peer
            .call("terminal.read", json!({"terminal":addr,"source":"screen"}))
            .await?;
        let question =
            super::pane_status::codex_question_state(screen["text"].as_str().unwrap_or(""))
                .ok_or_else(|| Fault::invalid("Role is not awaiting confirmation".into()))?;
        if question.collapsed {
            let mut expanded = vec!["shift+left".to_owned()];
            expanded.extend(keys);
            keys = expanded;
        }
        question.prompt
    };
    let held = {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        let shown: i64 = tx.query_row(
            "SELECT coalesce(max(sequence),0) FROM events
             WHERE json_extract(event,'$.kind')='paneStateChanged' AND json_extract(event,'$.paneId')=?",
            [&pane.id.0],
            |r| r.get(0),
        )?;
        let held: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pane_answers WHERE pane=? AND prompt=?
             AND answered_ms>CAST(unixepoch('subsec')*1000 AS INTEGER)-?)",
            params![pane.id.0, shown, ANSWER_HOLD_MS],
            |r| r.get(0),
        )?;
        if !held {
            tx.execute(
                "INSERT INTO pane_answers(session,pane,request,status,prompt,answered_ms,receipt_input)
                 VALUES(?,?,?,'sending',?,CAST(unixepoch('subsec')*1000 AS INTEGER),json_object('prompt',?,'option',?))",
                params![session, pane.id.0, request, shown, prompt, input.option],
            )?;
        }
        tx.commit()?;
        held
    };
    if held {
        return Err(Fault::invalid(
            "Already answered. Wait for the Role status to update.".into(),
        ));
    }
    let sent = peer
        .call("terminal.keys", json!({"terminal":addr,"keys":keys}))
        .await;
    let rejected = sent
        .as_ref()
        .err()
        .and_then(crate::hc::kind)
        .is_some_and(|kind| {
            matches!(
                kind,
                "finished" | "not_found" | "invalid_params" | "machine_unknown"
            )
        });
    let mut s = state.borrow_mut();
    let tx = s
        .store
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    if rejected {
        tx.execute(
            "DELETE FROM pane_answers WHERE pane=? AND request=?",
            params![pane.id.0, request],
        )?;
    } else {
        capture::answer_receipt(&tx, &pane, request, prompt, input.option, sent.is_ok())?;
    }
    tx.commit()?;
    publish(&s)?;
    if let Err(error) = sent {
        return Err(if rejected {
            error
        } else {
            error.context("Answer delivery uncertain. Check the Role terminal.")
        }
        .into());
    }
    Ok(Value::Null)
}

pub(super) fn rewrite_manager_dir_text(text: &str, old_dir: &str, new_dir: &str) -> String {
    let old_trimmed = old_dir.trim_end_matches('/');
    let new_trimmed = new_dir.trim_end_matches('/');
    if old_trimmed.is_empty() || old_trimmed == new_trimmed {
        return text.to_owned();
    }
    let old_prefix = format!("{old_trimmed}/");
    let new_prefix = format!("{new_trimmed}/");
    let escaped_old = escape(&old_prefix);
    let escaped_new = escape(&new_prefix);
    let updated = if escaped_old != old_prefix {
        text.replace(&escaped_old, &escaped_new)
    } else {
        text.to_owned()
    };
    updated.replace(&old_prefix, &new_prefix)
}

fn rewrite_event_paths(value: &mut Value, old_dir: &str, new_dir: &str) {
    match value {
        Value::String(text) => {
            *text = rewrite_manager_dir_text(text, old_dir, new_dir);
        }
        Value::Array(items) => {
            for item in items {
                rewrite_event_paths(item, old_dir, new_dir);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                rewrite_event_paths(item, old_dir, new_dir);
            }
        }
        _ => {}
    }
}

pub(super) fn rewrite_queued_manager_dir(
    tx: &Transaction,
    session: &SessionId,
    old_dir: &str,
    new_dir: &str,
) -> Result<()> {
    if old_dir.trim_end_matches('/').is_empty()
        || old_dir.trim_end_matches('/') == new_dir.trim_end_matches('/')
    {
        return Ok(());
    }
    for table in ["manager_queue", "manager_turn_notices"] {
        let rows: Vec<(i64, String, String)> = {
            let mut stmt = tx.prepare(&format!(
                "SELECT sequence,event,message FROM {table} WHERE session=?"
            ))?;
            stmt.query_map([&session.0], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        for (sequence, raw_event, message) in rows {
            let updated_message = rewrite_manager_dir_text(&message, old_dir, new_dir);
            let mut event: Value = serde_json::from_str(&raw_event)?;
            rewrite_event_paths(&mut event, old_dir, new_dir);
            let updated_event = event.to_string();
            if updated_message != message || updated_event != raw_event {
                tx.execute(
                    &format!("UPDATE {table} SET event=?,message=? WHERE session=? AND sequence=?"),
                    params![updated_event, updated_message, session.0, sequence],
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn enqueue(tx: &Transaction, session: &str, message: &str, report: bool) -> Result<()> {
    tx.execute("INSERT INTO manager_queue SELECT sequence,?,event,?,? FROM events WHERE sequence=last_insert_rowid()",params![session,message,report])?;
    Ok(())
}

pub(super) fn register_wait(
    state: &Shared,
    session: &str,
    short: &str,
    entry: &Entry,
) -> Result<()> {
    ensure!(entry.data["input"] == json!({}), "Invalid wait parameter");
    let slot = entry.slot.context("Missing wait slot")?;
    state.borrow().store.db.execute("INSERT INTO manager_waits VALUES(?,?,?,?,NULL,0,unixepoch()+3600) ON CONFLICT(short,slot) DO UPDATE SET request=excluded.request,reply=NULL,claimed=0,expires=excluded.expires WHERE manager_waits.request<>excluded.request",
        params![short,slot,session,serde_json::to_string(entry)?])?;
    Ok(())
}

struct Pending {
    seq: i64,
    event: Value,
    message: String,
    report: bool,
}

fn pending(db: &Connection, session: &str) -> Result<Vec<Pending>> {
    let mut stmt=db.prepare("SELECT sequence,event,message,report FROM manager_queue WHERE session=? ORDER BY sequence LIMIT 20")?;
    let mut rows = stmt.query([session])?;
    let mut result = Vec::new();
    while let Some(r) = rows.next()? {
        result.push(Pending {
            seq: r.get(0)?,
            event: serde_json::from_str(&r.get::<_, String>(1)?)?,
            message: r.get(2)?,
            report: r.get(3)?,
        });
    }
    Ok(result)
}

pub(super) fn forget(tx: &Transaction, session: &SessionId) -> Result<()> {
    for table in [
        "manager_queue",
        "manager_turn_notices",
        "manager_waits",
        "role_reports",
        "pane_turn_reports",
        "manager_echo",
        "manager_keys",
        "manager_signals",
        "pane_answers",
    ] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE session=?"),
            [&session.0],
        )?;
    }
    Ok(())
}

pub(super) fn start(state: &Shared) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        let mut running = std::collections::HashMap::<String, tokio::task::JoinHandle<()>>::new();
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tick.tick().await;
            running.retain(|_, job| !job.is_finished());
            match sessions_with_work(&state.borrow().store.db) {
                Ok(ids) => {
                    for id in ids {
                        if running.contains_key(&id) {
                            continue;
                        }
                        let shared = state.clone();
                        running.insert(
                            id.clone(),
                            tokio::task::spawn_local(async move {
                                if let Err(error) = deliver(&shared, &id).await {
                                    eprintln!("Manager notification {id}: {error:#}");
                                }
                            }),
                        );
                    }
                }
                Err(error) => eprintln!("Reading pending notifications: {error:#}"),
            }
        }
    });
}
fn sessions_with_work(db: &Connection) -> Result<Vec<String>> {
    Ok(db.prepare("SELECT session FROM manager_queue UNION SELECT session FROM manager_waits WHERE (reply IS NOT NULL AND claimed=0) OR expires<=unixepoch()")?.query_map([],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn active(db: &Connection, id: &str) -> Result<Option<Session>> {
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM runtime_entities WHERE kind='session' AND id=?)",
        [id],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(None);
    }
    let session: Session = store::get(db, "session", id)?;
    if matches!(session.phase, SessionPhase::Archived) {
        return Ok(None);
    }
    if let Some(wt) = &session.worktree_id {
        let wt: Worktree = store::get(db, "worktree", &wt.0)?;
        if super::archive::underway(&wt.archive_progress) {
            return Ok(None);
        }
    }
    Ok(Some(session))
}

async fn deliver(state: &Shared, id: &str) -> Result<()> {
    let Some(session) = active(&state.borrow().store.db, id)? else {
        return Ok(());
    };
    let data = state.borrow().data.clone();
    let Some(guard) = delivery_lock(&data, &session.manager_short_id.0)? else {
        return Ok(());
    };
    let notices = pending(&state.borrow().store.db, id)?;
    if notices.iter().any(|n| n.report)
        && !artifacts::mirror_missing_results_fresh(state, &session.id).await?
    {
        return Ok(());
    }
    if serve_wait(state, &session, &notices).await? || notices.is_empty() {
        return Ok(());
    }
    if session.manager_terminal.is_none()
        || matches!(
            session.manager_state,
            PaneState::Closed
                | PaneState::Switching { .. }
                | PaneState::Known {
                    activity: Activity::Blocked { .. }
                }
        )
    {
        return Ok(());
    }
    drop(guard);
    let mut peer = Peer::bounded(Duration::from_secs(130)).await?;
    let hc_session = crate::hc::session();
    exec_output(
        peer.call(
            "machine.exec",
            json!({
                "argv":[std::env::current_exe()?,"send-manager-notice", data,id],
                "env":{
                    "HC_SOCKET":crate::hc::socket_path()?,
                    "HC_SESSION":hc_session,
                    "TROUPE_HC_SESSION":hc_session
                },
                "timeout":125
            }),
        )
        .await?,
    )?;
    Ok(())
}

fn delivery_lock(data: &Path, short: &str) -> Result<Option<std::fs::File>> {
    let dir = data.join("notice-locks");
    crate::private_dir(&dir)?;
    ensure!(
        short
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
        "Invalid short ID"
    );
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(short))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) async fn send_notice(data: &Path, id: &str) -> Result<()> {
    let mut db = Connection::open_with_flags(
        data.join("state.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    db.busy_timeout(crate::db::BUSY_TIMEOUT)?;
    let Some(session) = active(&db, id)? else {
        return Ok(());
    };
    let Some(_guard) = delivery_lock(data, &session.manager_short_id.0)? else {
        return Ok(());
    };
    push(&mut db, &session).await
}

async fn push(db: &mut Connection, session: &Session) -> Result<()> {
    let id = &session.id.0;
    let Some(terminal) = &session.manager_terminal else {
        return Ok(());
    };
    let notices = pending(db, id)?;
    if notices.is_empty() {
        return Ok(());
    }
    let addr = &terminal.hc_terminal_id;
    let mut peer = Peer::bounded(Duration::from_secs(120)).await?;
    let status = peer.call("terminal.get", json!({"terminal":addr})).await?;
    if !crate::hc::terminal_ready(&status)
        || status["labels"]["troupe-session"] != *id
        || status["records"]
            .as_object()
            .is_some_and(|rs| rs.values().any(|r| r["state"] == "blocked"))
        || matches!(
            status["status"]["state"].as_str(),
            Some("blocked" | "error")
        )
    {
        return Ok(());
    }
    let manager_cli: Option<String> = db
        .query_row("SELECT cli FROM manager_clis WHERE session=?", [id], |r| {
            r.get(0)
        })
        .optional()?;
    let claude = manager_cli.as_deref() == Some("claude");
    if !claude {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as u64;
        if !matches!(status["status"]["state"].as_str(), Some("idle" | "done"))
            || status["status_ms"]
                .as_u64()
                .is_none_or(|at| now.saturating_sub(at) < 3000)
        {
            return Ok(());
        }
    }
    let screen = peer.call("terminal.read", json!({"terminal":addr})).await?;
    let screen = screen["text"].as_str().context("Missing terminal screen")?;
    let confirming = screen.lines().any(|l| {
        l.trim().contains("Switch model?")
            || l.contains("Esc to cancel") && l.contains("Enter to confirm")
    });
    let previous: Option<String> = db
        .query_row(
            "SELECT message FROM manager_echo WHERE session=? AND terminal=?",
            params![id, addr],
            |r| r.get(0),
        )
        .optional()?;
    if confirming || (!claude && !empty_input(screen, previous.as_deref(), manager_cli.as_deref()))
    {
        return Ok(());
    }
    let waiting:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM manager_waits w JOIN doc_routes r USING(short) WHERE session=? AND claimed=0 AND expires>unixepoch() AND r.token=json_extract(w.request,'$.token'))",[id],|r|r.get(0))?;
    let typing: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM manager_keys WHERE session=? AND touched_ms>CAST(unixepoch('subsec')*1000 AS INTEGER)-60000)",
        [id],
        |r| r.get(0),
    )?;
    if waiting || (!claude && typing) {
        return Ok(());
    }
    let n = if notices[0].report {
        1
    } else {
        notices.iter().take_while(|n| !n.report).count()
    };
    let batch = &notices[..n];
    let text = if batch[0].report {
        batch[0].message.clone()
    } else {
        format!(
            "<hc>{}</hc>",
            batch
                .iter()
                .map(|n| escape(&n.message))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    let (text, attached_rules) = conversation::attach_manager_rules(db, id, addr, text)?;
    {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(current) = active(&tx, id)? else {
            return Ok(());
        };
        if !current.manager_terminal.is_some_and(|owner| {
            owner.machine_id == terminal.machine_id && owner.hc_terminal_id == *addr
        }) || !matches!(
            current.manager_state,
            PaneState::Known {
                activity: Activity::Idle | Activity::Done
            }
        ) || tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM manager_signals WHERE session=?)",
            [id],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        if batch[0].report {
            let card = &batch[0].event["entry"];
            tx.execute(
                "INSERT OR REPLACE INTO manager_input_markers VALUES(?,?,?,?)",
                params![
                    id,
                    card["id"].as_str(),
                    card["turnId"].as_str(),
                    text.trim()
                ],
            )?;
        }
        if claude {
            tx.execute(
                "DELETE FROM manager_turn_notices WHERE session=? AND reached_idle=1",
                [id],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO manager_turn_notices(sequence,session,event,message,report,awaiting_prompt)
                 SELECT sequence,session,event,message,report,1 FROM manager_queue
                 WHERE session=? AND sequence BETWEEN ? AND ?",
                params![id, batch[0].seq, batch[n - 1].seq],
            )?;
        }
        tx.commit()?;
    }
    peer.call("terminal.send", json!({"terminal":addr,"text":text}))
        .await?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let Some(current) = active(&tx, id)? else {
        return Ok(());
    };
    if matches!(current.manager_state, PaneState::Switching { .. })
        || !current.manager_terminal.is_some_and(|owner| {
            owner.machine_id == terminal.machine_id && owner.hc_terminal_id == *addr
        })
        || tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM manager_signals WHERE session=?)",
            [id],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Ok(());
    }
    if attached_rules {
        conversation::clear_manager_rules(&tx, id, addr)?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO manager_echo VALUES(?,?,?)",
        params![id, addr, text],
    )?;
    tx.execute(
        "DELETE FROM manager_queue WHERE session=? AND sequence<=?",
        params![id, batch[n - 1].seq],
    )?;
    tx.commit()?;
    Ok(())
}

async fn serve_wait(state: &Shared, session: &Session, notices: &[Pending]) -> Result<bool> {
    let short = &session.manager_short_id.0;
    let wait: Option<(Entry, Option<String>, String, String)> = {
        let s = state.borrow();
        s.store.db.execute("DELETE FROM manager_waits WHERE short=? AND (expires<=unixepoch() OR NOT EXISTS(SELECT 1 FROM doc_routes r WHERE r.short=manager_waits.short AND r.token=json_extract(request,'$.token')))",[short])?;
        let row:Option<(String,Option<String>,String,String)>=s.store.db.query_row("SELECT request,reply,machine,control_id FROM manager_waits JOIN doc_routes USING(short) WHERE claimed=0 AND short=? AND token=json_extract(request,'$.token') ORDER BY manager_waits.rowid LIMIT 1",[short],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        row.map(|(raw, reply, on, control_id)| {
            Ok::<_, anyhow::Error>((serde_json::from_str(&raw)?, reply, on, control_id))
        })
        .transpose()?
    };
    let Some((mut entry, reply, on, control_id)) = wait else {
        return Ok(false);
    };
    if reply.is_none() {
        if notices.is_empty() {
            return Ok(true);
        }
        let data = json!({"result":notices.iter().map(|n|json!({"sequence":n.seq,"event":n.event})).collect::<Vec<_>>()});
        state.borrow().store.db.execute(
            "UPDATE manager_waits SET reply=?,expires=unixepoch()+10 WHERE short=? AND slot=?",
            params![data.to_string(), short, entry.slot],
        )?;
    }
    let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
    let on = (!on.is_empty()).then_some(on.as_str());
    let name = crate::hc::doc_name(&control_id, short, 'r');
    let mut doc = peer.get(&name, on).await?;
    entry.kind = "reply".into();
    entry.data = json!({"result":true});
    peer.append(&name, on, &mut doc, &entry).await?;
    Ok(true)
}

pub(super) fn claim(state: &Shared, session: &str, short: &str, entry: &Entry) -> Result<Value> {
    let request = entry.data["input"]["request"]
        .as_str()
        .context("Missing wait ID")?;
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let (raw,claimed):(String,bool)=tx.query_row(
        "SELECT reply,claimed FROM manager_waits WHERE short=? AND slot=? AND session=? AND expires>unixepoch() AND json_extract(request,'$.requestId')=? AND json_extract(request,'$.token')=?",
        params![short,entry.slot,session,request,entry.token],|r|Ok((r.get(0)?,r.get(1)?))).context("Wait expired")?;
    let data: Value = serde_json::from_str(&raw)?;
    if !claimed {
        tx.execute(
            "UPDATE manager_waits SET claimed=1,expires=unixepoch()+3600 WHERE short=? AND slot=?",
            params![short, entry.slot],
        )?;
        tx.execute("DELETE FROM manager_queue WHERE session=? AND sequence IN (SELECT json_extract(value,'$.sequence') FROM json_each(?,'$.result'))",params![session,raw])?;
    }
    tx.commit()?;
    Ok(data["result"].clone())
}

#[cfg(test)]
#[path = "screen_input_proptest.rs"]
mod dirty_input;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_corpus_claude_input_row_and_permission_menu() {
        let idle = include_str!("../../tests/fixtures/claude/idle-screen.txt");
        let menu = include_str!("../../tests/fixtures/claude/permission-screen.txt");
        assert!(empty_input(idle, None, Some("claude")));
        assert!(!empty_input(menu, None, Some("claude")));
    }

    #[test]
    fn end_turn_marks_only_unreported_sent_dispatches_for_that_pane() -> Result<()> {
        let store = crate::db::Store::open_test_in_memory()?;
        store.db.execute(
            "INSERT INTO manager_dispatches(pane,request,status,reported,conclusion) VALUES
             ('pane:1','r-sent','sent',0,'c1'),
             ('pane:1','r-sending','sending',0,'c2'),
             ('pane:1','r-reported','sent',1,'c3'),
             ('pane:2','r-other','sent',0,'c4')",
            [],
        )?;

        let updated = end_turn(&store.db, "pane:1")?;
        assert_eq!(updated, 1);

        let rows: Vec<(String, i64)> = store
            .db
            .prepare("SELECT request,turn_ended FROM manager_dispatches ORDER BY request")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(
            rows,
            vec![
                ("r-other".to_owned(), 0),
                ("r-reported".to_owned(), 0),
                ("r-sending".to_owned(), 0),
                ("r-sent".to_owned(), 1),
            ],
            "end_turn must only mark status='sent' AND reported=0 rows for the target pane"
        );
        Ok(())
    }

    fn agy_box_screen(width: usize, body: &[&str], footer: &str) -> String {
        let rule = "─".repeat(width);
        let mut lines = vec![
            "────────────────────────────────────────────────────────────".to_owned(),
            "> <hc>expert task complete</hc>".to_owned(),
            String::new(),
            "  Notification received.".to_owned(),
            rule.clone(),
        ];
        lines.extend(body.iter().map(|line| (*line).to_owned()));
        lines.push(rule);
        lines.push(footer.to_owned());
        lines.join("\n")
    }

    #[test]
    fn agy_1522_mode_placeholders_count_as_empty_input() {
        let full_cases = [
            (
                "> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
                "? for shortcuts                                      auto · Gemini 4 Neon · high",
            ),
            (
                "> Plan mode: research & plan only (shift+tab to cycle)",
                "? for shortcuts                                      plan · Gemini 4 Neon · high",
            ),
            (
                "> Accept-edits mode: file edits auto-approved (shift+tab to cycle)",
                "? for shortcuts                              accept-edits · Gemini 4 Neon · high",
            ),
            (
                "> Best-of-N mode: parallel arms, /model to pick models (shift+tab to cycle)",
                "? for shortcuts                                 best-of-n · Gemini 4 Neon · high",
            ),
            (
                ">",
                "? for shortcuts                                             Gemini 4 Neon · high",
            ),
        ];

        for (prompt_line, footer) in full_cases {
            let screen = agy_box_screen(200, &[prompt_line], footer);
            let borderless_with_footer = format!("{prompt_line}\n{footer}");
            for cli in [Some("agy"), None] {
                assert!(
                    empty_input(&screen, None, cli),
                    "expected empty_input=true for cli={cli:?} wide agy box line: {prompt_line}"
                );
                assert!(
                    empty_input(prompt_line, None, cli),
                    "expected empty_input=true for cli={cli:?} bare agy line: {prompt_line}"
                );
                assert!(
                    empty_input(&borderless_with_footer, None, cli),
                    "expected empty_input=true for cli={cli:?} borderless footer line: {prompt_line}"
                );
            }
        }
    }

    #[test]
    fn agy_1522_narrow_terminal_truncated_placeholders_count_as_empty_input() {
        let truncated_cases = [
            (
                76,
                "> Best-of-N mode: parallel arms, /model to pick models (shift+tab to cycle)",
            ),
            (
                75,
                "> Best-of-N mode: parallel arms, /model to pick models (shift+tab to cy...",
            ),
            (
                69,
                "> Auto mode: edits & safe commands auto-approved (shift+tab to cy...",
            ),
            (
                67,
                "> Auto mode: edits & safe commands auto-approved (shift+tab to ...",
            ),
            (
                66,
                "> Accept-edits mode: file edits auto-approved (shift+tab to cy...",
            ),
            (
                65,
                "> Accept-edits mode: file edits auto-approved (shift+tab to c...",
            ),
            (54, "> Plan mode: research & plan only (shift+tab to cy..."),
            (
                60,
                "> Auto mode: edits & safe commands auto-approved (shift+...",
            ),
            (
                60,
                "> Accept-edits mode: file edits auto-approved (shift+tab...",
            ),
            (60, "> Plan mode: research & plan only (shift+tab to cycle)"),
            (
                60,
                "> Best-of-N mode: parallel arms, /model to pick models (s...",
            ),
            (50, "> Auto mode: edits & safe commands auto-approv..."),
            (50, "> Accept-edits mode: file edits auto-approved ..."),
            (50, "> Plan mode: research & plan only (shift+tab t..."),
            (40, "> Auto mode: edits & safe commands a..."),
            (40, "> Accept-edits mode: file edits auto..."),
            (40, "> Plan mode: research & plan only (s..."),
            (30, "> Auto mode: edits & safe ..."),
            (30, "> Accept-edits mode: file ..."),
            (30, "> Plan mode: research & pl..."),
            (25, "> Auto mode: edits & ..."),
            (20, "> Auto mode: edi..."),
            (20, "> Accept-edits m..."),
            (15, "> Auto mode..."),
            (15, "> Plan mode..."),
            (15, "> Accept-ed..."),
        ];

        for (width, prompt_line) in truncated_cases {
            let screen = agy_box_screen(width, &[prompt_line], "? for shortcuts");
            for cli in [Some("agy"), None] {
                assert!(
                    empty_input(&screen, None, cli),
                    "expected empty_input=true for cli={cli:?} width={width} line={prompt_line}"
                );
            }
        }

        for prompt_line in [
            "> Auto mode: edits & safe commands auto-approved (shift+...",
            "> Plan mode: research & plan only (shift+tab t...",
            "> Accept-edits mode: file edits auto-approved ...",
        ] {
            let with_footer = format!("{prompt_line}\n? for shortcuts");
            for cli in [Some("agy"), None] {
                assert!(
                    empty_input(prompt_line, None, cli),
                    "expected empty_input=true without borders for cli={cli:?} line={prompt_line}"
                );
                assert!(
                    empty_input(&with_footer, None, cli),
                    "expected empty_input=true without borders + footer for cli={cli:?} line={prompt_line}"
                );
            }
        }
    }

    #[test]
    fn agy_real_user_drafts_are_not_empty_input() {
        let single_line_drafts = [
            (80, "> Auto mode has a bug, please investigate"),
            (80, "> Continue fixing"),
            (80, "> Plan mode: write a plan"),
            (80, "> Accept-edits mode: allow only test files"),
            (
                100,
                "> Auto mode: edits & safe commands auto-approved (shift+tab to cycle) extra text",
            ),
            (80, "> ..."),
            (60, "> ..."),
            (80, "> Auto..."),
            (80, "> Auto mode..."),
            (60, "> Auto mode..."),
            (80, "> Auto mode: ..."),
            (60, "> Auto mode: ..."),
            (80, "> Plan mode..."),
            (80, "> Auto mode: edits & safe ..."),
            (60, "> Auto mode: edits & safe ..."),
            (60, "> Plan mode: research & plan only (shift+tab to ..."),
            (
                70,
                "> Auto mode: edits & safe commands auto-approved (shift+tab to cy...",
            ),
            (
                76,
                "> Best-of-N mode: parallel arms, /model to pick models (shift+tab to cy...",
            ),
            (
                60,
                "> Auto mode: edits & safe commands auto-approved (shift+",
            ),
            (
                60,
                ">                                             Auto mode: ...",
            ),
            (
                80,
                ">Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
            ),
            (
                80,
                ">  Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
            ),
            (80, "> Ask Codex to do anything"),
        ];

        for (width, prompt_line) in single_line_drafts {
            let screen = agy_box_screen(width, &[prompt_line], "? for shortcuts");
            for cli in [Some("agy"), None] {
                assert!(
                    !empty_input(&screen, None, cli),
                    "expected empty_input=false for cli={cli:?} width={width} draft={prompt_line}"
                );
            }
        }

        for bare_draft in [
            "> Auto mode has a bug, please investigate",
            "> Continue fixing",
            "> ...",
            "> Auto mode...",
            "> Auto mode: ...",
            "> Plan mode...",
            "> Auto mode: e...",
            ">              Auto mode: edits & safe commands auto-approved (shift+...",
            ">Auto mode: edits & safe commands auto-approved (shift+...",
            ">Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
            ">  Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
            "› Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
            "> Ask Codex to do anything",
        ] {
            for cli in [Some("agy"), None] {
                assert!(
                    !empty_input(bare_draft, None, cli),
                    "expected empty_input=false for cli={cli:?} bare draft={bare_draft} (strict '> ' prefix and no padding)"
                );
            }
        }

        let multiline_drafts: &[(usize, &[&str])] = &[
            (80, &[">", "  second line"]),
            (80, &[">", "  ──────────────", "  Second line of text"]),
            (80, &[">", "──────────────", "  Second line of text"]),
            (
                80,
                &[
                    "> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
                    "  Second draft line",
                ],
            ),
            (
                60,
                &[
                    "> Auto mode: edits & safe commands auto-approved (shift+tab",
                    "  to cycle)",
                ],
            ),
            (
                80,
                &[
                    "> Auto mode: edits & safe commands auto-approved (shift+tab",
                    "  to cycle)",
                ],
            ),
        ];

        for (width, lines) in multiline_drafts {
            let screen = agy_box_screen(*width, lines, "? for shortcuts");
            for cli in [Some("agy"), None] {
                assert!(
                    !empty_input(&screen, None, cli),
                    "expected empty_input=false for cli={cli:?} bordered multiline draft width={width} lines={lines:?}"
                );
            }
        }

        let missing_bottom_border_drafts = [
            format!("{}\n>\n  second line of long draft", "─".repeat(80)),
            "> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)\n  Second draft line"
                .to_owned(),
            "> Auto mode: edits & safe commands auto-approved (shift+...\n  Second draft line".to_owned(),
            ">\n  ? for shortcuts".to_owned(),
        ];

        for screen in &missing_bottom_border_drafts {
            for cli in [Some("agy"), None] {
                assert!(
                    !empty_input(screen, None, cli),
                    "expected empty_input=false when closing border is absent with trailing draft lines: cli={cli:?} screen={screen:?}"
                );
            }
        }
    }

    #[test]
    fn cli_isolation_and_indented_continuation_lines_block_push() {
        let codex_drafts = [
            "› Please fix this issue:\n  > Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
            "› Please fix this issue:\n> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
            "› Please fix this issue:\n  >",
            "› Please fix this issue:\n  ❯",
            "› Please fix this issue:\n  › Ask Codex to do anything",
            "› Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
        ];
        for screen in codex_drafts {
            assert!(
                !empty_input(screen, None, Some("codex")),
                "expected empty_input=false for codex multiline/cross-CLI draft: {screen:?}"
            );
        }

        let agy_drafts = [
            agy_box_screen(
                80,
                &[
                    "> Please fix this issue:",
                    "  > Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
                ],
                "? for shortcuts",
            ),
            agy_box_screen(80, &["> Please fix this issue:", "  >"], "? for shortcuts"),
            agy_box_screen(
                80,
                &["> Please fix this issue:", "  › Ask Codex to do anything"],
                "? for shortcuts",
            ),
            agy_box_screen(80, &["> Please fix this issue:", "  ❯"], "? for shortcuts"),
            "> Please fix this issue:\n› Ask Codex to do anything".to_owned(),
            "> Ask Codex to do anything".to_owned(),
        ];
        for screen in &agy_drafts {
            assert!(
                !empty_input(screen, None, Some("agy")),
                "expected empty_input=false for agy multiline/cross-CLI draft: {screen:?}"
            );
        }

        let fallback_indented_drafts = [
            "› Please fix this issue:\n  > Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
            "› Please fix this issue:\n  >",
            "› Please fix this issue:\n  ❯",
            "> Please fix this issue:\n  › Ask Codex to do anything",
            "> Please fix this issue:\n  >",
            "> Please fix this issue:\n  ❯",
        ];
        for screen in fallback_indented_drafts {
            assert!(
                !empty_input(screen, None, None),
                "expected empty_input=false for unknown-cli indented multiline draft: {screen:?}"
            );
        }
    }

    #[test]
    fn codex_fast_01774_uses_the_last_unindented_prompt() {
        for cli in [Some("codex"), None] {
            for screen in [
                "› Previous message\n\n» Ask Codex to do anything\n  Context 10% used · Fast",
                "» Ask Codex to do anything",
                "» ",
            ] {
                assert!(empty_input(screen, None, cli), "{cli:?} {screen:?}");
            }
            for screen in [
                "» Unsent draft",
                "› Ask Codex to do anything\n» Unsent draft",
                "» Ask Codex to do anything extra",
                "» Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
                "» Please fix this issue:\n  » Ask Codex to do anything",
                "› Please fix this issue:\n  » Ask Codex to do anything",
            ] {
                assert!(!empty_input(screen, None, cli), "{cli:?} {screen:?}");
            }
        }
        for cli in [Some("agy"), Some("claude")] {
            assert!(!empty_input("» Ask Codex to do anything", None, cli));
            assert!(!empty_input("» ", None, cli));
        }
        assert!(!empty_input(
            "> Please fix this issue:\n» Ask Codex to do anything",
            None,
            Some("agy")
        ));
    }

    #[test]
    fn codex_placeholder_and_draft_behavior_unchanged() {
        let codex_empty =
            "› Ask Codex to do anything\n\n  GPT-6.2-Astra low\n  ← for agents · ? for shortcuts";
        for cli in [Some("codex"), None] {
            assert!(empty_input(codex_empty, None, cli));
            assert!(empty_input("› ", None, cli));
            assert!(!empty_input("› Unsent draft", None, cli));
            assert!(!empty_input("› Ask Codex to do anything extra", None, cli));
            assert!(empty_input("", None, cli));
            assert!(empty_input("<hc>done</hc>", Some("<hc>done</hc>"), cli));
            assert!(!empty_input("other output", Some("<hc>done</hc>"), cli));
        }
    }
}
