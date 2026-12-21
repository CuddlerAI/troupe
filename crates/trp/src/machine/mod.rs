pub(crate) mod health;
mod install;
mod ssh_config;
use anyhow::{Context, Result, ensure};
pub use install::cache_binary;
use serde::Deserialize;
use serde_json::Value;
pub use ssh_config::list_ssh_config;
use std::{
    env,
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{process::Command, time};
use troupe_contract::{config::MachineAddress, domain::*, ids::MachineId, params::NewMachine};

pub const HC_MIN: &str = "0.1.22";

pub fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 255
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@:[]".contains(&b))
}

pub(crate) use crate::hc::session;

fn hc_binary() -> std::path::PathBuf {
    use std::{os::unix::fs::PermissionsExt, path::PathBuf};
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("herdr-core"))
        .find(|path| {
            path.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".local/bin/herdr-core")
        })
}

fn hc_command() -> Result<std::process::Command> {
    let mut command = std::process::Command::new(hc_binary());
    command
        .env("HC_SESSION", session())
        .env("HC_SOCKET", crate::hc::socket_path()?);
    Ok(command)
}

fn hc() -> Result<Command> {
    let mut command = Command::from(hc_command()?);
    command.stdin(Stdio::null()).kill_on_drop(true);
    Ok(command)
}

pub fn new(id: MachineId, input: NewMachine) -> Machine {
    Machine {
        id,
        address: input.address,
        config: input.config,
        setup: MachineSetup::Probing,
        connection: Connection::Connecting,
        hc_machine_id: None,
        hc_version: None,
        hc_version_status: VersionStatus::Unknown,
        cli_health: vec![],
        tool_health: vec![],
        trp_version: None,
        trp_managed: false,
    }
}

pub fn requested_tools(machine: &Machine, tools: &[Tool]) -> bool {
    let MachineSetup::ConfirmInstall { tools: pending } = &machine.setup else {
        return false;
    };
    !tools.is_empty()
        && tools.iter().all(|t| {
            pending
                .iter()
                .any(|p| std::mem::discriminant(&p.tool) == std::mem::discriminant(t))
        })
}

async fn run(cmd: &mut Command) -> Result<Output> {
    Ok(time::timeout(Duration::from_secs(45), cmd.output())
        .await
        .context("hc timed out")??)
}

#[derive(Deserialize)]
struct Route {
    name: String,
    id: String,
    target: String,
    session: Option<String>,
    version: String,
}

async fn routes() -> Result<Vec<Route>> {
    #[derive(Deserialize)]
    struct Routes {
        machines: Vec<Route>,
    }
    let out = run(hc()?.args(["machine", "ls", "--json"])).await?;
    ensure!(out.status.success(), "cannot read local hc registrations");
    Ok(serde_json::from_slice::<Routes>(&out.stdout)?.machines)
}

fn failure(output: &Output) -> Value {
    [&output.stderr, &output.stdout]
        .into_iter()
        .find_map(|b| serde_json::from_slice::<Value>(b).ok())
        .unwrap_or(Value::Null)
}

pub(crate) async fn control_status() -> Result<Value> {
    crate::hc::Peer::bounded(Duration::from_secs(2))
        .await?
        .call("server.status", serde_json::json!({}))
        .await
}

fn set_control_identity(machine: &mut Machine, status: &Value) -> Result<()> {
    let id = status["core"]["id"]
        .as_str()
        .filter(|v| !v.is_empty())
        .context("missing local hc core id")?;
    ensure!(
        machine
            .hc_machine_id
            .as_deref()
            .is_none_or(|known| known == id),
        "hc Machine identity changed"
    );
    machine.hc_machine_id = Some(id.to_owned());
    machine.hc_version = status["version"]
        .as_str()
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    Ok(())
}

pub async fn check_control(machine: &mut Machine) -> Result<()> {
    probe_health(machine, None).await
}

async fn probe_health(machine: &mut Machine, route: Option<&str>) -> Result<()> {
    let health = read_health(machine, route).await?;
    finish_health(machine, route, health).await;
    Ok(())
}

