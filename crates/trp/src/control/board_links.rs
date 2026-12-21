use crate::{board, delivery_probe};
use anyhow::{Context, Result, ensure};
use troupe_contract::{
    board::{BoardLink, BoardLinkKind},
    config::ProjectConfig,
    params::ReviewTarget,
};
use url::Url;

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct LinkInput {
    pub url: String,
    pub kind: Option<BoardLinkKind>,
    pub provider: Option<String>,
    pub external_id: Option<String>,
    pub label: Option<String>,
}

fn positive_number(value: &str) -> bool {
    value.bytes().all(|b| b.is_ascii_digit()) && value.parse::<u64>().is_ok_and(|n| n > 0)
}

fn project_key(key: &str) -> bool {
    key.starts_with(|c: char| c.is_ascii_alphabetic())
        && key.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn ticket_key(value: &str) -> bool {
    value
        .split_once('-')
        .is_some_and(|(key, n)| project_key(key) && positive_number(n))
}

fn tracker(project: &ProjectConfig) -> Option<&str> {
    project
        .tracker_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(super) fn ticket(project: &ProjectConfig, item: &str) -> Option<BoardLink> {
    let mut url = board::board_link_url(tracker(project)?).ok()?;
    let path = url.path().trim_matches('/');
    let parts: Vec<_> = path.split('/').collect();
    let path = if url.host_str() == Some("linear.app") {
        let workspace = parts.first().filter(|s| !s.is_empty())?;
        if !ticket_key(item) {
            return None;
        }
        format!("/{workspace}/issue/{}", item.to_ascii_uppercase())
    } else if matches!(parts.as_slice(), [.., "browse"]) && ticket_key(item) {
        format!("/{path}/{}", item.to_ascii_uppercase())
    } else if let [prefix @ .., "projects", key] = parts.as_slice()
        && project_key(key)
        && (url.host_str()?.ends_with(".atlassian.net") || prefix.contains(&"jira"))
        && ticket_key(item)
    {
        let (context, _) = url.path().rsplit_once("/projects/")?;
        format!("{context}/browse/{}", item.to_ascii_uppercase())
    } else if matches!(parts.as_slice(), [_, _, .., "issues"]) {
        let number = item.strip_prefix('#').unwrap_or(item);
        if !positive_number(number) {
            return None;
        }
        format!("/{path}/{number}")
    } else {
        return None;
    };
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    LinkInput {
        url: url.into(),
        kind: Some(BoardLinkKind::Ticket),
        ..Default::default()
    }
    .resolve(project)
    .ok()
}

pub(super) fn pull(url: &Url) -> Option<(&str, &str, &str)> {
    let (path, number) = url.path().trim_end_matches('/').rsplit_once('/')?;
    if !positive_number(number) {
        return None;
    }
    if let Some(repository) = path.strip_suffix("/pull") {
        Some((repository, "PR", number))
    } else {
        Some((path.strip_suffix("/-/merge_requests")?, "MR", number))
    }
}

impl LinkInput {
    pub(super) fn resolve(self, project: &ProjectConfig) -> Result<BoardLink> {
        let url = board::board_link_url(&self.url)?;
        let host = url.host_str().context("Link is missing a hostname")?;
        let path = url.path().trim_end_matches('/');
        let leaf = path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(host);
        let (kind, id, label) = if let Some((_, prefix, number)) = pull(&url) {
            (
                BoardLinkKind::Pr,
                format!("#{number}"),
                format!("{prefix} #{number}"),
            )
        } else {
            let key = path
                .split('/')
                .zip(path.split('/').skip(1))
                .find_map(|(tag, key)| {
                    ((tag == "browse" || (host == "linear.app" && tag == "issue"))
                        && ticket_key(key))
                    .then_some(key)
                });
            let ticket = key.is_some()
                || tracker(project)
                    .and_then(|s| Url::parse(s).ok())
                    .is_some_and(|t| {
                        t.origin() == url.origin()
                            && url
                                .path()
                                .strip_prefix(t.path().trim_end_matches('/'))
                                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                    });
            let id = key.unwrap_or(leaf);
            (
                if ticket {
                    BoardLinkKind::Ticket
                } else {
                    BoardLinkKind::Doc
                },
                id.into(),
                id.into(),
            )
        };
        let link = BoardLink {
            kind: self.kind.unwrap_or(kind),
            provider: self.provider.unwrap_or_else(|| host.into()),
            external_id: self.external_id.unwrap_or(id),
            label: self.label.unwrap_or(label),
            url: url.into(),
        };
        ensure!(
            [&link.provider, &link.external_id, &link.label]
                .iter()
                .all(|s| !s.trim().is_empty()),
            "Link requires provider, externalId and label"
        );
        Ok(link)
    }
}

pub(super) fn root(hosting: &str) -> Result<Url> {
    let (host, repo) =
        delivery_probe::remote(hosting).context("Invalid Project hosting address")?;
    board::board_link_url(&format!("https://{host}/{repo}/"))
}

pub(super) fn validate(url: &Url, kind: BoardLinkKind, project: &ProjectConfig) -> Result<()> {
    match kind {
        BoardLinkKind::Pr if !project.hosting_url.is_empty() => {
            let root = root(&project.hosting_url)?;
            ensure!(
                url.origin() == root.origin()
                    && url
                        .path()
                        .get(..root.path().len())
                        .is_some_and(|path| path.eq_ignore_ascii_case(root.path()))
                    && pull(url)
                        .is_none_or(|(repo, _, _)| repo
                            .eq_ignore_ascii_case(root.path().trim_end_matches('/'))),
                "PR must belong to the current Project repository"
            );
        }
        BoardLinkKind::Ticket => {
            if let Some(tracker) = tracker(project) {
                ensure!(
                    url.origin() == Url::parse(tracker)?.origin(),
                    "Issue must come from the current Project tracker"
                );
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn review(project: &ProjectConfig, target: &ReviewTarget) -> Result<BoardLink> {
    let root = root(&project.hosting_url)?;
    ensure!(
        root.path()
            .trim_matches('/')
            .eq_ignore_ascii_case(&target.repository),
        "Review repository does not match Project"
    );
    LinkInput {
        url: root.join(&format!("pull/{}", target.number))?.into(),
        ..Default::default()
    }
    .resolve(project)
}

pub(super) fn project_pull<'a>(root: &Url, url: &'a Url) -> Option<(&'a str, &'a str)> {
    let (repo, prefix, number) = pull(url)?;
    if url.origin() != root.origin()
        || !repo.eq_ignore_ascii_case(root.path().trim_end_matches('/'))
        || url.query().is_some()
        || url.fragment().is_some()
        || (prefix == "MR" && url.host_str() == Some("github.com"))
        || (prefix == "PR" && url.host_str() == Some("gitlab.com"))
    {
        return None;
    }
    Some((prefix, number))
}

pub(super) fn reported<'a>(
    project: &'a ProjectConfig,
    text: &'a str,
) -> impl Iterator<Item = BoardLink> + 'a {
    let root = root(&project.hosting_url).ok();
    text.split(|c: char| c.is_whitespace() || "[]()<>\"'`，。；：、！？（）【】,;".contains(c))
        .filter_map(move |word| {
            let root = root.as_ref()?;
            let raw = word.trim_end_matches(['.', '!', ':']);
            let (prefix, _) = raw.split_once("https://")?;
            if !prefix.is_empty() && !prefix.ends_with(':') {
                return None;
            }
            let url = board::board_link_url(&raw[prefix.len()..]).ok()?;
            project_pull(root, &url)?;
            LinkInput {
                url: url.as_str().trim_end_matches('/').into(),
                ..Default::default()
            }
            .resolve(project)
            .ok()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn project(tracker: &str) -> ProjectConfig {
        serde_json::from_value(json!({
            "name":"test","hostingUrl":"https://github.com/team/project.git",
            "primaryMachineId":"local","repositories":[],"trackerUrl":tracker
        }))
        .unwrap()
    }

    #[test]
    fn review_and_report_match_one_repository_despite_ascii_case() -> Result<()> {
        let project = project("");
        let target = ReviewTarget {
            repository: "Team/PROJECT".into(),
            number: 42,
        };
        let mut links = vec![review(&project, &target)?];
        let result = "https://github.com/Team/Project/pull/42/ https://github.com/TEAM/project/pull/42 https://github.com/team/project2/pull/42";
        let found: Vec<_> = reported(&project, result).collect();
        assert_eq!(
            found.len(),
            2,
            "Report extraction must match the full repository path ignoring ASCII case"
        );
        for link in found {
            super::super::board_items::upsert_link(&mut links, link);
        }
        assert_eq!(
            links.len(),
            1,
            "Merge review requests and reports for the same PR ignoring case and trailing slashes"
        );
        Ok(())
    }

    #[test]
    fn jira_tracker_routes_require_context_for_projects() {
        for (tracker, expected) in [
            (
                "https://example.org/browse",
                "https://example.org/browse/APP-1",
            ),
            (
                "https://example.org/jira/browse/",
                "https://example.org/jira/browse/APP-1",
            ),
            (
                "https://example.org/jira/projects/APP",
                "https://example.org/jira/browse/APP-1",
            ),
            (
                "https://team.atlassian.net/projects/APP",
                "https://team.atlassian.net/browse/APP-1",
            ),
        ] {
            assert_eq!(
                ticket(&project(tracker), "app-1").map(|link| link.url),
                Some(expected.to_owned()),
                "Preserve Jira path prefix {tracker}"
            );
        }
    }

    #[test]
    fn non_jira_projects_are_not_trackers() {
        for tracker in [
            "https://github.com/orgs/team/projects/abc",
            "https://example.org/projects/APP",
            "https://notatlassian.net/projects/ABC",
        ] {
            assert!(
                ticket(&project(tracker), "ENG-1").is_none(),
                "Non-Jira projects paths must not generate browse links for {tracker}"
            );
        }
    }

    #[test]
    fn issue_and_ticket_numbers_must_be_positive() {
        for (tracker, id) in [
            ("https://linear.app/team", "ENG-0"),
            ("https://example.org/browse", "ENG-00"),
            ("https://github.com/team/project/issues", "0"),
            ("https://gitlab.example/team/project/-/issues", "#0"),
        ] {
            assert!(
                ticket(&project(tracker), id).is_none(),
                "Reject issue zero for {tracker} {id}"
            );
        }
    }
}
