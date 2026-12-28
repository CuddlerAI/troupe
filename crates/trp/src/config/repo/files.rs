use super::{Files, PROJECT, role_file, validate};
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{AtFlags, FlockOperation, Mode, OFlags, flock, mkdirat, open, openat, renameat, unlinkat},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

const LIMIT: u64 = 2 * 1024 * 1024;

fn directory(parent: &File, name: &str) -> Result<Option<File>> {
    let flags = OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match openat(parent, name, flags, Mode::empty()) {
        Ok(fd) => Ok(Some(fd.into())),
        Err(Errno::NOENT) => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Expected a real directory for {name}")),
    }
}

fn read(dir: &File, name: &str) -> Result<Option<String>> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file: File = match openat(dir, name, flags, Mode::empty()) {
        Ok(fd) => fd.into(),
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => {
            return Err(e).with_context(|| format!("Cannot open {name} without following links"));
        }
    };
    ensure!(
        file.metadata()?.is_file(),
        "Expected a regular file for {name}"
    );
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= LIMIT, "{name} exceeds 2 MiB");
    Ok(Some(text))
}

fn load(dir: &File) -> Result<Option<Files>> {
    let Some(raw) = read(dir, PROJECT)? else {
        return Ok(None);
    };
    let mut files = Files::from([(PROJECT.to_owned(), raw)]);
    let manifest = super::manifest(&files)?;
    for key in ["rules.md", "manager.md", "dashboard.json"] {
        if let Some(text) = read(dir, key)? {
            files.insert(key.to_owned(), text);
        }
    }
    if let Some(roles) = directory(dir, "roles")? {
        for role in manifest.roles {
            if let Some(text) = read(&roles, &format!("{}.md", role.role))? {
                files.insert(role_file(&role.role), text);
            }
        }
    }
    Ok(Some(files))
}

pub(crate) fn scan_error(reason: &str) -> String {
    let reason = reason
        .strip_prefix("Invalid .troupe configuration: ")
        .unwrap_or(reason);
    if let Some(path) = reason.strip_prefix("Remove credentials from .troupe/") {
        let path = match path {
            "project.json" | "manager.md" | "rules.md" | "dashboard.json" => path,
            _ if path
                .strip_prefix("roles/")
                .and_then(|file| file.strip_suffix(".md"))
                .is_some_and(troupe_contract::repo_config::valid_slug)
                && !crate::config::portable_scan::contains_credentials(path) =>
            {
                path
            }
            _ => "roles/*.md",
        };
        return format!("Remove credentials from .troupe/{path}");
    }
    if reason.starts_with("Invalid dashboard.json") || reason.starts_with("Unsupported dashboard") {
        return "Invalid .troupe/dashboard.json".into();
    }
    if reason.starts_with("Invalid scope in manager.md") {
        return "Invalid scope in .troupe/manager.md".into();
    }
    "Invalid .troupe configuration. Check .troupe/project.json and managed files.".into()
}

fn check_entries(dir: &File, prefix: &str, files: &Files) -> Result<()> {
    for entry in rustix::fs::Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_str()?;
        if matches!(name, "." | "..") {
            continue;
        }
        if prefix.is_empty() && name == "roles" {
            let roles = directory(dir, name)?.context("Missing roles directory")?;
            check_entries(&roles, "roles/", files)?;
        } else {
            ensure!(
                files.contains_key(&format!("{prefix}{name}")),
                "Unexpected .troupe file"
            );
        }
    }
    Ok(())
}

pub(crate) fn check_candidate(path: &Path) -> Result<()> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let path = path.components().collect::<std::path::PathBuf>();
    let dir =
        File::from(open(path, flags, Mode::empty()).context("Expected a real .troupe directory")?);
    flock(&dir, FlockOperation::NonBlockingLockShared)?;
    let files = load(&dir)
        .map_err(|error| anyhow::anyhow!(scan_error(&error.to_string())))?
        .context("Missing .troupe/project.json")?;
    check_entries(&dir, "", &files).context("Check for unexpected .troupe files")?;
    let warnings =
        validate(&files).map_err(|error| anyhow::anyhow!(scan_error(&error.to_string())))?;
    if let Some(warning) = warnings.first() {
        let path = warning
            .rsplit_once(" in .troupe/")
            .map_or("", |(_, path)| path);
        anyhow::bail!("Remove personal paths from .troupe/{path}");
    }
    Ok(())
}

