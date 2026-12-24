use super::protocol::{
    CLIENT_DOC_PATH, OPENRPC_PATH, PROTOCOL_TRACE, build_protocol_payload, commit_ref_coverage,
    parse_protocol_coverage,
};
use crate::prepare::repository_git;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::Stdio,
};
use troupe_contract::project_board::{
    HealthStatus, WidgetKpi, WidgetPayload, WidgetPoint, WidgetProgress, WidgetProgressItem,
    WidgetSeries, WidgetTable,
};

pub(crate) const DEBT_OVERVIEW: &str = "builtin:troupe-debt-overview";
pub(crate) const DEBT_TREND: &str = "builtin:troupe-debt-trend";
pub(crate) const OPTIONAL_TROUPE_BUILTINS: [&str; 3] = [DEBT_OVERVIEW, DEBT_TREND, PROTOCOL_TRACE];

const HISTORY_LIMIT: &str = "100";
const HISTORY_LIMIT_USIZE: usize = 100;
const MAX_TREND_POINTS: usize = 60;
const MAX_BLOB_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DebtTrendPoint {
    pub commit_sha: String,
    pub date: String,
    pub total: u64,
    pub files: u64,
}

#[derive(Clone, Copy)]
enum DebtFormat {
    Counts,
    Lists,
}

struct DebtGate {
    path: &'static str,
    label: &'static str,
    format: DebtFormat,
}

const DEBT_GATES: [DebtGate; 5] = [
    DebtGate {
        path: "scripts/use-effect-debt.json",
        label: "useEffect",
        format: DebtFormat::Counts,
    },
    DebtGate {
        path: "scripts/comment-debt.json",
        label: "Comments",
        format: DebtFormat::Counts,
    },
    DebtGate {
        path: "scripts/renderer-boundary-debt.json",
        label: "Renderer boundary",
        format: DebtFormat::Lists,
    },
    DebtGate {
        path: "scripts/cli-order-debt.json",
        label: "cliOrder",
        format: DebtFormat::Counts,
    },
    DebtGate {
        path: "scripts/boundary-debt.json",
        label: "cli_parsers boundary",
        format: DebtFormat::Counts,
    },
];

#[derive(Clone)]
enum GateEntries {
    Counts(BTreeMap<String, u64>),
    Edges(BTreeMap<String, BTreeSet<String>>),
}

#[derive(Clone)]
struct DebtSnapshot {
    total: u64,
    files: u64,
    entries: GateEntries,
}

#[derive(Clone)]
enum GateState {
    Missing,
    Invalid,
    Valid(DebtSnapshot),
}

type GateRow = [GateState; DEBT_GATES.len()];

impl GateState {
    fn valid(&self) -> Option<&DebtSnapshot> {
        match self {
            Self::Valid(snapshot) => Some(snapshot),
            Self::Missing | Self::Invalid => None,
        }
    }
}

pub(super) struct TroupeCollection {
    pub widgets: BTreeMap<String, WidgetPayload>,
    pub debt_history: Vec<DebtTrendPoint>,
    pub first_parent_shas: Vec<String>,
    pub debt_history_complete: bool,
}

fn parse_gate_row(blobs: &[Option<Vec<u8>>]) -> GateRow {
    std::array::from_fn(|gate_idx| match blobs[gate_idx].as_deref() {
        None => GateState::Missing,
        Some(raw) => match parse_debt(raw, DEBT_GATES[gate_idx].format) {
            Some(snapshot) => GateState::Valid(snapshot),
            None => GateState::Invalid,
        },
    })
}

