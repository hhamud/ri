//! Context window accounting for LLM requests.
//!
//! This module counts what a request will cost. It deliberately **does not**
//! drop messages: history is shortened only by compaction (see
//! `ri_engine::compaction`), which folds a finished checklist step into a
//! durable summary entry. Dropping messages mid-conversation silently removed
//! the task statement, the workspace instructions and arbitrary halves of
//! tool exchanges while leaving the request over budget whenever nothing was
//! droppable.

use serde::{Deserialize, Serialize};

/// Conservative token cost of one image content block.
///
/// Providers bill images as a tile grid we cannot see from here; 1k tokens is
/// the documented ceiling for a single 1024px image at `detail: high` on the
/// OpenAI-compatible APIs ri talks to.
pub const IMAGE_TOKENS: usize = 1_000;

/// Per-message framing overhead charged by chat APIs.
pub const MESSAGE_OVERHEAD: usize = 4;

/// Size at which history folds when the model's window is unknown.
///
/// An unknown window is not a licence to grow without bound. Compaction is the
/// only way history gets shorter, so without this a session on a provider that
/// publishes no window (vLLM, LM Studio, a bare OpenAI-compatible server) grows
/// until the provider rejects a request of several million tokens and the turn
/// dead-ends. This ceiling only ever *folds* — finished steps become a summary —
/// and never refuses a request, so it cannot make a model look smaller than it
/// is; a provider that names its real window in a rejection replaces it (see
/// `ri_engine`'s context recovery) and the catalog keeps the learned value.
///
/// It sits above the smallest large windows in common use (128K) so a model
/// whose provider *does* publish a window is never folded early by this
/// fallback.
pub const UNKNOWN_WINDOW_FOLD_CEILING: usize = 256_000;

/// Share of the window a single message may occupy (`window / MESSAGE_WINDOW_SHARE`).
///
/// Compaction shortens history by *folding messages*: a message bigger than the
/// window cannot be folded, because summarising it means sending it. That is
/// how a single runaway tool result turned into a compaction request the
/// provider refused (`requested 3701848` against a 1048576-token window). One
/// message therefore never gets more than an eighth of the window; anything
/// larger is elided where it enters the transcript.
pub const MESSAGE_WINDOW_SHARE: usize = 8;

/// Smallest per-message ceiling, so a tiny window still carries a message.
pub const MIN_MESSAGE_CEILING: usize = 1_024;

/// Largest per-message ceiling. Past this a single tool result stops being
/// context and starts being a payload the model cannot use whole anyway.
pub const MAX_MESSAGE_CEILING: usize = 65_536;

/// Share of the window the compaction summary may occupy (`window / SUMMARY_WINDOW_SHARE`).
///
/// The summary rides along in **every** request until it is folded again, so it
/// has to stay small. A summary that outgrows the window makes every later
/// fold unfittable by construction: the fold request carries the previous
/// summary plus the new slice, and both together exceed the window.
pub const SUMMARY_WINDOW_SHARE: usize = 8;

/// Smallest summary ceiling, so a fold always leaves something readable.
pub const MIN_SUMMARY_CEILING: usize = 1_024;

/// Largest summary ceiling: a summary is an index of the work, not the work.
///
/// The summary is carried by **every** later request and by every later fold,
/// so its ceiling is a cost paid on every turn of the session, not a one-off.
/// A retelling of the folded slice buys nothing the agent cannot re-read from
/// the session record; what has to survive is the index — decisions, paths,
/// commands, open items — and that fits in a few thousand tokens.
pub const MAX_SUMMARY_CEILING: usize = 8_192;

/// Share of the fold ceiling a request must reach before a completed checklist
/// step folds anything (`fold_ceiling / STEP_FOLD_WINDOW_SHARE`).
///
/// A finished step used to fold the whole transcript every time, so a session
/// that never came near its window still lost its raw trail after each step.
/// Folding early buys nothing: the trail has to stay under the ceiling, not under
/// half of it, and window pressure already folds (see `enforce_budget`).
pub const STEP_FOLD_WINDOW_SHARE: usize = 2;

