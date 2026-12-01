//! Context compaction: folding finished work into summaries under budget
//! pressure.
//!
//! Checklist-driven context compaction.
//!
//! When the agent's `execution_plan` reaches a checkpoint *and* the request is
//! filling the window, the trail that produced the finished steps is folded into
//! a durable summary: the finished work is described once, the raw tool trail is
//! released, and the next request continues from
//! `[system, summary, live round]`. A finished step alone does not fold — see
//! [`ri_sdk::context::ContextConfig::step_fold_point`] — because folding a
//! transcript that is nowhere near its window spends a request and buys nothing.
//!
//! This replaces the old `DropOld` strategy, which evicted the oldest messages
//! regardless of what they contained and could still send a request the model
//! rejected. A request the provider refuses anyway is not fatal: the refusal
//! names the window the provider enforces, which
//! [`budget::recover_from_overflow`] learns, folds under and retries.

#![allow(clippy::module_inception)]

pub mod budget;

pub use budget::*;

use crate::api_types::{ChatCompletionRequest, ChatMessage};
use anyhow::{Context, Result};
use ri_sdk::execution::{ExecutionPlan, StepStatus};
use serde::Deserialize;
/// Tool whose step transitions drive compaction.
pub const CHECKLIST_TOOL: &str = "execution_plan";
/// Running compaction state for one prompt execution.
#[derive(Debug, Default)]
pub struct CompactionState {
    /// Summary that replaces every folded step so far.
    pub summary: Option<String>,
    /// Checklist most recently seen, used to spot the step that just finished.
    pub last_plan: Option<ExecutionPlan>,
    /// How many times this turn folded itself.
    pub compactions: usize,
}
impl CompactionState {
    /// Index of the first message that is not the summary slot.
    ///
    /// `messages[0]` is always the persona system prompt; a folded request
    /// keeps the summary at `messages[1]`.
    pub fn summary_slot(&self) -> usize {
        if self.summary.is_some() {
            2
        } else {
            1
        }
    }
}
/// Parse a checklist published through the `execution_plan` tool.
pub fn plan_from_arguments(arguments: &str) -> Option<ExecutionPlan> {
    serde_json::from_str::<ExecutionPlan>(arguments)
        .ok()
        .filter(|plan| plan.validate().is_ok())
}

/// The most recent checklist published in `messages`, if any.
///
/// Seeds the "which step just finished?" comparison across turns: the plan
/// itself lives in the transcript, so no extra session state is needed.
pub fn latest_plan(messages: &[ChatMessage]) -> Option<ExecutionPlan> {
    messages.iter().rev().find_map(|message| {
        message.tool_calls.as_ref()?.iter().rev().find_map(|call| {
            (call.function.name == CHECKLIST_TOOL)
                .then(|| plan_from_arguments(&call.function.arguments))
                .flatten()
        })
    })
}

/// Titles that are complete in `next` but were not complete in `previous`.
///
/// Matched by title so a plan that inserts or reorders steps does not report
/// every later step as newly finished.
pub fn newly_completed(previous: Option<&ExecutionPlan>, next: &ExecutionPlan) -> Vec<String> {
    next.steps
        .iter()
        .filter(|step| step.status == StepStatus::Complete)
        .filter(|step| {
            previous.is_none_or(|plan| {
                !plan
                    .steps
                    .iter()
                    .any(|old| old.title == step.title && old.status == StepStatus::Complete)
            })
        })
        .map(|step| step.title.clone())
        .collect()
}

/// Render the slice being folded as a role-labelled transcript.
///
/// Nothing is truncated here. The summarizer decides what matters, so it sees
/// the whole record; a slice larger than one request can carry is folded in
/// successive passes (see [`chunk`]) and elided per message only where a single
/// message alone is bigger than a pass ([`bounded_transcript`]).
pub fn transcript(folded: &[ChatMessage]) -> String {
    let mut out = String::new();
    for message in folded {
        let text = message_text(message);
        match message.role {
            ri_sdk::message::MessageRole::User => {
                out.push_str("USER: ");
                out.push_str(&text);
                out.push('\n');
            }
            ri_sdk::message::MessageRole::Assistant => {
                out.push_str("ASSISTANT: ");
                out.push_str(&text);
                out.push('\n');
                for call in message.tool_calls.iter().flatten() {
                    out.push_str(&format!(
                        "  -> {}({})\n",
                        call.function.name,
                        call.function.arguments.trim()
                    ));
                }
            }
            ri_sdk::message::MessageRole::Tool => {
                out.push_str("TOOL RESULT: ");
                out.push_str(&text);
                out.push('\n');
            }
            ri_sdk::message::MessageRole::System | ri_sdk::message::MessageRole::Developer => {
                out.push_str("SYSTEM NOTE: ");
                out.push_str(&text);
                out.push('\n');
            }
        }
    }
    out
}

