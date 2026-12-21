use crate::prepare::git_value;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path};

fn hooks(command: &str) -> Value {
    let hook = json!({"type":"command","command":command,"timeout":3});
    let tool = json!([{"matcher":"*","hooks":[hook]}]);
    json!({"SessionStart":[hook],"Stop":[hook],"PreInvocation":[hook],"PostInvocation":[hook],"PreToolUse":tool,"PostToolUse":tool})
}

fn install(path: &Path, bytes: &[u8]) -> Result<bool> {
    if path.is_symlink() {
        return Ok(false);
    }
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("missing parent")?)?;
    tmp.write_all(bytes)?;
    match tmp.persist_noclobber(path) {
        Ok(_) => Ok(true),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(path.is_file() && fs::read(path)? == bytes)
        }
        Err(e) => Err(e.into()),
    }
}

fn exclude(cwd: &Path, names: &[&str]) -> Result<()> {
    let path = git_value(
        cwd,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/exclude",
        ],
    )?;
    let path = Path::new(&path);
    crate::private_dir(path.parent().context("missing git info directory")?)?;
    let mut file = fs::OpenOptions::new()
        .append(true)
        .read(true)
        .create(true)
        .open(path)?;
    file.lock()?;
    let mut data = Vec::new();
    use std::io::Read;
    file.read_to_end(&mut data)?;
    for name in names {
        let pattern = format!("/{name}");
        if !data
            .split(|b| *b == b'\n')
            .any(|line| line.strip_suffix(b"\r").unwrap_or(line) == pattern.as_bytes())
        {
            if !data.is_empty() && !data.ends_with(b"\n") {
                data.push(b'\n');
                file.write_all(b"\n")?;
            }
            writeln!(file, "# Troupe agy\n{pattern}")?;
        }
    }
    file.sync_all()?;
    Ok(())
}

fn global_hooks() -> Result<()> {
    let home = std::env::var_os("HOME").context("missing HOME")?;
    let dir = Path::new(&home).join(".gemini/config");
    crate::private_dir(&dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(".troupe-hooks.lock"))?;
    lock.lock()?;
    let mut path = dir.join("hooks.json");
    if path.is_symlink() {
        path = path.canonicalize()?;
    }
    let troupe = hooks(
        r#"if [ "$TROUPE_AGY_GLOBAL_HOOKS" = 1 ] && [ "$TROUPE_LAUNCHED" = 1 ]; then exec trp hook; fi"#,
    );
    let read = || match fs::read(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(b"{}".to_vec()),
        other => other,
    };
    for _ in 0..4 {
        let original = read()?;
        let mut config: Value = serde_json::from_slice(&original)?;
        let blocks = config.as_object_mut().context("invalid global agy hooks")?;
        if let Some(existing) = blocks.get("troupe") {
            anyhow::ensure!(
                existing == &troupe,
                "Global agy troupe block already in use"
            );
            return Ok(());
        }
        blocks.insert("troupe".into(), troupe.clone());
        let mut file = tempfile::NamedTempFile::new_in(path.parent().context("missing parent")?)?;
        serde_json::to_writer_pretty(&mut file, &config)?;
        file.as_file().sync_all()?;
        if read()? == original {
            file.persist(&path)?;
        }
    }
    anyhow::bail!("agy global hooks update did not persist")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AgyKind {
    GitWorktree,
    Pane,
    Plain,
}

impl AgyKind {
    fn parse(kind: &str) -> Result<Self> {
        match kind {
            "gitWorktree" => Ok(Self::GitWorktree),
            "pane" => Ok(Self::Pane),
            "plain" => Ok(Self::Plain),
            _ => anyhow::bail!("Invalid agy setup type: {kind}"),
        }
    }
}

pub fn prepare(cwd: &Path, role: &Path, kind: &str) -> Result<()> {
    let kind = AgyKind::parse(kind)?;
    if kind == AgyKind::Plain {
        global_hooks()?;
        println!("\n{}", json!({"messageRules":true,"globalHooks":true}));
        return Ok(());
    }
    let git = kind == AgyKind::GitWorktree;
    const RULES: &str = ".agents/AGENTS.md";
    const HOOKS: &str = ".agents/hooks.json";
    let agents = cwd.join(".agents");
    let mut local_files = Vec::new();
    let tracked = |name: &str| -> Result<bool> {
        Ok(git
            && (!git_value(cwd, &["ls-files", "--", name])?.is_empty()
                || !git_value(cwd, &["ls-tree", "HEAD", "--", name])?.is_empty()))
    };
    if !agents.exists() && !agents.is_symlink() && !tracked(".agents")? {
        crate::private_dir(&agents)?;
    }
    let can_write = agents.is_dir() && !agents.is_symlink();
    let rules = can_write && !tracked(RULES)? && install(&cwd.join(RULES), &fs::read(role)?)?;
    if rules {
        local_files.push(RULES);
    }
    let config = json!({"troupe":hooks("trp hook")});
    let local_hooks = can_write
        && !tracked(HOOKS)?
        && install(&cwd.join(HOOKS), &serde_json::to_vec_pretty(&config)?)?;
    if local_hooks {
        local_files.push(HOOKS);
    } else {
        global_hooks()?;
    }
    if git && !local_files.is_empty() {
        exclude(cwd, &local_files)?;
    }
    println!(
        "\n{}",
        json!({"messageRules":!rules,"globalHooks":!local_hooks})
    );
    Ok(())
}
