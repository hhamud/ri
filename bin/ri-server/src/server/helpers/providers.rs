use crate::server::db::provider::ProvidersRepository;

use super::super::db::Database;
use ri_sdk::config::ProviderConfig;
use ri_sdk::protocol::ModelSummaryData;

#[derive(Debug, thiserror::Error)]
pub(crate) enum ProviderResolutionError {
    #[error("Failed to read provider configuration.")]
    ReadConfiguration,
    #[error("Failed to read provider model catalog.")]
    ReadCatalog,
    #[error("provider '{provider}' is not an LLM provider")]
    NotLlmProvider { provider: String },
    #[error("legacy session model '{model}' matches multiple providers")]
    AmbiguousModel { model: String },
    #[error("provider '{provider}' is not configured")]
    ProviderNotConfigured { provider: String },
    #[error("no unambiguous provider is configured for model '{model}'")]
    NoProviderForModel { model: String },
}

pub(crate) async fn find_provider_by_model(
    db: &Database,
    model_id: &str,
) -> Option<ProviderConfig> {
    let mut matches = db.find_llm_providers_by_model(model_id).await.ok()?;
    (matches.len() == 1).then(|| matches.remove(0))
}

pub(crate) async fn resolve_session_provider(
    db: &Database,
    provider_name: &str,
    model_id: &str,
) -> Result<Option<ProviderConfig>, ProviderResolutionError> {
    if !provider_name.trim().is_empty() {
        let provider = db
            .get_provider(provider_name)
            .await
            .map_err(|_| ProviderResolutionError::ReadConfiguration);
        let provider = provider?;
        if provider
            .as_ref()
            .is_some_and(|provider| provider.category != ri_sdk::ProviderCategory::Llm)
        {
            return Err(ProviderResolutionError::NotLlmProvider {
                provider: provider_name.to_string(),
            });
        }
        if provider.is_some() || provider_name != "local-openai-compatible" {
            return Ok(provider);
        }
    }

    let mut matches = db
        .find_llm_providers_by_model(model_id)
        .await
        .map_err(|_| ProviderResolutionError::ReadCatalog)?;
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.pop()),
        _ => Err(ProviderResolutionError::AmbiguousModel {
            model: model_id.to_string(),
        }),
    }
}

pub(crate) async fn cached_model_supports_vision_for_provider(
    db: &Database,
    provider_name: &str,
    model_id: &str,
) -> Option<bool> {
    db.get_cached_model(provider_name, model_id)
        .await
        .ok()??
        .capabilities
        .map(|caps| caps.vision)
}

pub(crate) async fn select_configured_model(
    db: &Database,
    active_model: &mut super::super::types::ActiveModelState,
    model_id: &str,
) -> Result<(), ProviderResolutionError> {
    select_configured_model_for_provider(db, active_model, model_id, None).await
}

pub(crate) async fn select_configured_model_for_provider(
    db: &Database,
    active_model: &mut super::super::types::ActiveModelState,
    model_id: &str,
    provider_name: Option<&str>,
) -> Result<(), ProviderResolutionError> {
    active_model.model_id = model_id.to_string();
    let provider = if let Some(provider_name) = provider_name.filter(|name| !name.trim().is_empty())
    {
        db.get_provider(provider_name)
            .await
            .map_err(|_| ProviderResolutionError::ReadConfiguration)?
            .ok_or_else(|| ProviderResolutionError::ProviderNotConfigured {
                provider: provider_name.to_string(),
            })?
    } else if let Some(current) =
        resolve_session_provider(db, &active_model.provider, model_id).await?
    {
        current
    } else {
        find_provider_by_model(db, model_id).await.ok_or_else(|| {
            ProviderResolutionError::NoProviderForModel {
                model: model_id.to_string(),
            }
        })?
    };
    if provider.category != ri_sdk::ProviderCategory::Llm {
        return Err(ProviderResolutionError::NotLlmProvider {
            provider: provider.name.clone(),
        });
    }
    {
        active_model.api_url = provider.api_url.clone();
        active_model.api_key = crate::server::credentials::stored_bearer(
            db,
            &provider.name,
            provider.api_key.as_deref(),
        )
        .await
        .map_err(|_| ProviderResolutionError::ReadConfiguration)?;
        active_model.provider = provider.name.clone();
    }
    if let Some(vision) =
        cached_model_supports_vision_for_provider(db, &provider.name, model_id).await
    {
        active_model.supports_vision = vision;
    }
    Ok(())
}

pub(crate) fn cached_to_summary(m: &ri_sdk::CachedModelInfo) -> ModelSummaryData {
    ModelSummaryData {
        id: m.id.clone(),
        provider: m.provider_name.clone(),
        owned_by: m.owned_by.clone(),
        context_window: m.context_window,
        max_tokens: m.max_output_tokens,
        capabilities: m.capabilities,
    }
}
