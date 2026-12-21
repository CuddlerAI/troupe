use super::*;
use crate::config::{Catalog, Kind};
use std::collections::{BTreeMap, BTreeSet};
use toml_edit::{Array, InlineTable, Value as Toml};
use troupe_contract::{
    config::{PluginAuth, PluginConfig, PluginEndpoint},
    domain::{Machine, Terminal},
    ids::{MachineId, PaneId, PluginId, ProjectId, SessionId},
    params::{AccessPlugin, RemoveRegistration},
};

fn env_names(cfg: &PluginConfig) -> &[String] {
    match &cfg.auth {
        PluginAuth::Pat { env_names, .. } => env_names,
        _ => &[],
    }
}

fn env_options(cfg: &PluginConfig, machine: &MachineId) -> Result<Vec<String>> {
    let PluginAuth::Pat {
        credential_files,
        env_names,
    } = &cfg.auth
    else {
        return Ok(vec![]);
    };
    let file = credential_files
        .iter()
        .find(|f| &f.machine_id == machine)
        .context("Plugin credential file not configured on this Machine")?;
    let mut options = vec!["--env-file".into(), file.path.clone(), "--allow".into()];
    options.extend_from_slice(env_names);
    Ok(options)
}

fn has_credentials(cfg: &PluginConfig, machine: &MachineId) -> bool {
    match &cfg.auth {
        PluginAuth::Pat {
            credential_files, ..
        } => credential_files
            .iter()
            .any(|file| &file.machine_id == machine),
        _ => true,
    }
}

fn agy_unsupported(cli: &Cli, cfg: &PluginConfig) -> bool {
    matches!(cli, Cli::Agy)
        && matches!(&cfg.endpoint, PluginEndpoint::Http {header_env,..} if !header_env.is_empty())
}

fn claude_server(endpoint: &PluginEndpoint) -> Value {
    match endpoint {
        PluginEndpoint::Http { url, header_env } => {
            let headers: BTreeMap<_, _> = header_env
                .iter()
                .map(|(key, var)| {
                    let value = if key.eq_ignore_ascii_case("Authorization") {
                        format!("Bearer ${{{var}}}")
                    } else {
                        format!("${{{var}}}")
                    };
                    (key, value)
                })
                .collect();
            json!({"type":"http","url":url,"headers":headers})
        }
        PluginEndpoint::Stdio { command, args } => {
            json!({"type":"stdio","command":command,"args":args})
        }
    }
}

fn codex_server(name: &str, cfg: &PluginConfig) -> String {
    let strings =
        |values: &[String]| Toml::Array(values.iter().map(String::as_str).collect::<Array>());
    let mut table = InlineTable::new();
    match &cfg.endpoint {
        PluginEndpoint::Http { url, header_env } => {
            table.insert("url", url.as_str().into());
            let mut headers = InlineTable::new();
            for (key, var) in header_env {
                if key.eq_ignore_ascii_case("Authorization") {
                    table.insert("bearer_token_env_var", var.as_str().into());
                } else {
                    headers.insert(key, var.as_str().into());
                }
            }
            if !headers.is_empty() {
                table.insert("env_http_headers", headers.into());
            }
        }
        PluginEndpoint::Stdio { command, args } => {
            table.insert("command", command.as_str().into());
            table.insert("args", strings(args));
            table.insert("env_vars", strings(env_names(cfg)));
        }
    }
    format!("mcp_servers.{}={table}", toml_edit::Key::new(name))
}

fn agy_add(name: &str, endpoint: &PluginEndpoint) -> Vec<String> {
    let mut args: Vec<String> = ["trp", "agy-register", "mcp", "add", "--type"]
        .map(String::from)
        .into();
    match endpoint {
        PluginEndpoint::Http { url, .. } => args.extend(["http".into(), name.into(), url.clone()]),
        PluginEndpoint::Stdio {
            command,
            args: params,
        } => {
            args.extend(["stdio".into(), name.into(), "--".into(), command.clone()]);
            args.extend_from_slice(params);
        }
    }
    args
}

