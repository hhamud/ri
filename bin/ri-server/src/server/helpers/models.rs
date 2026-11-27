//! Model discovery — fetch a provider's OpenAI-compatible `/v1/models`
//! catalog, normalize it into [`CachedModelInfo`], and persist it to the
//! `provider_models` cache table.
//!
//! Cache policy: serve from the DB while non-empty and the youngest row is
//! no older than `CACHE_TTL_SECS` (one week). Refresh when empty/stale, on
//! forced refresh, and automatically right after a new provider is added.
//! A refresh failure never wipes an existing valid cache — the stale catalog
//! keeps being served until a refresh succeeds.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use ri_sdk::api::{CachedModelInfo, ModelDescriptor, ModelMetadata};
use ri_sdk::config::ProviderConfig;

const CHATGPT_MODELS_ORIGIN: &str = "https://chatgpt.com/backend-api/codex";
const CHATGPT_CLIENT_VERSION: &str = "0.162.0";

/// Resolve the Codex catalog origin: the caller's configured value wins, then
/// the public host.
fn chatgpt_models_origin(configured: Option<&str>) -> String {
    let non_empty = |value: &str| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.trim_end_matches('/').to_string())
    };
    configured
        .and_then(non_empty)
        .unwrap_or_else(|| CHATGPT_MODELS_ORIGIN.to_string())
}

struct ChatGptSession {
    account_id: String,
}

/// A ChatGPT session token is a three-segment JWT whose auth claim carries
/// a non-empty `chatgpt_account_id`. Anything else stays on the provider URL.
fn chatgpt_session(token: &str) -> Option<ChatGptSession> {
    #[derive(serde::Deserialize)]
    struct JwtClaims {
        #[serde(rename = "https://api.openai.com/auth")]
        auth: AuthClaim,
    }
    #[derive(serde::Deserialize)]
    struct AuthClaim {
        chatgpt_account_id: String,
    }
    let mut validation = jsonwebtoken::Validation::default();
    // Inspect claims for routing; the remote provider authenticates the bearer.
    validation.insecure_disable_signature_validation();
    validation.validate_exp = false;
    validation.validate_aud = false;
    validation.required_spec_claims.clear();
    let decoded = jsonwebtoken::decode::<JwtClaims>(
        token,
        &jsonwebtoken::DecodingKey::from_secret(&[]),
        &validation,
    )
    .ok()?;
    let account = decoded.claims.auth.chatgpt_account_id.trim();
    if account.is_empty() {
        return None;
    }
    Some(ChatGptSession {
        account_id: account.to_string(),
    })
}

fn descriptors_from_codex(body: &str) -> Result<Vec<ModelDescriptor>, ()> {
    #[derive(serde::Deserialize)]
    struct Catalog {
        models: Vec<Item>,
    }
    #[derive(serde::Deserialize)]
    struct Item {
        #[serde(default)]
        slug: Option<String>,
        #[serde(default)]
        display_name: Option<String>,
        #[serde(default)]
        context_window: Option<u64>,
    }
    let catalog: Catalog = serde_json::from_str(body).map_err(|_| ())?;
    let mut models = Vec::new();
    for item in catalog.models {
        let slug = match item.slug {
            Some(slug) => slug,
            None => continue,
        };
        let slug = slug.trim();
        if slug.is_empty() {
            continue;
        }
        let display_name = match item.display_name {
            Some(name) => {
                let name = name.trim();
                if name.is_empty() {
                    None
                } else {
                    Some(name.to_string())
                }
            }
            None => None,
        };
        let context_window = item
            .context_window
            .and_then(|number| u32::try_from(number).ok());
        let metadata = display_name.map(|name| ModelMetadata {
            display_name: Some(name),
            ..ModelMetadata::default()
        });
        models.push(ModelDescriptor {
            id: slug.to_string(),
            owned_by: None,
            created: None,
            context_window,
            max_output_tokens: None,
            metadata,
            // The Codex catalog does not declare input modalities.
            input_modalities: None,
        });
    }
    Ok(models)
}

