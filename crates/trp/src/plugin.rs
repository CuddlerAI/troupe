use crate::control::Fault;
use serde_json::json;
use std::{collections::BTreeSet, os::unix::process::CommandExt, path::Path, process::Command};
use troupe_contract::config::{PluginAuth, PluginConfig, PluginEndpoint};

pub(crate) fn identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(crate) fn permitted(name: &str) -> bool {
    identifier(name)
        && ![
            "ANTHROPIC_",
            "CLAUDE_",
            "CODEX_",
            "AGY_",
            "TRP_",
            "TROUPE_",
            "HC_",
            "HERDR_",
            "ORCA_",
            "LD_",
            "DYLD_",
            "BASH_",
            "PYTHON",
            "GIT_CONFIG_",
            "XDG_",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        && !matches!(
            name,
            "NPM_TOKEN"
                | "OPENAI_API_KEY"
                | "PATH"
                | "HOME"
                | "SHELL"
                | "ENV"
                | "IFS"
                | "NODE_OPTIONS"
                | "ZDOTDIR"
                | "GIT_SSH_COMMAND"
        )
}

use troupe_contract::{config::RoleScope, domain::Plugin};
pub fn applies(scope: &RoleScope, role: &str) -> bool {
    match scope {
        RoleScope::All => true,
        RoleScope::Selected { role_ids } => role_ids.iter().any(|id| id.0 == role),
    }
}

pub struct Conflict<'a> {
    pub left: &'a Plugin,
    pub right: &'a Plugin,
    pub machine: &'a str,
    pub variable: &'a str,
}
pub fn conflicts<'a>(plugins: &'a [Plugin], target: Option<(&str, &str)>) -> Vec<Conflict<'a>> {
    let mut found = Vec::new();
    for (index, left) in plugins.iter().enumerate() {
        let PluginAuth::Pat {
            credential_files,
            env_names,
        } = &left.config.auth
        else {
            continue;
        };
        for right in &plugins[index + 1..] {
            let PluginAuth::Pat {
                credential_files: other_files,
                env_names: other_names,
            } = &right.config.auth
            else {
                continue;
            };
            let overlaps = match target {
                Some((_, role)) => {
                    applies(&left.config.roles, role) && applies(&right.config.roles, role)
                }
                None => match &left.config.roles {
                    RoleScope::All => match &right.config.roles {
                        RoleScope::All => true,
                        RoleScope::Selected { role_ids } => !role_ids.is_empty(),
                    },
                    RoleScope::Selected { role_ids } => {
                        role_ids.iter().any(|r| applies(&right.config.roles, &r.0))
                    }
                },
            };
            if !overlaps {
                continue;
            }
            let Some(variable) = env_names.iter().find(|v| other_names.contains(v)) else {
                continue;
            };
            for file in credential_files {
                if target.is_some_and(|(machine, _)| machine != file.machine_id.0) {
                    continue;
                }
                if other_files
                    .iter()
                    .any(|f| f.machine_id == file.machine_id && f.path != file.path)
                {
                    found.push(Conflict {
                        left,
                        right,
                        machine: &file.machine_id.0,
                        variable,
                    });
                }
            }
        }
    }
    found
}

