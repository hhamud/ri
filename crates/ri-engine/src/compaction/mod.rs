#![allow(clippy::module_inception)]

pub mod budget;

pub use budget::*;

use crate::api_types::{ChatCompletionRequest, ChatMessage};
use anyhow::{Context, Result};
use ri_sdk::execution::{ExecutionPlan, StepStatus};
use serde::Deserialize;
pub const CHECKLIST_TOOL: &str = "execution_plan";
#[derive(Debug, Default)]
pub struct CompactionState {
    pub summary: Option<String>,
    pub last_plan: Option<ExecutionPlan>,
    pub compactions: usize,
}
impl CompactionState {
    pub fn summary_slot(&self) -> usize {
        if self.summary.is_some() {
            2
        } else {
            1
        }
    }
}
pub fn plan_from_arguments(arguments: &str) -> Option<ExecutionPlan> {
    serde_json::from_str::<ExecutionPlan>(arguments)
        .ok()
        .filter(|plan| plan.validate().is_ok())
}

pub fn latest_plan(messages: &[ChatMessage]) -> Option<ExecutionPlan> {
    messages.iter().rev().find_map(|message| {
        message.tool_calls.as_ref()?.iter().rev().find_map(|call| {
            (call.function.name == CHECKLIST_TOOL)
                .then(|| plan_from_arguments(&call.function.arguments))
                .flatten()
        })
    })
}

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

pub fn bounded_transcript(
    messages: &[ChatMessage],
    budget_tokens: usize,
    estimator: &dyn ri_sdk::context::TokenEstimator,
) -> String {
    let budget_tokens = budget_tokens.max(1);
    let rendered = transcript(messages);
    if estimator.count_tokens(&rendered) <= budget_tokens {
        return rendered;
    }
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
    crate::text::elide_to_tokens(estimator, &rendered, budget_tokens)
}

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

const SUMMARY_MESSAGE_TEMPLATE: &str = include_str!("../../../../prompts/compaction-summary.md");

pub fn summary_message(summary: &str) -> ChatMessage {
    let content = SUMMARY_MESSAGE_TEMPLATE.replace("{summary}", summary);
    ChatMessage {
        role: ri_sdk::message::MessageRole::System,
        content: ri_sdk::content::ContentField::text(content.trim_end().to_string()),
        tool_calls: None,
        tool_call_id: None,
        reasoning_content: None,
    }
}

pub use crate::summarizer::SliceSummarizer;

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

pub(super) const SYSTEM_INSTRUCTION: &str =
    include_str!("../../../../prompts/compaction-summarizer.md");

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
