use anyhow::{Context, Result};
use ri_sdk::context::{ContextConfig, FoldBudget, TokenEstimator};
use ri_sdk::message::MessageRole;

use crate::api_types::ChatMessage;
use crate::EngineEvent;

use super::{bounded_transcript, chunk, digest, summary_message, CompactionState};
use crate::summarizer::SliceSummarizer;

pub struct CompactionCx<'a> {
    pub messages: &'a mut Vec<ChatMessage>,
    pub state: &'a mut CompactionState,
    pub tools: &'a [crate::api_types::ToolDefinition],
    pub config: &'a mut ContextConfig,
    pub reserved_output: usize,
    pub summarizer: &'a dyn SliceSummarizer,
    pub event_tx: &'a tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    pub estimator: &'a dyn TokenEstimator,
    pub cache: &'a mut crate::text::TokenEstimateCache,
}

pub async fn compact(
    cx: &mut CompactionCx<'_>,
    end: usize,
    reason: &str,
    budget: FoldBudget,
) -> Option<String> {
    let messages = &mut *cx.messages;
    let state = &mut *cx.state;
    let summarizer = cx.summarizer;
    let event_tx = cx.event_tx;
    let estimator = cx.estimator;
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

pub async fn recover_from_overflow(
    cx: &mut CompactionCx<'_>,
    rejection: ri_sdk::api::ContextLengthRejection,
) -> Result<Option<usize>> {
    let measured =
        cx.cache
            .estimate_request(cx.estimator, cx.messages, cx.tools, cx.reserved_output);
    let input_measured = measured.saturating_sub(cx.reserved_output);
    let learned = rejection.window.filter(|window| *window > 0);
    if let Some(window) = learned {
        let ceiling = match rejection
            .requested
            .filter(|requested| *requested > measured && measured > 0)
        {
            Some(requested) => {
                let provider_input = window.saturating_sub(cx.reserved_output);
                let scaled_input = if input_measured > 0 {
                    (((provider_input as u128).saturating_mul(input_measured as u128)
                        / (requested as u128)) as usize)
                        .max(MIN_RECOVERED_CEILING)
                } else {
                    MIN_RECOVERED_CEILING
                };
                cx.reserved_output.saturating_add(scaled_input).min(window)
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
        cx.config.context_window = ceiling;
    }
    elide_oversized_messages(cx.messages, cx.estimator, cx.config.message_ceiling());
    shrink_summary(
        cx.messages,
        cx.state,
        cx.estimator,
        cx.config.summary_ceiling(),
    );
    cx.cache.invalidate_messages();
    let budget = cx.config.fold_budget(cx.reserved_output);
    let slot = cx.state.summary_slot();
    let cut = crate::text::safe_tail_start(cx.messages);
    let end = if cut > slot {
        Some(cut)
    } else {
        crate::text::instruction_start(cx.messages).filter(|cut| *cut > slot)
    };
    if let Some(end) = end {
        compact(cx, end, "provider refused the request as too long", budget).await;
    }
    enforce_budget(cx).await?;
    Ok(learned)
}

pub async fn enforce_budget(cx: &mut CompactionCx<'_>) -> Result<()> {
    let mut estimate =
        cx.cache
            .estimate_request(cx.estimator, cx.messages, cx.tools, cx.reserved_output);
    let ceiling = cx.config.fold_ceiling();
    if estimate <= ceiling {
        return Ok(());
    }
    let budget = cx.config.fold_budget(cx.reserved_output);

    if elide_oversized_messages(cx.messages, cx.estimator, cx.config.message_ceiling()) {
        estimate = refresh(
            cx.estimator,
            cx.messages,
            cx.tools,
            cx.reserved_output,
            cx.cache,
        );
    }
    if estimate > ceiling
        && shrink_summary(cx.messages, cx.state, cx.estimator, budget.summary_tokens)
    {
        estimate = refresh(
            cx.estimator,
            cx.messages,
            cx.tools,
            cx.reserved_output,
            cx.cache,
        );
    }
    if estimate > ceiling {
        let cut = crate::text::safe_tail_start(cx.messages);
        if cut > cx.state.summary_slot() {
            compact(cx, cut, "context-window pressure", budget).await;
            estimate = refresh(
                cx.estimator,
                cx.messages,
                cx.tools,
                cx.reserved_output,
                cx.cache,
            );
        }
    }
    if estimate > ceiling {
        let hard_cut = crate::text::instruction_start(cx.messages);
        if let Some(cut) = hard_cut.filter(|cut| *cut > cx.state.summary_slot()) {
            compact(
                cx,
                cut,
                "context-window pressure (instruction kept)",
                budget,
            )
            .await;
            estimate = refresh(
                cx.estimator,
                cx.messages,
                cx.tools,
                cx.reserved_output,
                cx.cache,
            );
        }
    }
    if estimate > ceiling
        && elide_reobtainable_to_fit(cx.messages, cx.estimator, estimate - ceiling)
    {
        estimate = refresh(
            cx.estimator,
            cx.messages,
            cx.tools,
            cx.reserved_output,
            cx.cache,
        );
    }
    if estimate > ceiling {
        let current_summary = cx
            .state
            .summary
            .as_deref()
            .map(|text| cx.estimator.count_tokens(text))
            .unwrap_or(0);
        let tighter = current_summary
            .saturating_sub(estimate - ceiling)
            .min(budget.summary_tokens);
        if shrink_summary(cx.messages, cx.state, cx.estimator, tighter) {
            estimate = refresh(
                cx.estimator,
                cx.messages,
                cx.tools,
                cx.reserved_output,
                cx.cache,
            );
        }
    }
    if estimate > ceiling {
        if !cx.config.is_known() {
            log::warn!(
                "request still about {estimate} tokens after folding; the model window is unknown, \
                 so the provider decides"
            );
            return Ok(());
        }
        let heaviest = heaviest_messages(cx.estimator, cx.messages, 5);
        let _ = cx.event_tx.send(EngineEvent::ContextOverflow {
            estimated_tokens: estimate,
            context_window: cx.config.context_window,
            heaviest: heaviest.clone(),
        });
        log::error!(
            "request still about {estimate} tokens for a {}-token window after eliding and \
             folding; heaviest messages: {heaviest}",
            cx.config.context_window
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
            window = cx.config.context_window,
            heaviest = heaviest
        );
    }
    Ok(())
}
