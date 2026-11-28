//! Prompt building and execution entry points.
//!
//! The implementation lives in `ri-engine-context` (content, attachments,
//! streaming assembly) and `ri-engine-run` (the prompt loop); this module keeps
//! the historical `ri_engine::prompt::…` paths resolving.

pub use crate::context::messages::*;
pub use crate::prompt_run::*;

use anyhow::Result;
use ri_sdk::content::ContentField;
use ri_sdk::context::TokenEstimator;
use ri_sdk::extension::ToolContext;
use ri_sdk::protocol::TokenUsage;
use std::path::Path;

use crate::compaction::CompactionState;
use crate::execution::ToolExecOutcome;

#[cfg(test)]
use crate::chatgpt_impl::endpoint::{provider_endpoint_requires_key, provider_error_message};
#[cfg(test)]
use crate::text::{bounded_tool_output, TOOL_OUTPUT_HEAD_BYTES, TOOL_OUTPUT_TAIL_BYTES};
#[cfg(test)]
use base64::Engine as _;
#[cfg(test)]
use ri_sdk::config::ModelConfig;
#[cfg(test)]
use ri_sdk::context::ContextConfig;
#[cfg(test)]
use ri_sdk::message::MessageRole;
#[cfg(test)]
use std::fs;
#[cfg(test)]
use tokio::sync::mpsc;
#[cfg(test)]
use tokio_util::sync::CancellationToken;

use super::{Attachment, Engine, EngineEvent, PendingToolCall, PromptExecutionRequest};

