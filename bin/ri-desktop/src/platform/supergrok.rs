//! SuperGrok (xAI) PKCE login for the native client.
//!
//! The browser returns to `127.0.0.1`, this process exchanges the code, and
//! only the resulting tokens are handed to the server. Nothing is written to
//! the client keychain.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ri_sdk::protocol::client::OAuthCredentialPayload;
use sha2::{Digest, Sha256};

pub(super) const AUTHORIZE_URL: &str = "https://auth.x.ai/oauth2/authorize";
pub(super) const CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
pub(super) const SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
pub(super) const CALLBACK_PATH: &str = "/callback";
pub(super) const PREFERRED_PORT: u16 = 56121;
pub(super) const LOGIN_TIMEOUT: Duration = Duration::from_secs(180);
pub(super) const LOOPBACK_REDIRECT: &str = "http://127.0.0.1:56121/callback";
pub(super) const STANDALONE_REJECT: &str = "xAI rejected this pasted grant. Open in browser from this app, or use the Grok login on this Mac.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteResolution {
    ApiKey(String),
    Code(String),
    Error(String),
}

pub enum SuperGrokOutcome {
    OAuth(OAuthCredentialPayload),
    ApiKey(String),
    Cancelled,
    Failed(String),
}

pub(super) enum Grant {
    Code(String),
    ApiKey(String),
}

/// Classify a paste. A callback URL is checked against `expected_state`.
mod cli;
mod loopback;
mod token;

use super::error::{PlatformError, PlatformErrorKind, Result};
use cli::load_grok_cli_session;
#[cfg(test)]
use cli::parse_grok_auth_json;
use loopback::{bind_loopback, wait_for_grant};
use token::{discover, exchange, now_secs, oauth_from_tokens, refresh_token_grant, with_runtime};

pub fn resolve_paste(raw: &str, expected_state: &str) -> PasteResolution {
    let value = raw.trim();
    if value.is_empty() {
        return PasteResolution::Error("Missing authorization code.".into());
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return match parse_oauth_callback(value, expected_state) {
            Ok(code) => PasteResolution::Code(code),
            Err(error) => PasteResolution::Error(error.to_string()),
        };
    }
    if lower.starts_with("xai-") || lower.starts_with("xai_") || lower.starts_with("sk-") {
        return PasteResolution::ApiKey(value.to_string());
    }
    let jwt_parts: Vec<&str> = value.split('.').collect();
    if jwt_parts.len() == 3 && jwt_parts.iter().all(|part| !part.is_empty()) && value.len() >= 40 {
        return PasteResolution::ApiKey(value.to_string());
    }
    PasteResolution::Code(value.to_string())
}

pub fn parse_oauth_callback(input: &str, expected_state: &str) -> Result<String> {
    extract_oauth_code(input, Some(expected_state))
}

fn extract_oauth_code(input: &str, expected_state: Option<&str>) -> Result<String> {
    let url = url::Url::parse(input).map_err(|source| {
        PlatformError::with_source(
            "xAI OAuth callback",
            PlatformErrorKind::InvalidCallbackUrl,
            source,
        )
    })?;
    if let Some(error) = url.query_pairs().find(|(key, _)| key == "error") {
        let description = url
            .query_pairs()
            .find(|(key, _)| key == "error_description")
            .map(|(_, value)| value.to_string());
        return Err(PlatformError::new(
            "xAI OAuth callback",
            PlatformErrorKind::CallbackRejected(description.unwrap_or_else(|| error.1.to_string())),
        ));
    }
    let code = url
        .query_pairs()
        .find(|(key, _)| key == "code")
        .map(|(_, value)| value.to_string())
        .filter(|code| !code.is_empty())
        .ok_or_else(|| {
            PlatformError::new(
                "xAI OAuth callback",
                PlatformErrorKind::MissingAuthorizationCode,
            )
        })?;
    if let Some(expected_state) = expected_state {
        let state = url
            .query_pairs()
            .find(|(key, _)| key == "state")
            .map(|(_, value)| value.to_string())
            .unwrap_or_default();
        if state != expected_state {
            return Err(PlatformError::new(
                "xAI OAuth callback",
                PlatformErrorKind::OAuthStateMismatch,
            ));
        }
    }
    Ok(code)
}

/// Classify a paste when no PKCE login is waiting. Callback URLs skip state.
pub fn resolve_standalone_paste(raw: &str) -> PasteResolution {
    let value = raw.trim();
    if value.is_empty() {
        return PasteResolution::Error("Missing authorization code.".into());
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return match extract_oauth_code(value, None) {
            Ok(code) => PasteResolution::Code(code),
            Err(error) => PasteResolution::Error(error.to_string()),
        };
    }
    if lower.starts_with("xai-") || lower.starts_with("xai_") || lower.starts_with("sk-") {
        return PasteResolution::ApiKey(value.to_string());
    }
    let jwt_parts: Vec<&str> = value.split('.').collect();
    if jwt_parts.len() == 3 && jwt_parts.iter().all(|part| !part.is_empty()) && value.len() >= 40 {
        return PasteResolution::ApiKey(value.to_string());
    }
    PasteResolution::Code(value.to_string())
}

pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn build_authorize_url(
    redirect_uri: &str,
    code_challenge: &str,
    state: &str,
    nonce: &str,
) -> String {
    let mut url = url::Url::parse(AUTHORIZE_URL).expect("authorize url is valid");
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", SCOPE)
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state)
        .append_pair("nonce", nonce)
        .append_pair("plan", "generic")
        .append_pair("referrer", "hermes-agent");
    url.into()
}

/// Discover xAI, open the browser, and exchange the code. Blocking; run it
/// off the UI thread. `paste_rx` receives a raw paste while the browser is open.
pub fn login_blocking(paste_rx: Receiver<String>, cancel: Arc<AtomicBool>) -> SuperGrokOutcome {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => return SuperGrokOutcome::Failed("SuperGrok login runtime unavailable.".into()),
    };
    let (_authorization_endpoint, token_endpoint) = match runtime.block_on(discover()) {
        Ok(endpoints) => endpoints,
        Err(error) => return SuperGrokOutcome::Failed(error.to_string()),
    };
    let verifier = random_token(48);
    let challenge = pkce_challenge(&verifier);
    let state = random_token(24);
    let nonce = random_token(24);
    let (listener, redirect_uri) = match bind_loopback() {
        Ok(bound) => bound,
        Err(error) => return SuperGrokOutcome::Failed(error.to_string()),
    };
    let authorize = build_authorize_url(&redirect_uri, &challenge, &state, &nonce);
    // The registered redirect is the system browser's loopback callback.
    // That browser can autofill the Grok account; this app only waits for it.
    if let Err(error) = crate::platform::open_external(&authorize) {
        return SuperGrokOutcome::Failed(format!("Could not open the browser: {error}"));
    }
    let grant = match wait_for_grant(listener, &state, &paste_rx, &cancel, LOGIN_TIMEOUT) {
        Ok(grant) => grant,
        Err(PlatformError {
            kind: PlatformErrorKind::Cancelled,
            ..
        }) => return SuperGrokOutcome::Cancelled,
        Err(error) => return SuperGrokOutcome::Failed(error.to_string()),
    };
    match grant {
        Grant::ApiKey(key) => SuperGrokOutcome::ApiKey(key),
        Grant::Code(code) => {
            match runtime.block_on(exchange(
                &token_endpoint,
                &code,
                &redirect_uri,
                &verifier,
                &challenge,
            )) {
                Ok(oauth) => SuperGrokOutcome::OAuth(oauth),
                Err(error) => SuperGrokOutcome::Failed(error.to_string()),
            }
        }
    }
}

/// Redeem a paste without an open PKCE session. Grok Build refresh tokens
/// look like long base64url strings; authorization codes from another app fail.
pub fn redeem_standalone_blocking(raw: String) -> SuperGrokOutcome {
    match resolve_standalone_paste(&raw) {
        PasteResolution::ApiKey(key) => SuperGrokOutcome::ApiKey(key),
        PasteResolution::Error(error) => SuperGrokOutcome::Failed(error),
        PasteResolution::Code(grant) => match with_runtime(|runtime| {
            runtime.block_on(async {
                let token_endpoint = discover().await?.1;
                refresh_token_grant(&token_endpoint, &grant).await
            })
        }) {
            Ok(oauth) => SuperGrokOutcome::OAuth(oauth),
            Err(error) => SuperGrokOutcome::Failed(format!("{STANDALONE_REJECT} ({error})")),
        },
    }
}