/// Render a pass for the summariser, bounded by `budget_tokens`.
///
/// [`transcript`] deliberately keeps everything, because the summariser decides
/// what matters. A *single* message can still be larger than a whole pass — a
/// runaway command result is exactly what this incident was — and a pass that
/// cannot fit is a request the provider refuses, which recovers nothing at all.
/// Such a message is elided to its share of the pass (head and tail kept, the
/// cut stated in band) and everything else is still sent verbatim.
pub fn bounded_transcript(
    messages: &[ChatMessage],
    budget_tokens: usize,
    estimator: &dyn ri_sdk::context::TokenEstimator,
) -> String {
    // A budget of zero is a subtraction that underflowed, never "no ceiling":
    // it elides everything but the marker instead of handing over everything.
    let budget_tokens = budget_tokens.max(1);
    let rendered = transcript(messages);
    if estimator.count_tokens(&rendered) <= budget_tokens {
        return rendered;
    }
    // Give every message an equal share first, so one runaway result cannot
    // crowd the others out of the pass.
    let share = (budget_tokens / messages.len().max(1)).max(1);
    let bounded: Vec<ChatMessage> = messages
        .iter()
        .map(|message| {
            let mut message = message.clone();
            crate::text::elide_message(estimator, &mut message, share);
            message
        })
        .collect();
    let rendered = transcript(&bounded);
    if estimator.count_tokens(&rendered) <= budget_tokens {
        return rendered;
    }
    // Still over: many mid-sized messages. Fall back to the rendered record
    // itself, keeping its head (how the slice started) and its tail (its most
    // recent state).
    crate::text::elide_to_tokens(estimator, &rendered, budget_tokens)
}

/// Longest one digest entry may be before it is elided.
///
/// The digest is a fallback for a failed summary, so it must be *smaller* than
/// what it replaces. Quoting each fact in full made it as large as the slice it
/// folded — a fold that recovered nothing — and it also swallowed the oversized
/// tool result that caused the overflow in the first place.
const DIGEST_ENTRY_CHARS: usize = 240;

fn digest_entry(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= DIGEST_ENTRY_CHARS {
        return text.to_string();
    }
    let cut = text
        .char_indices()
        .nth(DIGEST_ENTRY_CHARS)
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    format!("{}…", &text[..cut])
}

/// Deterministic summary used when the model cannot produce one.
///
/// Keeps the facts a continuing agent needs — the checklist, the previous
/// summary, the commands and tool calls it ran, which of them failed, and its
/// own last note — and keeps them *short*: every entry is an excerpt, so the
/// digest is always smaller than the slice it replaces.
///
/// `previous` is carried forward so a failed summary merges with the one it
/// continues instead of silently discarding every earlier step.
pub fn digest(
    plan: Option<&ExecutionPlan>,
    previous: Option<&str>,
    folded: &[ChatMessage],
) -> String {
    let mut out = String::from("_Compacted without a model summary; deterministic digest._\n\n");
    if let Some(plan) = plan {
        out.push_str(&format!("Goal: {}\n", digest_entry(&plan.goal)));
        out.push_str("Checklist:\n");
        for step in &plan.steps {
            let mark = if step.status == StepStatus::Complete {
                "x"
            } else {
                " "
            };
            out.push_str(&format!("- [{mark}] {}\n", step.title.trim()));
        }
    }
    if let Some(previous) = previous.filter(|text| !text.trim().is_empty()) {
        out.push_str("\nSummary so far (older steps, still in force):\n");
        out.push_str(previous.trim());
        out.push('\n');
    }
    let calls: Vec<String> = folded
        .iter()
        .flat_map(|m| m.tool_calls.iter().flatten())
        .map(|call| {
            format!(
                "{}({})",
                call.function.name,
                digest_entry(&call.function.arguments)
            )
        })
        .collect();
    if !calls.is_empty() {
        out.push_str("\nTool calls, in order:\n");
        for call in &calls {
            out.push_str(&format!("- {call}\n"));
        }
    }
    let failures: Vec<String> = folded
        .iter()
        .filter(|m| m.role == ri_sdk::message::MessageRole::Tool)
        .filter(|m| m.tool_call_id.is_some())
        .filter(|m| {
            let text = message_text(m).to_ascii_lowercase();
            text.starts_with("error") || text.contains("failed")
        })
        .map(|m| digest_entry(&message_text(m)))
        .collect();
    if !failures.is_empty() {
        out.push_str("\nFailures reported:\n");
        for failure in &failures {
            out.push_str(&format!("- {failure}\n"));
        }
    }
    if let Some(note) = folded
        .iter()
        .rev()
        .find(|m| m.role == ri_sdk::message::MessageRole::Assistant)
        .map(message_text)
        .filter(|text| !text.trim().is_empty())
    {
        out.push_str("\nLast assistant note:\n");
        out.push_str(&digest_entry(&note));
        out.push('\n');
    }
    out
}