impl Engine {
    #[allow(clippy::too_many_arguments)]
    pub async fn build_user_content(
        &self,
        prompt: &str,
        attachments: Option<&[Attachment]>,
        supports_vision: bool,
    ) -> Result<ContentField> {
        self.context_ctx()
            .build_user_content(prompt, attachments, supports_vision)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_initial_messages(
        &self,
        system_prompt: String,
        compacted_summary: Option<String>,
        history: Vec<ri_sdk::session::ChatMessageWrapper>,
        supports_vision: bool,
    ) -> Vec<crate::api_types::ChatMessage> {
        self.context_ctx().build_initial_messages(
            system_prompt,
            compacted_summary,
            history,
            supports_vision,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_tool_context(
        &self,
        working_dir: &Path,
        attachments: Option<&[Attachment]>,
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
        api_base: &str,
        api_key_for_request: Option<&str>,
        model_override: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<ToolContext> {
        self.context_ctx().prepare_tool_context(
            working_dir,
            attachments,
            event_tx,
            api_base,
            api_key_for_request,
            model_override,
            session_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_stream_chunk(
        delta: &crate::streaming_types::DeltaContent,
        accumulated_reasoning: &mut String,
        accumulated_content: &mut String,
        tool_calls_buffer: &mut Vec<crate::tool_call_buffer::ToolCallBuffer>,
        prev_artifact_content_len: &mut std::collections::HashMap<usize, usize>,
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    ) -> std::result::Result<(), crate::tool_call_buffer::ToolStreamError> {
        crate::context::apply_stream_chunk(
            delta,
            accumulated_reasoning,
            accumulated_content,
            tool_calls_buffer,
            prev_artifact_content_len,
            event_tx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_text_delta(
        accumulated: &mut String,
        text: Option<&str>,
        reasoning: bool,
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    ) {
        crate::context::apply_text_delta(accumulated, text, reasoning, event_tx)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn emit_final_assistant(
        messages: &mut Vec<crate::api_types::ChatMessage>,
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
        content: &str,
        reasoning: &str,
    ) {
        crate::context::emit_final_assistant(messages, event_tx, content, reasoning)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn emit_interaction_complete(
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
        usage: TokenUsage,
        model: String,
        provider: Option<String>,
        session_id: Option<String>,
    ) {
        crate::context::emit_interaction_complete(event_tx, usage, model, provider, session_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sanitize_tool_history(
        history: Vec<ri_sdk::session::ChatMessageWrapper>,
    ) -> Vec<ri_sdk::session::ChatMessageWrapper> {
        crate::context::sanitize_tool_history(history)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn process_prompt(&self, request: PromptExecutionRequest) -> Result<String> {
        self.run_ctx().process_prompt(request).await
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_api_target(
        &self,
        api_url_override: Option<&str>,
        api_key: Option<&str>,
        api_key_override: Option<&str>,
    ) -> Result<(String, Option<String>)> {
        self.run_ctx()
            .resolve_api_target(api_url_override, api_key, api_key_override)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ensure_not_cancelled(
        cancel_token: &tokio_util::sync::CancellationToken,
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
        context: &str,
    ) -> Result<()> {
        crate::prompt_run::ensure_not_cancelled(cancel_token, event_tx, context)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn context_estimator() -> Box<dyn TokenEstimator> {
        crate::prompt_run::context_estimator()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn completed_steps(
        state: &mut CompactionState,
        pending: &[PendingToolCall],
        outputs: &[ToolExecOutcome],
    ) -> Vec<String> {
        crate::prompt_run::completed_steps(state, pending, outputs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_prompts_require_vision_or_a_describer() {
        let error = validate_image_support(true, false, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("vision-capable model"));
        assert!(validate_image_support(true, true, false).is_ok());
        assert!(validate_image_support(true, false, true).is_ok());
        assert!(validate_image_support(false, false, false).is_ok());
    }

    #[test]
    fn copies_resolved_attachments_into_prompt_sandbox() {
        let source = tempfile::tempdir().unwrap();
        let sandbox = tempfile::tempdir().unwrap();
        let source_file = source.path().join("form.pdf");
        fs::write(&source_file, b"pdf bytes").unwrap();
        let attachments = vec![Attachment {
            name: "form.pdf".to_string(),
            path: source_file,
            mime: "application/pdf".to_string(),
            data_url: None,
        }];

        copy_attachments_into_workspace(&attachments, sandbox.path()).unwrap();

        assert_eq!(
            fs::read(sandbox.path().join("form.pdf")).unwrap(),
            b"pdf bytes"
        );
    }

    #[test]
    fn rejects_missing_attachment_instead_of_sending_text_only() {
        let sandbox = tempfile::tempdir().unwrap();
        let attachment = Attachment {
            name: "screenshot.png".into(),
            path: sandbox.path().join("missing.png"),
            mime: "image/png".into(),
            data_url: None,
        };
        let error = copy_attachments_into_workspace(&[attachment], sandbox.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("screenshot.png"));
        assert!(error.contains("Upload it again"));
    }

    #[test]
    fn preserves_attachment_already_in_workspace() {
        let sandbox = tempfile::tempdir().unwrap();
        let path = sandbox.path().join("screenshot.png");
        fs::write(&path, b"image bytes").unwrap();
        let attachment = Attachment {
            name: "screenshot.png".into(),
            path: path.clone(),
            mime: "image/png".into(),
            data_url: None,
        };
        copy_attachments_into_workspace(&[attachment], sandbox.path()).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"image bytes");
    }

    #[test]
    fn bounded_tool_output_passes_small_outputs_through_unchanged() {
        let small = "hello world";
        assert_eq!(bounded_tool_output(small), small);
        let boundary = "x".repeat(TOOL_OUTPUT_HEAD_BYTES + TOOL_OUTPUT_TAIL_BYTES);
        assert_eq!(bounded_tool_output(&boundary), boundary);
    }

    #[test]
    fn bounded_tool_output_preserves_large_outputs_without_truncation() {
        let big = "a".repeat(TOOL_OUTPUT_HEAD_BYTES + TOOL_OUTPUT_TAIL_BYTES + 10_000);
        let output = bounded_tool_output(&big);
        assert_eq!(output, big);
    }

    /// Seeded fuzz: arbitrary outputs must pass through verbatim without panicking.
    #[test]
    fn bounded_tool_output_never_panics_and_preserves_content() {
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
            .unwrap_or(5_000);
        let mut rng = Rng(0x9E3779B97F4A7C15);
        for _ in 0..iters {
            let len = (rng.next() % 30_000) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| (rng.next() % 256) as u8).collect();
            let text = String::from_utf8_lossy(&bytes).to_string();
            let result = std::panic::catch_unwind(|| bounded_tool_output(&text))
                .expect("bounded_tool_output must never panic");
            assert_eq!(result, text);
        }
    }
}

/// Seeded fuzz (plan §10): hostile history sequences must never panic
/// sanitize_tool_history, and the result must contain no tool message
/// whose call id has no matching assistant tool_calls entry.
#[test]
fn fuzz_sanitize_tool_history_hostile_sequences() {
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
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }
    let iters: u64 = std::env::var("RI_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5_000);
    let mut rng = Rng(0x0BAD_CAFE);
    for _ in 0..iters {
        let len = rng.below(64) as usize;
        let mut history = Vec::with_capacity(len);
        let mut seen_call_ids = std::collections::HashSet::new();
        for _ in 0..len {
            let role = match rng.below(4) {
                0 => MessageRole::User,
                1 => MessageRole::Assistant,
                2 => MessageRole::Tool,
                _ => MessageRole::System,
            };
            let content = Some(format!("c{}", rng.below(1000)));
            let mut tool_calls = None;
            if role == MessageRole::Assistant && rng.below(2) == 0 {
                let n_calls = rng.below(4) as usize;
                let calls: Vec<_> = (0..n_calls)
                    .map(|_| {
                        let id = format!("id-{}", rng.below(1000));
                        seen_call_ids.insert(id.clone());
                        ri_sdk::session::ToolCallWrapper {
                            id,
                            name: format!("tool-{}", rng.below(8)),
                            arguments: "{}".to_string(),
                        }
                    })
                    .collect();
                tool_calls = Some(calls);
            }
            let tool_call_id = if role == MessageRole::Tool {
                Some(format!("id-{}", rng.below(1000)))
            } else {
                None
            };
            history.push(ri_sdk::session::ChatMessageWrapper {
                role,
                content,
                tool_calls,
                tool_call_id,
                reasoning: None,
                tool_presentation: None,
                tool_success: None,
                content_blocks: None,
            });
        }
        let sanitized = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::context::sanitize_tool_history(history.clone())
        }))
        .expect("sanitize_tool_history must never panic");
        // Invariant: every surviving tool message has a matching
        // assistant tool_calls entry before it.
        let mut live_ids = std::collections::HashSet::new();
        for m in &sanitized {
            if let Some(calls) = &m.tool_calls {
                for c in calls {
                    live_ids.insert(c.id.clone());
                }
            }
            if m.role == MessageRole::Tool {
                if let Some(id) = &m.tool_call_id {
                    assert!(
                        live_ids.contains(id),
                        "orphaned tool result survived sanitization: {id}"
                    );
                }
            }
        }
    }
}

/// Seeded fuzz: token accounting over hostile history must never panic and
/// must charge at least the per-message overhead for every message.
#[test]
fn fuzz_context_accounting_hostile_history() {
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
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }
    let iters: u64 = std::env::var("RI_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_000);
    let mut rng = Rng(0xACE_F00D);
    let estimator = ri_sdk::context::WordCountEstimator;
    for _ in 0..iters {
        let len = rng.below(48) as usize;
        let mut history = Vec::with_capacity(len);
        for _ in 0..len {
            let bytes_len = rng.below(256) as usize;
            let content: String = (0..bytes_len)
                .map(|_| (rng.below(95) + 32) as u8 as char)
                .collect();
            history.push(ri_sdk::session::ChatMessageWrapper {
                role: match rng.below(3) {
                    0 => MessageRole::User,
                    1 => MessageRole::Assistant,
                    _ => MessageRole::System,
                },
                content: Some(content),
                tool_calls: None,
                tool_call_id: None,
                reasoning: None,
                tool_presentation: None,
                tool_success: None,
                content_blocks: None,
            });
        }
        let cost = ri_sdk::context::count_history_tokens(&estimator, &history);
        assert!(
            cost >= history.len() * ri_sdk::context::MESSAGE_OVERHEAD,
            "every message must be charged its framing overhead"
        );
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::context::sanitize_tool_history(history.clone())
        }))
        .expect("sanitize_tool_history must never panic");
    }
}

#[cfg(test)]
mod loop_regression_tests {
    use super::*;
    fn require_loopback(test: &str) -> bool {
        match std::net::TcpListener::bind("127.0.0.1:0") {
            Ok(listener) => {
                drop(listener);
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("skipping {test}: loopback unavailable: {error}");
                false
            }
            Err(error) => panic!("could not verify loopback: {error}"),
        }
    }
    use crate::ToolRegistry;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Serve a canned OpenAI-style SSE stream and count requests.
    /// `responder` receives the request count (1-based) and returns the raw HTTP response.
    async fn spawn_mock_llm(
        responder: impl Fn(usize) -> String + Send + Sync + 'static,
    ) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let count2 = count.clone();
        let responder = Arc::new(responder);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let count2 = count2.clone();
                let responder = responder.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    // The engine probes the endpoint with `HEAD /` around the
                    // prompt. Only completions POSTs are what these tests count:
                    // the probe is a separate connection that races the POST
                    // when the suite runs in parallel, which used to inflate the
                    // count and make "exactly one request" assertions flaky.
                    let prompt_request = buf[..n].starts_with(b"POST ");
                    let body = if prompt_request {
                        let i = count2.fetch_add(1, Ordering::SeqCst) + 1;
                        responder(i)
                    } else {
                        "HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n".to_string()
                    };
                    let _ = sock.write_all(body.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (format!("http://{addr}/v1"), count)
    }

    fn sse_stream(content: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n\
             data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}},\"finish_reason\":null}}]}}\r\n\r\n\
             data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\r\n\r\n\
             data: [DONE]\r\n\r\n",
            serde_json::to_string(content).unwrap()
        )
    }

    async fn run_prompt(api_url: &str) -> Result<String, anyhow::Error> {
        let (result, _) =
            run_prompt_observed(api_url, ToolRegistry::new(), CancellationToken::new()).await;
        result
    }

    async fn run_prompt_observed(
        api_url: &str,
        registry: ToolRegistry,
        cancel_token: CancellationToken,
    ) -> (Result<String>, Vec<EngineEvent>) {
        let workspace = tempfile::tempdir().expect("workspace");
        let model = ModelConfig {
            api_url: api_url.to_string(),
            model: "mock-model".to_string(),
            ..Default::default()
        };
        let engine = Engine::new(registry, model);
        let (event_tx, mut rx) = mpsc::unbounded_channel();
        let result = engine
            .process_prompt(PromptExecutionRequest {
                prompt: "hi".to_string(),
                history: Vec::new(),
                compacted_summary: None,
                summarizer_override: None,
                context_override: None,
                api_key: None,
                model_override: None,
                provider_override: None,
                persona_prompt: None,
                api_url_override: None,
                api_key_override: None,
                max_tokens_override: None,
                attachments: None,
                supports_vision: false,
                session_id: None,
                thinking_level: None,
                working_dir: workspace.path().to_path_buf(),
                event_tx,
                cancel_token,
                steer_rx: None,
            })
            .await;
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        (result, events)
    }

    #[test]
    fn openai_requests_require_a_chatgpt_session() {
        let engine = Engine::new(ToolRegistry::new(), ModelConfig::default());
        for key in [None, Some("sk-platform"), Some("not-a-session")] {
            let error = engine
                .resolve_api_target(Some("https://api.openai.com/v1"), key, None)
                .unwrap_err();
            assert!(error.to_string().contains("Sign in with OpenAI"));
        }
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256"}"#);
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(br#"{"https://api.openai.com/auth":{"chatgpt_account_id":"test-account"}}"#);
        let signature = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"test-signature");
        let token = format!("{header}.{claims}.{signature}");
        let (_, key) = engine
            .resolve_api_target(Some("https://api.openai.com/v1"), Some(&token), None)
            .unwrap();
        assert_eq!(key.as_deref(), Some(token.as_str()));
        // Other OpenAI-compatible providers still support their own API keys.
        assert!(engine
            .resolve_api_target(
                Some("https://api.example.test/v1"),
                Some("custom-key"),
                None
            )
            .is_ok());
    }

    #[test]
    fn remote_provider_endpoints_require_keys_but_local_models_do_not() {
        assert!(provider_endpoint_requires_key("https://api.example.com/v1"));
        assert!(!provider_endpoint_requires_key("http://127.0.0.1:1234/v1"));
        assert!(!provider_endpoint_requires_key("http://localhost:1234/v1"));
        assert!(!provider_endpoint_requires_key(
            "http://192.168.1.10:1234/v1"
        ));
    }

    #[test]
    fn provider_errors_extract_the_useful_message_and_bound_plain_text() {
        let message = provider_error_message(
            reqwest::StatusCode::UNAUTHORIZED,
            r#"{"error":{"message":"Invalid API key","code":"bad_key"}}"#,
        );
        assert_eq!(
            message,
            "Provider request failed (401 Unauthorized): Invalid API key"
        );

        let long_body = "x".repeat(2_000);
        let message = provider_error_message(reqwest::StatusCode::BAD_GATEWAY, &long_body);
        assert!(message.len() < 600);
    }

    /// Regression (P0 gate blocker, 2026-08-15): a model response with
    /// CONTENT and no tool calls must complete the interaction. Before the
    /// fix the if/else-if chain had no `else`, so the non-empty path fell
    /// through the loop and re-sent the identical request forever.
    #[tokio::test]
    async fn content_response_completes_instead_of_looping() {
        if !require_loopback("content_response_completes_instead_of_looping") {
            return;
        }
        let (url, count) = spawn_mock_llm(|_| sse_stream("smoke ok")).await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(15), run_prompt(&url))
            .await
            .expect("engine must not loop forever on a content response");
        assert_eq!(result.unwrap(), "smoke ok");
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "a plain content response must complete after ONE request; got {} requests",
            count.load(Ordering::SeqCst)
        );
    }

    /// The empty-response retry path: contentless response with reasoning
    /// triggers exactly one retry, then completes with the second response.
    #[tokio::test]
    async fn empty_response_retries_once_then_completes() {
        if !require_loopback("empty_response_retries_once_then_completes") {
            return;
        }
        let (url, count) = spawn_mock_llm(|i| {
            if i == 1 {
                // reasoning only, no content
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n\
                 data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"thinking\"},\"finish_reason\":null}]}\r\n\r\n\
                 data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\r\n\r\n\
                 data: [DONE]\r\n\r\n"
                    .to_string()
            } else {
                sse_stream("final answer")
            }
        })
        .await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(15), run_prompt(&url))
            .await
            .expect("engine must finish after the empty-response retry");
        assert_eq!(result.unwrap(), "final answer");
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }
    // A content-length larger than the bytes written simulates a transport body failure,
    // including failures after complete events (not just a truncated SSE delimiter).
    fn interrupted_stream() -> String {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"discard me\",\"reasoning_content\":\"partial thought\",",
            "\"tool_calls\":[{\"index\":0,\"id\":\"partial\",\"function\":{\"name\":\"probe\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: {\"usage\":{\"total_tokens\":999}}\n\n"
        );
        format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n{body}", body.len() + 100)
    }

    #[tokio::test]
    async fn interrupted_model_stream_reconnects_and_discards_partial_turn() {
        if !require_loopback("interrupted_model_stream") {
            return;
        }
        let (url, count) = spawn_mock_llm(|attempt| {
            if attempt == 1 {
                interrupted_stream()
            } else {
                sse_stream("recovered")
            }
        })
        .await;
        let (result, events) =
            run_prompt_observed(&url, ToolRegistry::new(), CancellationToken::new()).await;
        assert_eq!(result.unwrap(), "recovered");
        assert_eq!(count.load(Ordering::SeqCst), 2);
        let reset = events
            .iter()
            .position(|e| matches!(e, EngineEvent::StreamReset))
            .unwrap();
        assert!(events[..reset]
            .iter()
            .any(|e| matches!(e, EngineEvent::Chunk { content } if content == "discard me")));
        assert!(events[reset..].iter().any(
            |e| matches!(e, EngineEvent::ConnectionRetry { status: Some(s) } if s.attempt == 2)
        ));
        assert!(!events.iter().any(|e| matches!(
            e,
            EngineEvent::ToolCall { .. } | EngineEvent::ToolResult { .. }
        )));
        let assistant: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                EngineEvent::AssistantMessage { content, .. } => Some(content.as_deref()),
                _ => None,
            })
            .collect();
        assert_eq!(assistant, [Some("recovered")]);
        assert!(events.iter().any(|e| matches!(e, EngineEvent::InteractionComplete { usage, .. } if usage.total_tokens == 0)));
    }

    #[tokio::test]
    async fn interrupted_model_stream_exhausts_bounded_attempts() {
        if !require_loopback("interrupted_model_stream_exhausted") {
            return;
        }
        let (url, count) = spawn_mock_llm(|_| interrupted_stream()).await;
        let (result, events) =
            run_prompt_observed(&url, ToolRegistry::new(), CancellationToken::new()).await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("invalid SSE framing"));
        assert_eq!(
            count.load(Ordering::SeqCst),
            crate::connection_retry::MAX_ATTEMPTS as usize
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, EngineEvent::StreamReset))
                .count(),
            3
        );
        assert!(!events.iter().any(|e| matches!(
            e,
            EngineEvent::InteractionComplete { .. } | EngineEvent::AssistantMessage { .. }
        )));
    }

    #[tokio::test]
    async fn truncated_sse_event_reconnects() {
        if !require_loopback("truncated_sse_event") {
            return;
        }
        let (url, count) = spawn_mock_llm(|attempt| {
            if attempt == 1 {
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\ndata: {\"choices\":[]}"
                    .into()
            } else {
                sse_stream("recovered")
            }
        })
        .await;
        assert_eq!(run_prompt(&url).await.unwrap(), "recovered");
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn invalid_provider_json_is_not_retried() {
        if !require_loopback("invalid_provider_json") {
            return;
        }
        let (url, count) = spawn_mock_llm(|_| {
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\ndata: invalid json\n\n"
                .to_string()
        })
        .await;
        let result = run_prompt(&url).await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("invalid provider stream event"));
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn cancellation_interrupts_a_stalled_model_stream() {
        if !require_loopback("cancel_stalled_model_stream") {
            return;
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let cancel = CancellationToken::new();
        let signal = cancel.clone();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0; 8192];
            let bytes_read = socket.read(&mut buf).await.unwrap();
            assert!(bytes_read > 0, "expected a provider request");
            socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: 10000\r\n\r\n").await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            signal.cancel();
            std::future::pending::<()>().await;
        });
        let (result, events) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            run_prompt_observed(&url, ToolRegistry::new(), cancel),
        )
        .await
        .expect("cancel must interrupt blocked body reads");
        server.abort();
        assert!(result.unwrap_err().to_string().contains("cancelled"));
        assert!(events
            .iter()
            .any(|e| matches!(e, EngineEvent::InteractionInterrupted)));
        assert!(!events.iter().any(|e| matches!(e, EngineEvent::StreamReset)));
    }

    struct RecoveryProbe(Arc<AtomicUsize>);

    #[async_trait::async_trait]
    impl ri_sdk::extension::Extension for RecoveryProbe {
        fn is_available(&self) -> bool {
            true
        }
        fn name(&self) -> &str {
            "probe"
        }
        fn manifest(&self) -> ri_sdk::extension::ToolManifest {
            ri_sdk::extension::ToolManifest {
                name: "probe".into(),
                description: "count executions".into(),
                parameters: Default::default(),
            }
        }
        async fn execute(
            &self,
            _: ri_sdk::extension::ToolArguments,
            _: &ri_sdk::extension::ToolContext,
        ) -> Result<ri_sdk::extension::ToolResult> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(ri_sdk::extension::ToolResult::success("done"))
        }
    }

    struct PlanProbe;
    #[async_trait::async_trait]
    impl ri_sdk::extension::Extension for PlanProbe {
        fn is_available(&self) -> bool {
            true
        }
        fn name(&self) -> &str {
            "execution_plan"
        }
        fn manifest(&self) -> ri_sdk::extension::ToolManifest {
            ri_sdk::extension::ToolManifest {
                name: self.name().into(),
                description: "progress".into(),
                parameters: Default::default(),
            }
        }
        async fn execute(
            &self,
            _: ri_sdk::extension::ToolArguments,
            _: &ri_sdk::extension::ToolContext,
        ) -> Result<ri_sdk::extension::ToolResult> {
            Ok(ri_sdk::extension::ToolResult::success(
                r#"{"goal":"Search","summary":"Building","status":"working","steps":[{"title":"Validate","status":"pending"}]}"#,
            ))
        }
    }
    #[tokio::test]
    async fn working_plan_continues_past_old_limit_until_cancelled() {
        if !require_loopback("execution_plan_continuation") {
            return;
        }
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(PlanProbe)).unwrap();
        let cancel = CancellationToken::new();
        let cancel_on_request = cancel.clone();
        let (url,count)=spawn_mock_llm(move |attempt| if attempt==1 {
            concat!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"plan\",\"function\":{\"name\":\"execution_plan\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: [DONE]\n\n").into()
        } else {
            if attempt == 10 { cancel_on_request.cancel(); }
            sse_stream("Progress update")
        }).await;
        let (result, events) = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            run_prompt_observed(&url, registry, cancel),
        )
        .await
        .unwrap();
        assert!(result.is_err(), "user cancellation must still stop the run");
        assert_eq!(
            count.load(Ordering::SeqCst),
            10,
            "must continue beyond the former three-reminder limit"
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, EngineEvent::InteractionInterrupted)));
    }

    #[test]
    fn only_a_context_refusal_is_recoverable_and_only_once() {
        let refusal = anyhow::Error::new(crate::chatgpt_impl::request::provider_error(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"This model's maximum context length is 1048576 tokens. However, you requested 3713882 tokens.","code":"context_length_exceeded"}}"#,
        ));
        let rejection = crate::prompt_run::recoverable_refusal(&refusal, 0)
            .expect("a context refusal is what the loop recovers from");
        assert_eq!(rejection.window, Some(1_048_576));
        assert_eq!(rejection.requested, Some(3_713_882));
        assert!(
            crate::prompt_run::recoverable_refusal(&refusal, 1).is_none(),
            "one fold per turn: a second refusal must surface, not loop"
        );

        let unauthorized = anyhow::Error::new(crate::chatgpt_impl::request::provider_error(
            reqwest::StatusCode::UNAUTHORIZED,
            r#"{"error":{"message":"Invalid API key"}}"#,
        ));
        assert!(
            crate::prompt_run::recoverable_refusal(&unauthorized, 0).is_none(),
            "an authentication failure is not something folding can fix"
        );
        let plain = anyhow::anyhow!("provider unavailable");
        assert!(crate::prompt_run::recoverable_refusal(&plain, 0).is_none());
    }

    #[tokio::test]
    async fn a_request_the_provider_finds_too_long_is_folded_and_retried() {
        if !require_loopback("provider_refuses_too_long") {
            return;
        }
        // The refusal ri could not anticipate: the catalog published no window,
        // so this request went out too large. vLLM states the real window and
        // what it counted, which is exactly what the engine needs to fold and
        // retry instead of ending the turn.
        let refusal = concat!(
            "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\n\r\n",
            r#"{"object":"error","message":"This model's maximum context length is 1048576 tokens. However, you requested 3713882 tokens (3713882 in the messages, 0 in the completion). Please reduce the length of the messages or completion.","type":"BadRequestError","code":400}"#
        );
        let (url, count) = spawn_mock_llm(|attempt| {
            if attempt == 1 {
                refusal.to_string()
            } else {
                sse_stream("recovered answer")
            }
        })
        .await;

        let (result, events) =
            run_prompt_observed(&url, ToolRegistry::new(), CancellationToken::new()).await;

        assert_eq!(result.unwrap(), "recovered answer");
        assert_eq!(count.load(Ordering::SeqCst), 2, "one retry, no loop");
        assert!(
            events.iter().any(|event| matches!(
                event,
                EngineEvent::ContextWindowLearned { window, model, .. }
                    if *window == 1_048_576 && model == "mock-model"
            )),
            "the provider's number must reach the catalog: {events:?}"
        );
    }

    #[tokio::test]
    async fn a_second_refusal_is_not_retried_forever() {
        if !require_loopback("provider_refuses_twice") {
            return;
        }
        let refusal = concat!(
            "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\n\r\n",
            r#"{"error":{"message":"This model's maximum context length is 4096 tokens. However, you requested 9000 tokens.","code":"context_length_exceeded"}}"#
        );
        let (url, count) = spawn_mock_llm(|_| refusal.to_string()).await;

        let (result, events) =
            run_prompt_observed(&url, ToolRegistry::new(), CancellationToken::new()).await;

        let error = result.expect_err("a request that cannot fit must fail visibly");
        assert!(
            error.to_string().contains("maximum context length"),
            "the provider's reason survives: {error}"
        );
        assert_eq!(
            count.load(Ordering::SeqCst),
            2,
            "one recovery attempt, then the error stands"
        );
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::ContextWindowLearned { window: 4_096, .. }
        )));
    }

    #[tokio::test]
    async fn a_non_context_provider_error_is_not_retried() {
        if !require_loopback("provider_error_not_retried") {
            return;
        }
        let (url, count) = spawn_mock_llm(|_| {
            "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\n\r\n\
             {\"error\":{\"message\":\"Invalid API key\"}}"
                .to_string()
        })
        .await;

        let (result, _events) =
            run_prompt_observed(&url, ToolRegistry::new(), CancellationToken::new()).await;

        assert!(result.unwrap_err().to_string().contains("Invalid API key"));
        assert_eq!(count.load(Ordering::SeqCst), 1, "nothing to learn here");
    }

    #[tokio::test]
    async fn stream_recovery_does_not_reexecute_completed_tools() {
        if !require_loopback("stream_recovery_completed_tools") {
            return;
        }
        let executions = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry
            .register(Box::new(RecoveryProbe(executions.clone())))
            .unwrap();
        let (url, count) = spawn_mock_llm(|attempt| match attempt {
            1 => concat!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"complete\",\"function\":{\"name\":\"probe\",\"arguments\":\"{}\"}}]}}]}\n\n",
                "data: [DONE]\n\n").to_string(),
            2 => interrupted_stream(),
            _ => sse_stream("finished"),
        }).await;
        let (result, events) = run_prompt_observed(&url, registry, CancellationToken::new()).await;
        assert_eq!(result.unwrap(), "finished");
        assert_eq!(count.load(Ordering::SeqCst), 3);
        assert_eq!(executions.load(Ordering::SeqCst), 1);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, EngineEvent::ToolResult { .. }))
                .count(),
            1
        );
    }
}

