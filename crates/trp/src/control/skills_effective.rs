use super::{
    skills::{MountedSkill, RoleSkills, remembered_local},
    *,
};
use crate::{
    config::{Desired, conflict_overrides, installs},
    control::sessions,
    guide,
    hc::Peer,
    runtime_store as store,
    skill_discovery::DiscoveredEffectiveSkill,
    skill_pack::Found,
};
use rusqlite::OptionalExtension;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use tokio::time::{Instant, timeout};
use troupe_contract::{
    config::Cli,
    conversation::{
        ConversationContent, ConversationEntry, SkillSuggestion, SkillSuggestionSource,
        SkillUnavailableReason, UnavailableSkill,
    },
    domain::{
        BuiltInGuide, CodexSkillsIndexPreview, Connection, EffectiveSkillDeliveryMode,
        EffectiveSkillItem, EffectiveSkillResolution, EffectiveSkillSource, EffectiveSkillsResult,
        Machine, Session,
    },
    ids::{MachineId, ProjectId, RoleId, SessionId, SkillPackId, TeamId, WorktreeId},
    params::EffectiveSkillsParams,
};

type Shared = Rc<RefCell<State>>;

const SCAN_TIMEOUT: Duration = Duration::from_secs(5);
const CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
enum PackInstallState {
    Synced {
        recorded_conflict: bool,
        synced_global: bool,
        using_local: bool,
    },
    Outdated {
        note: String,
        recorded_conflict: bool,
        using_local: bool,
    },
    Missing {
        note: String,
    },
}

struct PackMetadata {
    label: String,
    description: String,
    manual_only: bool,
    script_paths: Vec<String>,
    executable_paths: Vec<String>,
    external_refs: Vec<String>,
}

#[derive(Clone, Debug)]
struct PackCandidate {
    name: String,
    description: String,
    pack_id: SkillPackId,
    pack_label: String,
    manual_only: bool,
    script_paths: Vec<String>,
    executable_paths: Vec<String>,
    external_refs: Vec<String>,
    install_state: PackInstallState,
}

struct MachineTarget {
    canonical_id: MachineId,
    core: Option<String>,
    offline: bool,
    machine: Option<Machine>,
}

fn now_rfc3339(db: &rusqlite::Connection) -> Result<String> {
    Ok(
        db.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ','now')", [], |r| {
            r.get(0)
        })?,
    )
}

fn cli_index(cli: &Cli) -> usize {
    match cli {
        Cli::Claude => 0,
        Cli::Codex => 1,
        Cli::Agy => 2,
    }
}

fn default_user_skill_path(cli: &Cli, name: &str) -> String {
    match cli {
        Cli::Claude => format!("~/.claude/skills/{name}/SKILL.md"),
        Cli::Codex => format!("~/.agents/skills/{name}/SKILL.md"),
        Cli::Agy => format!("~/.gemini/config/skills/{name}/SKILL.md"),
    }
}

fn default_project_skill_path(cli: &Cli, name: &str) -> String {
    match cli {
        Cli::Claude => format!(".claude/skills/{name}/SKILL.md"),
        Cli::Codex | Cli::Agy => format!(".agents/skills/{name}/SKILL.md"),
    }
}

fn resolve_machine(
    state: &State,
    requested: &MachineId,
) -> std::result::Result<MachineTarget, Fault> {
    let machines = state.store.machines()?;
    let requested_core = requested.0.strip_prefix("machine:");
    if let Some(machine) = machines.into_iter().find(|m| {
        &m.id == requested
            || requested_core.is_some_and(|core| m.hc_machine_id.as_deref() == Some(core))
    }) {
        let offline = matches!(machine.connection, Connection::Offline);
        return Ok(MachineTarget {
            canonical_id: machine.id.clone(),
            core: machine.hc_machine_id.clone(),
            offline,
            machine: Some(machine),
        });
    }
    let is_local = state.control_machine.as_ref() == Some(requested)
        || remembered_local(state)?.is_some_and(|core| requested_core == Some(core.as_str()));
    if is_local {
        return Ok(MachineTarget {
            canonical_id: requested.clone(),
            core: requested_core.map(String::from),
            offline: false,
            machine: None,
        });
    }
    Err(Fault::invalid(format!("Unknown Machine {}", requested.0)))
}

fn pack_metadata(
    state: &State,
    pack_id: &str,
    revision: &str,
    name: &str,
    fallback_description: &str,
) -> PackMetadata {
    let pack_name = state
        .accepted
        .skill_pack_name(pack_id)
        .unwrap_or_else(|| pack_id.to_owned());
    let short_rev: String = revision.chars().take(7).collect();
    let label = if short_rev.is_empty() {
        pack_name
    } else {
        format!("{pack_name} ({short_rev})")
    };
    if let Some(found) = state.accepted.skill_pack_found(pack_id, name)
        && found.revision == revision
    {
        return PackMetadata {
            label,
            description: found
                .description
                .clone()
                .unwrap_or_else(|| fallback_description.to_owned()),
            manual_only: found.manual_only,
            script_paths: found.script_paths.clone(),
            executable_paths: found.executable_paths.clone(),
            external_refs: found.external_refs.clone(),
        };
    }
    if let Ok(mut stmt) = state
        .store
        .db
        .prepare("SELECT skills FROM skill_pack_revisions WHERE pack=?1")
        && let Ok(rows) = stmt.query_map([pack_id], |r| r.get::<_, String>(0))
    {
        for raw in rows.flatten() {
            if let Ok(entries) = serde_json::from_str::<Vec<Found>>(&raw)
                && let Some(found) = entries
                    .into_iter()
                    .find(|f| f.name == name && f.revision == revision)
            {
                return PackMetadata {
                    label,
                    description: found
                        .description
                        .unwrap_or_else(|| fallback_description.to_owned()),
                    manual_only: found.manual_only,
                    script_paths: found.script_paths,
                    executable_paths: found.executable_paths,
                    external_refs: found.external_refs,
                };
            }
        }
    }
    PackMetadata {
        label,
        description: fallback_description.to_owned(),
        manual_only: false,
        script_paths: Vec::new(),
        executable_paths: Vec::new(),
        external_refs: Vec::new(),
    }
}

