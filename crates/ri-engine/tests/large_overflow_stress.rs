use anyhow::Result;
use ri_engine::api_types::ChatMessage;
use ri_engine::compaction::{
    bounded_transcript, enforce_budget, recover_from_overflow, shrink_summary, summarize_slice,
    CompactionState, SliceSummarizer,
};
use ri_engine::text::{
    elide_to_tokens, elide_tool_arguments, estimate_request, TokenEstimateCache,
};
use ri_sdk::content::ContentField;
use ri_sdk::context::{ContextConfig, FoldBudget, TiktokenEstimator, TokenEstimator};
use ri_sdk::message::MessageRole;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

struct CountingSummarizer {
    max_pass_tokens: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
    estimator: Arc<TiktokenEstimator>,
}

#[async_trait::async_trait]
impl SliceSummarizer for CountingSummarizer {
    async fn summarize(&self, previous: Option<&str>, transcript: &str) -> Result<String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let prev_tokens = previous
            .map(|p| self.estimator.count_tokens(p))
            .unwrap_or(0);
        let trans_tokens = self.estimator.count_tokens(transcript);
        let total = prev_tokens + trans_tokens;
        self.max_pass_tokens.fetch_max(total, Ordering::Relaxed);
        Ok("SUMMARY: compacted slice".to_string())
    }
}

struct RefusedSummarizer;

#[async_trait::async_trait]
impl SliceSummarizer for RefusedSummarizer {
    async fn summarize(&self, _previous: Option<&str>, _transcript: &str) -> Result<String> {
        anyhow::bail!("400 Bad Request: maximum context length exceeded")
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
    let mut message = msg(MessageRole::Assistant, "running tool");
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

fn incident_scale_output() -> String {
    let line = "2026-11-29T12:00:00Z WARN worker=42 req=9a8b7c6d path=/api/v1/items status=500 err=timeout\n";
    let mut out = String::with_capacity(16 * 1024 * 1024);
    out.push_str("HEAD-FAILURE: build failed in crate foo\n");
    while out.len() < 15 * 1024 * 1024 {
        out.push_str(line);
    }
    out.push_str("\nTAIL-SUMMARY: 14 tests failed, 200 passed\n");
    out
}

#[tokio::test]
#[ignore = "15 MB cl100k_base stress test; nightly stress lane: just engine-stress; CI weekly engine-stress workflow: cargo test --release -p ri-engine --test large_overflow_stress -- --ignored --nocapture"]
async fn incident_scale_3_7m_token_overflow_on_1m_window_with_tiktoken() {
    let estimator = TiktokenEstimator::new().expect("tiktoken");
    let giant = incident_scale_output();
    let t0 = Instant::now();
    let raw_tokens = estimator.count_tokens(&giant);
    eprintln!(
        "[incident] raw payload: {:.2} MB = {raw_tokens} tiktoken tokens (counted in {:?})",
        giant.len() as f64 / (1024.0 * 1024.0),
        t0.elapsed()
    );
    assert!(
        raw_tokens > 3_000_000,
        "sanity: incident scale is > 3M tokens, got {raw_tokens}"
    );

    let config = ContextConfig::with_context_window(1_048_576);
    let t1 = Instant::now();
    let bounded = elide_to_tokens(&estimator, &giant, config.message_ceiling());
    let bounded_tokens = estimator.count_tokens(&bounded);
    eprintln!(
        "[incident] elide_to_tokens(15MB -> {}): {bounded_tokens} tokens in {:?}",
        config.message_ceiling(),
        t1.elapsed()
    );
    assert!(bounded_tokens <= config.message_ceiling());
    assert!(bounded.starts_with("HEAD-FAILURE:"));
    assert!(bounded.ends_with("TAIL-SUMMARY: 14 tests failed, 200 passed\n"));

    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, "fix the failing build"),
        call("c1", "bash", r#"{"command":"cargo test"}"#),
        tool_result("c1", &giant),
    ];
    let mut state = CompactionState::default();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let t2 = Instant::now();
    enforce_budget(
        &mut messages,
        &mut state,
        &[],
        &config,
        8_192,
        &RefusedSummarizer,
        &tx,
        &estimator,
    )
    .await
    .expect("1M window must recover from 3.7M replayed tool output");
    let after = estimate_request(&estimator, &messages, &[], 8_192);
    eprintln!(
        "[incident] enforce_budget(3.7M -> 1M): {after} tokens in {:?}",
        t2.elapsed()
    );
    assert!(after <= 1_048_576);

    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, "fix the failing build"),
        call("c1", "bash", r#"{"command":"cargo test"}"#),
        tool_result("c1", &giant),
    ];
    let mut state = CompactionState::default();
    let mut unknown_config = ContextConfig::default();
    let mut cache = TokenEstimateCache::default();
    let t3 = Instant::now();
    let learned = recover_from_overflow(
        &mut messages,
        &mut state,
        &[],
        &mut unknown_config,
        8_192,
        ri_sdk::api::ContextLengthRejection {
            window: Some(1_048_576),
            requested: Some(3_701_848),
        },
        &RefusedSummarizer,
        &tx,
        &estimator,
        &mut cache,
    )
    .await
    .expect("recover_from_overflow must survive exact incident refusal");
    let after_recover = estimate_request(&estimator, &messages, &[], 8_192);
    eprintln!(
        "[incident] recover_from_overflow(1048576 / 3701848): learned={learned:?}, enforced_window={}, after={after_recover} in {:?}",
        unknown_config.context_window,
        t3.elapsed()
    );
    assert_eq!(learned, Some(1_048_576));
    assert!(after_recover <= unknown_config.context_window);
}

