use crate::tool::ToolPresentation;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolManifest {
    pub name: String,
    pub description: String,
    pub parameters: schemars::schema::RootSchema,
}

#[derive(Debug, Clone)]
pub struct ToolContext {
    pub working_dir: std::path::PathBuf,
    pub env: HashMap<String, String>,
    pub cancel_token: tokio_util::sync::CancellationToken,
    pub timeout_secs: u64,
    pub progress_tx: Option<mpsc::UnboundedSender<crate::protocol::server::ServerMessage>>,
    pub engine_event_tx: Option<mpsc::UnboundedSender<crate::engine_event::EngineEvent>>,
    pub current_tool_call_id: Option<String>,
    pub session_id: Option<String>,
    pub provider_name: Option<String>,
    pub provider_api_url: Option<String>,
    pub provider_api_key: Option<String>,
    pub provider_model: Option<String>,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolImageAttachment {
    pub path: std::path::PathBuf,
    pub mime: String,
}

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub outcome: ToolOutcome,
    pub output: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation: Option<ToolPresentation>,
    #[serde(default)]
    pub image_attachments: Vec<ToolImageAttachment>,
}

impl ToolResult {
    pub fn success(output: impl Into<String>) -> Self {
        Self {
            outcome: ToolOutcome::Success,
            output: output.into(),
            presentation: None,
            image_attachments: Vec::new(),
        }
    }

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

    #[must_use]
    pub fn with_presentation(mut self, presentation: ToolPresentation) -> Self {
        self.presentation = Some(presentation);
        self
    }

    #[must_use]
    pub fn with_images(mut self, images: Vec<ToolImageAttachment>) -> Self {
        self.image_attachments = images;
        self
    }
}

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
    fn name(&self) -> &str;

    fn manifest(&self) -> ToolManifest;

    fn is_available(&self) -> bool;

    fn parallel_safe(&self, _args: &ToolArguments) -> bool {
        false
    }

    async fn execute(&self, args: ToolArguments, ctx: &ToolContext) -> Result<ToolResult>;
}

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
