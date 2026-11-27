use serde::{Deserialize, Serialize};
use std::fmt;

/// Role of a chat message at protocol and provider boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "sqlx", derive(sqlx::Type))]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "sqlx", sqlx(rename_all = "lowercase"))]
pub enum MessageRole {
    #[default]
    User,
    System,
    Assistant,
    Tool,
    Developer,
}

/// Kind of item stored in a session transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "sqlx", derive(sqlx::Type))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "sqlx", sqlx(rename_all = "snake_case"))]
pub enum EntryKind {
    #[default]
    Message,
    ToolCall,
    Annotation,
    Branch,
    #[serde(rename = "thinking_level_change")]
    #[cfg_attr(feature = "sqlx", sqlx(rename = "thinking_level_change"))]
    ThinkingLevelChange,
    #[serde(rename = "agent_change")]
    #[cfg_attr(feature = "sqlx", sqlx(rename = "agent_change"))]
    AgentChange,
    #[serde(rename = "compaction")]
    #[cfg_attr(feature = "sqlx", sqlx(rename = "compaction"))]
    Compaction,
    #[serde(rename = "label")]
    #[cfg_attr(feature = "sqlx", sqlx(rename = "label"))]
    Label,
    #[serde(rename = "session_info")]
    #[cfg_attr(feature = "sqlx", sqlx(rename = "session_info"))]
    SessionInfo,
    #[serde(rename = "branch_summary")]
    #[cfg_attr(feature = "sqlx", sqlx(rename = "branch_summary"))]
    BranchSummary,
    ModelChange,
    Other,
}

/// Whether a session currently has an active turn on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RunState {
    #[default]
    Idle,
    Running,
}

impl RunState {
    pub fn is_running(self) -> bool {
        matches!(self, Self::Running)
    }
}

impl MessageRole {
    /// Parse a persisted role value.
    ///
    /// Rows written before roles were typed may carry an empty string for
    /// entries that have no conversational role (`model_change`,
    /// `thinking_level_change`, …). Such values are not roles, so callers get
    /// `None` and decide how to recover instead of failing a whole row.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "user" => Some(Self::User),
            "system" => Some(Self::System),
            "assistant" => Some(Self::Assistant),
            "tool" => Some(Self::Tool),
            "developer" => Some(Self::Developer),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::System => "system",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
            Self::Developer => "developer",
        }
    }
}

impl fmt::Display for EntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Message => "message",
            Self::ToolCall => "tool_call",
            Self::Annotation => "annotation",
            Self::Branch => "branch",
            Self::ThinkingLevelChange => "thinking_level_change",
            Self::AgentChange => "agent_change",
            Self::Compaction => "compaction",
            Self::Label => "label",
            Self::SessionInfo => "session_info",
            Self::BranchSummary => "branch_summary",
            Self::ModelChange => "model_change",
            Self::Other => "other",
        };
        f.write_str(s)
    }
}

impl fmt::Display for MessageRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
