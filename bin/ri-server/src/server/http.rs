//! HTTP request handlers organized by concern.
use axum::http::{header, HeaderMap};
use serde::Deserialize;

/// Optional `?token=` query parameter accepted by WS/HTTP handlers.
#[derive(Debug, Deserialize, Default)]
pub struct AuthQuery {
    pub token: Option<String>,
}

/// Check a request against the server's configured auth token.
///
/// When `config.auth_token` is `None`, auth is disabled and every request is
/// allowed. Otherwise the request must supply the token either as `?token=`
/// or as an `Authorization: Bearer <token>` header.
pub fn is_authorized(
    config: &ri_sdk::config::ServerConfig,
    token: Option<&str>,
    headers: &HeaderMap,
) -> bool {
    let Some(expected) = config.auth_token.as_deref() else {
        return true;
    };
    if token == Some(expected) {
        return true;
    }
    if let Some(value) = headers.get(header::AUTHORIZATION) {
        if let Ok(value) = value.to_str() {
            if let Some(bearer) = value.strip_prefix("Bearer ") {
                return bearer == expected;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;
    use ri_sdk::config::ServerConfig;

    fn cfg(token: &str) -> ServerConfig {
        ServerConfig {
            auth_token: Some(token.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn auth_disabled_when_token_missing() {
        let headers = HeaderMap::new();
        let config = ServerConfig::default();
        assert!(config.auth_token.is_none());
        assert!(is_authorized(&config, None, &headers));
        assert!(is_authorized(&config, Some("anything"), &headers));
    }

    #[test]
    fn auth_accepts_query_token() {
        let headers = HeaderMap::new();
        assert!(is_authorized(&cfg("secret"), Some("secret"), &headers));
        assert!(!is_authorized(&cfg("secret"), Some("wrong"), &headers));
        assert!(!is_authorized(&cfg("secret"), None, &headers));
    }

    #[test]
    fn auth_accepts_bearer_header() {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer secret".parse().unwrap());
        assert!(is_authorized(&cfg("secret"), None, &headers));
        let mut bad = HeaderMap::new();
        bad.insert(header::AUTHORIZATION, "Bearer nope".parse().unwrap());
        assert!(!is_authorized(&cfg("secret"), None, &bad));
    }
}
