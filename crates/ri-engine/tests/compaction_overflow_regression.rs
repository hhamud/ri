use anyhow::Result;
use ri_engine::api_types::ChatMessage;
use ri_engine::compaction::{
    bounded_transcript, digest, elide_oversized_messages, enforce_budget, recover_from_overflow,
    shrink_summary, summarize_slice, CompactionCx, CompactionState, SliceSummarizer,
};
use ri_engine::prompt_run::{fold_completed_step, step_fold, StepFold};
use ri_engine::text::{elide_to_tokens, estimate_request, message_tokens, TokenEstimateCache};
use ri_engine::EngineEvent;
use ri_sdk::content::ContentField;
use ri_sdk::context::{ContextConfig, FoldBudget, TokenEstimator, WordCountEstimator};
use ri_sdk::message::MessageRole;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn compaction_cx<'a>(
    messages: &'a mut Vec<ChatMessage>,
    state: &'a mut CompactionState,
    config: &'a mut ContextConfig,
    cache: &'a mut TokenEstimateCache,
    summarizer: &'a dyn SliceSummarizer,
    event_tx: &'a tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    reserved_output: usize,
) -> CompactionCx<'a> {
    CompactionCx {
        messages,
        state,
        tools: &[],
        config,
        reserved_output,
        summarizer,
        event_tx,
        estimator: &WordCountEstimator,
        cache,
    }
}

struct RefusedSummarizer;

#[async_trait::async_trait]
impl SliceSummarizer for RefusedSummarizer {
    async fn summarize(&self, _previous: Option<&str>, _transcript: &str) -> Result<String> {
        anyhow::bail!("compaction request rejected (400 Bad Request): maximum context length")
    }
}

struct FixedSummarizer {
    reply: &'static str,
    calls: Arc<AtomicUsize>,
}

