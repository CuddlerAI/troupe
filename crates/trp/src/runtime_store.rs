use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use troupe_contract::{
    domain::{Entity, EntityKey, Pane, Session, Worktree},
    events::{Change, Event},
    ids::{PaneId, ProjectTerminalId, SessionId, WorktreeId},
};

pub const SCHEMA:&str="
CREATE TABLE runtime_entities(id TEXT PRIMARY KEY, kind TEXT NOT NULL, value TEXT NOT NULL);
CREATE INDEX runtime_kind ON runtime_entities(kind,id);
CREATE TABLE session_locations(id TEXT PRIMARY KEY,project TEXT NOT NULL, machine TEXT NOT NULL, directory TEXT NOT NULL);
CREATE TABLE preparations(id TEXT PRIMARY KEY, session TEXT UNIQUE NOT NULL, plan TEXT NOT NULL, request_id TEXT, attempt INTEGER NOT NULL DEFAULT 1);
CREATE TABLE worktree_resources(worktree TEXT NOT NULL,kind TEXT NOT NULL,value TEXT NOT NULL, PRIMARY KEY(worktree,kind,value));
CREATE TABLE launch_cards(session TEXT PRIMARY KEY, entry TEXT NOT NULL);";

pub fn get_opt<T: DeserializeOwned>(db: &Connection, kind: &str, id: &str) -> Result<Option<T>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT value FROM runtime_entities WHERE id=? AND kind=?",
            params![id, kind],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|raw| Ok(serde_json::from_str(&raw)?)).transpose()
}

pub fn get<T: DeserializeOwned>(db: &Connection, kind: &str, id: &str) -> Result<T> {
    get_opt(db, kind, id)?.ok_or_else(|| anyhow::anyhow!("{kind} not found: {id}"))
}
pub fn list<T: DeserializeOwned>(db: &Connection, kind: &str) -> Result<Vec<T>> {
    raw_list(db, kind)?
        .into_iter()
        .map(|v| Ok(serde_json::from_str(&v)?))
        .collect()
}
fn runtime_entity(kind: &str, value: Value) -> Result<Entity> {
    Ok(match kind {
        "project_terminal" => Entity::ProjectTerminal {
            value: serde_json::from_value(value)?,
        },
        "session" => Entity::Session {
            value: Box::new(serde_json::from_value::<Session>(value)?),
        },
        "worktree" => Entity::Worktree {
            value: Box::new(serde_json::from_value::<Worktree>(value)?),
        },
        "pane" => Entity::Pane {
            value: Box::new(serde_json::from_value::<Pane>(value)?),
        },
        _ => bail!("unknown runtime entity kind {kind}"),
    })
}

fn runtime_entity_key(kind: &str, id: &str) -> Result<EntityKey> {
    Ok(match kind {
        "project_terminal" => EntityKey::ProjectTerminal {
            id: ProjectTerminalId(id.to_owned()),
        },
        "session" => EntityKey::Session {
            id: SessionId(id.to_owned()),
        },
        "worktree" => EntityKey::Worktree {
            id: WorktreeId(id.to_owned()),
        },
        "pane" => EntityKey::Pane {
            id: PaneId(id.to_owned()),
        },
        _ => bail!("unknown runtime entity kind {kind}"),
    })
}

