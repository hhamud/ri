//! Tool execution for the ri engine.

use anyhow::Result;
use futures::future::join_all;
use ri_sdk::config::ToolOperation;
use ri_sdk::extension::{ToolArguments, ToolContext};
use ri_sdk::protocol::{TaskEventKind, TaskEventPayload, TaskSnapshotPayload, TaskSummaryPayload};
use ri_sdk::registry::ToolRegistry;
use ri_sdk::tool::ToolPresentation;
use std::collections::{BTreeSet, HashMap};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::execution::{PendingToolCall, ToolExecOutcome};
use crate::text::now_rfc3339;
use crate::{tool_args, EngineEvent};

#[derive(Debug)]
pub struct TaskEventUpdate {
    pub status: &'static str,
    pub progress_pct: Option<u8>,
    pub message: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

impl TaskEventUpdate {
    pub fn queued() -> Self {
        Self {
            status: "pending",
            progress_pct: Some(0),
            message: Some("Queued for execution".to_string()),
            started_at: None,
            finished_at: None,
        }
    }

    pub fn started(started_at: String) -> Self {
        Self {
            status: "in_progress",
            progress_pct: Some(10),
            message: Some("Task started".to_string()),
            started_at: Some(started_at),
            finished_at: None,
        }
    }

    pub fn finished(success: bool, finished_at: String) -> Self {
        Self {
            status: if success { "completed" } else { "failed" },
            progress_pct: Some(100),
            message: None,
            started_at: None,
            finished_at: Some(finished_at),
        }
    }
}

pub struct ToolExecutionRequest<'a> {
    pub tool_name: &'a str,
    pub args: &'a ri_sdk::extension::ToolArguments,
    pub call_id: &'a str,
    pub event_tx: &'a mpsc::UnboundedSender<EngineEvent>,
    pub tool_context: &'a ToolContext,
    pub cancel_token: &'a CancellationToken,
}

/// Borrowed engine state needed to run tools.
pub struct ToolRunner<'a> {
    pub tool_registry: &'a ToolRegistry,
}

