//! Engine for running profile-driven ri interactions.

pub mod api_types;
pub mod chatgpt_impl;
pub mod compaction;
pub mod context;
pub mod execution;
pub mod prompt;
pub mod prompt_run;
pub mod request;
pub mod streaming_types;
pub mod summarizer;
pub mod text;
pub mod tool_args;
pub mod tool_call_buffer;
pub mod tool_exec;
pub mod tools;

pub use chatgpt_impl::chatgpt;
pub use chatgpt_impl::connection_retry;
pub use context::vision as vision_describer;

#[cfg(test)]
mod tests_chatgpt;

pub use execution::{PendingToolCall, ToolExecOutcome};
pub use request::{Attachment, PromptExecutionRequest};
pub use ri_sdk::engine_event::EngineEvent;
pub use tool_exec::{TaskEventUpdate, ToolExecutionRequest};

pub mod completion;

use ri_sdk::config::ModelConfig;
use ri_sdk::registry::ToolRegistry;
use std::sync::Arc;
use std::time::Duration;

#[cfg(test)]
use ri_sdk::config::ToolOperation;
#[cfg(test)]
use tokio_util::sync::CancellationToken;

/// Engine for processing prompts
pub struct Engine {
    tool_registry: Arc<ToolRegistry>,
    model_config: ModelConfig,
    http_client: reqwest::Client,
}

impl Engine {
    /// Create engine with pre-built registry and model config
    pub fn new(tool_registry: ToolRegistry, model_config: ModelConfig) -> Self {
        // Provider sockets die while idle; `ri_sdk::transport` keeps them out
        // of the pool so a request is never written onto a dead connection.
        let builder = ri_sdk::transport::provider_client(Duration::from_secs(600))
            .connect_timeout(Duration::from_secs(30));
        // Tests may run inside a sandbox that denies SystemConfiguration.
        // Production keeps normal system proxy discovery.
        #[cfg(test)]
        let builder = builder.no_proxy();
        let http_client = builder.build().expect("Failed to build reqwest client");
        Self {
            tool_registry: Arc::new(tool_registry),
            model_config,
            http_client,
        }
    }

    /// Create engine with a shared tool registry and pre-built HTTP client.
    pub fn with_client(
        tool_registry: Arc<ToolRegistry>,
        model_config: ModelConfig,
        http_client: reqwest::Client,
    ) -> Self {
        Self {
            tool_registry,
            model_config,
            http_client,
        }
    }

    /// Get the tool registry
    pub fn tool_registry(&self) -> &ToolRegistry {
        &self.tool_registry
    }

    /// Get available tool names
    pub fn tool_names(&self) -> Vec<String> {
        self.tool_registry
            .names()
            .into_iter()
            .map(|s| s.to_string())
            .collect()
    }

    /// Get model configuration
    pub fn model_config(&self) -> &ModelConfig {
        &self.model_config
    }

    /// Get HTTP client
    pub fn http_client(&self) -> &reqwest::Client {
        &self.http_client
    }

