use anyhow::{Context, Result};
use ri_sdk::context::{ContextConfig, FoldBudget, TokenEstimator};
use ri_sdk::message::MessageRole;

use crate::api_types::ChatMessage;
use crate::EngineEvent;

use super::{bounded_transcript, chunk, digest, summary_message, CompactionState};
use crate::summarizer::SliceSummarizer;

#[allow(clippy::too_many_arguments)]
pub async fn compact(
    messages: &mut Vec<ChatMessage>,
    state: &mut CompactionState,
    end: usize,
    reason: &str,
    summarizer: &dyn SliceSummarizer,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    estimator: &dyn TokenEstimator,
    budget: FoldBudget,
) -> Option<String> {
    let start = state.summary_slot();
    if end <= start || end > messages.len() {
        return None;
    }
    let slice: Vec<ChatMessage> = messages[start..end].to_vec();
    let tokens_before = crate::text::message_tokens(estimator, messages);
    let summary = match summarize_slice(
        &slice,
        state.summary.as_deref(),
        summarizer,
        estimator,
        budget,
    )
    .await
    {
        Ok(summary) => summary,
        Err(error) => {
            log::warn!("Compaction summary fell back to a digest: {error:#}");
            digest(state.last_plan.as_ref(), state.summary.as_deref(), &slice)
        }
    };
    let summary = crate::text::elide_to_tokens(estimator, &summary, budget.summary_tokens);
    let kept_messages = messages[end..]
        .iter()
        .filter(|message| {
            message.role != MessageRole::System
                && !crate::text::is_synthetic_tool_image_message(message)
        })
        .count();
    let had_summary = state.summary.is_some();
    messages.drain(start..end);
    if had_summary {
        messages[1] = summary_message(&summary);
    } else {
        messages.insert(start, summary_message(&summary));
    }
    state.summary = Some(summary.clone());
    state.compactions += 1;
    let tokens_after = crate::text::message_tokens(estimator, messages);
    let _ = event_tx.send(EngineEvent::ContextCompacted {
        summary: summary.clone(),
        folded_messages: end - start,
        kept_messages,
        tokens_before: tokens_before as u32,
        tokens_after: tokens_after as u32,
        reason: reason.to_string(),
    });
    Some(summary)
}

pub async fn summarize_slice(
    slice: &[crate::api_types::ChatMessage],
    previous: Option<&str>,
    summarizer: &dyn SliceSummarizer,
    estimator: &dyn TokenEstimator,
    budget: FoldBudget,
) -> Result<String> {
    let framing_tokens = estimator.count_tokens(super::SYSTEM_INSTRUCTION) + 32;
    let pass_tokens = if budget.pass_tokens > framing_tokens * 2 {
        budget.pass_tokens - framing_tokens
    } else {
        budget.pass_tokens
    };
    let mut summary: Option<String> = previous
        .map(str::to_string)
        .filter(|text| !text.trim().is_empty());
    let mut remaining = slice;
    while !remaining.is_empty() {
        let carried = summary.take().map(|text| {
            if estimator.count_tokens(&text) > pass_tokens / 2 {
                crate::text::elide_to_tokens(estimator, &text, pass_tokens / 2)
            } else {
                text
            }
        });
        let carried_tokens = carried
            .as_deref()
            .map(|text| estimator.count_tokens(text))
            .unwrap_or(0);
        let slice_tokens = pass_tokens.saturating_sub(carried_tokens);
        let take = chunk(remaining, slice_tokens, estimator);
        let transcript = bounded_transcript(take, slice_tokens, estimator);
        summary = Some(
            summarizer
                .summarize(carried.as_deref(), &transcript)
                .await?,
        );
        remaining = &remaining[take.len()..];
    }
    summary.context("compaction had nothing to fold")
}

pub fn elide_oversized_messages(
    messages: &mut [ChatMessage],
    estimator: &dyn TokenEstimator,
    ceiling_tokens: usize,
) -> bool {
    let mut changed = false;
    for message in messages.iter_mut() {
        if crate::text::elide_message(estimator, message, ceiling_tokens) {
            log::warn!(
                "elided an oversized {} message to fit a {ceiling_tokens}-token message ceiling",
                role_label(message.role)
            );
            changed = true;
        }
    }
    changed
}

