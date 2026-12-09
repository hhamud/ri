use super::*;

pub(super) fn apply_context_compacted(
    mut state: SessionState,
    folded_messages: usize,
    kept_messages: usize,
    tokens_before: u32,
    tokens_after: u32,
    reason: &str,
) -> SessionState {
    let timestamp = now_ms();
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