pub(super) fn collect(repo: &Path, sha: &str) -> Result<TroupeCollection> {
    let mut head_specs = Vec::with_capacity(DEBT_GATES.len() + 2);
    for gate in &DEBT_GATES {
        head_specs.push(format!("{sha}:{}", gate.path));
    }
    head_specs.push(format!("{sha}:{OPENRPC_PATH}"));
    head_specs.push(format!("{sha}:{CLIENT_DOC_PATH}"));

    let head_blobs = read_blobs(repo, &head_specs)?;
    let head_gates = parse_gate_row(&head_blobs[..DEBT_GATES.len()]);
    let has_debt = head_gates.iter().any(|state| state.valid().is_some());
    let head_protocol = match (
        head_blobs[DEBT_GATES.len()].as_deref(),
        head_blobs[DEBT_GATES.len() + 1].as_deref(),
    ) {
        (Some(api_raw), Some(doc_raw)) => parse_protocol_coverage(api_raw, doc_raw),
        _ => None,
    };

    if !has_debt && head_protocol.is_none() {
        return Ok(TroupeCollection {
            widgets: BTreeMap::new(),
            debt_history: Vec::new(),
            first_parent_shas: Vec::new(),
            debt_history_complete: false,
        });
    }

    let recent_limit = if has_debt { HISTORY_LIMIT } else { "2" };
    let recent = commit_dates(repo, sha, recent_limit, &[])?;
    let Some((head_sha, head_date)) = recent.first().cloned() else {
        return Ok(TroupeCollection {
            widgets: BTreeMap::new(),
            debt_history: Vec::new(),
            first_parent_shas: Vec::new(),
            debt_history_complete: false,
        });
    };
    let parent = recent.get(1).cloned();

    let mut debt_commits = if has_debt {
        let paths: Vec<&str> = DEBT_GATES.iter().map(|gate| gate.path).collect();
        let mut commits = commit_dates(repo, &head_sha, HISTORY_LIMIT, &paths)?;
        commits.reverse();
        commits
    } else {
        Vec::new()
    };

    let mut history_commits = Vec::new();
    let mut seen_commits = BTreeSet::from([head_sha.clone()]);
    if has_debt {
        for (commit, _) in &debt_commits {
            if seen_commits.insert(commit.clone()) {
                history_commits.push(commit.clone());
            }
        }
        if let Some((parent_sha, _)) = &parent
            && seen_commits.insert(parent_sha.clone())
        {
            history_commits.push(parent_sha.clone());
        }
    }

    let mut follow_specs = Vec::with_capacity(history_commits.len() * DEBT_GATES.len() + 2);
    for commit in &history_commits {
        for gate in &DEBT_GATES {
            follow_specs.push(format!("{commit}:{}", gate.path));
        }
    }
    let parent_protocol_offset = if head_protocol.is_some() {
        parent.as_ref().map(|(parent_sha, _)| {
            let offset = follow_specs.len();
            follow_specs.push(format!("{parent_sha}:{OPENRPC_PATH}"));
            follow_specs.push(format!("{parent_sha}:{CLIENT_DOC_PATH}"));
            offset
        })
    } else {
        None
    };

    let follow_blobs = read_blobs(repo, &follow_specs)?;
    let mut widgets = BTreeMap::new();
    let mut debt_history = Vec::new();
    let mut first_parent_shas = Vec::new();
    let mut debt_history_complete = false;

    if has_debt {
        let mut commit_gates: BTreeMap<&str, GateRow> = BTreeMap::new();
        for (index, commit) in history_commits.iter().enumerate() {
            let base = index * DEBT_GATES.len();
            commit_gates.insert(
                commit.as_str(),
                parse_gate_row(&follow_blobs[base..base + DEBT_GATES.len()]),
            );
        }
        commit_gates.insert(head_sha.as_str(), head_gates);

        let head_row = &commit_gates[head_sha.as_str()];
        let parent_row = parent
            .as_ref()
            .map(|(parent_sha, _)| &commit_gates[parent_sha.as_str()]);
        let mut prior_max: [Option<u64>; DEBT_GATES.len()] = [None; DEBT_GATES.len()];
        for (commit, _) in &debt_commits {
            if commit != &head_sha {
                record_prior_max(&mut prior_max, &commit_gates[commit.as_str()]);
            }
        }
        if let Some(prev) = parent_row {
            record_prior_max(&mut prior_max, prev);
        }

        let (overview, overview_status) = build_debt_overview(head_row, parent_row, prior_max);
        widgets.insert(DEBT_OVERVIEW.to_owned(), overview);

        if debt_commits.last().map(|(commit, _)| commit.as_str()) != Some(head_sha.as_str()) {
            debt_commits.push((head_sha.clone(), head_date));
        }
        for (commit, date) in debt_commits {
            let gates = &commit_gates[commit.as_str()];
            if gates.iter().all(|state| state.valid().is_none()) {
                continue;
            }
            let (total, files) = sum_gates(gates);
            debt_history.push(DebtTrendPoint {
                commit_sha: commit,
                date,
                total,
                files,
            });
        }
        if debt_history.len() > MAX_TREND_POINTS {
            debt_history.drain(..debt_history.len() - MAX_TREND_POINTS);
        }
        widgets.insert(
            DEBT_TREND.to_owned(),
            build_debt_trend_payload(&debt_history, overview_status),
        );
        first_parent_shas = recent.into_iter().rev().map(|(hash, _)| hash).collect();
        debt_history_complete =
            first_parent_shas.len() < HISTORY_LIMIT_USIZE && !is_shallow_repository(repo)?;
    }

    if let Some(current_protocol) = head_protocol {
        let previous_protocol = parent_protocol_offset.and_then(|offset| {
            let api = follow_blobs[offset].as_deref()?;
            let doc = follow_blobs[offset + 1].as_deref()?;
            parse_protocol_coverage(api, doc)
        });
        let refs = commit_ref_coverage(repo, &head_sha, HISTORY_LIMIT)?;
        widgets.insert(
            PROTOCOL_TRACE.to_owned(),
            build_protocol_payload(&current_protocol, previous_protocol.as_ref(), &refs),
        );
    }

    Ok(TroupeCollection {
        widgets,
        debt_history,
        first_parent_shas,
        debt_history_complete,
    })
}

