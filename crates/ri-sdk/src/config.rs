//! Configuration types shared across ri components

use serde::{Deserialize, Serialize};

pub use crate::tool::ToolOperation;

/// OpenAI connections in RI use ChatGPT sign-in, including connections added
/// under a custom name. Other OpenAI-compatible providers keep their own auth.
pub fn is_openai_endpoint(api_url: &str) -> bool {
    url::Url::parse(api_url.trim()).is_ok_and(|url| {
        matches!(
            url.host_str().map(|host| host.trim_end_matches('.')),
            Some("api.openai.com" | "chatgpt.com")
        )
    })
}

#[cfg(test)]
mod openai_endpoint_tests {
    use super::is_openai_endpoint;

    #[test]
    fn identifies_openai_independently_of_connection_name_and_url_spelling() {
        for url in [
            "https://api.openai.com/v1",
            "https://API.OPENAI.COM:443",
            "https://api.openai.com./v1",
            "https://chatgpt.com/backend-api/codex",
        ] {
            assert!(is_openai_endpoint(url), "{url}");
        }
        for url in [
            "https://api.example.test/v1",
            "https://api.openai.com.evil.test/v1",
            "http://localhost:1234/v1",
            "not a URL",
        ] {
            assert!(!is_openai_endpoint(url), "{url}");
        }
    }
}

/// Thinking level for reasoning models
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingLevel {
    /// No reasoning - thinking disabled (field omitted on the wire)
    None,
    /// Minimal thinking - fastest reasoning tier
    Minimal,
    /// Low thinking - faster responses, less reasoning
    Low,
    /// Medium thinking - balanced reasoning
    Medium,
    /// High thinking - maximum reasoning depth (default)
    #[default]
    High,
    /// Maximum thinking - highest reasoning depth
    Max,
}

/// Cage network posture. `Hermetic` denies all network, `Public` allows
/// public destinations, and `Allowlist` permits only configured hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetPosture {
    Hermetic,
    #[default]
    Public,
    Allowlist,
}

impl NetPosture {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "hermetic" => Self::Hermetic,
            "allowlist" => Self::Allowlist,
            _ => Self::Public,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hermetic => "hermetic",
            Self::Public => "public",
            Self::Allowlist => "allowlist",
        }
    }
}

impl ThinkingLevel {
    /// Get the string representation
    pub fn as_str(&self) -> &'static str {
        match self {
            ThinkingLevel::None => "none",
            ThinkingLevel::Minimal => "minimal",
            ThinkingLevel::Low => "low",
            ThinkingLevel::Medium => "medium",
            ThinkingLevel::High => "high",
            ThinkingLevel::Max => "max",
        }
    }

    /// Get display name for UI
    pub fn display_name(&self) -> &'static str {
        match self {
            ThinkingLevel::None => "None",
            ThinkingLevel::Minimal => "Minimal",
            ThinkingLevel::Low => "Low",
            ThinkingLevel::Medium => "Medium",
            ThinkingLevel::High => "High",
            ThinkingLevel::Max => "Max",
        }
    }

    /// Get icon for UI
    pub fn icon(&self) -> &'static str {
        match self {
            ThinkingLevel::None => "–",
            ThinkingLevel::Minimal => "·",
            ThinkingLevel::Low => "🚀",
            ThinkingLevel::Medium => "⚡",
            ThinkingLevel::High => "🧠",
            ThinkingLevel::Max => "🔥",
        }
    }

    /// Parse from string
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "none" | "no" | "off" => Some(ThinkingLevel::None),
            "minimal" => Some(ThinkingLevel::Minimal),
            "low" => Some(ThinkingLevel::Low),
            "medium" => Some(ThinkingLevel::Medium),
            "high" => Some(ThinkingLevel::High),
            "max" => Some(ThinkingLevel::Max),
            _ => None,
        }
    }

    /// OpenAI/DeepSeek-compatible reasoning_effort value. None disables thinking
    /// (caller should omit the field). Minimal clamps to low; Max clamps to high.
    pub fn reasoning_effort(self) -> Option<&'static str> {
        match self {
            ThinkingLevel::None => None,
            ThinkingLevel::Minimal | ThinkingLevel::Low => Some("low"),
            ThinkingLevel::Medium => Some("medium"),
            ThinkingLevel::High | ThinkingLevel::Max => Some("high"),
        }
    }

    /// Like [`Self::reasoning_effort`], but omitted for models that reject the field.
    pub fn reasoning_effort_for_model(self, model_id: &str) -> Option<&'static str> {
        if !model_supports_reasoning_effort(model_id) {
            return None;
        }
        self.reasoning_effort()
    }
}

