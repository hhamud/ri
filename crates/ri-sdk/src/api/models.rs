//! Provider-agnostic API payload models

use serde::{Deserialize, Serialize};

/// Provider model listing response (OpenAI-compatible)
#[derive(Debug, Clone, Deserialize)]
pub struct ModelsResponse {
    pub data: Vec<ModelDescriptor>,
}

/// Provider model descriptor.
///
/// Always parses the standard OpenAI `/v1/models` fields (`id`, `owned_by`,
/// `created`). When the provider also exposes Neuralwatt-style extension data
/// under `metadata`, those fields are parsed too — everything beyond `id` is
/// optional so bare OpenAI / DeepSeek / local LM Studio responses still
/// deserialize, with missing fields left as `None`.
#[derive(Debug, Clone, Deserialize)]
pub struct ModelDescriptor {
    pub id: String,
    #[serde(default)]
    pub owned_by: Option<String>,
    #[serde(default)]
    pub created: Option<i64>,
    /// Top-level context window, under whichever name the provider uses:
    /// DeepSeek publishes `context_window`, Neuralwatt `max_model_len`.
    #[serde(default, alias = "max_model_len")]
    pub context_window: Option<u32>,
    /// Top-level output cap, as DeepSeek publishes it (`max_output_tokens`).
    /// Neuralwatt nests the same fact under `metadata.limits`.
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    /// Provider-specific extension block (Neuralwatt `metadata`).
    #[serde(default)]
    pub metadata: Option<ModelMetadata>,
    /// Top-level input modalities, as DeepSeek declares them
    /// (`["text", "image"]`). Present means the listing is a capability
    /// report; absent leaves capabilities unknown.
    #[serde(default)]
    pub input_modalities: Option<Vec<String>>,
}

/// Neuralwatt `metadata` block.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct ModelMetadata {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Underlying model provider, e.g. "Z.ai", "Moonshot AI".
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub pricing: Option<ModelPricingRaw>,
    #[serde(default)]
    pub capabilities: Option<ModelCapabilitiesRaw>,
    #[serde(default)]
    pub limits: Option<ModelLimitsRaw>,
}

/// Raw pricing as returned by the provider (per-million-token, USD).
#[derive(Debug, Clone, Deserialize, Default)]
pub struct ModelPricingRaw {
    #[serde(default)]
    pub input_per_million: Option<f64>,
    #[serde(default)]
    pub output_per_million: Option<f64>,
    #[serde(default)]
    pub cached_input_per_million: Option<f64>,
}

/// Raw capability flags as returned by the provider.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct ModelCapabilitiesRaw {
    #[serde(default)]
    pub tools: Option<bool>,
    #[serde(default)]
    pub vision: Option<bool>,
    #[serde(default)]
    pub reasoning: Option<bool>,
    #[serde(default)]
    pub json_mode: Option<bool>,
    #[serde(default)]
    pub streaming: Option<bool>,
}

/// Raw per-model limits as returned by the provider.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct ModelLimitsRaw {
    #[serde(default)]
    pub max_context_length: Option<u32>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
}

/// Cached model info — the typed, persisted representation of a discovered
/// model. Stored in the `provider_models` DB table and served to the frontend
/// model picker. Missing provider fields stay `None`; there is no built-in
/// fallback registry that fills them from a hardcoded table.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CachedModelInfo {
    pub provider_name: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ModelCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricing>,
    /// Unix timestamp (seconds) of the last successful refresh.
    pub fetched_at: i64,
}

/// Normalized capability flags for a cached model.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelCapabilities {
    pub tools: bool,
    pub vision: bool,
    pub reasoning: bool,
    pub json_mode: bool,
    pub streaming: bool,
}

/// Normalized per-million-token pricing for a cached model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelPricing {
    pub input: f64,
    pub output: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
}

