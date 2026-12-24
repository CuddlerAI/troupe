pub(crate) mod commands;
pub(crate) mod files;
mod projection;

use super::{Catalog, Fault, Kind, portable_scan, rules};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use troupe_contract::{
    project_board::BoardTemplate,
    repo_config::{RepoProjectConfig, RepoSkillRef},
};

pub(crate) type Files = BTreeMap<String, String>;
const PROJECT: &str = "project.json";

fn role_file(slug: &str) -> String {
    format!("roles/{slug}.md")
}

pub(super) fn shared_project_changed(before: &Value, after: &Value) -> bool {
    ["trackerUrl", "prepareCommand", "cleanupCommand"]
        .iter()
        .any(|key| before[*key] != after[*key])
        || before["rules"].as_str().unwrap_or_default()
            != after["rules"].as_str().unwrap_or_default()
}

pub(crate) fn fingerprint(files: &Files) -> String {
    troupe_contract::openrpc::canonical_sha256(&json!(files))
}

pub(crate) fn manifest(files: &Files) -> Result<RepoProjectConfig> {
    let raw = files.get(PROJECT).context("Missing project.json")?;
    ensure!(
        !portable_scan::contains_credentials(raw),
        "Remove credentials from .troupe/project.json"
    );
    let json: Value = serde_json::from_str(raw).context("Invalid project.json")?;
    ensure!(
        json["schemaVersion"] == 1,
        "Unsupported schemaVersion, please upgrade the Troupe control plane"
    );
    Ok(serde_json::from_value(json)?)
}

fn validate_skill(skill: &RepoSkillRef) -> Result<()> {
    let url = &skill.source_url;
    let scp = url
        .strip_prefix("git@")
        .and_then(|s| s.split_once(':'))
        .is_some_and(|(host, path)| !host.is_empty() && !host.contains('/') && !path.is_empty());
    let network = url::Url::parse(url).is_ok_and(|u| {
        url.contains("://")
            && matches!(u.scheme(), "https" | "http" | "ssh" | "git")
            && u.host().is_some()
            && u.password().is_none()
            && (u.username().is_empty() || u.scheme() == "ssh")
            && u.query().is_none()
            && u.fragment().is_none()
    });
    ensure!(
        (network || scp) && !url.chars().any(|c| c.is_control() || c.is_whitespace()),
        "Expected a portable Git Skill sourceUrl"
    );
    ensure!(
        !skill.skill.trim().is_empty()
            && !skill.skill.contains(['/', '\\'])
            && !matches!(skill.skill.as_str(), "." | ".."),
        "Invalid Git Skill name"
    );
    if let Some(commit) = &skill.locked_commit {
        ensure!(
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|c| c.is_ascii_hexdigit()),
            "Expected a full Git commit ID"
        );
    }
    Ok(())
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Header {
    #[serde(default)]
    scope: String,
}

fn manager(text: &str) -> Result<(String, String)> {
    let normalized = text.replace("\r\n", "\n");
    if let Some(raw) = normalized.strip_prefix("---\n")
        && let Some((head, body)) = raw.split_once("\n---")
        && (body.starts_with('\n') || body.is_empty())
        && head
            .lines()
            .any(|line| line.trim_start().starts_with("scope:"))
    {
        let header: Header = serde_yaml_ng::from_str(head)
            .map_err(|_| anyhow::anyhow!("Invalid scope in manager.md"))?;
        return Ok((
            header.scope,
            body.strip_prefix('\n').unwrap_or(body).to_owned(),
        ));
    }
    Ok((String::new(), text.to_owned()))
}