/// Whether this model accepts OpenAI-style `reasoning_effort`.
/// xAI grok-4.20 / non-reasoning / grok-3 / code-fast models reject the parameter.
pub fn model_supports_reasoning_effort(model_id: &str) -> bool {
    let id = model_id.trim().to_ascii_lowercase();
    if id.is_empty() {
        return true;
    }
    let rejects = id.contains("non-reasoning")
        || id.contains("non_reasoning")
        || id.contains("non reasoning")
        || id.contains("nonreasoning")
        || id.contains("code-fast")
        || id.contains("code_fast")
        || id.contains("code fast")
        || id.contains("codefast")
        || id == "grok-3"
        || id.starts_with("grok-3-")
        || id == "grok-4.20"
        || id.starts_with("grok-4.20-")
        || id.starts_with("grok-4.20_");
    !rejects
}

/// Discriminator for the two kinds of provider rows.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCategory {
    /// OpenAI-compatible LLM endpoint. Its model catalog is discovered from
    /// `/v1/models` and cached in the `provider_models` table — not stored
    /// on the provider itself.
    #[default]
    Llm,
    /// Non-LLM tool endpoint (e.g. Fastmail, GitHub, local embeddings).
    /// Tool-specific config lives in `ProviderConfig::config`.
    Misc,
}

/// The credential material used by a provider. This discriminator is safe to
/// send to clients because it never contains the credential itself.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCredentialKind {
    #[default]
    None,
    ApiKey,
    #[serde(rename = "oauth")]
    OAuth,
}

/// Safe, redacted provider state for server-to-client messages.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderSummary {
    pub name: String,
    pub api_url: String,
    pub category: ProviderCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
    #[serde(default)]
    pub credential_kind: ProviderCredentialKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_status: Option<OAuthStatus>,
    #[serde(default)]
    pub cached_model_count: u32,
}
impl ProviderSummary {
    /// Credential presence is derived from the kind, never stored separately.
    pub fn has_credential(&self) -> bool {
        !matches!(self.credential_kind, ProviderCredentialKind::None)
    }
}

/// Status of an expiring OAuth credential. `None` is used for static keys.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OAuthStatus {
    Valid,
    Expiring,
    Expired,
    ReauthRequired,
}

/// Provider configuration for an external API endpoint of either kind.
///
/// For LLM providers the model catalog (ids, context windows, capabilities)
/// is discovered from `/v1/models` and cached — never stored here. For Misc
/// APIs the per-tool config (e.g. Fastmail email, embedding model id) lives
/// in the free-form `config` slot.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderConfig {
    pub name: String,
    pub api_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub category: ProviderCategory,
    /// Free-form per-tool config slot. Used by Misc APIs (e.g. the Fastmail
    /// email address, or the embedding model id for local embeddings). Empty
    /// for LLM providers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
}

impl ProviderConfig {
    pub fn new(
        name: impl Into<String>,
        api_url: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        Self {
            name: name.into(),
            api_url: api_url.into(),
            api_key,
            category: ProviderCategory::Llm,
            config: None,
        }
    }
}

/// Model configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelConfig {
    /// Model identifier as exposed by the local LM Studio OpenAI-compatible API
    pub model: String,
    /// API base URL
    pub api_url: String,
    /// Optional API key for authenticated OpenAI-compatible endpoints
    pub api_key: Option<String>,
    /// Maximum tokens to generate
    pub max_tokens: Option<u32>,
    /// Temperature (0.0 - 2.0)
    pub temperature: Option<f32>,
    /// Thinking level for reasoning models
    #[serde(default)]
    pub thinking_level: ThinkingLevel,
    /// Context window configuration
    #[serde(default)]
    pub context: crate::context::ContextConfig,
    /// Optional fast web extraction model.
    #[serde(default)]
    pub web_extractor: Option<WebExtractorConfig>,
    /// Whether the model supports multimodal (vision) inputs.
    #[serde(default)]
    pub supports_vision: bool,
    /// Optional vision describer for image URL-based multimodal inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_describer: Option<VisionDescriberConfig>,
    /// Override for the Codex/ChatGPT backend origin. Set by tests and by
    /// self-hosted stand-ins; production leaves it unset to use the public host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_origin: Option<String>,
}

