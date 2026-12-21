use super::*;
use std::collections::BTreeMap;
use tokio::time::{Instant, timeout};
use troupe_contract::conversation::{
    ConversationFiles, ConversationSuggestions, SkillSuggestion, SkillSuggestionSource,
    SlashCommandSuggestion,
};

const SCAN_TIMEOUT: Duration = Duration::from_secs(3);
const CACHE_TTL: Duration = Duration::from_secs(30);

fn commands(cli: &Cli) -> Vec<SlashCommandSuggestion> {
    let names: &[(&str, &str)] = match cli {
        Cli::Claude => &[
            ("compact", "Summarize the conversation to free up context."),
            ("clear", "Clear the current conversation."),
            ("context", "Show current context usage."),
            ("review", "Review code changes."),
            ("init", "Create project instructions for Claude."),
            ("cost", "Show session costs and token usage."),
            ("help", "Show available commands."),
        ],
        Cli::Codex => &[
            ("compact", "Summarize the conversation to free up context."),
            ("clear", "Clear the current conversation."),
            ("review", "Review code changes."),
            ("init", "Create project instructions for Codex."),
            ("status", "Show session status and usage."),
            ("diff", "Show changes in the working tree."),
            ("help", "Show available commands."),
        ],
        Cli::Agy => &[
            ("compact", "Summarize the conversation to free up context."),
            ("plan", "Plan the work before making changes."),
            ("grill-me", "Ask clarifying questions about an idea."),
            ("boost", "Enable boost mode."),
            ("goal", "Set a goal for the agent."),
            ("learn", "Capture lessons from the conversation."),
            ("teamwork", "Coordinate work across agents."),
            ("browser", "Work with a browser."),
            ("schedule", "Schedule a task."),
        ],
    };
    names
        .iter()
        .map(|&(name, description)| SlashCommandSuggestion {
            name: name.to_owned(),
            description: description.to_owned(),
        })
        .collect()
}

async fn scan_route(state: &Shared, core: &str) -> Result<(Peer, Option<String>)> {
    let mut peer = Peer::bounded(SCAN_TIMEOUT).await?;
    let MachineRoute::Address(on) = available_route(state, &mut peer, core).await? else {
        anyhow::bail!("Machine is offline");
    };
    Ok((peer, on))
}

async fn scan_results<T: DeserializeOwned>(
    peer: &mut Peer,
    on: Option<String>,
    argv: Value,
) -> Result<T> {
    let result = peer
        .call(
            "machine.exec",
            json!({"on": on, "argv": argv, "timeout": SCAN_TIMEOUT.as_secs()}),
        )
        .await?;
    Ok(serde_json::from_str(&exec_output(result)?)?)
}

async fn scan(state: &Shared, core: &str, repo: &str, cli: &Cli) -> Result<Vec<SkillSuggestion>> {
    let cli = launch::cli_name(cli);
    let key = (core.to_owned(), repo.to_owned(), cli.clone());
    {
        let mut s = state.borrow_mut();
        s.suggestion_cache
            .retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        if let Some((_, skills)) = s.suggestion_cache.get(&key) {
            return Ok(skills.clone());
        }
    }
    let result = timeout(SCAN_TIMEOUT, async {
        let (mut peer, on) = scan_route(state, core).await?;
        scan_results::<Vec<SkillSuggestion>>(
            &mut peer,
            on,
            json!(["trp", "list-conversation-skills", cli, repo]),
        )
        .await
    })
    .await??;
    state
        .borrow_mut()
        .suggestion_cache
        .insert(key, (Instant::now(), result.clone()));
    Ok(result)
}

fn is_local_machine(state: &State, core: &str) -> Result<bool> {
    if let Some(id) = &state.control_machine {
        return Ok(id.0.strip_prefix("machine:") == Some(core));
    }
    Ok(crate::control::skills::remembered_local(state)?.as_deref() == Some(core))
}

