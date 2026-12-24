use crate::skill_pack::{skill_header, valid_name};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use troupe_contract::{
    config::Cli,
    conversation::{SkillSuggestion, SkillSuggestionSource},
};

const MAX_DIRECTORIES: usize = 2048;
const MAX_HEADER_BYTES: u64 = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiscoveredEffectiveSkill {
    pub name: String,
    pub description: String,
    pub source: SkillSuggestionSource,
    pub path: String,
    #[serde(default)]
    pub manual_only: bool,
}

fn read_skill_detail(
    dir: &Path,
    source: SkillSuggestionSource,
    home: &Path,
    repo: &Path,
) -> Option<DiscoveredEffectiveSkill> {
    let manifest = dir.join("SKILL.md");
    let mut bytes = Vec::new();
    File::open(&manifest)
        .ok()?
        .take(MAX_HEADER_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let header = skill_header(&String::from_utf8_lossy(&bytes))?;
    let name = if header.name.is_empty() {
        dir.file_name()?.to_str()?.to_owned()
    } else {
        header.name
    };
    if !valid_name(&name) {
        return None;
    }
    let display_path = match source {
        SkillSuggestionSource::Project => manifest
            .strip_prefix(repo)
            .map(|rel| rel.display().to_string())
            .unwrap_or_else(|_| manifest.display().to_string()),
        SkillSuggestionSource::User => manifest
            .strip_prefix(home)
            .map(|rel| format!("~/{}", rel.display()))
            .unwrap_or_else(|_| manifest.display().to_string()),
        SkillSuggestionSource::Pack => manifest.display().to_string(),
    };
    Some(DiscoveredEffectiveSkill {
        name,
        description: header.description.trim().chars().take(512).collect(),
        source,
        path: display_path,
        manual_only: header.disable_model_invocation,
    })
}

fn is_troupe_managed_link(path: &Path, troupe_skills_roots: &[PathBuf]) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_symlink() {
        return false;
    }
    let Ok(resolved) = fs::canonicalize(path) else {
        return false;
    };
    troupe_skills_roots
        .iter()
        .any(|root| resolved.starts_with(root))
}

fn scan_directory_detail(
    root: &Path,
    source: SkillSuggestionSource,
    home: &Path,
    repo: &Path,
    troupe_skills_roots: &[PathBuf],
    visited: &mut HashSet<(u64, u64)>,
    found: &mut BTreeMap<String, DiscoveredEffectiveSkill>,
) {
    if source == SkillSuggestionSource::User && is_troupe_managed_link(root, troupe_skills_roots) {
        return;
    }
    let Ok(meta) = root.metadata() else { return };
    if !meta.is_dir()
        || visited.len() >= MAX_DIRECTORIES
        || !visited.insert((meta.dev(), meta.ino()))
    {
        return;
    }
    if root.join("SKILL.md").is_file() {
        if let Some(skill) = read_skill_detail(root, source, home, repo) {
            found.entry(skill.name.clone()).or_insert(skill);
        }
        return;
    }
    if let Ok(entries) = fs::read_dir(root) {
        let mut paths = entries
            .flatten()
            .filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."))
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        paths.sort_unstable();
        for path in paths {
            if visited.len() >= MAX_DIRECTORIES {
                break;
            }
            scan_directory_detail(
                &path,
                source,
                home,
                repo,
                troupe_skills_roots,
                visited,
                found,
            );
        }
    }
}