/// Optional model used to extract grounded JSON facts from fetched web evidence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebExtractorConfig {
    /// Model identifier as exposed by the local OpenAI-compatible endpoint.
    pub model: String,
    /// API base URL.
    pub api_url: String,
    /// Optional API key.
    pub api_key: Option<String>,
    /// Maximum tokens to generate for the extraction JSON.
    pub max_tokens: u32,
    /// Per-request timeout in seconds.
    pub timeout_secs: u64,
    /// Number of repair retries after a rejected extraction.
    pub max_retries: usize,
}

/// Optional model used to describe images for multimodal (vision) inputs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VisionDescriberConfig {
    /// Model identifier as exposed by the local OpenAI-compatible endpoint.
    pub model: String,
    /// API base URL.
    pub api_url: String,
    /// Optional API key.
    pub api_key: Option<String>,
    /// Maximum tokens to generate for the image description.
    pub max_tokens: u32,
    /// Per-request timeout in seconds.
    pub timeout_secs: u64,
    /// Number of repair retries after a rejected description.
    pub max_retries: usize,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            model: "deepseek-v4-flash".to_string(),
            api_url: "https://api.deepseek.com/v1".to_string(),
            api_key: None,
            max_tokens: None,
            temperature: None,
            thinking_level: ThinkingLevel::default(),
            context: crate::context::ContextConfig::default(),
            web_extractor: None,
            supports_vision: false,
            vision_describer: None,
            chatgpt_origin: None,
        }
    }
}

/// Server configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "sqlx", derive(sqlx::FromRow))]
pub struct ServerConfig {
    /// Server bind address
    pub bind_addr: String,
    /// Model configuration
    pub model: ModelConfig,
    /// Maximum concurrent connections
    pub max_connections: usize,
    /// Connection timeout in seconds
    pub connection_timeout_secs: u64,
    /// Optional Serper API key for the web_search tool
    pub serper_api_key: Option<String>,
    /// Optional shared auth token. When non-empty, the WebSocket, /files/*
    /// and /v1/proxy endpoints require `?token=<auth_token>` (or an
    /// `Authorization: Bearer <auth_token>` header). `None` = no auth.
    pub auth_token: Option<String>,
    /// Session cage net posture (plan §6.2): "hermetic" | "public" |
    /// "allowlist". Applied to the session policy at provision time;
    /// editable in the desktop settings, never by the agent.
    pub net_posture: NetPosture,
    /// Hosts an `allowlist` posture may reach, comma-separated.
    pub net_allowlist: String,
    /// Whether a session may connect to TCP loopback listeners that the same
    /// session created (local dev servers and tests). Host services and other
    /// sessions stay unreachable, and closing the listener revokes the grant.
    /// Never agent-editable.
    pub cage_connect_loopback: bool,
    /// GitHub API host, e.g. `https://api.github.com`.
    pub github_api_base: String,
    /// GitHub web host used for the device-flow approval page.
    pub github_login_base: String,
    /// Base for the Git remotes a workspace clones from and pushes to.
    pub github_git_base: String,
    // ── Machine paths ─────────────────────────────────────────────────────
    //
    // Absolute paths on this host. Empty means "use the built-in default",
    // which is what the cage daemon's own unit uses, so an unset row behaves
    // exactly like a fresh install. They live here rather than in a file
    // because the database is the only configuration store: the one value that
    // cannot live in it is the database's own path, which is a launch argument.
    /// Cage control socket (`ripd`). Must match the daemon's `--socket`.
    pub cage_socket: String,
    /// Where `ripd` writes its audit trail; the server tails the same directory.
    pub cage_audit_dir: String,
    /// Base for per-session scratch directories.
    pub cage_scratch_dir: String,
    /// Shared read/execute directories (system binaries).
    pub cage_exec_dirs: String,
    /// Paths sessions may never touch, comma-separated.
    pub cage_protected_paths: String,
    /// Extra filesystem rules from the permissions editor, as a JSON array of
    /// `CageFsRule`. Empty means "no extra rules".
    pub cage_fs_rules: String,
    /// DNS resolvers sessions may use, comma-separated.
    pub cage_net_dns: String,
    /// Directory holding the uv/uvx binaries.
    pub cage_uv_bin_dir: String,
    /// Aggregate process limit per session. `None` keeps the built-in default.
    pub cage_pids_max: Option<u32>,
    /// Default command timeout in seconds. Zero keeps the built-in default.
    pub cage_timeout_secs: u64,
    /// Server-level gate allowing individual sessions to opt into Full Computer (`full_host`) mode.
    pub cage_allow_unrestricted_host: bool,
    /// Default state of Credential Guard when opening Full Computer mode in the UI.
    pub cage_default_credential_guard: bool,
    /// Optional idle timeout in minutes before Full Computer mode auto-relocks.
    pub cage_unrestricted_idle_mins: Option<u32>,
    /// Where GitHub workspaces are cloned on this host.
    pub github_projects_root: String,
    /// File holding the server's GitHub token.
    pub github_token_path: String,
}

