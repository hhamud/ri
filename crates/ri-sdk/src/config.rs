use serde::{Deserialize, Serialize};

pub use crate::tool::ToolOperation;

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

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingLevel {
    None,
    Minimal,
    Low,
    Medium,
    #[default]
    High,
    Max,
}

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

    pub fn reasoning_effort(self) -> Option<&'static str> {
        match self {
            ThinkingLevel::None => None,
            ThinkingLevel::Minimal | ThinkingLevel::Low => Some("low"),
            ThinkingLevel::Medium => Some("medium"),
            ThinkingLevel::High | ThinkingLevel::Max => Some("high"),
        }
    }

    pub fn reasoning_effort_for_model(self, model_id: &str) -> Option<&'static str> {
        if !model_supports_reasoning_effort(model_id) {
            return None;
        }
        self.reasoning_effort()
    }
}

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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCategory {
    #[default]
    Llm,
    Misc,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCredentialKind {
    #[default]
    None,
    ApiKey,
    #[serde(rename = "oauth")]
    OAuth,
}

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
    pub fn has_credential(&self) -> bool {
        !matches!(self.credential_kind, ProviderCredentialKind::None)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OAuthStatus {
    Valid,
    Expiring,
    Expired,
    ReauthRequired,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderConfig {
    pub name: String,
    pub api_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub category: ProviderCategory,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelConfig {
    pub model: String,
    pub api_url: String,
    pub api_key: Option<String>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    #[serde(default)]
    pub thinking_level: ThinkingLevel,
    #[serde(default)]
    pub context: crate::context::ContextConfig,
    #[serde(default)]
    pub web_extractor: Option<WebExtractorConfig>,
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_describer: Option<VisionDescriberConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_origin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebExtractorConfig {
    pub model: String,
    pub api_url: String,
    pub api_key: Option<String>,
    pub max_tokens: u32,
    pub timeout_secs: u64,
    pub max_retries: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VisionDescriberConfig {
    pub model: String,
    pub api_url: String,
    pub api_key: Option<String>,
    pub max_tokens: u32,
    pub timeout_secs: u64,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "sqlx", derive(sqlx::FromRow))]
pub struct ServerConfig {
    pub bind_addr: String,
    pub model: ModelConfig,
    pub max_connections: usize,
    pub connection_timeout_secs: u64,
    pub serper_api_key: Option<String>,
    pub auth_token: Option<String>,
    pub net_posture: NetPosture,
    pub net_allowlist: String,
    pub cage_connect_loopback: bool,
    pub github_api_base: String,
    pub github_login_base: String,
    pub github_git_base: String,
    pub cage_socket: String,
    pub cage_audit_dir: String,
    pub cage_scratch_dir: String,
    pub cage_exec_dirs: String,
    pub cage_protected_paths: String,
    pub cage_fs_rules: String,
    pub cage_net_dns: String,
    pub cage_uv_bin_dir: String,
    pub cage_pids_max: Option<u32>,
    pub cage_timeout_secs: u64,
    pub cage_allow_unrestricted_host: bool,
    pub cage_default_credential_guard: bool,
    pub cage_unrestricted_idle_mins: Option<u32>,
    pub github_projects_root: String,
    pub github_token_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientConfig {
    pub server_addr: String,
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
    pub fn server_ws_url(&self) -> String {
        normalize_ws_url(&self.server_addr)
    }

    pub fn theme_name(&self) -> &str {
        self.theme.as_deref().unwrap_or("dark")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebConfig {
    pub bind_addr: String,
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
