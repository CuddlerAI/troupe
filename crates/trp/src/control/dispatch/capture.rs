use super::*;
use troupe_contract::board::{
    BoardBinding, BoardEvent, BoardEventKind, BoardFact, BoardItemState, BoardLink, BoardReference,
    BoardReferenceKind,
};

pub(in crate::control::sessions) fn reference(
    kind: BoardReferenceKind,
    label: &str,
    source: &str,
    value: &str,
) -> BoardReference {
    BoardReference {
        kind,
        label: label.into(),
        source: source.into(),
        available: true,
        value: value.into(),
    }
}

pub(in crate::control::sessions) fn manager_fact(
    db: &Connection,
    pane: &Pane,
    kind: BoardEventKind,
    title: &str,
) -> Result<BoardFact> {
    let session: Session = store::get(db, "session", &pane.session_id.0)?;
    let mut fact = BoardFact::new(kind, title);
    fact.from = Some(session.manager_id.0);
    fact.to = Some(pane.id.0.clone());
    Ok(fact)
}

pub(in crate::control::sessions) fn dispatch_item(
    db: &Connection,
    session: &SessionId,
    item: Option<String>,
    previous: Option<&DispatchId>,
) -> Result<Option<String>, Fault> {
    let item = if let Some(previous) = previous {
        let request = previous
            .0
            .strip_prefix("dispatch:")
            .filter(|id| !id.is_empty())
            .ok_or_else(|| Fault::invalid("Invalid previous dispatch ID".into()))?;
        let old_item: Option<String> = db.query_row(
            "SELECT d.board_item_id FROM manager_dispatches d JOIN runtime_entities p ON p.kind='pane' AND p.id=d.pane
             WHERE json_extract(p.value,'$.sessionId')=? AND d.request=? AND d.failure IS NOT NULL",
            params![session.0,request], |row| row.get(0)).optional()?.ok_or_else(|| Fault::invalid("Previous dispatch must belong to this Session and have been returned for rework".into()))?;
        if item.is_some() && item != old_item {
            return Err(Fault::invalid(
                "Rework must belong to the original WorkItem".into(),
            ));
        }
        item.or(old_item)
    } else {
        item
    };
    if let Some(id) = &item
        && crate::board::item(db, session, id)?.is_none()
    {
        return Err(Fault::invalid(
            "WorkItem does not belong to this Session".into(),
        ));
    }
    Ok(item)
}

pub(in crate::control::sessions) fn dispatch_receipt(
    tx: &Transaction,
    pane: &Pane,
    request: &str,
    delivered: bool,
    link: Option<BoardLink>,
) -> Result<()> {
    let pending_key = format!("prompt:{}:{request}:pending", pane.id.0);
    let raw: Option<String> = tx
        .query_row(
            "SELECT payload_json FROM board_events WHERE session_id=? AND source_key=?",
            params![pane.session_id.0, pending_key],
            |r| r.get(0),
        )
        .optional()?;
    let mut fact = match raw {
        Some(raw) => serde_json::from_str::<BoardEvent>(&raw)?.fact,
        None => {
            let mut fact = manager_fact(tx, pane, BoardEventKind::DispatchPending, "Dispatch")?;
            fact.dispatch_id = Some(DispatchId(format!("dispatch:{request}")));
            fact.binding = Some(BoardBinding::Exact);
            fact
        }
    };
    let status = if delivered { "sent" } else { "uncertain" };
    fact.kind = if delivered {
        BoardEventKind::Dispatched
    } else {
        BoardEventKind::DispatchUncertain
    };
    tx.execute(
        "UPDATE manager_dispatches SET status=? WHERE pane=? AND request=?",
        params![status, pane.id.0, request],
    )?;
    crate::board::append(
        tx,
        &pane.session_id,
        &format!("prompt:{}:{request}:{status}", pane.id.0),
        |tx| {
            if delivered
                && let Some(id) = &fact.item_id
                && let Some(mut item) = crate::board::item(tx, &pane.session_id, id)?
            {
                let attached = link.is_some_and(|link| board_items::attach_pr(&mut item, link));
                if item.state == BoardItemState::Planned {
                    item.state = BoardItemState::InProgress;
                } else if !attached {
                    return Ok(fact);
                }
                item.version = item
                    .version
                    .checked_add(1)
                    .context("WorkItem version limit exceeded")?;
                item.updated_at = crate::board::timestamp(tx)?;
                fact.item_after = Some(item);
            }
            Ok(fact)
        },
    )?;
    Ok(())
}

