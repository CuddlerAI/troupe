use crate::prepare::git_value;
use anyhow::{Context, Result};
use rustix::fs::{Mode, OFlags, open};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::Path,
};

fn hooks(command: &str) -> Value {
    let hook = json!({"type":"command","command":command,"timeout":3});
    let tool = json!([{"matcher":"*","hooks":[hook]}]);
    json!({"SessionStart":[hook],"Stop":[hook],"PreInvocation":[hook],"PostInvocation":[hook],"PreToolUse":tool,"PostToolUse":tool})
}

fn stage(path: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("missing parent")?)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}

fn read_regular(path: &Path) -> std::io::Result<Vec<u8>> {
    if !path.symlink_metadata()?.is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let mut file = fs::File::from(open(path, flags, Mode::empty())?);
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok(data)
}

fn install(path: &Path, bytes: &[u8], records: Option<&Path>) -> Result<bool> {
    let record = if let Some(dir) = records {
        let target = std::path::absolute(path)?;
        let key = Sha256::digest(target.as_os_str().as_encoded_bytes());
        Some(dir.join(format!(".agy-{key:x}.sha256")))
    } else {
        None
    };
    let checksum = |data: &[u8]| format!("{:x}", Sha256::digest(data));
    let existing = match read_regular(path) {
        Ok(data) => Some(data),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(_) => return Ok(false),
    };
    if let Some(current) = &existing {
        if let Some(record) = &record
            && read_regular(record).ok().as_deref() != Some(checksum(current).as_bytes())
        {
            return Ok(false);
        }
        if current == bytes {
            return Ok(true);
        }
    }
    let tmp = stage(path, bytes)?;
    let pending = if let Some(record) = &record {
        Some((stage(record, checksum(bytes).as_bytes())?, record))
    } else {
        None
    };
    if existing.is_none() && record.is_some() {
        match tmp.persist_noclobber(path) {
            Ok(_) => {}
            Err(e) if e.error.kind() == ErrorKind::AlreadyExists => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    } else {
        if let Some(current) = existing
            && read_regular(path).ok() != Some(current)
        {
            return Ok(false);
        }
        tmp.persist(path)?;
    }
    if let Some((staged, record)) = pending {
        staged.persist(record)?;
    }
    Ok(true)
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
    let records = if git {
        Some(role.parent().context("missing Pane directory")?)
    } else {
        None
    };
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
    let rules =
        can_write && !tracked(RULES)? && install(&cwd.join(RULES), &fs::read(role)?, records)?;
    if rules {
        local_files.push(RULES);
    }
    let config = json!({"troupe":hooks("trp hook")});
    let local_hooks = can_write
        && !tracked(HOOKS)?
        && install(
            &cwd.join(HOOKS),
            &serde_json::to_vec_pretty(&config)?,
            records,
        )?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env,
        os::unix::fs::{MetadataExt, symlink},
        process::Command,
    };

    fn scenario(
        kind: &str,
        check: impl FnOnce(&Path, &Path, &dyn Fn() -> Result<Value>) -> Result<()>,
    ) -> Result<()> {
        const CHILD: &str = "TRP_TEST_AGY_CONFIG";
        if env::var_os(CHILD).is_some() {
            return prepare(Path::new("work"), Path::new("pane/role.md"), kind);
        }
        let home = tempfile::tempdir()?;
        let cwd = home.path().join("work");
        let role = home.path().join("pane/role.md");
        fs::create_dir(&cwd)?;
        fs::create_dir(role.parent().unwrap())?;
        fs::write(&role, "v1")?;
        if kind == "gitWorktree" {
            git_value(&cwd, &["init"])?;
            commit(&cwd)?;
        }
        let configure = || {
            let output = Command::new(env::current_exe()?)
                .args([
                    "--exact",
                    std::thread::current().name().unwrap(),
                    "--nocapture",
                ])
                .current_dir(home.path())
                .env_clear()
                .env("HOME", home.path())
                .env("PATH", env::var_os("PATH").unwrap())
                .env(CHILD, "1")
                .output()?;
            assert!(output.status.success(), "{output:?}");
            let stdout = String::from_utf8(output.stdout)?;
            let line = stdout
                .lines()
                .find(|s| s.starts_with('{'))
                .context("missing agy placement")?;
            Ok(serde_json::from_str(line)?)
        };
        check(&cwd, &role, &configure)
    }

    #[test]
    fn pane_atomically_refreshes_changed_rules_and_hooks() -> Result<()> {
        scenario("pane", |cwd, role, configure| {
            let local = json!({"messageRules":false,"globalHooks":false});
            assert_eq!(configure()?, local);
            let rules = cwd.join(".agents/AGENTS.md");
            let hooks = cwd.join(".agents/hooks.json");
            let expected_hooks = fs::read(&hooks)?;
            fs::write(role, "v2")?;
            fs::write(&hooks, "old hooks")?;
            let inodes =
                || Ok::<_, std::io::Error>((rules.metadata()?.ino(), hooks.metadata()?.ino()));
            let old = inodes()?;
            assert_eq!(configure()?, local);
            let new = inodes()?;
            assert_ne!(old.0, new.0);
            assert_ne!(old.1, new.1);
            assert_eq!(fs::read_to_string(&rules)?, "v2");
            assert_eq!(fs::read(&hooks)?, expected_hooks);
            assert_eq!(configure()?, local);
            assert_eq!(inodes()?, new);
            Ok(())
        })
    }

    #[test]
    fn pane_rejects_links_and_non_files_without_touching_the_target() -> Result<()> {
        scenario("pane", |cwd, role, configure| {
            let agents = cwd.join(".agents");
            let outside = role.with_file_name("outside");
            configure()?;
            for name in ["AGENTS.md", "hooks.json"] {
                let target = agents.join(name);
                let fallback =
                    json!({"messageRules":name=="AGENTS.md","globalHooks":name=="hooks.json"});
                fs::remove_file(&target)?;
                symlink(&outside, &target)?;
                assert_eq!(configure()?, fallback);
                assert!(!outside.exists());
                assert_eq!(fs::read_link(&target)?, outside);
                fs::write(&outside, "user")?;
                assert_eq!(configure()?, fallback);
                assert_eq!(fs::read_link(&target)?, outside);
                assert_eq!(fs::read_to_string(&outside)?, "user");
                fs::remove_file(&outside)?;
                fs::remove_file(&target)?;
                fs::create_dir(&target)?;
                assert_eq!(configure()?, fallback);
                fs::remove_dir(&target)?;
            }
            Ok(())
        })
    }

    #[test]
    fn pane_does_not_write_through_an_agents_symlink() -> Result<()> {
        scenario("pane", |cwd, role, configure| {
            let outside = role.with_file_name("outside");
            fs::create_dir(&outside)?;
            symlink(&outside, cwd.join(".agents"))?;
            assert_eq!(
                configure()?,
                json!({"messageRules":true,"globalHooks":true})
            );
            assert_eq!(fs::read_link(cwd.join(".agents"))?, outside);
            assert!(fs::read_dir(outside)?.next().is_none());
            Ok(())
        })
    }

    #[test]
    fn plain_leaves_the_user_directory_untouched() -> Result<()> {
        scenario("plain", |cwd, _, configure| {
            assert_eq!(
                configure()?,
                json!({"messageRules":true,"globalHooks":true})
            );
            assert!(fs::read_dir(cwd)?.next().is_none());
            Ok(())
        })
    }

    fn commit(cwd: &Path) -> Result<()> {
        git_value(
            cwd,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.org",
                "commit",
                "--no-gpg-sign",
                "--allow-empty",
                "-m",
                "fixture",
            ],
        )?;
        Ok(())
    }

    #[test]
    fn git_worktree_refreshes_only_its_own_unchanged_installation() -> Result<()> {
        scenario("gitWorktree", |cwd, role, configure| {
            let local = json!({"messageRules":false,"globalHooks":false});
            assert_eq!(configure()?, local);
            let rules = cwd.join(".agents/AGENTS.md");
            for version in ["v2", "v3"] {
                let before = rules.metadata()?.ino();
                fs::write(role, version)?;
                assert_eq!(configure()?, local);
                assert_ne!(rules.metadata()?.ino(), before);
                assert_eq!(fs::read_to_string(&rules)?, version);
            }
            assert!(git_value(cwd, &["status", "--porcelain"])?.is_empty());
            Ok(())
        })
    }

    #[test]
    fn git_worktree_does_not_adopt_preexisting_untracked_files() -> Result<()> {
        scenario("gitWorktree", |cwd, role, configure| {
            fs::create_dir(cwd.join(".agents"))?;
            let rules = cwd.join(".agents/AGENTS.md");
            let hooks = cwd.join(".agents/hooks.json");
            fs::write(&rules, "v1")?;
            fs::write(&hooks, r#"{"user":{}}"#)?;
            let fallback = json!({"messageRules":true,"globalHooks":true});
            assert_eq!(configure()?, fallback);
            fs::write(role, "v2")?;
            assert_eq!(configure()?, fallback);
            assert_eq!(fs::read_to_string(rules)?, "v1");
            assert_eq!(fs::read_to_string(hooks)?, r#"{"user":{}}"#);
            Ok(())
        })
    }

    #[test]
    fn git_worktree_preserves_external_edits_to_each_file_independently() -> Result<()> {
        scenario("gitWorktree", |cwd, role, configure| {
            configure()?;
            let rules = cwd.join(".agents/AGENTS.md");
            let hooks = cwd.join(".agents/hooks.json");
            fs::write(&hooks, "user hooks")?;
            fs::write(role, "v2")?;
            assert_eq!(
                configure()?,
                json!({"messageRules":false,"globalHooks":true})
            );
            assert_eq!(fs::read_to_string(&rules)?, "v2");
            fs::write(&rules, "user rules")?;
            fs::write(role, "v3")?;
            assert_eq!(
                configure()?,
                json!({"messageRules":true,"globalHooks":true})
            );
            assert_eq!(fs::read_to_string(rules)?, "user rules");
            assert_eq!(fs::read_to_string(hooks)?, "user hooks");
            Ok(())
        })
    }

    #[test]
    fn git_worktree_protects_tracked_files_even_after_a_local_installation() -> Result<()> {
        scenario("gitWorktree", |cwd, role, configure| {
            configure()?;
            let rules = ".agents/AGENTS.md";
            let hooks = ".agents/hooks.json";
            let original_hooks = fs::read(cwd.join(hooks))?;
            git_value(cwd, &["add", "-f", rules])?;
            commit(cwd)?;
            git_value(cwd, &["rm", "--cached", rules])?;
            git_value(cwd, &["add", "-f", hooks])?;
            fs::write(role, "v2")?;
            assert_eq!(
                configure()?,
                json!({"messageRules":true,"globalHooks":true})
            );
            assert_eq!(fs::read_to_string(cwd.join(rules))?, "v1");
            assert_eq!(fs::read(cwd.join(hooks))?, original_hooks);
            Ok(())
        })
    }
}
