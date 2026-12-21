use crate::project_collect::hosting::{HostingRequest, HostingResult};
use crate::{hc::Peer, project_collect::Collection};
use anyhow::Result;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::time::Duration;

pub(super) async fn run(
    core: &str,
    repository: &str,
    branch: &str,
    head_only: bool,
) -> Result<Collection> {
    let mut argv = vec!["trp", "project-collect", repository, branch];
    if head_only {
        argv.push("--head-only");
    }
    execute(core, argv, Duration::from_secs(15)).await
}

pub(super) async fn hosting(core: &str, request: &HostingRequest) -> Result<HostingResult> {
    let input = serde_json::to_string(request)?;
    execute(
        core,
        vec!["trp", "project-collect", "--hosting", &input],
        Duration::from_secs(20),
    )
    .await
}

async fn execute<T: DeserializeOwned>(
    core: &str,
    argv: Vec<&str>,
    deadline: Duration,
) -> Result<T> {
    let mut peer = Peer::bounded(deadline).await?;
    let on = super::sessions::route(&mut peer, core).await?;
    let reply = peer
        .call(
            "machine.exec",
            json!({
                "on": on, "argv": argv, "timeout": deadline.as_secs()
            }),
        )
        .await?;
    Ok(serde_json::from_str(&super::sessions::exec_output(reply)?)?)
}

pub(super) use crate::custom_collect::CollectionOutcome;
use troupe_contract::project_board::{CollectorSpec, WidgetMode};

pub(super) async fn run_custom(
    core: &str,
    repository: &str,
    collector: &CollectorSpec,
    modes: &[WidgetMode],
    authorized: impl FnOnce() -> bool,
) -> Result<CollectionOutcome> {
    use anyhow::{Context, ensure};
    use base64::{Engine, engine::general_purpose::STANDARD};
    let timeout = crate::custom_collect::deadline(&collector.working_mode) + Duration::from_secs(5);
    let mut peer = Peer::bounded(timeout + Duration::from_secs(5)).await?;
    let on = super::sessions::route(&mut peer, core).await?;
    ensure!(authorized(), "Collector approval changed");
    let reply = peer.call(
        "machine.exec",
        json!({"on":on,"argv":["trp","project-collect",repository,"--custom",serde_json::to_string(collector)?,serde_json::to_string(modes)?],"timeout":timeout.as_secs()}),
    ).await?;
    ensure!(
        reply["code"] == 0 && reply["truncated"] != true,
        "Incomplete collector reply"
    );
    let encoded = reply["stdout"]
        .as_str()
        .context("Missing collector reply")?;
    CollectionOutcome::from_remote(&STANDARD.decode(encoded)?, modes)
}
