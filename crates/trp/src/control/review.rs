use super::dispatch::capture;
use super::*;
use rusqlite::{OptionalExtension, TransactionBehavior};
use tokio::sync::MutexGuard;
use troupe_contract::board::{BoardBinding, BoardEventKind, BoardReferenceKind};

fn prompt_ready_secs() -> u64 {
    let seconds = 60;
    #[cfg(feature = "test-support")]
    let seconds = crate::test_timeout_secs("TROUPE_TEST_PROMPT_READY_SECS", seconds);
    seconds
}

#[test]
fn prompt_readiness_defaults_to_sixty_seconds() {
    assert_eq!(prompt_ready_secs(), 60);
}

pub(super) async fn manager_prompt(
    state: &Shared,
    short: &str,
    on: &str,
    entry: &crate::hc::Entry,
    guard: MutexGuard<'_, ()>,
) -> Result<Value, Fault> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Input {
        agent: String,
        text: String,
        review: Option<ReviewTarget>,
        item: Option<String>,
        after_dispatch: Option<DispatchId>,
        summary: Option<String>,
    }
    let session = SessionId(manager_session(state, short, on, &entry.token)?);
    let input: Input = decode(entry.data["input"].clone())?;
    let request_id = entry
        .request_id
        .as_deref()
        .context("missing dispatch request ID")?;
    let key = format!("prompt:{request_id}");
    let existing = existing_prompt_target(state, &session.0, &input.agent, &key)?;
    let dispatch = DispatchId(format!("dispatch:{request_id}"));
    if let Some((pane, _)) = &existing
        && let Some(status) = state
            .borrow()
            .store
            .db
            .query_row(
                "SELECT status FROM manager_dispatches WHERE pane=? AND request=?",
                params![pane.id.0, request_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
    {
        return if status == "sent" {
            Ok(json!(dispatch))
        } else {
            Err(Fault::invalid(
                "Previous dispatch delivery uncertain".into(),
            ))
        };
    }
    let item = capture::dispatch_item(
        &state.borrow().store.db,
        &session,
        input.item,
        input.after_dispatch.as_ref(),
    )?;
    let review_link =
        |db: &rusqlite::Connection, catalog: &crate::config::Catalog| -> Result<_, Fault> {
            if let (Some(target), Some(_)) = (&input.review, &item) {
                let owner: Session = store::get(db, "session", &session.0)?;
                let project = board_items::item_project(catalog, &owner.manager_id)?;
                if !project.config.hosting_url.is_empty() {
                    return board_links::review(&project.config, target)
                        .map(Some)
                        .map_err(|e| Fault::invalid(e.to_string()));
                }
            }
            Ok(None)
        };
    let planned_link = {
        let s = state.borrow();
        review_link(&s.store.db, &s.accepted)?
    };
    let (pane, on_demand) = match existing {
        Some((pane, on_demand)) => {
            if let Some(review) = &input.review {
                validate_review(review, pane.role.as_ref().map(|r| &r.role_id))?;
            }
            (pane, on_demand)
        }
        None => {
            let session: Session = store::get(&state.borrow().store.db, "session", &session.0)?;
            let wt = session
                .worktree_id
                .ok_or_else(|| Fault::invalid("Current Session has no Worktree yet".into()))?;
            if let Some(review) = &input.review {
                let s = state.borrow();
                let worktree = store::get(&s.store.db, "worktree", &wt.0)?;
                panes::ready(&s, &worktree)?;
                let role = panes::dormant_role(&s, &worktree, &input.agent)?;
                validate_review(review, Some(&role.id))?;
            }
            let pane = panes::add_role(
                state,
                &wt,
                panes::AddRole::ForPrompt(&input.agent),
                "",
                None,
                Some(&key),
            )
            .await?;
            (pane, true)
        }
    };
    let summary = input.summary.unwrap_or_else(|| input.text.clone());
    let mut peer = Peer::bounded(Duration::from_secs(30)).await?;
    let name = pane.name.clone();
    let ready = dispatch_ready(state, &mut peer, pane, on_demand, guard);
    let (pane, _guard) = if on_demand {
        let seconds = prompt_ready_secs();
        let result = tokio::time::timeout(Duration::from_secs(seconds), ready)
            .await
            .map_err(|_| {
                Fault::invalid(format!(
                    "Role {name} launched but was not ready within {seconds} seconds. Retry dispatch later using this instance name."
                ))
            })??;
        manager_session(state, short, on, &entry.token)?;
        result
    } else {
        ready.await?
    };
    let addr = &pane
        .terminal
        .as_ref()
        .context("Role has not started")?
        .hc_terminal_id;
    let location = role_location(state, &mut peer, &pane).await?;
    artifacts::sync_task_from_manager(state, &mut peer, &pane.session_id).await?;
    if location.plan.core != location.manager_core {
        artifacts::mirror_task_to_machine(
            state,
            &mut peer,
            location.route.as_deref(),
            &pane.session_id,
            &location.role_directory,
        )
        .await?;
    }
    let relative = match &input.review {
        Some(target) => format!("pr-{}/review.md", target.number),
        None => format!("panes/{}/result-{request_id}.md", pane.name),
    };
    let conclusion = location.role_directory.join(&relative);
    let mut fact = capture::manager_fact(
        &state.borrow().store.db,
        &pane,
        BoardEventKind::DispatchPending,
        &summary,
    )?;
    fact.item_id = item.clone();
    fact.dispatch_id = Some(dispatch.clone());
    fact.previous_dispatch_id = input.after_dispatch.clone();
    fact.binding = Some(BoardBinding::Exact);
    fact.packet = Some(dispatch.0.clone());
    fact.inputs.push(capture::reference(
        BoardReferenceKind::TextSummary,
        "Assignment",
        "Manager",
        &input.text,
    ));
    let (message, review) = match &input.review {
        Some(target) => {
            let (instructions, sha) = prepare_review(
                state,
                &mut peer,
                location.route.as_deref(),
                &location.plan,
                &pane,
                request_id,
                target,
            )
            .await?;
            let pull = format!(
                "{repo}#{number}",
                repo = target.repository,
                number = target.number
            );
            fact.inputs.push(capture::reference(
                BoardReferenceKind::Pr,
                "Pull request",
                "GitHub",
                &pull,
            ));
            fact.inputs.push(capture::reference(
                BoardReferenceKind::CommitSha,
                "Review head",
                &pull,
                &sha,
            ));
            (
                format!("{instructions} {}", input.text),
                Some(
                    json!({"repository":target.repository,"number":target.number,"sha":sha})
                        .to_string(),
                ),
            )
        }
        None if pane
            .role
            .as_ref()
            .is_some_and(|r| r.role_id.0 == "role:reviewer")
            && !location.plan.plain_directory =>
        {
            let checkouts = task_checkouts::local_review(
                state,
                &mut peer,
                &pane,
                &pane.machine_id,
                &location.plan,
                location.route.as_deref(),
            )
            .await?;
            (format!("{checkouts}{}", input.text), None)
        }
        None => (input.text, None),
    };
    exec(
        &mut peer,
        location.route.as_deref(),
        json!(["mkdir", "-p", "--", conclusion.parent()]),
    )
    .await?;
    let message = format!(
        "{message} Dispatch {}. Use {} as the result file. When done, run trp report <result> --dispatch {} --file <result-file>.",
        dispatch.0,
        conclusion.display(),
        dispatch.0
    );
    super::refuse_pane_while_archiving(state, &pane)?;
    {
        let mut s = state.borrow_mut();
        let State {
            store, accepted, ..
        } = &mut *s;
        let tx = store
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let link = review_link(&tx, accepted)?;
        if link.as_ref().map(|l| &l.url) != planned_link.as_ref().map(|l| &l.url) {
            return Err(Fault::invalid(
                "Project hosting address changed. Request review again.".into(),
            ));
        }
        tx.execute(
            "INSERT INTO manager_dispatches(pane,request,status,conclusion,text,review,board_item_id,previous_dispatch_id) VALUES(?,?,'sending',?,?,?,?,?)",
            params![pane.id.0, request_id, relative, message, review, item, input.after_dispatch.map(|d| d.0)],
        )
        .map_err(anyhow::Error::from)?;
        launch::clear_standby_boot(&tx, &pane.id.0)?;
        crate::board::append(
            &tx,
            &pane.session_id,
            &format!("prompt:{}:{request_id}:pending", pane.id.0),
            |_| Ok(fact),
        )?;
        tx.commit()?;
        publish(&s)?;
    }
    let sent = peer
        .call("terminal.send", json!({"terminal":addr,"text":message}))
        .await;
    let mut s = state.borrow_mut();
    let State {
        store, accepted, ..
    } = &mut *s;
    let tx = store
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let link = planned_link.filter(|l| {
        review_link(&tx, accepted)
            .ok()
            .flatten()
            .is_some_and(|fresh| l.url == fresh.url)
    });
    capture::dispatch_receipt(&tx, &pane, request_id, sent.is_ok(), link)?;
    if let Err(error) = sent {
        tx.commit()?;
        publish(&s)?;
        return Err(error.context("Dispatch delivery uncertain").into());
    }
    tx.execute("DELETE FROM pane_turn_reports WHERE pane=?", [&pane.id.0])
        .map_err(anyhow::Error::from)?;
    let result = json!(dispatch);
    let mut current: Pane = store::get(&tx, "pane", &pane.id.0)?;
    current.dispatch = Some(Dispatch {
        id: dispatch,
        state: DispatchState::Assigned,
    });
    store::put(&tx, "pane", &pane.id.0, &current)?;
    tx.commit()?;
    publish(&s)?;
    Ok(result)
}

fn existing_prompt_target(
    state: &Shared,
    session: &str,
    agent: &str,
    key: &str,
) -> Result<Option<(Pane, bool)>, Fault> {
    if let Some(pane) = panes::requested_pane(&state.borrow().store.db, key)? {
        if pane.session_id.0 != session {
            return Err(Fault::invalid(
                "Request ID belongs to another Session".into(),
            ));
        }
        return Ok(Some((pane, true)));
    }
    Ok(named_pane(state, session, agent)?.map(|pane| (pane, false)))
}

async fn dispatch_ready<'a>(
    state: &Shared,
    peer: &mut Peer,
    mut pane: Pane,
    on_demand: bool,
    mut guard: MutexGuard<'a, ()>,
) -> Result<(Pane, MutexGuard<'a, ()>), Fault> {
    let lock = MutexGuard::mutex(&guard);
    loop {
        super::refuse_pane_while_archiving(state, &pane)?;
        if on_demand {
            check_startup(&pane)?;
        }
        let Some(reason) = pending_dispatch(state, peer, &pane).await? else {
            return Ok((pane, guard));
        };
        if !on_demand {
            return Err(Fault::invalid(reason.into()));
        }
        drop(guard);
        tokio::time::sleep(Duration::from_millis(250)).await;
        guard = lock.lock().await;
        pane = store::get(&state.borrow().store.db, "pane", &pane.id.0)?;
    }
}

