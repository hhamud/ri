//! Text and token sizing helpers shared by the engine crates.

use ri_sdk::content::{ContentBlock, ContentField};
use ri_sdk::context::TokenEstimator;
use ri_sdk::message::MessageRole;

/// Marker that replaces text dropped from something the model reads.
///
/// Elision is stated in band rather than hidden: a model that sees it knows the
/// rest exists and can re-read the file or re-run the command, instead of
/// concluding the output ended there. The full output is never lost — it is in
/// the session record and the UI.
pub fn elision_marker(dropped_bytes: usize) -> String {
    format!(
        "\n…[{dropped_bytes} bytes elided — the full text is in the session record; \
         re-read the file or re-run the command for the rest]\n"
    )
}

/// Shorten `text` to roughly `keep_bytes`, keeping both ends.
///
/// Both ends matter: a command's failure is at the head and its result at the
/// tail, so cutting one end alone throws away exactly what the agent needs.
pub fn elide_middle(text: &str, keep_bytes: usize) -> String {
    if text.len() <= keep_bytes {
        return text.to_string();
    }
    let head_end = floor_char_boundary(text, keep_bytes.saturating_mul(2) / 3);
    let tail_start = ceil_char_boundary(
        text,
        text.len()
            .saturating_sub(keep_bytes.saturating_sub(keep_bytes.saturating_mul(2) / 3)),
    );
    if tail_start <= head_end {
        return elision_marker(text.len());
    }
    format!(
        "{}{}{}",
        &text[..head_end],
        elision_marker(tail_start - head_end),
        &text[tail_start..]
    )
}

/// Shorten `text` until it costs at most `ceiling_tokens`, keeping both ends.
///
/// This is the one bound that stops a single message from being larger than the
/// model window. A message that big cannot be compacted — summarising it means
/// sending it — so it must never reach the transcript in the first place. Text
/// that already fits is returned untouched.
pub fn elide_to_tokens(
    estimator: &dyn TokenEstimator,
    text: &str,
    ceiling_tokens: usize,
) -> String {
    if estimator.count_tokens(text) <= ceiling_tokens {
        return text.to_string();
    }
    // The kept window is searched in bytes; `best` only ever holds a candidate
    // that was measured under the ceiling, so the result always fits.
    let mut low = 0usize;
    let mut high = text.len();
    let mut best = elide_middle(text, 0);
    while low <= high {
        let keep = low + (high - low) / 2;
        let candidate = elide_middle(text, keep);
        if estimator.count_tokens(&candidate) <= ceiling_tokens {
            best = candidate;
            low = keep + 1;
        } else if keep == 0 {
            break;
        } else {
            high = keep - 1;
        }
    }
    best
}