use crate::server::db::provider::ProvidersRepository;

use super::super::db::Database;

/// One week, in seconds.
pub(crate) const CACHE_TTL_SECS: i64 = 604_800;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Fetch the provider's `/v1/models` catalog, normalize, and persist to the
/// cache. Returns the freshly-cached list on success.
///
/// On fetch failure the existing cache is left untouched (stale-but-served);
/// the caller decides how to surface the error.
pub(crate) async fn refresh_models(
    db: &Database,
    http_client: &reqwest::Client,
    provider: &ProviderConfig,
    chatgpt_origin: Option<&str>,
) -> anyhow::Result<Vec<CachedModelInfo>> {
    let mut request_provider = provider.clone();
    request_provider.api_key = db
        .resolve_provider_credential(&provider.name, http_client)
        .await
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    let models = fetch_models(http_client, &request_provider, chatgpt_origin).await?;
    let cached: Vec<CachedModelInfo> = models
        .into_iter()
        .map(|m| m.into_cached(&provider.name, now_secs()))
        .collect();
    db.upsert_cached_models(&provider.name, &cached).await?;
    Ok(cached)
}

/// Low-level HTTP fetch of `/v1/models`. Public-to-crate so dispatch tests
/// can mock at a higher level; the real path uses the provider's api_key as
/// a Bearer token when present.
pub(crate) async fn fetch_models(
    http_client: &reqwest::Client,
    provider: &ProviderConfig,
    chatgpt_origin: Option<&str>,
) -> anyhow::Result<Vec<ModelDescriptor>> {
    use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
    let key = provider
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let session = key.and_then(chatgpt_session);
    let models_url = match session.as_ref() {
        Some(_) => format!(
            "{}/models?client_version={CHATGPT_CLIENT_VERSION}",
            chatgpt_models_origin(chatgpt_origin)
        ),
        None => format!("{}/models", provider.api_url.trim_end_matches('/')),
    };
    let mut req = http_client
        .get(&models_url)
        .header(CONTENT_TYPE, "application/json");
    if let Some(key) = key {
        req = req.header(AUTHORIZATION, format!("Bearer {}", key));
    }
    if let Some(session) = session.as_ref() {
        req = req
            .header(USER_AGENT, "codex_cli_rs/0.0.0")
            .header("originator", "codex_cli_rs")
            .header("ChatGPT-Account-ID", &session.account_id);
    }
    let resp = req.send().await?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    // Do not echo provider response bodies: some gateways include request
    // headers or credential-shaped data in error payloads.
    if !status.is_success() {
        let _ = body;
        let message = format!("list models failed for {} ({})", provider.name, status);
        return Err(anyhow::anyhow!(message));
    }
    if session.is_some() {
        return descriptors_from_codex(&body)
            .map_err(|_| anyhow::anyhow!("list models failed for {} ({})", provider.name, status));
    }
    let parsed: ri_sdk::api::ModelsResponse = serde_json::from_str(&body)
        .map_err(|_| anyhow::anyhow!("list models failed for {} ({})", provider.name, status))?;
    Ok(parsed.data)
}