impl FixedSummarizer {
    fn new(reply: &'static str) -> Self {
        Self {
            reply,
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

#[async_trait::async_trait]
impl SliceSummarizer for FixedSummarizer {
    async fn summarize(&self, _previous: Option<&str>, _transcript: &str) -> Result<String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.reply.to_string())
    }
}

fn msg(role: MessageRole, text: &str) -> ChatMessage {
    ChatMessage {
        role,
        content: ContentField::text(text),
        tool_calls: None,
        tool_call_id: None,
        reasoning_content: None,
    }
}

fn call(id: &str, name: &str, arguments: &str) -> ChatMessage {
    let mut message = msg(MessageRole::Assistant, "running the tool");
    message.tool_calls = Some(vec![ri_engine::api_types::ToolCall {
        id: id.to_string(),
        call_type: "function".into(),
        function: ri_engine::api_types::FunctionCall {
            name: name.to_string(),
            arguments: arguments.to_string(),
        },
    }]);
    message
}

fn tool_result(id: &str, text: &str) -> ChatMessage {
    let mut message = msg(MessageRole::Tool, text);
    message.tool_call_id = Some(id.to_string());
    message
}

fn runaway_output() -> String {
    format!("error: 2 tests failed\n{}", "loud output ".repeat(20_000))
}

fn text_of(message: &ChatMessage) -> String {
    message
        .content
        .as_plain_text()
        .unwrap_or_default()
        .to_string()
}

#[test]
fn a_fold_pass_fits_even_when_one_message_is_bigger_than_the_whole_pass() {
    let estimator = WordCountEstimator;
    let giant = tool_result("c1", &runaway_output());
    let history = [
        msg(MessageRole::User, "go"),
        giant,
        msg(MessageRole::User, "and now"),
    ];

    let pass = &history[1..2];
    let rendered = bounded_transcript(pass, 1_000, &estimator);
    assert!(
        estimator.count_tokens(&rendered) <= 1_000,
        "the pass sent to the summariser must fit the window it is sent to"
    );
    assert!(
        rendered.contains("error: 2 tests failed"),
        "what the command reported is at the head and survives"
    );
    assert!(
        rendered.contains("bytes elided"),
        "the model is told the output was cut: {rendered}"
    );
}

#[test]
fn a_runaway_tool_result_is_bounded_when_it_enters_the_transcript() {
    let estimator = WordCountEstimator;
    let ceiling = 500;
    let output = runaway_output();
    let mut messages = vec![msg(MessageRole::System, "persona")];
    ri_engine::context::push_tool_result_messages(
        &mut messages,
        &[ri_engine::execution::PendingToolCall {
            call_id: "c1".into(),
            tool_name: "bash".into(),
            args: ri_sdk::extension::ToolArguments::new("{}"),
        }],
        &[ri_engine::execution::ToolExecOutcome {
            output: output.clone(),
            success: false,
            image_attachments: Vec::new(),
        }],
        false,
        &estimator,
        ceiling,
    );

    let result = &messages[1];
    assert_eq!(result.role, MessageRole::Tool);
    let text = text_of(result);
    assert!(
        estimator.count_tokens(&text) <= ceiling,
        "a tool result larger than a share of the window cannot be folded, so it is bounded \
         where it enters the transcript"
    );
    assert!(text.contains("error: 2 tests failed"), "the head survives");
    assert!(text.contains("bytes elided"), "the cut is stated in band");
    assert_eq!(
        output.len(),
        runaway_output().len(),
        "the full output is untouched; it is the UI and the session record that keep it"
    );
}

#[tokio::test]
async fn an_oversized_live_round_recovers_instead_of_dead_ending() {
    let estimator = WordCountEstimator;
    let mut messages = vec![msg(MessageRole::System, "persona")];
    for index in 0..8 {
        messages.push(msg(MessageRole::User, &format!("step {index}")));
        messages.push(call(&format!("h{index}"), "bash", r#"{"command":"true"}"#));
        messages.push(tool_result(&format!("h{index}"), &"done work ".repeat(400)));
    }
    messages.push(call("live", "bash", r#"{"command":"cargo test 2>&1"}"#));
    messages.push(tool_result("live", &runaway_output()));
    messages.push(msg(MessageRole::User, "fix the failing tests"));

    let window = 12_000;
    let mut config = ContextConfig::with_context_window(window);
    let reserved_output = 1_024;
    let before = estimate_request(&estimator, &messages, &[], reserved_output);
    assert!(before > window, "the request starts over the window");

    let mut state = CompactionState::default();
    let mut cache = TokenEstimateCache::default();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cx = compaction_cx(
        &mut messages,
        &mut state,
        &mut config,
        &mut cache,
        &RefusedSummarizer,
        &tx,
        reserved_output,
    );
    enforce_budget(&mut cx)
        .await
        .expect("the turn must recover, not die asking for a new session");

    let after = estimate_request(&estimator, &messages, &[], reserved_output);
    assert!(
        after <= window,
        "the request must fit after recovery: {before} -> {after} tokens for a {window}-token window"
    );
    assert_eq!(
        messages.last().unwrap().content.as_plain_text(),
        Some("fix the failing tests"),
        "the instruction this request is for is kept"
    );
    let results: Vec<String> = messages
        .iter()
        .filter(|message| message.role == MessageRole::Tool)
        .map(text_of)
        .collect();
    let live = results
        .iter()
        .find(|text| text.contains("error: 2 tests failed"))
        .or_else(|| {
            state
                .summary
                .as_ref()
                .and_then(|summary| summary.contains("2 tests failed").then_some(summary))
        })
        .expect("neither the result nor its summary may lose what the command reported");
    assert!(!live.is_empty());
    if let Some(summary) = state.summary.as_deref() {
        assert!(
            estimator.count_tokens(summary) <= config.summary_ceiling(),
            "the summary is held under its own ceiling, so it cannot poison later folds"
        );
    }
}

#[tokio::test]
async fn a_fold_after_a_runaway_result_stays_inside_the_window() {
    let estimator = WordCountEstimator;
    let mut messages = vec![msg(MessageRole::System, "persona")];
    for index in 0..8 {
        messages.push(msg(MessageRole::User, &format!("step {index}")));
        messages.push(tool_result(&format!("h{index}"), &"done work ".repeat(400)));
    }
    messages.push(call("live", "bash", r#"{"command":"cargo test 2>&1"}"#));
    messages.push(tool_result("live", &runaway_output()));
    messages.push(msg(MessageRole::User, "fix the failing tests"));

    let window = 3_000;
    let mut config = ContextConfig::with_context_window(window);
    let reserved_output = 256;
    let mut state = CompactionState::default();
    let mut cache = TokenEstimateCache::default();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cx = compaction_cx(
        &mut messages,
        &mut state,
        &mut config,
        &mut cache,
        &RefusedSummarizer,
        &tx,
        reserved_output,
    );
    enforce_budget(&mut cx)
        .await
        .expect("the turn must recover");
    assert!(state.compactions >= 1, "finished work was folded");
    let summary = state.summary.as_deref().expect("a summary was produced");
    assert!(
        estimator.count_tokens(summary) <= config.summary_ceiling(),
        "a summary bigger than the window makes every later fold unfittable"
    );
    assert!(
        estimate_request(&estimator, &messages, &[], reserved_output) <= window,
        "the folded request fits the window"
    );
}

#[tokio::test]
async fn a_summary_bigger_than_the_window_never_makes_a_fold_unfittable() {
    struct Recording(tokio::sync::Mutex<Vec<usize>>);
    #[async_trait::async_trait]
    impl SliceSummarizer for Recording {
        async fn summarize(&self, _previous: Option<&str>, transcript: &str) -> Result<String> {
            self.0
                .lock()
                .await
                .push(WordCountEstimator.count_tokens(transcript));
            Ok("merged".into())
        }
    }
    let estimator = WordCountEstimator;
    let summarizer = Recording(tokio::sync::Mutex::new(Vec::new()));
    let previous = "carried ".repeat(20_000);
    let slice = vec![
        tool_result("c1", &"result ".repeat(500)),
        tool_result("c2", &"result ".repeat(500)),
    ];
    let budget = 4_000;

    let summary = summarize_slice(
        &slice,
        Some(&previous),
        &summarizer,
        &estimator,
        FoldBudget {
            pass_tokens: budget,
            summary_tokens: budget,
        },
    )
    .await
    .expect("a fold must stay possible whatever the carried summary has become");
    assert_eq!(summary, "merged");

    let sent = summarizer.0.lock().await.clone();
    assert!(!sent.is_empty());
    assert!(
        sent.iter().all(|tokens| *tokens <= budget),
        "every pass fits the window it is sent to: {sent:?} for a {budget}-token pass"
    );
}

#[tokio::test]
async fn a_bloated_summary_is_shrunk_in_place() {
    let estimator = WordCountEstimator;
    let bloated = format!("TASK-ALPHA\n{}\nLATEST DECISION", "summary ".repeat(20_000));
    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        ri_engine::compaction::summary_message(&bloated),
        msg(MessageRole::User, "the real question"),
    ];
    let mut state = CompactionState {
        summary: Some(bloated.clone()),
        last_plan: None,
        compactions: 0,
    };

    assert!(
        shrink_summary(&mut messages, &mut state, &estimator, 500),
        "a summary over its ceiling is shrunk"
    );
    let summary = state.summary.as_deref().unwrap();
    assert!(
        estimator.count_tokens(summary) <= 500,
        "the summary is bounded by its ceiling"
    );
    assert!(summary.contains("TASK-ALPHA"), "the head survives");
    assert!(summary.contains("LATEST DECISION"), "the tail survives");
    assert!(
        text_of(&messages[1]).contains(summary),
        "the slot the request actually carries is the shrunk summary"
    );
    assert!(
        !shrink_summary(&mut messages, &mut state, &estimator, 500),
        "a summary already under its ceiling is left alone"
    );
}

#[test]
fn elision_leaves_authored_prose_alone() {
    let estimator = WordCountEstimator;
    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, &"instruction ".repeat(20_000)),
        tool_result("c1", &runaway_output()),
    ];
    let instruction = text_of(&messages[1]);

    assert!(elide_oversized_messages(&mut messages, &estimator, 500));
    assert_eq!(
        text_of(&messages[1]),
        instruction,
        "the task statement is not re-obtainable, so it is never rewritten here"
    );
    assert!(text_of(&messages[2]).contains("bytes elided"));
}

#[test]
fn the_fallback_digest_is_small_and_cumulative() {
    let estimator = WordCountEstimator;
    let folded = vec![
        call("c1", "bash", r#"{"command":"cargo test"}"#),
        tool_result("c1", &runaway_output()),
    ];
    let before = estimate_request(&estimator, &folded, &[], 0);
    let previous = "Summary so far: steps one and two shipped, src/a.rs changed.";
    let digest = digest(None, Some(previous), &folded);
    let after = estimator.count_tokens(&digest);
    assert!(
        after * 20 < before,
        "the fallback must recover tokens ({after} of {before}); a digest as big as the slice \
         makes folding a no-op"
    );
    assert!(digest.contains(previous), "the earlier summary is carried");
    assert!(
        digest.contains("error: 2 tests failed"),
        "the failure survives"
    );
}

#[tokio::test]
async fn a_giant_message_is_recovered_from_and_the_window_is_learned() {
    let estimator = WordCountEstimator;
    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, "go"),
        tool_result("live", &runaway_output()),
        msg(MessageRole::User, "the real question"),
    ];
    let mut state = CompactionState::default();
    let mut config = ContextConfig::default();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cache = ri_engine::text::TokenEstimateCache::default();

    let measured = estimate_request(&estimator, &messages, &[], 0);
    let mut cx = compaction_cx(
        &mut messages,
        &mut state,
        &mut config,
        &mut cache,
        &RefusedSummarizer,
        &tx,
        1_024,
    );
    let recollection = recover_from_overflow(
        &mut cx,
        ri_sdk::api::ContextLengthRejection {
            window: Some(4_000),
            requested: Some(measured),
        },
    )
    .await
    .expect("the refusal names the window, so the turn can be saved");

    assert_eq!(
        recollection,
        Some(4_000),
        "the window the provider stated is returned for the catalog"
    );
    assert_eq!(config.context_window, 4_000);
    assert_eq!(
        messages.last().unwrap().content.as_plain_text(),
        Some("the real question"),
        "the instruction is kept"
    );
    assert!(
        estimate_request(&estimator, &messages, &[], 1_024) <= config.context_window,
        "the recovered request fits the learned window"
    );
}

#[tokio::test]
async fn a_request_that_still_does_not_fit_names_the_heaviest_messages() {
    let estimator = WordCountEstimator;
    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, &"instruction ".repeat(20_000)),
    ];
    let mut state = CompactionState::default();
    let mut config = ContextConfig::with_context_window(2_000);
    let mut cache = TokenEstimateCache::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cx = compaction_cx(
        &mut messages,
        &mut state,
        &mut config,
        &mut cache,
        &RefusedSummarizer,
        &tx,
        256,
    );
    let error = enforce_budget(&mut cx)
        .await
        .expect_err("a request that cannot be shortened is refused, not sent");
    let message = error.to_string();
    assert!(message.contains("larger-context model"), "{message}");
    assert!(
        message.contains("heaviest messages"),
        "the report must say what is too big: {message}"
    );
    assert!(
        !message.contains("start a new session"),
        "a new session replays the same giant entry, so it is not the advice: {message}"
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(ri_engine::EngineEvent::ContextOverflow {
            context_window: 2_000,
            heaviest,
            ..
        }) if heaviest.contains("#1 user")
    ));
    assert_eq!(
        messages.len(),
        2,
        "authored prose is never dropped to make a request fit"
    );
    assert!(elide_to_tokens(&estimator, &runaway_output(), 500).len() < 10_000);
}