pub(crate) fn build_debt_trend_payload(
    history: &[DebtTrendPoint],
    overview_status: HealthStatus,
) -> WidgetPayload {
    let mut points = Vec::with_capacity(history.len());
    let mut rows = Vec::with_capacity(history.len());
    let mut previous_total = None;
    for entry in history {
        let short = short_sha(&entry.commit_sha);
        let delta = previous_total.map_or(0i64, |prev: u64| signed_delta(entry.total, prev));
        previous_total = Some(entry.total);
        points.push(WidgetPoint {
            x: format!("{} ({short})", entry.date),
            y: entry.total as f64,
            ..Default::default()
        });
        rows.push(vec![
            short.to_owned(),
            entry.date.clone(),
            entry.total.to_string(),
            entry.files.to_string(),
            format_delta(delta),
        ]);
    }
    let badge = match (history.first(), history.last()) {
        (Some(first), Some(last)) if history.len() >= 2 => {
            Some(format!("{} -> {} items", first.total, last.total))
        }
        (Some(only), _) => Some(format!("{} items", only.total)),
        _ => None,
    };
    let note = if history.len() < 2 {
        "Only one debt snapshot so far. More commits will show the trend."
    } else {
        "Remaining items across the five debt files along first-parent history."
    };
    WidgetPayload {
        status: overview_status,
        badge,
        note: Some(note.into()),
        series: Some(WidgetSeries {
            unit: Some("items".into()),
            points,
            ..Default::default()
        }),
        table: Some(WidgetTable {
            columns: vec![
                "Commit".into(),
                "Date".into(),
                "Remaining".into(),
                "Files".into(),
                "Delta".into(),
            ],
            rows,
        }),
        ..Default::default()
    }
}

pub(crate) fn merge_debt_history(
    git_history: Vec<DebtTrendPoint>,
    first_parent_shas: &[String],
    history_complete: bool,
    sqlite_rows: Vec<(String, WidgetPayload)>,
) -> Vec<DebtTrendPoint> {
    let mut merged = git_history;
    let mut seen: BTreeSet<String> = merged
        .iter()
        .map(|entry| entry.commit_sha.clone())
        .collect();
    let first_parent_index: BTreeMap<&str, usize> = first_parent_shas
        .iter()
        .enumerate()
        .map(|(index, sha)| (sha.as_str(), index))
        .collect();
    let mut pre_git_count = 0usize;

    for (commit_sha, payload) in sqlite_rows {
        if !seen.insert(commit_sha.clone()) {
            continue;
        }
        let Some((point, preceding_shorts)) = extract_trend_row(&commit_sha, &payload) else {
            continue;
        };
        if let Some(&target_pos) = first_parent_index.get(commit_sha.as_str()) {
            let insert_at = merged
                .iter()
                .position(|entry| {
                    first_parent_index
                        .get(entry.commit_sha.as_str())
                        .is_some_and(|&pos| pos > target_pos)
                })
                .unwrap_or(merged.len());
            merged.insert(insert_at, point);
            continue;
        }
        if history_complete {
            continue;
        }
        let abandoned = preceding_shorts.iter().any(|candidate| {
            first_parent_shas
                .iter()
                .any(|sha| sha.starts_with(candidate.as_str()))
        });
        if abandoned {
            continue;
        }
        let anchor = preceding_shorts.iter().rev().find_map(|candidate| {
            merged
                .iter()
                .rposition(|entry| entry.commit_sha.starts_with(candidate.as_str()))
        });
        match anchor {
            Some(pos) => merged.insert(pos + 1, point),
            None => {
                merged.insert(pre_git_count, point);
                pre_git_count += 1;
            }
        }
    }

    if merged.len() > MAX_TREND_POINTS {
        merged.drain(..merged.len() - MAX_TREND_POINTS);
    }
    merged
}

