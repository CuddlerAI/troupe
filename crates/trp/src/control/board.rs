use super::*;
use crate::board::{items, latest};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::{Connection, OptionalExtension, params};
use troupe_contract::{
    board::BoardEvent,
    board_read::{BoardCurrent, BoardRead, BoardReadResult},
    ids::SessionId,
};

const EVENT_PAGE_BYTES: usize = 1024 * 1024;
const DEFAULT_EVENT_LIMIT: u16 = 100;

fn sequence(rev: i64) -> Sequence {
    Sequence(rev.to_string())
}

fn revision(rev: &Sequence) -> Result<i64, Fault> {
    rev.0
        .parse::<i64>()
        .ok()
        .filter(|&n| n >= 0 && n.to_string() == rev.0)
        .ok_or_else(|| Fault::invalid("Invalid board revision".into()))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EventRange {
    session: SessionId,
    item: Option<String>,
    after: i64,
    through: i64,
    end: i64,
    position: i64,
}

impl EventRange {
    fn new(session: SessionId, item: Option<String>, after: i64, through: i64) -> Self {
        Self {
            session,
            item,
            after,
            through,
            end: through,
            position: after,
        }
    }

    fn encode(&self) -> Result<String> {
        Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?))
    }

    fn decode(token: &str) -> Result<Self, Fault> {
        let bad = || Fault::invalid("Invalid board event cursor".into());
        let bytes = URL_SAFE_NO_PAD.decode(token).map_err(|_| bad())?;
        serde_json::from_slice(&bytes).map_err(|_| bad())
    }
}

struct EventPage {
    events: Vec<BoardEvent>,
    next_cursor: Option<String>,
}