impl ModelDescriptor {
    /// Convert a freshly-fetched descriptor into its cached representation.
    ///
    /// Reads `metadata.limits.max_context_length`, falling back to the
    /// top-level window (`context_window` on DeepSeek, `max_model_len` on
    /// Neuralwatt) — all API-supplied, never hardcoded. Any field the provider
    /// did not expose stays `None`.
    pub fn into_cached(self, provider_name: &str, fetched_at: i64) -> CachedModelInfo {
        let mut info = CachedModelInfo {
            provider_name: provider_name.to_string(),
            id: self.id,
            display_name: None,
            owned_by: self.owned_by,
            context_window: self.context_window,
            max_output_tokens: self.max_output_tokens,
            capabilities: None,
            pricing: None,
            fetched_at,
        };

        // A top-level modality list is a capability report of its own: DeepSeek
        // declares `["text", "image"]` there, and "text only" is an explicit
        // negative rather than an unknown.
        let declared_image = self.input_modalities.as_ref().is_some_and(|modalities| {
            modalities
                .iter()
                .any(|modality| modality.trim().eq_ignore_ascii_case("image"))
        });

        if let Some(meta) = self.metadata {
            info.display_name = meta.display_name;
            if let Some(limits) = meta.limits {
                // limits.max_context_length overrides the top-level field when present.
                if let Some(ctx) = limits.max_context_length {
                    info.context_window = Some(ctx);
                }
                info.max_output_tokens = limits.max_output_tokens;
            }
            info.capabilities = meta.capabilities.map(|c| ModelCapabilities {
                tools: c.tools.unwrap_or(false),
                vision: c.vision.unwrap_or(false) || declared_image,
                reasoning: c.reasoning.unwrap_or(false),
                json_mode: c.json_mode.unwrap_or(false),
                streaming: c.streaming.unwrap_or(false),
            });
            info.pricing = meta.pricing.map(|p| ModelPricing {
                input: p.input_per_million.unwrap_or(0.0),
                output: p.output_per_million.unwrap_or(0.0),
                cache_read: p.cached_input_per_million,
            });
        }

        if info.capabilities.is_none() && self.input_modalities.is_some() {
            info.capabilities = Some(ModelCapabilities {
                vision: declared_image,
                ..ModelCapabilities::default()
            });
        }

        info
    }
}

/// Chat completion request
#[derive(Debug, Clone, Serialize)]
pub struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<ToolDefinition>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "reasoning_effort")]
    pub reasoning_effort: Option<String>,
    pub stream: bool,
}

/// Chat message
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
}

/// Tool definition for API
#[derive(Debug, Clone, Serialize)]
pub struct ToolDefinition {
    #[serde(rename = "type")]
    pub tool_type: String,
    pub function: FunctionDefinition,
}

/// Function definition
#[derive(Debug, Clone, Serialize)]
pub struct FunctionDefinition {
    pub name: String,
    pub description: String,
    pub parameters: schemars::schema::RootSchema,
}

/// Chat completion response (non-streaming)
#[derive(Debug, Clone, Deserialize)]
pub struct ChatCompletionResponse {
    pub id: String,
    pub choices: Vec<Choice>,
}

/// Choice in response
#[derive(Debug, Clone, Deserialize)]
pub struct Choice {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<ChatMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta: Option<DeltaMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
}

/// Delta message for streaming
#[derive(Debug, Clone, Deserialize, Default)]
pub struct DeltaMessage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallChunk>>,
}

/// Tool call chunk from streaming response
#[derive(Debug, Clone, Deserialize)]
pub struct ToolCallChunk {
    pub index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub tool_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<FunctionCallChunk>,
}

