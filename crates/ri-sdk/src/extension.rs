//! Extension trait - single abstraction for all tools

use crate::tool::ToolPresentation;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::sync::mpsc;

// ===================================================================
// Tool Manifest
// ===================================================================

/// Tool metadata for LLM function calling
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolManifest {
    pub name: String,
    pub description: String,
    pub parameters: schemars::schema::RootSchema,
}

// ===================================================================
// Tool Context and Result
// ===================================================================

/// Context passed to extensions during execution
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// Working directory for the tool
    pub working_dir: std::path::PathBuf,
    /// Environment variables
    pub env: HashMap<String, String>,
    /// Cancellation of the active prompt; process tools must finish cleanup before returning.
    pub cancel_token: tokio_util::sync::CancellationToken,
    /// Timeout in seconds
    pub timeout_secs: u64,
    /// Optional sender for streaming progress during long tool executions
    pub progress_tx: Option<mpsc::UnboundedSender<crate::protocol::server::ServerMessage>>,
    /// Optional sender for engine events — tools emit progress via the engine event bus
    /// so that it flows through the session engine → WebSocket to the frontend
    pub engine_event_tx: Option<mpsc::UnboundedSender<crate::engine_event::EngineEvent>>,
    /// Current tool call ID — set by the engine so tools can stream progress with matching ID
    pub current_tool_call_id: Option<String>,
    /// Session ID for registering workspace directories (charts, etc.)
    pub session_id: Option<String>,
    /// Exact configured provider identity, when supplied by the prompt runtime.
    pub provider_name: Option<String>,
    /// Provider API URL for tools that need to call the LLM (e.g., computer_use auto-mode)
    pub provider_api_url: Option<String>,
    /// Provider API key for authenticated endpoints
    pub provider_api_key: Option<String>,
    /// Model name to use for sub-model calls within tools
    pub provider_model: Option<String>,
    /// Path to the last browser screenshot, set by browser_screenshot tool
    pub last_screenshot_path: Option<String>,
}

impl Default for ToolContext {
    fn default() -> Self {
        Self {
            working_dir: std::env::current_dir().unwrap_or_default(),
            env: HashMap::new(),
            cancel_token: tokio_util::sync::CancellationToken::new(),
            timeout_secs: 30,
            progress_tx: None,
            engine_event_tx: None,
            current_tool_call_id: None,
            session_id: None,
            provider_name: None,
            provider_api_url: None,
            provider_api_key: None,
            provider_model: None,
            last_screenshot_path: None,
        }
    }
}

/// An image file produced by a tool that should be surfaced to vision-capable
/// models as a native `image_url` content block in addition to the text output.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolImageAttachment {
    /// Absolute or working-dir-relative path to the image file on disk.
    pub path: std::path::PathBuf,
    /// MIME type of the image (e.g. "image/png", "image/jpeg").
    pub mime: String,
}

/// Whether a tool call succeeded or failed, with the failure reason.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", content = "error", rename_all = "snake_case")]
pub enum ToolOutcome {
    Success,
    Error(String),
}

impl ToolOutcome {
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Success)
    }
    pub fn error_message(&self) -> Option<&str> {
        match self {
            Self::Success => None,
            Self::Error(error) => Some(error),
        }
    }
}

/// Tool execution result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub outcome: ToolOutcome,
    pub output: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation: Option<ToolPresentation>,
    /// Images produced by this tool call. When the active model supports
    /// vision, the engine injects these as native `image_url` content blocks
    /// in addition to the text `output`.
    #[serde(default)]
    pub image_attachments: Vec<ToolImageAttachment>,
}

impl ToolResult {
    /// Create a successful result
    pub fn success(output: impl Into<String>) -> Self {
        Self {
            outcome: ToolOutcome::Success,
            output: output.into(),
            presentation: None,
            image_attachments: Vec::new(),
        }
    }

    /// Create an error result
    pub fn error(error: impl Into<String>) -> Self {
        Self {
            outcome: ToolOutcome::Error(error.into()),
            output: String::new(),
            presentation: None,
            image_attachments: Vec::new(),
        }
    }

    pub fn is_success(&self) -> bool {
        self.outcome.is_success()
    }
    pub fn error_message(&self) -> Option<&str> {
        self.outcome.error_message()
    }

    pub fn with_presentation(mut self, presentation: ToolPresentation) -> Self {
        self.presentation = Some(presentation);
        self
    }

    /// Attach images produced by this tool call. Vision-capable models receive
    /// these as native `image_url` content blocks.
    pub fn with_images(mut self, images: Vec<ToolImageAttachment>) -> Self {
        self.image_attachments = images;
        self
    }
}

// ===================================================================
// Extension Trait
// ===================================================================

/// Single trait for all extensions
///
/// Each extension implements one tool that can be called by the LLM.
/// Extensions are self-contained and handle their own execution.
/// Tool arguments as the raw JSON object produced by the model. Tools parse
/// this into their own concrete `Args` type; the engine never inspects it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolArguments(String);

impl ToolArguments {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for ToolArguments {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&String> for ToolArguments {
    fn from(value: &String) -> Self {
        Self(value.clone())
    }
}

#[async_trait::async_trait]
pub trait Extension: Send + Sync {
    /// Tool name (e.g., "bash", "write", "read")
    fn name(&self) -> &str;

    /// Metadata for LLM function calling schema
    fn manifest(&self) -> ToolManifest;

    /// Check if the extension is available (e.g., external binary exists)
    fn is_available(&self) -> bool;

    /// Whether a call with these arguments may run concurrently with the other
    /// calls in the same batch.
    ///
    /// The engine executes a batch in parallel only when *every* call in it
    /// says yes, and the answer is per call because one tool can serve both
    /// shapes: `subagents` starting a run mutates shared state, while the same
    /// tool reading a run does not. Default is no — a tool owns the workspace
    /// or a panel unless it declares otherwise.
    fn parallel_safe(&self, _args: &ToolArguments) -> bool {
        false
    }

    /// Execute the tool with given arguments
    async fn execute(&self, args: ToolArguments, ctx: &ToolContext) -> Result<ToolResult>;
}

/// Helper type for boxed extensions
pub type BoxedExtension = Box<dyn Extension>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_tool_context_does_not_inherit_environment() {
        assert!(ToolContext::default().env.is_empty());
    }

    #[test]
    fn test_tool_result_success() {
        let result = ToolResult::success("output");
        assert!(result.is_success());
        assert_eq!(result.output, "output");
        assert!(result.error_message().is_none());
    }

    #[test]
    fn test_tool_result_error() {
        let result = ToolResult::error("error message");
        assert!(!result.is_success());
        assert_eq!(result.error_message(), Some("error message"));
    }
}
