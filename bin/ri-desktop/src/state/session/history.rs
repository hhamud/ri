use super::*;

/// One stored message, as the server reports it.
pub(super) struct HistoryEntryInput<'a> {
    pub(super) role: &'a str,
    pub(super) content: &'a str,
    pub(super) tool_calls: Option<&'a [ToolCallInfo]>,
    pub(super) tool_call_id: Option<&'a str>,
    pub(super) reasoning: Option<&'a str>,
    pub(super) tool_presentation: Option<ri_sdk::tool::ToolPresentation>,
    pub(super) tool_success: Option<bool>,
    pub(super) entry_index: Option<usize>,
    pub(super) created_at: Option<&'a str>,
}

pub(super) fn add_history_entry(
    mut state: SessionState,
    entry: HistoryEntryInput<'_>,
) -> SessionState {
    let HistoryEntryInput {
        role,
        content,
        tool_calls,
        tool_call_id,
        reasoning,
        tool_presentation,
        tool_success,
        entry_index,
        created_at,
    } = entry;
    let ts = parse_created_at(created_at, now_ms() - 1000);
    if role == "tool"
        && let Some(call_id) = tool_call_id
    {
        let tool_msg_id = format!("tool-{call_id}");
        if let Some(existing) = state.messages.iter_mut().find(|m| m.id == tool_msg_id) {
            existing.tool_status = Some(if tool_success == Some(false) {
                ToolStatus::Error
            } else {
                ToolStatus::Success
            });
            existing.tool_result = Some(content.to_string());
            existing.tool_presentation = tool_presentation;
            state.messages_revision = state.messages_revision.wrapping_add(1);
            return state;
        }
        state.messages.push(Message {
            id: tool_msg_id,
            role: MessageRole::Tool,
            content: content.to_string(),
            tool_name: Some("unknown".into()),
            tool_status: Some(if tool_success == Some(false) {
                ToolStatus::Error
            } else {
                ToolStatus::Success
            }),
            tool_result: Some(content.to_string()),
            tool_presentation,
            entry_index,
            timestamp: ts,
            ..empty_message(String::new(), MessageRole::Tool, String::new(), 0)
        });
        return state;
    }
    let extra: Vec<Message> = tool_calls
        .unwrap_or(&[])
        .iter()
        .map(|tc| Message {
            id: format!("tool-{}", tc.id),
            role: MessageRole::Tool,
            content: tc.name.clone(),
            tool_name: Some(tc.name.clone()),
            tool_status: Some(ToolStatus::Success),
            tool_args: Some(tc.arguments.clone()),
            tool_calls: Some(vec![tc.clone()]),
            model_name: if state.active_model.is_empty() {
                None
            } else {
                Some(state.active_model.clone())
            },
            entry_index,
            timestamp: ts,
            ..empty_message(String::new(), MessageRole::Tool, String::new(), 0)
        })
        .collect();
    state.messages.push(Message {
        id: format!("history-{}", state.messages.len()),
        role: parse_role(role),
        content: content.to_string(),
        tool_calls: tool_calls.map(|t| t.to_vec()),
        reasoning: reasoning.map(str::to_string),
        timestamp: ts,
        ..empty_message(String::new(), MessageRole::Assistant, String::new(), 0)
    });
    state.messages.extend(extra);
    state
}