impl ToolRunner<'_> {
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_tool_calls(
        &self,
        tool_calls: &[PendingToolCall],
        legacy_tool_policy: Option<&BTreeSet<String>>,
        event_tx: &mpsc::UnboundedSender<EngineEvent>,
        max_retries: usize,
        orchestrator_enabled: bool,
        tool_context: &ToolContext,
        cancel_token: &CancellationToken,
    ) -> Vec<ToolExecOutcome> {
        self.execute_tool_calls_with_prefetched(
            tool_calls,
            legacy_tool_policy,
            event_tx,
            max_retries,
            orchestrator_enabled,
            tool_context,
            cancel_token,
            HashMap::new(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn execute_tool_calls_with_prefetched(
        &self,
        tool_calls: &[PendingToolCall],
        _legacy_tool_policy: Option<&BTreeSet<String>>,
        event_tx: &mpsc::UnboundedSender<EngineEvent>,
        max_retries: usize,
        orchestrator_enabled: bool,
        tool_context: &ToolContext,
        cancel_token: &CancellationToken,
        mut prefetched: HashMap<String, ri_sdk::extension::ToolResult>,
    ) -> Vec<ToolExecOutcome> {
        // Propagate the session id from the tool context (set in process_prompt
        // from PromptExecutionRequest.session_id). Previously this was hardcoded
        // to `None`, which broke per-session tool state keying.
        let session_id = tool_context.session_id.clone();

        // Build a context that includes the session_id for workspace registration
        let session_ctx = ToolContext {
            session_id: session_id.clone(),
            ..tool_context.clone()
        };
        let tool_context = &session_ctx;

        if orchestrator_enabled {
            let _ = event_tx.send(EngineEvent::TaskSnapshot {
                snapshot: TaskSnapshotPayload {
                    session_id: session_id.clone(),
                    tasks: tool_calls
                        .iter()
                        .map(|call| {
                            make_task_event(
                                call,
                                TaskEventKind::Queued,
                                session_id.clone(),
                                TaskEventUpdate::queued(),
                            )
                        })
                        .collect(),
                    summary: TaskSummaryPayload {
                        total: tool_calls.len(),
                        pending: tool_calls.len(),
                        in_progress: 0,
                        completed: 0,
                        failed: 0,
                    },
                },
            });
        }

        if cancel_token.is_cancelled() {
            return tool_calls
                .iter()
                .map(|_| ToolExecOutcome {
                    output: "Tool execution cancelled by user".to_string(),
                    success: false,
                    image_attachments: Vec::new(),
                })
                .collect();
        }

        if should_parallelize_tool_calls(self.tool_registry, tool_calls) {
            log::info!(
            "Executing {} tool calls in parallel (read-only batch), parallel_safe={}, concurrency_used={}",
            tool_calls.len(),
            true,
            tool_calls.len()
        );

            let outputs = join_all(tool_calls.iter().map(|call| {
                let event_tx = event_tx.clone();
                let tool_name = call.tool_name.clone();
                let args = call.args.clone();
                let call_id = call.call_id.clone();
                let session_id = session_id.clone();
                let call_for_event = call.clone();
                let prefetched_result = prefetched.remove(&call.call_id);

                async move {
                    if orchestrator_enabled {
                        let start_ts = now_rfc3339();
                        let _ = event_tx.send(EngineEvent::TaskEvent {
                            event: make_task_event(
                                &call_for_event,
                                TaskEventKind::Started,
                                session_id.clone(),
                                TaskEventUpdate::started(start_ts),
                            ),
                        });
                    }

                    let outcome = self
                        .execute_tool_with_retries_or_prefetched(
                            ToolExecutionRequest {
                                tool_name: &tool_name,
                                args: &args,
                                call_id: &call_id,
                                event_tx: &event_tx,
                                tool_context,
                                cancel_token,
                            },
                            max_retries,
                            prefetched_result,
                        )
                        .await;

                    if orchestrator_enabled {
                        let _ = event_tx.send(EngineEvent::TaskEvent {
                            event: make_task_event(
                                &call_for_event,
                                if outcome.success {
                                    TaskEventKind::Completed
                                } else {
                                    TaskEventKind::Failed
                                },
                                session_id.clone(),
                                TaskEventUpdate::finished(outcome.success, now_rfc3339()),
                            ),
                        });
                    }

                    outcome
                }
            }))
            .await;

            return outputs;
        }

        let mut outputs = Vec::with_capacity(tool_calls.len());
        let mut index = 0usize;

        while index < tool_calls.len() {
            if cancel_token.is_cancelled() {
                break;
            }
            if is_parallel_safe_call(self.tool_registry, &tool_calls[index]) {
                let start = index;
                while index < tool_calls.len()
                    && is_parallel_safe_call(self.tool_registry, &tool_calls[index])
                {
                    index += 1;
                }
                let segment = &tool_calls[start..index];

                if segment.len() > 1 {
                    log::info!(
                    "Executing {} tool calls in parallel (read-only segment), parallel_safe={}, concurrency_used={}",
                    segment.len(),
                    true,
                    segment.len()
                );
                    let segment_outputs = join_all(segment.iter().map(|call| {
                        let event_tx = event_tx.clone();
                        let tool_name = call.tool_name.clone();
                        let args = call.args.clone();
                        let call_id = call.call_id.clone();
                        let session_id = session_id.clone();
                        let call_for_event = call.clone();
                        let prefetched_result = prefetched.remove(&call.call_id);

                        async move {
                            if orchestrator_enabled {
                                let start_ts = now_rfc3339();
                                let _ = event_tx.send(EngineEvent::TaskEvent {
                                    event: make_task_event(
                                        &call_for_event,
                                        TaskEventKind::Started,
                                        session_id.clone(),
                                        TaskEventUpdate::started(start_ts),
                                    ),
                                });
                            }

                            let outcome = self
                                .execute_tool_with_retries_or_prefetched(
                                    ToolExecutionRequest {
                                        tool_name: &tool_name,
                                        args: &args,
                                        call_id: &call_id,
                                        event_tx: &event_tx,
                                        tool_context,
                                        cancel_token,
                                    },
                                    max_retries,
                                    prefetched_result,
                                )
                                .await;

                            if orchestrator_enabled {
                                let _ = event_tx.send(EngineEvent::TaskEvent {
                                    event: make_task_event(
                                        &call_for_event,
                                        if outcome.success {
                                            TaskEventKind::Completed
                                        } else {
                                            TaskEventKind::Failed
                                        },
                                        session_id.clone(),
                                        TaskEventUpdate::finished(outcome.success, now_rfc3339()),
                                    ),
                                });
                            }
                            outcome
                        }
                    }))
                    .await;
                    outputs.extend(segment_outputs);
                } else if let Some(call) = segment.first() {
                    if orchestrator_enabled {
                        let start_ts = now_rfc3339();
                        let _ = event_tx.send(EngineEvent::TaskEvent {
                            event: make_task_event(
                                call,
                                TaskEventKind::Started,
                                session_id.clone(),
                                TaskEventUpdate::started(start_ts),
                            ),
                        });
                    }

                    let prefetched_result = prefetched.remove(&call.call_id);
                    let output = self
                        .execute_tool_with_retries_or_prefetched(
                            ToolExecutionRequest {
                                tool_name: &call.tool_name,
                                args: &call.args,
                                call_id: &call.call_id,
                                event_tx,
                                tool_context,
                                cancel_token,
                            },
                            max_retries,
                            prefetched_result,
                        )
                        .await;
                    if orchestrator_enabled {
                        let _ = event_tx.send(EngineEvent::TaskEvent {
                            event: make_task_event(
                                call,
                                if output.success {
                                    TaskEventKind::Completed
                                } else {
                                    TaskEventKind::Failed
                                },
                                session_id.clone(),
                                TaskEventUpdate::finished(output.success, now_rfc3339()),
                            ),
                        });
                    }
                    outputs.push(output);
                }
            } else {
                let call = &tool_calls[index];
                if orchestrator_enabled {
                    let start_ts = now_rfc3339();
                    let _ = event_tx.send(EngineEvent::TaskEvent {
                        event: make_task_event(
                            call,
                            TaskEventKind::Started,
                            session_id.clone(),
                            TaskEventUpdate::started(start_ts),
                        ),
                    });
                }

                let output = self
                    .execute_tool_with_retries(
                        ToolExecutionRequest {
                            tool_name: &call.tool_name,
                            args: &call.args,
                            call_id: &call.call_id,
                            event_tx,
                            tool_context,
                            cancel_token,
                        },
                        max_retries,
                    )
                    .await;
                if orchestrator_enabled {
                    let _ = event_tx.send(EngineEvent::TaskEvent {
                        event: make_task_event(
                            call,
                            if output.success {
                                TaskEventKind::Completed
                            } else {
                                TaskEventKind::Failed
                            },
                            session_id.clone(),
                            TaskEventUpdate::finished(output.success, now_rfc3339()),
                        ),
                    });
                }
                outputs.push(output);
                index += 1;
            }
        }

        // Pad outputs with cancelled results to match tool_calls length
        while outputs.len() < tool_calls.len() {
            outputs.push(ToolExecOutcome {
                output: "Tool execution cancelled by user".to_string(),
                success: false,
                image_attachments: Vec::new(),
            });
        }

        if orchestrator_enabled {
            let completed = outputs.iter().filter(|o| o.success).count();
            let failed = outputs.len().saturating_sub(completed);
            let _ = event_tx.send(EngineEvent::TaskSnapshot {
                snapshot: TaskSnapshotPayload {
                    session_id,
                    tasks: Vec::new(),
                    summary: TaskSummaryPayload {
                        total: outputs.len(),
                        pending: 0,
                        in_progress: 0,
                        completed,
                        failed,
                    },
                },
            });
        }

        outputs
    }

    pub async fn execute_tool_direct(
        &self,
        name: &str,
        args: &str,
        tool_context: &ToolContext,
    ) -> Result<ri_sdk::extension::ToolResult> {
        self.tool_registry
            .execute(name, ToolArguments::new(args), tool_context)
            .await
    }

    pub async fn execute_tool_with_retries(
        &self,
        request: ToolExecutionRequest<'_>,
        max_retries: usize,
    ) -> ToolExecOutcome {
        self.execute_tool_with_retries_or_prefetched(request, max_retries, None)
            .await
    }

    async fn execute_tool_with_retries_or_prefetched(
        &self,
        request: ToolExecutionRequest<'_>,
        max_retries: usize,
        prefetched: Option<ri_sdk::extension::ToolResult>,
    ) -> ToolExecOutcome {
        let ToolExecutionRequest {
            tool_name,
            args,
            call_id,
            event_tx,
            tool_context,
            cancel_token,
        } = request;

        let args_json = args.as_str().to_string();
        let tool_args: tool_args::ToolArgs = serde_json::from_str(&args_json).unwrap_or_default();
        if let Some(parse_error) = tool_args.parse_error {
            return emit_tool_result(event_tx, call_id, parse_error.to_string(), false, None).await;
        }

        // Execute in the session workspace. The cage policy is the permission check.
        let mut tool_ctx = tool_context.clone();
        tool_ctx.cancel_token = cancel_token.clone();
        tool_ctx.current_tool_call_id = Some(call_id.to_string());
        if cancel_token.is_cancelled() {
            let msg = "Tool execution cancelled by user".to_string();
            return emit_tool_result(event_tx, call_id, msg, false, None).await;
        }

        if let Some(mut tool_result) = prefetched {
            tool_result.presentation = Some(audit_presentation(
                tool_name,
                tool_result.presentation.take(),
            ));
            let output = if tool_result.is_success() {
                tool_result.output.clone()
            } else {
                tool_result
                    .error_message()
                    .unwrap_or("Unknown error")
                    .to_string()
            };
            let outcome = emit_tool_result(
                event_tx,
                call_id,
                output,
                tool_result.is_success(),
                tool_result.presentation.clone(),
            )
            .await;
            return ToolExecOutcome {
                image_attachments: tool_result.image_attachments.clone(),
                ..outcome
            };
        }
        for attempt in 0..=max_retries {
            match self
                .tool_registry
                .execute(tool_name, &args_json, &tool_ctx)
                .await
            {
                Ok(mut tool_result) => {
                    tool_result.presentation = Some(audit_presentation(
                        tool_name,
                        tool_result.presentation.take(),
                    ));
                    let output = if tool_result.is_success() {
                        tool_result.output.clone()
                    } else {
                        tool_result
                            .error_message()
                            .unwrap_or("Unknown error")
                            .to_string()
                    };

                    let outcome = emit_tool_result(
                        event_tx,
                        call_id,
                        output,
                        tool_result.is_success(),
                        tool_result.presentation.clone(),
                    )
                    .await;
                    return ToolExecOutcome {
                        image_attachments: tool_result.image_attachments.clone(),
                        ..outcome
                    };
                }
                Err(e) => {
                    let err_msg = format!("Tool execution failed: {}", e);

                    // On last attempt, return error
                    if attempt == max_retries {
                        return emit_tool_result(event_tx, call_id, err_msg, false, None).await;
                    }

                    // Wait before retry with exponential backoff
                    tokio::time::sleep(tokio::time::Duration::from_millis(
                        100 * (attempt + 1) as u64,
                    ))
                    .await;

                    if cancel_token.is_cancelled() {
                        return emit_tool_result(
                            event_tx,
                            call_id,
                            "Tool execution cancelled by user".to_string(),
                            false,
                            None,
                        )
                        .await;
                    }
                }
            }
        }

        ToolExecOutcome {
            output: "Unexpected: max retries exceeded".to_string(),
            success: false,
            image_attachments: Vec::new(),
        }
    }
}

pub fn audit_presentation(
    tool_name: &str,
    presentation: Option<ToolPresentation>,
) -> ToolPresentation {
    let operation = ToolOperation::from_tool_name(tool_name);
    let mut presentation = presentation.unwrap_or_default();
    presentation.operation.get_or_insert(operation);
    presentation
}

/// Whether this call may run concurrently with the rest of its batch.
///
/// The extension answers, per call, because the same tool can be read-only in
/// one action and mutating in the next. An unregistered tool is never safe:
/// the engine cannot know what it touches.
pub fn is_parallel_safe_call(registry: &ToolRegistry, call: &PendingToolCall) -> bool {
    registry
        .get(&call.tool_name)
        .is_some_and(|extension| extension.parallel_safe(&call.args))
}

/// Determine whether a batch of tool calls should run in parallel.
pub fn should_parallelize_tool_calls(
    registry: &ToolRegistry,
    tool_calls: &[PendingToolCall],
) -> bool {
    tool_calls.len() > 1
        && tool_calls
            .iter()
            .all(|call| is_parallel_safe_call(registry, call))
}

/// Emit a tool result immediately.
/// Pure domain event — callers should also persist to SessionManager separately.
pub async fn emit_tool_result(
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
    call_id: &str,
    output: String,
    success: bool,
    presentation: Option<ri_sdk::tool::ToolPresentation>,
) -> ToolExecOutcome {
    let _ = event_tx.send(EngineEvent::ToolResult {
        call_id: call_id.to_string(),
        output: output.clone(),
        success,
        presentation,
    });
    ToolExecOutcome {
        output,
        success,
        image_attachments: Vec::new(),
    }
}

pub fn make_task_event(
    call: &PendingToolCall,
    kind: TaskEventKind,
    session_id: Option<String>,
    update: TaskEventUpdate,
) -> TaskEventPayload {
    TaskEventPayload {
        task_id: call.call_id.clone(),
        parent_id: Some("tool_batch_root".to_string()),
        title: format!("{} {}", call.tool_name, call.call_id),
        kind,
        status: update.status.to_string(),
        progress_pct: update.progress_pct,
        message: update.message,
        started_at: update.started_at,
        updated_at: now_rfc3339(),
        finished_at: update.finished_at,
        depth: 1,
        session_id,
    }
}
