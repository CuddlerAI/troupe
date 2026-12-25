pub(super) mod hosting;

use super::{State, custom_metrics, project_board, project_collect};
use crate::project_collect::{
    CHURN, CORE_GIT_BUILTINS, Collection, DEBT_OVERVIEW, DEBT_TREND, HEATMAP, LOCALITY,
    OPTIONAL_TROUPE_BUILTINS, PROTOCOL_TRACE, build_debt_trend_payload,
    hosting::{CADENCE, CI, FIRST_PASS, ISSUES, ReviewRules},
    is_git_builtin, is_optional_troupe_builtin, merge_debt_history,
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    rc::Rc,
};
use tokio::task::AbortHandle;
use troupe_contract::{
    domain::Project,
    events::Event,
    ids::ProjectId,
    project_board::{HealthStatus, WidgetPayload},
};

type Shared = Rc<RefCell<State>>;
const TTL: i64 = 300;
const INSPECTION: i64 = 1800;

#[derive(Default)]
pub(super) struct Scheduler {
    viewers: HashMap<u64, String>,
    collecting: HashMap<String, AbortHandle>,
    pending: HashMap<String, Refresh>,
    hosting_jobs: HashMap<String, (Option<hosting::Refresh>, AbortHandle)>,
}

impl Scheduler {
    pub(super) fn stop(&mut self, project: &str) {
        self.viewers.retain(|_, id| id != project);
        self.pending.remove(project);
        if let Some(job) = self.collecting.remove(project) {
            job.abort();
        }
        if let Some((_, job)) = self.hosting_jobs.remove(project) {
            job.abort();
        }
    }

    fn active(&self, project: &str) -> bool {
        self.viewers.values().any(|id| id == project)
    }

    pub(super) fn close(&mut self, client: u64, project: &ProjectId) {
        if self.viewers.get(&client) == Some(&project.0) {
            self.viewers.remove(&client);
        }
    }

    pub(super) fn disconnect(&mut self, client: u64) {
        self.viewers.remove(&client);
    }
}

#[derive(PartialEq)]
struct Target {
    machine: String,
    repository: String,
    branch: String,
}

impl Target {
    fn key(&self) -> Result<String> {
        Ok(serde_json::to_string(&(
            &self.machine,
            &self.repository,
            &self.branch,
        ))?)
    }

    async fn collect(&self, head_only: bool) -> Result<Collection> {
        project_collect::run(&self.machine, &self.repository, &self.branch, head_only).await
    }
}

fn target(db: &Connection, project: &Project) -> Result<Option<Target>> {
    if !project_board::is_git(project) {
        return Ok(None);
    }
    let Some(repository) = crate::config::primary_repository(&project.config) else {
        return Ok(None);
    };
    Ok(
        crate::db::machine_core(db, &repository.machine_id)?.map(|machine| Target {
            machine,
            repository: repository.path.clone(),
            branch: project.config.integration_branch.clone(),
        }),
    )
}

fn current_target(state: &State, id: &ProjectId) -> Result<Option<Target>> {
    let Ok(project) = state.accepted.require_open_project(&id.0) else {
        return Ok(None);
    };
    target(&state.store.db, &project)
}

pub(super) fn snapshots(
    db: &Connection,
    project: &Project,
    generations: &BTreeMap<String, u64>,
    rules: ReviewRules,
) -> Result<BTreeMap<String, WidgetPayload>> {
    let key = target(db, project)?
        .map(|source| source.key())
        .transpose()?;
    let hosting_key = hosting::Source::new(db, project, rules)?.map(|s| s.key());
    let mut query = db.prepare(
        "WITH widgets AS (SELECT DISTINCT widget_id FROM project_widget_snapshots WHERE project_id=?1)
         SELECT widget_id,payload FROM project_widget_snapshots WHERE id IN (
           SELECT (SELECT id FROM project_widget_snapshots WHERE project_id=?1 AND widget_id=widgets.widget_id
                   AND widget_generation=coalesce(g.value,0)
                   AND CASE WHEN widget_id IN (?2,?3,?4,?5,?6,?7) THEN source_key=?8
                       WHEN widget_id IN (?10,?11,?12,?13) THEN source_key=?14 ELSE 1 END
                   AND payload IS NOT NULL
                   ORDER BY collected_at DESC,id DESC LIMIT 1) FROM widgets LEFT JOIN json_each(?9) g ON g.key=widgets.widget_id)",
    )?;
    let mut rows = query.query(params![
        project.id.0,
        HEATMAP,
        LOCALITY,
        CHURN,
        DEBT_OVERVIEW,
        DEBT_TREND,
        PROTOCOL_TRACE,
        key,
        serde_json::to_string(generations)?,
        CI,
        FIRST_PASS,
        CADENCE,
        ISSUES,
        hosting_key
    ])?;
    let mut snapshots = BTreeMap::new();
    while let Some(row) = rows.next()? {
        snapshots.insert(
            row.get(0)?,
            serde_json::from_str(&row.get::<_, String>(1)?)?,
        );
    }
    Ok(snapshots)
}

