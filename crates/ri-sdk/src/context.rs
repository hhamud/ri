use serde::{Deserialize, Serialize};

pub const IMAGE_TOKENS: usize = 1_000;

pub const MESSAGE_OVERHEAD: usize = 4;

pub const UNKNOWN_WINDOW_FOLD_CEILING: usize = 256_000;

pub const MESSAGE_WINDOW_SHARE: usize = 8;

pub const MIN_MESSAGE_CEILING: usize = 1_024;

pub const MAX_MESSAGE_CEILING: usize = 65_536;

pub const SUMMARY_WINDOW_SHARE: usize = 8;

pub const MIN_SUMMARY_CEILING: usize = 1_024;

pub const MAX_SUMMARY_CEILING: usize = 8_192;

pub const STEP_FOLD_WINDOW_SHARE: usize = 2;

pub const MIN_FOLD_PASS_TOKENS: usize = 1_024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextConfig {
    #[serde(alias = "max_tokens")]
    pub context_window: usize,
}

impl ContextConfig {
    pub fn with_context_window(context_window: usize) -> Self {
        Self { context_window }
    }

    pub fn is_known(&self) -> bool {
        self.context_window > 0
    }

    pub fn input_budget(&self, reserved_output: usize) -> usize {
        self.context_window.saturating_sub(reserved_output)
    }

    pub fn fold_ceiling(&self) -> usize {
        if self.is_known() {
            self.context_window
        } else {
            UNKNOWN_WINDOW_FOLD_CEILING
        }
    }

    pub fn fold_input_budget(&self, reserved_output: usize) -> usize {
        self.fold_ceiling().saturating_sub(reserved_output)
    }

    pub fn fold_budget(&self, reserved_output: usize) -> FoldBudget {
        FoldBudget {
            pass_tokens: self
                .fold_input_budget(reserved_output)
                .max(MIN_FOLD_PASS_TOKENS),
            summary_tokens: self.summary_ceiling(),
        }
    }

    pub fn message_ceiling(&self) -> usize {
        (self.fold_ceiling() / MESSAGE_WINDOW_SHARE).clamp(MIN_MESSAGE_CEILING, MAX_MESSAGE_CEILING)
    }

    pub fn summary_ceiling(&self) -> usize {
        (self.fold_ceiling() / SUMMARY_WINDOW_SHARE).clamp(MIN_SUMMARY_CEILING, MAX_SUMMARY_CEILING)
    }

    pub fn step_fold_point(&self) -> usize {
        (self.fold_ceiling() / STEP_FOLD_WINDOW_SHARE).max(MIN_FOLD_PASS_TOKENS)
    }

    pub fn utilization(&self, tokens: usize) -> f64 {
        if self.context_window == 0 {
            return 0.0;
        }
        tokens as f64 / self.context_window as f64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoldBudget {
    pub pass_tokens: usize,
    pub summary_tokens: usize,
}

pub trait TokenEstimator: Send + Sync {
    fn count_tokens(&self, text: &str) -> usize;

    fn count_message_tokens(&self, msg: &crate::session::ChatMessageWrapper) -> usize
    where
        Self: Sized,
    {
        count_message(self, msg)
    }
}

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
            total += 10;
        }
    }

    if let Some(ref reasoning) = msg.reasoning {
        total += estimator.count_tokens(reasoning);
    }

    total
}

pub fn count_history_tokens(
    estimator: &dyn TokenEstimator,
    history: &[crate::session::ChatMessageWrapper],
) -> usize {
    history.iter().map(|m| count_message(estimator, m)).sum()
}

pub struct WordCountEstimator;

impl TokenEstimator for WordCountEstimator {
    fn count_tokens(&self, text: &str) -> usize {
        text.split_whitespace().count()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TokenEstimatorError {
    #[error("failed to initialise tiktoken estimator")]
    Init(#[source] anyhow::Error),
}

pub struct TiktokenEstimator {
    bpe: tiktoken_rs::CoreBPE,
}

impl TiktokenEstimator {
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