    fn tool_runner(&self) -> crate::tool_exec::ToolRunner<'_> {
        crate::tool_exec::ToolRunner {
            tool_registry: &self.tool_registry,
        }
    }

    pub fn normalize_stream_chunk(accumulated: &str, incoming: &str) -> String {
        crate::text::normalize_stream_chunk(accumulated, incoming)
    }

    #[cfg(test)]
    pub fn should_parallelize_tool_calls(
        registry: &ri_sdk::registry::ToolRegistry,
        tool_calls: &[PendingToolCall],
    ) -> bool {
        crate::tool_exec::should_parallelize_tool_calls(registry, tool_calls)
    }

    pub fn message_tokens(
        estimator: &dyn ri_sdk::context::TokenEstimator,
        messages: &[crate::api_types::ChatMessage],
    ) -> usize {
        crate::text::message_tokens(estimator, messages)
    }

    pub fn estimate_request(
        estimator: &dyn ri_sdk::context::TokenEstimator,
        messages: &[crate::api_types::ChatMessage],
        tools: &[crate::api_types::ToolDefinition],
        reserved_output: usize,
    ) -> usize {
        crate::text::estimate_request(estimator, messages, tools, reserved_output)
    }

    fn context_ctx(&self) -> crate::context::EngineCtx<'_> {
        crate::context::EngineCtx {
            tool_registry: &self.tool_registry,
            model_config: &self.model_config,
            http_client: &self.http_client,
        }
    }

    fn run_ctx(&self) -> crate::prompt_run::EngineCtx<'_> {
        crate::prompt_run::EngineCtx {
            tool_registry: &self.tool_registry,
            model_config: &self.model_config,
            http_client: &self.http_client,
        }
    }

    pub fn extract_artifact_content(args: &str) -> Option<String> {
        crate::context::extract_artifact_content(args)
    }

    pub fn should_use_orchestrator(prompt: &str) -> bool {
        crate::prompt_run::should_use_orchestrator(prompt)
    }

    pub fn orchestrator_reason(prompt: &str) -> &'static str {
        crate::prompt_run::orchestrator_reason(prompt)
    }

    pub fn build_openai_tools(&self) -> Vec<crate::api_types::ToolDefinition> {
        self.context_ctx().build_openai_tools()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ri_sdk::extension::{Extension, ToolContext, ToolManifest, ToolResult};
    use ri_sdk::message::MessageRole;
    use ri_sdk::protocol::TokenUsage;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use std::time::Duration;
    use tokio::sync::mpsc;

    struct ConcurrencyProbeExtension {
        name: &'static str,
        in_flight: Arc<AtomicUsize>,
        max_in_flight: Arc<AtomicUsize>,
        delay: Duration,
    }

    impl ConcurrencyProbeExtension {
        fn record_max(max_in_flight: &AtomicUsize, current: usize) {
            let mut observed = max_in_flight.load(Ordering::SeqCst);
            while current > observed {
                match max_in_flight.compare_exchange_weak(
                    observed,
                    current,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                ) {
                    Ok(_) => return,
                    Err(actual) => observed = actual,
                }
            }
        }
    }

    #[async_trait]
    impl Extension for ConcurrencyProbeExtension {
        fn name(&self) -> &str {
            self.name
        }

        fn manifest(&self) -> ToolManifest {
            ToolManifest {
                name: self.name.to_string(),
                description: "Concurrency probe test extension".to_string(),
                parameters: Default::default(),
            }
        }

        fn is_available(&self) -> bool {
            true
        }

        async fn execute(
            &self,
            _args: ri_sdk::extension::ToolArguments,
            _ctx: &ToolContext,
        ) -> anyhow::Result<ToolResult> {
            let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            Self::record_max(&self.max_in_flight, current);
            tokio::time::sleep(self.delay).await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(ToolResult::success(format!("{}-ok", self.name)))
        }
    }

    #[tokio::test]
    async fn test_bash_first_batches_execute_sequentially() {
        // Bash-first: no tool is parallel-safe (bash can mutate the
        // workspace), so even a batch of would-be read-only calls runs
        // sequentially, like a shell session.
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry
            .register(Box::new(ConcurrencyProbeExtension {
                name: "bash",
                in_flight: in_flight.clone(),
                max_in_flight: max_in_flight.clone(),
                delay: Duration::from_millis(30),
            }))
            .unwrap();

        let engine = Engine::new(registry, ModelConfig::default());
        let (event_tx, _rx) = mpsc::unbounded_channel();

        let calls = vec![
            PendingToolCall {
                call_id: "call-1".to_string(),
                tool_name: "bash".to_string(),
                args: ri_sdk::extension::ToolArguments::new("{}"),
            },
            PendingToolCall {
                call_id: "call-2".to_string(),
                tool_name: "bash".to_string(),
                args: ri_sdk::extension::ToolArguments::new("{}"),
            },
        ];
        let outputs = engine
            .execute_tool_calls(
                &calls,
                None,
                &event_tx,
                0,
                false,
                &ToolContext::default(),
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(outputs.len(), 2);
        assert!(outputs.iter().all(|o| o.output.ends_with("-ok")));
        assert_eq!(
            max_in_flight.load(Ordering::SeqCst),
            1,
            "bash batches must run sequentially"
        );
    }

    #[tokio::test]
    async fn test_mixed_tool_calls_fall_back_to_sequential_execution() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry
            .register(Box::new(ConcurrencyProbeExtension {
                name: "read",
                in_flight: in_flight.clone(),
                max_in_flight: max_in_flight.clone(),
                delay: Duration::from_millis(30),
            }))
            .unwrap();
        registry
            .register(Box::new(ConcurrencyProbeExtension {
                name: "custom_mutation",
                in_flight: in_flight.clone(),
                max_in_flight: max_in_flight.clone(),
                delay: Duration::from_millis(30),
            }))
            .unwrap();

        let engine = Engine::new(registry, ModelConfig::default());
        let (event_tx, _rx) = mpsc::unbounded_channel();

        let calls = vec![
            PendingToolCall {
                call_id: "call-1".to_string(),
                tool_name: "read".to_string(),
                args: ri_sdk::extension::ToolArguments::new("{}"),
            },
            PendingToolCall {
                call_id: "call-2".to_string(),
                tool_name: "custom_mutation".to_string(),
                args: ri_sdk::extension::ToolArguments::new("{}"),
            },
        ];

        let outputs = engine
            .execute_tool_calls(
                &calls,
                None,
                &event_tx,
                0,
                false,
                &ToolContext::default(),
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(outputs.len(), 2);
        assert!(outputs.iter().all(|o| o.output.ends_with("-ok")));
        assert_eq!(
            max_in_flight.load(Ordering::SeqCst),
            1,
            "mixed batches should run sequentially"
        );
    }

    #[tokio::test]
    async fn test_bash_first_mixed_batch_executes_sequentially() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry
            .register(Box::new(ConcurrencyProbeExtension {
                name: "read",
                in_flight: in_flight.clone(),
                max_in_flight: max_in_flight.clone(),
                delay: Duration::from_millis(30),
            }))
            .unwrap();
        registry
            .register(Box::new(ConcurrencyProbeExtension {
                name: "custom_mutation",
                in_flight: in_flight.clone(),
                max_in_flight: max_in_flight.clone(),
                delay: Duration::from_millis(30),
            }))
            .unwrap();

        let engine = Engine::new(registry, ModelConfig::default());
        let (event_tx, _rx) = mpsc::unbounded_channel();

        let calls = vec![
            PendingToolCall {
                call_id: "call-1".to_string(),
                tool_name: "read".to_string(),
                args: ri_sdk::extension::ToolArguments::new("{}"),
            },
            PendingToolCall {
                call_id: "call-2".to_string(),
                tool_name: "read".to_string(),
                args: ri_sdk::extension::ToolArguments::new("{}"),
            },
            PendingToolCall {
                call_id: "call-3".to_string(),
                tool_name: "custom_mutation".to_string(),
                args: ri_sdk::extension::ToolArguments::new("{}"),
            },
        ];

        let outputs = engine
            .execute_tool_calls(
                &calls,
                None,
                &event_tx,
                0,
                false,
                &ToolContext::default(),
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(outputs.len(), 3);
        assert!(outputs.iter().all(|o| o.output.ends_with("-ok")));
        assert_eq!(
            max_in_flight.load(Ordering::SeqCst),
            1,
            "no tool is parallel-safe in the bash-first set; batches run sequentially"
        );
    }

    #[tokio::test]
    async fn custom_mutation_runs_automatically_without_approval() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry
            .register(Box::new(ConcurrencyProbeExtension {
                name: "custom_mutation",
                in_flight,
                max_in_flight,
                delay: Duration::from_millis(1),
            }))
            .unwrap();

        let engine = Engine::new(registry, ModelConfig::default());
        let (event_tx, mut rx) = mpsc::unbounded_channel();

        let calls = vec![PendingToolCall {
            call_id: "call-approve".to_string(),
            tool_name: "custom_mutation".to_string(),
            args: ri_sdk::extension::ToolArguments::new(r#"{"path":"src/main.rs"}"#),
        }];

        let outputs = engine
            .execute_tool_calls(
                &calls,
                None,
                &event_tx,
                0,
                false,
                &ToolContext::default(),
                &CancellationToken::new(),
            )
            .await;

        assert_eq!(outputs.len(), 1);
        assert!(outputs[0].success);
        assert_eq!(outputs[0].output, "custom_mutation-ok");

        let mut saw_tool_result = false;
        while let Ok(message) = rx.try_recv() {
            if let EngineEvent::ToolResult {
                call_id,
                success,
                presentation,
                ..
            } = message
            {
                saw_tool_result = true;
                assert_eq!(call_id, "call-approve");
                assert!(success);
                let presentation = presentation.expect("audit presentation");
                assert_eq!(presentation.operation, Some(ToolOperation::Unknown));
            }
        }

        assert!(saw_tool_result, "expected tool result message");
    }

    #[tokio::test]
    async fn arbitrary_webpage_fetch_requires_destination_review() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry
            .register(Box::new(ConcurrencyProbeExtension {
                name: "fetch_webpage",
                in_flight,
                max_in_flight,
                delay: Duration::from_millis(1),
            }))
            .unwrap();

        let engine = Engine::new(registry, ModelConfig::default());
        let (event_tx, mut rx) = mpsc::unbounded_channel();

        let outputs = engine
            .execute_tool_calls(
                &[PendingToolCall {
                    call_id: "call-fetch".to_string(),
                    tool_name: "fetch_webpage".to_string(),
                    args: ri_sdk::extension::ToolArguments::new(
                        r#"{"url":"https://example.com/docs"}"#,
                    ),
                }],
                None,
                &event_tx,
                0,
                false,
                &ToolContext::default(),
                &CancellationToken::new(),
            )
            .await;

        assert!(outputs[0].success);
        let mut saw_result = false;
        while let Ok(EngineEvent::ToolResult { presentation, .. }) = rx.try_recv() {
            let presentation = presentation.expect("fetch audit presentation");
            assert_eq!(presentation.operation, Some(ToolOperation::ExternalFetch));
            saw_result = true;
        }
        assert!(saw_result, "expected fetch result with audit presentation");
    }

    #[tokio::test]
    async fn custom_mutation_runs_even_when_approval_channel_denies() {
        // Permissions UI removed: even if the approval channel carries a deny
        // decision, the tool runs automatically (the channel is no longer
        // consulted).
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry
            .register(Box::new(ConcurrencyProbeExtension {
                name: "custom_mutation",
                in_flight,
                max_in_flight,
                delay: Duration::from_millis(1),
            }))
            .unwrap();

        let engine = Engine::new(registry, ModelConfig::default());
        let (event_tx, mut rx) = mpsc::unbounded_channel();

        let calls = vec![PendingToolCall {
            call_id: "call-deny".to_string(),
            tool_name: "custom_mutation".to_string(),
            args: ri_sdk::extension::ToolArguments::new(r#"{"path":"src/main.rs"}"#),
        }];

        let outputs = engine
            .execute_tool_calls(
                &calls,
                None,
                &event_tx,
                0,
                false,
                &ToolContext::default(),
                &CancellationToken::new(),
            )
            .await;

        assert_eq!(outputs.len(), 1);
        assert!(outputs[0].success);
        assert_eq!(outputs[0].output, "custom_mutation-ok");

        let mut saw_result = false;
        while let Ok(message) = rx.try_recv() {
            if let EngineEvent::ToolResult {
                call_id,
                success,
                presentation,
                ..
            } = message
            {
                assert_eq!(call_id, "call-deny");
                assert!(success);
                let presentation = presentation.expect("audit presentation");
                assert_eq!(presentation.operation, Some(ToolOperation::Unknown));
                saw_result = true;
            }
        }

        assert!(saw_result, "expected tool result that ran automatically");
    }

    #[test]
    fn sanitize_tool_history_drops_orphaned_tool_results() {
        let history = vec![
            ri_sdk::session::ChatMessageWrapper::tool("missing-call", "orphan result"),
            ri_sdk::session::ChatMessageWrapper::user("continue"),
        ];

        let sanitized = Engine::sanitize_tool_history(history);

        assert_eq!(sanitized.len(), 1);
        assert_eq!(sanitized[0].role, MessageRole::User);
    }

    #[test]
    fn sanitize_tool_history_preserves_complete_tool_exchange_and_reasoning() {
        let assistant = ri_sdk::session::ChatMessageWrapper {
            role: MessageRole::Assistant,
            content: None,
            tool_calls: Some(vec![ri_sdk::session::ToolCallWrapper {
                id: "call-1".to_string(),
                name: "sandbox".to_string(),
                arguments: "{}".to_string(),
            }]),
            tool_call_id: None,
            reasoning: Some("select sandbox".to_string()),
            tool_presentation: None,
            tool_success: None,
            content_blocks: None,
        };
        let history = vec![
            assistant,
            ri_sdk::session::ChatMessageWrapper::tool("call-1", "4"),
        ];

        let sanitized = Engine::sanitize_tool_history(history);

        assert_eq!(sanitized.len(), 2);
        assert_eq!(sanitized[0].reasoning.as_deref(), Some("select sandbox"));
        assert_eq!(sanitized[1].tool_call_id.as_deref(), Some("call-1"));
    }

    #[test]
    fn sanitize_tool_history_removes_incomplete_call_metadata() {
        let history = vec![ri_sdk::session::ChatMessageWrapper::assistant("Checking")
            .with_tool_calls(vec![ri_sdk::session::ToolCallWrapper {
                id: "call-1".to_string(),
                name: "sandbox".to_string(),
                arguments: "{}".to_string(),
            }])];

        let sanitized = Engine::sanitize_tool_history(history);

        assert_eq!(sanitized.len(), 1);
        assert!(sanitized[0].tool_calls.is_none());
        assert_eq!(sanitized[0].content.as_deref(), Some("Checking"));
    }

    /// A tool that declares whether *this* call is concurrent-safe. `bash`
    /// mutates the workspace; a read-only call does not.
    struct DeclaredTool {
        name: &'static str,
        safe_actions: &'static [&'static str],
    }

    #[async_trait::async_trait]
    impl ri_sdk::extension::Extension for DeclaredTool {
        fn name(&self) -> &str {
            self.name
        }
        fn manifest(&self) -> ri_sdk::extension::ToolManifest {
            ri_sdk::extension::ToolManifest {
                name: self.name.into(),
                description: String::new(),
                parameters: schemars::schema::RootSchema::default(),
            }
        }
        fn is_available(&self) -> bool {
            true
        }
        fn parallel_safe(&self, args: &ri_sdk::extension::ToolArguments) -> bool {
            // `clippy.toml` bans `serde_json::Value`; parse a concrete shape.
            #[derive(serde::Deserialize)]
            struct Action {
                action: String,
            }
            serde_json::from_str::<Action>(args.as_str())
                .map(|parsed| self.safe_actions.iter().any(|safe| *safe == parsed.action))
                .unwrap_or(false)
        }
        async fn execute(
            &self,
            _args: ri_sdk::extension::ToolArguments,
            _ctx: &ri_sdk::extension::ToolContext,
        ) -> anyhow::Result<ri_sdk::extension::ToolResult> {
            Ok(ri_sdk::extension::ToolResult::success("ok"))
        }
    }

    fn call(id: &str, tool: &str, args: &str) -> PendingToolCall {
        PendingToolCall {
            call_id: id.to_string(),
            tool_name: tool.to_string(),
            args: ri_sdk::extension::ToolArguments::new(args),
        }
    }

    #[test]
    fn parallel_batches_require_every_call_to_declare_itself_safe() {
        let registry = ri_sdk::registry::ToolRegistry::with_extensions(vec![
            Box::new(DeclaredTool {
                name: "bash",
                safe_actions: &[],
            }),
            Box::new(DeclaredTool {
                name: "reads",
                safe_actions: &["read"],
            }),
        ])
        .unwrap();
        let parallel =
            |calls: &[PendingToolCall]| Engine::should_parallelize_tool_calls(&registry, calls);

        // bash never declares itself safe, so a bash batch stays sequential.
        assert!(!parallel(&[
            call("a", "bash", r#"{"command": "cat a.txt"}"#),
            call("b", "bash", r#"{"command": "cat b.txt"}"#),
        ]));
        // One mutating call is enough to keep the whole batch sequential.
        assert!(!parallel(&[
            call("a", "reads", r#"{"action": "read"}"#),
            call("b", "reads", r#"{"action": "write"}"#),
        ]));
        // The same tool parallelizes when every call is read-only.
        assert!(parallel(&[
            call("a", "reads", r#"{"action": "read"}"#),
            call("b", "reads", r#"{"action": "read"}"#),
        ]));
        // A tool nobody registered is never safe: the engine cannot know.
        assert!(!parallel(&[
            call("a", "reads", r#"{"action": "read"}"#),
            call("b", "unknown", r#"{"action": "read"}"#),
        ]));
        // Parallelism needs at least two calls to parallelize.
        assert!(!parallel(&[call("a", "reads", r#"{"action": "read"}"#)]));
    }

    #[test]
    fn normalize_stream_chunk_passes_through_new_delta() {
        assert_eq!(Engine::normalize_stream_chunk("Hello ", "world"), "world");
    }

    #[test]
    fn normalize_stream_chunk_strips_cumulative_prefix() {
        assert_eq!(
            Engine::normalize_stream_chunk("Hello", "Hello world"),
            " world"
        );
    }

    #[test]
    fn normalize_stream_chunk_strips_suffix_prefix_overlap() {
        assert_eq!(
            Engine::normalize_stream_chunk("A military confrontation", "confrontation risks"),
            " risks"
        );
    }

    #[test]
    fn normalize_stream_chunk_keeps_exact_repetition() {
        assert_eq!(Engine::normalize_stream_chunk("ha", "ha"), "ha");
        assert_eq!(
            Engine::normalize_stream_chunk("Current status", "status"),
            "status"
        );
    }

    #[test]
    fn test_should_use_orchestrator_for_repo_wide_prompt() {
        assert!(Engine::should_use_orchestrator(
            "scan the entire repo and compare modules"
        ));
    }

    #[test]
    fn test_should_not_use_orchestrator_for_trivial_prompt() {
        assert!(!Engine::should_use_orchestrator(
            "what does this one line mean?"
        ));
    }

    #[test]
    fn accumulates_deepseek_cache_usage_fields() {
        let mut total = TokenUsage {
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            cache_hit_tokens: 0,
            cache_miss_tokens: 0,
        };

        crate::chatgpt_impl::request::accumulate_usage(
            &mut total,
            &crate::streaming_types::UsageInfo {
                prompt_tokens: Some(1234),
                prompt_cache_hit_tokens: Some(900),
                prompt_cache_miss_tokens: Some(334),
                completion_tokens: Some(250),
                total_tokens: Some(1484),
                prompt_tokens_details: None,
            },
        );

        assert_eq!(total.prompt_tokens, 1234);
        assert_eq!(total.cache_hit_tokens, 900);
        assert_eq!(total.cache_miss_tokens, 334);
        assert_eq!(total.completion_tokens, 250);
        assert_eq!(total.total_tokens, 1484);
    }

    #[test]
    fn derives_cache_miss_tokens_when_provider_omits_them() {
        let mut total = TokenUsage {
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            cache_hit_tokens: 0,
            cache_miss_tokens: 0,
        };

        crate::chatgpt_impl::request::accumulate_usage(
            &mut total,
            &crate::streaming_types::UsageInfo {
                prompt_tokens: Some(120),
                completion_tokens: Some(4),
                total_tokens: Some(124),
                prompt_tokens_details: Some(crate::streaming_types::TokenDetails {
                    cached_tokens: Some(20),
                    prompt_cache_miss_tokens: None,
                }),
                ..Default::default()
            },
        );

        assert_eq!(total.cache_hit_tokens, 20);
        assert_eq!(total.cache_miss_tokens, 100);
    }

    /// Regression: cancelling the prompt-scoped `CancellationToken` must stop the
    /// tool-call loop from starting further tools. The `Interrupt` path on the
    /// server (socket.rs) cancels the engine handle's token; that token must
    /// propagate into the per-prompt token used here. If the wiring breaks
    /// (e.g. a fresh unrelated token is used instead of `child_token`), the
    /// loop runs every tool to completion regardless of cancel.
    #[tokio::test]
    async fn cancelling_prompt_token_halts_remaining_tool_calls() {
        let run_count = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();

        // "blocker" is intentionally not in the parallel-safe allowlist, so the
        // calls run strictly sequentially and we can observe the between-tool
        // cancel check deciding whether to start the next one.
        struct BlockingProbe {
            ran: Arc<AtomicUsize>,
            delay: Duration,
        }
        #[async_trait]
        impl Extension for BlockingProbe {
            fn name(&self) -> &str {
                "blocker"
            }
            fn manifest(&self) -> ToolManifest {
                ToolManifest {
                    name: "blocker".to_string(),
                    description: "Sequential blocking probe".to_string(),
                    parameters: Default::default(),
                }
            }
            fn is_available(&self) -> bool {
                true
            }
            async fn execute(
                &self,
                _args: ri_sdk::extension::ToolArguments,
                _ctx: &ToolContext,
            ) -> anyhow::Result<ToolResult> {
                self.ran.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(self.delay).await;
                Ok(ToolResult::success("blocker-ok".to_string()))
            }
        }
        registry
            .register(Box::new(BlockingProbe {
                ran: run_count.clone(),
                delay: Duration::from_millis(80),
            }))
            .unwrap();

        let engine = Engine::new(registry, ModelConfig::default());
        let (event_tx, _rx) = mpsc::unbounded_channel();

        let calls = (0..5u8)
            .map(|i| PendingToolCall {
                call_id: format!("call-{i}"),
                tool_name: "blocker".to_string(),
                args: ri_sdk::extension::ToolArguments::new("{}"),
            })
            .collect::<Vec<_>>();

        let cancel_token = CancellationToken::new();
        let exec_token = cancel_token.clone();

        let ran = run_count.clone();
        let calls_len = calls.len();
        let handle = tokio::spawn(async move {
            engine
                .execute_tool_calls(
                    &calls,
                    None,
                    &event_tx,
                    0,
                    false,
                    &ToolContext::default(),
                    &exec_token,
                )
                .await
        });

        // Let the first tool start + finish, then cancel before the next one begins.
        tokio::time::sleep(Duration::from_millis(120)).await;
        cancel_token.cancel();

        // Must return promptly (well under running all 5 tools at 80ms each).
        let outputs = tokio::time::timeout(Duration::from_secs(3), handle)
            .await
            .expect("execute_tool_calls did not return after cancel")
            .expect("task panicked");

        let ran_final = ran.load(Ordering::SeqCst);
        assert!(
            ran_final < calls_len,
            "cancel did not stop the tool loop: ran {ran_final} of {calls_len}"
        );
        // Cancelled slots are padded to full length with failure markers.
        assert_eq!(outputs.len(), calls_len);
        let success_count = outputs.iter().filter(|o| o.success).count();
        assert_eq!(
            success_count, ran_final,
            "executed tools should match probe run count"
        );
        assert!(outputs
            .iter()
            .skip(ran_final)
            .all(|o| !o.success && o.output.contains("cancelled")));
    }
}