struct Cache {
    age: i64,
    retry: bool,
    sha: Option<String>,
}

fn cache(db: &Connection, project: &ProjectId, key: &str, widgets: &[&str]) -> Result<Cache> {
    let (count, age, sha, retry) = db.query_row(
        "WITH builtins(widget) AS (SELECT value FROM json_each(?2))
         SELECT count(*),unixepoch()-min(collected_at),min(commit_sha), coalesce(max(diagnosis IS NOT NULL),0)
         FROM builtins JOIN project_widget_snapshots ON id=(
           SELECT id FROM project_widget_snapshots WHERE project_id=?1 AND widget_id=widget AND source_key=?3
           ORDER BY collected_at DESC,id DESC LIMIT 1)",
        params![project.0, serde_json::to_string(widgets)?, key],
        |r| {
            Ok((
                r.get::<_, usize>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get(2)?,
                r.get(3)?,
            ))
        },
    )?;
    Ok(Cache {
        retry,
        age: if count == widgets.len() {
            age.unwrap_or(0)
        } else {
            i64::MAX
        },
        sha,
    })
}

pub(super) fn open(state: &Shared, client: u64, project: ProjectId) -> Result<(), super::Fault> {
    state.borrow().accepted.require_open_project(&project.0)?;
    let previous = state
        .borrow_mut()
        .project_metrics
        .viewers
        .insert(client, project.0.clone());
    let reason = if previous.as_ref() == Some(&project.0) {
        hosting::Refresh::Read
    } else {
        hosting::Refresh::Open
    };
    hosting::schedule(state, project.clone(), reason);
    schedule(state, project, Refresh::Open);
    Ok(())
}

pub(super) fn maintain(state: &Shared) {
    let active: HashSet<_> = state
        .borrow()
        .project_metrics
        .viewers
        .values()
        .cloned()
        .collect();
    for id in active {
        if !state.borrow().accepted.is_project_open(&id) {
            continue;
        }
        let project = ProjectId(id);
        hosting::schedule(state, project.clone(), hosting::Refresh::Open);
        schedule(state, project, Refresh::Inspect);
    }
}

pub(super) fn config_changed(state: &Shared, project: &str) {
    if state.borrow().project_metrics.active(project)
        && state.borrow().accepted.is_project_open(project)
    {
        let project = ProjectId(project.to_owned());
        hosting::schedule(state, project.clone(), hosting::Refresh::Open);
        schedule(state, project, Refresh::Open);
    }
}

