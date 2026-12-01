//! Engine-side compaction orchestration.

use anyhow::{Context, Result};
use ri_sdk::context::{ContextConfig, FoldBudget, TokenEstimator};
use ri_sdk::message::MessageRole;

use crate::api_types::ChatMessage;
use crate::EngineEvent;

use super::{bounded_transcript, chunk, digest, summary_message, CompactionState};
use crate::summarizer::SliceSummarizer;

/// Fold `messages[start..end]` into the running summary.
///
/// The slice is summarized by the active model; if that call fails the
/// deterministic digest keeps the facts (paths, commands, failures) so a
/// finished step is never silently forgotten. Returns the new summary.
///
/// `budget` is how much of the model window a fold may use: `pass_tokens` for
/// one summarisation request, `summary_tokens` for the summary it produces.
/// A slice larger than one pass is folded in successive passes (see
/// [`summarize_slice`]) rather than truncated, and the summary is held to its
/// own ceiling — a summary that outgrew the window would make every later fold
/// unfittable by construction.
///
/// `end` is where the fold stops: callers pass the start of the live round (see
/// [`crate::text::safe_tail_start`]) so the assistant call in flight and the
/// tool results it just produced stay in the request verbatim.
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
    // System notes and engine-local tool-image user wrappers are never
    // persisted by the server, so they must not shift the boundary it anchors on.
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
        // Replace the summary slot: summaries are cumulative, so the
        // previous one is folded into the new text, not kept alongside.
        messages[1] = summary_message(&summary);
    } else {
        messages.insert(start, summary_message(&summary));
    }
    state.summary = Some(summary.clone());
    state.compactions += 1;
    // Measured after the drain and the insert: the summary rides in the
    // transcript, so "what the fold bought" is only true of the request as it
    // now stands, not of the arithmetic the slice was expected to save.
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

