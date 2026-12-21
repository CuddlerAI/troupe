use crate::prepare::git_value;
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    env, fs,
    path::{Path, PathBuf},
};
use toml_edit::{DocumentMut, Item, Table, value};

const TROUPE_HOOK_TRUST: [(&str, &str); 7] = [
    (
        "pre_tool_use",
        "sha256:1f4440c62e2cbc7aa0e79e0f9850413531d58b94b8384c5890718231e8fbeba7",
    ),
    (
        "permission_request",
        "sha256:1ed3ae60bb68836d5733110fcff56dad0aa7f667673033a0aff5a661e6c51228",
    ),
    (
        "post_tool_use",
        "sha256:3831977ba54f14594c46388716a8c2544087ecd857951939aa070a82abfc1cfa",
    ),
    (
        "session_start",
        "sha256:0f0a8af1ecbd6d930f8c51a6b02015c7117a0f835df88704da70034cd0210707",
    ),
    (
        "user_prompt_submit",
        "sha256:5f349d5dd469a58051040bd746b07b74950c1771b8427b1a6a0d1a301cb7717c",
    ),
    (
        "stop",
        "sha256:5d87a515a68b103a7ec2420c0c0291680a8a3a65cdffabb2d5d4eef604e2cf9f",
    ),
    (
        "interrupt",
        "sha256:617852b8e70122d3c5370f2d8af450eb11fb8e9fb6f211194ecf5f0b671981ca",
    ),
];

pub fn prepare(repo: &str, cwd: &str, profile: &str) -> Result<()> {
    let repo = Path::new(repo).canonicalize()?;
    if crate::prepare::is_git_repository(&repo)? {
        ensure!(
            Path::new(&git_value(&repo, &["rev-parse", "--show-toplevel"])?).canonicalize()?
                == repo,
            "Project path is not the repository root"
        );
        ensure!(
            crate::prepare::project_worktree(&repo, Path::new(cwd))?,
            "Working directory is not a Git worktree of this Project"
        );
    } else {
        ensure!(
            Path::new(cwd).canonicalize()? == repo,
            "Working directory is not the Project directory"
        );
    }
    let root = match env::var_os("CODEX_HOME") {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(env::var_os("HOME").context("missing HOME")?).join(".codex"),
    };
    let name = if profile.is_empty() {
        "config.toml".into()
    } else {
        ensure!(
            Path::new(profile).file_name().is_some_and(|s| s == profile),
            "Invalid codex profile"
        );
        format!("{profile}.config.toml")
    };
    let config = root.join(name);
    let config = if config.is_symlink() {
        config.canonicalize()?
    } else {
        config
    };
    let key = repo.to_str().context("invalid repository path")?;
    let owned = update_trust(&config, key, true)?;
    println!("\n{}", json!({"config":config,"path":repo,"owned":owned}));
    Ok(())
}

pub fn prepare_hook_trust(profile: &str) -> Result<()> {
    let root = match env::var_os("CODEX_HOME") {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(env::var_os("HOME").context("missing HOME")?).join(".codex"),
    };
    let name = if profile.is_empty() {
        "config.toml".into()
    } else {
        ensure!(
            Path::new(profile).file_name().is_some_and(|s| s == profile),
            "Invalid codex profile"
        );
        format!("{profile}.config.toml")
    };
    let config = root.join(name);
    let config = if config.is_symlink() {
        config.canonicalize()?
    } else {
        config
    };
    let parent = config.parent().context("missing config directory")?;
    crate::private_dir(parent)?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join(".troupe-codex-trust.lock"))?;
    lock.lock()?;
    for _ in 0..4 {
        let read = || match fs::read_to_string(&config) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            other => other,
        };
        let original = read()?;
        let mut doc = original
            .parse::<DocumentMut>()
            .map_err(|_| anyhow::anyhow!("Invalid codex TOML configuration"))?;
        let hooks = table(doc.entry("hooks").or_insert(Item::Table(Table::new())))?;
        let state = table(hooks.entry("state").or_insert(Item::Table(Table::new())))?;
        for (event, hash) in TROUPE_HOOK_TRUST {
            let mut trusted = Table::new();
            trusted.insert("trusted_hash", value(hash));
            state.insert(
                &format!("/<session-flags>/config.toml:{event}:0:0"),
                Item::Table(trusted),
            );
        }
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        use std::io::Write;
        tmp.write_all(doc.to_string().as_bytes())?;
        tmp.as_file().sync_all()?;
        if read()? != original {
            continue;
        }
        tmp.persist(&config)?;
        return Ok(());
    }
    anyhow::bail!("codex hook trust update did not persist")
}

pub fn remove(config: &str, repo: &str) -> Result<()> {
    let config = Path::new(config);
    let config = if config.is_symlink() {
        config.canonicalize()?
    } else {
        config.to_owned()
    };
    update_trust(&config, repo, false)?;
    println!("removed");
    Ok(())
}

const MARKER: &str = " # troupe";
fn update_trust(config: &Path, repo: &str, add: bool) -> Result<bool> {
    let parent = config.parent().context("missing config directory")?;
    crate::private_dir(parent)?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join(".troupe-codex-trust.lock"))?;
    lock.lock()?;
    for _ in 0..4 {
        let read = || match fs::read_to_string(config) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            other => other,
        };
        let original = read()?;
        let mut doc = original
            .parse::<DocumentMut>()
            .map_err(|_| anyhow::anyhow!("Invalid codex TOML configuration"))?;
        let current = doc
            .get("projects")
            .and_then(|p| p.get(repo))
            .and_then(|p| p.get("trust_level"));
        let owned = current.and_then(Item::as_value).is_some_and(|v| {
            v.as_str() == Some("trusted")
                && v.decor().suffix().and_then(|s| s.as_str()) == Some(MARKER)
        });
        if !add {
            if !owned {
                return Ok(false);
            }
            let projects = doc["projects"]
                .as_table_like_mut()
                .context("invalid Codex projects")?;
            let project = projects
                .get_mut(repo)
                .and_then(Item::as_table_like_mut)
                .context("invalid Codex project")?;
            project.remove("trust_level");
            if project.is_empty() {
                projects.remove(repo);
            }
        } else {
            if let Some(v) = current {
                ensure!(
                    v.as_str() == Some("trusted"),
                    "Keeping the existing user trust decision"
                );
                return Ok(owned);
            }
            let projects = table(doc.entry("projects").or_insert(Item::Table(Table::new())))?;
            let project = table(projects.entry(repo).or_insert(Item::Table(Table::new())))?;
            let mut trust = value("trusted");
            trust.as_value_mut().unwrap().decor_mut().set_suffix(MARKER);
            project.insert("trust_level", trust);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        use std::io::Write;
        tmp.write_all(doc.to_string().as_bytes())?;
        tmp.as_file().sync_all()?;
        if read()? != original {
            continue;
        }
        tmp.persist(config)?;
    }
    anyhow::bail!("codex trust update did not persist")
}

fn table(item: &mut Item) -> Result<&mut Table> {
    if item.is_inline_table() {
        *item = Item::Table(std::mem::take(item).into_table().expect("inline table"));
    }
    item.as_table_mut().context("invalid Codex TOML table")
}
