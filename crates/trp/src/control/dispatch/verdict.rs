use super::*;

#[derive(serde::Deserialize, Default)]
pub(super) struct Input {
    pub(super) verdict: Option<ReviewDecision>,
    pub(super) repo: Option<String>,
    pub(super) pr: Option<u32>,
    pub(super) head: Option<String>,
}

pub(super) fn reviewer(pane: &Pane) -> bool {
    pane.role
        .as_ref()
        .is_some_and(|role| role.role_id.0 == "role:reviewer")
}

impl Input {
    pub(super) fn supplied(&self) -> bool {
        self.verdict.is_some() || self.repo.is_some() || self.pr.is_some() || self.head.is_some()
    }

    pub(super) fn resolve(
        &mut self,
        db: &Connection,
        pane: &Pane,
        request: &str,
        project: &Project,
    ) -> Result<Option<String>, Fault> {
        let target: Option<String> = db.query_row(
            "SELECT review FROM manager_dispatches WHERE pane=? AND request=?",
            params![pane.id.0, request],
            |r| r.get(0),
        )?;
        let bound: Value = serde_json::from_str(target.as_deref().unwrap_or("null"))
            .map_err(anyhow::Error::from)?;
        let hosting = crate::delivery_probe::remote(&project.config.hosting_url);
        if self.pr == Some(0)
            || self
                .head
                .as_ref()
                .is_some_and(|sha| sha.len() != 40 || !sha.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            return Err(Fault::invalid(
                "Use a positive --pr and a 40-digit hexadecimal --head".into(),
            ));
        }
        if let Some(repo) = &self.repo
            && crate::delivery_probe::remote(&format!("https://host/{repo}"))
                .is_none_or(|(_, path)| path != *repo)
        {
            return Err(Fault::invalid("Use --repo OWNER/REPO".into()));
        }
        for (field, value) in [
            (&mut self.repo, bound["repository"].as_str()),
            (&mut self.head, bound["sha"].as_str()),
        ] {
            if let Some(expected) = value {
                if field
                    .as_ref()
                    .is_some_and(|actual| !actual.eq_ignore_ascii_case(expected))
                {
                    return Err(Fault::invalid(
                        "Use the repository and HEAD assigned to this dispatch".into(),
                    ));
                }
                *field = Some(expected.to_owned());
            }
            if let Some(value) = field {
                value.make_ascii_lowercase();
            }
        }
        if let Some(number) = bound["number"].as_u64() {
            if self.pr.is_some_and(|n| u64::from(n) != number) {
                return Err(Fault::invalid(
                    "Use the PR assigned to this dispatch".into(),
                ));
            }
            self.pr = Some(u32::try_from(number).context("Invalid review PR")?);
        }
        let Some((host, path)) = hosting else {
            return Ok(None);
        };
        if self
            .repo
            .as_ref()
            .is_some_and(|repo| !repo.eq_ignore_ascii_case(&path))
        {
            return Err(Fault::invalid(
                "Review repository does not match Project".into(),
            ));
        }
        self.repo = Some(path.to_ascii_lowercase());
        let segment = if host.contains("gitlab") {
            "-/merge_requests"
        } else {
            "pull"
        };
        Ok(self
            .pr
            .map(|n| format!("https://{host}/{path}/{segment}/{n}")))
    }

    fn decision(&self) -> &'static str {
        match self.verdict {
            Some(ReviewDecision::Approved) => "approved",
            Some(ReviewDecision::ChangesRequested) => "changesRequested",
            None => "unknown",
        }
    }

    pub(super) fn pending(
        mut self,
        tx: &Transaction,
        pane: &Pane,
        fact: &BoardFact,
        project: &Project,
    ) -> Result<(), Fault> {
        let request = request_id(fact)?;
        let url = self.resolve(tx, pane, request, project)?;
        tx.execute("INSERT INTO dispatch_reviews(session_id,pane,request,repository,pr_number,pr_url,reviewed_head_sha,verdict,receipt_state,recorded_by,recorded_at)
            VALUES(?,?,?,?,?,?,?,?,'pending',?,?)",params![pane.session_id.0,pane.id.0,request,self.repo,self.pr,url,self.head,self.decision(),if self.verdict.is_some() {"role"} else {"system"},crate::board::timestamp(tx)?])?;
        Ok(())
    }
}

pub(super) fn request_id(fact: &BoardFact) -> Result<&str, Fault> {
    fact.dispatch_id
        .as_ref()
        .and_then(|id| id.0.strip_prefix("dispatch:"))
        .ok_or_else(|| Fault::invalid("Specify --dispatch ID for this review".into()))
}

