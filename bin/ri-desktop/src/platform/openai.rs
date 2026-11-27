//! Browser sign-in for OpenAI.
//!
//! Keep the ChatGPT access and refresh tokens returned by browser login.
//! Never exchange the login for a Platform API key: prompts use the user’s
//! ChatGPT subscription through the Codex responses endpoint.
//! This module does not call the network from tests.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

use super::error::{PlatformError, PlatformErrorKind, Result};
use super::supergrok::SuperGrokOutcome;

pub const AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
pub const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
pub const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const REDIRECT_URI: &str = "http://127.0.0.1:1455/auth/callback";
pub const SCOPE: &str =
    "openid profile email offline_access api.connectors.read api.connectors.invoke";

pub fn build_authorize_url(code_challenge: &str, state: &str) -> String {
    let mut url = url::Url::parse(AUTHORIZE_URL).expect("authorize url is valid");
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("scope", SCOPE)
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state)
        .append_pair("id_token_add_organizations", "true")
        .append_pair("codex_cli_simplified_flow", "true")
        .append_pair("originator", "codex_cli_rs");
    url.into()
}

pub fn login_blocking(cancel: Arc<AtomicBool>) -> SuperGrokOutcome {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => return SuperGrokOutcome::Failed("OpenAI sign-in runtime unavailable.".into()),
    };
    let verifier = random_token(32);
    let challenge = pkce_challenge(&verifier);
    let state = random_token(24);
    let listener = match std::net::TcpListener::bind(("127.0.0.1", 1455)) {
        Ok(listener) => listener,
        Err(error) => {
            let message = if error.kind() == std::io::ErrorKind::AddrInUse {
                "port 1455 is already in use. Quit the other OpenAI sign-in and try again."
                    .to_string()
            } else {
                error.to_string()
            };
            return SuperGrokOutcome::Failed(message);
        }
    };
    let authorize = build_authorize_url(&challenge, &state);
    if let Err(error) = crate::platform::open_external(&authorize) {
        return SuperGrokOutcome::Failed(format!("Could not open the browser: {error}"));
    }
    let code = match wait_for_code(listener, &state, &cancel, Duration::from_secs(180)) {
        Ok(code) => code,
        Err(PlatformError {
            kind: PlatformErrorKind::Cancelled,
            ..
        }) => return SuperGrokOutcome::Cancelled,
        Err(error) => return SuperGrokOutcome::Failed(error.to_string()),
    };
    match runtime.block_on(exchange_for_session(&code, &verifier)) {
        Ok(oauth) => SuperGrokOutcome::OAuth(oauth),
        Err(error) => SuperGrokOutcome::Failed(error.to_string()),
    }
}