pub(super) fn reported_dispatch(
    db: &Connection,
    pane: &Pane,
    explicit: Option<&DispatchId>,
    relative: Option<&str>,
    fact: &mut BoardFact,
) -> Result<(), Fault> {
    let chosen = if let Some(explicit) = explicit {
        let request = explicit
            .0
            .strip_prefix("dispatch:")
            .filter(|r| !r.is_empty())
            .ok_or_else(|| Fault::invalid("Invalid dispatch ID".into()))?;
        let item: Option<String> = db
            .query_row(
                "SELECT board_item_id FROM manager_dispatches WHERE pane=? AND request=?
                 AND status IN ('sent','uncertain') AND reported=0 AND failure IS NULL",
                params![pane.id.0, request],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                Fault::invalid("Dispatch ID does not match a pending dispatch for this Pane".into())
            })?;
        Some((explicit.clone(), item))
    } else {
        let mut stmt = db.prepare(
            "SELECT request,board_item_id,conclusion FROM manager_dispatches
             WHERE pane=? AND status IN ('sent','uncertain') AND reported=0 AND failure IS NULL ORDER BY rowid",
        )?;
        let open = stmt
            .query_map([&pane.id.0], |r| {
                Ok((
                    DispatchId(format!("dispatch:{}", r.get::<_, String>(0)?)),
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut matches = open
            .iter()
            .filter(|row| relative.is_some() && row.2.as_deref() == relative);
        let exact = match (matches.next(), matches.next()) {
            (Some(one), None) => Some(one),
            _ if open.len() == 1 => open.first(),
            _ => None,
        };
        if let Some((id, item, _)) = exact {
            Some((id.clone(), item.clone()))
        } else {
            if open.len() > 1 {
                fact.binding = Some(BoardBinding::Ambiguous {
                    candidates: open.into_iter().map(|(id, _, _)| id).collect(),
                });
            }
            None
        }
    };
    if let Some((id, item)) = chosen {
        fact.item_id = item;
        fact.dispatch_id = Some(id);
        fact.binding = Some(BoardBinding::Exact);
    }
    Ok(())
}

pub(super) fn answer_receipt(
    tx: &Transaction,
    pane: &Pane,
    request: &str,
    prompt: String,
    option: String,
    delivered: bool,
) -> Result<()> {
    let previous: Option<(String, String)> = if delivered {
        None
    } else {
        tx.query_row(
            "SELECT json_extract(c.entry,'$.content.prompt'),json_extract(c.entry,'$.id')
             FROM pane_answers a JOIN conversation_entries c ON c.session=a.session
             WHERE a.pane=?1 AND a.request=?2 AND a.receipt_input IS NULL
               AND json_extract(c.entry,'$.turnId')=?2 AND json_extract(c.entry,'$.content.kind')='managerAnswered'
               AND json_extract(c.entry,'$.content.paneId')=?1 LIMIT 1",
            params![pane.id.0,request], |r| Ok((r.get(0)?,r.get(1)?))).optional()?
    };
    let (prompt, card_id) = match previous {
        Some(card) => card,
        None => {
            let card = conversation::entry(
                tx,
                &pane.session_id,
                request,
                ConversationContent::ManagerAnswered {
                    pane_id: pane.id.clone(),
                    prompt: prompt.clone(),
                    option,
                },
            )?;
            conversation::append(tx, &card)?;
            (prompt, card.id)
        }
    };
    let status = if delivered { "sent" } else { "uncertain" };
    tx.execute(
        "UPDATE pane_answers SET status=?,receipt_input=NULL WHERE pane=? AND request=?",
        params![status, pane.id.0, request],
    )?;
    let kind = if delivered {
        BoardEventKind::AnswerSent
    } else {
        BoardEventKind::AnswerUncertain
    };
    let mut fact = manager_fact(tx, pane, kind, "Manager answer")?;
    fact.inputs.push(reference(
        BoardReferenceKind::TextSummary,
        "Confirmation",
        &pane.id.0,
        &prompt,
    ));
    fact.outputs.push(reference(
        BoardReferenceKind::ConversationEntry,
        "Answer",
        &pane.session_id.0,
        &card_id,
    ));
    crate::board::append(
        tx,
        &pane.session_id,
        &format!("answer:{}:{request}", pane.id.0),
        |_| Ok(fact),
    )?;
    Ok(())
}
