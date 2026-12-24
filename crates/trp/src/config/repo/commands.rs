use anyhow::Result;
use rusqlite::{Connection, Transaction, params};
use serde_json::json;
use troupe_contract::{
    config::ProjectConfig,
    openrpc::canonical_sha256,
    repo_config::{
        ProjectCommandApproval, ProjectCommandKind as Kind, ProjectCommandStatus as Status,
    },
};

const KINDS: [Kind; 2] = [Kind::Prepare, Kind::Cleanup];

pub(crate) fn text(config: &ProjectConfig, kind: Kind) -> Option<&str> {
    match kind {
        Kind::Prepare => config.prepare_command.as_deref(),
        Kind::Cleanup => config.cleanup_command.as_deref(),
    }
    .filter(|value| !value.trim().is_empty())
}

pub(crate) fn fingerprint(command: &str) -> String {
    canonical_sha256(&json!(command))
}

pub(crate) fn name(kind: Kind) -> &'static str {
    match kind {
        Kind::Prepare => "prepare",
        Kind::Cleanup => "cleanup",
    }
}

pub(crate) fn read(db: &Connection, project: &str) -> Result<Vec<ProjectCommandApproval>> {
    let mut query = db.prepare_cached(
        "SELECT kind,command_sha256,command_preview,status,
                strftime('%Y-%m-%dT%H:%M:%fZ',updated_at/1000.0,'unixepoch')
         FROM project_command_approvals WHERE project_id=?1 ORDER BY kind DESC",
    )?;
    let mut rows = query.query([project])?;
    let mut approvals = Vec::new();
    while let Some(row) = rows.next()? {
        approvals.push(ProjectCommandApproval {
            kind: serde_json::from_value(json!(row.get::<_, String>(0)?))?,
            fingerprint: row.get(1)?,
            command_preview: row.get(2)?,
            status: serde_json::from_value(json!(row.get::<_, String>(3)?))?,
            updated_at: row.get(4)?,
        });
    }
    Ok(approvals)
}

fn save(db: &Connection, project: &str, kind: Kind, command: &str, status: Status) -> Result<()> {
    db.execute(
        "INSERT INTO project_command_approvals(project_id,kind,command_sha256,command_preview,status,updated_at)
         VALUES(?1,?2,?3,?4,?5,CAST(unixepoch('subsec')*1000 AS INTEGER))
         ON CONFLICT(project_id,kind) DO UPDATE SET command_sha256=excluded.command_sha256,
            command_preview=excluded.command_preview,status=excluded.status,updated_at=excluded.updated_at",
        params![project, name(kind), fingerprint(command), command, json!(status).as_str()],
    )?;
    Ok(())
}

pub(crate) fn reconcile(
    db: &Connection,
    project: &str,
    config: Option<&ProjectConfig>,
) -> Result<Vec<ProjectCommandApproval>> {
    let stored = read(db, project)?;
    let mut changed = false;
    for kind in KINDS {
        let prior = stored.iter().find(|row| row.kind == kind);
        match config.and_then(|config| text(config, kind)) {
            Some(command) => {
                if prior.is_some_and(|row| {
                    row.command_preview == command && row.fingerprint == fingerprint(command)
                }) {
                    continue;
                }
                save(db, project, kind, command, Status::Pending)?;
            }
            None if prior.is_some() => {
                db.execute(
                    "DELETE FROM project_command_approvals WHERE project_id=?1 AND kind=?2",
                    params![project, name(kind)],
                )?;
            }
            None => continue,
        }
        changed = true;
    }
    if changed {
        read(db, project)
    } else {
        Ok(stored)
    }
}

pub(crate) fn approve_edits(
    tx: &Transaction<'_>,
    project: &str,
    before: &ProjectConfig,
    after: &ProjectConfig,
) -> Result<()> {
    for kind in KINDS {
        if let Some(command) = text(after, kind)
            && Some(command) != text(before, kind)
        {
            save(tx, project, kind, command, Status::Approved)?;
        }
    }
    Ok(())
}

pub(crate) fn decide_current(
    tx: &Transaction<'_>,
    input: &troupe_contract::repo_config::DecideCommandApproval,
    command: &str,
) -> Result<()> {
    anyhow::ensure!(fingerprint(command) == input.fingerprint);
    save(
        tx,
        &input.project_id.0,
        input.kind,
        command,
        if input.approve {
            Status::Approved
        } else {
            Status::Rejected
        },
    )?;
    Ok(())
}

pub(crate) fn approve_config(
    tx: &Transaction<'_>,
    project: &str,
    config: &ProjectConfig,
) -> Result<()> {
    for kind in KINDS {
        if let Some(command) = text(config, kind) {
            save(tx, project, kind, command, Status::Approved)?;
        }
    }
    Ok(())
}
