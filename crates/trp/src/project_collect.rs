pub(crate) mod hosting;
mod protocol;
mod troupe;

use crate::prepare::repository_git;
use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader},
    path::Path,
    process::Stdio,
};
use troupe_contract::project_board::{
    HeatmapRow, WidgetHeatmap, WidgetKpi, WidgetPayload, WidgetPoint, WidgetSeries, WidgetTable,
};

pub(crate) const HEATMAP: &str = "builtin:module-heatmap";
pub(crate) const LOCALITY: &str = "builtin:change-locality";
pub(crate) const CHURN: &str = "builtin:churn-files";
pub(crate) const CORE_GIT_BUILTINS: [&str; 3] = [HEATMAP, LOCALITY, CHURN];
pub(crate) use protocol::PROTOCOL_TRACE;
pub(crate) use troupe::{
    DEBT_OVERVIEW, DEBT_TREND, DebtTrendPoint, OPTIONAL_TROUPE_BUILTINS, build_debt_trend_payload,
    merge_debt_history,
};

pub(crate) fn is_optional_troupe_builtin(id: &str) -> bool {
    OPTIONAL_TROUPE_BUILTINS.contains(&id)
}

pub(crate) fn is_git_builtin(id: &str) -> bool {
    CORE_GIT_BUILTINS.contains(&id) || is_optional_troupe_builtin(id)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Collection {
    pub commit_sha: Option<String>,
    pub widgets: BTreeMap<String, WidgetPayload>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub debt_history: Vec<DebtTrendPoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub first_parent_shas: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub debt_history_complete: bool,
}

pub(super) fn run_hosting(input: &str) -> Result<()> {
    let request = serde_json::from_str(input)?;
    let metrics = hosting::collect(&request)?;
    Ok(serde_json::to_writer(std::io::stdout().lock(), &metrics)?)
}

pub(super) fn run(repo: &Path, branch: &str, head_only: bool) -> Result<()> {
    let commit_sha = integration_head(repo, branch)?;
    let (widgets, debt_history, first_parent_shas, debt_history_complete) =
        match (head_only, &commit_sha) {
            (true, _) => (BTreeMap::new(), Vec::new(), Vec::new(), false),
            (false, Some(sha)) => {
                let mut widgets = metrics(repo, sha)?;
                let extra = troupe::collect(repo, sha)?;
                widgets.extend(extra.widgets);
                (
                    widgets,
                    extra.debt_history,
                    extra.first_parent_shas,
                    extra.debt_history_complete,
                )
            }
            (false, None) => (
                CORE_GIT_BUILTINS
                    .into_iter()
                    .map(|key| {
                        (
                            key.to_owned(),
                            WidgetPayload {
                                note: Some(
                                    "No integration history yet. Check the branch or fetch its commits."
                                        .into(),
                                ),
                                ..Default::default()
                            },
                        )
                    })
                    .collect(),
                Vec::new(),
                Vec::new(),
                false,
            ),
        };
    serde_json::to_writer(
        std::io::stdout().lock(),
        &Collection {
            commit_sha,
            widgets,
            debt_history,
            first_parent_shas,
            debt_history_complete,
        },
    )?;
    Ok(())
}

fn integration_head(repo: &Path, branch: &str) -> Result<Option<String>> {
    let refs = if branch.is_empty() {
        vec!["HEAD".to_owned()]
    } else {
        ensure!(
            repository_git(repo)
                .args(["check-ref-format", &format!("refs/heads/{branch}")])
                .status()?
                .success(),
            "Invalid integration branch"
        );
        vec![
            format!("refs/remotes/origin/{branch}"),
            format!("refs/heads/{branch}"),
        ]
    };
    for reference in refs {
        let output = repository_git(repo)
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &format!("{reference}^{{commit}}"),
            ])
            .env("GIT_NO_LAZY_FETCH", "1")
            .output()?;
        if output.status.success() {
            return Ok(Some(String::from_utf8(output.stdout)?.trim().to_owned()));
        }
        ensure!(
            output.status.code() == Some(1),
            "Could not read integration ref"
        );
    }
    Ok(None)
}

#[derive(Default)]
struct Locality {
    commits: u64,
    modules: u64,
    scattered: u64,
}

impl Locality {
    fn record(&mut self, modules: usize) {
        self.commits += 1;
        self.modules += modules as u64;
        self.scattered += u64::from(modules >= 3);
    }

    fn mean(&self) -> f64 {
        (self.modules as f64 * 100.0 / self.commits as f64).round() / 100.0
    }

    fn rate(&self) -> String {
        format!(
            "{:.1}%",
            100.0 * self.scattered as f64 / self.commits as f64
        )
    }
}

