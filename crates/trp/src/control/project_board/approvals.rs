use super::{BoardFile, Fault, State};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::json;
use std::collections::BTreeMap;
use troupe_contract::{
    events::Event,
    ids::{ProjectId, SessionId},
    openrpc::canonical_sha256,
    project_board::{ApprovalStatus, CollectorApproval, CustomWidget, DecideApproval},
};

pub(super) fn normalize(widget: &mut CustomWidget) -> Result<(), Fault> {
    let spec = &mut widget.collector;
    if widget.id.trim().is_empty() || widget.id.starts_with("builtin:") {
        return Err(super::field_error(
            "widget.id",
            "Expected a custom Widget ID",
        ));
    }
    if widget.modes.is_empty() {
        return Err(super::field_error(
            "widget.modes",
            "At least one display mode is required",
        ));
    }
    if widget.title.trim().is_empty() {
        return Err(super::field_error("widget.title", "Title cannot be empty"));
    }
    if spec.command.trim().is_empty() || spec.command.contains('\0') {
        return Err(super::field_error(
            "widget.collector.command",
            "Expected a nonempty executable name without NUL",
        ));
    }
    if let Some(index) = spec.args.iter().position(|arg| arg.contains('\0')) {
        return Err(super::field_error(
            &format!("widget.collector.args[{index}]"),
            "Argument contains NUL",
        ));
    }
    if let Some(index) = spec
        .env_allowlist
        .iter()
        .position(|name| !crate::plugin::permitted(name) || name.starts_with("GIT_"))
    {
        return Err(super::field_error(
            &format!("widget.collector.envAllowlist[{index}]"),
            "Environment variable is not permitted",
        ));
    }
    spec.env_allowlist.sort();
    spec.env_allowlist.dedup();
    if crate::board::contains_sensitive_value(&json!(widget)) {
        return Err(super::field_error(
            "widget",
            "Custom Widget contains credentials",
        ));
    }
    Ok(())
}

pub(super) fn widgets(board: &BoardFile) -> Result<Vec<CustomWidget>, Fault> {
    board
        .custom_widgets
        .iter()
        .filter(|raw| raw.get("collector").is_some())
        .map(|raw| {
            let mut widget = serde_json::from_value(raw.clone())
                .map_err(|err| Fault::invalid(format!("Invalid custom Widget: {err}")))?;
            normalize(&mut widget)?;
            Ok(widget)
        })
        .collect()
}

pub(super) fn read(db: &Connection, project: &ProjectId) -> Result<Vec<CollectorApproval>> {
    let mut query = db.prepare(
        "SELECT widget_id,spec_sha256,command_preview,status,session_id,related_session_ids FROM project_collector_approvals WHERE project_id=?1 ORDER BY widget_id"
    )?;
    let mut rows = query.query([&project.0])?;
    let mut approvals = Vec::new();
    while let Some(row) = rows.next()? {
        approvals.push(CollectorApproval {
            widget_id: row.get(0)?,
            session_id: row.get::<_, Option<String>>(4)?.map(SessionId),
            related_session_ids: serde_json::from_str(&row.get::<_, String>(5)?)?,
            fingerprint: row.get(1)?,
            command_preview: row.get(2)?,
            status: serde_json::from_value(json!(row.get::<_, String>(3)?))
                .context("Invalid collector approval status")?,
        });
    }
    Ok(approvals)
}

pub(super) enum Change {
    Pending(CollectorApproval, bool),
    Remove(String),
}

pub(super) fn changes(widgets: &[CustomWidget], approvals: &[CollectorApproval]) -> Vec<Change> {
    reconcile(widgets, approvals, |_| (false, None))
}

pub(super) fn reconcile<'a>(
    widgets: &[CustomWidget],
    approvals: &[CollectorApproval],
    request: impl Fn(&str) -> (bool, Option<&'a SessionId>),
) -> Vec<Change> {
    let mut previous: BTreeMap<_, _> = approvals.iter().map(|a| (&a.widget_id, a)).collect();
    let mut changes = Vec::new();
    for widget in widgets {
        let spec = &widget.collector;
        let fingerprint = canonical_sha256(&json!(spec));
        let (force_pending, session) = request(&widget.id);
        if let Some(stored) = previous.remove(&widget.id)
            && !force_pending
            && stored.fingerprint == fingerprint
        {
            let Some(session) = session else { continue };
            match stored.status {
                ApprovalStatus::Approved => continue,
                ApprovalStatus::PendingApproval if stored.session_id.is_some() => {
                    if stored.session_id.as_ref() != Some(session)
                        && !stored.related_session_ids.contains(session)
                    {
                        let mut joined = stored.clone();
                        joined.related_session_ids.push(session.clone());
                        changes.push(Change::Pending(joined, false));
                    }
                    continue;
                }
                ApprovalStatus::PendingApproval | ApprovalStatus::Rejected => {}
            }
        }
        changes.push(Change::Pending(
            CollectorApproval {
                widget_id: widget.id.clone(),
                session_id: session.cloned(),
                related_session_ids: Vec::new(),
                fingerprint,
                command_preview: json!(spec).to_string(),
                status: ApprovalStatus::PendingApproval,
            },
            force_pending,
        ));
    }
    changes.extend(previous.into_keys().cloned().map(Change::Remove));
    changes
}

