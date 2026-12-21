use super::*;
use troupe_contract::{config::CliProfileConfig, conversation::ConversationContent};

pub(super) struct Selection<T> {
    pub selected: Option<T>,
    pub skipped: Vec<String>,
}

pub(super) struct LiveProfile {
    pub index: usize,
    pub profile: CliProfile,
    pub core: String,
    pub on: Option<String>,
}

impl<T> Selection<T> {
    pub(super) fn notify(
        &self,
        tx: &rusqlite::Transaction,
        session: &SessionId,
        pane: Option<&PaneId>,
    ) -> Result<()> {
        if self.skipped.is_empty() {
            return Ok(());
        }
        let owner = match pane {
            Some(id) => store::get::<Pane>(tx, "pane", &id.0)?.name,
            None => "Manager".into(),
        };
        let entry = conversation::entry(
            tx,
            session,
            &owner,
            ConversationContent::HcNotice {
                text: format!("{owner} skipped CLI profiles: {}", self.skipped.join("; ")),
            },
        )?;
        conversation::append(tx, &entry)
    }
}

fn registered<'a>(machines: &'a [Machine], target: &MachineId) -> Option<&'a Machine> {
    machines.iter().find(|m| m.id == *target).or_else(|| {
        let core = target.0.strip_prefix("machine:")?;
        machines
            .iter()
            .find(|m| m.hc_machine_id.as_deref() == Some(core))
    })
}

fn unavailable(
    state: &State,
    machine: Option<&Machine>,
    id: &MachineId,
    profile: &CliProfileConfig,
) -> Option<&'static str> {
    if let Some(machine) = machine {
        if !matches!(machine.connection, Connection::Online) || machine.hc_machine_id.is_none() {
            return Some("Machine is offline");
        }
        if let Some(health) = machine.cli_health.iter().find(|h| h.cli == profile.cli) {
            match health.version_status {
                VersionStatus::Missing => return Some("CLI is not installed"),
                VersionStatus::BelowBaseline => {
                    return Some("CLI version is below the required baseline");
                }
                _ => {}
            }
        }
    } else if profile.machine_id.is_some() && state.control_machine.as_ref() != Some(id) {
        return Some("Machine was removed");
    }
    if launch::unavailable_until(state, id, &profile.cli).is_some() {
        return Some("CLI is temporarily unavailable");
    }
    quota::exhausted(&state.store.db, id, profile).then_some("CLI quota is exhausted")
}

pub(super) fn select<'a>(
    state: &State,
    fallback_machine: &MachineId,
    profiles: &'a [CliProfile],
    order: &[CliProfileId],
    start: usize,
) -> Result<Selection<(usize, &'a CliProfile)>> {
    let machines = state.store.machines()?;
    let mut selection = Selection {
        selected: None,
        skipped: Vec::new(),
    };
    for (index, id) in order.iter().enumerate().skip(start) {
        let Some(profile) = profiles.iter().find(|profile| profile.id == *id) else {
            selection
                .skipped
                .push(format!("{} (CLI Profile was removed)", id.0));
            continue;
        };
        let target = resolve_profile_machine(&profile.config, fallback_machine);
        let machine = registered(&machines, target);
        if let Some(reason) = unavailable(state, machine, target, &profile.config) {
            let name = machine.map_or(&target.0, |m| &m.config.name);
            selection
                .skipped
                .push(format!("{} on {name} ({reason})", profile.config.name));
            continue;
        }
        selection.selected = Some((index, profile));
        break;
    }
    Ok(selection)
}

