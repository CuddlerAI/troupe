use crate::ids::{ProjectId, RoleId};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de::Error};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RepoConfigMode {
    #[default]
    Local,
    Repo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ProjectCommandKind {
    Prepare,
    Cleanup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ProjectCommandStatus {
    Pending,
    Approved,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectCommandApproval {
    pub kind: ProjectCommandKind,
    pub fingerprint: String,
    pub command_preview: String,
    pub status: ProjectCommandStatus,
    pub updated_at: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecideCommandApproval {
    pub project_id: ProjectId,
    pub kind: ProjectCommandKind,
    pub fingerprint: String,
    pub approve: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RepoRoleResolutionStatus {
    Matched,
    Bound,
    ProjectOnly,
    Unresolved,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepoRoleStatus {
    pub role: String,
    pub name: Option<String>,
    pub writes_code: bool,
    pub status: RepoRoleResolutionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<RoleId>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReloadRepoConfig {
    pub project_id: ProjectId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepoConfigTarget {
    pub project_id: ProjectId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RepoConfigState {
    Missing,
    Available,
    Same,
    Changed,
    Invalid,
    Unavailable,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepoConfigStatus {
    pub state: RepoConfigState,
    pub changed_files: u32,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InitRepoConfig {
    pub project_id: ProjectId,
    #[serde(default)]
    pub confirm_repo_config_paths: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ResolveRepoRoleAction {
    CreateGlobal,
    BindExisting,
    ProjectOnly,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveRepoRole {
    pub project_id: ProjectId,
    pub role: String,
    pub action: ResolveRepoRoleAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<RoleId>,
}

fn version<'de, D: Deserializer<'de>>(input: D) -> Result<u32, D::Error> {
    match u64::deserialize(input)? {
        1 => Ok(1),
        _ => Err(D::Error::custom(
            "Unsupported schemaVersion, please upgrade the Troupe control plane",
        )),
    }
}

pub fn valid_slug(slug: &str) -> bool {
    (1..=64).contains(&slug.len())
        && slug.bytes().enumerate().all(|(i, ch)| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || (i != 0 && matches!(ch, b'_' | b'-'))
        })
}

fn slug<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let value = String::deserialize(input)?;
    if !valid_slug(&value) {
        return Err(D::Error::custom(
            "Invalid role slug, expected ^[a-z0-9][a-z0-9_-]{0,63}$",
        ));
    }
    Ok(value)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepoProjectConfig {
    #[serde(deserialize_with = "version")]
    #[schemars(range(min = 1, max = 1))]
    pub schema_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integration_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracker_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prepare_command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup_command: Option<String>,
    pub roles: Vec<RepoRole>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepoRole {
    #[serde(deserialize_with = "slug")]
    #[schemars(regex(pattern = "^[a-z0-9][a-z0-9_-]{0,63}$"))]
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub writes_code: bool,
    #[serde(default)]
    #[schemars(range(max = 65535))]
    pub count: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<RepoSkillRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepoSkillRef {
    #[schemars(regex(pattern = r"^(?:(?:https?|git|ssh)://[^\s]+|git@[^:/\s]+:[^\s]+)$"))]
    pub source_url: String,
    #[schemars(regex(pattern = r"^[^/\\]+$"))]
    pub skill: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = "^[0-9a-fA-F]{40}([0-9a-fA-F]{24})?$"))]
    pub locked_commit: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepoConfigUpdate<I, C> {
    pub id: I,
    pub config: C,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_repo_config_fingerprint: Option<String>,
    #[serde(default)]
    pub confirm_repo_config_paths: bool,
}
