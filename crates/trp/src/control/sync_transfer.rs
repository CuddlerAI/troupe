use super::sessions::exec_output;
use crate::{
    hc::Peer,
    sync::{CHUNK, Manifest},
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

async fn command(
    peer: &mut Peer,
    on: Option<&str>,
    args: &[&str],
    input: Option<String>,
) -> Result<String> {
    let argv = ["trp", "sync"]
        .into_iter()
        .chain(args.iter().copied())
        .collect::<Vec<_>>();
    let mut result = peer
        .call(
            "machine.exec",
            json!({"on":on,"argv":argv,"timeout":600,"input":input}),
        )
        .await?;
    let stdout = result["stdout"].take();
    exec_output(result)?;
    match stdout {
        Value::String(data) => Ok(data),
        _ => anyhow::bail!("missing sync output"),
    }
}

pub(super) async fn copy_file(
    peer: &mut Peer,
    source_on: Option<&str>,
    source_path: &str,
    target_on: Option<&str>,
    target_path: &str,
) -> Result<()> {
    let metadata = command(peer, source_on, &["manifest", source_path], None).await?;
    let manifest: Manifest = serde_json::from_slice(&STANDARD.decode(metadata)?)?;
    let staged = command(peer, target_on, &["begin", target_path], None).await?;
    let stage: String = serde_json::from_slice(&STANDARD.decode(staged)?)?;
    let result: Result<()> = async {
        let mut offset = 0;
        while offset < manifest.size {
            let size = CHUNK.min(manifest.size - offset);
            let start = offset.to_string();
            let data = command(
                peer,
                source_on,
                &["read", source_path, &start, &size.to_string()],
                None,
            )
            .await?;
            ensure!(
                data.len() as u64 == size.div_ceil(3) * 4,
                "incomplete sync chunk"
            );
            command(peer, target_on, &["write", &stage, &start], Some(data)).await?;
            offset += size;
        }
        command(
            peer,
            target_on,
            &[
                "finish",
                &stage,
                target_path,
                &manifest.size.to_string(),
                &manifest.sha256,
            ],
            None,
        )
        .await?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = command(peer, target_on, &["cancel", &stage], None).await;
    }
    result.context("transfer Git data between Machines")
}

pub(super) struct WriterCheckout<'a> {
    pub on: Option<&'a str>,
    pub repository: &'a std::path::Path,
    pub directory: &'a std::path::Path,
    pub branch: &'a str,
}

impl WriterCheckout<'_> {
    async fn run(&self, peer: &mut Peer, op: &str, extra: &[&str]) -> Result<String> {
        let mut args = vec![
            op,
            self.repository
                .to_str()
                .context("invalid repository path")?,
            self.directory
                .to_str()
                .context("invalid writer checkout path")?,
            self.branch,
        ];
        args.extend_from_slice(extra);
        let out = command(peer, self.on, &args, None).await?;
        Ok(String::from_utf8(STANDARD.decode(out)?)?
            .trim_end_matches('\n')
            .into())
    }
}

pub(super) async fn check_writer(peer: &mut Peer, source: &WriterCheckout<'_>) -> Result<()> {
    source.run(peer, "writer-check", &[]).await?;
    Ok(())
}

pub(super) async fn restore_writer(
    peer: &mut Peer,
    source: &WriterCheckout<'_>,
    target: &WriterCheckout<'_>,
    verifying: impl FnOnce() -> Result<()>,
) -> Result<String> {
    use super::sessions::repository_sync;
    let id = trp::channels::random_id()?;
    let result = async {
        let source_path =
            repository_sync::command(peer, source.on, json!(["scratch", "open", id])).await?;
        let target_path =
            repository_sync::command(peer, target.on, json!(["scratch", "open", id])).await?;
        let receipt = source.run(peer, "writer-pack", &[&source_path]).await?;
        let (head, _) = receipt.split_once(':').context("invalid writer receipt")?;
        repository_sync::sync_commit(
            peer,
            source.on,
            source.repository,
            head,
            target.on,
            target.repository,
        )
        .await?;
        copy_file(peer, source.on, &source_path, target.on, &target_path).await?;
        verifying()?;
        target
            .run(peer, "writer-restore", &[&target_path, &receipt])
            .await?;
        Ok(receipt)
    }
    .await;
    for on in [source.on, target.on] {
        let _ = repository_sync::command(peer, on, json!(["scratch", "remove", id])).await;
    }
    result
}

pub(super) async fn remove_writer(
    peer: &mut Peer,
    checkout: &WriterCheckout<'_>,
    receipt: &str,
) -> Result<()> {
    checkout.run(peer, "writer-remove", &[receipt]).await?;
    Ok(())
}
