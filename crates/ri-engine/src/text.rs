//! Text and token sizing helpers shared by the engine crates.

use ri_sdk::content::{ContentBlock, ContentField};
use ri_sdk::context::TokenEstimator;
use ri_sdk::message::MessageRole;

/// Bytes of tool stdout/stderr kept at the head of a model-facing tool
/// result (plan §5.3: full outputs go to the UI/DB; the model prompt gets
/// a bounded window and re-reads via bash).
pub const TOOL_OUTPUT_HEAD_BYTES: usize = 4096;
/// Bytes of tool stdout/stderr kept at the tail of a model-facing tool
/// result.
pub const TOOL_OUTPUT_TAIL_BYTES: usize = 2048;

/// Token cost of a structured content field, images included.
pub fn total_text_tokens(estimator: &dyn TokenEstimator, content: &ContentField) -> usize {
    content
        .blocks()
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => estimator.count_tokens(text),
            ContentBlock::ImageUrl { .. } => ri_sdk::context::IMAGE_TOKENS,
        })
        .sum()
}

/// Largest char-boundary index <= `idx` (never splits a UTF-8 char).
pub fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Smallest char-boundary index >= `idx` (never splits a UTF-8 char).
pub fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

/// Return the full tool output without truncation.
///
/// Retained as a lossless pass-through so callers never silently lose file or
/// command output mid-turn; context-window pressure is handled by compaction.
pub fn bounded_tool_output(output: &str) -> String {
    output.to_string()
}

pub fn normalize_stream_chunk(accumulated: &str, incoming: &str) -> String {
    if incoming.is_empty() {
        return String::new();
    }

    if accumulated.is_empty() {
        return incoming.to_string();
    }

    if incoming.len() > accumulated.len() {
        if let Some(suffix) = incoming.strip_prefix(accumulated) {
            return suffix.to_string();
        }
    }

    let overlap = longest_suffix_prefix_overlap(accumulated, incoming);
    if overlap > 0 && overlap < incoming.len() {
        return incoming[overlap..].to_string();
    }

    incoming.to_string()
}

pub fn longest_suffix_prefix_overlap(accumulated: &str, incoming: &str) -> usize {
    let mut boundaries: Vec<usize> = incoming.char_indices().map(|(idx, _)| idx).collect();
    boundaries.push(incoming.len());

    for overlap in boundaries.into_iter().rev() {
        if overlap > accumulated.len() {
            continue;
        }

        let start = accumulated.len() - overlap;
        if !accumulated.is_char_boundary(start) {
            continue;
        }

        if accumulated[start..] == incoming[..overlap] {
            return overlap;
        }
    }

    0
}

pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Estimated token cost of a single chat message.
pub fn estimate_message_tokens(
    estimator: &dyn TokenEstimator,
    message: &crate::api_types::ChatMessage,
) -> usize {
    let mut total = estimator.count_tokens(&message.role.to_string());
    total += total_text_tokens(estimator, &message.content);
    for call in message.tool_calls.iter().flatten() {
        total += estimator.count_tokens(&call.function.name);
        total += estimator.count_tokens(&call.function.arguments);
        total += 10;
    }
    if let Some(reasoning) = message.reasoning_content.as_deref() {
        total += estimator.count_tokens(reasoning);
    }
    total += ri_sdk::context::MESSAGE_OVERHEAD;
    total
}

/// Estimated token cost of the offered tool schemas.
pub fn estimate_tools_tokens(
    estimator: &dyn TokenEstimator,
    tools: &[crate::api_types::ToolDefinition],
) -> usize {
    let mut total = 0;
    for tool in tools {
        total += estimator.count_tokens(&tool.function.name);
        total += estimator.count_tokens(&tool.function.description);
        total += estimator
            .count_tokens(&serde_json::to_string(&tool.function.parameters).unwrap_or_default());
        total += 16;
    }
    total
}

/// Incremental per-message + tool-schema token cache used across prompt loop
/// rounds so `enforce_budget` only tokenizes newly appended messages instead of
/// re-scanning the full transcript and re-serializing JSON schemas every turn.
#[derive(Debug, Default)]
pub struct TokenEstimateCache {
    message_tokens: Vec<usize>,
    message_total: usize,
    tools_len: usize,
    tools_tokens: Option<usize>,
}

impl TokenEstimateCache {
    pub fn invalidate_messages(&mut self) {
        self.message_tokens.clear();
        self.message_total = 0;
    }

    pub fn invalidate_tools(&mut self) {
        self.tools_tokens = None;
        self.tools_len = 0;
    }