fn check_startup(pane: &Pane) -> Result<(), Fault> {
    match &pane.state {
        PaneState::Closed => Err(Fault::invalid(format!(
            "Role {} closed. Dispatch stopped.",
            pane.name
        ))),
        PaneState::Known {
            activity: Activity::Blocked { message, .. },
        } => Err(Fault::invalid(format!(
            "Role {} launch blocked: {message}. Resolve before dispatch.",
            pane.name
        ))),
        _ => Ok(()),
    }
}

async fn pending_dispatch(
    state: &Shared,
    peer: &mut Peer,
    pane: &Pane,
) -> Result<Option<&'static str>, Fault> {
    let Some(terminal) = &pane.terminal else {
        return Ok(Some("Role has not started"));
    };
    let status = peer
        .call("terminal.get", json!({"terminal":terminal.hc_terminal_id}))
        .await?;
    if !crate::hc::terminal_ready(&status) {
        return Ok(Some("Role not ready"));
    }
    let accepts = launch::Delivery::accepts_dispatch_for(&state.borrow().store.db, &pane.id.0)?;
    Ok((!accepts).then_some("Role still receiving first message"))
}

fn validate_review(target: &ReviewTarget, role: Option<&RoleId>) -> Result<(), Fault> {
    let repo = &target.repository;
    if target.number == 0
        || repo.split('/').count() != 2
        || !repo.split('/').all(|s| {
            !s.is_empty()
                && !s.starts_with(['-', '.'])
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
    {
        return Err(Fault::invalid("Invalid repository or PR number".into()));
    }
    if role.is_none_or(|id| id.0 != "role:reviewer") {
        return Err(Fault::invalid("Review target must be a Reviewer".into()));
    }
    Ok(())
}

async fn prepare_review(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    plan: &crate::prepare::Plan,
    pane: &Pane,
    request_id: &str,
    target: &ReviewTarget,
) -> Result<(String, String), Fault> {
    let repo = &target.repository;
    let gh = |args: Value| json!({"on":on,"cwd":plan.repository,"argv":args});
    let project = exec_output(
        peer.call(
            "machine.exec",
            gh(json!([
                "gh",
                "repo",
                "view",
                "--json",
                "nameWithOwner",
                "--jq",
                ".nameWithOwner"
            ])),
        )
        .await?,
    )?;
    if !project.trim().eq_ignore_ascii_case(repo) {
        return Err(Fault::invalid(
            "Review repository does not match Project".into(),
        ));
    }
    let metadata=exec_output(peer.call("machine.exec",gh(json!(["gh","api",format!("repos/{repo}/pulls/{}",target.number),"--jq","{base:{repo:{full_name:.base.repo.full_name}},head:{repo:{full_name:.head.repo.full_name},sha:.head.sha}}"]))).await?)?;
    let pr: Value = serde_json::from_str(&metadata).map_err(anyhow::Error::from)?;
    let sha = pr["head"]["sha"]
        .as_str()
        .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("Invalid PR head")?;
    if !pr["base"]["repo"]["full_name"]
        .as_str()
        .is_some_and(|name| name.eq_ignore_ascii_case(repo))
    {
        return Err(Fault::invalid("PR target repository mismatch".into()));
    }
    let instructions = if pr["head"]["repo"]["full_name"]
        .as_str()
        .is_some_and(|name| name.eq_ignore_ascii_case(repo))
    {
        let path = plan.root.join(format!(
            "{}-{}-pr{}-{}",
            pane.name, plan.number, target.number, request_id
        ));
        exec(
            peer,
            on,
            json!([
                "git",
                "-C",
                plan.repository,
                "fetch",
                "--no-tags",
                "origin",
                format!("refs/pull/{}/head", target.number)
            ]),
        )
        .await?;
        exec(
            peer,
            on,
            json!([
                "git",
                "-C",
                plan.repository,
                "worktree",
                "add",
                "--detach",
                "--",
                path,
                sha
            ]),
        )
        .await?;
        let worktree: Worktree =
            store::get(&state.borrow().store.db, "worktree", &pane.worktree_id.0)?;
        {
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            if pane.machine_id == worktree.primary_machine_id {
                tx.execute(
                    "INSERT INTO worktree_resources VALUES(?,'gitWorktree',?)",
                    params![pane.worktree_id.0, path.to_str()],
                )?;
            } else {
                tx.execute(
                    "INSERT INTO worktree_resources VALUES(?,'remoteGitWorktree',?)",
                    params![
                        pane.worktree_id.0,
                        json!({
                            "machine": pane.machine_id,
                            "core": plan.core,
                            "repository": plan.repository,
                            "path": path,
                        })
                        .to_string()
                    ],
                )?;
            }
            tx.execute(
                "INSERT INTO worktree_resources VALUES(?,'reviewWorktree',?)",
                params![
                    pane.worktree_id.0,
                    json!({"pane":pane.id,"path":path,"repository":repo,"sha":sha}).to_string()
                ],
            )?;
            tx.execute(
            "INSERT OR IGNORE INTO pane_machine_checkouts(worktree,pane,machine,repository,directory) VALUES(?,?,?,?,?)",
            params![pane.worktree_id.0, pane.id.0, pane.machine_id.0, plan.repository.to_str(), path.to_str()],
        )?;
            tx.commit()?;
        }
        let wt: Worktree = store::get(&state.borrow().store.db, "worktree", &pane.worktree_id.0)?;
        let team = profile_order::role_team(&state.borrow().store.db, &wt, pane)?;
        if team.cli_profiles.iter().any(|p| {
            Some(&p.id) == pane.current_profile_id.as_ref() && matches!(p.config.cli, Cli::Claude)
        }) {
            launch::add_trust(
                state,
                peer,
                on,
                &plan.core,
                &pane.worktree_id.0,
                &path,
                StartupCheck::default(),
            )
            .await?;
        }
        format!("Review directory {}, PR head {sha}.", path.display())
    } else {
        format!(
            "External fork. Review with gh pr diff {} --repo {repo} and the GitHub API.",
            target.number
        )
    };
    Ok((instructions, sha.to_owned()))
}

pub(super) fn role(state: &Shared, session: &str, agent: &str) -> Result<Pane, Fault> {
    named_pane(state, session, agent)?
        .ok_or_else(|| Fault::invalid("Role missing from current Manager's Session".into()))
}

fn named_pane(state: &Shared, session: &str, agent: &str) -> Result<Option<Pane>> {
    Ok(store::list::<Pane>(&state.borrow().store.db, "pane")?
        .into_iter()
        .find(|p| {
            p.session_id.0 == session
                && p.role.is_some()
                && !matches!(p.state, PaneState::Closed)
                && p.name == agent
        }))
}

pub(super) struct RoleLocation {
    pub(super) plan: crate::prepare::Plan,
    pub(super) route: Option<String>,
    pub(super) role_directory: std::path::PathBuf,
    pub(super) manager_core: String,
    pub(super) manager_directory: String,
}

pub(super) async fn role_location(
    state: &Shared,
    peer: &mut Peer,
    pane: &Pane,
) -> Result<RoleLocation> {
    let (raw_plan, manager_core, manager_directory, project_id): (String, String, String, String) = state.borrow().store.db.query_row(
        "SELECT p.plan,l.machine,l.directory,l.project FROM preparations p JOIN session_locations l ON l.id=p.session WHERE p.id=?",
        [&pane.worktree_id.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    let project = state
        .borrow()
        .accepted
        .project(&project_id)
        .map_err(|f| anyhow::anyhow!(f.message))?;
    let plan = launch::plan_for_machine(
        &state.borrow(),
        &pane.machine_id,
        &project.config.repositories,
        &pane.worktree_id,
        serde_json::from_str(&raw_plan)?,
    )?;
    let route = route(peer, &plan.core).await?;
    let role_directory = launch::session_directory(
        peer,
        route.as_deref(),
        &plan,
        &manager_core,
        &manager_directory,
    )
    .await?;
    Ok(RoleLocation {
        plan,
        route,
        role_directory,
        manager_core,
        manager_directory,
    })
}
