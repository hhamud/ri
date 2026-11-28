//! Context compaction: folding finished work into summaries under budget
//! pressure.
//! Checklist-driven context compaction.
//!
//! Every time a checklist item in the agent's `execution_plan` becomes
//! `complete`, the slice of conversation that produced it is folded into a
//! durable summary: the finished work is described once, the raw tool trail is
//! released, and the next request continues from `[system, summary, live tail]`.
//!
//! This replaces the old `DropOld` strategy, which evicted the oldest messages
//! regardless of what they contained and could still send a request the model
//! rejected. A request the provider refuses anyway is not fatal: the refusal
//! names the window the provider enforces, which
//! [`budget::recover_from_overflow`] learns, folds under and retries.
//!
//! A fold is taken at four points, cheapest first:
//!
//! 1. a checklist step became `complete` — that slice is finished work;
//! 2. between rounds, once a request reaches
//!    [`ri_sdk::context::ContextConfig::auto_compact_at`] (see
//!    [`budget::auto_compact_cached`]) — the trail of finished rounds becomes a
//!    summary while the request still has headroom, so a turn without a
//!    checklist does not grow to the ceiling before anything happens;
//! 3. at the ceiling, when a request would not fit at all ([`budget::enforce_budget`]);
//! 4. when a provider refuses a request as too long ([`budget::recover_from_overflow`]).
//!
//! Only 3 and 4 can refuse anything, and 3 refuses only against a window the
//! model actually published.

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
/// the whole record; when a slice is larger than the model window the fold is
/// split into successive passes (see [`chunk`]) instead of having facts cut
/// out of it.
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

/// Deterministic summary used when the model cannot produce one.
///
/// Keeps the facts a continuing agent needs: the checklist, the commands and
/// tool calls it ran, which of them failed, and its own last note.
pub fn digest(plan: Option<&ExecutionPlan>, folded: &[ChatMessage]) -> String {
    let mut out = String::from("_Compacted without a model summary; deterministic digest._\n\n");
    if let Some(plan) = plan {
        out.push_str(&format!("Goal: {}\n", plan.goal.trim()));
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
    let calls: Vec<String> = folded
        .iter()
        .flat_map(|m| m.tool_calls.iter().flatten())
        .map(|call| format!("{}({})", call.function.name, call.function.arguments.trim()))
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
        .filter_map(|m| m.tool_call_id.as_deref().map(|id| (id, m)))
        .filter(|(_, m)| {
            let text = message_text(m).to_ascii_lowercase();
            text.starts_with("error") || text.contains("failed")
        })
        .map(|(_, m)| message_text(m))
        .collect();
    if !failures.is_empty() {
        out.push_str("\nFailures reported:\n");
        for failure in &failures {
            out.push_str(&format!("- {}\n", failure.trim()));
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
        out.push_str(&note);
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
/// `budget_tokens == 0` means the window is unknown: hand over the whole slice
/// and let the provider decide.
pub fn chunk<'a>(
    messages: &'a [ChatMessage],
    budget_tokens: usize,
    estimator: &dyn ri_sdk::context::TokenEstimator,
) -> &'a [ChatMessage] {
    if budget_tokens == 0 {
        return messages;
    }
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

const SYSTEM_INSTRUCTION: &str = "You compact the transcript of one finished agent checklist step into a \
summary the same agent will keep working from. Preserve: instructions and constraints that are still in \
force, decisions and their reasons, files and paths touched with what changed, commands run with their \
outcomes, errors and how they were resolved, and anything left open. Drop narration, abandoned dead ends \
and repeated output. Write Markdown with the sections Goal, Decisions, Changes, Verification, Open \
items. Length is your call: write as much as the step's substance needs and no more, and never so little \
that a fact the next step depends on is gone. Nothing was truncated for you, so the transcript is the \
whole record. When the transcript is a continuation of an earlier summary, merge the two instead of \
restating the older work twice. Never invent facts. Output only the summary.";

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
        let rendered = transcript(&messages);
        assert!(rendered.contains("USER: run the tests"));
        assert!(
            rendered.contains(&long),
            "nothing is cut: the model decides what matters"
        );
    }

    #[test]
    fn chunk_keeps_a_slice_whole_when_the_window_is_unknown() {
        let messages: Vec<ChatMessage> = (0..8)
            .map(|index| assistant(MessageRole::User, &format!("message {index}")))
            .collect();
        let parts = chunk(&messages, 0, &ri_sdk::context::WordCountEstimator);
        assert_eq!(parts.len(), messages.len(), "no budget, no splitting");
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
        let digest = digest(Some(&published), &[call, failure]);
        assert!(digest.contains("[x] recon"));
        assert!(digest.contains("[ ] build"));
        assert!(digest.contains("bash({\"command\":\"cargo test\"})"));
        assert!(digest.contains("error: 2 tests failed"));
        assert!(digest.contains("running tests"));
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
        let digest = digest(None, &folded);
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
    fn summary_message_is_labelled_and_keeps_the_text() {
        let message = summary_message("Changed a.rs; tests green.");
        let text = message.content.as_plain_text().unwrap();
        assert!(text.contains("Compacted work summary"));
        assert!(text.contains("Changed a.rs; tests green."));
        assert_eq!(message.role, MessageRole::System);
    }
}