pub(crate) async fn read_health(
    machine: &mut Machine,
    route: Option<&str>,
) -> Result<health::HealthProbe> {
    if route.is_none() {
        set_control_identity(machine, &control_status().await?)?;
    }
    health::probe(machine, route).await
}

pub(crate) async fn finish_health(
    machine: &mut Machine,
    route: Option<&str>,
    health: health::HealthProbe,
) {
    let mut tools = health.apply(machine);
    machine.connection = Connection::Online;
    if let Some(route) = route {
        machine.trp_managed |= matches!(machine.setup, MachineSetup::Ready);
        let drift = tools.iter().any(|t| matches!(t.tool, Tool::Trp));
        if drift && machine.trp_managed {
            if let Err(error) = install::trp(route).await {
                machine.setup = MachineSetup::Failed {
                    message: format!("trp upgrade failed: {error}. Retry the Machine check."),
                };
                return;
            }
            machine.trp_version = Some(crate::build_info::version());
            tools.retain(|t| !matches!(t.tool, Tool::Trp));
        }
        machine.trp_managed |= !drift;
    }
    machine.setup = if tools.is_empty() {
        MachineSetup::Ready
    } else {
        MachineSetup::ConfirmInstall { tools }
    };
}

pub(crate) fn record_health_failure(machine: &mut Machine, result: Result<()>) {
    if let Err(error) = result {
        machine.setup = MachineSetup::Failed {
            message: error.to_string(),
        };
        machine.connection = Connection::Offline;
    }
}