pub(super) async fn select_live(
    state: &Shared,
    peer: &mut Peer,
    fallback: &MachineId,
    profiles: &[CliProfile],
    order: &[CliProfileId],
    mut start: usize,
) -> Result<Selection<LiveProfile>> {
    let mut skipped = Vec::new();
    loop {
        let selection = select(&state.borrow(), fallback, profiles, order, start)?;
        skipped.extend(selection.skipped);
        let Some((index, profile)) = selection.selected else {
            return Ok(Selection {
                selected: None,
                skipped,
            });
        };
        let machine = resolve_profile_machine(&profile.config, fallback);
        let core = identity(&state.borrow(), machine)?;
        if let MachineRoute::Address(on) = available_route(state, peer, &core).await? {
            return Ok(Selection {
                selected: Some(LiveProfile {
                    index,
                    profile: CliProfile {
                        id: profile.id.clone(),
                        config: profile.config.clone(),
                    },
                    core,
                    on,
                }),
                skipped,
            });
        }
        let name = state
            .borrow()
            .store
            .hc_machine(&machine.0)?
            .map_or_else(|| machine.0.clone(), |m| m.config.name);
        skipped.push(format!(
            "{} on {name} (Machine is offline)",
            profile.config.name
        ));
        start = index + 1;
    }
}

pub(super) fn login_required(state: &State, machine_id: &MachineId, cli: &Cli) -> bool {
    state.store.machines().is_ok_and(|machines| {
        registered(&machines, machine_id)
            .and_then(|m| m.cli_health.iter().find(|h| h.cli == *cli))
            .is_some_and(|health| matches!(health.login, LoginStatus::LoggedOut))
    })
}

pub(super) const SIGN_IN_REQUIRED: &str = "Sign in to the CLI to continue";

pub(super) fn auth_state(mut actions: Vec<RecoveryAction>, has_next: bool) -> PaneState {
    if has_next {
        actions.push(RecoveryAction::NextLevel);
    }
    PaneState::Known {
        activity: Activity::Blocked {
            reason: BlockedReason::Auth,
            message: SIGN_IN_REQUIRED.into(),
            actions,
            quota_exhausted: None,
        },
    }
}

fn has_role_binding(team: &FrozenTeam, pane: &Pane) -> bool {
    hot_switch::role_order(team, pane).is_some_and(|order| {
        team.cli_profiles
            .iter()
            .any(|p| order.contains(&p.id) && p.config.machine_id.is_some())
    })
}

pub(super) fn apply_explicit_move(team: &mut FrozenTeam, pane: &Pane, moved_profile: Option<&str>) {
    if let Some(id) = moved_profile
        && has_role_binding(team, pane)
        && let Some(profile) = team.cli_profiles.iter_mut().find(|p| p.id.0 == id)
    {
        profile.config.machine_id = Some(pane.machine_id.clone());
    }
}

pub(super) fn pane_fallback(
    state: &State,
    wt: &Worktree,
    pane: &Pane,
    team: &FrozenTeam,
) -> Result<MachineId> {
    if !has_role_binding(team, pane) {
        return Ok(pane.machine_id.clone());
    }
    let (_, project) =
        session_location(state, &wt.session_id)?.context("Session has no project location")?;
    Ok(state
        .accepted
        .project(&project)
        .map_err(|f| anyhow::anyhow!(f.message))?
        .config
        .primary_machine_id)
}

pub(super) fn role_team(
    db: &rusqlite::Connection,
    wt: &Worktree,
    pane: &Pane,
) -> Result<FrozenTeam> {
    use rusqlite::OptionalExtension;
    let mut team = panes::working_team(wt)?;
    let manual: Option<String> = db
        .query_row(
            "SELECT manual_profile FROM pane_launches WHERE pane=?",
            [&pane.id.0],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if let (Some(raw), Some(role)) = (manual, &pane.role) {
        let profile: CliProfile = serde_json::from_str(&raw)?;
        let member = team
            .team
            .config
            .roles
            .iter_mut()
            .find(|m| m.role_id == role.role_id)
            .context("Missing Role")?;
        if !member.cli_order.contains(&profile.id) {
            member.cli_order.push(profile.id.clone());
        }
        if !team.cli_profiles.iter().any(|p| p.id == profile.id) {
            team.cli_profiles.push(profile);
        }
    }
    Ok(team)
}
