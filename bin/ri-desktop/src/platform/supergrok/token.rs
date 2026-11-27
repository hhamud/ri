use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ri_sdk::protocol::client::OAuthCredentialPayload;

use super::super::error::{PlatformError, PlatformErrorKind, Result};
use super::*;

pub(super) fn with_runtime<T>(
    work: impl FnOnce(&tokio::runtime::Runtime) -> Result<T>,
) -> Result<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| PlatformError::new("xAI login", PlatformErrorKind::RuntimeUnavailable))?;
    work(&runtime)
}

pub(super) fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

pub(super) async fn discover() -> Result<(String, String)> {
    let issuer =
        openidconnect::IssuerUrl::new("https://auth.x.ai".to_string()).map_err(|source| {
            PlatformError::with_source(
                "xAI OIDC discovery",
                PlatformErrorKind::InvalidEndpointUrl("https://auth.x.ai".to_string()),
                source,
            )
        })?;
    let metadata = openidconnect::core::CoreProviderMetadata::discover_async(
        issuer,
        openidconnect::reqwest::async_http_client,
    )
    .await
    .map_err(|source| {
        PlatformError::with_source("xAI OIDC discovery", PlatformErrorKind::Discovery, source)
    })?;
    let authorization = metadata.authorization_endpoint().url().to_string();
    let token = metadata
        .token_endpoint()
        .ok_or_else(|| {
            PlatformError::new(
                "xAI OIDC discovery",
                PlatformErrorKind::MissingField("token_endpoint"),
            )
        })?
        .url()
        .to_string();
    validate_endpoint(&authorization)?;
    validate_endpoint(&token)?;
    Ok((authorization, token))
}

pub(super) fn validate_endpoint(endpoint: &str) -> Result<()> {
    let url = url::Url::parse(endpoint).map_err(|source| {
        PlatformError::with_source(
            "xAI OAuth endpoint validation",
            PlatformErrorKind::InvalidEndpointUrl(endpoint.to_string()),
            source,
        )
    })?;
    if url.scheme() != "https" {
        return Err(PlatformError::new(
            "xAI OAuth endpoint validation",
            PlatformErrorKind::EndpointNotHttps(endpoint.to_string()),
        ));
    }
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if host != "x.ai" && !host.ends_with(".x.ai") {
        return Err(PlatformError::new(
            "xAI OAuth endpoint validation",
            PlatformErrorKind::EndpointHost(endpoint.to_string()),
        ));
    }
    Ok(())
}

pub(super) async fn exchange(
    token_endpoint: &str,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
    challenge: &str,
) -> Result<OAuthCredentialPayload> {
    validate_endpoint(token_endpoint)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| PlatformError::new("xAI request", PlatformErrorKind::Request))?;
    let response = client
        .post(token_endpoint)
        .header("Accept", "application/json")
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", CLIENT_ID),
            ("code_verifier", verifier),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
        ])
        .send()
        .await
        .map_err(|_| PlatformError::new("xAI token exchange", PlatformErrorKind::Request))?;
    let status = response.status();
    let text = response.text().await.map_err(|source| {
        PlatformError::with_source("xAI token exchange", PlatformErrorKind::ReadBody, source)
    })?;
    if !status.is_success() {
        return Err(PlatformError::new(
            "xAI token exchange",
            PlatformErrorKind::HttpStatusBody {
                status: status.as_u16(),
                body: summarize_token_error(&text),
            },
        ));
    }
    let payload: TokenResponse = serde_json::from_str(&text).map_err(|source| {
        PlatformError::with_source("xAI token exchange", PlatformErrorKind::InvalidJson, source)
    })?;
    let access = payload.access();
    let refresh = payload.refresh();
    if access.is_empty() {
        return Err(PlatformError::new(
            "xAI token exchange",
            PlatformErrorKind::MissingField("access_token"),
        ));
    }
    if refresh.is_empty() {
        return Err(PlatformError::new(
            "xAI token exchange",
            PlatformErrorKind::MissingField("refresh_token"),
        ));
    }
    let expires_at = expiry_secs(payload.expires_in, &access);
    Ok(oauth_from_tokens(
        access,
        refresh,
        expires_at,
        token_endpoint.to_string(),
    ))
}