pub(super) fn replay_history(
    state: SessionState,
    messages_in: &[super::super::actions::HistoryReplayMessage],
) -> SessionState {
    let mut messages: Vec<Message> = Vec::new();
    for (i, m) in messages_in.iter().enumerate() {
        let ts = parse_created_at(
            m.created_at.as_deref(),
            now_ms() - ((messages_in.len() - i) as i64) * 1000,
        );
        if m.role == "tool"
            && let Some(call_id) = &m.tool_call_id
        {
            let id = format!("tool-{call_id}");
            if let Some(existing) = messages.iter_mut().find(|msg| msg.id == id) {
                existing.tool_status = Some(if m.tool_success == Some(false) {
                    ToolStatus::Error
                } else {
                    ToolStatus::Success
                });
                existing.tool_result = Some(m.content.clone());
                existing.tool_presentation = m.tool_presentation.clone();
                existing.entry_index = m.entry_index;
                existing.entry_id = m.entry_id.clone();
                continue;
            }
            messages.push(Message {
                id,
                role: MessageRole::Tool,
                content: m.content.clone(),
                tool_name: Some("unknown".into()),
                tool_status: Some(if m.tool_success == Some(false) {
                    ToolStatus::Error
                } else {
                    ToolStatus::Success
                }),
                tool_result: Some(m.content.clone()),
                tool_presentation: m.tool_presentation.clone(),
                entry_index: m.entry_index,
                entry_id: m.entry_id.clone(),
                timestamp: ts,
                ..empty_message(String::new(), MessageRole::Tool, String::new(), 0)
            });
            continue;
        }
        messages.push(Message {
            id: format!("history-{i}"),
            role: parse_role(&m.role),
            content: m.content.clone(),
            tool_calls: m.tool_calls.clone(),
            reasoning: m.reasoning.clone(),
            entry_index: m.entry_index,
            entry_id: m.entry_id.clone(),
            timestamp: ts,
            content_blocks: m.content_blocks.clone(),
            ..empty_message(String::new(), MessageRole::Assistant, String::new(), 0)
        });
        if m.role == "assistant"
            && let Some(calls) = &m.tool_calls
        {
            for tc in calls {
                messages.push(Message {
                    id: format!("tool-{}", tc.id),
                    role: MessageRole::Tool,
                    content: tc.name.clone(),
                    tool_name: Some(tc.name.clone()),
                    tool_status: Some(ToolStatus::Success),
                    tool_args: Some(tc.arguments.clone()),
                    tool_calls: Some(vec![tc.clone()]),
                    model_name: if state.active_model.is_empty() {
                        None
                    } else {
                        Some(state.active_model.clone())
                    },
                    entry_index: m.entry_index,
                    entry_id: m.entry_id.clone(),
                    timestamp: ts,
                    ..empty_message(String::new(), MessageRole::Tool, String::new(), 0)
                });
            }
        }
    }
    let mut restored_artifact = state.artifact.clone();
    let mut restored_pdf = state.pdf_panel.clone();
    if restored_artifact.is_none() {
        for m in messages.iter().rev() {
            if m.role == MessageRole::Tool
                && m.tool_presentation.as_ref().and_then(|p| p.operation)
                    == Some(ri_sdk::tool::ToolOperation::Artifact)
                && let Some(content) = m.tool_presentation.as_ref().and_then(|p| p.content.clone())
            {
                let title = m
                    .tool_presentation
                    .as_ref()
                    .and_then(|p| p.file_path.clone())
                    .unwrap_or_else(|| "Artifact".to_string());
                let evidence = m
                    .tool_presentation
                    .as_ref()
                    .and_then(|p| p.evidence.clone());
                restored_artifact = Some(ArtifactState {
                    title,
                    content: content.clone(),
                    evidence: resolve_artifact_evidence(&content, evidence.as_deref()),
                });
                break;
            }
        }
    }
    if restored_pdf.is_none() {
        for m in messages.iter().rev() {
            if m.role == MessageRole::Assistant
                && let Some(idx) = m.content.find("```pdffill:")
            {
                let after = &m.content[idx + "```pdffill:".len()..];
                let (path, rest) = after.split_once('\n').unwrap_or((after, ""));
                let body = rest.split("\n```").next().unwrap_or(rest);
                let fields = body
                    .lines()
                    .filter(|l| l.contains(':'))
                    .map(|line| {
                        let (n, v) = line.split_once(':').unwrap();
                        PdfField {
                            name: n.trim().to_string(),
                            value: v.trim().to_string(),
                            field_type: None,
                            rect: None,
                            page: None,
                            page_height: None,
                        }
                    })
                    .collect();
                restored_pdf = Some(PdfPanel {
                    path: path.trim().to_string(),
                    fields,
                });
                break;
            }
        }
    }
    SessionState {
        last_artifact: restored_artifact.clone().or(state.last_artifact),
        artifact: restored_artifact.clone(),
        artifact_focus: restored_artifact.is_some() || state.artifact_focus,
        last_pdf: restored_pdf.clone(),
        pdf_panel: restored_pdf,
        messages,
        messages_revision: state.messages_revision.wrapping_add(1),
        ..state
    }
}