fn pressured_transcript() -> Vec<ChatMessage> {
    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, "TASK-ALPHA: refactor the thing"),
    ];
    for index in 0..2 {
        messages.push(call(
            &format!("h{index}"),
            "bash",
            r#"{"command":"cargo test"}"#,
        ));
        messages.push(tool_result(
            &format!("h{index}"),
            &"loud output ".repeat(2_000),
        ));
    }
    messages.push(call("live", "execution_plan", r#"{"goal":"ship it"}"#));
    messages.push(tool_result("live", "step one complete"));
    messages
}

#[tokio::test]
async fn a_completed_step_on_a_short_transcript_folds_nothing() {
    let estimator = WordCountEstimator;
    let summarizer = FixedSummarizer::new("SUMMARY-MARKER");
    let mut config = ContextConfig::with_context_window(128_000);
    let reserved_output = 512;
    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, "TASK-ALPHA: refactor the thing"),
        msg(MessageRole::Assistant, "working on it"),
        call("live", "execution_plan", r#"{"goal":"ship it"}"#),
        tool_result("live", r#"{"goal":"ship it"}"#),
    ];
    let mut state = CompactionState::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cache = TokenEstimateCache::default();
    let estimate = cache.estimate_request(&estimator, &messages, &[], reserved_output);
    assert!(
        estimate <= config.step_fold_point(),
        "sanity: this transcript is nowhere near a 128K window ({estimate} tokens)"
    );
    assert_eq!(
        step_fold(&messages, &state, estimate, &config, &estimator),
        StepFold::UnderFoldPoint
    );

    let mut cx = compaction_cx(
        &mut messages,
        &mut state,
        &mut config,
        &mut cache,
        &summarizer,
        &tx,
        reserved_output,
    );
    let folded = fold_completed_step(&mut cx, &["step one".to_string()], estimate).await;

    assert!(!folded, "a step far under the fold point folds nothing");
    assert_eq!(
        summarizer.calls(),
        0,
        "no summarisation request is spent on a transcript that never needed one"
    );
    assert!(
        rx.try_recv().is_err(),
        "no ContextCompacted event: nothing was compacted"
    );
    assert_eq!(messages.len(), 5, "every raw message survives");
    assert!(
        text_of(&messages[1]).contains("TASK-ALPHA"),
        "the raw trail is still the record of the work"
    );
    assert!(state.summary.is_none());
    assert_eq!(state.compactions, 0);
}

#[tokio::test]
async fn a_completed_step_past_the_fold_point_folds_only_the_trail() {
    let estimator = WordCountEstimator;
    let summarizer = FixedSummarizer::new("SUMMARY: two rounds folded");
    let mut config = ContextConfig::with_context_window(12_000);
    let reserved_output = 512;
    let mut messages = pressured_transcript();
    let mut state = CompactionState::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cache = TokenEstimateCache::default();
    let estimate = cache.estimate_request(&estimator, &messages, &[], reserved_output);
    assert!(
        estimate > config.step_fold_point(),
        "sanity: {estimate} tokens is past the {}-token fold point",
        config.step_fold_point()
    );
    assert!(
        estimate <= config.fold_ceiling(),
        "sanity: still under the window, so this fold is the step boundary's doing"
    );

    let mut cx = compaction_cx(
        &mut messages,
        &mut state,
        &mut config,
        &mut cache,
        &summarizer,
        &tx,
        reserved_output,
    );
    let folded = fold_completed_step(&mut cx, &["step one".to_string()], estimate).await;

    assert!(folded, "a transcript past the fold point folds");
    assert_eq!(summarizer.calls(), 1, "one fold, one request");
    assert_eq!(
        messages[1].role,
        MessageRole::System,
        "the summary sits in the slot a fold puts it in"
    );
    assert!(
        text_of(&messages[1]).contains("Compacted work summary")
            && text_of(&messages[1]).contains("SUMMARY: two rounds folded"),
        "the summary the model wrote is what the request now carries: {}",
        text_of(&messages[1])
    );

    let live_call = messages
        .iter()
        .rposition(|message| message.role == MessageRole::Assistant && message.tool_calls.is_some())
        .expect("the live assistant call survives the fold");
    let call = &messages[live_call].tool_calls.as_ref().unwrap()[0];
    assert_eq!(call.id, "live", "the call in flight is not the one folded");
    assert_eq!(call.function.name, "execution_plan");
    assert_eq!(
        messages[live_call + 1].tool_call_id.as_deref(),
        Some("live"),
        "the result stays attached to the call it answers"
    );
    assert_eq!(text_of(&messages[live_call + 1]), "step one complete");

    assert!(
        !messages
            .iter()
            .any(|message| text_of(message).contains("TASK-ALPHA")),
        "the folded trail is released"
    );

    let (folded_messages, kept_messages, reason) = rx
        .try_recv()
        .map(|event| match event {
            ri_engine::EngineEvent::ContextCompacted {
                folded_messages,
                kept_messages,
                reason,
                ..
            } => (folded_messages, kept_messages, reason),
            other => panic!("unexpected event: {other:?}"),
        })
        .expect("a fold reports itself");
    assert_eq!(reason, "completed: step one");
    assert_eq!(
        folded_messages, 5,
        "the trail behind the live round is what was folded"
    );
    assert_eq!(
        kept_messages, 2,
        "the live round is kept verbatim: the call and its result"
    );
}

#[tokio::test]
async fn a_fold_reports_a_smaller_request_than_it_started_with() {
    let estimator = WordCountEstimator;
    let summarizer = FixedSummarizer::new("SUMMARY: two rounds folded");
    let mut config = ContextConfig::with_context_window(12_000);
    let reserved_output = 512;
    let mut messages = pressured_transcript();
    let before = message_tokens(&estimator, &messages);
    let mut state = CompactionState::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cache = TokenEstimateCache::default();
    let estimate = cache.estimate_request(&estimator, &messages, &[], reserved_output);

    let mut cx = compaction_cx(
        &mut messages,
        &mut state,
        &mut config,
        &mut cache,
        &summarizer,
        &tx,
        reserved_output,
    );
    fold_completed_step(&mut cx, &["step one".to_string()], estimate).await;

    let (tokens_before, tokens_after) = rx
        .try_recv()
        .map(|event| match event {
            ri_engine::EngineEvent::ContextCompacted {
                tokens_before,
                tokens_after,
                ..
            } => (tokens_before, tokens_after),
            other => panic!("unexpected event: {other:?}"),
        })
        .expect("a fold reports itself");
    assert_eq!(
        tokens_before as usize, before,
        "the event quotes the request it measured"
    );
    assert!(
        tokens_after < tokens_before,
        "a fold that does not shrink the request is not worth a summary: \
         {tokens_before} -> {tokens_after}"
    );
    assert_eq!(
        tokens_after as usize,
        message_tokens(&estimator, &messages),
        "the after half is measured on the request as it now stands"
    );
}

#[tokio::test]
async fn many_parallel_tool_results_mid_loop_tighten_to_fit_instead_of_dead_ending() {
    let estimator = WordCountEstimator;
    let window = 8_000;
    let mut config = ContextConfig::with_context_window(window);
    let reserved_output = 1_024;
    let mut assistant_calls = Vec::new();
    let mut tool_messages = Vec::new();
    for index in 0..8 {
        let id = format!("p{index}");
        assistant_calls.push(ri_engine::api_types::ToolCall {
            id: id.clone(),
            call_type: "function".into(),
            function: ri_engine::api_types::FunctionCall {
                name: "write".into(),
                arguments: format!(
                    r#"{{"path":"file_{index}.rs","content":"{}"}}"#,
                    "code ".repeat(80)
                ),
            },
        });
        tool_messages.push(tool_result(
            &id,
            &format!("result-{index}-head\n{}", "output ".repeat(900)),
        ));
    }
    let mut live_call = msg(MessageRole::Assistant, "running parallel checks");
    live_call.tool_calls = Some(assistant_calls);

    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, "check all modules"),
        live_call,
    ];
    messages.extend(tool_messages);

    assert!(
        estimate_request(&estimator, &messages, &[], reserved_output) > window,
        "sanity: parallel results exceed the window"
    );

    let mut state = CompactionState::default();
    let mut cache = TokenEstimateCache::default();
    let summarizer = FixedSummarizer::new("SUMMARY: checking all modules");
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cx = compaction_cx(
        &mut messages,
        &mut state,
        &mut config,
        &mut cache,
        &summarizer,
        &tx,
        reserved_output,
    );
    enforce_budget(&mut cx)
        .await
        .expect("Step 5 must tighten parallel tool results instead of dead-ending");

    let after = estimate_request(&estimator, &messages, &[], reserved_output);
    assert!(
        after <= window,
        "tightened request must fit the window: {after} > {window}"
    );
    for message in &messages {
        for tc in message.tool_calls.iter().flatten() {
            assert!(
                serde_json::from_str::<serde::de::IgnoredAny>(&tc.function.arguments).is_ok(),
                "elided arguments must remain valid JSON: {}",
                tc.function.arguments
            );
        }
    }
}