fn registered_revision(output: &str) -> Option<String> {
    serde_json::from_str::<Value>(output.lines().last()?).ok()?["revision"]
        .as_str()
        .map(str::to_owned)
}

fn registration_name(id: &str) -> String {
    format!("troupe-{}", id.trim_start_matches("plugin:"))
}

fn cli_name(cli: &Cli) -> &'static str {
    match cli {
        Cli::Claude => "claude",
        Cli::Codex => "codex",
        Cli::Agy => "agy",
    }
}

fn conflict_notice(
    state: &Shared,
    session: &SessionId,
    pane: Option<&PaneId>,
    names: &[String],
) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let message = format!("Plugin variable conflict. Skipped {}", names.join(", "));
    let entry = conversation::entry(
        &tx,
        session,
        &channels::random_id()?,
        troupe_contract::conversation::ConversationContent::HcNotice {
            text: message.clone(),
        },
    )?;
    conversation::append(&tx, &entry)?;
    crate::runtime_store::event(
        &tx,
        &Event::Notification {
            reason: NoticeReason::Error,
            session_id: Some(session.clone()),
            pane_id: pane.cloned(),
            message,
        },
    )?;
    tx.commit()?;
    s.changes.send_replace(s.store.latest()?);
    Ok(())
}

pub(super) struct Target<'a> {
    pub machine: &'a MachineId,
    pub role: &'a str,
    pub cli: &'a Cli,
    pub session: &'a SessionId,
    pub pane: Option<&'a PaneId>,
    pub startup: StartupCheck<'a>,
}

