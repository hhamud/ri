use ri_sdk::protocol::{ErrorCode, HistoryEntry, ServerMessage};

use super::actions::{ChatAction, HistoryReplayMessage};
use super::model::{
    AppState, AuditEventData, ConnectionStatus, ContentBlock, ProviderRefreshState,
};

#[derive(Debug, Clone, Default)]
pub struct StreamingAccumulators {
    pub artifact_block_acc: String,
    pub artifact_block_in_progress: bool,
    pub artifact_block_title: String,
    pub pdf_fill_acc: String,
    pub pdf_fill_in_progress: bool,
    pub pdf_fill_path: String,
    pub streaming_session_stack: Vec<String>,
    pub history_collecting_for_session_id: Option<String>,
    pub tool_session_by_call_id: std::collections::HashMap<String, String>,
}

impl StreamingAccumulators {
    pub fn current_streaming_session_id(&self) -> Option<&str> {
        self.streaming_session_stack.last().map(String::as_str)
    }
}

fn history_blocks(blocks: Option<&[ri_sdk::content::ContentBlock]>) -> Option<Vec<ContentBlock>> {
    let blocks = blocks?;
    let out: Vec<_> = blocks
        .iter()
        .map(|b| match b {
            ri_sdk::content::ContentBlock::Text { text } => {
                ContentBlock::Text { text: text.clone() }
            }
            ri_sdk::content::ContentBlock::ImageUrl { image_url } => ContentBlock::ImageUrl {
                url: image_url.url.clone(),
                detail: image_url.detail.clone(),
                name: image_url.name.clone(),
            },
        })
        .collect();
    if out.is_empty() { None } else { Some(out) }
}

fn replay_from_entries(entries: &[HistoryEntry]) -> Vec<HistoryReplayMessage> {
    entries
        .iter()
        .map(|e| HistoryReplayMessage {
            role: e.role.to_string(),
            content: e.content.clone(),
            tool_calls: e.tool_calls.clone(),
            tool_call_id: e.tool_call_id.clone(),
            reasoning: e.reasoning.clone(),
            tool_presentation: e.tool_presentation.clone(),
            tool_success: e.tool_success,
            entry_index: e.entry_index,
            entry_id: e.entry_id.clone(),
            created_at: e.created_at.clone(),
            content_blocks: history_blocks(e.content_blocks.as_deref()),
        })
        .collect()
}

mod blocks;
mod directory;
mod stream;
use blocks::{detect_artifact_blocks, detect_pdf_blocks};

/// Map a server frame to chat actions, preserving streaming-session routing.
pub fn handle_server_message(
    msg: &ServerMessage,
    acc: &mut StreamingAccumulators,
    app_state: &AppState,
) -> Vec<ChatAction> {
    let mut actions = Vec::new();
    stream::route_stream(msg, acc, app_state, &mut actions);
    directory::route_directory(msg, acc, app_state, &mut actions);
    let _ = ConnectionStatus::Connected;
    actions
}

#[cfg(test)]
mod tests;
