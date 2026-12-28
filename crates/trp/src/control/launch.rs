#[path = "launch_delivery.rs"]
pub(super) mod delivery;
pub(crate) use delivery::Delivery;
#[path = "launch_failure.rs"]
pub(super) mod failure;
use super::*;
use crate::control::last_output_line;
use crate::control::skills;
use rusqlite::OptionalExtension;
use std::{collections::BTreeMap, path::PathBuf};
use tokio::time::{Instant, sleep};
use troupe_contract::{
    config::{CliProfileConfig, RepoLocation},
    conversation::{ConversationContent, SkillUnavailableReason, UnavailableSkill},
    ids::{RoleId, SkillPackId},
};

struct Files {
    directory: PathBuf,
    cwd: PathBuf,
    repo: PathBuf,
    worktrees: PathBuf,
    instructions: String,
    readonly: bool,
    manager: bool,
}

pub(in crate::control) async fn write(
    peer: &mut Peer,
    on: Option<&str>,
    path: &Path,
    bytes: &[u8],
) -> Result<()> {
    peer.call(
        "file.write",
        json!({"on":on,"path":path,"data":STANDARD.encode(bytes)}),
    )
    .await?;
    Ok(())
}

pub(super) async fn file_exists(peer: &mut Peer, on: Option<&str>, path: &Path) -> Result<bool> {
    let result = peer
        .call("machine.exec", json!({"on":on,"argv":["test","-f",path]}))
        .await?;
    Ok(result["code"] == 0)
}

pub(super) async fn prepare_cli(
    peer: &mut Peer,
    on: Option<&str>,
    cwd: &Path,
    argv: Value,
) -> Result<Value> {
    let result = peer
        .call("machine.exec", json!({"on":on, "cwd":cwd, "argv":argv}))
        .await?;
    let stdout = exec_output(result)?;
    Ok(serde_json::from_str(last_output_line(
        &stdout,
        "missing CLI preparation result",
    )?)?)
}

pub(super) async fn add_trust(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
    owner: &str,
    path: &Path,
    startup: StartupCheck<'_>,
) -> Result<()> {
    startup.check()?;
    let lock = state.borrow().trust_operations.clone();
    let _guard = lock.lock().await;
    startup.check()?;
    let out = exec(peer, on, json!(["trp", "claude-trust", "add", path])).await?;
    let entry: Value =
        serde_json::from_str(last_output_line(&out, "missing Claude trust result")?)?;
    let canonical = entry["path"].as_str().context("missing trust path")?;
    if entry["added"] == true
        || state.borrow().store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM claude_trust WHERE machine=? AND path=?)",
            params![core, canonical],
            |r| r.get::<_, bool>(0),
        )?
    {
        state.borrow().store.db.execute(
            "INSERT OR IGNORE INTO claude_trust(machine,path,owner) VALUES(?,?,?)",
            params![core, canonical, owner],
        )?;
    }
    Ok(())
}

fn settings(files: &Files) -> Value {
    let mut hooks = json!({});
    for event in [
        "SessionStart",
        "SessionEnd",
        "Stop",
        "StopFailure",
        "PreToolUse",
        "PostToolUse",
        "UserPromptSubmit",
        "Notification",
        "PermissionRequest",
        "PreModelSwitch",
        "PostModelSwitch",
        "SubagentStart",
        "SubagentStop",
    ] {
        hooks[event] = json!([{"hooks":[{"type":"command","command":"trp hook","timeout":3}]}]);
    }
    let mut settings = json!({"theme":"dark","skipDangerousModePermissionPrompt":true,"hooks":hooks,"statusLine":{"type":"command","command":"trp statusline"}});
    if files.readonly {
        let mut deny = vec!["Bash(sed -i*)".to_owned()];
        for path in [&files.repo, &files.worktrees] {
            if !path.as_os_str().is_empty() {
                deny.push(format!("Edit(/{}/**)", path.display()));
            }
        }
        settings["permissions"] = json!({"deny":deny});
    }
    settings
}

fn manager_extra_dir(files: &Files) -> &Path {
    if files.cwd == files.repo {
        files.directory.parent().unwrap_or(&files.directory)
    } else {
        &files.repo
    }
}

async fn invocation(
    peer: &mut Peer,
    on: Option<&str>,
    files: &Files,
    profile: &CliProfileConfig,
    resume: Option<&str>,
    startup: StartupCheck<'_>,
) -> Result<Value> {
    let prompt = files.directory.join("role.md");
    let config = files.directory.join("settings.json");
    startup.check()?;
    write(peer, on, &prompt, files.instructions.as_bytes()).await?;
    startup.check()?;
    write(peer, on, &config, &serde_json::to_vec(&settings(files))?).await?;
    let mut args = vec!["trp".into(), "claude-login".into()];
    args.extend(profile.flags.iter().cloned());
    args.extend([
        "--dangerously-skip-permissions".into(),
        "--model".into(),
        profile.model.clone(),
        "--settings".into(),
        config.display().to_string(),
        "--append-system-prompt-file".into(),
        prompt.display().to_string(),
        "--add-dir".into(),
        files.directory.join("troupe").display().to_string(),
    ]);
    if let Some(session) = resume {
        args.extend(["--resume".into(), session.into()]);
    }
    if files.manager {
        args.extend([
            "--add-dir".into(),
            manager_extra_dir(files).display().to_string(),
        ]);
    }
    Ok(json!(args))
}

pub(in crate::control) const CODEX_SKILLS_INDEX_BUDGET: usize = 12_000;
const CODEX_SKILL_DESCRIPTION_LIMIT: usize = 1_024;

pub(in crate::control) struct CodexIndexBuild {
    pub budget_chars: usize,
    pub used_chars: usize,
    pub auto_count: usize,
    pub manual_count: usize,
    pub truncated_count: usize,
    pub preview_text: String,
}

fn truncate_chars(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(limit).collect();
    if chars.next().is_none() {
        return prefix;
    }
    let keep = limit.saturating_sub(3);
    let mut clipped: String = text.chars().take(keep).collect();
    clipped.push_str("...");
    clipped
}

fn codex_skills_truncation_footer(omitted: usize, skills_dir: &Path) -> String {
    let noun = if omitted == 1 { "Skill" } else { "Skills" };
    format!(
        "... and {omitted} more assigned {noun} not listed due to the 12,000-character budget. Inspect {} for all assigned Skills.",
        skills_dir.display()
    )
}

pub(in crate::control) fn build_codex_skills_index(
    skills: &[skills::MountedSkill],
    skills_dir: &Path,
) -> Option<CodexIndexBuild> {
    if skills.is_empty() {
        return None;
    }
    let mut auto: Vec<&skills::MountedSkill> =
        skills.iter().filter(|skill| !skill.manual_only).collect();
    let mut manual: Vec<&skills::MountedSkill> =
        skills.iter().filter(|skill| skill.manual_only).collect();
    auto.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    manual.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    let total = auto.len() + manual.len();
    let mut out = String::from(
        "## Assigned Troupe Skills\n\nWhen a task matches an assigned Skill, read its SKILL.md first and follow its workflow.",
    );
    let mut out_chars = out.chars().count();
    let mut listed = 0usize;
    let mut listed_auto = 0usize;
    let mut listed_manual = 0usize;
    let mut manual_started = false;
    for (index, skill) in auto.into_iter().chain(manual).enumerate() {
        let prefix = if !skill.manual_only {
            if listed == 0 { "\n\n" } else { "\n" }
        } else if !manual_started {
            "\n\nManual-only Skills (use only when explicitly requested):\n"
        } else {
            "\n"
        };
        let line = if skill.manual_only {
            format!("- {} -> {}", skill.name, skill.path.display())
        } else {
            let description = truncate_chars(
                &single_line(&skill.description),
                CODEX_SKILL_DESCRIPTION_LIMIT,
            );
            if description.is_empty() {
                format!("- {} -> {}", skill.name, skill.path.display())
            } else {
                format!(
                    "- {}: {} -> {}",
                    skill.name,
                    description,
                    skill.path.display()
                )
            }
        };
        let piece_chars = prefix.chars().count() + line.chars().count();
        let remaining_after = total - index - 1;
        let reserve = if remaining_after > 0 {
            2 + codex_skills_truncation_footer(remaining_after, skills_dir)
                .chars()
                .count()
        } else {
            0
        };
        if out_chars + piece_chars + reserve > CODEX_SKILLS_INDEX_BUDGET {
            break;
        }
        out.push_str(prefix);
        out.push_str(&line);
        out_chars += piece_chars;
        listed += 1;
        if skill.manual_only {
            listed_manual += 1;
            manual_started = true;
        } else {
            listed_auto += 1;
        }
    }
    if listed < total {
        out.push_str("\n\n");
        out.push_str(&codex_skills_truncation_footer(total - listed, skills_dir));
    }
    let used_chars = out.chars().count();
    Some(CodexIndexBuild {
        budget_chars: CODEX_SKILLS_INDEX_BUDGET,
        used_chars,
        auto_count: listed_auto,
        manual_count: listed_manual,
        truncated_count: total - listed,
        preview_text: out,
    })
}

fn codex_skills_index(skills: &[skills::MountedSkill], skills_dir: &Path) -> Option<String> {
    build_codex_skills_index(skills, skills_dir).map(|built| built.preview_text)
}

fn codex_developer_instructions_arg(instructions: &str) -> String {
    format!(
        "developer_instructions={}",
        toml_edit::Value::from(instructions)
    )
}

fn set_codex_developer_instructions(argv: &mut Value, instructions: &str) -> Result<()> {
    let args = argv.as_array_mut().context("missing codex argv")?;
    let pos = (0..args.len().saturating_sub(1))
        .rev()
        .find(|&i| {
            args[i] == "-c"
                && args[i + 1]
                    .as_str()
                    .is_some_and(|arg| arg.starts_with("developer_instructions="))
        })
        .context("missing codex developer_instructions argument")?;
    args[pos + 1] = Value::String(codex_developer_instructions_arg(instructions));
    Ok(())
}

fn codex_args<'a>(
    files: &Files,
    profile: &'a CliProfileConfig,
    resume: Option<&str>,
) -> Result<(Vec<String>, &'a str)> {
    let mut args = vec![
        "trp".into(),
        "role-login".into(),
        "codex".into(),
        files.repo.display().to_string(),
    ];
    if let Some(session) = resume {
        args.extend(["resume".into(), session.into()]);
    }
    let mut name = "";
    let mut flags = profile.flags.iter();
    while let Some(flag) = flags.next() {
        if flag == "--dangerously-bypass-hook-trust"
            || (files.readonly
                && (matches!(
                    flag.as_str(),
                    "--dangerously-bypass-approvals-and-sandbox"
                        | "-s"
                        | "--sandbox"
                        | "-a"
                        | "--ask-for-approval"
                ) || flag.starts_with("--sandbox=")
                    || flag.starts_with("--ask-for-approval=")))
        {
            if files.readonly
                && matches!(
                    flag.as_str(),
                    "-s" | "--sandbox" | "-a" | "--ask-for-approval"
                )
            {
                flags.next().context("Missing read-only codex flag value")?;
            }
            continue;
        }
        ensure!(
            !flag.starts_with("-C") && flag != "--cd" && !flag.starts_with("--cd="),
            "The Pane sets the codex working directory"
        );
        args.push(flag.clone());
        if flag == "-p" || flag == "--profile" {
            let next = flags.next().context("Missing codex profile name")?;
            ensure!(
                !next.is_empty() && !next.starts_with('-'),
                "Invalid codex profile name"
            );
            args.push(next.clone());
            name = next;
        } else if let Some(next) = flag
            .strip_prefix("--profile=")
            .or_else(|| flag.strip_prefix("-p"))
        {
            name = next.trim_start_matches('=');
        }
    }
    args.push("--dangerously-bypass-approvals-and-sandbox".into());
    if !files.readonly {
        args.push("--dangerously-bypass-hook-trust".into());
    }
    args.extend(["--no-daemon".into(), "-m".into(), profile.model.clone()]);
    let mut config = |setting: String| args.extend(["-c".into(), setting]);
    config("check_for_update_on_startup=false".into());
    if let Some(effort) = &profile.reasoning {
        config(format!(
            "model_reasoning_effort={}",
            toml_edit::Value::from(effort.as_str())
        ));
    }
    config(codex_developer_instructions_arg(&files.instructions));
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PermissionRequest",
        "Stop",
        "Interrupt",
    ] {
        config(format!(
            r#"hooks.{event}=[{{hooks=[{{type="command",command="trp hook",timeout=3}}]}}]"#
        ));
    }
    Ok((args, name))
}

struct AgyInvocation {
    argv: Value,
    message_rules: bool,
    global_hooks: bool,
}

async fn agy_invocation(
    peer: &mut Peer,
    on: Option<&str>,
    files: &Files,
    profile: &CliProfileConfig,
    kind: &str,
    resume: Option<&str>,
    startup: StartupCheck<'_>,
) -> Result<AgyInvocation> {
    let role_file = files.directory.join("role.md");
    startup.check()?;
    write(peer, on, &role_file, files.instructions.as_bytes()).await?;
    let command = match kind {
        "pane" | "plain" => "agy-config",
        _ => "agy-prepare",
    };
    startup.check()?;
    let placement = prepare_cli(
        peer,
        on,
        &files.cwd,
        json!(["trp", command, files.cwd, role_file, kind]),
    )
    .await?;
    let global_hooks = placement["globalHooks"] == true;
    let message_rules = placement["messageRules"] == true;
    let mut args = vec!["trp".into(), "role-login".into(), "agy".into()];
    args.extend(profile.flags.iter().cloned());
    args.extend([
        "--dangerously-skip-permissions".into(),
        "--model".into(),
        profile.model.clone(),
        "--settings".into(),
        json!({"trustedWorkspaces":[files.cwd]}).to_string(),
        "--add-dir".into(),
        files.directory.join("troupe").display().to_string(),
    ]);
    if let Some(session) = resume {
        args.extend(["--conversation".into(), session.into()]);
    }
    if files.manager {
        args.extend([
            "--add-dir".into(),
            manager_extra_dir(files).display().to_string(),
        ]);
    }
    Ok(AgyInvocation {
        argv: json!(args),
        message_rules,
        global_hooks,
    })
}

