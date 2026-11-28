//! Outbound provider requests and usage accounting.

use crate::EngineEvent;
use anyhow::Result;
use ri_sdk::protocol::TokenUsage;

pub use super::endpoint::{
    provider_endpoint_requires_key, provider_error, provider_error_message, ProviderError,
};

pub async fn send_chat_request(
    client: &reqwest::Client,
    api_base: &str,
    api_key: Option<&str>,
    chatgpt_origin: Option<&str>,
    request_body: &crate::api_types::ChatCompletionRequest,
    event_tx: &tokio::sync::mpsc::UnboundedSender<EngineEvent>,
    cancel_token: &tokio_util::sync::CancellationToken,
) -> Result<(Option<super::chatgpt::ChatGptSession>, reqwest::Response)> {
    let chatgpt = api_key.and_then(super::chatgpt::chatgpt_session);
    let request_url = if chatgpt.is_some() {
        format!(
            "{}/responses",
            super::chatgpt::chatgpt_backend_origin(chatgpt_origin)
        )
    } else {
        format!("{}/chat/completions", api_base.trim_end_matches('/'))
    };
    let mut request_builder = client
        .post(request_url)
        .header("Content-Type", "application/json");
    if let Some(session) = chatgpt.as_ref() {
        request_builder = request_builder
            .header("Accept", "text/event-stream")
            .header("originator", "codex_cli_rs")
            .header("User-Agent", "codex_cli_rs/0.0.0")
            .header("ChatGPT-Account-ID", &session.account_id);
    }
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        request_builder = request_builder.header("Authorization", format!("Bearer {}", key));
    }

    let request_builder = if chatgpt.is_some() {
        request_builder.json(&super::chatgpt::responses_body(request_body))
    } else {
        request_builder.json(&provider_body(api_base, request_body)?)
    };
    let response = super::connection_retry::send(request_builder, event_tx, cancel_token).await?;
    let is_chatgpt = chatgpt.is_some();

    if !response.status().is_success() {
        let status = response.status();
        if is_chatgpt {
            let _ = response.text().await;
            anyhow::bail!("Provider request failed ({status})");
        }
        let error_text = response.text().await?;
        // Typed so the prompt loop can recover from a request that outgrew the
        // model window instead of ending the turn on the provider's wording.
        return Err(super::endpoint::provider_error(status, &error_text).into());
    }
    Ok((chatgpt, response))
}

// DeepSeek enables high thinking when the toggle is omitted. RI represents
// thinking off with no reasoning_effort, so send the explicit provider toggle.
fn provider_body(
    api_base: &str,
    request: &crate::api_types::ChatCompletionRequest,
) -> Result<serde_json::Value> {
    let mut body = serde_json::to_value(request)?;
    if reqwest::Url::parse(api_base)
        .ok()
        .is_some_and(|url| url.host_str() == Some("api.deepseek.com"))
    {
        body["thinking"] = serde_json::json!({
            "type": if request.reasoning_effort.is_some() { "enabled" } else { "disabled" }
        });
    }
    Ok(body)
}

#[cfg(test)]
mod thinking_tests {
    use super::provider_body;
    use crate::api_types::ChatCompletionRequest;

    #[test]
    fn deepseek_requires_an_explicit_toggle_but_other_providers_do_not() {
        let mut request: ChatCompletionRequest = serde_json::from_value(serde_json::json!({
            "model": "deepseek-flash", "messages": [], "stream": true
        }))
        .unwrap();
        let body = provider_body("https://api.deepseek.com/v1", &request).unwrap();
        assert_eq!(body["thinking"]["type"], "disabled");
        request.reasoning_effort = Some("low".to_owned());
        let body = provider_body("https://api.deepseek.com", &request).unwrap();
        assert_eq!(body["thinking"]["type"], "enabled");
        assert_eq!(body["reasoning_effort"], "low");
        assert!(provider_body("https://api.openai.com/v1", &request)
            .unwrap()
            .get("thinking")
            .is_none());
        assert!(
            provider_body("https://api.deepseek.com.example/v1", &request)
                .unwrap()
                .get("thinking")
                .is_none()
        );
    }
}

pub fn accumulate_usage(total: &mut TokenUsage, usage: &crate::streaming_types::UsageInfo) {
    let prompt = usage.prompt_tokens.unwrap_or(0) as u32;
    let cache_hit = Some(usage)
        .and_then(|u| {
            u.prompt_cache_hit_tokens.or_else(|| {
                u.prompt_tokens_details
                    .as_ref()
                    .and_then(|d| d.cached_tokens)
            })
        })
        .unwrap_or(0) as u32;
    let cache_miss = Some(usage)
        .and_then(|u| {
            u.prompt_cache_miss_tokens.or_else(|| {
                u.prompt_tokens_details
                    .as_ref()
                    .and_then(|d| d.prompt_cache_miss_tokens)
            })
        })
        .map(|v| v as u32)
        .unwrap_or_else(|| prompt.saturating_sub(cache_hit));

    total.prompt_tokens += prompt;
    total.completion_tokens += usage.completion_tokens.unwrap_or(0) as u32;
    total.total_tokens += usage.total_tokens.unwrap_or(0) as u32;
    total.cache_hit_tokens += cache_hit;
    total.cache_miss_tokens += cache_miss;
}
