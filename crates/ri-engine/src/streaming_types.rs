//! OpenAI-compatible chat completion streaming types.
//! Replaces raw serde_json::Value access with typed structs.

use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct ChatCompletionChunk {
    #[serde(default)]
    pub choices: Vec<ChoiceChunk>,
    #[serde(default)]
    pub usage: Option<UsageInfo>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ChoiceChunk {
    pub delta: DeltaContent,
    #[allow(dead_code)]
    pub index: Option<u64>,
}

/// A provider omits whichever of these it is not sending. Without `default`,
/// a reasoning-only delta fails to parse and the thought is thrown away with
/// the whole chunk. `reasoning` is the same text under the other common name.
#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct DeltaContent {
    pub content: Option<String>,
    #[serde(rename = "reasoning_content", alias = "reasoning")]
    pub reasoning_content: Option<String>,
    pub tool_calls: Option<Vec<ToolCallDelta>>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ToolCallDelta {
    pub index: Option<u64>,
    pub id: Option<String>,
    #[serde(rename = "function")]
    pub function: Option<ToolFunctionDelta>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ToolFunctionDelta {
    pub name: Option<String>,
    pub arguments: Option<String>,
}

#[derive(Debug, Deserialize, Default, Serialize)]
#[serde(default)]
pub struct UsageInfo {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub prompt_cache_hit_tokens: Option<u64>,
    pub prompt_cache_miss_tokens: Option<u64>,
    #[serde(rename = "prompt_tokens_details")]
    pub prompt_tokens_details: Option<TokenDetails>,
}

#[derive(Debug, Deserialize, Default, Serialize)]
pub struct TokenDetails {
    pub cached_tokens: Option<u64>,
    pub prompt_cache_miss_tokens: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_content_chunk_without_reasoning_still_parses() {
        let raw = r#"{"choices":[{"delta":{"content":"hi"}}]}"#;
        let chunk: ChatCompletionChunk = serde_json::from_str(raw).unwrap();
        assert_eq!(chunk.choices[0].delta.content.as_deref(), Some("hi"));
        assert!(chunk.choices[0].delta.reasoning_content.is_none());
    }

    #[test]
    fn a_reasoning_chunk_without_content_still_parses() {
        let raw = r#"{"choices":[{"delta":{"reasoning_content":"think"}}]}"#;
        let chunk: ChatCompletionChunk = serde_json::from_str(raw).unwrap();
        assert_eq!(
            chunk.choices[0].delta.reasoning_content.as_deref(),
            Some("think")
        );
        assert!(chunk.choices[0].delta.content.is_none());
    }

    #[test]
    fn reasoning_is_accepted_under_either_name() {
        let raw = r#"{"choices":[{"delta":{"reasoning":"think"}}]}"#;
        let chunk: ChatCompletionChunk = serde_json::from_str(raw).unwrap();
        assert_eq!(
            chunk.choices[0].delta.reasoning_content.as_deref(),
            Some("think")
        );
    }
}