pub fn shrink_summary(
    messages: &mut [ChatMessage],
    state: &mut CompactionState,
    estimator: &dyn TokenEstimator,
    ceiling_tokens: usize,
) -> bool {
    let Some(summary) = state.summary.as_deref() else {
        return false;
    };
    let before = estimator.count_tokens(summary);
    if before <= ceiling_tokens {
        return false;
    }
    let bounded = crate::text::elide_to_tokens(estimator, summary, ceiling_tokens);
    if bounded == summary {
        return false;
    }
    log::warn!(
        "compaction summary was {before} tokens, over its {ceiling_tokens}-token ceiling; \
         elided to {} tokens",
        estimator.count_tokens(&bounded)
    );
    state.summary = Some(bounded.clone());
    if let Some(slot) = messages
        .get_mut(1)
        .filter(|message| message.role == MessageRole::System)
    {
        *slot = summary_message(&bounded);
    }
    true
}

fn elide_reobtainable_to_fit(
    messages: &mut [ChatMessage],
    estimator: &dyn TokenEstimator,
    excess: usize,
) -> bool {
    let costs: Vec<usize> = messages
        .iter()
        .map(|message| crate::text::reobtainable_tokens(estimator, message))
        .collect();
    let total_reobtainable: usize = costs.iter().sum();
    if total_reobtainable == 0 {
        return false;
    }
    let allowed = total_reobtainable.saturating_sub(excess);
    let non_zero: Vec<usize> = costs.iter().copied().filter(|cost| *cost > 0).collect();
    let per_message_cap = crate::text::water_fill_cap(&non_zero, allowed);
    let mut changed = false;
    for (message, cost) in messages.iter_mut().zip(costs) {
        if cost == 0 || cost <= per_message_cap {
            continue;
        }
        if crate::text::elide_message_reobtainable(estimator, message, per_message_cap) {
            log::warn!(
                "tightened {} message re-obtainable content to {per_message_cap} tokens to fit \
                 the window",
                role_label(message.role)
            );
            changed = true;
        }
    }
    changed
}

fn refresh(
    estimator: &dyn TokenEstimator,
    messages: &[ChatMessage],
    tools: &[crate::api_types::ToolDefinition],
    reserved_output: usize,
    cache: &mut crate::text::TokenEstimateCache,
) -> usize {
    cache.invalidate_messages();
    cache.estimate_request(estimator, messages, tools, reserved_output)
}

fn role_label(role: MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::Developer => "developer",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

fn heaviest_messages(
    estimator: &dyn TokenEstimator,
    messages: &[ChatMessage],
    top: usize,
) -> String {
    let mut costs: Vec<(usize, usize, &'static str)> = messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            (
                crate::text::estimate_message_tokens(estimator, message),
                index,
                role_label(message.role),
            )
        })
        .collect();
    costs.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.0));
    costs.truncate(top);
    costs
        .iter()
        .map(|(tokens, index, role)| format!("#{index} {role} {tokens} tokens"))
        .collect::<Vec<_>>()
        .join(", ")
}

const MIN_RECOVERED_CEILING: usize = 2_000;

#[allow(clippy::too_many_arguments)]
pub async fn recover_from_overflow(
    messages: &mut Vec<crate::api_types::ChatMessage>,
    state: &mut CompactionState,
    tools: &[crate::api_types::ToolDefinition],
    config: &mut ContextConfig,
    reserved_output: usize,
    rejection: ri_sdk::api::ContextLengthRejection,
    summarizer: &dyn SliceSummarizer,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    estimator: &dyn TokenEstimator,
    cache: &mut crate::text::TokenEstimateCache,
) -> Result<Option<usize>> {
    let measured = cache.estimate_request(estimator, messages, tools, reserved_output);
    let input_measured = measured.saturating_sub(reserved_output);
    let learned = rejection.window.filter(|window| *window > 0);
    if let Some(window) = learned {
        let ceiling = match rejection
            .requested
            .filter(|requested| *requested > measured && measured > 0)
        {
            Some(requested) => {
                let provider_input = window.saturating_sub(reserved_output);
                let scaled_input = if input_measured > 0 {
                    (((provider_input as u128).saturating_mul(input_measured as u128)
                        / (requested as u128)) as usize)
                        .max(MIN_RECOVERED_CEILING)
                } else {
                    MIN_RECOVERED_CEILING
                };
                reserved_output.saturating_add(scaled_input).min(window)
            }
            None => window,
        };
        log::warn!(
            "provider refused the request at {measured} estimated tokens (it counted {}); \
             learning a {window}-token window, enforced as {ceiling}",
            rejection
                .requested
                .map(|requested| requested.to_string())
                .unwrap_or_else(|| "an unstated count".to_string())
        );
        config.context_window = ceiling;
    }
    elide_oversized_messages(messages, estimator, config.message_ceiling());
    shrink_summary(messages, state, estimator, config.summary_ceiling());
    cache.invalidate_messages();
    let budget = config.fold_budget(reserved_output);
    let slot = state.summary_slot();
    let cut = crate::text::safe_tail_start(messages);
    let end = if cut > slot {
        Some(cut)
    } else {
        crate::text::instruction_start(messages).filter(|cut| *cut > slot)
    };
    if let Some(end) = end {
        compact(
            messages,
            state,
            end,
            "provider refused the request as too long",
            summarizer,
            event_tx,
            estimator,
            budget,
        )
        .await;
    }
    enforce_budget_cached(
        messages,
        state,
        tools,
        config,
        reserved_output,
        summarizer,
        event_tx,
        estimator,
        cache,
    )
    .await?;
    Ok(learned)
}