/// Resolve the cached model catalog for a provider, refreshing from the
/// provider's API when the cache is empty or stale (age > `CACHE_TTL_SECS`).
///
/// - `force_refresh` bypasses the TTL check (used by the `RefreshModels`
///   client message and the post-`add_provider` auto-refresh).
/// - On a refresh failure the existing cache (if any) is returned untouched
///   along with the error, so callers can keep serving stale data.
pub(crate) async fn get_cached_models_with_refresh(
    db: &Arc<Database>,
    http_client: &reqwest::Client,
    provider: &ProviderConfig,
    force_refresh: bool,
    chatgpt_origin: Option<&str>,
) -> (Vec<CachedModelInfo>, Option<anyhow::Error>) {
    if !force_refresh {
        if let Ok(cached) = db.get_cached_models(&provider.name).await {
            if !cached.is_empty() {
                let age = db.cache_age(&provider.name).await.ok().flatten();
                let fresh = age.map(|a| a <= CACHE_TTL_SECS).unwrap_or(false);
                if fresh {
                    return (cached, None);
                }
                // stale-but-non-empty: fall through to refresh.
            }
        }
    }

    match refresh_models(db, http_client, provider, chatgpt_origin).await {
        Ok(models) => (models, None),
        Err(err) => {
            // Refresh failed: keep serving the stale cache if it exists.
            let stale = db
                .get_cached_models(&provider.name)
                .await
                .unwrap_or_default();
            (stale, Some(err))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    async fn test_db() -> (Database, TempDir) {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("test.db");
        let db = Database::open(&db_path).await.unwrap();
        (db, dir)
    }

    fn provider(name: &str, url: &str) -> ProviderConfig {
        ProviderConfig::new(name, url, Some("sk-test".into()))
    }

    #[tokio::test]
    async fn refresh_failure_preserves_stale_cache() {
        if !require_loopback("refresh_failure_preserves_stale_cache") {
            return;
        }
        let (db, _dir) = test_db().await;
        // Seed a provider + an existing cached catalog.
        let p = provider("dead", "http://127.0.0.1:1/v1");
        db.upsert_provider(&p).await.unwrap();
        let existing = vec![CachedModelInfo {
            provider_name: "dead".to_string(),
            id: "stale-model".to_string(),
            display_name: None,
            owned_by: None,
            context_window: Some(8192),
            max_output_tokens: None,
            capabilities: None,
            pricing: None,
            fetched_at: 1, // very old → stale
        }];
        db.upsert_cached_models("dead", &existing).await.unwrap();

        let client = reqwest::Client::new();
        // Force refresh against an unreachable URL — should fail, keep cache.
        let (served, err) =
            get_cached_models_with_refresh(&Arc::new(db), &client, &p, true, None).await;
        assert!(err.is_some(), "expected a refresh error");
        assert_eq!(served.len(), 1);
        assert_eq!(served[0].id, "stale-model");
        assert_eq!(served[0].context_window, Some(8192));
    }

    #[tokio::test]
    async fn empty_cache_forces_refresh_and_serves_stale_on_failure() {
        if !require_loopback("empty_cache_forces_refresh_and_serves_stale_on_failure") {
            return;
        }
        let (db, _dir) = test_db().await;
        let p = provider("empty", "http://127.0.0.1:1/v1");
        db.upsert_provider(&p).await.unwrap();

        let client = reqwest::Client::new();
        // No cache, refresh fails → served is empty, error is Some.
        let (served, err) =
            get_cached_models_with_refresh(&Arc::new(db), &client, &p, false, None).await;
        assert!(err.is_some());
        assert!(served.is_empty());
    }

    use std::io::{Read, Write};
    use std::sync::Mutex;

    #[derive(Clone)]
    struct Hit {
        method: String,
        path: String,
        auth: String,
        account: String,
        originator: String,
        user_agent: String,
    }

    struct StandIn {
        hits: Mutex<Vec<Hit>>,
        status: u16,
        body: String,
    }

    fn require_loopback(test: &str) -> bool {
        match std::net::TcpListener::bind("127.0.0.1:0") {
            Ok(listener) => {
                drop(listener);
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("skipping {test}: loopback unavailable: {error}");
                false
            }
            Err(error) => panic!("could not verify loopback: {error}"),
        }
    }

    fn serve(status: u16, body: &str) -> (u16, Arc<StandIn>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let api = Arc::new(StandIn {
            hits: Mutex::new(Vec::new()),
            status,
            body: body.to_string(),
        });
        let shared = api.clone();
        std::thread::spawn(move || {
            for incoming in listener.incoming() {
                let Ok(stream) = incoming else { continue };
                let api = shared.clone();
                std::thread::spawn(move || record(stream, api));
            }
        });
        (port, api)
    }

    fn record(mut stream: std::net::TcpStream, api: Arc<StandIn>) {
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        loop {
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let head = String::from_utf8_lossy(&buf);
        let mut lines = head.lines();
        let request = lines.next().unwrap_or("");
        let mut parts = request.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let mut auth = String::new();
        let mut account = String::new();
        let mut originator = String::new();
        let mut user_agent = String::new();
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            if name.eq_ignore_ascii_case("authorization") {
                auth = value.trim().to_string();
            } else if name.eq_ignore_ascii_case("chatgpt-account-id") {
                account = value.trim().to_string();
            } else if name.eq_ignore_ascii_case("originator") {
                originator = value.trim().to_string();
            } else if name.eq_ignore_ascii_case("user-agent") {
                user_agent = value.trim().to_string();
            }
        }
        api.hits.lock().unwrap().push(Hit {
            method,
            path,
            auth,
            account,
            originator,
            user_agent,
        });
        let status = api.status;
        let reason = if status == 200 { "OK" } else { "Unauthorized" };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            api.body.len(),
            api.body
        );
        let _ = stream.write_all(response.as_bytes());
    }

    fn jwt(payload: &str) -> String {
        use base64::Engine;
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let head = engine.encode(br#"{"alg":"HS256"}"#);
        let body = engine.encode(payload.as_bytes());
        format!("{head}.{body}.{}", engine.encode(b"test-signature"))
    }

    fn session_token(account: &str) -> String {
        jwt(&format!(
            r#"{{"aud":["https://api.openai.com/v1"],"https://api.openai.com/auth":{{"chatgpt_account_id":"{account}"}}}}"#
        ))
    }

    fn catalog_hits(stand: &StandIn) -> Vec<Hit> {
        stand
            .hits
            .lock()
            .unwrap()
            .iter()
            .filter(|hit| hit.path.contains("models"))
            .cloned()
            .collect()
    }

    fn refresh_against(
        origin: &str,
        provider: ProviderConfig,
    ) -> (Vec<CachedModelInfo>, Option<String>) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (db, _dir) = test_db().await;
            db.upsert_provider(&provider).await.unwrap();
            let client = reqwest::Client::new();
            let (models, err) = get_cached_models_with_refresh(
                &Arc::new(db),
                &client,
                &provider,
                true,
                Some(origin),
            )
            .await;
            (models, err.map(|error| error.to_string()))
        })
    }

    #[test]
    fn session_token_lists_the_chatgpt_catalog() {
        if !require_loopback("session_token_lists_the_chatgpt_catalog") {
            return;
        }
        let body = r#"{"models":[{"slug":"gpt-test","display_name":"GPT Test","context_window":272000},{"slug":"  "},{"slug":""},{"display_name":"missing"},{"slug":"gpt-plain"}]}"#;
        let (chat_port, chat) = serve(200, body);
        let (api_port, api) = serve(200, r#"{"data":[{"id":"should-not-cache"}]}"#);
        let token = session_token("  acct-sentinel  ");
        let provider = ProviderConfig::new(
            "openai",
            format!("http://127.0.0.1:{api_port}/v1"),
            Some(token.clone()),
        );
        let (models, err) = refresh_against(&format!("http://127.0.0.1:{chat_port}"), provider);
        assert!(err.is_none(), "{err:?}");
        assert!(catalog_hits(&api).is_empty());
        let hits = catalog_hits(&chat);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].method, "GET");
        assert_eq!(hits[0].path, "/models?client_version=0.162.0");
        assert_eq!(hits[0].auth, format!("Bearer {token}"));
        assert_eq!(hits[0].account, "acct-sentinel");
        assert_eq!(hits[0].originator, "codex_cli_rs");
        assert_eq!(hits[0].user_agent, "codex_cli_rs/0.0.0");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gpt-test");
        assert_eq!(models[0].display_name.as_deref(), Some("GPT Test"));
        assert_eq!(models[0].context_window, Some(272_000));
        assert_eq!(models[1].id, "gpt-plain");
        assert_eq!(models[1].display_name, None);
        assert_eq!(models[1].context_window, None);
    }

    #[test]
    fn session_catalog_failure_keeps_the_cache_and_hides_the_account() {
        if !require_loopback("session_catalog_failure_keeps_the_cache_and_hides_the_account") {
            return;
        }
        let (chat_port, chat) = serve(401, r#"{"error":"acct-sentinel"}"#);
        let (api_port, api) = serve(401, r#"{"error":"acct-sentinel"}"#);
        let token = session_token("acct-sentinel");
        let provider = ProviderConfig::new(
            "openai",
            format!("http://127.0.0.1:{api_port}/v1"),
            Some(token.clone()),
        );
        let (served, message) = {
            let origin = format!("http://127.0.0.1:{chat_port}");
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let (db, _dir) = test_db().await;
                db.upsert_provider(&provider).await.unwrap();
                let existing = vec![CachedModelInfo {
                    provider_name: "openai".to_string(),
                    id: "kept-model".to_string(),
                    display_name: None,
                    owned_by: None,
                    context_window: Some(1024),
                    max_output_tokens: None,
                    capabilities: None,
                    pricing: None,
                    fetched_at: 1,
                }];
                db.upsert_cached_models("openai", &existing).await.unwrap();
                let client = reqwest::Client::new();
                let (served, err) = get_cached_models_with_refresh(
                    &Arc::new(db),
                    &client,
                    &provider,
                    true,
                    Some(&origin),
                )
                .await;
                (served, err.map(|error| error.to_string()))
            })
        };
        let message = message.expect("refresh error");
        assert!(catalog_hits(&api).is_empty());
        let hits = catalog_hits(&chat);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].account, "acct-sentinel");
        assert!(message.contains("list models failed for openai (401"));
        assert!(!message.contains("acct-sentinel"));
        assert!(!message.contains(&token));
        assert_eq!(served.len(), 1);
        assert_eq!(served[0].id, "kept-model");
    }

    #[test]
    fn platform_key_lists_the_provider_models_url() {
        if !require_loopback("platform_key_lists_the_provider_models_url") {
            return;
        }
        let (chat_port, chat) = serve(200, r#"{"models":[{"slug":"hidden"}]}"#);
        let (api_port, api) = serve(200, r#"{"data":[{"id":"platform-model"}]}"#);
        let provider = ProviderConfig::new(
            "openai",
            format!("http://127.0.0.1:{api_port}/v1"),
            Some("sk-platform".into()),
        );
        let (models, err) = refresh_against(&format!("http://127.0.0.1:{chat_port}"), provider);
        assert!(err.is_none(), "{err:?}");
        assert!(catalog_hits(&chat).is_empty());
        let hits = catalog_hits(&api);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].method, "GET");
        assert_eq!(hits[0].path, "/v1/models");
        assert_eq!(hits[0].auth, "Bearer sk-platform");
        assert_eq!(hits[0].account, "");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "platform-model");

        let (api_port, api) = serve(200, r#"{"data":[{"id":"open-model"}]}"#);
        let (chat_port, chat) = serve(200, r#"{"models":[{"slug":"hidden"}]}"#);
        let open = ProviderConfig::new("openai", format!("http://127.0.0.1:{api_port}/v1"), None);
        let (models, err) = refresh_against(&format!("http://127.0.0.1:{chat_port}"), open);
        assert!(err.is_none(), "{err:?}");
        assert!(catalog_hits(&chat).is_empty());
        let hits = catalog_hits(&api);
        assert_eq!(hits[0].path, "/v1/models");
        assert_eq!(hits[0].auth, "");
        assert_eq!(models[0].id, "open-model");
    }

    #[test]
    fn token_without_a_chatgpt_account_lists_the_provider_models_url() {
        if !require_loopback("token_without_a_chatgpt_account_lists_the_provider_models_url") {
            return;
        }
        let tokens = [
            jwt(r#"{"sub":"user"}"#),
            session_token("   "),
            jwt("not-json"),
            "sk-plain".to_string(),
        ];
        for token in tokens {
            let (chat_port, chat) = serve(200, r#"{"models":[{"slug":"hidden"}]}"#);
            let (api_port, api) = serve(200, r#"{"data":[{"id":"provider-model"}]}"#);
            let provider = ProviderConfig::new(
                "openai",
                format!("http://127.0.0.1:{api_port}/v1"),
                Some(token),
            );
            let (models, err) = refresh_against(&format!("http://127.0.0.1:{chat_port}"), provider);
            assert!(err.is_none(), "{err:?}");
            assert!(catalog_hits(&chat).is_empty());
            let hits = catalog_hits(&api);
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].path, "/v1/models");
            assert_eq!(models[0].id, "provider-model");
        }
    }

    #[test]
    fn session_catalog_rejects_a_platform_shaped_body() {
        if !require_loopback("session_catalog_rejects_a_platform_shaped_body") {
            return;
        }
        let (chat_port, chat) = serve(200, r#"{"data":[{"id":"not-a-slug"}]}"#);
        let (api_port, _api) = serve(200, r#"{"data":[{"id":"not-a-slug"}]}"#);
        let token = session_token("acct-sentinel");
        let provider = ProviderConfig::new(
            "openai",
            format!("http://127.0.0.1:{api_port}/v1"),
            Some(token),
        );
        let (served, message) = {
            let origin = format!("http://127.0.0.1:{chat_port}");
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let (db, _dir) = test_db().await;
                db.upsert_provider(&provider).await.unwrap();
                db.upsert_cached_models(
                    "openai",
                    &[CachedModelInfo {
                        provider_name: "openai".to_string(),
                        id: "kept-model".to_string(),
                        display_name: None,
                        owned_by: None,
                        context_window: None,
                        max_output_tokens: None,
                        capabilities: None,
                        pricing: None,
                        fetched_at: 1,
                    }],
                )
                .await
                .unwrap();
                let client = reqwest::Client::new();
                let (served, err) = get_cached_models_with_refresh(
                    &Arc::new(db),
                    &client,
                    &provider,
                    true,
                    Some(&origin),
                )
                .await;
                (served, err.map(|error| error.to_string()))
            })
        };
        assert_eq!(catalog_hits(&chat).len(), 1);
        let message = message.expect("malformed catalog is an error");
        assert!(message.contains("list models failed for openai (200"));
        assert!(!message.contains("acct-sentinel"));
        assert_eq!(served.len(), 1);
        assert_eq!(served[0].id, "kept-model");
    }

    #[test]
    fn unset_catalog_origin_is_the_chatgpt_codex_host() {
        // No configured origin and no usable one from the environment both fall
        // back to the public Codex host.
        let no_origin: Option<&str> = None;
        assert_eq!(
            chatgpt_models_origin(no_origin),
            "https://chatgpt.com/backend-api/codex"
        );
        assert_eq!(
            chatgpt_models_origin(Some("   ")),
            "https://chatgpt.com/backend-api/codex"
        );
        assert_eq!(
            chatgpt_models_origin(Some("http://stand-in:1/")),
            "http://stand-in:1"
        );
    }

    #[tokio::test]
    async fn declared_image_modality_hydrates_vision() {
        if !require_loopback("declared_image_modality_hydrates_vision") {
            return;
        }
        use crate::server::helpers::providers::cached_model_supports_vision_for_provider;

        // A DeepSeek-shaped listing: flash declares image input, pro text only.
        let (port, _api) = serve(
            200,
            r#"{"object":"list","data":[
                {"id":"deepseek-flash","object":"model","owned_by":"deepseek","input_modalities":["text","image"]},
                {"id":"deepseek-v4-pro","object":"model","owned_by":"deepseek","input_modalities":["text"]}
            ]}"#,
        );
        let (db, _dir) = test_db().await;
        let db = Arc::new(db);
        let p = ProviderConfig::new(
            "deepseek",
            format!("http://127.0.0.1:{port}/v1"),
            Some("sk-test".into()),
        );
        db.upsert_provider(&p).await.unwrap();
        let client = reqwest::Client::new();
        let (served, err) = get_cached_models_with_refresh(&db, &client, &p, true, None).await;
        assert!(err.is_none(), "{err:?}");
        assert_eq!(served.len(), 2);
        let flash = served.iter().find(|m| m.id == "deepseek-flash").unwrap();
        assert_eq!(flash.capabilities.map(|c| c.vision), Some(true));
        let pro = served.iter().find(|m| m.id == "deepseek-v4-pro").unwrap();
        assert_eq!(pro.capabilities.map(|c| c.vision), Some(false));

        // Hydration reads the persisted catalog.
        assert_eq!(
            cached_model_supports_vision_for_provider(&db, "deepseek", "deepseek-flash").await,
            Some(true)
        );
        assert_eq!(
            cached_model_supports_vision_for_provider(&db, "deepseek", "deepseek-v4-pro").await,
            Some(false)
        );

        // A bare listing carries no capability report and stays unknown.
        let (bare_port, _bare) = serve(
            200,
            r#"{"object":"list","data":[{"id":"bare-model","object":"model"}]}"#,
        );
        let bare = ProviderConfig::new(
            "bare",
            format!("http://127.0.0.1:{bare_port}/v1"),
            Some("sk-test".into()),
        );
        db.upsert_provider(&bare).await.unwrap();
        let (served, err) = get_cached_models_with_refresh(&db, &client, &bare, true, None).await;
        assert!(err.is_none(), "{err:?}");
        assert!(served[0].capabilities.is_none());
        assert_eq!(
            cached_model_supports_vision_for_provider(&db, "bare", "bare-model").await,
            None
        );
        assert_eq!(
            cached_model_supports_vision_for_provider(&db, "deepseek", "missing").await,
            None
        );
    }

    #[tokio::test]
    async fn selecting_a_model_sets_supports_vision_from_the_catalog() {
        if !require_loopback("selecting_a_model_sets_supports_vision_from_the_catalog") {
            return;
        }
        use crate::server::helpers::providers::select_configured_model_for_provider;
        use crate::server::types::ActiveModelState;

        let (port, _api) = serve(
            200,
            r#"{"data":[
                {"id":"deepseek-flash","input_modalities":["text","image"]},
                {"id":"deepseek-v4-pro","input_modalities":["text"]}]}"#,
        );
        let (db, _dir) = test_db().await;
        let db = Arc::new(db);
        let p = ProviderConfig::new(
            "deepseek",
            format!("http://127.0.0.1:{port}/v1"),
            Some("sk-test".into()),
        );
        db.upsert_provider(&p).await.unwrap();
        let client = reqwest::Client::new();
        let _ = get_cached_models_with_refresh(&db, &client, &p, true, None).await;

        let mut active = ActiveModelState {
            provider: "deepseek".into(),
            model_id: String::new(),
            api_url: p.api_url.clone(),
            api_key: None,
            max_tokens: 64000,
            temperature: 0.4,
            supports_vision: false,
        };

        select_configured_model_for_provider(&db, &mut active, "deepseek-flash", Some("deepseek"))
            .await
            .unwrap();
        assert!(active.supports_vision, "flash declares image input");
        assert_eq!(active.api_url, p.api_url);

        select_configured_model_for_provider(&db, &mut active, "deepseek-v4-pro", Some("deepseek"))
            .await
            .unwrap();
        assert!(!active.supports_vision, "pro declares text only");
    }
}
