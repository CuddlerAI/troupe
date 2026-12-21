use super::{Fault, State, project_board, project_collect};
use rusqlite::{Connection, params};
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
};
use troupe_contract::{
    events::Event,
    ids::ProjectId,
    project_board::{CollectorDiagnostic, CustomWidget, WorkingMode},
};

type Shared = Rc<RefCell<State>>;
type WidgetKey = (String, String);

#[derive(Default)]
pub(super) struct Flights(HashMap<WidgetKey, Flight>);

impl Flights {
    pub(super) fn stop(&mut self, project: &str) {
        self.0.retain(|(id, _), flight| {
            if id == project {
                flight.task.abort();
                return false;
            }
            true
        });
    }
}

struct Flight {
    task: tokio::task::AbortHandle,
    source: String,
    next: Option<Job>,
}

struct Job {
    widget: CustomWidget,
    generation: u64,
    fingerprint: String,
    location: Option<(String, String)>,
    source: String,
}

fn approved(state: &mut State, project: &ProjectId) -> Result<Vec<Job>, Fault> {
    let config = state.accepted.require_open_project(&project.0)?.config;
    let widgets = project_board::approved_widgets(state, project)?;
    let location = match crate::config::primary_repository(&config) {
        Some(repo) => crate::db::machine_core(&state.store.db, &repo.machine_id)?
            .map(|machine| (machine, repo.path.clone())),
        None => None,
    };
    Ok(widgets
        .into_iter()
        .map(|(widget, fingerprint, generation)| {
            let source = serde_json::json!([
                fingerprint,
                location,
                config.integration_branch,
                widget.modes,
                generation
            ])
            .to_string();
            Job {
                widget,
                generation,
                fingerprint,
                source,
                location: location.clone(),
            }
        })
        .collect())
}

pub(super) fn manual(state: &Shared, project: ProjectId, widget: &str) -> Result<(), Fault> {
    let job = approved(&mut state.borrow_mut(), &project)?
        .into_iter()
        .find(|job| job.widget.id == widget)
        .ok_or_else(|| Fault::invalid("The Widget requires an approved collector".into()))?;
    schedule(state, project, job);
    Ok(())
}

