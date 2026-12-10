pub use crate::context::messages::*;
pub use crate::prompt_run::*;

use anyhow::Result;
use ri_sdk::content::ContentField;
use ri_sdk::context::TokenEstimator;
use ri_sdk::extension::ToolContext;
use ri_sdk::protocol::TokenUsage;
use std::path::Path;

use crate::compaction::CompactionState;
use crate::context::RequestTarget;
use crate::execution::ToolExecOutcome;

#[cfg(test)]
use crate::chatgpt_impl::endpoint::{provider_endpoint_requires_key, provider_error_message};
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

    pub fn build_initial_messages(
        &self,
        system_prompt: String,
        compacted_summary: Option<String>,
        history: Vec<ri_sdk::session::ChatMessageWrapper>,
        supports_vision: bool,
        reasoning_passback: crate::context::ReasoningPassback,
    ) -> Vec<crate::api_types::ChatMessage> {
        self.context_ctx().build_initial_messages(
            system_prompt,
            compacted_summary,
            history,
            supports_vision,
            reasoning_passback,
        )
    }

    pub fn prepare_tool_context(
        &self,
        working_dir: &Path,
        attachments: Option<&[Attachment]>,
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
        target: RequestTarget<'_>,
    ) -> Result<ToolContext> {
        self.context_ctx()
            .prepare_tool_context(working_dir, attachments, event_tx, target)
    }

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

    pub fn apply_text_delta(
        accumulated: &mut String,
        text: Option<&str>,
        reasoning: bool,
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    ) {
        crate::context::apply_text_delta(accumulated, text, reasoning, event_tx)
    }

    pub fn emit_final_assistant(
        messages: &mut Vec<crate::api_types::ChatMessage>,
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
        content: &str,
        reasoning: &str,
    ) {
        crate::context::emit_final_assistant(messages, event_tx, content, reasoning)
    }

    pub fn emit_interaction_complete(
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
        usage: TokenUsage,
        model: String,
        provider: Option<String>,
        session_id: Option<String>,
    ) {
        crate::context::emit_interaction_complete(event_tx, usage, model, provider, session_id)
    }

    pub fn sanitize_tool_history(
        history: Vec<ri_sdk::session::ChatMessageWrapper>,
    ) -> Vec<ri_sdk::session::ChatMessageWrapper> {
        crate::context::sanitize_tool_history(history)
    }

    pub async fn process_prompt(&self, request: PromptExecutionRequest<'_>) -> Result<String> {
        self.run_ctx().process_prompt(request).await
    }

    pub fn resolve_api_target(
        &self,
        api_url_override: Option<&str>,
        api_key: Option<&str>,
        api_key_override: Option<&str>,
    ) -> Result<(String, Option<String>)> {
        self.run_ctx()
            .resolve_api_target(api_url_override, api_key, api_key_override)
    }

    pub fn ensure_not_cancelled(
        cancel_token: &tokio_util::sync::CancellationToken,
        event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
        context: &str,
    ) -> Result<()> {
        crate::prompt_run::ensure_not_cancelled(cancel_token, event_tx, context)
    }

    pub fn context_estimator() -> Box<dyn TokenEstimator> {
        crate::prompt_run::context_estimator()
    }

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
}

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

    #[tokio::test]
    async fn empty_response_retries_once_then_completes() {
        if !require_loopback("empty_response_retries_once_then_completes") {
            return;
        }
        let (url, count) = spawn_mock_llm(|i| {
            if i == 1 {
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
    use crate::context::{ChecklistClaim, ExecutionContinuation};
    fn plan(status: &str) -> String {
        format!(
            r#"{{"goal":"Search","summary":"Progress","status":"{status}","steps":[{{"title":"Validate","status":"pending"}}]}}"#
        )
    }
    #[test]
    fn ordinary_answers_do_not_opt_into_continuation() {
        let mut guard = ExecutionContinuation::default();
        guard.observe("bash", true, &plan("working"));
        assert_eq!(guard.claim(), ChecklistClaim::Released);
        guard.observe("execution_plan", false, &plan("working"));
        assert_eq!(guard.claim(), ChecklistClaim::Released);
    }
    #[test]
    fn unfinished_work_has_no_artificial_continuation_limit() {
        let mut guard = ExecutionContinuation::default();
        guard.observe("execution_plan", true, &plan("working"));
        for _ in 0..10_000 {
            assert_eq!(guard.claim(), ChecklistClaim::Working);
        }
        guard.observe("execution_plan", true, &plan("working"));
        assert_eq!(guard.claim(), ChecklistClaim::Working);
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
            assert_eq!(guard.claim(), ChecklistClaim::Released, "{status}");
        }
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;
    use crate::compaction::{CompactionState, SliceSummarizer};
    use ri_sdk::registry::ToolRegistry;
    use std::sync::Arc;
    use tokio::sync::{mpsc, Mutex};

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

    fn compaction_cx<'a>(
        messages: &'a mut Vec<crate::api_types::ChatMessage>,
        state: &'a mut CompactionState,
        config: &'a mut ContextConfig,
        cache: &'a mut crate::text::TokenEstimateCache,
        summarizer: &'a dyn SliceSummarizer,
        event_tx: &'a mpsc::UnboundedSender<EngineEvent>,
        reserved_output: usize,
    ) -> crate::compaction::CompactionCx<'a> {
        crate::compaction::CompactionCx {
            messages,
            state,
            tools: &[],
            config,
            reserved_output,
            summarizer,
            event_tx,
            estimator: &ri_sdk::context::WordCountEstimator,
            cache,
        }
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
        let mut config = ContextConfig::default();
        let mut cache = crate::text::TokenEstimateCache::default();
        let (tx, mut rx) = mpsc::unbounded_channel();

        let mut cx = compaction_cx(
            &mut messages,
            &mut state,
            &mut config,
            &mut cache,
            &summarizer,
            &tx,
            0,
        );
        let summary = crate::compaction::compact(
            &mut cx,
            4,
            "completed: step one",
            ri_sdk::context::FoldBudget {
                pass_tokens: 4_096,
                summary_tokens: 4_096,
            },
        )
        .await;

        assert_eq!(summary.as_deref(), Some("SUMMARY: step one shipped"));
        assert_eq!(messages.len(), 2, "system + summary only");
        assert_eq!(messages[0].content.as_plain_text(), Some("persona"));
        let folded_message = messages[1].content.as_plain_text().unwrap();
        assert!(folded_message.contains("SUMMARY: step one shipped"));
        assert!(folded_message.contains("Compacted work summary"));
        assert_eq!(state.summary_slot(), 2);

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
        let mut config = ContextConfig::default();
        let mut cache = crate::text::TokenEstimateCache::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        let end = messages.len();
        let mut cx = compaction_cx(
            &mut messages,
            &mut state,
            &mut config,
            &mut cache,
            &summarizer,
            &tx,
            0,
        );
        crate::compaction::compact(
            &mut cx,
            end,
            "completed: one",
            ri_sdk::context::FoldBudget {
                pass_tokens: 4_096,
                summary_tokens: 4_096,
            },
        )
        .await
        .expect("first fold");

        messages.push(user("second task"));
        messages.push(tool("second result"));
        let end = messages.len();
        let mut cx = compaction_cx(
            &mut messages,
            &mut state,
            &mut config,
            &mut cache,
            &summarizer,
            &tx,
            0,
        );
        crate::compaction::compact(
            &mut cx,
            end,
            "completed: two",
            ri_sdk::context::FoldBudget {
                pass_tokens: 4_096,
                summary_tokens: 4_096,
            },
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

        let summary = crate::compaction::summarize_slice(
            &slice,
            None,
            &summarizer,
            &estimator,
            ri_sdk::context::FoldBudget {
                pass_tokens: 40,
                summary_tokens: 40,
            },
        )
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

        let mut config = ContextConfig::with_context_window(2_000);
        let mut cache = crate::text::TokenEstimateCache::default();
        let mut cx = compaction_cx(
            &mut messages,
            &mut state,
            &mut config,
            &mut cache,
            &summarizer,
            &tx,
            256,
        );
        let result = crate::compaction::enforce_budget(&mut cx).await;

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
        assert!(crate::prompt_run::completed_steps(
            &mut state,
            &[pending("execution_plan", &checklist("complete"))],
            &[outcome(false)],
        )
        .is_empty());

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

    fn se_body(content: &str) -> String {
        format!(
            "data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}},\"finish_reason\":null}}]}}\r\n\r\n\
             data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\r\n\r\n\
             data: [DONE]\r\n\r\n",
            serde_json::to_string(content).unwrap()
        )
    }

    fn sse_content(content: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n{}",
            se_body(content)
        )
    }

    fn http_error(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    const CONTEXT_REFUSAL: &str =
        r#"{"error":{"message":"This model's maximum context length is 8000 tokens."}}"#;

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
        run_loop_with_context(
            api_url,
            history,
            summarizer,
            ContextConfig::with_context_window(128_000),
        )
        .await
    }

    async fn run_loop_with_context(
        api_url: &str,
        history: Vec<ri_sdk::session::ChatMessageWrapper>,
        summarizer: Box<dyn SliceSummarizer>,
        context: ContextConfig,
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
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            engine.process_prompt(PromptExecutionRequest {
                prompt: "continue".into(),
                history,
                compacted_summary: None,
                summarizer_override: Some(summarizer),
                context_override: Some(context),
                api_key: None,
                model_override: None,
                provider_override: None,
                persona_prompt: Some("be brief".into()),
                api_url_override: None,
                api_key_override: None,
                max_tokens_override: Some(512),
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
    async fn a_finished_step_is_a_checkpoint_not_an_order_to_fold() {
        if !require_loopback("a_finished_step_is_a_checkpoint_not_an_order_to_fold") {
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

        assert!(
            !events.iter().any(|event| matches!(
                event,
                EngineEvent::ContextCompacted { reason, .. } if reason.contains("step one")
            )),
            "a finished step far under the window folds nothing: {events:?}"
        );
        let bodies = bodies.lock().await;
        assert!(
            bodies[1].contains("TASK-ALPHA"),
            "the raw trail stays in the request when nothing is under pressure"
        );
        assert!(
            !bodies[1].contains("SUMMARY-MARKER"),
            "no summary is produced for a transcript that never needed one"
        );
    }

    #[tokio::test]
    async fn a_finished_step_past_the_fold_point_keeps_the_live_round_verbatim() {
        if !require_loopback("a_finished_step_past_the_fold_point_keeps_the_live_round_verbatim") {
            return;
        }
        let (url, bodies) = spawn_llm(|index| match index {
            1 => sse_tool_call("execution_plan", &plan_args("complete")),
            2 => sse_tool_call("execution_plan", &settled_plan_args("complete")),
            _ => sse_content("done"),
        })
        .await;
        let filler = "loud output ".repeat(2_000);
        let history = vec![
            ri_sdk::session::ChatMessageWrapper::user(format!(
                "TASK-ALPHA: refactor the thing {filler}"
            )),
            ri_sdk::session::ChatMessageWrapper::assistant(&filler),
        ];

        let (result, events) = run_loop_with_context(
            &url,
            history,
            Box::new(RecordingSummarizer::new("SUMMARY-MARKER: step one done")),
            ContextConfig::with_context_window(12_000),
        )
        .await;
        assert_eq!(result.unwrap(), "done");

        let (folded, kept, reason, before, after) = events
            .iter()
            .find_map(|event| match event {
                EngineEvent::ContextCompacted {
                    folded_messages,
                    kept_messages,
                    reason,
                    tokens_before,
                    tokens_after,
                    ..
                } => Some((
                    *folded_messages,
                    *kept_messages,
                    reason.clone(),
                    *tokens_before,
                    *tokens_after,
                )),
                _ => None,
            })
            .expect("a transcript past the fold point must fold");
        assert!(reason.contains("step one"), "the fold says why: {reason}");
        assert!(
            folded > 0,
            "the trail behind the live round is what was folded"
        );
        assert_eq!(
            kept, 2,
            "the live round — the assistant call and its tool result — is kept verbatim"
        );
        assert!(
            after < before,
            "a fold that does not shrink the request is not worth the summary: {before} -> {after}"
        );

        let bodies = bodies.lock().await;
        assert!(
            bodies[1].contains("SUMMARY-MARKER"),
            "the summary must be in the next request"
        );
        assert!(
            !bodies[1].contains("TASK-ALPHA"),
            "the folded trail must not be re-sent"
        );
        assert!(
            bodies[1].contains("execution_plan") && bodies[1].contains("ship compaction"),
            "the live round stays verbatim: its call and the result it produced"
        );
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

        let mut config = ContextConfig::with_context_window(2_000);
        let mut cache = crate::text::TokenEstimateCache::default();
        let mut cx = compaction_cx(
            &mut messages,
            &mut state,
            &mut config,
            &mut cache,
            &summarizer,
            &tx,
            256,
        );
        let error = crate::compaction::enforce_budget(&mut cx)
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
    async fn a_refused_request_over_a_replayed_giant_result_finishes_the_turn() {
        if !require_loopback("a_refused_request_over_a_replayed_giant_result_finishes_the_turn") {
            return;
        }
        let (url, bodies) = spawn_llm(|index| {
            if index == 1 {
                http_error("400 Bad Request", CONTEXT_REFUSAL)
            } else {
                sse_content("done")
            }
        })
        .await;
        let giant = format!(
            "error: 2 tests failed\n{}MIDDLE-MARKER\n{}",
            "loud output ".repeat(1_500),
            "loud output ".repeat(1_500)
        );
        let history = vec![
            ri_sdk::session::ChatMessageWrapper::user("TASK-ALPHA: fix the build"),
            ri_sdk::session::ChatMessageWrapper::assistant("running the tests").with_tool_calls(
                vec![ri_sdk::session::ToolCallWrapper {
                    id: "call-1".into(),
                    name: "bash".into(),
                    arguments: r#"{"command":"cargo test"}"#.into(),
                }],
            ),
            ri_sdk::session::ChatMessageWrapper::tool("call-1", giant.clone()),
        ];

        let (result, events) = run_loop_with_context(
            &url,
            history,
            Box::new(RecordingSummarizer::new("SUMMARY: the build failed twice")),
            ContextConfig::default(),
        )
        .await;

        assert_eq!(
            result.as_deref().ok(),
            Some("done"),
            "the turn must finish instead of dead-ending: {result:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                EngineEvent::ContextWindowLearned { window: 8_000, .. }
            )),
            "the number the provider stated must reach the catalog: {events:?}"
        );
        let bodies = bodies.lock().await;
        assert_eq!(bodies.len(), 2, "one refusal, then one retry");
        assert!(
            bodies[1].len() < bodies[0].len(),
            "the retried request must be smaller than the refused one ({} -> {} bytes)",
            bodies[0].len(),
            bodies[1].len()
        );
        assert!(
            bodies[0].contains("MIDDLE-MARKER"),
            "sanity: the refused request carried the whole runaway result"
        );
        assert!(
            !bodies[1].contains("MIDDLE-MARKER"),
            "the middle of the runaway result must not be re-sent"
        );
    }

    #[tokio::test]
    async fn an_unknown_window_is_sent_not_refused() {
        let _engine = engine();
        let summarizer = RecordingSummarizer::new("SUMMARY");
        let mut messages = vec![system("persona"), user(&"x ".repeat(20_000))];
        let before = messages.clone();
        let mut state = CompactionState::default();
        let (tx, mut rx) = mpsc::unbounded_channel();

        let mut config = ContextConfig::default();
        let mut cache = crate::text::TokenEstimateCache::default();
        let mut cx = compaction_cx(
            &mut messages,
            &mut state,
            &mut config,
            &mut cache,
            &summarizer,
            &tx,
            256,
        );
        crate::compaction::enforce_budget(&mut cx)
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
        let mut messages = vec![system("persona")];
        for index in 0..40 {
            messages.push(user(&format!("round {index} {}", "x ".repeat(7_000))));
        }
        messages.push(user("CURRENT QUESTION"));
        let mut state = CompactionState::default();
        let (tx, mut rx) = mpsc::unbounded_channel();

        let mut config = ContextConfig::default();
        let mut cache = crate::text::TokenEstimateCache::default();
        let mut cx = compaction_cx(
            &mut messages,
            &mut state,
            &mut config,
            &mut cache,
            &summarizer,
            &tx,
            256,
        );
        let result = crate::compaction::enforce_budget(&mut cx).await;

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

        let mut cx = compaction_cx(
            &mut messages,
            &mut state,
            &mut config,
            &mut cache,
            &summarizer,
            &tx,
            256,
        );
        let learned = crate::compaction::recover_from_overflow(
            &mut cx,
            ri_sdk::api::ContextLengthRejection {
                window: Some(1_048_576),
                requested: Some(3_713_882),
            },
        )
        .await
        .expect("recovery must fold, not fail");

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

        let mut cx = compaction_cx(
            &mut messages,
            &mut state,
            &mut config,
            &mut cache,
            &summarizer,
            &tx,
            256,
        );
        let learned = crate::compaction::recover_from_overflow(
            &mut cx,
            ri_sdk::api::ContextLengthRejection::default(),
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

    struct ScriptedProvider {
        seen: Arc<Mutex<Vec<crate::api_types::ChatCompletionRequest>>>,
        ster: mpsc::UnboundedSender<String>,
    }

    #[async_trait::async_trait]
    impl crate::chatgpt_impl::transport::ChatTransport for ScriptedProvider {
        async fn send(
            &self,
            _target: crate::chatgpt_impl::transport::ChatTarget<'_>,
            body: &crate::api_types::ChatCompletionRequest,
            _event_tx: &mpsc::UnboundedSender<EngineEvent>,
            _cancel_token: &CancellationToken,
        ) -> Result<crate::chatgpt_impl::transport::ProviderReply> {
            let index = {
                let mut seen = self.seen.lock().await;
                seen.push(body.clone());
                seen.len()
            };
            let content = match index {
                1 => {
                    self.ster
                        .send("TELL-ALPHA: take the other route".to_string())
                        .unwrap();
                    "first answer"
                }
                _ => "second answer",
            };
            Ok(crate::chatgpt_impl::transport::ProviderReply {
                chatgpt: None,
                frames: Box::pin(futures::stream::once(async move {
                    Ok(bytes::Bytes::from(se_body(content)))
                })),
            })
        }
    }

    async fn run_with_scripted_provider(
        seen: Arc<Mutex<Vec<crate::api_types::ChatCompletionRequest>>>,
        ster: mpsc::UnboundedSender<String>,
        steer_rx: &mut mpsc::UnboundedReceiver<String>,
    ) -> (Result<String>, Vec<EngineEvent>) {
        let workspace = tempfile::tempdir().expect("workspace");
        let engine = Engine::with_transport(
            ToolRegistry::new(),
            ModelConfig {
                api_url: "http://127.0.0.1:1/v1".to_string(),
                model: "mock-model".to_string(),
                ..Default::default()
            },
            Arc::new(ScriptedProvider { seen, ster }),
        );
        let (event_tx, mut rx) = mpsc::unbounded_channel();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            engine.process_prompt(PromptExecutionRequest {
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
                cancel_token: CancellationToken::new(),
                steer_rx: Some(steer_rx),
            }),
        )
        .await
        .expect("a ster must not dead-end the turn");
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        (result, events)
    }

    #[tokio::test]
    async fn a_ster_landing_on_a_text_turn_asks_the_provider_again() {
        let (ster_tx, mut steer_rx) = mpsc::unbounded_channel();
        let seen: Arc<Mutex<Vec<crate::api_types::ChatCompletionRequest>>> =
            Arc::new(Mutex::new(Vec::new()));

        let (result, events) =
            run_with_scripted_provider(seen.clone(), ster_tx, &mut steer_rx).await;

        assert_eq!(
            result.as_deref().ok(),
            Some("second answer"),
            "the stered turn must be the one that answers: {result:?}"
        );
        let seen = seen.lock().await;
        assert_eq!(
            seen.len(),
            2,
            "a ster that lands on a text turn must ask the provider again"
        );
        let second = seen[1].messages.last().expect("the ster is the message");
        assert_eq!(
            second.content.as_plain_text(),
            Some("TELL-ALPHA: take the other route"),
            "the second request must carry the ster"
        );
        assert!(
            seen[1].messages.iter().any(|message| message
                .content
                .as_plain_text()
                .is_some_and(|text| text == "first answer")),
            "the turn the user stered stays in the transcript"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                EngineEvent::UserMessage { content } if content == "TELL-ALPHA: take the other route"
            )),
            "the ster must reach the desktop as a user message: {events:?}"
        );
    }
}
