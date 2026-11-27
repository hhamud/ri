use ri_sdk::api::models::{
    CachedModelInfo, ChatCompletionResponse, Choice, DeltaMessage, ModelCapabilities,
    ModelDescriptor, ModelMetadata, ModelPricing, ModelsResponse,
};
use ri_sdk::config::{ModelConfig, ServerConfig, WebConfig};

pub fn models(data: &[u8]) {
    let _ = serde_json::from_slice::<ModelsResponse>(data);
    let _ = serde_json::from_slice::<ModelDescriptor>(data);
    let _ = serde_json::from_slice::<ModelMetadata>(data);
    let _ = serde_json::from_slice::<CachedModelInfo>(data);
    let _ = serde_json::from_slice::<ModelCapabilities>(data);
    let _ = serde_json::from_slice::<ModelPricing>(data);
    let _ = serde_json::from_slice::<ChatCompletionResponse>(data);
    let _ = serde_json::from_slice::<Choice>(data);
    let _ = serde_json::from_slice::<DeltaMessage>(data);
    let _ = serde_json::from_slice::<ModelConfig>(data);
    let _ = serde_json::from_slice::<ServerConfig>(data);
    let _ = serde_json::from_slice::<WebConfig>(data);
    // TOML config documents
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = toml::from_str::<ServerConfig>(s);
        let _ = toml::from_str::<ModelConfig>(s);
        let _ = toml::from_str::<WebConfig>(s);
    }
}