/// Client configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientConfig {
    /// Server address to connect to
    pub server_addr: String,
    /// Theme name to use (file in `~/.ri/themes/<name>.toml`)
    pub theme: Option<String>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            server_addr: "127.0.0.1:7360".to_string(),
            theme: None,
        }
    }
}

impl ClientConfig {
    /// Get the websocket URL for the configured server.
    pub fn server_ws_url(&self) -> String {
        normalize_ws_url(&self.server_addr)
    }

    /// Get theme name, defaulting to "dark"
    pub fn theme_name(&self) -> &str {
        self.theme.as_deref().unwrap_or("dark")
    }
}

/// Web server configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebConfig {
    /// Web server bind address
    pub bind_addr: String,
    /// Backend websocket URL to proxy to
    pub backend_ws_url: String,
}

impl Default for WebConfig {
    fn default() -> Self {
        let client = ClientConfig::default();
        Self {
            bind_addr: "0.0.0.0:3000".to_string(),
            backend_ws_url: client.server_ws_url(),
        }
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1:7360".to_string(),
            model: ModelConfig::default(),
            max_connections: 100,
            connection_timeout_secs: 300,
            serper_api_key: None,
            auth_token: None,
            net_posture: NetPosture::Public,
            net_allowlist: String::new(),
            cage_connect_loopback: true,
            github_api_base: "https://api.github.com".to_string(),
            github_login_base: "https://github.com".to_string(),
            github_git_base: "https://github.com".to_string(),
            cage_socket: String::new(),
            cage_audit_dir: String::new(),
            cage_scratch_dir: String::new(),
            cage_exec_dirs: String::new(),
            cage_protected_paths: String::new(),
            cage_fs_rules: "[]".to_string(),
            cage_net_dns: String::new(),
            cage_uv_bin_dir: String::new(),
            cage_pids_max: None,
            cage_timeout_secs: 0,
            cage_allow_unrestricted_host: cfg!(target_os = "macos"),
            cage_default_credential_guard: true,
            cage_unrestricted_idle_mins: Some(30),
            github_projects_root: String::new(),
            github_token_path: String::new(),
        }
    }
}

fn normalize_ws_url(server_addr: &str) -> String {
    let trimmed = server_addr.trim();
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("ws://{trimmed}")
    };
    let Ok(mut url) = url::Url::parse(&candidate) else {
        return format!("ws://{}/v2/rpc", trimmed.trim_end_matches('/'));
    };
    match url.scheme() {
        "http" => {
            let _ = url.set_scheme("ws");
        }
        "https" => {
            let _ = url.set_scheme("wss");
        }
        "ws" | "wss" => {}
        _ => return format!("ws://{}/v2/rpc", trimmed.trim_end_matches('/')),
    }
    if url.path().is_empty() || url.path() == "/" {
        url.set_path("/v2/rpc");
    }
    url.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_summary_tolerates_legacy_gateway_shape() {
        // Live gateways may omit credential metadata (and include a secret
        // api_key). The list must still parse, degrading to "no credential".
        let raw = r#"{"name":"deepseek","api_url":"https://api.deepseek.com/v1","api_key":"sk-secret","category":"llm","config":"{}"}"#;
        let summary: ProviderSummary = serde_json::from_str(raw).unwrap();
        assert_eq!(summary.name, "deepseek");
        assert!(!summary.has_credential());
        assert_eq!(summary.credential_kind, ProviderCredentialKind::None);
        assert_eq!(summary.cached_model_count, 0);
    }

    #[test]
    fn test_client_server_ws_url_normalizes_plain_host_port() {
        let config = ClientConfig {
            server_addr: "127.0.0.1:7360".to_string(),
            theme: None,
        };

        assert_eq!(config.server_ws_url(), "ws://127.0.0.1:7360/v2/rpc");
    }

    #[test]
    fn test_client_server_ws_url_normalizes_http_and_ws_inputs() {
        let http = ClientConfig {
            server_addr: "http://example.com:7360".to_string(),
            theme: None,
        };
        let ws = ClientConfig {
            server_addr: "wss://example.com/socket".to_string(),
            theme: None,
        };

        assert_eq!(http.server_ws_url(), "ws://example.com:7360/v2/rpc");
        assert_eq!(ws.server_ws_url(), "wss://example.com/socket");
    }
}