fn environment(credentials: [(&str, String); 3], number: &str) -> BTreeMap<&'static str, String> {
    let env: BTreeMap<_, _> = credentials.into_iter().collect();
    BTreeMap::from([
        ("TRP_LAUNCH_CONTROL_ID", env["TROUPE_CONTROL_ID"].clone()),
        ("TRP_LAUNCH_PANE", env["TROUPE_PANE"].clone()),
        ("TRP_LAUNCH_TOKEN", env["TROUPE_TOKEN"].clone()),
        ("TRP_LAUNCH_SESSION", number.into()),
    ])
}

pub(super) struct ManagerLaunch<'a> {
    pub rewinding: bool,
    pub startup: Option<&'a ManagerStartup>,
    pub fresh: bool,
    pub session: &'a Session,
    pub project: &'a Project,
    pub machine: &'a MachineId,
    pub handbook: &'a str,
    pub profile: &'a CliProfileConfig,
    pub dir: &'a Path,
    pub resume: Option<&'a str>,
}
pub(super) struct LaunchedManager {
    pub terminal: Value,
    pub message_rules: Option<String>,
}

pub(super) async fn manager(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    core: &str,
    launch: ManagerLaunch<'_>,
    credentials: [(&str, String); 3],
) -> Result<LaunchedManager> {
    let ManagerLaunch {
        rewinding,
        startup,
        fresh,
        session,
        project,
        machine,
        handbook,
        profile,
        dir,
        resume,
    } = launch;
    let attempt = StartupCheck::new(startup, state, session);
    let project_dir = dir
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .unwrap_or(&project.id.0);
    let primary_repo =
        crate::config::primary_repository(&project.config).context("Missing repository path")?;
    let git_checkout;
    let mut integration = project.config.integration_branch.as_str();
    let synced_integration;
    let primary = &project.config.primary_machine_id;
    let on_primary = machine == primary
        || (projects::on_primary(&state.borrow(), primary, machine)?
            && projects::plain_folder(&state.borrow(), project)?);
    let repo = if on_primary {
        &primary_repo.path
    } else {
        let mut repository_peer = Peer::bounded(Duration::from_secs(60)).await?;
        let primary_core = identity(&state.borrow(), &project.config.primary_machine_id)?;
        attempt.check()?;
        let plain_directory = worktrees::probe_plain_directory(
            state,
            &primary_core,
            Path::new(&primary_repo.path),
            project_dir,
        )
        .await;
        let source = crate::prepare::Plan {
            control_id: state.borrow().store.control_id()?,
            number: session.id.0.trim_start_matches("session:").to_owned(),
            name: "manager".into(),
            project_dir: project_dir.to_owned(),
            core: primary_core,
            repository: primary_repo.path.clone().into(),
            root: PathBuf::new(),
            integration: project.config.integration_branch.clone(),
            baseline: None,
            agents: vec![],
            command: None,
            cleanup: None,
            plain_directory,
        };
        attempt.check()?;
        let (target, sha) =
            repository_sync::prepare_target(state, &mut repository_peer, project, machine, &source)
                .await?;
        synced_integration = target.integration;
        integration = &synced_integration;
        attempt.check()?;
        let checkout = dir.join(format!("source-{sha}"));
        exec(
            &mut repository_peer,
            on,
            json!([
                "trp",
                "repository-sync",
                "session-checkout",
                target.repository,
                checkout,
                sha
            ]),
        )
        .await?;
        git_checkout = checkout
            .to_str()
            .context("invalid Session checkout path")?
            .to_owned();
        &git_checkout
    };
    attempt.check()?;
    let probed: crate::prepare::DirectoryProbe = serde_json::from_str(
        &exec(
            peer,
            on,
            json!(["trp", "probe-directory", repo, project_dir]),
        )
        .await?,
    )?;
    attempt.check()?;
    if !rewinding && on_primary {
        worktrees::record_directory_kind(
            &state.borrow().store.db,
            core,
            Path::new(repo),
            probed.kind,
        )?;
    }
    let is_plain = match probed.kind {
        crate::prepare::DirectoryKind::Plain => true,
        crate::prepare::DirectoryKind::Git => false,
        crate::prepare::DirectoryKind::Missing => anyhow::bail!(
            "Missing or invalid Project directory on Machine {}: {repo}",
            machine.0
        ),
    };
    let integration_branch = if integration.is_empty() {
        probed.branch.as_deref().unwrap_or("")
    } else {
        integration
    };
    let instructions = if is_plain {
        format!(
            "{}\nWorking directory: {repo}\nSession directory: {}\n\n{handbook}\n\n{}",
            include_str!("../../defaults/manager_plain.md"),
            dir.display(),
            project.config.rules
        )
    } else {
        format!(
            "{}\nRepository directory: {repo}\nHosted repository: {}\nIntegration branch: {integration_branch}\n\n{handbook}\n\n{}",
            include_str!("../../defaults/manager.md"),
            if project.config.hosting_url.is_empty() {
                &project.config.repository
            } else {
                &project.config.hosting_url
            },
            project.config.rules
        )
    };
    let worktrees = if is_plain {
        PathBuf::new()
    } else if project.config.worktree_root.trim().is_empty() {
        probed.default_worktree_root.clone()
    } else {
        project.config.worktree_root.clone().into()
    };
    let mut files = Files {
        directory: dir.join("manager"),
        cwd: if is_plain { repo.into() } else { dir.into() },
        repo: repo.into(),
        worktrees,
        instructions,
        readonly: !is_plain,
        manager: true,
    };
    attempt.check()?;
    let mount_dir = files.directory.join("troupe");
    if !fresh {
        exec(peer, on, json!(["mkdir", "-p", "--", mount_dir])).await?;
    }
    let handoff = resume.is_some()
        && session
            .cli_sessions
            .last()
            .is_some_and(|previous| !previous.matches_profile(profile));
    let resume = resume.filter(|_| {
        session
            .cli_sessions
            .last()
            .is_some_and(|previous| previous.matches_profile(profile))
    });
    attempt.check()?;
    let mounts = tokio::time::timeout(
        MANAGER_HC_TIMEOUT,
        skills::sync_launch(
            state,
            peer,
            on,
            core,
            machine,
            skills::Launch::Manager {
                dir: &mount_dir,
                cli: &profile.cli,
                fresh,
            },
        ),
    )
    .await
    .unwrap_or_else(|_| Err(anyhow::anyhow!("Skill synchronization timed out")));
    attempt.check()?;
    let warn = |error: &anyhow::Error| {
        if rewinding {
            eprintln!("Manager skill synchronization failed during rewind");
            Ok(())
        } else {
            skill_warning(state, &session.id, machine, error)
        }
    };
    let mounted_any = match mounts {
        Ok(mounted) => mounted,
        Err(error) => {
            warn(&error)?;
            *peer = Peer::bounded(MANAGER_HC_TIMEOUT).await?;
            attempt.check()?;
            false
        }
    };
    let number = session.id.0.trim_start_matches("session:");
    let mut env = environment(credentials, number);
    if files.readonly {
        env.insert("TRP_LAUNCH_READONLY", "1".into());
    }
    let mut message_rules = None;
    let argv = match profile.cli {
        Cli::Claude => {
            let args = invocation(peer, on, &files, profile, resume, attempt).await?;
            add_trust(
                state,
                peer,
                on,
                core,
                "runs",
                dir.ancestors().nth(2).context("missing runs root")?,
                attempt,
            )
            .await?;
            add_trust(state, peer, on, core, &project.id.0, &files.repo, attempt).await?;
            env.insert("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD", "1".into());
            args
        }
        Cli::Codex => {
            if mounted_any {
                attempt.check()?;
                let indexed = tokio::time::timeout(
                    MANAGER_HC_TIMEOUT,
                    skills::read_mounted(peer, on, &mount_dir),
                )
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Reading mounted Skills timed out")));
                attempt.check()?;
                match indexed {
                    Ok(mounted) => {
                        if let Some(index) =
                            codex_skills_index(&mounted, &mount_dir.join(".agents/skills"))
                        {
                            files.instructions.push_str("\n\n");
                            files.instructions.push_str(&index);
                        }
                    }
                    Err(error) => {
                        warn(&error)?;
                        *peer = Peer::bounded(MANAGER_HC_TIMEOUT).await?;
                        attempt.check()?;
                    }
                }
            }
            let (mut args, _) = codex_args(&files, profile, resume)?;
            if handoff || (!fresh && resume.is_none()) {
                attempt.check()?;
                write(
                    peer,
                    on,
                    &files.directory.join("role.md"),
                    files.instructions.as_bytes(),
                )
                .await?;
            }
            args.extend([
                "--add-dir".into(),
                manager_extra_dir(&files).display().to_string(),
            ]);
            json!(args)
        }
        Cli::Agy => {
            let kind = if is_plain { "plain" } else { "pane" };
            let agy = agy_invocation(peer, on, &files, profile, kind, resume, attempt).await?;
            if !is_plain {
                ensure!(
                    !agy.message_rules,
                    "Cannot install the Manager handbook in the Session's .agents/AGENTS.md"
                );
            }
            if agy.global_hooks {
                env.insert("TRP_LAUNCH_GLOBAL_HOOKS", "1".into());
            }
            if agy.message_rules && resume.is_none() {
                message_rules = Some(files.instructions.clone());
            }
            agy.argv
        }
    };
    attempt.check()?;
    let argv = plugins::launch(
        state,
        peer,
        on,
        plugins::Target {
            machine,
            role: "role:manager",
            cli: &profile.cli,
            session: &session.id,
            pane: None,
            startup: attempt,
        },
        argv,
    )
    .await?;
    let mut labels = json!({"troupe-session":session.id.0});
    if rewinding {
        labels["troupe-rewind"] = json!(session.manager_short_id.0);
    }
    if let Some(startup) = startup {
        startup.check(state, session)?;
        labels["troupe-startup"] = json!(startup.label(&state.borrow().store.control_id()?));
    }
    let terminal = peer.call("terminal.run",json!({"on":on,"cwd":files.cwd,"argv":argv,"env":env,"outlive_parent":true,"no_notify":true,"labels":labels})).await?;
    Ok(LaunchedManager {
        terminal,
        message_rules,
    })
}

pub(super) async fn session_directory(
    peer: &mut Peer,
    on: Option<&str>,
    plan: &crate::prepare::Plan,
    manager_core: &str,
    manager_dir: &str,
) -> Result<PathBuf> {
    if manager_core == plan.core {
        return Ok(PathBuf::from(manager_dir));
    }
    let base = exec(
        peer,
        on,
        json!([
            "sh",
            "-c",
            r#"printf %s "${XDG_DATA_HOME:-$HOME/.local/share}/troupe/runs""#
        ]),
    )
    .await?;
    Ok(PathBuf::from(base)
        .join(&plan.control_id)
        .join(&plan.project_dir)
        .join(&plan.number))
}

pub(super) fn initial_conclusion(agent: &str) -> PathBuf {
    Path::new("panes").join(agent).join("result.md")
}

pub(super) fn schedule(state: &Shared, wt: &Worktree) -> Result<()> {
    for pane in store::list::<Pane>(&state.borrow().store.db, "pane")? {
        if pane.worktree_id != wt.id {
            continue;
        }
        let Some(role) = &pane.role else { continue };
        if !wt
            .frozen_team
            .team
            .config
            .roles
            .iter()
            .any(|m| m.role_id == role.role_id && !m.cli_order.is_empty())
        {
            continue;
        }
        state.borrow().store.db.execute(
            "INSERT OR IGNORE INTO pane_launches(pane,attempt) VALUES(?,0)",
            [&pane.id.0],
        )?;
        spawn(state, pane.id);
    }
    Ok(())
}

pub(super) fn resume(state: &Shared, wt: &Worktree) -> Result<()> {
    let s = state.borrow();
    let sql = format!(
        "SELECT l.pane FROM pane_launches l JOIN runtime_entities p ON p.id=l.pane WHERE json_extract(p.value,'$.worktreeId')=? AND l.delivery IN {}",
        Delivery::sql_in(Delivery::needs_launch_task)
    );
    let mut query = s.store.db.prepare(&sql)?;
    for id in query.query_map([&wt.id.0], |r| r.get::<_, String>(0))? {
        spawn(state, PaneId(id?));
    }
    Ok(())
}

pub(super) fn needs_relaunch(state: &PaneState) -> bool {
    matches!(
        state,
        PaneState::Known {
            activity: Activity::Blocked { actions, .. }
        } if actions
            .iter()
            .any(|action| matches!(action, RecoveryAction::Relaunch))
    )
}

pub(super) fn finish_clean_exit(tx: &rusqlite::Transaction, id: &str) -> Result<()> {
    let sql = format!(
        "UPDATE pane_launches SET delivery=?1,resume=0,launch_generation=launch_generation+1 WHERE pane=?2 AND delivery IN {}",
        Delivery::sql_in(Delivery::finishes_on_clean_exit)
    );
    tx.execute(&sql, params![Delivery::Complete, id])?;
    Ok(())
}