pub(super) async fn launch(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    target: Target<'_>,
    argv: Value,
) -> Result<Value> {
    let agy_lock = state.borrow().agy_sync.clone();
    let _guard = if matches!(target.cli, Cli::Agy) {
        Some(agy_lock.lock().await)
    } else {
        None
    };
    target.startup.check()?;
    let mut previous = BTreeSet::new();
    let plugins = {
        let mut s = state.borrow_mut();
        s.read_config().map_err(|e| anyhow::anyhow!(e.message))?;
        if matches!(target.cli, Cli::Agy) {
            previous = s
                .store
                .db
                .prepare("SELECT name FROM agy_registrations WHERE machine=?")?
                .query_map([&target.machine.0], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()?;
        }
        s.accepted.plugins()?
    };
    if plugins.is_empty() && previous.is_empty() {
        return Ok(argv);
    }
    let mut args: Vec<String> = serde_json::from_value(argv)?;
    let mut options = Vec::new();
    let mut unset = BTreeSet::new();
    let mut claude = BTreeMap::new();
    let mut registrations = Vec::new();
    let mut skipped_conflicts = BTreeSet::new();
    let conflicts: BTreeSet<_> =
        crate::plugin::conflicts(&plugins, Some((&target.machine.0, target.role)))
            .into_iter()
            .flat_map(|c| [c.left.id.0.clone(), c.right.id.0.clone()])
            .collect();
    for plugin in plugins {
        let cfg = &plugin.config;
        unset.extend(env_names(cfg).iter().cloned());
        let allowed = crate::plugin::applies(&cfg.roles, target.role);
        if conflicts.contains(&plugin.id.0) {
            skipped_conflicts.insert(cfg.name.clone());
            continue;
        }
        if agy_unsupported(target.cli, cfg) || (!allowed && !matches!(target.cli, Cli::Agy)) {
            continue;
        }
        if !has_credentials(cfg, target.machine) {
            continue;
        }
        let name = registration_name(&plugin.id.0);
        if allowed {
            options.extend(env_options(cfg, target.machine)?);
        }
        match target.cli {
            Cli::Claude => {
                claude.insert(name, claude_server(&cfg.endpoint));
            }
            Cli::Codex => args.extend(["-c".into(), codex_server(&name, cfg)]),
            Cli::Agy => {
                previous.remove(&name);
                let args = agy_add(&name, &cfg.endpoint);
                registrations.push((name, args));
            }
        }
    }
    if !skipped_conflicts.is_empty() {
        let names: Vec<_> = skipped_conflicts.into_iter().collect();
        conflict_notice(state, target.session, target.pane, &names)?;
    }
    if !claude.is_empty() {
        args.extend([
            "--mcp-config".into(),
            json!({"mcpServers":claude}).to_string(),
        ]);
    }
    if !options.is_empty() {
        let mut check = vec!["trp".to_owned(), "exec-with-env".into()];
        check.extend_from_slice(&options);
        check.extend(["--".into(), "/usr/bin/true".into()]);
        exec(peer, on, json!(check)).await?;
    }
    for name in previous {
        target.startup.check()?;
        exec(
            peer,
            on,
            json!(["trp", "agy-register", "mcp", "remove", name]),
        )
        .await?;
        state.borrow().store.db.execute(
            "DELETE FROM agy_registrations WHERE machine=? AND name=?",
            params![target.machine.0, name],
        )?;
    }
    for (name, registration) in registrations {
        target.startup.check()?;
        let result = exec(peer, on, json!(registration)).await?;
        let mut s = state.borrow_mut();
        let core = identity(&s, target.machine)?;
        let tx = s.store.db.transaction()?;
        cleanup::keep_registration(&tx, &core, "agy", &name)?;
        tx.execute(
            "INSERT INTO agy_registrations(machine,name,revision) VALUES(?,?,?)
            ON CONFLICT(machine,name) DO UPDATE SET revision=excluded.revision",
            params![target.machine.0, name, registered_revision(&result)],
        )?;
        tx.commit()?;
    }
    if unset.is_empty() {
        return Ok(json!(args));
    }
    let mut launch = vec!["trp".to_owned(), "plugin-login".into()];
    for key in unset {
        launch.extend(["--unset".into(), key]);
    }
    launch.extend(options);
    launch.push("--".into());
    if args.first().is_some_and(|s| s == "trp") {
        match args.get(1).map(String::as_str) {
            Some("claude-login") => {
                args.splice(1..2, ["role-exec".into(), "claude".into()]);
            }
            Some("role-login") => args[1] = "role-exec".into(),
            _ => {}
        }
    }
    launch.extend(args);
    Ok(json!(launch))
}

pub(super) async fn login(state: &Shared, input: AccessPlugin) -> Result<Value, Fault> {
    let lock = state.borrow().machine_operations.clone();
    let _guard = lock.lock().await;
    let plugin = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        s.accepted.plugin(&input.plugin_id.0)?
    };
    let PluginAuth::OAuth = plugin.config.auth else {
        return Err(Fault::invalid(
            "Only OAuth Plugins support guided login".into(),
        ));
    };
    let PluginEndpoint::Http { url, .. } = plugin.config.endpoint else {
        return Err(Fault::invalid(
            "OAuth Plugin requires an HTTP MCP URL".into(),
        ));
    };
    if !matches!(input.cli, Cli::Claude | Cli::Codex) {
        return Err(Fault::invalid(
            "agy does not support guided Plugin OAuth login".into(),
        ));
    }
    let core = identity(&state.borrow(), &input.machine_id)?;
    let mut peer = Peer::bounded(Duration::from_secs(12)).await?;
    let on = route(&mut peer, &core).await?;
    let cwd = exec(
        &mut peer,
        on.as_deref(),
        json!(["sh", "-c", "printf %s \"$HOME\""]),
    )
    .await?;
    let name = registration_name(&plugin.id.0);
    if matches!(input.cli, Cli::Claude) {
        use rusqlite::OptionalExtension;
        let existing: Option<String> = state
            .borrow()
            .store
            .db
            .query_row(
                "SELECT url FROM oauth_registrations WHERE core=? AND name=?",
                params![core, name],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            if existing != url {
                return Err(Fault::invalid(
                    "Claude OAuth registration URL is fixed".into(),
                ));
            }
        } else {
            if claude_registered(&mut peer, on.as_deref(), Some(&name)).await? {
                return Err(Fault::invalid(
                    "Claude user configuration already has an MCP registration with this name"
                        .into(),
                ));
            }
            state.borrow().store.db.execute(
                "INSERT INTO oauth_registrations(core,name,url) VALUES(?,?,?)",
                params![core, name, url],
            )?;
        }
        let result = exec(
            &mut peer,
            on.as_deref(),
            json!(["trp", "oauth-register", name, url]),
        )
        .await?;
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        tx.execute(
            "UPDATE oauth_registrations SET revision=? WHERE core=? AND name=?",
            params![registered_revision(&result), core, name],
        )?;
        cleanup::keep_registration(&tx, &core, "claude", &name)?;
        tx.commit()?;
    }
    if matches!(input.cli, Cli::Codex) {
        state.borrow().store.db.execute(
            "INSERT OR IGNORE INTO codex_oauth_logins(core,plugin) VALUES(?,?)",
            params![core, plugin.id.0],
        )?;
    }
    end_logins(&mut peer, &input).await?;
    let argv = json!(["trp", "plugin-oauth", cli_name(&input.cli), name, url]);
    let terminal = peer
        .call(
            "terminal.run",
            json!({
                "on":on,
                "cwd":cwd.trim(),
                "argv":argv,
                "outlive_parent":true,
                "no_notify":true,
                "labels":login_labels(&input),
            }),
        )
        .await?;
    let address = terminal["address"]
        .as_str()
        .context("missing Plugin login terminal address")?;
    Ok(json!(Terminal {
        machine_id: input.machine_id,
        hc_terminal_id: address.into(),
    }))
}