#[allow(clippy::too_many_arguments)]
pub async fn enforce_budget(
    messages: &mut Vec<crate::api_types::ChatMessage>,
    state: &mut CompactionState,
    tools: &[crate::api_types::ToolDefinition],
    config: &ContextConfig,
    reserved_output: usize,
    summarizer: &dyn SliceSummarizer,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    estimator: &dyn TokenEstimator,
) -> Result<()> {
    let mut cache = crate::text::TokenEstimateCache::default();
    enforce_budget_cached(
        messages,
        state,
        tools,
        config,
        reserved_output,
        summarizer,
        event_tx,
        estimator,
        &mut cache,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn enforce_budget_cached(
    messages: &mut Vec<crate::api_types::ChatMessage>,
    state: &mut CompactionState,
    tools: &[crate::api_types::ToolDefinition],
    config: &ContextConfig,
    reserved_output: usize,
    summarizer: &dyn SliceSummarizer,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    estimator: &dyn TokenEstimator,
    cache: &mut crate::text::TokenEstimateCache,
) -> Result<()> {
    let mut estimate = cache.estimate_request(estimator, messages, tools, reserved_output);
    let ceiling = config.fold_ceiling();
    if estimate <= ceiling {
        return Ok(());
    }
    let budget = config.fold_budget(reserved_output);

    if elide_oversized_messages(messages, estimator, config.message_ceiling()) {
        estimate = refresh(estimator, messages, tools, reserved_output, cache);
    }
    if estimate > ceiling && shrink_summary(messages, state, estimator, budget.summary_tokens) {
        estimate = refresh(estimator, messages, tools, reserved_output, cache);
    }
    if estimate > ceiling {
        let cut = crate::text::safe_tail_start(messages);
        if cut > state.summary_slot() {
            compact(
                messages,
                state,
                cut,
                "context-window pressure",
                summarizer,
                event_tx,
                estimator,
                budget,
            )
            .await;
            estimate = refresh(estimator, messages, tools, reserved_output, cache);
        }
    }
    if estimate > ceiling {
        let hard_cut = crate::text::instruction_start(messages);
        if let Some(cut) = hard_cut.filter(|cut| *cut > state.summary_slot()) {
            compact(
                messages,
                state,
                cut,
                "context-window pressure (instruction kept)",
                summarizer,
                event_tx,
                estimator,
                budget,
            )
            .await;
            estimate = refresh(estimator, messages, tools, reserved_output, cache);
        }
    }
    if estimate > ceiling && elide_reobtainable_to_fit(messages, estimator, estimate - ceiling) {
        estimate = refresh(estimator, messages, tools, reserved_output, cache);
    }
    if estimate > ceiling {
        let current_summary = state
            .summary
            .as_deref()
            .map(|text| estimator.count_tokens(text))
            .unwrap_or(0);
        let tighter = current_summary
            .saturating_sub(estimate - ceiling)
            .min(budget.summary_tokens);
        if shrink_summary(messages, state, estimator, tighter) {
            estimate = refresh(estimator, messages, tools, reserved_output, cache);
        }
    }
    if estimate > ceiling {
        if !config.is_known() {
            log::warn!(
                "request still about {estimate} tokens after folding; the model window is unknown, \
                 so the provider decides"
            );
            return Ok(());
        }
        let heaviest = heaviest_messages(estimator, messages, 5);
        let _ = event_tx.send(EngineEvent::ContextOverflow {
            estimated_tokens: estimate,
            context_window: config.context_window,
            heaviest: heaviest.clone(),
        });
        log::error!(
            "request still about {estimate} tokens for a {}-token window after eliding and \
             folding; heaviest messages: {heaviest}",
            config.context_window
        );
        anyhow::bail!(
            concat!(
                "This request needs about {estimate} tokens but the model window is ",
                "{window}. Every finished step was folded, oversized tool output was elided and ",
                "the summary was held under its ceiling, so what is left is content ri cannot ",
                "shorten without changing the task (heaviest messages: {heaviest}). Switch to a ",
                "larger-context model, or split the request into smaller turns."
            ),
            estimate = estimate,
            window = config.context_window,
            heaviest = heaviest
        );
    }
    Ok(())
}
