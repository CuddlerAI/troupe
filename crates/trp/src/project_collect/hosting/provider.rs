mod github;

use super::{CachedPr, Patterns, Review};
use anyhow::{Context, Result, ensure};
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::Value;
use std::{collections::BTreeMap, env, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::Semaphore,
    task::JoinSet,
    time::{Instant, timeout_at},
};

struct Group(Option<Pid>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

#[derive(Clone)]
pub(super) struct Provider {
    host: String,
    path: String,
    github: bool,
    deadline: Instant,
    slots: Arc<Semaphore>,
}

impl Provider {
    pub(super) async fn new(host: &str, path: &str) -> Self {
        let domain = host.to_ascii_lowercase();
        let mut provider = Self {
            host: host.into(),
            path: path.into(),
            github: domain.starts_with("github.") || domain.ends_with(".ghe.com"),
            deadline: Instant::now() + Duration::from_secs(14),
            slots: Arc::new(Semaphore::new(8)),
        };
        if !provider.github && !domain.starts_with("gitlab.") && path.split('/').count() == 2 {
            provider.github = true;
            provider.github = provider
                .output(&["auth", "status", "--hostname", host])
                .await
                .is_ok();
        }
        provider
    }

    pub(super) fn unavailable(&self) -> &'static str {
        if self.github {
            "GitHub data is unavailable. Check gh credentials and repository access."
        } else {
            "GitLab data is unavailable. Check glab credentials and repository access."
        }
    }

    async fn output(&self, args: &[&str]) -> Result<Vec<u8>> {
        let _permit = timeout_at(self.deadline, self.slots.acquire()).await??;
        ensure!(Instant::now() < self.deadline, "Hosting query timed out");
        let mut command = Command::new(if self.github { "gh" } else { "glab" });
        command.env_clear();
        for key in [
            "PATH",
            "HOME",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "NO_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "no_proxy",
            "all_proxy",
            "SSL_CERT_DIR",
            "SSL_CERT_FILE",
        ] {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
        }
        let (config_var, tokens): (_, &[&str]) = if self.github {
            let scoped = scoped_host("GH_HOST", "github.com", &self.host);
            let tokens = if scoped
                && (self.host.eq_ignore_ascii_case("github.com")
                    || self.host.to_ascii_lowercase().ends_with(".ghe.com"))
            {
                &["GH_TOKEN", "GITHUB_TOKEN"][..]
            } else if scoped {
                &["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"][..]
            } else {
                &[]
            };
            ("GH_CONFIG_DIR", tokens)
        } else {
            let tokens = if scoped_host("GITLAB_HOST", "gitlab.com", &self.host) {
                &["GITLAB_TOKEN", "GITLAB_ACCESS_TOKEN", "OAUTH_TOKEN"][..]
            } else {
                &[]
            };
            ("GLAB_CONFIG_DIR", tokens)
        };
        for key in std::iter::once(config_var).chain(tokens.iter().copied()) {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
        }
        let mut child = command
            .args(args)
            .current_dir("/")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GLAB_PROMPT_DISABLED", "1")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .process_group(0)
            .spawn()?;
        let mut group = Group(child.id().and_then(|id| Pid::from_raw(id as i32)));
        let out = child.stdout.take().context("Missing hosting output")?;
        let result = timeout_at(self.deadline, async {
            let mut data = Vec::new();
            const LIMIT: u64 = 128 * 1024;
            out.take(LIMIT + 1).read_to_end(&mut data).await?;
            if data.len() > LIMIT as usize {
                return Err(std::io::Error::from(std::io::ErrorKind::FileTooLarge).into());
            }
            if !child.wait().await?.success() {
                let status = std::str::from_utf8(&data)
                    .ok()
                    .and_then(|text| text.lines().next())
                    .and_then(|line| line.strip_prefix("HTTP/"))
                    .and_then(|line| line.split_ascii_whitespace().nth(1));
                if args.contains(&"--include") && matches!(status, Some("403" | "404" | "405")) {
                    return Err(std::io::Error::from(std::io::ErrorKind::Unsupported).into());
                }
                anyhow::bail!("Hosting query failed");
            }
            Ok(data)
        })
        .await;
        if matches!(result, Ok(Ok(_))) {
            group.0 = None;
        } else {
            drop(group);
            let _ = child.wait().await;
        }
        result?
    }

    async fn json(&self, args: &[&str]) -> Result<Value> {
        Ok(serde_json::from_slice(&self.output(args).await?)?)
    }

    fn gh_repo(&self) -> String {
        format!("{}/{}", self.host, self.path)
    }
    fn gl_endpoint(&self, suffix: &str) -> String {
        format!("projects/{}/{suffix}", self.path.replace('/', "%2F"))
    }
    async fn gl(&self, suffix: &str) -> Result<Value> {
        self.json(&["api", "--hostname", &self.host, &self.gl_endpoint(suffix)])
            .await
    }

    async fn gl_approved(&self, path: &str) -> Result<bool> {
        let endpoint = self.gl_endpoint(&format!("{path}/approvals"));
        let bytes = match self
            .output(&["api", "--hostname", &self.host, "--include", &endpoint])
            .await
        {
            Ok(bytes) => bytes,
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::Unsupported) =>
            {
                return Ok(false);
            }
            Err(e) => return Err(e),
        };
        let response = std::str::from_utf8(&bytes)?;
        let (_, body) = response
            .split_once("\r\n\r\n")
            .or_else(|| response.split_once("\n\n"))
            .context("Missing approvals response headers")?;
        let approvals: Value = serde_json::from_str(body)?;
        Ok(approvals["approved_by"]
            .as_array()
            .is_some_and(|approvers| approvers.iter().any(|a| a["user"]["id"].as_u64().is_some())))
    }

    async fn gl_page(&self, endpoint: &str, offset: usize, size: &mut usize) -> Result<Vec<Value>> {
        loop {
            let separator = if endpoint.contains('?') { '&' } else { '?' };
            let mut suffix = format!("{endpoint}{separator}per_page={size}");
            if offset > 0 {
                suffix.push_str(&format!("&page={}", offset / *size + 1));
            }
            match self.gl(&suffix).await {
                Ok(value) => return Ok(serde_json::from_value(value)?),
                Err(error)
                    if *size > 1
                        && error
                            .downcast_ref::<std::io::Error>()
                            .is_some_and(|e| e.kind() == std::io::ErrorKind::FileTooLarge) =>
                {
                    *size = if size.is_multiple_of(2) { *size / 2 } else { 1 };
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn gl_sample(&self, endpoint: &str, limit: usize) -> Result<Vec<Value>> {
        let mut size = limit;
        let mut rows = Vec::new();
        while rows.len() < limit {
            let page = self.gl_page(endpoint, rows.len(), &mut size).await?;
            let last = page.len() < size;
            rows.extend(page);
            if last {
                break;
            }
        }
        rows.truncate(limit);
        Ok(rows)
    }

    async fn gh_counts(&self, include_issues: bool) -> Result<Value> {
        let (owner, name) = self
            .path
            .split_once('/')
            .context("Invalid GitHub repository")?;
        let issues = if include_issues {
            "issues(first:1,states:OPEN){totalCount}"
        } else {
            ""
        };
        let query = format!(
            "query=query($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{pullRequests(first:1,states:OPEN){{totalCount}} {issues}}}}}"
        );
        self.json(&[
            "api",
            "graphql",
            "--hostname",
            &self.host,
            "-f",
            &query,
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("name={name}"),
        ])
        .await
    }

    async fn gl_open(&self) -> Result<u64> {
        let text = self
            .output(&[
                "api",
                "--hostname",
                &self.host,
                "--include",
                &self.gl_endpoint("merge_requests?state=opened&per_page=1"),
            ])
            .await?;
        let headers = std::str::from_utf8(&text)?;
        headers
            .lines()
            .take_while(|line| !line.is_empty())
            .filter_map(|line| line.split_once(':'))
            .find(|(header, _)| header.eq_ignore_ascii_case("x-total"))
            .context("Missing GitLab total count")?
            .1
            .trim()
            .parse()
            .map_err(Into::into)
    }

    pub(super) async fn counts(&self, issues: bool) -> (Result<u64>, Result<u64>) {
        if self.github {
            let data = self.gh_counts(issues).await.ok();
            let count = |key: &str| {
                data.as_ref()
                    .and_then(|v| v["data"]["repository"][key]["totalCount"].as_u64())
                    .context("Missing GitHub count")
            };
            return (count("pullRequests"), count("issues"));
        }
        tokio::join!(self.gl_open(), async {
            ensure!(issues, "External issue tracker");
            self.gl("issues_statistics").await?["statistics"]["counts"]["opened"]
                .as_u64()
                .context("Missing issue count")
        })
    }

    pub(super) async fn runs(&self) -> Result<Vec<Value>> {
        if self.github {
            let result = self
                .json(&[
                    "run",
                    "list",
                    "--repo",
                    &self.gh_repo(),
                    "--event",
                    "pull_request",
                    "--limit",
                    "30",
                    "--json",
                    "databaseId,conclusion,createdAt,startedAt,updatedAt,headBranch",
                ])
                .await?;
            return serde_json::from_value(result).map_err(Into::into);
        }
        let pipelines = self.gl_sample("pipelines", 30).await?;
        let mut jobs = JoinSet::new();
        let mut runs = Vec::new();
        for row in &pipelines {
            if !matches!(row["status"].as_str(), Some("success" | "failed")) {
                continue;
            }
            if row["duration"].is_number() {
                runs.push(row.clone());
            } else {
                let id = row["id"].as_u64().context("Missing pipeline ID")?;
                let provider = self.clone();
                let mut listed = row.clone();
                jobs.spawn(async move {
                    if let Ok(Value::Object(details)) =
                        provider.gl(&format!("pipelines/{id}")).await
                    {
                        for (key, value) in details {
                            if !value.is_null() {
                                listed[key] = value;
                            }
                        }
                    }
                    listed
                });
            }
        }
        while let Some(job) = jobs.join_next().await {
            runs.push(job?);
        }
        runs.sort_by_key(|run| std::cmp::Reverse(run["id"].as_u64()));
        Ok(runs)
    }

    async fn gh_window(&self, since: Option<&str>) -> Result<Vec<Value>> {
        let mut filter = since
            .map(|date| format!(" merged:>={date}"))
            .unwrap_or_default();
        let mut candidates = BTreeMap::new();
        loop {
            let value = self
                .json(&[
                    "pr",
                    "list",
                    "--repo",
                    &self.gh_repo(),
                    "--state",
                    "merged",
                    "--limit",
                    "30",
                    "--json",
                    "number,createdAt,mergedAt,updatedAt,reviewDecision",
                    "--search",
                    &format!("sort:updated-desc{filter}"),
                ])
                .await?;
            let page: Vec<Value> = serde_json::from_value(value)?;
            let full = page.len() == 30;
            let oldest_update = page
                .last()
                .and_then(|row| row["updatedAt"].as_str())
                .map(str::to_owned);
            for row in page {
                let number = row["number"].as_u64().context("Missing PR number")?;
                let merged = row["mergedAt"]
                    .as_str()
                    .context("Missing merge time")?
                    .to_owned();
                candidates.insert((merged, number), row);
            }
            while candidates.len() > 20 {
                candidates.pop_first();
            }
            if !full {
                break;
            }
            let cutoff = &candidates
                .first_key_value()
                .context("Missing PR window")?
                .0
                .0;
            if oldest_update.as_deref().context("Missing update time")? <= cutoff.as_str() {
                break;
            }
            let next = format!(" merged:>{cutoff}");
            ensure!(
                next != filter,
                "Could not resolve latest merged pull requests"
            );
            filter = next;
        }
        Ok(candidates.into_values().rev().collect())
    }

    async fn list(&self, since: Option<&str>) -> Result<Vec<Value>> {
        if self.github {
            return self.gh_window(since).await;
        }
        let mut endpoint = "merge_requests?state=merged&order_by=merged_at&sort=desc".to_owned();
        if let Some(date) = since {
            let encoded: String = url::form_urlencoded::byte_serialize(date.as_bytes()).collect();
            endpoint.push_str(&format!("&updated_after={encoded}"));
        }
        self.gl_sample(&endpoint, 20).await
    }

    pub(super) async fn pull_requests(
        &self,
        since: Option<&str>,
        cached: &[CachedPr],
        patterns: Option<&Patterns>,
    ) -> Result<Vec<CachedPr>> {
        let rows = self.list(since).await?;
        let mut window: BTreeMap<_, _> = cached.iter().map(|pr| (pr.number, pr.clone())).collect();
        for row in rows.into_iter().take(20) {
            let number = row[if self.github { "number" } else { "iid" }]
                .as_u64()
                .context("Missing PR number")?;
            if window.contains_key(&number) {
                continue;
            }
            let created = string(&row, "createdAt", "created_at")?.to_owned();
            let merged = string(&row, "mergedAt", "merged_at")?.to_owned();
            if since.is_some_and(|date| merged.as_str() < date) {
                continue;
            }
            window.insert(
                number,
                CachedPr {
                    number,
                    merged_at: merged,
                    created_at: created,
                    review: None,
                    review_pending: true,
                    review_decision: row["reviewDecision"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                },
            );
        }
        let mut records: Vec<_> = window.into_values().collect();
        records
            .sort_unstable_by(|a, b| b.merged_at.cmp(&a.merged_at).then(b.number.cmp(&a.number)));
        records.truncate(20);
        if let Some(patterns) = patterns {
            if self.github {
                self.gh_reviews(&mut records, patterns).await?;
                return Ok(records);
            }
            let mut jobs = JoinSet::new();
            for (index, pr) in records
                .iter()
                .enumerate()
                .filter(|(_, pr)| pr.review_pending)
            {
                let provider = self.clone();
                let patterns = patterns.clone();
                let number = pr.number;
                jobs.spawn(async move { (index, provider.gl_review(number, &patterns).await) });
            }
            while let Some(job) = jobs.join_next().await {
                let (index, result) = job?;
                if let Ok(review) = result {
                    let pr = &mut records[index];
                    pr.review = review;
                    pr.review_pending = false;
                    pr.review_decision = None;
                }
            }
        }
        Ok(records)
    }

    async fn gl_review(&self, number: u64, patterns: &Patterns) -> Result<Option<Review>> {
        let path = format!("merge_requests/{number}");
        let approved = self.gl_approved(&path).await?;
        let mut native = Vec::new();
        let mut comments = Vec::new();
        let mut offset = 0;
        let mut size = 100;
        let endpoint = format!("{path}/notes?sort=asc&order_by=created_at");
        loop {
            let rows = self.gl_page(&endpoint, offset, &mut size).await?;
            for row in &rows {
                let body = row["body"].as_str().unwrap_or_default();
                let date = row["created_at"].as_str().unwrap_or_default().to_owned();
                if row["system"].as_bool() == Some(true) {
                    match body {
                        "approved this merge request" => native.push((date, true)),
                        "requested changes" | "requested changes on this merge request" => {
                            native.push((date, false))
                        }
                        _ => {}
                    }
                } else if let Some(pass) = patterns.verdict(body) {
                    comments.push((date, pass));
                }
            }
            if rows.len() < size {
                break;
            }
            offset += rows.len();
        }
        if native.is_empty() && approved {
            native.push((String::new(), true));
        }
        if !native.is_empty() {
            return Ok(summarize(native, true));
        }
        Ok(summarize(comments, false))
    }
}

pub(super) fn string<'a>(row: &'a Value, github: &str, gitlab: &str) -> Result<&'a str> {
    row[github]
        .as_str()
        .or_else(|| row[gitlab].as_str())
        .context("Missing hosting timestamp")
}

fn scoped_host(variable: &str, default: &str, host: &str) -> bool {
    let setting = env::var(variable).unwrap_or_else(|_| default.into());
    let address = setting
        .strip_prefix("https://")
        .or_else(|| setting.strip_prefix("http://"))
        .unwrap_or(&setting);
    address.trim_end_matches('/').eq_ignore_ascii_case(host)
}

fn native_verdict(state: &str) -> Option<bool> {
    match state {
        "APPROVED" => Some(true),
        "CHANGES_REQUESTED" => Some(false),
        _ => None,
    }
}

fn summarize<T: Ord>(mut verdicts: Vec<(T, bool)>, native: bool) -> Option<Review> {
    verdicts.sort_by(|a, b| a.0.cmp(&b.0));
    Some(Review {
        native,
        first_pass: verdicts.first()?.1,
        rounds: verdicts.len(),
    })
}
