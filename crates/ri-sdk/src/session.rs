//! Session management for ri coding agent
//!
//! Implements the Pi-style session tree architecture over the SQLite-backed
//! session store, supporting branching, compaction, and context restoration.
use crate::message::EntryKind;

pub use crate::message::MessageRole;
use crate::tool::{ArtifactEvidence, ToolPresentation};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

// Filename for the most-recent-session cache file.
// ============================================================================
// Session Entry Types
// ============================================================================

/// LLM Chat message wrapper
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessageWrapper {
    pub role: MessageRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_blocks: Option<Vec<crate::content::ContentBlock>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallWrapper>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_presentation: Option<ToolPresentation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_success: Option<bool>,
}

impl ChatMessageWrapper {
    pub fn new(role: MessageRole, content: Option<String>) -> Self {
        Self {
            role,
            content,
            content_blocks: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning: None,
            tool_presentation: None,
            tool_success: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::new(MessageRole::User, Some(content.into()))
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(MessageRole::Assistant, Some(content.into()))
    }

    pub fn assistant_with_reasoning(
        content: impl Into<String>,
        reasoning: impl Into<String>,
    ) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: Some(content.into()),
            content_blocks: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning: Some(reasoning.into()),
            tool_presentation: None,
            tool_success: None,
        }
    }

    pub fn tool(tool_call_id: &str, content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Tool,
            content: Some(content.into()),
            content_blocks: None,
            tool_calls: None,
            tool_call_id: Some(tool_call_id.to_string()),
            reasoning: None,
            tool_presentation: None,
            tool_success: None,
        }
    }

    pub fn tool_with_presentation(
        tool_call_id: &str,
        content: impl Into<String>,
        presentation: Option<ToolPresentation>,
        success: bool,
    ) -> Self {
        let mut message = Self::tool(tool_call_id, content);
        message.tool_presentation = presentation;
        message.tool_success = Some(success);
        message
    }

    pub fn with_tool_calls(mut self, calls: Vec<ToolCallWrapper>) -> Self {
        self.tool_calls = Some(calls);
        self
    }
}

/// Tool call wrapper
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallWrapper {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// Message entry (user/assistant/tool)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum MessageEntry {
    #[serde(rename = "message")]
    Message {
        id: String,
        #[serde(rename = "parentId")]
        parent_id: String,
        timestamp: DateTime<Utc>,
        message: ChatMessageWrapper,
    },
}

impl MessageEntry {
    pub fn new(
        id: impl Into<String>,
        parent_id: impl Into<String>,
        message: ChatMessageWrapper,
    ) -> Self {
        Self::Message {
            id: id.into(),
            parent_id: parent_id.into(),
            timestamp: Utc::now(),
            message,
        }
    }
}

/// Thinking level change entry
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThinkingLevelChangeEntry {
    #[serde(rename = "type")]
    pub entry_type: EntryKind,
    pub id: String,
    #[serde(rename = "parentId")]
    pub parent_id: String,
    pub timestamp: DateTime<Utc>,
    #[serde(rename = "thinkingLevel")]
    pub thinking_level: String,
}

impl ThinkingLevelChangeEntry {
    pub fn new(
        id: impl Into<String>,
        parent_id: impl Into<String>,
        thinking_level: impl Into<String>,
    ) -> Self {
        Self {
            entry_type: EntryKind::ThinkingLevelChange,
            id: id.into(),
            parent_id: parent_id.into(),
            timestamp: Utc::now(),
            thinking_level: thinking_level.into(),
        }
    }
}

/// Model change entry
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelChangeEntry {
    #[serde(rename = "type")]
    pub entry_type: EntryKind,
    pub id: String,
    #[serde(rename = "parentId")]
    pub parent_id: String,
    pub timestamp: DateTime<Utc>,
    pub provider: String,
    #[serde(rename = "modelId")]
    pub model_id: String,
}

impl ModelChangeEntry {
    pub fn new(
        id: impl Into<String>,
        parent_id: impl Into<String>,
        provider: impl Into<String>,
        model_id: impl Into<String>,
    ) -> Self {
        Self {
            entry_type: EntryKind::ModelChange,
            id: id.into(),
            parent_id: parent_id.into(),
            timestamp: Utc::now(),
            provider: provider.into(),
            model_id: model_id.into(),
        }
    }
}