#[tokio::test]
async fn compact_excludes_synthetic_tool_image_wrappers_from_kept_messages() {
    let estimator = WordCountEstimator;
    let summarizer = FixedSummarizer::new("SUMMARY: prior work");
    let mut config = ContextConfig::with_context_window(12_000);
    let reserved_output = 512;
    let mut messages = pressured_transcript();
    messages.push(ChatMessage {
        role: MessageRole::User,
        content: ContentField::from_blocks(vec![
            ri_sdk::content::ContentBlock::text(format!(
                "{}screenshot` (call live):",
                ri_engine::text::TOOL_IMAGES_PREFIX
            )),
            ri_sdk::content::ContentBlock::image_url(
                "data:image/png;base64,AAAA".to_string(),
                Some("high".to_string()),
            ),
        ]),
        tool_calls: None,
        tool_call_id: None,
        reasoning_content: None,
    });

    let mut state = CompactionState::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cache = TokenEstimateCache::default();
    let estimate = cache.estimate_request(&estimator, &messages, &[], reserved_output);

    let mut cx = compaction_cx(
        &mut messages,
        &mut state,
        &mut config,
        &mut cache,
        &summarizer,
        &tx,
        reserved_output,
    );
    let folded = fold_completed_step(&mut cx, &["step one".to_string()], estimate).await;
    assert!(folded);

    let kept_messages = rx
        .try_recv()
        .map(|event| match event {
            ri_engine::EngineEvent::ContextCompacted { kept_messages, .. } => kept_messages,
            other => panic!("unexpected event: {other:?}"),
        })
        .expect("fold emits ContextCompacted");
    assert_eq!(
        kept_messages, 2,
        "only persisted live-round messages (assistant call + tool result) count toward the boundary"
    );
}

