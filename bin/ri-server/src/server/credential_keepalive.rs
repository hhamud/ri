use std::time::{SystemTime, UNIX_EPOCH};

use ri_sdk::config::{OAuthStatus, ProviderCategory, ProviderConfig, ProviderCredentialKind};
use ri_sdk::protocol::client::OAuthCredentialPayload;

use super::db::provider::{ProviderUpdate, ProvidersRepository};
use super::db::Database;
use super::helpers::select_configured_model_for_provider;
use super::types::ActiveModelState;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn oauth(access: &str, refresh: &str, expires_at: i64) -> OAuthCredentialPayload {
    OAuthCredentialPayload {
        access_token: access.into(),
        refresh_token: refresh.into(),
        expires_at,
        token_endpoint: "https://auth.x.ai/oauth2/token".into(),
        client_id: "desktop-client".into(),
        redirect_uri: "http://127.0.0.1:56121/callback".into(),
    }
}

fn openai_oauth(expires_at: i64) -> OAuthCredentialPayload {
    OAuthCredentialPayload {
        access_token: "chatgpt-access".into(),
        refresh_token: "chatgpt-refresh".into(),
        expires_at,
        token_endpoint: "https://auth.openai.com/oauth/token".into(),
        client_id: "app_EMoamEEZ73f0CkXaXp7hrann".into(),
        redirect_uri: "http://127.0.0.1:1455/auth/callback".into(),
    }
}

fn active() -> ActiveModelState {
    ActiveModelState {
        provider: String::new(),
        model_id: String::new(),
        api_url: String::new(),
        api_key: None,
        max_tokens: 1,
        temperature: 0.0,
        supports_vision: false,
    }
}

async fn tokens(db: &Database, name: &str) -> (String, String) {
    sqlx::query_as::<_, (String, String)>(
        "SELECT access_token, refresh_token FROM provider_oauth_credentials WHERE provider_name = ?",
    )
    .bind(name)
    .fetch_one(db.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn p1_saved_chatgpt_and_grok_tokens_survive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keep.db");
    let db = Database::open(&path).await.unwrap();
    db.create_provider(
        &ProviderConfig::new("openai", "https://api.openai.com/v1", None),
        Some(&openai_oauth(now_secs() + 10_000)),
    )
    .await
    .unwrap();
    db.create_provider(
        &ProviderConfig::new("supergrok", "https://api.x.ai/v1", None),
        Some(&oauth("access-1", "refresh-1", now_secs() + 10_000)),
    )
    .await
    .unwrap();

    db.update_provider(
        "openai",
        &ProviderUpdate {
            api_url: Some("https://api.openai.com/v1".into()),
            ..ProviderUpdate::default()
        },
    )
    .await
    .unwrap();

    let reopened = Database::open(&path).await.unwrap();
    let openai = reopened.get_provider("openai").await.unwrap().unwrap();
    assert!(openai.api_key.is_none());
    assert_eq!(
        tokens(&reopened, "openai").await,
        ("chatgpt-access".into(), "chatgpt-refresh".into())
    );
    assert_eq!(
        tokens(&reopened, "supergrok").await,
        ("access-1".into(), "refresh-1".into())
    );
    let listed = serde_json::to_string(&reopened.get_provider_summaries().await.unwrap()).unwrap();
    assert!(!listed.contains("chatgpt-access"));
    assert!(!listed.contains("chatgpt-refresh"));
    assert!(!listed.contains("access-1"));
    assert!(!listed.contains("refresh-1"));
    let summaries = reopened.get_provider_summaries().await.unwrap();
    let openai_row = summaries.iter().find(|row| row.name == "openai").unwrap();
    let grok_row = summaries
        .iter()
        .find(|row| row.name == "supergrok")
        .unwrap();
    assert!(openai_row.has_credential());
    assert_eq!(openai_row.credential_kind, ProviderCredentialKind::OAuth);
    assert!(grok_row.has_credential());
    assert_eq!(grok_row.credential_kind, ProviderCredentialKind::OAuth);
    assert_eq!(grok_row.category, ProviderCategory::Llm);
}

#[tokio::test]
async fn p2_refreshable_grok_login_stays_signed_in() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("status.db")).await.unwrap();
    let now = now_secs();
    let cases = [
        (
            "past",
            "refresh-past",
            now - 3600,
            0,
            Some(OAuthStatus::Valid),
        ),
        (
            "soon",
            "refresh-soon",
            now + 30,
            0,
            Some(OAuthStatus::Valid),
        ),
        (
            "rejected",
            "refresh-rejected",
            now + 10_000,
            1,
            Some(OAuthStatus::ReauthRequired),
        ),
    ];
    let mut saw_past = false;
    let mut saw_soon = false;
    let mut saw_rejected = false;
    for (name, refresh, expires_at, reauth, expected) in cases {
        db.create_provider(
            &ProviderConfig::new(name, "https://api.x.ai/v1", None),
            Some(&oauth("access", refresh, expires_at)),
        )
        .await
        .unwrap();
        if reauth != 0 {
            sqlx::query(
                "UPDATE provider_oauth_credentials SET reauth_required = 1 WHERE provider_name = ?",
            )
            .bind(name)
            .execute(db.pool())
            .await
            .unwrap();
        }
        let row = db
            .get_provider_summaries()
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.name == name)
            .unwrap();
        assert_eq!(row.oauth_status, expected, "{name}");
        assert!(row.has_credential(), "{name}");
        assert_eq!(tokens(&db, name).await.1, refresh);
        match name {
            "past" => saw_past = true,
            "soon" => saw_soon = true,
            "rejected" => saw_rejected = true,
            _ => {}
        }
    }
    sqlx::query(
        "INSERT INTO providers (name, api_url, api_key, category) VALUES ('empty-refresh', 'https://api.x.ai/v1', NULL, 'llm')",
    )
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO provider_oauth_credentials
         (provider_name, access_token, refresh_token, expires_at, token_endpoint, client_id, redirect_uri, reauth_required)
         VALUES ('empty-refresh', 'stale-access', '', ?, 'https://auth.x.ai/oauth2/token', 'desktop-client', 'http://127.0.0.1:56121/callback', 0)",
    )
    .bind(now - 3600)
    .execute(db.pool())
    .await
    .unwrap();
    let empty = db
        .get_provider_summaries()
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.name == "empty-refresh")
        .unwrap();
    assert_eq!(empty.oauth_status, Some(OAuthStatus::Expired));
    assert!(saw_past && saw_soon && saw_rejected);
}

