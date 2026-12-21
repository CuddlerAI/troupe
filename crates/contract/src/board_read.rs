use crate::{
    board::{BoardArchiveSummary, BoardEvent, BoardItem, BoardSummary},
    ids::{Sequence, SessionId},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub enum BoardRead {
    #[serde(rename_all = "camelCase")]
    Summary { session_id: SessionId },
    #[serde(rename_all = "camelCase")]
    Current {
        session_id: SessionId,
        limit: Option<u16>,
    },
    #[serde(rename_all = "camelCase")]
    Events {
        session_id: SessionId,
        after_rev: Option<Sequence>,
        through_rev: Option<Sequence>,
        item_id: Option<String>,
        cursor: Option<String>,
        limit: Option<u16>,
    },
}

impl BoardRead {
    pub fn session_id(&self) -> &SessionId {
        match self {
            Self::Summary { session_id }
            | Self::Current { session_id, .. }
            | Self::Events { session_id, .. } => session_id,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoardCurrent {
    pub rev: Sequence,
    #[schemars(
        description = "Replay retained events strictly after this baseline. Equal to rev once pruned."
    )]
    pub baseline_rev: Sequence,
    pub events_pruned: bool,
    pub items: Vec<BoardItem>,
    pub summary: BoardSummary,
    pub events: Vec<BoardEvent>,
    #[schemars(
        description = "Use events mode with this cursor to read the preceding history in ascending order."
    )]
    #[serde(deserialize_with = "crate::conversation::deserialize_required_nullable_string")]
    #[schemars(schema_with = "crate::conversation::required_nullable_string")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_summary: Option<BoardArchiveSummary>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub enum BoardReadResult {
    #[serde(rename_all = "camelCase")]
    Summary {
        rev: Sequence,
        summary: BoardSummary,
    },
    Current(Box<BoardCurrent>),
    #[serde(rename_all = "camelCase")]
    Events {
        through_rev: Sequence,
        events_pruned: bool,
        events: Vec<BoardEvent>,
        #[serde(deserialize_with = "crate::conversation::deserialize_required_nullable_string")]
        #[schemars(schema_with = "crate::conversation::required_nullable_string")]
        next_cursor: Option<String>,
    },
    Paged {
        cursor: String,
    },
}
