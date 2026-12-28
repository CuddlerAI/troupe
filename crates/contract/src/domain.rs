use crate::{config::*, conversation::QueuedMessage, ids::*};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Connection {
    Online,
    Offline,
    Connecting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DirectoryKind {
    Git,
    Plain,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Health {
    Ready,
    Outdated,
    Missing,
    LoginRequired,
    Unknown,
    Unsupported,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiscoveredModel {
    pub model: String,
    pub levels: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CliHealth {
    pub cli: Cli,
    pub version: Option<String>,
    pub version_status: VersionStatus,
    pub login: LoginStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<DiscoveredModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Tool {
    Hc,
    Trp,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum HostingTool {
    Gh,
    Glab,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum MachineSetup {
    Ready,
    Probing,
    InteractiveLogin { terminal: LoginTerminal },
    ConfirmInstall { tools: Vec<ToolRequirement> },
    Failed { message: String },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Machine {
    pub id: MachineId,
    pub config: MachineConfig,
    pub address: MachineAddress,
    pub setup: MachineSetup,
    pub hc_machine_id: Option<String>,
    pub connection: Connection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trp_version: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trp_managed: bool,
    pub hc_version: Option<String>,
    pub hc_version_status: VersionStatus,
    pub cli_health: Vec<CliHealth>,
    pub tool_health: Vec<HostingLogin>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MachineDeleteResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestModelResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SshConfigHost {
    pub host: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Project {
    pub id: ProjectId,
    pub config: ProjectConfig,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
    pub hosting_access: Health,
    pub rules_link: Option<ImportLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_kind: Option<DirectoryKind>,
    #[serde(default)]
    pub repo_config_mode: crate::repo_config::RepoConfigMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_config_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repo_config_branch_mismatch: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repo_config_warnings: Vec<String>,
    #[serde(default)]
    pub command_approvals: Vec<crate::repo_config::ProjectCommandApproval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repo_roles: Vec<crate::repo_config::RepoRoleStatus>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manager {
    pub id: ManagerId,
    pub project_id: ProjectId,
    pub config: ManagerConfig,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Team {
    pub id: TeamId,
    pub project_id: Option<ProjectId>,
    pub config: TeamConfig,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Role {
    pub id: RoleId,
    pub config: RoleConfig,
    pub source_link: Option<ImportLink>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CliProfile {
    pub id: CliProfileId,
    pub config: CliProfileConfig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SkillSync {
    Synced,
    SyncedGlobal,
    UsingLocal,
    Outdated,
    Missing,
    Conflict,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillInstallation {
    pub machine_id: MachineId,
    pub cli: Cli,
    pub skill: String,
    pub status: SkillSync,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillPack {
    pub id: SkillPackId,
    pub config: SkillPackConfig,
    pub available_commit: Option<String>,
    pub installations: Vec<SkillInstallation>,
    pub skills: Vec<PackSkill>,
    pub team_ids: Vec<TeamId>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillPackPreview {
    pub commit: String,
    pub skills: Vec<PackSkill>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SkillPackImportStage {
    Fetching,
    Scanning,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillPackImport {
    pub id: String,
    pub name: String,
    pub source: SkillSource,
    pub stage: SkillPackImportStage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub started_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillPackModifiedSkill {
    pub skill: PackSkill,
    pub previous_description: String,
    pub added_scripts: Vec<String>,
    pub removed_scripts: Vec<String>,
    pub modified_scripts: Vec<String>,
    pub added_executables: Vec<String>,
    pub added_external_refs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillPackScriptSummary {
    pub skill: String,
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImpactedMachineProfile {
    pub id: MachineProfileId,
    pub name: String,
    pub removed_skills: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImpactedTeamRole {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub team_id: TeamId,
    pub team_name: String,
    pub role_id: RoleId,
    pub role_name: String,
    pub removed_skills: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillPackUpdateConflict {
    pub skill: String,
    pub path: String,
    pub conflict: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillPackUpdatePreview {
    pub pack_id: SkillPackId,
    pub current_commit: String,
    pub target_commit: String,
    pub added: Vec<PackSkill>,
    pub modified: Vec<SkillPackModifiedSkill>,
    pub removed: Vec<PackSkill>,
    pub unchanged_count: u32,
    pub new_scripts: Vec<SkillPackScriptSummary>,
    pub new_executables: Vec<SkillPackScriptSummary>,
    pub impacted_profiles: Vec<ImpactedMachineProfile>,
    pub impacted_teams: Vec<ImpactedTeamRole>,
    pub conflicts: Vec<SkillPackUpdateConflict>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum EffectiveSkillSource {
    Pack,
    User,
    Project,
    BuiltInGuide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum EffectiveSkillDeliveryMode {
    AddDirCopy,
    PromptIndex,
    NativeGlobal,
    NativeProject,
    OnDemandCli,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum EffectiveSkillResolution {
    Active,
    ActiveUserWins,
    RenamedToTroupePrefix,
    OverridesUser,
    CoexistsWithUser,
    Outdated,
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EffectiveSkillItem {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub source: EffectiveSkillSource,
    pub source_detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_id: Option<SkillPackId>,
    pub delivery_mode: EffectiveSkillDeliveryMode,
    pub resolution: EffectiveSkillResolution,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicts_with: Option<String>,
    #[serde(default)]
    pub manual_only: bool,
    #[serde(default)]
    pub script_paths: Vec<String>,
    #[serde(default)]
    pub executable_paths: Vec<String>,
    #[serde(default)]
    pub external_refs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CodexSkillsIndexPreview {
    pub budget_chars: u32,
    pub used_chars: u32,
    pub auto_count: u32,
    pub manual_count: u32,
    pub truncated_count: u32,
    pub preview_text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EffectiveSkillsResult {
    pub machine_id: MachineId,
    pub cli: Cli,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<TeamId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<RoleId>,
    pub frozen: bool,
    pub cached_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_warning: Option<String>,
    pub items: Vec<EffectiveSkillItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_index: Option<CodexSkillsIndexPreview>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SkillConflictResolution {
    SyncGlobal,
    TroupeOnly,
    KeepLocal,
    RemoveFromProfile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SkillConflictPathKind {
    Dir,
    File,
    Symlink,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillConflictPath {
    pub cli: Cli,
    pub path: String,
    pub kind: SkillConflictPathKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symlink_target: Option<String>,
    pub managed_by_troupe: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SkillConflictDiffKind {
    Identical,
    Changed,
    MissingLocal,
    Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SkillConflictDiffLineKind {
    Meta,
    Context,
    Add,
    Del,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillConflictDiffLine {
    pub kind: SkillConflictDiffLineKind,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillConflictItem {
    pub skill: String,
    pub pack_id: SkillPackId,
    pub pack_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_commit: Option<String>,
    pub clis: Vec<Cli>,
    pub paths: Vec<SkillConflictPath>,
    pub diff_kind: SkillConflictDiffKind,
    pub diff_summary: String,
    pub diff_lines: Vec<SkillConflictDiffLine>,
    pub diff_truncated: bool,
    pub recommended: SkillConflictResolution,
    pub current_status: SkillSync,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillConflictInspectResult {
    pub machine_id: MachineId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<MachineProfileId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_name: Option<String>,
    pub profile_shared_machines: u32,
    pub items: Vec<SkillConflictItem>,
    pub manual_command: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillConflictResolveResult {
    pub machine_id: MachineId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
    pub synced_global: Vec<String>,
    pub troupe_only: Vec<String>,
    pub kept_local: Vec<String>,
    pub removed_from_profile: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillConflictRestoreResult {
    pub machine_id: MachineId,
    pub backup_id: String,
    pub restored_paths: Vec<String>,
    pub restored_skills: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MachineProfile {
    pub id: MachineProfileId,
    pub config: MachineProfileConfig,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginCheck {
    pub machine_id: MachineId,
    pub cli: Cli,
    pub status: Health,
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub logged_in: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Plugin {
    pub id: PluginId,
    pub config: PluginConfig,
    pub checks: Vec<PluginCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_machines: Option<Vec<MachineId>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BlockedReason {
    Permission,
    Question,
    Auth,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum UnknownReason {
    Stalled,
    Startup,
    Offline,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Activity {
    Idle,
    Working,
    Done,
    Blocked {
        reason: BlockedReason,
        message: String,
        actions: Vec<RecoveryAction>,
        #[serde(rename = "quotaExhausted")]
        quota_exhausted: Option<QuotaExhausted>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PaneState {
    Known {
        activity: Activity,
    },
    #[serde(rename_all = "camelCase")]
    Unknown {
        reason: UnknownReason,
        last_known: Option<Activity>,
        last_lines: Vec<String>,
    },
    Switching {
        from: CliProfileId,
        to: CliProfileId,
        cause: SwitchReason,
    },
    Closed,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SessionPhase {
    Draft,
    Executing,
    Abandoning,
    Delivered,
    Archived,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CliSession {
    pub cli: Cli,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
}

impl CliSession {
    pub fn matches(&self, cli: &Cli, flags: &[String]) -> bool {
        self.cli == *cli && self.flags == flags
    }

    pub fn matches_profile(&self, config: &CliProfileConfig) -> bool {
        self.matches(&config.cli, &config.flags)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectTerminal {
    pub id: ProjectTerminalId,
    pub project_id: ProjectId,
    pub name: String,
    pub machine_id: MachineId,
    pub cwd: String,
    pub root_id: Option<String>,
    pub branch: Option<String>,
    pub terminal: Option<Terminal>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Terminal {
    pub machine_id: MachineId,
    pub hc_terminal_id: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ConversationState {
    Ready,
    Replying,
    TerminalFallback { reason: String },
    Stopped,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextUsage {
    pub used_tokens: u64,
    pub context_window: Option<u64>,
    pub percent: Option<u8>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub updated_at: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaLimitNotice {
    pub message: String,
    pub resets_at: Option<String>,
    pub window: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TransferStage {
    SyncRepository,
    TransferChanges,
    VerifyTarget,
    StartTarget,
    CleanupSource,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TransferProgress {
    pub source_machine_id: MachineId,
    pub target_machine_id: MachineId,
    pub stage: TransferStage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_profile_id: Option<CliProfileId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Session {
    pub id: SessionId,
    pub manager_id: ManagerId,
    pub name: String,
    pub phase: SessionPhase,
    pub team_id: TeamId,
    pub worktree_id: Option<WorktreeId>,
    pub manager_short_id: ShortId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager_machine_id: Option<MachineId>,
    pub manager_terminal: Option<Terminal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_profile_id: Option<CliProfileId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_progress: Option<TransferProgress>,
    pub conversation_state: ConversationState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_messages: Vec<QueuedMessage>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queue_paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_limit: Option<QuotaLimitNotice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    pub manager_state: PaneState,
    pub current_profile_id: Option<CliProfileId>,
    pub cli_sessions: Vec<CliSession>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoleInstance {
    pub role_id: RoleId,
    pub agent: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DispatchState {
    Assigned,
    Reported,
    Failed,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Dispatch {
    pub id: DispatchId,
    pub state: DispatchState,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pane {
    pub id: PaneId,
    pub short_id: ShortId,
    pub session_id: SessionId,
    pub worktree_id: WorktreeId,
    pub name: String,
    pub machine_id: MachineId,
    pub terminal: Option<Terminal>,
    pub role: Option<RoleInstance>,
    pub state: PaneState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_screen: Option<String>,
    pub current_cli_session: Option<CliSession>,
    pub handoff_history: Vec<CliSession>,
    pub dispatch: Option<Dispatch>,
    pub current_profile_id: Option<CliProfileId>,
    pub automatic_model: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_progress: Option<TransferProgress>,
    pub seen_at: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SplitDirection {
    Horizontal,
    Vertical,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Layout {
    #[serde(rename_all = "camelCase")]
    Leaf { pane_id: PaneId },
    Split {
        direction: SplitDirection,
        ratio: f64,
        first: Box<Layout>,
        second: Box<Layout>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestState {
    Open,
    Merged,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CiStatus {
    Running,
    Failed,
    Passed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliveryBranch {
    pub branch: String,
    pub pr_url: String,
    pub state: PullRequestState,
    pub head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_status: Option<CiStatus>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FrozenTeam {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_rules: Option<String>,
    pub team: Team,
    pub roles: Vec<Role>,
    pub cli_profiles: Vec<CliProfile>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddedRole {
    pub role: Role,
    pub member: TeamRole,
    pub cli_profiles: Vec<CliProfile>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Worktree {
    pub id: WorktreeId,
    pub session_id: SessionId,
    pub name: String,
    pub primary_machine_id: MachineId,
    pub frozen_team: FrozenTeam,
    pub added_roles: Vec<AddedRole>,
    pub activity: Activity,
    pub seen_at: Option<String>,
    pub prepare_terminal: Option<Terminal>,
    pub layout: Option<Layout>,
    pub delivery_branches: Vec<DeliveryBranch>,
    pub archive_progress: ArchiveProgress,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wake_leftovers: Vec<Leftover>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuiltInGuideReference {
    pub name: String,
    pub title: String,
    pub tokens: u32,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuiltInGuide {
    pub topic: String,
    pub title: String,
    pub summary: String,
    pub stub_lines: u32,
    pub stub_tokens: u32,
    pub full_tokens: u32,
    pub stub_content: String,
    pub references: Vec<BuiltInGuideReference>,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    pub projects: Vec<Project>,
    #[serde(default)]
    pub project_terminals: Vec<ProjectTerminal>,
    pub managers: Vec<Manager>,
    pub sessions: Vec<Session>,
    pub worktrees: Vec<Worktree>,
    pub panes: Vec<Pane>,
    pub machines: Vec<Machine>,
    pub teams: Vec<Team>,
    pub roles: Vec<Role>,
    pub cli_profiles: Vec<CliProfile>,
    pub skill_packs: Vec<SkillPack>,
    #[serde(default)]
    pub skill_pack_imports: Vec<SkillPackImport>,
    pub machine_profiles: Vec<MachineProfile>,
    pub plugins: Vec<Plugin>,
    pub unrecognized_terminals: Vec<UnknownTerminal>,
    pub archives: Vec<ArchiveRecord>,
    #[serde(default)]
    pub built_in_guides: Vec<BuiltInGuide>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "resource", rename_all = "camelCase", deny_unknown_fields)]
pub enum Entity {
    Archive { value: Box<ArchiveRecord> },
    Project { value: Project },
    ProjectTerminal { value: ProjectTerminal },
    Manager { value: Manager },
    Session { value: Box<Session> },
    Worktree { value: Box<Worktree> },
    Pane { value: Box<Pane> },
    Machine { value: Machine },
    Team { value: Team },
    Role { value: Role },
    CliProfile { value: CliProfile },
    SkillPack { value: SkillPack },
    MachineProfile { value: MachineProfile },
    Plugin { value: Plugin },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "resource", rename_all = "camelCase", deny_unknown_fields)]
pub enum EntityKey {
    #[serde(rename_all = "camelCase")]
    Archive {
        session_id: SessionId,
    },
    Project {
        id: ProjectId,
    },
    ProjectTerminal {
        id: ProjectTerminalId,
    },
    Manager {
        id: ManagerId,
    },
    Session {
        id: SessionId,
    },
    Worktree {
        id: WorktreeId,
    },
    Pane {
        id: PaneId,
    },
    Machine {
        id: MachineId,
    },
    Team {
        id: TeamId,
    },
    Role {
        id: RoleId,
    },
    CliProfile {
        id: CliProfileId,
    },
    SkillPack {
        id: SkillPackId,
    },
    MachineProfile {
        id: MachineProfileId,
    },
    Plugin {
        id: PluginId,
    },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum VersionStatus {
    Supported,
    BelowBaseline,
    Missing,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum LoginStatus {
    LoggedIn,
    LoggedOut,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostingLogin {
    pub tool: HostingTool,
    pub host: String,
    pub status: LoginStatus,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum LoginTerminal {
    Hc {
        terminal: Terminal,
    },
    #[serde(rename_all = "camelCase")]
    DesktopLocal {
        ssh_host: String,
    },
    #[serde(rename_all = "camelCase")]
    ControlSsh {
        ssh_host: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RecoveryAction {
    OpenTerminal,
    RetryPrepare,
    Abandon,
    Resume,
    NextLevel,
    Relaunch,
    Move,
    ReturnToAutomatic,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaExhausted {
    pub resets_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SwitchReason {
    RateLimit,
    Crash,
    RepeatedFailure,
    LaunchFailed,
    RepeatedError,
    VerificationFailed,
    Manual,
    MachineMove,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackSkill {
    pub name: String,
    pub description: String,
    pub path: String,
    pub enabled: bool,
    pub conflict: Option<String>,
    pub manual_only: bool,
    pub file_count: u32,
    pub total_bytes: u64,
    pub script_paths: Vec<String>,
    pub executable_paths: Vec<String>,
    pub external_refs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum LinkStatus {
    Intact,
    Broken,
    Replaced,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportLink {
    pub original_path: String,
    pub status: LinkStatus,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ArchiveStep {
    Preflight,
    CopyFiles,
    StopManager,
    ReadConversation,
    SaveScreens,
    StopTerminals,
    CheckDirectories,
    Cleanup,
    Finalize,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum ArchiveProgress {
    NotStarted,
    Running {
        step: ArchiveStep,
    },
    #[serde(rename_all = "camelCase")]
    Blocked {
        step: ArchiveStep,
        reason: String,
        waiting_machine_id: Option<MachineId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        holders: Vec<ArchiveHolder>,
    },
    Completed {
        pending: Vec<CleanupPending>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveHolder {
    pub machine_id: MachineId,
    pub pid: u32,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveStopHolder {
    pub machine_id: MachineId,
    pub pid: u32,
    pub started: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupPending {
    pub machine_id: MachineId,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnknownTerminal {
    pub created_ms: i64,
    pub terminal: Terminal,
    pub label: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolRequirement {
    pub tool: Tool,
    pub current_version: Option<String>,
    pub minimum_version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ArchiveOutcome {
    Merged,
    ConclusionsOnly,
    Abandoned,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ArchiveVerification {
    Verified,
    Unverified,
    Legacy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ReviewVerdictKind {
    Approved,
    ChangesRequested,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryPrState {
    Open,
    Merged,
    Closed,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliveryPrRef {
    pub repository: String,
    pub number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliveryPr {
    pub repository: String,
    pub number: u64,
    pub pr_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_branch: Option<String>,
    pub state: DeliveryPrState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_status: Option<CiStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<DeliveryPrRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchivedReviewVerdict {
    pub dispatch_id: DispatchId,
    pub pane_id: PaneId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_head_sha: Option<String>,
    pub verdict: ReviewVerdictKind,
    pub recorded_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveFile {
    pub id: String,
    pub path: String,
    pub byte_size: String,
    pub copied: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Leftover {
    pub id: String,
    pub machine_id: MachineId,
    pub path: String,
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_delete: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchivedScreen {
    pub pane_id: PaneId,
    pub screen: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveRecord {
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_summary: Option<crate::board::BoardArchiveSummary>,
    pub outcome: ArchiveOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome_verification: Option<ArchiveVerification>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integration_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_prs: Option<Vec<DeliveryPr>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviews: Option<Vec<ArchivedReviewVerdict>>,
    pub files: Vec<ArchiveFile>,
    pub prs: Vec<DeliveryBranch>,
    pub leftovers: Vec<Leftover>,
    pub pending: Vec<CleanupPending>,
    pub screens: Vec<ArchivedScreen>,
    pub manager_screen: Option<String>,
    pub summary: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_ci_round_trips_and_legacy_archive_prs_stay_unchanged() {
        use serde_json::{from_value, json};

        let mut pr = json!({
            "branch":"rd/topic", "prUrl":"https://github.com/team/repo/pull/1",
            "state":"open", "headSha":null
        });
        let archive: ArchiveRecord = from_value(json!({
            "sessionId":"session:1", "outcome":"merged", "prs":[pr],
            "files":[], "leftovers":[], "pending":[], "screens":[], "summary":[]
        }))
        .unwrap();
        assert_eq!(json!(archive.prs[0]), pr);
        for status in ["running", "failed", "passed"] {
            pr["ciStatus"] = json!(status);
            let branch: DeliveryBranch = from_value(pr.clone()).unwrap();
            assert_eq!(json!(branch), pr);
        }
    }

    fn profile(cli: Cli, flags: &[&str]) -> CliProfileConfig {
        CliProfileConfig {
            name: "test".into(),
            cli,
            model: "gpt-test".into(),
            reasoning: None,
            flags: flags.iter().map(|flag| (*flag).to_owned()).collect(),
            machine_id: None,
        }
    }

    #[test]
    fn cli_session_serde_is_backward_compatible_with_missing_flags() {
        let legacy: CliSession =
            serde_json::from_str(r#"{"cli":"codex","sessionId":"old-1"}"#).unwrap();
        assert_eq!(
            legacy,
            CliSession {
                cli: Cli::Codex,
                session_id: "old-1".into(),
                flags: Vec::new(),
            }
        );
        let serialized_empty = serde_json::to_value(&legacy).unwrap();
        assert_eq!(
            serialized_empty,
            serde_json::json!({"cli": "codex", "sessionId": "old-1"})
        );
        assert!(serialized_empty.get("flags").is_none());

        let with_flags = CliSession {
            cli: Cli::Codex,
            session_id: "new-2".into(),
            flags: vec!["-p".into(), "custom".into()],
        };
        let serialized_flags = serde_json::to_value(&with_flags).unwrap();
        assert_eq!(
            serialized_flags,
            serde_json::json!({
                "cli": "codex",
                "sessionId": "new-2",
                "flags": ["-p", "custom"]
            })
        );
        let round_trip: CliSession = serde_json::from_value(serialized_flags).unwrap();
        assert_eq!(round_trip, with_flags);
    }

    #[test]
    fn cli_session_matching_checks_cli_flags_and_flag_order() {
        let empty = CliSession {
            cli: Cli::Codex,
            session_id: "s1".into(),
            flags: Vec::new(),
        };
        let custom = CliSession {
            cli: Cli::Codex,
            session_id: "s2".into(),
            flags: vec!["-p".into(), "custom".into()],
        };

        assert!(empty.matches(&Cli::Codex, &[]));
        assert!(!empty.matches(&Cli::Claude, &[]));
        assert!(!empty.matches(&Cli::Codex, &["-p".into(), "custom".into()]));

        assert!(empty.matches_profile(&profile(Cli::Codex, &[])));
        assert!(!empty.matches_profile(&profile(Cli::Claude, &[])));
        assert!(!empty.matches_profile(&profile(Cli::Codex, &["-p", "custom"])));

        assert!(custom.matches(&Cli::Codex, &["-p".into(), "custom".into()]));
        assert!(custom.matches_profile(&profile(Cli::Codex, &["-p", "custom"])));
        assert!(!custom.matches_profile(&profile(Cli::Codex, &[])));
        assert!(!custom.matches_profile(&profile(Cli::Codex, &["custom", "-p"])));
        assert!(!custom.matches_profile(&profile(Cli::Codex, &["-p", "other"])));
        assert!(!custom.matches_profile(&profile(Cli::Claude, &["-p", "custom"])));
    }
}