/// Smallest input budget one fold pass may be given.
///
/// `fold_input_budget` is a subtraction, so a reserve larger than the ceiling
/// saturates it to zero. Zero used to mean "the window is unknown, hand over
/// everything", which turned a saturated budget into the largest possible
/// request. It is a floor instead: a pass is always bounded, even if that
/// bound is a guess that the provider will correct.
pub const MIN_FOLD_PASS_TOKENS: usize = 1_024;

/// Context window configuration
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextConfig {
    /// Model context window in tokens.
    ///
    /// `0` means **unknown**, and unknown is a real answer: only the provider
    /// knows the limit, so no number is invented here and no request is ever
    /// *refused* against a guess — that would turn every model that publishes
    /// no window (local OpenAI-compatible servers, anything whose catalog row
    /// has no `context_window`) into a tiny model and reject requests the
    /// provider would have accepted. An unknown window still *folds* history at
    /// [`UNKNOWN_WINDOW_FOLD_CEILING`], and a provider that refuses a request
    /// as too long is quoting the real number, which the engine learns and the
    /// catalog keeps.
    ///
    /// Legacy profile JSON may still carry `overflow_strategy` or
    /// `preserve_recent`; serde ignores those unknown fields.
    #[serde(alias = "max_tokens")]
    pub context_window: usize,
}

impl ContextConfig {
    /// Create a new config with a custom context window size.
    pub fn with_context_window(context_window: usize) -> Self {
        Self { context_window }
    }

    /// Whether the window is known well enough to enforce locally.
    pub fn is_known(&self) -> bool {
        self.context_window > 0
    }

    /// Tokens available for input once the completion reserve is taken out.
    pub fn input_budget(&self, reserved_output: usize) -> usize {
        self.context_window.saturating_sub(reserved_output)
    }

    /// Window that decides when history has to fold.
    ///
    /// A known window is used as given. An unknown one falls back to
    /// [`UNKNOWN_WINDOW_FOLD_CEILING`] — a fold point, never a refusal.
    pub fn fold_ceiling(&self) -> usize {
        if self.is_known() {
            self.context_window
        } else {
            UNKNOWN_WINDOW_FOLD_CEILING
        }
    }

    /// Input budget for one request under [`Self::fold_ceiling`].
    ///
    /// The compaction summariser sizes its own passes with this, so an unknown
    /// window no longer hands the model a slice of unbounded size.
    pub fn fold_input_budget(&self, reserved_output: usize) -> usize {
        self.fold_ceiling().saturating_sub(reserved_output)
    }

    /// Both ceilings one fold works under.
    pub fn fold_budget(&self, reserved_output: usize) -> FoldBudget {
        FoldBudget {
            pass_tokens: self
                .fold_input_budget(reserved_output)
                .max(MIN_FOLD_PASS_TOKENS),
            summary_tokens: self.summary_ceiling(),
        }
    }

    /// Largest token cost one message may have before it is elided.
    ///
    /// See [`MESSAGE_WINDOW_SHARE`]: a message larger than a fraction of the
    /// window is one compaction cannot fold, so it must not exist.
    pub fn message_ceiling(&self) -> usize {
        (self.fold_ceiling() / MESSAGE_WINDOW_SHARE).clamp(MIN_MESSAGE_CEILING, MAX_MESSAGE_CEILING)
    }

    /// Largest token cost the compaction summary may have.
    ///
    /// See [`SUMMARY_WINDOW_SHARE`]: the summary is carried by every request
    /// and by every later fold, so it is held well below the window.
    pub fn summary_ceiling(&self) -> usize {
        (self.fold_ceiling() / SUMMARY_WINDOW_SHARE).clamp(MIN_SUMMARY_CEILING, MAX_SUMMARY_CEILING)
    }

    /// Whether a completed checklist step is worth folding yet.
    ///
    /// Folding spends a summarisation request and replaces the raw trail with a
    /// summary, so it only earns that once the request is actually filling the
    /// window. Below [`STEP_FOLD_WINDOW_SHARE`] the transcript simply stays.
    pub fn step_fold_point(&self) -> usize {
        (self.fold_ceiling() / STEP_FOLD_WINDOW_SHARE).max(MIN_FOLD_PASS_TOKENS)
    }