fn unavailable_reason_note(reason: &SkillUnavailableReason) -> &'static str {
    match reason {
        SkillUnavailableReason::PackDeleted => "Referenced Skill Pack was deleted.",
        SkillUnavailableReason::NotInPack => "Skill was not found in the pinned Skill Pack.",
        SkillUnavailableReason::Disabled => "Skill is disabled or conflicted in the Skill Pack.",
        SkillUnavailableReason::NotOnMachine => {
            "Skill copy was not synced on this Machine at snapshot time."
        }
    }
}

fn build_pack_candidate(
    state: &State,
    desired: &Desired,
    install_state: PackInstallState,
) -> PackCandidate {
    let meta = pack_metadata(
        state,
        &desired.pack,
        &desired.revision,
        &desired.name,
        &desired.description,
    );
    PackCandidate {
        name: desired.name.clone(),
        description: meta.description,
        pack_id: SkillPackId(desired.pack.clone()),
        pack_label: meta.label,
        manual_only: meta.manual_only,
        script_paths: meta.script_paths,
        executable_paths: meta.executable_paths,
        external_refs: meta.external_refs,
        install_state,
    }
}

fn install_state_for(
    installed: &BTreeMap<String, (String, [u8; 3])>,
    overrides: &BTreeMap<String, String>,
    desired: &Desired,
    idx: usize,
) -> PackInstallState {
    let keep_local = overrides
        .get(&desired.name)
        .is_some_and(|mode| mode == "keep_local");
    match installed.get(&desired.name) {
        None => PackInstallState::Missing {
            note: "Not synced to this Machine yet.".into(),
        },
        Some((revision, states)) if revision != &desired.revision => {
            let has_local = states[idx] == 1;
            PackInstallState::Outdated {
                note: "Machine copy is behind the pinned revision; sync Machine to update.".into(),
                recorded_conflict: has_local && !keep_local,
                using_local: has_local && keep_local,
            }
        }
        Some((_, states)) => {
            let has_local = states[idx] == 1;
            PackInstallState::Synced {
                recorded_conflict: has_local && !keep_local,
                synced_global: states[idx] == 2,
                using_local: has_local && keep_local,
            }
        }
    }
}

fn collision_details(cli: &Cli, name: &str) -> (EffectiveSkillResolution, String) {
    match cli {
        Cli::Claude => (
            EffectiveSkillResolution::RenamedToTroupePrefix,
            format!(
                "User global Skill keeps /{name}; Troupe Pack Skill is invoked as /troupe:{name}."
            ),
        ),
        Cli::Agy => (
            EffectiveSkillResolution::OverridesUser,
            "Mounted via --add-dir; overrides the user global Skill with the same name.".into(),
        ),
        Cli::Codex => (
            EffectiveSkillResolution::CoexistsWithUser,
            "Mounted copy coexists with the user global Skill; Codex sees both.".into(),
        ),
    }
}

struct ComposeContext<'a> {
    cli: &'a Cli,
    frozen: bool,
    scan_live: bool,
    skills_dir: &'a Path,
}