pub fn discover_effective(
    cli: &Cli,
    home: &Path,
    codex_home: Option<&Path>,
    repo: &Path,
) -> Vec<DiscoveredEffectiveSkill> {
    let project_dirs: Vec<PathBuf> = if repo.as_os_str().is_empty() {
        Vec::new()
    } else {
        match cli {
            Cli::Claude => vec![repo.join(".claude/skills")],
            Cli::Codex => vec![repo.join(".codex/skills"), repo.join(".agents/skills")],
            Cli::Agy => vec![repo.join(".agents/skills")],
        }
    };
    let user_dirs: Vec<PathBuf> = if home.as_os_str().is_empty() {
        Vec::new()
    } else {
        match cli {
            Cli::Claude => vec![home.join(".claude/skills")],
            Cli::Codex => {
                let mut dirs = Vec::new();
                if let Some(custom) = codex_home.filter(|p| !p.as_os_str().is_empty()) {
                    dirs.push(custom.join("skills"));
                } else {
                    dirs.push(home.join(".codex/skills"));
                }
                dirs.push(home.join(".agents/skills"));
                dirs
            }
            Cli::Agy => vec![
                home.join(".gemini/config/skills"),
                home.join(".gemini/antigravity-cli/builtin/skills"),
                home.join(".agents/skills"),
            ],
        }
    };
    let mut troupe_skills_roots = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(xdg).join("troupe/skills");
        troupe_skills_roots.push(fs::canonicalize(&p).unwrap_or(p));
    }
    if !home.as_os_str().is_empty() {
        let p = home.join(".local/share/troupe/skills");
        troupe_skills_roots.push(fs::canonicalize(&p).unwrap_or(p));
    }

    let mut project_found = BTreeMap::new();
    if !project_dirs.is_empty() {
        let mut visited = HashSet::new();
        for dir in &project_dirs {
            scan_directory_detail(
                dir,
                SkillSuggestionSource::Project,
                home,
                repo,
                &troupe_skills_roots,
                &mut visited,
                &mut project_found,
            );
        }
    }
    let mut user_found = BTreeMap::new();
    if !user_dirs.is_empty() {
        let mut visited = HashSet::new();
        for dir in &user_dirs {
            scan_directory_detail(
                dir,
                SkillSuggestionSource::User,
                home,
                repo,
                &troupe_skills_roots,
                &mut visited,
                &mut user_found,
            );
        }
    }
    let mut all: Vec<DiscoveredEffectiveSkill> = project_found.into_values().collect();
    all.extend(user_found.into_values());
    all
}

fn read_skill(dir: &Path, source: SkillSuggestionSource) -> Option<SkillSuggestion> {
    let mut bytes = Vec::new();
    File::open(dir.join("SKILL.md"))
        .ok()?
        .take(MAX_HEADER_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let header = skill_header(&String::from_utf8_lossy(&bytes))?;
    let name = if header.name.is_empty() {
        dir.file_name()?.to_str()?.to_owned()
    } else {
        header.name
    };
    valid_name(&name).then(|| SkillSuggestion {
        name,
        description: header.description.trim().chars().take(512).collect(),
        source,
        pack_name: None,
    })
}

fn scan_directory(
    root: &Path,
    source: SkillSuggestionSource,
    visited: &mut HashSet<(u64, u64)>,
    found: &mut BTreeMap<String, SkillSuggestion>,
) {
    let Ok(meta) = root.metadata() else { return };
    if !meta.is_dir()
        || visited.len() >= MAX_DIRECTORIES
        || !visited.insert((meta.dev(), meta.ino()))
    {
        return;
    }
    if root.join("SKILL.md").is_file() {
        if let Some(skill) = read_skill(root, source) {
            found.entry(skill.name.clone()).or_insert(skill);
        }
        return;
    }
    if let Ok(entries) = fs::read_dir(root) {
        let mut paths = entries
            .flatten()
            .filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."))
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        paths.sort_unstable();
        for path in paths {
            if visited.len() >= MAX_DIRECTORIES {
                break;
            }
            scan_directory(&path, source, visited, found);
        }
    }
}

fn discover(cli: &Cli, home: &Path, repo: &Path) -> Vec<SkillSuggestion> {
    let (project_dirs, user_dirs): (&[&str], &[&str]) = match cli {
        Cli::Claude => (&[".claude/skills"], &[".claude/skills"]),
        Cli::Codex => (
            &[".codex/skills", ".agents/skills"],
            &[".codex/skills", ".agents/skills"],
        ),
        Cli::Agy => (
            &[".agents/skills"],
            &[
                ".gemini/config/skills",
                ".gemini/antigravity-cli/builtin/skills",
                ".agents/skills",
            ],
        ),
    };
    let mut found = BTreeMap::new();
    for (base, dirs, source) in [
        (repo, project_dirs, SkillSuggestionSource::Project),
        (home, user_dirs, SkillSuggestionSource::User),
    ] {
        if !base.as_os_str().is_empty() {
            let mut visited = HashSet::new();
            for dir in dirs {
                scan_directory(&base.join(dir), source, &mut visited, &mut found);
            }
        }
    }
    found.into_values().collect()
}

pub fn run(cli: &str, repo: &Path) -> Result<()> {
    let cli = serde_json::from_value(serde_json::Value::String(cli.into()))?;
    let home = std::env::var_os("HOME").context("Missing home directory")?;
    println!(
        "{}",
        serde_json::to_string(&discover(&cli, Path::new(&home), repo))?
    );
    Ok(())
}

const CODEX_HOME_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

fn resolve_codex_home(
    env_codex_home: Option<&OsStr>,
    shell: Option<&OsStr>,
    home: &Path,
    timeout: Duration,
) -> Option<PathBuf> {
    if let Some(value) = env_codex_home.filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(value));
    }
    let output_file = tempfile::NamedTempFile::new().ok()?;
    let output_path = output_file.path().to_path_buf();
    let shell_bin = shell
        .filter(|s| !s.is_empty())
        .map(OsString::from)
        .unwrap_or_else(|| OsString::from("/bin/sh"));
    let mut child = Command::new(shell_bin)
        .args([
            "-lic",
            r#"printf %s "${CODEX_HOME:-}" > "$1""#,
            "sh",
            output_path.to_str()?,
        ])
        .env("HOME", home)
        .env_remove("CODEX_HOME")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let _ = child.wait();
        let _ = tx.send(());
    });
    if rx.recv_timeout(timeout).is_err() {
        if let Some(raw_pid) = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process(raw_pid, rustix::process::Signal::KILL);
        }
        let _ = waiter.join();
        return None;
    }
    let _ = waiter.join();
    let raw = fs::read_to_string(&output_path).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

