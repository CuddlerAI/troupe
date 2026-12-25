use crate::{
    config::*,
    conversation::{ConversationQuote, ConversationSendMode},
    domain::*,
    ids::*,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Empty {}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ById<I> {
    pub id: I,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoveRegistration<I> {
    pub id: I,
    #[serde(default)]
    pub confirm_oauth: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Update<I, C> {
    pub id: I,
    pub config: C,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewProject {
    #[serde(flatten)]
    pub config: ProjectConfig,
    #[serde(default = "use_repo_config_by_default")]
    pub use_repo_config: bool,
}

fn use_repo_config_by_default() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewManager {
    pub project_id: ProjectId,
    pub config: ManagerConfig,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewTeam {
    pub project_id: ProjectId,
    pub config: TeamConfig,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewMachine {
    pub address: MachineAddress,
    pub config: MachineConfig,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ProjectTerminalRootKind {
    Project,
    Worktree,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectTerminalRoot {
    pub id: String,
    pub kind: ProjectTerminalRootKind,
    pub label: String,
    pub machine_id: MachineId,
    pub path: String,
    pub branch: Option<String>,
    pub available: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectTerminalRoots {
    pub roots: Vec<ProjectTerminalRoot>,
    pub default_root_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectTerminalRootsParams {
    pub project_id: ProjectId,
    pub session_id: Option<SessionId>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateProjectTerminal {
    pub project_id: ProjectId,
    pub session_id: Option<SessionId>,
    pub root_id: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestartProjectTerminal {
    pub id: ProjectTerminalId,
    pub session_id: Option<SessionId>,
    pub root_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewSession {
    pub manager_id: ManagerId,
    pub name: String,
    pub team_id: Option<TeamId>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditSession {
    pub name: Option<String>,
    pub team_id: Option<TeamId>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewWorktree {
    pub session_id: SessionId,
    pub name: String,
    pub team_id: Option<TeamId>,
    pub primary_machine_id: Option<MachineId>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveRequest {
    pub id: WorktreeId,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stop_holders: Vec<ArchiveStopHolder>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditWorktree {
    pub name: String,
    pub layout: Option<Layout>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewPane {
    pub worktree_id: WorktreeId,
    pub role: Option<RoleId>,
    pub name: String,
    pub machine_id: Option<MachineId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_pane_id: Option<PaneId>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditPane {
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClosePane {
    pub id: PaneId,
    pub confirm_working: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MovePane {
    pub id: PaneId,
    pub machine_id: MachineId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationSession {
    pub session_id: SessionId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationRead {
    pub session_id: SessionId,
    pub cursor: Option<String>,
    pub limit: u16,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationSend {
    pub session_id: SessionId,
    pub text: String,
    #[serde(default)]
    pub attachment_ids: Vec<AttachmentId>,
    #[serde(default, skip_serializing_if = "ConversationSendMode::is_auto")]
    pub mode: ConversationSendMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<ConversationQuote>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationEditAndResend {
    pub session_id: SessionId,
    pub entry_id: String,
    pub text: String,
    #[serde(default)]
    #[schemars(length(max = 5))]
    pub attachment_ids: Vec<AttachmentId>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationQueueUpdate {
    pub session_id: SessionId,
    pub message_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_attachment_ids: Vec<AttachmentId>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationQueueDelete {
    pub session_id: SessionId,
    pub message_id: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationQueueReorder {
    pub session_id: SessionId,
    pub message_ids: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationQueueSteer {
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationSearchFiles {
    pub session_id: SessionId,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BeginAttachment {
    pub session_id: SessionId,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BeginAttachmentResult {
    pub attachment_id: AttachmentId,
    pub chunk_size: u32,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppendAttachment {
    pub session_id: SessionId,
    pub attachment_id: AttachmentId,
    pub offset: u64,
    pub base64: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppendAttachmentResult {
    pub received_bytes: u64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ByAttachment {
    pub session_id: SessionId,
    pub attachment_id: AttachmentId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadAttachment {
    pub session_id: SessionId,
    pub attachment_id: AttachmentId,
    pub offset: u32,
    pub limit: u32,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum InputTarget {
    #[serde(rename_all = "camelCase")]
    Manager { session_id: SessionId },
    #[serde(rename_all = "camelCase")]
    Pane { pane_id: PaneId },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwitchProfile {
    pub target: InputTarget,
    pub profile_id: CliProfileId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_offline_terminal: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Keypress {
    pub target: InputTarget,
    pub at: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Seen {
    pub target: SeenTarget,
    pub at: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptAgent {
    pub pane_id: PaneId,
    pub text: String,
    pub review: Option<ReviewTarget>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewTarget {
    pub repository: String,
    pub number: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Report {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<ReviewDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<u64>,
    pub pane_id: PaneId,
    pub result: String,
    pub files: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FailDispatch {
    pub pane_id: PaneId,
    pub dispatch_id: DispatchId,
    pub reason: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmDispatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<ReviewDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    pub pane_id: PaneId,
    pub dispatch_id: DispatchId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegisterDelivery {
    pub worktree_id: WorktreeId,
    pub pr: u64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SupersedeDelivery {
    pub worktree_id: WorktreeId,
    pub old: u64,
    pub by: u64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnswerPane {
    pub pane_id: PaneId,
    pub option: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Deliver {
    pub worktree_id: WorktreeId,
    #[schemars(length(min = 1))]
    pub files: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Wait {
    pub session_id: SessionId,
    pub after: Option<Sequence>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveTeamRole {
    pub project_id: ProjectId,
    pub team_id: TeamId,
    pub role_id: RoleId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Install {
    pub machine_id: MachineId,
    pub tools: Vec<Tool>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TerminalDecision {
    Keep,
    End,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveTerminal {
    pub created_ms: i64,
    pub terminal: Terminal,
    pub decision: TerminalDecision,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessPlugin {
    pub plugin_id: PluginId,
    pub machine_id: MachineId,
    pub cli: Cli,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncSkills {
    pub machine_id: MachineId,
    pub profile_id: MachineProfileId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PinPack {
    pub pack_id: SkillPackId,
    pub commit: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviewPackUpdate {
    pub pack_id: SkillPackId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartSkillPackImport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub source: SkillSource,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CancelSkillPackImport {
    pub id: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckPackUpdates {
    pub pack_id: SkillPackId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveFileRead {
    pub session_id: SessionId,
    pub file_id: String,
    pub offset: u32,
    pub limit: u32,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileChunk {
    pub base64: String,
    pub next_offset: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteLeftover {
    pub session_id: SessionId,
    pub leftover_id: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportSource {
    #[serde(default)]
    pub machine_id: Option<MachineId>,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportCandidate {
    pub source: ImportSource,
    pub absolute_paths: Vec<String>,
    pub link_allowed: bool,
    pub suggested_target: Option<ImportTarget>,
    pub project_fields: ProjectPrefill,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ImportTarget {
    Role {
        name: String,
    },
    #[serde(rename_all = "camelCase")]
    ProjectRules {
        project_id: ProjectId,
    },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ImportMode {
    Copy,
    Link,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyImport {
    pub source: ImportSource,
    pub target: ImportTarget,
    pub mode: ImportMode,
    pub path_replacements: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum SeenTarget {
    #[serde(rename_all = "camelCase")]
    Pane { pane_id: PaneId },
    #[serde(rename_all = "camelCase")]
    Worktree { worktree_id: WorktreeId },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlInfo {
    pub contract_version: String,
    pub control_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub import_links_problem: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control_machine_id: Option<MachineId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control_host_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(skip_deserializing)]
    pub connected_other_clients: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnnounceUpgrade {
    pub target_version: String,
    pub breaking: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientHello {
    pub client_id: String,
    pub hc_machine_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeRole {
    pub pane_id: PaneId,
    pub role_id: RoleId,
    #[serde(default)]
    pub confirm_working: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectPrefill {
    pub name: Option<String>,
    pub repository: Option<String>,
    pub integration_branch: Option<String>,
    pub hosting_url: Option<String>,
    pub tracker_url: Option<String>,
    pub worktree_root: Option<String>,
    pub prepare_command: Option<String>,
    pub cleanup_command: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeDirectoryParams {
    pub machine_id: MachineId,
    pub path: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListBranchesParams {
    pub project_id: ProjectId,
    pub machine_id: Option<MachineId>,
    pub repository: Option<String>,
    #[serde(default)]
    pub fetch: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum BranchLocation {
    Local,
    Origin,
    Both,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectBranch {
    pub name: String,
    pub location: BranchLocation,
    pub head_sha: String,
    pub committed_at: i64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BranchListResult {
    pub branches: Vec<ProjectBranch>,
    pub has_origin: bool,
    pub default_base_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synced_at: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateBranchParams {
    pub project_id: ProjectId,
    pub machine_id: Option<MachineId>,
    pub repository: Option<String>,
    pub name: String,
    pub base_ref: String,
    #[serde(default)]
    pub push: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushBranchParams {
    pub project_id: ProjectId,
    pub machine_id: Option<MachineId>,
    pub repository: Option<String>,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BranchWriteResult {
    pub created_locally: bool,
    pub pushed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectoryProbeResult {
    pub exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<DirectoryKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default)]
    pub has_dot_troupe: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dot_troupe: Option<DotTroupeSummary>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DotTroupeRoleSummary {
    pub role: String,
    pub name: Option<String>,
    pub writes_code: bool,
    pub has_global_role: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_role_id: Option<crate::ids::RoleId>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DotTroupeSummary {
    pub name: Option<String>,
    pub integration_branch: Option<String>,
    pub tracker_url: Option<String>,
    pub role_count: usize,
    pub roles: Vec<DotTroupeRoleSummary>,
    pub has_rules: bool,
    pub has_manager: bool,
    pub has_dashboard: bool,
    pub pending_commands_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListDirectoriesParams {
    pub machine_id: MachineId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectoryListResult {
    pub path: String,
    pub home: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub shortcuts: Vec<DirectoryShortcut>,
    pub entries: Vec<DirectoryEntry>,
    pub truncated: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectoryShortcut {
    pub label: String,
    pub path: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectoryEntry {
    pub name: String,
    pub path: String,
    pub kind: DirectoryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateDirectoryParams {
    pub machine_id: MachineId,
    pub parent_path: String,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangedRole {
    pub replaced_pane_id: PaneId,
    pub pane: Pane,
    pub layout: Layout,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckHostingLogin {
    pub machine_id: MachineId,
    pub github_host: Option<String>,
    pub gitlab_host: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestModelParams {
    pub machine_id: MachineId,
    pub cli: Cli,
    pub model: String,
    pub reasoning: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EffectiveSkillsParams {
    pub machine_id: MachineId,
    pub cli: Cli,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<TeamId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<RoleId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InspectSkillConflicts {
    pub machine_id: MachineId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillConflictDecision {
    pub skill: String,
    pub resolution: SkillConflictResolution,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveSkillConflicts {
    pub machine_id: MachineId,
    pub decisions: Vec<SkillConflictDecision>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestoreSkillConflictBackup {
    pub machine_id: MachineId,
    pub backup_id: String,
}
