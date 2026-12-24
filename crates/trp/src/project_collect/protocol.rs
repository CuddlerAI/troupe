use crate::prepare::repository_git;
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};
use troupe_contract::project_board::{
    HealthStatus, WidgetKpi, WidgetPayload, WidgetProgress, WidgetProgressItem, WidgetTable,
};

pub(crate) const PROTOCOL_TRACE: &str = "builtin:troupe-protocol-trace";
pub(super) const OPENRPC_PATH: &str = "protocol/openrpc.json";
pub(super) const CLIENT_DOC_PATH: &str = "protocol/client.md";

pub(super) struct ProtocolCoverage {
    total_methods: usize,
    missing_methods: BTreeSet<String>,
    total_events: usize,
    missing_events: BTreeSet<String>,
}

impl ProtocolCoverage {
    fn total(&self) -> usize {
        self.total_methods + self.total_events
    }

    fn missing(&self) -> usize {
        self.missing_methods.len() + self.missing_events.len()
    }
}

pub(super) struct CommitRefCoverage {
    pub traced: usize,
    pub sampled: usize,
    pub head_has_ref: bool,
}

pub(super) fn parse_protocol_coverage(api_raw: &[u8], doc_raw: &[u8]) -> Option<ProtocolCoverage> {
    let doc = std::str::from_utf8(doc_raw).ok()?;
    let api: Value = serde_json::from_slice(api_raw).ok()?;
    let api_methods_raw = api.get("methods")?.as_array()?;
    let mut api_methods = Vec::with_capacity(api_methods_raw.len());
    for method in api_methods_raw {
        api_methods.push(method.get("name")?.as_str()?);
    }
    let mut api_events = Vec::new();
    if let Some(one_of) = api
        .pointer("/components/schemas/Event/oneOf")
        .and_then(Value::as_array)
    {
        for variant in one_of {
            if let Some(values) = variant
                .pointer("/properties/kind/enum")
                .and_then(Value::as_array)
            {
                for item in values {
                    if let Some(kind) = item.as_str() {
                        api_events.push(kind);
                    }
                }
            }
        }
    }
    let (doc_methods, doc_events) = extract_documented_symbols(doc);
    let missing_methods = api_methods
        .iter()
        .filter(|name| !doc_methods.contains(**name))
        .map(|name| (*name).to_owned())
        .collect();
    let missing_events = api_events
        .iter()
        .filter(|kind| !doc_events.contains(**kind))
        .map(|kind| (*kind).to_owned())
        .collect();
    Some(ProtocolCoverage {
        total_methods: api_methods.len(),
        missing_methods,
        total_events: api_events.len(),
        missing_events,
    })
}

fn is_ascii_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn extract_documented_symbols(doc: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut methods = BTreeSet::new();
    let bytes = doc.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if is_ascii_word(bytes[i]) && (i == 0 || !is_ascii_word(bytes[i - 1])) {
            let mut r_end = i;
            while r_end < bytes.len() && is_ascii_word(bytes[r_end]) {
                r_end += 1;
            }
            if r_end + 1 < bytes.len() && bytes[r_end] == b'.' && is_ascii_word(bytes[r_end + 1]) {
                let resource = &doc[i..r_end];
                let mut cursor = r_end + 1;
                loop {
                    let a_start = cursor;
                    while cursor < bytes.len() && is_ascii_word(bytes[cursor]) {
                        cursor += 1;
                    }
                    methods.insert(format!("{resource}.{}", &doc[a_start..cursor]));
                    if cursor + 1 < bytes.len()
                        && bytes[cursor] == b'/'
                        && is_ascii_word(bytes[cursor + 1])
                    {
                        cursor += 1;
                    } else {
                        break;
                    }
                }
                i = cursor;
                continue;
            }
            i = r_end;
        } else {
            i += 1;
        }
    }

    let crud_marker = "create/get/list/update/delete ";
    let mut search = doc;
    while let Some(pos) = search.find(crud_marker) {
        let after = &search[pos + crud_marker.len()..];
        let end = after.find(['.', '\n']).unwrap_or(after.len());
        let segment = &after[..end];
        let mut rest = segment;
        while let Some(open) = rest.find('`') {
            let tail = &rest[open + 1..];
            let Some(close) = tail.find('`') else {
                break;
            };
            let candidate = &tail[..close];
            if !candidate.is_empty() && candidate.bytes().all(is_ascii_word) {
                for action in ["create", "get", "list", "update", "delete"] {
                    methods.insert(format!("{candidate}.{action}"));
                }
            }
            rest = &tail[close + 1..];
        }
        search = &after[end..];
    }

    let mut events = BTreeSet::new();
    let lines: Vec<&str> = doc.lines().collect();
    let mut idx = 0;
    while idx < lines.len() {
        let first_cell = table_first_cell(lines[idx]);
        if first_cell == Some("kind") && idx + 1 < lines.len() && lines[idx + 1].starts_with('|') {
            for line in &lines[idx..] {
                if !line.starts_with('|') {
                    break;
                }
                if let Some(cell) = table_first_cell(line) {
                    let clean = cell.strip_prefix('`').unwrap_or(cell);
                    let clean = clean.strip_suffix('`').unwrap_or(clean);
                    if !clean.is_empty() && clean.bytes().all(is_ascii_word) {
                        events.insert(clean.to_owned());
                    }
                }
            }
            break;
        }
        idx += 1;
    }

    (methods, events)
}

fn table_first_cell(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('|')?;
    let end = rest.find('|')?;
    Some(rest[..end].trim())
}

