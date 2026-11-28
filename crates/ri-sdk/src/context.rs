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

/// Share of the fold ceiling at which history folds *before* it is a problem.
///
/// Compaction used to start at the last possible moment: a request already at
/// the ceiling, or a provider refusing one. A turn that never publishes a
/// checklist grew unchecked until then, one oversized tool result away from a
/// request the live round could no longer be kept in — and every round on the
/// way there paid to re-send a transcript a summary could have replaced. The
/// fold point sits above what a normal round reaches — so an ordinary turn never
/// folds — and low enough that a single tool result rarely crosses the rest of
/// the window in one step. Expressed as three quarters, the headroom left above
/// it is the same whether the window is published or merely assumed.
pub const AUTO_COMPACT_NUMERATOR: usize = 3;

/// Denominator of [`AUTO_COMPACT_NUMERATOR`].
pub const AUTO_COMPACT_DENOMINATOR: usize = 4;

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

    /// Request size at which history folds proactively.
    ///
    /// Measured on the same scale as [`Self::fold_ceiling`] — the whole request,
    /// completion reserve included — so the caller compares like with like. It
    /// exists for every window: an unknown one folds at the same fraction of
    /// [`UNKNOWN_WINDOW_FOLD_CEILING`], which is a fold point like any other and
    /// never a number a request is refused against.
    pub fn auto_compact_at(&self) -> usize {
        self.fold_ceiling().saturating_mul(AUTO_COMPACT_NUMERATOR) / AUTO_COMPACT_DENOMINATOR
    }

    /// How full the fold ceiling is, as a whole percentage.
    ///
    /// This is what a fold reports about itself. It is measured against
    /// [`Self::fold_ceiling`] rather than [`Self::context_window`] so it is
    /// defined for a provider that publishes no window, and so the number never
    /// disagrees with the check that triggered the fold.
    pub fn ceiling_percent(&self, tokens: usize) -> usize {
        let ceiling = self.fold_ceiling();
        if ceiling == 0 {
            return 0;
        }
        tokens.saturating_mul(100) / ceiling
    }

    /// Fraction of the budget a request of `tokens` consumes (may exceed 1.0).
    pub fn utilization(&self, tokens: usize) -> f64 {
        if self.context_window == 0 {
            return 0.0;
        }
        tokens as f64 / self.context_window as f64
    }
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
    fn history_folds_before_the_window_is_full() {
        let config = ContextConfig::with_context_window(128_000);
        assert_eq!(config.auto_compact_at(), 96_000);
        assert!(
            config.auto_compact_at() < config.fold_ceiling(),
            "the proactive fold point must come before the ceiling, or it is not proactive"
        );
        assert_eq!(config.ceiling_percent(96_000), 75);
        assert_eq!(config.ceiling_percent(64_000), 50);
        assert_eq!(
            config.ceiling_percent(128_000),
            100,
            "the ceiling itself reads as full"
        );
        assert_eq!(config.ceiling_percent(0), 0);
        assert!(
            config.ceiling_percent(usize::MAX) < usize::MAX / 2,
            "an absurd estimate must not overflow into a nonsense percentage"
        );
    }

    #[test]
    fn an_unknown_window_still_folds_early() {
        let config = ContextConfig::default();
        assert_eq!(
            config.auto_compact_at(),
            UNKNOWN_WINDOW_FOLD_CEILING * AUTO_COMPACT_NUMERATOR / AUTO_COMPACT_DENOMINATOR
        );
        assert!(config.auto_compact_at() < config.fold_ceiling());
        assert_eq!(
            config.ceiling_percent(config.auto_compact_at()),
            75,
            "the fallback fold point is the same fraction of the assumed ceiling"
        );
        assert!(
            !config.is_known(),
            "folding early is not guessing a window: the window is still unknown"
        );
    }

    #[test]
    fn a_small_window_folds_early_too() {
        let config = ContextConfig::with_context_window(8_000);
        assert_eq!(config.auto_compact_at(), 6_000);
        assert_eq!(config.ceiling_percent(6_000), 75);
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
