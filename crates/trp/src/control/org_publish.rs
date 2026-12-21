use super::*;
use crate::{
    config::{Catalog, Kind, rules},
    delivery_probe,
    org_provider::{OrgProvider, provider},
    org_publish_scan::{self, ScanReport},
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::process::Command;
use troupe_contract::{
    config::{OrgRegistryConfig, OrgSource, SkillSource},
    domain::{
        HostingToolStatus, ModelPreference, OrgPublishFileChange, OrgPublishFileStatus,
        OrgPublishPreview, OrgPublishResult, PortableRole, PortableSkillRef, PortableTeamRole,
        PortableTeamTemplate, PublishFinding, SkillPack,
    },
    params::{OrgPreviewPublish, OrgPublishTeam},
};

type Shared = Rc<RefCell<State>>;

pub(super) async fn preview(state: &Shared, input: OrgPreviewPublish) -> Result<Value, Fault> {
    let prepared = prepare(
        state,
        input.registry_id.0.as_str(),
        input.team_id.0.as_str(),
        input.team_slug,
        input.description,
        input.path_replacements,
        false,
    )
    .await?;
    Ok(serde_json::to_value(prepared.preview).map_err(anyhow::Error::from)?)
}

pub(super) async fn publish(state: &Shared, input: OrgPublishTeam) -> Result<Value, Fault> {
    let prepared = prepare(
        state,
        input.registry_id.0.as_str(),
        input.team_id.0.as_str(),
        Some(input.team_slug.clone()),
        input.description.clone(),
        input.path_replacements.clone(),
        true,
    )
    .await?;
    if !prepared.report.credentials.is_empty()
        || (!input.allow_remaining_paths && !prepared.report.absolute_paths.is_empty())
    {
        let mut reasons = Vec::new();
        if !prepared.report.credentials.is_empty() {
            reasons.push("Credentials or sensitive authentication data detected. Publishing cannot bypass this check.".into());
        }
        if !input.allow_remaining_paths && !prepared.report.absolute_paths.is_empty() {
            reasons.push("Unresolved absolute paths remain".into());
        }
        return Err(blocked(
            prepared.report.credentials,
            prepared.report.absolute_paths,
            reasons,
        ));
    }
    let branch = input
        .branch_name
        .clone()
        .unwrap_or_else(|| default_branch_name(&input.team_slug));
    if invalid_branch_name(&branch) {
        return Err(Fault::invalid(
            "branchName must be a valid Git branch name".into(),
        ));
    }
    let target = prepared.config.clone();
    let repo = prepared.repo.clone();
    let (default_branch, tracking_branch) = target_branches(&target, &repo).await?;
    crate::config::check(
        branch != default_branch,
        "Publish branch cannot be the organization repository default branch",
    )?;
    if tracking_branch.as_deref() == Some(branch.as_str()) {
        return Err(Fault::invalid(
            "Publish branch cannot be the organization repository tracking branch".into(),
        ));
    }
    let stage_parent = repo
        .parent()
        .context("Organization repository has no parent directory")
        .map_err(Fault::from)?;
    let stage = tempfile::tempdir_in(stage_parent).map_err(anyhow::Error::from)?;
    let checkout = stage.path().join("checkout");
    let OrgSource::Git { url, .. } = &target.source;
    clone_default(url, &default_branch, &checkout).await?;
    crate::config::check(
        !remote_branch_exists(&checkout, &branch).await?,
        "Publish branch already exists. Change branchName.",
    )?;
    write_template(&checkout, &prepared.template).map_err(Fault::from)?;
    run_git(&checkout, &["add", "--", "teams", "roles"])
        .await
        .map_err(git_fault)?;
    if run_git(&checkout, &["diff", "--cached", "--quiet"])
        .await
        .is_ok()
    {
        return Err(Fault::invalid(
            "Team template has no changes to publish".into(),
        ));
    }
    run_git(
        &checkout,
        &[
            "commit",
            "-m",
            &format!("Share team template: {}", prepared.template.slug),
        ],
    )
    .await
    .map_err(git_fault)?;
    run_git(
        &checkout,
        &["push", "origin", &format!("HEAD:refs/heads/{branch}")],
    )
    .await
    .map_err(|error| {
        Fault::invalid(format!(
            "Push rejected by organization repository. Check write access: {error}"
        ))
    })?;
    let commit = String::from_utf8(
        run_git(&checkout, &["rev-parse", "HEAD"])
            .await
            .map_err(git_fault)?,
    )
    .map_err(|error| Fault::invalid(error.to_string()))?
    .trim()
    .to_owned();
    let (pr_url, fallback_hint) = match hosting_status(&target).await {
        HostingToolStatus::Ready => {
            match create_review(&target, &default_branch, &branch, &input, &checkout).await {
                Ok(url) => (Some(url), None),
                Err(error) => (None, Some(fallback_hint(&branch, &error.to_string()))),
            }
        }
        status => (
            None,
            Some(fallback_hint(
                &branch,
                &format!(
                    "Hosting tool exited with status {}",
                    hosting_status_name(status)
                ),
            )),
        ),
    };
    Ok(serde_json::to_value(OrgPublishResult {
        branch,
        commit,
        pr_url,
        fallback_hint,
    })
    .map_err(anyhow::Error::from)?)
}

struct Prepared {
    template: PortableTeamTemplate,
    report: ScanReport,
    preview: OrgPublishPreview,
    config: OrgRegistryConfig,
    repo: PathBuf,
}

async fn prepare(
    state: &Shared,
    registry_id: &str,
    team_id: &str,
    team_slug: Option<String>,
    description: Option<String>,
    replacements: BTreeMap<String, String>,
    enforce_credentials: bool,
) -> Result<Prepared, Fault> {
    let (catalog, config, repo) = {
        let s = state.borrow();
        let (mut catalog, _) = Catalog::scan(&s.config).map_err(Fault::from)?;
        catalog.restore_checks(&s.store.db, s.skill_sync.local())?;
        (
            catalog.clone(),
            catalog.org_registry_config(registry_id)?,
            super::org_registries::repository(&s.data, registry_id)?,
        )
    };
    let team = catalog.team(team_id)?;
    let packs = skill_packs(&catalog)?;
    let mut template = portable_template(&catalog, &team.config, team_slug, description, &packs)?;
    apply_replacements(&mut template, &replacements);
    let report = org_publish_scan::scan_template(&template);
    if enforce_credentials && !report.credentials.is_empty() {
        return Err(blocked(
            report.credentials,
            report.absolute_paths,
            vec!["Credentials or sensitive authentication data detected. Publishing cannot bypass this check.".into()],
        ));
    }
    let preview_report = org_publish_scan::scan_template(&template);
    for member in &template.roles {
        let role = template
            .role_definitions
            .iter()
            .find(|role| role.slug == member.role_slug)
            .context("Portable Team missing Role definition")?;
        compose_rules(&[&role.instructions, &member.overrides])?;
    }
    let mut preview_template = template.clone();
    org_publish_scan::redact_template(&mut preview_template);
    let source_config = config.clone();
    let source = provider(&source_config.source).map_err(source_error)?;
    let commit = config
        .locked_commit
        .as_deref()
        .context("Organization repository commit not pinned")?;
    let revision = source.revision(&repo, commit).await.map_err(source_error)?;
    let files = file_changes(&template, &revision, &repo, commit).await?;
    let hosting_tool_status = hosting_status(&config).await;
    let preview = OrgPublishPreview {
        portable: preview_template,
        files,
        credential_findings: preview_report.credentials,
        absolute_path_findings: preview_report.absolute_paths,
        dropped_local_skills: dropped_skills(&team.config, &packs),
        hosting_tool_status,
        rules_valid: true,
    };
    Ok(Prepared {
        template,
        report,
        preview,
        config,
        repo,
    })
}

fn portable_template(
    catalog: &Catalog,
    config: &troupe_contract::config::TeamConfig,
    team_slug: Option<String>,
    description: Option<String>,
    packs: &[SkillPack],
) -> Result<PortableTeamTemplate, Fault> {
    let slug = team_slug.unwrap_or_else(|| slugify(&config.name));
    crate::config::check(valid_slug(&slug), "Invalid Team slug")?;
    let mut role_definitions = Vec::new();
    let mut roles = Vec::new();
    let mut used_slugs = BTreeSet::new();
    for member in &config.roles {
        let role = catalog.role(&member.role_id.0).map_err(|_| {
            Fault::invalid(format!(
                "Local Team references deleted RoleId {}. Fix the local Team configuration first.",
                member.role_id.0
            ))
        })?;
        let role_slug = unique_slug(&slugify(&role.config.name), &mut used_slugs);
        let mut preferences = Vec::new();
        for profile_id in &member.cli_order {
            let profile = catalog.profile(&profile_id.0).map_err(|_| {
                Fault::invalid(format!(
                    "Local Team references deleted CliProfileId {}. Fix the local Team configuration first.",
                    profile_id.0
                ))
            })?;
            let preference = ModelPreference {
                cli: profile.config.cli.clone(),
                model: profile.config.model.clone(),
                reasoning: profile.config.reasoning.clone(),
            };
            if !preferences.iter().any(|item: &ModelPreference| {
                item.cli == preference.cli
                    && item.model == preference.model
                    && item.reasoning == preference.reasoning
            }) {
                preferences.push(preference);
            }
        }
        let mut skills = Vec::new();
        for selection in &member.skills {
            let pack = packs
                .iter()
                .find(|pack| pack.id == selection.pack_id)
                .ok_or_else(|| {
                    Fault::invalid(format!(
                        "Local Team references deleted SkillPackId {}. Fix the local Team configuration first.",
                        selection.pack_id.0
                    ))
                })?;
            if let SkillSource::Git { url } = &pack.config.source {
                skills.push(PortableSkillRef {
                    source_url: url.clone(),
                    skill: selection.skill.clone(),
                    locked_commit: pack.config.locked_commit.clone(),
                });
            }
        }
        role_definitions.push(PortableRole {
            slug: role_slug.clone(),
            name: role.config.name.clone(),
            writes_code: role.config.writes_code,
            instructions: role.config.instructions.clone(),
        });
        roles.push(PortableTeamRole {
            role_slug,
            count: member.count,
            model_preferences: preferences,
            overrides: member.overrides.clone(),
            skills,
        });
    }
    Ok(PortableTeamTemplate {
        schema_version: 1,
        slug,
        name: config.name.clone(),
        description,
        roles,
        role_definitions,
        docs: Vec::new(),
    })
}

fn skill_packs(catalog: &Catalog) -> Result<Vec<SkillPack>, Fault> {
    let mut copy = catalog.clone();
    let values = copy.run(Kind::SkillPack, "list", &json!({}))?;
    serde_json::from_value(values).map_err(|error| Fault::invalid(error.to_string()))
}

fn apply_replacements(
    template: &mut PortableTeamTemplate,
    replacements: &BTreeMap<String, String>,
) {
    template.name = org_publish_scan::replace_paths(&template.name, replacements);
    template.description = template
        .description
        .take()
        .map(|text| org_publish_scan::replace_paths(&text, replacements));
    for role in &mut template.role_definitions {
        role.name = org_publish_scan::replace_paths(&role.name, replacements);
        role.instructions = org_publish_scan::replace_paths(&role.instructions, replacements);
    }
    for member in &mut template.roles {
        member.overrides = org_publish_scan::replace_paths(&member.overrides, replacements);
        for skill in &mut member.skills {
            skill.source_url = org_publish_scan::replace_paths(&skill.source_url, replacements);
            skill.skill = org_publish_scan::replace_paths(&skill.skill, replacements);
        }
    }
}

fn dropped_skills(
    config: &troupe_contract::config::TeamConfig,
    packs: &[SkillPack],
) -> Vec<String> {
    let mut names = Vec::new();
    for member in &config.roles {
        for selection in &member.skills {
            if let Some(pack) = packs.iter().find(|pack| pack.id == selection.pack_id)
                && matches!(&pack.config.source, SkillSource::Directory { .. })
                && !names.contains(&pack.config.name)
            {
                names.push(pack.config.name.clone());
            }
        }
    }
    names
}

async fn file_changes(
    template: &PortableTeamTemplate,
    revision: &crate::org_provider::Revision,
    repo: &Path,
    commit: &str,
) -> Result<Vec<OrgPublishFileChange>, Fault> {
    let mut changes = Vec::new();
    let existing = revision
        .teams
        .iter()
        .find(|team| team.slug == template.slug);
    let team_status = match existing {
        None => OrgPublishFileStatus::New,
        Some(team) if same_team_file(team, template) => OrgPublishFileStatus::Unchanged,
        Some(_) => OrgPublishFileStatus::Modified,
    };
    changes.push(OrgPublishFileChange {
        path: format!("teams/{}.json", template.slug),
        status: team_status,
    });
    for role in &template.role_definitions {
        let role_path = format!("roles/{}.md", role.slug);
        let status = if run_git(repo, &["cat-file", "-e", &format!("{commit}:{role_path}")])
            .await
            .is_err()
        {
            OrgPublishFileStatus::New
        } else {
            let current = run_git(repo, &["show", &format!("{commit}:{role_path}")])
                .await
                .map_err(git_fault)?;
            if current == render_role(role).map_err(Fault::from)? {
                OrgPublishFileStatus::Unchanged
            } else {
                OrgPublishFileStatus::Modified
            }
        };
        changes.push(OrgPublishFileChange {
            path: role_path,
            status,
        });
    }
    Ok(changes)
}

fn compose_rules(layers: &[&str]) -> Result<String, Fault> {
    rules::compose(layers).map_err(|mut fault| {
        if org_publish_scan::contains_credentials(&fault.message) {
            fault.message = "Cannot relax a prohibited action: sensitive rule redacted".into();
            fault.data = Some(json!({"rule":"[REDACTED CREDENTIAL]"}));
        }
        fault
    })
}

fn render_role(role: &PortableRole) -> Result<Vec<u8>> {
    let header = json!({
        "slug": role.slug,
        "name": role.name,
        "writesCode": role.writes_code,
    });
    Ok(format!(
        "---\n{}\n---\n{}",
        serde_json::to_string(&header)?,
        role.instructions
    )
    .into_bytes())
}

fn same_team_file(a: &PortableTeamTemplate, b: &PortableTeamTemplate) -> bool {
    a.schema_version == b.schema_version
        && a.slug == b.slug
        && a.name == b.name
        && a.description == b.description
        && serde_json::to_value(&a.roles).ok() == serde_json::to_value(&b.roles).ok()
        && a.docs == b.docs
}

fn source_error(error: anyhow::Error) -> Fault {
    Fault::invalid(error.to_string())
}

fn blocked(
    credentials: Vec<PublishFinding>,
    absolute_paths: Vec<PublishFinding>,
    reasons: Vec<String>,
) -> Fault {
    Fault {
        subject: None,
        code: 1007,
        message: "Security scan blocked organization template publishing".into(),
        data: Some(json!({
            "credentials": credentials,
            "absolutePaths": absolute_paths,
            "reasons": reasons,
        })),
    }
}

fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "shared-team".into()
    } else {
        slug.chars()
            .take(64)
            .collect::<String>()
            .trim_end_matches('-')
            .to_owned()
    }
}

