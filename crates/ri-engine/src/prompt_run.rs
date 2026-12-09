//! The prompt execution loop.

use anyhow::{Context, Result};
use futures::{StreamExt, TryStreamExt};
use ri_sdk::config::ModelConfig;
use ri_sdk::content::ContentField;
use ri_sdk::context::{TiktokenEstimator, TokenEstimator, WordCountEstimator};
use ri_sdk::message::MessageRole;
use ri_sdk::protocol::TokenUsage;
use ri_sdk::registry::ToolRegistry;
use std::collections::HashMap;

use crate::execution::{PendingToolCall, ToolExecOutcome};
use crate::{EngineEvent, PromptExecutionRequest};

use crate::compaction::CompactionState;
use crate::context::stream_payload;
use crate::context::ExecutionContinuation;

/// How many times one model turn may recover from a provider refusing the
/// request as too long. One is enough: the refusal states the window, so a
/// second refusal means folding cannot make the request fit.
const MAX_CONTEXT_RECOVERIES: usize = 1;

/// Nudge sent when a turn produced reasoning but no answer and no tool calls.
const NUDGE_EMPTY_TURN: &str = include_str!("../../../prompts/nudge-empty-turn.md");

/// Nudge sent while an `execution_plan` is still `working` but the model has
/// stopped calling tools.
const NUDGE_CHECKLIST_CONTINUE: &str = include_str!("../../../prompts/nudge-checklist-continue.md");

/// Borrowed engine state used by the prompt loop.
pub struct EngineCtx<'a> {
    pub tool_registry: &'a ToolRegistry,
    pub model_config: &'a ModelConfig,
    pub http_client: &'a reqwest::Client,
}

