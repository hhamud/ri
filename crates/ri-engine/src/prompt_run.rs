use anyhow::{Context, Result};
use futures::StreamExt;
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
use crate::context::{ChecklistClaim, ExecutionContinuation};

const MAX_CONTEXT_RECOVERIES: usize = 1;

const NUDGE_EMPTY_TURN: &str = include_str!("../../../prompts/nudge-empty-turn.md");

const NUDGE_CHECKLIST_CONTINUE: &str = include_str!("../../../prompts/nudge-checklist-continue.md");

pub struct EngineCtx<'a> {
    pub tool_registry: &'a ToolRegistry,
    pub model_config: &'a ModelConfig,
    pub http_client: &'a reqwest::Client,
    pub(crate) transport: &'a dyn crate::chatgpt_impl::transport::ChatTransport,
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

    pub async fn process_prompt(&self, request: PromptExecutionRequest<'_>) -> Result<String> {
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
        let mut context_config =
            context_override.unwrap_or_else(|| self.model_config.context.clone());
        let mut tool_context = self.context().prepare_tool_context(
            &working_dir,
            attachments.as_deref(),
            &event_tx,
            crate::context::RequestTarget {
                api_base: &api_base,
                api_key: api_key_for_request.as_deref(),
                model_override: model_override.as_deref(),
                session_id: session_id.as_deref(),
            },
        )?;

        tool_context.provider_name = provider_override.clone();

        let active_model = model_override.unwrap_or_else(|| self.model_config.model.clone());
        let usage_model = active_model.clone();
        let usage_session_id = session_id.clone();
        let mut tools = self.context().build_openai_tools();
        log::info!("tools_offered={}", tools.len());
        let reasoning_effort = thinking_level
            .and_then(|level| level.reasoning_effort_for_model(&active_model))
            .map(str::to_string);
        let reasoning_passback = crate::context::ReasoningPassback::for_request(
            &api_base,
            reasoning_effort.is_some(),
            !tools.is_empty(),
        );

        let mut messages = self.context().build_initial_messages(
            system_prompt,
            compacted_summary.clone(),
            history,
            supports_vision,
            reasoning_passback,
        );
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

        messages.push(crate::api_types::ChatMessage {
            role: MessageRole::User,
            content: effective_content,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        });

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
        let mut context_recoveries = 0usize;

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
        let reserved_output = max_tokens_override
            .or(self.model_config.max_tokens)
            .map(|tokens| tokens as usize)
            .unwrap_or_else(|| (context_config.context_window / 4).clamp(1_024, 4_096));

        let mut token_cache = crate::text::TokenEstimateCache::default();

        let final_content = loop {
            ensure_not_cancelled(&cancel_token, &event_tx, "")?;

            reopen_turn_with_sters(
                steer_rx.as_deref_mut(),
                &mut messages,
                &event_tx,
                &mut execution_continuation,
            );

            let mut cx = crate::compaction::CompactionCx {
                messages: &mut messages,
                state: &mut compaction_state,
                tools: &tools,
                config: &mut context_config,
                reserved_output,
                summarizer: summarizer.as_ref(),
                event_tx: &event_tx,
                estimator: estimator.as_ref(),
                cache: &mut token_cache,
            };
            crate::compaction::enforce_budget(&mut cx).await?;

            let mut wire_messages = messages.clone();
            reasoning_passback.apply(&mut wire_messages);
            let request_body = crate::api_types::ChatCompletionRequest {
                model: active_model.clone(),
                messages: wire_messages,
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
                reasoning_effort: reasoning_effort.clone(),
                stream: Some(true),
            };

            let reply = match self
                .transport
                .send(
                    crate::chatgpt_impl::transport::ChatTarget {
                        api_base: api_base.as_str(),
                        api_key: api_key_for_request.as_deref(),
                        chatgpt_origin: self.model_config.chatgpt_origin.as_deref(),
                    },
                    &request_body,
                    &event_tx,
                    &cancel_token,
                )
                .await
            {
                Ok(sent) => sent,
                Err(error) => {
                    let Some(rejection) = recoverable_refusal(&error, context_recoveries) else {
                        if context_recoveries >= MAX_CONTEXT_RECOVERIES {
                            log::error!(
                                "provider refused the retried request as too long: {error}"
                            );
                        }
                        return Err(error);
                    };
                    context_recoveries += 1;
                    let stated = rejection.window.filter(|window| *window > 0);
                    let recovered = {
                        let mut cx = crate::compaction::CompactionCx {
                            messages: &mut messages,
                            state: &mut compaction_state,
                            tools: &tools,
                            config: &mut context_config,
                            reserved_output,
                            summarizer: summarizer.as_ref(),
                            event_tx: &event_tx,
                            estimator: estimator.as_ref(),
                            cache: &mut token_cache,
                        };
                        crate::compaction::recover_from_overflow(&mut cx, rejection).await
                    };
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

            let chatgpt = reply.chatgpt;
            let frames = reply.frames;

            let mut accumulated_content = String::new();
            let mut accumulated_reasoning = String::new();
            let mut tool_calls_buffer: Vec<crate::tool_call_buffer::ToolCallBuffer> = Vec::new();
            let mut prefetched_tool_results: HashMap<String, ri_sdk::extension::ToolResult> =
                HashMap::new();

            let mut turn_usage = TokenUsage {
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                cache_hit_tokens: 0,
                cache_miss_tokens: 0,
            };
            let stream_result: Result<()> = async {
                log::debug!("Starting to stream response...");
                let mut chunk_count = 0;
                let events =
                    ri_sdk::api::sse::decode(tokio_util::io::StreamReader::new(frames));
                futures::pin_mut!(events);
                let mut codex_stream = crate::chatgpt_impl::chatgpt::CodexStream::new();
                let mut prev_artifact_content_len: HashMap<usize, usize> = HashMap::new();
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

                        if let Some(usage) = chunk.usage.as_ref() {
                            crate::chatgpt_impl::request::accumulate_usage(&mut turn_usage, usage);
                        }
                    }
                }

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
                    continue;
                }
                return Err(error);
            }
            stream_attempt = 1;
            context_recoveries = 0;
            total_tokens.prompt_tokens += turn_usage.prompt_tokens;
            total_tokens.completion_tokens += turn_usage.completion_tokens;
            total_tokens.total_tokens += turn_usage.total_tokens;
            total_tokens.cache_hit_tokens += turn_usage.cache_hit_tokens;
            total_tokens.cache_miss_tokens += turn_usage.cache_miss_tokens;

            let _ = event_tx.send(EngineEvent::MessageComplete {
                usage: total_tokens.clone(),
            });

            tool_calls_buffer.retain(|call| !call.fn_name.trim().is_empty());

            let step = match response_step(
                tool_calls_buffer.first(),
                non_blank(&accumulated_content),
                non_blank(&accumulated_reasoning),
                empty_response_retries_remaining,
            ) {
                ResponseStep::ToolCalls => {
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
                            crate::tool_exec::ToolRunRequest {
                                calls: &pending_tool_calls,
                                event_tx: &event_tx,
                                max_retries: MAX_TOOL_RETRIES,
                                orchestrator_enabled,
                                tool_context: &tool_context,
                                cancel_token: &cancel_token,
                            },
                            prefetched_tool_results,
                        )
                        .await;

                    ensure_not_cancelled(&cancel_token, &event_tx, "")?;

                    for (call, result) in pending_tool_calls.iter().zip(&tool_outputs) {
                        execution_continuation.observe(
                            &call.tool_name,
                            result.success,
                            &result.output,
                        );
                    }

                    crate::context::push_tool_result_messages(
                        &mut messages,
                        &pending_tool_calls,
                        &tool_outputs,
                        supports_vision,
                        estimator.as_ref(),
                        context_config.message_ceiling(),
                    );

                    let completed =
                        completed_steps(&mut compaction_state, &pending_tool_calls, &tool_outputs);
                    if !completed.is_empty() {
                        let estimate = token_cache.estimate_request(
                            estimator.as_ref(),
                            &messages,
                            &tools,
                            reserved_output,
                        );
                        let mut cx = crate::compaction::CompactionCx {
                            messages: &mut messages,
                            state: &mut compaction_state,
                            tools: &tools,
                            config: &mut context_config,
                            reserved_output,
                            summarizer: summarizer.as_ref(),
                            event_tx: &event_tx,
                            estimator: estimator.as_ref(),
                            cache: &mut token_cache,
                        };
                        fold_completed_step(&mut cx, &completed, estimate).await;
                    }

                    TurnStep::AskAgain
                }
                ResponseStep::EmptyResponse => {
                    empty_response_retries_remaining -= 1;
                    messages.push(turn_message(
                        MessageRole::System,
                        NUDGE_EMPTY_TURN.trim_end(),
                    ));
                    TurnStep::AskAgain
                }
                ResponseStep::Answer => {
                    crate::context::emit_final_assistant(
                        &mut messages,
                        &event_tx,
                        &accumulated_content,
                        &accumulated_reasoning,
                    );
                    step_after_text(
                        &execution_continuation,
                        steer_rx.as_deref_mut(),
                        &mut messages,
                        &event_tx,
                    )
                }
            };

            match step {
                TurnStep::AskAgain => continue,
                TurnStep::Finish => break accumulated_content,
            }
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

