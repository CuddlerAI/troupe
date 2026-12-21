mod metrics;
mod provider;

use anyhow::{Result, ensure};
use provider::Provider;
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use troupe_contract::project_board::WidgetPayload;

pub(crate) const CI: &str = "builtin:ci-health";
pub(crate) const FIRST_PASS: &str = "builtin:pr-first-pass";
pub(crate) const CADENCE: &str = "builtin:pr-cadence";
pub(crate) const ISSUES: &str = "builtin:open-issues";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewRules {
    pub pass_pattern: Option<String>,
    pub fail_pattern: Option<String>,
}

#[derive(Clone)]
struct Patterns {
    pass: Regex,
    fail: Regex,
}

impl ReviewRules {
    fn compile(&self) -> Result<Patterns> {
        Ok(Patterns {
            pass: Regex::new(
                self.pass_pattern
                    .as_deref()
                    .unwrap_or("^(Pass|LGTM|Approved)"),
            )?,
            fail: Regex::new(
                self.fail_pattern
                    .as_deref()
                    .unwrap_or("^(Fail|Returned|Rejected|Denied|Changes Requested)"),
            )?,
        })
    }
}

impl Patterns {
    fn verdict(&self, body: &str) -> Option<bool> {
        let first = body.lines().map(str::trim).find(|line| !line.is_empty())?;
        if self.fail.is_match(first) {
            Some(false)
        } else {
            self.pass.is_match(first).then_some(true)
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedPr {
    pub number: u64,
    pub merged_at: String,
    created_at: String,
    review: Option<Review>,
    #[serde(default)]
    review_pending: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    review_decision: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Review {
    native: bool,
    first_pass: bool,
    rounds: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostingRequest {
    pub host: String,
    pub path: String,
    pub include_issues: bool,
    #[serde(default)]
    pub rules: ReviewRules,
    #[serde(default)]
    pub cached: Vec<CachedPr>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostingResult {
    pub widgets: BTreeMap<String, WidgetPayload>,
    pub fresh: Vec<CachedPr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retry_widgets: Vec<String>,
}

pub(crate) fn collect(request: &HostingRequest) -> Result<HostingResult> {
    let address = format!("https://{}/{}", request.host, request.path);
    ensure!(
        crate::delivery_probe::remote(&address)
            .is_some_and(|(host, path)| host == request.host && path == request.path),
        "Invalid hosting repository"
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(assemble(request))
}

fn neutral(note: &str) -> WidgetPayload {
    WidgetPayload {
        note: Some(note.into()),
        ..Default::default()
    }
}

async fn assemble(request: &HostingRequest) -> Result<HostingResult> {
    let provider = Provider::new(&request.host, &request.path).await;
    let patterns = request.rules.compile().ok();
    let since = request.cached.iter().map(|pr| pr.merged_at.as_str()).max();
    let (ci, prs, counts) = tokio::join!(
        provider.runs(),
        provider.pull_requests(since, &request.cached, patterns.as_ref()),
        provider.counts(request.include_issues)
    );
    let mut retry_widgets = Vec::new();
    let mut unavailable = |id: &str, reason: &str| {
        retry_widgets.push(id.to_owned());
        neutral(reason)
    };
    let ci = ci
        .and_then(metrics::ci)
        .unwrap_or_else(|_| unavailable(CI, provider.unavailable()));
    let mut widgets = BTreeMap::from([(CI.into(), ci)]);
    let (open, issues) = counts;
    let mut fresh = Vec::new();
    let (review, cadence) = if let Ok(records) = prs {
        let all: Vec<_> = records.iter().collect();
        let cadence = open
            .and_then(|n| metrics::cadence(&all, n))
            .unwrap_or_else(|_| unavailable(CADENCE, provider.unavailable()));
        let review = if patterns.is_none() {
            neutral("The project review patterns are invalid. Check the widget overrides.")
        } else if all.iter().any(|pr| pr.review_pending) {
            unavailable(
                FIRST_PASS,
                "Could not read all pull request reviews. Incomplete reviews will be retried on refresh.",
            )
        } else {
            metrics::first_pass(&all)
        };
        fresh = records
            .into_iter()
            .filter(|pr| {
                !request
                    .cached
                    .iter()
                    .any(|old| old.number == pr.number && !old.review_pending)
            })
            .collect();
        (review, cadence)
    } else {
        (
            unavailable(FIRST_PASS, provider.unavailable()),
            unavailable(CADENCE, provider.unavailable()),
        )
    };
    widgets.insert(FIRST_PASS.into(), review);
    widgets.insert(CADENCE.into(), cadence);
    if request.include_issues {
        widgets.insert(
            ISSUES.into(),
            issues
                .map(metrics::issues)
                .unwrap_or_else(|_| unavailable(ISSUES, provider.unavailable())),
        );
    }
    Ok(HostingResult {
        widgets,
        fresh,
        retry_widgets,
    })
}