/// Fold a slice into `previous`, in as many passes as the window needs.
///
/// Nothing is dropped to make a slice fit: it is split at message boundaries
/// and folded in sequence, each pass carrying the summary so far, so the
/// summary stays cumulative. The one exception is a *single* message larger
/// than a whole pass — that message could only be summarised by sending it,
/// which is the request the provider refuses — so it is elided (head, tail and
/// a marker stating the cut) rather than handed over whole or dropped.
pub async fn summarize_slice(
    slice: &[crate::api_types::ChatMessage],
    previous: Option<&str>,
    summarizer: &dyn SliceSummarizer,
    estimator: &dyn TokenEstimator,
    budget: FoldBudget,
) -> Result<String> {
    // `ContextConfig::fold_budget` floors this well above zero. Reserve the
    // summarizer's own instruction and framing tokens whenever the budget is
    // large enough that subtracting them still leaves a working pass; tiny
    // explicit budgets (such as unit tests) are honoured as given, and zero is
    // never read as "no ceiling" (see `bounded_transcript`).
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
        // The summary so far travels in the same request, so it comes out of
        // that request's budget — but it may not take more than half of it. A
        // summary that filled the pass left no room for the slice, and once
        // `budget - carried` saturated to zero the pass became "send
        // everything": an unfittable request by construction.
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

/// Elide every message that is too big to fold, in place.
///
/// A message larger than a share of the window ([`ContextConfig::message_ceiling`])
/// is one compaction cannot release: summarising it means sending it. Only the
/// re-obtainable parts of a message are trimmed (tool results and tool-call
/// arguments, see [`crate::text::elide_message`]), because the agent can read
/// the file or re-run the command again; authored prose is left alone.
///
/// Returns whether anything changed.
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

/// Fold an oversized summary down to its ceiling, in place.
///
/// The summary sits in `messages[1]` and is carried by every later request, and
/// by every later fold, until something folds it again — and nothing ever did:
/// folds start *after* the summary slot. A summary that outgrew the window
/// therefore poisoned every request and every fold.
///
/// It is elided rather than re-summarised on purpose. A re-summarisation of a
/// window-sized summary is itself a window-sized request, i.e. the same request
/// that just overflowed, so it can fail the same way it failed when the summary
/// grew. Elision cannot fail, keeps the head (goal, decisions) and the tail
/// (the most recent state), and says in band what it dropped.
///
/// Returns whether anything changed.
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

/// Tighten re-obtainable content across `messages` so the request can drop
/// `excess` tokens proportionally.
///
/// Used as a last resort after folding: parallel tool results in a live round
/// can each sit below `message_ceiling()` yet sum over the window, and mid-loop
/// there is no trailing user instruction for `instruction_start` to keep.
/// Authored prose is never touched.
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

/// Re-measure a request after history changed, dropping the stale cache.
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

/// The heaviest messages in a request, for a dead-end report.
///
/// Diagnostics only. "The request needs 3.7M tokens" is unactionable on its
/// own; "message #42 is a 3.6M-token tool result" is not.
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

/// Smallest ceiling a recovered window is expressed in, so a provider whose
/// measurement dwarfs the estimate cannot fold a request down to nothing.
const MIN_RECOVERED_CEILING: usize = 2_000;

/// Recover from a provider that refused a request as too long.
///
/// The refusal is the provider stating a fact ri could not know — the window it
/// enforces — so it is learned here and the history is folded to fit it, at
/// which point the caller retries the request instead of ending the turn.
///
/// The learned window is expressed in *this* estimator's units: when the
/// provider counted more tokens than the estimate did, the estimate is
/// undercounting and the ceiling is scaled down by the same factor, so the fold
/// target stays a real limit rather than a number the estimator agrees with and
/// the provider does not.
///
/// Returns the window the provider named, for the caller to persist.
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
                // Scale the *input* room (`window - reserved_output`) into this
                // estimator's units and add `reserved_output` back so that
                // `enforce_budget_cached` (`reserved_output + input <= ceiling`)
                // compares like with like instead of dropping `ceiling` below
                // `reserved_output` and refusing even an empty transcript.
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
    // The provider has already rejected this request, so the budget arithmetic
    // is not trustworthy for this turn: trim and fold unconditionally.
    //
    // Trimming comes first. The refusal is often *caused* by one message that
    // is bigger than the whole window, and folding that message away means
    // sending it to the summariser — which is the request that just failed.
    elide_oversized_messages(messages, estimator, config.message_ceiling());
    shrink_summary(messages, state, estimator, config.summary_ceiling());
    // The cached per-message counts describe the history as it was *before*
    // that trim; they are only ever too large, but they must not be reused.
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

/// Keep the request inside the model window.
///
/// Compaction is the only way history gets shorter, and there are three ways
/// for it to make a request smaller:
///
/// 1. **Elide** a message that is too big to fold (a runaway tool result). It is
///    re-obtainable, so trimming it loses nothing.
/// 2. **Shrink** a summary that outgrew its ceiling, since it rides along in
///    every request.
/// 3. **Fold** finished work into the summary — the trail behind the live
///    round, then the live round itself, keeping only the instruction the
///    request is for.
///
/// When even that leaves a request over a window ri knows about, the engine
/// says so instead of sending a request the provider will reject — but a window
/// ri does *not* know is never treated as a verdict, only as a fold point (see
/// [`ri_sdk::context::ContextConfig::fold_ceiling`]).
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

/// Like [`enforce_budget`], reusing cached per-message and tool-schema token
/// counts across turns in a prompt loop so each round only tokenizes newly
/// appended messages.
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
    // A window ri knows is enforced as given; an unknown one folds at the
    // fallback ceiling and is never refused against.
    let ceiling = config.fold_ceiling();
    if estimate <= ceiling {
        return Ok(());
    }
    let budget = config.fold_budget(reserved_output);

    // 1. Anything too big to fold is elided before anything is folded, so the
    //    fold below never hands a multi-megabyte result to the summariser.
    if elide_oversized_messages(messages, estimator, config.message_ceiling()) {
        estimate = refresh(estimator, messages, tools, reserved_output, cache);
    }
    // 2. A summary over its ceiling rides along in every request and in every
    //    fold, so it is shrunk before either.
    if estimate > ceiling && shrink_summary(messages, state, estimator, budget.summary_tokens) {
        estimate = refresh(estimator, messages, tools, reserved_output, cache);
    }
    // 3. Fold the finished trail behind the live round.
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
    // 4. The round in flight is itself over the ceiling — a single oversized
    //    tool result is enough. Keep the instruction and fold everything before
    //    it rather than sending a request that cannot fit.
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
    // 5. Last resort: multiple re-obtainable items (such as parallel tool
    //    results in a live round) can each sit below `message_ceiling()` yet
    //    sum over the window, or a small window can leave the summary over the
    //    remaining room. Tighten both proportionally before refusing; authored
    //    prose is still left untouched.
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
            // Nothing was guessed, so nothing is refused: the provider decides,
            // and if it refuses it names the window it enforces (the engine
            // then learns it and retries).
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
