use crate::server::credentials::validate_oauth_endpoint;
use crate::server::db::Database;
use async_trait::async_trait;
use ri_sdk::protocol::LimitWindow;
use ri_sdk::{
    config::{
        OAuthStatus, ProviderCategory, ProviderConfig, ProviderCredentialKind, ProviderSummary,
    },
    protocol::client::OAuthCredentialPayload,
    CachedModelInfo,
};
use sqlx::{self, prelude::FromRow};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

const OAUTH_REFRESH_SKEW_SECS: i64 = 120;

/// Inverse of [`LimitWindow::as_str`]. Unknown windows are ignored, not reported:
/// a ceiling is advisory, and one unreadable row must not blank the page.
fn parse_window(raw: &str) -> Option<LimitWindow> {
    LimitWindow::ALL.into_iter().find(|w| w.as_str() == raw)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderRepositoryError {
    #[error("provider '{0}' was not found")]
    NotFound(String),
    #[error("provider name '{0}' is already in use")]
    DuplicateName(String),
    #[error("provider name cannot be empty")]
    EmptyName,
    #[error("provider API URL cannot be empty")]
    EmptyApiUrl,
    #[error("provider credential cannot be empty; use the explicit clear operation instead")]
    EmptyCredential,
    #[error("invalid OAuth credential metadata")]
    InvalidOAuth,
    #[error("Use Sign in with OpenAI to connect your ChatGPT subscription. OpenAI API keys are not supported in RI.")]
    OpenAiSignInRequired,
    #[error("database operation failed")]
    Database(#[source] sqlx::Error),
}

impl From<sqlx::Error> for ProviderRepositoryError {
    fn from(value: sqlx::Error) -> Self {
        Self::Database(value)
    }
}

/// Credential patch for a provider update. Each state is mutually exclusive,
/// so "clear and set at once" is unrepresentable.
#[derive(Debug, Clone, Default)]
pub enum CredentialUpdate {
    #[default]
    Keep,
    SetApiKey(String),
    SetOAuth(OAuthCredentialPayload),
    Clear,
}

impl CredentialUpdate {
    pub fn is_change(&self) -> bool {
        !matches!(self, Self::Keep)
    }
}

/// Patch semantics for provider updates. Credentials are changed only through
/// the explicit `CredentialUpdate` state.
#[derive(Debug, Clone, Default)]
pub struct ProviderUpdate {
    pub new_name: Option<String>,
    pub api_url: Option<String>,
    pub credential: CredentialUpdate,
    pub category: Option<ProviderCategory>,
    pub config: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
struct ProviderRow {
    name: String,
    api_url: String,
    api_key: Option<String>,
    #[sqlx(default)]
    category: String,
    #[sqlx(default)]
    config: Option<String>,
}

impl ProviderRow {
    fn category(&self) -> ProviderCategory {
        parse_category(&self.category)
    }
}

fn parse_category(raw: &str) -> ProviderCategory {
    match raw {
        "misc" => ProviderCategory::Misc,
        _ => ProviderCategory::Llm,
    }
}

impl From<ProviderRow> for ri_sdk::config::ProviderConfig {
    fn from(r: ProviderRow) -> Self {
        let category = r.category();
        ri_sdk::config::ProviderConfig {
            name: r.name,
            api_url: r.api_url,
            api_key: r.api_key,
            category,
            config: r.config,
        }
    }
}

fn category_name(category: ProviderCategory) -> &'static str {
    match category {
        ProviderCategory::Llm => "llm",
        ProviderCategory::Misc => "misc",
    }
}

fn validate_provider_fields(name: &str, api_url: &str) -> Result<(), ProviderRepositoryError> {
    if name.trim().is_empty() {
        return Err(ProviderRepositoryError::EmptyName);
    }
    if api_url.trim().is_empty() {
        return Err(ProviderRepositoryError::EmptyApiUrl);
    }
    Ok(())
}

fn normalized_api_key(api_key: Option<&str>) -> Result<Option<String>, ProviderRepositoryError> {
    api_key
        .map(|key| {
            let key = key.trim();
            if key.is_empty() {
                Err(ProviderRepositoryError::EmptyCredential)
            } else {
                Ok(key.to_string())
            }
        })
        .transpose()
}

fn normalized_config(config: Option<&str>) -> Option<String> {
    config.and_then(normalized_config_value)
}

fn normalized_config_value(config: &str) -> Option<String> {
    let value = config.trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn validate_oauth_payload(
    oauth: Option<&OAuthCredentialPayload>,
) -> Result<(), ProviderRepositoryError> {
    let Some(oauth) = oauth else { return Ok(()) };
    if oauth.access_token.trim().is_empty()
        || oauth.refresh_token.trim().is_empty()
        || oauth.expires_at <= 0
        || oauth.client_id.trim().is_empty()
        || oauth.redirect_uri.trim().is_empty()
        || !validate_oauth_endpoint(&oauth.token_endpoint)
    {
        return Err(ProviderRepositoryError::InvalidOAuth);
    }
    Ok(())
}

fn validate_openai_oauth(
    api_url: &str,
    oauth: Option<&OAuthCredentialPayload>,
) -> Result<(), ProviderRepositoryError> {
    if ri_sdk::config::is_openai_endpoint(api_url)
        && oauth.is_some_and(|oauth| {
            oauth.token_endpoint.trim() != crate::server::credentials::OPENAI_TOKEN_URL
        })
    {
        return Err(ProviderRepositoryError::InvalidOAuth);
    }
    Ok(())
}

async fn insert_oauth_credential(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    provider_name: &str,
    oauth: &OAuthCredentialPayload,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO provider_oauth_credentials
         (provider_name, access_token, refresh_token, expires_at, token_endpoint,
          client_id, redirect_uri, reauth_required)
         VALUES (?, ?, ?, ?, ?, ?, ?, 0)
         ON CONFLICT(provider_name) DO UPDATE SET
           access_token = excluded.access_token,
           refresh_token = excluded.refresh_token,
           expires_at = excluded.expires_at,
           token_endpoint = excluded.token_endpoint,
           client_id = excluded.client_id,
           redirect_uri = excluded.redirect_uri,
           reauth_required = 0",
    )
    .bind(provider_name)
    .bind(oauth.access_token.trim())
    .bind(oauth.refresh_token.trim())
    .bind(oauth.expires_at)
    .bind(oauth.token_endpoint.trim())
    .bind(oauth.client_id.trim())
    .bind(oauth.redirect_uri.trim())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Row mirror of the `provider_models` cache table.
#[derive(Debug, Clone, FromRow)]
struct CachedModelRow {
    provider_name: String,
    id: String,
    display_name: Option<String>,
    owned_by: Option<String>,
    context_window: Option<i64>,
    max_output_tokens: Option<i64>,
    capabilities_json: Option<String>,
    pricing_json: Option<String>,
    fetched_at: i64,
}

impl From<CachedModelRow> for ri_sdk::CachedModelInfo {
    fn from(r: CachedModelRow) -> Self {
        ri_sdk::CachedModelInfo {
            provider_name: r.provider_name,
            id: r.id,
            display_name: r.display_name,
            owned_by: r.owned_by,
            context_window: r.context_window.map(|v| v as u32),
            max_output_tokens: r.max_output_tokens.map(|v| v as u32),
            capabilities: r
                .capabilities_json
                .and_then(|s| serde_json::from_str(&s).ok()),
            pricing: r.pricing_json.and_then(|s| serde_json::from_str(&s).ok()),
            fetched_at: r.fetched_at,
        }
    }
}

#[async_trait]
pub trait ProvidersRepository {
    async fn get_providers(&self) -> Result<Vec<ProviderConfig>, sqlx::Error>;

    async fn get_provider(&self, name: &str) -> Result<Option<ProviderConfig>, sqlx::Error>;

    async fn get_provider_summaries(&self) -> Result<Vec<ProviderSummary>, sqlx::Error>;

    async fn create_provider(
        &self,
        p: &ProviderConfig,
        oauth: Option<&OAuthCredentialPayload>,
    ) -> Result<(), ProviderRepositoryError>;

    async fn update_provider(
        &self,
        name: &str,
        update: &ProviderUpdate,
    ) -> Result<ProviderConfig, ProviderRepositoryError>;

    async fn upsert_provider(&self, p: &ProviderConfig) -> Result<(), sqlx::Error>;

    async fn delete_provider(&self, name: &str) -> Result<(), ProviderRepositoryError>;

    async fn merge_llm_providers_by_url(&self) -> Result<(), sqlx::Error>;

    async fn resolve_unique_provider_name(
        &self,
        desired: &str,
        exempt: &[String],
    ) -> Result<String, sqlx::Error>;

    async fn get_cached_models(
        &self,
        provider_name: &str,
    ) -> Result<Vec<CachedModelInfo>, sqlx::Error>;

    async fn get_cached_model(
        &self,
        provider_name: &str,
        model_id: &str,
    ) -> Result<Option<CachedModelInfo>, sqlx::Error>;

    async fn get_all_llm_cached_models(&self) -> Result<Vec<CachedModelInfo>, sqlx::Error>;

    async fn find_llm_providers_by_model(
        &self,
        model_id: &str,
    ) -> Result<Vec<ProviderConfig>, sqlx::Error>;

    async fn upsert_cached_models(
        &self,
        provider_name: &str,
        models: &[CachedModelInfo],
    ) -> Result<(), sqlx::Error>;

    /// Store the context window a provider said it enforces for one model.
    ///
    /// Provider listings often omit the window, and a provider that refuses a
    /// request as too long states it exactly. Keeping it on the catalog row
    /// means later turns — and other sessions on that model — fold under the
    /// real limit instead of learning it again from a rejected request.
    async fn record_model_context_window(
        &self,
        provider_name: &str,
        model_id: &str,
        window: usize,
    ) -> Result<(), sqlx::Error>;

    async fn cache_age(&self, provider_name: &str) -> Result<Option<i64>, sqlx::Error>;

    /// Every stored ceiling, as `(provider, window) -> tokens`.
    async fn provider_ceilings(&self) -> Result<HashMap<(String, LimitWindow), u64>, sqlx::Error>;

    /// Store (or with `tokens: None`, drop) one window's ceiling.
    async fn set_provider_ceiling(
        &self,
        provider_name: &str,
        window: LimitWindow,
        tokens: Option<u64>,
    ) -> Result<(), sqlx::Error>;
}

#[async_trait]
impl ProvidersRepository for Database {
    async fn get_providers(&self) -> Result<Vec<ProviderConfig>, sqlx::Error> {
        let rows: Vec<ProviderRow> = sqlx::query_as::<_, ProviderRow>(
            "SELECT name, api_url, api_key, category, config FROM providers ORDER BY name",
        )
        .fetch_all(&self.read_pool)
        .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn get_provider(&self, name: &str) -> Result<Option<ProviderConfig>, sqlx::Error> {
        let row: Option<ProviderRow> = sqlx::query_as::<_, ProviderRow>(
            "SELECT name, api_url, api_key, category, config FROM providers WHERE name = ?",
        )
        .bind(name)
        .fetch_optional(&self.read_pool)
        .await?;
        Ok(row.map(Into::into))
    }

    async fn get_provider_summaries(&self) -> Result<Vec<ProviderSummary>, sqlx::Error> {
        #[derive(sqlx::FromRow)]
        struct SummaryRow {
            name: String,
            api_url: String,
            api_key: Option<String>,
            category: String,
            config: Option<String>,
            expires_at: Option<i64>,
            reauth_required: Option<i64>,
            refresh_token: Option<String>,
            cached_model_count: i64,
        }

        let rows: Vec<SummaryRow> = sqlx::query_as(
            "SELECT p.name, p.api_url, p.api_key, p.category, p.config,
                    o.expires_at, o.reauth_required, o.refresh_token,
                    COALESCE(m.cnt, 0) AS cached_model_count
             FROM providers p
             LEFT JOIN provider_oauth_credentials o ON o.provider_name = p.name
             LEFT JOIN (
                 SELECT provider_name, COUNT(*) AS cnt
                 FROM provider_models
                 GROUP BY provider_name
             ) m ON m.provider_name = p.name
             ORDER BY p.name",
        )
        .fetch_all(&self.read_pool)
        .await?;

        let now = now_secs();
        Ok(rows
            .into_iter()
            .map(|row| {
                let category = parse_category(&row.category);
                let (credential_kind, oauth_status) =
                    match (row.expires_at, row.reauth_required, row.refresh_token) {
                        (Some(expires_at), Some(reauth_required), Some(refresh_token)) => (
                            ProviderCredentialKind::OAuth,
                            Some(if reauth_required != 0 {
                                OAuthStatus::ReauthRequired
                            } else if !refresh_token.trim().is_empty() {
                                // The refresh token is the login. Access-token expiry
                                // is renewed by resolve_provider_credential.
                                OAuthStatus::Valid
                            } else if expires_at <= now {
                                OAuthStatus::Expired
                            } else if expires_at <= now + OAUTH_REFRESH_SKEW_SECS {
                                OAuthStatus::Expiring
                            } else {
                                OAuthStatus::Valid
                            }),
                        ),
                        _ if row
                            .api_key
                            .as_deref()
                            .is_some_and(|key| !key.trim().is_empty()) =>
                        {
                            (ProviderCredentialKind::ApiKey, None)
                        }
                        _ => (ProviderCredentialKind::None, None),
                    };

                ProviderSummary {
                    name: row.name,
                    api_url: row.api_url,
                    category,
                    config: row.config,
                    credential_kind,
                    oauth_status,
                    cached_model_count: row.cached_model_count.max(0) as u32,
                }
            })
            .collect())
    }

    async fn create_provider(
        &self,
        p: &ProviderConfig,
        oauth: Option<&OAuthCredentialPayload>,
    ) -> Result<(), ProviderRepositoryError> {
        validate_provider_fields(&p.name, &p.api_url)?;
        validate_oauth_payload(oauth)?;
        if ri_sdk::config::is_openai_endpoint(&p.api_url) && oauth.is_none() {
            return Err(ProviderRepositoryError::OpenAiSignInRequired);
        }
        validate_openai_oauth(&p.api_url, oauth)?;
        let name = p.name.trim();
        let api_url = p.api_url.trim();
        let category = category_name(p.category);
        let api_key = normalized_api_key(p.api_key.as_deref())?;
        let mut tx = self.pool.begin().await?;

        let exists: Option<String> =
            sqlx::query_scalar("SELECT name FROM providers WHERE name = ?")
                .bind(name)
                .fetch_optional(&mut *tx)
                .await?;
        if exists.is_some() {
            return Err(ProviderRepositoryError::DuplicateName(name.to_string()));
        }

        sqlx::query(
            "INSERT INTO providers (name, api_url, api_key, category, config)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(name)
        .bind(api_url)
        .bind(if oauth.is_some() {
            None
        } else {
            api_key.as_deref()
        })
        .bind(category)
        .bind(normalized_config(p.config.as_deref()))
        .execute(&mut *tx)
        .await?;

        if let Some(oauth) = oauth {
            insert_oauth_credential(&mut tx, name, oauth).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn update_provider(
        &self,
        name: &str,
        update: &ProviderUpdate,
    ) -> Result<ProviderConfig, ProviderRepositoryError> {
        if let CredentialUpdate::SetOAuth(payload) = &update.credential {
            validate_oauth_payload(Some(payload))?;
        }

        let mut tx = self.pool.begin().await?;
        let current: ProviderRow = sqlx::query_as::<_, ProviderRow>(
            "SELECT name, api_url, api_key, category, config FROM providers WHERE name = ?",
        )
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ProviderRepositoryError::NotFound(name.to_string()))?;

        let target_name = update
            .new_name
            .as_deref()
            .unwrap_or(&current.name)
            .trim()
            .to_string();
        if target_name.is_empty() {
            return Err(ProviderRepositoryError::EmptyName);
        }
        if target_name != current.name {
            let collision: Option<String> =
                sqlx::query_scalar("SELECT name FROM providers WHERE name = ?")
                    .bind(&target_name)
                    .fetch_optional(&mut *tx)
                    .await?;
            if collision.is_some() {
                return Err(ProviderRepositoryError::DuplicateName(target_name));
            }
        }

        let final_url = update
            .api_url
            .as_deref()
            .unwrap_or(&current.api_url)
            .trim()
            .to_string();
        if final_url.is_empty() {
            return Err(ProviderRepositoryError::EmptyApiUrl);
        }
        if let CredentialUpdate::SetOAuth(oauth) = &update.credential {
            validate_openai_oauth(&final_url, Some(oauth))?;
        }
        let final_category = update.category.unwrap_or_else(|| current.category());
        let final_config = match update.config.as_deref() {
            Some(config) => normalized_config_value(config),
            None => current.config.clone(),
        };

        let credential_changed = update.credential.is_change();
        let final_api_key = match &update.credential {
            CredentialUpdate::Keep => current.api_key.clone(),
            CredentialUpdate::SetApiKey(key) => normalized_api_key(Some(key))?
                .ok_or(ProviderRepositoryError::EmptyCredential)?
                .into(),
            CredentialUpdate::SetOAuth(_) | CredentialUpdate::Clear => None,
        };
        if ri_sdk::config::is_openai_endpoint(&final_url) && final_api_key.is_some() {
            return Err(ProviderRepositoryError::OpenAiSignInRequired);
        }

        // Rename establishes a new parent row, moves all dependents, then
        // removes the old row. SQLite's FK cascade therefore never runs.
        if target_name != current.name {
            sqlx::query(
                "INSERT INTO providers (name, api_url, api_key, category, config)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(&target_name)
            .bind(&final_url)
            .bind(&final_api_key)
            .bind(category_name(final_category))
            .bind(&final_config)
            .execute(&mut *tx)
            .await?;

            sqlx::query("UPDATE provider_models SET provider_name = ? WHERE provider_name = ?")
                .bind(&target_name)
                .bind(&current.name)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE messages SET provider = ? WHERE provider = ?")
                .bind(&target_name)
                .bind(&current.name)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "UPDATE provider_oauth_credentials SET provider_name = ? WHERE provider_name = ?",
            )
            .bind(&target_name)
            .bind(&current.name)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM providers WHERE name = ?")
                .bind(&current.name)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query(
                "UPDATE providers SET api_url = ?, api_key = ?, category = ?, config = ?
                 WHERE name = ?",
            )
            .bind(&final_url)
            .bind(&final_api_key)
            .bind(category_name(final_category))
            .bind(&final_config)
            .bind(&current.name)
            .execute(&mut *tx)
            .await?;
        }

        if let CredentialUpdate::SetOAuth(oauth) = &update.credential {
            insert_oauth_credential(&mut tx, &target_name, oauth).await?;
        } else if credential_changed {
            sqlx::query("DELETE FROM provider_oauth_credentials WHERE provider_name = ?")
                .bind(&target_name)
                .execute(&mut *tx)
                .await?;
        }

        tx.commit().await?;
        Ok(ProviderConfig {
            name: target_name,
            api_url: final_url,
            api_key: final_api_key,
            category: final_category,
            config: final_config,
        })
    }

    async fn upsert_provider(&self, p: &ProviderConfig) -> Result<(), sqlx::Error> {
        let category = match p.category {
            ri_sdk::config::ProviderCategory::Llm => "llm",
            ri_sdk::config::ProviderCategory::Misc => "misc",
        };
        sqlx::query(
            "INSERT INTO providers (name, api_url, api_key, category, config)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(name) DO UPDATE SET
               api_url = excluded.api_url,
               api_key = excluded.api_key,
               category = excluded.category,
               config = excluded.config",
        )
        .bind(&p.name)
        .bind(&p.api_url)
        .bind(&p.api_key)
        .bind(category)
        .bind(&p.config)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn delete_provider(&self, name: &str) -> Result<(), ProviderRepositoryError> {
        let result = sqlx::query("DELETE FROM providers WHERE name = ?")
            .bind(name)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(ProviderRepositoryError::NotFound(name.to_string()));
        }
        Ok(())
    }

    /// Merge LLM provider rows sharing the same normalized api_url into a
    /// single provider row, deriving the merged name from the URL's hostname.
    /// Idempotent: a no-op if no two LLM providers share a URL.
    ///
    /// This collapses the legacy one-row-per-model pattern (e.g. `deepseek-flash`
    /// + `deepseek-pro` both pointing at `https://api.deepseek.com/v1`) into
    /// one `deepseek` provider whose model catalog will be discovered + cached
    /// on the first `get_models`/`refresh`. Misc providers are ignored.
    async fn merge_llm_providers_by_url(&self) -> Result<(), sqlx::Error> {
        let rows: Vec<ProviderRow> = sqlx::query_as::<_, ProviderRow>(
            "SELECT name, api_url, api_key, category, config
             FROM providers WHERE category = 'llm' ORDER BY name",
        )
        .fetch_all(&self.pool)
        .await?;

        // Group LLM rows by normalized api_url in deterministic name order.
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        for row in &rows {
            let key = normalize_provider_url(&row.api_url);
            if let Some((_, names)) = groups.iter_mut().find(|(k, _)| *k == key) {
                names.push(row.name.clone());
            } else {
                groups.push((key, vec![row.name.clone()]));
            }
        }

        for (_url, names) in &groups {
            if names.len() < 2 {
                continue;
            }
            let source_rows: Vec<&ProviderRow> = names
                .iter()
                .filter_map(|name| rows.iter().find(|row| &row.name == name))
                .collect();
            let merged_name = provider_name_from_url(&source_rows[0].api_url);
            let final_name = self
                .resolve_unique_provider_name(&merged_name, names)
                .await?;
            let merged_api_key = source_rows
                .iter()
                .find_map(|row| row.api_key.as_deref().filter(|key| !key.trim().is_empty()))
                .map(str::to_string);
            let merged_config = source_rows.iter().find_map(|row| row.config.clone());
            let merged_url = source_rows[0].api_url.clone();

            let mut tx = self.pool.begin().await?;
            let target_is_source = names.iter().any(|name| name == &final_name);
            if target_is_source {
                sqlx::query(
                    "UPDATE providers SET api_url = ?, api_key = ?, category = 'llm', config = ?
                     WHERE name = ?",
                )
                .bind(&merged_url)
                .bind(&merged_api_key)
                .bind(&merged_config)
                .bind(&final_name)
                .execute(&mut *tx)
                .await?;
            } else {
                sqlx::query(
                    "INSERT INTO providers (name, api_url, api_key, category, config)
                     VALUES (?, ?, ?, 'llm', ?)",
                )
                .bind(&final_name)
                .bind(&merged_url)
                .bind(&merged_api_key)
                .bind(&merged_config)
                .execute(&mut *tx)
                .await?;
            }

            let mut merged_model_count = 0usize;
            let mut chosen_oauth: Option<(String, String, i64, String, String, String, i64)> = None;
            for source in &source_rows {
                let models: Vec<CachedModelRow> = sqlx::query_as(
                    "SELECT provider_name, id, display_name, owned_by, context_window,
                            max_output_tokens, capabilities_json, pricing_json, fetched_at
                     FROM provider_models WHERE provider_name = ?",
                )
                .bind(&source.name)
                .fetch_all(&mut *tx)
                .await?;
                merged_model_count += models.len();
                for model in models {
                    sqlx::query(
                        "INSERT INTO provider_models
                         (provider_name, id, display_name, owned_by, context_window,
                          max_output_tokens, capabilities_json, pricing_json, fetched_at)
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                         ON CONFLICT(provider_name, id) DO UPDATE SET
                           display_name = COALESCE(provider_models.display_name, excluded.display_name),
                           owned_by = COALESCE(provider_models.owned_by, excluded.owned_by),
                           context_window = COALESCE(provider_models.context_window, excluded.context_window),
                           max_output_tokens = COALESCE(provider_models.max_output_tokens, excluded.max_output_tokens),
                           capabilities_json = COALESCE(provider_models.capabilities_json, excluded.capabilities_json),
                           pricing_json = COALESCE(provider_models.pricing_json, excluded.pricing_json),
                           fetched_at = MAX(provider_models.fetched_at, excluded.fetched_at)",
                    )
                    .bind(&final_name)
                    .bind(&model.id)
                    .bind(&model.display_name)
                    .bind(&model.owned_by)
                    .bind(model.context_window)
                    .bind(model.max_output_tokens)
                    .bind(&model.capabilities_json)
                    .bind(&model.pricing_json)
                    .bind(model.fetched_at)
                    .execute(&mut *tx)
                    .await?;
                }

                if chosen_oauth.is_none() {
                    chosen_oauth = sqlx::query_as(
                        "SELECT access_token, refresh_token, expires_at, token_endpoint,
                                client_id, redirect_uri, reauth_required
                         FROM provider_oauth_credentials WHERE provider_name = ?
                           AND access_token <> '' AND refresh_token <> ''",
                    )
                    .bind(&source.name)
                    .fetch_optional(&mut *tx)
                    .await?;
                }
            }

            for name in names {
                sqlx::query("UPDATE messages SET provider = ? WHERE provider = ?")
                    .bind(&final_name)
                    .bind(name)
                    .execute(&mut *tx)
                    .await?;
            }

            if let Some((access, refresh, expires, endpoint, client_id, redirect, reauth)) =
                chosen_oauth
            {
                sqlx::query(
                    "INSERT INTO provider_oauth_credentials
                     (provider_name, access_token, refresh_token, expires_at, token_endpoint,
                      client_id, redirect_uri, reauth_required)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                     ON CONFLICT(provider_name) DO UPDATE SET
                       access_token = excluded.access_token,
                       refresh_token = excluded.refresh_token,
                       expires_at = excluded.expires_at,
                       token_endpoint = excluded.token_endpoint,
                       client_id = excluded.client_id,
                       redirect_uri = excluded.redirect_uri,
                       reauth_required = excluded.reauth_required",
                )
                .bind(&final_name)
                .bind(access)
                .bind(refresh)
                .bind(expires)
                .bind(endpoint)
                .bind(client_id)
                .bind(redirect)
                .bind(reauth)
                .execute(&mut *tx)
                .await?;
            }

            for name in names {
                if name != &final_name {
                    sqlx::query("DELETE FROM providers WHERE name = ?")
                        .bind(name)
                        .execute(&mut *tx)
                        .await?;
                }
            }
            tx.commit().await?;
            log::info!(
                "DB: merged {} LLM provider rows into '{}' ({} cached models)",
                names.len(),
                final_name,
                merged_model_count
            );
        }
        Ok(())
    }

    /// Return a provider name that doesn't collide with an existing row,
    /// suffixing `_<n>` if the derived name is taken by a row outside `exempt`.
    async fn resolve_unique_provider_name(
        &self,
        desired: &str,
        exempt: &[String],
    ) -> Result<String, sqlx::Error> {
        let existing: Vec<String> = sqlx::query_scalar("SELECT name FROM providers WHERE name = ?")
            .bind(desired)
            .fetch_all(&self.pool)
            .await?;
        if existing.is_empty() || exempt.contains(&existing[0]) {
            return Ok(desired.to_string());
        }
        let mut n = 2;
        loop {
            let candidate = format!("{}_{}", desired, n);
            let taken: Vec<String> =
                sqlx::query_scalar("SELECT name FROM providers WHERE name = ?")
                    .bind(&candidate)
                    .fetch_all(&self.pool)
                    .await?;
            if taken.is_empty() || exempt.contains(&taken[0]) {
                return Ok(candidate);
            }
            n += 1;
        }
    }

    /// Load the cached model catalog for a provider. Empty if never refreshed.
    async fn get_cached_models(
        &self,
        provider_name: &str,
    ) -> Result<Vec<CachedModelInfo>, sqlx::Error> {
        let rows: Vec<CachedModelRow> = sqlx::query_as::<_, CachedModelRow>(
            "SELECT provider_name, id, display_name, owned_by, context_window,
                    max_output_tokens, capabilities_json, pricing_json, fetched_at
             FROM provider_models WHERE provider_name = ? ORDER BY id",
        )
        .bind(provider_name)
        .fetch_all(&self.read_pool)
        .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn get_cached_model(
        &self,
        provider_name: &str,
        model_id: &str,
    ) -> Result<Option<CachedModelInfo>, sqlx::Error> {
        let row: Option<CachedModelRow> = sqlx::query_as::<_, CachedModelRow>(
            "SELECT provider_name, id, display_name, owned_by, context_window,
                    max_output_tokens, capabilities_json, pricing_json, fetched_at
             FROM provider_models
             WHERE provider_name = ? AND id = ?",
        )
        .bind(provider_name)
        .bind(model_id)
        .fetch_optional(&self.read_pool)
        .await?;
        Ok(row.map(Into::into))
    }

    async fn get_all_llm_cached_models(&self) -> Result<Vec<CachedModelInfo>, sqlx::Error> {
        let rows: Vec<CachedModelRow> = sqlx::query_as::<_, CachedModelRow>(
            "SELECT pm.provider_name, pm.id, pm.display_name, pm.owned_by, pm.context_window,
                    pm.max_output_tokens, pm.capabilities_json, pm.pricing_json, pm.fetched_at
             FROM provider_models pm
             JOIN providers p ON p.name = pm.provider_name
             WHERE p.category != 'misc'
             ORDER BY pm.provider_name, pm.id",
        )
        .fetch_all(&self.read_pool)
        .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn find_llm_providers_by_model(
        &self,
        model_id: &str,
    ) -> Result<Vec<ProviderConfig>, sqlx::Error> {
        let rows: Vec<ProviderRow> = sqlx::query_as::<_, ProviderRow>(
            "SELECT p.name, p.api_url, p.api_key, p.category, p.config
             FROM providers p
             JOIN provider_models pm ON pm.provider_name = p.name
             WHERE p.category != 'misc' AND pm.id = ?
             ORDER BY p.name",
        )
        .bind(model_id)
        .fetch_all(&self.read_pool)
        .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Replace a provider's cached model catalog atomically: delete existing
    /// rows then insert the fresh batch. A refresh always supersedes the full
    /// catalog (including removals), so a wholesale replace is correct.
    ///
    /// Windows already on the rows survive a refresh that does not publish
    /// them: a learned window (the provider stated it when it refused a
    /// request) and a window the previous listing carried are both facts about
    /// the model, not about the listing that happened to omit them.
    async fn upsert_cached_models(
        &self,
        provider_name: &str,
        models: &[CachedModelInfo],
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let known_windows: Vec<(String, Option<i64>)> = sqlx::query_as(
            "SELECT id, context_window FROM provider_models WHERE provider_name = ?",
        )
        .bind(provider_name)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM provider_models WHERE provider_name = ?")
            .bind(provider_name)
            .execute(&mut *tx)
            .await?;
        for m in models {
            let caps_json = m
                .capabilities
                .as_ref()
                .and_then(|c| serde_json::to_string(c).ok());
            let pricing_json = m
                .pricing
                .as_ref()
                .and_then(|p| serde_json::to_string(p).ok());
            // A window the listing omits falls back to what was already known.
            let context_window = m.context_window.map(|v| v as i64).or_else(|| {
                known_windows
                    .iter()
                    .find(|(id, _)| id == &m.id)
                    .and_then(|(_, window)| *window)
            });
            sqlx::query(
                "INSERT INTO provider_models
                 (provider_name, id, display_name, owned_by, context_window,
                  max_output_tokens, capabilities_json, pricing_json, fetched_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(provider_name, id) DO UPDATE SET
                   display_name = excluded.display_name,
                   owned_by = excluded.owned_by,
                   context_window = excluded.context_window,
                   max_output_tokens = excluded.max_output_tokens,
                   capabilities_json = excluded.capabilities_json,
                   pricing_json = excluded.pricing_json,
                   fetched_at = excluded.fetched_at",
            )
            .bind(provider_name)
            .bind(&m.id)
            .bind(&m.display_name)
            .bind(&m.owned_by)
            .bind(context_window)
            .bind(m.max_output_tokens.map(|v| v as i64))
            .bind(&caps_json)
            .bind(&pricing_json)
            .bind(m.fetched_at)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn record_model_context_window(
        &self,
        provider_name: &str,
        model_id: &str,
        window: usize,
    ) -> Result<(), sqlx::Error> {
        // `fetched_at = 0` on a row this creates: the model's window is known,
        // but the catalog itself was never fetched, and the age that decides a
        // refresh must not start looking fresh because of it.
        sqlx::query(
            "INSERT INTO provider_models (provider_name, id, context_window, fetched_at)
             VALUES (?, ?, ?, 0)
             ON CONFLICT(provider_name, id) DO UPDATE SET context_window = excluded.context_window",
        )
        .bind(provider_name)
        .bind(model_id)
        .bind(window as i64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Age in seconds of the youngest cached row for a provider.
    /// `None` if the provider has no cached models yet.
    async fn provider_ceilings(&self) -> Result<HashMap<(String, LimitWindow), u64>, sqlx::Error> {
        let rows: Vec<(String, String, i64)> =
            sqlx::query_as("SELECT provider_name, window, tokens FROM provider_ceilings")
                .fetch_all(&self.read_pool)
                .await?;
        // SQLite has no enum type: a row written by a newer build with a window
        // this one does not know is skipped rather than failing the whole page.
        Ok(rows
            .into_iter()
            .filter_map(|(provider, window, tokens)| {
                let window = parse_window(&window)?;
                u64::try_from(tokens)
                    .ok()
                    .filter(|t| *t > 0)
                    .map(|tokens| ((provider, window), tokens))
            })
            .collect())
    }

    async fn set_provider_ceiling(
        &self,
        provider_name: &str,
        window: LimitWindow,
        tokens: Option<u64>,
    ) -> Result<(), sqlx::Error> {
        match tokens.filter(|t| *t > 0) {
            Some(tokens) => {
                sqlx::query(
                    "INSERT INTO provider_ceilings (provider_name, window, tokens)
                     VALUES (?, ?, ?)
                     ON CONFLICT(provider_name, window) DO UPDATE SET tokens = excluded.tokens",
                )
                .bind(provider_name)
                .bind(window.as_str())
                .bind(tokens as i64)
                .execute(&self.pool)
                .await?;
            }
            None => {
                sqlx::query("DELETE FROM provider_ceilings WHERE provider_name = ? AND window = ?")
                    .bind(provider_name)
                    .bind(window.as_str())
                    .execute(&self.pool)
                    .await?;
            }
        }
        Ok(())
    }

    async fn cache_age(&self, provider_name: &str) -> Result<Option<i64>, sqlx::Error> {
        let age: Option<Option<i64>> = sqlx::query_scalar(
            "SELECT CAST(strftime('%s','now') AS INTEGER) - MAX(fetched_at)
             FROM provider_models WHERE provider_name = ?",
        )
        .bind(provider_name)
        .fetch_one(&self.read_pool)
        .await?;
        Ok(age.flatten())
    }
}

/// Normalize a provider api_url for dedup grouping: lowercase, strip scheme,
/// strip trailing slash. `https://api.deepseek.com/v1` and
/// `https://api.deepseek.com/v1/` become the same key.
fn normalize_provider_url(api_url: &str) -> String {
    let trimmed = api_url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    without_scheme.trim_end_matches('/').to_lowercase()
}

/// Derive a canonical provider name from an api_url's hostname.
/// `https://api.deepseek.com/v1` -> `deepseek`
/// `https://api.xiaomimimo.com/v1` -> `mimo` (first non-"api" label)
/// `http://192.0.2.10:1234/v1` -> `192.0.2.10` (IP — no shortening)
/// `https://api.neuralwatt.com/v1` -> `neuralwatt`
fn provider_name_from_url(api_url: &str) -> String {
    let without_scheme = api_url
        .trim()
        .strip_prefix("https://")
        .or_else(|| api_url.trim().strip_prefix("http://"))
        .unwrap_or(api_url.trim());
    // hostname = up to the first '/' or ':'
    let host_port = without_scheme.split('/').next().unwrap_or(without_scheme);
    let host = host_port.split(':').next().unwrap_or(host_port);
    // IP literal — return as-is.
    if host.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return host.to_string();
    }
    let labels: Vec<&str> = host.split('.').collect();
    // Drop a leading "api" label and take the first meaningful label.
    labels
        .iter()
        .find(|label| !label.is_empty() && **label != "api")
        .map(|s| s.to_string())
        .unwrap_or_else(|| "provider".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use tempfile::TempDir;

    async fn test_db() -> (Database, TempDir) {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("test.db");
        let db = Database::open(&db_path).await.unwrap();
        (db, dir)
    }

    /// A ceiling is stored per provider and window, overwritten in place, and
    /// removed by clearing it — the page's Save and Clear both hit this path.
    #[tokio::test]
    async fn ceilings_round_trip_per_window() {
        let (db, _dir) = test_db().await;
        let p = ri_sdk::config::ProviderConfig::new("test", "http://test", Some("sk-key".into()));
        db.upsert_provider(&p).await.unwrap();

        assert!(db.provider_ceilings().await.unwrap().is_empty());

        db.set_provider_ceiling("test", LimitWindow::FiveHour, Some(1_000))
            .await
            .unwrap();
        db.set_provider_ceiling("test", LimitWindow::Weekly, Some(9_000))
            .await
            .unwrap();
        let stored = db.provider_ceilings().await.unwrap();
        assert_eq!(stored[&("test".to_string(), LimitWindow::FiveHour)], 1_000);
        assert_eq!(stored[&("test".to_string(), LimitWindow::Weekly)], 9_000);

        // Saving again replaces rather than duplicating.
        db.set_provider_ceiling("test", LimitWindow::FiveHour, Some(2_500))
            .await
            .unwrap();
        let stored = db.provider_ceilings().await.unwrap();
        assert_eq!(stored.len(), 2);
        assert_eq!(stored[&("test".to_string(), LimitWindow::FiveHour)], 2_500);

        // Zero and None both clear: a ceiling of nothing is not a ceiling.
        db.set_provider_ceiling("test", LimitWindow::FiveHour, None)
            .await
            .unwrap();
        db.set_provider_ceiling("test", LimitWindow::Weekly, Some(0))
            .await
            .unwrap();
        assert!(db.provider_ceilings().await.unwrap().is_empty());
    }

    /// Deleting a provider takes its ceilings with it, so a re-created provider
    /// of the same name does not inherit a stale ceiling.
    #[tokio::test]
    async fn ceilings_do_not_outlive_their_provider() {
        let (db, _dir) = test_db().await;
        let p = ri_sdk::config::ProviderConfig::new("test", "http://test", Some("sk-key".into()));
        db.upsert_provider(&p).await.unwrap();
        db.set_provider_ceiling("test", LimitWindow::FiveHour, Some(1_000))
            .await
            .unwrap();
        db.delete_provider("test").await.unwrap();
        assert!(db.provider_ceilings().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_providers_crud() {
        let (db, _dir) = test_db().await;
        let p = ri_sdk::config::ProviderConfig::new("test", "http://test", Some("sk-key".into()));
        db.upsert_provider(&p).await.unwrap();
        let providers = db.get_providers().await.unwrap();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].name, "test");
        db.delete_provider("test").await.unwrap();
        assert_eq!(db.get_providers().await.unwrap().len(), 0);
    }

    #[tokio::test]
    async fn test_provider_upsert_replaces_existing() {
        let (db, _dir) = test_db().await;
        let p1 = ri_sdk::config::ProviderConfig::new("up", "http://old", None);
        db.upsert_provider(&p1).await.unwrap();
        let p2 = ri_sdk::config::ProviderConfig::new("up", "http://new", Some("k".into()));
        db.upsert_provider(&p2).await.unwrap();
        let providers = db.get_providers().await.unwrap();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].api_url, "http://new");
        assert_eq!(providers[0].api_key, Some("k".into()));
    }

    #[tokio::test]
    async fn provider_patch_preserves_credentials_and_catalog_until_explicit_clear() {
        let (db, _dir) = test_db().await;
        let provider = ri_sdk::config::ProviderConfig::new(
            "patchable",
            "https://api.example.test/v1",
            Some("sentinel-key".into()),
        );
        db.create_provider(&provider, None).await.unwrap();
        db.upsert_cached_models(
            "patchable",
            &[ri_sdk::CachedModelInfo {
                provider_name: "patchable".into(),
                id: "model-a".into(),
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

        let updated = db
            .update_provider(
                "patchable",
                &ProviderUpdate {
                    api_url: Some("https://new.example.test/v1".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.api_key.as_deref(), Some("sentinel-key"));
        assert_eq!(db.get_cached_models("patchable").await.unwrap().len(), 1);

        db.update_provider(
            "patchable",
            &ProviderUpdate {
                credential: CredentialUpdate::Clear,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(db
            .get_provider("patchable")
            .await
            .unwrap()
            .unwrap()
            .api_key
            .is_none());
        assert_eq!(db.get_cached_models("patchable").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn provider_rename_moves_catalog_and_rejects_collisions_atomically() {
        let (db, _dir) = test_db().await;
        for name in ["old-name", "taken"] {
            db.create_provider(
                &ri_sdk::config::ProviderConfig::new(
                    name,
                    format!("https://{name}.example.test/v1"),
                    Some("key".into()),
                ),
                None,
            )
            .await
            .unwrap();
        }
        db.upsert_cached_models(
            "old-name",
            &[ri_sdk::CachedModelInfo {
                provider_name: "old-name".into(),
                id: "model-a".into(),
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

        let error = db
            .update_provider(
                "old-name",
                &ProviderUpdate {
                    new_name: Some("taken".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(error, ProviderRepositoryError::DuplicateName(_)));
        assert_eq!(db.get_cached_models("old-name").await.unwrap().len(), 1);

        db.update_provider(
            "old-name",
            &ProviderUpdate {
                new_name: Some("new-name".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(db.get_provider("old-name").await.unwrap().is_none());
        assert_eq!(db.get_cached_models("new-name").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn provider_summary_redacts_api_keys() {
        let (db, _dir) = test_db().await;
        db.create_provider(
            &ri_sdk::config::ProviderConfig::new(
                "redacted",
                "https://api.example.test/v1",
                Some("do-not-send".into()),
            ),
            None,
        )
        .await
        .unwrap();
        let json = serde_json::to_string(&db.get_provider_summaries().await.unwrap()).unwrap();
        assert!(!json.contains("do-not-send"));
        assert!(!json.contains("has_credential"));
    }

    #[tokio::test]
    async fn oauth_credential_metadata_persists_in_separate_table() {
        let (db, _dir) = test_db().await;
        let provider =
            ri_sdk::config::ProviderConfig::new("supergrok", "https://api.x.ai/v1", None);
        let oauth = OAuthCredentialPayload {
            access_token: "access-token".into(),
            refresh_token: "refresh-token".into(),
            expires_at: 2_000_000_000,
            token_endpoint: "https://auth.x.ai/oauth2/token".into(),
            client_id: "desktop-client".into(),
            redirect_uri: "http://127.0.0.1:1455/callback".into(),
        };

        db.create_provider(&provider, Some(&oauth)).await.unwrap();

        let row: (String, String, i64, String, String, String) = sqlx::query_as(
            "SELECT access_token, refresh_token, expires_at, token_endpoint,
                    client_id, redirect_uri
             FROM provider_oauth_credentials WHERE provider_name = ?",
        )
        .bind("supergrok")
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(row.0, "access-token");
        assert_eq!(row.1, "refresh-token");
        assert_eq!(row.2, 2_000_000_000);
        assert_eq!(row.3, "https://auth.x.ai/oauth2/token");
        assert_eq!(row.4, "desktop-client");
        assert_eq!(row.5, "http://127.0.0.1:1455/callback");

        let summary = db.get_provider_summaries().await.unwrap().remove(0);
        assert!(summary.has_credential());
        assert_eq!(summary.credential_kind, ProviderCredentialKind::OAuth);
        let summary_json = serde_json::to_string(&summary).unwrap();
        assert!(!summary_json.contains("access-token"));
        assert!(!summary_json.contains("refresh-token"));
    }

    #[tokio::test]
    async fn test_resolve_provider() {
        let (db, _dir) = test_db().await;
        let p = ri_sdk::config::ProviderConfig::new("resolved", "http://r", None);
        db.upsert_provider(&p).await.unwrap();
        let found = db.resolve_provider("resolved").await;
        assert!(found.is_some());
        assert_eq!(found.unwrap().api_url, "http://r");
        assert!(db.resolve_provider("missing").await.is_none());
    }

    #[tokio::test]
    async fn test_cached_models_crud_and_age() {
        let (db, _dir) = test_db().await;
        let p = ri_sdk::config::ProviderConfig::new(
            "neuralwatt",
            "https://api.neuralwatt.com/v1",
            Some("sk-x".into()),
        );
        db.upsert_provider(&p).await.unwrap();

        assert!(db.get_cached_models("neuralwatt").await.unwrap().is_empty());
        assert_eq!(db.cache_age("neuralwatt").await.unwrap(), None);

        let now = 1_700_000_000i64;
        let models = vec![
            ri_sdk::CachedModelInfo {
                provider_name: "neuralwatt".to_string(),
                id: "glm-5.2".to_string(),
                display_name: Some("GLM 5.2".to_string()),
                owned_by: Some("neuralwatt".to_string()),
                context_window: Some(1_048_576),
                max_output_tokens: Some(16_384),
                capabilities: Some(ri_sdk::ModelCapabilities {
                    tools: true,
                    vision: false,
                    reasoning: true,
                    json_mode: true,
                    streaming: true,
                }),
                pricing: None,
                fetched_at: now,
            },
            ri_sdk::CachedModelInfo {
                provider_name: "neuralwatt".to_string(),
                id: "glm-5.2-fast".to_string(),
                display_name: None,
                owned_by: Some("neuralwatt".to_string()),
                context_window: Some(1_048_576),
                max_output_tokens: None,
                capabilities: None,
                pricing: None,
                fetched_at: now - 10,
            },
        ];
        db.upsert_cached_models("neuralwatt", &models)
            .await
            .unwrap();

        let cached = db.get_cached_models("neuralwatt").await.unwrap();
        assert_eq!(cached.len(), 2);
        assert_eq!(cached[0].id, "glm-5.2");
        assert_eq!(cached[0].context_window, Some(1_048_576));
        assert_eq!(cached[0].display_name.as_deref(), Some("GLM 5.2"));
        let caps = cached[0].capabilities.expect("capabilities");
        assert!(caps.tools && caps.reasoning && caps.json_mode && caps.streaming);
        assert!(!caps.vision);

        let age = db.cache_age("neuralwatt").await.unwrap().expect("age");
        assert!(age >= 0);

        let refreshed = vec![ri_sdk::CachedModelInfo {
            provider_name: "neuralwatt".to_string(),
            id: "only-model".to_string(),
            display_name: None,
            owned_by: None,
            context_window: None,
            max_output_tokens: None,
            capabilities: None,
            pricing: None,
            fetched_at: now + 1000,
        }];
        db.upsert_cached_models("neuralwatt", &refreshed)
            .await
            .unwrap();
        let after = db.get_cached_models("neuralwatt").await.unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, "only-model");

        db.delete_provider("neuralwatt").await.unwrap();
        assert!(db.get_cached_models("neuralwatt").await.unwrap().is_empty());
    }

    /// The window a provider states when it refuses a request as too long is a
    /// fact about the model, so it outlives both the turn that learned it and a
    /// catalog refresh that does not publish it.
    #[tokio::test]
    async fn a_learned_context_window_survives_refreshes_that_omit_it() {
        let (db, _dir) = test_db().await;
        let p = ri_sdk::config::ProviderConfig::new(
            "local-vllm",
            "http://127.0.0.1:8000/v1",
            Some("sk-x".into()),
        );
        db.upsert_provider(&p).await.unwrap();

        // A listing that publishes no window: this is what left the model
        // unbounded until the provider rejected a 3.7M-token request.
        let listing = vec![ri_sdk::CachedModelInfo {
            provider_name: "local-vllm".to_string(),
            id: "big-model".to_string(),
            display_name: None,
            owned_by: None,
            context_window: None,
            max_output_tokens: None,
            capabilities: None,
            pricing: None,
            fetched_at: 1_700_000_000,
        }];
        db.upsert_cached_models("local-vllm", &listing)
            .await
            .unwrap();
        assert_eq!(
            db.get_cached_models("local-vllm").await.unwrap()[0].context_window,
            None
        );

        db.record_model_context_window("local-vllm", "big-model", 1_048_576)
            .await
            .unwrap();
        let stored = db.get_cached_models("local-vllm").await.unwrap();
        assert_eq!(stored[0].context_window, Some(1_048_576));
        assert_eq!(
            db.get_cached_model("local-vllm", "big-model")
                .await
                .unwrap()
                .unwrap()
                .context_window,
            Some(1_048_576)
        );

        // A refresh that still omits the window must not forget what the
        // provider itself said.
        let refreshed = vec![ri_sdk::CachedModelInfo {
            fetched_at: 1_700_000_100,
            ..listing[0].clone()
        }];
        db.upsert_cached_models("local-vllm", &refreshed)
            .await
            .unwrap();
        assert_eq!(
            db.get_cached_models("local-vllm").await.unwrap()[0].context_window,
            Some(1_048_576),
            "the learned window survives a listing that omits it"
        );

        // A window the provider does publish wins over the learned one.
        let published = vec![ri_sdk::CachedModelInfo {
            context_window: Some(2_097_152),
            fetched_at: 1_700_000_200,
            ..listing[0].clone()
        }];
        db.upsert_cached_models("local-vllm", &published)
            .await
            .unwrap();
        assert_eq!(
            db.get_cached_models("local-vllm").await.unwrap()[0].context_window,
            Some(2_097_152)
        );
    }

    /// A model the catalog never listed still gets a row, so the learned window
    /// is reachable — and that row must not make the whole catalog look fresh.
    #[tokio::test]
    async fn learning_a_window_for_an_unlisted_model_does_not_fake_a_refresh() {
        let (db, _dir) = test_db().await;
        let p = ri_sdk::config::ProviderConfig::new(
            "local-vllm",
            "http://127.0.0.1:8000/v1",
            Some("sk-x".into()),
        );
        db.upsert_provider(&p).await.unwrap();
        assert_eq!(db.cache_age("local-vllm").await.unwrap(), None);

        db.record_model_context_window("local-vllm", "unlisted", 32_768)
            .await
            .unwrap();

        let stored = db.get_cached_models("local-vllm").await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].id, "unlisted");
        assert_eq!(stored[0].context_window, Some(32_768));
        let age = db.cache_age("local-vllm").await.unwrap().expect("age");
        assert!(
            age > 60,
            "a learned window is not a catalog fetch: the refresh must still happen ({age})"
        );

        // Learning the same model again replaces the number rather than adding
        // a row.
        db.record_model_context_window("local-vllm", "unlisted", 65_536)
            .await
            .unwrap();
        let stored = db.get_cached_models("local-vllm").await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].context_window, Some(65_536));
    }

    #[tokio::test]
    async fn test_legacy_provider_migration_classifies_and_preserves_config() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("legacy.db");
        {
            let opts = SqliteConnectOptions::new()
                .filename(&db_path)
                .create_if_missing(true)
                .foreign_keys(true);
            let pool = SqlitePoolOptions::new().connect_with(opts).await.unwrap();
            sqlx::query(
                "CREATE TABLE providers (
                    name    TEXT PRIMARY KEY,
                    api_url TEXT NOT NULL DEFAULT '',
                    api_key TEXT,
                    category TEXT NOT NULL DEFAULT 'llm',
                    config  TEXT
                )",
            )
            .execute(&pool)
            .await
            .unwrap();
            // LLM provider (api_url has /v1).
            sqlx::query(
                "INSERT INTO providers (name, api_url, api_key, category) VALUES ('neuralwatt', 'https://api.neuralwatt.com/v1', 'sk-k', 'llm')",
            ).execute(&pool).await.unwrap();
            // Misc provider (api_url has /jmap/api/, no /v1).
            sqlx::query(
                "INSERT INTO providers (name, api_url, api_key, category, config) VALUES ('fastmail', 'https://api.fastmail.com/jmap/api/', 'sk-fm', 'misc', 'user@example.com')",
            ).execute(&pool).await.unwrap();
            // GitHub Misc provider with empty category defaulting to 'llm'.
            sqlx::query(
                "INSERT INTO providers (name, api_url, api_key, category) VALUES ('github', 'https://api.github.com', '', 'llm')",
            ).execute(&pool).await.unwrap();
        }

        let db = Database::open(&db_path).await.unwrap();

        let providers = db.get_providers().await.unwrap();
        assert_eq!(providers.len(), 3);

        let llm = providers.iter().find(|p| p.name == "neuralwatt").unwrap();
        assert_eq!(llm.category, ri_sdk::ProviderCategory::Llm);
        assert!(llm.config.is_none(), "LLM provider has no misc config");

        let misc_fm = providers.iter().find(|p| p.name == "fastmail").unwrap();
        assert_eq!(misc_fm.category, ri_sdk::ProviderCategory::Misc);
        assert_eq!(misc_fm.config.as_deref(), Some("user@example.com"));

        let misc_gh = providers.iter().find(|p| p.name == "github").unwrap();
        assert_eq!(misc_gh.category, ri_sdk::ProviderCategory::Llm);
        assert!(misc_gh.config.is_none());

        drop(db);
        let db2 = Database::open(&db_path).await.unwrap();
        assert_eq!(db2.get_providers().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn test_duplicate_llm_providers_by_url_are_merged() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("dup.db");
        // Create providers with the modern schema (category column) so the
        // merge logic can query by category.
        {
            let opts = SqliteConnectOptions::new()
                .filename(&db_path)
                .create_if_missing(true)
                .foreign_keys(true);
            let pool = SqlitePoolOptions::new().connect_with(opts).await.unwrap();
            sqlx::query(
                "CREATE TABLE providers (
                    name    TEXT PRIMARY KEY,
                    api_url TEXT NOT NULL DEFAULT '',
                    api_key TEXT,
                    category TEXT NOT NULL DEFAULT 'llm',
                    config  TEXT
                )",
            )
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO providers (name, api_url, api_key, category) VALUES ('deepseek-flash', 'https://api.deepseek.com/v1', 'sk-d', 'llm')",
            ).execute(&pool).await.unwrap();
            sqlx::query(
                "INSERT INTO providers (name, api_url, api_key, category) VALUES ('deepseek-pro', 'https://api.deepseek.com/v1', 'sk-d2', 'llm')",
            ).execute(&pool).await.unwrap();
        }

        let db = Database::open(&db_path).await.unwrap();
        let providers = db.get_providers().await.unwrap();
        assert_eq!(
            providers.len(),
            1,
            "duplicate LLM rows should merge: {:?}",
            providers
        );
        let p = &providers[0];
        assert_eq!(
            p.name, "deepseek",
            "name should derive from hostname api.deepseek.com"
        );
        assert_eq!(p.api_url, "https://api.deepseek.com/v1");
        assert_eq!(p.category, ri_sdk::ProviderCategory::Llm);

        // Model preferences are now profile-scoped, not stored per-provider.
        // After merge the provider is usable with any profile.

        drop(db);
        let db2 = Database::open(&db_path).await.unwrap();
        assert_eq!(db2.get_providers().await.unwrap().len(), 1);
    }
}