impl EngineCtx<'_> {
    pub fn context(&self) -> crate::context::EngineCtx<'_> {
        crate::context::EngineCtx {
            tool_registry: self.tool_registry,
            model_config: self.model_config,
            http_client: self.http_client,
        }
    }

    pub fn tools(&self) -> crate::tool_exec::ToolRunner<'_> {
        crate::tool_exec::ToolRunner {
            tool_registry: self.tool_registry,
        }
    }

    pub async fn process_prompt(&self, request: PromptExecutionRequest) -> Result<String> {
        let PromptExecutionRequest {
            prompt,
            history,
            context_override,
            api_key,
            model_override,
            provider_override,
            persona_prompt,
            event_tx,
            session_id,
            // session removed
            cancel_token,
            api_url_override,
            api_key_override,
            max_tokens_override,
            attachments,
            supports_vision,
            thinking_level,
            working_dir,
            compacted_summary,
            summarizer_override,
            mut steer_rx,
        } = request;
        // An empty summary is no summary: keeping it would shift the fold
        // window past the first real message.
        let compacted_summary = compacted_summary.filter(|summary| !summary.trim().is_empty());

        const MAX_TOOL_RETRIES: usize = 3;
        let (api_base, api_key_for_request) = self.resolve_api_target(
            api_url_override.as_deref(),
            api_key.as_deref(),
            api_key_override.as_deref(),
        )?;
        let orchestrator_enabled = should_use_orchestrator(&prompt);
        let orchestrator_reason = orchestrator_reason(&prompt);
        log::info!(
            "orchestrator_enabled={} orchestrator_reason={}",
            orchestrator_enabled,
            orchestrator_reason
        );

        let system_prompt = persona_prompt.unwrap_or_default();
        // The window this request is planned against. A provider that refuses
        // the request as too long replaces it with the number it enforces.
        let mut context_config =
            context_override.unwrap_or_else(|| self.model_config.context.clone());
        let mut tool_context = self.context().prepare_tool_context(
            &working_dir,
            attachments.as_deref(),
            &event_tx,
            &api_base,
            api_key_for_request.as_deref(),
            model_override.as_deref(),
            session_id.as_deref(),
        )?;

        tool_context.provider_name = provider_override.clone();

        let mut messages = self.context().build_initial_messages(
            system_prompt,
            compacted_summary.clone(),
            history,
            supports_vision,
        );
        // Checklist-driven compaction state: the summary that replaced older
        // steps, and the checklist most recently published in the transcript.
        let mut compaction_state = CompactionState {
            summary: compacted_summary,
            last_plan: crate::compaction::latest_plan(&messages),
            compactions: 0,
        };

        let mut empty_response_retries_remaining = 1usize;
        let effective_content = self
            .context()
            .build_user_content(&prompt, attachments.as_deref(), supports_vision)
            .await?;

        // Add current prompt
        messages.push(crate::api_types::ChatMessage {
            role: MessageRole::User,
            content: effective_content,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        });

        // Expose permitted tools on every request; the model chooses whether to use them.
        let mut tools = self.context().build_openai_tools();
        log::info!("tools_offered={}", tools.len());
        let client = self.http_client.clone();
        let active_model = model_override.unwrap_or_else(|| self.model_config.model.clone());
        let usage_model = active_model.clone();
        // Attribute the usage record to the real session so the Usage Log
        // session_id column reflects the originating session instead of the
        // "legacy" fallback.
        let usage_session_id = session_id.clone();
        let mut total_tokens = TokenUsage {
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            cache_hit_tokens: 0,
            cache_miss_tokens: 0,
        };
        let mut execution_continuation = ExecutionContinuation::default();
        let mut malformed_tool_attempts: HashMap<String, usize> = HashMap::new();
        let mut stream_attempt = 1;
        // One refusal per turn is recoverable: the provider states its real
        // window, history is folded under it and the request is retried. A
        // second refusal means folding cannot help, so the error stands.
        let mut context_recoveries = 0usize;

        // Tool loop - continue until no more tool calls
        // Returns the final accumulated content when done
        let estimator = context_estimator();
        let summarizer: Box<dyn crate::compaction::SliceSummarizer> = match summarizer_override {
            Some(summarizer) => summarizer,
            None => Box::new(crate::compaction::ModelSummarizer {
                client: self.http_client.clone(),
                api_base: api_base.clone(),
                api_key: api_key_for_request.clone(),
                model: active_model.clone(),
            }),
        };
        // Leave room for the completion the request asks for. When the model
        // publishes no output limit, reserve a quarter of the window so a
        // compacted prompt cannot crowd the answer out.
        let reserved_output = max_tokens_override
            .or(self.model_config.max_tokens)
            .map(|tokens| tokens as usize)
            .unwrap_or_else(|| (context_config.context_window / 4).clamp(1_024, 4_096));

        let mut token_cache = crate::text::TokenEstimateCache::default();

        let final_content = loop {
            // Check cancellation before each LLM round-trip
            ensure_not_cancelled(&cancel_token, &event_tx, "")?;

            // Keep the request inside the window by compacting, never by
            // silently dropping history. Fails loudly when nothing can shrink.
            crate::compaction::enforce_budget_cached(
                &mut messages,
                &mut compaction_state,
                &tools,
                &context_config,
                reserved_output,
                summarizer.as_ref(),
                &event_tx,
                estimator.as_ref(),
                &mut token_cache,
            )
            .await?;

            // Build request body
            let request_body = crate::api_types::ChatCompletionRequest {
                model: active_model.clone(),
                messages: messages.clone(),
                tools: if tools.is_empty() {
                    None
                } else {
                    Some(tools.clone())
                },
                tool_choice: if tools.is_empty() {
                    None
                } else {
                    Some("auto".into())
                },
                parallel_tool_calls: if tools.is_empty() { None } else { Some(true) },
                max_tokens: max_tokens_override.or(self.model_config.max_tokens),
                temperature: self.model_config.temperature.map(|t| t as f64),
                reasoning_effort: thinking_level
                    .and_then(|l| l.reasoning_effort_for_model(&active_model))
                    .map(|s| s.to_string()),
                stream: Some(true),
            };

            let (chatgpt, response) = match crate::chatgpt_impl::request::send_chat_request(
                &client,
                api_base.as_str(),
                api_key_for_request.as_deref(),
                self.model_config.chatgpt_origin.as_deref(),
                &request_body,
                &event_tx,
                &cancel_token,
            )
            .await
            {
                Ok(sent) => sent,
                Err(error) => {
                    // A provider that refuses the request as too long has just
                    // named the window it enforces. Learn it, fold history to
                    // fit and retry, instead of ending the turn on a raw
                    // provider string nobody can act on.
                    let Some(rejection) = recoverable_refusal(&error, context_recoveries) else {
                        if context_recoveries >= MAX_CONTEXT_RECOVERIES {
                            log::error!(
                                "provider refused the retried request as too long: {error}"
                            );
                        }
                        return Err(error);
                    };
                    context_recoveries += 1;
                    // The window the provider named is a fact about the model,
                    // not about this attempt: it is worth persisting even when
                    // folding still cannot make the request fit, otherwise the
                    // next turn learns the same number from another 400.
                    let stated = rejection.window.filter(|window| *window > 0);
                    let recovered = crate::compaction::recover_from_overflow(
                        &mut messages,
                        &mut compaction_state,
                        &tools,
                        &mut context_config,
                        reserved_output,
                        rejection,
                        summarizer.as_ref(),
                        &event_tx,
                        estimator.as_ref(),
                        &mut token_cache,
                    )
                    .await;
                    if let Some(window) = stated {
                        let _ = event_tx.send(EngineEvent::ContextWindowLearned {
                            model: active_model.clone(),
                            provider: provider_override.clone(),
                            window,
                        });
                    }
                    recovered?;
                    ensure_not_cancelled(&cancel_token, &event_tx, "")?;
                    continue;
                }
            };

            // Buffer for accumulating the full response
            let mut accumulated_content = String::new();
            let mut accumulated_reasoning = String::new();
            let mut tool_calls_buffer: Vec<crate::tool_call_buffer::ToolCallBuffer> = Vec::new();
            let mut prefetched_tool_results: HashMap<String, ri_sdk::extension::ToolResult> =
                HashMap::new();

            // Commit usage only after a complete stream, like content and tool calls.
            let mut turn_usage = TokenUsage {
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                cache_hit_tokens: 0,
                cache_miss_tokens: 0,
            };
            let stream_result: Result<()> = async {
                // Stream the response
                log::debug!("Starting to stream response...");
                let mut chunk_count = 0;
                let stream = response.bytes_stream().map_err(std::io::Error::other);
                let events = ri_sdk::api::sse::decode(tokio_util::io::StreamReader::new(stream));
                futures::pin_mut!(events);
                let mut codex_stream = crate::chatgpt_impl::chatgpt::CodexStream::new();
                // Track how much artifact content we've already streamed (per tool call index)
                let mut prev_artifact_content_len: HashMap<usize, usize> = HashMap::new();
                // Overlap execution of completed leading `parallel_safe` tool calls while
                // subsequent tool calls are still streaming from the LLM. Results are buffered
                // until after the stream finishes and the AssistantMessage is emitted.
                type SpeculativeFuture<'f> = std::pin::Pin<
                    Box<
                        dyn std::future::Future<
                                Output = (String, anyhow::Result<ri_sdk::extension::ToolResult>),
                            > + Send
                            + 'f,
                    >,
                >;
                let mut speculative_futs: futures::stream::FuturesUnordered<SpeculativeFuture<'_>> =
                    futures::stream::FuturesUnordered::new();
                let mut next_speculative_idx: usize = 0;
                let mut speculative_prefix_safe = true;
                let base_speculative_ctx = {
                    let mut ctx = tool_context.clone();
                    ctx.cancel_token = cancel_token.clone();
                    ctx
                };
                loop {
                    let event = tokio::select! {
                        biased;
                        _ = cancel_token.cancelled() => {
                            ensure_not_cancelled(&cancel_token, &event_tx, " during streaming")?;
                            unreachable!();
                        }
                        Some((call_id, res)) = speculative_futs.next(), if !speculative_futs.is_empty() => {
                            if let Ok(tool_result) = res {
                                prefetched_tool_results.insert(call_id, tool_result);
                            }
                            continue;
                        }
                        event = events.next() => event,
                    };
                    let Some(event) = event else { break };
                    let event = event?;
                    ensure_not_cancelled(&cancel_token, &event_tx, " during streaming")?;
                    chunk_count += 1;
                    log::trace!("Received SSE event {}", chunk_count);
                    let raw = event.as_str();
                    let Some(data) = stream_payload(&chatgpt, &mut codex_stream, raw) else {
                        continue;
                    };
                    let chunk = match serde_json::from_str::<
                        crate::streaming_types::ChatCompletionChunk,
                    >(&data)
                    {
                        Ok(c) => Some(c),
                        Err(e) => return Err(e).context("invalid provider stream event"),
                    };
                    if let Some(chunk) = chunk {
                        if let Some(delta) = chunk.choices.first().map(|ch| &ch.delta) {
                            crate::context::apply_stream_chunk(
                                delta,
                                &mut accumulated_reasoning,
                                &mut accumulated_content,
                                &mut tool_calls_buffer,
                                &mut prev_artifact_content_len,
                                &event_tx,
                            )?;
                        }

                        // Once the provider moves on to a subsequent tool call index,
                        // earlier tool calls have finished streaming their arguments.
                        while speculative_prefix_safe
                            && tool_calls_buffer.len() > next_speculative_idx + 1
                        {
                            let idx = next_speculative_idx;
                            next_speculative_idx += 1;
                            let call = &tool_calls_buffer[idx];
                            let fn_name = call.fn_name.trim();
                            if fn_name.is_empty() {
                                continue;
                            }
                            let args_str = if call.fn_args.trim().is_empty() {
                                "{}"
                            } else {
                                call.fn_args.as_str()
                            };
                            let parsed_ok =
                                serde_json::from_str::<serde::de::IgnoredAny>(args_str).is_ok();
                            let tool_args = ri_sdk::extension::ToolArguments::new(args_str);
                            let is_safe = parsed_ok
                                && self
                                    .tool_registry
                                    .get(fn_name)
                                    .is_some_and(|ext| ext.parallel_safe(&tool_args));
                            if !is_safe {
                                speculative_prefix_safe = false;
                                break;
                            }
                            if call.id.is_empty() {
                                continue;
                            }
                            let call_id = call.id.clone();
                            let tool_name = fn_name.to_string();
                            let mut call_ctx = base_speculative_ctx.clone();
                            call_ctx.current_tool_call_id = Some(call_id.clone());
                            let registry = self.tool_registry;
                            speculative_futs.push(Box::pin(async move {
                                let res = registry.execute(&tool_name, tool_args, &call_ctx).await;
                                (call_id, res)
                            }));
                        }

                        // Accumulate usage from typed struct
                        if let Some(usage) = chunk.usage.as_ref() {
                            crate::chatgpt_impl::request::accumulate_usage(&mut turn_usage, usage);
                        }
                    }
                }

                // Finish any in-flight speculative calls (usually already done).
                while !speculative_futs.is_empty() {
                    tokio::select! {
                        biased;
                        _ = cancel_token.cancelled() => {
                            ensure_not_cancelled(&cancel_token, &event_tx, " during streaming")?;
                            unreachable!();
                        }
                        Some((call_id, res)) = speculative_futs.next() => {
                            if let Ok(tool_result) = res {
                                prefetched_tool_results.insert(call_id, tool_result);
                            }
                        }
                    }
                }

                Ok(())
            }
            .await;
            if let Err(error) = stream_result {
                if crate::chatgpt_impl::connection_retry::retryable_stream_error(&error)
                    && stream_attempt < crate::chatgpt_impl::connection_retry::MAX_ATTEMPTS
                {
                    log::warn!(
                        "Provider stream interrupted; retrying model turn (attempt {})",
                        stream_attempt + 1
                    );
                    crate::chatgpt_impl::connection_retry::wait_for_stream_retry(
                        stream_attempt,
                        &event_tx,
                        &cancel_token,
                    )
                    .await?;
                    stream_attempt += 1;
                    // No messages or tool results from this incomplete turn were committed.
                    // Previously completed tool rounds remain in `messages` and are not replayed.
                    continue;
                }
                return Err(error);
            }
            stream_attempt = 1;
            // A completed round restores the recovery budget: a later refusal
            // in this turn is a new request, not the one already folded to fit.
            context_recoveries = 0;
            total_tokens.prompt_tokens += turn_usage.prompt_tokens;
            total_tokens.completion_tokens += turn_usage.completion_tokens;
            total_tokens.total_tokens += turn_usage.total_tokens;
            total_tokens.cache_hit_tokens += turn_usage.cache_hit_tokens;
            total_tokens.cache_miss_tokens += turn_usage.cache_miss_tokens;

            // Send intermediate completion
            let _ = event_tx.send(EngineEvent::MessageComplete {
                usage: total_tokens.clone(),
            });

            // A Codex reasoning item occupies an earlier output_index and
            // leaves an empty slot. Only named function calls are tools.
            tool_calls_buffer.retain(|call| !call.fn_name.trim().is_empty());

            // Handle tool calls - if none, we're done
            if !tool_calls_buffer.is_empty() {
                let tool_call_wrappers = crate::context::push_assistant_tool_message(
                    &mut messages,
                    &tool_calls_buffer,
                    &accumulated_content,
                    &accumulated_reasoning,
                    &event_tx,
                );

                let pending_tool_calls = crate::context::prepare_pending_tool_calls(
                    &tool_calls_buffer,
                    &tool_call_wrappers,
                    &mut tools,
                    &mut malformed_tool_attempts,
                    &event_tx,
                );

                let tool_outputs = self
                    .tools()
                    .execute_tool_calls_with_prefetched(
                        &pending_tool_calls,
                        None,
                        &event_tx,
                        MAX_TOOL_RETRIES,
                        orchestrator_enabled,
                        &tool_context,
                        &cancel_token,
                        prefetched_tool_results,
                    )
                    .await;

                ensure_not_cancelled(&cancel_token, &event_tx, "")?;

                for (call, result) in pending_tool_calls.iter().zip(&tool_outputs) {
                    execution_continuation.observe(&call.tool_name, result.success, &result.output);
                }

                // Add bounded tool result messages for next LLM iteration.
                crate::context::push_tool_result_messages(
                    &mut messages,
                    &pending_tool_calls,
                    &tool_outputs,
                    supports_vision,
                    estimator.as_ref(),
                    context_config.message_ceiling(),
                );

                // Checklist boundary: a completed step is a checkpoint, not an
                // order to fold. `completed_steps` is always consulted — it is
                // what advances the remembered plan — but the transcript only
                // folds once the request is actually filling the window, and
                // then only the trail behind the live round.
                let completed =
                    completed_steps(&mut compaction_state, &pending_tool_calls, &tool_outputs);
                if !completed.is_empty() {
                    let estimate = token_cache.estimate_request(
                        estimator.as_ref(),
                        &messages,
                        &tools,
                        reserved_output,
                    );
                    fold_completed_step(
                        &mut messages,
                        &mut compaction_state,
                        &completed,
                        estimate,
                        &context_config,
                        summarizer.as_ref(),
                        &event_tx,
                        estimator.as_ref(),
                        reserved_output,
                        &mut token_cache,
                    )
                    .await;
                }

                // Drain any pending steer messages injected by the frontend
                // mid-interaction. Each steer message becomes a user message in
                // the conversation so the model can react to it on the next turn.
                if let Some(rx) = &mut steer_rx {
                    while let Ok(steer_content) = rx.try_recv() {
                        // A user steer can change scope or request discussion only.
                        // Require a fresh working update before auto-continuing.
                        execution_continuation.working = false;
                        let _ = event_tx.send(EngineEvent::UserMessage {
                            content: steer_content.clone(),
                        });
                        messages.push(crate::api_types::ChatMessage {
                            role: MessageRole::User,
                            content: ContentField::text(steer_content),
                            tool_calls: None,
                            tool_call_id: None,
                            reasoning_content: None,
                        });
                    }
                }

                // Continue to next iteration with tool results
                continue;
            } else if accumulated_content.trim().is_empty()
                && empty_response_retries_remaining > 0
                && !accumulated_reasoning.trim().is_empty()
            {
                empty_response_retries_remaining -= 1;
                messages.push(crate::api_types::ChatMessage {
                    role: MessageRole::System,
                    content: ContentField::text(NUDGE_EMPTY_TURN.trim_end()),
                    tool_calls: None,
                    tool_call_id: None,
                    reasoning_content: None,
                });
                continue;
            }

            // A text-only progress update is not a checklist boundary. Continue
            // while explicitly working; cancellation is checked every round.
            if execution_continuation.continue_after_text() {
                crate::context::emit_final_assistant(
                    &mut messages,
                    &event_tx,
                    &accumulated_content,
                    &accumulated_reasoning,
                );
                messages.push(crate::api_types::ChatMessage {
                    role: MessageRole::System,
                    content: ContentField::text(NUDGE_CHECKLIST_CONTINUE.trim_end()),
                    tool_calls: None,
                    tool_call_id: None,
                    reasoning_content: None,
                });
                continue;
            }

            // No tool calls - this is a complete response

            // Add assistant message to history
            crate::context::emit_final_assistant(
                &mut messages,
                &event_tx,
                &accumulated_content,
                &accumulated_reasoning,
            );

            // Done with this interaction. Writes already landed in the
            // session workspace under the cage policy.
            break accumulated_content;
        };

        crate::context::emit_interaction_complete(
            &event_tx,
            total_tokens,
            usage_model,
            provider_override,
            usage_session_id,
        );

        Ok(final_content)
    }

    pub fn resolve_api_target(
        &self,
        api_url_override: Option<&str>,
        api_key: Option<&str>,
        api_key_override: Option<&str>,
    ) -> Result<(String, Option<String>)> {
        let api_base = api_url_override
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(&self.model_config.api_url)
            .to_string();
        let api_key_for_request = api_key_override
            .filter(|key| !key.trim().is_empty())
            .or_else(|| api_key.filter(|key| !key.trim().is_empty()))
            .or_else(|| {
                self.model_config
                    .api_key
                    .as_deref()
                    .filter(|key| !key.trim().is_empty())
            })
            .map(str::to_string);
        if ri_sdk::config::is_openai_endpoint(&api_base)
            && api_key_for_request
                .as_deref()
                .and_then(crate::chatgpt_impl::chatgpt::chatgpt_session)
                .is_none()
        {
            anyhow::bail!("Sign in with OpenAI to use your ChatGPT subscription. OpenAI API keys are not supported in RI.");
        }
        if api_key_for_request.is_none()
            && crate::chatgpt_impl::endpoint::provider_endpoint_requires_key(&api_base)
        {
            anyhow::bail!(
            "Provider authentication is not configured. Add an API key on the ri server, then retry the prompt."
        );
        }
        Ok((api_base, api_key_for_request))
    }
}

