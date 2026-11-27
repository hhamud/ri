//! Session entry types and the SQLite row mapping that persists them.
//!
//! Split out of `ri-session` so that the persisted-shape types can be
//! depended on without pulling in the `SessionManager` implementation.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use ri_sdk::session::*;

/// Model-facing conversation rebuilt from the latest compaction.
#[derive(Debug, Clone, Default)]
pub struct ModelContext {
    /// Summary replacing every folded step, if the session has compacted.
    pub summary: Option<CompactionSummary>,
    /// Messages written after the compaction entry (the live tail).
    pub messages: Vec<ChatMessageWrapper>,
}

/// A compaction summary carried out of the session log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionSummary {
    pub text: String,
    pub entry_id: String,
    pub tokens_before: u32,
}

/// Failure to persist a session mutation.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("session database operation failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("session contains too many entries")]
    TooManyEntries,
}

// ============================================================================
// DB helper types and conversions
// ============================================================================

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DbEntryRow {
    pub entry_id: String,
    pub parent_id: String,
    #[sqlx(rename = "entry_type")]
    pub entry_type: String,
    /// Persisted rows are read as strings and parsed at the boundary: legacy
    /// rows for entries without a conversational role store an empty value,
    /// and a single one of those must not fail the whole history load.
    pub role: String,
    pub content: String,
    #[sqlx(rename = "tool_calls")]
    pub tool_calls_json: Option<String>,
    pub tool_call_id: Option<String>,
    pub reasoning: Option<String>,
    #[sqlx(rename = "tool_presentation")]
    pub tool_presentation_json: Option<String>,
    pub tool_success: Option<bool>,
    #[sqlx(rename = "content_blocks")]
    pub content_blocks_json: Option<String>,
    pub label: Option<String>,
    pub thinking_level: Option<String>,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    pub agent_id: Option<String>,
    pub summary: Option<String>,
    pub branch_session_id: Option<String>,
    pub message_count: Option<i64>,
    pub name: Option<String>,
    #[allow(dead_code)]
    pub entry_index: i64,
}

#[derive(Debug, Clone)]
pub struct DbInsertRow {
    pub entry_id: String,
    pub parent_id: String,
    pub entry_type: String,
    pub role: ri_sdk::message::MessageRole,
    pub content: String,
    pub tool_calls_json: Option<String>,
    pub tool_call_id: Option<String>,
    pub reasoning: Option<String>,
    pub tool_presentation_json: Option<String>,
    pub tool_success: Option<bool>,
    pub content_blocks_json: Option<String>,
    pub label: Option<String>,
    pub thinking_level: Option<String>,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    pub agent_id: Option<String>,
    pub summary: Option<String>,
    pub branch_session_id: Option<String>,
    pub message_count: Option<i64>,
    pub name: Option<String>,
}