pub fn event(tx: &rusqlite::Transaction, event: &Event) -> Result<()> {
    tx.execute(
        "INSERT INTO events(event,created) VALUES(?,unixepoch())",
        [serde_json::to_string(event)?],
    )?;
    Ok(())
}
fn project_queue(tx: &rusqlite::Transaction, id: &str, value: &mut Value) -> Result<()> {
    let object = value.as_object_mut().context("Session must be an object")?;
    object.remove("queuedMessages");
    object.remove("queuePaused");
    let mut query =
        tx.prepare("SELECT message FROM conversation_queue WHERE session=? ORDER BY position")?;
    let messages: Vec<Value> = query
        .query_map([id], |r| r.get::<_, String>(0))?
        .map(|raw| Ok(serde_json::from_str(&raw?)?))
        .collect::<Result<_>>()?;
    if messages.is_empty() {
        return Ok(());
    }
    let kind = value["conversationState"]["kind"].as_str();
    let activity = &value["managerState"]["activity"];
    let blockers: Vec<_> = [
        kind.filter(|kind| matches!(*kind, "stopped" | "terminalFallback")),
        value["managerState"]["kind"]
            .as_str()
            .filter(|kind| matches!(*kind, "closed" | "switching")),
        activity["reason"]
            .as_str()
            .filter(|_| activity["kind"] == "blocked"),
        (!value["quotaLimit"].is_null()).then_some("quotaLimit"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let paused: bool = tx.query_row(
        "UPDATE conversation_queue_state SET paused=paused OR EXISTS(
             SELECT value FROM json_each(?2) EXCEPT SELECT value FROM json_each(blockers)),
         blockers=?2, armed=armed OR ?3 WHERE session=?1 RETURNING paused",
        params![
            id,
            serde_json::to_string(&blockers)?,
            kind == Some("replying")
        ],
        |r| r.get(0),
    )?;
    value["queuedMessages"] = Value::Array(messages);
    if paused {
        value["queuePaused"] = true.into();
    }
    Ok(())
}
pub fn put(tx: &rusqlite::Transaction, kind: &str, id: &str, value: &impl Serialize) -> Result<()> {
    let mut value = json!(value);
    if kind == "session" {
        if let Some(activity) = tx
            .query_row(
                "SELECT json_extract(value,'$.lastActivityAt') FROM runtime_entities WHERE id=? AND kind='session'",
                [id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
        {
            value["lastActivityAt"] = activity.into();
        }
        project_queue(tx, id, &mut value)?;
    }
    let entity = runtime_entity(kind, value.clone())?;
    #[cfg(feature = "test-support")]
    let archived_short = match &entity {
        Entity::Session { value }
            if matches!(value.phase, troupe_contract::domain::SessionPhase::Archived) =>
        {
            Some(value.manager_short_id.0.clone())
        }
        _ => None,
    };
    tx.execute("INSERT INTO runtime_entities VALUES(?,?,?) ON CONFLICT(id) DO UPDATE SET value=excluded.value",params![id,kind,value.to_string()])?;
    event(
        tx,
        &Event::DomainChanged {
            change: Change::Upsert {
                entity: Box::new(entity),
            },
        },
    )?;
    #[cfg(feature = "test-support")]
    {
        check_entity_round_trip(tx, kind, id)?;
        if matches!(kind, "worktree" | "pane") {
            check_active_session_references(tx)?;
        }
        if let Some(short) = archived_short.as_deref() {
            check_session_terminal_cleanup(tx, id, &[short], &[])?;
        }
    }
    Ok(())
}
pub fn delete(tx: &rusqlite::Transaction, kind: &str, id: &str) -> Result<()> {
    let key = runtime_entity_key(kind, id)?;
    #[cfg(feature = "test-support")]
    let deleted_short: Option<String> = match kind {
        "session" => {
            get_opt::<Session>(tx, "session", id)?.map(|session| session.manager_short_id.0)
        }
        "pane" => get_opt::<Pane>(tx, "pane", id)?.map(|pane| pane.short_id.0),
        _ => None,
    };
    tx.execute(
        "DELETE FROM runtime_entities WHERE kind=? AND id=?",
        params![kind, id],
    )?;
    event(
        tx,
        &Event::DomainChanged {
            change: Change::Delete { key },
        },
    )?;
    #[cfg(feature = "test-support")]
    match kind {
        "pane" => check_pane_terminal_cleanup(tx, id, deleted_short.as_deref())?,
        "session" => {
            check_active_session_references(tx)?;
            let shorts: Vec<&str> = deleted_short.as_deref().into_iter().collect();
            check_session_terminal_cleanup(tx, id, &shorts, &[])?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(feature = "test-support")]
fn verify_runtime_entity_json(kind: &str, id: &str, raw: &str) -> Result<()> {
    let parsed: Value = serde_json::from_str(raw)?;
    runtime_entity(kind, parsed).map_err(|error| {
        anyhow::anyhow!(
            "Runtime invariant violated: runtime_entities entry {kind} {id} cannot round-trip through its contract type: {error}. Check the saved structure against troupe_contract."
        )
    })?;
    Ok(())
}

#[cfg(feature = "test-support")]
fn check_entity_round_trip(conn: &Connection, kind: &str, id: &str) -> Result<()> {
    let raw: String = conn.query_row(
        "SELECT value FROM runtime_entities WHERE id=?1 AND kind=?2",
        params![id, kind],
        |row| row.get(0),
    )?;
    verify_runtime_entity_json(kind, id, &raw)
}

#[cfg(feature = "test-support")]
fn check_all_runtime_entities(conn: &Connection) -> Result<()> {
    let mut stmt =
        conn.prepare("SELECT id, kind, value FROM runtime_entities ORDER BY kind, id")?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, kind, raw) in rows {
        verify_runtime_entity_json(&kind, &id, &raw)?;
    }
    Ok(())
}

#[cfg(feature = "test-support")]
fn check_active_session_references(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT kind, id, json_extract(value, '$.sessionId')
         FROM runtime_entities
         WHERE kind IN ('worktree', 'pane')
           AND (
             json_extract(value, '$.sessionId') IS NULL
             OR NOT EXISTS (
               SELECT 1 FROM runtime_entities s
               WHERE s.kind = 'session' AND s.id = json_extract(runtime_entities.value, '$.sessionId')
             )
           )
         ORDER BY kind, id",
    )?;
    let orphans = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !orphans.is_empty() {
        let summary: Vec<String> = orphans
            .into_iter()
            .map(|(kind, id, session)| format!("{kind} {id} -> session={session:?}"))
            .collect();
        bail!(
            "Runtime invariant violated: orphaned Worktree or Pane references missing Session ({}). Save the Session first and remove its Worktree and Panes before deleting it.",
            summary.join(", ")
        );
    }
    Ok(())
}

#[cfg(feature = "test-support")]
fn check_no_active_doc_routes(
    conn: &Connection,
    subject: &str,
    shorts: &std::collections::BTreeSet<String>,
) -> Result<()> {
    let mut active_routes = Vec::new();
    for short in shorts {
        let count: i64 = conn.query_row(
            "SELECT count(*) FROM doc_routes WHERE short=?1 AND token IS NOT NULL",
            [short],
            |row| row.get(0),
        )?;
        if count > 0 {
            active_routes.push(format!("{short}({count})"));
        }
    }
    if !active_routes.is_empty() {
        bail!(
            "Terminal state invariant violated: {subject} with active doc_routes(token IS NOT NULL) ({}). Call channels::retire or channels::remove in the archive or removal transaction.",
            active_routes.join(", ")
        );
    }
    Ok(())
}

#[cfg(feature = "test-support")]
fn check_no_unfinished_launches(
    conn: &Connection,
    subject: &str,
    panes: &std::collections::BTreeSet<String>,
) -> Result<()> {
    let unfinished_sql = format!(
        "SELECT delivery FROM pane_launches WHERE pane=?1 AND delivery IN {}",
        crate::control::LaunchDelivery::sql_in(crate::control::LaunchDelivery::is_unfinished)
    );
    let mut unfinished = Vec::new();
    for pane_id in panes {
        if let Some(delivery) = conn
            .query_row(&unfinished_sql, [pane_id], |row| row.get::<_, String>(0))
            .optional()?
        {
            unfinished.push(format!("{pane_id}={delivery}"));
        }
    }
    if !unfinished.is_empty() {
        bail!(
            "Terminal state invariant violated: {subject} with unfinished pane_launches ({}). Finish or remove related launches in the archive or removal transaction.",
            unfinished.join(", ")
        );
    }
    Ok(())
}

#[cfg(feature = "test-support")]
fn check_pane_terminal_cleanup(
    conn: &Connection,
    pane_id: &str,
    deleted_short: Option<&str>,
) -> Result<()> {
    let mut shorts = std::collections::BTreeSet::new();
    if let Some(short) = deleted_short {
        shorts.insert(short.to_owned());
    }
    if let Some(short) = conn
        .query_row(
            "SELECT short FROM doc_owners WHERE kind='pane' AND owner=?1 AND short IS NOT NULL",
            [pane_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    {
        shorts.insert(short);
    }
    let mut panes = std::collections::BTreeSet::new();
    panes.insert(pane_id.to_owned());
    let subject = format!("Pane {pane_id} removed");
    check_no_active_doc_routes(conn, &subject, &shorts)?;
    check_no_unfinished_launches(conn, &subject, &panes)
}

#[cfg(feature = "test-support")]
fn check_session_terminal_cleanup(
    conn: &Connection,
    session_id: &str,
    extra_shorts: &[&str],
    extra_panes: &[&str],
) -> Result<()> {
    let mut shorts: std::collections::BTreeSet<String> =
        extra_shorts.iter().map(|s| (*s).to_owned()).collect();
    let mut panes: std::collections::BTreeSet<String> =
        extra_panes.iter().map(|p| (*p).to_owned()).collect();

    if let Some(session) = get_opt::<Session>(conn, "session", session_id)? {
        if !matches!(
            session.phase,
            troupe_contract::domain::SessionPhase::Archived
        ) {
            return Ok(());
        }
        if let Some(id) = session.worktree_id
            && let Some(wt) = get_opt::<Worktree>(conn, "worktree", &id.0)?
            && !wt.wake_leftovers.is_empty()
        {
            bail!(
                "Archived Session {session_id} still has wake leftovers. Move them into the archive record."
            );
        }
        shorts.insert(session.manager_short_id.0);
    } else {
        for owner in std::iter::once(session_id).chain(extra_panes.iter().copied()) {
            if conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM offline_takeovers WHERE owner=?)",
                [owner],
                |r| r.get::<_, bool>(0),
            )? {
                bail!(
                    "Deleted Session {session_id} still has a takeover for {owner}. Remove it in archive::forget."
                );
            }
        }
    }

    let pending_inputs: i64 = conn.query_row(
        "SELECT count(*) FROM pending_manager_inputs WHERE session=?1",
        [session_id],
        |row| row.get(0),
    )?;
    if pending_inputs != 0 {
        bail!(
            "Terminal state invariant violated: archived or removed Session {session_id} has {pending_inputs} pending_manager_inputs records. Clear pending inputs before committing archival or removal."
        );
    }
    {
        let mut stmt = conn.prepare(
            "SELECT id, json_extract(value, '$.shortId') FROM runtime_entities
             WHERE kind='pane' AND json_extract(value, '$.sessionId')=?1",
        )?;
        let rows = stmt
            .query_map([session_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (pane_id, short) in rows {
            panes.insert(pane_id);
            if let Some(short) = short {
                shorts.insert(short);
            }
        }
    }
    {
        let mut stmt = conn.prepare(
            "SELECT short FROM doc_owners WHERE kind='session' AND owner=?1 AND short IS NOT NULL",
        )?;
        for short in stmt
            .query_map([session_id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
        {
            shorts.insert(short);
        }
    }
    for pane_id in &panes {
        if let Some(short) = conn
            .query_row(
                "SELECT short FROM doc_owners WHERE kind='pane' AND owner=?1 AND short IS NOT NULL",
                [pane_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            shorts.insert(short);
        }
    }

    let subject = format!("Session {session_id} archived or removed");
    check_no_active_doc_routes(conn, &subject, &shorts)?;
    check_no_unfinished_launches(conn, &subject, &panes)
}

#[cfg(feature = "test-support")]
pub fn assert_session_terminal_invariants(
    conn: &Connection,
    session_id: &str,
    extra_shorts: &[&str],
    extra_panes: &[&str],
) -> Result<()> {
    check_all_runtime_entities(conn)?;
    check_active_session_references(conn)?;
    check_session_terminal_cleanup(conn, session_id, extra_shorts, extra_panes)
}
pub fn raw_list(db: &Connection, kind: &str) -> Result<Vec<String>> {
    db.prepare("SELECT value FROM runtime_entities WHERE kind=? ORDER BY id")?
        .query_map([kind], |r| r.get::<_, String>(0))?
        .map(|v| Ok(v?))
        .collect()
}
pub fn raw_archives(db: &Connection) -> Result<Vec<String>> {
    db.prepare(
        "SELECT json_remove(
            CASE WHEN json_extract(record,'$.archivedAt') IS NULL
                  AND json_type(record,'$.boardSummary.archivedAt')='text'
                  AND trim(json_extract(record,'$.boardSummary.archivedAt'))<>''
                 THEN json_set(record,'$.archivedAt',json_extract(record,'$.boardSummary.archivedAt'))
                 ELSE record END, '$.boardSummary')
         FROM archive_records ORDER BY session",
    )?
        .query_map([], |r| r.get::<_, String>(0))?
        .map(|raw| Ok(raw?))
        .collect()
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use crate::control::LaunchDelivery;
    use crate::db::Store;
    use troupe_contract::{
        config::TeamConfig,
        domain::{
            Activity, ArchiveProgress, ConversationState, FrozenTeam, PaneState, SessionPhase, Team,
        },
        ids::{MachineId, ManagerId, ShortId, TeamId},
    };

    #[test]
    fn raw_archives_keep_dates_without_returning_frozen_boards() -> Result<()> {
        let store = Store::open_test_in_memory()?;
        let date = "2026-12-17T07:47:00Z";
        for (id, record) in [
            (
                "a",
                json!({"archivedAt":date, "boardSummary":{"archivedAt":"2024-01-01"}}),
            ),
            ("b", json!({"boardSummary":{"archivedAt":date}})),
            ("c", json!({})),
            ("d", json!({"boardSummary":{"archivedAt":""}})),
        ] {
            store.db.execute(
                "INSERT INTO archive_records(session,record) VALUES(?,?)",
                params![id, record.to_string()],
            )?;
        }
        let records = raw_archives(&store.db)?
            .iter()
            .map(|row| serde_json::from_str::<Value>(row))
            .collect::<serde_json::Result<Vec<_>>>()?;
        assert_eq!(
            json!(records),
            json!([{"archivedAt":date},{"archivedAt":date},{},{}])
        );
        Ok(())
    }

    fn sample_session(id: &str, short: &str, phase: SessionPhase, wt: Option<&str>) -> Session {
        Session {
            id: SessionId(id.into()),
            manager_id: ManagerId("manager:1".into()),
            name: "s".into(),
            phase,
            team_id: TeamId("team:1".into()),
            worktree_id: wt.map(|w| WorktreeId(w.into())),
            manager_short_id: ShortId(short.into()),
            manual_profile_id: None,
            manager_machine_id: None,
            manager_terminal: None,
            transfer_progress: None,
            conversation_state: ConversationState::Ready,
            queued_messages: vec![],
            queue_paused: false,
            context_usage: None,
            quota_limit: None,
            reply_started_at: None,
            last_activity_at: None,
            manager_state: PaneState::Known {
                activity: Activity::Idle,
            },
            current_profile_id: None,
            cli_sessions: vec![],
        }
    }

    fn sample_worktree(id: &str, session_id: &str) -> Worktree {
        Worktree {
            id: WorktreeId(id.into()),
            session_id: SessionId(session_id.into()),
            name: "wt".into(),
            primary_machine_id: MachineId("machine:local".into()),
            frozen_team: FrozenTeam {
                project_rules: None,
                team: Team {
                    id: TeamId("team:1".into()),
                    project_id: None,
                    config: TeamConfig {
                        name: "t".into(),
                        roles: vec![],
                    },
                },
                roles: vec![],
                cli_profiles: vec![],
            },
            added_roles: vec![],
            activity: Activity::Idle,
            seen_at: None,
            prepare_terminal: None,
            layout: None,
            delivery_branches: vec![],
            wake_leftovers: vec![],
            archive_progress: ArchiveProgress::NotStarted,
        }
    }

    fn sample_pane(id: &str, short: &str, session_id: &str, worktree_id: &str) -> Pane {
        Pane {
            id: PaneId(id.into()),
            short_id: ShortId(short.into()),
            session_id: SessionId(session_id.into()),
            worktree_id: WorktreeId(worktree_id.into()),
            name: "rd".into(),
            machine_id: MachineId("machine:local".into()),
            terminal: None,
            role: None,
            state: PaneState::Known {
                activity: Activity::Idle,
            },
            last_screen: None,
            current_cli_session: None,
            handoff_history: vec![],
            dispatch: None,
            current_profile_id: None,
            automatic_model: true,
            transfer_progress: None,
            seen_at: None,
        }
    }

    #[test]
    fn active_session_intermediate_states_have_zero_false_positives() -> Result<()> {
        let mut store = Store::open_test_in_memory()?;
        let tx = store.db.transaction()?;
        let session = sample_session("session:active", "a", SessionPhase::Executing, Some("wt:1"));
        let wt = sample_worktree("wt:1", "session:active");
        let pane = sample_pane("pane:1", "b", "session:active", "wt:1");
        put(&tx, "session", &session.id.0, &session)?;
        put(&tx, "worktree", &wt.id.0, &wt)?;
        put(&tx, "pane", &pane.id.0, &pane)?;
        tx.execute(
            "INSERT INTO pending_manager_inputs(session,entry) VALUES('session:active','{}')",
            [],
        )?;
        tx.execute(
            "INSERT INTO doc_owners(kind,owner,short) VALUES('session','session:active','a'),('pane','pane:1','b')",
            [],
        )?;
        tx.execute(
            "INSERT INTO doc_routes(short,machine,token,control_id) VALUES('a','','tok-a','ctrl'),('b','','tok-b','ctrl')",
            [],
        )?;
        tx.execute(
            "INSERT INTO pane_launches(pane,attempt,delivery) VALUES('pane:1',1,?)",
            [LaunchDelivery::Pending],
        )?;
        assert_session_terminal_invariants(&tx, "session:active", &["a", "b"], &["pane:1"])?;
        tx.commit()?;
        Ok(())
    }

    #[test]
    fn invariants_reject_orphan_references_and_corrupt_entities() -> Result<()> {
        let mut store = Store::open_test_in_memory()?;
        {
            let tx = store.db.transaction()?;
            let orphan_wt = sample_worktree("wt:orphan", "session:missing");
            let err = put(&tx, "worktree", &orphan_wt.id.0, &orphan_wt).unwrap_err();
            assert!(err.to_string().contains("orphaned"), "{err:#}");
        }
        {
            let tx = store.db.transaction()?;
            let session =
                sample_session("session:live", "a", SessionPhase::Executing, Some("wt:1"));
            let wt = sample_worktree("wt:1", "session:live");
            put(&tx, "session", &session.id.0, &session)?;
            put(&tx, "worktree", &wt.id.0, &wt)?;
            let err = delete(&tx, "session", &session.id.0).unwrap_err();
            assert!(err.to_string().contains("orphaned"), "{err:#}");
        }
        {
            let tx = store.db.transaction()?;
            tx.execute(
                "INSERT INTO runtime_entities(id,kind,value) VALUES('session:bad','session','{\"phase\":\"archived\"}')",
                [],
            )?;
            let err = assert_session_terminal_invariants(&tx, "session:bad", &[], &[]).unwrap_err();
            assert!(err.to_string().contains("cannot round-trip"), "{err:#}");
        }
        Ok(())
    }

    #[test]
    fn terminal_invariants_reject_leftover_inputs_routes_and_unfinished_launches() -> Result<()> {
        let mut store = Store::open_test_in_memory()?;
        let tx = store.db.transaction()?;
        let mut session =
            sample_session("session:term", "m", SessionPhase::Executing, Some("wt:1"));
        let wt = sample_worktree("wt:1", "session:term");
        let pane = sample_pane("pane:1", "p", "session:term", "wt:1");
        put(&tx, "session", &session.id.0, &session)?;
        put(&tx, "worktree", &wt.id.0, &wt)?;
        put(&tx, "pane", &pane.id.0, &pane)?;
        tx.execute(
            "INSERT INTO pending_manager_inputs(session,entry) VALUES('session:term','{}')",
            [],
        )?;
        tx.execute(
            "INSERT INTO doc_owners(kind,owner,short) VALUES('session','session:term','m'),('pane','pane:1','p')",
            [],
        )?;
        tx.execute(
            "INSERT INTO doc_routes(short,machine,token,control_id) VALUES('m','','tok-m','ctrl'),('p','','tok-p','ctrl')",
            [],
        )?;
        tx.execute(
            "INSERT INTO pane_launches(pane,attempt,delivery) VALUES('pane:1',1,?)",
            [LaunchDelivery::Sending],
        )?;
        tx.commit()?;

        session.phase = SessionPhase::Archived;
        {
            let tx = store.db.transaction()?;
            let err = put(&tx, "session", &session.id.0, &session).unwrap_err();
            assert!(
                err.to_string().contains("pending_manager_inputs"),
                "{err:#}"
            );
        }
        store.db.execute(
            "DELETE FROM pending_manager_inputs WHERE session='session:term'",
            [],
        )?;
        {
            let tx = store.db.transaction()?;
            let err = put(&tx, "session", &session.id.0, &session).unwrap_err();
            assert!(err.to_string().contains("doc_routes"), "{err:#}");
        }
        store.db.execute(
            "UPDATE doc_routes SET token=NULL WHERE short IN ('m','p')",
            [],
        )?;
        {
            let tx = store.db.transaction()?;
            let err = put(&tx, "session", &session.id.0, &session).unwrap_err();
            assert!(err.to_string().contains("pane_launches"), "{err:#}");
        }
        store.db.execute(
            "UPDATE pane_launches SET delivery=? WHERE pane='pane:1'",
            [LaunchDelivery::Complete],
        )?;
        {
            let tx = store.db.transaction()?;
            put(&tx, "session", &session.id.0, &session)?;
            assert_session_terminal_invariants(&tx, "session:term", &["m", "p"], &["pane:1"])?;
            tx.commit()?;
        }

        store.db.execute(
            "UPDATE doc_routes SET token='leaked-pane' WHERE short='p'",
            [],
        )?;
        {
            let tx = store.db.transaction()?;
            let err = delete(&tx, "pane", "pane:1").unwrap_err();
            assert!(err.to_string().contains("Pane pane:1"), "{err:#}");
            assert!(err.to_string().contains("doc_routes"), "{err:#}");
        }
        store
            .db
            .execute("UPDATE doc_routes SET token=NULL WHERE short='p'", [])?;

        store.db.execute(
            "UPDATE pane_launches SET delivery=? WHERE pane='pane:1'",
            [LaunchDelivery::Sending],
        )?;
        {
            let tx = store.db.transaction()?;
            let err = delete(&tx, "pane", "pane:1").unwrap_err();
            assert!(err.to_string().contains("Pane pane:1"), "{err:#}");
            assert!(err.to_string().contains("pane_launches"), "{err:#}");
        }
        store.db.execute(
            "UPDATE pane_launches SET delivery=? WHERE pane='pane:1'",
            [LaunchDelivery::Complete],
        )?;

        store
            .db
            .execute("UPDATE doc_routes SET token='leaked' WHERE short='m'", [])?;
        {
            let tx = store.db.transaction()?;
            delete(&tx, "pane", "pane:1")?;
            delete(&tx, "worktree", "wt:1")?;
            let err = delete(&tx, "session", "session:term").unwrap_err();
            assert!(err.to_string().contains("doc_routes"), "{err:#}");
        }
        store
            .db
            .execute("UPDATE doc_routes SET token=NULL WHERE short='m'", [])?;
        {
            let tx = store.db.transaction()?;
            delete(&tx, "pane", "pane:1")?;
            delete(&tx, "worktree", "wt:1")?;
            delete(&tx, "session", "session:term")?;
            assert_session_terminal_invariants(&tx, "session:term", &["m", "p"], &["pane:1"])?;
            tx.commit()?;
        }
        Ok(())
    }
}
