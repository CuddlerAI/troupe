use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

pub(crate) fn config_dir() -> Result<PathBuf> {
    Ok(env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or(PathBuf::from(env::var_os("HOME").context("missing HOME")?).join(".claude")))
}

fn read_json(path: &Path) -> Result<Value> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e.into()),
    }
}

pub fn user_config() -> Result<PathBuf> {
    if env::var_os("CLAUDE_CONFIG_DIR").is_some() {
        Ok(config_dir()?.join(".claude.json"))
    } else {
        Ok(PathBuf::from(env::var_os("HOME").context("missing HOME")?).join(".claude.json"))
    }
}

pub fn status_command() -> Result<Option<String>> {
    Ok(read_json(&config_dir()?.join("settings.json"))?
        .pointer("/statusLine/command")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && s.trim() != "trp statusline")
        .map(str::to_owned))
}

pub fn trust(action: &str, path: &str) -> Result<()> {
    if action == "remove" && Path::new(path).try_exists()? {
        return Ok(());
    }
    let config = user_config()?;
    let config = match config.canonicalize() {
        Ok(target) => target,
        Err(e) if e.kind() == ErrorKind::NotFound && !config.is_symlink() => config,
        Err(e) => return Err(e.into()),
    };
    let directory = config.parent().context("missing config parent")?;
    crate::private_dir(directory)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join(".troupe-claude-trust.lock"))?;
    lock.lock()?;
    let mut changed = false;
    for _ in 0..4 {
        let original = read_json(&config)?;
        let mut doc = original.clone();
        let projects = doc
            .as_object_mut()
            .context("invalid Claude config")?
            .entry("projects")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .context("invalid Claude projects")?;
        match action {
            "add" => {
                let key = Path::new(path)
                    .canonicalize()?
                    .to_str()
                    .context("invalid path")?
                    .to_owned();
                let project = projects
                    .entry(&key)
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .context("invalid Claude project")?;
                if project.get("hasTrustDialogAccepted") == Some(&json!(true)) {
                    println!("{}", json!({"path":key,"added":changed}));
                    return Ok(());
                }
                ensure!(
                    !project.contains_key("hasTrustDialogAccepted"),
                    "Keeping the existing user trust decision"
                );
                project.insert("hasTrustDialogAccepted".into(), json!(true));
            }
            "remove" | "revoke" => {
                let Some(project) = projects.get_mut(path).and_then(Value::as_object_mut) else {
                    println!("removed");
                    return Ok(());
                };
                if project.get("hasTrustDialogAccepted") != Some(&json!(true)) {
                    println!("removed");
                    return Ok(());
                }
                project.remove("hasTrustDialogAccepted");
                if project.is_empty() {
                    projects.remove(path);
                }
            }
            _ => anyhow::bail!("invalid trust operation"),
        }
        let mut staged = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut staged, &doc)?;
        staged.write_all(b"\n")?;
        staged.as_file().sync_all()?;
        if read_json(&config)? != original {
            continue;
        }
        staged.persist(&config)?;
        changed = true;
    }
    anyhow::bail!("Claude trust update did not persist")
}