/// Agent change entry
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentChangeEntry {
    #[serde(rename = "type")]
    pub entry_type: EntryKind,
    pub id: String,
    #[serde(rename = "parentId")]
    pub parent_id: String,
    pub timestamp: DateTime<Utc>,
    #[serde(rename = "agentId")]
    pub agent_id: String,
}

impl AgentChangeEntry {
    pub fn new(
        id: impl Into<String>,
        parent_id: impl Into<String>,
        agent_id: impl Into<String>,
    ) -> Self {
        Self {
            entry_type: EntryKind::AgentChange,
            id: id.into(),
            parent_id: parent_id.into(),
            timestamp: Utc::now(),
            agent_id: agent_id.into(),
        }
    }
}

/// Compaction entry (for long sessions)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionEntry {
    #[serde(rename = "type")]
    pub entry_type: EntryKind,
    pub id: String,
    #[serde(rename = "parentId")]
    pub parent_id: String,
    pub timestamp: DateTime<Utc>,
    pub summary: String,
    /// Last entry folded into `summary`.
    ///
    /// The branch keeps every entry; prompts are rebuilt from this compaction
    /// entry onward (its children), which is exactly the range written after
    /// the boundary. Named `firstKeptEntryId` on the wire for compatibility.
    #[serde(rename = "firstKeptEntryId")]
    pub first_kept_entry_id: String,
    #[serde(rename = "tokensBefore")]
    pub tokens_before: u32,
}

impl CompactionEntry {
    pub fn new(
        id: impl Into<String>,
        parent_id: impl Into<String>,
        summary: impl Into<String>,
        first_kept_entry_id: impl Into<String>,
        tokens_before: u32,
    ) -> Self {
        Self {
            entry_type: EntryKind::Compaction,
            id: id.into(),
            parent_id: parent_id.into(),
            timestamp: Utc::now(),
            summary: summary.into(),
            first_kept_entry_id: first_kept_entry_id.into(),
            tokens_before,
        }
    }
}

/// Label entry (bookmarking)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LabelEntry {
    #[serde(rename = "type")]
    pub entry_type: EntryKind,
    pub id: String,
    #[serde(rename = "parentId")]
    pub parent_id: String,
    pub timestamp: DateTime<Utc>,
    #[serde(rename = "targetId")]
    pub target_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl LabelEntry {
    pub fn new(
        id: impl Into<String>,
        parent_id: impl Into<String>,
        target_id: impl Into<String>,
        label: Option<String>,
    ) -> Self {
        Self {
            entry_type: EntryKind::Label,
            id: id.into(),
            parent_id: parent_id.into(),
            timestamp: Utc::now(),
            target_id: target_id.into(),
            label,
        }
    }
}

/// Session info entry (user-defined name)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfoEntry {
    #[serde(rename = "type")]
    pub entry_type: EntryKind,
    pub id: String,
    #[serde(rename = "parentId")]
    pub parent_id: String,
    pub timestamp: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl SessionInfoEntry {
    pub fn new(id: impl Into<String>, parent_id: impl Into<String>, name: Option<String>) -> Self {
        Self {
            entry_type: EntryKind::SessionInfo,
            id: id.into(),
            parent_id: parent_id.into(),
            timestamp: Utc::now(),
            name,
        }
    }
}

/// Branch summary entry - records that a branch was explored
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchSummaryEntry {
    #[serde(rename = "type")]
    pub entry_type: EntryKind,
    pub id: String,
    #[serde(rename = "parentId")]
    pub parent_id: String,
    pub timestamp: DateTime<Utc>,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_count: Option<usize>,
}

impl BranchSummaryEntry {
    pub fn new(
        id: impl Into<String>,
        parent_id: impl Into<String>,
        summary: impl Into<String>,
        branch_session_id: Option<String>,
        message_count: Option<usize>,
    ) -> Self {
        Self {
            entry_type: EntryKind::BranchSummary,
            id: id.into(),
            parent_id: parent_id.into(),
            timestamp: Utc::now(),
            summary: summary.into(),
            branch_session_id,
            message_count,
        }
    }
}