fn unique_slug(base: &str, used: &mut BTreeSet<String>) -> String {
    let base = if valid_slug(base) { base } else { "role" };
    let base = base.chars().take(55).collect::<String>();
    let mut slug = base.clone();
    let mut suffix = 2;
    while !used.insert(slug.clone()) {
        slug = format!("{base}-{suffix}");
        suffix += 1;
    }
    slug.chars().take(64).collect()
}

fn valid_slug(slug: &str) -> bool {
    (1..=64).contains(&slug.len())
        && slug.as_bytes()[0].is_ascii_alphanumeric()
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !slug.ends_with('-')
}

fn default_branch_name(slug: &str) -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let days = seconds / 86_400;
    let day_seconds = seconds % 86_400;
    let (year, month, day) = civil_date(days as i64);
    let hour = day_seconds / 3_600;
    let minute = day_seconds / 60 % 60;
    let second = day_seconds % 60;
    format!("troupe/share-{slug}-{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

fn civil_date(days_since_epoch: i64) -> (i32, u32, u32) {
    let shifted = days_since_epoch + 719_468;
    let era = if shifted >= 0 {
        shifted / 146_097
    } else {
        (shifted - 146_096) / 146_097
    };
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = month_part + if month_part < 10 { 3 } else { -9 };
    let year = year + if month <= 2 { 1 } else { 0 };
    (year as i32, month as u32, day as u32)
}

pub(super) fn invalid_branch_name(name: &str) -> bool {
    name.is_empty()
        || name == "HEAD"
        || name.starts_with('-')
        || name.contains("..")
        || name.contains("@{")
        || name.ends_with('.')
        || name.ends_with(".lock")
        || name.chars().any(char::is_control)
        || name.contains(['~', '^', ':', '?', '*', '[', '\\', ' '])
        || name.split('/').any(|part| {
            part.is_empty()
                || part == "."
                || part == ".."
                || part.starts_with('.')
                || part.ends_with(".lock")
        })
}

fn git_command(cwd: &Path) -> Command {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(key);
        }
    }
    command
        .current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .process_group(0)
        .args([
            "--no-replace-objects",
            "-c",
            "user.name=Troupe",
            "-c",
            "user.email=troupe@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
        ]);
    command
}