pub fn validate(cfg: &PluginConfig) -> Result<(), Fault> {
    let invalid = |msg: &str| Fault::invalid(msg.into());
    let names = match &cfg.auth {
        PluginAuth::Pat {
            credential_files,
            env_names,
        } => {
            let mut machines = BTreeSet::new();
            for f in credential_files {
                if !Path::new(&f.path).is_absolute()
                    || !f.machine_id.0.starts_with("machine:")
                    || !machines.insert(&f.machine_id.0)
                {
                    return Err(invalid(
                        "Specify a unique absolute credential file path for each Machine",
                    ));
                }
            }
            if env_names.is_empty() || credential_files.is_empty() {
                return Err(invalid("PAT requires a credential file and variable name"));
            }
            for name in env_names {
                if !permitted(name) {
                    return Err(Fault {
                        code: 1006,
                        subject: None,
                        message: "Invalid Plugin variable name".into(),
                        data: Some(
                            json!({"variable":if identifier(name) {name} else {"(invalid)"}, "reason":"Invalid or reserved environment variable name"}),
                        ),
                    });
                }
            }
            env_names.as_slice()
        }
        _ => &[],
    };
    match &cfg.endpoint {
        PluginEndpoint::Stdio { command, .. } if command.trim().is_empty() => {
            Err(invalid("Missing MCP command"))
        }
        PluginEndpoint::Http { url, header_env } => {
            if !url.starts_with("https://") && !url.starts_with("http://") {
                return Err(invalid("MCP URL requires HTTP or HTTPS"));
            }
            for (key, name) in header_env {
                if key.is_empty()
                    || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    || !names.contains(name)
                {
                    return Err(invalid(
                        "HTTP header must reference an allowed variable for this Plugin",
                    ));
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn disable_auto_update(command: &mut Command, cli: &str) -> anyhow::Result<()> {
    match cli {
        "claude" => {
            command.env("DISABLE_AUTOUPDATER", "1");
        }
        "codex" => {
            command.args(["-c", "check_for_update_on_startup=false"]);
        }
        "agy" => {
            command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
        }
        _ => anyhow::bail!("Invalid CLI"),
    }
    Ok(())
}

pub fn register(args: &[&str]) -> anyhow::Result<()> {
    use std::process::Stdio;
    let mut command = Command::new("agy");
    command.args(args);
    disable_auto_update(&mut command, "agy")?;
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    anyhow::ensure!(
        status.success(),
        "Failed to sync global agy MCP configuration"
    );
    if let ["mcp", "add", "--type", _, name, ..] = args {
        print_revision("agy", name);
    }
    Ok(())
}

fn user_servers(cli: &str) -> anyhow::Result<serde_json::Map<String, serde_json::Value>> {
    use anyhow::Context;
    let home = std::env::var_os("HOME").context("missing HOME")?;
    let path = match cli {
        "claude" => crate::claude::user_config()?,
        "agy" => Path::new(&home).join(".gemini/config/mcp_config.json"),
        "codex" => std::env::var_os("CODEX_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| Path::new(&home).join(".codex"))
            .join("config.toml"),
        _ => anyhow::bail!("Invalid CLI"),
    };
    let source = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e.into()),
    };
    let (doc, key) = if cli == "codex" {
        (
            serde_json::to_value(
                toml::from_str::<toml::Table>(&source)
                    .map_err(|_| anyhow::anyhow!("Invalid MCP configuration"))?,
            )?,
            "mcp_servers",
        )
    } else {
        (
            serde_json::from_str(&source)
                .map_err(|_| anyhow::anyhow!("Invalid MCP configuration"))?,
            "mcpServers",
        )
    };
    match doc.get(key) {
        None => Ok(Default::default()),
        Some(v) => v.as_object().cloned().context("Invalid MCP configuration"),
    }
}

fn registration_revision(server: &serde_json::Value) -> anyhow::Result<String> {
    use std::{io::Write, process::Stdio};
    let mut git = crate::prepare::repository_git(Path::new("/"))
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    git.stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(server)?)?;
    let output = git.wait_with_output()?;
    anyhow::ensure!(output.status.success(), "Cannot compare MCP registrations");
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn print_revision(cli: &str, name: &str) {
    let revision = user_servers(cli)
        .ok()
        .and_then(|rows| registration_revision(rows.get(name)?).ok());
    println!("{}", json!({"revision":revision}));
}

pub fn inventory(cli: &str) -> anyhow::Result<()> {
    let mut entries = std::collections::BTreeMap::new();
    for (name, server) in user_servers(cli)? {
        if name.starts_with("troupe-") {
            entries.insert(name, registration_revision(&server)?);
        }
    }
    println!("{}", serde_json::to_string(&entries)?);
    Ok(())
}

pub fn claude_registered(name: Option<&str>) -> anyhow::Result<()> {
    let servers = user_servers("claude")?;
    let exists = servers
        .keys()
        .any(|key| name.map_or_else(|| key.starts_with("troupe-"), |n| n == key));
    println!("{exists}");
    Ok(())
}

pub fn register_oauth(name: &str, endpoint: &str) -> anyhow::Result<()> {
    if let Some(server) = user_servers("claude")?.get(name) {
        anyhow::ensure!(
            server["type"] == "http" && server["url"] == endpoint,
            "Claude already has another MCP registration with this name"
        );
        print_revision("claude", name);
        return Ok(());
    }
    let mut command = Command::new("claude");
    command.args([
        "mcp",
        "add",
        "--transport",
        "http",
        "-s",
        "user",
        name,
        endpoint,
    ]);
    disable_auto_update(&mut command, "claude")?;
    let status = command.output()?.status;
    anyhow::ensure!(status.success(), "Claude MCP registration failed");
    print_revision("claude", name);
    Ok(())
}

pub fn oauth(cli: &str, name: &str, endpoint: &str) -> anyhow::Result<()> {
    println!(
        "Open the authorization link in your browser, then paste the entire final URL into this terminal."
    );
    let mut command = Command::new(cli);
    command.args(["mcp", "login", name, "--no-browser"]);
    disable_auto_update(&mut command, cli)?;
    if cli == "codex" {
        command.args([
            "-c",
            &format!(
                "mcp_servers.{}.url={}",
                toml_edit::Key::new(name),
                toml_edit::Value::from(endpoint)
            ),
        ]);
    }
    Err(command.exec().into())
}

pub fn remove(cli: &str, selected: Option<&str>, revision: Option<&str>) -> anyhow::Result<()> {
    for (name, server) in user_servers(cli)? {
        if !name.starts_with("troupe-") || selected.is_some_and(|s| s != name) {
            continue;
        }
        if let Some(expected) = revision
            && registration_revision(&server)? != expected
        {
            continue;
        }
        let mut rm = Command::new(cli);
        rm.args(["mcp", "remove"]);
        if cli == "claude" {
            rm.args(["-s", "user"]);
        }
        rm.arg(name);
        disable_auto_update(&mut rm, cli)?;
        let status = rm.output()?.status;
        anyhow::ensure!(status.success(), "{} MCP cleanup failed", cli);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_only_conflicts_on_its_own_machine_and_role() {
        let plugin = |id: &str, roles: serde_json::Value| {
            serde_json::from_value(json!({
            "id":id,"checks":[],"config":{"name":id,"roles":roles,"endpoint":{"kind":"stdio","command":"mcp","args":[]},
            "auth":{"kind":"pat","envNames":["KEY"],"credentialFiles":[{"machineId":"machine:one","path":format!("/{id}")}]}}
        })).unwrap()
        };
        let plugins = [
            plugin("plugin:a", json!({"kind":"all"})),
            plugin("plugin:b", json!({"kind":"selected","roleIds":["role:rd"]})),
        ];
        assert_eq!(
            conflicts(&plugins, Some(("machine:one", "role:rd"))).len(),
            1
        );
        assert!(conflicts(&plugins, Some(("machine:two", "role:rd"))).is_empty());
        assert!(conflicts(&plugins, Some(("machine:one", "role:manager"))).is_empty());
    }
}
