use super::{Fault, State};
use crate::config::{Catalog, Kind};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};
use troupe_contract::{
    config::{RoleConfig, SkillSelection, TeamConfig, TeamRole},
    domain::{
        ImportLink, LinkStatus, OrgRegistry, PortableRole, PortableSkillRef, Role, SkillPack, Team,
    },
    ids::{RoleId, SkillPackId},
    params::{OrgImportResult, OrgImportTeam, OrgRoleResolution},
};

type Shared = Rc<RefCell<State>>;

type SkillBindingKey = (String, String, String);
type SkillBindingMap = BTreeMap<SkillBindingKey, Option<SkillPackId>>;

pub(super) fn import(state: &Shared, input: OrgImportTeam) -> Result<Value, Fault> {
    let mut state = state.borrow_mut();
    let (catalog, problem) = Catalog::scan(&state.config).map_err(Fault::from)?;
    if let Some(problem) = problem {
        return Err(problem);
    }
    catalog.validate()?;
    state.publish_config(catalog)?;
    let registry = state.accepted.org_registry_value(&input.registry_id.0)?;
    let mut catalog = state.accepted.clone();
    let applied = apply(&mut catalog, &registry, &input)?;
    let Applied {
        team,
        created_roles,
        updated_roles,
        reused_role_ids,
        missing_skills,
    } = applied;
    let mut changed_ids = created_roles
        .iter()
        .map(|role| role.id.0.clone())
        .chain(updated_roles.iter().map(|role| role.id.0.clone()))
        .collect::<Vec<_>>();
    changed_ids.push(team.id.0.clone());
    let response = OrgImportResult {
        team,
        created_roles,
        updated_roles,
        reused_role_ids,
        missing_skills,
    };
    let commit = catalog.commit_changes(&state.accepted, &changed_ids)?;
    if let Err(error) = state.publish_config(catalog) {
        if let Err(rollback) = commit.rollback() {
            return Err(Fault::from(anyhow::anyhow!(
                "Cannot publish imported configuration: {}. Cannot restore written files: {rollback:#}",
                error.message
            )));
        }
        return Err(error);
    }
    Ok(json!(response))
}

struct Applied {
    team: Team,
    created_roles: Vec<Role>,
    updated_roles: Vec<Role>,
    reused_role_ids: Vec<RoleId>,
    missing_skills: Vec<PortableSkillRef>,
}