pub(in crate::control::sessions) async fn suggestions(
    state: &Shared,
    input: ConversationSession,
) -> Result<Value, Fault> {
    let (cli, location, mut skills) = {
        let s = state.borrow();
        let db = &s.store.db;
        let session: Session = store::get(db, "session", &input.session_id.0)?;
        let cli_name: Option<String> = db
            .query_row(
                "SELECT cli FROM manager_clis WHERE session=?",
                [&session.id.0],
                |r| r.get(0),
            )
            .optional()?;
        let cli: Option<Cli> = cli_name
            .and_then(|name| serde_json::from_value(Value::String(name)).ok())
            .or_else(|| {
                session
                    .current_profile_id
                    .as_ref()
                    .and_then(|p| s.accepted.profile(&p.0).ok())
                    .map(|p| p.config.cli)
            })
            .or_else(|| session.cli_sessions.last().map(|cs| cs.cli.clone()));
        let location = session_location(&s, &session.id)?;
        let mut skills = BTreeMap::new();
        let mut scan_location = None;
        if let Some((core, project_id)) = location {
            let machine = s.store.machines()?.into_iter().find(|m| {
                m.hc_machine_id.as_deref() == Some(&core)
                    || session
                        .manager_terminal
                        .as_ref()
                        .is_some_and(|t| t.machine_id == m.id)
            });
            let wanted = match &machine {
                Some(m) => s
                    .accepted
                    .machine_skills(m.config.profile_id.as_ref().map(|p| p.0.as_str())),
                None if is_local_machine(&s, &core)? => s.accepted.all_skills(),
                None => vec![],
            };
            for skill in wanted {
                skills.insert(
                    skill.name.clone(),
                    SkillSuggestion {
                        name: skill.name,
                        description: skill.description,
                        source: SkillSuggestionSource::Pack,
                    },
                );
            }
            if !machine.is_some_and(|m| matches!(m.connection, Connection::Offline)) {
                let repo = project_repository(&s, &core, &project_id)?.unwrap_or_default();
                scan_location = Some((core, repo));
            }
        }
        (cli, scan_location, skills)
    };
    if let (Some(cli), Some((core, repo))) = (&cli, location)
        && let Ok(discovered) = scan(state, &core, &repo, cli).await
    {
        for skill in discovered {
            if skill.source == SkillSuggestionSource::Project {
                skills.insert(skill.name.clone(), skill);
            } else {
                skills
                    .entry(skill.name.clone())
                    .and_modify(|pack| {
                        if pack.description.is_empty() {
                            pack.description.clone_from(&skill.description);
                        }
                    })
                    .or_insert(skill);
            }
        }
    }
    Ok(json!(ConversationSuggestions {
        commands: cli.as_ref().map(commands).unwrap_or_default(),
        cli,
        skills: skills.into_values().collect(),
    }))
}

fn project_repository(state: &State, core: &str, project: &str) -> Result<Option<String>> {
    if let Ok(project) = state.accepted.project(project) {
        return Ok(repository_on(state, &project, core)?.map(|repo| repo.path.clone()));
    }
    Ok(None)
}

fn file_location(state: &State, session: &Session) -> Result<Option<(String, String)>> {
    let db = &state.store.db;
    if let Some(worktree) = &session.worktree_id {
        return Ok(db.query_row(
            "SELECT json_extract(plan,'$.core'),json_extract(plan,'$.repository') FROM preparations WHERE id=?",
            [&worktree.0], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?);
    }
    let Some((core, project)) = session_location(state, &session.id)? else {
        return Ok(None);
    };
    Ok(project_repository(state, &core, &project)?.map(|repo| (core, repo)))
}

pub(in crate::control::sessions) async fn search_files(
    state: &Shared,
    input: ConversationSearchFiles,
) -> Result<Value, Fault> {
    let location = {
        let s = state.borrow();
        let session = store::get(&s.store.db, "session", &input.session_id.0)?;
        file_location(&s, &session)?
    };
    let Some((core, repo)) = location else {
        return Ok(json!(ConversationFiles {
            files: Vec::new(),
            truncated: false,
        }));
    };
    let limit = crate::conversation_files::result_limit(input.limit);
    let key = (
        core.clone(),
        repo.clone(),
        input.query.to_lowercase(),
        limit,
    );
    let result = timeout(SCAN_TIMEOUT, async {
        let (mut peer, on) = scan_route(state, &core).await?;
        {
            let mut s = state.borrow_mut();
            s.file_suggestion_cache
                .retain(|_, (at, _)| at.elapsed() < Duration::from_secs(15));
            if let Some((_, files)) = s.file_suggestion_cache.get(&key) {
                return Ok::<_, anyhow::Error>(files.clone());
            }
        }
        let files: ConversationFiles = scan_results(
            &mut peer,
            on,
            json!([
                "trp",
                "list-conversation-files",
                repo,
                input.query,
                "--limit",
                limit.to_string()
            ]),
        )
        .await?;
        state
            .borrow_mut()
            .file_suggestion_cache
            .insert(key, (Instant::now(), files.clone()));
        Ok(files)
    })
    .await;
    match result {
        Ok(Ok(files)) => Ok(json!(files)),
        _ => Ok(json!(ConversationFiles {
            files: Vec::new(),
            truncated: false,
        })),
    }
}
