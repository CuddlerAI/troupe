use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionState, params};
use std::net::Ipv4Addr;
use tokio::sync::watch;
use troupe_contract::{
    board::{BoardEvent, BoardFact, BoardItem, BoardReferenceKind, BoardSummary},
    events::Event,
    ids::{Sequence, SessionId},
};
use url::{Host, Url};

pub fn latest(db: &Connection, session: &SessionId) -> Result<(i64, BoardSummary)> {
    let row: Option<(i64, String)> = db.query_row(
        "SELECT rev,summary_after_json FROM board_events WHERE session_id=? ORDER BY rev DESC LIMIT 1",
        [&session.0], |r| Ok((r.get(0)?,r.get(1)?)),
    ).optional()?;
    match row {
        Some((rev, summary)) => Ok((rev, serde_json::from_str(&summary)?)),
        None => Ok((0, BoardSummary::default())),
    }
}

const SELECT_ITEM: &str = "SELECT json_object('sessionId',session_id,'itemId',item_id,
        'position',position,'title',title,'state',state,'version',version,'links',json(links_json),
        'meta',json(meta_json),'createdAt',created_at,'updatedAt',updated_at)
        FROM board_items WHERE session_id=?1";

pub fn item(db: &Connection, session: &SessionId, id: &str) -> Result<Option<BoardItem>> {
    let sql = format!("{SELECT_ITEM} AND item_id=?2");
    let raw: Option<String> = db
        .query_row(&sql, params![session.0, id], |r| r.get(0))
        .optional()?;
    Ok(raw.map(|raw| serde_json::from_str(&raw)).transpose()?)
}

pub fn timestamp(db: &Connection) -> Result<String> {
    Ok(
        db.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |r| {
            r.get(0)
        })?,
    )
}

pub fn items(db: &Connection, session: &SessionId) -> Result<Vec<BoardItem>> {
    let mut query = db.prepare(&format!("{SELECT_ITEM} ORDER BY position,item_id"))?;
    query
        .query_map([&session.0], |r| r.get::<_, String>(0))?
        .map(|row| Ok(serde_json::from_str(&row?)?))
        .collect()
}

fn truncate(text: &mut String, limit: usize) {
    text.truncate(text.floor_char_boundary(limit));
}

pub(crate) fn sensitive_text(text: &str) -> bool {
    if text.contains('\u{1b}') || crate::config::portable_scan::contains_credentials(text) {
        return true;
    }
    let mut command = false;
    for word in text.split_whitespace() {
        if let Some((key, value)) = word.split_once('=') {
            let key = key.trim_start_matches(['$', '"', '\'']);
            if crate::plugin::identifier(key) && (command || sensitive_assignment(key, value)) {
                return true;
            }
        }
        command = matches!(word, "export" | "env");
    }
    false
}

fn sensitive_assignment(key: &str, value: &str) -> bool {
    if key.bytes().any(|b| b.is_ascii_lowercase()) {
        return false;
    }
    let suffix = key.rsplit('_').next().unwrap_or(key);
    if !crate::plugin::permitted(key)
        || matches!(suffix, "TOKEN" | "SECRET" | "PASSWORD" | "KEY" | "ENV")
        || matches!(key, "USER" | "PWD" | "LANG" | "HOSTNAME")
    {
        return true;
    }
    key.contains('_')
        && value
            .trim_end_matches([',', ';', '%'])
            .parse::<f64>()
            .is_err()
}

pub(crate) fn scrub(text: &mut String) {
    if sensitive_text(text) {
        *text = "[redacted]".into();
    } else {
        truncate(text, 2048);
    }
}

pub(crate) fn contains_sensitive_value(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(text) => sensitive_text(text),
        serde_json::Value::Array(values) => values.iter().any(contains_sensitive_value),
        serde_json::Value::Object(fields) => fields.values().any(contains_sensitive_value),
        _ => false,
    }
}

fn restricted_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_unspecified() || ip.is_link_local()
}