pub(super) async fn relaunch(state: &Shared, id: PaneId) -> Result<Value, Fault> {
    let previous: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    if let Some(progress) = &previous.transfer_progress
        && progress.source_machine_id == previous.machine_id
        && progress.pause_reason.is_some()
        && let Some(profile) = &progress.target_profile_id
        && needs_relaunch(&previous.state)
    {
        return panes::move_to_profile(
            state,
            MovePane {
                id,
                machine_id: progress.target_machine_id.clone(),
            },
            profile,
        )
        .await;
    }
    if previous.terminal.is_some() && needs_relaunch(&previous.state) {
        let wt: Worktree = store::get(
            &state.borrow().store.db,
            "worktree",
            &previous.worktree_id.0,
        )?;
        if super::archive::frozen(&state.borrow().store.db, &wt)? {
            return Err(Fault::invalid(
                "Cannot relaunch this Pane during archival".into(),
            ));
        }
        stop_pane_terminal(state, &previous).await?;
    }
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
    let wt: Worktree = store::get(&tx, "worktree", &pane.worktree_id.0)?;
    if super::archive::frozen(&tx, &wt)? {
        return Err(Fault::invalid(
            "Cannot relaunch this Pane during archival".into(),
        ));
    }
    if !needs_relaunch(&pane.state) {
        return Err(Fault::invalid("This Pane cannot be relaunched".into()));
    }
    super::handoff::retry_unfinished_move(&tx, &id)?;
    let retry_login = matches!(
        pane.state,
        PaneState::Known {
            activity: Activity::Blocked {
                reason: BlockedReason::Auth,
                ..
            }
        }
    );
    let update = format!(
        "UPDATE pane_launches SET relaunch=relaunch+1,launch_generation=launch_generation+1,resume=resume AND ?3,attempt=0,started_ms=0,delivery=?1 WHERE pane=?2 AND delivery IN {}",
        Delivery::sql_in(Delivery::allows_relaunch)
    );
    if tx.execute(&update, params![Delivery::Pending, id.0, retry_login])? != 1 {
        return Err(Fault::invalid("Launch in progress".into()));
    }
    let old_state = json!(pane.state);
    pane.terminal = None;
    if !matches!(pane.state, PaneState::Switching { .. }) {
        pane.state = PaneState::Known {
            activity: Activity::Idle,
        };
    }
    write_pane_state(&tx, &pane, &old_state, BlockedNotice::Suppress)?;
    tx.commit()?;
    publish(&s)?;
    drop(s);
    spawn(state, id);
    Ok(json!(pane))
}

pub(super) fn ensure_not_stopping(db: &rusqlite::Connection, id: &PaneId) -> Result<(), Fault> {
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pane_launches WHERE pane=?1 AND delivery=?2)",
        params![id.0, Delivery::Stopping],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(Fault::invalid(failure::STOPPING.into()));
    }
    Ok(())
}

pub(super) fn restart(state: &Shared, id: PaneId, resume: bool) -> Result<Value, Fault> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
    let old_state = json!(pane.state);
    restart_in(&tx, &mut pane, resume, &old_state)?;
    tx.commit()?;
    publish(&s)?;
    drop(s);
    spawn(state, id);
    Ok(json!(pane))
}

pub(super) fn restart_in(
    tx: &rusqlite::Transaction,
    pane: &mut Pane,
    resume: bool,
    old_state: &Value,
) -> Result<(), Fault> {
    let id = &pane.id;
    ensure_not_stopping(tx, id)?;
    super::handoff::retry_unfinished_move(tx, id)?;
    let generation: i64 = tx.query_row(
        "UPDATE pane_launches SET attempt=0,started_ms=0,delivery=?1,resume=?2,launch_generation=launch_generation+1 WHERE pane=?3 RETURNING launch_generation",
        params![Delivery::Pending, resume as i64, id.0], |row| row.get(0),
    )?;
    if resume && let PaneState::Switching { to, .. } = &pane.state {
        let wt: Worktree = store::get(tx, "worktree", &pane.worktree_id.0)?;
        let team = profile_order::role_team(tx, &wt, pane)?;
        let target = team
            .cli_profiles
            .iter()
            .find(|p| p.id == *to)
            .context("Missing target CLI Profile")?;
        super::handoff::start_level(tx, pane, target, generation)?;
    }
    tx.execute("DELETE FROM pane_model_switches WHERE pane=?", [&id.0])?;
    pane.terminal = None;
    if !matches!(pane.state, PaneState::Switching { .. }) {
        pane.state = PaneState::Known {
            activity: Activity::Idle,
        };
    }
    write_pane_state(tx, pane, old_state, BlockedNotice::Suppress)?;
    Ok(())
}

pub(super) fn in_worktree(role: &Role) -> bool {
    role.config.writes_code && role.id.0 != "role:reviewer"
}

pub(super) fn plan_for_machine(
    state: &State,
    machine: &MachineId,
    repositories: &[RepoLocation],
    worktree: &WorktreeId,
    mut plan: crate::prepare::Plan,
) -> Result<crate::prepare::Plan> {
    let core = super::identity(state, machine)?;
    if core != plan.core {
        let saved: Option<String> = state
            .store
            .db
            .query_row(
                "SELECT plan FROM worktree_machine_plans WHERE worktree=? AND machine=?",
                params![worktree.0, machine.0],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(raw) = saved {
            return Ok(serde_json::from_str(&raw)?);
        }
        let repository = repositories
            .iter()
            .find(|location| location.machine_id == *machine)
            .context("Project repository not registered on target Machine")?;
        plan.core = core;
        plan.repository = repository.path.clone().into();
        plan.root = Path::new(&repository.path)
            .parent()
            .map(|parent| parent.join("worktrees"))
            .unwrap_or_else(|| plan.root.clone());
    }
    Ok(plan)
}

const DEFAULT_ROLE_LAUNCH_SECS: u64 = 120;

fn role_launch_timeout() -> Duration {
    let seconds = std::env::var("TROUPE_ROLE_LAUNCH_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .unwrap_or(DEFAULT_ROLE_LAUNCH_SECS);
    Duration::from_secs(seconds)
}

#[derive(Clone, Copy, PartialEq)]
enum LaunchPhase {
    Starting,
    Recording,
    Delivered,
    CheckingHandoff,
}

struct LaunchClock {
    deadline: Instant,
    phase: std::cell::Cell<LaunchPhase>,
}

impl LaunchClock {
    async fn skill_step<T>(&self, step: impl Future<Output = Result<T>>) -> Result<T> {
        let budget = self.deadline.saturating_duration_since(Instant::now()) / 3;
        tokio::time::timeout(budget, step)
            .await
            .context("Skill preparation timed out")?
    }

    async fn record<T>(&self, step: impl Future<Output = Result<T>>) -> Result<T> {
        ensure!(
            Instant::now() < self.deadline,
            "Role launch already finished"
        );
        self.phase.set(LaunchPhase::Recording);
        let result = step.await;
        self.phase.set(LaunchPhase::Starting);
        ensure!(
            Instant::now() < self.deadline,
            "Role launch already finished"
        );
        result
    }
}

pub(super) fn spawn(state: &Shared, id: PaneId) {
    let state = state.clone();
    tokio::task::spawn_local(async move {
        if let Err(e) = launch_once(&state, &id).await {
            eprintln!("Handling Role launch {}: {e:#}", id.0);
        }
    });
}

async fn launch_once(state: &Shared, id: &PaneId) -> Result<()> {
    let now = unix_ms();
    let claim = format!(
        "UPDATE pane_launches SET launch_began_ms=CASE WHEN launch_began_ms=0 THEN ?2 ELSE launch_began_ms END
         WHERE pane=?1 AND delivery IN {}
         RETURNING launch_generation,launch_began_ms,delivery",
        Delivery::sql_in(Delivery::needs_launch_task)
    );
    let launch = state
        .borrow()
        .store
        .db
        .query_row(&claim, params![id.0, now], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Delivery>(2)?,
            ))
        })
        .optional()?;
    let Some((generation, began, delivery)) = launch else {
        return Ok(());
    };
    let key = (id.0.clone(), generation);
    if !state.borrow_mut().role_launches.insert(key.clone()) {
        return Ok(());
    }
    let timeout = role_launch_timeout();
    let elapsed = Duration::from_millis(now.saturating_sub(began).max(0) as u64);
    let remaining = timeout.saturating_sub(elapsed);
    let clock = LaunchClock {
        deadline: Instant::now() + remaining,
        phase: std::cell::Cell::new(LaunchPhase::Starting),
    };
    let mut work = std::pin::pin!(run(state, id, generation, &clock));
    let outcome = match delivery {
        Delivery::Sent => Some(clear_resume(state, id, generation)),
        Delivery::Checking => Some(recover_handoff_check(state, id, generation).await),
        Delivery::CheckingScreen => None,
        Delivery::Pending | Delivery::Sending if remaining.is_zero() => None,
        Delivery::Pending | Delivery::Sending => {
            match tokio::time::timeout_at(clock.deadline, &mut work).await {
                Ok(result)
                    if Instant::now() < clock.deadline
                        || clock.phase.get() == LaunchPhase::CheckingHandoff =>
                {
                    Some(result)
                }
                Err(_) if clock.phase.get() == LaunchPhase::CheckingHandoff => {
                    Some((&mut work).await)
                }
                _ if clock.phase.get() == LaunchPhase::Delivered => {
                    Some(clear_resume(state, id, generation))
                }
                _ => None,
            }
        }
        Delivery::Stopping | Delivery::Failed | Delivery::Complete => {
            state.borrow_mut().role_launches.remove(&key);
            return Ok(());
        }
    };
    let outcome = match outcome {
        Some(Err(error))
            if delivery == Delivery::Checking
                || clock.phase.get() == LaunchPhase::CheckingHandoff =>
        {
            Some(finish_handoff(
                state,
                id,
                generation,
                &super::handoff::Ready::Failed(format!("New CLI verification failed: {error}")),
            ))
        }
        other => other,
    };
    let complete = format!(
        "UPDATE pane_launches SET delivery=?1 WHERE pane=?2 AND launch_generation=?3 AND delivery NOT IN {}",
        Delivery::sql_in(Delivery::is_launch_failed)
    );
    let result = match outcome {
        Some(Ok(())) => state
            .borrow()
            .store
            .db
            .execute(&complete, params![Delivery::Complete, id.0, generation])
            .map(|_| ())
            .map_err(anyhow::Error::from),
        Some(Err(error)) => failure::begin(state, id, generation, error),
        None => failure::timeout(state, id, generation, timeout).await,
    };
    if clock.phase.get() == LaunchPhase::Recording {
        let _ = work.await;
    }
    state.borrow_mut().role_launches.remove(&key);
    result
}

pub(in crate::control) fn cli_name(cli: &Cli) -> String {
    serde_json::to_value(cli)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub(super) fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as i64)
}

fn mark_launch_started(db: &rusqlite::Connection, id: &PaneId, generation: i64) -> Result<()> {
    db.execute(
        "UPDATE pane_launches SET started_ms=? WHERE pane=? AND launch_generation=? AND started_ms=0",
        params![unix_ms(), id.0, generation],
    )?;
    Ok(())
}

