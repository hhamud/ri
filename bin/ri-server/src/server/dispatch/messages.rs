//! Message dispatch handlers — edit, remove, and fetch entry content.

use super::super::db::provider::ProvidersRepository;
use super::super::types::{ActiveModelState, ActiveProfileState};
use super::super::{broadcast_to_session, send_processing_status};
use super::session::DispatchCtx;
use crate::server::session_engine::{context_overflow_message, persist_compaction};
use ri_engine::{Engine, EngineEvent, PromptExecutionRequest};
use ri_sdk::{
    protocol::{ErrorCode, ServerMessage},
    session::ChatMessageWrapper,
};
use ri_session::SessionManager;
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{mpsc, RwLock};

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) async fn handle_edit_message(
    ctx: &DispatchCtx<'_>,
    current_session: &Option<Arc<SessionManager>>,
    active_model: &ActiveModelState,
    active_profile: &ActiveProfileState,
    edit_handle: Option<&mut Option<tokio::task::JoinHandle<()>>>,
    subscribers: &Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    entry_id: Option<String>,
    entry_index: usize,
    new_content: String,
    annotations: Option<Vec<ri_sdk::protocol::EditAnnotation>>,
) {
    if let Some(ref session) = current_session {
        let execution_guard = ctx
            .db
            .session_worktree_lock(session.get_session_id())
            .await
            .lock_owned()
            .await;
        let working_dir = match super::session::direct_tool_working_dir(ctx.db, Some(session)).await
        {
            Ok(dir) => dir,
            Err(error) => {
                let _ = ctx.tx.send(ServerMessage::error(
                    ErrorCode::InvalidRequest,
                    error.to_string(),
                ));
                return;
            }
        };
        let target_id = if let Some(ref eid) = entry_id {
            Some(eid.clone())
        } else {
            let entries = session.get_all_entries().await;
            entries.get(entry_index).map(|e| e.id().to_string())
        };
        let Some(target_id) = target_id else {
            let _ = ctx.tx.send(ServerMessage::error(
                ErrorCode::InvalidMessage,
                "Cannot find entry to edit".to_string(),
            ));
            return;
        };
        let session_for_edit = session.clone();
        let tx_for_edit = ctx.tx.clone();
        match session.truncate_at(&target_id).await {
            Ok(()) => {
                let _ = tx_for_edit.send(ServerMessage::MessageEdited {
                    entry_id: target_id,
                });

                let prompt: String;
                if let Some(ref annos) = annotations {
                    prompt = format!(
                        "{}\n\nRevise the draft above. Apply these changes:\n\n{}\n\nOutput the full revised draft.",
                        new_content,
                        annos
                            .iter()
                            .enumerate()
                            .map(|(i, a)| format!("{}. {}", i + 1, a.note))
                            .collect::<Vec<_>>()
                            .join("\n")
                    );
                } else {
                    prompt = new_content.clone();
                }

                let entry_id = match session_for_edit
                    .append_message(ChatMessageWrapper::user(prompt.clone()))
                    .await
                {
                    Ok(id) => id,
                    Err(error) => {
                        let _ = tx_for_edit.send(ServerMessage::error(
                            ErrorCode::InternalError,
                            format!("Failed to persist session entry: {error}"),
                        ));
                        return;
                    }
                };
                let _ = tx_for_edit.send(ServerMessage::EntryPersisted {
                    session_id: session_for_edit.get_session_id().to_string(),
                    role: ri_sdk::message::MessageRole::User,
                    entry_id,
                    content: prompt.clone(),
                });

                if let Err(e) = session_for_edit.sync_all_to_db().await {
                    let _ = tx_for_edit.send(ServerMessage::error(
                        ErrorCode::InternalError,
                        format!("Failed to persist edited message: {e}"),
                    ));
                    return;
                }

                broadcast_to_session(
                    ctx.db,
                    subscribers,
                    session_for_edit.get_session_id(),
                    &active_model.model_id,
                    active_profile.id(),
                )
                .await;

                let model_context = session_for_edit.build_model_context().await;
                let history = model_context.messages;
                let compacted_summary = model_context.summary.map(|summary| summary.text);

                send_processing_status(ctx.tx, session_for_edit.get_session_id(), true, 0);

                // Resolve the active provider's context window from the
                // cached model catalog (populated by get_models/
                // refresh_models). A provider that publishes no window leaves
                // it unknown (0), which disables the local ceiling and lets the
                // provider reject a request that genuinely does not fit — the
                // same rule the session engine applies.
                let cached_cw: Option<u32> = ctx
                    .db
                    .as_ref()
                    .get_cached_models(&active_model.provider)
                    .await
                    .ok()
                    .and_then(|cached| cached.into_iter().find(|m| m.id == active_model.model_id))
                    .and_then(|m| m.context_window);
                let context_override = {
                    let mut ctx_conf = active_profile.context();
                    ctx_conf.context_window = cached_cw.unwrap_or(0) as usize;
                    Some(ctx_conf)
                };

                let tool_registry = ctx.tool_registry.clone();
                let model_config = ctx.model_config.clone();
                let http_client_clone = ctx.http_client.clone();
                let api_key_clone = ctx.api_key.clone();
                let tx_for_status = ctx.tx.clone();
                // `DispatchCtx` borrows the store; the spawned task needs it owned.
                let usage_store = (*ctx.usage_store).clone();
                // A provider that names its context window in a rejection stores
                // it on the model's catalog row, so later turns fold under it.
                let event_db = ctx.db.clone();
                let status_session_id = session_for_edit.get_session_id().to_string();

                let handle = tokio::spawn(async move {
                    let _execution_guard = execution_guard;
                    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<EngineEvent>();

                    let event_session = session_for_edit.clone();
                    let event_tx_frontend = tx_for_edit.clone();
                    let event_handle = tokio::spawn(async move {
                        while let Some(event) = event_rx.recv().await {
                            match event {
                                EngineEvent::StreamReset => {
                                    let _ = event_tx_frontend.send(ServerMessage::StreamReset {
                                        session_id: event_session.get_session_id().to_string(),
                                    });
                                }
                                EngineEvent::Chunk { content } => {
                                    let _ = event_tx_frontend.send(ServerMessage::chunk(
                                        event_session.get_session_id(),
                                        content,
                                    ));
                                }
                                EngineEvent::ReasoningChunk { content } => {
                                    let _ = event_tx_frontend.send(
                                        ServerMessage::chunk_with_reasoning(
                                            event_session.get_session_id(),
                                            "",
                                            content,
                                        ),
                                    );
                                }
                                EngineEvent::ChunkWithReasoning { content, reasoning } => {
                                    let _ = event_tx_frontend.send(
                                        ServerMessage::chunk_with_reasoning(
                                            event_session.get_session_id(),
                                            content,
                                            reasoning,
                                        ),
                                    );
                                }
                                EngineEvent::ToolCall {
                                    call_id,
                                    name,
                                    arguments,
                                } => {
                                    let _ = event_tx_frontend.send(ServerMessage::tool_call(
                                        event_session.get_session_id(),
                                        call_id,
                                        name,
                                        arguments,
                                    ));
                                }
                                EngineEvent::ToolTextDelta {
                                    call_id,
                                    tool_name,
                                    delta,
                                } => {
                                    let _ = event_tx_frontend.send(ServerMessage::tool_text_delta(
                                        event_session.get_session_id(),
                                        call_id,
                                        tool_name,
                                        delta,
                                    ));
                                }
                                EngineEvent::ToolProgress {
                                    call_id,
                                    output_chunk,
                                } => {
                                    let _ = event_tx_frontend.send(ServerMessage::tool_progress(
                                        event_session.get_session_id(),
                                        call_id,
                                        output_chunk,
                                    ));
                                }
                                EngineEvent::ToolResult {
                                    call_id,
                                    output,
                                    success,
                                    presentation,
                                } => {
                                    match event_session
                                        .append_message(ChatMessageWrapper::tool_with_presentation(
                                            &call_id,
                                            &output,
                                            presentation.clone(),
                                            success,
                                        ))
                                        .await
                                    {
                                        Ok(id) => id,
                                        Err(error) => {
                                            let _ = event_tx_frontend.send(ServerMessage::error(
                                                ErrorCode::InternalError,
                                                format!("Failed to persist session entry: {error}"),
                                            ));
                                            return;
                                        }
                                    };
                                    let _ = event_tx_frontend.send(ServerMessage::tool_result(
                                        event_session.get_session_id(),
                                        call_id,
                                        output,
                                        success,
                                        presentation,
                                    ));
                                }
                                EngineEvent::AssistantMessage {
                                    content,
                                    reasoning,
                                    tool_calls,
                                } => {
                                    let saved_content = content.clone().unwrap_or_default();
                                    let entry_id = match event_session
                                        .append_message(ChatMessageWrapper {
                                            role: ri_sdk::message::MessageRole::Assistant,
                                            content,
                                            tool_calls,
                                            tool_call_id: None,
                                            reasoning,
                                            tool_presentation: None,
                                            tool_success: None,
                                            content_blocks: None,
                                        })
                                        .await
                                    {
                                        Ok(id) => id,
                                        Err(error) => {
                                            let _ = event_tx_frontend.send(ServerMessage::error(
                                                ErrorCode::InternalError,
                                                format!("Failed to persist session entry: {error}"),
                                            ));
                                            return;
                                        }
                                    };
                                    let _ = event_tx_frontend.send(ServerMessage::EntryPersisted {
                                        session_id: event_session.get_session_id().to_string(),
                                        role: ri_sdk::message::MessageRole::Assistant,
                                        entry_id,
                                        content: saved_content,
                                    });
                                }
                                EngineEvent::MessageComplete { usage } => {
                                    let _ = event_tx_frontend.send(ServerMessage::complete(
                                        event_session.get_session_id(),
                                        uuid::Uuid::new_v4().to_string(),
                                        usage,
                                    ));
                                }
                                EngineEvent::InteractionComplete {
                                    usage,
                                    model,
                                    provider,
                                    session_id,
                                } => {
                                    // Same rule as the session engine: the
                                    // engine that spent the tokens records
                                    // them, not the socket on the way out.
                                    usage_store
                                        .record_interaction(
                                            session_id
                                                .as_deref()
                                                .unwrap_or(event_session.get_session_id()),
                                            &model,
                                            provider.as_deref(),
                                            &usage,
                                        )
                                        .await;
                                    let _ = event_tx_frontend.send(
                                        ServerMessage::interaction_complete_attributed(
                                            usage, model, provider, session_id,
                                        ),
                                    );
                                }
                                EngineEvent::ConnectionRetry { status } => {
                                    let _ =
                                        event_tx_frontend.send(ServerMessage::ConnectionRetry {
                                            session_id: event_session.get_session_id().to_string(),
                                            status,
                                        });
                                }
                                EngineEvent::InteractionInterrupted => {
                                    let _ = event_tx_frontend
                                        .send(ServerMessage::interaction_interrupted());
                                }
                                EngineEvent::TaskSnapshot { snapshot } => {
                                    let _ = event_tx_frontend
                                        .send(ServerMessage::task_snapshot(snapshot));
                                }
                                EngineEvent::TaskEvent { event } => {
                                    let _ =
                                        event_tx_frontend.send(ServerMessage::task_event(event));
                                }
                                EngineEvent::PanelNavigate {
                                    request_id,
                                    url,
                                    title,
                                } => {
                                    let _ = event_tx_frontend.send(ServerMessage::PanelNavigate {
                                        session_id: Some(
                                            session_for_edit.get_session_id().to_string(),
                                        ),
                                        request_id,
                                        url,
                                        title,
                                    });
                                }
                                EngineEvent::PanelCancel { request_id } => {
                                    let _ = event_tx_frontend.send(ServerMessage::PanelCancel {
                                        request_id,
                                        session_id: session_for_edit.get_session_id().to_string(),
                                    });
                                }
                                EngineEvent::PanelCommand {
                                    request_id,
                                    action,
                                    selector,
                                    value,
                                    js,
                                } => {
                                    let _ =
                                        event_tx_frontend.send(ServerMessage::PanelToolCommand {
                                            request_id,
                                            session_id: Some(
                                                session_for_edit.get_session_id().to_string(),
                                            ),
                                            action,
                                            selector,
                                            value,
                                            js,
                                        });
                                }
                                EngineEvent::ContextCompacted {
                                    summary,
                                    folded_messages,
                                    kept_messages,
                                    tokens_before,
                                    tokens_after,
                                    reason,
                                } => {
                                    persist_compaction(
                                        &event_session,
                                        &event_tx_frontend,
                                        summary,
                                        folded_messages,
                                        kept_messages,
                                        tokens_before,
                                        tokens_after,
                                        reason,
                                    )
                                    .await;
                                }
                                EngineEvent::ContextOverflow {
                                    estimated_tokens,
                                    context_window,
                                    heaviest,
                                } => {
                                    let _ = event_tx_frontend.send(ServerMessage::error(
                                        ErrorCode::InvalidRequest,
                                        context_overflow_message(
                                            estimated_tokens,
                                            context_window,
                                            &heaviest,
                                        ),
                                    ));
                                }
                                EngineEvent::ContextWindowLearned {
                                    model,
                                    provider,
                                    window,
                                } => {
                                    let Some(provider) =
                                        provider.filter(|name| !name.trim().is_empty())
                                    else {
                                        continue;
                                    };
                                    if let Err(error) = event_db
                                        .record_model_context_window(&provider, &model, window)
                                        .await
                                    {
                                        log::warn!(
                                            "could not store the learned {window}-token window for \
                                             {provider}/{model}: {error}"
                                        );
                                    }
                                }
                                EngineEvent::UserMessage { content } => {
                                    let entry_id = match event_session
                                        .append_message(ChatMessageWrapper::user(content.clone()))
                                        .await
                                    {
                                        Ok(id) => id,
                                        Err(error) => {
                                            let _ = event_tx_frontend.send(ServerMessage::error(
                                                ErrorCode::InternalError,
                                                format!("Failed to persist session entry: {error}"),
                                            ));
                                            return;
                                        }
                                    };
                                    let _ = event_tx_frontend.send(ServerMessage::EntryPersisted {
                                        session_id: event_session.get_session_id().to_string(),
                                        role: ri_sdk::message::MessageRole::User,
                                        entry_id,
                                        content,
                                    });
                                }
                            }
                        }
                    });

                    // Create a temporary engine for processing the edit
                    let edit_engine =
                        Engine::with_client(tool_registry, model_config, http_client_clone);
                    let result = edit_engine
                        .process_prompt(PromptExecutionRequest {
                            prompt,
                            history,
                            compacted_summary,
                            summarizer_override: None,
                            context_override,
                            api_key: api_key_clone,
                            model_override: None,
                            provider_override: None,
                            api_url_override: None,
                            api_key_override: None,
                            max_tokens_override: None,
                            persona_prompt: None,
                            attachments: None,
                            supports_vision: false,
                            session_id: None,
                            thinking_level: None,
                            working_dir,
                            event_tx,
                            cancel_token: tokio_util::sync::CancellationToken::new(),
                            steer_rx: None,
                        })
                        .await;
                    let _ = event_handle.await;
                    if let Err(e) = result {
                        log::error!("Edit prompt failed: {e}");
                    }
                    let _ = tx_for_status.send(ServerMessage::processing_status(
                        status_session_id,
                        false,
                        0,
                    ));
                });

                if let Some(inner_handle) = edit_handle {
                    *inner_handle = Some(handle);
                }
            }
            Err(e) => {
                let _ = ctx.tx.send(ServerMessage::error(
                    ErrorCode::InternalError,
                    format!("Edit failed: {}", e),
                ));
            }
        }
    }
}