/// Function call chunk
#[derive(Debug, Clone, Deserialize)]
pub struct FunctionCallChunk {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

/// Tool call (complete)
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEURALWATT_FIXTURE: &str = r#"{
        "object": "list",
        "data": [{
            "id": "zai-org/GLM-5.1-FP8",
            "object": "model",
            "created": 1775781567,
            "owned_by": "neuralwatt",
            "max_model_len": 202752,
            "metadata": {
                "display_name": "GLM 5.1",
                "description": "GLM 5.1 base model.",
                "provider": "Z.ai",
                "huggingface_id": "zai-org/GLM-5.1-FP8",
                "pricing": {
                    "input_per_million": 0.35,
                    "output_per_million": 1.38,
                    "cached_input_per_million": 0.0875,
                    "cached_output_per_million": null,
                    "currency": "USD",
                    "pricing_tbd": false
                },
                "capabilities": {
                    "tools": true,
                    "json_mode": true,
                    "vision": false,
                    "reasoning": true,
                    "reasoning_effort": false,
                    "streaming": true,
                    "system_role": true,
                    "developer_role": false
                },
                "limits": {
                    "max_context_length": 202752,
                    "max_output_tokens": 16384,
                    "max_images": null
                },
                "deprecated": false,
                "deprecated_message": null
            }
        }]
    }"#;

    /// Bare OpenAI-style response: only the standard fields, no metadata.
    const OPENAI_FIXTURE: &str = r#"{
        "object": "list",
        "data": [
            { "id": "gpt-4o", "object": "model", "created": 1686935002, "owned_by": "openai" },
            { "id": "gpt-4o-mini", "object": "model", "created": 1721262241, "owned_by": "openai" }
        ]
    }"#;

    /// DeepSeek-style response: standard fields only.
    const DEEPSEEK_FIXTURE: &str = r#"{
        "object": "list",
        "data": [
            { "id": "deepseek-chat", "object": "model", "created": 1718600000, "owned_by": "deepseek" },
            { "id": "deepseek-reasoner", "object": "model", "created": 1718600100, "owned_by": "deepseek" }
        ]
    }"#;

    /// Local LM Studio response: id only, no owned_by, no created.
    const LMSTUDIO_FIXTURE: &str = r#"{
        "object": "list",
        "data": [
            { "id": "qwen3.5-35b-a3b", "object": "model" },
            { "id": "llama-3.3-70b", "object": "model" }
        ]
    }"#;

    #[test]
    fn parse_neuralwatt_full_metadata() {
        let resp: ModelsResponse = serde_json::from_str(NEURALWATT_FIXTURE).unwrap();
        assert_eq!(resp.data.len(), 1);
        let m = resp.data.into_iter().next().unwrap();
        assert_eq!(m.id, "zai-org/GLM-5.1-FP8");
        assert_eq!(m.owned_by.as_deref(), Some("neuralwatt"));
        assert_eq!(m.created, Some(1775781567));
        assert_eq!(m.context_window, Some(202752));
        assert!(m.metadata.is_some());

        let cached = m.into_cached("neuralwatt", 1_700_000_000);
        assert_eq!(cached.id, "zai-org/GLM-5.1-FP8");
        assert_eq!(cached.provider_name, "neuralwatt");
        assert_eq!(cached.display_name.as_deref(), Some("GLM 5.1"));
        assert_eq!(cached.context_window, Some(202752));
        assert_eq!(cached.max_output_tokens, Some(16384));
        let caps = cached.capabilities.expect("capabilities");
        assert!(caps.tools && caps.json_mode && caps.reasoning && caps.streaming);
        assert!(!caps.vision);
        let pricing = cached.pricing.expect("pricing");
        assert_eq!(pricing.input, 0.35);
        assert_eq!(pricing.output, 1.38);
        assert_eq!(pricing.cache_read, Some(0.0875));
        assert_eq!(cached.fetched_at, 1_700_000_000);
    }

    #[test]
    fn parse_openai_bare_fields_stay_none() {
        let resp: ModelsResponse = serde_json::from_str(OPENAI_FIXTURE).unwrap();
        let m: Vec<_> = resp
            .data
            .into_iter()
            .map(|m| m.into_cached("openai", 0))
            .collect();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].id, "gpt-4o");
        assert_eq!(m[0].owned_by.as_deref(), Some("openai"));
        // No metadata → no context window / max output / capabilities / pricing.
        assert_eq!(m[0].context_window, None);
        assert_eq!(m[0].max_output_tokens, None);
        assert!(m[0].capabilities.is_none());
        assert!(m[0].pricing.is_none());
    }

    #[test]
    fn parse_deepseek_bare_fields_stay_none() {
        let resp: ModelsResponse = serde_json::from_str(DEEPSEEK_FIXTURE).unwrap();
        let cached: Vec<_> = resp
            .data
            .into_iter()
            .map(|m| m.into_cached("deepseek", 0))
            .collect();
        assert_eq!(cached.len(), 2);
        assert_eq!(cached[0].id, "deepseek-chat");
        assert_eq!(cached[0].owned_by.as_deref(), Some("deepseek"));
        assert_eq!(cached[0].context_window, None);
        assert!(cached[0].capabilities.is_none());
        assert!(cached[0].pricing.is_none());
    }

    /// A DeepSeek `/models` item as their docs document it: the window and the
    /// output cap are top-level fields beside `input_modalities`.
    const DEEPSEEK_CATALOG_FIXTURE: &str = r#"{
        "object": "list",
        "data": [{
            "id": "deepseek-flash",
            "object": "model",
            "owned_by": "deepseek",
            "name": "DeepSeek-V4.1-Flash",
            "context_window": 1048576,
            "max_output_tokens": 393216,
            "input_modalities": ["text", "image"],
            "output_modalities": ["text"]
        }]
    }"#;

    #[test]
    fn deepseek_published_window_reaches_the_cache() {
        let resp: ModelsResponse = serde_json::from_str(DEEPSEEK_CATALOG_FIXTURE).unwrap();
        let cached = resp
            .data
            .into_iter()
            .next()
            .expect("one model")
            .into_cached("deepseek", 0);
        assert_eq!(
            cached.context_window,
            Some(1_048_576),
            "a window the provider publishes must not be dropped: the engine then \
             enforces a made-up default instead of the model's real limit"
        );
        assert_eq!(cached.max_output_tokens, Some(393_216));
    }

    #[test]
    fn parse_lmstudio_minimal() {
        let resp: ModelsResponse = serde_json::from_str(LMSTUDIO_FIXTURE).unwrap();
        let cached: Vec<_> = resp
            .data
            .into_iter()
            .map(|m| m.into_cached("lmstudio", 0))
            .collect();
        assert_eq!(cached.len(), 2);
        assert_eq!(cached[0].id, "qwen3.5-35b-a3b");
        assert_eq!(cached[0].owned_by, None);
        assert_eq!(cached[0].context_window, None);
        assert_eq!(cached[0].max_output_tokens, None);
        assert!(cached[0].capabilities.is_none());
        assert!(cached[0].pricing.is_none());
    }

    #[test]
    fn into_cached_limit_overrides_top_level_max_model_len() {
        // Both max_model_len and limits.max_context_length present: limit wins.
        let json = r#"{
            "id": "x", "max_model_len": 100000,
            "metadata": { "limits": { "max_context_length": 200000, "max_output_tokens": 8192 } }
        }"#;
        let m: ModelDescriptor = serde_json::from_str(json).unwrap();
        let cached = m.into_cached("p", 0);
        assert_eq!(cached.context_window, Some(200000));
        assert_eq!(cached.max_output_tokens, Some(8192));
    }

    #[test]
    fn into_cached_uses_top_level_max_model_len_when_no_limits() {
        let json = r#"{ "id": "x", "max_model_len": 4096, "metadata": { "display_name": "X" } }"#;
        let m: ModelDescriptor = serde_json::from_str(json).unwrap();
        let cached = m.into_cached("p", 0);
        assert_eq!(cached.context_window, Some(4096));
        assert_eq!(cached.display_name.as_deref(), Some("X"));
        assert_eq!(cached.max_output_tokens, None);
    }

    #[test]
    fn input_modalities_declares_image_input() {
        // DeepSeek-style: image input declared via the top-level modalities.
        let image: ModelDescriptor = serde_json::from_str(
            r#"{ "id": "deepseek-flash", "input_modalities": ["text", "image"] }"#,
        )
        .unwrap();
        let caps = image
            .into_cached("deepseek", 0)
            .capabilities
            .expect("report");
        assert!(
            caps.vision,
            "image modality must mark the model vision-capable"
        );

        // Matching is case-insensitive and trims whitespace.
        let padded: ModelDescriptor =
            serde_json::from_str(r#"{ "id": "x", "input_modalities": [" Image "] }"#).unwrap();
        assert!(
            padded
                .into_cached("p", 0)
                .capabilities
                .expect("report")
                .vision
        );

        // Declared without image is an explicit negative, not "unknown".
        let text_only: ModelDescriptor =
            serde_json::from_str(r#"{ "id": "deepseek-v4-pro", "input_modalities": ["text"] }"#)
                .unwrap();
        let caps = text_only
            .into_cached("deepseek", 0)
            .capabilities
            .expect("report");
        assert!(!caps.vision);

        // No modalities and no metadata stays unknown.
        let bare: ModelDescriptor = serde_json::from_str(r#"{ "id": "bare" }"#).unwrap();
        assert!(bare.into_cached("p", 0).capabilities.is_none());

        // Metadata flags are preserved; image from either source wins.
        let both: ModelDescriptor = serde_json::from_str(
            r#"{ "id": "m", "input_modalities": ["text", "image"], "metadata": { "capabilities": {
                "tools": true, "json_mode": true, "reasoning": true, "streaming": true, "vision": false } } }"#,
        )
        .unwrap();
        let caps = both.into_cached("p", 0).capabilities.expect("report");
        assert!(caps.vision && caps.tools && caps.json_mode && caps.reasoning && caps.streaming);

        // Metadata vision true with a text-only modality list still reports vision.
        let meta_wins: ModelDescriptor = serde_json::from_str(
            r#"{ "id": "m2", "input_modalities": ["text"], "metadata": { "capabilities": { "vision": true } } }"#,
        )
        .unwrap();
        assert!(
            meta_wins
                .into_cached("p", 0)
                .capabilities
                .expect("report")
                .vision
        );
    }
}
