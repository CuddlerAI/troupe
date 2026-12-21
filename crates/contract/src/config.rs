use crate::ids::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Cli {
    Claude,
    Codex,
    Agy,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CliProfileConfig {
    pub name: String,
    pub cli: Cli,
    pub model: String,
    pub reasoning: Option<String>,
    pub flags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<MachineId>,
}

pub fn resolve_profile_machine<'a>(
    profile: &'a CliProfileConfig,
    project_primary: &'a MachineId,
) -> &'a MachineId {
    profile.machine_id.as_ref().unwrap_or(project_primary)
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepoLocation {
    pub machine_id: MachineId,
    pub path: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum MachineCommands {
    ReusePrimary {},
    #[serde(rename_all = "camelCase")]
    Override {
        #[serde(skip_serializing_if = "Option::is_none")]
        prepare_command: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cleanup_command: Option<String>,
    },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectConfig {
    pub name: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub integration_branch: String,
    #[serde(default)]
    pub hosting_url: String,
    pub tracker_url: Option<String>,
    #[serde(default)]
    pub worktree_root: String,
    pub repositories: Vec<RepoLocation>,
    pub primary_machine_id: MachineId,
    #[serde(default)]
    pub rules: String,
    pub prepare_command: Option<String>,
    pub cleanup_command: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub machine_commands: BTreeMap<String, MachineCommands>,
}

impl ProjectConfig {
    pub fn commands_for_machine(&self, machine: &MachineId) -> (Option<&str>, Option<&str>) {
        let primary = (
            self.prepare_command.as_deref(),
            self.cleanup_command.as_deref(),
        );
        if machine == &self.primary_machine_id {
            return primary;
        }
        match self.machine_commands.get(&machine.0) {
            Some(MachineCommands::ReusePrimary {}) => primary,
            Some(MachineCommands::Override {
                prepare_command,
                cleanup_command,
            }) => (prepare_command.as_deref(), cleanup_command.as_deref()),
            None => (None, None),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagerConfig {
    pub name: String,
    pub scope: String,
    pub default_team_id: TeamId,
    #[schemars(length(min = 1, max = 5))]
    pub cli_order: Vec<CliProfileId>,
    pub handbook: String,
}

fn writes_code_by_default() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoleConfig {
    pub name: String,
    pub instructions: String,
    #[serde(default = "writes_code_by_default")]
    pub writes_code: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSelection {
    pub pack_id: SkillPackId,
    pub skill: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TeamRole {
    pub role_id: RoleId,
    pub count: u16,
    #[schemars(length(min = 1, max = 5))]
    pub cli_order: Vec<CliProfileId>,
    pub overrides: String,
    pub skills: Vec<SkillSelection>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TeamConfig {
    pub name: String,
    pub roles: Vec<TeamRole>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum SkillSource {
    Git { url: String },
    Directory { path: String },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillPackConfig {
    pub name: String,
    pub source: SkillSource,
    pub locked_commit: Option<String>,
    pub enabled_skills: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum OrgSource {
    Git { url: String, branch: Option<String> },
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrgRegistryConfig {
    #[schemars(length(min = 1))]
    pub name: String,
    pub source: OrgSource,
    #[schemars(regex(pattern = "^([a-f0-9]{40}|[a-f0-9]{64})$"))]
    pub locked_commit: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MachineProfileConfig {
    pub name: String,
    pub skills: Vec<SkillSelection>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MachineConfig {
    pub name: String,
    pub can_sleep: bool,
    pub profile_id: Option<MachineProfileId>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum MachineAddress {
    Control {},
    Ssh {
        host: String,
    },
    #[serde(rename_all = "camelCase")]
    Desktop {
        client_id: String,
    },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PluginEndpoint {
    #[serde(rename_all = "camelCase")]
    Http {
        url: String,
        header_env: BTreeMap<String, String>,
    },
    Stdio {
        command: String,
        args: Vec<String>,
    },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum RoleScope {
    All,
    #[serde(rename_all = "camelCase")]
    Selected {
        role_ids: Vec<RoleId>,
    },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialFile {
    pub machine_id: MachineId,
    pub path: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginConfig {
    pub name: String,
    pub endpoint: PluginEndpoint,
    pub roles: RoleScope,
    pub auth: PluginAuth,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PluginAuth {
    None,
    #[serde(rename_all = "camelCase")]
    Pat {
        credential_files: Vec<CredentialFile>,
        env_names: Vec<String>,
    },
    #[serde(rename = "oauth")]
    OAuth,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn project_commands_apply_only_to_selected_machines() {
        let source = MachineId("machine:source".into());
        let desktop = MachineId("machine:desktop".into());
        let lab = MachineId("machine:lab".into());
        let mut config = json!({
            "name": "project", "repositories": [{"machineId": source, "path": "/repo"}],
            "primaryMachineId": source, "prepareCommand": "prepare", "cleanupCommand": "clean"
        });
        let legacy: ProjectConfig = serde_json::from_value(config.clone()).unwrap();
        assert_eq!(
            legacy.commands_for_machine(&source),
            (Some("prepare"), Some("clean"))
        );
        assert_eq!(legacy.commands_for_machine(&desktop), (None, None));
        config["machineCommands"] = json!({
            "machine:desktop": {"kind":"override", "prepareCommand":"local setup"},
            "machine:lab": {"kind":"reusePrimary"}
        });
        let project: ProjectConfig = serde_json::from_value(config).unwrap();
        assert_eq!(
            project.commands_for_machine(&desktop),
            (Some("local setup"), None)
        );
        assert_eq!(
            project.commands_for_machine(&lab),
            (Some("prepare"), Some("clean"))
        );
    }

    #[test]
    fn legacy_profile_resolves_against_each_project_and_bound_profile_keeps_its_machine() {
        let legacy = json!({"name":"Code","cli":"codex","model":"m","flags":[]});
        let profile: CliProfileConfig = serde_json::from_value(legacy.clone()).unwrap();
        for id in ["machine:source-a", "machine:source-b"] {
            let primary = MachineId(id.into());
            assert_eq!(resolve_profile_machine(&profile, &primary), &primary);
        }
        let mut bound = legacy;
        bound["machineId"] = json!("machine:desktop");
        let profile: CliProfileConfig = serde_json::from_value(bound).unwrap();
        assert_eq!(
            resolve_profile_machine(&profile, &MachineId("machine:source".into())).0,
            "machine:desktop"
        );
    }

    #[test]
    fn control_machine_address_accepts_only_its_kind() {
        let address = json!({"kind": "control"});
        let decoded: MachineAddress = serde_json::from_value(address.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), address);
        assert!(
            serde_json::from_value::<MachineAddress>(json!({"kind": "control", "host": "remote"}))
                .is_err()
        );
    }
}