/// Whether a failed request can be recovered by folding, and how.
///
/// Only a context-length refusal is recoverable: the provider has just stated
/// the window it enforces, which is the one fact the engine could not know. It
/// is recoverable once — a second refusal means folding cannot make the request
/// fit, and a made-up error would only hide that.
pub fn recoverable_refusal(
    error: &anyhow::Error,
    recoveries: usize,
) -> Option<ri_sdk::api::ContextLengthRejection> {
    if recoveries >= MAX_CONTEXT_RECOVERIES {
        return None;
    }
    error
        .downcast_ref::<crate::chatgpt_impl::request::ProviderError>()
        .and_then(|provider| provider.context_length)
}

pub fn ensure_not_cancelled(
    cancel_token: &tokio_util::sync::CancellationToken,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    context: &str,
) -> Result<()> {
    if cancel_token.is_cancelled() {
        let _ = event_tx.send(EngineEvent::InteractionInterrupted);
        anyhow::bail!("Prompt cancelled by user{context}");
    }
    Ok(())
}

/// Token estimator shared by every budget check in this request.
pub fn context_estimator() -> Box<dyn TokenEstimator> {
    match TiktokenEstimator::new() {
        Ok(tiktoken) => Box::new(tiktoken),
        Err(e) => {
            log::warn!("Failed to initialise tiktoken estimator ({e}), falling back to word count");
            Box::new(WordCountEstimator)
        }
    }
}

