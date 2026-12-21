use super::{Shared, State, cache, project_board, project_collect, save_widgets};
use crate::project_collect::hosting::{
    CADENCE, CI, CachedPr, FIRST_PASS, HostingRequest, HostingResult, ISSUES, ReviewRules,
};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;
use std::rc::Rc;
use troupe_contract::{domain::Project, ids::ProjectId, project_board::WidgetPayload};

#[derive(PartialEq, Serialize)]
pub(super) struct Source {
    machine: Option<String>,
    host: String,
    path: String,
    include_issues: bool,
    rules: ReviewRules,
}

impl Source {
    pub(super) fn new(
        db: &Connection,
        project: &Project,
        rules: ReviewRules,
    ) -> Result<Option<Self>> {
        let Some((host, path)) = crate::delivery_probe::remote(&project.config.hosting_url) else {
            return Ok(None);
        };
        Ok(Some(Self {
            machine: crate::db::machine_core(db, &project.config.primary_machine_id)?,
            host,
            path,
            rules,
            include_issues: project_board::include_issues(project),
        }))
    }

    pub(super) fn key(&self) -> String {
        troupe_contract::openrpc::canonical_json_hash(&json!(self))
    }

    fn rules_key(&self) -> String {
        troupe_contract::openrpc::canonical_json_hash(&json!(self.rules))
    }

    fn hosting_key(&self) -> String {
        format!("{}/{}", self.host, self.path)
    }

    fn widgets(&self) -> &[&str] {
        if self.include_issues {
            &[CI, FIRST_PASS, CADENCE, ISSUES]
        } else {
            &[CI, FIRST_PASS, CADENCE]
        }
    }

    fn cached_prs(&self, db: &Connection, project: &ProjectId) -> Result<Vec<CachedPr>> {
        let mut stmt = db.prepare(
            "SELECT json_extract(metadata,'$.pr') FROM project_pr_cache
             WHERE project_id=?1 AND hosting_key=?2 AND json_extract(metadata,'$.rules')=?3
             ORDER BY json_extract(metadata,'$.pr.mergedAt') DESC, pr_number DESC LIMIT 20",
        )?;
        let mut rows = stmt.query(params![project.0, self.hosting_key(), self.rules_key()])?;
        let mut prs = Vec::new();
        while let Some(row) = rows.next()? {
            prs.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
        }
        Ok(prs)
    }

    async fn collect(&self, cached: Vec<CachedPr>) -> HostingResult {
        if let Some(machine) = &self.machine {
            let request = HostingRequest {
                host: self.host.clone(),
                path: self.path.clone(),
                rules: self.rules.clone(),
                include_issues: self.include_issues,
                cached,
            };
            if let Ok(result) = project_collect::hosting(machine, &request).await {
                return result;
            }
        }
        HostingResult {
            fresh: Vec::new(),
            retry_widgets: self.widgets().iter().map(|&id| id.to_owned()).collect(),
            widgets: self
                .widgets()
                .iter()
                .map(|&id| {
                    (
                        id.to_owned(),
                        WidgetPayload {
                            note: Some(
                                "Could not collect hosting metrics on the primary Machine.".into(),
                            ),
                            ..Default::default()
                        },
                    )
                })
                .collect(),
        }
    }
}

fn current(state: &State, project: &ProjectId) -> Result<Option<Source>> {
    let Ok(config) = state.accepted.require_open_project(&project.0) else {
        return Ok(None);
    };
    if config.config.hosting_url.trim().is_empty() {
        return Ok(None);
    }
    let rules = project_board::review_rules(&state.accepted, project)?;
    Source::new(&state.store.db, &config, rules)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::control) enum Refresh {
    Read,
    Open,
    Manual,
}

pub(in crate::control) fn schedule(state: &Shared, project: ProjectId, reason: Refresh) {
    let mut control = state.borrow_mut();
    let jobs = &mut control.project_metrics.hosting_jobs;
    if let Some((pending, _)) = jobs.get_mut(&project.0) {
        if pending.is_some() || reason == Refresh::Manual {
            *pending = (*pending).max(Some(reason));
        }
        return;
    }
    let id = project.0.clone();
    let state = Rc::clone(state);
    let task = tokio::task::spawn_local(async move {
        loop {
            let next = state
                .borrow_mut()
                .project_metrics
                .hosting_jobs
                .get_mut(&project.0)
                .and_then(|(next, _)| next.take());
            let Some(reason) = next else {
                state
                    .borrow_mut()
                    .project_metrics
                    .hosting_jobs
                    .remove(&project.0);
                return;
            };
            if let Err(error) = refresh(&state, &project, reason).await {
                eprintln!("Project hosting metric refresh for {}: {error}", project.0);
            }
        }
    });
    jobs.insert(id, (Some(reason), task.abort_handle()));
}

async fn refresh(state: &Shared, project: &ProjectId, reason: Refresh) -> Result<()> {
    loop {
        let (source, key, cached) = {
            let s = state.borrow();
            let Some(source) = current(&s, project)? else {
                return Ok(());
            };
            let key = source.key();
            if reason != Refresh::Manual {
                let cached = cache(&s.store.db, project, &key, source.widgets())?;
                if (cached.retry && reason == Refresh::Read) || (!cached.retry && cached.age < 900)
                {
                    return Ok(());
                }
            }
            let cached = source.cached_prs(&s.store.db, project)?;
            (source, key, cached)
        };
        let result = source.collect(cached).await;
        let mut s = state.borrow_mut();
        if current(&s, project)?.as_ref() != Some(&source) {
            continue;
        }
        let tx = s.store.db.transaction()?;
        let hosting_key = source.hosting_key();
        let rules = source.rules_key();
        for pr in result.fresh {
            let metadata = json!({"rules":rules, "pr":pr});
            anyhow::ensure!(
                !crate::board::contains_sensitive_value(&metadata),
                "Collector returned sensitive PR data"
            );
            tx.execute(
                "INSERT INTO project_pr_cache(project_id,hosting_key,pr_number,metadata) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(project_id,hosting_key,pr_number) DO UPDATE SET metadata=excluded.metadata",
                params![project.0, hosting_key, pr.number, metadata.to_string()],
            )?;
        }
        let expected = source.widgets();
        anyhow::ensure!(
            result.widgets.len() == expected.len()
                && expected.iter().all(|id| result.widgets.contains_key(*id)),
            "Incomplete built-in collection"
        );
        save_widgets(
            &tx,
            project,
            &key,
            None,
            result.widgets,
            &result.retry_widgets,
        )?;
        tx.commit()?;
        s.changes.send_replace(s.store.latest()?);
        return Ok(());
    }
}
