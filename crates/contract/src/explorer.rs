use crate::{
    conversation::FileSuggestion,
    ids::{MachineId, SessionId},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerSession {
    pub session_id: SessionId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ExplorerRootKind {
    Project,
    Agent,
    Session,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerRoot {
    pub id: String,
    pub label: String,
    pub kind: ExplorerRootKind,
    pub path: String,
    pub machine_id: Option<MachineId>,
    pub branch: Option<String>,
    pub available: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerRoots {
    pub roots: Vec<ExplorerRoot>,
    pub default_root_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerList {
    pub session_id: SessionId,
    pub root_id: Option<String>,
    pub path: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ExplorerEntryKind {
    Directory,
    File,
    Symlink,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerEntry {
    pub name: String,
    pub path: String,
    pub kind: ExplorerEntryKind,
    pub size_bytes: Option<u64>,
    pub hidden: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerListResult {
    pub root_id: String,
    pub path: String,
    pub entries: Vec<ExplorerEntry>,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ExplorerSearchMode {
    Names,
    Contents,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerSearch {
    pub session_id: SessionId,
    pub root_id: Option<String>,
    pub mode: ExplorerSearchMode,
    pub query: String,
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerContentMatch {
    pub path: String,
    pub line: u32,
    pub column: u32,
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerSearchResult {
    pub root_id: String,
    pub mode: ExplorerSearchMode,
    pub query: String,
    pub files: Vec<FileSuggestion>,
    pub matches: Vec<ExplorerContentMatch>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerReadFile {
    pub session_id: SessionId,
    pub root_id: Option<String>,
    pub path: String,
    pub max_bytes: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerFileContent {
    pub root_id: String,
    pub path: String,
    pub size_bytes: u64,
    pub binary: bool,
    pub truncated: bool,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_mime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_base64: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplorerResolvePath {
    pub session_id: SessionId,
    pub target: String,
    pub base_root_id: Option<String>,
    pub base_path: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum ExplorerResolvedPath {
    #[serde(rename_all = "camelCase")]
    File {
        root_id: String,
        path: String,
        display_path: String,
        machine_id: Option<MachineId>,
    },
    #[serde(rename_all = "camelCase")]
    Directory {
        root_id: String,
        path: String,
        display_path: String,
        machine_id: Option<MachineId>,
    },
    #[serde(rename_all = "camelCase")]
    ArchiveFile {
        file_id: String,
        path: String,
        size_bytes: u64,
    },
    #[serde(rename_all = "camelCase")]
    ArchivedUnavailable { path: String, reason: String },
    #[serde(rename_all = "camelCase")]
    Offline {
        root_id: String,
        path: String,
        display_path: String,
        machine_id: Option<MachineId>,
    },
    #[serde(rename_all = "camelCase")]
    Missing {
        root_id: Option<String>,
        path: String,
        display_path: String,
    },
    #[serde(rename_all = "camelCase")]
    OutsideRoots { path: String },
}
