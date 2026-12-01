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

/// Prefix of engine-local synthetic user messages carrying images produced by a
/// tool call (see [`crate::context::push_tool_result_messages`]).
pub const TOOL_IMAGES_PREFIX: &str = "Images produced by tool `";

/// Whether `message` is an engine-local synthetic user wrapper carrying tool
/// image attachments (never persisted as its own session entry).
pub fn is_synthetic_tool_image_message(message: &crate::api_types::ChatMessage) -> bool {
    if message.role != MessageRole::User {
        return false;
    }
    let blocks = message.content.blocks();
    let has_prefix = matches!(
        blocks.first(),
        Some(ContentBlock::Text { text }) if text.starts_with(TOOL_IMAGES_PREFIX)
    );
    let has_image = blocks
        .iter()
        .any(|block| matches!(block, ContentBlock::ImageUrl { .. }));
    has_prefix && has_image
}

fn is_bare_elision_marker(text: &str) -> bool {
    text.starts_with("\n…[")
        && text.ends_with("]\n")
        && text.contains(" bytes elided — ")
        && text.len() <= 256
}

enum ElisionProbe {
    Fits,
    Exceeds {
        high_bytes: usize,
        guess_bytes: usize,
    },
}

/// Decide whether `text` exceeds `ceiling_tokens` and bracket the search range.
///
/// Running BPE across a 15 MB tool output takes seconds. When `text` is far
/// larger than `ceiling_tokens` can plausibly hold, sample a bounded head+tail
/// window first: if that sample alone already exceeds `ceiling_tokens`, we know
/// `text` cannot fit and `keep_bytes <= sample_bytes`, so the middle megabytes
/// are never tokenized at all. If the sample fits (e.g. a word-count estimator
/// on spaceless input), fall back to measuring the full text.
fn probe_text_elision(
    estimator: &dyn TokenEstimator,
    text: &str,
    ceiling_tokens: usize,
) -> ElisionProbe {
    let sample_bytes = ceiling_tokens.saturating_mul(16).clamp(16_384, 512_000);
    if text.len() > sample_bytes.saturating_mul(2) {
        let head_end = floor_char_boundary(text, sample_bytes.saturating_mul(2) / 3);
        let tail_start = ceil_char_boundary(
            text,
            text.len()
                .saturating_sub(sample_bytes.saturating_sub(sample_bytes.saturating_mul(2) / 3)),
        );
        if tail_start > head_end {
            let sample_tokens = estimator.count_tokens(&text[..head_end])
                + estimator.count_tokens(&text[tail_start..]);
            if sample_tokens > ceiling_tokens.saturating_add(8) {
                let guess = ((sample_bytes as u128).saturating_mul(ceiling_tokens as u128)
                    / (sample_tokens.max(1) as u128)) as usize;
                return ElisionProbe::Exceeds {
                    high_bytes: sample_bytes,
                    guess_bytes: guess.min(sample_bytes),
                };
            }
        }
    }
    let current = estimator.count_tokens(text);
    if current <= ceiling_tokens {
        ElisionProbe::Fits
    } else {
        let guess = ((text.len() as u128).saturating_mul(ceiling_tokens as u128)
            / (current.max(1) as u128)) as usize;
        ElisionProbe::Exceeds {
            high_bytes: text.len(),
            guess_bytes: guess.min(text.len()),
        }
    }
}

