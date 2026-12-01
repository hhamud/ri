use super::*;

/// The engine folded finished work into a summary by itself.
///
/// The row is live-only: the server's history replay carries no compaction
/// entry, so this one takes no `entry_index` and a replayed `history_batch`
/// cannot grow a second copy of it. It says what the fold released so the
/// transcript below it does not read as a turn that lost messages.
pub(super) fn apply_context_compacted(
    mut state: SessionState,
    folded_messages: usize,
    kept_messages: usize,
    tokens_before: u32,
    tokens_after: u32,
    reason: &str,
) -> SessionState {
    let timestamp = now_ms();
    // Two folds in the same millisecond still name two rows: the length is the
    // part that differs.
    let id = format!("compaction-{timestamp}-{}", state.messages.len());
    let content = compaction_line(
        folded_messages,
        kept_messages,
        tokens_before,
        tokens_after,
        reason,
    );
    state.messages.push(Message {
        id,
        role: MessageRole::System,
        entry_type: Some(ri_sdk::message::EntryKind::Compaction),
        content,
        timestamp,
        ..empty_message(String::new(), MessageRole::System, String::new(), 0)
    });
    state
}

/// The divider's one line: `Auto-compacted 24 messages · 148.2k → 6.1k tokens ·
/// context-window pressure`.
///
/// The folded count is always there — that is the fact. The token pair is what
/// makes it worth reading, so it appears whenever the fold measured one; the
/// kept clause appears only when something stayed verbatim; the reason comes
/// last and is dropped when the engine did not give one.
pub(super) fn compaction_line(
    folded_messages: usize,
    kept_messages: usize,
    tokens_before: u32,
    tokens_after: u32,
    reason: &str,
) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(96);
    let _ = write!(
        out,
        "Auto-compacted {folded_messages} message{}",
        if folded_messages == 1 { "" } else { "s" }
    );
    if kept_messages > 0 {
        let _ = write!(out, " · kept {kept_messages} verbatim");
    }
    if tokens_before > 0 {
        let _ = write!(
            out,
            " · {} → {} tokens",
            compact_tokens(tokens_before),
            compact_tokens(tokens_after)
        );
    }
    let reason = reason.trim();
    if !reason.is_empty() {
        let _ = write!(out, " · {reason}");
    }
    out
}

/// A token count as a reader counts it: `820`, `148.2k`, `1.48M`.
///
/// A fold's amounts are approximate, so the fraction stops where the number
/// stops being useful, and a trailing `.0` is never drawn: `2M`, not `2.0M`.
pub(super) fn compact_tokens(tokens: u32) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    let (value, decimals, suffix) = if tokens < 1_000_000 {
        (tokens as f64 / 1_000.0, 1usize, "k")
    } else {
        (tokens as f64 / 1_000_000.0, 2usize, "M")
    };
    let text = trim_trailing_zeros(format!("{value:.decimals$}"));
    if text == "1000" {
        // Rounding up to the boundary reads better as the next suffix.
        return "1M".to_string();
    }
    format!("{text}{suffix}")
}

fn trim_trailing_zeros(mut text: String) -> String {
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    text
}