fn compose_effective(
    ctx: &ComposeContext<'_>,
    pack_candidates: Vec<PackCandidate>,
    unavailable: Vec<UnavailableSkill>,
    discovered: Vec<DiscoveredEffectiveSkill>,
    guides: Vec<BuiltInGuide>,
) -> (Vec<EffectiveSkillItem>, Option<CodexSkillsIndexPreview>) {
    let ComposeContext {
        cli,
        frozen,
        scan_live,
        skills_dir,
    } = *ctx;
    let pack_delivery = match cli {
        Cli::Claude | Cli::Agy => EffectiveSkillDeliveryMode::AddDirCopy,
        Cli::Codex => EffectiveSkillDeliveryMode::PromptIndex,
    };

    let mut user_map: BTreeMap<String, DiscoveredEffectiveSkill> = BTreeMap::new();
    let mut project_map: BTreeMap<String, DiscoveredEffectiveSkill> = BTreeMap::new();
    for skill in discovered {
        match skill.source {
            SkillSuggestionSource::User => {
                user_map.entry(skill.name.clone()).or_insert(skill);
            }
            SkillSuggestionSource::Project => {
                project_map.entry(skill.name.clone()).or_insert(skill);
            }
            SkillSuggestionSource::Pack => {}
        }
    }

    let mut items = Vec::new();
    let mut mounted_packs: BTreeMap<String, String> = BTreeMap::new();
    let mut keep_local_packs: BTreeSet<String> = BTreeSet::new();
    let mut synced_global_packs: BTreeSet<String> = BTreeSet::new();
    let mut codex_mounted: Vec<MountedSkill> = Vec::new();

    let mut sorted_packs = pack_candidates;
    sorted_packs.sort_by(|a, b| a.name.cmp(&b.name));

    for candidate in sorted_packs {
        let (resolution, conflicts_with, note) = match candidate.install_state {
            PackInstallState::Missing { note } => {
                (EffectiveSkillResolution::Missing, None, Some(note))
            }
            PackInstallState::Outdated {
                note,
                recorded_conflict,
                using_local,
            } => {
                mounted_packs.insert(candidate.name.clone(), candidate.pack_label.clone());
                if using_local {
                    keep_local_packs.insert(candidate.name.clone());
                    (
                        EffectiveSkillResolution::Outdated,
                        None,
                        Some(format!(
                            "{note} Configured to keep the local copy on this Machine."
                        )),
                    )
                } else {
                    let user_hit = user_map.get(&candidate.name);
                    let has_collision = user_hit.is_some() || (!scan_live && recorded_conflict);
                    if has_collision {
                        let user_path = user_hit
                            .map(|u| u.path.clone())
                            .unwrap_or_else(|| default_user_skill_path(cli, &candidate.name));
                        let (_, collision_note) = collision_details(cli, &candidate.name);
                        (
                            EffectiveSkillResolution::Outdated,
                            Some(user_path),
                            Some(format!("{note} {collision_note}")),
                        )
                    } else {
                        (EffectiveSkillResolution::Outdated, None, Some(note))
                    }
                }
            }
            PackInstallState::Synced {
                recorded_conflict,
                synced_global,
                using_local,
            } => {
                mounted_packs.insert(candidate.name.clone(), candidate.pack_label.clone());
                if using_local {
                    keep_local_packs.insert(candidate.name.clone());
                    (
                        EffectiveSkillResolution::ActiveUserWins,
                        None,
                        Some(
                            "Using local copy on this Machine (Keep local override; no conflict warning)."
                                .into(),
                        ),
                    )
                } else if synced_global && !recorded_conflict {
                    synced_global_packs.insert(candidate.name.clone());
                    let note = if frozen {
                        Some("Frozen snapshot for this Worktree.".into())
                    } else {
                        Some(
                            "Synced globally via Troupe symlink (active in Troupe and standalone CLI)."
                                .into(),
                        )
                    };
                    (EffectiveSkillResolution::Active, None, note)
                } else {
                    let user_hit = user_map.get(&candidate.name);
                    let has_collision = user_hit.is_some() || (!scan_live && recorded_conflict);
                    if has_collision {
                        let user_path = user_hit
                            .map(|u| u.path.clone())
                            .unwrap_or_else(|| default_user_skill_path(cli, &candidate.name));
                        let (res, collision_note) = collision_details(cli, &candidate.name);
                        (res, Some(user_path), Some(collision_note))
                    } else {
                        let note = if frozen {
                            Some("Frozen snapshot for this Worktree.".into())
                        } else {
                            None
                        };
                        (EffectiveSkillResolution::Active, None, note)
                    }
                }
            }
        };

        if matches!(cli, Cli::Codex) && resolution != EffectiveSkillResolution::Missing {
            codex_mounted.push(MountedSkill {
                name: candidate.name.clone(),
                description: candidate.description.clone(),
                manual_only: candidate.manual_only,
                path: skills_dir.join(&candidate.name).join("SKILL.md"),
            });
        }

        items.push(EffectiveSkillItem {
            name: candidate.name,
            description: candidate.description,
            source: EffectiveSkillSource::Pack,
            source_detail: candidate.pack_label,
            pack_id: Some(candidate.pack_id),
            delivery_mode: pack_delivery,
            resolution,
            note,
            conflicts_with,
            manual_only: candidate.manual_only,
            script_paths: candidate.script_paths,
            executable_paths: candidate.executable_paths,
            external_refs: candidate.external_refs,
        });
    }

    let mut sorted_unavailable = unavailable;
    sorted_unavailable.sort_by(|a, b| {
        a.skill
            .cmp(&b.skill)
            .then_with(|| a.pack_id.0.cmp(&b.pack_id.0))
    });
    for entry in sorted_unavailable {
        if items
            .iter()
            .any(|item| item.source == EffectiveSkillSource::Pack && item.name == entry.skill)
        {
            continue;
        }
        items.push(EffectiveSkillItem {
            name: entry.skill,
            description: String::new(),
            source: EffectiveSkillSource::Pack,
            source_detail: entry.pack_id.0.clone(),
            pack_id: Some(entry.pack_id),
            delivery_mode: pack_delivery,
            resolution: EffectiveSkillResolution::Missing,
            note: Some(unavailable_reason_note(&entry.reason).into()),
            conflicts_with: None,
            manual_only: false,
            script_paths: Vec::new(),
            executable_paths: Vec::new(),
            external_refs: Vec::new(),
        });
    }

    for (_, user) in user_map {
        if synced_global_packs.contains(&user.name) {
            continue;
        }
        if keep_local_packs.contains(&user.name) {
            items.push(EffectiveSkillItem {
                name: user.name,
                description: user.description,
                source: EffectiveSkillSource::User,
                source_detail: user.path,
                pack_id: None,
                delivery_mode: EffectiveSkillDeliveryMode::NativeGlobal,
                resolution: EffectiveSkillResolution::ActiveUserWins,
                note: Some("Using local copy on this Machine (Keep local override).".into()),
                conflicts_with: None,
                manual_only: user.manual_only,
                script_paths: Vec::new(),
                executable_paths: Vec::new(),
                external_refs: Vec::new(),
            });
        } else if let Some(pack_label) = mounted_packs.get(&user.name) {
            match cli {
                Cli::Claude => {
                    items.push(EffectiveSkillItem {
                        name: user.name.clone(),
                        description: user.description,
                        source: EffectiveSkillSource::User,
                        source_detail: user.path,
                        pack_id: None,
                        delivery_mode: EffectiveSkillDeliveryMode::NativeGlobal,
                        resolution: EffectiveSkillResolution::ActiveUserWins,
                        note: Some(format!(
                            "Keeps /{}; Troupe Pack copy uses /troupe:{}.",
                            user.name, user.name
                        )),
                        conflicts_with: Some(pack_label.clone()),
                        manual_only: user.manual_only,
                        script_paths: Vec::new(),
                        executable_paths: Vec::new(),
                        external_refs: Vec::new(),
                    });
                }
                Cli::Agy => {}
                Cli::Codex => {
                    items.push(EffectiveSkillItem {
                        name: user.name,
                        description: user.description,
                        source: EffectiveSkillSource::User,
                        source_detail: user.path,
                        pack_id: None,
                        delivery_mode: EffectiveSkillDeliveryMode::NativeGlobal,
                        resolution: EffectiveSkillResolution::CoexistsWithUser,
                        note: Some(
                            "Coexists with the Troupe mounted copy; Codex sees both.".into(),
                        ),
                        conflicts_with: Some(pack_label.clone()),
                        manual_only: user.manual_only,
                        script_paths: Vec::new(),
                        executable_paths: Vec::new(),
                        external_refs: Vec::new(),
                    });
                }
            }
        } else {
            items.push(EffectiveSkillItem {
                name: user.name,
                description: user.description,
                source: EffectiveSkillSource::User,
                source_detail: user.path,
                pack_id: None,
                delivery_mode: EffectiveSkillDeliveryMode::NativeGlobal,
                resolution: EffectiveSkillResolution::Active,
                note: None,
                conflicts_with: None,
                manual_only: user.manual_only,
                script_paths: Vec::new(),
                executable_paths: Vec::new(),
                external_refs: Vec::new(),
            });
        }
    }

    for (_, project) in project_map {
        items.push(EffectiveSkillItem {
            name: project.name,
            description: project.description,
            source: EffectiveSkillSource::Project,
            source_detail: project.path,
            pack_id: None,
            delivery_mode: EffectiveSkillDeliveryMode::NativeProject,
            resolution: EffectiveSkillResolution::Active,
            note: None,
            conflicts_with: None,
            manual_only: project.manual_only,
            script_paths: Vec::new(),
            executable_paths: Vec::new(),
            external_refs: Vec::new(),
        });
    }

    for guide in guides {
        let ref_count = guide.references.len();
        let note = (ref_count > 0).then(|| {
            if ref_count == 1 {
                "1 reference section available on demand.".into()
            } else {
                format!("{ref_count} reference sections available on demand.")
            }
        });
        items.push(EffectiveSkillItem {
            name: guide.topic.clone(),
            description: guide.summary,
            source: EffectiveSkillSource::BuiltInGuide,
            source_detail: format!("trp guide get {}", guide.topic),
            pack_id: None,
            delivery_mode: EffectiveSkillDeliveryMode::OnDemandCli,
            resolution: EffectiveSkillResolution::Active,
            note,
            conflicts_with: None,
            manual_only: false,
            script_paths: Vec::new(),
            executable_paths: Vec::new(),
            external_refs: Vec::new(),
        });
    }

    let codex_index = matches!(cli, Cli::Codex).then(|| {
        match sessions::build_codex_skills_index(&codex_mounted, skills_dir) {
            Some(built) => CodexSkillsIndexPreview {
                budget_chars: built.budget_chars as u32,
                used_chars: built.used_chars as u32,
                auto_count: built.auto_count as u32,
                manual_count: built.manual_count as u32,
                truncated_count: built.truncated_count as u32,
                preview_text: built.preview_text,
            },
            None => CodexSkillsIndexPreview {
                budget_chars: sessions::CODEX_SKILLS_INDEX_BUDGET as u32,
                used_chars: 0,
                auto_count: 0,
                manual_count: 0,
                truncated_count: 0,
                preview_text: String::new(),
            },
        }
    });

    (items, codex_index)
}