fn search_elision<F>(
    estimator: &dyn TokenEstimator,
    high_bytes: usize,
    guess_bytes: usize,
    ceiling_tokens: usize,
    mut candidate_for_keep: F,
) -> String
where
    F: FnMut(usize) -> String,
{
    let mut best = candidate_for_keep(0);
    if ceiling_tokens == 0 || high_bytes == 0 {
        return best;
    }
    let guess = guess_bytes.min(high_bytes);

    let mut low = 0usize;
    let mut high = high_bytes;

    if guess > 0 {
        let candidate = candidate_for_keep(guess);
        if estimator.count_tokens(&candidate) <= ceiling_tokens {
            best = candidate;
            low = guess + 1;
            let mut probe = guess.saturating_mul(2).min(high_bytes);
            while probe > low && probe < high_bytes {
                let candidate = candidate_for_keep(probe);
                if estimator.count_tokens(&candidate) <= ceiling_tokens {
                    best = candidate;
                    low = probe + 1;
                    probe = probe.saturating_mul(2).min(high_bytes);
                } else {
                    high = probe - 1;
                    break;
                }
            }
        } else {
            high = guess - 1;
        }
    }

    while low <= high {
        // Once we have a fitting non-trivial prefix, stop within ~3% of exact
        // byte optimality rather than spending extra full BPE passes on the
        // last few bytes.
        if low >= 256 && high.saturating_sub(low) <= low / 32 {
            break;
        }
        let keep = low + (high - low) / 2;
        let candidate = candidate_for_keep(keep);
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
    if is_bare_elision_marker(text) {
        return text.to_string();
    }
    match probe_text_elision(estimator, text, ceiling_tokens) {
        ElisionProbe::Fits => text.to_string(),
        ElisionProbe::Exceeds {
            high_bytes,
            guess_bytes,
        } => search_elision(estimator, high_bytes, guess_bytes, ceiling_tokens, |keep| {
            elide_middle(text, keep)
        }),
    }
}

fn elide_to_tokens_known(
    estimator: &dyn TokenEstimator,
    text: &str,
    known_tokens: usize,
    ceiling_tokens: usize,
) -> String {
    if known_tokens <= ceiling_tokens || is_bare_elision_marker(text) {
        return text.to_string();
    }
    let guess = ((text.len() as u128).saturating_mul(ceiling_tokens as u128)
        / (known_tokens.max(1) as u128)) as usize;
    search_elision(estimator, text.len(), guess, ceiling_tokens, |keep| {
        elide_middle(text, keep)
    })
}

#[derive(serde::Serialize)]
struct ElidedToolArguments {
    elided: bool,
    original_bytes: usize,
    preview: String,
}

/// Shorten a JSON tool-call argument string to fit `ceiling_tokens` while
/// keeping it valid JSON.
///
/// Providers and OpenAI-compatible gateways often parse historical
/// `tool_calls[].function.arguments` as JSON; slicing raw JSON text in place or
/// inserting unescaped newlines turns an overflow recovery into an HTTP 400
/// parse failure. Arguments that already fit are returned untouched.
pub fn elide_tool_arguments(
    estimator: &dyn TokenEstimator,
    arguments: &str,
    ceiling_tokens: usize,
) -> String {
    let (high_bytes, guess_bytes) = match probe_text_elision(estimator, arguments, ceiling_tokens) {
        ElisionProbe::Fits => return arguments.to_string(),
        ElisionProbe::Exceeds {
            high_bytes,
            guess_bytes,
        } => (high_bytes, guess_bytes),
    };
    elide_tool_arguments_with_bounds(
        estimator,
        arguments,
        high_bytes,
        guess_bytes,
        ceiling_tokens,
    )
}

fn elide_tool_arguments_known(
    estimator: &dyn TokenEstimator,
    arguments: &str,
    known_tokens: usize,
    ceiling_tokens: usize,
) -> String {
    if known_tokens <= ceiling_tokens {
        return arguments.to_string();
    }
    let guess = ((arguments.len() as u128).saturating_mul(ceiling_tokens as u128)
        / (known_tokens.max(1) as u128)) as usize;
    elide_tool_arguments_with_bounds(estimator, arguments, arguments.len(), guess, ceiling_tokens)
}

fn elide_tool_arguments_with_bounds(
    estimator: &dyn TokenEstimator,
    arguments: &str,
    high_bytes: usize,
    guess_bytes: usize,
    ceiling_tokens: usize,
) -> String {
    let result = search_elision(estimator, high_bytes, guess_bytes, ceiling_tokens, |keep| {
        serde_json::to_string(&ElidedToolArguments {
            elided: true,
            original_bytes: arguments.len(),
            preview: elide_middle(arguments, keep),
        })
        .unwrap_or_else(|_| r#"{"elided":true}"#.to_string())
    });
    if estimator.count_tokens(&result) <= ceiling_tokens {
        result
    } else {
        r#"{"elided":true}"#.to_string()
    }
}

/// Compute the uniform per-item cap `c` such that `sum(cost.min(c)) <= budget`.
///
/// Items already below the cap stay untouched while oversized items split the
/// remaining room evenly.
pub fn water_fill_cap(costs: &[usize], budget: usize) -> usize {
    if costs.is_empty() {
        return usize::MAX;
    }
    let mut sorted = costs.to_vec();
    sorted.sort_unstable();
    let mut remaining_budget = budget;
    let mut remaining_parts = sorted.len();
    for cost in sorted {
        let share = remaining_budget / remaining_parts;
        if cost <= share {
            remaining_budget -= cost;
            remaining_parts -= 1;
        } else {
            return share;
        }
    }
    usize::MAX
}

/// Token cost of the re-obtainable parts of `message` (tool results, tool-call
/// arguments, and reasoning).
pub fn reobtainable_tokens(
    estimator: &dyn TokenEstimator,
    message: &crate::api_types::ChatMessage,
) -> usize {
    if message.role == MessageRole::System || message.role == MessageRole::Developer {
        return 0;
    }
    let mut total = 0;
    if message.role == MessageRole::Tool {
        for block in message.content.blocks() {
            if let ContentBlock::Text { text } = block {
                total += estimator.count_tokens(text);
            }
        }
    }
    for call in message.tool_calls.iter().flatten() {
        total += estimator.count_tokens(&call.function.arguments);
    }
    if let Some(reasoning) = message.reasoning_content.as_deref() {
        total += estimator.count_tokens(reasoning);
    }
    total
}

/// Count the fixed (non-elidable) tokens and the number of re-obtainable parts
/// in `message` without tokenizing any re-obtainable payload.
fn fixed_tokens_and_part_count(
    estimator: &dyn TokenEstimator,
    message: &crate::api_types::ChatMessage,
) -> (usize, usize) {
    let mut fixed =
        estimator.count_tokens(&message.role.to_string()) + ri_sdk::context::MESSAGE_OVERHEAD;
    let mut parts = 0usize;
    if message.role == MessageRole::Tool {
        for block in message.content.blocks() {
            match block {
                ContentBlock::Text { .. } => parts += 1,
                ContentBlock::ImageUrl { .. } => fixed += ri_sdk::context::IMAGE_TOKENS,
            }
        }
    } else {
        fixed += total_text_tokens(estimator, &message.content);
    }
    for call in message.tool_calls.iter().flatten() {
        fixed += estimator.count_tokens(&call.function.name) + 10;
        parts += 1;
    }
    if message.reasoning_content.is_some() {
        parts += 1;
    }
    (fixed, parts)
}

/// Elide the re-obtainable parts of `message` so their combined cost fits
/// inside `reobtainable_budget`.
///
/// Parts that already fit under the water-filled share are left verbatim, and
/// tool-call arguments stay valid JSON. Returns whether the message changed.
pub fn elide_message_reobtainable(
    estimator: &dyn TokenEstimator,
    message: &mut crate::api_types::ChatMessage,
    reobtainable_budget: usize,
) -> bool {
    if message.role == MessageRole::System || message.role == MessageRole::Developer {
        return false;
    }
    let (_, part_count) = fixed_tokens_and_part_count(estimator, message);
    if part_count == 0 {
        return false;
    }
    // Single re-obtainable part (the common tool-result or single tool-call
    // case): skip scanning the full payload and let `elide_to_tokens` /
    // `elide_tool_arguments` use the bounded head+tail probe directly.
    if part_count == 1 {
        if message.role == MessageRole::Tool {
            let mut blocks = Vec::with_capacity(message.content.blocks().len());
            let mut changed = false;
            for block in message.content.blocks() {
                match block {
                    ContentBlock::Text { text } => {
                        let bounded = elide_to_tokens(estimator, text, reobtainable_budget);
                        changed |= bounded != *text;
                        blocks.push(ContentBlock::Text { text: bounded });
                    }
                    other => blocks.push(other.clone()),
                }
            }
            if changed {
                message.content = ContentField::from_blocks(blocks);
            }
            return changed;
        }
        if let Some(call) = message.tool_calls.iter_mut().flatten().next() {
            let bounded =
                elide_tool_arguments(estimator, &call.function.arguments, reobtainable_budget);
            if bounded != call.function.arguments {
                call.function.arguments = bounded;
                return true;
            }
            return false;
        }
        if let Some(reasoning) = message.reasoning_content.as_deref() {
            let bounded = elide_to_tokens(estimator, reasoning, reobtainable_budget);
            if bounded != reasoning {
                message.reasoning_content = Some(bounded);
                return true;
            }
        }
        return false;
    }

    let mut part_costs = Vec::with_capacity(part_count);
    if message.role == MessageRole::Tool {
        for block in message.content.blocks() {
            if let ContentBlock::Text { text } = block {
                part_costs.push(estimator.count_tokens(text));
            }
        }
    }
    for call in message.tool_calls.iter().flatten() {
        part_costs.push(estimator.count_tokens(&call.function.arguments));
    }
    if let Some(reasoning) = message.reasoning_content.as_deref() {
        part_costs.push(estimator.count_tokens(reasoning));
    }
    let total_reobtainable: usize = part_costs.iter().sum();
    if total_reobtainable <= reobtainable_budget {
        return false;
    }
    let cap = water_fill_cap(&part_costs, reobtainable_budget);
    let mut costs = part_costs.into_iter();
    let mut changed = false;
    if message.role == MessageRole::Tool {
        let mut blocks = Vec::with_capacity(message.content.blocks().len());
        let mut content_changed = false;
        for block in message.content.blocks() {
            match block {
                ContentBlock::Text { text } => {
                    let known = costs.next().unwrap_or(0);
                    let bounded = elide_to_tokens_known(estimator, text, known, cap);
                    content_changed |= bounded != *text;
                    blocks.push(ContentBlock::Text { text: bounded });
                }
                other => blocks.push(other.clone()),
            }
        }
        if content_changed {
            message.content = ContentField::from_blocks(blocks);
            changed = true;
        }
    }
    for call in message.tool_calls.iter_mut().flatten() {
        let known = costs.next().unwrap_or(0);
        let bounded = elide_tool_arguments_known(estimator, &call.function.arguments, known, cap);
        if bounded != call.function.arguments {
            call.function.arguments = bounded;
            changed = true;
        }
    }
    if let Some(reasoning) = message.reasoning_content.as_deref() {
        let known = costs.next().unwrap_or(0);
        let bounded = elide_to_tokens_known(estimator, reasoning, known, cap);
        if bounded != reasoning {
            message.reasoning_content = Some(bounded);
            changed = true;
        }
    }
    changed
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
/// The budget is shared across all re-obtainable parts of the message rather
/// than granted independently to each field, so a multi-call assistant message
/// or multi-block tool result stays inside `ceiling_tokens` as a whole.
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
    let (fixed, part_count) = fixed_tokens_and_part_count(estimator, message);
    if part_count == 0 {
        return false;
    }
    let budget = ceiling_tokens.saturating_sub(fixed);
    elide_message_reobtainable(estimator, message, budget)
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
        let elided_args = &call.tool_calls.as_ref().unwrap()[0].function.arguments;
        assert!(estimator.count_tokens(elided_args) <= 100);
        assert!(
            serde_json::from_str::<serde::de::IgnoredAny>(elided_args).is_ok(),
            "elided tool-call arguments must remain valid JSON: {elided_args}"
        );
    }

    #[test]
    fn eliding_tool_arguments_always_produces_valid_json() {
        let estimator = ri_sdk::context::WordCountEstimator;
        let tricky = format!(
            r#"{{"path":"src/\"quoted\"\\file.rs","content":"line 1\n{}\nline end"}}"#,
            "alpha \"beta\" \\gamma\\ ".repeat(5_000)
        );
        for ceiling in [500, 100, 30, 5, 0] {
            let elided = elide_tool_arguments(&estimator, &tricky, ceiling);
            assert!(
                serde_json::from_str::<serde::de::IgnoredAny>(&elided).is_ok(),
                "ceiling={ceiling} produced invalid JSON: {elided}"
            );
            assert!(
                estimator.count_tokens(&elided) <= ceiling || elided == r#"{"elided":true}"#,
                "ceiling={ceiling} exceeded budget: {elided}"
            );
        }
    }

    #[test]
    fn multi_call_message_elision_bounds_the_whole_message_and_keeps_small_calls() {
        let estimator = ri_sdk::context::WordCountEstimator;
        let mut call = msg(MessageRole::Assistant, "updating files");
        call.tool_calls = Some(vec![
            crate::api_types::ToolCall {
                id: "small".into(),
                call_type: "function".into(),
                function: crate::api_types::FunctionCall {
                    name: "read".into(),
                    arguments: r#"{"path":"Cargo.toml"}"#.into(),
                },
            },
            crate::api_types::ToolCall {
                id: "big-1".into(),
                call_type: "function".into(),
                function: crate::api_types::FunctionCall {
                    name: "write".into(),
                    arguments: format!(r#"{{"content":"{}"}}"#, "word ".repeat(2_000)),
                },
            },
            crate::api_types::ToolCall {
                id: "big-2".into(),
                call_type: "function".into(),
                function: crate::api_types::FunctionCall {
                    name: "write".into(),
                    arguments: format!(r#"{{"content":"{}"}}"#, "word ".repeat(2_000)),
                },
            },
        ]);

        assert!(elide_message(&estimator, &mut call, 400));
        assert!(
            estimate_message_tokens(&estimator, &call) <= 400,
            "the whole message must fit the ceiling, not each call independently"
        );
        let calls = call.tool_calls.as_ref().unwrap();
        assert_eq!(
            calls[0].function.arguments, r#"{"path":"Cargo.toml"}"#,
            "small sibling calls stay verbatim"
        );
        for big in &calls[1..] {
            assert!(
                serde_json::from_str::<serde::de::IgnoredAny>(&big.function.arguments).is_ok(),
                "elided call arguments must stay valid JSON: {}",
                big.function.arguments
            );
        }
    }

    #[test]
    fn elision_converges_quickly_and_is_idempotent_on_markers() {
        let est = CountingEstimator {
            calls: AtomicUsize::new(0),
        };
        // ~100k tokens trimmed slightly to 65k: a naive 0..len binary search
        // needs ~20 full scans, while ratio-guided search finishes in a few.
        let large = "token ".repeat(100_000);
        let elided = elide_to_tokens(&est, &large, 65_000);
        assert!(est.count_tokens(&elided) <= 65_000);
        let calls = est.calls.load(Ordering::Relaxed);
        assert!(
            calls <= 12,
            "expected ratio-guided elision to converge quickly, took {calls} calls"
        );

        let bare = elision_marker(500_000);
        assert_eq!(
            elide_to_tokens(&ri_sdk::context::WordCountEstimator, &bare, 5),
            bare,
            "re-eliding a bare marker must keep the original byte count"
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