fn login_labels(input: &AccessPlugin) -> Value {
    json!({
        "troupe-plugin":input.plugin_id.0,
        "troupe-plugin-machine":input.machine_id.0,
        "troupe-plugin-cli":cli_name(&input.cli),
    })
}

async fn end_logins(peer: &mut Peer, input: &AccessPlugin) -> Result<()> {
    let listed = peer
        .call(
            "terminal.list",
            json!({"all":true,"labels":login_labels(input)}),
        )
        .await?;
    for terminal in listed["terminals"].as_array().into_iter().flatten() {
        let address = terminal["address"]
            .as_str()
            .context("missing Plugin login terminal address")?;
        if terminal["state"] != "finished" {
            peer.call("terminal.kill", json!({"terminal":address}))
                .await?;
        }
        peer.call("terminal.rm", json!({"terminal":address}))
            .await?;
    }
    Ok(())
}

pub(super) async fn close_login(state: &Shared, input: AccessPlugin) -> Result<Value, Fault> {
    let lock = state.borrow().machine_operations.clone();
    let _guard = lock.lock().await;
    let core = identity(&state.borrow(), &input.machine_id)?;
    let mut peer = Peer::bounded(Duration::from_secs(12)).await?;
    route(&mut peer, &core).await?;
    end_logins(&mut peer, &input).await?;
    Ok(Value::Null)
}

fn login_recorded(state: &Shared, input: &AccessPlugin) -> Result<bool> {
    let s = state.borrow();
    let core = identity(&s, &input.machine_id)?;
    let (sql, key) = match input.cli {
        Cli::Claude => (
            "SELECT EXISTS(SELECT 1 FROM oauth_registrations WHERE core=? AND name=?)",
            registration_name(&input.plugin_id.0),
        ),
        Cli::Codex => (
            "SELECT EXISTS(SELECT 1 FROM codex_oauth_logins WHERE core=? AND plugin=?)",
            input.plugin_id.0.clone(),
        ),
        Cli::Agy => return Ok(false),
    };
    Ok(s.store
        .db
        .query_row(sql, params![core, key], |r| r.get(0))?)
}

