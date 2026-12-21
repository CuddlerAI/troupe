use super::{CachedPr, Patterns, Provider, Review, native_verdict, summarize};
use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use tokio::task::JoinSet;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryPage {
    nodes: Vec<Value>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Default)]
struct ReviewHistory {
    native: Vec<(String, bool)>,
    comments: Vec<(String, bool)>,
}

impl ReviewHistory {
    fn append(&mut self, row: &Value, patterns: &Patterns) {
        if let Some(pass) = row["state"].as_str().and_then(native_verdict) {
            self.native.push((date(row), pass));
        } else if let Some(pass) = row["body"].as_str().and_then(|body| patterns.verdict(body)) {
            self.comments.push((date(row), pass));
        }
    }

    fn finish(mut self, decision: Option<&str>) -> Option<Review> {
        if self.native.is_empty()
            && let Some(pass) = decision.and_then(native_verdict)
        {
            self.native.push((String::new(), pass));
        }
        if self.native.is_empty() {
            summarize(self.comments, false)
        } else {
            summarize(self.native, true)
        }
    }
}

fn date(row: &Value) -> String {
    row["submittedAt"]
        .as_str()
        .or_else(|| row["createdAt"].as_str())
        .unwrap_or_default()
        .to_owned()
}

impl Provider {
    pub(super) async fn gh_reviews(
        &self,
        records: &mut [CachedPr],
        patterns: &Patterns,
    ) -> Result<()> {
        let pending: Vec<_> = records
            .iter()
            .filter(|pr| pr.review_pending)
            .map(|pr| pr.number)
            .collect();
        let mut jobs = JoinSet::new();
        for numbers in pending.chunks(5) {
            let provider = self.clone();
            let numbers = numbers.to_owned();
            let patterns = patterns.clone();
            jobs.spawn(async move { provider.gh_batch(numbers, &patterns).await });
        }
        while let Some(job) = jobs.join_next().await {
            let mut completed = job?;
            for pr in records.iter_mut() {
                if let Some(history) = completed.remove(&pr.number) {
                    pr.review = history.finish(pr.review_decision.as_deref());
                    pr.review_pending = false;
                    pr.review_decision = None;
                }
            }
        }
        Ok(())
    }

    async fn gh_batch(
        &self,
        numbers: Vec<u64>,
        patterns: &Patterns,
    ) -> BTreeMap<u64, ReviewHistory> {
        let mut pages: BTreeMap<_, _> = numbers
            .into_iter()
            .map(|n| (n, (None, ReviewHistory::default())))
            .collect();
        let mut completed = BTreeMap::new();
        while !pages.is_empty() {
            let query_fields = pages.iter().map(|(number,(cursor,_))| {
                let after = cursor.as_ref().map(|c: &String| format!(",after:{}", Value::String(c.clone()))).unwrap_or_default();
                format!("r{number}:pullRequest(number:{number}){{timelineItems(first:12{after},itemTypes:[ISSUE_COMMENT,PULL_REQUEST_REVIEW]){{nodes{{... on IssueComment{{createdAt body}} ... on PullRequestReview{{submittedAt state body}}}} pageInfo{{endCursor hasNextPage}}}}}}")
            }).collect::<Vec<_>>().join(" ");
            let Some((owner, name)) = self.path.split_once('/') else {
                break;
            };
            let query = format!(
                "query=query($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{query_fields}}}}}"
            );
            let Ok(response) = self.json(&[
                "api", "graphql", "--hostname", &self.host,
                "-f", &query, "-f", &format!("owner={owner}"), "-f", &format!("name={name}"),
                "--jq", r#".data.repository | with_entries(.value |= (.timelineItems | if . == null then null else (.nodes[]?.body |= ((. // "") | split("\n") | map(select(test("\\S"))) | .[0] // "")) end))"#,
            ]).await else { break };
            let mut next = BTreeMap::new();
            for (number, (cursor, mut history)) in pages {
                let page =
                    serde_json::from_value::<HistoryPage>(response[format!("r{number}")].clone());
                let Ok(page) = page else { continue };
                for row in &page.nodes {
                    history.append(row, patterns);
                }
                if !page.page_info.has_next_page {
                    completed.insert(number, history);
                } else if let Some(after) = page.page_info.end_cursor
                    && Some(&after) != cursor.as_ref()
                {
                    next.insert(number, (Some(after), history));
                }
            }
            pages = next;
        }
        completed
    }
}