pub(crate) fn board_link_url(value: &str) -> Result<Url> {
    let url = Url::parse(value).context("invalid board link URL")?;
    ensure!(
        url.scheme() == "https" && url.username().is_empty() && url.password().is_none(),
        "board links require HTTPS without credentials"
    );
    let restricted = match url.host().context("board link is missing a host")? {
        Host::Domain(domain) => {
            let domain = domain.trim_end_matches('.');
            domain.is_empty() || domain == "localhost" || domain.ends_with(".localhost")
        }
        Host::Ipv4(ip) => restricted_ipv4(ip),
        Host::Ipv6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_unicast_link_local()
                || ip.to_ipv4().is_some_and(restricted_ipv4)
        }
    };
    ensure!(!restricted, "restricted board link host");
    Ok(url)
}

fn scrub_fact(fact: &mut BoardFact) -> Result<()> {
    scrub(&mut fact.title);
    for text in [
        &mut fact.detail,
        &mut fact.packet,
        &mut fact.from,
        &mut fact.to,
    ]
    .into_iter()
    .flatten()
    {
        scrub(text);
    }
    for reference in fact.inputs.iter_mut().chain(&mut fact.outputs) {
        scrub(&mut reference.label);
        scrub(&mut reference.source);
        if matches!(reference.kind, BoardReferenceKind::TextSummary) {
            scrub(&mut reference.value);
        }
    }
    if let Some(item) = &mut fact.item_after {
        scrub(&mut item.title);
        if let Some(description) = &mut item.meta.description {
            scrub(description);
        }
        ensure!(item.links.len() <= 32, "at most 32 links per board item");
        for link in &mut item.links {
            link.url = board_link_url(&link.url)?.into();
            scrub(&mut link.label);
        }
    }
    Ok(())
}

fn put_item(tx: &Transaction, session: &SessionId, fact: &mut BoardFact) -> Result<()> {
    if let Some(item) = &mut fact.item_after {
        ensure!(
            item.session_id == *session && Some(&item.item_id) == fact.item_id.as_ref(),
            "board item must belong to this event"
        );
        item.created_at = tx.query_row("INSERT INTO board_items(session_id,item_id,position,title,state,version,links_json,meta_json,created_at,updated_at)
            VALUES(?1,?2,?3,?4,json_extract(?5,'$'),?6,?7,?8,?9,?10)
            ON CONFLICT(session_id,item_id) DO UPDATE SET position=excluded.position,
            title=excluded.title,state=excluded.state,version=excluded.version,links_json=excluded.links_json,
            meta_json=excluded.meta_json,updated_at=excluded.updated_at RETURNING created_at",
            params![session.0,item.item_id,item.position,item.title,serde_json::to_string(&item.state)?,
                item.version,serde_json::to_string(&item.links)?,serde_json::to_string(&item.meta)?,item.created_at,item.updated_at], |row| row.get(0))?;
    }
    Ok(())
}

fn label(text: &str, limit: usize) -> String {
    let compact: String = text.chars().filter(|c| !c.is_control()).collect();
    compact[..compact.floor_char_boundary(limit)].to_owned()
}

fn summarize(tx: &Transaction, session: &SessionId, fact: &BoardFact) -> Result<BoardSummary> {
    let (done_count, total_count) = tx.query_row(
        "SELECT count(*) FILTER(WHERE state='done'), count(*) FROM board_items WHERE session_id=?",
        [&session.0],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let item_label = if let Some(item) = &fact.item_id {
        let item_label: String = tx
            .query_row(
                "SELECT coalesce((
                    SELECT json_extract(link.value,'$.externalId') FROM json_each(links_json) AS link
                    WHERE json_extract(link.value,'$.kind')='ticket'
                      AND length(trim(json_extract(link.value,'$.externalId'))) > 0
                    ORDER BY link.key LIMIT 1
                 ), title) FROM board_items WHERE session_id=? AND item_id=?",
                params![session.0, item],
                |r| r.get(0),
            )
            .context("board event references an unknown item")?;
        Some(label(&item_label, 48))
    } else {
        None
    };
    Ok(BoardSummary {
        latest_kind: Some(fact.kind),
        latest_title: label(&fact.title, 120),
        done_count,
        total_count,
        from_actor: fact.from.as_deref().map(|s| label(s, 48)),
        active_actor: fact.to.as_deref().map(|s| label(s, 48)),
        action: serde_json::to_value(fact.kind)?.as_str().map(str::to_owned),
        item_label,
        packet_label: fact.packet.as_deref().map(|s| label(s, 48)),
    })
}