pub(super) fn apply_tool_result(
    mut state: SessionState,
    call_id: &str,
    output: &str,
    success: bool,
    presentation: Option<ri_sdk::tool::ToolPresentation>,
) -> SessionState {
    let target_id = format!("tool-{call_id}");
    let mut tool_name = None;
    for m in &mut state.messages {
        if m.id == target_id {
            if tool_name.is_none() {
                tool_name = m.tool_name.clone();
            }
            m.tool_status = Some(if success {
                ToolStatus::Success
            } else {
                ToolStatus::Error
            });
            m.tool_result = Some(output.to_string());
            m.tool_presentation = presentation.clone();
        }
    }
    state.messages_revision = state.messages_revision.wrapping_add(1);
    let mut next = state;
    let is_pdf =
        tool_name.as_deref() == Some("fill_pdf") || tool_name.as_deref() == Some("pdf_fill");
    if success && is_pdf {
        if let Some((path, fields)) = parse_pdf_tool_output(output) {
            let fields = fields.unwrap_or_else(|| {
                next.pdf_panel
                    .as_ref()
                    .or(next.last_pdf.as_ref())
                    .map(|p| p.fields.clone())
                    .unwrap_or_default()
            });
            let panel = PdfPanel { path, fields };
            next.artifact = None;
            next.artifact_focus = false;
            next.browser_panel = None;
            next.last_pdf = Some(panel.clone());
            next.pdf_panel = Some(panel);
            next.pdf_render_key += 1;
        } else {
            next.pdf_render_key += 1;
        }
    }
    if let Some(pres) = &presentation
        && pres.operation == Some(ri_sdk::tool::ToolOperation::Artifact)
        && let Some(content) = &pres.content
    {
        let title = pres
            .file_path
            .clone()
            .unwrap_or_else(|| "Artifact".to_string());
        let artifact = ArtifactState {
            title,
            content: content.clone(),
            evidence: resolve_artifact_evidence(content, pres.evidence.as_deref()),
        };
        next.last_artifact = Some(artifact.clone());
        next.artifact = Some(artifact);
        next.artifact_focus = true;
    }
    next
}

pub(super) fn apply_tool_progress(
    mut state: SessionState,
    call_id: &str,
    chunk: &str,
) -> SessionState {
    let target_id = format!("tool-{call_id}");
    let mut tool_name = None;
    for m in &mut state.messages {
        if m.id == target_id {
            if tool_name.is_none() {
                tool_name = m.tool_name.clone();
            }
            m.tool_result = Some(chunk.to_string());
            m.tool_status = Some(ToolStatus::Running);
        }
    }
    state.messages_revision = state.messages_revision.wrapping_add(1);
    let mut next = state;
    if tool_name.as_deref() == Some("fill_pdf")
        && let Some(panel) = next.pdf_panel.as_mut()
    {
        if let Some(progress) = parse_fill_progress(chunk) {
            for (name, value) in progress {
                if let Some(existing) = panel.fields.iter_mut().find(|f| f.name == name) {
                    if existing.is_text_field() {
                        existing.value = value;
                    }
                } else {
                    panel.fields.push(PdfField {
                        name,
                        value,
                        field_type: None,
                        rect: None,
                        page: None,
                        page_height: None,
                    });
                }
            }
        }
        next.pdf_render_key += 1;
    }
    next
}