fn supersede_receipt(
    tx: &Transaction<'_>,
    project: &ProjectId,
    widget: &str,
    next_fingerprint: Option<&str>,
) -> Result<()> {
    let fingerprint: Option<String> = tx
        .query_row(
            "SELECT spec_sha256 FROM project_collector_approvals
         WHERE project_id=?1 AND widget_id=?2 AND (?3 IS NULL OR ?3<>spec_sha256)
               AND (status='PendingApproval' OR receipt_pending=1)",
            params![project.0, widget, next_fingerprint],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(fingerprint) = fingerprint {
        super::super::sessions::collector_receipt(
            tx,
            project,
            widget,
            &fingerprint,
            json!({
                "status":"failed",
                "diagnostic":{"kind":"superseded","exitCode":null,"stderrTail":"","missingFields":[],"truncated":false}
            }),
        )?;
    }
    Ok(())
}

pub(super) fn apply(tx: &Transaction<'_>, project: &ProjectId, changes: Vec<Change>) -> Result<()> {
    for change in changes {
        let widget = match change {
            Change::Pending(approval, force_pending) => {
                supersede_receipt(
                    tx,
                    project,
                    &approval.widget_id,
                    (!force_pending).then_some(approval.fingerprint.as_str()),
                )?;
                tx.execute(
                    "INSERT INTO project_collector_approvals(project_id,widget_id,spec_sha256,status,command_preview,session_id,related_session_ids)
                     VALUES(?1,?2,?3,'PendingApproval',?4,?5,?6)
                     ON CONFLICT(project_id,widget_id) DO UPDATE SET spec_sha256=excluded.spec_sha256,
                     status=excluded.status,command_preview=excluded.command_preview,session_id=excluded.session_id,related_session_ids=excluded.related_session_ids,decided_at=NULL,receipt_pending=0",
                    params![project.0,approval.widget_id,approval.fingerprint,approval.command_preview,approval.session_id.map(|id| id.0),serde_json::to_string(&approval.related_session_ids)?],
                )?;
                approval.widget_id
            }
            Change::Remove(widget) => {
                supersede_receipt(tx, project, &widget, None)?;
                tx.execute(
                    "DELETE FROM project_collector_approvals WHERE project_id=?1 AND widget_id=?2",
                    params![project.0, widget],
                )?;
                widget
            }
        };
        event(tx, project, widget)?;
    }
    Ok(())
}

pub(crate) fn approve_widgets(
    tx: &Transaction<'_>,
    project: &ProjectId,
    widgets: &[CustomWidget],
) -> Result<()> {
    for widget in widgets {
        let fingerprint = canonical_sha256(&json!(widget.collector));
        let changed = tx.execute(
            "INSERT INTO project_collector_approvals(project_id,widget_id,spec_sha256,status,command_preview,session_id,related_session_ids,receipt_pending)
             VALUES(?1,?2,?3,'Approved',?4,NULL,'[]',0)
             ON CONFLICT(project_id,widget_id) DO NOTHING",
            params![project.0, widget.id, fingerprint, json!(widget.collector).to_string()],
        )?;
        if changed == 1 {
            tx.execute(
                "UPDATE project_collector_approvals SET decided_at=unixepoch()
                 WHERE project_id=?1 AND widget_id=?2",
                params![project.0, widget.id],
            )?;
            event(tx, project, widget.id.clone())?;
        }
    }
    Ok(())
}

fn event(tx: &Transaction<'_>, project: &ProjectId, widget: String) -> Result<()> {
    crate::runtime_store::event(
        tx,
        &Event::ProjectCollectorApprovalChanged {
            project_id: project.clone(),
            widget_id: widget,
        },
    )
}

pub(super) fn decide(state: &mut State, input: DecideApproval) -> Result<serde_json::Value, Fault> {
    let (_, _, mut board) = super::current(state, &input.project_id)?;
    super::check_revision(input.expected_revision, board.revision)?;
    let tx = state.store.db.transaction()?;
    let status = if input.approve {
        "Approved"
    } else {
        "Rejected"
    };
    let changed = tx.execute(
        "UPDATE project_collector_approvals SET status=?1,decided_at=unixepoch(),
         receipt_pending=(?1='Approved' AND session_id IS NOT NULL) WHERE project_id=?2 AND widget_id=?3
         AND spec_sha256=?4 AND status='PendingApproval'",
        params![status,input.project_id.0,input.widget_id,input.fingerprint],
    )?;
    if changed != 1 {
        return Err(Fault::invalid(
            "This collector fingerprint is no longer pending approval".into(),
        ));
    }
    if !input.approve {
        super::super::sessions::collector_receipt(
            &tx,
            &input.project_id,
            &input.widget_id,
            &input.fingerprint,
            json!({"status":"rejected"}),
        )?;
    }
    event(&tx, &input.project_id, input.widget_id)?;
    board.approvals = read(&tx, &input.project_id)?;
    let sequence = crate::db::latest_from(&tx)?;
    tx.commit()?;
    state.changes.send_replace(sequence);
    Ok(json!(board))
}