    /// Fraction of the budget a request of `tokens` consumes (may exceed 1.0).
    pub fn utilization(&self, tokens: usize) -> f64 {
        if self.context_window == 0 {
            return 0.0;
        }
        tokens as f64 / self.context_window as f64
    }
}

/// How much of the model window one fold may use.
///
/// Two ceilings, because a fold spends window in two places: the slice it sends
/// to the summariser, and the summary that comes back and then travels in every
/// later request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoldBudget {
    /// Input tokens one summarisation pass may use.
    pub pass_tokens: usize,
    /// Tokens the summary a fold produces may occupy.
    pub summary_tokens: usize,
}

/// Trait for estimating token counts from text.
///
/// Implementations range from fast heuristics (word count) to exact
/// model-specific tokenizers (tiktoken, HuggingFace tokenizers).
pub trait TokenEstimator: Send + Sync {
    /// Estimate the number of tokens in the given text.
    fn count_tokens(&self, text: &str) -> usize;

    /// Estimate tokens for an entire message including tool calls and blocks.
    fn count_message_tokens(&self, msg: &crate::session::ChatMessageWrapper) -> usize
    where
        Self: Sized,
    {
        count_message(self, msg)
    }
}

/// Token cost of one stored message, including content blocks and images.
pub fn count_message(
    estimator: &dyn TokenEstimator,
    msg: &crate::session::ChatMessageWrapper,
) -> usize {
    let mut total = MESSAGE_OVERHEAD;

    if let Some(ref content) = msg.content {
        total += estimator.count_tokens(content);
    }

    if let Some(ref blocks) = msg.content_blocks {
        for block in blocks {
            match block {
                crate::content::ContentBlock::ImageUrl { .. } => total += IMAGE_TOKENS,
                crate::content::ContentBlock::Text { text } => {
                    total += estimator.count_tokens(text)
                }
            }
        }
    }

    if let Some(ref calls) = msg.tool_calls {
        for call in calls {
            total += estimator.count_tokens(&call.name);
            total += estimator.count_tokens(&call.arguments);
            total += 10; // JSON structure overhead per call
        }
    }

    if let Some(ref reasoning) = msg.reasoning {
        total += estimator.count_tokens(reasoning);
    }

    total
}

/// Estimate the token cost of a whole message sequence.
pub fn count_history_tokens(
    estimator: &dyn TokenEstimator,
    history: &[crate::session::ChatMessageWrapper],
) -> usize {
    history.iter().map(|m| count_message(estimator, m)).sum()
}

/// Token estimator based on word count (backward-compatible default).
pub struct WordCountEstimator;

impl TokenEstimator for WordCountEstimator {
    fn count_tokens(&self, text: &str) -> usize {
        text.split_whitespace().count()
    }
}