pub(super) fn empty_usage() -> ri_sdk::protocol::TokenUsage {
    ri_sdk::protocol::TokenUsage {
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        cache_hit_tokens: 0,
        cache_miss_tokens: 0,
    }
}

pub(super) fn flush_assistant(
    mut state: SessionState,
    usage: ri_sdk::protocol::TokenUsage,
    model: Option<String>,
) -> SessionState {
    let elapsed = state
        .prompt_send_time
        .map(|t| now_ms().saturating_sub(t) as u64);
    if !state.stream_buffer.trim().is_empty() || !state.reasoning_buffer.trim().is_empty() {
        let counter = state.message_id_counter;
        state.messages.push(Message {
            id: format!("msg-{counter}"),
            role: MessageRole::Assistant,
            content: state.stream_buffer.clone(),
            reasoning: if state.reasoning_buffer.is_empty() {
                None
            } else {
                Some(state.reasoning_buffer.clone())
            },
            timestamp: now_ms(),
            usage: Some(usage.clone()),
            duration_ms: elapsed,
            model_name: model.or_else(|| {
                if state.active_model.is_empty() {
                    None
                } else {
                    Some(state.active_model.clone())
                }
            }),
            ..empty_message(String::new(), MessageRole::Assistant, String::new(), 0)
        });
        state.message_id_counter += 1;
    } else if let Some(last) = state.messages.last_mut()
        && last.role == MessageRole::Assistant
        && last.usage.is_none()
    {
        last.usage = Some(usage.clone());
        last.duration_ms = elapsed;
        if last.model_name.is_none() {
            last.model_name = if state.active_model.is_empty() {
                None
            } else {
                Some(state.active_model.clone())
            };
        }
        state.messages_revision = state.messages_revision.wrapping_add(1);
    }
    state.stream_buffer.clear();
    state.reasoning_buffer.clear();
    state.usage = Some(usage);
    state.prompt_send_time = None;
    state
}

pub(super) fn apply_processing_status(
    state: SessionState,
    active: bool,
    queued: usize,
) -> SessionState {
    let old_queued = state.queued_prompts.len();
    let popped = old_queued.saturating_sub(queued);
    let answer_still_streaming =
        !state.stream_buffer.trim().is_empty() || !state.reasoning_buffer.trim().is_empty();
    if popped > 0 && old_queued > 0 && !answer_still_streaming {
        let popped_items: Vec<_> = state.queued_prompts.iter().take(popped).cloned().collect();
        let remaining = state.queued_prompts[popped..].to_vec();
        let mut messages = state.messages;
        messages.extend(popped_items.iter().map(|qp| Message {
            id: qp.id.replacen("queued-", "msg-", 1),
            role: MessageRole::User,
            content: qp.content.clone(),
            mode: Some(qp.mode.clone()),
            timestamp: qp.timestamp,
            entry_id: qp.entry_id.clone(),
            ..empty_message(String::new(), MessageRole::User, String::new(), 0)
        }));
        return SessionState {
            messages,
            queued_prompts: remaining,
            is_processing: active,
            ..state
        };
    }
    if !active && queued == 0 {
        // Leave the queue in place while the answer is still only in the
        // stream buffer. InteractionComplete commits that answer first, then
        // the follow-ups. Flushing here too would insert the follow-up above
        // the answer, or insert it twice.
        if !answer_still_streaming {
            let flushed = flush_queued(&state);
            let mut messages = state.messages;
            messages.extend(flushed);
            return SessionState {
                messages,
                queued_prompts: Vec::new(),
                is_processing: false,
                ..state
            };
        }
        return SessionState {
            is_processing: false,
            ..state
        };
    }
    SessionState {
        is_processing: active,
        ..state
    }
}