/// Steps the agent just marked complete, and the plan they came from.
///
/// The checklist lives in the transcript, so a plan published before this
/// request is recovered from history and the comparison survives turns.
pub fn completed_steps(
    state: &mut CompactionState,
    pending: &[PendingToolCall],
    outputs: &[ToolExecOutcome],
) -> Vec<String> {
    let mut completed = Vec::new();
    for (call, output) in pending.iter().zip(outputs) {
        if call.tool_name != crate::compaction::CHECKLIST_TOOL || !output.success {
            continue;
        }
        let Some(plan) = crate::compaction::plan_from_arguments(call.args.as_str()) else {
            continue;
        };
        completed.extend(crate::compaction::newly_completed(
            state.last_plan.as_ref(),
            &plan,
        ));
        state.last_plan = Some(plan);
    }
    completed
}

/// What a completed checklist step does to the transcript.
///
/// A finished step is a checkpoint, not an order to fold. Folding spends a
/// summarisation request and replaces the raw trail with a summary, so it only
/// earns that once the request is actually filling the window (see
/// [`ri_sdk::context::ContextConfig::step_fold_point`]) — below the fold point the
/// transcript simply stays, raw, because a session that never came near its
/// window used to lose its trail after every step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepFold {
    /// The request is under the fold point: nothing is worth folding yet.
    UnderFoldPoint,
    /// Past the fold point, but the live round is all there is to fold.
    LiveRoundOnly,
    /// Past the fold point, but the trail behind the live round is too small
    /// to justify replacing it with a summary.
    TrailTooSmall,
    /// Fold `messages[..index]` into the running summary.
    Fold(usize),
}

