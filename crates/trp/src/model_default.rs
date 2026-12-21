use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::PathBuf,
};

pub fn run(cli: &str, args: &[&str]) -> Result<()> {
    let home = PathBuf::from(env::var_os("HOME").context("missing HOME")?);
    let dir = match cli {
        "claude" => crate::claude::config_dir()?,
        "agy" => home.join(".gemini/antigravity-cli"),
        _ => bail!("unsupported CLI"),
    };
    let path = dir.join("settings.json");
    let path = if path.is_symlink() {
        path.canonicalize()?
    } else {
        path
    };
    let read = || -> Result<Value> {
        match fs::read(&path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(json!({})),
            Err(e) => Err(e.into()),
        }
    };
    match args {
        ["read"] => {
            let doc = read()?;
            ensure!(doc.is_object(), "invalid settings");
            println!(
                "{}",
                json!(doc.get("model").into_iter().collect::<Vec<_>>())
            );
        }
        ["restore", target, saved] => {
            let previous: Vec<Value> = serde_json::from_str(saved)?;
            let parent = path.parent().context("missing settings directory")?;
            if !parent.exists() {
                return Ok(());
            }
            let lock = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(parent.join(".troupe-model.lock"))?;
            lock.lock()?;
            for _ in 0..4 {
                let original = read()?;
                let Some(now) = original["model"].as_str() else {
                    return Ok(());
                };
                if now != *target && !(cli == "agy" && agy_slug(now) == agy_slug(target)) {
                    return Ok(());
                }
                let mut updated = original.clone();
                let fields = updated.as_object_mut().context("invalid settings")?;
                if let Some(value) = previous.first() {
                    fields.insert("model".into(), value.clone());
                } else {
                    fields.remove("model");
                }
                if updated == original {
                    return Ok(());
                }
                let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
                tmp.as_file()
                    .set_permissions(fs::metadata(&path)?.permissions())?;
                serde_json::to_writer_pretty(&mut tmp, &updated)?;
                tmp.write_all(b"\n")?;
                tmp.as_file().sync_all()?;
                if read()? == original {
                    tmp.persist(&path)?;
                    return Ok(());
                }
            }
            bail!("settings changed during restoration")
        }
        _ => bail!("invalid model-default operation"),
    }
    Ok(())
}

pub(crate) fn agy_slug(name: &str) -> String {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("-")
}

const AGY_MODEL_ECHO_ALIASES: &[(&str, &[&str])] = &[
    (
        "gemini-pro-orchestrator-neon",
        &["orchestrator-neon", "orchestrator-gemini-4-neon"],
    ),
    (
        "gemini-pro-orchestrator",
        &["orchestrator-carbon", "orchestrator-gemini-4-carbon"],
    ),
    (
        "gemini-pro-orchestrator-argon",
        &["orchestrator-argon", "orchestrator-gemini-4-argon"],
    ),
];

pub(crate) fn agy_echo_matches_model(label: &str, model: &str) -> bool {
    let label = agy_slug(label);
    label == agy_slug(model) || agy_orchestrator_from_echo(&label) == Some(model)
}

pub(crate) fn agy_orchestrator_from_echo(label: &str) -> Option<&'static str> {
    let label = agy_slug(label);
    AGY_MODEL_ECHO_ALIASES
        .iter()
        .find(|(_, echoes)| {
            echoes.iter().any(|echo| {
                label == *echo
                    || label
                        .strip_prefix(echo)
                        .is_some_and(|rest| rest.starts_with('-'))
            })
        })
        .map(|(model, _)| *model)
}

pub(crate) fn agy_orchestrator_hook_matches(actual: &str, target: &str) -> bool {
    match target {
        "gemini-pro-orchestrator-neon" => {
            actual == target || matches!(actual, "gemini-4-neon-high" | "gemini-4-hydrogen-high")
        }
        "gemini-pro-orchestrator" => {
            actual == target
                || matches!(
                    actual,
                    "gemini-4-carbon-high" | "gemini-4-neon-high" | "gemini-4-hydrogen-high"
                )
        }
        _ => false,
    }
}
