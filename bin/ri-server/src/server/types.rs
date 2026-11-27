use super::db;
use ri_sdk::{config::ModelConfig, protocol::ServerMessage, registry::ToolRegistry};
use std::{collections::HashMap, path::Path, sync::Arc};
use tokio::sync::{mpsc, RwLock};

use super::provider_label_for_api_url;
use super::session_engine::SessionEngineHandle;
use super::session_hub::SessionHub;

pub(crate) struct ClientMessageContext<'a> {
    pub(crate) runtime: Arc<crate::runtime_config::RuntimeConfig>,
    pub(crate) tx: &'a mpsc::UnboundedSender<ServerMessage>,
    pub(crate) tool_registry: Arc<ToolRegistry>,
    pub(crate) http_client: reqwest::Client,
    pub(crate) model_config: ModelConfig,
    pub(crate) api_key: Option<String>,
    pub(crate) sessions: SessionHub,
    pub(crate) cwd: &'a Path,
    pub(crate) db: Arc<db::Database>,
    pub(crate) subscribers: Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    pub(crate) session_engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    pub(crate) usage_store: crate::usage_tracking::UsageStore,
    pub(crate) cage_coordinator: Arc<crate::cage::CageCoordinator>,
    /// If set, the edit handler stores a JoinHandle here so the interrupt path can abort it.
    pub(crate) edit_handle: Option<&'a mut Option<tokio::task::JoinHandle<()>>>,
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveModelState {
    pub(crate) provider: String,
    pub(crate) model_id: String,
    pub(crate) api_url: String,
    pub(crate) api_key: Option<String>,
    pub(crate) max_tokens: u32,
    pub(crate) temperature: f64,
    pub(crate) supports_vision: bool,
}

impl ActiveModelState {
    pub(crate) fn from_model_config(model_config: &ModelConfig) -> Self {
        Self {
            provider: provider_label_for_api_url(&model_config.api_url),
            model_id: model_config.model.clone(),
            api_url: model_config.api_url.clone(),
            api_key: model_config.api_key.clone(),
            max_tokens: model_config.max_tokens.unwrap_or(64000),
            temperature: model_config.temperature.unwrap_or(0.4) as f64,
            supports_vision: model_config.supports_vision,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ActiveProfileState;

impl ActiveProfileState {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) fn id(&self) -> &'static str {
        "general"
    }

    pub(crate) fn context(&self) -> ri_sdk::context::ContextConfig {
        ri_sdk::context::ContextConfig::default()
    }
}
