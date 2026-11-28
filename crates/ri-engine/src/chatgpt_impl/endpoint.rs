//! Provider endpoint classification and error messages.

use ri_sdk::api::{context_length_rejection, provider_error_detail, ContextLengthRejection};

pub fn provider_endpoint_requires_key(api_base: &str) -> bool {
    use url::Host;

    let Ok(url) = url::Url::parse(api_base) else {
        return true;
    };
    match url.host() {
        Some(Host::Domain(host)) => {
            !(host.eq_ignore_ascii_case("localhost") || host.ends_with(".local"))
        }
        Some(Host::Ipv4(ip)) => !(ip.is_loopback() || ip.is_private() || ip.is_link_local()),
        Some(Host::Ipv6(ip)) => {
            let first = ip.segments()[0];
            let unique_local = first & 0xfe00 == 0xfc00;
            let link_local = first & 0xffc0 == 0xfe80;
            !(ip.is_loopback() || unique_local || link_local)
        }
        None => true,
    }
}

/// A provider's refusal of one request.
///
/// Carried as a type rather than a formatted string so the prompt loop can tell
/// a request that outgrew the model window (recoverable: the provider has just
/// stated the real window) from every other failure (not recoverable).
#[derive(Debug)]
pub struct ProviderError {
    pub status: reqwest::StatusCode,
    /// Provider's own message, already bounded for logs and the UI.
    pub detail: Option<String>,
    /// Set when the refusal means "this request is longer than the window".
    pub context_length: Option<ContextLengthRejection>,
}

impl ProviderError {
    /// The window the provider named in a context-length refusal.
    ///
    /// `None` for every other failure, and for a refusal that states no number.
    pub fn stated_window(&self) -> Option<usize> {
        self.context_length
            .and_then(|rejection| rejection.window)
            .filter(|window| *window > 0)
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.detail.as_deref() {
            Some(detail) => write!(
                formatter,
                "Provider request failed ({}): {detail}",
                self.status
            ),
            None => write!(formatter, "Provider request failed ({})", self.status),
        }
    }
}

impl std::error::Error for ProviderError {}

/// Build the typed error for a non-success provider response body.
pub fn provider_error(status: reqwest::StatusCode, body: &str) -> ProviderError {
    ProviderError {
        status,
        detail: provider_error_detail(body),
        context_length: context_length_rejection(body),
    }
}

/// The `Display` form of [`provider_error`].
pub fn provider_error_message(status: reqwest::StatusCode, body: &str) -> String {
    provider_error(status, body).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const VLLM_REFUSAL: &str = r#"{"object":"error","message":"This model's maximum context length is 1048576 tokens. However, you requested 3713882 tokens (3713882 in the messages, 0 in the completion). Please reduce the length of the messages or completion.","type":"BadRequestError","code":400}"#;

    #[test]
    fn a_context_refusal_carries_the_window_the_provider_enforces() {
        let error = provider_error(reqwest::StatusCode::BAD_REQUEST, VLLM_REFUSAL);
        assert_eq!(error.stated_window(), Some(1_048_576));
        assert!(error.to_string().contains("maximum context length"));
    }

    #[test]
    fn other_failures_stay_plain_provider_errors() {
        let error = provider_error(
            reqwest::StatusCode::UNAUTHORIZED,
            r#"{"error":{"message":"Invalid API key"}}"#,
        );
        assert_eq!(error.stated_window(), None);
        assert_eq!(
            error.to_string(),
            "Provider request failed (401 Unauthorized): Invalid API key"
        );
        // A refusal without a number is still recoverable, just not learnable.
        let quiet = provider_error(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"Please reduce the length of the messages."}}"#,
        );
        assert_eq!(quiet.stated_window(), None);
        assert!(quiet.context_length.is_some());
        // A window of zero is not a usable budget.
        let zero = provider_error(
            reqwest::StatusCode::BAD_REQUEST,
            "This model's maximum context length is 0 tokens.",
        );
        assert_eq!(zero.stated_window(), None);
    }
}
