mod writer;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::ffi::OsStrExt,
    path::{Component, Path},
};

pub(crate) const CHUNK: u64 = 2 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub(crate) struct Manifest {
    pub size: u64,
    pub sha256: String,
}

fn manifest(path: &str) -> Result<Manifest> {
    let mut hash = Sha256::new();
    let size = io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(Manifest {
        size,
        sha256: format!("{:x}", hash.finalize()),
    })
}

fn untracked_files(
    repository: &Path,
    limit: Option<u64>,
) -> Result<Vec<(std::path::PathBuf, fs::Metadata)>> {
    let files = crate::prepare::repository_git(repository)
        .args(["ls-files", "--others", "--exclude-standard", "-z"])
        .output()?;
    ensure!(
        files.status.success(),
        "git ls-files: {}",
        String::from_utf8_lossy(&files.stderr)
    );
    let mut entries = Vec::new();
    let mut size = 0u64;
    for name in files
        .stdout
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let relative = Path::new(OsStr::from_bytes(name));
        let source = repository.join(relative);
        let metadata = source.symlink_metadata()?;
        let kind = metadata.file_type();
        ensure!(
            kind.is_file() || kind.is_symlink(),
            "unsupported untracked file: {}",
            relative.display()
        );
        if let Some(limit) = limit {
            size = size.saturating_add(metadata.len());
            ensure!(
                size <= limit,
                "Untracked files exceed 50 MiB. Open the source terminal, commit or ignore files, then retry Handoff."
            );
        }
        entries.push((relative.to_owned(), metadata));
    }
    Ok(entries)
}

fn archive(repository: &Path, output: &Path, size_limit: Option<u64>) -> Result<()> {
    let temp =
        tempfile::NamedTempFile::new_in(output.parent().context("missing archive directory")?)?;
    let mut tar = tar::Builder::new(temp);
    tar.follow_symlinks(false);
    for (relative, metadata) in untracked_files(repository, size_limit)? {
        let source = repository.join(&relative);
        if size_limit.is_some() {
            let mut header = tar::Header::new_gnu();
            header.set_metadata_in_mode(&metadata, tar::HeaderMode::Deterministic);
            if metadata.is_symlink() {
                tar.append_link(&mut header, relative, fs::read_link(&source)?)?;
            } else {
                use std::os::unix::fs::PermissionsExt;
                header.set_mode(metadata.permissions().mode() & 0o777);
                tar.append_data(&mut header, relative, File::open(&source)?)?;
            }
        } else {
            tar.append_path_with_name(source, relative)?;
        }
    }
    tar.into_inner()?.persist_noclobber(output)?;
    Ok(())
}

fn extract(archive: &Path, directory: &Path) -> Result<()> {
    ensure!(
        !directory.try_exists()?,
        "archive destination already exists"
    );
    let staged = tempfile::tempdir_in(directory.parent().context("missing extraction directory")?)?;
    unpack_files(archive, staged.path(), false)?;
    fs::rename(staged.path(), directory)?;
    Ok(())
}

fn unpack_files(archive: &Path, directory: &Path, replace_tracked: bool) -> Result<()> {
    let mut tar = tar::Archive::new(File::open(archive)?);
    tar.set_overwrite(replace_tracked);
    for entry in tar.entries()? {
        let mut entry = entry?;
        ensure!(
            entry.path()?.components().all(|part| matches!(part,
            Component::Normal(name) if !name.as_bytes().eq_ignore_ascii_case(b".git"))),
            "invalid path in sync archive"
        );
        let kind = entry.header().entry_type();
        ensure!(
            kind.is_file() || kind.is_symlink(),
            "unsupported sync archive entry"
        );
        if replace_tracked {
            let dest = directory.join(entry.path()?);
            ensure!(
                kind.is_file() && dest.symlink_metadata()?.is_file(),
                "invalid filtered file in writer snapshot"
            );
        }
        ensure!(entry.unpack_in(directory)?, "invalid path in sync archive");
    }
    Ok(())
}

pub(crate) fn run(args: &[&str]) -> Result<()> {
    match args {
        ["archive", repo, out] => archive(Path::new(repo), Path::new(out), None)?,
        ["writer-check", repo, dir, branch] => writer::check(repo, dir, branch)?,
        ["writer-pack", repo, dir, branch, out] => {
            println!("{}", writer::pack(repo, dir, branch, Path::new(out))?);
        }
        ["writer-restore", repo, dir, branch, archive, receipt] => {
            writer::restore(repo, dir, branch, Path::new(archive), receipt)?;
        }
        ["writer-remove", repo, dir, branch, receipt] => {
            writer::remove(repo, dir, branch, receipt)?
        }
        ["extract", input, dir] => extract(Path::new(input), Path::new(dir))?,
        ["manifest", path] => println!("{}", serde_json::to_string(&manifest(path)?)?),
        ["begin", target] => {
            let parent = Path::new(target)
                .parent()
                .context("missing sync directory")?;
            let (_, stage) = tempfile::Builder::new()
                .prefix(".trp-sync-")
                .tempfile_in(parent)?
                .keep()?;
            println!("{}", serde_json::to_string(&stage)?);
        }
        ["read", path, offset, size] => {
            let size = size.parse()?;
            ensure!(size <= CHUNK, "sync chunk exceeds 2 MiB");
            let mut file = File::open(path)?;
            file.seek(SeekFrom::Start(offset.parse()?))?;
            let read = io::copy(&mut file.take(size), &mut io::stdout().lock())?;
            ensure!(read == size, "incomplete sync chunk");
        }
        ["write", stage, offset] => {
            let mut file = OpenOptions::new().append(true).open(stage)?;
            ensure!(
                file.metadata()?.len() == offset.parse::<u64>()?,
                "unexpected sync offset"
            );
            let mut bytes = Vec::new();
            io::stdin().lock().take(CHUNK + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 <= CHUNK, "sync chunk exceeds 2 MiB");
            file.write_all(&bytes)?;
        }
        ["finish", stage, target, size, sha256] => {
            let actual = manifest(stage)?;
            ensure!(
                actual.size == size.parse::<u64>()? && actual.sha256 == *sha256,
                "sync size or SHA-256 mismatch"
            );
            fs::rename(stage, target)?;
        }
        ["cancel", stage] => fs::remove_file(stage)?,
        _ => bail!("invalid trp sync arguments"),
    }
    Ok(())
}