#[tokio::test]
async fn p3_selecting_a_provider_keeps_its_bearer() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("select.db")).await.unwrap();
    db.create_provider(
        &ProviderConfig::new("openai", "https://api.openai.com/v1", None),
        Some(&openai_oauth(now_secs() + 10_000)),
    )
    .await
    .unwrap();
    db.create_provider(
        &ProviderConfig::new("supergrok", "https://api.x.ai/v1", None),
        Some(&oauth("access-live", "refresh-live", now_secs() + 10_000)),
    )
    .await
    .unwrap();

    let mut model = active();
    select_configured_model_for_provider(&db, &mut model, "gpt-4.1", Some("openai"))
        .await
        .unwrap();
    assert_eq!(model.api_key.as_deref(), Some("chatgpt-access"));
    assert_eq!(model.provider, "openai");

    select_configured_model_for_provider(&db, &mut model, "grok-4", Some("supergrok"))
        .await
        .unwrap();
    assert_eq!(model.api_key.as_deref(), Some("access-live"));
    assert_eq!(model.provider, "supergrok");
    assert_eq!(
        tokens(&db, "supergrok").await,
        ("access-live".into(), "refresh-live".into())
    );
}

#[tokio::test]
async fn openai_rejects_api_keys_and_requires_subscription_sign_in() {
    use super::db::provider::{CredentialUpdate, ProviderRepositoryError};
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("openai.db")).await.unwrap();
    let legacy = ProviderConfig::new(
        "custom-name",
        "https://api.openai.com/v1",
        Some("sk-legacy".into()),
    );
    assert!(matches!(
        db.create_provider(&legacy, None).await,
        Err(ProviderRepositoryError::OpenAiSignInRequired)
    ));
    assert!(db.get_provider("custom-name").await.unwrap().is_none());

    // Old installations may already have a minted API key. Never use it for
    // requests, and let the next browser sign-in replace it atomically.
    db.upsert_provider(&legacy).await.unwrap();
    assert!(matches!(
        db.resolve_provider_credential(
            "custom-name",
            &reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("test HTTP client configuration is valid")
        )
        .await,
        Err(super::credentials::CredentialError::OpenAiSignInRequired)
    ));
    db.update_provider(
        "custom-name",
        &ProviderUpdate {
            credential: CredentialUpdate::SetOAuth(openai_oauth(now_secs() + 10_000)),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(db
        .get_provider("custom-name")
        .await
        .unwrap()
        .unwrap()
        .api_key
        .is_none());
    assert_eq!(
        db.resolve_provider_credential(
            "custom-name",
            &reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("test HTTP client configuration is valid")
        )
        .await
        .unwrap()
        .as_deref(),
        Some("chatgpt-access")
    );
    assert!(matches!(
        db.update_provider(
            "custom-name",
            &ProviderUpdate {
                credential: CredentialUpdate::SetApiKey("sk-replacement".into()),
                ..Default::default()
            }
        )
        .await,
        Err(ProviderRepositoryError::OpenAiSignInRequired)
    ));
    assert_eq!(
        tokens(&db, "custom-name").await,
        ("chatgpt-access".into(), "chatgpt-refresh".into())
    );
}