fn event_page(
    db: &Connection,
    mut range: EventRange,
    limit: Option<u16>,
    recent: bool,
) -> Result<EventPage, Fault> {
    let limit = limit.unwrap_or(DEFAULT_EVENT_LIMIT);
    if limit == 0 {
        return Err(Fault::invalid("Board event limit must be positive".into()));
    }
    let order = if recent { "DESC" } else { "ASC" };
    let filter = if range.item.is_some() {
        "AND item_id=?4"
    } else {
        ""
    };
    let sql = format!(
        "SELECT rev,payload_json FROM board_events
         WHERE session_id=?1 AND rev>?2 AND rev<=?3 {filter} ORDER BY rev {order} LIMIT ?5"
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(params![
        range.session.0,
        range.position,
        range.end,
        range.item,
        i64::from(limit) + 1
    ])?;
    let mut events = Vec::new();
    let mut bytes = range.encode()?.len() + 256;
    let mut last_rev = 0;
    let mut more = false;
    while let Some(row) = rows.next()? {
        if events.len() == usize::from(limit) {
            more = true;
            break;
        }
        let raw: String = row.get(1)?;
        let event: BoardEvent = serde_json::from_str(&raw).map_err(anyhow::Error::from)?;
        let event_bytes = serde_json::to_vec(&event)
            .map_err(anyhow::Error::from)?
            .len()
            + 1;
        if bytes + event_bytes > EVENT_PAGE_BYTES {
            if events.is_empty() {
                return Err(anyhow::anyhow!("A stored board event exceeds the page limit").into());
            }
            more = true;
            break;
        }
        last_rev = row.get(0)?;
        events.push(event);
        bytes += event_bytes;
    }
    if recent {
        events.reverse();
        range.end = last_rev - 1;
    } else {
        range.position = last_rev;
    }
    Ok(EventPage {
        events,
        next_cursor: more.then(|| range.encode()).transpose()?,
    })
}

fn read(
    db: &mut Connection,
    input: BoardRead,
    client_id: u64,
) -> Result<(BoardReadResult, String), Fault> {
    let tx = db.transaction()?;
    let session = input.session_id();
    let (final_rev, frozen_summary, events_pruned, archive) = tx
        .query_row(
            "SELECT json_extract(a.record,'$.boardSummary.finalRev'),
                json_extract(a.record,'$.boardSummary.summary'),
                json_extract(a.record,'$.boardSummary.eventsPruned'),
                CASE WHEN ?2 THEN json_extract(a.record,'$.boardSummary') END
         FROM runtime_entities s LEFT JOIN archive_records a ON a.session=s.id
         WHERE s.kind='session' AND s.id=?1",
            params![session.0, matches!(input, BoardRead::Current { .. })],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<bool>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| Fault::invalid(format!("Session not found: {}", session.0)))?;
    let (head, summary) = match (final_rev, frozen_summary) {
        (Some(rev), Some(summary)) => (
            revision(&Sequence(rev))?,
            serde_json::from_str(&summary).map_err(anyhow::Error::from)?,
        ),
        (None, None) => latest(&tx, session)?,
        _ => return Err(anyhow::anyhow!("Incomplete archived board summary").into()),
    };
    let pruned = events_pruned.unwrap_or(false);
    let cache_key = serde_json::to_string(&(client_id, &input, head, events_pruned))
        .map_err(anyhow::Error::from)?;
    let result = match input {
        BoardRead::Summary { .. } => BoardReadResult::Summary {
            rev: sequence(head),
            summary,
        },
        BoardRead::Current { session_id, limit } => {
            let items = items(&tx, &session_id)?;
            let page = event_page(&tx, EventRange::new(session_id, None, 0, head), limit, true)?;
            BoardReadResult::Current(Box::new(BoardCurrent {
                rev: sequence(head),
                baseline_rev: sequence(if pruned { head } else { 0 }),
                events_pruned: pruned,
                items,
                summary,
                events: page.events,
                next_cursor: page.next_cursor,
                archive_summary: archive
                    .map(|raw| serde_json::from_str(&raw))
                    .transpose()
                    .map_err(anyhow::Error::from)?,
            }))
        }
        BoardRead::Events {
            session_id,
            after_rev,
            through_rev,
            item_id,
            cursor,
            limit,
        } => {
            let after = after_rev.as_ref().map(revision).transpose()?;
            let through = through_rev.as_ref().map(revision).transpose()?;
            let range = if let Some(cursor) = cursor {
                let r = EventRange::decode(&cursor)?;
                if r.session != session_id
                    || item_id.is_some() && item_id != r.item
                    || after.is_some_and(|v| r.after != v)
                    || through.is_some_and(|v| r.through != v)
                {
                    return Err(Fault::invalid(
                        "Cursor belongs to a different board event range".into(),
                    ));
                }
                r
            } else {
                EventRange::new(
                    session_id,
                    item_id,
                    after.unwrap_or(0),
                    through.unwrap_or(head),
                )
            };
            if range.after < 0
                || range.after > range.position
                || range.position > range.end
                || range.end > range.through
                || range.through > head
            {
                return Err(Fault::invalid("Invalid board event range".into()));
            }
            let through_rev = sequence(range.through);
            let page = event_page(&tx, range, limit, false)?;
            BoardReadResult::Events {
                through_rev,
                events_pruned: pruned,
                events: page.events,
                next_cursor: page.next_cursor,
            }
        }
    };
    tx.commit()?;
    Ok((result, cache_key))
}

impl Client {
    pub(super) async fn board_read(&mut self, req: &Value) -> Result<Response, Fault> {
        let input: BoardRead = params(req)?;
        let db_path = self.state.borrow().store.path().to_owned();
        let client_id = self.id;
        let req_id = req["id"].clone();
        let plan = self.boards.write_plan();
        let prepared = task::spawn_blocking(move || -> Result<PreparedHistory, Fault> {
            let mut db = crate::db::open_readonly(&db_path)?;
            let (result, key) = read(&mut db, input, client_id)?;
            let bytes = serde_json::to_vec(&result).map_err(anyhow::Error::from)?;
            if let Some(framed) = frame_reply(&req_id, &bytes)? {
                return Ok(PreparedHistory::Inline(framed));
            }
            Ok(PreparedHistory::Paged(plan.save(key, &bytes)?))
        })
        .await
        .map_err(|err| Fault::from(anyhow::anyhow!(err)))??;
        self.boards
            .finish(req, prepared, |cursor| BoardReadResult::Paged { cursor })
    }
}
