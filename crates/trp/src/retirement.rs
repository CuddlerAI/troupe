use crate::hc::{Peer, validate_pane};
use anyhow::Result;
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
    time::Duration,
};

fn read_generation(path: &Path) -> Result<Option<u64>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text.parse()?)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn through(pane: &str) -> Result<Option<u64>> {
    read_generation(
        &crate::machine_data()?
            .join("retired-docs")
            .join(crate::control_namespace()?)
            .join(pane),
    )
}

fn directory_lock() -> Result<(std::path::PathBuf, File)> {
    let dir = crate::machine_data()?
        .join("retired-docs")
        .join(crate::control_namespace()?);
    crate::private_dir(&dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(".lock"))?;
    Ok((dir, lock))
}

pub(crate) fn active_request(pane: &str, generation: u64) -> Result<File> {
    let (dir, lock) = directory_lock()?;
    lock.lock_shared()?;
    anyhow::ensure!(
        read_generation(&dir.join(pane))?.is_none_or(|retired| generation > retired),
        "doc launch retired"
    );
    Ok(lock)
}

fn record(pane: &str, through: u64) -> Result<()> {
    let (dir, lock) = directory_lock()?;
    lock.lock()?;
    let path = dir.join(pane);
    if read_generation(&path)?.is_none_or(|old| old < through) {
        let temp = dir.join(".next");
        let mut file = File::create(&temp)?;
        write!(file, "{through}")?;
        file.sync_all()?;
        fs::rename(temp, path)?;
    }
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub fn run(pane: &str, through: &str) -> Result<()> {
    validate_pane(pane)?;
    let through: u64 = through.parse()?;
    record(pane, through)?;

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut peer = Peer::bounded(Duration::from_secs(3)).await?;
            for suffix in ['h', 'c', 'r'] {
                let name = crate::hc::doc_name(&crate::control_namespace()?, pane, suffix);
                if suffix != 'h' {
                    for slot in 0..crate::hc::WINDOW as u8 {
                        let body_name = crate::doc_body::slot_name(&name, slot)?;
                        let body = peer.get(&body_name, None).await?;
                        if !body.entries().is_empty()
                            && body
                                .entries()
                                .iter()
                                .all(|entry| entry.generation() <= through)
                        {
                            peer.set(&body_name, None, body.version, Value::Null)
                                .await?;
                        }
                    }
                }
                let doc = peer.get(&name, None).await?;
                if doc
                    .entries()
                    .iter()
                    .all(|entry| entry.generation() <= through)
                {
                    peer.set(&name, None, doc.version, Value::Null).await?;
                }
            }
            crate::hook_body::prune(pane, &mut peer).await
        })
}