#[allow(clippy::type_complexity)]
pub(crate) async fn handle_remove_message(
    ctx: &DispatchCtx<'_>,
    current_session: &Option<Arc<SessionManager>>,
    active_model: &ActiveModelState,
    active_profile: &ActiveProfileState,
    subscribers: &Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    entry_id: String,
) {
    if let Some(ref session) = current_session {
        match session.truncate_at(&entry_id).await {
            Ok(()) => {
                if let Err(e) = session.sync_all_to_db().await {
                    let _ = ctx.tx.send(ServerMessage::error(
                        ErrorCode::InternalError,
                        format!("Failed to persist message removal: {e}"),
                    ));
                    return;
                }
                let _ = ctx.tx.send(ServerMessage::MessageRemoved {
                    entry_id: entry_id.clone(),
                });
                broadcast_to_session(
                    ctx.db,
                    subscribers,
                    session.get_session_id(),
                    &active_model.model_id,
                    active_profile.id(),
                )
                .await;
            }
            Err(e) => {
                let _ = ctx.tx.send(ServerMessage::error(
                    ErrorCode::InvalidMessage,
                    format!("Failed to remove message: {}", e),
                ));
            }
        }
    }
}

pub(crate) async fn handle_get_entry_content(
    ctx: &DispatchCtx<'_>,
    current_session: &Option<Arc<SessionManager>>,
    entry_index: usize,
) {
    if let Some(ref session) = current_session {
        let context = session.build_session_context().await;
        if let Some(msg) = context.messages.get(entry_index) {
            let content = msg.content.clone().unwrap_or_default();
            let _ = ctx.tx.send(ServerMessage::History {
                role: msg.role,
                content,
                tool_calls: None,
                tool_call_id: None,
                reasoning: None,
                tool_presentation: None,
                tool_success: None,
                entry_index: Some(entry_index),
                created_at: context.timestamps.get(entry_index).cloned(),
            });
        }
    }
}