fn apply(
    catalog: &mut Catalog,
    registry_value: &Value,
    input: &OrgImportTeam,
) -> Result<Applied, Fault> {
    let registry: OrgRegistry =
        serde_json::from_value(registry_value.clone()).map_err(|error| {
            Fault::from(anyhow::anyhow!(
                "Invalid organization registry snapshot: {error}"
            ))
        })?;
    let template = registry
        .teams
        .iter()
        .find(|team| team.slug == input.team_slug)
        .cloned()
        .ok_or_else(|| Fault::missing(&input.team_slug))?;
    if let Some(name) = &input.target_team_name
        && name.trim().is_empty()
    {
        return Err(Fault::invalid("Team name cannot be empty".into()));
    }

    let definitions = template
        .role_definitions
        .iter()
        .map(|role| (role.slug.clone(), role.clone()))
        .collect::<BTreeMap<_, _>>();
    for member in &template.roles {
        if !definitions.contains_key(&member.role_slug) {
            return Err(Fault::invalid(format!(
                "Organization Team missing Role definition {}",
                member.role_slug
            )));
        }
    }
    validate_model_bindings(catalog, &template, input)?;
    let skill_packs = skill_packs(catalog)?;
    let skill_bindings = skill_bindings(input)?;
    for binding in &input.skill_bindings {
        if !template
            .roles
            .iter()
            .any(|role| role.role_slug == binding.role_slug)
            || !template.roles.iter().any(|role| {
                role.role_slug == binding.role_slug
                    && role.skills.iter().any(|skill| {
                        normalize_url(&skill.source_url) == normalize_url(&binding.source_url)
                            && skill.skill == binding.skill
                    })
            })
        {
            return Err(Fault::invalid(format!(
                "Invalid Skill binding {}",
                binding.skill
            )));
        }
    }
    let resolutions = resolutions(input, &definitions)?;
    let local_roles = roles(catalog)?;
    let local_names = local_roles
        .iter()
        .map(|role| normalize_name(&role.config.name))
        .collect::<BTreeSet<_>>();
    let conflicts = definitions
        .values()
        .filter(|role| local_names.contains(&normalize_name(&role.name)))
        .map(|role| role.name.clone())
        .collect::<Vec<_>>();
    if !conflicts.is_empty() {
        let unresolved = definitions
            .values()
            .filter(|role| {
                local_names.contains(&normalize_name(&role.name))
                    && !resolutions.contains_key(&role.slug)
            })
            .map(|role| role.name.clone())
            .collect::<Vec<_>>();
        if !unresolved.is_empty() {
            return Err(name_conflict(unresolved));
        }
    }

    let mut role_ids = BTreeMap::new();
    let mut created_roles = Vec::new();
    let mut updated_roles = Vec::new();
    let mut reused_role_ids = Vec::new();
    let mut allocated_names = local_names.clone();
    for role in &template.role_definitions {
        let resolution = resolutions.get(&role.slug);
        let role_id = match resolution {
            Some(OrgRoleResolution::ReuseExisting { role_id, .. }) => {
                catalog.role(&role_id.0)?;
                reused_role_ids.push(role_id.clone());
                role_ids.insert(role.slug.clone(), role_id.clone());
                role_id.clone()
            }
            Some(OrgRoleResolution::CreateCopy { new_name, .. }) => {
                let name = new_name.trim();
                if name.is_empty() {
                    return Err(Fault::invalid("Copied Role name cannot be empty".into()));
                }
                let normalized = normalize_name(name);
                if !allocated_names.insert(normalized) {
                    return Err(name_conflict(vec![name.to_owned()]));
                }
                let value = catalog.run_without_write(
                    Kind::Role,
                    "create",
                    &json!(RoleConfig {
                        name: name.to_owned(),
                        instructions: role.instructions.clone(),
                        writes_code: role.writes_code,
                    }),
                )?;
                let created: Role = serde_json::from_value(value)
                    .map_err(|error| Fault::from(anyhow::anyhow!("Invalid new Role: {error}")))?;
                let id = created.id.clone();
                created_roles.push(created);
                role_ids.insert(role.slug.clone(), id.clone());
                id
            }
            Some(OrgRoleResolution::OverwriteExisting { role_id, .. }) => {
                let existing = catalog.role(&role_id.0)?;
                if let Some(message) = &catalog.links_problem {
                    return Err(Fault::invalid(message.clone()));
                }
                if existing
                    .source_link
                    .as_ref()
                    .is_some_and(import_link_problem)
                {
                    return Err(Fault::invalid(
                        "Cannot overwrite Role with invalid import link state".into(),
                    ));
                }
                let value = catalog.run_without_write(
                    Kind::Role,
                    "update",
                    &json!({
                        "id": role_id,
                        "config": {
                            "name": existing.config.name,
                            "instructions": role.instructions,
                            "writesCode": role.writes_code
                        }
                    }),
                )?;
                let updated: Role = serde_json::from_value(value).map_err(|error| {
                    Fault::from(anyhow::anyhow!("Invalid updated Role: {error}"))
                })?;
                let id = updated.id.clone();
                updated_roles.push(updated);
                role_ids.insert(role.slug.clone(), id.clone());
                id
            }
            None => {
                if !allocated_names.insert(normalize_name(&role.name)) {
                    return Err(name_conflict(vec![role.name.clone()]));
                }
                let value = catalog.run_without_write(
                    Kind::Role,
                    "create",
                    &json!(RoleConfig {
                        name: role.name.clone(),
                        instructions: role.instructions.clone(),
                        writes_code: role.writes_code,
                    }),
                )?;
                let created: Role = serde_json::from_value(value)
                    .map_err(|error| Fault::from(anyhow::anyhow!("Invalid new Role: {error}")))?;
                let id = created.id.clone();
                created_roles.push(created);
                role_ids.insert(role.slug.clone(), id.clone());
                id
            }
        };
        role_ids.insert(role.slug.clone(), role_id);
    }

    let project_rules = input
        .project_id
        .as_ref()
        .map(|id| catalog.project(&id.0).map(|project| project.config.rules))
        .transpose()?;
    let mut members = Vec::new();
    let mut missing_skills = Vec::new();
    for member in &template.roles {
        let role_id = role_ids
            .get(&member.role_slug)
            .cloned()
            .ok_or_else(|| Fault::invalid(format!("Role not bound: {}", member.role_slug)))?;
        let cli_order = input
            .model_bindings
            .iter()
            .find(|binding| binding.role_slug == member.role_slug)
            .map(|binding| binding.cli_order.clone())
            .ok_or_else(|| {
                Fault::invalid(format!("Missing model order for Role {}", member.role_slug))
            })?;
        let mut selections = Vec::new();
        for skill in &member.skills {
            match bind_skill(skill, &member.role_slug, &skill_bindings, &skill_packs)? {
                Some(pack_id) => selections.push(SkillSelection {
                    pack_id,
                    skill: skill.skill.clone(),
                }),
                None => missing_skills.push(skill.clone()),
            }
        }
        let role = catalog.role(&role_id.0)?;
        let project_rules = project_rules.as_deref().unwrap_or("");
        crate::config::rules::compose(&[
            &role.config.instructions,
            &member.overrides,
            project_rules,
        ])?;
        members.push(TeamRole {
            role_id,
            count: member.count,
            cli_order,
            overrides: member.overrides.clone(),
            skills: selections,
        });
    }
    let config = TeamConfig {
        name: input
            .target_team_name
            .as_deref()
            .unwrap_or(&template.name)
            .trim()
            .to_owned(),
        roles: members,
    };
    let team: Team = serde_json::from_value(catalog.run_without_write(
        Kind::Team,
        "create",
        &json!({"projectId": input.project_id, "config": config}),
    )?)
    .map_err(|error| Fault::from(anyhow::anyhow!("Invalid imported Team: {error}")))?;
    Ok(Applied {
        team,
        created_roles,
        updated_roles,
        reused_role_ids,
        missing_skills,
    })
}

