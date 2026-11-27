//! Server-side provider credential resolution and OAuth refresh.
//!
//! Static API keys stay on the fast path. OAuth access and refresh tokens are
//! read only here, refreshed before expiry, and never returned to the client.

use crate::server::db::{provider::ProvidersRepository, Database};
use reqwest::Client;
use serde::Deserialize;
use sqlx::FromRow;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

pub(crate) const OAUTH_REFRESH_SKEW_SECS: i64 = 120;
pub(crate) const OPENAI_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";

#[derive(Debug, thiserror::Error)]
pub(crate) enum CredentialError {
    #[error("provider configuration could not be read")]
    Database(#[source] sqlx::Error),
    #[error("OAuth credential metadata is invalid")]
    InvalidConfiguration,
    #[error("Sign in with OpenAI again to use your ChatGPT subscription. OpenAI API keys are not supported in RI.")]
    OpenAiSignInRequired,
    #[error("OAuth refresh requires reauthentication for provider '{0}'")]
    ReauthenticationRequired(String),
    #[error("OAuth refresh failed for provider '{provider}'")]
    RefreshFailed { provider: String },
}

#[derive(Debug, Clone, FromRow)]
pub(crate) struct OAuthCredentialRow {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) expires_at: i64,
    pub(crate) token_endpoint: String,
    pub(crate) client_id: String,
    pub(crate) reauth_required: i64,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Accept only the supported providers' HTTPS token endpoints. The
/// check is applied both when metadata is persisted and immediately before a
/// refresh, so a manually edited database cannot redirect token traffic.
pub(crate) fn validate_oauth_endpoint(endpoint: &str) -> bool {
    let Ok(url) = url::Url::parse(endpoint.trim()) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    host == "x.ai"
        || host.ends_with(".x.ai")
        || (host == "auth.openai.com"
            && url.path() == "/oauth/token"
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none())
}

/// The refresh lock for one provider. Two concurrent refreshes of the same
/// provider serialise; different providers never block each other.
async fn lock_for_provider(db: &Database, provider_name: &str) -> Arc<Mutex<()>> {
    let mut locks = db.credential_locks.lock().await;
    locks
        .entry(provider_name.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

async fn load_oauth_credential(
    db: &Database,
    provider_name: &str,
) -> Result<Option<OAuthCredentialRow>, CredentialError> {
    sqlx::query_as::<_, OAuthCredentialRow>(
        "SELECT access_token, refresh_token, expires_at, token_endpoint,
                client_id, reauth_required
         FROM provider_oauth_credentials WHERE provider_name = ?",
    )
    .bind(provider_name)
    .fetch_optional(db.read_pool())
    .await
    .map_err(CredentialError::Database)
}

async fn mark_reauthentication_required(
    db: &Database,
    provider_name: &str,
) -> Result<(), CredentialError> {
    sqlx::query("UPDATE provider_oauth_credentials SET reauth_required = 1 WHERE provider_name = ?")
        .bind(provider_name)
        .execute(db.pool())
        .await
        .map(|_| ())
        .map_err(CredentialError::Database)
}

async fn refresh_oauth_credential(
    db: &Database,
    http_client: &Client,
    provider_name: &str,
    credential: &OAuthCredentialRow,
) -> Result<String, CredentialError> {
    if credential.reauth_required != 0
        || credential.refresh_token.trim().is_empty()
        || !validate_oauth_endpoint(&credential.token_endpoint)
    {
        return Err(CredentialError::InvalidConfiguration);
    }

    let response = http_client
        .post(credential.token_endpoint.trim())
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", credential.refresh_token.as_str()),
            ("client_id", credential.client_id.as_str()),
        ])
        .send()
        .await
        .map_err(|_| CredentialError::RefreshFailed {
            provider: provider_name.to_string(),
        })?;

    let status = response.status();
    if !status.is_success() {
        if status == reqwest::StatusCode::BAD_REQUEST || status == reqwest::StatusCode::UNAUTHORIZED
        {
            mark_reauthentication_required(db, provider_name).await?;
            return Err(CredentialError::ReauthenticationRequired(
                provider_name.to_string(),
            ));
        }
        return Err(CredentialError::RefreshFailed {
            provider: provider_name.to_string(),
        });
    }

    let payload: TokenResponse =
        response
            .json()
            .await
            .map_err(|_| CredentialError::RefreshFailed {
                provider: provider_name.to_string(),
            })?;
    let access_token = payload
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| CredentialError::RefreshFailed {
            provider: provider_name.to_string(),
        })?;
    let refresh_token = payload
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .unwrap_or(credential.refresh_token.trim());
    let expires_in = payload
        .expires_in
        .filter(|seconds| *seconds > 0)
        .unwrap_or(3600);
    let expires_at = now_secs().saturating_add(expires_in);