#[test]
#[ignore = "multi-MB cl100k_base stress test; nightly stress lane: just engine-stress; CI weekly engine-stress workflow: cargo test --release -p ri-engine --test large_overflow_stress -- --ignored --nocapture"]
fn adversarial_minified_json_and_giant_tool_args_with_tiktoken() {
    let estimator = TiktokenEstimator::new().expect("tiktoken");
    let mut big_json = String::with_capacity(5 * 1024 * 1024);
    big_json.push_str(r#"{"path":"huge.json","data":["#);
    for i in 0..150_000 {
        if i > 0 {
            big_json.push(',');
        }
        big_json.push_str(&format!(r#"{{"id":{i},"v":"x\"\\y"}}"#));
    }
    big_json.push_str("]}");

    let t0 = Instant::now();
    let elided = elide_tool_arguments(&estimator, &big_json, 16_000);
    let tokens = estimator.count_tokens(&elided);
    eprintln!(
        "[minified-json] {:.2} MB -> {} tokens in {:?}",
        big_json.len() as f64 / (1024.0 * 1024.0),
        tokens,
        t0.elapsed()
    );
    assert!(tokens <= 16_000);
    assert!(
        serde_json::from_str::<serde::de::IgnoredAny>(&elided).is_ok(),
        "elided 5MB tool arguments must still be valid JSON"
    );
}

#[tokio::test]
#[ignore = "480k-token cl100k_base stress test; nightly stress lane: just engine-stress; CI weekly engine-stress workflow: cargo test --release -p ri-engine --test large_overflow_stress -- --ignored --nocapture"]
async fn death_by_a_thousand_cuts_many_messages_over_window_with_tiktoken() {
    let estimator = Arc::new(TiktokenEstimator::new().expect("tiktoken"));
    let window = 128_000;
    let config = ContextConfig::with_context_window(window);
    let chunk_text = "alpha beta gamma delta epsilon zeta eta theta ".repeat(1_000);
    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, "audit the entire repository"),
    ];
    for i in 0..60 {
        messages.push(call(&format!("c{i}"), "read", r#"{"path":"src/lib.rs"}"#));
        messages.push(tool_result(&format!("c{i}"), &chunk_text));
    }
    let mut state = CompactionState::default();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let max_pass = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let summarizer = CountingSummarizer {
        max_pass_tokens: max_pass.clone(),
        calls: calls.clone(),
        estimator: estimator.clone(),
    };

    let t0 = Instant::now();
    enforce_budget(
        &mut messages,
        &mut state,
        &[],
        &config,
        4_096,
        &summarizer,
        &tx,
        estimator.as_ref(),
    )
    .await
    .expect("multi-pass fold must fit 480k tokens into 128k window");
    let after = estimate_request(estimator.as_ref(), &messages, &[], 4_096);
    eprintln!(
        "[many-msgs] 60 rounds (~480k -> {after} tokens), passes={}, max_pass_tokens={} in {:?}",
        calls.load(Ordering::Relaxed),
        max_pass.load(Ordering::Relaxed),
        t0.elapsed()
    );
    assert!(after <= window);
    assert!(
        calls.load(Ordering::Relaxed) >= 2,
        "must split into multiple passes"
    );
    assert!(
        max_pass.load(Ordering::Relaxed) <= window - 4_096,
        "no summarizer pass may exceed window - reserved_output"
    );
}

#[tokio::test]
#[ignore = "large cl100k_base stress test; nightly stress lane: just engine-stress; CI weekly engine-stress workflow: cargo test --release -p ri-engine --test large_overflow_stress -- --ignored --nocapture"]
async fn severe_estimator_undercount_with_large_reserved_output() {
    let estimator = TiktokenEstimator::new().expect("tiktoken");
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

    let res = recover_from_overflow(
        &mut messages,
        &mut state,
        &[],
        &mut config,
        65_536,
        ri_sdk::api::ContextLengthRejection {
            window: Some(1_048_576),
            requested: Some(3_701_848),
        },
        &RefusedSummarizer,
        &tx,
        &estimator,
        &mut cache,
    )
    .await;
    eprintln!(
        "[undercount+big-reserve] result={res:?}, enforced_window={}",
        config.context_window
    );
    res.expect("severe undercount with large reserved_output must still recover");
}

#[tokio::test]
#[ignore = "multi-MB cl100k_base stress test; nightly stress lane: just engine-stress; CI weekly engine-stress workflow: cargo test --release -p ri-engine --test large_overflow_stress -- --ignored --nocapture"]
async fn giant_poisoned_summary_and_huge_parallel_live_round() {
    let estimator = TiktokenEstimator::new().expect("tiktoken");
    let poisoned = format!(
        "GOAL: keep going\n{}\nOPEN: finish step 5",
        "old compacted step details ".repeat(100_000)
    );
    let mut calls_vec = Vec::new();
    let mut results = Vec::new();
    for i in 0..20 {
        let id = format!("p{i}");
        calls_vec.push(ri_engine::api_types::ToolCall {
            id: id.clone(),
            call_type: "function".into(),
            function: ri_engine::api_types::FunctionCall {
                name: "read".into(),
                arguments: format!(r#"{{"path":"f{i}.rs"}}"#),
            },
        });
        results.push(tool_result(
            &id,
            &format!("head-{i}\n{}\ntail-{i}", "line content here ".repeat(3_000)),
        ));
    }
    let mut live_call = msg(MessageRole::Assistant, "reading 20 files");
    live_call.tool_calls = Some(calls_vec);

    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        ri_engine::compaction::summary_message(&poisoned),
        live_call,
    ];
    messages.extend(results);
    let mut state = CompactionState {
        summary: Some(poisoned),
        last_plan: None,
        compactions: 1,
    };
    let config = ContextConfig::with_context_window(128_000);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();

    let t0 = Instant::now();
    enforce_budget(
        &mut messages,
        &mut state,
        &[],
        &config,
        4_096,
        &RefusedSummarizer,
        &tx,
        &estimator,
    )
    .await
    .expect("poisoned summary + 20 parallel results must recover");
    let after = estimate_request(&estimator, &messages, &[], 4_096);
    eprintln!(
        "[poisoned+parallel] after={after} tokens in {:?}",
        t0.elapsed()
    );
    assert!(after <= 128_000);
    assert!(state
        .summary
        .as_deref()
        .unwrap()
        .contains("GOAL: keep going"));
    assert!(state
        .summary
        .as_deref()
        .unwrap()
        .contains("OPEN: finish step 5"));

    let single_giant = vec![tool_result("g1", &"payload word ".repeat(150_000))];
    let rendered = bounded_transcript(&single_giant, 4_000, &estimator);
    assert!(estimator.count_tokens(&rendered) <= 4_000);
    let sum = summarize_slice(
        &single_giant,
        Some(&"carried ".repeat(100_000)),
        &CountingSummarizer {
            max_pass_tokens: Arc::new(AtomicUsize::new(0)),
            calls: Arc::new(AtomicUsize::new(0)),
            estimator: Arc::new(TiktokenEstimator::new().unwrap()),
        },
        &estimator,
        FoldBudget {
            pass_tokens: 4_000,
            summary_tokens: 2_000,
        },
    )
    .await
    .expect("summarize_slice with giant carried summary + giant message");
    assert_eq!(sum, "SUMMARY: compacted slice");
    let _ = shrink_summary(&mut messages, &mut state, &estimator, 2_000);
}

#[tokio::test]
async fn fast_small_input_variant_covers_the_same_compaction_paths() {
    let estimator = TiktokenEstimator::new().expect("tiktoken");
    let payload = "2026-11-29T12:00:00Z WARN worker=42 status=500 err=timeout\n".repeat(2_000);
    let config = ContextConfig::with_context_window(4_096);
    let bounded = elide_to_tokens(&estimator, &payload, 512);
    assert!(bounded.len() <= payload.len());
    let mut messages = vec![
        msg(MessageRole::System, "persona"),
        msg(MessageRole::User, "fix the failing build"),
        call("c1", "bash", r#"{"command":"cargo test"}"#),
        tool_result("c1", &payload),
    ];
    let mut state = CompactionState::default();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    enforce_budget(
        &mut messages,
        &mut state,
        &[],
        &config,
        512,
        &RefusedSummarizer,
        &tx,
        &estimator,
    )
    .await
    .expect("small round must recover with a refusing summarizer");
    assert!(estimate_request(&estimator, &messages, &[], 512) <= 4_096);

    let mut unknown_config = ContextConfig::default();
    let mut cache = TokenEstimateCache::default();
    let learned = recover_from_overflow(
        &mut messages,
        &mut state,
        &[],
        &mut unknown_config,
        512,
        ri_sdk::api::ContextLengthRejection {
            window: Some(4_096),
            requested: Some(6_000),
        },
        &RefusedSummarizer,
        &tx,
        &estimator,
        &mut cache,
    )
    .await
    .expect("recover_from_overflow must survive a small refusal");
    assert_eq!(learned, Some(4_096));
    assert!(estimate_request(&estimator, &messages, &[], 512) <= unknown_config.context_window);
}