pub fn writable(db: &Connection, session: &SessionId) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM runtime_entities
        WHERE kind='session' AND id=?1 AND json_extract(value,'$.phase')<>'archived')
        AND NOT EXISTS(SELECT 1 FROM archive_records WHERE session=?1)",
        [&session.0],
        |r| r.get(0),
    )?)
}

pub fn append(
    tx: &Transaction,
    session: &SessionId,
    source_key: &str,
    apply: impl FnOnce(&Transaction) -> Result<BoardFact>,
) -> Result<BoardEvent> {
    ensure!(
        tx.transaction_state(None)? == TransactionState::Write,
        "begin an immediate transaction before appending board events"
    );
    ensure!(!source_key.is_empty(), "board source key is empty");
    let replay: Option<String> = tx
        .query_row(
            "SELECT payload_json FROM board_events WHERE session_id=? AND source_key=?",
            params![session.0, source_key],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(raw) = replay {
        return Ok(serde_json::from_str(&raw)?);
    }
    ensure!(
        writable(tx, session)?,
        "board session is missing or archived"
    );
    tx.execute_batch("SAVEPOINT board_append")?;
    let appended = append_new(tx, session, source_key, apply);
    if appended.is_err() {
        tx.execute_batch("ROLLBACK TO board_append")?;
    }
    tx.execute_batch("RELEASE board_append")?;
    appended
}

fn append_new(
    tx: &Transaction,
    session: &SessionId,
    source_key: &str,
    apply: impl FnOnce(&Transaction) -> Result<BoardFact>,
) -> Result<BoardEvent> {
    let mut fact = apply(tx)?;
    scrub_fact(&mut fact)?;
    put_item(tx, session, &mut fact)?;
    let summary = summarize(tx, session, &fact)?;
    let next: i64 = tx.query_row(
        "SELECT coalesce(max(rev),0)+1 FROM board_events WHERE session_id=?",
        [&session.0],
        |r| r.get(0),
    )?;
    let event = BoardEvent {
        session_id: session.clone(),
        rev: Sequence(next.to_string()),
        recorded_at: timestamp(tx)?,
        fact,
    };
    let value = serde_json::to_value(&event)?;
    ensure!(
        !sensitive_text(source_key) && !contains_sensitive_value(&value),
        "sensitive board data"
    );
    let payload = serde_json::to_string(&value)?;
    ensure!(payload.len() <= 512 * 1024, "board event too large");
    let summary_after = serde_json::to_string(&summary)?;
    let change = Event::BoardChanged {
        session_id: session.clone(),
        rev: event.rev.clone(),
        summary,
    };
    ensure!(
        serde_json::to_vec(&change)?.len() <= 1024,
        "board notification too large"
    );
    tx.execute("INSERT INTO board_events(session_id,rev,source_key,kind,item_id,dispatch_id,payload_version,payload_json,summary_after_json,recorded_at)
        VALUES(?1,?2,?3,json_extract(?4,'$.kind'),?5,?6,1,?4,?7,?8)", params![session.0,next,source_key,payload,event.fact.item_id,
        event.fact.dispatch_id.as_ref().map(|id| &id.0),summary_after,event.recorded_at])?;
    crate::runtime_store::event(tx, &change)?;
    Ok(event)
}