async fn run_git(cwd: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = git_command(cwd);
    command.args(args);
    crate::skill_pack::run(&mut command, None).await
}

async fn clone_default(source: &str, branch: &str, checkout: &Path) -> Result<(), Fault> {
    let parent = checkout
        .parent()
        .context("Temporary workspace has no parent directory")?;
    fs::create_dir_all(parent).map_err(anyhow::Error::from)?;
    let branch = branch.to_owned();
    let checkout = checkout.to_string_lossy().into_owned();
    let mut command = git_command(parent);
    command.args(["clone", "--branch", &branch, "--", source, &checkout]);
    crate::skill_pack::run(&mut command, None)
        .await
        .map(|_| ())
        .map_err(|error| {
            Fault::invalid(format!(
                "Cannot create temporary organization repository workspace: {error}"
            ))
        })
}

async fn target_branches(
    config: &OrgRegistryConfig,
    repo: &Path,
) -> Result<(String, Option<String>), Fault> {
    let OrgSource::Git { url, branch } = &config.source;
    let output = run_git(repo, &["ls-remote", "--symref", "--", url, "HEAD"])
        .await
        .map_err(|error| {
            Fault::invalid(format!(
                "Cannot read default branch for organization repository: {error}"
            ))
        })?;
    let default_branch = String::from_utf8_lossy(&output)
        .lines()
        .find_map(|line| {
            line.strip_prefix("ref: refs/heads/")
                .and_then(|line| line.split_once('\t'))
                .map(|(name, _)| name.to_owned())
        })
        .filter(|branch| !branch.is_empty())
        .ok_or_else(|| {
            Fault::invalid(
                "Cannot identify default remote branch of organization repository".into(),
            )
        })?;
    Ok((default_branch, branch.clone()))
}