fn random_token(bytes: usize) -> String {
    let mut raw = Vec::with_capacity(bytes);
    while raw.len() < bytes {
        raw.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    raw.truncate(bytes);
    URL_SAFE_NO_PAD.encode(raw)
}

fn wait_for_code(
    listener: std::net::TcpListener,
    expected_state: &str,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<String> {
    use std::io::{Read, Write};
    use std::sync::atomic::Ordering;
    listener.set_nonblocking(true).map_err(|source| {
        PlatformError::with_source(
            "OpenAI OAuth callback",
            PlatformErrorKind::ConfigureSocket,
            source,
        )
    })?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(PlatformError::new(
                "OpenAI OAuth callback",
                PlatformErrorKind::Cancelled,
            ));
        }
        if std::time::Instant::now() >= deadline {
            return Err(PlatformError::new(
                "OpenAI OAuth callback",
                PlatformErrorKind::Timeout,
            ));
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 8192];
                let mut filled = 0;
                while filled < buf.len() {
                    match stream.read(&mut buf[filled..]) {
                        Ok(0) => break,
                        Ok(count) => {
                            filled += count;
                            if buf[..filled].windows(4).any(|window| window == b"\r\n\r\n") {
                                break;
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
                let head = String::from_utf8_lossy(&buf[..filled]);
                let request = head.lines().next().unwrap_or("");
                let target = request.split_whitespace().nth(1).unwrap_or("/");
                let url = url::Url::parse(&format!("http://127.0.0.1{target}")).ok();
                let page =
                    "<html><body><h1>Signed in.</h1><p>You can close this tab.</p></body></html>";
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                        page.len()
                    )
                    .as_bytes(),
                );
                crate::platform::focus_app();
                let Some(url) = url else { continue };
                if url.path() != "/auth/callback" {
                    continue;
                }
                if let Some((_, message)) = url.query_pairs().find(|(key, _)| key == "error") {
                    return Err(PlatformError::new(
                        "OpenAI OAuth callback",
                        PlatformErrorKind::CallbackRejected(message.into_owned()),
                    ));
                }
                let state = url
                    .query_pairs()
                    .find(|(key, _)| key == "state")
                    .map(|(_, value)| value.to_string())
                    .unwrap_or_default();
                if state != expected_state {
                    return Err(PlatformError::new(
                        "OpenAI OAuth callback",
                        PlatformErrorKind::OAuthStateMismatch,
                    ));
                }
                let code = url
                    .query_pairs()
                    .find(|(key, _)| key == "code")
                    .map(|(_, value)| value.to_string())
                    .filter(|code| !code.is_empty())
                    .ok_or_else(|| {
                        PlatformError::new(
                            "OpenAI OAuth callback",
                            PlatformErrorKind::MissingAuthorizationCode,
                        )
                    })?;
                return Ok(code);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(source) => {
                return Err(PlatformError::with_source(
                    "OpenAI OAuth callback",
                    PlatformErrorKind::Accept,
                    source,
                ));
            }
        }
    }
}

async fn exchange_for_session(
    code: &str,
    verifier: &str,
) -> Result<ri_sdk::protocol::client::OAuthCredentialPayload> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| PlatformError::new("OpenAI login", PlatformErrorKind::Request))?;
    let response = client
        .post(TOKEN_URL)
        .header("Accept", "application/json")
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", REDIRECT_URI),
            ("client_id", CLIENT_ID),
            ("code_verifier", verifier),
        ])
        .send()
        .await
        .map_err(|_| PlatformError::new("OpenAI token exchange", PlatformErrorKind::Request))?;
    let status = response.status();
    let text = response.text().await.map_err(|source| {
        PlatformError::with_source("OpenAI token exchange", PlatformErrorKind::ReadBody, source)
    })?;
    if !status.is_success() {
        return Err(PlatformError::new(
            "OpenAI token exchange",
            PlatformErrorKind::HttpStatus(status.as_u16()),
        ));
    }
    let payload: TokenResponse = serde_json::from_str(&text)
        .map_err(|_| PlatformError::new("OpenAI token exchange", PlatformErrorKind::InvalidJson))?;
    session_credential(&payload, chrono::Utc::now().timestamp())
}

/// The token endpoint's reply. Unknown fields are ignored.
#[derive(Debug, Default, serde::Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

/// Claims we read out of the access token: identity and the expiry fallback.
#[derive(Debug, Default, serde::Deserialize)]
struct TokenClaims {
    #[serde(default)]
    exp: Option<i64>,
    #[serde(default, rename = "https://api.openai.com/auth")]
    openai_auth: Option<OpenAiAuth>,
}

#[derive(Debug, Default, serde::Deserialize)]
struct OpenAiAuth {
    #[serde(default)]
    chatgpt_account_id: Option<String>,
}

fn required(value: Option<String>, name: &'static str) -> Result<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| PlatformError::new("OpenAI sign-in", PlatformErrorKind::MissingField(name)))
}

