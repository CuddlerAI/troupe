use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::Path,
    process::{Command, Stdio},
};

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

fn list(
    tool: Tool,
    host: &str,
    path: &str,
    branch: Option<&str>,
    closing: bool,
) -> io::Result<Result<Value>> {
    let args: Vec<String> = match tool {
        Tool::Gh => {
            let mut args = vec![
                "pr".into(),
                "list".into(),
                "-R".into(),
                format!("{host}/{path}"),
                "--state".into(),
                "all".into(),
                "--json".into(),
                if closing {
                    "number,url,state,headRefOid,isCrossRepository"
                } else {
                    "number,url,state,headRefOid"
                }
                .into(),
            ];
            match branch {
                Some(branch) => args.extend([
                    "--head".into(),
                    branch.into(),
                    "--limit".into(),
                    "50".into(),
                ]),
                None => args.extend(["--limit".into(), "1".into()]),
            }
            args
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
            vec!["api".into(), "--hostname".into(), host.into(), query]
        }
    };
    let output = run(tool, &args)?;
    Ok(if output.status.success() {
        serde_json::from_slice(&output.stdout).context("Cannot parse PR list from hosting provider")
    } else {
        Err(anyhow::anyhow!("Cannot list PRs"))
    })
}

fn pull_request(tool: Tool, row: &Value) -> Option<(u64, Value)> {
    let (number, url, state, head) = match tool {
        Tool::Gh => (
            row["number"].as_u64()?,
            row["url"].as_str()?,
            match row["state"].as_str()? {
                "MERGED" => "merged",
                "CLOSED" => "closed",
                _ => "open",
            },
            row["headRefOid"].as_str(),
        ),
        Tool::Glab => (
            row["iid"].as_u64()?,
            row["web_url"].as_str()?,
            match row["state"].as_str()? {
                "merged" => "merged",
                "closed" => "closed",
                _ => "open",
            },
            row["sha"].as_str(),
        ),
    };
    Some((number, json!({"prUrl":url,"state":state,"headSha":head})))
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

pub fn delivery(host: &str, path: &str, branches: &[&str], close: bool) -> Result<()> {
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
        match list(tool, host, path, None, false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => missing += 1,
            Err(_) | Ok(Err(_)) => installed.push(tool),
            Ok(Ok(_)) => {
                let found = std::thread::scope(|scope| {
                    let jobs: Vec<_> = branches
                        .iter()
                        .map(|branch| {
                            scope.spawn(move || list(tool, host, path, Some(branch), close))
                        })
                        .collect();
                    jobs.into_iter()
                        .map(|job| job.join().expect("PR query thread"))
                        .collect::<Vec<_>>()
                });
                let mut prs = serde_json::Map::new();
                for (branch, rows) in branches.iter().zip(found) {
                    let Ok(Ok(rows)) = rows else {
                        println!("{}", json!({"access":"ready"}));
                        return Ok(());
                    };
                    let rank = |pr: &Value| match pr["state"].as_str() {
                        Some("open") => 2,
                        Some("merged") => 1,
                        _ => 0,
                    };
                    let mut candidates = Vec::new();
                    for row in rows
                        .as_array()
                        .context("Hosting provider returned no PR list")?
                    {
                        if close {
                            let same_project = match tool {
                                Tool::Gh => !row["isCrossRepository"]
                                    .as_bool()
                                    .context("Cannot verify PR source repository")?,
                                Tool::Glab => row["source_project_id"].as_u64().is_some_and(|id| {
                                    Some(id) == row["target_project_id"].as_u64()
                                }),
                            };
                            if !same_project {
                                continue;
                            }
                        }
                        let (number, mut pr) = pull_request(tool, row)
                            .context("Incomplete delivery PR information")?;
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
                        }
                        candidates.push((number, pr));
                    }
                    let decisive = candidates
                        .into_iter()
                        .max_by_key(|(number, pr)| (rank(pr), *number));
                    if let Some((_, mut pr)) = decisive {
                        pr["branch"] = json!(branch);
                        prs.insert((*branch).into(), pr);
                    }
                }
                println!("{}", json!({"access":"ready","pullRequests":prs}));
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
    use super::{Tool, logged_out, remote};
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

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