#[tokio::test]
async fn a_completed_step_with_a_tiny_trail_under_tool_overhead_folds_nothing() {
    let summarizer = FixedSummarizer::new("SUMMARY: tiny trail");
    let mut config = ContextConfig::with_context_window(8_000);
    let reserved_output = 512;
    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, "fix the typo"),
        call("live", "execution_plan", r#"{"goal":"fix typo"}"#),
        tool_result("live", "step one complete"),
    ];
    let mut state = CompactionState::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cache = TokenEstimateCache::default();
    let estimate = config.step_fold_point() + 1_000;

    let mut cx = compaction_cx(
        &mut messages,
        &mut state,
        &mut config,
        &mut cache,
        &summarizer,
        &tx,
        reserved_output,
    );
    let folded = fold_completed_step(&mut cx, &["step one".to_string()], estimate).await;

    assert!(!folded, "a tiny trail must not spend a summariser request");
    assert_eq!(summarizer.calls(), 0);
    assert!(rx.try_recv().is_err());
    assert_eq!(messages.len(), 4);
}

#[tokio::test]
async fn severe_estimator_undercount_with_large_reserved_output_recovers() {
    let estimator = WordCountEstimator;
    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, "analyze this"),
        call("c1", "bash", r#"{"command":"dump"}"#),
        tool_result("c1", &"token ".repeat(80_000)),
    ];
    let mut state = CompactionState::default();
    let mut config = ContextConfig::default();
    let mut cache = TokenEstimateCache::default();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();

    let mut cx = compaction_cx(
        &mut messages,
        &mut state,
        &mut config,
        &mut cache,
        &RefusedSummarizer,
        &tx,
        65_536,
    );
    let learned = recover_from_overflow(
        &mut cx,
        ri_sdk::api::ContextLengthRejection {
            window: Some(1_048_576),
            requested: Some(3_701_848),
        },
    )
    .await
    .expect("severe undercount with a 64k output reserve must still recover");

    assert_eq!(learned, Some(1_048_576));
    assert!(
        config.context_window > 65_536 && config.context_window <= 1_048_576,
        "recovered ceiling must leave room above reserved_output: {}",
        config.context_window
    );
    assert!(
        estimate_request(&estimator, &messages, &[], 65_536) <= config.context_window,
        "recovered request must fit the scaled ceiling"
    );
}