pub(super) fn resume_first_collections(state: &Shared) -> anyhow::Result<()> {
    let pending: Vec<(String, String)> = state.borrow().store.db.prepare(
        "SELECT project_id,widget_id FROM project_collector_approvals WHERE receipt_pending=1 AND status='Approved'
         AND project_id NOT IN (SELECT project_id FROM project_closed)"
    )?.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    for (project, widget) in pending {
        if let Err(error) = manual(state, ProjectId(project), &widget) {
            eprintln!("Resume first Widget collection: {}", error.message);
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum Trigger {
    Open,
    Maintenance,
    HeadChanged,
}

pub(super) fn automatic(
    state: &Shared,
    project: &ProjectId,
    trigger: Trigger,
) -> Result<(), Fault> {
    let jobs = approved(&mut state.borrow_mut(), project)?;
    for job in jobs {
        let ttl = match (job.widget.collector.working_mode, trigger) {
            (WorkingMode::L2, _) | (WorkingMode::L1, Trigger::HeadChanged) => continue,
            (WorkingMode::L0, Trigger::HeadChanged) => 0,
            (WorkingMode::L0, Trigger::Open) => 300,
            (WorkingMode::L0, Trigger::Maintenance) => 1800,
            (WorkingMode::L1, _) => 900,
        };
        let fresh: bool = state.borrow().store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM project_widget_snapshots
             WHERE project_id=?1 AND widget_id=?2 AND source_key=?3 AND collected_at>unixepoch()-?4)",
            params![project.0,job.widget.id,job.source,ttl], |r| r.get(0))?;
        if !fresh {
            schedule(state, project.clone(), job);
        }
    }
    Ok(())
}

fn schedule(state: &Shared, project: ProjectId, mut job: Job) {
    let key = (project.0.clone(), job.widget.id.clone());
    let mut control = state.borrow_mut();
    let flights = &mut control.custom_flights.0;
    if let Some(flight) = flights.get_mut(&key) {
        flight.next = (job.source != flight.source).then_some(job);
        return;
    }
    let source = job.source.clone();
    let slot = key.clone();
    let state = Rc::clone(state);
    let task = tokio::task::spawn_local(async move {
        loop {
            if let Err(error) = collect(&state, &project, &job).await {
                eprintln!("Custom Widget collection: {}", error.message);
            }
            let mut control = state.borrow_mut();
            let flights = &mut control.custom_flights.0;
            let Some(flight) = flights.get_mut(&key) else {
                return;
            };
            let Some(next) = flight.next.take() else {
                flights.remove(&key);
                return;
            };
            flight.source.clone_from(&next.source);
            job = next;
        }
    });
    flights.insert(
        slot,
        Flight {
            task: task.abort_handle(),
            source,
            next: None,
        },
    );
}

async fn collect(state: &Shared, project: &ProjectId, job: &Job) -> Result<(), Fault> {
    let current = || -> Result<bool, Fault> {
        Ok(approved(&mut state.borrow_mut(), project)?
            .iter()
            .any(|active| active.widget.id == job.widget.id && active.source == job.source))
    };
    let result = if let Some((machine, repo)) = &job.location {
        project_collect::run_custom(
            machine,
            repo,
            &job.widget.collector,
            &job.widget.modes,
            || current().unwrap_or(false),
        )
        .await
        .unwrap_or_else(|_| project_collect::CollectionOutcome::unavailable())
    } else {
        project_collect::CollectionOutcome::unavailable()
    };
    if current()? {
        publish(&mut state.borrow_mut(), project, job, result)?;
    }
    Ok(())
}

fn publish(
    state: &mut State,
    project: &ProjectId,
    job: &Job,
    result: project_collect::CollectionOutcome,
) -> anyhow::Result<()> {
    let tx = state.store.db.transaction()?;
    let widget = &job.widget.id;
    if let Some(data) = &result.payload {
        tx.execute(
            "INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,payload,health_status,note,source_key,truncated,widget_generation)
             VALUES(?1,?2,unixepoch(),?3,?4,?5,?6,?7,?8)",
            params![
                project.0,
                widget,
                serde_json::to_string(data)?,
                data.status.as_str(),
                data.note,
                job.source,
                result.truncated,
                job.generation
            ],
        )?;
    } else if let Some(diagnostic) = &result.diagnostic {
        tx.execute(
            "INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,health_status,diagnosis,source_key,truncated,widget_generation,last_good_id)
             VALUES(?1,?2,unixepoch(),'error',?3,?4,?5,?6,(SELECT id FROM project_widget_snapshots WHERE project_id=?1 AND widget_id=?2
                 AND widget_generation=?6 AND payload IS NOT NULL ORDER BY collected_at DESC,id DESC LIMIT 1))",
            params![project.0,widget,serde_json::to_string(diagnostic)?,job.source,result.truncated,job.generation])?;
    } else {
        anyhow::bail!("Missing collector outcome");
    }
    crate::runtime_store::event(
        &tx,
        &Event::ProjectWidgetSnapshotChanged {
            project_id: project.clone(),
            widget_id: widget.clone(),
        },
    )?;
    let pending = tx.execute(
        "UPDATE project_collector_approvals SET receipt_pending=0
         WHERE project_id=?1 AND widget_id=?2 AND spec_sha256=?3 AND status='Approved' AND receipt_pending=1",
        params![project.0, widget, job.fingerprint],
    )?;
    if pending == 1 {
        let receipt = if let Some(data) = &result.payload {
            let mut summary = json!({"status": data.status});
            if let Some(kpi) = &data.kpi {
                summary["headline"] = json!(kpi.headline.chars().take(256).collect::<String>());
            }
            json!({"status":"collected", "summary":summary})
        } else {
            json!({"status":"failed", "diagnostic":result.diagnostic})
        };
        super::sessions::collector_receipt(&tx, project, widget, &job.fingerprint, receipt)?;
    }
    tx.commit()?;
    state.changes.send_replace(state.store.latest()?);
    Ok(())
}

pub(super) fn diagnostics(
    db: &Connection,
    project: &ProjectId,
    generations: &BTreeMap<String, u64>,
) -> anyhow::Result<BTreeMap<String, CollectorDiagnostic>> {
    let mut query = db.prepare(
        "SELECT a.widget_id,(SELECT s.diagnosis FROM project_widget_snapshots s
         WHERE s.project_id=a.project_id AND s.widget_id=a.widget_id AND s.widget_generation=coalesce(g.value,0) ORDER BY s.collected_at DESC,s.id DESC LIMIT 1)
         FROM project_collector_approvals a LEFT JOIN json_each(?2) g ON g.key=a.widget_id WHERE a.project_id=?1")?;
    let mut rows = query.query(params![project.0, serde_json::to_string(generations)?])?;
    let mut found = BTreeMap::new();
    while let Some(row) = rows.next()? {
        if let Some(raw) = row.get::<_, Option<String>>(1)? {
            found.insert(row.get(0)?, serde_json::from_str(&raw)?);
        }
    }
    Ok(found)
}
