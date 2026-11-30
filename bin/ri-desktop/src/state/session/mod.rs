use ri_sdk::protocol::PromptMode;
use ri_sdk::protocol::ToolCallInfo;

use super::actions::ChatAction;
use super::model::{
    ArtifactState, Message, MessageRole, PdfField, PdfPanel, QueuedPrompt, SessionState,
    ToolStatus, now_ms, parse_thinking_level,
};
use crate::editor::resolve_artifact_evidence;

fn parse_role(raw: &str) -> MessageRole {
    MessageRole::parse(raw)
}

fn parse_created_at(raw: Option<&str>, fallback: i64) -> i64 {
    raw.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp_millis())
        .unwrap_or(fallback)
}

/// A PDF tool's JSON output: the artifact path plus any filled fields.
#[derive(serde::Deserialize)]
struct PdfToolOutput {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    fields: Option<Vec<PdfOutputField>>,
}

#[derive(serde::Deserialize)]
struct PdfOutputField {
    name: String,
    #[serde(default, rename = "type")]
    field_type: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    value: Option<String>,
}

fn parse_pdf_tool_output(raw: &str) -> Option<(String, Option<Vec<PdfField>>)> {
    let parsed: PdfToolOutput = serde_json::from_str(raw).ok()?;
    let path = parsed.path.or(parsed.output)?;
    if path.is_empty() {
        return None;
    }
    let fields = parsed.fields.map(|fields| {
        fields
            .into_iter()
            .filter(|field| !field.name.is_empty())
            .map(|field| PdfField {
                name: field.name,
                value: field.value.unwrap_or_default(),
                field_type: field.field_type.or(field.kind),
                rect: None,
                page: None,
                page_height: None,
            })
            .collect()
    });
    Some((path, fields))
}

/// `{"fields": {"name": "value"}}` from a fill operation.
#[derive(serde::Deserialize)]
struct FillProgress {
    #[serde(default)]
    fields: Option<std::collections::HashMap<String, String>>,
}

fn parse_fill_progress(raw: &str) -> Option<std::collections::HashMap<String, String>> {
    let parsed: FillProgress = serde_json::from_str(raw).ok()?;
    parsed.fields
}

/// Finish the in-progress answer, then append each queued follow-up once.
fn settle_turn(
    state: SessionState,
    usage: ri_sdk::protocol::TokenUsage,
    model: Option<String>,
) -> SessionState {
    let mut next = flush_assistant(state, usage, model);
    if !next.queued_prompts.is_empty() {
        let flushed = flush_queued(&next);
        next.messages.extend(flushed);
        next.queued_prompts.clear();
    }
    next
}

fn flush_queued(state: &SessionState) -> Vec<Message> {
    state
        .queued_prompts
        .iter()
        .map(|qp| Message {
            id: qp.id.replacen("queued-", "msg-", 1),
            role: MessageRole::User,
            content: qp.content.clone(),
            mode: Some(qp.mode.clone()),
            timestamp: qp.timestamp,
            content_blocks: None,
            tool_calls: None,
            tool_name: None,
            tool_status: None,
            tool_args: None,
            tool_result: None,
            tool_presentation: None,
            tool_call_id: None,
            reasoning: None,
            usage: None,
            duration_ms: None,
            model_name: None,
            entry_index: None,
            entry_id: qp.entry_id.clone(),
            entry_type: None,
            annotation_notes: None,
            artifact_chip: None,
        })
        .collect()
}

fn empty_message(id: String, role: MessageRole, content: String, timestamp: i64) -> Message {
    Message {
        id,
        role,
        content,
        timestamp,
        content_blocks: None,
        tool_calls: None,
        tool_name: None,
        tool_status: None,
        tool_args: None,
        tool_result: None,
        tool_presentation: None,
        tool_call_id: None,
        reasoning: None,
        usage: None,
        duration_ms: None,
        model_name: None,
        entry_index: None,
        entry_id: None,
        entry_type: None,
        annotation_notes: None,
        artifact_chip: None,
        mode: None,
    }
}

pub fn reduce_session(state: SessionState, action: &ChatAction) -> SessionState {
    let prev_len = state.messages.len();
    let prev_rev = state.messages_revision;
    let mut next = reduce_session_inner(state, action);
    if next.messages.len() != prev_len && next.messages_revision == prev_rev {
        next.messages_revision = next.messages_revision.wrapping_add(1);
    }
    next
}

