use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, BufReader},
    path::Path,
    process::Stdio,
};
use troupe_contract::conversation::{ConversationFiles, FileSuggestion, FileSuggestionKind};

const WALK_LIMIT: usize = 20_000;

pub fn result_limit(limit: Option<u32>) -> u32 {
    limit.unwrap_or(30).min(100)
}

type Paths = BTreeMap<String, FileSuggestionKind>;

fn git_paths(repo: &Path, budget: Option<usize>) -> Option<(Paths, bool)> {
    let mut child = crate::prepare::repository_git(repo)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = BufReader::new(child.stdout.take()?);
    let result = collect_git_paths(stdout, budget);
    if !matches!(result, Ok((_, false))) {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    let (paths, truncated) = result.ok()?;
    (truncated || status.success()).then_some((paths, truncated))
}

fn collect_git_paths(stdout: impl BufRead, budget: Option<usize>) -> io::Result<(Paths, bool)> {
    let mut paths = Paths::new();
    for (index, raw) in stdout.split(0).enumerate() {
        let raw = raw?;
        if Some(index) == budget {
            return Ok((paths, true));
        }
        let Ok(name) = std::str::from_utf8(&raw) else {
            continue;
        };
        let path = name.trim_end_matches('/');
        let kind = if path != name {
            FileSuggestionKind::Directory
        } else {
            FileSuggestionKind::File
        };
        paths.insert(path.to_owned(), kind);
        let mut parent = path;
        while let Some((dir, _)) = parent.rsplit_once('/') {
            if paths.contains_key(dir) {
                break;
            }
            paths.insert(dir.to_owned(), FileSuggestionKind::Directory);
            parent = dir;
        }
    }
    Ok((paths, false))
}

fn skip_directory(name: &str) -> bool {
    matches!(
        name,
        "node_modules"
            | "target"
            | "dist"
            | ".next"
            | "__pycache__"
            | ".venv"
            | ".cache"
            | ".build"
            | ".gradle"
            | ".parcel-cache"
            | ".turbo"
            | ".pytest_cache"
            | ".mypy_cache"
            | ".ruff_cache"
            | ".svelte-kit"
            | ".nuxt"
            | ".output"
            | ".tox"
    )
}

fn directory_paths(repo: &Path, budget: usize) -> (Paths, bool) {
    let mut pending = vec![repo.to_path_buf()];
    let mut paths = Paths::new();
    let mut visited = 0;
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if visited == budget {
                return (paths, true);
            }
            visited += 1;
            let Ok(ty) = entry.file_type() else { continue };
            let path = entry.path();
            let Some(relative) = path.strip_prefix(repo).ok().and_then(Path::to_str) else {
                continue;
            };
            if entry.file_name() == ".git" {
                continue;
            }
            let kind = if ty.is_dir() {
                if skip_directory(entry.file_name().to_str().unwrap_or_default()) {
                    continue;
                }
                pending.push(path.clone());
                FileSuggestionKind::Directory
            } else if ty.is_file() || ty.is_symlink() {
                FileSuggestionKind::File
            } else {
                continue;
            };
            paths.insert(relative.to_owned(), kind);
        }
    }
    (paths, false)
}

fn relevance(path: &str, query: &str) -> Option<u8> {
    let path = path.to_lowercase();
    let name = path.rsplit('/').next()?;
    if name == query {
        Some(0)
    } else if path.starts_with(query) {
        Some(1)
    } else if name.contains(query) {
        Some(2)
    } else if path.contains(query) {
        Some(3)
    } else {
        let mut chars = path.chars();
        query.chars().all(|ch| chars.any(|c| c == ch)).then_some(4)
    }
}

pub(super) fn candidates(repo: &Path, git_budget: Option<usize>) -> (Paths, bool) {
    git_paths(repo, git_budget).unwrap_or_else(|| directory_paths(repo, WALK_LIMIT))
}

pub(super) fn search(repo: &Path, query: &str, limit: u32) -> ConversationFiles {
    let (paths, incomplete) = candidates(repo, None);
    let query = query.to_lowercase();
    let mut ranked: Vec<_> = paths
        .into_iter()
        .filter_map(|(path, kind)| {
            Some((
                (relevance(&path, &query)?, path.chars().count()),
                FileSuggestion { path, kind },
            ))
        })
        .collect();
    ranked.sort_by(|(a, left), (b, right)| a.cmp(b).then_with(|| left.path.cmp(&right.path)));
    let limit = limit as usize;
    ConversationFiles {
        truncated: incomplete || ranked.len() > limit,
        files: ranked
            .into_iter()
            .take(limit)
            .map(|(_, mut file)| {
                if file.kind == FileSuggestionKind::File
                    && repo
                        .join(&file.path)
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_dir())
                {
                    file.kind = FileSuggestionKind::Directory;
                }
                file
            })
            .collect(),
    }
}

