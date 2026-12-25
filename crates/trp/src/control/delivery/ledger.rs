use super::*;
use rusqlite::{Connection, Transaction};

fn key(hosting: &str) -> Result<String> {
    let (host, repo) = crate::delivery_probe::remote(hosting)
        .context("Configure a Project hosting URL to register delivery PRs")?;
    Ok(format!("{host}/{repo}").to_ascii_lowercase())
}

pub(in crate::control::sessions) fn branches(
    db: &Connection,
    id: &WorktreeId,
) -> Result<Vec<String>> {
    let mut query = db.prepare(
        "SELECT branch FROM worktree_observed_branches WHERE worktree=?1
        UNION SELECT branch FROM worktree_delivery_prs WHERE worktree=?1 AND branch IS NOT NULL",
    )?;
    Ok(query
        .query_map([&id.0], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(in crate::control::sessions) fn unresolved(
    db: &Connection,
    id: &WorktreeId,
    hosting: &str,
) -> Result<BTreeSet<u64>> {
    if crate::delivery_probe::remote(hosting).is_none() {
        return Ok(BTreeSet::new());
    }
    let mut query=db.prepare("SELECT pr_number FROM worktree_delivery_prs WHERE worktree=? AND repository=? AND state IN ('open','unknown')")?;
    Ok(query
        .query_map(params![id.0, key(hosting)?], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(in crate::control::sessions) fn frozen(
    db: &Connection,
    id: &WorktreeId,
) -> Result<Vec<DeliveryPr>> {
    let mut query=db.prepare("SELECT repository,pr_number,pr_url,branch,target_branch,state,head_sha,merge_commit_sha,
        merged_at,closed_at,verified_at,item_id,superseded_by_repo,superseded_by_number,superseded_by_url,ci_status
        FROM worktree_delivery_prs WHERE worktree=? ORDER BY repository,pr_number")?;
    let repository = |key: String| {
        key.split_once('/')
            .map(|(_, path)| path.to_owned())
            .unwrap_or(key)
    };
    let rows = query.query_map([&id.0], |r| {
        Ok(DeliveryPr {
            repository: repository(r.get(0)?),
            number: r.get(1)?,
            pr_url: r.get(2)?,
            branch: r.get(3)?,
            target_branch: r.get(4)?,
            state: match r.get::<_, String>(5)?.as_str() {
                "open" => DeliveryPrState::Open,
                "merged" => DeliveryPrState::Merged,
                "closed" => DeliveryPrState::Closed,
                _ => DeliveryPrState::Unknown,
            },
            ci_status: match r.get::<_, Option<String>>(15)?.as_deref() {
                Some("running") => Some(CiStatus::Running),
                Some("failed") => Some(CiStatus::Failed),
                Some("passed") => Some(CiStatus::Passed),
                _ => None,
            },
            head_sha: r.get(6)?,
            merge_commit_sha: r.get(7)?,
            merged_at: r.get(8)?,
            closed_at: r.get(9)?,
            verified_at: r.get(10)?,
            item_id: r.get(11)?,
            superseded_by: if let Some(number) = r.get(13)? {
                Some(DeliveryPrRef {
                    repository: repository(r.get(12)?),
                    number,
                    pr_url: r.get(14)?,
                })
            } else {
                None
            },
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(in crate::control::sessions) fn legacy(pr: &DeliveryPr) -> Option<DeliveryBranch> {
    Some(DeliveryBranch {
        branch: pr.branch.clone()?,
        pr_url: pr.pr_url.clone(),
        head_sha: pr.head_sha.clone(),
        ci_status: pr.ci_status,
        state: match pr.state {
            DeliveryPrState::Open => PullRequestState::Open,
            DeliveryPrState::Merged => PullRequestState::Merged,
            DeliveryPrState::Closed => PullRequestState::Closed,
            DeliveryPrState::Unknown => return None,
        },
    })
}

fn upsert(tx: &Transaction, id: &WorktreeId, repo: &str, pr: &DeliveryPr) -> Result<()> {
    let now = crate::board::timestamp(tx)?;
    let state = match pr.state {
        DeliveryPrState::Merged => "merged",
        DeliveryPrState::Closed => "closed",
        DeliveryPrState::Open => "open",
        DeliveryPrState::Unknown => "unknown",
    };
    let ci = pr.ci_status.map(|status| match status {
        CiStatus::Running => "running",
        CiStatus::Failed => "failed",
        CiStatus::Passed => "passed",
    });
    tx.execute("INSERT INTO worktree_delivery_prs(worktree,repository,pr_number,pr_url,branch,target_branch,state,
        head_sha,merge_commit_sha,merged_at,closed_at,verified_at,item_id,updated_at,ci_status)
        VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
        ON CONFLICT(worktree,repository,pr_number) DO UPDATE SET
        pr_url=excluded.pr_url,branch=coalesce(excluded.branch,branch),target_branch=coalesce(excluded.target_branch,target_branch),
        head_sha=coalesce(excluded.head_sha,head_sha),merge_commit_sha=coalesce(excluded.merge_commit_sha,merge_commit_sha),
        state=excluded.state,ci_status=excluded.ci_status,merged_at=coalesce(excluded.merged_at,merged_at),closed_at=excluded.closed_at,
        verified_at=excluded.verified_at,item_id=coalesce(excluded.item_id,item_id),updated_at=excluded.updated_at
        WHERE excluded.state!='unknown' AND (state!='merged' OR excluded.state='merged')",
        params![id.0,repo,pr.number,pr.pr_url,pr.branch,pr.target_branch,state,pr.head_sha,pr.merge_commit_sha,
                pr.merged_at,pr.closed_at,(state!="unknown").then_some(&now),pr.item_id,now,ci])?;
    Ok(())
}

fn verified_rows(probe: &Value, repo: &str) -> Result<Vec<DeliveryPr>> {
    let (host, path) = repo.split_once('/').context("Invalid repository key")?;
    let mut rows = Vec::new();
    for candidate in probe["allPullRequests"]
        .as_array()
        .context("Missing delivery PR list")?
    {
        let mut fields = candidate
            .as_object()
            .context("Invalid delivery PR")?
            .clone();
        if let Some(target) = fields.remove("baseRefName") {
            fields.insert("targetBranch".into(), target);
        }
        if let Some(commit) = fields.remove("mergeCommit") {
            fields.insert("mergeCommitSha".into(), commit["oid"].clone());
        }
        let row: DeliveryPr = serde_json::from_value(Value::Object(fields))?;
        let url = url::Url::parse(&row.pr_url)?;
        let expected = format!("{path}/pull/{}", row.number);
        let mr = format!("{path}/-/merge_requests/{}", row.number);
        let actual = url.path().trim_matches('/');
        ensure!(
            row.number > 0
                && row.repository.eq_ignore_ascii_case(path)
                && url[url::Position::BeforeHost..url::Position::AfterPort]
                    .eq_ignore_ascii_case(host)
                && matches!(url.scheme(), "https" | "http")
                && (actual.eq_ignore_ascii_case(&expected) || actual.eq_ignore_ascii_case(&mr))
                && row.state != DeliveryPrState::Unknown,
            "Delivery PR does not match the Project repository"
        );
        rows.push(row);
    }
    Ok(rows)
}

pub(in crate::control::sessions) fn record(
    tx: &Transaction,
    wt: &Worktree,
    hosting: &str,
    branches: &[String],
    probe: &Value,
    owners: &BTreeMap<String, String>,
) -> Result<Vec<DeliveryBranch>> {
    let repo = key(hosting)?;
    let known = unresolved(tx, &wt.id, hosting)?;
    let mut active = Vec::<DeliveryBranch>::new();
    for branch in branches {
        if let Some(row) = probe["pullRequests"].get(branch) {
            active.push(serde_json::from_value(row.clone())?);
        }
    }
    if probe["allPullRequests"].is_array() {
        for mut row in verified_rows(probe, &repo)? {
            if !row.branch.as_ref().is_some_and(|b| branches.contains(b))
                && !known.contains(&row.number)
            {
                continue;
            }
            let Some(branch) = legacy(&row) else { continue };
            row.item_id = pr_item(
                tx,
                &wt.session_id,
                &branch,
                hosting,
                owners.get(&branch.branch).map(String::as_str),
            )?
            .map(|item| item.item_id);
            upsert(tx, &wt.id, &repo, &row)?;
            if known.contains(&row.number)
                && row.state != DeliveryPrState::Open
                && !active.iter().any(|b| b.branch == branch.branch)
            {
                active.push(branch);
            }
        }
    }
    let saved = frozen(tx, &wt.id)?;
    for pr in &saved {
        if pr.state == DeliveryPrState::Merged
            && let Some(stale) = active.iter_mut().find(|b| b.pr_url == pr.pr_url)
            && let Some(merged) = legacy(pr)
        {
            *stale = merged;
        }
    }
    for pr in saved
        .iter()
        .rev()
        .filter(|p| p.state == DeliveryPrState::Open)
    {
        let Some(branch) = legacy(pr) else { continue };
        match active.iter_mut().find(|b| b.branch == branch.branch) {
            Some(current) if current.state == PullRequestState::Open => {}
            Some(current) => *current = branch,
            None => active.push(branch),
        }
    }
    active.sort_by_key(|b| {
        branches
            .iter()
            .position(|n| n == &b.branch)
            .unwrap_or(usize::MAX)
    });
    Ok(active)
}

pub(in crate::control::sessions) struct Registration {
    project: Project,
    worktree: WorktreeId,
    rows: Vec<DeliveryPr>,
    pr: u32,
    supersedes: Option<u32>,
}

pub(in crate::control::sessions) async fn registration(
    state: &Shared,
    session: &Session,
    pr: u32,
    supersedes: Option<u32>,
) -> Result<Registration, Fault> {
    if pr == 0 || supersedes == Some(0) || supersedes == Some(pr) {
        return Err(Fault::invalid(
            "Use distinct positive delivery PR numbers".into(),
        ));
    }
    let worktree = session
        .worktree_id
        .clone()
        .ok_or_else(|| Fault::invalid("Start a Worktree before registering a PR".into()))?;
    let project = board_items::item_project(&state.borrow().accepted, &session.manager_id)?;
    let repo = key(&project.config.hosting_url).map_err(|e| Fault::invalid(e.to_string()))?;
    let numbers: Vec<_> = supersedes
        .into_iter()
        .chain([pr])
        .map(|n| n.to_string())
        .collect();
    let probe = probe_action(
        state,
        &project,
        session.manager_terminal.as_ref().map(|t| &t.machine_id),
        &numbers,
        "probe-delivery-prs",
    )
    .await?
    .context("No hosting address")?;
    let rows = if probe["access"] == "ready" {
        if !probe["allPullRequests"].is_array() {
            return Err(Fault::invalid(
                "Check the delivery PR numbers and repository".into(),
            ));
        }
        let rows = verified_rows(&probe, &repo)?;
        if numbers
            .iter()
            .any(|n| !rows.iter().any(|r| r.number.to_string() == *n))
        {
            return Err(Fault::invalid(
                "Only same-repository PRs can be registered".into(),
            ));
        }
        rows
    } else if supersedes.is_none()
        && matches!(probe["access"].as_str(), Some("loginRequired" | "missing"))
    {
        let (host, path) = repo.split_once('/').context("Missing repository")?;
        let segment = if host.contains("gitlab") {
            "-/merge_requests"
        } else {
            "pull"
        };
        vec![serde_json::from_value(json!({"repository":path,"number":pr,"prUrl":format!("https://{host}/{path}/{segment}/{pr}"),"state":"unknown"})).map_err(anyhow::Error::from)?]
    } else {
        return Err(Fault::invalid(
            "Check hosting access before registering a delivery PR or replacement".into(),
        ));
    };
    Ok(Registration {
        project,
        worktree,
        rows,
        pr,
        supersedes,
    })
}

impl Registration {
    pub(in crate::control::sessions) fn validate(
        &self,
        db: &Connection,
        catalog: &crate::config::Catalog,
    ) -> Result<String, Fault> {
        let project = catalog.require_open_project(&self.project.id.0)?;
        let wt: Worktree = store::get(db, "worktree", &self.worktree.0)?;
        let session: Session = store::get(db, "session", &wt.session_id.0)?;
        if project.config.hosting_url != self.project.config.hosting_url
            || !matches!(
                session.phase,
                SessionPhase::Executing | SessionPhase::Delivered
            )
            || archive::frozen(db, &wt)?
        {
            return Err(Fault::invalid(
                "Check the active Worktree and hosting address, then retry".into(),
            ));
        }
        let repo = key(&project.config.hosting_url)?;
        if let Some(old) = self.supersedes {
            let (cycle, merged): (bool, bool) = db.query_row(
                "WITH RECURSIVE chain(n) AS (SELECT ?3 UNION
                    SELECT p.superseded_by_number FROM chain c JOIN worktree_delivery_prs p ON p.pr_number=c.n
                    WHERE p.worktree=?1 AND p.repository=?2 AND p.superseded_by_number IS NOT NULL)
                 SELECT EXISTS(SELECT 1 FROM chain WHERE n=?4),
                    EXISTS(SELECT 1 FROM worktree_delivery_prs
                    WHERE worktree=?1 AND repository=?2 AND pr_number=?4 AND state='merged')",
                params![self.worktree.0, repo, self.pr, old],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if cycle {
                return Err(Fault::invalid(
                    "The replacement would create a cycle".into(),
                ));
            }
            if merged
                || self
                    .rows
                    .iter()
                    .any(|row| row.number == u64::from(old) && row.state == DeliveryPrState::Merged)
            {
                return Err(Fault::invalid("A merged PR cannot be superseded".into()));
            }
        }
        Ok(repo)
    }

    pub(in crate::control::sessions) fn save(
        mut self,
        tx: &Transaction,
        catalog: &crate::config::Catalog,
        item: Option<&str>,
    ) -> Result<(), Fault> {
        let repo = self.validate(tx, catalog)?;
        for row in &mut self.rows {
            if row.number == u64::from(self.pr) {
                row.item_id = item.map(str::to_owned)
            }
            upsert(tx, &self.worktree, &repo, row)?;
        }
        if let Some(old) = self.supersedes {
            let url:String=tx.query_row("SELECT pr_url FROM worktree_delivery_prs WHERE worktree=? AND repository=? AND pr_number=?",params![self.worktree.0,repo,self.pr],|r|r.get(0))?;
            if tx.execute("UPDATE worktree_delivery_prs SET superseded_by_repo=?2,superseded_by_number=?3,superseded_by_url=?4,updated_at=?5
                WHERE worktree=?1 AND repository=?2 AND pr_number=?6 AND state!='merged'",
                params![self.worktree.0,repo,self.pr,url,crate::board::timestamp(tx)?,old])?!=1 {
                return Err(Fault::invalid("A merged PR cannot be superseded".into()));
            }
        }
        Ok(())
    }
}

pub(in crate::control::sessions) async fn command(
    state: &Shared,
    session: &str,
    entry: &crate::hc::Entry,
) -> Result<Value, Fault> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Register {
        pr: u32,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Supersede {
        old: u32,
        by: u32,
    }
    let input = entry.data["input"].clone();
    let (pr, old) = if entry.data["method"] == "delivery.register" {
        (decode::<Register>(input)?.pr, None)
    } else {
        let args: Supersede = decode(input)?;
        (args.by, Some(args.old))
    };
    let session: Session = store::get(&state.borrow().store.db, "session", session)?;
    let registration = registration(state, &session, pr, old).await?;
    let mut s = state.borrow_mut();
    let State {
        store, accepted, ..
    } = &mut *s;
    let tx = store.db.transaction()?;
    registration.save(&tx, accepted, None)?;
    tx.commit()?;
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_ci_follows_the_open_pr_through_both_archive_projections() -> Result<()> {
        let mut store = crate::db::Store::open_test_in_memory()?;
        let tx = store.db.transaction()?;
        let id = WorktreeId("worktree:ci".into());
        let repo = key("https://github.com/team/project")?;
        let mut pr: DeliveryPr = serde_json::from_value(json!({
            "number":7,"prUrl":"https://github.com/team/project/pull/7",
            "repository":"team/project","branch":"rd/fix","targetBranch":"main","state":"open"
        }))?;
        for ci in [
            Some(CiStatus::Running),
            Some(CiStatus::Failed),
            Some(CiStatus::Passed),
            None,
        ] {
            pr.ci_status = ci;
            upsert(&tx, &id, &repo, &pr)?;
            let rows = frozen(&tx, &id)?;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].ci_status, ci);
            let compatible = legacy(&rows[0]).unwrap();
            assert_eq!(compatible.ci_status, ci);
            assert_eq!(
                json!(compatible).get("ciStatus"),
                json!(rows[0]).get("ciStatus")
            );
        }
        pr.ci_status = Some(CiStatus::Running);
        upsert(&tx, &id, &repo, &pr)?;
        pr.state = DeliveryPrState::Merged;
        pr.ci_status = None;
        upsert(&tx, &id, &repo, &pr)?;
        let rows = frozen(&tx, &id)?;
        assert!(json!(rows[0]).get("ciStatus").is_none());
        assert!(json!(legacy(&rows[0])).get("ciStatus").is_none());
        Ok(())
    }

    #[test]
    fn verified_merge_survives_stale_results_and_another_hosts_same_number() -> Result<()> {
        let mut store = crate::db::Store::open_test_in_memory()?;
        let tx = store.db.transaction()?;
        let id = WorktreeId("worktree:one".into());
        let repo = key("https://GitHub.COM/Team/Project.git")?;
        let mut pr: DeliveryPr = serde_json::from_value(
            json!({"number":460,"prUrl":"https://github.com/team/project/pull/460",
            "repository":"team/project","branch":"rd/old","targetBranch":"release","state":"merged","mergeCommitSha":"sha"}),
        )?;
        upsert(&tx, &id, &repo, &pr)?;
        for state in [
            DeliveryPrState::Open,
            DeliveryPrState::Unknown,
            DeliveryPrState::Closed,
        ] {
            pr.state = state;
            pr.branch = None;
            upsert(&tx, &id, &repo, &pr)?;
        }
        pr.pr_url = "https://gitlab.com/team/project/-/merge_requests/460".into();
        upsert(&tx, &id, "gitlab.com/team/project", &pr)?;
        let rows = frozen(&tx, &id)?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].state, DeliveryPrState::Merged);
        assert_eq!(rows[0].target_branch.as_deref(), Some("release"));
        assert_eq!(rows[0].branch.as_deref(), Some("rd/old"));
        assert!(rows[0].verified_at.is_some());
        assert_eq!(rows[1].state, DeliveryPrState::Closed);
        Ok(())
    }
}