fn source_module(path: &str) -> Option<&str> {
    let (parent, file) = path.rsplit_once('/').unwrap_or(("<root>", path));
    let (stem, extension) = file.rsplit_once('.')?;
    let source_extensions = [
        "c", "cc", "cpp", "h", "hpp", "cs", "go", "java", "jsx", "js", "ts", "tsx", "mjs", "cjs",
        "kt", "kts", "lua", "m", "mm", "php", "py", "rb", "rs", "scala", "swift", "dart", "ex",
        "exs", "vue", "svelte", "zig", "hs", "clj", "html", "css", "scss", "sass", "sql",
    ];
    if !source_extensions.contains(&extension) {
        return None;
    }
    let excluded_dirs = [
        "doc",
        "docs",
        "test",
        "tests",
        "__tests__",
        "spec",
        "fixtures",
        "generated",
        "vendor",
        "node_modules",
        "target",
        "dist",
        "build",
        "scripts",
        "tools",
        "examples",
        "bench",
        "benches",
    ];
    let non_source = parent
        .split('/')
        .any(|dir| dir.starts_with('.') || excluded_dirs.contains(&dir));
    (!non_source
        && !file.starts_with("test_")
        && !file.contains(".test.")
        && !file.contains(".spec.")
        && !stem.ends_with("_test"))
    .then_some(parent)
}

struct History {
    weeks: Vec<String>,
    heat: BTreeMap<String, [u64; 6]>,
    weekly: BTreeMap<String, Locality>,
    total: Locality,
    files: BTreeMap<String, u64>,
}

impl History {
    fn read(repo: &Path, sha: &str) -> Result<Self> {
        let dates = Connection::open_in_memory()?;
        let current: String =
            dates.query_row("SELECT date('now','-6 days','weekday 1')", [], |r| r.get(0))?;
        let mut range = dates.prepare("SELECT date(?1,?2)")?;
        let weeks: Vec<String> = (0..6)
            .rev()
            .map(|i| range.query_row([&current, &format!("-{} days", i * 7)], |r| r.get(0)))
            .collect::<rusqlite::Result<_>>()?;
        let mut monday = dates.prepare("SELECT date(?1,'unixepoch','-6 days','weekday 1')")?;
        let mut history = Self {
            weeks,
            heat: BTreeMap::new(),
            weekly: BTreeMap::new(),
            total: Locality::default(),
            files: BTreeMap::new(),
        };

        let since = format!("--since={}T00:00:00Z", history.weeks[0]);
        for_each_commit(repo, sha, &since, |timestamp, paths| {
            let week: String = monday.query_row([timestamp], |r| r.get(0))?;
            if let Some(column) = history.weeks.iter().position(|key| *key == week) {
                let touched: BTreeSet<_> = paths
                    .iter()
                    .map(|path| path.split_once('/').map_or("<root>", |(top, _)| top))
                    .collect();
                for top in touched {
                    history.heat.entry(top.to_owned()).or_default()[column] += 1;
                }
            }
            Ok(())
        })?;

        for_each_commit(repo, sha, "--max-count=100", |timestamp, paths| {
            let mut modules = BTreeSet::new();
            for path in paths {
                *history.files.entry(path.clone()).or_default() += 1;
                if let Some(module) = source_module(path) {
                    modules.insert(module);
                }
            }
            if !modules.is_empty() {
                let week: String = monday.query_row([timestamp], |r| r.get(0))?;
                history.total.record(modules.len());
                history
                    .weekly
                    .entry(week)
                    .or_default()
                    .record(modules.len());
            }
            Ok(())
        })?;
        Ok(history)
    }

    fn heatmap(&self) -> WidgetPayload {
        let rows: Vec<_> = self
            .heat
            .iter()
            .map(|(name, vals)| HeatmapRow {
                name: name.clone(),
                vals: vals.iter().copied().map(Into::into).collect(),
            })
            .collect();
        let table = WidgetTable {
            columns: std::iter::once("Directory".into())
                .chain(self.weeks.iter().cloned())
                .collect(),
            rows: rows
                .iter()
                .map(|row| {
                    std::iter::once(row.name.clone())
                        .chain(row.vals.iter().map(ToString::to_string))
                        .collect()
                })
                .collect(),
        };
        WidgetPayload {
            note: Some(
                if rows.is_empty() {
                    "No directory changes in the current or previous five UTC weeks."
                } else {
                    "First-parent commits per top-level directory over six UTC weeks, including this week."
                }
                .into(),
            ),
            heatmap: Some(WidgetHeatmap {
                cols: self.weeks.clone(),
                rows,
            }),
            table: Some(table),
            ..Default::default()
        }
    }