pub(super) fn commit_ref_coverage(
    repo: &Path,
    sha: &str,
    limit: &str,
) -> Result<CommitRefCoverage> {
    let output = repository_git(repo)
        .args([
            "log",
            "--first-parent",
            "-n",
            limit,
            "-z",
            "--format=%B",
            "--no-color",
            "--no-decorate",
            "--no-notes",
            "--no-show-signature",
            sha,
        ])
        .env("GIT_NO_LAZY_FETCH", "1")
        .output()?;
    ensure!(
        output.status.success(),
        "Could not read Git commit messages"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let issue_ref = regex_lite::Regex::new(r"\bRefs[ \t]+(?:[A-Z][A-Z0-9]+-|#)[0-9]+\b")?;
    let mut sampled = 0usize;
    let mut traced = 0usize;
    let mut head_has_ref = true;
    for message in stdout.split_terminator('\0') {
        let matched = issue_ref.is_match(message);
        if sampled == 0 {
            head_has_ref = matched;
        }
        sampled += 1;
        if matched {
            traced += 1;
        }
    }
    Ok(CommitRefCoverage {
        traced,
        sampled,
        head_has_ref,
    })
}

fn gap_set_tone(current: &BTreeSet<String>, previous: Option<&BTreeSet<String>>) -> HealthStatus {
    if let Some(prev) = previous
        && current.iter().any(|symbol| !prev.contains(symbol))
    {
        return HealthStatus::Error;
    }
    if current.is_empty() || previous.is_some_and(|prev| current.len() < prev.len()) {
        HealthStatus::Ok
    } else {
        HealthStatus::Warn
    }
}

pub(super) fn build_protocol_payload(
    current: &ProtocolCoverage,
    previous: Option<&ProtocolCoverage>,
    refs: &CommitRefCoverage,
) -> WidgetPayload {
    let method_tone = gap_set_tone(
        &current.missing_methods,
        previous.map(|prev| &prev.missing_methods),
    );
    let event_tone = gap_set_tone(
        &current.missing_events,
        previous.map(|prev| &prev.missing_events),
    );
    let trace_tone = if refs.sampled == 0 {
        HealthStatus::Neutral
    } else if refs.traced == refs.sampled {
        HealthStatus::Ok
    } else {
        HealthStatus::Warn
    };
    let has_new_gap = method_tone == HealthStatus::Error || event_tone == HealthStatus::Error;
    let gap_reduced =
        !has_new_gap && previous.is_some_and(|prev| current.missing() < prev.missing());
    let status = if has_new_gap {
        HealthStatus::Error
    } else if (gap_reduced && refs.head_has_ref)
        || (current.missing() == 0 && trace_tone != HealthStatus::Warn)
    {
        HealthStatus::Ok
    } else {
        HealthStatus::Warn
    };

    let missing_methods = current.missing_methods.len();
    let missing_events = current.missing_events.len();
    let documented_methods = current.total_methods.saturating_sub(missing_methods);
    let documented_events = current.total_events.saturating_sub(missing_events);
    let total = current.total();
    let missing = current.missing();
    let documented = total.saturating_sub(missing);
    let doc_pct = if total == 0 {
        100.0
    } else {
        100.0 * documented as f64 / total as f64
    };
    let trace_pct = if refs.sampled == 0 {
        0.0
    } else {
        100.0 * refs.traced as f64 / refs.sampled as f64
    };

    let mut progress_items = vec![WidgetProgressItem {
        label: "RPC methods".into(),
        cur: documented_methods as f64,
        max: current.total_methods as f64,
        tone: Some(method_tone),
    }];
    if current.total_events > 0 {
        progress_items.push(WidgetProgressItem {
            label: "Push events".into(),
            cur: documented_events as f64,
            max: current.total_events as f64,
            tone: Some(event_tone),
        });
    }
    progress_items.push(WidgetProgressItem {
        label: "Commit refs".into(),
        cur: refs.traced as f64,
        max: refs.sampled as f64,
        tone: Some(trace_tone),
    });

    WidgetPayload {
        status,
        badge: Some(format!("{missing} gaps · {trace_pct:.0}% refs")),
        note: Some(
            "OpenRPC vs protocol/client.md and issue refs across the last 100 commits.".into(),
        ),
        kpi: Some(WidgetKpi {
            headline: format!("{doc_pct:.1}%"),
            sub: Some(format!(
                "{missing} doc gaps ({documented}/{total}) · {trace_pct:.1}% refs ({}/{})",
                refs.traced, refs.sampled
            )),
            ..Default::default()
        }),
        progress: Some(WidgetProgress {
            items: progress_items,
        }),
        table: Some(WidgetTable {
            columns: vec![
                "Check".into(),
                "Covered".into(),
                "Total".into(),
                "Gaps".into(),
            ],
            rows: vec![
                vec![
                    "RPC methods".into(),
                    documented_methods.to_string(),
                    current.total_methods.to_string(),
                    missing_methods.to_string(),
                ],
                vec![
                    "Push events".into(),
                    documented_events.to_string(),
                    current.total_events.to_string(),
                    missing_events.to_string(),
                ],
                vec![
                    "Commit refs (last 100)".into(),
                    refs.traced.to_string(),
                    refs.sampled.to_string(),
                    refs.sampled.saturating_sub(refs.traced).to_string(),
                ],
            ],
        }),
        ..Default::default()
    }
}

#[test]
fn crud_resources_end_at_period_or_newline() {
    let (methods, _) = extract_documented_symbols(
        "create/get/list/update/delete methods for resources `team`, `role`. Ignore `other`.\ncreate/get/list/update/delete methods for resources `project`\n`ignored`",
    );
    assert_eq!(methods.len(), 15);
    assert!(methods.contains("team.create"));
    assert!(methods.contains("role.get"));
    assert!(methods.contains("project.delete"));
}