    // The access token, rotated refresh token, and expiry are committed as one
    // row update. The previous credential remains intact if this fails.
    let mut tx = db.pool().begin().await.map_err(CredentialError::Database)?;
    sqlx::query(
        "UPDATE provider_oauth_credentials
         SET access_token = ?, refresh_token = ?, expires_at = ?, reauth_required = 0
         WHERE provider_name = ?",
    )
    .bind(access_token)
    .bind(refresh_token)
    .bind(expires_at)
    .bind(provider_name)
    .execute(&mut *tx)
    .await
    .map_err(CredentialError::Database)?;
    tx.commit().await.map_err(CredentialError::Database)?;

    Ok(access_token.to_string())
}

/// Bearer to keep on the active model. An API key wins. Otherwise the stored
/// OAuth access token is the bearer; a later request refreshes it.
pub(crate) async fn stored_bearer(
    db: &Database,
    provider_name: &str,
    api_key: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    if let Some(key) = api_key.map(str::trim).filter(|key| !key.is_empty()) {
        return Ok(Some(key.to_string()));
    }
    sqlx::query_scalar(
        "SELECT access_token FROM provider_oauth_credentials
         WHERE provider_name = ? AND trim(access_token) <> ''",
    )
    .bind(provider_name)
    .fetch_optional(db.read_pool())
    .await
}

impl Database {
    /// Resolve the credential used for a provider request. An empty static key
    /// is treated as absent; an OAuth credential is refreshed before its
    /// expiry skew and concurrent refreshes for one provider are serialized.
    pub(crate) async fn resolve_provider_credential(
        &self,
        provider_name: &str,
        http_client: &Client,
    ) -> Result<Option<String>, CredentialError> {
        let provider = self
            .get_provider(provider_name)
            .await
            .map_err(CredentialError::Database)?;
        let Some(provider) = provider else {
            return Ok(None);
        };

        let Some(oauth) = load_oauth_credential(self, provider_name).await? else {
            if ri_sdk::config::is_openai_endpoint(&provider.api_url) {
                return Err(CredentialError::OpenAiSignInRequired);
            }
            return Ok(provider.api_key.filter(|key| !key.trim().is_empty()));
        };

        if oauth.reauth_required != 0 {
            return Err(CredentialError::ReauthenticationRequired(
                provider_name.to_string(),
            ));
        }
        if !validate_oauth_endpoint(&oauth.token_endpoint)
            || (ri_sdk::config::is_openai_endpoint(&provider.api_url)
                && oauth.token_endpoint.trim() != OPENAI_TOKEN_URL)
        {
            return Err(CredentialError::InvalidConfiguration);
        }
        if oauth.access_token.trim().is_empty() {
            return Err(CredentialError::InvalidConfiguration);
        }
        if oauth.expires_at > now_secs() + OAUTH_REFRESH_SKEW_SECS {
            return Ok(Some(oauth.access_token));
        }

        let lock = lock_for_provider(self, provider_name).await;
        let _guard = lock.lock().await;

        // Another request may have completed the refresh while this request
        // waited for the provider lock.
        let current = load_oauth_credential(self, provider_name)
            .await?
            .ok_or(CredentialError::InvalidConfiguration)?;
        if current.reauth_required != 0 {
            return Err(CredentialError::ReauthenticationRequired(
                provider_name.to_string(),
            ));
        }
        if current.access_token.trim().is_empty() {
            return Err(CredentialError::InvalidConfiguration);
        }
        if current.expires_at > now_secs() + OAUTH_REFRESH_SKEW_SECS {
            return Ok(Some(current.access_token));
        }

        refresh_oauth_credential(self, http_client, provider_name, &current)
            .await
            .map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_endpoint_validation_is_restricted_to_supported_https_hosts() {
        assert!(validate_oauth_endpoint("https://auth.x.ai/oauth2/token"));
        assert!(!validate_oauth_endpoint("http://auth.x.ai/oauth2/token"));
        assert!(!validate_oauth_endpoint("https://evil.example/token"));
        assert!(validate_oauth_endpoint(
            "https://auth.openai.com/oauth/token"
        ));
        for url in [
            "http://auth.openai.com/oauth/token",
            "https://auth.openai.com.evil.test/oauth/token",
            "https://auth.openai.com/other",
            "https://auth.openai.com:444/oauth/token",
        ] {
            assert!(!validate_oauth_endpoint(url));
        }
    }
}
