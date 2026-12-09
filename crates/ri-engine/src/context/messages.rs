//! Message assembly, attachment staging and tool-call bookkeeping.

use anyhow::Result;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as Base64Engine};
use ri_sdk::content::{ContentBlock, ContentField};
use ri_sdk::message::MessageRole;
use std::fs;
use std::path::Path;

use crate::execution::PendingToolCall;
use crate::{Attachment, EngineEvent};

/// Make prompt attachments available inside the session workspace. Tools
/// address an upload by its leaf name, and the cage only permits that
/// directory. Copy the resolved regular file under its leaf name so the
/// attachment cannot introduce a path outside the workspace.
pub fn copy_attachments_into_workspace(
    attachments: &[Attachment],
    working_dir: &Path,
) -> Result<()> {
    for attachment in attachments {
        let name = attachment
            .path
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("Attachment {} has no filename", attachment.name))?;
        if !attachment.path.is_file() {
            anyhow::bail!(
                "Attachment {} is unavailable. Upload it again before retrying the prompt.",
                attachment.name
            );
        }
        let destination = working_dir.join(name);
        // An attachment may already be in the session workspace. Copying a
        // file onto itself truncates it, destroying the image before vision
        // encoding reads it. Compare canonical paths on both sides: the
        // workspace may be reached through a symlinked directory (on macOS a
        // tempdir is `/var/...` while its canonical form is
        // `/private/var/...`), which the earlier one-sided check missed.
        if destination.exists()
            && fs::canonicalize(&attachment.path)? == fs::canonicalize(&destination)?
        {
            continue;
        }
        fs::copy(&attachment.path, &destination).map_err(|error| {
            anyhow::anyhow!("failed to stage attachment {}: {}", attachment.name, error)
        })?;
    }
    Ok(())
}