pub fn commit_and_publish(tx: Transaction, changes: &watch::Sender<i64>) -> Result<()> {
    let latest = crate::db::latest_from(&tx)?;
    tx.commit()?;
    changes.send_if_modified(|seen| {
        if latest > *seen {
            *seen = latest;
            true
        } else {
            false
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Store, open_readonly, open_readwrite};
    use rusqlite::TransactionBehavior;
    use std::sync::{Arc, Barrier};
    use troupe_contract::board::{
        BoardEventKind, BoardItemMeta, BoardItemState, BoardLink, BoardLinkKind, BoardReference,
    };

    fn session(store: &Store, name: &str) -> Result<SessionId> {
        let id = format!("session:{name}");
        store.db.execute("INSERT INTO runtime_entities(id,kind,value) VALUES(?,'session','{\"phase\":\"executing\"}')", [&id])?;
        Ok(SessionId(id))
    }

    fn item(id: &SessionId) -> BoardItem {
        BoardItem {
            session_id: id.clone(),
            item_id: "issue".into(),
            position: 1,
            title: "Validation".into(),
            state: BoardItemState::Done,
            version: 1,
            links: vec![],
            meta: BoardItemMeta::default(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn board_link_writes_require_a_valid_https_destination() -> Result<()> {
        let mut store = Store::open_test_in_memory()?;
        let id = session(&store, "links")?;
        let tx = store.db.transaction()?;
        let ticket = BoardLink {
            provider: "tracker".into(),
            external_id: "TEST-312".into(),
            label: "Ticket".into(),
            url: "https://issues.example.test/project/TEST-312".into(),
            kind: BoardLinkKind::Ticket,
        };
        let mut item = item(&id);
        let fact = |item: &BoardItem| {
            let mut fact = BoardFact::new(BoardEventKind::ItemUpdated, "Updated");
            fact.item_id = Some(item.item_id.clone());
            fact.item_after = Some(item.clone());
            Ok(fact)
        };
        for invalid in [
            "http://tracker.example.test",
            "file:///report",
            "/relative",
            "https://user@tracker.example.test",
            "https://user:pw@tracker.example.test",
            "https://localhost",
            "https://preview.LocalHost.",
            "https://127.1",
            "https://0.0.0.0",
            "https://169.254.10.1",
            "https://[::]",
            "https://[::1]",
            "https://[::ffff:127.0.0.1]",
            "https://[febf::1]",
        ] {
            let mut link = ticket.clone();
            link.url = invalid.into();
            item.links = vec![link];
            assert!(
                append(&tx, &id, "op", |_| fact(&item)).is_err(),
                "{invalid}"
            );
        }
        assert!(items(&tx, &id)?.is_empty());
        assert_eq!(latest(&tx, &id)?.0, 0);
        let report = BoardLink {
            kind: BoardLinkKind::Report,
            external_id: "report-id".into(),
            url: "https://10.0.0.3/results".into(),
            ..ticket.clone()
        };
        item.links = vec![report];
        append(&tx, &id, "op", |_| fact(&item))?;
        assert_eq!(
            latest(&tx, &id)?.1.item_label.as_deref(),
            Some("Validation")
        );
        item.links.push(ticket);
        append(&tx, &id, "with-ticket", |_| fact(&item))?;
        let (rev, summary) = latest(&tx, &id)?;
        assert_eq!(rev, 2);
        assert_eq!(summary.item_label.as_deref(), Some("TEST-312"));
        assert_eq!(items(&tx, &id)?[0].links.len(), 2);
        Ok(())
    }

    #[test]
    fn board_append_commits_domain_item_history_and_summary_before_notifying() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let id = session(&store, "atomic")?;
        let reader = open_readonly(store.path())?;
        let (changes, mut waiting) = watch::channel(store.latest()?);
        let title = "🧪x".repeat(26);
        let tx = store.db.transaction()?;
        let event = append(&tx, &id, "op", |tx| {
            tx.execute("INSERT INTO manager_dispatches(pane,request,status,board_item_id) VALUES('rd','dispatch:one','sent','issue')",[])?;
            let mut fact = BoardFact::new(BoardEventKind::ReviewAccepted, &title);
            fact.item_id = Some("issue".into());
            fact.item_after = Some(item(&id));
            fact.detail = Some("export DEPLOY_ENV=private".into());
            fact.inputs.push(BoardReference {
                kind: BoardReferenceKind::TextSummary,
                label: "input".into(),
                source: "manager".into(),
                available: true,
                value: "€".repeat(900),
            });
            fact.outputs.push(BoardReference {
                kind: BoardReferenceKind::TextSummary,
                label: "output".into(),
                source: "role".into(),
                available: true,
                value: "Authorization: Bearer example-only".into(),
            });
            Ok(fact)
        })?;
        assert_eq!(event.rev.0, "1");
        assert_eq!(event.fact.outputs[0].value, "[redacted]");
        assert_eq!(event.fact.inputs[0].value, "€".repeat(682));
        assert_eq!(event.fact.detail.as_deref(), Some("[redacted]"));
        assert_eq!(latest(&reader, &id)?.0, 0);
        assert!(items(&reader, &id)?.is_empty());
        assert!(!waiting.has_changed()?);
        commit_and_publish(tx, &changes)?;
        assert!(waiting.has_changed()?);
        let published = *waiting.borrow_and_update();
        let notification = store.raw_record(published)?.unwrap();
        assert!(notification.len() <= 1024);
        let notice: serde_json::Value = serde_json::from_str(&notification)?;
        assert_eq!(notice["rev"], "1");
        assert_eq!(notice["kind"], "boardChanged");
        assert_eq!(notice["summary"]["doneCount"], 1);
        assert_eq!(notice["summary"]["totalCount"], 1);
        assert_eq!(notice["summary"]["latestTitle"], "🧪x".repeat(24));
        assert_eq!(items(&reader, &id)?[0].title, "Validation");
        let saved: String = reader.query_row(
            "SELECT summary_after_json FROM board_events WHERE session_id=? AND rev=1",
            [&id.0],
            |r| r.get(0),
        )?;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&saved)?,
            notice["summary"]
        );
        let tx = store.db.transaction()?;
        let retry = append(&tx, &id, "op", |_| panic!("replayed domain mutation"))?;
        assert_eq!(serde_json::to_value(retry)?, serde_json::to_value(event)?);
        commit_and_publish(tx, &changes)?;
        assert!(!waiting.has_changed()?);
        let tx = store.db.transaction()?;
        append(&tx, &id, "rolling-back", |tx| {
            tx.execute(
                "UPDATE manager_dispatches SET status='completed' WHERE request='dispatch:one'",
                [],
            )?;
            let mut fact = BoardFact::new(BoardEventKind::ItemUpdated, "must roll back");
            let mut updated = item(&id);
            updated.title = "must roll back".into();
            fact.item_id = Some(updated.item_id.clone());
            fact.item_after = Some(updated);
            Ok(fact)
        })?;
        tx.rollback()?;
        assert!(!waiting.has_changed()?);
        assert_eq!(latest(&reader, &id)?.0, 1);
        assert_eq!(store.latest()?, published);
        assert_eq!(items(&reader, &id)?[0].title, "Validation");
        assert_eq!(
            reader.query_row(
                "SELECT status FROM manager_dispatches WHERE request='dispatch:one'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "sent"
        );
        Ok(())
    }

    #[test]
    fn board_append_preserves_experiment_metrics_in_summaries_and_identifiers() -> Result<()> {
        let mut store = Store::open_test_in_memory()?;
        let id = session(&store, "metrics")?;
        let tx = store.db.transaction()?;
        let metrics = "LR=1e-4, F1=0.92 PR=213";
        let mut fact = BoardFact::new(BoardEventKind::Reported, metrics);
        fact.detail = Some("ACC=0.91 RC=0 N=100 R=10".into());
        fact.outputs.push(BoardReference {
            kind: BoardReferenceKind::TextSummary,
            label: "Results".into(),
            source: "evaluation".into(),
            available: true,
            value: metrics.into(),
        });
        let event = append(&tx, &id, "report", |_| Ok(fact))?;
        assert_eq!(event.fact.title, metrics);
        assert_eq!(
            event.fact.detail.as_deref(),
            Some("ACC=0.91 RC=0 N=100 R=10")
        );
        assert_eq!(event.fact.outputs[0].value, metrics);
        assert_eq!(latest(&tx, &id)?.1.latest_title, metrics);
        let mut fact = BoardFact::new(BoardEventKind::ItemUpdated, "Updated");
        let mut item = item(&id);
        item.item_id = "N=100".into();
        item.links.push(BoardLink {
            provider: "tracker".into(),
            external_id: "PR=213".into(),
            label: "Experiment".into(),
            url: "https://issues.example.test/213".into(),
            kind: BoardLinkKind::Ticket,
        });
        fact.item_id = Some(item.item_id.clone());
        fact.item_after = Some(item);
        fact.inputs.push(BoardReference {
            kind: BoardReferenceKind::ArtifactRef,
            label: "Model".into(),
            source: "experiment".into(),
            available: true,
            value: "LR=1e-4".into(),
        });
        append(&tx, &id, "F1=0.92", |_| Ok(fact))?;
        tx.commit()?;
        assert_eq!(items(&store.db, &id)?[0].item_id, "N=100");
        let (rev, summary) = latest(&store.db, &id)?;
        assert_eq!((rev, summary.item_label.as_deref()), (2, Some("PR=213")));
        Ok(())
    }

    #[test]
    fn board_append_redacts_environment_and_credentials_from_text() -> Result<()> {
        let mut store = Store::open_test_in_memory()?;
        let id = session(&store, "redaction")?;
        let tx = store.db.transaction()?;
        for (index, sample) in [
            "export FOO=123",
            "env custom=fixture run",
            "DEPLOY_ENV=private",
            "API_KEY=1234",
            "Authorization: Bearer fixture",
            "\u{1b}[2J",
        ]
        .into_iter()
        .enumerate()
        {
            let event = append(&tx, &id, &index.to_string(), |_| {
                Ok(BoardFact::new(BoardEventKind::Reported, sample))
            })?;
            assert_eq!(event.fact.title, "[redacted]", "redaction sample {index}");
        }
        tx.commit()?;
        Ok(())
    }

    #[test]
    fn board_rejects_sensitive_reference_and_rolls_back_its_domain_write_when_caller_commits()
    -> Result<()> {
        let mut store = Store::open_test_in_memory()?;
        let id = session(&store, "rejected")?;
        let initial = store.latest()?;
        let tx = store.db.transaction()?;
        let attempt = append(&tx, &id, "bad-ref", |tx| {
            tx.execute(
                "INSERT INTO manager_dispatches(pane,request,status) VALUES('rd','bad-ref','sent')",
                [],
            )?;
            let mut fact = BoardFact::new(BoardEventKind::Reported, "summary");
            fact.item_after = Some(item(&id));
            fact.item_id = Some("issue".into());
            fact.outputs.push(BoardReference {
                kind: BoardReferenceKind::ArtifactRef,
                label: "output".into(),
                source: "worker".into(),
                available: true,
                value: "DEPLOY_ENV=private".into(),
            });
            Ok(fact)
        });
        assert!(attempt.is_err());
        tx.commit()?;
        let persisted: bool = store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM manager_dispatches WHERE request='bad-ref')",
            [],
            |r| r.get(0),
        )?;
        assert!(!persisted);
        assert_eq!(latest(&store.db, &id)?.0, 0);
        assert!(items(&store.db, &id)?.is_empty());
        assert_eq!(store.latest()?, initial);
        Ok(())
    }

    #[test]
    fn board_concurrent_writers_allocate_session_local_revisions_and_deduplicate() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let first = session(&store, "first")?;
        let second = session(&store, "second")?;
        let gate = Arc::new(Barrier::new(4));
        std::thread::scope(|scope| -> Result<()> {
            let handles: Vec<_> = [
                (&first, "same"),
                (&first, "same"),
                (&first, "distinct"),
                (&second, "same"),
            ]
            .into_iter()
            .map(|(id, key)| {
                let gate = gate.clone();
                let path = store.path();
                scope.spawn(move || -> Result<()> {
                    let mut db = open_readwrite(path)?;
                    gate.wait();
                    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    append(&tx, id, key, |_| {
                        Ok(BoardFact::new(BoardEventKind::Reported, key))
                    })?;
                    tx.commit()?;
                    Ok(())
                })
            })
            .collect();
            for handle in handles {
                handle.join().unwrap()?;
            }
            Ok(())
        })?;
        assert_eq!(latest(&store.db, &first)?.0, 2);
        assert_eq!(latest(&store.db, &second)?.0, 1);
        let revisions = store
            .db
            .prepare("SELECT rev FROM board_events WHERE session_id=? ORDER BY rev")?
            .query_map([first.0], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(revisions, [1, 2]);
        Ok(())
    }
}