pub(super) fn confirm(
    tx: &Transaction,
    pane: &Pane,
    request: &str,
    mut input: Input,
    project: &Project,
    receipt: &BoardFact,
) -> Result<(), Fault> {
    let prior=tx.query_row("SELECT repository,pr_number,reviewed_head_sha,verdict,receipt_state,recorded_at FROM dispatch_reviews WHERE pane=? AND request=?",
        params![pane.id.0,request],|r| Ok((r.get::<_,Option<String>>(0)?,r.get::<_,Option<u32>>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?))).optional()?;
    let now = crate::board::timestamp(tx)?;
    let mut recorded_at = now.clone();
    let mut source = if input.verdict.is_some() {
        "manager"
    } else {
        "system"
    };
    if let Some((repo, pr, head, decision, state, at)) = prior {
        if state != "pending" {
            if input.supplied() {
                return Err(Fault::invalid(
                    "This review is already resolved. Dispatch a new review.".into(),
                ));
            }
            return Ok(());
        }
        input.repo = input.repo.or(repo);
        input.pr = input.pr.or(pr);
        input.head = input.head.or(head);
        if input.verdict.is_none() {
            input.verdict = match decision.as_str() {
                "approved" => Some(ReviewDecision::Approved),
                "changesRequested" => Some(ReviewDecision::ChangesRequested),
                _ => None,
            };
            if input.verdict.is_some() {
                source = "role";
            }
            recorded_at = at;
        }
    }
    let url = input.resolve(tx, pane, request, project)?;
    tx.execute("INSERT INTO dispatch_reviews(session_id,pane,request,repository,pr_number,pr_url,reviewed_head_sha,verdict,receipt_state,recorded_by,recorded_at,confirmed_at)
        VALUES(?,?,?,?,?,?,?,?,'confirmed',?,?,?)
        ON CONFLICT(pane,request) DO UPDATE SET repository=excluded.repository,pr_number=excluded.pr_number,
        pr_url=excluded.pr_url,reviewed_head_sha=excluded.reviewed_head_sha,verdict=excluded.verdict,
        receipt_state='confirmed',recorded_by=excluded.recorded_by,recorded_at=excluded.recorded_at,confirmed_at=excluded.confirmed_at",
        params![pane.session_id.0,pane.id.0,request,input.repo,input.pr,url,input.head,input.decision(),source,recorded_at,now])?;
    let (kind, title) = match input.verdict {
        Some(ReviewDecision::Approved) => (BoardEventKind::ReviewApproved, "Review approved"),
        Some(ReviewDecision::ChangesRequested) => {
            (BoardEventKind::ReviewChangesRequested, "Changes requested")
        }
        None => return Ok(()),
    };
    crate::board::append(
        tx,
        &pane.session_id,
        &format!("verdict:{}:{request}", pane.id.0),
        |_| {
            let mut fact = receipt.clone();
            fact.kind = kind;
            fact.title = title.into();
            fact.detail = Some(input.decision().into());
            fact.inputs.clear();
            if let Some(pr) = input.pr {
                let reference = format!("{}#{pr}", input.repo.as_deref().unwrap_or_default());
                fact.inputs.push(capture::reference(
                    BoardReferenceKind::Pr,
                    "Pull request",
                    &pane.id.0,
                    &reference,
                ));
            }
            if let Some(sha) = &input.head {
                fact.inputs.push(capture::reference(
                    BoardReferenceKind::CommitSha,
                    "Review head",
                    &pane.id.0,
                    sha,
                ));
            }
            Ok(fact)
        },
    )?;
    Ok(())
}

pub(in crate::control::sessions) fn frozen(
    db: &Connection,
    session: &SessionId,
) -> Result<Vec<ArchivedReviewVerdict>> {
    let mut stmt=db.prepare("SELECT r.request,r.pane,d.board_item_id,r.repository,r.pr_number,r.reviewed_head_sha,r.verdict,r.recorded_at,r.confirmed_at
        FROM dispatch_reviews r LEFT JOIN manager_dispatches d USING(pane,request)
        WHERE r.session_id=? AND r.receipt_state='confirmed' ORDER BY r.confirmed_at,r.rowid")?;
    let rows = stmt.query_map([&session.0], |r| {
        Ok(ArchivedReviewVerdict {
            dispatch_id: DispatchId(format!("dispatch:{}", r.get::<_, String>(0)?)),
            pane_id: PaneId(r.get(1)?),
            item_id: r.get(2)?,
            repository: r.get(3)?,
            pr_number: r.get(4)?,
            reviewed_head_sha: r.get(5)?,
            verdict: match r.get::<_, String>(6)?.as_str() {
                "approved" => ReviewVerdictKind::Approved,
                "changesRequested" => ReviewVerdictKind::ChangesRequested,
                _ => ReviewVerdictKind::Unknown,
            },
            recorded_at: r.get(7)?,
            confirmed_at: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[test]
fn archive_only_includes_confirmed_verdicts() -> Result<()> {
    let store = crate::db::Store::open_test_in_memory()?;
    for receipt in ["pending", "confirmed", "invalidated"] {
        store.db.execute("INSERT INTO dispatch_reviews(session_id,pane,request,receipt_state,verdict,recorded_by,recorded_at)
            VALUES('session:a','pane:a',?1,?1,'approved','role','now')",[receipt])?;
    }
    let reviews = frozen(&store.db, &SessionId("session:a".into()))?;
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].dispatch_id.0, "dispatch:confirmed");
    Ok(())
}