/// Never silently downgrade an image-bearing prompt to text-only.
pub fn validate_image_support(
    has_images: bool,
    supports_vision: bool,
    has_describer: bool,
) -> Result<()> {
    if has_images && !supports_vision && !has_describer {
        anyhow::bail!(
        "The selected model is not configured for image input. Select a vision-capable model or configure a vision describer, then resend the attachment."
    );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn push_assistant_tool_message(
    messages: &mut Vec<crate::api_types::ChatMessage>,
    tool_calls_buffer: &[crate::tool_call_buffer::ToolCallBuffer],
    accumulated_content: &str,
    accumulated_reasoning: &str,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
) -> Vec<ri_sdk::session::ToolCallWrapper> {
    let mut tool_call_wrappers = Vec::new();
    for call in tool_calls_buffer {
        let call_id = call.id.clone();
        let tool_name = call.fn_name.clone();
        let args_str = if call.fn_args.is_empty() {
            "{}".to_string()
        } else {
            call.fn_args.clone()
        };
        let call_id = if call_id.is_empty() {
            uuid::Uuid::new_v4().to_string()
        } else {
            call_id
        };
        tool_call_wrappers.push(ri_sdk::session::ToolCallWrapper {
            id: call_id,
            name: tool_name,
            arguments: args_str,
        });
    }

    let _ = event_tx.send(EngineEvent::AssistantMessage {
        content: if accumulated_content.is_empty() {
            None
        } else {
            Some(accumulated_content.to_string())
        },
        reasoning: if accumulated_reasoning.is_empty() {
            None
        } else {
            Some(accumulated_reasoning.to_string())
        },
        tool_calls: Some(tool_call_wrappers.clone()),
    });

    let assistant_calls_typed: Vec<crate::api_types::ToolCall> = tool_call_wrappers
        .iter()
        .map(|tc| crate::api_types::ToolCall {
            id: tc.id.clone(),
            call_type: "function".into(),
            function: crate::api_types::FunctionCall {
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
            },
        })
        .collect();

    messages.push(crate::api_types::ChatMessage {
        role: MessageRole::Assistant,
        content: ContentField::text(accumulated_content.to_string()),
        tool_calls: if assistant_calls_typed.is_empty() {
            None
        } else {
            Some(assistant_calls_typed)
        },
        tool_call_id: None,
        reasoning_content: if accumulated_reasoning.is_empty() {
            None
        } else {
            Some(accumulated_reasoning.to_string())
        },
    });

    tool_call_wrappers
}

pub fn prepare_pending_tool_calls(
    tool_calls_buffer: &[crate::tool_call_buffer::ToolCallBuffer],
    tool_call_wrappers: &[ri_sdk::session::ToolCallWrapper],
    tools: &mut Vec<crate::api_types::ToolDefinition>,
    malformed_tool_attempts: &mut std::collections::HashMap<String, usize>,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
) -> Vec<PendingToolCall> {
    let mut pending_tool_calls = Vec::with_capacity(tool_calls_buffer.len());
    for (idx, call) in tool_calls_buffer.iter().enumerate() {
        let tool_call_wrapper = &tool_call_wrappers[idx];
        let call_id = tool_call_wrapper.id.clone();
        let tool_name = call.fn_name.clone();
        let args_str = if call.fn_args.is_empty() {
            "{}".to_string()
        } else {
            call.fn_args.clone()
        };
        let tool_args: crate::tool_args::ToolArgs =
            serde_json::from_str(&args_str).unwrap_or_default();
        if tool_args.parse_error.is_some() {
            let attempts = malformed_tool_attempts
                .entry(tool_name.clone())
                .or_default();
            *attempts += 1;
            if *attempts >= 2 {
                tools.retain(|tool| tool.function.name != tool_name);
                malformed_tool_attempts.remove(&tool_name);
            }
        } else {
            malformed_tool_attempts.remove(&tool_name);
        }
        let _ = event_tx.send(EngineEvent::ToolCall {
            call_id: call_id.clone(),
            name: tool_name.clone(),
            arguments: args_str.clone(),
        });
        pending_tool_calls.push(PendingToolCall {
            call_id,
            tool_name,
            args: ri_sdk::extension::ToolArguments::new(args_str),
        });
    }
    pending_tool_calls
}

pub fn stream_payload(
    chatgpt: &Option<crate::chatgpt_impl::chatgpt::ChatGptSession>,
    codex_stream: &mut crate::chatgpt_impl::chatgpt::CodexStream,
    raw: &str,
) -> Option<String> {
    if chatgpt.is_some() {
        codex_stream.push(raw)
    } else {
        Some(raw.to_string())
    }
}

/// Only successful explicit plan updates opt a turn into automatic continuation.
/// Never infer unfinished work from arbitrary prose or unrelated tool output.
#[derive(Default)]
pub struct ExecutionContinuation {
    pub working: bool,
}
impl ExecutionContinuation {
    pub fn observe(&mut self, name: &str, success: bool, output: &str) {
        if name != "execution_plan" || !success {
            return;
        }
        if let Ok(plan) = serde_json::from_str::<ri_sdk::execution::ExecutionPlan>(output) {
            if plan.validate().is_ok() {
                self.working = plan.status == ri_sdk::execution::ExecutionStatus::Working;
            }
        }
    }
    pub fn continue_after_text(&self) -> bool {
        self.working
    }
}

/// Append one tool-result message per call to the transcript the model sees.
///
/// Each result is bounded to `ceiling_tokens`
/// ([`ri_sdk::context::ContextConfig::message_ceiling`])
/// on the way in. A tool result larger than a share of the window is not
/// context, it is a payload: it cannot be compacted later (summarising it means
/// sending it), so a single runaway command could dead-end the whole turn. What
/// is bounded is only what the *model* reads — the full output still reaches the
/// UI and the session record through `EngineEvent::ToolResult`, and the marker
/// tells the model to re-read the file or re-run the command for the rest.
pub fn push_tool_result_messages(
    messages: &mut Vec<crate::api_types::ChatMessage>,
    calls: &[PendingToolCall],
    outcomes: &[crate::execution::ToolExecOutcome],
    supports_vision: bool,
    estimator: &dyn ri_sdk::context::TokenEstimator,
    ceiling_tokens: usize,
) {
    for (call, outcome) in calls.iter().zip(outcomes) {
        messages.push(crate::api_types::ChatMessage {
            role: MessageRole::Tool,
            content: ContentField::text(crate::text::elide_to_tokens(
                estimator,
                &outcome.output,
                ceiling_tokens,
            )),
            tool_calls: None,
            tool_call_id: Some(call.call_id.clone()),
            reasoning_content: None,
        });
        if supports_vision && !outcome.image_attachments.is_empty() {
            let mut blocks: Vec<ContentBlock> = vec![ContentBlock::text(format!(
                "{}{}` (call {}):",
                crate::text::TOOL_IMAGES_PREFIX,
                call.tool_name,
                call.call_id
            ))];
            for img in &outcome.image_attachments {
                match std::fs::read(&img.path) {
                    Ok(bytes) => {
                        let data_url =
                            format!("data:{};base64,{}", img.mime, BASE64.encode(&bytes));
                        blocks.push(ContentBlock::image_url(data_url, Some("high".to_string())));
                    }
                    Err(e) => log::warn!("Failed to read tool image {}: {}", img.path.display(), e),
                }
            }
            if blocks.len() > 1 {
                messages.push(crate::api_types::ChatMessage {
                    role: MessageRole::User,
                    content: ContentField::from_blocks(blocks),
                    tool_calls: None,
                    tool_call_id: None,
                    reasoning_content: None,
                });
            }
        }
    }
}
