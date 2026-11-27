//! Shared handling for error bodies returned by OpenAI-compatible providers.

use serde::Deserialize;

const MAX_PROVIDER_ERROR_CHARS: usize = 500;

/// Extract a useful, bounded error detail without exposing an arbitrarily
/// large provider response to logs or user interfaces.
#[derive(Deserialize)]
struct ProviderErrorEnvelope {
    error: ProviderError,
}

#[derive(Deserialize)]
struct ProviderError {
    message: String,
}

pub fn provider_error_detail(body: &str) -> Option<String> {
    let detail = serde_json::from_str::<ProviderErrorEnvelope>(body)
        .map(|envelope| envelope.error.message)
        .unwrap_or_else(|_| body.to_string());
    let detail = detail.trim();
    if detail.is_empty() {
        return None;
    }

    Some(detail.chars().take(MAX_PROVIDER_ERROR_CHARS).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_structured_messages_and_ignores_empty_bodies() {
        assert_eq!(
            provider_error_detail(r#"{"error":{"message":"Invalid API key"}}"#).as_deref(),
            Some("Invalid API key")
        );
        assert_eq!(provider_error_detail("  \n\t "), None);
    }

    #[test]
    fn bounds_structured_and_plain_text_details_on_char_boundaries() {
        let long_unicode = "🦀".repeat(MAX_PROVIDER_ERROR_CHARS + 20);
        let structured = format!(r#"{{"error":{{"message":"{long_unicode}"}}}}"#);

        for body in [&structured, &long_unicode] {
            let detail = provider_error_detail(body).expect("detail");
            assert_eq!(detail.chars().count(), MAX_PROVIDER_ERROR_CHARS);
            assert!(detail.chars().all(|character| character == '🦀'));
        }
    }
}