pub async fn check(machine: &mut Machine, confirmed: &[Tool]) -> Result<()> {
    let MachineAddress::Ssh { host } = &machine.address else {
        anyhow::bail!("expected SSH address")
    };
    let session = session();
    let target = if !host.starts_with('[')
        && host
            .rsplit_once(':')
            .is_some_and(|(_, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        format!("ssh://{host}")
    } else {
        host.clone()
    };
    let registered = routes()
        .await?
        .into_iter()
        .find(|r| match &machine.hc_machine_id {
            Some(id) => r.id == *id,
            None => r.target == target && r.session.as_deref() == Some(&session),
        });
    let install_hc = confirmed.iter().any(|t| matches!(t, Tool::Hc));
    let route = match registered {
        Some(route) => route,
        None => {
            let mut cmd = hc()?;
            cmd.args(["machine", "add", "--json", "--session", &session]);
            if install_hc {
                cmd.arg("--install");
            }
            let out = run(cmd.arg("--").arg(host)).await?;
            if out.status.success() {
                serde_json::from_slice(&out.stdout)?
            } else {
                let fault = failure(&out);
                let kind = fault["error"]["kind"].as_str().unwrap_or("unknown");
                if kind == "already_added" {
                    let msg = fault["error"]["message"].as_str().unwrap_or("");
                    let known = routes().await?.into_iter().find(|r| {
                        msg == format!("that core is already added as {}", r.name)
                            || msg.ends_with(&format!(
                                " answers as {}'s core: it looks like a copy of {}",
                                r.name, r.name
                            ))
                    });
                    known
                        .context("hc reported a duplicate without a matching registered identity")?
                } else {
                    machine.connection = Connection::Offline;
                    machine.setup = match kind {
                        "hc_missing" | "incompatible" => {
                            machine.hc_version_status = if kind == "hc_missing" {
                                VersionStatus::Missing
                            } else {
                                VersionStatus::BelowBaseline
                            };
                            MachineSetup::ConfirmInstall {
                                tools: vec![ToolRequirement {
                                    tool: Tool::Hc,
                                    current_version: None,
                                    minimum_version: HC_MIN.into(),
                                }],
                            }
                        }
                        "needs_login" => MachineSetup::InteractiveLogin {
                            terminal: LoginTerminal::ControlSsh {
                                ssh_host: host.clone(),
                            },
                        },
                        _ => MachineSetup::Failed {
                            message: format!("hc machine add: {kind}"),
                        },
                    };
                    return Ok(());
                }
            }
        }
    };
    if let Some(id) = &machine.hc_machine_id {
        ensure!(id == &route.id, "hc Machine identity changed");
    }
    machine.hc_machine_id = Some(route.id);
    machine.hc_version = Some(route.version);
    if install_hc && matches!(machine.hc_version_status, VersionStatus::BelowBaseline) {
        ensure!(
            run(hc()?.args(["machine", "update", "--", &route.name]))
                .await?
                .status
                .success(),
            "hc upgrade failed"
        );
    }
    if confirmed.iter().any(|t| matches!(t, Tool::Trp)) {
        machine.trp_managed = true;
    }
    let result = probe_health(machine, Some(&route.name)).await;
    record_health_failure(machine, result);
    Ok(())
}

pub async fn check_desktop(
    machine: &mut Machine,
    route_name: &str,
    via: &str,
    confirmed: &[Tool],
) -> Result<()> {
    let registered = routes().await?.into_iter().find(|r| r.name == route_name);
    let route = match registered {
        Some(route) => route,
        None => {
            let out = run(hc()?.args([
                "machine",
                "add",
                "--json",
                "--session",
                &session(),
                "--name",
                route_name,
                "--via",
                via,
            ]))
            .await?;
            if !out.status.success() {
                let fault = failure(&out);
                machine.connection = Connection::Offline;
                machine.setup = MachineSetup::Failed {
                    message: format!(
                        "hc machine add: {}",
                        fault["error"]["message"].as_str().unwrap_or("unknown")
                    ),
                };
                return Ok(());
            }
            serde_json::from_slice(&out.stdout)?
        }
    };
    if let Some(id) = &machine.hc_machine_id {
        ensure!(id == &route.id, "hc Machine identity changed");
    }
    machine.hc_machine_id = Some(route.id);
    machine.hc_version = Some(route.version);
    if confirmed.iter().any(|t| matches!(t, Tool::Trp)) {
        machine.trp_managed = true;
    }
    let result = probe_health(machine, Some(&route.name)).await;
    record_health_failure(machine, result);
    Ok(())
}

pub async fn remove_route(id: &str) -> Result<()> {
    if let Some(route) = routes().await?.iter().find(|r| r.id == *id) {
        rm(&route.name).await?;
    }
    Ok(())
}

pub async fn remove_named_route(name: &str) -> Result<()> {
    if routes().await?.iter().any(|r| r.name == name) {
        rm(name).await?;
    }
    Ok(())
}

async fn rm(name: &str) -> Result<()> {
    ensure!(
        run(hc()?.args(["machine", "rm", "--", name]))
            .await?
            .status
            .success(),
        "hc machine rm failed"
    );
    Ok(())
}

pub async fn heartbeat(core_id: &str) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    time::timeout(Duration::from_secs(2), async {
        let mut child = hc()?.arg("connect").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let mut input = child.stdin.take().context("missing hc stdin")?;
        let req = serde_json::json!({"jsonrpc":"2.0","method":"doc.get","params":{"on":core_id,"name":"trp.health"},"id":1});
        input.write_all(format!("{req}\n").as_bytes()).await?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().context("missing hc stdout")?).read_line(&mut line).await?;
        let response: Value = serde_json::from_str(&line)?;
        ensure!(response["id"] == 1 && response.get("result").is_some(), "hc did not answer doc.get");
        drop(input);
        Ok(())
    }).await?
}

pub fn write_binary(target: &str, build: Option<&str>) -> Result<()> {
    let mut artifact = match build {
        Some(build) => install::binary_for_build(target, build)?,
        None => install::binary(target)?,
    };
    std::io::copy(&mut artifact.file, &mut std::io::stdout().lock())?;
    Ok(())
}

pub async fn route_for(core_id: &str) -> String {
    if let Ok(list) = routes().await
        && let Some(route) = list.into_iter().find(|r| r.id == core_id)
    {
        return route.name;
    }
    core_id.to_owned()
}

pub fn interactive_add(host: &str) -> Result<()> {
    use std::os::unix::process::CommandExt;
    ensure!(valid_host(host), "invalid SSH host");
    Err(hc_command()?
        .args(["machine", "add", "--session", &session(), "--", host])
        .exec()
        .into())
}