/// One pass's worth of messages: everything that fits `budget_tokens`.
///
/// The window is the only ceiling on a fold. When a slice is larger than one
/// request can carry, the caller folds it in successive passes rather than
/// cutting content out of it, so this always returns at least one message and
/// the fold always makes progress.
///
/// A single message bigger than the budget is returned alone: it is the only
/// thing left, and dropping it would lose the very output being folded. The
/// caller bounds *that* pass by eliding inside the message
/// ([`bounded_transcript`]); `budget_tokens == 0` never means "no ceiling" —
/// see [`ri_sdk::context::MIN_FOLD_PASS_TOKENS`].
pub fn chunk<'a>(
    messages: &'a [ChatMessage],
    budget_tokens: usize,
    estimator: &dyn ri_sdk::context::TokenEstimator,
) -> &'a [ChatMessage] {
    let mut used = 0usize;
    for (index, message) in messages.iter().enumerate() {
        let cost = estimator.count_tokens(&transcript(std::slice::from_ref(message)));
        if index > 0 && used + cost > budget_tokens {
            return &messages[..index];
        }
        used += cost;
    }
    messages
}

/// System message that carries a compaction summary into the next request.
pub fn summary_message(summary: &str) -> ChatMessage {
    ChatMessage {
        role: ri_sdk::message::MessageRole::System,
        content: ri_sdk::content::ContentField::text(format!(
            "## Compacted work summary\n\nEarlier checklist steps were compacted into this summary. \
             Treat it as established context: keep its decisions, paths, commands and open items, \
             and do not repeat finished work.\n\n{summary}"
        )),
        tool_calls: None,
        tool_call_id: None,
        reasoning_content: None,
    }
}

/// Turns a folded transcript into the summary that replaces it.
///
/// A trait so the engine can be tested without a provider, and so a future
/// summarizer (cheaper model, on-device) can be slotted in without touching
/// the tool loop.
pub use crate::summarizer::SliceSummarizer;

/// Summarizer that asks the active chat model.
pub struct ModelSummarizer {
    pub client: reqwest::Client,
    pub api_base: String,
    pub api_key: Option<String>,
    pub model: String,
}

#[async_trait::async_trait]
impl SliceSummarizer for ModelSummarizer {
    async fn summarize(&self, previous: Option<&str>, transcript: &str) -> Result<String> {
        summarize_with_model(
            &self.client,
            &self.api_base,
            self.api_key.as_deref(),
            &self.model,
            previous,
            transcript,
        )
        .await
    }
}