/// Decide what a completed checklist step folds, if anything.
///
/// `estimate` is the request as it stands (see
/// [`crate::text::TokenEstimateCache::estimate_request`]), so an under-point
/// check costs no tokenisation of its own. Past the fold point, a fold stops at
/// [`crate::text::safe_tail_start`] — keeping the live round verbatim — and
/// skips when the foldable trail itself is smaller than half a summary ceiling,
/// so tool-schema/reserve overhead on a small window cannot trigger a fold that
/// replaces a handful of tokens with a larger summary.
pub fn step_fold(
    messages: &[crate::api_types::ChatMessage],
    state: &CompactionState,
    estimate: usize,
    config: &ri_sdk::context::ContextConfig,
    estimator: &dyn TokenEstimator,
) -> StepFold {
    if estimate <= config.step_fold_point() {
        return StepFold::UnderFoldPoint;
    }
    let start = state.summary_slot();
    let cut = crate::text::safe_tail_start(messages);
    if cut <= start {
        return StepFold::LiveRoundOnly;
    }
    let trail_tokens = crate::text::message_tokens(estimator, &messages[start..cut]);
    if trail_tokens <= config.summary_ceiling() / 2 {
        return StepFold::TrailTooSmall;
    }
    StepFold::Fold(cut)
}

