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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepFold {
    UnderFoldPoint,
    LiveRoundOnly,
    TrailTooSmall,
    Fold(usize),
}

const MIN_RECOVERED_CEILING: usize = 2_000;

impl<'a> CompactionCx<'a> {
    pub async fn compact(
        &mut self,
        end: usize,
        reason: &str,
        budget: FoldBudget,
    ) -> Option<String> {
        let messages = &mut *self.messages;
        let state = &mut *self.state;
        let summarizer = self.summarizer;
        let event_tx = self.event_tx;
        let estimator = self.estimator;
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

    pub async fn recover_from_overflow(
        &mut self,
        rejection: ri_sdk::api::ContextLengthRejection,
    ) -> Result<Option<usize>> {
        let measured = self.estimate_request();
        let input_measured = measured.saturating_sub(self.reserved_output);
        let learned = rejection.window.filter(|window| *window > 0);
        if let Some(window) = learned {
            let ceiling = match rejection
                .requested
                .filter(|requested| *requested > measured && measured > 0)
            {
                Some(requested) => {
                    let provider_input = window.saturating_sub(self.reserved_output);
                    let scaled_input = if input_measured > 0 {
                        (((provider_input as u128).saturating_mul(input_measured as u128)
                            / (requested as u128)) as usize)
                            .max(MIN_RECOVERED_CEILING)
                    } else {
                        MIN_RECOVERED_CEILING
                    };
                    self.reserved_output
                        .saturating_add(scaled_input)
                        .min(window)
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
            self.config.context_window = ceiling;
        }
        elide_oversized_messages(self.messages, self.estimator, self.config.message_ceiling());
        shrink_summary(
            self.messages,
            self.state,
            self.estimator,
            self.config.summary_ceiling(),
        );
        self.cache.invalidate_messages();
        let budget = self.config.fold_budget(self.reserved_output);
        let slot = self.state.summary_slot();
        let cut = crate::text::safe_tail_start(self.messages);
        let end = if cut > slot {
            Some(cut)
        } else {
            crate::text::instruction_start(self.messages).filter(|cut| *cut > slot)
        };
        if let Some(end) = end {
            self.compact(end, "provider refused the request as too long", budget)
                .await;
        }
        self.enforce_budget().await?;
        Ok(learned)
    }

    pub async fn enforce_budget(&mut self) -> Result<()> {
        let mut estimate = self.estimate_request();
        let ceiling = self.config.fold_ceiling();
        if estimate <= ceiling {
            return Ok(());
        }
        let budget = self.config.fold_budget(self.reserved_output);

        if elide_oversized_messages(self.messages, self.estimator, self.config.message_ceiling()) {
            estimate = self.refresh();
        }
        if estimate > ceiling
            && shrink_summary(
                self.messages,
                self.state,
                self.estimator,
                budget.summary_tokens,
            )
        {
            estimate = self.refresh();
        }
        if estimate > ceiling {
            let cut = crate::text::safe_tail_start(self.messages);
            if cut > self.state.summary_slot() {
                self.compact(cut, "context-window pressure", budget).await;
                estimate = self.refresh();
            }
        }
        if estimate > ceiling {
            let hard_cut = crate::text::instruction_start(self.messages);
            if let Some(cut) = hard_cut.filter(|cut| *cut > self.state.summary_slot()) {
                self.compact(cut, "context-window pressure (instruction kept)", budget)
                    .await;
                estimate = self.refresh();
            }
        }
        if estimate > ceiling
            && elide_reobtainable_to_fit(self.messages, self.estimator, estimate - ceiling)
        {
            estimate = self.refresh();
        }
        if estimate > ceiling {
            let current_summary = self
                .state
                .summary
                .as_deref()
                .map(|text| self.estimator.count_tokens(text))
                .unwrap_or(0);
            let tighter = current_summary
                .saturating_sub(estimate - ceiling)
                .min(budget.summary_tokens);
            if shrink_summary(self.messages, self.state, self.estimator, tighter) {
                estimate = self.refresh();
            }
        }
        if estimate > ceiling {
            if !self.config.is_known() {
                log::warn!(
                    "request still about {estimate} tokens after folding; the model window is \
                     unknown, so the provider decides"
                );
                return Ok(());
            }
            let heaviest = heaviest_messages(self.estimator, self.messages, 5);
            let _ = self.event_tx.send(EngineEvent::ContextOverflow {
                estimated_tokens: estimate,
                context_window: self.config.context_window,
                heaviest: heaviest.clone(),
            });
            log::error!(
                "request still about {estimate} tokens for a {}-token window after eliding and \
                 folding; heaviest messages: {heaviest}",
                self.config.context_window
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
                window = self.config.context_window,
                heaviest = heaviest
            );
        }
        Ok(())
    }

    pub async fn fold_completed_step(&mut self, completed: &[String], estimate: usize) -> bool {
        let end = match step_fold(
            self.messages,
            self.state,
            estimate,
            self.config,
            self.estimator,
        ) {
            StepFold::Fold(end) => end,
            StepFold::UnderFoldPoint => {
                log::debug!(
                    "checklist step(s) {completed:?} complete at about {estimate} tokens, under the \
                     {}-token fold point: the trail stays raw",
                    self.config.step_fold_point()
                );
                return false;
            }
            StepFold::LiveRoundOnly => {
                log::trace!(
                    "checklist step(s) {completed:?} complete: the live round is the whole \
                     transcript, so there is nothing behind it to fold"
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
        let budget = self.config.fold_budget(self.reserved_output);
        self.compact(end, &format!("completed: {}", completed.join(", ")), budget)
            .await;
        self.cache.invalidate_messages();
        true
    }

    fn estimate_request(&mut self) -> usize {
        self.cache.estimate_request(
            self.estimator,
            self.messages,
            self.tools,
            self.reserved_output,
        )
    }

    fn refresh(&mut self) -> usize {
        self.cache.invalidate_messages();
        self.estimate_request()
    }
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