async fn scan_remote_skills(
    state: &Shared,
    core: &str,
    repo: &str,
    cli: &Cli,
    refresh: bool,
) -> Result<(String, Vec<DiscoveredEffectiveSkill>)> {
    let cli_str = sessions::cli_name(cli);
    let key = (core.to_owned(), repo.to_owned(), cli_str.clone());
    if refresh {
        state.borrow_mut().effective_skill_cache.remove(&key);
    } else {
        let mut s = state.borrow_mut();
        s.effective_skill_cache
            .retain(|_, (at, _, _)| at.elapsed() < CACHE_TTL);
        if let Some((_, cached_at, skills)) = s.effective_skill_cache.get(&key) {
            return Ok((cached_at.clone(), skills.clone()));
        }
    }
    let discovered = timeout(SCAN_TIMEOUT, async {
        let mut peer = Peer::bounded(SCAN_TIMEOUT).await?;
        let sessions::MachineRoute::Address(on) =
            sessions::available_route(state, &mut peer, core).await?
        else {
            anyhow::bail!("Machine is offline");
        };
        let effective_exec = peer
            .call(
                "machine.exec",
                json!({
                    "on": on,
                    "argv": ["trp", "list-conversation-skills", cli_str, repo, "--effective"],
                    "timeout": SCAN_TIMEOUT.as_secs(),
                }),
            )
            .await?;
        if let Ok(stdout) = sessions::exec_output(effective_exec)
            && let Ok(parsed) = serde_json::from_str::<Vec<DiscoveredEffectiveSkill>>(&stdout)
        {
            return Ok::<_, anyhow::Error>(parsed);
        }
        let fallback_exec = peer
            .call(
                "machine.exec",
                json!({
                    "on": on,
                    "argv": ["trp", "list-conversation-skills", cli_str, repo],
                    "timeout": SCAN_TIMEOUT.as_secs(),
                }),
            )
            .await?;
        let stdout = sessions::exec_output(fallback_exec)?;
        let suggestions: Vec<SkillSuggestion> = serde_json::from_str(&stdout)?;
        Ok(suggestions
            .into_iter()
            .map(|skill| {
                let path = match skill.source {
                    SkillSuggestionSource::Project => default_project_skill_path(cli, &skill.name),
                    SkillSuggestionSource::User => default_user_skill_path(cli, &skill.name),
                    SkillSuggestionSource::Pack => skill.name.clone(),
                };
                DiscoveredEffectiveSkill {
                    name: skill.name,
                    description: skill.description,
                    source: skill.source,
                    path,
                    manual_only: false,
                }
            })
            .collect())
    })
    .await??;
    let cached_at = now_rfc3339(&state.borrow().store.db)?;
    state
        .borrow_mut()
        .effective_skill_cache
        .insert(key, (Instant::now(), cached_at.clone(), discovered.clone()));
    Ok((cached_at, discovered))
}

struct ActivePaneInfo {
    pane_id: String,
    skills_dir: PathBuf,
    launched_on_machine: bool,
}

