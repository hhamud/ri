//! Engine-side compaction orchestration.

use anyhow::{Context, Result};
use ri_sdk::context::{ContextConfig, TokenEstimator};
use ri_sdk::message::MessageRole;

use crate::api_types::ChatMessage;
use crate::EngineEvent;

use super::{chunk, digest, summary_message, transcript, CompactionState};
use crate::summarizer::SliceSummarizer;

/// Fold `messages[start..end]` into the running summary.
///
/// The slice is summarized by the active model; if that call fails the
/// deterministic digest keeps the facts (paths, commands, failures) so a
/// finished step is never silently forgotten. Returns the new summary.
///
/// `budget_tokens` is how much of the model window one summarisation
/// request may use; a slice larger than that is folded in successive
/// passes (see `summarize_slice`) rather than truncated.
#[allow(clippy::too_many_arguments)]
pub async fn compact(
    messages: &mut Vec<ChatMessage>,
    state: &mut CompactionState,
    end: usize,
    reason: &str,
    summarizer: &dyn SliceSummarizer,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    estimator: &dyn TokenEstimator,
    budget_tokens: usize,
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
        budget_tokens,
    )
    .await
    {
        Ok(summary) => summary,
        Err(error) => {
            log::warn!("Compaction summary fell back to a digest: {error:#}");
            digest(state.last_plan.as_ref(), &slice)
        }
    };
    // System notes are engine-local: the server never persists them, so
    // they must not shift the boundary it anchors on.
    let kept_messages = messages[end..]
        .iter()
        .filter(|message| message.role != MessageRole::System)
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
    let _ = event_tx.send(EngineEvent::ContextCompacted {
        summary: summary.clone(),
        folded_messages: end - start,
        kept_messages,
        tokens_before: tokens_before as u32,
        reason: reason.to_string(),
    });
    Some(summary)
}

/// Fold a slice into `previous`, in as many passes as the window needs.
///
/// There is no character or token cap on what a fold may consider. When the
/// slice does not fit one summarisation request it is split at message
/// boundaries and folded in sequence, each pass carrying the summary so
/// far, so nothing is dropped and the summary stays cumulative.
pub async fn summarize_slice(
    slice: &[crate::api_types::ChatMessage],
    previous: Option<&str>,
    summarizer: &dyn SliceSummarizer,
    estimator: &dyn TokenEstimator,
    budget_tokens: usize,
) -> Result<String> {
    let mut summary: Option<String> = previous
        .map(str::to_string)
        .filter(|text| !text.trim().is_empty());
    let mut remaining = slice;
    while !remaining.is_empty() {
        // The summary so far travels in the same request, so it comes out
        // of that request's budget rather than being ignored.
        let carried = summary
            .as_deref()
            .map(|text| estimator.count_tokens(text))
            .unwrap_or(0);
        let take = chunk(remaining, budget_tokens.saturating_sub(carried), estimator);
        let transcript = transcript(take);
        summary = Some(
            summarizer
                .summarize(summary.as_deref(), &transcript)
                .await?,
        );
        remaining = &remaining[take.len()..];
    }
    summary.context("compaction had nothing to fold")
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
    let learned = rejection.window.filter(|window| *window > 0);
    if let Some(window) = learned {
        let ceiling = match rejection
            .requested
            .filter(|requested| *requested > measured && measured > 0)
        {
            Some(requested) => {
                (window.saturating_mul(measured) / requested).max(MIN_RECOVERED_CEILING)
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
    // is not trustworthy for this turn: fold once unconditionally.
    let fold_budget = config.fold_input_budget(reserved_output);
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
            fold_budget,
        )
        .await;
        cache.invalidate_messages();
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
/// Compaction is the only way history gets shorter. Two folds are tried before
/// the engine gives up: the trail behind the live round, then the live round
/// itself, keeping only the instruction the request is for. When even that
/// leaves a request over a window ri knows about, the engine says so instead of
/// sending a request the provider will reject — but a window ri does *not* know
/// is never treated as a verdict, only as a fold point (see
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
    let fold_budget = config.fold_input_budget(reserved_output);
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
            fold_budget,
        )
        .await;
        cache.invalidate_messages();
        estimate = cache.estimate_request(estimator, messages, tools, reserved_output);
    }
    // The round in flight is itself over the ceiling — a single oversized tool
    // result is enough. Keep the instruction and fold everything before it
    // rather than sending a request that cannot fit.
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
                fold_budget,
            )
            .await;
            cache.invalidate_messages();
            estimate = cache.estimate_request(estimator, messages, tools, reserved_output);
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
        let _ = event_tx.send(EngineEvent::ContextOverflow {
            estimated_tokens: estimate,
            context_window: config.context_window,
        });
        anyhow::bail!(
            concat!(
                "This request needs about {estimate} tokens but the model window is ",
                "{window}. Compaction already folded every finished step and kept only the ",
                "instruction, so what is left is a single message it cannot shorten: start a ",
                "new session (or branch) and reference this one, or switch to a larger-context ",
                "model."
            ),
            estimate = estimate,
            window = config.context_window
        );
    }
    Ok(())
}