async fn claude_registered(peer: &mut Peer, on: Option<&str>, name: Option<&str>) -> Result<bool> {
    let mut argv = vec!["trp", "oauth-registered"];
    argv.extend(name);
    let output = exec(peer, on, json!(argv)).await?;
    match output.lines().last() {
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        _ => anyhow::bail!("Cannot confirm Claude MCP registration"),
    }
}

fn confirmation(resource: &str, id: &str, machines: &[String]) -> Fault {
    let reason = format!(
        "This clears the Claude grant on this Machine ({})",
        machines.join(", ")
    );
    Fault {
        code: 1003,
        subject: None,
        message: reason.clone(),
        data: Some(json!({"target":{"resource":resource,"id":id},"reason":reason})),
    }
}

#[path = "plugin_cleanup.rs"]
mod cleanup;
pub(crate) use cleanup::{before_machine_add, cleanup_machine, reachable, start_cleanup};
pub(super) use cleanup::{
    cleanup_project, connected, delete, offline_machine_confirmation, remove_cache,
};

async fn probe(
    state: &Shared,
    input: &AccessPlugin,
    cfg: &PluginConfig,
) -> Result<(Health, Option<u16>, Option<String>)> {
    if agy_unsupported(&input.cli, cfg) {
        return Ok((Health::Unsupported, None, None));
    }
    if !has_credentials(cfg, &input.machine_id) {
        return Ok((
            Health::Missing,
            None,
            Some("No credentials configured on Machine".into()),
        ));
    }
    let mut peer = Peer::bounded(Duration::from_secs(8)).await?;
    let core = identity(&state.borrow(), &input.machine_id)?;
    let on = route(&mut peer, &core).await?;
    let options = env_options(cfg, &input.machine_id)?;
    let mut validate = vec!["trp".into(), "probe-login".into(), "check-env".into()];
    validate.extend(options.clone());
    let validation = exec(&mut peer, on.as_deref(), json!(validate)).await?;
    let validation = validation.trim();
    if validation != "ready" {
        anyhow::bail!("Plugin credentials {validation}");
    }
    let mut argv = vec!["trp".into(), "probe-login".into(), "exec-with-env".into()];
    argv.extend(options);
    argv.extend([
        "--".into(),
        "trp".into(),
        "probe-mcp".into(),
        serde_json::to_string(&cfg.endpoint)?,
    ]);
    let out = exec(&mut peer, on.as_deref(), json!(argv)).await?;
    if out.trim() == crate::plugin_probe::TIMEOUT_MARKER {
        anyhow::bail!("Health check timed out");
    }
    if out.trim() == crate::plugin_probe::FAILURE_MARKER {
        anyhow::bail!("Plugin health check failed");
    }
    match cfg.endpoint {
        PluginEndpoint::Stdio { .. } => {
            ensure!(out.trim() == "ready", "stdio MCP not ready");
            Ok((Health::Ready, None, None))
        }
        PluginEndpoint::Http { .. } => {
            let code = out.trim().parse::<u16>()?;
            let health = match code {
                200..=299 => Health::Ready,
                401 | 403 => Health::LoginRequired,
                _ => Health::Failed,
            };
            let reason =
                matches!(health, Health::Failed).then(|| "Plugin health check failed".into());
            Ok((health, Some(code), reason))
        }
    }
}

fn probe_failure_reason(error: &anyhow::Error) -> &'static str {
    let text = format!("{error:#}");
    if text.contains("Machine disconnected")
        || text.contains("Machine has no hc identity")
        || text.contains("unavailable")
        || text.contains("offline")
    {
        "Machine disconnected"
    } else if text.trim() == "Plugin credentials permission" {
        "Incorrect credential file permissions"
    } else if crate::plugin_probe::is_timeout(&text) {
        "Health check timed out"
    } else {
        "Plugin health check failed"
    }
}