pub(super) fn branches_changed(
    state: &Shared,
    project: &ProjectId,
    machine: &str,
    repository: &str,
    created: Option<&str>,
) {
    let relevant = {
        let control = state.borrow();
        control.project_metrics.active(&project.0)
            && matches!(current_target(&control, project), Ok(Some(target))
                if target.machine == machine && target.repository == repository
                    && created.is_none_or(|name| name == target.branch))
    };
    if relevant {
        schedule(state, project.clone(), Refresh::Manual);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Refresh {
    Inspect,
    Open,
    Manual,
}

pub(super) fn manual(state: &Shared, project: ProjectId) {
    hosting::schedule(state, project.clone(), hosting::Refresh::Manual);
    schedule(state, project, Refresh::Manual);
}

fn schedule(state: &Shared, project: ProjectId, mut trigger: Refresh) {
    let mut control = state.borrow_mut();
    let scheduler = &mut control.project_metrics;
    if scheduler.collecting.contains_key(&project.0) {
        if trigger != Refresh::Inspect {
            let next = scheduler.pending.entry(project.0).or_insert(trigger);
            *next = (*next).max(trigger);
        }
        return;
    }
    let id = project.0.clone();
    let state = Rc::clone(state);
    let task = tokio::task::spawn_local(async move {
        loop {
            if let Err(error) = refresh(&state, &project, trigger).await {
                eprintln!("Project metric refresh for {}: {error}", project.0);
            }
            let scheduler = &mut state.borrow_mut().project_metrics;
            match scheduler.pending.remove(&project.0) {
                Some(next) if next == Refresh::Manual || scheduler.active(&project.0) => {
                    trigger = next
                }
                _ => {
                    scheduler.collecting.remove(&project.0);
                    return;
                }
            }
        }
    });
    scheduler.collecting.insert(id, task.abort_handle());
}

async fn refresh(state: &Shared, project: &ProjectId, trigger: Refresh) -> Result<()> {
    let automatic = match trigger {
        Refresh::Inspect => Some(custom_metrics::Trigger::Maintenance),
        Refresh::Open => Some(custom_metrics::Trigger::Open),
        Refresh::Manual => None,
    };
    if let Some(automatic) = automatic
        && let Err(error) = custom_metrics::automatic(state, project, automatic)
    {
        eprintln!("Automatic Widget refresh: {}", error.message);
    }
    super::sessions::ensure_board_directory(state, project).await?;
    let Some(source) = current_target(&state.borrow(), project)? else {
        return Ok(());
    };
    let key = source.key()?;
    let cached = cache(&state.borrow().store.db, project, &key, &CORE_GIT_BUILTINS)?;
    let fresh = if trigger == Refresh::Inspect && cached.age < INSPECTION {
        source.collect(true).await?.commit_sha == cached.sha
    } else {
        trigger == Refresh::Open && cached.age < TTL
    };
    if fresh {
        let mut state = state.borrow_mut();
        if current_target(&state, project)?.as_ref() == Some(&source) {
            let detected = cached_detected(&state.store.db, project, &key, cached.sha.as_deref())?;
            project_board::reconcile_detected(&mut state, project, &detected)
                .map_err(|fault| anyhow::anyhow!(fault.message))?;
        }
        return Ok(());
    }
    let collection = source.collect(false).await?;
    if current_target(&state.borrow(), project)?.as_ref() == Some(&source) {
        let changed = cached.sha.is_some() && cached.sha != collection.commit_sha;
        publish(&mut state.borrow_mut(), project, &key, collection)?;
        if changed
            && trigger != Refresh::Manual
            && let Err(error) =
                custom_metrics::automatic(state, project, custom_metrics::Trigger::HeadChanged)
        {
            eprintln!(
                "Widget refresh on integration branch update: {}",
                error.message
            );
        }
    }
    Ok(())
}

fn cached_detected(
    db: &Connection,
    project: &ProjectId,
    key: &str,
    sha: Option<&str>,
) -> Result<BTreeSet<String>> {
    let Some(sha) = sha else {
        return Ok(BTreeSet::new());
    };
    let mut query = db.prepare(
        "SELECT DISTINCT widget_id FROM project_widget_snapshots
         WHERE project_id=?1 AND source_key=?2 AND commit_sha=?3
           AND widget_id IN (?4,?5,?6) AND payload IS NOT NULL",
    )?;
    let rows = query.query_map(
        params![
            project.0,
            key,
            sha,
            OPTIONAL_TROUPE_BUILTINS[0],
            OPTIONAL_TROUPE_BUILTINS[1],
            OPTIONAL_TROUPE_BUILTINS[2]
        ],
        |row| row.get::<_, String>(0),
    )?;
    rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
}

fn prior_debt_snapshots(
    db: &Connection,
    project: &ProjectId,
    key: &str,
) -> Result<Vec<(String, WidgetPayload)>> {
    let mut query = db.prepare(
        "SELECT commit_sha,payload FROM project_widget_snapshots
         WHERE project_id=?1 AND widget_id=?2 AND source_key=?3
           AND commit_sha IS NOT NULL AND payload IS NOT NULL
         ORDER BY id ASC",
    )?;
    let mut rows = query.query(params![project.0, DEBT_TREND, key])?;
    let mut history = Vec::new();
    while let Some(row) = rows.next()? {
        let sha: String = row.get(0)?;
        let raw: String = row.get(1)?;
        if let Ok(payload) = serde_json::from_str::<WidgetPayload>(&raw) {
            history.push((sha, payload));
        }
    }
    Ok(history)
}

fn publish(
    state: &mut State,
    project: &ProjectId,
    key: &str,
    mut collection: Collection,
) -> Result<()> {
    ensure!(
        CORE_GIT_BUILTINS
            .iter()
            .all(|widget| collection.widgets.contains_key(*widget))
            && collection
                .widgets
                .keys()
                .all(|widget| is_git_builtin(widget)),
        "Incomplete built-in collection"
    );
    if collection.widgets.contains_key(DEBT_TREND) && !collection.debt_history.is_empty() {
        let prior = prior_debt_snapshots(&state.store.db, project, key)?;
        let merged = merge_debt_history(
            collection.debt_history,
            &collection.first_parent_shas,
            collection.debt_history_complete,
            prior,
        );
        let overview_status = collection
            .widgets
            .get(DEBT_OVERVIEW)
            .map_or(HealthStatus::Neutral, |payload| payload.status);
        collection.widgets.insert(
            DEBT_TREND.to_owned(),
            build_debt_trend_payload(&merged, overview_status),
        );
    }
    let detected: BTreeSet<String> = collection
        .widgets
        .keys()
        .filter(|widget| is_optional_troupe_builtin(widget))
        .cloned()
        .collect();
    let tx = state.store.db.transaction()?;
    save_widgets(
        &tx,
        project,
        key,
        collection.commit_sha.as_deref(),
        collection.widgets,
        &[],
    )?;
    tx.commit()?;
    project_board::reconcile_detected(state, project, &detected)
        .map_err(|fault| anyhow::anyhow!(fault.message))?;
    state.changes.send_replace(state.store.latest()?);
    Ok(())
}

fn save_widgets(
    tx: &rusqlite::Transaction,
    project: &ProjectId,
    key: &str,
    commit_sha: Option<&str>,
    widgets: BTreeMap<String, WidgetPayload>,
    retry_widgets: &[String],
) -> Result<()> {
    for (widget, data) in widgets {
        let value = serde_json::to_value(&data)?;
        ensure!(
            !crate::board::contains_sensitive_value(&value),
            "Collector returned sensitive data"
        );
        let diagnosis = retry_widgets
            .contains(&widget)
            .then(|| data.note.as_deref().unwrap_or("Hosting query failed."));
        let last_good_id = if let Some(reason) = diagnosis {
            let previous = tx.query_row(
                "SELECT diagnosis, CASE WHEN diagnosis IS NULL THEN id ELSE last_good_id END
                 FROM project_widget_snapshots WHERE project_id=?1 AND widget_id=?2 AND source_key=?3
                 ORDER BY collected_at DESC,id DESC LIMIT 1",
                params![project.0, widget, key],
                |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<i64>>(1)?)),
            ).optional()?;
            match previous {
                Some((Some(previous_reason), _)) if previous_reason == reason => continue,
                Some((_, good_id)) => good_id,
                None => None,
            }
        } else {
            None
        };
        tx.execute(
            "INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,commit_sha,payload,health_status,note,source_key,diagnosis,last_good_id)
             VALUES(?1,?2,unixepoch(),?3,?4,?5,?6,?7,?8,?9)",
            params![
                project.0, widget, commit_sha, last_good_id.is_none().then(|| value.to_string()),
                data.status.as_str(), data.note, key, diagnosis, last_good_id,
            ],
        )?;
        if last_good_id.is_some() {
            continue;
        }
        crate::runtime_store::event(
            tx,
            &Event::ProjectWidgetSnapshotChanged {
                project_id: project.clone(),
                widget_id: widget,
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::Kind,
        control::{sessions, test_state},
    };
    use serde_json::json;

    #[tokio::test]
    async fn closing_or_deleting_cancels_only_the_target_projects_subscriptions_and_jobs() {
        let local = tokio::task::LocalSet::new();
        let _local = local.enter();
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path()).unwrap();
        state.borrow_mut().read_config().unwrap();
        let create = |name| {
            let project = state
                .borrow_mut()
                .accepted
                .run(
                    Kind::Project,
                    "create",
                    &json!({
                        "name":name, "primaryMachineId":"machine:local",
                        "repositories":[{"machineId":"machine:local","path":dir.path()}]
                    }),
                )
                .unwrap();
            ProjectId(project["id"].as_str().unwrap().to_owned())
        };
        let first = create("First");
        let second = create("Second");
        state.borrow_mut().read_config().unwrap();
        open(&state, 1, first.clone()).unwrap();
        open(&state, 2, first.clone()).unwrap();
        open(&state, 3, second.clone()).unwrap();
        manual(&state, first.clone());
        assert!(
            state
                .borrow()
                .project_metrics
                .pending
                .contains_key(&first.0)
        );
        sessions::request(&state, "project.close", json!({"id":first}))
            .await
            .unwrap();
        assert!(open(&state, 4, first.clone()).is_err());
        maintain(&state);
        config_changed(&state, &first.0);
        {
            let s = state.borrow();
            let jobs = &s.project_metrics;
            assert_eq!(jobs.viewers, HashMap::from([(3, second.0.clone())]));
            assert!(!jobs.pending.contains_key(&first.0));
            assert!(!jobs.collecting.contains_key(&first.0));
            assert!(!jobs.hosting_jobs.contains_key(&first.0));
            assert!(jobs.collecting.contains_key(&second.0));
            assert!(jobs.hosting_jobs.contains_key(&second.0));
        }
        sessions::request(&state, "project.delete", json!({"id":second}))
            .await
            .unwrap();
        let jobs = &state.borrow().project_metrics;
        assert!(jobs.viewers.is_empty() && jobs.pending.is_empty());
        assert!(jobs.collecting.is_empty() && jobs.hosting_jobs.is_empty());
    }
}