/// Load the Grok CLI / Grok Build xAI session from `~/.grok/auth.json`.
pub fn import_grok_session_blocking() -> SuperGrokOutcome {
    match load_grok_cli_session() {
        Ok(session) => match with_runtime(|runtime| {
            runtime.block_on(async {
                let token_endpoint = discover().await?.1;
                if session.expires_at > now_secs().saturating_add(60) {
                    Ok(oauth_from_tokens(
                        session.access_token,
                        session.refresh_token,
                        session.expires_at,
                        token_endpoint,
                    ))
                } else {
                    refresh_token_grant(&token_endpoint, &session.refresh_token).await
                }
            })
        }) {
            Ok(oauth) => SuperGrokOutcome::OAuth(oauth),
            Err(error) => SuperGrokOutcome::Failed(error.to_string()),
        },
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn pkce_matches_the_rfc_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            pkce_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn authorize_url_carries_the_xai_loopback_fields() {
        let url = build_authorize_url(
            "http://127.0.0.1:56121/callback",
            "challenge",
            "state-1",
            "nonce-1",
        );
        let parsed = url::Url::parse(&url).unwrap();
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        assert!(pairs.contains(&("plan".into(), "generic".into())));
        assert!(pairs.contains(&("code_challenge_method".into(), "S256".into())));
        assert!(pairs.contains(&("code_challenge".into(), "challenge".into())));
        assert!(pairs.contains(&("client_id".into(), CLIENT_ID.into())));
        assert!(pairs.contains(&(
            "redirect_uri".into(),
            "http://127.0.0.1:56121/callback".into()
        )));
    }

    #[test]
    fn paste_resolution_accepts_a_key_and_rejects_a_mismatched_callback() {
        assert!(matches!(
            resolve_paste("xai-abc", "state"),
            PasteResolution::ApiKey(_)
        ));
        match resolve_paste("https://auth.x.ai/callback?code=abc&state=nope", "state") {
            PasteResolution::Error(message) => {
                assert!(message.contains("xAI OAuth callback"), "{message}");
                assert!(message.contains("OAuth state mismatch"), "{message}");
            }
            other => panic!("expected state mismatch, got {other:?}"),
        }
        assert_eq!(
            resolve_paste("https://auth.x.ai/callback?code=abc&state=state", "state"),
            PasteResolution::Code("abc".into())
        );
        assert_eq!(
            resolve_standalone_paste("https://auth.x.ai/callback?code=abc&state=other"),
            PasteResolution::Code("abc".into())
        );
        assert!(matches!(
            resolve_standalone_paste("xai-abc"),
            PasteResolution::ApiKey(_)
        ));
        assert!(matches!(
            resolve_paste("XAI-abc", "state"),
            PasteResolution::ApiKey(_)
        ));
        assert!(matches!(
            resolve_paste("xai_secret", "state"),
            PasteResolution::ApiKey(_)
        ));
        assert!(matches!(
            resolve_paste("sk-live-abc", "state"),
            PasteResolution::ApiKey(_)
        ));
        assert!(matches!(
            resolve_paste(
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signaturepad",
                "state"
            ),
            PasteResolution::ApiKey(_)
        ));
        assert!(matches!(
            resolve_paste("eyJ.trunc", "state"),
            PasteResolution::Code(_)
        ));
        assert!(matches!(
            resolve_paste("pasted-code", "state"),
            PasteResolution::Code(_)
        ));
        assert_eq!(
            resolve_standalone_paste("GrokBuildRefreshTokenExample-_0123456789"),
            PasteResolution::Code("GrokBuildRefreshTokenExample-_0123456789".into())
        );
    }

    #[test]
    fn grok_auth_json_picks_the_matching_client() {
        let json = r#"{
            "https://other.example::skip": {
                "key": "other.access.token",
                "refresh_token": "other-refresh"
            },
            "https://auth.x.ai::b1a00492-073a-47ea-816f-4c329264a828": {
                "key": "hdr.payload.sig",
                "refresh_token": "grok-refresh-token",
                "expires_at": "2026-10-10T01:40:50Z",
                "oidc_client_id": "b1a00492-073a-47ea-816f-4c329264a828"
            }
        }"#;
        let session = parse_grok_auth_json(json).unwrap();
        assert_eq!(session.refresh_token, "grok-refresh-token");
        assert_eq!(session.access_token, "hdr.payload.sig");
        assert_eq!(session.expires_at, 1_791_596_450);
    }

    #[test]
    fn loopback_callback_returns_the_code() {
        if !crate::test_support::require_loopback("loopback_callback_returns_the_code") {
            return;
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (_tx, rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let handle = std::thread::spawn(move || {
            wait_for_grant(listener, "state-1", &rx, &cancel, Duration::from_secs(2))
        });
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .write_all(b"GET /callback?code=from-browser&state=state-1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let grant = handle.join().unwrap().unwrap();
        match grant {
            Grant::Code(code) => assert_eq!(code, "from-browser"),
            Grant::ApiKey(_) => panic!("expected a code"),
        }
    }

    #[test]
    fn loopback_callback_waits_for_a_late_browser_request() {
        if !crate::test_support::require_loopback(
            "loopback_callback_waits_for_a_late_browser_request",
        ) {
            return;
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (_tx, rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let handle = std::thread::spawn(move || {
            wait_for_grant(listener, "state-1", &rx, &cancel, Duration::from_secs(2))
        });
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        stream
            .write_all(b"GET /callback?code=late&state=state-1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let grant = handle.join().unwrap().expect("late callback is accepted");
        match grant {
            Grant::Code(code) => assert_eq!(code, "late"),
            Grant::ApiKey(_) => panic!("expected a code"),
        }
    }
}
