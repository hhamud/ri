//! Model and profile dispatch handlers — model selection, thinking level,
//! token/temperature settings, agent/profile switching, and model listing.

use ri_session::SessionManager;
use super::super::db::provider::ProvidersRepository;
use super::super::helpers::*;
use super::super::types::{ActiveModelState, ActiveProfileState};
use super::session::DispatchCtx;
use ri_sdk::{
    config::ProviderCategory,
    protocol::{ErrorCode, ServerMessage},
};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Model listing
// ---------------------------------------------------------------------------

pub(crate) async fn handle_get_models(
    ctx: &DispatchCtx<'_>,
    active_model: &mut ActiveModelState,
    api_key: &Option<String>,
) {
    // Resolve the provider we should talk to. Prefer the name already
    // on the active model; if it's the generic "local-openai-compatible"
    // placeholder (or any other unmatched label), fall back to matching
    // the active URL against configured providers. This keeps the picker
    // correctly labeled when the active model came from [model] config
    // rather than a session/provider selection.
    let maybe_provider = if let Some(p) = ctx.db.resolve_provider(&active_model.provider).await {
        Some(p)
    } else {
        ctx.db.get_providers().await.ok().and_then(|providers| {
            providers.into_iter().find(|p| {
                p.category == ProviderCategory::Llm
                    && p.api_url.trim_end_matches('/') == active_model.api_url.trim_end_matches('/')
            })
        })
    };

    match maybe_provider {
        Some(p) => {
            // Keep the active model label in sync with the resolved provider.
            if active_model.provider != p.name {
                active_model.provider = p.name.clone();
            }

            // Serve the cached catalog for *every* LLM provider so the
            // model picker shows all configured endpoints, not just the
            // active one. Replace any stale entries per provider.
            let mut all_models: Vec<ri_sdk::protocol::ModelSummaryData> = ctx
                .db
                .get_all_llm_cached_models()
                .await
                .unwrap_or_default()
                .iter()
                .map(cached_to_summary)
                .collect();

            // If the active provider has no cached models yet, refresh it
            // once so the current endpoint isn't empty on first open.
            let active_cached_count = all_models.iter().filter(|m| m.provider == p.name).count();
            let (models, refresh_err) = if active_cached_count == 0 {
                let (refreshed, err) =
                    get_cached_models_with_refresh(ctx.db, ctx.http_client, &p, false, None).await;
                all_models.retain(|m| m.provider != p.name);
                all_models.extend(refreshed.iter().map(cached_to_summary));
                (all_models, err)
            } else {
                (all_models, None)
            };

            let _ = ctx.tx.send(ServerMessage::models_list(
                models,
                active_model.model_id.clone(),
            ));
            if let Some(err) = refresh_err {
                let _ = ctx.tx.send(ServerMessage::error(
                    ErrorCode::InternalError,
                    format!("Failed to refresh models for {}: {}", p.name, err),
                ));
            }
        }
        None => {
            // No persisted provider matched the active label or URL.
            // Before falling back to a live fetch, load cached catalogs
            // for ALL configured LLM providers so the model picker still
            // shows every endpoint — not just the unresolvable active one.
            let all_models: Vec<ri_sdk::protocol::ModelSummaryData> = ctx
                .db
                .get_all_llm_cached_models()
                .await
                .unwrap_or_default()
                .iter()
                .map(cached_to_summary)
                .collect();

            if !all_models.is_empty() {
                // We have cached catalogs — serve those. The live fetch
                // against the unresolvable URL would just fail anyway.
                let _ = ctx.tx.send(ServerMessage::models_list(
                    all_models,
                    active_model.model_id.clone(),
                ));
            } else {
                // No cached catalogs either — fall back to a live fetch
                // against the active URL (legacy/local path).
                match fetch_available_models(
                    &active_model.api_url,
                    api_key.as_deref(),
                    active_model,
                )
                .await
                {
                    Ok(models) => {
                        let _ = ctx.tx.send(ServerMessage::models_list(
                            models,
                            active_model.model_id.clone(),
                        ));
                    }
                    Err(e) => {
                        log::warn!(
                            "Local model list unavailable for {}: {e}",
                            active_model.api_url
                        );
                        let _ = ctx.tx.send(ServerMessage::models_list(
                            vec![],
                            active_model.model_id.clone(),
                        ));
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Model selection
// ---------------------------------------------------------------------------

pub(crate) async fn handle_set_model(
    ctx: &DispatchCtx<'_>,
    current_session: &mut Option<Arc<SessionManager>>,
    active_model: &mut ActiveModelState,
    model_id: String,
    provider_name: Option<String>,
) {
    if let Err(error) = select_configured_model_for_provider(
        ctx.db.as_ref(),
        active_model,
        &model_id,
        provider_name.as_deref(),
    )
    .await
    {
        let _ = ctx.tx.send(ServerMessage::error(
            ErrorCode::ProviderError,
            error.to_string(),
        ));
        return;
    }
    if let Some(session) = current_session.as_ref() {
        if let Err(error) = persist_active_model(session, active_model).await {
            let _ = ctx.tx.send(ServerMessage::error(
                ErrorCode::InternalError,
                format!("Failed to persist session configuration: {error}"),
            ));
            return;
        }
    }
    let _ = ctx.tx.send(ServerMessage::model_changed(
        active_model.provider.clone(),
        model_id,
    ));
}

// ---------------------------------------------------------------------------
// Thinking level
// ---------------------------------------------------------------------------

pub(crate) async fn handle_set_thinking_level(
    ctx: &DispatchCtx<'_>,
    current_session: &mut Option<Arc<SessionManager>>,
    active_model: &ActiveModelState,
    active_profile: &ActiveProfileState,
    level: &str,
) {
    let _ = active_profile;
    if let Some(ref session) = current_session {
        if let Err(error) = session.append_thinking_level_change(level).await {
            let _ = ctx.tx.send(ServerMessage::error(
                ErrorCode::InternalError,
                format!("Failed to persist thinking level: {error}"),
            ));
            return;
        }
        let _ = ctx.tx.send(ServerMessage::authenticated_with_thinking(
            session.get_session_id().to_string(),
            &active_model.model_id,
            level,
            None,
            false,
        ));
    }
}

// ---------------------------------------------------------------------------
// Max tokens
// ---------------------------------------------------------------------------

pub(crate) async fn handle_set_max_tokens(
    ctx: &DispatchCtx<'_>,
    current_session: &mut Option<Arc<SessionManager>>,
    active_model: &mut ActiveModelState,
    max_tokens: u32,
) {
    active_model.max_tokens = max_tokens;
    if let Some(session) = current_session.as_ref() {
        if let Err(error) = persist_active_model(session, active_model).await {
            let _ = ctx.tx.send(ServerMessage::error(
                ErrorCode::InternalError,
                format!("Failed to persist session configuration: {error}"),
            ));
        }
    }
}

// ---------------------------------------------------------------------------
// Temperature
// ---------------------------------------------------------------------------

pub(crate) async fn handle_set_temperature(
    ctx: &DispatchCtx<'_>,
    current_session: &mut Option<Arc<SessionManager>>,
    active_model: &mut ActiveModelState,
    temperature: f64,
) {
    active_model.temperature = temperature;
    if let Some(session) = current_session.as_ref() {
        if let Err(error) = persist_active_model(session, active_model).await {
            let _ = ctx.tx.send(ServerMessage::error(
                ErrorCode::InternalError,
                format!("Failed to persist session configuration: {error}"),
            ));
        }
    }
}