#[cfg(test)]
mod execution_continuation_tests {
    use crate::context::ExecutionContinuation;
    fn plan(status: &str) -> String {
        format!(
            r#"{{"goal":"Search","summary":"Progress","status":"{status}","steps":[{{"title":"Validate","status":"pending"}}]}}"#
        )
    }
    #[test]
    fn ordinary_answers_do_not_opt_into_continuation() {
        let mut guard = ExecutionContinuation::default();
        guard.observe("bash", true, &plan("working"));
        assert!(!guard.continue_after_text());
        guard.observe("execution_plan", false, &plan("working"));
        assert!(!guard.continue_after_text());
    }
    #[test]
    fn unfinished_work_has_no_artificial_continuation_limit() {
        let mut guard = ExecutionContinuation::default();
        guard.observe("execution_plan", true, &plan("working"));
        for _ in 0..10_000 {
            assert!(guard.continue_after_text());
        }
        guard.observe("execution_plan", true, &plan("working"));
        assert!(guard.continue_after_text());
    }
    #[test]
    fn clarification_blockers_and_completion_allow_turn_to_end() {
        for status in ["clarifying", "blocked", "complete"] {
            let mut guard = ExecutionContinuation::default();
            guard.observe("execution_plan", true, &plan("working"));
            let output = if status == "complete" {
                plan(status).replace("pending", "complete")
            } else {
                plan(status)
            };
            guard.observe("execution_plan", true, &output);
            assert!(!guard.continue_after_text(), "{status}");
        }
    }
}

