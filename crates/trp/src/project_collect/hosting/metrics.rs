use super::{CachedPr, neutral};
use anyhow::{Context, Result};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::BTreeMap;
use troupe_contract::project_board::{
    HealthStatus, WidgetKpi, WidgetPayload, WidgetPoint, WidgetSeries, WidgetTable,
};

fn sort_and_median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some((values[mid] + values[(values.len() - 1) / 2]) / 2.0)
}

fn health(rate: f64, green: f64, yellow: f64) -> HealthStatus {
    if rate >= green {
        HealthStatus::Ok
    } else if rate >= yellow {
        HealthStatus::Warn
    } else {
        HealthStatus::Error
    }
}

fn difference(db: &Connection, start: &str, end: &str) -> Result<f64> {
    let seconds: i64 = db.query_row("SELECT unixepoch(?2) - unixepoch(?1)", [start, end], |r| {
        r.get(0)
    })?;
    Ok(seconds as f64)
}

fn elapsed(db: &Connection, start: &str, end: &str) -> Result<f64> {
    let seconds = difference(db, start, end)?;
    anyhow::ensure!(seconds >= 0.0, "Invalid hosting timestamps");
    Ok(seconds)
}

fn ci_minutes(clock: &Connection, run: &Value) -> (Option<f64>, Option<f64>) {
    let started = super::provider::string(run, "startedAt", "started_at").ok();
    let exec = run["duration"].as_f64().filter(|s| *s >= 0.0).or_else(|| {
        let end = super::provider::string(run, "updatedAt", "finished_at").ok()?;
        elapsed(clock, started?, end).ok()
    });
    let queue = run["queued_duration"].as_f64().or_else(|| {
        let created = super::provider::string(run, "createdAt", "created_at").ok()?;
        difference(clock, created, started?).ok()
    });
    (exec.map(|s| s / 60.0), queue.map(|s| s.max(0.0) / 60.0))
}

fn minutes(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |m| format!("{m:.1}m"))
}

pub(super) fn ci(runs: Vec<Value>) -> Result<WidgetPayload> {
    let clock = Connection::open_in_memory()?;
    let mut results = Vec::new();
    let mut durations = Vec::new();
    let mut waits = Vec::new();
    let mut rows = Vec::new();
    let mut points = Vec::new();
    for run in runs.iter().take(30) {
        let passed = match run["conclusion"].as_str().or(run["status"].as_str()) {
            Some("success") => true,
            Some(
                "failure" | "failed" | "timed_out" | "startup_failure" | "action_required"
                | "stale",
            ) => false,
            _ => continue,
        };
        let id = run["databaseId"]
            .as_u64()
            .or(run["id"].as_u64())
            .context("Missing run ID")?
            .to_string();
        let (exec_min, queue_min) = ci_minutes(&clock, run);
        results.push(passed);
        if passed {
            durations.extend(exec_min);
            waits.extend(queue_min);
        }
        let result = if passed { "Passed" } else { "Failed" };
        let branch = run["headBranch"]
            .as_str()
            .or(run["ref"].as_str())
            .filter(|s| !s.is_empty())
            .map_or_else(String::new, |name| format!(" · {name}"));
        let exec = minutes(exec_min);
        let queue = minutes(queue_min);
        let total = minutes(exec_min.zip(queue_min).map(|(e, q)| e + q));
        points.push(WidgetPoint {
            x: id.clone(),
            y: exec_min.unwrap_or_default(),
            stack: queue_min,
            tone: Some(if passed {
                HealthStatus::Ok
            } else {
                HealthStatus::Error
            }),
            detail: Some(format!(
                "Run {id} · {result}{branch} · Exec {exec} · Queue {queue} · Total {total}"
            )),
        });
        rows.push(vec![id, result.into(), exec, queue, total]);
    }
    if results.is_empty() {
        return Ok(neutral(
            "No completed CI runs. Configure CI or wait for a pull request run.",
        ));
    }
    let passed = results.iter().filter(|&&v| v).count();
    let total = results.len();
    let rate = 100.0 * passed as f64 / total as f64;
    let status = if results.starts_with(&[false, false]) {
        HealthStatus::Error
    } else {
        health(rate, 95.0, 85.0)
    };
    let median = sort_and_median(&mut durations);
    let sub = match median {
        Some(m) => format!("{m:.1} min median duration"),
        None if passed == 0 => "No passed runs".into(),
        None => "No duration reported".into(),
    };
    let mut secondary_sub = median.map(|_| {
        let p90 = durations[(durations.len() - 1) * 9 / 10];
        format!("P90 {p90:.1}m")
    });
    let mut note = match (median, &secondary_sub) {
        (Some(m), Some(p90)) => format!("Passed runs · exec med {m:.1}m · {p90}"),
        _ => sub.clone(),
    };
    if !waits.is_empty() {
        let avg = waits.iter().sum::<f64>() / waits.len() as f64;
        let queued = waits.iter().filter(|&&q| q > 0.0).count();
        let summary = format!(" · queue avg {avg:.1}m");
        if let Some(extra) = &mut secondary_sub {
            extra.push_str(&summary);
        }
        note.push_str(&format!("{summary} ({queued} queued)"));
    }
    points.reverse();
    Ok(WidgetPayload {
        status,
        badge: Some(format!("{passed}/{total} passed")),
        note: Some(note),
        kpi: Some(WidgetKpi {
            label: Some("Pass rate".into()),
            headline: format!("{rate:.1}%"),
            sub: Some(sub),
            secondary_label: Some("Exec med".into()),
            secondary_headline: median.map(|m| format!("{m:.1}m")),
            secondary_sub,
        }),
        series: Some(WidgetSeries {
            unit: Some("minutes".into()),
            stack_label: points
                .iter()
                .any(|p| p.stack.is_some())
                .then(|| "Queue".into()),
            points,
        }),
        table: Some(WidgetTable {
            columns: ["Run", "Result", "Exec", "Queue", "Total"]
                .map(String::from)
                .into(),
            rows,
        }),
        ..Default::default()
    })
}

