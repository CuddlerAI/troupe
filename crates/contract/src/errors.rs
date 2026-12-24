use crate::{domain::EntityKey, ids::*};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleLoosened {
    pub rule: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CrossMachineDenied {
    pub machine_id: MachineId,
    pub reason: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NeedsConfirmation {
    pub target: EntityKey,
    pub reason: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NameConflict {
    pub names: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliveryRejected {
    pub worktree_id: WorktreeId,
    pub reason: String,
    pub files: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VariableDenied {
    pub variable: String,
    pub reason: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DuplicateSkillPackSource {
    pub canonical_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_pack_id: Option<SkillPackId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_import_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevisionConflict {
    pub current_revision: u64,
}

impl RevisionConflict {
    pub const MESSAGE: &'static str = "The Project board revision has changed.";
}