/// Compaction behaviour: folding, cumulative summaries, budget pressure and
/// the explicit failure when a request cannot fit at all.
#[cfg(test)]
mod compaction_tests {
    use super::*;
    use crate::compaction::{CompactionState, SliceSummarizer};
    use ri_sdk::registry::ToolRegistry;
    use std::sync::Arc;
    use tokio::sync::{mpsc, Mutex};

    /// Summarizer that records what it was asked to fold.
    struct RecordingSummarizer {
        reply: String,
        seen: Arc<Mutex<Vec<String>>>,
        carried: Arc<Mutex<Vec<Option<String>>>>,
    }

    impl RecordingSummarizer {
        fn new(reply: &str) -> Self {
            Self {
                reply: reply.to_string(),
                seen: Arc::new(Mutex::new(Vec::new())),
                carried: Arc::new(Mutex::new(Vec::new())),
            }
        }
        fn seen(&self) -> Arc<Mutex<Vec<String>>> {
            self.seen.clone()
        }
        fn carried(&self) -> Arc<Mutex<Vec<Option<String>>>> {
            self.carried.clone()
        }
    }

    #[async_trait::async_trait]
    impl SliceSummarizer for RecordingSummarizer {
        async fn summarize(&self, previous: Option<&str>, transcript: &str) -> Result<String> {
            self.seen.lock().await.push(transcript.to_string());
            self.carried.lock().await.push(previous.map(str::to_string));
            Ok(self.reply.clone())
        }
    }

