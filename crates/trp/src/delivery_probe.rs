use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::Path,
    process::{Command, Stdio},
};
use troupe_contract::domain::CiStatus;

pub fn remote(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    let (host, path) = if let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    {
        rest.split_once('/')?
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        (host.split_once(':').map_or(host, |(h, _)| h), path)
    } else {
        let (authority, path) = url.split_once(':')?;
        (authority.rsplit_once('@')?.1, path)
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let segments: Vec<_> = path.split('/').collect();
    let valid_host = !host.is_empty()
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'));
    let valid_path = segments.len() >= 2
        && segments.iter().all(|s| {
            !s.is_empty()
                && !s.starts_with(['-', '.'])
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        });
    (valid_host && valid_path).then(|| (host.to_owned(), path.to_owned()))
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Gh,
    Glab,
}

fn run(tool: Tool, args: &[String]) -> io::Result<std::process::Output> {
    Command::new(match tool {
        Tool::Gh => "gh",
        Tool::Glab => "glab",
    })
    .args(args)
    .stdin(Stdio::null())
    .env("GH_PROMPT_DISABLED", "1")
    .env("GLAB_PROMPT_DISABLED", "1")
    .env("NO_COLOR", "1")
    .output()
}

fn list_json(tool: Tool, args: &[String]) -> io::Result<Result<Value>> {
    let output = run(tool, args)?;
    Ok(if output.status.success() {
        serde_json::from_slice(&output.stdout).context("Cannot parse PR list from hosting provider")
    } else {
        Err(anyhow::anyhow!("Cannot list PRs"))
    })
}

const FIELDS: &str = "number,url,state,headRefName,headRefOid,baseRefName,mergedAt,closedAt,mergeCommit,isCrossRepository";

fn github_rows(
    fields: &str,
    checks: bool,
    query: impl Fn(&str) -> io::Result<Result<Value>>,
) -> io::Result<Result<Value>> {
    if checks
        && let Ok(rows) = query(&format!("{fields},statusCheckRollup"))?
        && rows.is_array()
    {
        return Ok(Ok(rows));
    }
    query(fields)
}

fn by_number(
    tool: Tool,
    host: &str,
    path: &str,
    number: &str,
    closing: bool,
) -> io::Result<Result<Value>> {
    let query = |args: &[String]| {
        Ok(list_json(tool, args)?.and_then(|row| {
            ensure!(row.is_object(), "Cannot verify delivery PR #{number}");
            Ok(json!([row]))
        }))
    };
    match tool {
        Tool::Gh => github_rows(FIELDS, !closing, |fields| {
            query(&[
                "pr".into(),
                "view".into(),
                number.into(),
                "-R".into(),
                format!("{host}/{path}"),
                "--json".into(),
                fields.into(),
            ])
        }),
        Tool::Glab => query(&[
            "api".into(),
            "--hostname".into(),
            host.into(),
            format!("projects/{}/merge_requests/{number}", encode(path)),
        ]),
    }
}

fn list(
    tool: Tool,
    host: &str,
    path: &str,
    branch: Option<&str>,
    closing: bool,
    limit: usize,
) -> io::Result<Result<Value>> {
    match tool {
        Tool::Gh => {
            let query = |fields: &str| {
                let mut args = vec![
                    "pr".into(),
                    "list".into(),
                    "-R".into(),
                    format!("{host}/{path}"),
                    "--state".into(),
                    "all".into(),
                    "--json".into(),
                    fields.into(),
                ];
                match branch {
                    Some(branch) => args.extend([
                        "--head".into(),
                        branch.into(),
                        "--limit".into(),
                        limit.to_string(),
                    ]),
                    None => args.extend(["--limit".into(), "1".into()]),
                }
                list_json(tool, &args)
            };
            let fields = if branch.is_some() {
                FIELDS
            } else {
                "number,url,state,headRefOid"
            };
            let rows = github_rows(fields, !closing, query)?;
            if branch.is_some()
                && rows
                    .as_ref()
                    .is_ok_and(|r| r.as_array().is_some_and(|a| a.len() == limit))
            {
                return list(tool, host, path, branch, closing, limit * 2);
            }
            Ok(rows)
        }
        Tool::Glab => {
            let mut query = format!(
                "projects/{}/merge_requests?state=all&per_page={}",
                encode(path),
                if branch.is_some() { 50 } else { 1 }
            );
            if let Some(branch) = branch {
                query.push_str(&format!("&source_branch={}", encode(branch)));
            }
            let mut args = vec!["api".into(), "--hostname".into(), host.into(), query];
            if branch.is_some() {
                args.push("--paginate".into());
            }
            list_json(tool, &args)
        }
    }
}

fn github_ci(checks: &Value) -> Option<CiStatus> {
    let mut failed = false;
    let mut passed = false;
    let mut unknown = false;
    for check in checks.as_array()? {
        if let Some(state) = check["state"].as_str() {
            match state.to_ascii_uppercase().as_str() {
                "PENDING" | "EXPECTED" => return Some(CiStatus::Running),
                "FAILURE" | "ERROR" => failed = true,
                "SUCCESS" => passed = true,
                _ => unknown = true,
            }
            continue;
        }
        let status = check["status"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_uppercase();
        let conclusion = check["conclusion"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if matches!(
            status.as_str(),
            "QUEUED" | "IN_PROGRESS" | "WAITING" | "PENDING" | "REQUESTED"
        ) || (!status.is_empty() && status != "COMPLETED" && conclusion.is_empty())
        {
            return Some(CiStatus::Running);
        }
        match conclusion.as_str() {
            "FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE" | "ACTION_REQUIRED" | "STALE" => {
                failed = true
            }
            "SUCCESS" | "NEUTRAL" | "SKIPPED" if status == "COMPLETED" => passed = true,
            "CANCELLED" if status == "COMPLETED" => {}
            _ => unknown = true,
        }
    }
    if failed {
        Some(CiStatus::Failed)
    } else {
        (passed && !unknown).then_some(CiStatus::Passed)
    }
}

fn gitlab_ci(host: &str, path: &str, iid: u64) -> Option<CiStatus> {
    let query = format!(
        "projects/{}/merge_requests/{iid}/pipelines?per_page=1",
        encode(path)
    );
    let pipelines = list_json(
        Tool::Glab,
        &["api".into(), "--hostname".into(), host.into(), query],
    )
    .ok()?
    .ok()?;
    match pipelines[0]["status"].as_str()? {
        "created" | "waiting_for_resource" | "preparing" | "pending" | "running" | "scheduled" => {
            Some(CiStatus::Running)
        }
        "failed" => Some(CiStatus::Failed),
        "success" => Some(CiStatus::Passed),
        _ => None,
    }
}

fn pull_request(tool: Tool, row: &Value, branch: Option<&str>, path: &str) -> Option<(u64, Value)> {
    let (number, url, state, head) = match tool {
        Tool::Gh => (
            row["number"].as_u64()?,
            row["url"].as_str()?,
            match row["state"].as_str()? {
                "MERGED" | "merged" => "merged",
                "CLOSED" | "closed" => "closed",
                "OPEN" | "open" => "open",
                _ => return None,
            },
            row["headRefOid"].as_str(),
        ),
        Tool::Glab => (
            row["iid"].as_u64()?,
            row["web_url"].as_str()?,
            match row["state"].as_str()? {
                "merged" => "merged",
                "closed" => "closed",
                "opened" | "open" | "locked" => "open",
                _ => return None,
            },
            row["sha"].as_str(),
        ),
    };
    let (source, target, merged, closed, commit) = match tool {
        Tool::Gh => (
            &row["headRefName"],
            &row["baseRefName"],
            &row["mergedAt"],
            &row["closedAt"],
            &row["mergeCommit"]["oid"],
        ),
        Tool::Glab => (
            &row["source_branch"],
            &row["target_branch"],
            &row["merged_at"],
            &row["closed_at"],
            &row["merge_commit_sha"],
        ),
    };
    let source = source.as_str().or(branch)?;
    if branch.is_some_and(|name| name != source) || number == 0 || number > i64::MAX as u64 {
        return None;
    }
    let mut pr = json!({"repository":path.to_ascii_lowercase(),"number":number,"branch":source,"prUrl":url,"state":state,"headSha":head,
        "baseRefName":target,"mergedAt":merged,"closedAt":closed,"mergeCommit":commit.as_str().map(|oid|json!({"oid":oid}))});
    if tool == Tool::Gh
        && state == "open"
        && let Some(ci) = github_ci(&row["statusCheckRollup"])
    {
        pr["ciStatus"] = json!(ci);
    }
    Some((number, pr))
}

fn priority(pr: &Value) -> (u8, u64) {
    let rank = match pr["state"].as_str() {
        Some("open") => 2,
        Some("merged") => 1,
        _ => 0,
    };
    (rank, pr["number"].as_u64().unwrap_or_default())
}

pub(crate) fn branch_requests(rows: &[Value]) -> Value {
    let mut selected = std::collections::BTreeMap::new();
    for pr in rows {
        let Some(branch) = pr["branch"].as_str() else {
            continue;
        };
        let current = selected.entry(branch).or_insert(pr);
        if priority(pr) > priority(current) {
            *current = pr;
        }
    }
    let mut prs = serde_json::Map::new();
    for (branch, pr) in selected {
        let mut entry = json!({"branch":branch,"prUrl":pr["prUrl"],"state":pr["state"],"headSha":pr["headSha"]});
        if let Some(ci) = pr.get("ciStatus") {
            entry["ciStatus"] = ci.clone();
        }
        prs.insert(branch.to_owned(), entry);
    }
    Value::Object(prs)
}

fn logged_out(tool: Tool, host: &str, gh_command: &Path) -> bool {
    let status = if tool == Tool::Gh {
        crate::plugin_probe::gh_auth_status(gh_command, host).map(|output| output.status)
    } else {
        let args = vec![
            "auth".into(),
            "status".into(),
            "--hostname".into(),
            host.into(),
        ];
        run(tool, &args).map(|output| output.status)
    };
    status.is_ok_and(|status| status.code() == Some(1))
}

pub fn delivery(host: &str, path: &str, branches: &[&str], action: &str) -> Result<()> {
    let close = matches!(action, "close-delivery" | "close-delivery-prs");
    let numbers = matches!(action, "probe-delivery-prs" | "close-delivery-prs");
    if numbers {
        ensure!(
            !branches.is_empty()
                && branches
                    .iter()
                    .all(|n| n.parse::<u32>().is_ok_and(|n| n > 0)),
            "Expected positive PR numbers"
        );
    }
    let address = format!("https://{host}/{path}");
    ensure!(
        remote(&address).is_some_and(|(h, p)| h == host && p == path),
        "Invalid hosted repository"
    );
    ensure!(
        branches
            .iter()
            .all(|b| !b.is_empty() && !b.starts_with('-')),
        "Invalid branch name"
    );
    let mut missing = 0;
    let mut installed = Vec::new();
    for tool in [Tool::Gh, Tool::Glab] {
        match list(tool, host, path, None, close, 1) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => missing += 1,
            Err(_) | Ok(Err(_)) => installed.push(tool),
            Ok(Ok(_)) => {
                let found = std::thread::scope(|scope| {
                    let jobs: Vec<_> = branches
                        .iter()
                        .map(|branch| {
                            scope.spawn(move || {
                                if numbers {
                                    by_number(tool, host, path, branch, close)
                                } else {
                                    list(tool, host, path, Some(branch), close, 50)
                                }
                            })
                        })
                        .collect();
                    jobs.into_iter()
                        .map(|job| job.join().expect("PR query thread"))
                        .collect::<Vec<_>>()
                });
                let mut all = Vec::new();
                for (branch, rows) in branches.iter().zip(found) {
                    let Ok(Ok(rows)) = rows else {
                        println!("{}", json!({"access":"ready"}));
                        return Ok(());
                    };
                    let mut candidates = Vec::new();
                    for row in rows
                        .as_array()
                        .context("Hosting provider returned no PR list")?
                    {
                        let same_project = match tool {
                            Tool::Gh => !row["isCrossRepository"]
                                .as_bool()
                                .context("Cannot verify PR source repository")?,
                            Tool::Glab => {
                                row["source_project_id"]
                                    .as_u64()
                                    .context("Cannot verify MR source project")?
                                    == row["target_project_id"]
                                        .as_u64()
                                        .context("Cannot verify MR target project")?
                            }
                        };
                        if !same_project {
                            continue;
                        }
                        let (number, mut pr) =
                            pull_request(tool, row, (!numbers).then_some(*branch), path)
                                .context("Incomplete delivery PR information")?;
                        if numbers {
                            ensure!(
                                number == branch.parse::<u64>()?,
                                "Mismatched delivery PR number"
                            );
                        }
                        if close && pr["state"] == "open" {
                            let args = match tool {
                                Tool::Gh => vec![
                                    "pr".into(),
                                    "close".into(),
                                    number.to_string(),
                                    "-R".into(),
                                    format!("{host}/{path}"),
                                ],
                                Tool::Glab => vec![
                                    "api".into(),
                                    "--hostname".into(),
                                    host.into(),
                                    "-X".into(),
                                    "PUT".into(),
                                    format!("projects/{}/merge_requests/{number}", encode(path)),
                                    "-f".into(),
                                    "state_event=close".into(),
                                ],
                            };
                            ensure!(
                                run(tool, &args)?.status.success(),
                                "Cannot close delivery PR"
                            );
                            pr["state"] = json!("closed");
                            pr.as_object_mut().unwrap().remove("ciStatus");
                        }
                        candidates.push((number, pr));
                    }
                    if !close
                        && tool == Tool::Glab
                        && let Some((number, pr)) =
                            candidates.iter_mut().max_by_key(|(_, pr)| priority(pr))
                        && pr["state"] == "open"
                        && let Some(ci) = gitlab_ci(host, path, *number)
                    {
                        pr["ciStatus"] = json!(ci);
                    }
                    all.extend(candidates.into_iter().map(|(_, pr)| pr));
                }
                let prs = branch_requests(&all);
                println!(
                    "{}",
                    json!({"access":"ready","pullRequests":prs,"allPullRequests":all})
                );
                return Ok(());
            }
        }
    }
    let access = if missing == 2 {
        "missing"
    } else if installed
        .iter()
        .all(|tool| logged_out(*tool, host, Path::new("gh")))
    {
        "loginRequired"
    } else {
        "failed"
    };
    println!("{}", json!({"access":access}));
    Ok(())
}

pub fn files(paths: &[&str]) -> Result<()> {
    let mut checked = Vec::new();
    for path in paths {
        ensure!(
            Path::new(path).is_absolute(),
            "Result file requires an absolute path"
        );
        let (size, problem) = match fs::metadata(path) {
            Ok(meta) if !meta.is_file() => (0, Some("not a file")),
            Ok(meta) if meta.len() == 0 => (0, Some("is empty")),
            Ok(meta) => (meta.len(), None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (0, Some("not found")),
            Err(_) => (0, Some("unreadable")),
        };
        checked.push(json!({"path":path,"size":size,"problem":problem}));
    }
    println!("{}", Value::Array(checked));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Tool, logged_out, pull_request, remote};
    use serde_json::{Value, json};
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    #[test]
    fn github_delivery_ci_prioritizes_incomplete_checks_and_ignores_closed_prs() {
        let pr = |state: &str, checks: Value| {
            let row = json!({"number":7,"url":"https://github.com/team/project/pull/7",
                "state":state,"statusCheckRollup":checks});
            pull_request(Tool::Gh, &row, Some("rd/fix"), "team/project")
                .unwrap()
                .1
        };
        let run = |status: &str, conclusion: &str| json!({"__typename":"CheckRun","status":status,"conclusion":conclusion});
        let context = |state: &str| json!({"__typename":"StatusContext","state":state});
        let success = context("SUCCESS");
        let failure = run("COMPLETED", "FAILURE");
        for status in [
            "QUEUED",
            "in_progress",
            "WAITING",
            "PENDING",
            "REQUESTED",
            "OTHER",
        ] {
            let checks = json!([failure, run(status, ""), success]);
            assert_eq!(pr("OPEN", checks)["ciStatus"], "running", "{status}");
        }
        for state in ["PENDING", "EXPECTED"] {
            assert_eq!(
                pr("OPEN", json!([context(state), failure]))["ciStatus"],
                "running"
            );
        }
        for conclusion in [
            "FAILURE",
            "TIMED_OUT",
            "STARTUP_FAILURE",
            "ACTION_REQUIRED",
            "STALE",
        ] {
            let checks = json!([success, run("completed", conclusion)]);
            assert_eq!(pr("OPEN", checks)["ciStatus"], "failed", "{conclusion}");
        }
        for state in ["FAILURE", "ERROR"] {
            assert_eq!(
                pr("OPEN", json!([context(state), success]))["ciStatus"],
                "failed"
            );
        }
        let cancelled = run("COMPLETED", "CANCELLED");
        for conclusion in ["SUCCESS", "NEUTRAL", "SKIPPED"] {
            let checks = json!([cancelled, run("COMPLETED", conclusion)]);
            assert_eq!(pr("OPEN", checks)["ciStatus"], "passed", "{conclusion}");
        }
        assert_eq!(pr("OPEN", json!([success]))["ciStatus"], "passed");
        for checks in [
            Value::Null,
            json!([]),
            json!([cancelled]),
            json!([{}]),
            json!([success, run("COMPLETED", "")]),
        ] {
            assert!(pr("OPEN", checks).get("ciStatus").is_none());
        }
        for state in ["MERGED", "CLOSED"] {
            assert!(
                pr(state, json!([context("PENDING")]))
                    .get("ciStatus")
                    .is_none()
            );
        }
    }

    #[test]
    fn delivery_uses_gh_fallback_for_old_gh() {
        let directory = tempfile::tempdir().unwrap();
        let command = directory.path().join("gh");
        fs::write(
            &command,
            r#"#!/bin/sh
if [ "$*" = "auth status --hostname github.com --active" ]; then
  echo 'unknown flag: --active' >&2
  exit 1
fi
if [ "$*" = "auth status --hostname github.com" ]; then
  exit 0
fi
exit 2
"#,
        )
        .unwrap();
        fs::set_permissions(&command, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!logged_out(Tool::Gh, "github.com", Path::new(&command)));
    }

    #[test]
    fn delivery_marks_old_gh_without_login_as_logged_out() {
        let directory = tempfile::tempdir().unwrap();
        let command = directory.path().join("gh");
        fs::write(
            &command,
            r#"#!/bin/sh
if [ "$*" = "auth status --hostname github.com --active" ]; then
  echo 'unknown flag: --active' >&2
  exit 1
fi
if [ "$*" = "auth status --hostname github.com" ]; then
  exit 1
fi
exit 2
"#,
        )
        .unwrap();
        fs::set_permissions(&command, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(logged_out(Tool::Gh, "github.com", Path::new(&command)));
    }

    #[test]
    fn hosting_urls_name_the_host_and_repository() {
        let pair = |h: &str, p: &str| Some((h.to_owned(), p.to_owned()));
        assert_eq!(
            remote("https://github.com/CuddlerAI/troupe"),
            pair("github.com", "CuddlerAI/troupe")
        );
        assert_eq!(
            remote("https://github.com/CuddlerAI/troupe.git/"),
            pair("github.com", "CuddlerAI/troupe")
        );
        assert_eq!(
            remote("git@gitlab.example.org:group/sub/repo.git"),
            pair("gitlab.example.org", "group/sub/repo")
        );
        assert_eq!(
            remote("ssh://git@gitlab.example.org:2222/group/repo"),
            pair("gitlab.example.org", "group/repo")
        );
        for bad in [
            "",
            "https://example.org/r",
            "https://-x/a/b",
            "https://h/a/--b",
            "https://h/a/b?c",
            "repo",
        ] {
            assert_eq!(remote(bad), None, "{bad}");
        }
    }
}