fn session_credential(
    payload: &TokenResponse,
    now: i64,
) -> Result<ri_sdk::protocol::client::OAuthCredentialPayload> {
    let access_token = required(payload.access_token.clone(), "access_token")?;
    let refresh_token = required(payload.refresh_token.clone(), "refresh_token")?;
    // Tokens arrive directly from the HTTPS token endpoint. Decode their claims
    // only to verify this is a ChatGPT session and obtain the expiry fallback.
    let claims = access_token
        .split('.')
        .nth(1)
        .and_then(|part| URL_SAFE_NO_PAD.decode(part).ok())
        .and_then(|bytes| serde_json::from_slice::<TokenClaims>(&bytes).ok());
    let account = claims
        .as_ref()
        .and_then(|claims| claims.openai_auth.as_ref())
        .and_then(|auth| auth.chatgpt_account_id.as_deref())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if account.is_none() {
        return Err(PlatformError::new(
            "OpenAI sign-in",
            PlatformErrorKind::MissingField("chatgpt_account_id"),
        ));
    }
    let expires_at = payload
        .expires_in
        .filter(|seconds| *seconds > 0)
        .map(|seconds| now.saturating_add(seconds))
        .or_else(|| claims.as_ref().and_then(|v| v.exp))
        .filter(|expiry| *expiry > now)
        .ok_or_else(|| {
            PlatformError::new(
                "OpenAI sign-in",
                PlatformErrorKind::MissingField("expires_in"),
            )
        })?;
    Ok(ri_sdk::protocol::client::OAuthCredentialPayload {
        access_token,
        refresh_token,
        expires_at,
        token_endpoint: TOKEN_URL.into(),
        client_id: CLIENT_ID.into(),
        redirect_uri: REDIRECT_URI.into(),
    })
}

pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorize_url_matches_the_openai_browser_sign_in() {
        let url = build_authorize_url("challenge-value", "state-value");
        let parsed = url::Url::parse(&url).expect("authorize url");
        assert_eq!(parsed.scheme(), "https");
        assert_eq!(parsed.host_str(), Some("auth.openai.com"));
        assert_eq!(parsed.path(), "/oauth/authorize");
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        for (key, value) in [
            ("response_type", "code"),
            ("client_id", CLIENT_ID),
            ("redirect_uri", REDIRECT_URI),
            ("code_challenge", "challenge-value"),
            ("code_challenge_method", "S256"),
            ("state", "state-value"),
            ("scope", SCOPE),
            ("id_token_add_organizations", "true"),
            ("codex_cli_simplified_flow", "true"),
            ("originator", "codex_cli_rs"),
        ] {
            assert!(
                pairs.iter().any(|(k, v)| k == key && v == value),
                "missing {key}={value} in {url}"
            );
        }
    }

    fn token_response() -> TokenResponse {
        let claims = URL_SAFE_NO_PAD.encode(
            br#"{"https://api.openai.com/auth":{"chatgpt_account_id":"account"},"exp":5000}"#,
        );
        let body = format!(
            r#"{{"access_token": "header.{claims}.signature",
                "refresh_token": "refresh-token",
                "expires_in": 3600}}"#
        );
        serde_json::from_str(&body).expect("token response fixture")
    }

    #[test]
    fn sign_in_retains_subscription_credentials() {
        let payload = token_response();
        let oauth = session_credential(&payload, 1000).unwrap();
        assert_eq!(oauth.access_token, payload.access_token.as_deref().unwrap());
        assert_eq!(oauth.refresh_token, "refresh-token");
        assert_eq!(oauth.expires_at, 4600);
        assert_eq!(oauth.token_endpoint, TOKEN_URL);
        assert_eq!(oauth.client_id, CLIENT_ID);
    }

    #[test]
    fn sign_in_uses_token_expiry_when_expires_in_is_absent() {
        let mut payload = token_response();
        payload.expires_in = None;
        assert_eq!(session_credential(&payload, 1000).unwrap().expires_at, 5000);
        assert!(session_credential(&payload, 6000).is_err());
    }

    #[test]
    fn sign_in_requires_a_refreshable_chatgpt_session() {
        let mut missing_refresh = token_response();
        missing_refresh.access_token = Some(" ".into());
        assert!(session_credential(&missing_refresh, 1000).is_err());

        let mut missing_access = token_response();
        missing_access.refresh_token = Some(" ".into());
        assert!(session_credential(&missing_access, 1000).is_err());

        let mut platform_key = token_response();
        platform_key.access_token = Some("sk-platform-key".into());
        assert!(session_credential(&platform_key, 1000).is_err());
    }
}