    fn engine() -> Engine {
        Engine::new(ToolRegistry::new(), ModelConfig::default())
    }

    fn system(text: &str) -> crate::api_types::ChatMessage {
        crate::api_types::ChatMessage {
            role: MessageRole::System,
            content: ContentField::text(text),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }
    }

    fn user(text: &str) -> crate::api_types::ChatMessage {
        crate::api_types::ChatMessage {
            role: MessageRole::User,
            content: ContentField::text(text),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }
    }

    fn tool(text: &str) -> crate::api_types::ChatMessage {
        crate::api_types::ChatMessage {
            role: MessageRole::Tool,
            content: ContentField::text(text),
            tool_calls: None,
            tool_call_id: Some("call-1".into()),
            reasoning_content: None,
        }
    }

    /// A round in flight: the assistant asked for a tool.
    fn assistant_with_tool_call(text: &str) -> crate::api_types::ChatMessage {
        crate::api_types::ChatMessage {
            role: MessageRole::Assistant,
            content: ContentField::text(text),
            tool_calls: Some(vec![crate::api_types::ToolCall {
                id: "call-1".into(),
                call_type: "function".into(),
                function: crate::api_types::FunctionCall {
                    name: "bash".into(),
                    arguments: r#"{"command":"cargo test"}"#.into(),
                },
            }]),
            tool_call_id: None,
            reasoning_content: None,
        }
    }

