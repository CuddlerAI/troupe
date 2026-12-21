use super::board_links::LinkInput;
use super::*;
use crate::board;
use troupe_contract::board::{
    BoardEventKind, BoardFact, BoardItem, BoardItemState, BoardLink, BoardLinkKind, LinkItem,
    UnlinkItem,
};

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Edit {
    item_id: String,
    operation_id: String,
    expected_version: Option<u32>,
    title: Option<String>,
    description: Option<String>,
    state: Option<BoardItemState>,
    link: Option<LinkInput>,
}

impl Edit {
    fn apply(
        self,
        tx: &rusqlite::Transaction,
        session: &SessionId,
        action: &str,
        catalog: &crate::config::Catalog,
    ) -> Result<BoardFact> {
        let owner: Session = store::get(tx, "session", &session.0)?;
        if let Some(id) = &owner.worktree_id {
            let wt = store::get(tx, "worktree", &id.0)?;
            ensure!(
                !archive::frozen(tx, &wt)?,
                "Cannot edit subtasks while archiving a Worktree"
            );
        }
        let existing = board::item(tx, session, &self.item_id)?;
        let version = existing.as_ref().map_or(0, |item| item.version);
        ensure!(
            self.expected_version
                .is_none_or(|expected| expected == version),
            "WorkItem version mismatch. Current version is {version}"
        );
        let edits_fields =
            self.title.is_some() || self.state.is_some() || self.description.is_some();
        let kind = match (action, existing.is_some()) {
            ("create" | "upsert", false) => BoardEventKind::ItemCreated,
            ("create", true) => anyhow::bail!("WorkItem already exists"),
            ("update" | "upsert", true) if edits_fields => BoardEventKind::ItemUpdated,
            ("upsert", true) if self.link.is_some() => BoardEventKind::ItemUpdated,
            ("unlink", true) => BoardEventKind::ItemUpdated,
            ("link", true) if !edits_fields => BoardEventKind::ItemLinked,
            ("close", true) if !edits_fields => BoardEventKind::ItemClosed,
            (_, false) => anyhow::bail!("WorkItem not found"),
            _ => anyhow::bail!("Invalid WorkItem command fields"),
        };
        ensure!(
            match action {
                "create" | "upsert" => true,
                "link" | "unlink" => self.link.is_some(),
                _ => self.link.is_none(),
            },
            "item.link requires a link. Only create, upsert and link accept links."
        );
        let now = board::timestamp(tx)?;
        let mut item = match existing {
            Some(item) => item,
            None => BoardItem {
                session_id: session.clone(),
                item_id: self.item_id,
                position: tx.query_row(
                    "SELECT coalesce(max(position)+1,0) FROM board_items WHERE session_id=?",
                    [&session.0],
                    |r| r.get(0),
                )?,
                title: String::new(),
                state: BoardItemState::Planned,
                version: 0,
                links: vec![],
                meta: Default::default(),
                created_at: now.clone(),
                updated_at: now.clone(),
            },
        };
        if let Some(title) = self.title {
            item.title = title;
        }
        ensure!(!item.title.trim().is_empty(), "WorkItem requires a title");
        if let Some(description) = self.description {
            item.meta.description = Some(description);
        }
        if let Some(state) = self.state {
            item.state = state;
        }
        if action == "close" {
            item.state = BoardItemState::Done;
        }
        let creating_or_upserting = matches!(action, "create" | "upsert");
        if action == "unlink" {
            let input = self.link.context("Specify a link to remove")?;
            let url = board::board_link_url(&input.url)?;
            let before = item.links.len();
            item.links
                .retain(|old| !matches_url(&old.url, url.as_str(), old.kind));
            ensure!(item.links.len() < before, "Subtask does not have this link");
        } else if self.link.is_some() || creating_or_upserting {
            let project = item_project(catalog, &owner.manager_id)?;
            if let Some(input) = self.link {
                edit_link(&mut item.links, input, &project.config)?;
            }
            if creating_or_upserting
                && item.links.len() < 32
                && !item
                    .links
                    .iter()
                    .any(|l| matches!(l.kind, BoardLinkKind::Ticket))
                && let Some(link) = board_links::ticket(&project.config, &item.item_id)
            {
                add_project_link(&mut item.links, link, &project.config)?;
            }
        }
        item.version = version
            .checked_add(1)
            .context("WorkItem version overflow")?;
        item.updated_at = now;
        let mut fact = BoardFact::new(kind, &item.title);
        fact.from = Some(owner.manager_id.0);
        fact.item_id = Some(item.item_id.clone());
        fact.item_after = Some(item);
        Ok(fact)
    }
}

