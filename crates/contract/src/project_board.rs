use crate::{
    config::TeamRole,
    domain::{Manager, Team},
    ids::{ManagerId, ProjectId, SessionId},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectBoardGet {
    #[serde(default)]
    pub observe_only: bool,
    pub project_id: ProjectId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectBoardClose {
    pub project_id: ProjectId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectBoardRefresh {
    pub project_id: ProjectId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectBoardUndo {
    pub project_id: ProjectId,
    pub expected_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub steps: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_repo_config_paths: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BoardChangeKind {
    Layout,
    Branch,
    Team,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardHistoryEntry {
    pub revision: u64,
    pub kind: BoardChangeKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateIntegrationBranch {
    pub project_id: ProjectId,
    pub expected_revision: u64,
    pub integration_branch: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateProjectTeam {
    pub project_id: ProjectId,
    pub expected_revision: u64,
    pub manager_id: ManagerId,
    pub roles: Vec<TeamRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_repo_config_paths: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectBoardState {
    pub project_id: ProjectId,
    pub revision: u64,
    pub undo_depth: u8,
    #[serde(default)]
    pub history: Vec<BoardHistoryEntry>,
    pub integration_branch: String,
    pub managers: Vec<Manager>,
    pub teams: Vec<Team>,
    pub widgets: Vec<BoardWidget>,
    pub layout: Vec<BoardPlacement>,
    pub custom_widgets: Vec<CustomWidget>,
    pub approvals: Vec<CollectorApproval>,
    pub diagnostics: std::collections::BTreeMap<String, CollectorDiagnostic>,
    pub snapshots: std::collections::BTreeMap<String, WidgetPayload>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetBoardLayout {
    pub project_id: ProjectId,
    pub expected_revision: u64,
    pub layout: Vec<BoardPlacement>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetWidgetPinned {
    pub project_id: ProjectId,
    pub expected_revision: u64,
    pub widget_id: String,
    pub pinned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum WorkingMode {
    L0,
    L1,
    L2,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CollectorSpec {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub working_mode: WorkingMode,
    #[serde(default)]
    pub env_allowlist: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CustomWidget {
    pub id: String,
    pub title: String,
    pub modes: Vec<WidgetMode>,
    pub collector: CollectorSpec,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardTemplate {
    #[schemars(range(min = 1, max = 1))]
    pub schema_version: u32,
    pub widgets: Vec<TemplateWidget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<Vec<BoardPlacement>>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum TemplateWidget {
    Collected(CustomWidget),
    Display(BoardWidget),
}

impl TemplateWidget {
    pub fn id(&self) -> &str {
        match self {
            Self::Collected(widget) => &widget.id,
            Self::Display(widget) => &widget.id,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Collected(widget) => &widget.title,
            Self::Display(widget) => &widget.title,
        }
    }

    pub fn id_and_title_mut(&mut self) -> (&mut String, &mut String) {
        match self {
            Self::Collected(widget) => (&mut widget.id, &mut widget.title),
            Self::Display(widget) => (&mut widget.id, &mut widget.title),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportBoardTemplate {
    pub project_id: ProjectId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub widget_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TemplateConflict {
    #[default]
    Skip,
    Overwrite,
    Copy,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportBoardTemplate {
    pub project_id: ProjectId,
    pub expected_revision: u64,
    pub template: BoardTemplate,
    #[serde(default)]
    pub conflict_policy: TemplateConflict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_repo_config_paths: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ApprovalStatus {
    PendingApproval,
    Approved,
    Rejected,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CollectorApproval {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_session_ids: Vec<SessionId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    pub widget_id: String,
    pub fingerprint: String,
    pub command_preview: String,
    pub status: ApprovalStatus,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpsertWidget {
    pub project_id: ProjectId,
    pub expected_revision: u64,
    pub widget: CustomWidget,
    #[serde(default)]
    pub pin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_repo_config_paths: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteWidget {
    pub project_id: ProjectId,
    pub expected_revision: u64,
    pub widget_id: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecideApproval {
    pub project_id: ProjectId,
    pub expected_revision: u64,
    pub widget_id: String,
    pub fingerprint: String,
    pub approve: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RefreshWidget {
    pub project_id: ProjectId,
    pub widget_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CollectorFailure {
    Timeout,
    NonZeroExit,
    InvalidJson,
    SchemaMismatch,
    CredentialBlocked,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CollectorDiagnostic {
    pub kind: CollectorFailure,
    pub exit_code: Option<i32>,
    pub stderr_tail: String,
    pub missing_fields: Vec<String>,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum WidgetMode {
    Kpi,
    Progress,
    Line,
    Bar,
    Table,
    Heatmap,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardWidget {
    pub id: String,
    pub title: String,
    pub modes: Vec<WidgetMode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardPlacement {
    pub widget_id: String,
    pub mode: WidgetMode,
    #[schemars(range(max = 3))]
    pub x: u8,
    pub y: u32,
    #[schemars(range(min = 1, max = 4))]
    pub w: u8,
    #[schemars(range(min = 1, max = 2))]
    pub h: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum HealthStatus {
    Ok,
    Warn,
    Error,
    #[default]
    Neutral,
}

impl HealthStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Neutral => "neutral",
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetPayload {
    pub status: HealthStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kpi: Option<WidgetKpi>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<WidgetProgress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<WidgetSeries>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<WidgetTable>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heatmap: Option<WidgetHeatmap>,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetKpi {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub headline: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_headline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_sub: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetProgress {
    pub items: Vec<WidgetProgressItem>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetProgressItem {
    pub label: String,
    pub cur: f64,
    pub max: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<HealthStatus>,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetSeries {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_label: Option<String>,
    pub points: Vec<WidgetPoint>,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetPoint {
    pub x: String,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.0))]
    pub stack: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<HealthStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetTable {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetHeatmap {
    pub cols: Vec<String>,
    pub rows: Vec<HeatmapRow>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HeatmapRow {
    pub name: String,
    pub vals: Vec<serde_json::Number>,
}

pub fn widget_payload_schema() -> serde_json::Value {
    serde_json::json!(schemars::schema_for!(WidgetPayload))
}