fn validate_model_bindings(
    catalog: &Catalog,
    template: &troupe_contract::domain::PortableTeamTemplate,
    input: &OrgImportTeam,
) -> Result<(), Fault> {
    let expected = template
        .roles
        .iter()
        .map(|role| role.role_slug.as_str())
        .collect::<BTreeSet<_>>();
    let mut seen = BTreeSet::new();
    for binding in &input.model_bindings {
        if !expected.contains(binding.role_slug.as_str())
            || !seen.insert(binding.role_slug.as_str())
        {
            return Err(Fault::invalid(format!(
                "Invalid Role in model order: {}",
                binding.role_slug
            )));
        }
        if !(1..=5).contains(&binding.cli_order.len()) {
            return Err(Fault::invalid("CLI order requires 1 to 5 entries".into()));
        }
        for profile in &binding.cli_order {
            catalog.profile(&profile.0)?;
        }
    }
    if seen != expected {
        return Err(Fault::invalid(
            "All Team members require a model order".into(),
        ));
    }
    Ok(())
}

fn roles(catalog: &mut Catalog) -> Result<Vec<Role>, Fault> {
    serde_json::from_value(catalog.run_without_write(Kind::Role, "list", &json!({}))?)
        .map_err(|error| Fault::from(anyhow::anyhow!("Invalid local Role list: {error}")))
}

fn skill_packs(catalog: &mut Catalog) -> Result<Vec<SkillPack>, Fault> {
    serde_json::from_value(catalog.run_without_write(Kind::SkillPack, "list", &json!({}))?)
        .map_err(|error| Fault::from(anyhow::anyhow!("Invalid local Skill Pack list: {error}")))
}

fn resolutions<'a>(
    input: &'a OrgImportTeam,
    definitions: &BTreeMap<String, PortableRole>,
) -> Result<BTreeMap<String, &'a OrgRoleResolution>, Fault> {
    let mut result = BTreeMap::new();
    for resolution in &input.role_resolutions {
        let slug = match resolution {
            OrgRoleResolution::ReuseExisting { role_slug, .. }
            | OrgRoleResolution::CreateCopy { role_slug, .. }
            | OrgRoleResolution::OverwriteExisting { role_slug, .. } => role_slug,
        };
        if !definitions.contains_key(slug) || result.insert(slug.clone(), resolution).is_some() {
            return Err(Fault::invalid(format!("Invalid Role decision {slug}")));
        }
    }
    Ok(result)
}

fn skill_bindings(input: &OrgImportTeam) -> Result<SkillBindingMap, Fault> {
    let mut bindings = BTreeMap::new();
    for binding in &input.skill_bindings {
        let key = (
            binding.role_slug.clone(),
            normalize_url(&binding.source_url),
            binding.skill.clone(),
        );
        if bindings.insert(key, binding.pack_id.clone()).is_some() {
            return Err(Fault::invalid("Duplicate Skill binding".into()));
        }
    }
    Ok(bindings)
}

fn bind_skill(
    skill: &PortableSkillRef,
    role_slug: &str,
    bindings: &SkillBindingMap,
    packs: &[SkillPack],
) -> Result<Option<SkillPackId>, Fault> {
    let key = (
        role_slug.to_owned(),
        normalize_url(&skill.source_url),
        skill.skill.clone(),
    );
    if let Some(pack_id) = bindings.get(&key) {
        if let Some(pack_id) = pack_id {
            let pack = packs
                .iter()
                .find(|pack| pack.id == *pack_id)
                .ok_or_else(|| Fault::missing(&pack_id.0))?;
            if !pack_matches(pack, skill) {
                return Err(Fault::invalid(
                    "Skill binding does not match template source".into(),
                ));
            }
            return Ok(Some(pack_id.clone()));
        }
        return Ok(None);
    }
    Ok(packs
        .iter()
        .find(|pack| pack_matches(pack, skill))
        .map(|pack| pack.id.clone()))
}

fn pack_matches(pack: &SkillPack, skill: &PortableSkillRef) -> bool {
    let troupe_contract::config::SkillSource::Git { url } = &pack.config.source else {
        return false;
    };
    normalize_url(url) == normalize_url(&skill.source_url)
        && pack
            .skills
            .iter()
            .any(|entry| entry.name == skill.skill && entry.enabled && entry.conflict.is_none())
}

fn normalize_name(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

fn normalize_url(url: &str) -> String {
    let mut value = url.trim().to_ascii_lowercase();
    while value.ends_with('/') {
        value.pop();
    }
    if value.ends_with(".git") {
        value.truncate(value.len() - 4);
    }
    value
}

fn name_conflict(names: Vec<String>) -> Fault {
    Fault {
        subject: None,
        code: 1004,
        message: "Role name already exists".into(),
        data: Some(json!({"names": names})),
    }
}

fn import_link_problem(link: &ImportLink) -> bool {
    matches!(link.status, LinkStatus::Broken | LinkStatus::Replaced)
}
