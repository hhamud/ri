use ri_sdk::context::ContextConfig;
use ri_sdk::session::ChatMessageWrapper;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct Attachment {
    pub name: String,
    pub path: std::path::PathBuf,
    pub mime: String,
    pub data_url: Option<std::sync::Arc<str>>,
}

pub use ri_sdk::engine_event::EngineEvent;

pub struct PromptExecutionRequest<'a> {
    pub prompt: String,
    pub history: Vec<ChatMessageWrapper>,
    pub compacted_summary: Option<String>,
    pub summarizer_override: Option<Box<dyn crate::summarizer::SliceSummarizer>>,
    pub context_override: Option<ContextConfig>,
    pub api_key: Option<String>,
    pub model_override: Option<String>,
    pub provider_override: Option<String>,
    pub persona_prompt: Option<String>,
    pub api_url_override: Option<String>,
    pub api_key_override: Option<String>,
    pub max_tokens_override: Option<u32>,
    pub attachments: Option<Vec<Attachment>>,
    pub supports_vision: bool,
    pub session_id: Option<String>,
    pub working_dir: std::path::PathBuf,
    pub thinking_level: Option<ri_sdk::config::ThinkingLevel>,
    pub event_tx: mpsc::UnboundedSender<EngineEvent>,
    pub cancel_token: CancellationToken,
    pub steer_rx: Option<&'a mut mpsc::UnboundedReceiver<String>>,
}