    #[tokio::test]
    async fn history_at_the_fold_point_is_folded_before_the_next_round() {
        let summarizer = RecordingSummarizer::new("SUMMARY: finished rounds");
        let seen = summarizer.seen();
        let estimator = ri_sdk::context::WordCountEstimator;
        // A 2_000-token window: 1_500 is where folding starts, 2_000 the ceiling.
        let config = ContextConfig::with_context_window(2_000);
        let mut messages = vec![system("persona")];
        for index in 0..7 {
            messages.push(user(&format!(
                "finished round {index} {}",
                "x ".repeat(200)
            )));
        }
        messages.push(user("CURRENT QUESTION"));
        let mut cache = crate::text::TokenEstimateCache::default();
        let estimate = cache.estimate_request(&estimator, &messages, &[], 256);
        assert!(
            estimate > config.auto_compact_at(),
            "this test must sit above the fold point, got {estimate}"
        );
        assert!(
            estimate < config.fold_ceiling(),
            "and below the ceiling, or it proves nothing about folding early: {estimate}"
        );

        let mut state = CompactionState::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let folded = crate::compaction::auto_compact_cached(
            &mut messages,
            &mut state,
            &[],
            &config,
            256,
            &summarizer,
            &tx,
            &estimator,
            &mut cache,
        )
        .await;

        assert_eq!(
            folded,
            Some(estimate),
            "the fold reports the size it fired at"
        );
        assert_eq!(state.compactions, 1);
        assert_eq!(
            messages.last().unwrap().content.as_plain_text(),
            Some("CURRENT QUESTION"),
            "the instruction the next round is for is never folded"
        );
        assert!(messages[1]
            .content
            .as_plain_text()
            .unwrap()
            .contains("Compacted work summary"));
        assert!(
            seen.lock().await[0].contains("finished round 0"),
            "the finished trail went to the summariser"
        );
        let mut reasons = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let EngineEvent::ContextCompacted { reason, .. } = event {
                reasons.push(reason);
            }
        }
        assert_eq!(reasons.len(), 1, "one fold, one event: {reasons:?}");
        assert!(
            reasons[0].contains("automatic compaction") && reasons[0].contains('%'),
            "the fold says why it happened and how full the window was: {reasons:?}"
        );
    }

    #[tokio::test]
    async fn history_below_the_fold_point_is_left_alone() {
        // Three quarters is the trigger, not a suggestion: a request that still
        // has headroom must not cost a summary request.
        let summarizer = RecordingSummarizer::new("SUMMARY");
        let seen = summarizer.seen();
        let estimator = ri_sdk::context::WordCountEstimator;
        let config = ContextConfig::with_context_window(20_000);
        let mut messages = vec![system("persona")];
        for index in 0..7 {
            messages.push(user(&format!(
                "finished round {index} {}",
                "x ".repeat(200)
            )));
        }
        messages.push(user("CURRENT QUESTION"));
        let before = messages.len();
        let mut cache = crate::text::TokenEstimateCache::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let folded = crate::compaction::auto_compact_cached(
            &mut messages,
            &mut CompactionState::default(),
            &[],
            &config,
            256,
            &summarizer,
            &tx,
            &estimator,
            &mut cache,
        )
        .await;

        assert_eq!(folded, None);
        assert_eq!(messages.len(), before, "history is untouched");
        assert!(
            seen.lock().await.is_empty(),
            "no summary request is made below the fold point"
        );
        assert!(rx.try_recv().is_err(), "and nothing is announced");
    }

    #[tokio::test]
    async fn an_oversized_live_round_is_not_summarised_again() {
        // A round can be over the fold point on its own — one huge tool result
        // is enough. There is no finished work left to fold, so the automatic
        // fold makes no request and leaves the verdict to the ceiling check.
        let summarizer = RecordingSummarizer::new("SUMMARY");
        let seen = summarizer.seen();
        let estimator = ri_sdk::context::WordCountEstimator;
        let config = ContextConfig::with_context_window(2_000);
        let mut state = CompactionState {
            summary: Some("earlier work".into()),
            ..Default::default()
        };
        let mut messages = vec![
            system("persona"),
            crate::compaction::summary_message("earlier work"),
            assistant_with_tool_call("reading the thing"),
            tool(&format!("huge {}", "x ".repeat(3_000))),
        ];
        let mut cache = crate::text::TokenEstimateCache::default();
        let estimate = cache.estimate_request(&estimator, &messages, &[], 256);
        assert!(
            estimate > config.fold_ceiling(),
            "the live round alone must be over the window for this to be the case: {estimate}"
        );

        let (tx, _rx) = mpsc::unbounded_channel();
        let folded = crate::compaction::auto_compact_cached(
            &mut messages,
            &mut state,
            &[],
            &config,
            256,
            &summarizer,
            &tx,
            &estimator,
            &mut cache,
        )
        .await;

        assert_eq!(folded, None);
        assert_eq!(state.compactions, 0);
        assert!(
            seen.lock().await.is_empty(),
            "nothing finished to fold, so no summary request is made"
        );
    }

    #[tokio::test]
    async fn folding_replaces_the_slice_with_one_summary_message() {
        let _engine = engine();
        let summarizer = RecordingSummarizer::new("SUMMARY: step one shipped");
        let seen = summarizer.seen();
        let mut messages = vec![
            system("persona"),
            user("TASK-ALPHA: do the thing"),
            crate::api_types::ChatMessage {
                role: MessageRole::Assistant,
                content: ContentField::text("on it"),
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
            tool("ran cargo test"),
        ];
        let mut state = CompactionState::default();
        let (tx, mut rx) = mpsc::unbounded_channel();

        let summary = crate::compaction::compact(
            &mut messages,
            &mut state,
            4,
            "completed: step one",
            &summarizer,
            &tx,
            &ri_sdk::context::WordCountEstimator,
            0,
        )
        .await;

        assert_eq!(summary.as_deref(), Some("SUMMARY: step one shipped"));
        assert_eq!(messages.len(), 2, "system + summary only");
        assert_eq!(messages[0].content.as_plain_text(), Some("persona"));
        let folded_message = messages[1].content.as_plain_text().unwrap();
        assert!(folded_message.contains("SUMMARY: step one shipped"));
        assert!(folded_message.contains("Compacted work summary"));
        assert_eq!(state.summary_slot(), 2);

        // Everything that was released was handed to the summarizer first.
        let seen = seen.lock().await;
        assert!(seen[0].contains("TASK-ALPHA"));
        assert!(seen[0].contains("ran cargo test"));

        let event = rx.try_recv().expect("compaction event");
        match event {
            EngineEvent::ContextCompacted {
                summary,
                folded_messages,
                reason,
                ..
            } => {
                assert_eq!(summary, "SUMMARY: step one shipped");
                assert_eq!(folded_messages, 3);
                assert_eq!(reason, "completed: step one");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn second_fold_is_cumulative() {
        let _engine = engine();
        let summarizer = RecordingSummarizer::new("SUMMARY-ONE");
        let seen = summarizer.seen();
        let mut messages = vec![system("persona"), user("first task"), tool("first result")];
        let mut state = CompactionState::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        let end = messages.len();
        crate::compaction::compact(
            &mut messages,
            &mut state,
            end,
            "completed: one",
            &summarizer,
            &tx,
            &ri_sdk::context::WordCountEstimator,
            0,
        )
        .await
        .expect("first fold");

        messages.push(user("second task"));
        messages.push(tool("second result"));
        let end = messages.len();
        crate::compaction::compact(
            &mut messages,
            &mut state,
            end,
            "completed: two",
            &summarizer,
            &tx,
            &ri_sdk::context::WordCountEstimator,
            0,
        )
        .await
        .expect("second fold");

        assert_eq!(messages.len(), 2);
        assert_eq!(state.compactions, 2);
        let seen = seen.lock().await;
        assert_eq!(seen.len(), 2);
        assert!(
            !seen[1].contains("first task"),
            "the first slice is represented by the running summary, not re-folded"
        );
        assert!(seen[1].contains("second task"));
    }

    #[tokio::test]
    async fn a_slice_larger_than_one_pass_folds_in_sequence() {
        let summarizer = RecordingSummarizer::new("SUMMARY");
        let seen = summarizer.seen();
        let carried = summarizer.carried();
        let estimator = ri_sdk::context::WordCountEstimator;
        let slice: Vec<_> = (0..12)
            .map(|index| user(&format!("note{index} {}", "x ".repeat(30))))
            .collect();

        let summary = crate::compaction::summarize_slice(&slice, None, &summarizer, &estimator, 40)
            .await
            .expect("multi-pass fold");

        assert_eq!(summary, "SUMMARY");
        let seen = seen.lock().await;
        assert!(
            seen.len() > 1,
            "a window smaller than the slice must fold in passes, got {}",
            seen.len()
        );
        for index in 0..12 {
            assert!(
                seen.iter()
                    .any(|pass| pass.contains(&format!("note{index} "))),
                "message {index} was never folded: nothing may be dropped to fit"
            );
        }
        let carried = carried.lock().await;
        assert_eq!(carried[0], None, "the first pass starts from no summary");
        assert!(
            carried[1..]
                .iter()
                .all(|previous| previous.as_deref() == Some("SUMMARY")),
            "each later pass carries the summary so far: {carried:?}"
        );
    }

    #[tokio::test]
    async fn window_pressure_folds_the_oldest_rounds_instead_of_dropping_them() {
        let _engine = engine();
        let summarizer = RecordingSummarizer::new("SUMMARY");
        let mut messages = vec![system("persona")];
        for index in 0..40 {
            messages.push(user(&format!("round {index} {}", "x ".repeat(200))));
        }
        messages.push(user("CURRENT QUESTION"));
        let mut state = CompactionState::default();
        let (tx, mut rx) = mpsc::unbounded_channel();

        let result = crate::compaction::enforce_budget(
            &mut messages,
            &mut state,
            &[],
            &ContextConfig::with_context_window(2_000),
            256,
            &summarizer,
            &tx,
            &ri_sdk::context::WordCountEstimator,
        )
        .await;

        assert!(result.is_ok(), "folding must fit the request: {result:?}");
        assert!(state.compactions >= 1);
        assert_eq!(
            messages.last().unwrap().content.as_plain_text(),
            Some("CURRENT QUESTION"),
            "the live tail survives"
        );
        assert!(messages[1]
            .content
            .as_plain_text()
            .unwrap()
            .contains("Compacted work summary"));
        let mut kept = None;
        while let Ok(event) = rx.try_recv() {
            if let EngineEvent::ContextCompacted {
                reason,
                kept_messages,
                ..
            } = event
            {
                assert!(reason.contains("pressure"));
                kept = Some(kept_messages);
            }
        }
        assert_eq!(
            kept,
            Some(1),
            "the live prompt must be reported as kept, so the boundary stays exact"
        );
    }

    fn outcome(success: bool) -> ToolExecOutcome {
        ToolExecOutcome {
            output: "ok".into(),
            success,
            image_attachments: Vec::new(),
        }
    }

    fn pending(name: &str, args: &str) -> PendingToolCall {
        PendingToolCall {
            call_id: "call-1".into(),
            tool_name: name.into(),
            args: ri_sdk::extension::ToolArguments::new(args),
        }
    }

    fn checklist(step: &str) -> String {
        let plan = ri_sdk::execution::ExecutionPlan {
            goal: "ship it".into(),
            status: ri_sdk::execution::ExecutionStatus::Working,
            summary: "working".into(),
            steps: vec![
                ri_sdk::execution::ExecutionStep {
                    title: "step one".into(),
                    status: step_status(step),
                },
                ri_sdk::execution::ExecutionStep {
                    title: "step two".into(),
                    status: ri_sdk::execution::StepStatus::Pending,
                },
            ],
        };
        serde_json::to_string(&plan).unwrap()
    }

    fn step_status(value: &str) -> ri_sdk::execution::StepStatus {
        match value {
            "complete" => ri_sdk::execution::StepStatus::Complete,
            "in_progress" => ri_sdk::execution::StepStatus::InProgress,
            other => panic!("unknown step status {other}"),
        }
    }

    #[test]
    fn a_completed_checklist_step_is_the_only_trigger() {
        let mut state = CompactionState::default();

        // An unfinished step, or any other tool, does not fold anything.
        assert!(crate::prompt_run::completed_steps(
            &mut state,
            &[pending("execution_plan", &checklist("in_progress"))],
            &[outcome(true)],
        )
        .is_empty());
        assert!(crate::prompt_run::completed_steps(
            &mut state,
            &[pending("bash", "{\"command\":\"ls\"}")],
            &[outcome(true)],
        )
        .is_empty());
        // A failed checklist call is not progress either.
        assert!(crate::prompt_run::completed_steps(
            &mut state,
            &[pending("execution_plan", &checklist("complete"))],
            &[outcome(false)],
        )
        .is_empty());

        // The transition to complete folds, and only once.
        assert_eq!(
            crate::prompt_run::completed_steps(
                &mut state,
                &[pending("execution_plan", &checklist("complete"))],
                &[outcome(true)],
            ),
            vec!["step one".to_string()]
        );
        assert!(crate::prompt_run::completed_steps(
            &mut state,
            &[pending("execution_plan", &checklist("complete"))],
            &[outcome(true)],
        )
        .is_empty());
    }

    #[test]
    fn the_plan_survives_a_turn_boundary() {
        let state = CompactionState::default();
        // Nothing published in this turn: the engine starts from the history.
        assert!(state.last_plan.is_none());
        let history_plan = checklist("complete");
        assert_eq!(
            crate::compaction::newly_completed(
                None,
                &crate::compaction::plan_from_arguments(&history_plan).unwrap()
            ),
            vec!["step one".to_string()]
        );
    }

    fn require_loopback(test: &str) -> bool {
        match std::net::TcpListener::bind("127.0.0.1:0") {
            Ok(listener) => {
                drop(listener);
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("skipping {test}: loopback unavailable: {error}");
                false
            }
            Err(error) => panic!("could not verify loopback: {error}"),
        }
    }

    struct ChecklistStub;

    #[async_trait::async_trait]
    impl ri_sdk::extension::Extension for ChecklistStub {
        fn is_available(&self) -> bool {
            true
        }
        fn name(&self) -> &str {
            "execution_plan"
        }
        fn manifest(&self) -> ri_sdk::extension::ToolManifest {
            ri_sdk::extension::ToolManifest {
                name: self.name().into(),
                description: "checklist".into(),
                parameters: schemars::schema_for!(ri_sdk::execution::ExecutionPlan),
            }
        }
        async fn execute(
            &self,
            args: ri_sdk::extension::ToolArguments,
            _ctx: &ri_sdk::extension::ToolContext,
        ) -> Result<ri_sdk::extension::ToolResult> {
            Ok(ri_sdk::extension::ToolResult::success(
                args.as_str().to_string(),
            ))
        }
    }

    fn sse_tool_call(name: &str, arguments: &str) -> String {
        let delta = format!(
            "{{\"tool_calls\":[{{\"index\":0,\"id\":\"call-1\",\"function\":{{\"name\":{},\"arguments\":{}}}}}]}}",
            serde_json::to_string(name).unwrap(),
            serde_json::to_string(arguments).unwrap()
        );
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n\
             data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{{\"index\":0,\"delta\":{delta},\"finish_reason\":null}}]}}\r\n\r\n\
             data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\r\n\r\n\
             data: [DONE]\r\n\r\n"
        )
    }

    fn sse_content(content: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n\
             data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}},\"finish_reason\":null}}]}}\r\n\r\n\
             data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\r\n\r\n\
             data: [DONE]\r\n\r\n",
            serde_json::to_string(content).unwrap()
        )
    }

    /// Serve canned replies on loopback and record every POST body.
    async fn spawn_llm(
        responder: impl Fn(usize) -> String + Send + Sync + 'static,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_task = recorded.clone();
        let responder = Arc::new(responder);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let responder = responder.clone();
                let recorded = recorded_task.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let mut header_end = None;
                    let mut body_len = 0usize;
                    loop {
                        let n = match sock.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&chunk[..n]);
                        if header_end.is_none() {
                            if let Some(pos) =
                                buf.windows(4).position(|window| window == b"\r\n\r\n")
                            {
                                header_end = Some(pos + 4);
                                let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                                body_len = head
                                    .lines()
                                    .find_map(|line| line.strip_prefix("content-length:"))
                                    .and_then(|value| value.trim().parse::<usize>().ok())
                                    .unwrap_or(0);
                            }
                        }
                        if let Some(end) = header_end {
                            if buf.len() >= end + body_len {
                                break;
                            }
                        }
                    }
                    if !buf.starts_with(b"POST") {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                            .await;
                        let _ = sock.shutdown().await;
                        return;
                    }
                    let body = header_end
                        .map(|end| String::from_utf8_lossy(&buf[end.min(buf.len())..]).to_string())
                        .unwrap_or_default();
                    let index = {
                        let mut bodies = recorded.lock().await;
                        bodies.push(body);
                        bodies.len()
                    };
                    let _ = sock.write_all(responder(index).as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (format!("http://{addr}/v1"), recorded)
    }

    async fn run_loop(
        api_url: &str,
        history: Vec<ri_sdk::session::ChatMessageWrapper>,
        summarizer: Box<dyn SliceSummarizer>,
    ) -> (Result<String>, Vec<EngineEvent>) {
        // The window a real turn runs against, so an ordinary turn never folds.
        run_loop_windowed(api_url, history, summarizer, 128_000, 512).await
    }

    async fn run_loop_windowed(
        api_url: &str,
        history: Vec<ri_sdk::session::ChatMessageWrapper>,
        summarizer: Box<dyn SliceSummarizer>,
        window: usize,
        max_tokens: u32,
    ) -> (Result<String>, Vec<EngineEvent>) {
        let mut registry = ToolRegistry::new();
        let _ = registry.register(Box::new(ChecklistStub));
        let workspace = tempfile::tempdir().expect("workspace");
        let engine = Engine::new(
            registry,
            ModelConfig {
                api_url: api_url.to_string(),
                model: "mock-model".to_string(),
                ..Default::default()
            },
        );
        let (event_tx, mut rx) = mpsc::unbounded_channel();
        // The tool loop keeps prompting while the checklist says `working`, so a
        // mock that never publishes a terminal checklist would spin forever.
        // Fail fast instead of hanging the suite when that regresses.
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            engine.process_prompt(PromptExecutionRequest {
                prompt: "continue".into(),
                history,
                compacted_summary: None,
                summarizer_override: Some(summarizer),
                context_override: Some(ContextConfig::with_context_window(window)),
                api_key: None,
                model_override: None,
                provider_override: None,
                persona_prompt: Some("be brief".into()),
                api_url_override: None,
                api_key_override: None,
                max_tokens_override: Some(max_tokens),
                attachments: None,
                supports_vision: false,
                session_id: None,
                thinking_level: None,
                working_dir: workspace.path().to_path_buf(),
                event_tx,
                cancel_token: CancellationToken::new(),
                steer_rx: None,
            }),
        )
        .await
        .expect("the turn must terminate: the tool loop kept auto-continuing");
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        (result, events)
    }

    fn plan_args(step: &str) -> String {
        plan_args_with(step, ri_sdk::execution::ExecutionStatus::Working)
    }

    /// The same checklist, no longer `working`: the tool loop stops
    /// auto-continuing, so the turn can end on the next text reply.
    fn settled_plan_args(step: &str) -> String {
        plan_args_with(step, ri_sdk::execution::ExecutionStatus::Clarifying)
    }

    fn plan_args_with(step: &str, status: ri_sdk::execution::ExecutionStatus) -> String {
        let plan = ri_sdk::execution::ExecutionPlan {
            goal: "ship compaction".into(),
            status,
            summary: "working".into(),
            steps: vec![
                ri_sdk::execution::ExecutionStep {
                    title: "step one".into(),
                    status: step_status(step),
                },
                ri_sdk::execution::ExecutionStep {
                    title: "step two".into(),
                    status: ri_sdk::execution::StepStatus::Pending,
                },
            ],
        };
        serde_json::to_string(&plan).unwrap()
    }

    #[tokio::test]
    async fn a_turn_over_the_fold_point_compacts_before_its_first_request() {
        if !require_loopback("a_turn_over_the_fold_point_compacts_before_its_first_request") {
            return;
        }
        let (url, bodies) = spawn_llm(|_| sse_content("done")).await;
        // Past the fold point of a 4_000-token window whatever the tokenizer
        // says: this test is about *when* the fold happens, not about counting.
        let history: Vec<_> = (0..20)
            .map(|index| {
                ri_sdk::session::ChatMessageWrapper::user(&format!(
                    "ROUND-{index} {}",
                    "x ".repeat(400)
                ))
            })
            .collect();
        let (result, events) = run_loop_windowed(
            &url,
            history,
            Box::new(RecordingSummarizer::new("SUMMARY-AUTO")),
            4_000,
            512,
        )
        .await;

        assert_eq!(result.unwrap(), "done", "the turn still answers");
        assert!(
            events.iter().any(|event| matches!(
                event,
                EngineEvent::ContextCompacted { reason, .. }
                    if reason.contains("automatic compaction")
            )),
            "the fold taken before the ceiling check is the automatic one: {events:?}"
        );
        let bodies = bodies.lock().await;
        assert!(
            bodies[0].contains("SUMMARY-AUTO"),
            "the very first request already carries the summary"
        );
        assert!(
            !bodies[0].contains("ROUND-0"),
            "and not the transcript it replaced"
        );
    }

    #[tokio::test]
    async fn the_tool_loop_compacts_after_a_finished_step() {
        if !require_loopback("the_tool_loop_compacts_after_a_finished_step") {
            return;
        }
        let (url, bodies) = spawn_llm(|index| match index {
            1 => sse_tool_call("execution_plan", &plan_args("complete")),
            2 => sse_tool_call("execution_plan", &settled_plan_args("complete")),
            _ => sse_content("done"),
        })
        .await;
        let history = vec![
            ri_sdk::session::ChatMessageWrapper::user("TASK-ALPHA: refactor the thing"),
            ri_sdk::session::ChatMessageWrapper::assistant("working on it"),
        ];

        let (result, events) = run_loop(
            &url,
            history,
            Box::new(RecordingSummarizer::new("SUMMARY-MARKER: step one done")),
        )
        .await;
        assert_eq!(result.unwrap(), "done");

        let second_request = {
            let bodies = bodies.lock().await;
            assert!(bodies.len() >= 2, "tool round then follow-up");
            bodies[1].clone()
        };
        assert!(
            second_request.contains("SUMMARY-MARKER"),
            "the summary must be in the next request"
        );
        assert!(
            !second_request.contains("TASK-ALPHA"),
            "the folded transcript must not be re-sent"
        );
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::ContextCompacted { reason, .. } if reason.contains("step one")
        )));
    }

    #[tokio::test]
    async fn the_tool_loop_keeps_history_when_no_step_finishes() {
        if !require_loopback("the_tool_loop_keeps_history_when_no_step_finishes") {
            return;
        }
        let (url, bodies) = spawn_llm(|index| match index {
            1 => sse_tool_call("execution_plan", &plan_args("in_progress")),
            2 => sse_tool_call("execution_plan", &settled_plan_args("in_progress")),
            _ => sse_content("done"),
        })
        .await;
        let history = vec![ri_sdk::session::ChatMessageWrapper::user(
            "TASK-BETA: keep me",
        )];

        let (result, events) = run_loop(
            &url,
            history,
            Box::new(RecordingSummarizer::new("SUMMARY-MARKER")),
        )
        .await;
        assert_eq!(result.unwrap(), "done");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, EngineEvent::ContextCompacted { .. })),
            "no step finished, nothing may be folded"
        );
        let bodies = bodies.lock().await;
        assert!(bodies[1].contains("TASK-BETA"));
        assert!(!bodies[1].contains("SUMMARY-MARKER"));
    }

    #[tokio::test]
    async fn an_unfittable_request_is_refused_not_truncated() {
        let _engine = engine();
        let summarizer = RecordingSummarizer::new("SUMMARY");
        let mut messages = vec![system("persona"), user(&"x ".repeat(20_000))];
        let mut state = CompactionState::default();
        let (tx, mut rx) = mpsc::unbounded_channel();

        let error = crate::compaction::enforce_budget(
            &mut messages,
            &mut state,
            &[],
            &ContextConfig::with_context_window(2_000),
            256,
            &summarizer,
            &tx,
            &ri_sdk::context::WordCountEstimator,
        )
        .await
        .expect_err("a prompt larger than the window must be refused");

        assert!(
            error.to_string().contains("larger-context model"),
            "the error must be actionable: {error}"
        );
        assert_eq!(
            messages.len(),
            2,
            "nothing is silently removed when the request cannot fit"
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(EngineEvent::ContextOverflow {
                context_window: 2_000,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn an_unknown_window_is_sent_not_refused() {
        let _engine = engine();
        let summarizer = RecordingSummarizer::new("SUMMARY");
        // The same oversized prompt that a known 2000-token window refuses must
        // go out untouched when the model publishes no window: only the
        // provider knows its real limit, and a guessed one dead-ends the turn.
        let mut messages = vec![system("persona"), user(&"x ".repeat(20_000))];
        let before = messages.clone();
        let mut state = CompactionState::default();
        let (tx, mut rx) = mpsc::unbounded_channel();

        crate::compaction::enforce_budget(
            &mut messages,
            &mut state,
            &[],
            &ContextConfig::default(),
            256,
            &summarizer,
            &tx,
            &ri_sdk::context::WordCountEstimator,
        )
        .await
        .expect("an unknown window must not block the request");

        assert_eq!(
            messages.len(),
            before.len(),
            "a request under the fold ceiling is sent as-is"
        );
        assert_eq!(state.compactions, 0);
        assert!(
            rx.try_recv().is_err(),
            "an unknown window must not report an overflow it cannot measure"
        );
    }

    #[tokio::test]
    async fn an_unknown_window_still_folds_before_the_transcript_runs_away() {
        let _engine = engine();
        let summarizer = RecordingSummarizer::new("SUMMARY");
        // An unknown window used to mean *no* ceiling at all, so a long session
        // grew until the provider rejected a request of several million tokens
        // and the turn dead-ended. Past the fallback ceiling history folds.
        let mut messages = vec![system("persona")];
        for index in 0..40 {
            messages.push(user(&format!("round {index} {}", "x ".repeat(7_000))));
        }
        messages.push(user("CURRENT QUESTION"));
        let mut state = CompactionState::default();
        let (tx, mut rx) = mpsc::unbounded_channel();

        let result = crate::compaction::enforce_budget(
            &mut messages,
            &mut state,
            &[],
            &ContextConfig::default(),
            256,
            &summarizer,
            &tx,
            &ri_sdk::context::WordCountEstimator,
        )
        .await;

        assert!(
            result.is_ok(),
            "an unknown window never refuses: {result:?}"
        );
        assert!(
            state.compactions >= 1,
            "a request past the fallback ceiling must fold, not grow"
        );
        assert_eq!(
            messages.last().unwrap().content.as_plain_text(),
            Some("CURRENT QUESTION"),
            "the instruction survives the fold"
        );
        assert!(messages[1]
            .content
            .as_plain_text()
            .unwrap()
            .contains("Compacted work summary"));
        while let Ok(event) = rx.try_recv() {
            assert!(
                !matches!(event, EngineEvent::ContextOverflow { .. }),
                "folding under an unknown window is not an overflow"
            );
        }
    }

    #[tokio::test]
    async fn a_provider_refusal_teaches_the_window_and_folds_to_fit() {
        let _engine = engine();
        let summarizer = RecordingSummarizer::new("SUMMARY: earlier work");
        let seen = summarizer.seen();
        // The request the provider refused: foldable history plus the live
        // instruction. ri knew no window for this model until the refusal.
        let mut messages = vec![
            system("persona"),
            user("TASK-ALPHA: earlier work"),
            tool("ran cargo test"),
            user("the real question"),
        ];
        let mut state = CompactionState::default();
        let mut config = ContextConfig::default();
        let mut cache = crate::text::TokenEstimateCache::default();
        let (tx, mut rx) = mpsc::unbounded_channel();

        let learned = crate::compaction::recover_from_overflow(
            &mut messages,
            &mut state,
            &[],
            &mut config,
            256,
            ri_sdk::api::ContextLengthRejection {
                window: Some(1_048_576),
                requested: Some(3_713_882),
            },
            &summarizer,
            &tx,
            &ri_sdk::context::WordCountEstimator,
            &mut cache,
        )
        .await
        .expect("recovery must fold, not fail");

        // The number the provider states is the one to persist, even though the
        // turn enforces a smaller one in this estimator's units.
        assert_eq!(learned, Some(1_048_576));
        assert!(config.is_known(), "the refusal replaces a guessed window");
        assert!(
            config.context_window <= 1_048_576,
            "the enforced ceiling cannot exceed what the provider enforces: {}",
            config.context_window
        );
        assert_eq!(
            messages.last().unwrap().content.as_plain_text(),
            Some("the real question"),
            "the instruction this request is for is kept"
        );
        assert!(seen.lock().await[0].contains("TASK-ALPHA"));
        let mut reasons = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let EngineEvent::ContextCompacted { reason, .. } = event {
                reasons.push(reason);
            }
        }
        assert!(
            reasons.iter().any(|reason| reason.contains("too long")),
            "the fold says why it happened: {reasons:?}"
        );
    }

    #[tokio::test]
    async fn a_refusal_with_no_numbers_still_folds_and_never_invents_a_window() {
        let summarizer = RecordingSummarizer::new("SUMMARY");
        let mut messages = vec![
            system("persona"),
            user("earlier work"),
            tool("output"),
            user("the real question"),
        ];
        let mut state = CompactionState::default();
        let mut config = ContextConfig::default();
        let mut cache = crate::text::TokenEstimateCache::default();
        let (tx, _rx) = mpsc::unbounded_channel();

        let learned = crate::compaction::recover_from_overflow(
            &mut messages,
            &mut state,
            &[],
            &mut config,
            256,
            ri_sdk::api::ContextLengthRejection::default(),
            &summarizer,
            &tx,
            &ri_sdk::context::WordCountEstimator,
            &mut cache,
        )
        .await
        .expect("a refusal without numbers is still recoverable");

        assert_eq!(learned, None, "no window was stated, so none is invented");
        assert!(
            !config.is_known(),
            "the model window stays unknown until a provider states it"
        );
        assert_eq!(state.compactions, 1, "the refused request is folded anyway");
    }
}