fn extract_trend_row(
    commit_sha: &str,
    payload: &WidgetPayload,
) -> Option<(DebtTrendPoint, Vec<String>)> {
    let table = payload.table.as_ref()?;
    let last = table.rows.last()?;
    let short = short_sha(commit_sha);
    if last.len() < 4 || last[0] != short {
        return None;
    }
    let total = last[2].parse::<u64>().ok()?;
    let files = last[3].parse::<u64>().ok()?;
    let preceding = table.rows[..table.rows.len() - 1]
        .iter()
        .filter_map(|row| row.first().filter(|value| !value.is_empty()).cloned())
        .collect();
    Some((
        DebtTrendPoint {
            commit_sha: commit_sha.to_owned(),
            date: last[1].clone(),
            total,
            files,
        },
        preceding,
    ))
}

fn record_prior_max(prior_max: &mut [Option<u64>; DEBT_GATES.len()], gates: &GateRow) {
    for (slot, state) in prior_max.iter_mut().zip(gates.iter()) {
        if let Some(snapshot) = state.valid() {
            *slot = Some(slot.map_or(snapshot.total, |best| best.max(snapshot.total)));
        }
    }
}

fn gate_entry_increase(current: &DebtSnapshot, previous: &DebtSnapshot) -> u64 {
    match (&current.entries, &previous.entries) {
        (GateEntries::Counts(curr), GateEntries::Counts(prev)) => {
            curr.iter().fold(0u64, |acc, (file, &count)| {
                acc.saturating_add(count.saturating_sub(prev.get(file).copied().unwrap_or(0)))
            })
        }
        (GateEntries::Edges(curr), GateEntries::Edges(prev)) => {
            curr.iter().fold(0u64, |acc, (file, targets)| {
                let prev_targets = prev.get(file);
                let added = targets
                    .iter()
                    .filter(|target| {
                        prev_targets.is_none_or(|existing| !existing.contains(*target))
                    })
                    .count() as u64;
                acc.saturating_add(added)
            })
        }
        _ => current.total.saturating_sub(previous.total),
    }
}

fn signed_delta(current: u64, previous: u64) -> i64 {
    if current >= previous {
        i64::try_from(current - previous).unwrap_or(i64::MAX)
    } else {
        i64::try_from(previous - current)
            .ok()
            .and_then(i64::checked_neg)
            .unwrap_or(i64::MIN)
    }
}