/// Ask the model to summarize a folded slice.
///
/// `previous` is the summary the slice continues from, so summaries stay
/// cumulative instead of losing older steps.
async fn summarize_with_model(
    client: &reqwest::Client,
    api_base: &str,
    api_key: Option<&str>,
    model: &str,
    previous: Option<&str>,
    transcript: &str,
) -> Result<String> {
    if api_key
        .and_then(crate::chatgpt_impl::chatgpt::chatgpt_session)
        .is_some()
    {
        anyhow::bail!("ChatGPT-session providers cannot be used for compaction summaries");
    }
    let mut user = String::new();
    if let Some(previous) = previous.filter(|p| !p.trim().is_empty()) {
        user.push_str("Summary so far (older steps, still in force):\n");
        user.push_str(previous);
        user.push_str("\n\n");
    }
    user.push_str("Conversation slice produced by the step that just finished:\n");
    user.push_str(transcript);

    let body = ChatCompletionRequest {
        model: model.to_string(),
        messages: vec![
            ChatMessage {
                role: ri_sdk::message::MessageRole::System,
                content: ri_sdk::content::ContentField::text(SYSTEM_INSTRUCTION),
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
            ChatMessage {
                role: ri_sdk::message::MessageRole::User,
                content: ri_sdk::content::ContentField::text(user),
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
        ],
        tools: None,
        tool_choice: None,
        parallel_tool_calls: None,
        max_tokens: None,
        temperature: Some(0.2),
        reasoning_effort: None,
        stream: Some(false),
    };

    let mut request = client
        .post(format!(
            "{}/chat/completions",
            api_base.trim_end_matches('/')
        ))
        .header("Content-Type", "application/json")
        .json(&body);
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        request = request.header("Authorization", format!("Bearer {key}"));
    }
    // Compaction must never stall a turn: a slow or wedged provider falls back
    // to the deterministic digest.
    let response = request
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await
        .context("compaction request failed")?;
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        anyhow::bail!(
            "compaction request rejected ({status}): {}",
            error_excerpt(&text, 400)
        );
    }
    let parsed: ChatCompletionResponse = response
        .json()
        .await
        .context("invalid compaction response")?;
    let summary = parsed
        .choices
        .first()
        .map(|choice| choice.message.content.trim().to_string())
        .filter(|content| !content.is_empty())
        .context("compaction returned an empty summary")?;
    Ok(summary)
}

pub(super) const SYSTEM_INSTRUCTION: &str = "You compact one finished agent checklist step into the index the same agent \
will keep working from, not a retelling of it. Keep: instructions and constraints still in force, decisions and \
their reasons, files and paths touched with what changed, commands run with their outcomes, errors and how they \
were resolved, and anything left open. Drop narration, abandoned dead ends and repeated output. Write Markdown \
with the sections Goal, Decisions, Changes, Verification, Open items. It rides in every later request, so keep it \
short: every fact the next step depends on must survive, and nothing else needs to. Oversized tool outputs may \
carry an in-band elision marker noting that the full text remains in the session record; treat those markers as \
elided excerpts rather than complete output. When it continues an earlier summary, merge the two instead of \
restating the older work. Never invent facts. Output only the summary.";

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<Choice>,
}

#[derive(Debug, Deserialize)]
struct Choice {
    message: ResponseMessage,
}

#[derive(Debug, Deserialize)]
struct ResponseMessage {
    #[serde(default)]
    content: String,
}

