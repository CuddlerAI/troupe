mod process;

use crate::board::{contains_sensitive_value, scrub};
use anyhow::{Result, ensure};
pub(crate) use process::deadline;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{borrow::Cow, path::Path};
use troupe_contract::project_board::{
    CollectorDiagnostic, CollectorFailure, CollectorSpec, HealthStatus, WidgetMode, WidgetPayload,
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CollectionOutcome {
    pub payload: Option<WidgetPayload>,
    pub diagnostic: Option<CollectorDiagnostic>,
    pub truncated: bool,
}

impl CollectionOutcome {
    fn failure(
        kind: CollectorFailure,
        exit_code: Option<i32>,
        stderr_tail: String,
        missing_fields: Vec<String>,
        truncated: bool,
    ) -> Self {
        Self {
            payload: None,
            diagnostic: Some(CollectorDiagnostic {
                kind,
                exit_code,
                stderr_tail,
                missing_fields,
                truncated,
            }),
            truncated,
        }
    }

    pub(crate) fn unavailable() -> Self {
        Self::failure(
            CollectorFailure::NonZeroExit,
            None,
            "Collector could not start or return a result.".into(),
            vec![],
            false,
        )
    }

    fn blocked(exit_code: Option<i32>, truncated: bool) -> Self {
        Self::failure(
            CollectorFailure::CredentialBlocked,
            exit_code,
            "[redacted]".into(),
            vec![],
            truncated,
        )
    }

    pub(crate) fn from_remote(raw: &[u8], modes: &[WidgetMode]) -> Result<Self> {
        let value: Value = serde_json::from_slice(raw)?;
        if contains_sensitive_value(&value)
            || crate::config::portable_scan::contains_credentials(&value.to_string())
        {
            return Ok(Self::blocked(None, value["truncated"] == true));
        }
        let outcome: Self = serde_json::from_value(value.clone())?;
        match (&outcome.payload, &outcome.diagnostic) {
            (Some(_), None) => {
                ensure!(
                    missing(&value["payload"], modes).is_empty(),
                    "Invalid collector shape"
                );
            }
            (None, Some(d)) => {
                ensure!(
                    outcome.truncated == d.truncated && d.stderr_tail.len() <= 1024,
                    "Invalid collector diagnostic"
                );
            }
            _ => anyhow::bail!("Invalid collector outcome"),
        }
        Ok(outcome)
    }
}

fn shape(mode: &WidgetMode) -> &'static str {
    match mode {
        WidgetMode::Kpi => "kpi",
        WidgetMode::Progress => "progress",
        WidgetMode::Line | WidgetMode::Bar => "series",
        WidgetMode::Table => "table",
        WidgetMode::Heatmap => "heatmap",
    }
}

fn missing(value: &Value, modes: &[WidgetMode]) -> Vec<String> {
    let mut fields = Vec::new();
    for key in std::iter::once("status").chain(modes.iter().map(shape)) {
        if value[key].is_null() && !fields.iter().any(|f| f == key) {
            fields.push(key.to_owned());
        }
    }
    for (key, required, array, entries) in [
        ("kpi", &["headline"][..], "", &[][..]),
        ("progress", &["items"], "items", &["label", "cur", "max"]),
        ("series", &["points"], "points", &["x", "y"]),
        ("table", &["columns", "rows"], "", &[]),
        ("heatmap", &["cols", "rows"], "rows", &["name", "vals"]),
    ] {
        if let Some(item) = value.get(key).filter(|item| !item.is_null()) {
            for &name in required {
                if item[name].is_null() {
                    fields.push(format!("{key}.{name}"));
                }
            }
            if let Some(rows) = item[array].as_array() {
                for (i, row) in rows.iter().enumerate() {
                    for &name in entries {
                        if row[name].is_null() && fields.len() < 64 {
                            fields.push(format!("{key}.{array}[{i}].{name}"));
                        }
                    }
                    if matches!(key, "progress" | "series")
                        && let Some(tone) = row.get("tone").filter(|tone| !tone.is_null())
                        && serde_json::from_value::<HealthStatus>(tone.clone()).is_err()
                        && fields.len() < 64
                    {
                        fields.push(format!("{key}.{array}[{i}].tone"));
                    }
                    if key == "series"
                        && !row["stack"].is_null()
                        && !row["stack"]
                            .as_f64()
                            .is_some_and(|n| n.is_finite() && n >= 0.0)
                        && fields.len() < 64
                    {
                        fields.push(format!("series.points[{i}].stack"));
                    }
                }
            }
        }
    }
    fields
}