fn edit_link(
    links: &mut Vec<BoardLink>,
    input: LinkInput,
    project: &troupe_contract::config::ProjectConfig,
) -> Result<()> {
    let explicit_id = input.external_id.is_some();
    let link = input.resolve(project)?;
    if explicit_id {
        links.retain(|old| {
            std::mem::discriminant(&old.kind) != std::mem::discriminant(&link.kind)
                || old.provider != link.provider
                || old.external_id != link.external_id
                || matches_url(&old.url, &link.url, old.kind)
        });
    }
    add_project_link(links, link, project)
}

fn add_project_link(
    links: &mut Vec<BoardLink>,
    mut link: BoardLink,
    project: &troupe_contract::config::ProjectConfig,
) -> Result<()> {
    let url = board::board_link_url(&link.url)?;
    board_links::validate(&url, link.kind, project)?;
    link.url = url.into();
    upsert_link(links, link);
    Ok(())
}

pub(super) fn matches_url(stored: &str, canonical: &str, kind: BoardLinkKind) -> bool {
    if stored == canonical {
        return true;
    }
    let Ok(url) = board::board_link_url(stored) else {
        return false;
    };
    if url.as_str() == canonical {
        return true;
    }
    matches!(kind, BoardLinkKind::Pr)
        && board::board_link_url(canonical).is_ok_and(|other| {
            url.origin() == other.origin()
                && url.query() == other.query()
                && url.fragment() == other.fragment()
                && board_links::pull(&url)
                    .zip(board_links::pull(&other))
                    .is_some_and(|((a, kind, n), (b, other_kind, m))| {
                        a.eq_ignore_ascii_case(b) && kind == other_kind && n == m
                    })
        })
}

pub(super) fn upsert_link(links: &mut Vec<BoardLink>, mut link: BoardLink) {
    let matches = |old: &BoardLink| {
        std::mem::discriminant(&old.kind) == std::mem::discriminant(&link.kind)
            && matches_url(&old.url, &link.url, old.kind)
    };
    let position = links.iter().position(&matches).unwrap_or(links.len());
    let inherit_state = matches!(link.kind, BoardLinkKind::Pr) && !has_pr_state(&link.label);
    for old in links.extract_if(position.., |old| matches(old)) {
        if inherit_state && has_pr_state(&old.label) {
            link.label = old.label;
        }
    }
    links.insert(position, link);
}

fn has_pr_state(label: &str) -> bool {
    [" (open)", " (closed)", " (merged)"]
        .iter()
        .any(|suffix| label.trim_end().ends_with(suffix))
}

pub(super) fn item_project(
    catalog: &crate::config::Catalog,
    manager: &ManagerId,
) -> Result<Project> {
    catalog
        .manager(&manager.0)
        .and_then(|m| catalog.project(&m.project_id.0))
        .map_err(|fault| anyhow::anyhow!(fault.message))
}

pub(super) fn attach_pr(item: &mut BoardItem, link: BoardLink) -> bool {
    if item.links.len() >= 32
        || item.links.iter().any(|old| {
            matches!(old.kind, BoardLinkKind::Pr) && matches_url(&old.url, &link.url, old.kind)
        })
    {
        return false;
    }
    upsert_link(&mut item.links, link);
    true
}

