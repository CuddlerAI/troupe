use crate::{
    conversation::{
        ConversationEntry, deserialize_required_nullable_string, required_nullable_string,
    },
    domain::*,
    ids::*,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
pub enum Change {
    Upsert { entity: Box<Entity> },
    Delete { key: EntityKey },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum NoticeReason {
    Blocked,
    Exit,
    Stalled,
    TurnCompleted,
    Interrupted,
    Handoff,
    LevelChanged {
        target: crate::params::InputTarget,
        from: CliProfileId,
        to: CliProfileId,
        cause: SwitchReason,
    },
    Archive,
    Error,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Event {
    #[serde(rename_all = "camelCase")]
    ProjectBoardChanged {
        project_id: ProjectId,
        revision: u64,
    },
    #[serde(rename_all = "camelCase")]
    ProjectCollectorApprovalChanged {
        project_id: ProjectId,
        widget_id: String,
    },
    #[serde(rename_all = "camelCase")]
    ProjectWidgetSnapshotChanged {
        project_id: ProjectId,
        widget_id: String,
    },
    #[serde(rename_all = "camelCase")]
    BoardChanged {
        session_id: SessionId,
        rev: Sequence,
        summary: crate::board::BoardSummary,
    },
    UnrecognizedTerminalsChanged {
        terminals: Vec<UnknownTerminal>,
    },
    SkillPackImportsChanged {
        imports: Vec<SkillPackImport>,
    },
    DomainChanged {
        change: Change,
    },
    #[serde(rename_all = "camelCase")]
    PaneStateChanged {
        pane_id: PaneId,
        state: PaneState,
    },
    ConversationAppended {
        entry: ConversationEntry,
    },
    #[serde(rename_all = "camelCase")]
    ConversationRewound {
        session_id: SessionId,
        before_entry_id: String,
    },
    #[serde(rename_all = "camelCase")]
    Notification {
        reason: NoticeReason,
        session_id: Option<SessionId>,
        pane_id: Option<PaneId>,
        message: String,
    },
    #[serde(rename_all = "camelCase")]
    MachineConnection {
        machine_id: MachineId,
        status: Connection,
    },
    ImportLinksProblemChanged {
        #[serde(deserialize_with = "deserialize_required_nullable_string")]
        #[schemars(schema_with = "required_nullable_string")]
        problem: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    ControlMachineChanged {
        control_machine_id: Option<MachineId>,
    },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventRecord {
    pub sequence: Sequence,
    pub event: Event,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub enum ResumeData {
    Delta {
        latest: Sequence,
        #[serde(rename = "importLinksProblem", skip_serializing_if = "Option::is_none")]
        import_links_problem: Option<String>,
        #[serde(rename = "controlMachineId", skip_serializing_if = "Option::is_none")]
        control_machine_id: Option<MachineId>,
        events: Vec<EventRecord>,
    },
    Snapshot {
        latest: Sequence,
        #[serde(rename = "importLinksProblem", skip_serializing_if = "Option::is_none")]
        import_links_problem: Option<String>,
        #[serde(rename = "controlMachineId", skip_serializing_if = "Option::is_none")]
        control_machine_id: Option<MachineId>,
        snapshot: Box<Snapshot>,
    },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Resume {
    pub last_sequence: Option<Sequence>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub enum ResumeDownload {
    Paged { latest: Sequence, cursor: String },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ResumeResult {
    Inline(ResumeData),
    Download(ResumeDownload),
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResumeCursor {
    pub cursor: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResumePage {
    #[schemars(
        length(max = 4_194_304),
        description = "A base64-encoded slice of an immutable UTF-8 JSON download (up to 3 MiB raw)."
    )]
    pub base64: String,
    #[serde(deserialize_with = "deserialize_required_nullable_string")]
    #[schemars(schema_with = "required_nullable_string")]
    pub next_cursor: Option<String>,
}