fn take_sters(
    steer_rx: Option<&mut tokio::sync::mpsc::UnboundedReceiver<String>>,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
) -> Option<Vec<crate::api_types::ChatMessage>> {
    let steer_rx = steer_rx?;
    let mut stered = Vec::new();
    while let Ok(content) = steer_rx.try_recv() {
        let _ = event_tx.send(EngineEvent::UserMessage {
            content: content.clone(),
        });
        stered.push(turn_message(MessageRole::User, &content));
    }
    (!stered.is_empty()).then_some(stered)
}

fn reopen_turn_with_sters(
    steer_rx: Option<&mut tokio::sync::mpsc::UnboundedReceiver<String>>,
    messages: &mut Vec<crate::api_types::ChatMessage>,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    execution_continuation: &mut ExecutionContinuation,
) {
    if let Some(stered) = take_sters(steer_rx, event_tx) {
        execution_continuation.supersede();
        messages.extend(stered);
    }
}

fn turn_message(role: MessageRole, content: &str) -> crate::api_types::ChatMessage {
    crate::api_types::ChatMessage {
        role,
        content: ContentField::text(content),
        tool_calls: None,
        tool_call_id: None,
        reasoning_content: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResponseStep {
    ToolCalls,
    EmptyResponse,
    Answer,
}

fn non_blank(text: &str) -> Option<&str> {
    match text.trim() {
        "" => None,
        trimmed => Some(trimmed),
    }
}

fn response_step(
    tool_calls: Option<&crate::tool_call_buffer::ToolCallBuffer>,
    content: Option<&str>,
    reasoning: Option<&str>,
    empty_retries: usize,
) -> ResponseStep {
    match tool_calls {
        Some(_) => ResponseStep::ToolCalls,
        None => step_for_text(content, reasoning, empty_retries),
    }
}

fn step_for_text(
    content: Option<&str>,
    reasoning: Option<&str>,
    empty_retries: usize,
) -> ResponseStep {
    match (content, reasoning) {
        (None, Some(_)) if empty_retries > 0 => ResponseStep::EmptyResponse,
        _ => ResponseStep::Answer,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnStep {
    AskAgain,
    Finish,
}

fn step_after_text(
    execution_continuation: &ExecutionContinuation,
    steer_rx: Option<&mut tokio::sync::mpsc::UnboundedReceiver<String>>,
    messages: &mut Vec<crate::api_types::ChatMessage>,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
) -> TurnStep {
    match execution_continuation.claim() {
        ChecklistClaim::Working => {
            messages.push(turn_message(
                MessageRole::System,
                NUDGE_CHECKLIST_CONTINUE.trim_end(),
            ));
            TurnStep::AskAgain
        }
        ChecklistClaim::Released => match take_sters(steer_rx, event_tx) {
            None => TurnStep::Finish,
            Some(stered) => {
                messages.extend(stered);
                TurnStep::AskAgain
            }
        },
    }
}

pub fn context_estimator() -> Box<dyn TokenEstimator> {
    match TiktokenEstimator::new() {
        Ok(tiktoken) => Box::new(tiktoken),
        Err(e) => {
            log::warn!("Failed to initialise tiktoken estimator ({e}), falling back to word count");
            Box::new(WordCountEstimator)
        }
    }
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepFold {
    UnderFoldPoint,
    LiveRoundOnly,
    TrailTooSmall,
    Fold(usize),
}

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

pub async fn fold_completed_step(
    cx: &mut crate::compaction::CompactionCx<'_>,
    completed: &[String],
    estimate: usize,
) -> bool {
    let end = match step_fold(cx.messages, cx.state, estimate, cx.config, cx.estimator) {
        StepFold::Fold(end) => end,
        StepFold::UnderFoldPoint => {
            log::debug!(
                "checklist step(s) {completed:?} complete at about {estimate} tokens, under the \
                 {}-token fold point: the trail stays raw",
                cx.config.step_fold_point()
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
    let budget = cx.config.fold_budget(cx.reserved_output);
    crate::compaction::compact(
        cx,
        end,
        &format!("completed: {}", completed.join(", ")),
        budget,
    )
    .await;
    cx.cache.invalidate_messages();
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

    fn transcript() -> Vec<ChatMessage> {
        vec![
            prose(MessageRole::System, "persona"),
            prose(MessageRole::User, &"work ".repeat(5_000)),
            call(),
            result(),
        ]
    }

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

#[cfg(test)]
mod ster_tests {
    use super::*;
    use crate::api_types::ChatMessage;
    use tokio::sync::mpsc;

    fn spoken(messages: &[ChatMessage]) -> Vec<String> {
        messages
            .iter()
            .filter_map(|message| message.content.as_plain_text().map(str::to_string))
            .collect()
    }

    fn plan(status: &str) -> String {
        format!(
            r#"{{"goal":"Search","summary":"Progress","status":"{status}","steps":[{{"title":"Validate","status":"pending"}}]}}"#
        )
    }

    fn claiming_turn() -> ExecutionContinuation {
        let mut continuation = ExecutionContinuation::default();
        continuation.observe("execution_plan", true, &plan("working"));
        assert_eq!(
            continuation.claim(),
            ChecklistClaim::Working,
            "the fixture must claim the turn"
        );
        continuation
    }

    #[test]
    fn sters_come_back_as_user_messages_in_the_order_they_were_sent() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        tx.send("TELL-ALPHA".to_string()).unwrap();
        tx.send("TELL-BETA".to_string()).unwrap();
        let (event_tx, mut events) = mpsc::unbounded_channel();

        let Some(stered) = take_sters(Some(&mut rx), &event_tx) else {
            panic!("both sters must come back as messages");
        };
        assert_eq!(
            spoken(&stered),
            vec!["TELL-ALPHA".to_string(), "TELL-BETA".to_string()]
        );
        assert!(
            take_sters(Some(&mut rx), &event_tx).is_none(),
            "a drained ster never lands twice"
        );
        for expected in ["TELL-ALPHA", "TELL-BETA"] {
            assert!(
                matches!(
                    events.try_recv(),
                    Ok(EngineEvent::UserMessage { content }) if content == expected
                ),
                "{expected} must reach the desktop as a user message"
            );
        }
    }

    #[test]
    fn a_ster_releases_the_checklist_claim_on_the_turn() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        tx.send("TELL-ALPHA".to_string()).unwrap();
        let (event_tx, _events) = mpsc::unbounded_channel();
        let mut messages: Vec<ChatMessage> = Vec::new();
        let mut continuation = claiming_turn();

        reopen_turn_with_sters(Some(&mut rx), &mut messages, &event_tx, &mut continuation);

        assert_eq!(
            continuation.claim(),
            ChecklistClaim::Released,
            "the ster is the new instruction, not the old checklist"
        );
        assert_eq!(spoken(&messages), vec!["TELL-ALPHA".to_string()]);
    }

    #[test]
    fn a_ster_after_a_text_turn_asks_the_provider_again() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        tx.send("TELL-ALPHA: take the other route".to_string())
            .unwrap();
        let (event_tx, _events) = mpsc::unbounded_channel();
        let mut messages = vec![turn_message(MessageRole::Assistant, "first answer")];

        let step = step_after_text(
            &ExecutionContinuation::default(),
            Some(&mut rx),
            &mut messages,
            &event_tx,
        );

        assert_eq!(
            step,
            TurnStep::AskAgain,
            "the turn cannot end on text the user stered over"
        );
        assert_eq!(
            spoken(&messages),
            vec![
                "first answer".to_string(),
                "TELL-ALPHA: take the other route".to_string()
            ],
            "the answer the user stered stays in the transcript"
        );
    }

    #[test]
    fn a_text_turn_with_nothing_outstanding_finishes() {
        let (_tx, mut rx) = mpsc::unbounded_channel();
        let (event_tx, mut events) = mpsc::unbounded_channel();
        let mut messages: Vec<ChatMessage> = Vec::new();

        assert_eq!(
            step_after_text(
                &ExecutionContinuation::default(),
                Some(&mut rx),
                &mut messages,
                &event_tx
            ),
            TurnStep::Finish
        );
        assert!(messages.is_empty(), "an idle turn adds nothing");
        assert!(events.try_recv().is_err(), "nothing is announced");
    }

    #[test]
    fn a_working_checklist_nudges_and_leaves_the_ster_for_the_next_request() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        tx.send("TELL-ALPHA".to_string()).unwrap();
        let (event_tx, _events) = mpsc::unbounded_channel();
        let mut messages: Vec<ChatMessage> = Vec::new();
        let continuation = claiming_turn();

        assert_eq!(
            step_after_text(&continuation, Some(&mut rx), &mut messages, &event_tx),
            TurnStep::AskAgain
        );
        assert_eq!(
            spoken(&messages),
            vec![NUDGE_CHECKLIST_CONTINUE.trim_end().to_string()],
            "the model owes steps, so the nudge goes out instead of the ster"
        );
        assert_eq!(
            continuation.claim(),
            ChecklistClaim::Working,
            "the checklist keeps its claim"
        );
        assert!(
            matches!(
                take_sters(Some(&mut rx), &event_tx),
                Some(stered) if spoken(&stered) == vec!["TELL-ALPHA".to_string()]
            ),
            "the ster waits for the top-of-loop drain instead of being swallowed"
        );
    }
}

#[cfg(test)]
mod response_step_tests {
    use super::*;
    use crate::tool_call_buffer::ToolCallBuffer;

    fn a_call() -> ToolCallBuffer {
        ToolCallBuffer {
            fn_name: "bash".to_string(),
            ..ToolCallBuffer::default()
        }
    }

    #[test]
    fn blank_text_reads_as_absent() {
        assert_eq!(non_blank(""), None);
        assert_eq!(non_blank("  \n\t"), None, "whitespace is not content");
        assert_eq!(non_blank("  the answer  "), Some("the answer"));
    }

    #[test]
    fn a_turn_with_tool_calls_runs_them_before_answering() {
        let call = a_call();
        assert_eq!(
            response_step(Some(&call), None, None, 1),
            ResponseStep::ToolCalls,
            "a call the model asked for outranks whatever text came with it"
        );
        assert_eq!(
            response_step(Some(&call), Some("working on it"), Some("thinking"), 0),
            ResponseStep::ToolCalls,
            "an empty-response retry never pre-empts a tool call"
        );
    }

    #[test]
    fn reasoning_without_an_answer_gets_one_retry() {
        assert_eq!(
            response_step(None, None, Some("thinking"), 1),
            ResponseStep::EmptyResponse
        );
    }

    #[test]
    fn a_spent_retry_budget_turns_the_reasoning_only_turn_into_the_answer() {
        assert_eq!(
            response_step(None, None, Some("thinking"), 0),
            ResponseStep::Answer,
            "the retry is spent, so the turn ends rather than nudging forever"
        );
    }

    #[test]
    fn text_answers_and_an_empty_turn_with_no_reasoning_answers() {
        assert_eq!(
            response_step(None, Some("the answer"), Some("thinking"), 1),
            ResponseStep::Answer
        );
        assert_eq!(
            response_step(None, None, None, 1),
            ResponseStep::Answer,
            "there is no reasoning to retry against"
        );
    }
}