/// Act on the checklist steps that just finished: fold their trail, or not.
///
/// This is the whole of the step boundary. `estimate` is the request as it
/// stands, which the loop already keeps cached, so deciding costs nothing;
/// `cache` is dropped after a fold because draining messages and inserting the
/// summary invalidates every per-message count in it.
///
/// Returns whether the transcript folded.
#[allow(clippy::too_many_arguments)]
pub async fn fold_completed_step(
    messages: &mut Vec<crate::api_types::ChatMessage>,
    state: &mut CompactionState,
    completed: &[String],
    estimate: usize,
    config: &ri_sdk::context::ContextConfig,
    summarizer: &dyn crate::compaction::SliceSummarizer,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    estimator: &dyn TokenEstimator,
    reserved_output: usize,
    cache: &mut crate::text::TokenEstimateCache,
) -> bool {
    let end = match step_fold(messages, state, estimate, config, estimator) {
        StepFold::Fold(end) => end,
        StepFold::UnderFoldPoint => {
            log::debug!(
                "checklist step(s) {completed:?} complete at about {estimate} tokens, under the \
                 {}-token fold point: the trail stays raw",
                config.step_fold_point()
            );
            return false;
        }
        StepFold::LiveRoundOnly => {
            log::trace!(
                "checklist step(s) {completed:?} complete: the live round is the whole transcript, \
                 so there is nothing behind it to fold"
            );
            return false;
        }
        StepFold::TrailTooSmall => {
            log::debug!(
                "checklist step(s) {completed:?} complete at about {estimate} tokens, but the \
                 foldable trail is too small to justify a summary"
            );
            return false;
        }
    };
    log::info!(
        "compacting after checklist step(s) {completed:?}: about {estimate} tokens, folding the \
         trail before message {end}"
    );
    crate::compaction::compact(
        messages,
        state,
        end,
        &format!("completed: {}", completed.join(", ")),
        summarizer,
        event_tx,
        estimator,
        config.fold_budget(reserved_output),
    )
    .await;
    cache.invalidate_messages();
    true
}