#[test]
fn probe_failure_reason_requires_the_credential_permission_marker() {
    for (input, expected) in [
        (
            "Plugin credentials permission\n",
            "Incorrect credential file permissions",
        ),
        (
            "exec failed: Permission denied",
            "Plugin health check failed",
        ),
        ("ssh: permission denied", "Plugin health check failed"),
        (
            "Plugin credentials permission denied",
            "Plugin health check failed",
        ),
        ("Machine disconnected: worker", "Machine disconnected"),
        ("Machine has no hc identity", "Machine disconnected"),
    ] {
        assert_eq!(
            probe_failure_reason(&anyhow::anyhow!(input)),
            expected,
            "{input}"
        );
    }
}

#[test]
fn probe_failure_reason_recognizes_timeouts_regardless_of_case() {
    for input in ["Request Timeout", "Timed out", "DEADLINE HAS ELAPSED"] {
        assert_eq!(
            probe_failure_reason(&anyhow::anyhow!(input)),
            "Health check timed out",
            "{input}"
        );
    }
}

pub(super) async fn check(state: &Shared, input: AccessPlugin) -> Result<Value, Fault> {
    let plugin = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        s.accepted.plugin(&input.plugin_id.0)?
    };
    let (status, http_status, reason) = match probe(state, &input, &plugin.config).await {
        Ok(result) => result,
        Err(error) => (
            Health::Failed,
            None,
            Some(probe_failure_reason(&error).into()),
        ),
    };
    let logged_in = matches!(plugin.config.auth, PluginAuth::OAuth)
        && http_status == Some(401)
        && login_recorded(state, &input)?;
    let cfg = json!(plugin.config);
    let check = json!(PluginCheck {
        machine_id: input.machine_id,
        cli: input.cli,
        status,
        http_status,
        reason,
        logged_in,
    });
    let mut s = state.borrow_mut();
    s.read_config()?;
    if json!(s.accepted.plugin(&plugin.id.0)?.config) != cfg {
        return Err(Fault::invalid(
            "Plugin configuration changed during health check".into(),
        ));
    }
    s.store.db.execute("INSERT OR REPLACE INTO plugin_checks(plugin,machine,cli,config,result) VALUES(?,?,?,?,?)",
        params![plugin.id.0,check["machineId"].as_str(),check["cli"].as_str(),cfg.to_string(),check.to_string()]).map_err(anyhow::Error::from)?;
    let catalog = s.accepted.clone();
    s.publish_config(catalog)?;
    Ok(check)
}

pub(super) async fn hosting(state: &Shared, input: CheckHostingLogin) -> Result<Value, Fault> {
    let github = input.github_host.as_deref().unwrap_or("github.com");
    let gitlab = input.gitlab_host.as_deref().unwrap_or("gitlab.com");
    for host in [github, gitlab] {
        if host.is_empty()
            || host.starts_with('-')
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
        {
            return Err(Fault::invalid("Invalid hosting hostname".into()));
        }
    }
    let lock = state.borrow().machine_operations.clone();
    let _guard = lock.lock().await;
    let core = identity(&state.borrow(), &input.machine_id)?;
    let mut peer = Peer::bounded(Duration::from_secs(12)).await?;
    let on = route(&mut peer, &core).await?;
    let output = exec(
        &mut peer,
        on.as_deref(),
        json!(["trp", "probe-login", "probe-hosting", github, gitlab]),
    )
    .await?;
    let logins: Vec<HostingLogin> = serde_json::from_str(&output).map_err(anyhow::Error::from)?;
    let mut state = state.borrow_mut();
    state.store.update_tool_health(&input.machine_id, &logins)?;
    state.changes.send_replace(state.store.latest()?);
    Ok(json!(logins))
}