fn inspect(value: &Value, path: &str, warnings: &mut BTreeSet<String>) -> Result<()> {
    match value {
        Value::String(text) => {
            ensure!(
                !portable_scan::contains_credentials(text),
                "Remove credentials from .troupe/{path}"
            );
            for local in portable_scan::repo_personal_paths(text) {
                warnings.insert(format!(
                    "Check local absolute path {local} in .troupe/{path}"
                ));
            }
        }
        Value::Object(obj) => {
            for child in obj.values() {
                inspect(child, path, warnings)?;
            }
        }
        Value::Array(items) => {
            for child in items {
                inspect(child, path, warnings)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn validate(files: &Files) -> Result<Vec<String>> {
    let config = manifest(files)?;
    let mut allowed = BTreeSet::from([
        PROJECT.to_owned(),
        "rules.md".into(),
        "manager.md".into(),
        "dashboard.json".into(),
    ]);
    if let Some(name) = config.name {
        ensure!(!name.trim().is_empty(), "Empty Project name");
    }
    if let Some(branch) = config.integration_branch {
        ensure!(
            !crate::prepare::invalid_branch_name(&branch),
            "Invalid integrationBranch"
        );
    }
    for role in &config.roles {
        ensure!(allowed.insert(role_file(&role.role)), "Duplicate role slug");
        for skill in &role.skills {
            validate_skill(skill)?;
        }
    }
    let mut warnings = BTreeSet::new();
    for (path, raw) in files {
        ensure!(allowed.contains(path), "Unexpected .troupe file");
        ensure!(raw.len() <= 2 * 1024 * 1024, ".troupe/{path} exceeds 2 MiB");
        if path != PROJECT {
            ensure!(
                !portable_scan::contains_credentials(raw),
                "Remove credentials from .troupe/{path}"
            );
        }
        if path == "manager.md" {
            manager(raw)?;
        }
        if path == "dashboard.json" {
            let dashboard: BoardTemplate =
                serde_json::from_str(raw).context("Invalid dashboard.json")?;
            ensure!(
                dashboard.schema_version == 1,
                "Unsupported dashboard schemaVersion, please upgrade the Troupe control plane"
            );
        }
        let content = if path.ends_with(".json") {
            serde_json::from_str(raw)?
        } else {
            json!(raw)
        };
        inspect(&content, path, &mut warnings)?;
    }
    Ok(warnings.into_iter().collect())
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Binding {
    pub(crate) files: Files,
    branch: Option<String>,
    team: Option<String>,
    manager: Option<String>,
    #[serde(default)]
    role_bindings: BTreeMap<String, RoleBinding>,
}

#[derive(Clone, Deserialize, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RoleBinding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<String>,
    #[serde(default)]
    pub project_only: bool,
}

impl Binding {
    fn text(&self, key: &str) -> &str {
        self.files.get(key).map_or("", String::as_str)
    }

    fn set_text(&mut self, key: &str, body: &str) {
        if body.trim().is_empty() {
            self.files.remove(key);
        } else {
            self.files.insert(key.to_owned(), body.to_owned());
        }
    }

    fn set_json(&mut self, key: &str, value: &impl Serialize) -> Result<()> {
        let text = serde_json::to_string_pretty(value)?;
        self.files.insert(key.to_owned(), format!("{text}\n"));
        Ok(())
    }

    fn apply_project(&self, config: &mut Value, project: &RepoProjectConfig) {
        config["prepareCommand"] = json!(project.prepare_command);
        config["cleanupCommand"] = json!(project.cleanup_command);
        config["rules"] = json!(self.text("rules.md"));
        config["trackerUrl"] = json!(project.tracker_url);
    }

    pub(super) fn restore(&self, config: &mut Value) -> Result<()> {
        self.apply_project(config, &manifest(&self.files)?);
        Ok(())
    }

    pub(super) fn fill(&self, value: &mut Value) -> Result<()> {
        value["repoConfigMode"] = json!("repo");
        value["repoConfigFingerprint"] = json!(fingerprint(&self.files));
        value["repoConfigBranchMismatch"] = json!(self.branch.as_ref().is_some_and(|branch| {
            value["config"]["integrationBranch"]
                .as_str()
                .is_some_and(|s| !s.is_empty() && s != branch)
        }));
        value["repoConfigWarnings"] = json!(validate(&self.files)?);
        Ok(())
    }
}

pub(crate) fn conflict(revision: u64) -> Fault {
    Fault {
        code: 1008,
        subject: None,
        message: "Repository configuration changed. Reload .troupe before saving.".into(),
        data: Some(json!({"currentRevision":revision})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_only_warns_about_personal_and_machine_specific_paths() -> Result<()> {
        let mut warnings = BTreeSet::new();
        inspect(
            &json!({
                "portable": "/home /home/ /Users /Users/ /bin/sh /usr/bin/env /var/tmp /tmp /opt/dev /model ~/.cargo/bin /tmp/home/dev https://example.org/home/user",
                "local": [r"(/home/alice), /Users/Zoë/tool. /home/alice", r"X:\src x:/build \\host\share \\host"],
            }),
            "project.json",
            &mut warnings,
        )?;
        assert_eq!(
            warnings,
            [
                "/home/alice",
                "/Users/Zoë/tool",
                r"X:\src",
                "x:/build",
                r"\\host\share"
            ]
            .map(|path| format!("Check local absolute path {path} in .troupe/project.json"))
            .into()
        );
        Ok(())
    }
}