fn build_debt_overview(
    head: &GateRow,
    parent: Option<&GateRow>,
    prior_max: [Option<u64>; DEBT_GATES.len()],
) -> (WidgetPayload, HealthStatus) {
    let gate_count = DEBT_GATES.len();
    let mut progress_items = Vec::with_capacity(gate_count);
    let mut rows = Vec::with_capacity(gate_count);
    let mut any_regressed = false;
    let mut any_invalid = false;
    let mut any_reduced = false;
    let mut total_delta = 0i64;
    let mut regressed_items = 0u64;

    for i in 0..gate_count {
        let gate = &DEBT_GATES[i];
        let prev = parent.and_then(|gates| gates[i].valid());
        match &head[i] {
            GateState::Invalid => {
                any_invalid = true;
                any_regressed = true;
                let baseline = prior_max[i].unwrap_or(0);
                progress_items.push(WidgetProgressItem {
                    label: gate.label.to_owned(),
                    cur: baseline as f64,
                    max: baseline as f64,
                    tone: Some(HealthStatus::Error),
                });
                rows.push(vec![
                    gate.label.to_owned(),
                    "invalid".into(),
                    "0".into(),
                    baseline.to_string(),
                    "invalid".into(),
                ]);
            }
            GateState::Missing => {
                let baseline = prior_max[i].unwrap_or(0);
                let delta = prev.map_or(0i64, |p| signed_delta(0, p.total));
                total_delta = total_delta.saturating_add(delta);
                if prev.is_some_and(|p| p.total > 0) {
                    any_reduced = true;
                }
                progress_items.push(WidgetProgressItem {
                    label: gate.label.to_owned(),
                    cur: 0.0,
                    max: baseline as f64,
                    tone: Some(HealthStatus::Ok),
                });
                rows.push(vec![
                    gate.label.to_owned(),
                    "0".into(),
                    "0".into(),
                    baseline.to_string(),
                    format_delta(delta),
                ]);
            }
            GateState::Valid(curr) => {
                let baseline = prior_max[i].unwrap_or(curr.total);
                let delta = prev.map_or(0i64, |p| signed_delta(curr.total, p.total));
                total_delta = total_delta.saturating_add(delta);
                let added = prev.map_or(0, |p| gate_entry_increase(curr, p));
                let tone = if added > 0 {
                    any_regressed = true;
                    regressed_items = regressed_items.saturating_add(added);
                    HealthStatus::Error
                } else if prev.is_some_and(|p| curr.total < p.total) {
                    any_reduced = true;
                    HealthStatus::Ok
                } else if curr.total == 0 {
                    HealthStatus::Ok
                } else {
                    HealthStatus::Warn
                };
                progress_items.push(WidgetProgressItem {
                    label: gate.label.to_owned(),
                    cur: curr.total as f64,
                    max: baseline as f64,
                    tone: Some(tone),
                });
                rows.push(vec![
                    gate.label.to_owned(),
                    curr.total.to_string(),
                    curr.files.to_string(),
                    baseline.to_string(),
                    format_delta(delta),
                ]);
            }
        }
    }

    let (total, total_files) = sum_gates(head);
    let status = if any_regressed {
        HealthStatus::Error
    } else if total == 0 || any_reduced {
        HealthStatus::Ok
    } else {
        HealthStatus::Warn
    };
    let (badge, delta_summary) = if any_invalid && regressed_items == 0 {
        ("Invalid debt file".into(), "invalid debt file".into())
    } else if any_regressed {
        if total_delta > 0 {
            (
                format!("{} items", format_delta(total_delta)),
                format!("{} regression", format_delta(total_delta)),
            )
        } else {
            (
                format!("+{regressed_items} regressed"),
                format!(
                    "+{regressed_items} regression ({} net)",
                    format_delta(total_delta)
                ),
            )
        }
    } else if total == 0 {
        ("Cleared".into(), "cleared".into())
    } else if any_reduced {
        (
            format!("{} items", format_delta(total_delta)),
            format!("{} from previous", format_delta(total_delta)),
        )
    } else {
        ("Unchanged".into(), "unchanged".into())
    };
    let note = if any_invalid {
        format!("{total_files} files across {gate_count} debt gates (invalid debt JSON detected).")
    } else {
        format!("{total_files} files across {gate_count} debt gates.")
    };

    let payload = WidgetPayload {
        status,
        badge: Some(badge),
        note: Some(note),
        kpi: Some(WidgetKpi {
            headline: total.to_string(),
            sub: Some(format!(
                "{total_files} files across {gate_count} gates · {delta_summary}"
            )),
            ..Default::default()
        }),
        progress: Some(WidgetProgress {
            items: progress_items,
        }),
        table: Some(WidgetTable {
            columns: vec![
                "Debt".into(),
                "Remaining".into(),
                "Files".into(),
                "Baseline".into(),
                "Delta".into(),
            ],
            rows,
        }),
        ..Default::default()
    };
    (payload, status)
}

fn sum_gates(gates: &GateRow) -> (u64, u64) {
    gates
        .iter()
        .filter_map(GateState::valid)
        .fold((0u64, 0u64), |(t, f), snap| {
            (t.saturating_add(snap.total), f.saturating_add(snap.files))
        })
}

fn format_delta(delta: i64) -> String {
    if delta > 0 {
        format!("+{delta}")
    } else {
        delta.to_string()
    }
}