fn replace(dir: &File, name: &str, contents: Option<&String>) -> Result<()> {
    if let Some(text) = contents {
        let tmp = format!(".troupe-{}.tmp", trp::channels::random_id()?);
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let mut file: File = openat(dir, &tmp, flags, Mode::from_raw_mode(0o600))?.into();
        let result = (|| -> Result<()> {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            renameat(dir, &tmp, dir, name)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = unlinkat(dir, &tmp, AtFlags::empty());
        }
        result?;
    } else {
        unlinkat(dir, name, AtFlags::empty())?;
    }
    Ok(())
}

fn write(dir: &File, old: &Files, new: &Files) -> Result<Reply> {
    let mut keys: Vec<_> = old
        .keys()
        .chain(new.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|k| old.get(*k) != new.get(*k))
        .collect();
    keys.sort_by_key(|k| k.as_str() == PROJECT);
    let mut roles = directory(dir, "roles")?;
    let needs_roles = keys.iter().any(|key| key.starts_with("roles/"));
    let created = needs_roles && roles.is_none();
    if created {
        mkdirat(dir, "roles", Mode::from_raw_mode(0o700))?;
        roles = directory(dir, "roles")?;
    }
    let mut done = Vec::new();
    let result = (|| -> Result<Reply> {
        for key in keys {
            let (parent, name) = match key.strip_prefix("roles/") {
                Some(name) => (roles.as_ref().context("Missing roles directory")?, name),
                None => (dir, key.as_str()),
            };
            if read(parent, name)?.as_ref() != old.get(key) {
                return Ok(Reply::Changed);
            }
            replace(parent, name, new.get(key))?;
            done.push((key, parent, name));
        }
        dir.sync_all()?;
        if needs_roles {
            if let Some(roles) = &roles {
                roles.sync_all()?;
            }
            if !new.keys().any(|k| k.starts_with("roles/")) {
                match unlinkat(dir, "roles", AtFlags::REMOVEDIR) {
                    Ok(()) | Err(Errno::NOTEMPTY) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(Reply::Saved)
    })();
    if !matches!(result, Ok(Reply::Saved)) {
        for (key, parent, name) in done.into_iter().rev() {
            if read(parent, name)?.as_ref() == new.get(key) {
                replace(parent, name, old.get(key))?;
            }
        }
        if created {
            let _ = unlinkat(dir, "roles", AtFlags::REMOVEDIR);
        }
    }
    result
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Change {
    pub expected: String,
    pub files: Files,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Reply {
    Missing,
    Loaded {
        files: Files,
        branch: Option<String>,
    },
    Changed,
    Invalid(String),
    Saved,
    Created {
        branch: Option<String>,
        fingerprint: String,
    },
    Removed,
}

fn perform(root: &Path, change: Option<Change>) -> Result<Reply> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let repository = match open(root, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT | Errno::NOTDIR) => return Ok(Reply::Missing),
        Err(e) => return Err(e.into()),
    };
    let Some(dir) = directory(&repository, ".troupe")? else {
        return Ok(Reply::Missing);
    };
    let locked = flock(
        &dir,
        if change.is_some() {
            FlockOperation::NonBlockingLockExclusive
        } else {
            FlockOperation::NonBlockingLockShared
        },
    );
    if change.is_some() && locked == Err(Errno::WOULDBLOCK) {
        return Ok(Reply::Changed);
    }
    locked?;
    if let Some(change) = change {
        let Ok(Some(old)) = load(&dir) else {
            return Ok(Reply::Changed);
        };
        if super::fingerprint(&old) != change.expected {
            return Ok(Reply::Changed);
        }
        validate(&change.files)?;
        return write(&dir, &old, &change.files);
    }
    let Some(files) = load(&dir)? else {
        return Ok(Reply::Missing);
    };
    validate(&files)?;
    Ok(Reply::Loaded {
        files,
        branch: branch(root)?,
    })
}

pub(crate) fn execute(root: &Path, change: Option<Change>) -> Reply {
    perform(root, change)
        .unwrap_or_else(|err| Reply::Invalid(format!("Invalid .troupe configuration: {err:#}")))
}

fn branch(root: &Path) -> Result<Option<String>> {
    if root.join(".git").try_exists()? {
        let output = crate::prepare::repository_git(root)
            .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
            .output()?;
        return Ok(output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned()));
    }
    Ok(None)
}

fn remove_known(repository: &File, dir: &File, files: &Files) -> Result<()> {
    for key in files.keys() {
        let (parent, name) = match key.strip_prefix("roles/") {
            Some(name) => {
                let roles = directory(dir, "roles")?.context("Missing roles directory")?;
                (roles, name.to_owned())
            }
            None => (dir.try_clone()?, key.clone()),
        };
        let _ = unlinkat(&parent, &name, AtFlags::empty());
    }
    if directory(dir, "roles")?.is_some() {
        let _ = unlinkat(dir, "roles", AtFlags::REMOVEDIR);
    }
    unlinkat(repository, ".troupe", AtFlags::REMOVEDIR)?;
    Ok(())
}

pub(crate) fn create(root: &Path, files: &Files) -> Result<Reply> {
    validate(files)?;
    let branch = branch(root)?;
    let repository: File = open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into();
    match mkdirat(&repository, ".troupe", Mode::from_raw_mode(0o700)) {
        Ok(()) => {}
        Err(Errno::EXIST) => return Ok(Reply::Changed),
        Err(error) => return Err(error.into()),
    }
    let dir = directory(&repository, ".troupe")?.context("Missing created .troupe")?;
    flock(&dir, FlockOperation::LockExclusive)?;
    let old = Files::new();
    match write(&dir, &old, files) {
        Ok(Reply::Saved) => Ok(Reply::Created {
            branch,
            fingerprint: super::fingerprint(files),
        }),
        Ok(reply) => {
            let _ = remove_known(&repository, &dir, files);
            Ok(reply)
        }
        Err(error) => {
            let _ = remove_known(&repository, &dir, files);
            Err(error)
        }
    }
}

pub(crate) fn remove(root: &Path, expected: &str) -> Result<Reply> {
    let repository: File = open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into();
    let Some(dir) = directory(&repository, ".troupe")? else {
        return Ok(Reply::Missing);
    };
    flock(&dir, FlockOperation::LockExclusive)?;
    let Some(files) = load(&dir)? else {
        return Ok(Reply::Changed);
    };
    if super::fingerprint(&files) != expected {
        return Ok(Reply::Changed);
    }
    match write(&dir, &files, &Files::new())? {
        Reply::Saved => {
            unlinkat(&repository, ".troupe", AtFlags::REMOVEDIR)?;
            Ok(Reply::Removed)
        }
        reply => Ok(reply),
    }
}

fn read_change(path: &Path) -> Result<Change> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file: File = open(path, flags, Mode::empty())?.into();
    let stat = file.metadata()?;
    ensure!(
        stat.is_file()
            && stat.mode() & 0o777 == 0o600
            && stat.uid() == rustix::process::geteuid().as_raw(),
        "Expected a private .troupe upload"
    );
    Ok(serde_json::from_reader(std::io::BufReader::new(file))?)
}

pub(crate) fn cli(
    root: &Path,
    input: Option<&Path>,
    create_mode: bool,
    remove_expected: Option<&str>,
) -> Result<()> {
    let result = if let Some(expected) = remove_expected {
        remove(root, expected)?
    } else if create_mode {
        let file = input.context("Missing .troupe creation upload")?;
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file: File = open(file, flags, Mode::empty())?.into();
        let stat = file.metadata()?;
        ensure!(
            stat.is_file()
                && stat.mode() & 0o777 == 0o600
                && stat.uid() == rustix::process::geteuid().as_raw(),
            "Expected a private .troupe upload"
        );
        let files: Files = serde_json::from_reader(std::io::BufReader::new(file))?;
        create(root, &files)?
    } else {
        execute(root, input.map(read_change).transpose()?)
    };
    serde_json::to_writer(std::io::stdout(), &result)?;
    Ok(())
}