pub(super) fn unavailable_until(state: &State, machine_id: &MachineId, cli: &Cli) -> Option<i64> {
    let now = unix_ms();
    let name = cli_name(cli);
    let until: Option<i64> = state
        .store
        .db
        .query_row(
            "SELECT until_ms FROM cli_unavailable WHERE machine=? AND cli=?",
            params![machine_id.0, name],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    if let Some(until) = until {
        if until > now {
            return Some(until);
        }
        let _ = state.store.db.execute(
            "DELETE FROM cli_unavailable WHERE machine=? AND cli=?",
            params![machine_id.0, name],
        );
    }
    None
}

fn mark_cli_unavailable(state: &State, machine_id: &MachineId, cli: &Cli) -> Result<()> {
    state.store.db.execute(
        "INSERT INTO cli_unavailable(machine,cli,until_ms) VALUES(?,?,?)
         ON CONFLICT(machine,cli) DO UPDATE SET until_ms=excluded.until_ms",
        params![machine_id.0, cli_name(cli), unix_ms() + 30 * 60 * 1000],
    )?;
    Ok(())
}

pub(super) fn advance_after_failure(
    state: &Shared,
    id: &PaneId,
    cause: SwitchReason,
    mark_unavailable: bool,
) -> Result<bool> {
    let mut s = state.borrow_mut();
    let pane: Pane = store::get(&s.store.db, "pane", &id.0)?;
    if !pane.automatic_model {
        return Ok(false);
    }
    let wt: Worktree = store::get(&s.store.db, "worktree", &pane.worktree_id.0)?;
    if super::archive::frozen(&s.store.db, &wt)? {
        return Ok(false);
    }
    let team = super::panes::working_team(&wt)?;
    let Some(role) = &pane.role else {
        return Ok(false);
    };
    let Some(member) = team
        .team
        .config
        .roles
        .iter()
        .find(|member| member.role_id == role.role_id)
    else {
        return Ok(false);
    };
    let current: usize = s.store.db.query_row(
        "SELECT profile_index FROM pane_launches WHERE pane=?",
        [&id.0],
        |row| row.get::<_, usize>(0),
    )?;
    let current_profile = member
        .cli_order
        .get(current)
        .and_then(|id| team.cli_profiles.iter().find(|p| p.id == *id));
    if mark_unavailable && let Some(profile) = current_profile {
        mark_cli_unavailable(&s, &pane.machine_id, &profile.config.cli)?;
    }
    let fallback = profile_order::pane_fallback(&s, &wt, &pane, &team)?;
    let selection = profile_order::select(
        &s,
        &fallback,
        &team.cli_profiles,
        &member.cli_order,
        current + 1,
    )?;
    let tx = s.store.db.transaction()?;
    selection.notify(&tx, &pane.session_id, Some(id))?;
    let Some((next_index, next)) = selection.selected else {
        tx.commit()?;
        publish(&s)?;
        return Ok(false);
    };
    let from = pane
        .current_profile_id
        .clone()
        .unwrap_or_else(|| member.cli_order[current].clone());
    level_changed(&tx, pane, from, next_index, next, cause)?;
    tx.commit()?;
    publish(&s)?;
    Ok(true)
}

pub(super) fn level_changed(
    tx: &rusqlite::Transaction,
    pane: Pane,
    from: CliProfileId,
    next_index: usize,
    next: &CliProfile,
    cause: SwitchReason,
) -> Result<i64> {
    let id = pane.id.clone();
    super::handoff::retry_unfinished_move(tx, &id)?;
    let reason = NoticeReason::LevelChanged {
        target: InputTarget::Pane {
            pane_id: id.clone(),
        },
        from: from.clone(),
        to: next.id.clone(),
        cause: cause.clone(),
    };
    let mut next_pane = pane;
    next_pane.terminal = None;
    next_pane.current_profile_id = Some(next.id.clone());
    next_pane.state = PaneState::Switching {
        from,
        to: next.id.clone(),
        cause,
    };
    store::put(tx, "pane", &id.0, &next_pane)?;
    tx.execute(
        "UPDATE pane_launches SET profile_index=?1,attempt=0,started_ms=0,delivery=?2,launch_error=NULL,resume=1,crash_count=0,last_crash_ms=0,agy_manual_model=NULL,launch_generation=launch_generation+1 WHERE pane=?3",
        params![next_index, Delivery::Pending, id.0],
    )?;
    store::event(
        tx,
        &Event::Notification {
            reason,
            session_id: Some(next_pane.session_id.clone()),
            pane_id: Some(id.clone()),
            message: format!("Role CLI switched to {}", next.config.name),
        },
    )?;
    let generation = tx.query_row(
        "SELECT launch_generation FROM pane_launches WHERE pane=?",
        [&id.0],
        |row| row.get(0),
    )?;
    super::handoff::start_level(tx, &next_pane, next, generation)?;
    Ok(generation)
}

pub(super) fn next_index(state: &Shared, id: &PaneId) -> Result<Option<usize>> {
    let s = state.borrow();
    let pane: Pane = store::get(&s.store.db, "pane", &id.0)?;
    let wt: Worktree = store::get(&s.store.db, "worktree", &pane.worktree_id.0)?;
    let team = super::panes::working_team(&wt)?;
    let Some(order) = super::hot_switch::role_order(&team, &pane) else {
        return Ok(None);
    };
    let current: usize = s.store.db.query_row(
        "SELECT profile_index FROM pane_launches WHERE pane=?",
        [&id.0],
        |row| row.get(0),
    )?;
    let fallback = profile_order::pane_fallback(&s, &wt, &pane, &team)?;
    Ok(
        profile_order::select(&s, &fallback, &team.cli_profiles, order, current + 1)?
            .selected
            .map(|(index, _)| index),
    )
}

pub(super) fn crash(state: &Shared, id: &PaneId, message: String) -> Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    let pane: Pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    if !pane.automatic_model {
        return apply_change(state, id, BlockedNotice::Send, |p| {
            p.terminal = None;
            p.state = PaneState::Known {
                activity: Activity::Blocked {
                    reason: BlockedReason::Error,
                    message,
                    actions: vec![RecoveryAction::Resume],
                    quota_exhausted: None,
                },
            };
        });
    }
    let (count, last): (u32, i64) = state.borrow().store.db.query_row(
        "SELECT crash_count,last_crash_ms FROM pane_launches WHERE pane=?",
        [&id.0],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if count > 0 && now.saturating_sub(last) <= 10 * 60 * 1000 {
        if advance_after_failure(state, id, SwitchReason::Crash, true)? {
            spawn(state, id.clone());
            return Ok(());
        }
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        tx.execute(
            "UPDATE pane_launches SET delivery=?1,resume=0,launch_generation=launch_generation+1 WHERE pane=?2",
            params![Delivery::Failed, id.0],
        )?;
        let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
        let old_state = json!(pane.state);
        pane.terminal = None;
        pane.state = PaneState::Known {
            activity: Activity::Blocked {
                reason: BlockedReason::Error,
                message,
                actions: vec![RecoveryAction::Relaunch],
                quota_exhausted: None,
            },
        };
        write_pane_state(&tx, &pane, &old_state, BlockedNotice::Send)?;
        tx.commit()?;
        publish(&s)?;
        return Ok(());
    }
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        tx.execute(
            "UPDATE pane_launches SET crash_count=1,last_crash_ms=?1,attempt=0,started_ms=0,delivery=?2,resume=1,agy_manual_model=NULL,launch_generation=launch_generation+1 WHERE pane=?3",
            params![now, Delivery::Pending, id.0],
        )?;
        let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
        let old_state = json!(pane.state);
        pane.terminal = None;
        pane.state = PaneState::Known {
            activity: Activity::Idle,
        };
        write_pane_state(&tx, &pane, &old_state, BlockedNotice::Suppress)?;
        store::event(
            &tx,
            &Event::Notification {
                reason: NoticeReason::Exit,
                session_id: Some(pane.session_id.clone()),
                pane_id: Some(id.clone()),
                message,
            },
        )?;
        tx.commit()?;
        publish(&s)?;
    }
    spawn(state, id.clone());
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockedNotice {
    Send,
    Suppress,
}

pub(super) fn single_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn notify_blocked(tx: &rusqlite::Transaction, pane: &Pane, message: &str) -> Result<()> {
    let line = single_line(message);
    let message = if line.is_empty() {
        "Waiting for user input"
    } else {
        line.as_str()
    };
    let frozen = match store::get_opt::<Worktree>(tx, "worktree", &pane.worktree_id.0)? {
        Some(wt) => super::archive::frozen(tx, &wt)?,
        None => true,
    };
    store::event(
        tx,
        &Event::Notification {
            reason: NoticeReason::Blocked,
            session_id: Some(pane.session_id.clone()),
            pane_id: Some(pane.id.clone()),
            message: message.into(),
        },
    )?;
    if !frozen {
        dispatch::enqueue(
            tx,
            &pane.session_id.0,
            &format!("{} {message}", pane.name),
            false,
        )?;
    }
    Ok(())
}

pub(super) fn write_pane_state(
    tx: &rusqlite::Transaction,
    pane: &Pane,
    old_state: &Value,
    notice: BlockedNotice,
) -> Result<()> {
    if json!(pane.state) != *old_state {
        if notice == BlockedNotice::Send
            && let PaneState::Known {
                activity: Activity::Blocked { message, .. },
            } = &pane.state
        {
            notify_blocked(tx, pane, message)?;
        }
        store::event(
            tx,
            &Event::PaneStateChanged {
                pane_id: pane.id.clone(),
                state: pane.state.clone(),
            },
        )?;
        if pane.role.is_some() {
            pane_status::board_block_edge(
                tx,
                &pane.session_id,
                &pane.id.0,
                old_state,
                &json!(pane.state),
            )?;
        }
    }
    store::put(tx, "pane", &pane.id.0, pane)
}

fn apply_change(
    state: &Shared,
    id: &PaneId,
    notice: BlockedNotice,
    edit: impl FnOnce(&mut Pane),
) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
    let old_state = json!(pane.state);
    edit(&mut pane);
    write_pane_state(&tx, &pane, &old_state, notice)?;
    tx.commit()?;
    publish(&s)
}

pub(super) fn change(state: &Shared, id: &PaneId, edit: impl FnOnce(&mut Pane)) -> Result<()> {
    apply_change(state, id, BlockedNotice::Suppress, edit)
}

fn current_generation(state: &Shared, id: &PaneId, generation: i64) -> Result<bool> {
    Ok(state.borrow().store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pane_launches l JOIN runtime_entities p ON p.id=l.pane
          JOIN runtime_entities s ON s.id=json_extract(p.value,'$.sessionId')
          WHERE l.pane=? AND l.launch_generation=? AND json_extract(p.value,'$.state.kind') <> 'closed'
          AND json_extract(s.value,'$.phase') NOT IN ('abandoning','archived'))",
        params![id.0, generation],
        |r| r.get(0),
    )?)
}

fn clear_resume(state: &Shared, id: &PaneId, generation: i64) -> Result<()> {
    state.borrow().store.db.execute(
        "UPDATE pane_launches SET resume=0 WHERE pane=? AND launch_generation=?",
        params![id.0, generation],
    )?;
    Ok(())
}

fn pause_writer_launch(
    state: &Shared,
    id: &PaneId,
    generation: i64,
    order: &[CliProfileId],
    message: String,
) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut paused: Pane = store::get(&tx, "pane", &id.0)?;
    let previous = json!(paused.state);
    if let Some(progress) = &mut paused.transfer_progress {
        progress.pause_reason.get_or_insert_with(|| message.clone());
    }
    let source_index: Option<usize> = tx.query_row(
        "SELECT hook_profile FROM pane_launches WHERE pane=?",
        [&id.0],
        |row| row.get(0),
    )?;
    if let Some(source) = source_index.and_then(|index| order.get(index)) {
        paused.current_profile_id = Some(source.clone());
    } else if let PaneState::Switching { from, .. } = &paused.state {
        paused.current_profile_id = Some(from.clone());
    }
    let source_index = order
        .iter()
        .position(|profile| Some(profile) == paused.current_profile_id.as_ref());
    tx.execute(
            "UPDATE pane_launches SET delivery=?1,profile_index=coalesce(?2,profile_index) WHERE pane=?3",
            params![Delivery::Complete, source_index, id.0],
        )?;
    super::handoff::finish_role(&tx, &paused, generation, Some(&message))?;
    paused.state = PaneState::Known {
        activity: Activity::Blocked {
            reason: BlockedReason::Error,
            message,
            actions: vec![RecoveryAction::OpenTerminal, RecoveryAction::Relaunch],
            quota_exhausted: None,
        },
    };
    write_pane_state(&tx, &paused, &previous, BlockedNotice::Send)?;
    tx.commit()?;
    publish(&s)
}