pub fn run_effective(cli: &str, repo: &Path) -> Result<()> {
    let cli: Cli = serde_json::from_value(serde_json::Value::String(cli.into()))?;
    let home = std::env::var_os("HOME").context("Missing home directory")?;
    let codex_home = if matches!(cli, Cli::Codex) {
        let env_codex = std::env::var_os("CODEX_HOME");
        let shell = std::env::var_os("SHELL");
        resolve_codex_home(
            env_codex.as_deref(),
            shell.as_deref(),
            Path::new(&home),
            CODEX_HOME_PROBE_TIMEOUT,
        )
    } else {
        None
    };
    println!(
        "{}",
        serde_json::to_string(&discover_effective(
            &cli,
            Path::new(&home),
            codex_home.as_deref(),
            repo,
        ))?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_name_uses_manifest_directory() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join(".claude/skills/slug");
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join("SKILL.md"),
            "---\ndescription: Only a description\n---\n",
        )?;
        let found = discover(&Cli::Claude, root.path(), Path::new(""));
        assert_eq!(
            found,
            vec![SkillSuggestion {
                name: "slug".into(),
                description: "Only a description".into(),
                source: SkillSuggestionSource::User,
                pack_name: None,
            }],
            "Fall back to the parent directory name for SKILL.md without a name"
        );
        Ok(())
    }

    #[test]
    fn invalid_declared_and_fallback_names_are_excluded() -> Result<()> {
        let root = tempfile::tempdir()?;
        for (i, name) in [".", "..", "-bad", "a\\b", &"a".repeat(500)]
            .iter()
            .enumerate()
        {
            let dir = root
                .path()
                .join(".claude/skills")
                .join(format!("skill-{i}"));
            fs::create_dir_all(&dir)?;
            fs::write(dir.join("SKILL.md"), format!("---\nname: '{name}'\n---\n"))?;
        }
        let dir = root.path().join(".claude/skills/-invalid-directory");
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join("SKILL.md"),
            "---\ndescription: Invalid directory\n---\n",
        )?;
        let found = discover(&Cli::Claude, root.path(), Path::new(""));
        assert!(
            found.is_empty(),
            "Reject invalid or oversized Skill names. Apply valid_name to declared and fallback names: {found:?}"
        );
        Ok(())
    }

    #[test]
    fn exhausting_project_directories_preserves_user_skills() -> Result<()> {
        let root = tempfile::tempdir()?;
        let project = root.path().join("project");
        let project_skills = project.join(".claude/skills");
        fs::create_dir_all(&project_skills)?;
        for i in 0..=MAX_DIRECTORIES {
            fs::create_dir(project_skills.join(i.to_string()))?;
        }
        for name in ["first", "second"] {
            let dir = root.path().join(".claude/skills").join(name);
            fs::create_dir_all(&dir)?;
            fs::write(dir.join("SKILL.md"), format!("---\nname: {name}\n---\n"))?;
        }
        let found = discover(&Cli::Claude, root.path(), &project);
        assert_eq!(
            found.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["first", "second"],
            "Maintain separate visited sets for limits and cycles so Project Skills cannot exhaust user Skill scan capacity"
        );
        Ok(())
    }

    #[test]
    fn each_cli_reads_its_own_project_and_user_headers_with_project_precedence() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let project = root.path().join("project with spaces");
        for (base, prefix, names) in [
            (&home, ".agents", vec!["common", "duplicate"]),
            (&home, ".gemini/config", vec!["agy"]),
            (&home, ".gemini/antigravity-cli/builtin", vec!["builtin"]),
            (&home, ".claude", vec!["claude"]),
            (&home, ".codex", vec!["codex"]),
            (&project, ".agents", vec!["duplicate"]),
            (&project, ".codex", vec!["project-codex"]),
            (&project, ".claude", vec!["project-claude"]),
        ] {
            for name in names {
                let dir = base.join(prefix).join("skills").join(name);
                fs::create_dir_all(&dir)?;
                fs::write(
                    dir.join("SKILL.md"),
                    format!(
                        "---\nname: '{name}'\ndescription: >-\n  Use {name}\n  for this task.\n---\nPrivate body"
                    ),
                )?;
            }
        }
        std::os::unix::fs::symlink(
            home.join(".agents/skills"),
            home.join(".agents/skills/cycle"),
        )?;
        for (cli, names) in [
            (Cli::Claude, vec!["claude", "project-claude"]),
            (
                Cli::Codex,
                vec!["codex", "common", "duplicate", "project-codex"],
            ),
            (Cli::Agy, vec!["agy", "builtin", "common", "duplicate"]),
        ] {
            let found = discover(&cli, &home, &project);
            assert_eq!(
                found.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
                names
            );
            for skill in found {
                assert_eq!(
                    skill.description,
                    format!("Use {} for this task.", skill.name)
                );
                let project_skill = skill.name.starts_with("project-") || skill.name == "duplicate";
                assert_eq!(
                    skill.source == SkillSuggestionSource::Project,
                    project_skill
                );
            }
        }
        Ok(())
    }

    #[test]
    fn discover_effective_preserves_user_and_project_paths_manual_only_and_codex_home() -> Result<()>
    {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let codex_home = root.path().join("custom-codex");
        let project = root.path().join("repo");

        let user_codex = codex_home.join("skills/shared");
        fs::create_dir_all(&user_codex)?;
        fs::write(
            user_codex.join("SKILL.md"),
            "---\nname: shared\ndescription: User codex skill\ndisable-model-invocation: true\n---\n",
        )?;

        let proj_codex = project.join(".agents/skills/shared");
        fs::create_dir_all(&proj_codex)?;
        fs::write(
            proj_codex.join("SKILL.md"),
            "---\nname: shared\ndescription: Project skill\n---\n",
        )?;

        let troupe_managed = home.join(".local/share/troupe/skills/pack-only");
        fs::create_dir_all(&troupe_managed)?;
        fs::write(
            troupe_managed.join("SKILL.md"),
            "---\nname: pack-only\ndescription: Legacy link target\n---\n",
        )?;
        let agents_dir = home.join(".agents/skills");
        fs::create_dir_all(&agents_dir)?;
        std::os::unix::fs::symlink(&troupe_managed, agents_dir.join("troupe-pack-only"))?;

        let found = discover_effective(&Cli::Codex, &home, Some(&codex_home), &project);
        let user_shared = found
            .iter()
            .find(|s| s.source == SkillSuggestionSource::User && s.name == "shared")
            .expect("user skill preserved even when project defines same name");
        assert!(user_shared.manual_only);
        assert!(
            user_shared
                .path
                .ends_with("custom-codex/skills/shared/SKILL.md")
        );

        let proj_shared = found
            .iter()
            .find(|s| s.source == SkillSuggestionSource::Project && s.name == "shared")
            .expect("project skill preserved");
        assert!(!proj_shared.manual_only);
        assert_eq!(proj_shared.path, ".agents/skills/shared/SKILL.md");

        assert!(
            !found.iter().any(|s| s.name == "pack-only"),
            "Legacy Troupe symlinks into ~/.local/share/troupe/skills must not be reported as user skills"
        );
        Ok(())
    }

    #[test]
    fn discovered_effective_skill_rejects_unknown_fields() {
        let err = serde_json::from_str::<DiscoveredEffectiveSkill>(
            r#"{"name":"review","description":"desc","source":"user","path":"~/.claude/skills/review/SKILL.md","manualOnly":false,"extra":1}"#,
        )
        .expect_err("unknown field must be rejected");
        assert!(
            err.to_string().contains("unknown field"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn resolve_codex_home_reads_login_shell_profile_when_env_unset() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        fs::create_dir_all(&home)?;
        let expected = root.path().join("profile-codex");
        fs::write(
            home.join(".profile"),
            format!(
                "echo noisy-banner\nexport CODEX_HOME='{}'\n",
                expected.display()
            ),
        )?;

        let from_env = resolve_codex_home(
            Some(OsStr::new("/from-env")),
            Some(OsStr::new("/bin/sh")),
            &home,
            Duration::from_secs(2),
        );
        assert_eq!(from_env, Some(PathBuf::from("/from-env")));

        let from_profile = resolve_codex_home(
            None,
            Some(OsStr::new("/bin/sh")),
            &home,
            Duration::from_secs(2),
        );
        assert_eq!(from_profile, Some(expected));
        Ok(())
    }
}
