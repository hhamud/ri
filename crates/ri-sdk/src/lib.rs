//! ri-sdk — Core SDK for the ri coding agent.
//!
//! Provides shared conversation/session/workspace types, WebSocket/RPC wire
//! protocols, provider HTTP client, configuration, context-window accounting,
//! tool runtime traits, and the typed WebSocket RPC client.

pub mod api;
pub mod client;
pub mod config;
pub mod content;
pub mod context;
pub mod engine_event;
pub mod error;
pub mod execution;
pub mod extension;
pub mod message;
pub mod protocol;
pub mod registry;
pub mod session;
pub mod tool;
pub mod transport;

// Re-export commonly used types
pub use api::models::{CachedModelInfo, ModelCapabilities, ModelPricing};
pub use api::{Client as ApiClient, ClientBuilder as ApiClientBuilder};
pub use client::{AppChannel, AppEvent, CommandPermit, RpcClient};
pub use config::{
    model_supports_reasoning_effort, ModelConfig, OAuthStatus, ProviderCategory,
    ProviderCredentialKind, ProviderSummary, ServerConfig, ThinkingLevel, WebConfig,
};
pub use context::{
    count_message, ContextConfig, TiktokenEstimator, TokenEstimator, WordCountEstimator,
};
pub use error::{RiError, RiResult};
pub use extension::{BoxedExtension, Extension, ToolContext, ToolManifest, ToolResult};
pub use protocol::{ClientMessage, ErrorCode, ServerMessage, TokenUsage, ToolOutput};
pub use registry::ToolRegistry;
pub use session::{
    ChatMessageWrapper, MessageEntry, ModelInfo, SessionContext, SessionEntry, SessionInfo,
};
pub use tool::{
    ArtifactEvidence, ArtifactEvidenceLocator, ArtifactEvidenceRange, ArtifactEvidenceSource,
    ToolPresentation,
};
pub use transport::{provider_client, provider_transport};