fn short_sha(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

fn is_shallow_repository(repo: &Path) -> Result<bool> {
    let output = repository_git(repo)
        .args(["rev-parse", "--is-shallow-repository"])
        .env("GIT_NO_LAZY_FETCH", "1")
        .output()?;
    ensure!(
        output.status.success(),
        "Could not check Git shallow repository state"
    );
    Ok(String::from_utf8(output.stdout)?.trim() == "true")
}

fn commit_dates(
    repo: &Path,
    sha: &str,
    limit: &str,
    paths: &[&str],
) -> Result<Vec<(String, String)>> {
    let mut cmd = repository_git(repo);
    cmd.args([
        "log",
        "--first-parent",
        "-n",
        limit,
        "--format=%H%x1f%cs",
        "--no-color",
        "--no-decorate",
        "--no-notes",
        "--no-show-signature",
        sha,
        "--",
    ])
    .args(paths)
    .env("GIT_NO_LAZY_FETCH", "1");
    let output = cmd.output()?;
    ensure!(output.status.success(), "Could not read Git commit log");
    let stdout = String::from_utf8(output.stdout)?;
    let mut commits = Vec::new();
    for line in stdout.lines() {
        if let Some((hash, date)) = line.split_once('\x1f') {
            commits.push((hash.to_owned(), date.to_owned()));
        }
    }
    Ok(commits)
}

fn read_blobs(repo: &Path, specs: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
    read_blobs_limited(repo, specs, MAX_BLOB_BYTES)
}

fn read_blobs_limited(
    repo: &Path,
    specs: &[String],
    max_bytes: usize,
) -> Result<Vec<Option<Vec<u8>>>> {
    if specs.is_empty() {
        return Ok(Vec::new());
    }
    let mut git = repository_git(repo)
        .args(["cat-file", "--batch"])
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = git.stdin.take().context("Missing git cat-file stdin")?;
    let stdout = git.stdout.take().context("Missing git cat-file stdout")?;
    let (read_result, write_result) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || -> std::io::Result<()> {
            for spec in specs {
                stdin.write_all(spec.as_bytes())?;
                stdin.write_all(b"\n")?;
            }
            stdin.flush()
        });
        let read_result = (|| -> Result<Vec<Option<Vec<u8>>>> {
            let mut reader = BufReader::new(stdout);
            let mut results = Vec::with_capacity(specs.len());
            let mut header = String::new();
            for _ in specs {
                header.clear();
                let bytes = reader.read_line(&mut header)?;
                ensure!(bytes > 0, "Unexpected EOF from git cat-file --batch");
                let trimmed = header.trim_end_matches(['\r', '\n']);
                if trimmed.ends_with(" missing") || trimmed.ends_with(" ambiguous") {
                    results.push(None);
                    continue;
                }
                let mut parts = trimmed.split_whitespace();
                let _oid = parts.next().context("Invalid git cat-file header")?;
                let kind = parts.next().context("Missing git object kind")?;
                let size: u64 = parts
                    .next()
                    .context("Missing git object size")?
                    .parse()
                    .context("Invalid git object size")?;
                if kind == "blob" && size <= max_bytes as u64 {
                    let mut body = vec![0u8; size as usize];
                    reader.read_exact(&mut body)?;
                    let mut newline = [0u8; 1];
                    reader.read_exact(&mut newline)?;
                    results.push(Some(body));
                } else {
                    let skip = size.checked_add(1).context("Git object size overflow")?;
                    let mut skipped = (&mut reader).take(skip);
                    let copied = std::io::copy(&mut skipped, &mut std::io::sink())?;
                    ensure!(copied == skip, "Truncated git cat-file object body");
                    results.push(None);
                }
            }
            Ok(results)
        })();
        if read_result.is_err() {
            let _ = git.kill();
        }
        let write_result = writer
            .join()
            .map_err(|_| anyhow::anyhow!("git cat-file writer thread panicked"));
        (read_result, write_result)
    });
    let status = git.wait()?;
    let results = read_result?;
    write_result?.context("Could not write specs to git cat-file --batch")?;
    ensure!(status.success(), "git cat-file --batch failed");
    Ok(results)
}