pub fn db_row_from_entry(entry: &SessionEntry, _idx: i64) -> DbInsertRow {
    match entry {
        SessionEntry::Message(msg) => {
            let wrapper = msg.message();
            DbInsertRow {
                entry_id: msg.id().to_string(),
                parent_id: msg.parent_id().to_string(),
                entry_type: ri_sdk::message::EntryKind::Message.to_string(),
                role: wrapper.role,
                content: wrapper.content.clone().unwrap_or_default(),
                tool_calls_json: wrapper
                    .tool_calls
                    .as_ref()
                    .and_then(|tc| serde_json::to_string(tc).ok()),
                tool_call_id: wrapper.tool_call_id.clone(),
                reasoning: wrapper.reasoning.clone(),
                tool_presentation_json: wrapper
                    .tool_presentation
                    .as_ref()
                    .and_then(|tp| serde_json::to_string(tp).ok()),
                tool_success: wrapper.tool_success,
                content_blocks_json: wrapper
                    .content_blocks
                    .as_ref()
                    .and_then(|b| serde_json::to_string(b).ok()),
                label: None,
                thinking_level: None,
                provider: None,
                model_id: None,
                agent_id: None,
                summary: None,
                branch_session_id: None,
                message_count: None,
                name: None,
            }
        }
        SessionEntry::ThinkingLevelChange(e) => DbInsertRow {
            entry_id: e.id.clone(),
            parent_id: e.parent_id.clone(),
            entry_type: ri_sdk::message::EntryKind::ThinkingLevelChange.to_string(),
            thinking_level: Some(e.thinking_level.clone()),
            role: ri_sdk::message::MessageRole::default(),
            content: String::new(),
            tool_calls_json: None,
            tool_call_id: None,
            reasoning: None,
            tool_presentation_json: None,
            tool_success: None,
            content_blocks_json: None,
            label: None,
            provider: None,
            model_id: None,
            agent_id: None,
            summary: None,
            branch_session_id: None,
            message_count: None,
            name: None,
        },
        SessionEntry::ModelChange(e) => DbInsertRow {
            entry_id: e.id.clone(),
            parent_id: e.parent_id.clone(),
            entry_type: ri_sdk::message::EntryKind::ModelChange.to_string(),
            provider: Some(e.provider.clone()),
            model_id: Some(e.model_id.clone()),
            role: ri_sdk::message::MessageRole::default(),
            content: String::new(),
            tool_calls_json: None,
            tool_call_id: None,
            reasoning: None,
            tool_presentation_json: None,
            tool_success: None,
            content_blocks_json: None,
            label: None,
            thinking_level: None,
            agent_id: None,
            summary: None,
            branch_session_id: None,
            message_count: None,
            name: None,
        },
        SessionEntry::AgentChange(e) => DbInsertRow {
            entry_id: e.id.clone(),
            parent_id: e.parent_id.clone(),
            entry_type: ri_sdk::message::EntryKind::AgentChange.to_string(),
            agent_id: Some(e.agent_id.clone()),
            role: ri_sdk::message::MessageRole::default(),
            content: String::new(),
            tool_calls_json: None,
            tool_call_id: None,
            reasoning: None,
            tool_presentation_json: None,
            tool_success: None,
            content_blocks_json: None,
            label: None,
            thinking_level: None,
            provider: None,
            model_id: None,
            summary: None,
            branch_session_id: None,
            message_count: None,
            name: None,
        },
        SessionEntry::Label(e) => DbInsertRow {
            entry_id: e.id.clone(),
            parent_id: e.parent_id.clone(),
            entry_type: ri_sdk::message::EntryKind::Label.to_string(),
            label: e.label.clone(),
            role: ri_sdk::message::MessageRole::default(),
            content: e.target_id.clone(),
            tool_calls_json: None,
            tool_call_id: None,
            reasoning: None,
            tool_presentation_json: None,
            tool_success: None,
            content_blocks_json: None,
            thinking_level: None,
            provider: None,
            model_id: None,
            agent_id: None,
            summary: None,
            branch_session_id: None,
            message_count: None,
            name: None,
        },
        SessionEntry::SessionInfo(e) => DbInsertRow {
            entry_id: e.id.clone(),
            parent_id: e.parent_id.clone(),
            entry_type: ri_sdk::message::EntryKind::SessionInfo.to_string(),
            name: e.name.clone(),
            role: ri_sdk::message::MessageRole::default(),
            content: String::new(),
            tool_calls_json: None,
            tool_call_id: None,
            reasoning: None,
            tool_presentation_json: None,
            tool_success: None,
            content_blocks_json: None,
            label: None,
            thinking_level: None,
            provider: None,
            model_id: None,
            agent_id: None,
            summary: None,
            branch_session_id: None,
            message_count: None,
        },
        SessionEntry::BranchSummary(e) => DbInsertRow {
            entry_id: e.id.clone(),
            parent_id: e.parent_id.clone(),
            entry_type: ri_sdk::message::EntryKind::BranchSummary.to_string(),
            summary: Some(e.summary.clone()),
            branch_session_id: e.branch_session_id.clone(),
            message_count: e.message_count.map(|c| c as i64),
            role: ri_sdk::message::MessageRole::default(),
            content: String::new(),
            tool_calls_json: None,
            tool_call_id: None,
            reasoning: None,
            tool_presentation_json: None,
            tool_success: None,
            content_blocks_json: None,
            label: None,
            thinking_level: None,
            provider: None,
            model_id: None,
            agent_id: None,
            name: None,
        },
        SessionEntry::Compaction(e) => DbInsertRow {
            entry_id: e.id.clone(),
            parent_id: e.parent_id.clone(),
            entry_type: ri_sdk::message::EntryKind::Compaction.to_string(),
            summary: Some(e.summary.clone()),
            message_count: Some(e.tokens_before as i64),
            role: ri_sdk::message::MessageRole::default(),
            content: e.first_kept_entry_id.clone(),
            tool_calls_json: None,
            tool_call_id: None,
            reasoning: None,
            tool_presentation_json: None,
            tool_success: None,
            content_blocks_json: None,
            label: None,
            thinking_level: None,
            provider: None,
            model_id: None,
            agent_id: None,
            branch_session_id: None,
            name: None,
        },
    }
}

/// Recover the conversational role of a message row.
///
/// A legacy row (an empty string, or a value this build does not know) is
/// repaired to the default role with a warning rather than failing the load:
/// one untyped row must not hide an entire session's history.
fn persisted_role(row: &DbEntryRow) -> ri_sdk::message::MessageRole {
    use ri_sdk::message::MessageRole;
    MessageRole::parse(&row.role).unwrap_or_else(|| {
        log::warn!(
            "session entry {} has unrecognised role {:?}; treating it as {}",
            row.entry_id,
            row.role,
            MessageRole::default()
        );
        MessageRole::default()
    })
}