pub(super) fn first_pass(prs: &[&CachedPr]) -> WidgetPayload {
    let reviewed: Vec<_> = prs
        .iter()
        .filter_map(|pr| pr.review.as_ref().map(|r| (pr.number, r)))
        .collect();
    let count = reviewed.len();
    if count == 0 {
        return neutral("No review records found on sampled merged pull requests.");
    }
    let passed = reviewed
        .iter()
        .filter(|(_, review)| review.first_pass)
        .count();
    let rounds: usize = reviewed.iter().map(|(_, review)| review.rounds).sum();
    let natives = reviewed.iter().filter(|(_, review)| review.native).count();
    let badge = if natives == count {
        "Native review"
    } else if natives == 0 {
        "Comment mode"
    } else {
        "Native review + Comment mode"
    };
    let rate = 100.0 * passed as f64 / count as f64;
    let avg = rounds as f64 / count as f64;
    let mut rows = Vec::new();
    let mut points = Vec::new();
    for (number, review) in reviewed {
        let label = format!("#{number}");
        points.push(WidgetPoint {
            x: label.clone(),
            y: review.rounds as f64,
            ..Default::default()
        });
        rows.push(vec![
            label,
            if review.first_pass {
                "Passed".into()
            } else {
                "Changes requested".into()
            },
            review.rounds.to_string(),
            if review.native {
                "Native review".into()
            } else {
                "Comment mode".into()
            },
        ]);
    }
    points.reverse();
    WidgetPayload {
        status: health(rate, 60.0, 35.0),
        badge: Some(badge.into()),
        note: Some(format!(
            "{passed} of {count} reviewed pull requests passed on the first review."
        )),
        kpi: Some(WidgetKpi {
            headline: format!("{rate:.1}%"),
            sub: Some(format!("{badge} · {avg:.2} average review rounds")),
            ..Default::default()
        }),
        series: Some(WidgetSeries {
            unit: Some("review rounds".into()),
            points,
            ..Default::default()
        }),
        table: Some(WidgetTable {
            columns: vec![
                "PR".into(),
                "First review".into(),
                "Rounds".into(),
                "Source".into(),
            ],
            rows,
        }),
        ..Default::default()
    }
}

pub(super) fn cadence(prs: &[&CachedPr], open: u64) -> Result<WidgetPayload> {
    let clock = Connection::open_in_memory()?;
    let mut week_start = clock.prepare("SELECT date(?1,'-6 days','weekday 1')")?;
    let mut durations = Vec::new();
    let mut weekly = BTreeMap::<String, u32>::new();
    for pr in prs {
        let week: String = week_start.query_row([&pr.merged_at], |r| r.get(0))?;
        *weekly.entry(week).or_default() += 1;
        durations.push(elapsed(&clock, &pr.created_at, &pr.merged_at)? / 3600.0);
    }
    let mut points = Vec::new();
    let mut rows = Vec::new();
    for (week, merged) in weekly {
        rows.push(vec![week.clone(), merged.to_string()]);
        points.push(WidgetPoint {
            x: week,
            y: f64::from(merged),
            ..Default::default()
        });
    }
    let sub = sort_and_median(&mut durations).map_or_else(
        || "No merged pull requests yet.".into(),
        |hours| {
            format!(
                "{hours:.2} h median merge time across {} merged pull requests",
                prs.len()
            )
        },
    );
    Ok(WidgetPayload {
        badge: Some("Open PRs".into()),
        note: Some("Weekly throughput counts merges in the latest 20 merged pull requests.".into()),
        kpi: Some(WidgetKpi {
            headline: open.to_string(),
            sub: Some(sub),
            ..Default::default()
        }),
        series: Some(WidgetSeries {
            unit: Some("merges".into()),
            points,
            ..Default::default()
        }),
        table: Some(WidgetTable {
            columns: vec!["Week (UTC)".into(), "Merged".into()],
            rows,
        }),
        ..Default::default()
    })
}

pub(super) fn issues(open: u64) -> WidgetPayload {
    WidgetPayload {
        badge: Some("Hosting platform".into()),
        kpi: Some(WidgetKpi {
            headline: open.to_string(),
            sub: Some("Open issues in this repository".into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}
