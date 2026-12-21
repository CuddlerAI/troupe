use crate::hc::{Entry, Peer};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    path::PathBuf,
    time::Duration,
};

const CHUNK: u64 = 256 * 1024;
fn dir(pane: &str, control_id: &str) -> Result<PathBuf> {
    crate::hc::validate_pane(pane)?;
    crate::validate_control_id(control_id)?;
    Ok(crate::machine_data()?
        .join("hook-bodies")
        .join(control_id)
        .join(pane))
}
fn valid_ref(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn collect_unreferenced(dir: &std::path::Path, doc: &crate::hc::Doc) -> Result<()> {
    for file in fs::read_dir(dir)? {
        let file = file?;
        let id = file.file_name();
        if let Some(id) = id.to_str()
            && valid_ref(id)
            && !doc
                .entries()
                .iter()
                .any(|e| e.body_ref.as_deref() == Some(id))
        {
            fs::remove_file(file.path())?;
        }
    }
    Ok(())
}
async fn lock(dir: &std::path::Path) -> Result<File> {
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("writer.lock"))?;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => {
                tokio::time::sleep(Duration::from_millis(1)).await
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(lock)
}
pub async fn prune(pane: &str, peer: &mut Peer) -> Result<()> {
    let dir = dir(pane, &crate::control_namespace()?)?;
    if dir.try_exists()? {
        let _lock = lock(&dir).await?;
        let doc = peer
            .get(
                &crate::hc::doc_name(&crate::control_namespace()?, pane, 'h'),
                None,
            )
            .await?;
        collect_unreferenced(&dir, &doc)?;
    }
    Ok(())
}

pub async fn append(pane: &str, peer: &mut Peer, name: &str, mut entry: Entry) -> Result<()> {
    let dir = dir(pane, &crate::control_namespace()?)?;
    crate::private_dir(&dir)?;
    let _lock = lock(&dir).await?;
    let mut doc = peer.get(name, None).await?;
    ensure!(doc.accepts(&entry)?, "doc launch retired");
    collect_unreferenced(&dir, &doc)?;
    let id = trp::channels::random_id()?;
    serde_json::to_writer(File::create_new(dir.join(&id))?, &entry.data)?;
    entry.body_ref = Some(id);
    entry.data = json!("New content");
    peer.append(name, None, &mut doc, &entry).await
}

pub fn read(pane: &str, id: &str, offset: &str, control_id: &str) -> Result<()> {
    ensure!(valid_ref(id), "invalid body reference");
    let mut f = File::open(dir(pane, control_id)?.join(id))?;
    f.seek(SeekFrom::Start(offset.parse()?))?;
    io::copy(&mut f.take(CHUNK), &mut io::stdout().lock())?;
    Ok(())
}

pub async fn fetch(
    peer: &mut Peer,
    on: Option<&str>,
    short: &str,
    id: &str,
    control_id: &str,
) -> Result<Value> {
    ensure!(valid_ref(id), "invalid body reference");
    let mut bytes = Vec::new();
    loop {
        let offset = bytes.len().to_string();
        let mut argv = vec!["trp", "read-hook", short, id, &offset];
        if !control_id.is_empty() {
            argv.push(control_id);
        }
        let result = peer
            .call(
                "machine.exec",
                json!({"on":on,"argv":argv,"env":{"TROUPE_CONTROL_ID":""}}),
            )
            .await?;
        ensure!(
            control_id.is_empty() || result["code"] != 2,
            "Upgrade trp on the target Machine to support control plane instance isolation"
        );
        ensure!(
            result["code"] == 0 && result["truncated"] == false,
            "reading hook body failed"
        );
        let chunk = STANDARD.decode(result["stdout"].as_str().context("missing hook body")?)?;
        let eof = chunk.len() < CHUNK as usize;
        bytes.extend(chunk);
        if eof {
            return Ok(serde_json::from_slice(&bytes)?);
        }
    }
}
