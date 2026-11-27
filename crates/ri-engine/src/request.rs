use ri_sdk::context::ContextConfig;
use ri_sdk::session::ChatMessageWrapper;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// An image attached to a prompt for vision/multimodal processing.
#[derive(Debug, Clone)]
pub struct Attachment {
    /// Display name (e.g. "photo.png").
    pub name: String,
    /// Absolute or working-dir-relative path to the file on disk.
    pub path: std::path::PathBuf,
    /// MIME type (e.g. "image/png"). Attachments with a non-`image/` MIME
    /// are ignored by the vision path.
    pub mime: String,
    /// Ready-to-send `data:<mime>;base64,<body>` URL, resolved **once** at
    /// prompt-submit time from the workspace DB row written by the upload.
    ///
    /// `Arc` because the same payload is handed to two consumers in a single
    /// turn — the prompt builder (`prompt.rs`) and the history persister
    /// (`session_engine.rs`) — and both must share the one copy. It must be
    /// `Arc`, not `Rc`: `Attachment` crosses the `mpsc` channel into the
    /// spawned engine task and is held across `.await`, so it has to be
    /// `Send + 'static`.
    ///
    /// `None` means the bytes were not available from the DB (pre-existing
    /// upload, or a file outside `workspace_files`); the engine then falls
    /// back to reading `path` once.
    pub data_url: Option<std::sync::Arc<str>>,
}

pub use ri_sdk::engine_event::EngineEvent;

pub struct PromptExecutionRequest {
    pub prompt: String,
    pub history: Vec<ChatMessageWrapper>,
    /// Summary of every earlier step folded by compaction. Rendered as a
    /// system message right after the persona prompt.
    pub compacted_summary: Option<String>,
    /// Test seam: summarize folded steps without a provider. Production leaves
    /// this `None` and the active chat model writes the summary.
    pub summarizer_override: Option<Box<dyn crate::summarizer::SliceSummarizer>>,
    pub context_override: Option<ContextConfig>,
    pub api_key: Option<String>,
    pub model_override: Option<String>,
    pub provider_override: Option<String>,
    pub persona_prompt: Option<String>,
    pub api_url_override: Option<String>,
    pub api_key_override: Option<String>,
    pub max_tokens_override: Option<u32>,
    /// Image attachments for the current prompt. Vision-capable models receive
    /// these as `image_url` content blocks; non-vision models get a text
    /// description from the configured vision describer.
    pub attachments: Option<Vec<Attachment>>,
    /// Whether the active (effective) model for this prompt can natively see
    /// images. When false and image attachments are present, the engine
    /// invokes the vision describer to inject text into the prompt.
    pub supports_vision: bool,
    /// Session ID this prompt belongs to. Threaded into `ToolContext.session_id`
    /// so per-session tools can key state by session.
    pub session_id: Option<String>,
    /// Real session workspace. Tools run here. ri-cage eBPF policy allows
    /// this directory and denies the rest; nothing is staged for a later apply.
    pub working_dir: std::path::PathBuf,
    /// Session thinking level for this prompt (maps to provider reasoning_effort).
    pub thinking_level: Option<ri_sdk::config::ThinkingLevel>,
    pub event_tx: mpsc::UnboundedSender<EngineEvent>,
    pub cancel_token: CancellationToken,
    /// Optional channel for steer messages that are injected mid-interaction
    /// by the frontend. The engine drains these during the tool loop and
    /// injects them as user messages into the conversation.
    pub steer_rx: Option<mpsc::UnboundedReceiver<String>>,
}