async fn remote_branch_exists(checkout: &Path, branch: &str) -> Result<bool, Fault> {
    Ok(run_git(
        checkout,
        &["ls-remote", "--exit-code", "--heads", "origin", branch],
    )
    .await
    .is_ok())
}

fn write_template(root: &Path, template: &PortableTeamTemplate) -> Result<()> {
    let teams = root.join("teams");
    let roles = root.join("roles");
    ensure_directory(&teams)?;
    ensure_directory(&roles)?;
    let team = json!({
        "schemaVersion": template.schema_version,
        "slug": template.slug,
        "name": template.name,
        "description": template.description,
        "roles": template.roles,
        "docs": template.docs,
    });
    let team_path = teams.join(format!("{}.json", template.slug));
    ensure_regular_target(&team_path)?;
    fs::write(team_path, serde_json::to_vec_pretty(&team)?)?;
    for role in &template.role_definitions {
        let role_path = roles.join(format!("{}.md", role.slug));
        ensure_regular_target(&role_path)?;
        fs::write(role_path, render_role(role)?)?;
    }
    Ok(())
}

fn ensure_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            bail!("Template directory cannot be a symlink: {}", path.display())
        }
        Ok(metadata) if !metadata.is_dir() => {
            bail!("Expected a template directory: {}", path.display())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path)?;
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