pub fn should_use_orchestrator(prompt: &str) -> bool {
    let prompt = prompt.to_lowercase();
    let parallel_terms = [
        "parallel",
        "background",
        "across",
        "entire repo",
        "all files",
        "overview",
        "audit",
        "scan",
        "compare",
        "phase",
    ];
    let has_term = parallel_terms.iter().any(|term| prompt.contains(term));
    let read_ops = ["read", "search", "find", "list", "inspect"]
        .iter()
        .filter(|term| prompt.contains(**term))
        .count();
    has_term || read_ops >= 2
}

pub fn orchestrator_reason(prompt: &str) -> &'static str {
    let prompt = prompt.to_lowercase();
    if prompt.contains("parallel") || prompt.contains("background") {
        "explicit_parallel_hint"
    } else if prompt.contains("entire repo") || prompt.contains("across") {
        "repo_wide_scope"
    } else {
        "multi_step_heuristic"
    }
}

#[cfg(test)]
mod step_fold_tests {
    use super::*;
    use crate::api_types::{ChatMessage, FunctionCall, ToolCall};
    use ri_sdk::context::ContextConfig;

    fn prose(role: MessageRole, text: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: ContentField::text(text),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }
    }

    fn call() -> ChatMessage {
        let mut message = prose(MessageRole::Assistant, "reading the file");
        message.tool_calls = Some(vec![ToolCall {
            id: "c1".into(),
            call_type: "function".into(),
            function: FunctionCall {
                name: "read".into(),
                arguments: r#"{"path":"src/main.rs"}"#.into(),
            },
        }]);
        message
    }

    fn result() -> ChatMessage {
        let mut message = prose(MessageRole::Tool, "fn main() {}");
        message.tool_call_id = Some("c1".into());
        message
    }

    /// A finished step, one full round behind it with a trail substantial
    /// enough to justify summarizing.
    fn transcript() -> Vec<ChatMessage> {
        vec![
            prose(MessageRole::System, "persona"),
            prose(MessageRole::User, &"work ".repeat(5_000)),
            call(),
            result(),
        ]
    }

    /// The gate this module exists for: a finished step under the fold point
    /// changes nothing. It used to fold on every completed step, so this is the
    /// regression that made compaction feel constant.
    #[test]
    fn a_finished_step_under_the_fold_point_folds_nothing() {
        let config = ContextConfig::with_context_window(128_000);
        let messages = transcript();
        let state = CompactionState::default();
        let point = config.step_fold_point();
        let estimator = WordCountEstimator;

        assert_eq!(
            step_fold(&messages, &state, point, &config, &estimator),
            StepFold::UnderFoldPoint,
            "the fold point itself is still under it: the boundary is inclusive"
        );
        assert_eq!(
            step_fold(&messages, &state, 0, &config, &estimator),
            StepFold::UnderFoldPoint
        );
    }

    /// Past the fold point the trail folds — but only up to the round in flight,
    /// which stays verbatim.
    #[test]
    fn a_finished_step_past_the_fold_point_folds_only_the_trail() {
        let config = ContextConfig::with_context_window(128_000);
        let messages = transcript();
        let state = CompactionState::default();
        let estimator = WordCountEstimator;

        let decision = step_fold(
            &messages,
            &state,
            config.step_fold_point() + 1,
            &config,
            &estimator,
        );
        match decision {
            StepFold::Fold(cut) => {
                assert_eq!(cut, 2, "the cut lands on the assistant call in flight");
                assert!(
                    cut < messages.len(),
                    "the live round must survive the fold, so the cut cannot be the end"
                );
            }
            other => panic!("expected the trail to fold, got {other:?}"),
        }
    }

    /// Even past the fold point (e.g. when tool schemas and reserved output
    /// fill half of a small window), a tiny trail is not worth replacing with
    /// a summary.
    #[test]
    fn a_finished_step_with_a_tiny_trail_folds_nothing() {
        let config = ContextConfig::with_context_window(8_000);
        let messages = vec![
            prose(MessageRole::System, "persona"),
            prose(MessageRole::User, "go"),
            call(),
            result(),
        ];
        let state = CompactionState::default();
        let estimator = WordCountEstimator;

        assert_eq!(
            step_fold(
                &messages,
                &state,
                config.step_fold_point() + 1,
                &config,
                &estimator,
            ),
            StepFold::TrailTooSmall
        );
    }

    /// Nothing behind the live round: there is nothing worth spending a
    /// summarisation request on, however large the round is.
    #[test]
    fn a_finished_step_with_nothing_behind_the_live_round_folds_nothing() {
        let config = ContextConfig::with_context_window(128_000);
        let messages = vec![prose(MessageRole::System, "persona"), call(), result()];
        let estimate = config.step_fold_point() + 1;
        let estimator = WordCountEstimator;

        let state = CompactionState::default();
        assert_eq!(
            step_fold(&messages, &state, estimate, &config, &estimator),
            StepFold::LiveRoundOnly
        );

        // A summary in slot 1 moves the floor out, not in: the cut is still
        // behind it, so a fold would have nothing to fold.
        let state = CompactionState {
            summary: Some("what happened so far".into()),
            ..CompactionState::default()
        };
        assert_eq!(
            step_fold(&messages, &state, estimate, &config, &estimator),
            StepFold::LiveRoundOnly
        );
    }
}