    fn locality(&self) -> WidgetPayload {
        if self.total.commits == 0 {
            return WidgetPayload {
                note: Some("No application source changes in the last 100 commits.".into()),
                ..Default::default()
            };
        }
        let mut rows = Vec::new();
        let mut points = Vec::new();
        for (week, summary) in &self.weekly {
            points.push(WidgetPoint {
                x: week.clone(),
                y: summary.mean(),
                ..Default::default()
            });
            rows.push(vec![
                week.clone(),
                format!("{:.2}", summary.mean()),
                summary.rate(),
                summary.commits.to_string(),
            ]);
        }
        let note = if self.weekly.len() < 2 {
            "Only one week of source changes. More history will show the trend."
        } else {
            "Modules are directories with changed application source. Scatter counts commits touching three or more modules."
        };
        WidgetPayload {
            badge: Some(format!("{} scatter", self.total.rate())),
            note: Some(note.into()),
            kpi: Some(WidgetKpi {
                headline: format!("{:.2}", self.total.mean()),
                sub: Some(format!(
                    "{} scatter across {} source commits",
                    self.total.rate(),
                    self.total.commits
                )),
                ..Default::default()
            }),
            series: Some(WidgetSeries {
                unit: Some("modules per commit".into()),
                points,
                ..Default::default()
            }),
            table: Some(WidgetTable {
                columns: vec![
                    "Week".into(),
                    "Modules per commit".into(),
                    "Scatter".into(),
                    "Source commits".into(),
                ],
                rows,
            }),
            ..Default::default()
        }
    }

    fn churn(&self) -> WidgetPayload {
        let mut counts: Vec<_> = self.files.iter().collect();
        counts.sort_by(|(file, a), (other, b)| b.cmp(a).then_with(|| file.cmp(other)));
        counts.truncate(10);
        WidgetPayload {
            note: Some(
                if counts.is_empty() {
                    "No changed files in the sampled history."
                } else {
                    "Files ranked by commit count in the last 100 first-parent commits."
                }
                .into(),
            ),
            table: Some(WidgetTable {
                columns: vec!["File".into(), "Commits".into()],
                rows: counts
                    .iter()
                    .map(|(path, count)| vec![path.to_string(), count.to_string()])
                    .collect(),
            }),
            series: Some(WidgetSeries {
                unit: Some("commits".into()),
                points: counts
                    .into_iter()
                    .map(|(path, count)| WidgetPoint {
                        x: path.to_owned(),
                        y: *count as f64,
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }
}

fn for_each_commit(
    repo: &Path,
    sha: &str,
    range: &str,
    visit: impl FnMut(i64, &[String]) -> Result<()>,
) -> Result<()> {
    let mut git = repository_git(repo)
        .args([
            "log",
            "--first-parent",
            range,
            "--raw",
            "--no-abbrev",
            "-z",
            "--format=C%ct",
            "--no-color",
            "--no-decorate",
            "--no-notes",
            "--no-show-signature",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            sha,
            "--",
        ])
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = git.stdout.take().context("Missing git output")?;
    let result = read_commits(BufReader::new(stdout), visit);
    if result.is_err() {
        let _ = git.kill();
    }
    let status = git.wait()?;
    result?;
    ensure!(status.success(), "Could not read Git commit history");
    Ok(())
}

fn read_commits(
    records: impl BufRead,
    mut visit: impl FnMut(i64, &[String]) -> Result<()>,
) -> Result<()> {
    let mut fields = records.split(0);
    let mut timestamp = None;
    let mut paths = Vec::new();
    while let Some(field) = fields.next() {
        let field = field?;
        if let Some(seconds) = field.strip_prefix(b"C") {
            if let Some(previous) = timestamp {
                visit(previous, &paths)?;
                paths.clear();
            }
            timestamp = Some(std::str::from_utf8(seconds)?.parse()?);
        } else if !field.is_empty() {
            ensure!(
                field.trim_ascii_start().starts_with(b":"),
                "Invalid raw diff header"
            );
            let path = fields.next().context("Missing raw diff path")??;
            paths.push(String::from_utf8_lossy(&path).into_owned());
        }
    }
    if let Some(last) = timestamp {
        visit(last, &paths)?;
    }
    Ok(())
}

fn metrics(repo: &Path, sha: &str) -> Result<BTreeMap<String, WidgetPayload>> {
    let history = History::read(repo, sha)?;
    Ok(BTreeMap::from([
        (HEATMAP.into(), history.heatmap()),
        (LOCALITY.into(), history.locality()),
        (CHURN.into(), history.churn()),
    ]))
}
