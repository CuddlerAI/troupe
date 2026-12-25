use crate::ids::{DispatchId, PaneId, RoleId, Sequence, SessionId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BoardEventKind {
    ItemCreated,
    ItemUpdated,
    ItemLinked,
    ItemClosed,
    WorktreeStarted,
    DispatchPending,
    Dispatched,
    DispatchUncertain,
    Blocked,
    Unblocked,
    AnswerSent,
    AnswerUncertain,
    HandoffStarted,
    HandoffCompleted,
    HandoffFailed,
    Reported,
    ReviewAccepted,
    ReportAccepted,
    ReviewApproved,
    ReviewChangesRequested,
    ReworkRequested,
    PrUpdated,
    Delivered,
    Archived,
    Abandoned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BoardItemState {
    Planned,
    InProgress,
    Blocked,
    Done,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BoardLinkKind {
    Ticket,
    Pr,
    Report,
    Doc,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardLink {
    pub provider: String,
    pub external_id: String,
    pub label: String,
    pub url: String,
    pub kind: BoardLinkKind,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkItem {
    pub session_id: SessionId,
    pub item_id: String,
    pub url: String,
    pub kind: Option<BoardLinkKind>,
    pub provider: Option<String>,
    pub external_id: Option<String>,
    pub label: Option<String>,
    pub expected_version: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnlinkItem {
    pub session_id: SessionId,
    pub item_id: String,
    pub url: String,
    pub expected_version: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardItemMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardItem {
    pub session_id: SessionId,
    pub item_id: String,
    pub position: u32,
    pub title: String,
    pub state: BoardItemState,
    pub version: u32,
    #[schemars(length(max = 32))]
    pub links: Vec<BoardLink>,
    pub meta: BoardItemMeta,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BoardReferenceKind {
    TextSummary,
    ArtifactRef,
    ConversationEntry,
    Ticket,
    Pr,
    CommitSha,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardReference {
    pub kind: BoardReferenceKind,
    pub label: String,
    pub source: String,
    pub available: bool,
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum BoardBinding {
    Exact,
    Ambiguous { candidates: Vec<DispatchId> },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardFact {
    pub kind: BoardEventKind,
    pub title: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub item_id: Option<String>,
    pub dispatch_id: Option<DispatchId>,
    pub previous_dispatch_id: Option<DispatchId>,
    pub binding: Option<BoardBinding>,
    pub packet: Option<String>,
    pub inputs: Vec<BoardReference>,
    pub outputs: Vec<BoardReference>,
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_after: Option<BoardItem>,
}

impl BoardFact {
    pub fn new(kind: BoardEventKind, title: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            from: None,
            to: None,
            item_id: None,
            dispatch_id: None,
            previous_dispatch_id: None,
            binding: None,
            packet: None,
            inputs: Vec::new(),
            outputs: Vec::new(),
            detail: None,
            item_after: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardEvent {
    pub session_id: SessionId,
    pub rev: Sequence,
    pub recorded_at: String,
    #[serde(flatten)]
    pub fact: BoardFact,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardSummary {
    pub latest_kind: Option<BoardEventKind>,
    pub latest_title: String,
    pub done_count: u32,
    pub total_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_actor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_actor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packet_label: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BoardRoleState {
    Idle,
    Working,
    Done,
    Blocked,
    Unknown,
    Switching,
    Closed,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardRoleFinalState {
    pub pane_id: PaneId,
    pub role_id: RoleId,
    pub state: BoardRoleState,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardMilestone {
    pub rev: Sequence,
    pub kind: BoardEventKind,
    pub title: String,
    pub recorded_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardArchiveSummary {
    pub final_rev: Sequence,
    pub archived_at: String,
    pub events_pruned: bool,
    pub role_final_states: Vec<BoardRoleFinalState>,
    pub key_milestones: Vec<BoardMilestone>,
    pub summary: BoardSummary,
}