pub(in crate::control) fn link(state: &Shared, input: LinkItem) -> Result<Value, Fault> {
    let edit = Edit {
        item_id: input.item_id,
        operation_id: channels::random_id()?,
        expected_version: input.expected_version,
        link: Some(LinkInput {
            url: input.url,
            kind: input.kind,
            provider: input.provider,
            external_id: input.external_id,
            label: input.label,
        }),
        ..Default::default()
    };
    write(state, &input.session_id, "link", edit)
}

pub(in crate::control) fn unlink(state: &Shared, input: UnlinkItem) -> Result<Value, Fault> {
    let edit = Edit {
        item_id: input.item_id,
        operation_id: channels::random_id()?,
        expected_version: input.expected_version,
        link: Some(LinkInput {
            url: input.url,
            ..Default::default()
        }),
        ..Default::default()
    };
    write(state, &input.session_id, "unlink", edit)
}

pub(super) fn command(
    state: &Shared,
    session: &SessionId,
    action: &str,
    input: &Value,
) -> Result<Value, Fault> {
    if !matches!(action, "create" | "upsert" | "update" | "link" | "close") {
        return Err(Fault::invalid("Unknown subtask command".into()));
    }
    write(state, session, action, decode(input.clone())?)
}

fn write(state: &Shared, session: &SessionId, action: &str, edit: Edit) -> Result<Value, Fault> {
    if edit.item_id.trim().is_empty() || edit.operation_id.trim().is_empty() {
        return Err(Fault::invalid(
            "itemId and operationId cannot be empty".into(),
        ));
    }
    let source = format!(
        "item:{}",
        serde_json::json!([action, edit.item_id, edit.operation_id])
    );
    let mut s = state.borrow_mut();
    let State {
        store,
        accepted,
        changes,
        ..
    } = &mut *s;
    let tx = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let event = board::append(&tx, session, &source, |tx| {
        edit.apply(tx, session, action, accepted)
    })
    .map_err(|e| Fault::invalid(e.to_string()))?;
    board::commit_and_publish(tx, changes)?;
    Ok(json!(event.fact.item_after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_link_accepts_partial_metadata_but_requires_url() {
        let decode_link = |link: Value| {
            serde_json::from_value::<Edit>(json!({"itemId":"task","operationId":"op","link":link}))
        };
        assert!(decode_link(json!({"url":"https://docs.example/report","label":"Notes"})).is_ok());
        assert!(decode_link(json!({"label":"Notes"})).is_err());
    }

    #[test]
    fn same_pr_from_another_provider_keeps_its_status_and_position() -> Result<()> {
        let project = serde_json::from_value(json!({
            "name":"example","hostingUrl":"https://github.com/team/repo",
            "repositories":[],"primaryMachineId":"local"
        }))?;
        let pr = BoardLink {
            provider: "github.com".into(),
            external_id: "251".into(),
            label: "PR #251 (merged)".into(),
            url: "https://github.com/team/repo/pull/251".into(),
            kind: BoardLinkKind::Pr,
        };
        let doc = BoardLink {
            kind: BoardLinkKind::Doc,
            ..pr.clone()
        };
        let mut links = vec![
            BoardLink {
                provider: "github".into(),
                external_id: "#251".into(),
                label: "PR #251 (open)".into(),
                url: "https://GitHub.Com:443/team/repo/pull/251".into(),
                ..pr.clone()
            },
            doc.clone(),
            BoardLink {
                url: "https://github.com/team/repo/pull/draft/../251".into(),
                ..pr.clone()
            },
        ];
        let manual = BoardLink {
            provider: "github".into(),
            external_id: "#251".into(),
            label: "PR #251".into(),
            url: "https://GitHub.Com:443/team/repo/pull/251".into(),
            ..pr.clone()
        };
        add_project_link(&mut links, manual, &project)?;
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].url, pr.url);
        assert_eq!(links[0].label, pr.label);
        assert_eq!(links[0].provider, "github");
        assert_eq!(json!(links[1]), json!(doc));
        Ok(())
    }
}