pub fn entry_from_db_row(row: &DbEntryRow) -> Option<SessionEntry> {
    let timestamp = Utc::now();
    match row.entry_type.as_str() {
        "message" => Some(SessionEntry::Message(MessageEntry::Message {
            id: row.entry_id.clone(),
            parent_id: row.parent_id.clone(),
            timestamp,
            message: ChatMessageWrapper {
                role: persisted_role(row),
                content: if row.content.is_empty() {
                    None
                } else {
                    Some(row.content.clone())
                },
                tool_calls: row
                    .tool_calls_json
                    .as_ref()
                    .and_then(|s| serde_json::from_str(s).ok()),
                tool_call_id: row.tool_call_id.clone(),
                reasoning: row.reasoning.clone(),
                tool_presentation: row
                    .tool_presentation_json
                    .as_ref()
                    .and_then(|s| serde_json::from_str(s).ok()),
                tool_success: row.tool_success,
                content_blocks: row
                    .content_blocks_json
                    .as_ref()
                    .and_then(|s| serde_json::from_str(s).ok()),
            },
        })),
        "thinking_level_change" => Some(SessionEntry::ThinkingLevelChange(
            ThinkingLevelChangeEntry {
                entry_type: ri_sdk::message::EntryKind::ThinkingLevelChange,
                id: row.entry_id.clone(),
                parent_id: row.parent_id.clone(),
                timestamp,
                thinking_level: row.thinking_level.clone().unwrap_or_default(),
            },
        )),
        "model_change" => Some(SessionEntry::ModelChange(ModelChangeEntry {
            entry_type: ri_sdk::message::EntryKind::ModelChange,
            id: row.entry_id.clone(),
            parent_id: row.parent_id.clone(),
            timestamp,
            provider: row.provider.clone().unwrap_or_default(),
            model_id: row.model_id.clone().unwrap_or_default(),
        })),
        "agent_change" => Some(SessionEntry::AgentChange(AgentChangeEntry {
            entry_type: ri_sdk::message::EntryKind::AgentChange,
            id: row.entry_id.clone(),
            parent_id: row.parent_id.clone(),
            timestamp,
            agent_id: row.agent_id.clone().unwrap_or_default(),
        })),
        "label" => Some(SessionEntry::Label(LabelEntry {
            entry_type: ri_sdk::message::EntryKind::Label,
            id: row.entry_id.clone(),
            parent_id: row.parent_id.clone(),
            timestamp,
            target_id: row.content.clone(),
            label: row.label.clone(),
        })),
        "session_info" => Some(SessionEntry::SessionInfo(SessionInfoEntry {
            entry_type: ri_sdk::message::EntryKind::SessionInfo,
            id: row.entry_id.clone(),
            parent_id: row.parent_id.clone(),
            timestamp,
            name: row.name.clone(),
        })),
        "branch_summary" => Some(SessionEntry::BranchSummary(BranchSummaryEntry {
            entry_type: ri_sdk::message::EntryKind::BranchSummary,
            id: row.entry_id.clone(),
            parent_id: row.parent_id.clone(),
            timestamp,
            summary: row.summary.clone().unwrap_or_default(),
            branch_session_id: row.branch_session_id.clone(),
            message_count: row.message_count.map(|c| c as usize),
        })),
        "compaction" => Some(SessionEntry::Compaction(CompactionEntry {
            entry_type: ri_sdk::message::EntryKind::Compaction,
            id: row.entry_id.clone(),
            parent_id: row.parent_id.clone(),
            timestamp,
            summary: row.summary.clone().unwrap_or_default(),
            first_kept_entry_id: row.content.clone(),
            tokens_before: row.message_count.unwrap_or(0) as u32,
        })),
        _ => None,
    }
}

/// Exported session structure for backup/migration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportedSession {
    pub version: u32,
    pub session_id: String,
    pub cwd: String,
    pub created_at: DateTime<Utc>,
    pub entries: Vec<SessionEntry>,
    pub thinking_level: String,
}

/// Session statistics
#[derive(Debug, Clone, Default)]
pub struct SessionStatistics {
    pub total_messages: usize,
    pub user_messages: usize,
    pub assistant_messages: usize,
    pub tool_calls: usize,
    pub tool_responses: usize,
    pub mode_changes: usize,
    pub thinking_level_changes: usize,
    pub model_changes: usize,
    pub agent_changes: usize,
    pub total_tokens: usize,
}