#[test]
fn multi_megabyte_payloads_elide_cleanly_with_tiktoken() {
    let estimator = ri_sdk::context::TiktokenEstimator::new().expect("tiktoken");
    let line = "2026-11-29T12:00:00Z WARN worker=42 path=/api/items status=500 err=timeout\n";
    let mut big_log = String::with_capacity(2 * 1024 * 1024);
    big_log.push_str("HEAD-ERR: failed\n");
    while big_log.len() < 2 * 1024 * 1024 {
        big_log.push_str(line);
    }
    big_log.push_str("\nTAIL-ERR: done\n");

    let elided = elide_to_tokens(&estimator, &big_log, 16_000);
    assert!(estimator.count_tokens(&elided) <= 16_000);
    assert!(elided.starts_with("HEAD-ERR:"));
    assert!(elided.ends_with("TAIL-ERR: done\n"));

    let mut big_json = String::with_capacity(2 * 1024 * 1024);
    big_json.push_str(r#"{"items":["#);
    for i in 0..70_000 {
        if i > 0 {
            big_json.push(',');
        }
        big_json.push_str(&format!(r#"{{"id":{i},"v":"x\"\\y"}}"#));
    }
    big_json.push_str("]}");

    let elided_args = ri_engine::text::elide_tool_arguments(&estimator, &big_json, 8_000);
    assert!(estimator.count_tokens(&elided_args) <= 8_000);
    assert!(
        serde_json::from_str::<serde::de::IgnoredAny>(&elided_args).is_ok(),
        "elided 2MB JSON arguments must stay valid JSON"
    );
}
