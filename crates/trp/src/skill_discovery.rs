use crate::skill_pack::{skill_header, valid_name};
use anyhow::{Context, Result};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
};
use troupe_contract::{
    config::Cli,
    conversation::{SkillSuggestion, SkillSuggestionSource},
};

const MAX_DIRECTORIES: usize = 2048;
const MAX_HEADER_BYTES: u64 = 32 * 1024;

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
}
