use super::*;

/// The session an event belongs to: the server's tag when it carries one. The
/// streaming stack is only a fallback for servers that do not tag their events.
fn event_session(payload_session_id: &str, acc: &StreamingAccumulators) -> Option<String> {
    (!payload_session_id.is_empty())
        .then(|| payload_session_id.to_string())
        .or_else(|| acc.current_streaming_session_id().map(str::to_string))
}

pub(super) fn route_stream(
    msg: &ServerMessage,
    acc: &mut StreamingAccumulators,
    app_state: &AppState,
    actions: &mut Vec<ChatAction>,
) {
    match msg {
        ServerMessage::StreamReset { session_id } => {
            // These parsers hold only speculative text from the active stream.
            if acc.current_streaming_session_id() == Some(session_id.as_str()) {
                acc.artifact_block_acc.clear();
                acc.artifact_block_in_progress = false;
                acc.pdf_fill_acc.clear();
                acc.pdf_fill_in_progress = false;
            }
            actions.push(ChatAction::StreamReset {
                session_id: session_id.clone(),
            });
        }
        ServerMessage::ConnectionRetry { session_id, status } => {
            actions.push(ChatAction::ConnectionRetry {
                session_id: session_id.clone(),
                status: status.clone(),
            });
        }
        ServerMessage::Authenticated {
            session_id,
            model,
            thinking_level,
            history_replay_expected,
            ..
        } => {
            if *history_replay_expected {
                acc.history_collecting_for_session_id = Some(session_id.clone());
                if acc.current_streaming_session_id().is_none() {
                    acc.streaming_session_stack.push(session_id.clone());
                }
            } else {
                if acc.current_streaming_session_id() != Some(session_id.as_str()) {
                    acc.streaming_session_stack.push(session_id.clone());
                }
                if acc.history_collecting_for_session_id.as_deref() == Some(session_id.as_str()) {
                    acc.history_collecting_for_session_id = None;
                }
            }
            actions.push(ChatAction::Authenticated {
                session_id: session_id.clone(),
                model: model.clone(),
                thinking_level: thinking_level.clone().unwrap_or_else(|| "high".into()),
                history_replay_expected: *history_replay_expected,
            });
        }
        ServerMessage::History {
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
        } => {
            if let Some(sid) = acc
                .history_collecting_for_session_id
                .clone()
                .or_else(|| acc.current_streaming_session_id().map(str::to_string))
            {
                actions.push(ChatAction::AddHistoryEntry {
                    session_id: sid,
                    role: role.to_string(),
                    content: content.clone(),
                    tool_calls: tool_calls.clone(),
                    tool_call_id: tool_call_id.clone(),
                    reasoning: reasoning.clone(),
                    tool_presentation: tool_presentation.clone(),
                    tool_success: *tool_success,
                    entry_index: *entry_index,
                    created_at: created_at.clone(),
                });
            }
        }
        ServerMessage::HistoryBatch {
            session_id,
            entries,
        } => {
            let sid = if let Some(explicit) = session_id.as_ref().filter(|s| !s.is_empty()) {
                if acc.history_collecting_for_session_id.as_deref() == Some(explicit.as_str()) {
                    acc.history_collecting_for_session_id = None;
                }
                Some(explicit.clone())
            } else {
                acc.history_collecting_for_session_id
                    .take()
                    .or_else(|| acc.current_streaming_session_id().map(str::to_string))
            };
            if let Some(sid) = sid {
                let existing = app_state
                    .session_states
                    .get(&sid)
                    .map(|s| s.messages.len())
                    .unwrap_or(0);
                if existing == 0 {
                    actions.push(ChatAction::HistoryReplay {
                        session_id: sid.clone(),
                        messages: replay_from_entries(entries),
                    });
                }
                actions.push(ChatAction::HistoryDone { session_id: sid });
            }
        }
        ServerMessage::ArtifactVersionHistory { versions } => {
            if let Some(sid) = acc
                .current_streaming_session_id()
                .map(str::to_string)
                .or_else(|| app_state.active_session_id.clone())
            {
                actions.push(ChatAction::ArtifactVersionHistory {
                    session_id: sid,
                    versions: versions.clone(),
                });
            }
        }
        ServerMessage::MessageChunk {
            content,
            reasoning,
            session_id,
        } => {
            if let Some(sid) = event_session(session_id, acc) {
                actions.push(ChatAction::Chunk {
                    session_id: sid.clone(),
                    content: content.clone(),
                    reasoning: reasoning.clone(),
                });
                detect_artifact_blocks(acc, &sid, content, actions);
                detect_pdf_blocks(acc, &sid, content, app_state, actions);
            }
        }
        ServerMessage::ToolCall {
            call_id,
            name,
            arguments,
            session_id,
        } => {
            if let Some(sid) = event_session(session_id, acc) {
                acc.tool_session_by_call_id
                    .insert(call_id.clone(), sid.clone());
                actions.push(ChatAction::ToolCall {
                    session_id: sid,
                    call_id: call_id.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                });
            }
        }
        ServerMessage::ToolTextDelta {
            call_id,
            name,
            text,
            session_id,
        } => {
            if let Some(sid) = (!session_id.is_empty())
                .then(|| session_id.clone())
                .or_else(|| acc.tool_session_by_call_id.get(call_id).cloned())
                .or_else(|| acc.current_streaming_session_id().map(str::to_string))
            {
                actions.push(ChatAction::ToolTextDelta {
                    session_id: sid,
                    call_id: call_id.clone(),
                    name: name.clone(),
                    text: text.clone(),
                });
            }
        }
        ServerMessage::ToolResult {
            call_id,
            output,
            success,
            presentation,
            session_id,
        } => {
            if let Some(sid) = (!session_id.is_empty())
                .then(|| session_id.clone())
                .or_else(|| acc.tool_session_by_call_id.remove(call_id))
                .or_else(|| acc.current_streaming_session_id().map(str::to_string))
            {
                actions.push(ChatAction::ToolResult {
                    session_id: sid,
                    call_id: call_id.clone(),
                    output: output.clone(),
                    success: *success,
                    presentation: presentation.clone(),
                });
            }
        }
        ServerMessage::ToolProgress {
            call_id,
            output_chunk,
            session_id,
        } => {
            if let Some(sid) = (!session_id.is_empty())
                .then(|| session_id.clone())
                .or_else(|| acc.tool_session_by_call_id.get(call_id).cloned())
                .or_else(|| acc.current_streaming_session_id().map(str::to_string))
            {
                actions.push(ChatAction::ToolProgress {
                    session_id: sid,
                    call_id: call_id.clone(),
                    output_chunk: output_chunk.clone(),
                });
            }
        }
        ServerMessage::EntryPersisted {
            session_id,
            role,
            entry_id,
            content,
        } => actions.push(ChatAction::EntryPersisted {
            session_id: session_id.clone(),
            role: role.to_string(),
            entry_id: entry_id.clone(),
            content: content.clone(),
        }),
        ServerMessage::MessageComplete {
            message_id,
            usage,
            session_id,
        } => {
            if let Some(sid) = event_session(session_id, acc) {
                actions.push(ChatAction::MessageComplete {
                    session_id: sid,
                    message_id: message_id.clone(),
                    usage: usage.clone(),
                });
            }
        }
        ServerMessage::InteractionComplete {
            usage,
            model,
            session_id,
            ..
        } => {
            let sid = session_id
                .clone()
                .or_else(|| acc.current_streaming_session_id().map(str::to_string));
            if let Some(sid) = sid {
                if let Some(pos) = acc.streaming_session_stack.iter().rposition(|s| s == &sid) {
                    acc.streaming_session_stack.remove(pos);
                }
                actions.push(ChatAction::InteractionComplete {
                    session_id: sid,
                    usage: usage.clone(),
                    model: model.clone(),
                });
            }
        }
        ServerMessage::InteractionInterrupted => {
            if let Some(sid) = acc.streaming_session_stack.pop() {
                actions.push(ChatAction::Interrupted { session_id: sid });
            } else if let Some(sid) = app_state.active_session_id.clone() {
                actions.push(ChatAction::Interrupted { session_id: sid });
            }
        }
        ServerMessage::WorkspaceFileActionFailed {
            action,
            file_name,
            message,
        } => {
            actions.push(ChatAction::SetAttachError {
                message: Some(message.clone()),
            });
            actions.push(ChatAction::SetFilesUploading { uploading: false });
            if *action == ri_sdk::protocol::workspace::WorkspaceFileAction::Upload
                && let Some(name) = file_name
            {
                actions.push(ChatAction::RemoveAttachment { name: name.clone() });
            }
        }
        ServerMessage::SessionInWorkspaceCreationFailed { message, .. } => {
            if let Some(sid) = app_state.active_session_id.clone() {
                actions.push(ChatAction::Error {
                    session_id: sid,
                    message: message.clone(),
                });
            }
        }
        ServerMessage::GithubOperationFailed { code, message } => {
            let _ = code;
            actions.push(ChatAction::SetGithubDeviceCode { code: None });
            actions.push(ChatAction::SetZedNotice {
                notice: Some(message.clone()),
            });
        }
        ServerMessage::Error { code, message } => {
            // A refused ceiling belongs under the editor that asked for it, not
            // on a chat banner: the message says which window the provider does
            // not have, and only the Limits page can act on it.
            if app_state.ceiling_target.is_some() && *code == ErrorCode::InvalidRequest {
                actions.push(ChatAction::SetLimitsError {
                    message: Some(message.clone()),
                });
            }
            if *code == ErrorCode::WriteConflict
                && let Some(sid) = app_state.active_session_id.clone()
            {
                actions.push(ChatAction::SetWriteBlocked {
                    session_id: sid,
                    blocked: true,
                });
            }
            if let Some(sid) = app_state.active_session_id.clone() {
                actions.push(ChatAction::Error {
                    session_id: sid,
                    message: message.clone(),
                });
            }
        }
        ServerMessage::Notice { message } => {
            // Post-hoc state the server wants the reader to see once (a
            // retained worktree, say) — a toast, never a transcript entry.
            actions.push(ChatAction::SetZedNotice {
                notice: Some(message.clone()),
            });
        }
        ServerMessage::ContextCompacted {
            session_id,
            folded_messages,
            kept_messages,
            tokens_before,
            tokens_after,
            reason,
        } => {
            // Not a toast: the transcript below this point is the summary, so
            // the fold has to sit where it happened.
            if let Some(sid) = event_session(session_id, acc) {
                actions.push(ChatAction::ContextCompacted {
                    session_id: sid,
                    folded_messages: *folded_messages,
                    kept_messages: *kept_messages,
                    tokens_before: *tokens_before,
                    tokens_after: *tokens_after,
                    reason: reason.clone(),
                });
            }
        }
        ServerMessage::ProcessingStatus {
            active,
            queued,
            session_id,
        } => {
            if let Some(sid) = (!session_id.is_empty())
                .then(|| session_id.clone())
                .or_else(|| acc.current_streaming_session_id().map(str::to_string))
                .or_else(|| app_state.active_session_id.clone())
            {
                actions.push(ChatAction::ProcessingStatus {
                    session_id: sid,
                    active: *active,
                    queued: *queued,
                });
            }
        }
        _ => {}
    }
}