fn ensure_regular_target(path: &Path) -> Result<()> {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && metadata.file_type().is_symlink()
    {
        bail!("Template file cannot be a symlink: {}", path.display());
    }
    Ok(())
}

async fn hosting_status(config: &OrgRegistryConfig) -> HostingToolStatus {
    let OrgSource::Git { url, .. } = &config.source;
    let Some((host, _)) = delivery_probe::remote(url) else {
        return HostingToolStatus::Unsupported;
    };
    let tool = if host.contains("github") {
        "gh"
    } else if host.contains("gitlab") {
        "glab"
    } else {
        return HostingToolStatus::Unsupported;
    };
    let mut command = Command::new(tool);
    command
        .args(["auth", "status", "--hostname", &host])
        .env("GH_PROMPT_DISABLED", "1")
        .env("GLAB_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null());
    match crate::skill_pack::run(&mut command, None).await {
        Ok(_) => HostingToolStatus::Ready,
        Err(error)
            if error
                .root_cause()
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
        {
            HostingToolStatus::Missing
        }
        Err(_) => HostingToolStatus::LoginRequired,
    }
}

async fn create_review(
    config: &OrgRegistryConfig,
    base: &str,
    branch: &str,
    input: &OrgPublishTeam,
    checkout: &Path,
) -> Result<String> {
    let OrgSource::Git { url, .. } = &config.source;
    let (host, path) = delivery_probe::remote(url).context("Unknown hosting URL")?;
    let title = input
        .pr_title
        .as_deref()
        .unwrap_or("Share team template")
        .to_owned();
    let body = input
        .pr_body
        .as_deref()
        .unwrap_or("Publish Team template through Troupe.")
        .to_owned();
    let repository = format!("{host}/{path}");
    let mut command = if host.contains("github") {
        let mut command = Command::new("gh");
        command.args([
            "pr",
            "create",
            "-R",
            &repository,
            "--base",
            base,
            "--head",
            branch,
            "--title",
            &title,
            "--body",
            &body,
        ]);
        command
    } else {
        let mut command = Command::new("glab");
        command.args([
            "mr",
            "create",
            "--yes",
            "--repo",
            &path,
            "--target-branch",
            base,
            "--source-branch",
            branch,
            "--title",
            &title,
            "--description",
            &body,
        ]);
        command
    };
    command
        .current_dir(checkout)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GLAB_PROMPT_DISABLED", "1")
        .env("GITLAB_HOST", &host)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null());
    let output = crate::skill_pack::run(&mut command, None).await?;
    let text = String::from_utf8_lossy(&output);
    text.lines()
        .rev()
        .find(|line| line.starts_with("http://") || line.starts_with("https://"))
        .map(str::to_owned)
        .context("Hosting tool returned no review URL")
}

fn fallback_hint(branch: &str, reason: &str) -> String {
    format!(
        "Pushed feature branch {branch}. {reason} Create a PR/MR manually from this branch to the default branch."
    )
}

fn hosting_status_name(status: HostingToolStatus) -> &'static str {
    match status {
        HostingToolStatus::Ready => "ready",
        HostingToolStatus::LoginRequired => "loginRequired",
        HostingToolStatus::Missing => "missing",
        HostingToolStatus::Unsupported => "unsupported",
    }
}

fn git_fault(error: anyhow::Error) -> Fault {
    Fault::invalid(format!("Git operation failed: {error}"))
}
