use crate::{config::Cli, domain::Terminal, ids::*};
use schemars::{JsonSchema, r#gen::SchemaGenerator, schema::Schema};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AttachmentKind {
    Image,
    File,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationAttachment {
    pub id: AttachmentId,
    pub kind: AttachmentKind,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub remote_path: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationQuote {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    pub author: String,
    #[schemars(length(max = 2000))]
    #[serde(deserialize_with = "quote_excerpt")]
    pub excerpt: String,
}

fn quote_excerpt<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text.chars().count() > 2000 {
        return Err(serde::de::Error::custom(
            "Quoted excerpt cannot exceed 2000 characters",
        ));
    }
    Ok(text)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueuedMessage {
    pub id: String,
    pub text: String,
    pub attachments: Vec<ConversationAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<ConversationQuote>,
    pub created_at: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ConversationSendMode {
    #[default]
    Auto,
    Queue,
    Steer,
}

impl ConversationSendMode {
    pub(crate) fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum FileSuggestionKind {
    File,
    Directory,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileSuggestion {
    pub path: String,
    pub kind: FileSuggestionKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationFiles {
    pub files: Vec<FileSuggestion>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Divider {
    Handoff,
    Compaction,
    Reconnect,
    NewSession,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ToolKind {
    Read,
    Edit,
    Search,
    Command,
    Web,
    Subagent,
    Plan,
    Mcp,
    Other,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SlashCommandSuggestion {
    pub name: String,
    pub description: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SkillSuggestionSource {
    Pack,
    User,
    Project,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSuggestion {
    pub name: String,
    pub description: String,
    pub source: SkillSuggestionSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationSuggestions {
    pub cli: Option<Cli>,
    pub commands: Vec<SlashCommandSuggestion>,
    pub skills: Vec<SkillSuggestion>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ConversationContent {
    User {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<ConversationAttachment>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quote: Option<ConversationQuote>,
    },
    Manager {
        text: String,
        options: Vec<String>,
    },
    HcNotice {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    RoleReport {
        pane_id: PaneId,
        text: String,
        file_ids: Vec<String>,
    },
    Forwarded {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    WorktreeStarted {
        worktree_id: WorktreeId,
    },
    #[serde(rename_all = "camelCase")]
    Command {
        step_id: String,
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_kind: Option<ToolKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        running: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        failed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finished_at: Option<String>,
        head: String,
        tail: Option<String>,
        truncated: bool,
        omitted_bytes: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        interrupted: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        not_executed: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        background: bool,
    },
    #[serde(rename_all = "camelCase")]
    Thought {
        step_id: String,
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Progress {
        step_id: String,
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Subagent {
        step_id: String,
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    SubagentResult {
        step_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        head: String,
        tail: Option<String>,
        truncated: bool,
        omitted_bytes: u32,
    },
    Divider {
        reason: Divider,
    },
    #[serde(rename_all = "camelCase")]
    Prompt {
        prompt_kind: PromptKind,
        text: String,
        options: Vec<String>,
        action: PromptAction,
    },
    #[serde(rename_all = "camelCase")]
    SkillsUnavailable {
        pane_id: PaneId,
        role_id: RoleId,
        skills: Vec<UnavailableSkill>,
    },
    #[serde(rename_all = "camelCase")]
    ManagerAnswered {
        pane_id: PaneId,
        prompt: String,
        option: String,
    },
    Unrecognized {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SkillUnavailableReason {
    PackDeleted,
    NotInPack,
    Disabled,
    NotOnMachine,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnavailableSkill {
    pub pack_id: SkillPackId,
    pub skill: String,
    pub reason: SkillUnavailableReason,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationEntry {
    pub id: String,
    pub session_id: SessionId,
    pub created_at: String,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_duration_ms: Option<u64>,
    pub content: ConversationContent,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationPage {
    pub entries: Vec<ConversationEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_entries: Option<u32>,
    #[serde(deserialize_with = "deserialize_required_nullable_string")]
    #[schemars(schema_with = "required_nullable_string")]
    pub next_cursor: Option<String>,
}

pub(crate) fn deserialize_required_nullable_string<'de, D>(
    deserializer: D,
) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}

pub(crate) fn required_nullable_string(generator: &mut SchemaGenerator) -> Schema {
    <Option<String>>::json_schema(generator)
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PromptAction {
    OpenTerminal { terminal: Terminal },
    SendText,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PromptKind {
    Question,
    Permission,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub enum ConversationDownload {
    Paged { cursor: String },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ConversationReadResult {
    Inline(ConversationPage),
    Download(ConversationDownload),
}