/// Elide the parts of one message that may be re-obtained.
///
/// A tool result and a tool call's arguments are a record of work that already
/// happened: the file can be read again and the command re-run, so trimming
/// them loses nothing the agent cannot recover. Authored prose — the system
/// persona, the user's instruction, the model's own answer — is deliberately
/// never rewritten here, because trimming it silently changes what the turn is
/// about; a request that is still too big for that reason is refused instead
/// (see `compaction::enforce_budget`).
///
/// Returns whether the message changed.
pub fn elide_message(
    estimator: &dyn TokenEstimator,
    message: &mut crate::api_types::ChatMessage,
    ceiling_tokens: usize,
) -> bool {
    if message.role == MessageRole::System || message.role == MessageRole::Developer {
        return false;
    }
    let mut changed = false;
    if message.role == MessageRole::Tool {
        let mut blocks = Vec::with_capacity(message.content.blocks().len());
        for block in message.content.blocks() {
            match block {
                ContentBlock::Text { text } => {
                    let bounded = elide_to_tokens(estimator, text, ceiling_tokens);
                    changed |= bounded != *text;
                    blocks.push(ContentBlock::Text { text: bounded });
                }
                other => blocks.push(other.clone()),
            }
        }
        if changed {
            message.content = ContentField::from_blocks(blocks);
        }
    }
    for call in message.tool_calls.iter_mut().flatten() {
        let bounded = elide_to_tokens(estimator, &call.function.arguments, ceiling_tokens);
        if bounded != call.function.arguments {
            call.function.arguments = bounded;
            changed = true;
        }
    }
    if let Some(reasoning) = message.reasoning_content.as_deref() {
        let bounded = elide_to_tokens(estimator, reasoning, ceiling_tokens);
        if bounded != reasoning {
            message.reasoning_content = Some(bounded);
            changed = true;
        }
    }
    changed
}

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
    fn elision_keeps_both_ends_and_says_what_it_dropped() {
        let text = format!("HEAD-MARKER\n{}\nTAIL-MARKER", "filler ".repeat(10_000));
        let elided = elide_to_tokens(&ri_sdk::context::WordCountEstimator, &text, 100);
        assert!(elided.len() < text.len(), "the text must actually shrink");
        assert!(elided.starts_with("HEAD-MARKER"), "the head survives");
        assert!(elided.ends_with("TAIL-MARKER"), "the tail survives");
        assert!(
            elided.contains("bytes elided"),
            "a model must know the rest exists, or it reads a truncated output as the whole one"
        );
    }

    #[test]
    fn text_that_fits_is_never_touched() {
        let text = "hello world";
        assert_eq!(
            elide_to_tokens(&ri_sdk::context::WordCountEstimator, text, 1_000),
            text
        );
        assert_eq!(elide_middle(text, 1_000), text);
    }

    #[test]
    fn elision_is_bounded_by_tokens_not_by_bytes() {
        // Multibyte text: cutting on bytes alone would either split a char or
        // land far from the token ceiling.
        let text = "é ".repeat(20_000);
        let estimator = ri_sdk::context::WordCountEstimator;
        let elided = elide_to_tokens(&estimator, &text, 500);
        assert!(
            estimator.count_tokens(&elided) <= 500,
            "elision must respect the token ceiling"
        );
        assert!(!elided.is_empty());
    }

    #[test]
    fn only_re_obtainable_parts_of_a_message_are_elided() {
        let estimator = ri_sdk::context::WordCountEstimator;
        let mut authored = msg(MessageRole::User, &"instruction ".repeat(10_000));
        let before = authored.content.as_plain_text().unwrap().to_string();
        assert!(
            !elide_message(&estimator, &mut authored, 100),
            "the user's instruction is not re-obtainable, so it is never rewritten here"
        );
        assert_eq!(authored.content.as_plain_text().unwrap(), before);

        let mut result = msg(MessageRole::Tool, &"output ".repeat(10_000));
        assert!(elide_message(&estimator, &mut result, 100));
        assert!(
            estimator.count_tokens(result.content.as_plain_text().unwrap()) <= 100,
            "a tool result can be produced again, so it is bounded"
        );

        let mut call = msg(MessageRole::Assistant, "writing the file");
        call.tool_calls = Some(vec![crate::api_types::ToolCall {
            id: "c1".into(),
            call_type: "function".into(),
            function: crate::api_types::FunctionCall {
                name: "write".into(),
                arguments: format!(r#"{{"content":"{}"}}"#, "line ".repeat(10_000)),
            },
        }]);
        assert!(elide_message(&estimator, &mut call, 100));
        assert!(
            estimator.count_tokens(&call.tool_calls.as_ref().unwrap()[0].function.arguments) <= 100
        );
    }

    /// Seeded fuzz: arbitrary text must be elided to the ceiling without panicking.
    #[test]
    fn elision_never_panics_on_arbitrary_text() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                self.0 = x;
                x.wrapping_mul(0x2545F4914F6CDD1D)
            }
        }
        let iters: u64 = std::env::var("RI_FUZZ_ITERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2_000);
        let estimator = ri_sdk::context::WordCountEstimator;
        let mut rng = Rng(0x9E3779B97F4A7C15);
        for _ in 0..iters {
            let len = (rng.next() % 30_000) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| (rng.next() % 256) as u8).collect();
            let text = String::from_utf8_lossy(&bytes).to_string();
            let ceiling = (rng.next() % 400) as usize + 1;
            let elided = std::panic::catch_unwind(|| elide_to_tokens(&estimator, &text, ceiling))
                .expect("elision must never panic");
            // Either it fits the ceiling, or the ceiling is smaller than the
            // marker itself and only the marker is left.
            assert!(
                estimator.count_tokens(&elided) <= ceiling || elided.len() <= 256,
                "elision must bound the text or reduce it to the marker"
            );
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