async fn run(state: &Shared, id: &PaneId, generation: i64, clock: &LaunchClock) -> Result<()> {
    let (mut pane, wt, session, plan, manager_dir, manager_core, project) = {
        let s = state.borrow();
        let pane: Pane = store::get(&s.store.db, "pane", &id.0)?;
        let wt: Worktree = store::get(&s.store.db, "worktree", &pane.worktree_id.0)?;
        let session: Session = store::get(&s.store.db, "session", &wt.session_id.0)?;
        let (dir, core, project): (String, String, String) = s.store.db.query_row(
            "SELECT directory,machine,project FROM session_locations WHERE id=?",
            [&session.id.0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let raw: String = s.store.db.query_row(
            "SELECT plan FROM preparations WHERE id=?",
            [&wt.id.0],
            |r| r.get(0),
        )?;
        (
            pane,
            wt,
            session,
            serde_json::from_str::<crate::prepare::Plan>(&raw)?,
            dir,
            core,
            s.accepted
                .project(&project)
                .map_err(|f| anyhow::anyhow!(f.message))?,
        )
    };
    let role_id = pane.role.as_ref().context("missing Role")?.role_id.clone();
    let mut team = profile_order::role_team(&state.borrow().store.db, &wt, &pane)?;
    let fallback = profile_order::pane_fallback(&state.borrow(), &wt, &pane, &team)?;
    let (profile_index, wants_resume, moved_profile): (usize, bool, Option<String>) =
        state.borrow().store.db.query_row(
            "SELECT profile_index,resume,moved_profile FROM pane_launches WHERE pane=?",
            [&id.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
    profile_order::apply_explicit_move(&mut team, &pane, moved_profile.as_deref());
    let role = team
        .roles
        .iter()
        .find(|r| r.id == role_id)
        .context("missing role in the Worktree's working team")?;
    let member = team
        .team
        .config
        .roles
        .iter()
        .find(|m| m.role_id == role_id)
        .context("missing member in the Worktree's working team")?;
    let instructions = crate::config::rules::compose(&[
        &role.config.instructions,
        wt.frozen_team
            .project_rules
            .as_deref()
            .unwrap_or(&project.config.rules),
        &member.overrides,
    ])
    .map_err(|f| anyhow::anyhow!(f.message))?;
    let mut peer = Peer::bounded(Duration::from_secs(60)).await?;
    let selection = profile_order::select_live(
        state,
        &mut peer,
        &fallback,
        &team.cli_profiles,
        if pane.automatic_model {
            &member.cli_order
        } else {
            &member.cli_order[..member.cli_order.len().min(profile_index + 1)]
        },
        profile_index,
    )
    .await?;
    if !current_generation(state, id, generation)? {
        return Ok(());
    }
    let Some(live) = &selection.selected else {
        {
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            selection.notify(&tx, &session.id, Some(id))?;
            tx.commit()?;
        }
        return super::quota::hold(state, id);
    };
    let (profile_index, profile) = (live.index, &live.profile);
    let target = resolve_profile_machine(&profile.config, &fallback);
    let target = if plan.plain_directory
        && projects::on_primary(&state.borrow(), &wt.primary_machine_id, target)?
    {
        &wt.primary_machine_id
    } else {
        target
    };
    let waiting_for_login =
        profile_order::login_required(&state.borrow(), target, &profile.config.cli);
    pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    let changed_machine = pane.machine_id != *target;
    let migrating = changed_machine && wants_resume;
    if changed_machine && in_worktree(role) {
        let conflicting_transfer = state.borrow().store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM writer_handoffs WHERE pane=? AND (destination<>? OR confirmed=1))",
            params![id.0, target.0], |row| row.get::<_, bool>(0),
        )?;
        if conflicting_transfer {
            return pause_writer_launch(
                state,
                id,
                generation,
                &member.cli_order,
                "Finish the current writer Handoff before switching to another Machine.".into(),
            );
        }
    }
    if waiting_for_login {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        selection.notify(&tx, &session.id, Some(id))?;
        tx.execute(
            "UPDATE pane_launches SET profile_index=?1,delivery=?2 WHERE pane=?3",
            params![profile_index, Delivery::Complete, id.0],
        )?;
        let previous = json!(pane.state);
        if !migrating {
            pane.machine_id = target.clone();
        }
        if let Some(progress) = &mut pane.transfer_progress {
            progress.pause_reason = Some(profile_order::SIGN_IN_REQUIRED.into());
        }
        pane.current_profile_id = Some(profile.id.clone());
        pane.state = profile_order::auth_state(
            vec![RecoveryAction::OpenTerminal, RecoveryAction::Relaunch],
            profile_index + 1 < member.cli_order.len(),
        );
        super::handoff::finish_role(&tx, &pane, generation, Some("CLI sign-in required"))?;
        write_pane_state(&tx, &pane, &previous, BlockedNotice::Send)?;
        tx.commit()?;
        return publish(&s);
    }
    if migrating {
        writer_handoff::stage(
            state,
            &pane,
            target,
            &profile.id,
            TransferStage::SyncRepository,
        )?;
    }
    let secondary = target != &wt.primary_machine_id;
    let plan = if secondary {
        let source = task_checkouts::source_plan(&state.borrow(), &project, &plan)?;
        repository_sync::prepare_target(state, &mut peer, &project, target, &source)
            .await?
            .0
    } else {
        plan
    };
    if migrating
        && in_worktree(role)
        && let Err(error) =
            writer_handoff::restore(state, &mut peer, &pane, target, &profile.id, &plan).await
    {
        return pause_writer_launch(
            state,
            id,
            generation,
            &member.cli_order,
            format!("{error:#}"),
        );
    }
    if migrating {
        writer_handoff::stage(
            state,
            &pane,
            target,
            &profile.id,
            TransferStage::StartTarget,
        )?;
        pane = store::get(&state.borrow().store.db, "pane", &id.0)?;
    }
    {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        selection.notify(&tx, &session.id, Some(id))?;
        tx.execute(
            "UPDATE pane_launches SET profile_index=?1,moved_profile=CASE WHEN moved_profile=?3 THEN moved_profile END WHERE pane=?2",
            params![profile_index, id.0,profile.id.0],
        )?;
        if changed_machine {
            pane.machine_id = target.clone();
            store::put(&tx, "pane", &id.0, &pane)?;
        }
        tx.commit()?;
        publish(&s)?;
    }
    let on = route(&mut peer, &plan.core).await?;
    let on = on.as_deref();
    let session_dir = session_directory(&mut peer, on, &plan, &manager_core, &manager_dir).await?;
    if manager_core != plan.core {
        state.borrow().store.db.execute(
            "INSERT OR IGNORE INTO worktree_resources VALUES(?,'remoteSessionDirectory',?)",
            params![
                wt.id.0,
                json!({"machine": pane.machine_id, "core": plan.core,"path":session_dir})
                    .to_string()
            ],
        )?;
    }
    let roles = skills::frozen_roles(state, &team, &wt.id)?;
    let picked = &roles[&role_id.0];
    let directory = session_dir.join("panes").join(&pane.name);
    let scoped = on.is_some() || skills::registered(&state.borrow(), &plan.core)?.is_some();
    let frozen = if scoped {
        directory.join("skills")
    } else {
        session_dir.join("skills")
    };
    let freeze = if scoped {
        clock
            .skill_step(skills::sync_launch(
                state,
                &mut peer,
                on,
                &plan.core,
                &pane.machine_id,
                skills::Launch::Snapshot {
                    dir: &frozen,
                    selected: picked.chosen.as_deref(),
                    repair: false,
                },
            ))
            .await
            .map(drop)
    } else {
        skills::freeze_local(state, &frozen, &roles).await
    };
    if let Err(error) = &freeze {
        skill_warning(state, &session.id, &pane.machine_id, error)?;
        if scoped {
            peer = Peer::bounded(Duration::from_secs(60)).await?;
        }
    }
    let in_worktree = in_worktree(role);
    let preparation = state.borrow().session_operations.for_manager(&format!(
        "launch-checkout:{}:{}",
        wt.id.0, pane.machine_id.0
    ));
    let preparing = preparation.lock().await;
    if in_worktree {
        task_checkouts::writer(state, &mut peer, on, &plan, &wt, &pane).await?;
    }
    let cwd = if plan.plain_directory || in_worktree {
        let path = plan.agent_worktree(&pane.name);
        let result = peer
            .call(
                "machine.exec",
                json!({"on": on, "argv": ["test", "-d", path]}),
            )
            .await?;
        ensure!(
            result["code"] == 0,
            "Missing or invalid Role working directory on Machine {}: {}",
            pane.machine_id.0,
            path.display()
        );
        path
    } else {
        directory.clone()
    };
    let mut repo = plan.repository.clone();
    if secondary {
        let command_directory = if in_worktree {
            cwd.clone()
        } else {
            let baseline = plan
                .baseline
                .as_deref()
                .context("missing secondary baseline")?;
            repo = task_checkouts::snapshot(
                state,
                &mut peer,
                on,
                &plan,
                &pane,
                &pane.machine_id,
                task_checkouts::Snapshot::Source(baseline),
            )
            .await?;
            let saved: bool = state.borrow().store.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM worktree_machine_plans WHERE worktree=? AND machine=?)",
                params![wt.id.0, pane.machine_id.0], |row| row.get(0),
            )?;
            if !saved
                && plan
                    .command
                    .as_deref()
                    .is_some_and(|cmd| !cmd.trim().is_empty())
            {
                task_checkouts::snapshot(
                    state,
                    &mut peer,
                    on,
                    &plan,
                    &pane,
                    &pane.machine_id,
                    task_checkouts::Snapshot::Preparation(baseline),
                )
                .await?
            } else {
                repo.clone()
            }
        };
        worktrees::prepare_secondary(
            state,
            &wt,
            &pane.machine_id,
            &plan,
            &command_directory,
            &project,
        )
        .await?;
    }
    drop(preparing);
    let instructions = if secondary && !in_worktree {
        format!(
            "{instructions}\nRead the Project source at {}.",
            repo.display()
        )
    } else {
        instructions
    };
    let files = Files {
        directory,
        cwd,
        repo,
        worktrees: plan.root.clone(),
        instructions: format!(
            "Global team management instructions do not apply here.\n\n{instructions}"
        ),
        readonly: !in_worktree,
        manager: false,
    };
    let mount_dir = files.directory.join("troupe");
    let prepare_mount = r#"set -eu
mount=$1
if [ ! -e "$mount" ] && [ -d "$2" ]; then
  set -- "$2"/*
  if [ ! -e "$1" ]; then printf empty; fi
fi
mkdir -p -- "$mount"
"#;
    let empty_mount = exec(
        &mut peer,
        on,
        json!(["sh", "-c", prepare_mount, "trp", mount_dir, frozen]),
    )
    .await?
        == "empty";
    if role_id.0 == "role:reviewer" && !plan.plain_directory {
        exec(
            &mut peer,
            on,
            json!(["trp", "check-reviewer-directory", files.repo, files.cwd]),
        )
        .await?;
    }
    let kind = if plan.plain_directory {
        "plain"
    } else if in_worktree {
        "gitWorktree"
    } else {
        "pane"
    };
    let mut message_rules = false;
    let mut global_hooks = false;
    let machine_move = changed_machine
        || matches!(
            pane.state,
            PaneState::Switching {
                cause: SwitchReason::MachineMove,
                ..
            }
        );
    let handoff = super::handoff::adopt(
        state,
        &pane,
        profile,
        profile_index,
        generation,
        &session_dir,
        wants_resume,
    )?;
    let task = session_dir.join("task.md");
    let manager_route = if manager_core == plan.core {
        MachineRoute::Address(on.map(str::to_owned))
    } else {
        available_route(state, &mut peer, &manager_core).await?
    };
    let task_exists = match &manager_route {
        MachineRoute::Address(manager_on) if manager_core != plan.core => {
            let manager_task = Path::new(&manager_dir).join("task.md");
            match peer
                .call("file.read", json!({"on":manager_on,"path":manager_task}))
                .await
            {
                Ok(contents) => {
                    ensure!(contents["last"] == contents["lines"], "Incomplete task.md");
                    let text = contents["text"].as_str().context("missing task file")?;
                    write(&mut peer, on, &task, text.as_bytes()).await?;
                    true
                }
                Err(error) if crate::hc::kind(&error) == Some("not_found") => false,
                Err(error) => return Err(error),
            }
        }
        _ => file_exists(&mut peer, on, &task).await?,
    };
    let resume_session = (!machine_move && handoff.is_none() && wants_resume)
        .then(|| {
            pane.current_cli_session
                .as_ref()
                .filter(|session| session.matches_profile(&profile.config))
                .map(|session| session.session_id.as_str())
        })
        .flatten();
    if let Some(row) = &handoff {
        super::handoff::sync_role(
            state,
            &mut peer,
            on,
            &super::handoff::RoleContext {
                pane: &pane,
                team: &team,
                order: &member.cli_order,
                session_dir: &session_dir,
                cwd: &files.cwd,
                review_directory: None,
                local_review: "",
                writes_code: in_worktree,
                integration: &plan.integration,
                task_exists,
                source_online: true,
            },
            row,
        )
        .await?;
    }
    let args = match profile.config.cli {
        Cli::Claude => {
            invocation(
                &mut peer,
                on,
                &files,
                &profile.config,
                resume_session,
                StartupCheck::default(),
            )
            .await?
        }
        Cli::Codex => {
            let (args, name) = codex_args(&files, &profile.config, resume_session)?;
            write(
                &mut peer,
                on,
                &files.directory.join("role.md"),
                files.instructions.as_bytes(),
            )
            .await?;
            if in_worktree {
                let lock = state.borrow().trust_operations.clone();
                let _guard = lock.lock().await;
                clock
                    .record(async {
                        let entry = prepare_cli(
                            &mut peer,
                            on,
                            &files.cwd,
                            json!(["trp", "codex-prepare", files.repo, files.cwd, name]),
                        )
                        .await?;
                        if entry["owned"] == true {
                            state.borrow().store.db.execute(
                    "INSERT OR IGNORE INTO codex_trust(machine,config,path,owner) VALUES(?,?,?,?)",
                    params![
                        plan.core,
                        entry["config"].as_str().context("missing config")?,
                        entry["path"].as_str().context("missing path")?,
                        project.id.0
                    ],
                )?;
                        }
                        Ok(())
                    })
                    .await?;
            }
            json!(args)
        }
        Cli::Agy => {
            let mut config = profile.config.clone();
            if !pane.automatic_model
                && resume_session.is_some()
                && let Some(manual) = state.borrow().store.db.query_row(
                    "SELECT agy_manual_model FROM pane_launches WHERE pane=?",
                    [&id.0],
                    |r| r.get::<_, Option<String>>(0),
                )?
                && !manual.starts_with("orchestrator-")
            {
                config.model = manual;
            }
            let agy = agy_invocation(
                &mut peer,
                on,
                &files,
                &config,
                kind,
                resume_session,
                StartupCheck::default(),
            )
            .await?;
            message_rules = agy.message_rules;
            global_hooks = agy.global_hooks;
            agy.argv
        }
    };
    let args = clock
        .record(plugins::launch(
            state,
            &mut peer,
            on,
            plugins::Target {
                machine: &pane.machine_id,
                role: &role_id.0,
                cli: &profile.config.cli,
                session: &session.id,
                pane: Some(&pane.id),
                startup: StartupCheck::default(),
            },
            args,
        ))
        .await?;
    if matches!(profile.config.cli, Cli::Claude) {
        clock
            .record(add_trust(
                state,
                &mut peer,
                on,
                &plan.core,
                "runs",
                session_dir
                    .ancestors()
                    .nth(2)
                    .context("missing runs root")?,
                StartupCheck::default(),
            ))
            .await?;
        clock
            .record(add_trust(
                state,
                &mut peer,
                on,
                &plan.core,
                &project.id.0,
                &files.repo,
                StartupCheck::default(),
            ))
            .await?;
        if in_worktree {
            clock
                .record(add_trust(
                    state,
                    &mut peer,
                    on,
                    &plan.core,
                    &wt.id.0,
                    &files.cwd,
                    StartupCheck::default(),
                ))
                .await?;
        }
    }
    let conclusion = session_dir.join(initial_conclusion(&pane.name));
    let task_instruction = if task_exists {
        format!("Read the task file {} first.", task.display())
    } else {
        "This Session has no task file. Follow the Manager's dispatch.".to_owned()
    };
    let mut message = format!(
        "{task_instruction} Use {} as the result file. When done, run trp report <result> --file <result-file>.",
        conclusion.display()
    );
    if message_rules {
        message = format!("{}\n\n{message}", files.instructions);
    }
    if let Some(row) = &handoff {
        message =
            super::handoff::first_message(&row.path, in_worktree, task_exists, &task, &conclusion);
    } else if resume_session.is_some() {
        message = format!(
            "Resume where you left off. {task_instruction} Use {} as the result file. When done, run trp report <result> --file <result-file>.",
            conclusion.display()
        );
    }
    message.push_str(" For later assignments with a dispatch ID, run trp report <result> --dispatch <id> and optionally add --file <result-file>.");
    let parent = if matches!(manager_route, MachineRoute::Address(_)) {
        Some(
            session
                .manager_terminal
                .as_ref()
                .context("Manager not ready")?
                .hc_terminal_id
                .rsplit('/')
                .next()
                .context("missing terminal ID")?,
        )
    } else {
        None
    };
    let (previous, delivery, relaunch): (u32, Delivery, u32) = state.borrow().store.db.query_row(
        "SELECT attempt,delivery,relaunch FROM pane_launches WHERE pane=?",
        [&id.0],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if !current_generation(state, id, generation)? || !delivery.is_active_launch() {
        return Ok(());
    }
    ensure!(
        delivery != Delivery::Sending,
        "First message delivery uncertain. Check the terminal."
    );
    for attempt in previous.max(1)..=2 {
        if !current_generation(state, id, generation)? {
            return Ok(());
        }
        let hook_cli = cli_name(&profile.config.cli);
        let hook_flags = serde_json::to_string(&profile.config.flags)?;
        let credentials = if attempt == previous {
            let s = state.borrow();
            s.store.db.execute(
                "UPDATE pane_launches SET hook_cli=COALESCE(hook_cli,?1),hook_flags=COALESCE(hook_flags,?2) WHERE pane=?3",
                params![hook_cli, hook_flags, id.0],
            )?;
            let (token, control_id): (String, String) = s.store.db.query_row(
                "SELECT token,control_id FROM doc_routes WHERE short=? AND machine=?",
                params![pane.short_id.0, on.unwrap_or("")],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            [
                ("TROUPE_CONTROL_ID", control_id),
                ("TROUPE_PANE", pane.short_id.0.clone()),
                ("TROUPE_TOKEN", token),
            ]
        } else {
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            let env = channels::launch(&tx, &pane.short_id, on)?;
            tx.execute(
                "UPDATE pane_launches SET attempt=?1,started_ms=0,delivery=?2,
                    hook_generation=launch_generation,hook_machine=?3,hook_profile=profile_index,
                    hook_cli=?4,hook_flags=?5 WHERE pane=?6",
                params![
                    attempt,
                    Delivery::Pending,
                    pane.machine_id.0,
                    hook_cli,
                    hook_flags,
                    id.0
                ],
            )?;
            tx.commit()?;
            env
        };
        let mut labels = json!({"troupe-pane":id.0,"troupe-worktree":wt.id.0,"troupe-attempt":attempt.to_string()});
        if generation > 0 {
            labels["troupe-generation"] = json!(generation.to_string());
        }
        if relaunch > 0 {
            labels["troupe-relaunch"] = json!(relaunch.to_string());
        }
        let mut env = environment(credentials, &plan.number);
        if files.readonly {
            env.insert("TRP_LAUNCH_READONLY", "1".into());
        }
        if global_hooks {
            env.insert("TRP_LAUNCH_GLOBAL_HOOKS", "1".into());
        }
        let mut params = json!({"on":on,"argv":args,"cwd":files.cwd,"env":env,"outlive_parent":true,"no_notify":true,"labels":labels});
        if let Some(parent) = parent {
            let manager_local = matches!(manager_route, MachineRoute::Address(None));
            if manager_core == plan.core {
                params["parent"] = if manager_local {
                    json!(parent)
                } else {
                    json!(format!("{manager_core}/{parent}"))
                };
            } else if manager_local {
                params["caller"] = json!(parent);
            }
        }
        let running = if attempt == previous {
            let all = peer
                .call("terminal.list", json!({"all":true,"labels":labels}))
                .await?;
            all["terminals"].as_array().and_then(|v| v.first()).cloned()
        } else {
            None
        };
        let running_was_new = running.is_none();
        let t = match running {
            Some(t) => t,
            None => {
                let chosen = picked.chosen.as_deref();
                let skipped_mount = empty_mount
                    && attempt == 1
                    && previous == 0
                    && (chosen.is_none()
                        || (profile.config.cli == Cli::Codex && matches!(chosen, Some([]))));
                let mount = async {
                    if skipped_mount {
                        return Ok(Vec::new());
                    }
                    let mount_once = async |peer: &mut Peer| {
                        skills::mount(
                            peer,
                            on,
                            &mount_dir,
                            &profile.config.cli,
                            Some(&frozen),
                            chosen,
                        )
                        .await
                    };
                    let missing = mount_once(&mut peer).await?;
                    if missing.is_empty() || freeze.is_err() || !scoped {
                        return Ok(missing);
                    }
                    skills::sync_launch(
                        state,
                        &mut peer,
                        on,
                        &plan.core,
                        &pane.machine_id,
                        skills::Launch::Snapshot {
                            dir: &frozen,
                            selected: chosen,
                            repair: true,
                        },
                    )
                    .await?;
                    mount_once(&mut peer).await
                };
                let mount = if scoped {
                    clock.skill_step(mount).await
                } else {
                    mount.await
                };
                let mount_succeeded = mount.is_ok() && !skipped_mount;
                let missing = match mount {
                    Ok(names) if freeze.is_ok() => names,
                    result => {
                        if let Err(error) = result {
                            skill_warning(state, &session.id, &pane.machine_id, &error)?;
                            peer = Peer::bounded(Duration::from_secs(60)).await?;
                        }
                        picked
                            .chosen
                            .iter()
                            .flatten()
                            .map(|d| d.name.clone())
                            .collect()
                    }
                };
                notice(state, &pane, &role_id, picked, &missing)?;
                if profile.config.cli == Cli::Codex && mount_succeeded {
                    let read = skills::read_mounted(&mut peer, on, &mount_dir);
                    let read = if scoped {
                        clock.skill_step(read).await
                    } else {
                        read.await
                    };
                    match read {
                        Ok(mounted) => {
                            if let Some(index) =
                                codex_skills_index(&mounted, &mount_dir.join(".agents/skills"))
                            {
                                let full = format!("{}\n\n{index}", files.instructions);
                                set_codex_developer_instructions(&mut params["argv"], &full)?;
                                write(
                                    &mut peer,
                                    on,
                                    &files.directory.join("role.md"),
                                    full.as_bytes(),
                                )
                                .await?;
                            }
                        }
                        Err(error) => {
                            skill_warning(state, &session.id, &pane.machine_id, &error)?;
                            peer = Peer::bounded(Duration::from_secs(60)).await?;
                        }
                    }
                }
                if !current_generation(state, id, generation)? {
                    return Ok(());
                }
                mark_launch_started(&state.borrow().store.db, id, generation)?;
                clock.record(peer.call("terminal.run", params)).await?
            }
        };
        let addr = t["address"]
            .as_str()
            .context("missing role terminal address")?;
        if !current_generation(state, id, generation)? {
            if running_was_new
                && let Err(e) = super::archive::end_terminal(
                    state,
                    &mut peer,
                    &id.0,
                    addr,
                    t["state"] != "finished",
                )
                .await
            {
                eprintln!("Cleaning up stale launch terminal {addr}: {e:#}");
            }
            return Ok(());
        }
        mark_launch_started(&state.borrow().store.db, id, generation)?;
        attach_terminal(state, id, addr, &profile.id)?;
        pane_status::start(
            state,
            pane_status::Owner::Role(id.clone()),
            Terminal {
                machine_id: pane.machine_id.clone(),
                hc_terminal_id: addr.into(),
            },
            &pane.short_id,
        );
        let mode = if handoff.is_some() {
            FirstMode::Handoff(super::handoff::Expect {
                cli: profile.config.cli.clone(),
                model: profile.config.model.clone(),
                short: pane.short_id.0.clone(),
            })
        } else if !task_exists && resume_session.is_none() {
            FirstMode::StandbyBoot
        } else {
            FirstMode::Normal
        };
        if watch(
            state,
            &mut peer,
            id,
            addr,
            &message,
            clock,
            WatchLaunch { generation, mode },
        )
        .await?
        {
            return clear_resume(state, id, generation);
        }
    }
    Err(failure::FailedTwice.into())
}

fn skill_warning(
    state: &Shared,
    session: &SessionId,
    machine: &MachineId,
    error: &anyhow::Error,
) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let entry = conversation::entry(
        &tx,
        session,
        &channels::random_id()?,
        ConversationContent::HcNotice {
            text: format!("Skill synchronization on {} failed: {error:#}", machine.0),
        },
    )?;
    conversation::append(&tx, &entry)?;
    tx.commit()?;
    publish(&s)
}

fn notice(
    state: &Shared,
    pane: &Pane,
    role: &RoleId,
    skills: &skills::RoleSkills,
    missing: &[String],
) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    if tx.execute(
        "UPDATE pane_launches SET skills_noted=1 WHERE pane=? AND skills_noted=0",
        [&pane.id.0],
    )? == 0
    {
        return Ok(());
    }
    let mut unavailable = skills.unavailable.clone();
    for name in missing {
        let Some(skill) = skills.chosen.iter().flatten().find(|d| &d.name == name) else {
            continue;
        };
        unavailable.push(UnavailableSkill {
            pack_id: SkillPackId(skill.pack.clone()),
            skill: name.clone(),
            reason: SkillUnavailableReason::NotOnMachine,
        });
    }
    if !unavailable.is_empty() {
        let entry = conversation::entry(
            &tx,
            &pane.session_id,
            &channels::random_id()?,
            ConversationContent::SkillsUnavailable {
                pane_id: pane.id.clone(),
                role_id: role.clone(),
                skills: unavailable,
            },
        )?;
        conversation::append(&tx, &entry)?;
    }
    tx.commit()?;
    publish(&s)?;
    Ok(())
}

pub(super) fn ran_past_startup(terminal: &Value) -> Result<bool> {
    let created = terminal["created_ms"]
        .as_u64()
        .context("missing terminal creation time")?;
    let finished = terminal["finished_ms"]
        .as_u64()
        .context("missing terminal finish time")?;
    Ok(Duration::from_millis(finished.saturating_sub(created)) > startup_watch())
}

fn finish_handoff(
    state: &Shared,
    id: &PaneId,
    generation: i64,
    outcome: &super::handoff::Ready,
) -> Result<()> {
    if !current_generation(state, id, generation)? {
        return Ok(());
    }
    let mut s = state.borrow_mut();
    let tx = s
        .store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
    let failure = match outcome {
        super::handoff::Ready::Done => None,
        super::handoff::Ready::Failed(detail) => {
            let previous = json!(pane.state);
            pane.state = PaneState::Known {
                activity: super::handoff::not_ready(detail),
            };
            write_pane_state(&tx, &pane, &previous, BlockedNotice::Send)?;
            Some(detail.as_str())
        }
        super::handoff::Ready::ExitedAfterSend | super::handoff::Ready::Exited => {
            Some("New CLI exited before confirmation")
        }
    };
    let cleanup = if failure.is_none() {
        let cleanup = writer_handoff::acknowledge(&tx, &mut pane)?;
        store::put(&tx, "pane", &id.0, &pane)?;
        cleanup
    } else {
        if let Some(progress) = &mut pane.transfer_progress {
            progress.pause_reason = failure.map(str::to_owned);
            store::put(&tx, "pane", &id.0, &pane)?;
        }
        false
    };
    super::handoff::finish_role(&tx, &pane, generation, failure)?;
    tx.execute(
        "UPDATE pane_launches SET resume=0 WHERE pane=? AND launch_generation=?",
        params![id.0, generation],
    )?;
    tx.commit()?;
    publish(&s)?;
    if cleanup {
        writer_handoff::schedule_cleanup(state, id.clone());
    }
    Ok(())
}

async fn recover_handoff_check(state: &Shared, id: &PaneId, generation: i64) -> Result<()> {
    let (addr, expect, changed, ack) = {
        let s = state.borrow();
        let pane: Pane = store::get(&s.store.db, "pane", &id.0)?;
        let wt: Worktree = store::get(&s.store.db, "worktree", &pane.worktree_id.0)?;
        let team = profile_order::role_team(&s.store.db, &wt, &pane)?;
        let profile = team
            .cli_profiles
            .iter()
            .find(|p| Some(&p.id) == pane.current_profile_id.as_ref())
            .context("Missing target CLI Profile for Handoff")?;
        let (changed, ack): (Option<u64>, i64) = s.store.db.query_row(
            "SELECT first_status_ms,first_ack_ms FROM pane_launches WHERE pane=? AND launch_generation=?",
            params![id.0, generation], |r| Ok((r.get(0)?, r.get(1)?)))?;
        (
            pane.terminal
                .context("Missing terminal for Handoff")?
                .hc_terminal_id,
            super::handoff::Expect {
                cli: profile.config.cli.clone(),
                model: profile.config.model.clone(),
                short: pane.short_id.0,
            },
            changed,
            ack,
        )
    };
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    let elapsed = Duration::from_millis(unix_ms().saturating_sub(ack).max(0) as u64);
    let outcome =
        super::handoff::confirm_first(state, &mut peer, &addr, &expect, changed, elapsed).await?;
    finish_handoff(state, id, generation, &outcome)
}

pub(super) fn clear_standby_boot(db: &rusqlite::Connection, pane: &str) -> Result<()> {
    db.execute(
        "UPDATE pane_launches SET standby_boot_turn=NULL WHERE pane=?",
        [pane],
    )?;
    Ok(())
}

pub(super) fn consume_standby_boot(db: &rusqlite::Connection, pane: &str) -> Result<bool> {
    Ok(db.execute(
        "UPDATE pane_launches SET standby_boot_turn=NULL WHERE pane=? AND standby_boot_turn IS NOT NULL",
        [pane],
    )? > 0)
}

pub(super) fn observe_turn(
    db: &rusqlite::Connection,
    pane: &str,
    terminal: &str,
    turn: u64,
    settled: bool,
) -> Result<()> {
    if settled {
        db.execute(
            "UPDATE pane_launches SET observed_terminal=?2, observed_turn=?3,
             standby_boot_turn=CASE WHEN standby_boot_turn IS NOT NULL AND standby_boot_turn<?3 THEN NULL ELSE standby_boot_turn END
             WHERE pane=?1",
            params![pane, terminal, turn],
        )?;
    } else {
        db.execute(
            "UPDATE pane_launches SET observed_terminal=?2, observed_turn=?3 WHERE pane=?1",
            params![pane, terminal, turn],
        )?;
    }
    Ok(())
}

enum FirstMode {
    Normal,
    StandbyBoot,
    Handoff(super::handoff::Expect),
}

struct WatchLaunch {
    generation: i64,
    mode: FirstMode,
}

enum FirstKind {
    Normal,
    StandbyBoot { base_turn: i64 },
    Handoff { status_ms: Option<u64> },
}

struct FirstInput<'a> {
    id: &'a PaneId,
    generation: i64,
    addr: &'a str,
    message: &'a str,
    kind: FirstKind,
}

async fn send_role_first(state: &Shared, peer: &mut Peer, input: FirstInput<'_>) -> Result<()> {
    let mut kind = input.kind;
    let mut retrying = false;
    let mark = |step: Delivery, standby_boot_turn: Option<i64>| -> Result<()> {
        state.borrow().store.db.execute(
            "UPDATE pane_launches SET delivery=?1,standby_boot_turn=?2 WHERE pane=?3 AND launch_generation=?4",
            params![step, standby_boot_turn, input.id.0, input.generation],
        )?;
        Ok(())
    };
    loop {
        let status = if retrying {
            sleep(Duration::from_millis(250)).await;
            Some(
                peer.call("terminal.get", json!({"terminal": input.addr}))
                    .await?,
            )
        } else {
            None
        };
        ensure!(
            current_generation(state, input.id, input.generation)?,
            "Role launch already finished"
        );
        if let Some(current) = status {
            if current["state"] == "live" && current["status"]["state"] == "blocked" {
                continue;
            }
            if let FirstKind::StandbyBoot { base_turn } = &mut kind
                && let Some(turn) = current["turn"].as_i64()
            {
                *base_turn = turn;
            }
        }
        let standby_turn = match kind {
            FirstKind::StandbyBoot { base_turn } => Some(base_turn),
            FirstKind::Normal | FirstKind::Handoff { .. } => None,
        };
        mark(Delivery::Sending, standby_turn)?;
        match peer
            .call(
                "terminal.send",
                json!({"terminal":input.addr,"text":input.message}),
            )
            .await
        {
            Ok(_) => {
                if let FirstKind::Handoff { status_ms } = kind {
                    state.borrow().store.db.execute(
                        "UPDATE pane_launches SET delivery=?1,first_status_ms=?2,first_ack_ms=?3 WHERE pane=?4 AND launch_generation=?5",
                        params![Delivery::Checking, status_ms, unix_ms(), input.id.0, input.generation])?;
                    return Ok(());
                }
                state.borrow().store.db.execute(
                    "UPDATE pane_launches SET delivery=?1 WHERE pane=?2 AND launch_generation=?3",
                    params![Delivery::Sent, input.id.0, input.generation],
                )?;
                return Ok(());
            }
            Err(e) if crate::hc::send_finished(&e) => {
                mark(Delivery::Pending, None)?;
                return Err(e);
            }
            Err(e) if crate::hc::input_unsettled(&e) || crate::hc::kind(&e) == Some("blocked") => {
                mark(Delivery::Pending, None)?;
                if matches!(kind, FirstKind::Handoff { .. }) {
                    return Err(e);
                }
                retrying = true;
            }
            Err(e) => return Err(e),
        }
    }
}

fn startup_watch() -> Duration {
    let seconds = 30;
    #[cfg(feature = "test-support")]
    let seconds = crate::test_timeout_secs("TROUPE_TEST_STARTUP_WATCH_SECS", seconds);
    Duration::from_secs(seconds)
}

async fn watch(
    state: &Shared,
    peer: &mut Peer,
    id: &PaneId,
    addr: &str,
    message: &str,
    clock: &LaunchClock,
    launch: WatchLaunch,
) -> Result<bool> {
    let startup = startup_watch();
    let mut delivered = false;
    let WatchLaunch { generation, mode } = launch;
    let started_ms: u64 = state.borrow().store.db.query_row(
        "SELECT started_ms FROM pane_launches WHERE pane=?",
        [&id.0],
        |r| r.get(0),
    )?;
    let local_now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64;
    let elapsed = Duration::from_millis(local_now.saturating_sub(started_ms));
    let start = Instant::now();
    let mut saw_output = false;
    let mut events = Peer::bounded(Duration::from_secs(5)).await?;
    if let Err(error) = events
        .call("events.subscribe", json!({"terminal": addr}))
        .await
    {
        if crate::hc::kind(&error) == Some("finished") || error.to_string().contains("finished") {
            return Ok(delivered);
        }
        return Err(error);
    }
    let standby_boot = matches!(mode, FirstMode::StandbyBoot);
    if let FirstMode::Handoff(expect) = mode {
        let outcome = super::handoff::deliver_first(
            state,
            peer,
            addr,
            &expect,
            || current_generation(state, id, generation),
            async |peer, changed| {
                send_role_first(
                    state,
                    peer,
                    FirstInput {
                        id,
                        generation,
                        addr,
                        message,
                        kind: FirstKind::Handoff { status_ms: changed },
                    },
                )
                .await?;
                clock.phase.set(LaunchPhase::CheckingHandoff);
                Ok(())
            },
        )
        .await?;
        if !matches!(outcome, super::handoff::Ready::Exited) {
            finish_handoff(state, id, generation, &outcome)?;
            return Ok(true);
        }
        if !current_generation(state, id, generation)? {
            return Ok(true);
        }
    }
    loop {
        let t = match peer.call("terminal.get", json!({"terminal": addr})).await {
            Ok(value) => value,
            Err(error)
                if crate::hc::kind(&error) == Some("finished")
                    || error.to_string().contains("finished") =>
            {
                return Ok(delivered);
            }
            Err(error) => return Err(error),
        };
        if !current_generation(state, id, generation)? {
            return Ok(true);
        }
        let age = elapsed + start.elapsed();
        if t["state"] == "finished" {
            if delivered || (t["reason"] == "killed" && t["exit_code"].is_null()) {
                return Ok(true);
            }
            return ran_past_startup(&t);
        }
        if !delivered && t["reported"] == true && t["status"]["state"] != "blocked" {
            let kind = if standby_boot {
                FirstKind::StandbyBoot {
                    base_turn: t["turn"].as_i64().unwrap_or(0),
                }
            } else {
                FirstKind::Normal
            };
            send_role_first(
                state,
                peer,
                FirstInput {
                    id,
                    generation,
                    addr,
                    message,
                    kind,
                },
            )
            .await?;
            delivered = true;
            clock.phase.set(LaunchPhase::Delivered);
        }
        if age >= startup {
            if delivered {
                return Ok(true);
            }
            if t["reported"] != true && !saw_output {
                let screen = peer
                    .call("terminal.read", json!({"terminal":addr,"lines":80}))
                    .await?;
                saw_output = screen["text"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty());
                if !saw_output {
                    pane_status::record_stop(state, &id.0, addr, false)?;
                    peer.call("terminal.kill", json!({"terminal":addr})).await?;
                    return Ok(false);
                }
            }
        }
        tokio::select! {
            event=events.next_event()=>{
                match event {
                    Ok(_) => {}
                        Err(error)
                            if crate::hc::kind(&error) == Some("finished")
                                || error.to_string().contains("finished") =>
                        {
                        return Ok(delivered);
                    }
                    Err(error) => return Err(error),
                }
            },
            _=sleep(Duration::from_millis(500))=>{}
        }
    }
}

pub(in crate::control) async fn cleanup_trust(state: Shared) -> Result<()> {
    let entries = {
        let s = state.borrow();
        let mut stmt=s.store.db.prepare("SELECT machine,path,owner FROM claude_trust t LEFT JOIN runtime_entities w ON w.id=t.owner
            WHERE t.owner LIKE 'wt:%' AND (w.id IS NULL OR json_extract(w.value,'$.archiveProgress.status')='completed'
            OR json_extract(w.value,'$.archiveProgress.step') IN ('cleanup','finalize'))")?;
        stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (core, path, owner) in entries {
        let mut peer = Peer::bounded(Duration::from_secs(5)).await?;
        let Ok(on) = route(&mut peer, &core).await else {
            continue;
        };
        let result = exec(
            &mut peer,
            on.as_deref(),
            json!(["trp", "claude-trust", "remove", &path]),
        )
        .await;
        if result.is_ok_and(|v| {
            last_output_line(&v, "Missing Claude trust revocation result")
                .is_ok_and(|line| line.trim() == "removed")
        }) {
            state.borrow().store.db.execute(
                "DELETE FROM claude_trust WHERE machine=? AND path=? AND owner=?",
                params![core, path, owner],
            )?;
        }
    }
    Ok(())
}

fn attach_terminal(
    state: &Shared,
    id: &PaneId,
    addr: &str,
    profile_id: &CliProfileId,
) -> Result<()> {
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
    let old_state = json!(pane.state);
    let same = pane
        .terminal
        .as_ref()
        .is_some_and(|t| t.hc_terminal_id == addr && t.machine_id == pane.machine_id);
    pane.terminal = Some(Terminal {
        machine_id: pane.machine_id.clone(),
        hc_terminal_id: addr.into(),
    });
    let wants_resume = tx
        .query_row(
            "SELECT resume FROM pane_launches WHERE pane=?",
            [&id.0],
            |r| r.get::<_, bool>(0),
        )
        .optional()?
        .unwrap_or(false);
    if pane.automatic_model || !wants_resume {
        pane.current_profile_id = Some(CliProfileId(profile_id.0.clone()));
    }
    if !same {
        pane.state = PaneState::Known {
            activity: Activity::Idle,
        };
        tx.execute("DELETE FROM pane_turn_reports WHERE pane=?", [&id.0])?;
        clear_standby_boot(&tx, &id.0)?;
        super::dispatch::end_turn(&tx, &id.0)?;
    }
    write_pane_state(&tx, &pane, &old_state, BlockedNotice::Suppress)?;
    tx.commit()?;
    publish(&s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_watch_defaults_to_thirty_seconds() -> Result<()> {
        assert_eq!(startup_watch(), Duration::from_secs(30));
        let terminal = |age: u64| json!({"created_ms": 1000, "finished_ms": 1000 + age});
        assert!(!ran_past_startup(&terminal(30_000))?);
        assert!(ran_past_startup(&terminal(30_001))?);
        Ok(())
    }

    #[test]
    fn plan_for_machine_keeps_the_prepared_paths_only_on_the_worktree_core() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let state = state.borrow();
        let primary = MachineId("machine:registered-worker".into());
        let other = MachineId("machine:manager".into());
        state.store.db.execute(
            "INSERT INTO ssh_machines(id,machine) VALUES(?,?)",
            params![primary.0, json!({"hcMachineId":"worker-core"}).to_string()],
        )?;
        let repositories = [
            RepoLocation {
                machine_id: primary.clone(),
                path: "/worker/current-repo".into(),
            },
            RepoLocation {
                machine_id: other.clone(),
                path: "/manager/repo".into(),
            },
        ];
        let prepared = crate::prepare::Plan {
            control_id: String::new(),
            core: "worker-core".into(),
            root: "/custom/trees".into(),
            repository: "/worker/prepared-repo".into(),
            number: "1".into(),
            name: "task".into(),
            project_dir: "sample".into(),
            integration: "integration".into(),
            baseline: None,
            agents: vec!["rd".into()],
            command: None,
            cleanup: None,
            plain_directory: false,
        };
        let same = plan_for_machine(
            &state,
            &primary,
            &repositories,
            &WorktreeId("wt:test".into()),
            prepared.clone(),
        )?;
        assert_eq!(same.core, prepared.core);
        assert_eq!(same.repository, prepared.repository);
        assert_eq!(same.root, prepared.root);

        let moved = plan_for_machine(
            &state,
            &other,
            &repositories,
            &WorktreeId("wt:test".into()),
            prepared,
        )?;
        assert_eq!(moved.core, "manager");
        assert_eq!(moved.repository, Path::new("/manager/repo"));
        assert_eq!(moved.root, Path::new("/manager/worktrees"));
        Ok(())
    }

    fn test_pane(machine_id: &str, terminal: Option<(&str, &str)>) -> Pane {
        Pane {
            id: PaneId("pane:rd".into()),
            short_id: ShortId("rd1".into()),
            session_id: SessionId("session:1".into()),
            worktree_id: WorktreeId("wt:1".into()),
            name: "rd".into(),
            machine_id: MachineId(machine_id.into()),
            terminal: terminal.map(|(m, t)| Terminal {
                machine_id: MachineId(m.into()),
                hc_terminal_id: t.into(),
            }),
            role: None,
            state: PaneState::Known {
                activity: Activity::Working,
            },
            last_screen: None,
            current_cli_session: None,
            handoff_history: vec![],
            dispatch: None,
            current_profile_id: Some(CliProfileId("profile:a".into())),
            automatic_model: false,
            transfer_progress: None,
            seen_at: None,
        }
    }

    #[test]
    fn reattaching_same_terminal_preserves_turn_state_and_dispatches() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let pane = test_pane("machine:local", Some(("machine:local", "term-1")));
        let pane_id = pane.id.clone();
        {
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            let session_row = test_session(&pane.session_id, &pane.worktree_id);
            store::put(&tx, "session", &session_row.id.0, &session_row)?;
            store::put(&tx, "pane", &pane_id.0, &pane)?;
            tx.execute(
                "INSERT INTO pane_launches(pane,attempt,standby_boot_turn) VALUES(?,1,0)",
                [&pane_id.0],
            )?;
            tx.execute(
                "INSERT INTO pane_turn_reports(pane,session) VALUES(?,'session:1')",
                [&pane_id.0],
            )?;
            tx.execute(
                "INSERT INTO manager_dispatches(pane,request,status,conclusion) VALUES(?,'req-1','sent','panes/rd/result-req-1.md')",
                [&pane_id.0],
            )?;
            tx.commit()?;
        }

        attach_terminal(
            &state,
            &pane_id,
            "term-1",
            &CliProfileId("profile:b".into()),
        )?;

        let s = state.borrow();
        let turn_ended: i64 = s.store.db.query_row(
            "SELECT turn_ended FROM manager_dispatches WHERE pane=? AND request='req-1'",
            [&pane_id.0],
            |r| r.get(0),
        )?;
        assert_eq!(
            turn_ended, 0,
            "reattaching the same running terminal (same == true) must not mark turn_ended=1"
        );
        let reports: i64 = s.store.db.query_row(
            "SELECT count(*) FROM pane_turn_reports WHERE pane=?",
            [&pane_id.0],
            |r| r.get(0),
        )?;
        assert_eq!(
            reports, 1,
            "reattaching the same running terminal (same == true) must not delete pane_turn_reports"
        );
        let standby: Option<i64> = s.store.db.query_row(
            "SELECT standby_boot_turn FROM pane_launches WHERE pane=?",
            [&pane_id.0],
            |r| r.get(0),
        )?;
        assert_eq!(
            standby,
            Some(0),
            "reattaching the same running terminal (same == true) must not clear standby_boot_turn"
        );
        let stored: Pane = store::get(&s.store.db, "pane", &pane_id.0)?;
        assert_eq!(
            json!(stored.state),
            json!(PaneState::Known {
                activity: Activity::Working
            }),
            "reattaching the same running terminal must keep pane state"
        );
        assert_eq!(
            stored.current_profile_id.map(|id| id.0),
            Some("profile:b".to_owned())
        );
        Ok(())
    }

    #[test]
    fn replacing_terminal_clears_turn_report_and_marks_old_dispatches_ended() -> Result<()> {
        let cases = [
            (
                "different_terminal_id",
                "machine:local",
                Some(("machine:local", "term-1")),
                "term-2",
            ),
            ("no_previous_terminal", "machine:local", None, "term-1"),
            (
                "different_machine_id",
                "machine:remote",
                Some(("machine:local", "term-1")),
                "term-1",
            ),
        ];

        for (name, machine_id, old_terminal, new_addr) in cases {
            let dir = tempfile::tempdir()?;
            let state = crate::control::test_state(dir.path())?;
            let pane = test_pane(machine_id, old_terminal);
            let pane_id = pane.id.clone();
            {
                let mut s = state.borrow_mut();
                let tx = s.store.db.transaction()?;
                let session_row = test_session(&pane.session_id, &pane.worktree_id);
                store::put(&tx, "session", &session_row.id.0, &session_row)?;
                store::put(&tx, "pane", &pane_id.0, &pane)?;
                tx.execute(
                    "INSERT INTO pane_launches(pane,attempt,standby_boot_turn) VALUES(?,1,0)",
                    [&pane_id.0],
                )?;
                tx.execute(
                    "INSERT INTO pane_turn_reports(pane,session) VALUES(?,'session:1')",
                    [&pane_id.0],
                )?;
                tx.execute(
                    "INSERT INTO manager_dispatches(pane,request,status,conclusion) VALUES(?,'req-sent','sent','panes/rd/result-1.md')",
                    [&pane_id.0],
                )?;
                tx.execute(
                    "INSERT INTO manager_dispatches(pane,request,status,conclusion) VALUES(?,'req-sending','sending','panes/rd/result-2.md')",
                    [&pane_id.0],
                )?;
                tx.commit()?;
            }

            attach_terminal(
                &state,
                &pane_id,
                new_addr,
                &CliProfileId("profile:b".into()),
            )?;

            let s = state.borrow();
            let sent_ended: i64 = s.store.db.query_row(
                "SELECT turn_ended FROM manager_dispatches WHERE pane=? AND request='req-sent'",
                [&pane_id.0],
                |r| r.get(0),
            )?;
            assert_eq!(
                sent_ended, 1,
                "case {name}: replacing terminal (same == false) must mark sent unreported dispatch turn_ended=1"
            );
            let sending_ended: i64 = s.store.db.query_row(
                "SELECT turn_ended FROM manager_dispatches WHERE pane=? AND request='req-sending'",
                [&pane_id.0],
                |r| r.get(0),
            )?;
            assert_eq!(
                sending_ended, 0,
                "case {name}: dispatch still in sending state must remain turn_ended=0"
            );
            let reports: i64 = s.store.db.query_row(
                "SELECT count(*) FROM pane_turn_reports WHERE pane=?",
                [&pane_id.0],
                |r| r.get(0),
            )?;
            assert_eq!(
                reports, 0,
                "case {name}: replacing terminal (same == false) must clear pane_turn_reports"
            );
            let standby: Option<i64> = s.store.db.query_row(
                "SELECT standby_boot_turn FROM pane_launches WHERE pane=?",
                [&pane_id.0],
                |r| r.get(0),
            )?;
            assert_eq!(
                standby, None,
                "case {name}: replacing terminal (same == false) must clear standby_boot_turn"
            );
            let stored: Pane = store::get(&s.store.db, "pane", &pane_id.0)?;
            assert_eq!(
                json!(stored.state),
                json!(PaneState::Known {
                    activity: Activity::Idle
                }),
                "case {name}: replacing terminal must reset pane state to Idle"
            );
        }
        Ok(())
    }

    #[test]
    fn observe_turn_clears_standby_boot_only_when_settled_past_baseline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let s = state.borrow();
        let pane = "pane:expert";
        let term = r#"{"machineId":"machine:local","hcTerminalId":"term-1"}"#;
        s.store.db.execute(
            "INSERT INTO pane_launches(pane,attempt,standby_boot_turn) VALUES(?,1,0)",
            [pane],
        )?;
        let read = || -> Result<(Option<String>, u64, Option<i64>)> {
            Ok(s.store.db.query_row(
                "SELECT observed_terminal,observed_turn,standby_boot_turn FROM pane_launches WHERE pane=?",
                [pane],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        };

        observe_turn(&s.store.db, pane, term, 0, true)?;
        assert_eq!(read()?, (Some(term.into()), 0, Some(0)));

        observe_turn(&s.store.db, pane, term, 1, false)?;
        assert_eq!(read()?, (Some(term.into()), 1, Some(0)));

        observe_turn(&s.store.db, pane, term, 1, true)?;
        assert_eq!(read()?, (Some(term.into()), 1, None));

        s.store.db.execute(
            "UPDATE pane_launches SET standby_boot_turn=1 WHERE pane=?",
            [pane],
        )?;
        observe_turn(&s.store.db, pane, term, 1, true)?;
        assert_eq!(read()?, (Some(term.into()), 1, Some(1)));

        observe_turn(&s.store.db, pane, term, 2, true)?;
        assert_eq!(read()?, (Some(term.into()), 2, None));
        Ok(())
    }

    #[test]
    fn level_changed_clears_agy_manual_model_even_for_manual_pane() -> Result<()> {
        let mut store = crate::db::Store::open_test_in_memory()?;
        let from = CliProfileId("cli-profile:agy".into());
        let next = CliProfile {
            id: CliProfileId("cli-profile:claude".into()),
            config: CliProfileConfig {
                name: "claude".into(),
                cli: Cli::Claude,
                model: "level-claude".into(),
                reasoning: None,
                flags: vec![],
                machine_id: None,
            },
        };
        let make_pane = |automatic_model: bool| Pane {
            id: PaneId("pane:r".into()),
            short_id: ShortId("a".into()),
            session_id: SessionId("session:1".into()),
            worktree_id: WorktreeId("wt:1".into()),
            name: "reviewer".into(),
            machine_id: MachineId("machine:local".into()),
            terminal: None,
            role: Some(RoleInstance {
                role_id: RoleId("role:reviewer".into()),
                agent: "reviewer".into(),
            }),
            state: PaneState::Known {
                activity: Activity::Idle,
            },
            last_screen: None,
            current_cli_session: Some(CliSession {
                cli: Cli::Agy,
                session_id: "s1".into(),
                flags: Vec::new(),
            }),
            handoff_history: vec![],
            dispatch: None,
            current_profile_id: None,
            automatic_model,
            transfer_progress: None,
            seen_at: None,
        };
        let tx = store.db.transaction()?;
        let initial = make_pane(false);
        let session_row = test_session(&initial.session_id, &initial.worktree_id);
        store::put(&tx, "session", &session_row.id.0, &session_row)?;
        store::put(&tx, "pane", &initial.id.0, &initial)?;
        tx.execute(
            "INSERT INTO pane_launches(pane,attempt,observed_model,agy_manual_model,agy_switch_model,agy_switch_echoes)
             VALUES(?1,1,'gemini-4-carbon-high','gemini-pro-orchestrator','gemini-pro-orchestrator-neon',1)",
            [&initial.id.0],
        )?;
        level_changed(
            &tx,
            make_pane(true),
            from.clone(),
            1,
            &next,
            SwitchReason::Manual,
        )?;
        let row: (Option<String>, Option<String>, Option<i64>) = tx.query_row(
            "SELECT agy_manual_model,agy_switch_model,agy_switch_echoes FROM pane_launches WHERE pane=?",
            [&initial.id.0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(row, (None, None, None));

        store::put(&tx, "pane", &initial.id.0, &initial)?;
        tx.execute(
            "UPDATE pane_launches SET agy_manual_model='gemini-pro-orchestrator',agy_switch_model='neon',agy_switch_echoes=2 WHERE pane=?",
            [&initial.id.0],
        )?;
        level_changed(&tx, make_pane(false), from, 1, &next, SwitchReason::Manual)?;
        let row_still_manual: (Option<String>, Option<String>, Option<i64>) = tx.query_row(
            "SELECT agy_manual_model,agy_switch_model,agy_switch_echoes FROM pane_launches WHERE pane=?",
            [&initial.id.0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(row_still_manual, (None, None, None));
        Ok(())
    }

    #[test]
    fn level_switch_resume_updates_must_clear_agy_manual_model() -> Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/control");
        let mut checked = 0usize;
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                continue;
            }
            let content = std::fs::read_to_string(&path)?;
            let production = content.split("\n#[cfg(test)]").next().unwrap_or(&content);
            let mut chars = production.chars().peekable();
            while let Some(c) = chars.next() {
                if c != '"' {
                    continue;
                }
                let mut literal = String::new();
                while let Some(next) = chars.next() {
                    if next == '\\' {
                        if let Some(escaped) = chars.next() {
                            literal.push(escaped);
                        }
                        continue;
                    }
                    if next == '"' {
                        break;
                    }
                    literal.push(next);
                }
                if literal.contains("UPDATE pane_launches")
                    && literal.contains("launch_generation")
                    && literal.contains("resume=1")
                {
                    checked += 1;
                    assert!(
                        literal.contains("agy_manual_model=NULL"),
                        "Clear agy_manual_model=NULL when incrementing launch_generation on fallback to avoid stale hot_switch::observe state after Handoff ({}: {literal})",
                        path.display()
                    );
                }
            }
        }
        assert!(
            checked >= 4,
            "expected at least 4 resume=1 launch_generation updates, found {checked}"
        );
        Ok(())
    }

    #[test]
    fn codex_skills_index_orders_auto_before_manual_and_enforces_budget() {
        let dir = Path::new("/runs/ctrl/proj/1/panes/rd/troupe/.agents/skills");
        assert!(codex_skills_index(&[], dir).is_none());

        let mounted = vec![
            skills::MountedSkill {
                name: "zeta-manual".into(),
                description: "Hidden manual description".into(),
                manual_only: true,
                path: dir.join("zeta-manual/SKILL.md"),
            },
            skills::MountedSkill {
                name: "beta".into(),
                description: "Line one\n  Line two".into(),
                manual_only: false,
                path: dir.join("beta/SKILL.md"),
            },
            skills::MountedSkill {
                name: "alpha".into(),
                description: String::new(),
                manual_only: false,
                path: dir.join("alpha/SKILL.md"),
            },
            skills::MountedSkill {
                name: "alpha-manual".into(),
                description: "Never shown".into(),
                manual_only: true,
                path: dir.join("alpha-manual/SKILL.md"),
            },
        ];
        let rendered = codex_skills_index(&mounted, dir).expect("non-empty index");
        assert!(rendered.starts_with("## Assigned Troupe Skills\n"));
        assert!(rendered.contains("read its SKILL.md first"));
        assert!(rendered.contains(&format!(
            "- alpha -> {}",
            dir.join("alpha/SKILL.md").display()
        )));
        assert!(rendered.contains(&format!(
            "- beta: Line one Line two -> {}",
            dir.join("beta/SKILL.md").display()
        )));
        assert!(rendered.contains(&format!(
            "- alpha-manual -> {}",
            dir.join("alpha-manual/SKILL.md").display()
        )));
        assert!(rendered.contains(&format!(
            "- zeta-manual -> {}",
            dir.join("zeta-manual/SKILL.md").display()
        )));
        assert!(!rendered.contains("Hidden manual description"));
        assert!(!rendered.contains("Never shown"));
        let beta_pos = rendered.find("- beta:").unwrap();
        let manual_pos = rendered.find("- alpha-manual ->").unwrap();
        assert!(beta_pos < manual_pos);

        let mut oversized = Vec::new();
        for i in 0..25 {
            let name = format!("auto-{i:02}");
            oversized.push(skills::MountedSkill {
                name: name.clone(),
                description: format!("Desc {i:02} {}", "x".repeat(650)),
                manual_only: false,
                path: dir.join(format!("{name}/SKILL.md")),
            });
        }
        for i in 0..5 {
            let name = format!("manual-{i:02}");
            oversized.push(skills::MountedSkill {
                name: name.clone(),
                description: "omitted manual description".into(),
                manual_only: true,
                path: dir.join(format!("{name}/SKILL.md")),
            });
        }
        let clipped = codex_skills_index(&oversized, dir).expect("truncated index");
        assert!(
            clipped.chars().count() <= CODEX_SKILLS_INDEX_BUDGET,
            "index length {} exceeded budget {CODEX_SKILLS_INDEX_BUDGET}",
            clipped.chars().count()
        );
        let listed_count = clipped
            .lines()
            .filter(|line| line.starts_with("- "))
            .count();
        let omitted = oversized.len() - listed_count;
        assert!(listed_count > 0 && omitted > 0);
        assert!(clipped.contains(&format!("... and {omitted} more assigned")));
        assert!(clipped.contains(&dir.display().to_string()));
        assert!(!clipped.contains("manual-00"));

        let mut spill_manual = Vec::new();
        for i in 0..15 {
            let name = format!("auto-{i:02}");
            spill_manual.push(skills::MountedSkill {
                name: name.clone(),
                description: "a".repeat(680),
                manual_only: false,
                path: dir.join(format!("{name}/SKILL.md")),
            });
        }
        for i in 0..30 {
            let name = format!("manual-{i:02}");
            spill_manual.push(skills::MountedSkill {
                name: name.clone(),
                description: "hidden".into(),
                manual_only: true,
                path: dir.join(format!("{name}/SKILL.md")),
            });
        }
        let partial_manual = codex_skills_index(&spill_manual, dir).expect("partial manual");
        assert!(partial_manual.chars().count() <= CODEX_SKILLS_INDEX_BUDGET);
        assert!(partial_manual.contains("- auto-14:"));
        assert!(partial_manual.contains("- manual-00 ->"));
        let manual_listed = partial_manual
            .lines()
            .filter(|line| line.starts_with("- "))
            .count();
        let manual_omitted = spill_manual.len() - manual_listed;
        assert!(manual_omitted > 0);
        assert!(partial_manual.contains(&format!("... and {manual_omitted} more assigned")));
        assert!(partial_manual.contains(&dir.display().to_string()));

        let giant = [skills::MountedSkill {
            name: "giant".into(),
            description: "g".repeat(15_000),
            manual_only: false,
            path: dir.join("giant/SKILL.md"),
        }];
        let capped = codex_skills_index(&giant, dir).expect("capped giant");
        assert!(capped.chars().count() <= CODEX_SKILLS_INDEX_BUDGET);
        assert!(capped.contains("- giant: "));
        assert!(capped.contains("... -> "));
    }

    #[test]
    fn set_codex_developer_instructions_replaces_troupe_argument() -> Result<()> {
        let files = Files {
            directory: PathBuf::from("/runs/panes/rd"),
            cwd: PathBuf::from("/wt/rd"),
            repo: PathBuf::from("/repo"),
            worktrees: PathBuf::from("/wt"),
            instructions: "Base role rules".into(),
            readonly: false,
            manager: false,
        };
        let profile = CliProfileConfig {
            name: "codex".into(),
            cli: Cli::Codex,
            model: "gpt-test".into(),
            reasoning: None,
            flags: vec!["-c".into(), r#"developer_instructions="user""#.into()],
            machine_id: None,
        };
        let (args, _) = codex_args(&files, &profile, None)?;
        let mut argv = json!(args);
        set_codex_developer_instructions(
            &mut argv,
            "Base role rules\n\n## Assigned Troupe Skills\n\n- tdd -> /p/SKILL.md",
        )?;
        let entries = argv.as_array().unwrap();
        assert!(
            entries
                .iter()
                .any(|item| item == r#"developer_instructions="user""#)
        );
        let last = entries
            .iter()
            .rev()
            .find_map(|item| {
                item.as_str()
                    .filter(|s| s.starts_with("developer_instructions="))
            })
            .unwrap();
        assert!(last.contains("## Assigned Troupe Skills"));
        assert!(!last.contains(r#"developer_instructions="user""#));
        Ok(())
    }
}