/// Errors constructing the token estimator.
#[derive(Debug, thiserror::Error)]
pub enum TokenEstimatorError {
    #[error("failed to initialise tiktoken estimator")]
    Init(#[source] anyhow::Error),
}

/// Token estimator using tiktoken-rs with the cl100k_base encoding.
///
/// cl100k_base matches GPT-4 / GPT-3.5 tokenization and is within 3-5%
/// of Qwen 3's BPE tokenizer for English text.
pub struct TiktokenEstimator {
    bpe: tiktoken_rs::CoreBPE,
}

impl TiktokenEstimator {
    /// Create a new estimator using the cl100k_base encoding.
    pub fn new() -> Result<Self, TokenEstimatorError> {
        tiktoken_rs::cl100k_base()
            .map(|bpe| Self { bpe })
            .map_err(TokenEstimatorError::Init)
    }
}

impl TokenEstimator for TiktokenEstimator {
    fn count_tokens(&self, text: &str) -> usize {
        self.bpe.encode_with_special_tokens(text).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::ContentBlock;
    use crate::message::MessageRole;
    use crate::session::{ChatMessageWrapper, ToolCallWrapper};

    #[test]
    fn an_unknown_window_is_never_guessed_and_never_underflows() {
        let config = ContextConfig::default();
        assert_eq!(config.context_window, 0, "no window may be invented");
        assert!(!config.is_known());
        assert_eq!(config.input_budget(6400), 0);
        assert_eq!(config.input_budget(usize::MAX), 0);
        assert_eq!(
            config.utilization(4000),
            0.0,
            "an unknown window must not divide by zero"
        );
        assert_eq!(
            ContextConfig::with_context_window(8000).utilization(4000),
            0.5
        );
        assert!(ContextConfig::with_context_window(8000).is_known());
    }

    #[test]
    fn an_unknown_window_still_folds_at_the_fallback_ceiling() {
        let config = ContextConfig::default();
        assert_eq!(config.fold_ceiling(), UNKNOWN_WINDOW_FOLD_CEILING);
        assert_eq!(
            config.fold_input_budget(4_096),
            UNKNOWN_WINDOW_FOLD_CEILING - 4_096,
            "the reserve comes out of the fold budget, not out of nothing"
        );
        assert!(
            !config.is_known(),
            "folding is not guessing: the window is still unknown"
        );
        assert_eq!(
            ContextConfig::with_context_window(1_048_576).fold_ceiling(),
            1_048_576,
            "a published window wins over the fallback"
        );
        assert_eq!(
            ContextConfig::with_context_window(1_048_576).fold_input_budget(8_192),
            1_040_384
        );
    }

    #[test]
    fn a_fold_is_bounded_by_the_window_not_by_a_subtraction_that_underflows() {
        // A reserve larger than the ceiling used to saturate the pass budget to
        // zero, and zero meant "the window is unknown, send everything".
        let tiny = ContextConfig::with_context_window(256);
        assert_eq!(
            tiny.fold_input_budget(4_096),
            0,
            "the raw subtraction still saturates"
        );
        assert_eq!(
            tiny.fold_budget(4_096).pass_tokens,
            MIN_FOLD_PASS_TOKENS,
            "a fold pass is always bounded, never \"send everything\""
        );

        let big = ContextConfig::with_context_window(1_048_576);
        assert_eq!(big.fold_budget(8_192).pass_tokens, 1_040_384);
    }

    #[test]
    fn one_message_never_gets_more_than_a_share_of_the_window() {
        assert_eq!(
            ContextConfig::with_context_window(1_048_576).message_ceiling(),
            MAX_MESSAGE_CEILING,
            "a huge window still caps one message"
        );
        assert_eq!(
            ContextConfig::with_context_window(128_000).message_ceiling(),
            16_000,
            "an eighth of a 128K window leaves room for the rest of the request"
        );
        assert_eq!(
            ContextConfig::with_context_window(2_000).message_ceiling(),
            MIN_MESSAGE_CEILING,
            "a tiny window still carries a message"
        );
        assert_eq!(
            ContextConfig::default().message_ceiling(),
            UNKNOWN_WINDOW_FOLD_CEILING / MESSAGE_WINDOW_SHARE,
            "an unknown window folds at the fallback ceiling"
        );
    }

    #[test]
    fn the_summary_is_held_below_the_window() {
        assert_eq!(
            ContextConfig::with_context_window(1_048_576).summary_ceiling(),
            MAX_SUMMARY_CEILING,
            "a summary is an index of the work, not the work"
        );
        assert_eq!(
            ContextConfig::with_context_window(128_000).summary_ceiling(),
            MAX_SUMMARY_CEILING,
            "a summary rides in every later request, so even an eighth of a 128K window is too much"
        );
        assert_eq!(
            ContextConfig::with_context_window(16_000).summary_ceiling(),
            2_000,
            "under the cap the window share decides"
        );
        assert_eq!(
            ContextConfig::with_context_window(2_000).summary_ceiling(),
            MIN_SUMMARY_CEILING
        );
        assert!(
            ContextConfig::with_context_window(1_048_576).summary_ceiling()
                < ContextConfig::with_context_window(1_048_576).fold_ceiling(),
            "a summary that outgrew the window makes every later fold unfittable"
        );
    }

    #[test]
    fn a_known_window_folds_a_finished_step_only_near_its_window() {
        assert_eq!(
            ContextConfig::with_context_window(128_000).step_fold_point(),
            64_000,
            "half the window: a completed step is not a reason to fold most of it away"
        );
        assert_eq!(
            ContextConfig::with_context_window(1_048_576).step_fold_point(),
            524_288
        );
    }

    #[test]
    fn an_unknown_window_folds_a_finished_step_at_half_the_fallback_ceiling() {
        let config = ContextConfig::default();
        assert_eq!(
            config.step_fold_point(),
            UNKNOWN_WINDOW_FOLD_CEILING / STEP_FOLD_WINDOW_SHARE,
            "a window nobody published is still a fold point, never a refusal"
        );
    }

    #[test]
    fn a_tiny_window_still_has_a_fold_point_above_zero() {
        assert_eq!(
            ContextConfig::with_context_window(2_000).step_fold_point(),
            MIN_FOLD_PASS_TOKENS,
            "a fold point of a few hundred tokens would fold the request it was measuring"
        );
        assert_eq!(
            ContextConfig::with_context_window(256).step_fold_point(),
            MIN_FOLD_PASS_TOKENS
        );
    }

    #[test]
    fn legacy_profile_fields_still_load() {
        let config: ContextConfig = serde_json::from_str(
            r#"{"context_window": 128000, "overflow_strategy": "drop_old", "preserve_recent": 10}"#,
        )
        .unwrap();
        assert_eq!(config.context_window, 128000);
    }

    #[test]
    fn word_count_estimator_counts_words() {
        assert_eq!(WordCountEstimator.count_tokens("hello brave new world"), 4);
    }

    #[test]
    fn tiktoken_estimator_matches_expectations() {
        let estimator = TiktokenEstimator::new().unwrap();
        assert_eq!(estimator.count_tokens("hello world"), 2);
    }

    #[test]
    fn message_cost_includes_tool_calls_and_reasoning() {
        let estimator = WordCountEstimator;
        let plain = ChatMessageWrapper::user("one two three");
        assert_eq!(count_message(&estimator, &plain), MESSAGE_OVERHEAD + 3);

        let mut with_calls = ChatMessageWrapper {
            role: MessageRole::Assistant,
            content: Some("two words".into()),
            tool_calls: Some(vec![ToolCallWrapper {
                id: "c1".into(),
                name: "bash".into(),
                arguments: r#"{"command":"ls"}"#.into(),
            }]),
            tool_call_id: None,
            reasoning: Some("a b".into()),
            tool_presentation: None,
            tool_success: None,
            content_blocks: None,
        }
        .clone();
        let with_calls_cost = count_message(&estimator, &with_calls);
        // 4 overhead + 2 content + 1 name + 1 arguments + 10 structure + 2 reasoning
        assert_eq!(with_calls_cost, 20);

        with_calls.reasoning = None;
        assert_eq!(count_message(&estimator, &with_calls), 18);
    }

    #[test]
    fn images_are_counted_instead_of_being_invisible() {
        let estimator = WordCountEstimator;
        let mut msg = ChatMessageWrapper::user("see this");
        msg.content_blocks = Some(vec![
            ContentBlock::text("see this"),
            ContentBlock::image_url("data:image/png;base64,AAAA".to_string(), None),
        ]);
        let cost = count_message(&estimator, &msg);
        assert!(
            cost >= IMAGE_TOKENS,
            "an image must cost at least {IMAGE_TOKENS} tokens, got {cost}"
        );
    }

    #[test]
    fn history_cost_sums_messages() {
        let estimator = WordCountEstimator;
        let history = vec![
            ChatMessageWrapper::user("one"),
            ChatMessageWrapper::assistant("two"),
        ];
        assert_eq!(
            count_history_tokens(&estimator, &history),
            2 * (MESSAGE_OVERHEAD + 1)
        );
    }
}