fn active_pane_info(
    db: &rusqlite::Connection,
    worktree_id: &WorktreeId,
    role_id: &RoleId,
    machine_id: &MachineId,
    core: Option<&str>,
) -> Option<ActivePaneInfo> {
    let row: Option<(String, String, bool)> = db
        .query_row(
            "SELECT p.id, json_extract(p.value,'$.role.agent'),
                    EXISTS(
                        SELECT 1 FROM pane_launches AS l
                        WHERE l.pane = p.id
                          AND (
                              json_extract(p.value,'$.machineId') = ?3
                              OR (?4 IS NOT NULL AND json_extract(p.value,'$.machineId') = 'machine:' || ?4)
                          )
                    )
             FROM runtime_entities AS p
             WHERE p.kind='pane'
               AND json_extract(p.value,'$.worktreeId')=?1
               AND json_extract(p.value,'$.role.roleId')=?2
               AND json_extract(p.value,'$.state.kind') <> 'closed'
             ORDER BY p.id DESC LIMIT 1",
            rusqlite::params![&worktree_id.0, &role_id.0, &machine_id.0, core],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .ok()
        .flatten();
    row.map(|(pane_id, agent, launched_on_machine)| ActivePaneInfo {
        pane_id,
        skills_dir: PathBuf::from(format!("<session-dir>/panes/{agent}/troupe/.agents/skills")),
        launched_on_machine,
    })
}

fn session_unavailable_skills(
    db: &rusqlite::Connection,
    session_id: &SessionId,
    role_id: &RoleId,
    active_pane_id: Option<&str>,
) -> BTreeMap<String, SkillUnavailableReason> {
    let mut out = BTreeMap::new();
    let Ok(mut stmt) = db.prepare(
        "SELECT entry FROM conversation_entries
         WHERE session=?1
           AND json_extract(entry,'$.content.kind')='skillsUnavailable'
           AND json_extract(entry,'$.content.roleId')=?2
         ORDER BY position DESC",
    ) else {
        return out;
    };
    let Ok(rows) = stmt.query_map([&session_id.0, &role_id.0], |r| r.get::<_, String>(0)) else {
        return out;
    };
    for raw in rows.flatten() {
        let Ok(entry) = serde_json::from_str::<ConversationEntry>(&raw) else {
            continue;
        };
        if let ConversationContent::SkillsUnavailable {
            pane_id, skills, ..
        } = entry.content
        {
            if let Some(target_pane) = active_pane_id
                && pane_id.0 != target_pane
            {
                continue;
            }
            for item in skills {
                out.entry(item.skill).or_insert(item.reason);
            }
            break;
        }
    }
    out
}

pub(super) async fn run(
    state: &Shared,
    input: EffectiveSkillsParams,
) -> std::result::Result<Value, Fault> {
    struct Prepared {
        machine_id: MachineId,
        core: Option<String>,
        offline: bool,
        project_id: Option<ProjectId>,
        team_id: Option<TeamId>,
        role_id: Option<RoleId>,
        frozen: bool,
        repo: String,
        skills_dir: PathBuf,
        pack_candidates: Vec<PackCandidate>,
        unavailable: Vec<UnavailableSkill>,
        fallback_now: String,
    }

    let prepared = {
        let s = state.borrow();
        let target = resolve_machine(&s, &input.machine_id)?;
        let mut project_id = input.project_id.clone();
        let mut team_id = input.team_id.clone();
        let role_id = input.role_id.clone();
        let mut frozen = false;
        let mut frozen_role_skills: Option<RoleSkills> = None;
        let mut active_pane: Option<ActivePaneInfo> = None;
        let mut session_unavailable: BTreeMap<String, SkillUnavailableReason> = BTreeMap::new();
        let mut skills_dir = if role_id.as_ref().is_some_and(|r| r.0 == "role:manager") {
            PathBuf::from("<manager-dir>/troupe/.agents/skills")
        } else {
            PathBuf::from("<pane-dir>/troupe/.agents/skills")
        };

        if let Some(session_id) = &input.session_id {
            let session: Session = store::get(&s.store.db, "session", &session_id.0)?;
            if project_id.is_none()
                && let Ok(manager) = s.accepted.manager(&session.manager_id.0)
            {
                project_id = Some(manager.project_id);
            }
            if team_id.is_none() {
                team_id = Some(session.team_id.clone());
            }
            if let Some(worktree_id) = &session.worktree_id
                && let Some(rid) = &role_id
                && rid.0 != "role:manager"
            {
                let raw: Option<String> = s
                    .store
                    .db
                    .query_row(
                        "SELECT skills FROM worktree_skills WHERE worktree=? AND role=?",
                        [&worktree_id.0, &rid.0],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(raw) = raw {
                    let parsed: RoleSkills =
                        serde_json::from_str(&raw).map_err(anyhow::Error::from)?;
                    frozen = true;
                    frozen_role_skills = Some(parsed);
                }
                if let Some(info) = active_pane_info(
                    &s.store.db,
                    worktree_id,
                    rid,
                    &target.canonical_id,
                    target.core.as_deref(),
                ) {
                    skills_dir = info.skills_dir.clone();
                    active_pane = Some(info);
                }
                session_unavailable = session_unavailable_skills(
                    &s.store.db,
                    session_id,
                    rid,
                    active_pane.as_ref().map(|p| p.pane_id.as_str()),
                );
            }
        }

        let mut repo = String::new();
        if let Some(pid) = &project_id {
            let project = match s.accepted.project(&pid.0) {
                Ok(project) => Some(project),
                Err(fault) if input.project_id.is_some() => return Err(fault),
                Err(_) => None,
            };
            if let (Some(project), Some(core)) = (project, target.core.as_deref())
                && let Some(found_repo) = sessions::project_repository_on(&s, &project, core)?
            {
                repo = found_repo;
            }
        }

        if let Some(tid) = &team_id
            && input.team_id.is_some()
            && !frozen
        {
            let _ = s.accepted.team(&tid.0)?;
        }

        let machine_desired = match &target.machine {
            Some(machine) => s
                .accepted
                .machine_skills(machine.config.profile_id.as_ref().map(|p| p.0.as_str())),
            None => s.accepted.all_skills(),
        };
        let machine_desired_by_name: BTreeMap<&str, &Desired> = machine_desired
            .iter()
            .map(|d| (d.name.as_str(), d))
            .collect();
        let installed = installs(&s.store.db, &target.canonical_id.0)?;
        let overrides = conflict_overrides(&s.store.db, &target.canonical_id.0)?;
        let idx = cli_index(&input.cli);

        let (pack_candidates, unavailable) = if let Some(role_skills) = frozen_role_skills {
            let launched_on_machine = active_pane.as_ref().is_some_and(|p| p.launched_on_machine);
            let candidates = match role_skills.chosen {
                Some(chosen) => chosen
                    .iter()
                    .map(|desired| {
                        let install_state =
                            if let Some(reason) = session_unavailable.get(&desired.name) {
                                PackInstallState::Missing {
                                    note: unavailable_reason_note(reason).into(),
                                }
                            } else if launched_on_machine {
                                let keep_local = overrides
                                    .get(&desired.name)
                                    .is_some_and(|mode| mode == "keep_local");
                                let state_code = installed
                                    .get(&desired.name)
                                    .map(|(_, states)| states[idx])
                                    .unwrap_or(0);
                                PackInstallState::Synced {
                                    recorded_conflict: state_code == 1 && !keep_local,
                                    synced_global: state_code == 2,
                                    using_local: state_code == 1 && keep_local,
                                }
                            } else {
                                install_state_for(&installed, &overrides, desired, idx)
                            };
                        build_pack_candidate(&s, desired, install_state)
                    })
                    .collect(),
                None => machine_desired
                    .iter()
                    .map(|desired| {
                        let install_state =
                            if let Some(reason) = session_unavailable.get(&desired.name) {
                                PackInstallState::Missing {
                                    note: unavailable_reason_note(reason).into(),
                                }
                            } else {
                                install_state_for(&installed, &overrides, desired, idx)
                            };
                        build_pack_candidate(&s, desired, install_state)
                    })
                    .collect(),
            };
            (candidates, role_skills.unavailable)
        } else if let (Some(tid), Some(rid)) = (&team_id, &role_id)
            && rid.0 != "role:manager"
            && let Ok(team) = s.accepted.team(&tid.0)
            && let Some(member) = team.config.roles.iter().find(|m| &m.role_id == rid)
            && !member.skills.is_empty()
        {
            let (chosen, unavailable) = s.accepted.role_skills(&member.skills);
            let candidates = chosen
                .unwrap_or_default()
                .iter()
                .map(|desired| {
                    let install_state = if !machine_desired_by_name
                        .contains_key(desired.name.as_str())
                    {
                        PackInstallState::Missing {
                            note: "Selected by Role, but not included in this Machine's Profile."
                                .into(),
                        }
                    } else {
                        install_state_for(&installed, &overrides, desired, idx)
                    };
                    build_pack_candidate(&s, desired, install_state)
                })
                .collect();
            (candidates, unavailable)
        } else {
            let candidates = machine_desired
                .iter()
                .map(|desired| {
                    build_pack_candidate(
                        &s,
                        desired,
                        install_state_for(&installed, &overrides, desired, idx),
                    )
                })
                .collect();
            (candidates, Vec::new())
        };

        let fallback_now = now_rfc3339(&s.store.db)?;
        Prepared {
            machine_id: target.canonical_id,
            core: target.core,
            offline: target.offline,
            project_id,
            team_id,
            role_id,
            frozen,
            repo,
            skills_dir,
            pack_candidates,
            unavailable,
            fallback_now,
        }
    };

    let refresh = input.refresh.unwrap_or(false);
    if refresh && let Some(core) = prepared.core.as_deref() {
        let key = (
            core.to_owned(),
            prepared.repo.clone(),
            sessions::cli_name(&input.cli),
        );
        state.borrow_mut().effective_skill_cache.remove(&key);
    }

    let (cached_at, discovered, scan_warning) = if prepared.offline {
        (
            prepared.fallback_now,
            Vec::new(),
            Some("Machine is offline; user global and Project Skills could not be scanned.".into()),
        )
    } else if let Some(core) = prepared.core.as_deref() {
        match scan_remote_skills(state, core, &prepared.repo, &input.cli, refresh).await {
            Ok((at, found)) => (at, found, None),
            Err(error) => (
                prepared.fallback_now,
                Vec::new(),
                Some(format!("Could not scan Machine Skills: {error:#}")),
            ),
        }
    } else {
        (
            prepared.fallback_now,
            Vec::new(),
            Some(
                "Machine has no hc identity; user global and Project Skills could not be scanned."
                    .into(),
            ),
        )
    };

    let (items, codex_index) = compose_effective(
        &ComposeContext {
            cli: &input.cli,
            frozen: prepared.frozen,
            scan_live: scan_warning.is_none(),
            skills_dir: &prepared.skills_dir,
        },
        prepared.pack_candidates,
        prepared.unavailable,
        discovered,
        guide::snapshot_guides(),
    );

    Ok(json!(EffectiveSkillsResult {
        machine_id: prepared.machine_id,
        cli: input.cli,
        project_id: prepared.project_id,
        team_id: prepared.team_id,
        role_id: prepared.role_id,
        frozen: prepared.frozen,
        cached_at,
        scan_warning,
        items,
        codex_index,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pack(
        name: &str,
        manual_only: bool,
        install_state: PackInstallState,
    ) -> PackCandidate {
        PackCandidate {
            name: name.into(),
            description: format!("Pack description for {name}"),
            pack_id: SkillPackId("skill-pack:common".into()),
            pack_label: "Common (a1b2c3d)".into(),
            manual_only,
            script_paths: vec![],
            executable_paths: vec![],
            external_refs: vec![],
            install_state,
        }
    }

    fn sample_user(name: &str, path: &str) -> DiscoveredEffectiveSkill {
        DiscoveredEffectiveSkill {
            name: name.into(),
            description: format!("User description for {name}"),
            source: SkillSuggestionSource::User,
            path: path.into(),
            manual_only: false,
        }
    }

    fn sample_project(name: &str, path: &str) -> DiscoveredEffectiveSkill {
        DiscoveredEffectiveSkill {
            name: name.into(),
            description: format!("Project description for {name}"),
            source: SkillSuggestionSource::Project,
            path: path.into(),
            manual_only: false,
        }
    }

    #[test]
    fn cli_collision_matrix_handles_claude_agy_and_codex() {
        let dir = Path::new("<pane-dir>/troupe/.agents/skills");
        let guides = guide::snapshot_guides();

        let (claude_items, claude_codex) = compose_effective(
            &ComposeContext {
                cli: &Cli::Claude,
                frozen: false,
                scan_live: true,
                skills_dir: dir,
            },
            vec![sample_pack(
                "review",
                false,
                PackInstallState::Synced {
                    recorded_conflict: false,
                    synced_global: false,
                    using_local: false,
                },
            )],
            vec![],
            vec![
                sample_user("review", "~/.claude/skills/review/SKILL.md"),
                sample_project("repo-lint", ".claude/skills/repo-lint/SKILL.md"),
            ],
            guides.clone(),
        );
        assert!(claude_codex.is_none());
        let pack_review = claude_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::Pack && i.name == "review")
            .unwrap();
        assert_eq!(
            pack_review.resolution,
            EffectiveSkillResolution::RenamedToTroupePrefix
        );
        assert_eq!(
            pack_review.conflicts_with.as_deref(),
            Some("~/.claude/skills/review/SKILL.md")
        );
        assert_eq!(
            pack_review.delivery_mode,
            EffectiveSkillDeliveryMode::AddDirCopy
        );
        let user_review = claude_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::User && i.name == "review")
            .unwrap();
        assert_eq!(
            user_review.resolution,
            EffectiveSkillResolution::ActiveUserWins
        );
        assert!(
            claude_items
                .iter()
                .any(|i| i.source == EffectiveSkillSource::Project && i.name == "repo-lint")
        );
        assert!(
            claude_items
                .iter()
                .any(|i| i.source == EffectiveSkillSource::BuiltInGuide
                    && i.delivery_mode == EffectiveSkillDeliveryMode::OnDemandCli)
        );

        let (agy_items, agy_codex) = compose_effective(
            &ComposeContext {
                cli: &Cli::Agy,
                frozen: false,
                scan_live: true,
                skills_dir: dir,
            },
            vec![sample_pack(
                "review",
                false,
                PackInstallState::Synced {
                    recorded_conflict: false,
                    synced_global: false,
                    using_local: false,
                },
            )],
            vec![],
            vec![
                sample_user("review", "~/.gemini/config/skills/review/SKILL.md"),
                sample_user("personal", "~/.gemini/config/skills/personal/SKILL.md"),
            ],
            guides.clone(),
        );
        assert!(agy_codex.is_none());
        let agy_pack = agy_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::Pack && i.name == "review")
            .unwrap();
        assert_eq!(agy_pack.resolution, EffectiveSkillResolution::OverridesUser);
        assert_eq!(
            agy_pack.conflicts_with.as_deref(),
            Some("~/.gemini/config/skills/review/SKILL.md")
        );
        assert!(
            !agy_items
                .iter()
                .any(|i| i.source == EffectiveSkillSource::User && i.name == "review"),
            "Agy pack override should shadow colliding user global skill"
        );
        assert!(
            agy_items
                .iter()
                .any(|i| i.source == EffectiveSkillSource::User && i.name == "personal")
        );

        let (codex_items, codex_index) = compose_effective(
            &ComposeContext {
                cli: &Cli::Codex,
                frozen: false,
                scan_live: true,
                skills_dir: dir,
            },
            vec![
                sample_pack(
                    "review",
                    false,
                    PackInstallState::Synced {
                        recorded_conflict: false,
                        synced_global: false,
                        using_local: false,
                    },
                ),
                sample_pack(
                    "deploy",
                    true,
                    PackInstallState::Synced {
                        recorded_conflict: false,
                        synced_global: false,
                        using_local: false,
                    },
                ),
                sample_pack(
                    "absent",
                    false,
                    PackInstallState::Missing {
                        note: "Not synced".into(),
                    },
                ),
            ],
            vec![],
            vec![sample_user("review", "~/.agents/skills/review/SKILL.md")],
            guides,
        );
        let codex_pack = codex_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::Pack && i.name == "review")
            .unwrap();
        assert_eq!(
            codex_pack.resolution,
            EffectiveSkillResolution::CoexistsWithUser
        );
        assert_eq!(
            codex_pack.delivery_mode,
            EffectiveSkillDeliveryMode::PromptIndex
        );
        let codex_user = codex_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::User && i.name == "review")
            .unwrap();
        assert_eq!(
            codex_user.resolution,
            EffectiveSkillResolution::CoexistsWithUser
        );
        let index = codex_index.expect("codex index preview");
        assert_eq!(index.budget_chars, 12_000);
        assert_eq!(index.auto_count, 1);
        assert_eq!(index.manual_count, 1);
        assert_eq!(index.truncated_count, 0);
        assert_eq!(
            index.used_chars as usize,
            index.preview_text.chars().count()
        );
        assert!(
            index
                .preview_text
                .contains("- review: Pack description for review ->")
        );
        assert!(index.preview_text.contains("- deploy ->"));
        assert!(!index.preview_text.contains("absent"));
    }

    #[test]
    fn missing_and_outdated_pack_states_and_unavailable_reasons_surface() {
        let dir = Path::new("<pane-dir>/troupe/.agents/skills");
        let (items, codex_index) = compose_effective(
            &ComposeContext {
                cli: &Cli::Codex,
                frozen: true,
                scan_live: true,
                skills_dir: dir,
            },
            vec![
                sample_pack(
                    "old-skill",
                    false,
                    PackInstallState::Outdated {
                        note: "Machine copy is behind.".into(),
                        recorded_conflict: false,
                        using_local: false,
                    },
                ),
                sample_pack(
                    "unsynced",
                    false,
                    PackInstallState::Missing {
                        note: "Not synced yet.".into(),
                    },
                ),
            ],
            vec![UnavailableSkill {
                pack_id: SkillPackId("skill-pack:gone".into()),
                skill: "removed-skill".into(),
                reason: SkillUnavailableReason::PackDeleted,
            }],
            vec![],
            vec![],
        );
        let outdated = items.iter().find(|i| i.name == "old-skill").unwrap();
        assert_eq!(outdated.resolution, EffectiveSkillResolution::Outdated);
        let missing = items.iter().find(|i| i.name == "unsynced").unwrap();
        assert_eq!(missing.resolution, EffectiveSkillResolution::Missing);
        let unavailable = items.iter().find(|i| i.name == "removed-skill").unwrap();
        assert_eq!(unavailable.resolution, EffectiveSkillResolution::Missing);
        assert!(
            unavailable
                .note
                .as_deref()
                .unwrap_or_default()
                .contains("deleted")
        );
        let idx = codex_index.unwrap();
        assert_eq!(idx.auto_count, 1);
        assert!(idx.preview_text.contains("old-skill"));
        assert!(!idx.preview_text.contains("unsynced"));
    }

    #[test]
    fn live_scan_clears_stale_recorded_conflict_while_offline_falls_back() {
        let dir = Path::new("<pane-dir>/troupe/.agents/skills");
        let (live_items, _) = compose_effective(
            &ComposeContext {
                cli: &Cli::Claude,
                frozen: false,
                scan_live: true,
                skills_dir: dir,
            },
            vec![sample_pack(
                "review",
                false,
                PackInstallState::Synced {
                    recorded_conflict: true,
                    synced_global: false,
                    using_local: false,
                },
            )],
            vec![],
            vec![],
            vec![],
        );
        let live_pack = live_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::Pack && i.name == "review")
            .unwrap();
        assert_eq!(live_pack.resolution, EffectiveSkillResolution::Active);
        assert!(live_pack.conflicts_with.is_none());

        let (offline_items, _) = compose_effective(
            &ComposeContext {
                cli: &Cli::Claude,
                frozen: false,
                scan_live: false,
                skills_dir: dir,
            },
            vec![sample_pack(
                "review",
                false,
                PackInstallState::Synced {
                    recorded_conflict: true,
                    synced_global: false,
                    using_local: false,
                },
            )],
            vec![],
            vec![],
            vec![],
        );
        let offline_pack = offline_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::Pack && i.name == "review")
            .unwrap();
        assert_eq!(
            offline_pack.resolution,
            EffectiveSkillResolution::RenamedToTroupePrefix
        );
        assert_eq!(
            offline_pack.conflicts_with.as_deref(),
            Some("~/.claude/skills/review/SKILL.md")
        );
    }

    #[test]
    fn outdated_pack_participates_in_user_collision_resolution_across_all_clis() {
        let dir = Path::new("<pane-dir>/troupe/.agents/skills");
        let outdated_pack = || {
            vec![sample_pack(
                "review",
                false,
                PackInstallState::Outdated {
                    note: "Machine copy is behind.".into(),
                    recorded_conflict: false,
                    using_local: false,
                },
            )]
        };

        let (claude_items, _) = compose_effective(
            &ComposeContext {
                cli: &Cli::Claude,
                frozen: false,
                scan_live: true,
                skills_dir: dir,
            },
            outdated_pack(),
            vec![],
            vec![sample_user("review", "~/.claude/skills/review/SKILL.md")],
            vec![],
        );
        let claude_pack = claude_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::Pack && i.name == "review")
            .unwrap();
        assert_eq!(claude_pack.resolution, EffectiveSkillResolution::Outdated);
        assert_eq!(
            claude_pack.conflicts_with.as_deref(),
            Some("~/.claude/skills/review/SKILL.md")
        );
        assert!(
            claude_pack
                .note
                .as_deref()
                .unwrap_or_default()
                .contains("/troupe:review")
        );
        let claude_user = claude_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::User && i.name == "review")
            .unwrap();
        assert_eq!(
            claude_user.resolution,
            EffectiveSkillResolution::ActiveUserWins
        );

        let (agy_items, _) = compose_effective(
            &ComposeContext {
                cli: &Cli::Agy,
                frozen: false,
                scan_live: true,
                skills_dir: dir,
            },
            outdated_pack(),
            vec![],
            vec![sample_user(
                "review",
                "~/.gemini/config/skills/review/SKILL.md",
            )],
            vec![],
        );
        let agy_pack = agy_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::Pack && i.name == "review")
            .unwrap();
        assert_eq!(agy_pack.resolution, EffectiveSkillResolution::Outdated);
        assert_eq!(
            agy_pack.conflicts_with.as_deref(),
            Some("~/.gemini/config/skills/review/SKILL.md")
        );
        assert!(
            !agy_items
                .iter()
                .any(|i| i.source == EffectiveSkillSource::User && i.name == "review"),
            "Outdated mounted Agy copy still overrides colliding user global skill"
        );

        let (codex_items, _) = compose_effective(
            &ComposeContext {
                cli: &Cli::Codex,
                frozen: false,
                scan_live: true,
                skills_dir: dir,
            },
            outdated_pack(),
            vec![],
            vec![sample_user("review", "~/.agents/skills/review/SKILL.md")],
            vec![],
        );
        let codex_pack = codex_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::Pack && i.name == "review")
            .unwrap();
        assert_eq!(codex_pack.resolution, EffectiveSkillResolution::Outdated);
        assert_eq!(
            codex_pack.conflicts_with.as_deref(),
            Some("~/.agents/skills/review/SKILL.md")
        );
        let codex_user = codex_items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::User && i.name == "review")
            .unwrap();
        assert_eq!(
            codex_user.resolution,
            EffectiveSkillResolution::CoexistsWithUser
        );
    }

    #[test]
    fn synced_global_and_using_local_report_no_conflict_warnings() {
        let dir = Path::new("<pane-dir>/troupe/.agents/skills");
        let (items, _) = compose_effective(
            &ComposeContext {
                cli: &Cli::Claude,
                frozen: false,
                scan_live: true,
                skills_dir: dir,
            },
            vec![
                sample_pack(
                    "global-skill",
                    false,
                    PackInstallState::Synced {
                        recorded_conflict: false,
                        synced_global: true,
                        using_local: false,
                    },
                ),
                sample_pack(
                    "local-skill",
                    false,
                    PackInstallState::Synced {
                        recorded_conflict: false,
                        synced_global: false,
                        using_local: true,
                    },
                ),
            ],
            vec![],
            vec![
                sample_user("global-skill", "~/.claude/skills/global-skill/SKILL.md"),
                sample_user("local-skill", "~/.claude/skills/local-skill/SKILL.md"),
            ],
            vec![],
        );
        let global = items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::Pack && i.name == "global-skill")
            .unwrap();
        assert_eq!(global.resolution, EffectiveSkillResolution::Active);
        assert!(global.conflicts_with.is_none());
        assert!(
            global
                .note
                .as_deref()
                .unwrap_or_default()
                .contains("Synced globally")
        );
        assert!(
            !items
                .iter()
                .any(|i| i.source == EffectiveSkillSource::User && i.name == "global-skill"),
            "SyncedGlobal must suppress fallback user-dir duplicate even when legacy discovery reports it"
        );

        let local_pack = items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::Pack && i.name == "local-skill")
            .unwrap();
        assert_eq!(
            local_pack.resolution,
            EffectiveSkillResolution::ActiveUserWins
        );
        assert!(local_pack.conflicts_with.is_none());
        let local_user = items
            .iter()
            .find(|i| i.source == EffectiveSkillSource::User && i.name == "local-skill")
            .unwrap();
        assert_eq!(
            local_user.resolution,
            EffectiveSkillResolution::ActiveUserWins
        );
        assert!(local_user.conflicts_with.is_none());
    }
}