    pub fn estimate_request(
        &mut self,
        estimator: &dyn TokenEstimator,
        messages: &[crate::api_types::ChatMessage],
        tools: &[crate::api_types::ToolDefinition],
        reserved_output: usize,
    ) -> usize {
        // If compaction or history mutation shrank `messages`, reset the cached prefix.
        if messages.len() < self.message_tokens.len() {
            self.invalidate_messages();
        }
        for message in &messages[self.message_tokens.len()..] {
            let count = estimate_message_tokens(estimator, message);
            self.message_tokens.push(count);
            self.message_total += count;
        }
        let tools_tokens = match self.tools_tokens {
            Some(cached) if self.tools_len == tools.len() => cached,
            _ => {
                let count = estimate_tools_tokens(estimator, tools);
                self.tools_tokens = Some(count);
                self.tools_len = tools.len();
                count
            }
        };
        reserved_output + self.message_total + tools_tokens
    }
}

/// Estimated token cost of a message sequence.
pub fn message_tokens(
    estimator: &dyn TokenEstimator,
    messages: &[crate::api_types::ChatMessage],
) -> usize {
    estimate_request(estimator, messages, &[], 0)
}

/// Estimated cost of a request: messages, tool schemas and the completion.
pub fn estimate_request(
    estimator: &dyn TokenEstimator,
    messages: &[crate::api_types::ChatMessage],
    tools: &[crate::api_types::ToolDefinition],
    reserved_output: usize,
) -> usize {
    let mut total = reserved_output;
    for message in messages {
        total += estimate_message_tokens(estimator, message);
    }
    total += estimate_tools_tokens(estimator, tools);
    total
}

/// First message index a compaction may keep as live tail.
/// Last safe point to cut a request: never orphan an assistant tool call
/// from the results that follow it.
pub fn safe_tail_start(messages: &[crate::api_types::ChatMessage]) -> usize {
    messages
        .iter()
        .rposition(|message| message.role == MessageRole::Assistant && message.tool_calls.is_some())
        .unwrap_or_else(|| messages.len().saturating_sub(1))
        .max(1)
}

/// First message index a hard fold may keep: the instruction this request is for.
///
/// `safe_tail_start` protects the round in flight, which is not enough when the
/// round itself is what outgrew the window — one oversized tool result is
/// enough. This keeps the system prompt, the summary and the user instruction
/// (plus anything after it) and folds the rest, so the request still carries
/// what it is for instead of dying on its own transcript.
///
/// Image-bearing user turns are excluded: a tool that produced images adds one,
/// so it is tool output in disguise and belongs in the folded slice.
pub fn instruction_start(messages: &[crate::api_types::ChatMessage]) -> Option<usize> {
    messages
        .iter()
        .rposition(|message| {
            message.role == MessageRole::User
                && !message
                    .content
                    .blocks()
                    .iter()
                    .any(|block| matches!(block, ContentBlock::ImageUrl { .. }))
        })
        .filter(|index| *index > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingEstimator {
        calls: AtomicUsize,
    }

    impl TokenEstimator for CountingEstimator {
        fn count_tokens(&self, text: &str) -> usize {
            self.calls.fetch_add(1, Ordering::Relaxed);
            text.split_whitespace().count().max(1)
        }
    }

    fn msg(role: MessageRole, text: &str) -> crate::api_types::ChatMessage {
        crate::api_types::ChatMessage {
            role,
            content: ContentField::from(text.to_string()),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }
    }

    #[test]
    fn token_estimate_cache_matches_uncached_and_avoids_rescan() {
        let est = CountingEstimator {
            calls: AtomicUsize::new(0),
        };
        let tools = vec![crate::api_types::ToolDefinition {
            tool_type: "function".to_string(),
            function: crate::api_types::ToolFunctionDef {
                name: "read".to_string(),
                description: "Read files fast".to_string(),
                parameters: schemars::schema::RootSchema::default(),
            },
        }];
        let mut messages = vec![
            msg(MessageRole::System, "system prompt"),
            msg(MessageRole::User, "hello world"),
        ];
        let mut cache = TokenEstimateCache::default();

        let first = cache.estimate_request(&est, &messages, &tools, 128);
        let expected_first = estimate_request(&est, &messages, &tools, 128);
        assert_eq!(first, expected_first);

        let calls_before = est.calls.load(Ordering::Relaxed);
        messages.push(msg(MessageRole::Assistant, "reading now"));
        let second = cache.estimate_request(&est, &messages, &tools, 128);
        let calls_after = est.calls.load(Ordering::Relaxed);
        // Only the 1 newly appended message (role + content = 2 count_tokens calls) should run!
        assert_eq!(calls_after - calls_before, 2);
        assert_eq!(second, estimate_request(&est, &messages, &tools, 128));

        // Compaction shrinking messages invalidates and matches fresh estimate.
        messages.truncate(1);
        let after_shrink = cache.estimate_request(&est, &messages, &tools, 128);
        assert_eq!(after_shrink, estimate_request(&est, &messages, &tools, 128));
    }
}
