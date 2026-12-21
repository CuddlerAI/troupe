use super::{CachedPr, neutral};
use anyhow::{Context, Result};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::BTreeMap;
use troupe_contract::project_board::{
    HealthStatus, WidgetKpi, WidgetPayload, WidgetPoint, WidgetSeries, WidgetTable,
};

fn median(values: &mut [f64]) -> Option<f64> {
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

fn elapsed(db: &Connection, start: &str, end: &str) -> Result<f64> {
    let seconds: i64 = db.query_row("SELECT unixepoch(?2) - unixepoch(?1)", [start, end], |r| {
        r.get(0)
    })?;
    anyhow::ensure!(seconds >= 0, "Invalid hosting timestamps");
    Ok(seconds as f64)
}

pub(super) fn ci(runs: Vec<Value>) -> Result<WidgetPayload> {
    let clock = Connection::open_in_memory()?;
    let mut results = Vec::new();
    let mut durations = Vec::new();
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
        let seconds = run["duration"].as_f64().filter(|s| *s >= 0.0).or_else(|| {
            let start = super::provider::string(run, "startedAt", "started_at").ok()?;
            let end = super::provider::string(run, "updatedAt", "finished_at").ok()?;
            elapsed(&clock, start, end).ok()
        });
        let label = run["databaseId"]
            .as_u64()
            .or(run["id"].as_u64())
            .context("Missing run ID")?
            .to_string();
        results.push(passed);
        let duration = if let Some(seconds) = seconds {
            let minutes = seconds / 60.0;
            durations.push(minutes);
            points.push(WidgetPoint {
                x: label.clone(),
                y: minutes,
            });
            format!("{minutes:.1}")
        } else {
            "—".into()
        };
        rows.push(vec![
            label,
            if passed {
                "Passed".into()
            } else {
                "Failed".into()
            },
            duration,
        ]);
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
    points.reverse();
    Ok(WidgetPayload {
        status,
        badge: Some(format!("{passed}/{total} passed")),
        note: Some("Completed runs from the latest 30 CI runs, excluding cancelled runs.".into()),
        kpi: Some(WidgetKpi {
            headline: format!("{rate:.1}%"),
            sub: Some(median(&mut durations).map_or_else(
                || "No duration reported".into(),
                |minutes| format!("{minutes:.1} min median duration"),
            )),
        }),
        series: Some(WidgetSeries {
            unit: Some("minutes".into()),
            points,
        }),
        table: Some(WidgetTable {
            columns: vec!["Run".into(), "Result".into(), "Minutes".into()],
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
        }),
        series: Some(WidgetSeries {
            unit: Some("review rounds".into()),
            points,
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
        });
    }
    let sub = median(&mut durations).map_or_else(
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
        }),
        series: Some(WidgetSeries {
            unit: Some("merges".into()),
            points,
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
        }),
        ..Default::default()
    }
}