fn without_sgr(text: &str) -> Cow<'_, str> {
    if !text.contains("\x1b[") {
        return Cow::Borrowed(text);
    }
    let mut clean = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((prefix, sequence)) = rest.split_once("\x1b[") {
        clean.push_str(prefix);
        let codes =
            sequence.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, ';' | ':'));
        if let Some(after) = codes.strip_prefix('m') {
            rest = after;
        } else {
            clean.push_str("\x1b[");
            rest = sequence;
        }
    }
    clean.push_str(rest);
    Cow::Owned(clean)
}

fn credential_variable(name: &str) -> bool {
    let suffix = name.rsplit('_').next().unwrap_or(name);
    ["KEY", "TOKEN", "SECRET", "PASSWORD"]
        .iter()
        .any(|kind| suffix.eq_ignore_ascii_case(kind))
}

fn contains_credentials(text: &str, protected: &[String]) -> bool {
    crate::config::portable_scan::contains_credentials(text)
        || protected.iter().any(|secret| text.contains(secret))
        || text.split_whitespace().any(|word| {
            word.split_once('=').is_some_and(|(name, value)| {
                let name = name.trim_start_matches(['$', '"', '\'']);
                crate::plugin::identifier(name) && credential_variable(name) && !value.is_empty()
            })
        })
}

fn assess(out: process::Capture, modes: &[WidgetMode], protected: &[String]) -> CollectionOutcome {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let truncated = out.stdout_truncated() || out.stderr.truncated();
    let exit_code = out.status.and_then(|status| status.code());
    if out.stderr.blocked(protected) || contains_credentials(&stdout, protected) {
        return CollectionOutcome::blocked(exit_code, truncated);
    }
    let mut tail = without_sgr(&out.stderr.tail()).into_owned();
    scrub(&mut tail);
    let failed =
        |kind, fields| CollectionOutcome::failure(kind, exit_code, tail.clone(), fields, truncated);
    let Some(status) = out.status else {
        return failed(CollectorFailure::Timeout, vec![]);
    };
    if !status.success() {
        return failed(CollectorFailure::NonZeroExit, vec![]);
    }
    if out.stdout_truncated() {
        return failed(CollectorFailure::InvalidJson, vec![]);
    }
    let Ok(value) = serde_json::from_slice::<Value>(&out.stdout) else {
        return failed(CollectorFailure::InvalidJson, vec![]);
    };
    let normalized = value.to_string();
    if contains_sensitive_value(&value)
        || crate::config::portable_scan::contains_credentials(&normalized)
        || protected.iter().any(|secret| {
            let encoded = Value::String(secret.clone()).to_string();
            normalized.contains(&encoded[1..encoded.len() - 1])
        })
    {
        return CollectionOutcome::blocked(exit_code, truncated);
    }
    let fields = missing(&value, modes);
    if fields.is_empty()
        && let Ok(payload) = serde_json::from_slice::<WidgetPayload>(&out.stdout)
    {
        return CollectionOutcome {
            payload: Some(payload),
            diagnostic: None,
            truncated,
        };
    }
    failed(CollectorFailure::SchemaMismatch, fields)
}

pub(crate) fn run(repository: &Path, spec: &str, modes: &str) -> Result<()> {
    let spec: CollectorSpec = serde_json::from_str(spec)?;
    let modes: Vec<WidgetMode> = serde_json::from_str(modes)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let protected: Vec<_> = spec
        .env_allowlist
        .iter()
        .filter(|name| credential_variable(name))
        .filter_map(|name| std::env::var(name).ok())
        .flat_map(|value| {
            value
                .lines()
                .filter(|line| line.len() >= 8)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect();
    let result = match runtime.block_on(process::execute(repository, &spec, &protected)) {
        Ok(output) => assess(output, &modes, &protected),
        Err(_) => CollectionOutcome::unavailable(),
    };
    serde_json::to_writer(std::io::stdout().lock(), &result)?;
    Ok(())
}