fn parse_debt(raw: &[u8], format: DebtFormat) -> Option<DebtSnapshot> {
    let value: Value = serde_json::from_slice(raw).ok()?;
    let map = value.as_object()?;
    let mut total = 0u64;
    let mut files = 0u64;
    let entries = match format {
        DebtFormat::Counts => {
            let mut counts = BTreeMap::new();
            for (file, entry) in map {
                let count = entry.as_u64()?;
                if count > 0 {
                    files += 1;
                    total = total.checked_add(count)?;
                    counts.insert(file.clone(), count);
                }
            }
            GateEntries::Counts(counts)
        }
        DebtFormat::Lists => {
            let mut edges = BTreeMap::new();
            for (file, entry) in map {
                let list = entry.as_array()?;
                let mut targets = BTreeSet::new();
                for item in list {
                    targets.insert(item.as_str()?.to_owned());
                }
                let count = list.len() as u64;
                if count > 0 {
                    files += 1;
                    total = total.checked_add(count)?;
                    edges.insert(file.clone(), targets);
                }
            }
            GateEntries::Edges(edges)
        }
    };
    Some(DebtSnapshot {
        total,
        files,
        entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn point(sha: &str, total: u64) -> DebtTrendPoint {
        DebtTrendPoint {
            commit_sha: sha.to_owned(),
            date: "2026-12-10".to_owned(),
            total,
            files: 1,
        }
    }

    #[test]
    fn merge_debt_history_keeps_first_parent_points_and_drops_abandoned_commits() {
        let c1 = "1111111aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let c2 = "2222222bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let c3_live = "3333333ccccccccccccccccccccccccccccccccc";
        let c3_abandoned = "4444444ddddddddddddddddddddddddddddddddd";
        let c4 = "5555555eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

        let live_payload = build_debt_trend_payload(
            &[point(c1, 20), point(c2, 15), point(c3_live, 15)],
            HealthStatus::Warn,
        );
        let abandoned_payload = build_debt_trend_payload(
            &[point(c1, 20), point(c2, 15), point(c3_abandoned, 99)],
            HealthStatus::Error,
        );
        let first_parents = vec![
            c1.to_owned(),
            c2.to_owned(),
            c3_live.to_owned(),
            c4.to_owned(),
        ];
        let merged = merge_debt_history(
            vec![point(c1, 20), point(c2, 15), point(c4, 12)],
            &first_parents,
            true,
            vec![
                (c3_live.to_owned(), live_payload),
                (c3_abandoned.to_owned(), abandoned_payload),
            ],
        );
        let shas: Vec<&str> = merged
            .iter()
            .map(|entry| entry.commit_sha.as_str())
            .collect();
        assert_eq!(shas, vec![c1, c2, c3_live, c4]);
    }

    #[test]
    fn merge_debt_history_drops_amended_initial_single_commit_and_keeps_shallow_points() {
        let c1_old = "1111111aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let c1_amended = "2222222bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let make_old = || build_debt_trend_payload(&[point(c1_old, 20)], HealthStatus::Warn);

        let complete_merged = merge_debt_history(
            vec![point(c1_amended, 18)],
            &[c1_amended.to_owned()],
            true,
            vec![(c1_old.to_owned(), make_old())],
        );
        assert_eq!(
            complete_merged
                .iter()
                .map(|entry| entry.commit_sha.as_str())
                .collect::<Vec<_>>(),
            vec![c1_amended]
        );

        let shallow_merged = merge_debt_history(
            vec![point(c1_amended, 18)],
            &[c1_amended.to_owned()],
            false,
            vec![(c1_old.to_owned(), make_old())],
        );
        assert_eq!(
            shallow_merged
                .iter()
                .map(|entry| entry.commit_sha.as_str())
                .collect::<Vec<_>>(),
            vec![c1_old, c1_amended]
        );
    }

    #[test]
    fn read_blobs_skips_oversized_blobs_without_desyncing_batch() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        let run = |args: &[&str]| {
            let status = repository_git(repo)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        run(&["init", "-b", "main"]);
        fs::write(repo.join("small-a.json"), r#"{"a":1}"#).unwrap();
        fs::write(repo.join("huge.json"), "x".repeat(256)).unwrap();
        fs::write(repo.join("small-b.json"), r#"{"b":2}"#).unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "blobs"]);

        let specs = vec![
            "HEAD:small-a.json".to_owned(),
            "HEAD:huge.json".to_owned(),
            "HEAD:missing.json".to_owned(),
            "HEAD:small-b.json".to_owned(),
        ];
        let blobs = read_blobs_limited(repo, &specs, 64).unwrap();
        assert_eq!(blobs[0].as_deref(), Some(br#"{"a":1}"#.as_slice()));
        assert!(blobs[1].is_none());
        assert!(blobs[2].is_none());
        assert_eq!(blobs[3].as_deref(), Some(br#"{"b":2}"#.as_slice()));
    }
}