fn reduce_session_inner(mut state: SessionState, action: &ChatAction) -> SessionState {
    // Retry state is ephemeral and must not survive a terminal event (disconnects are handled by the shell).
    if matches!(
        action,
        ChatAction::Chunk { .. }
            | ChatAction::InteractionComplete { .. }
            | ChatAction::Interrupted { .. }
            | ChatAction::Error { .. }
            | ChatAction::ProcessingStatus { active: false, .. }
    ) {
        state.connection_retry = None;
    }
    if matches!(
        action,
        ChatAction::ArtifactOpen { .. }
            | ChatAction::ArtifactUpdate { .. }
            | ChatAction::ArtifactClose { .. }
            | ChatAction::ArtifactFocusChanged { .. }
            | ChatAction::ArtifactVersionHistory { .. }
            | ChatAction::ArtifactVersionNavigate { .. }
            | ChatAction::ArtifactProcessing { .. }
            | ChatAction::PdfOpen { .. }
            | ChatAction::PdfFieldUpdate { .. }
            | ChatAction::PdfRefresh { .. }
            | ChatAction::PdfClose { .. }
            | ChatAction::BrowserOpen { .. }
            | ChatAction::BrowserNavigate { .. }
            | ChatAction::BrowserClose { .. }
            | ChatAction::FileProcessing { .. }
            | ChatAction::PanelStateRestored { .. }
    ) {
        return reduce_panels(state, action);
    }
    match action {
        ChatAction::StreamReset { .. } => SessionState {
            stream_buffer: String::new(),
            reasoning_buffer: String::new(),
            ..state
        },
        ChatAction::ConnectionRetry { status, .. } => SessionState {
            connection_retry: status.clone(),
            ..state
        },
        ChatAction::Authenticated {
            model,
            thinking_level,
            history_replay_expected,
            ..
        } => {
            let keep_selected = !*history_replay_expected && !state.active_model.is_empty();
            SessionState {
                active_model: if keep_selected {
                    state.active_model
                } else {
                    model.clone()
                },
                thinking_level: parse_thinking_level(thinking_level),
                ..state
            }
        }
        ChatAction::AddHistoryEntry {
            role,
            content,
            tool_calls,
            tool_call_id,
            reasoning,
            tool_presentation,
            tool_success,
            entry_index,
            created_at,
            ..
        } => add_history_entry(
            state,
            HistoryEntryInput {
                role,
                content,
                tool_calls: tool_calls.as_deref(),
                tool_call_id: tool_call_id.as_deref(),
                reasoning: reasoning.as_deref(),
                tool_presentation: tool_presentation.clone(),
                tool_success: *tool_success,
                entry_index: *entry_index,
                created_at: created_at.as_deref(),
            },
        ),
        ChatAction::HistoryReplay { messages, .. } => replay_history(state, messages),
        ChatAction::HistoryDone { .. } => state,
        ChatAction::Chunk {
            content, reasoning, ..
        } => {
            let file_processing = if !content.is_empty() && reasoning.is_none() {
                state.file_processing.map(|mut fp| {
                    fp.done = true;
                    fp
                })
            } else {
                state.file_processing
            };
            SessionState {
                stream_buffer: format!("{}{content}", state.stream_buffer),
                reasoning_buffer: match reasoning {
                    Some(r) => format!("{}{r}", state.reasoning_buffer),
                    None => state.reasoning_buffer,
                },
                is_streaming: true,
                run_state: ri_sdk::message::RunState::Running,
                file_processing,
                ..state
            }
        }
        ChatAction::ToolCall {
            call_id,
            name,
            arguments,
            ..
        } => {
            let mut messages = state.messages;
            let mut counter = state.message_id_counter;
            if !state.stream_buffer.trim().is_empty() || !state.reasoning_buffer.trim().is_empty() {
                messages.push(Message {
                    id: format!("msg-{counter}"),
                    role: MessageRole::Assistant,
                    content: state.stream_buffer.clone(),
                    reasoning: if state.reasoning_buffer.is_empty() {
                        None
                    } else {
                        Some(state.reasoning_buffer.clone())
                    },
                    timestamp: now_ms(),
                    ..empty_message(String::new(), MessageRole::Assistant, String::new(), 0)
                });
                counter += 1;
            }
            messages.push(Message {
                id: format!("tool-{call_id}"),
                role: MessageRole::Tool,
                content: name.clone(),
                tool_name: Some(name.clone()),
                tool_status: Some(ToolStatus::Running),
                tool_args: Some(arguments.clone()),
                tool_calls: Some(vec![ToolCallInfo {
                    id: call_id.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                }]),
                model_name: if state.active_model.is_empty() {
                    None
                } else {
                    Some(state.active_model.clone())
                },
                timestamp: now_ms(),
                ..empty_message(String::new(), MessageRole::Tool, String::new(), 0)
            });
            SessionState {
                messages,
                stream_buffer: String::new(),
                reasoning_buffer: String::new(),
                is_streaming: false,
                message_id_counter: counter,
                ..state
            }
        }
        ChatAction::ToolTextDelta { .. } => state,
        ChatAction::ToolResult {
            call_id,
            output,
            success,
            presentation,
            ..
        } => apply_tool_result(state, call_id, output, *success, presentation.clone()),
        ChatAction::ToolProgress {
            call_id,
            output_chunk,
            ..
        } => apply_tool_progress(state, call_id, output_chunk),
        ChatAction::MessageComplete { usage, .. } => flush_assistant(state, usage.clone(), None),
        ChatAction::EntryPersisted {
            role,
            entry_id,
            content,
            ..
        } => {
            let mut messages = state.messages;
            let mut queued_prompts = state.queued_prompts;
            let role = parse_role(role);
            if let Some(message) = messages.iter_mut().rev().find(|message| {
                message.role == role && message.entry_id.is_none() && message.content == *content
            }) {
                message.entry_id = Some(entry_id.clone());
            } else if role == MessageRole::User
                && let Some(queued) = queued_prompts
                    .iter_mut()
                    .find(|queued| queued.entry_id.is_none() && queued.content == *content)
            {
                queued.entry_id = Some(entry_id.clone());
            }
            SessionState {
                messages,
                queued_prompts,
                ..state
            }
        }
        ChatAction::InteractionComplete { usage, model, .. } => {
            // Commit the answer first, then the follow-ups that waited for it.
            let mut next = settle_turn(state, usage.clone(), model.clone());
            next.is_streaming = false;
            next.run_state = ri_sdk::message::RunState::Idle;
            next.is_processing = false;
            next.is_write_blocked = false;
            if let Some(model) = model {
                next.active_model = model.clone();
            }
            next
        }
        ChatAction::Interrupted { .. } => {
            // Keep the partial answer and thought. Clearing the buffers alone
            // deleted the text that was already on screen.
            let mut next = settle_turn(state, empty_usage(), None);
            next.is_streaming = false;
            next.run_state = ri_sdk::message::RunState::Idle;
            next.is_processing = false;
            next
        }
        ChatAction::Error { message, .. } => {
            let mut next = settle_turn(state, empty_usage(), None);
            next.messages.push(empty_message(
                format!("error-{}", now_ms()),
                MessageRole::Error,
                message.clone(),
                now_ms(),
            ));
            next.is_streaming = false;
            next.is_processing = false;
            next
        }
        ChatAction::ContextCompacted {
            folded_messages,
            kept_messages,
            tokens_before,
            tokens_after,
            reason,
            ..
        } => apply_context_compacted(
            state,
            *folded_messages,
            *kept_messages,
            *tokens_before,
            *tokens_after,
            reason,
        ),
        ChatAction::ProcessingStatus { active, queued, .. } => {
            apply_processing_status(state, *active, *queued)
        }
        ChatAction::SetWriteBlocked { blocked, .. } => SessionState {
            is_write_blocked: *blocked,
            ..state
        },
        ChatAction::SendMessage {
            content,
            mode,
            artifact_chip,
            content_blocks,
            ..
        } => {
            let counter = state.message_id_counter;
            if state.is_processing {
                let mut queued = state.queued_prompts;
                queued.push(QueuedPrompt {
                    id: format!("queued-{counter}"),
                    content: content.clone(),
                    mode: mode.clone().unwrap_or(PromptMode::Steer),
                    timestamp: now_ms(),
                    entry_id: None,
                });
                SessionState {
                    queued_prompts: queued,
                    message_id_counter: counter + 1,
                    ..state
                }
            } else {
                let mut messages = state.messages;
                messages.push(Message {
                    id: format!("msg-{counter}"),
                    role: MessageRole::User,
                    content: content.clone(),
                    timestamp: now_ms(),
                    artifact_chip: artifact_chip.clone(),
                    content_blocks: content_blocks.clone(),
                    mode: mode.clone(),
                    ..empty_message(String::new(), MessageRole::User, String::new(), 0)
                });
                SessionState {
                    messages,
                    message_id_counter: counter + 1,
                    is_processing: true,
                    prompt_send_time: Some(now_ms()),
                    ..state
                }
            }
        }
        // Removing is not steering: nothing is sent, and a mistyped prompt
        // simply stops existing.
        ChatAction::RemoveQueued { id, .. } => SessionState {
            queued_prompts: state
                .queued_prompts
                .into_iter()
                .filter(|prompt| prompt.id != *id)
                .collect(),
            ..state
        },
        ChatAction::MoveQueued { id, delta, .. } => {
            let mut queued_prompts = state.queued_prompts;
            if let Some(from) = queued_prompts.iter().position(|prompt| prompt.id == *id) {
                let to = (from as i32 + delta).clamp(0, queued_prompts.len() as i32 - 1) as usize;
                if to != from {
                    let prompt = queued_prompts.remove(from);
                    queued_prompts.insert(to, prompt);
                }
            }
            SessionState {
                queued_prompts,
                ..state
            }
        }
        ChatAction::SterQueued { id, .. } => {
            let Some(position) = state
                .queued_prompts
                .iter()
                .position(|prompt| prompt.id == *id)
            else {
                return state;
            };
            let mut queued_prompts = state.queued_prompts;
            let prompt = queued_prompts.remove(position);
            let mut messages = state.messages;
            // The steer is landing in the run that is already going, so it
            // joins the transcript now. The server persists it with the same
            // content, and `EntryPersisted` attaches that entry id here.
            messages.push(Message {
                id: prompt.id.replacen("queued-", "msg-", 1),
                role: MessageRole::User,
                content: prompt.content,
                mode: Some(PromptMode::Steer),
                timestamp: prompt.timestamp,
                entry_id: prompt.entry_id,
                ..empty_message(String::new(), MessageRole::User, String::new(), 0)
            });
            SessionState {
                messages,
                queued_prompts,
                ..state
            }
        }
        ChatAction::ResetMessages { .. } => SessionState {
            messages: Vec::new(),
            stream_buffer: String::new(),
            reasoning_buffer: String::new(),
            is_streaming: false,
            is_processing: false,
            queued_prompts: Vec::new(),
            message_id_counter: 0,
            artifact: None,
            artifact_focus: false,
            browser_panel: None,
            pdf_panel: None,
            ..state
        },
        ChatAction::TruncateAfter {
            index, new_content, ..
        } => {
            let mut kept: Vec<_> = state.messages.iter().take(index + 1).cloned().collect();
            if let (Some(content), Some(last)) = (new_content, kept.last_mut()) {
                last.content = content.clone();
            }
            SessionState {
                messages: kept,
                stream_buffer: String::new(),
                reasoning_buffer: String::new(),
                is_streaming: false,
                ..state
            }
        }
        ChatAction::SetPendingEdit { index, content, .. } => SessionState {
            pending_edit_index: *index,
            pending_edit_content: content.clone(),
            is_processing: true,
            ..state
        },
        ChatAction::ClearPendingEdit { .. } => SessionState {
            pending_edit_index: -1,
            pending_edit_content: String::new(),
            ..state
        },
        ChatAction::StreamingFill { fields, path, .. } => SessionState {
            streaming_fill: Some(super::model::StreamingFill {
                fields: fields.clone(),
                path: path.clone(),
                ts: now_ms(),
            }),
            ..state
        },
        ChatAction::ThinkingLevelChanged { level, .. } => SessionState {
            thinking_level: *level,
            ..state
        },
        ChatAction::SetRunning { running, .. } => SessionState {
            run_state: if *running {
                ri_sdk::message::RunState::Running
            } else {
                ri_sdk::message::RunState::Idle
            },
            ..state
        },
        ChatAction::RemoveMessage { entry_id, .. } => {
            // The server truncates the conversation at this entry, including
            // everything after it. Mirror that result immediately in the UI.
            let mut messages = state.messages;
            if let Some(index) = messages
                .iter()
                .position(|m| m.entry_id.as_deref() == Some(entry_id.as_str()))
            {
                messages.truncate(index);
            }
            SessionState { messages, ..state }
        }
        _ => state,
    }
}

mod compaction;
mod history;
mod panels;
use compaction::*;
use history::*;
use panels::reduce_panels;

#[cfg(test)]
mod tests;