fn message_text(message: &ChatMessage) -> String {
    message
        .content
        .as_plain_text()
        .map(|text| text.to_string())
        .unwrap_or_else(|| {
            message
                .content
                .blocks()
                .iter()
                .map(|block| match block {
                    ri_sdk::content::ContentBlock::Text { text } => text.clone(),
                    ri_sdk::content::ContentBlock::ImageUrl { .. } => "[image]".to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
}

/// Shorten a provider error body so a rejection stays readable in a log line.
///
/// Diagnostics only: this never touches what a fold reads or writes.
fn error_excerpt(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ri_sdk::content::ContentField;
    use ri_sdk::context::TokenEstimator;
    use ri_sdk::execution::ExecutionStatus;
    use ri_sdk::execution::ExecutionStep;
    use ri_sdk::message::MessageRole;

    fn plan(steps: &[(&str, StepStatus)]) -> ExecutionPlan {
        ExecutionPlan {
            goal: "Ship compaction".into(),
            status: ExecutionStatus::Working,
            summary: "working".into(),
            steps: steps
                .iter()
                .map(|(title, status)| ExecutionStep {
                    title: (*title).into(),
                    status: *status,
                })
                .collect(),
        }
    }

    fn assistant(role: MessageRole, text: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: ContentField::text(text),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }
    }

    #[test]
    fn completed_steps_are_the_compaction_trigger() {
        let before = plan(&[
            ("recon", StepStatus::Complete),
            ("build", StepStatus::InProgress),
        ]);
        let after = plan(&[
            ("recon", StepStatus::Complete),
            ("build", StepStatus::Complete),
        ]);
        assert_eq!(
            newly_completed(Some(&before), &after),
            vec!["build".to_string()]
        );
        assert!(newly_completed(Some(&after), &after).is_empty());
    }

    #[test]
    fn a_first_plan_does_not_retroactively_complete_old_steps() {
        let after = plan(&[
            ("recon", StepStatus::Complete),
            ("build", StepStatus::Pending),
        ]);
        assert_eq!(newly_completed(None, &after), vec!["recon".to_string()]);
    }

    #[test]
    fn reordered_plans_do_not_refire_completed_steps() {
        let before = plan(&[
            ("recon", StepStatus::Complete),
            ("build", StepStatus::Complete),
        ]);
        let after = plan(&[
            ("build", StepStatus::Complete),
            ("recon", StepStatus::Complete),
        ]);
        assert!(newly_completed(Some(&before), &after).is_empty());
    }

    #[test]
    fn latest_plan_reads_back_from_the_transcript() {
        let published = plan(&[("recon", StepStatus::Complete)]);
        let mut call = assistant(MessageRole::Assistant, "starting");
        call.tool_calls = Some(vec![crate::api_types::ToolCall {
            id: "c1".into(),
            call_type: "function".into(),
            function: crate::api_types::FunctionCall {
                name: CHECKLIST_TOOL.into(),
                arguments: serde_json::to_string(&published).unwrap(),
            },
        }]);
        let messages = vec![assistant(MessageRole::User, "go"), call];
        assert_eq!(latest_plan(&messages).unwrap().goal, "Ship compaction");
    }

    #[test]
    fn transcript_carries_the_whole_record_to_the_summarizer() {
        let long = "x".repeat(5_000);
        let messages = vec![
            assistant(MessageRole::User, "run the tests"),
            assistant(MessageRole::Tool, &long),
        ];
        let rendered = bounded_transcript(&messages, 100_000, &ri_sdk::context::WordCountEstimator);
        assert!(rendered.contains("USER: run the tests"));
        assert!(
            rendered.contains(&long),
            "nothing is cut while the slice fits the pass"
        );
    }

    #[test]
    fn a_pass_is_bounded_even_when_one_message_is_bigger_than_the_whole_pass() {
        let giant = format!("error: build failed\n{}", "loud output ".repeat(20_000));
        let messages = vec![
            assistant(MessageRole::User, "run the build"),
            assistant(MessageRole::Tool, &giant),
        ];
        let estimator = ri_sdk::context::WordCountEstimator;
        let rendered = bounded_transcript(&messages, 1_000, &estimator);
        assert!(
            estimator.count_tokens(&rendered) <= 1_000,
            "the pass must fit the budget, not reproduce the runaway result"
        );
        assert!(
            rendered.starts_with("USER: run the build"),
            "the rest of the slice is still sent"
        );
        assert!(
            rendered.contains("error: build failed"),
            "the head survives"
        );
        assert!(
            rendered.contains("bytes elided"),
            "the cut is stated in band: {rendered}"
        );
    }

    #[test]
    fn chunk_never_returns_an_empty_slice_even_at_a_zero_budget() {
        let messages: Vec<ChatMessage> = (0..8)
            .map(|index| assistant(MessageRole::User, &format!("message {index}")))
            .collect();
        let parts = chunk(&messages, 0, &ri_sdk::context::WordCountEstimator);
        assert_eq!(
            parts.len(),
            1,
            "a zero budget means no room, never \"send everything\""
        );
    }

    #[test]
    fn chunk_splits_at_message_boundaries_and_never_drops_one() {
        let messages: Vec<ChatMessage> = (0..8)
            .map(|index| {
                assistant(
                    MessageRole::User,
                    &format!("message {index} {}", "x ".repeat(40)),
                )
            })
            .collect();
        let estimator = ri_sdk::context::WordCountEstimator;

        let mut remaining = messages.as_slice();
        let mut seen = Vec::new();
        while !remaining.is_empty() {
            let part = chunk(remaining, 60, &estimator);
            assert!(!part.is_empty(), "every pass must make progress");
            for message in part {
                seen.push(message_text(message));
            }
            remaining = &remaining[part.len()..];
        }
        assert_eq!(seen.len(), messages.len(), "no message is lost to a split");
        assert!(
            chunk(&messages, 60, &estimator).len() < messages.len(),
            "a small window must actually split the slice"
        );
    }

    #[test]
    fn digest_lists_checklist_calls_and_failures() {
        let published = plan(&[
            ("recon", StepStatus::Complete),
            ("build", StepStatus::InProgress),
        ]);
        let mut call = assistant(MessageRole::Assistant, "running tests");
        call.tool_calls = Some(vec![crate::api_types::ToolCall {
            id: "c1".into(),
            call_type: "function".into(),
            function: crate::api_types::FunctionCall {
                name: "bash".into(),
                arguments: r#"{"command":"cargo test"}"#.into(),
            },
        }]);
        let mut failure = assistant(MessageRole::Tool, "error: 2 tests failed");
        failure.tool_call_id = Some("c1".into());
        let digest = digest(Some(&published), None, &[call, failure]);
        assert!(digest.contains("[x] recon"));
        assert!(digest.contains("[ ] build"));
        assert!(digest.contains("bash({\"command\":\"cargo test\"})"));
        assert!(digest.contains("error: 2 tests failed"));
        assert!(digest.contains("running tests"));
    }

    #[test]
    fn digest_carries_the_previous_summary_forward() {
        let previous = "Summary so far: TASK-ALPHA was refactored";
        let folded = vec![assistant(MessageRole::User, "next step")];
        let digest = digest(None, Some(previous), &folded);
        assert!(
            digest.contains(previous),
            "a fallback must merge with the summary it continues, not discard it"
        );
    }

    #[test]
    fn digest_keeps_every_call_and_every_failure() {
        let mut call = assistant(MessageRole::Assistant, "long step");
        call.tool_calls = Some(
            (0..60)
                .map(|index| crate::api_types::ToolCall {
                    id: format!("c{index}"),
                    call_type: "function".into(),
                    function: crate::api_types::FunctionCall {
                        name: "bash".into(),
                        arguments: format!(r#"{{"command":"step-{index}"}}"#),
                    },
                })
                .collect(),
        );
        let mut folded = vec![call];
        for index in 0..15 {
            let mut failure = assistant(MessageRole::Tool, &format!("error: step-{index} failed"));
            failure.tool_call_id = Some(format!("c{index}"));
            folded.push(failure);
        }
        let digest = digest(None, None, &folded);
        assert!(
            digest.contains("step-59"),
            "no call is dropped by a count cap"
        );
        assert!(
            digest.contains("error: step-14 failed"),
            "every failure is listed"
        );
    }

    #[test]
    fn digest_is_smaller_than_the_slice_it_folds() {
        let giant = assistant(
            MessageRole::Tool,
            &format!("error: build failed\n{}", "loud output ".repeat(20_000)),
        );
        let mut giant = giant;
        giant.tool_call_id = Some("c1".into());
        let mut call = assistant(MessageRole::Assistant, "running the build");
        call.tool_calls = Some(vec![crate::api_types::ToolCall {
            id: "c1".into(),
            call_type: "function".into(),
            function: crate::api_types::FunctionCall {
                name: "bash".into(),
                arguments: format!(r#"{{"command":"{}"}}"#, "make ".repeat(20_000)),
            },
        }]);
        let folded = vec![call, giant];
        let before = crate::text::message_tokens(&ri_sdk::context::WordCountEstimator, &folded);
        let digest = digest(None, None, &folded);
        let after = ri_sdk::context::WordCountEstimator.count_tokens(&digest);
        assert!(
            after * 20 < before,
            "the fallback must recover tokens ({after} of {before}), otherwise folding is a no-op"
        );
        assert!(
            digest.contains("error: build failed"),
            "the failure survives"
        );
    }

    #[test]
    fn summary_message_is_labelled_and_keeps_the_text() {
        let message = summary_message("Changed a.rs; tests green.");
        let text = message.content.as_plain_text().unwrap();
        assert!(text.contains("Compacted work summary"));
        assert!(text.contains("Changed a.rs; tests green."));
        assert_eq!(message.role, MessageRole::System);
    }
}