pub fn run(repo: &Path, args: &[&str]) -> Result<()> {
    ensure!(!repo.as_os_str().is_empty(), "Missing repository path");
    let (query, limit) = match args {
        [] => ("", None),
        [query] => (*query, None),
        ["--limit", limit] => ("", Some(*limit)),
        [query, "--limit", limit] => (*query, Some(*limit)),
        _ => bail!("Use list-conversation-files <repo> [query] [--limit N]"),
    };
    let limit = limit
        .map(str::parse)
        .transpose()
        .context("Invalid file suggestion limit")?;
    println!(
        "{}",
        serde_json::to_string(&search(repo, query, result_limit(limit)))?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prepare::git_value;
    use std::os::unix::fs::symlink;

    #[test]
    fn git_lists_tracked_and_visible_untracked_paths_and_their_parents() -> Result<()> {
        let repo = tempfile::tempdir()?;
        git_value(repo.path(), &["init"])?;
        fs::write(repo.path().join(".gitignore"), "*.log\n")?;
        fs::write(repo.path().join("tracked.log"), "")?;
        fs::write(repo.path().join("hidden.log"), "")?;
        git_value(repo.path(), &["add", "-f", "tracked.log"])?;
        fs::create_dir_all(repo.path().join("some/nested"))?;
        fs::write(repo.path().join("some/nested/new \nfile"), "")?;
        let mut paths = git_paths(repo.path(), None).unwrap().0;
        for name in [".gitignore", "tracked.log", "some/nested/new \nfile"] {
            assert_eq!(paths.remove(name), Some(FileSuggestionKind::File), "{name}");
        }
        for name in ["some", "some/nested"] {
            assert_eq!(
                paths.remove(name),
                Some(FileSuggestionKind::Directory),
                "{name}"
            );
        }
        assert!(paths.is_empty(), "{paths:?}");
        Ok(())
    }

    #[test]
    fn plain_directory_skips_build_outputs_and_never_descends_symlinks() -> Result<()> {
        let repo = tempfile::tempdir()?;
        for dir in [
            "node_modules",
            "target",
            "dist",
            ".next",
            "__pycache__",
            ".venv",
            ".cache",
        ] {
            fs::create_dir(repo.path().join(dir))?;
            fs::write(repo.path().join(dir).join("hidden.txt"), "")?;
        }
        fs::create_dir(repo.path().join(".github"))?;
        fs::write(repo.path().join(".github/build.yml"), "")?;
        fs::write(repo.path().join(".git"), "gitdir: nowhere")?;
        symlink(repo.path(), repo.path().join("cycle"))?;
        let results = search(repo.path(), "", result_limit(None));
        let names: Vec<_> = results
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.kind))
            .collect();
        assert_eq!(
            names,
            [
                ("cycle", FileSuggestionKind::File),
                (".github", FileSuggestionKind::Directory),
                (".github/build.yml", FileSuggestionKind::File)
            ]
        );
        assert!(!results.truncated);
        assert!(directory_paths(repo.path(), 2).1);
        Ok(())
    }

    #[test]
    fn search_ranks_matches_and_enforces_default_and_maximum_limits() -> Result<()> {
        let repo = tempfile::tempdir()?;
        git_value(repo.path(), &["init"])?;
        for name in [
            "a/SHOP",
            "shopify",
            "b/atshop.rs",
            "x/shopbelow/list",
            "s-hip-hop",
        ] {
            let path = repo.path().join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, "")?;
        }
        let result = search(repo.path(), "Shop", result_limit(None));
        assert_eq!(
            result
                .files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            [
                "a/SHOP",
                "shopify",
                "b/atshop.rs",
                "x/shopbelow",
                "x/shopbelow/list",
                "s-hip-hop"
            ]
        );
        for n in 0..105 {
            fs::write(repo.path().join(format!("limit-{n}")), "")?;
        }
        for (limit, expected) in [(None, 30), (Some(1000), 100), (Some(0), 0)] {
            let result = search(repo.path(), "LIMIT-", result_limit(limit));
            assert!(result.truncated);
            assert_eq!(result.files.len(), expected);
        }
        Ok(())
    }
}