/// Any session entry
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
#[allow(clippy::large_enum_variant)]
pub enum SessionEntry {
    Message(MessageEntry),
    ThinkingLevelChange(ThinkingLevelChangeEntry),
    ModelChange(ModelChangeEntry),
    AgentChange(AgentChangeEntry),
    Compaction(CompactionEntry),
    Label(LabelEntry),
    SessionInfo(SessionInfoEntry),
    BranchSummary(BranchSummaryEntry),
}

impl SessionEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::Message(m) => m.id(),
            Self::ThinkingLevelChange(m) => &m.id,
            Self::ModelChange(m) => &m.id,
            Self::AgentChange(m) => &m.id,
            Self::Compaction(m) => &m.id,
            Self::Label(m) => &m.id,
            Self::SessionInfo(m) => &m.id,
            Self::BranchSummary(m) => &m.id,
        }
    }

    pub fn parent_id(&self) -> &str {
        match self {
            Self::Message(m) => m.parent_id(),
            Self::ThinkingLevelChange(m) => &m.parent_id,
            Self::ModelChange(m) => &m.parent_id,
            Self::AgentChange(m) => &m.parent_id,
            Self::Compaction(m) => &m.parent_id,
            Self::Label(m) => &m.parent_id,
            Self::SessionInfo(m) => &m.parent_id,
            Self::BranchSummary(m) => &m.parent_id,
        }
    }

    pub fn timestamp(&self) -> DateTime<Utc> {
        match self {
            Self::Message(m) => m.timestamp(),
            Self::ThinkingLevelChange(m) => m.timestamp,
            Self::ModelChange(m) => m.timestamp,
            Self::AgentChange(m) => m.timestamp,
            Self::Compaction(m) => m.timestamp,
            Self::Label(m) => m.timestamp,
            Self::SessionInfo(m) => m.timestamp,
            Self::BranchSummary(m) => m.timestamp,
        }
    }
}

impl MessageEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::Message { id, .. } => id,
        }
    }

    pub fn parent_id(&self) -> &str {
        match self {
            Self::Message { parent_id, .. } => parent_id,
        }
    }

    pub fn timestamp(&self) -> DateTime<Utc> {
        match self {
            Self::Message { timestamp, .. } => *timestamp,
        }
    }

    pub fn message(&self) -> &ChatMessageWrapper {
        match self {
            Self::Message { message, .. } => message,
        }
    }
}

/// Session context for LLM
#[derive(Debug, Clone)]
pub struct SessionContext {
    pub messages: Vec<ChatMessageWrapper>,
    pub entry_ids: Vec<String>,
    /// Parallel to `messages`: RFC3339 timestamp of when each entry was
    /// originally created, so history replay can preserve the original time
    /// instead of having the client re-stamp with `Date.now()`.
    pub timestamps: Vec<String>,
    pub thinking_level: String,
    pub model: Option<ModelInfo>,
    pub panel_state: PanelState,
}

/// Persisted panel state for session isolation (artifact, PDF, browser)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PanelState {
    /// Current artifact being viewed/edited
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ArtifactState>,
    /// Current PDF panel with filled fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_panel: Option<PdfPanelState>,
    /// Current browser panel URL + title
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_panel: Option<BrowserPanelState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactState {
    pub title: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Vec<ArtifactEvidence>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfPanelState {
    pub path: String,
    pub fields: Vec<PdfFieldState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfFieldState {
    pub name: String,
    pub value: String,
    /// AcroForm field type. Optional for panel states saved by older clients.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserPanelState {
    pub url: String,
    pub title: String,
}

/// A single version snapshot of an artifact, stored in the DB for undo/redo.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactVersion {
    pub id: i64,
    pub session_id: String,
    pub title: String,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct ModelInfo {
    pub provider: String,
    pub model_id: String,
}

/// Session info for listing
#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub path: String,
    pub id: String,
    pub cwd: String,
    pub name: Option<String>,
    pub parent_session_path: Option<String>,
    pub created: DateTime<Utc>,
    pub modified: DateTime<Utc>,
    pub message_count: usize,
    pub first_message: String,
}

// ============================================================================
// Session Manager
// ============================================================================