pub(super) async fn refresh_token_grant(
    token_endpoint: &str,
    refresh: &str,
) -> Result<OAuthCredentialPayload> {
    validate_endpoint(token_endpoint)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| PlatformError::new("xAI request", PlatformErrorKind::Request))?;
    let response = client
        .post(token_endpoint)
        .header("Accept", "application/json")
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", CLIENT_ID),
        ])
        .send()
        .await
        .map_err(|_| PlatformError::new("xAI token refresh", PlatformErrorKind::Request))?;
    let status = response.status();
    let text = response.text().await.map_err(|source| {
        PlatformError::with_source("xAI token refresh", PlatformErrorKind::ReadBody, source)
    })?;
    if !status.is_success() {
        return Err(PlatformError::new(
            "xAI token refresh",
            PlatformErrorKind::HttpStatusBody {
                status: status.as_u16(),
                body: summarize_token_error(&text),
            },
        ));
    }
    let payload: TokenResponse = serde_json::from_str(&text).map_err(|source| {
        PlatformError::with_source("xAI token refresh", PlatformErrorKind::InvalidJson, source)
    })?;
    let access = payload.access();
    let rotated = payload.refresh();
    if access.is_empty() {
        return Err(PlatformError::new(
            "xAI token refresh",
            PlatformErrorKind::MissingField("access_token"),
        ));
    }
    let refresh_token = if rotated.is_empty() {
        refresh.to_string()
    } else {
        rotated
    };
    let expires_at = expiry_secs(payload.expires_in, &access);
    Ok(oauth_from_tokens(
        access,
        refresh_token,
        expires_at,
        token_endpoint.to_string(),
    ))
}

/// The token endpoint's reply. Unknown fields are ignored.
#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct TokenResponse {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

impl TokenResponse {
    fn access(&self) -> String {
        self.access_token
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string()
    }

    fn refresh(&self) -> String {
        self.refresh_token
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string()
    }
}

/// OAuth error bodies: `{"error": ..., "error_description": ...}`.
#[derive(Debug, Default, serde::Deserialize)]
struct ErrorBody {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

pub(super) fn oauth_from_tokens(
    access_token: String,
    refresh_token: String,
    expires_at: i64,
    token_endpoint: String,
) -> OAuthCredentialPayload {
    OAuthCredentialPayload {
        access_token,
        refresh_token,
        expires_at,
        token_endpoint,
        client_id: CLIENT_ID.to_string(),
        redirect_uri: LOOPBACK_REDIRECT.to_string(),
    }
}

pub(super) fn summarize_token_error(text: &str) -> String {
    let fallback = text.trim();
    let detail = serde_json::from_str::<ErrorBody>(fallback)
        .ok()
        .and_then(|body| body.error_description.or(body.error))
        .unwrap_or_else(|| fallback.to_string());
    let detail = detail.trim();
    if detail.chars().count() > 240 {
        format!("{}…", detail.chars().take(240).collect::<String>())
    } else if detail.is_empty() {
        "no error detail".into()
    } else {
        detail.to_string()
    }
}

pub(super) fn expiry_secs(expires_in: Option<i64>, access: &str) -> i64 {
    let now = now_secs();
    if let Some(seconds) = expires_in.filter(|seconds| *seconds > 0) {
        return now.saturating_add(seconds);
    }
    jwt_exp(access).unwrap_or_else(|| now.saturating_add(3600))
}

pub(super) fn jwt_exp(token: &str) -> Option<i64> {
    #[derive(serde::Deserialize)]
    struct Exp {
        exp: Option<i64>,
    }
    let mut validation = jsonwebtoken::Validation::default();
    validation.insecure_disable_signature_validation();
    validation.validate_exp = false;
    validation.required_spec_claims.clear();
    jsonwebtoken::decode::<Exp>(
        token,
        &jsonwebtoken::DecodingKey::from_secret(&[]),
        &validation,
    )
    .ok()?
    .claims
    .exp
}
