//! Provider dispatch handlers — transactional CRUD and model catalog refresh.

use super::super::db::provider::{ProviderRepositoryError, ProviderUpdate, ProvidersRepository};
use super::super::helpers::*;
use super::super::types::ActiveModelState;
use super::session::DispatchCtx;
use ri_sdk::{
    config::{ProviderCategory, ProviderConfig},
    protocol::{client::OAuthCredentialPayload, ErrorCode, ServerMessage},
};

async fn send_provider_list(ctx: &DispatchCtx<'_>) {
    match ctx.db.get_provider_summaries().await {
        Ok(providers) => {
            let _ = ctx.tx.send(ServerMessage::ProvidersList { providers });
        }
        Err(_) => {
            let _ = ctx.tx.send(ServerMessage::error(
                ErrorCode::ProviderError,
                "Failed to load provider configuration.".to_string(),
            ));
        }
    }
}

fn send_provider_error(ctx: &DispatchCtx<'_>, error: impl Into<String>) {
    let _ = ctx
        .tx
        .send(ServerMessage::error(ErrorCode::ProviderError, error.into()));
}

pub(crate) async fn handle_get_providers(ctx: &DispatchCtx<'_>) {
    send_provider_list(ctx).await;
}

pub(crate) async fn handle_add_provider(
    ctx: &DispatchCtx<'_>,
    name: String,
    api_url: String,
    api_key: Option<String>,
    category: ProviderCategory,
    config: Option<String>,
    oauth: Option<OAuthCredentialPayload>,
) {
    let provider = ProviderConfig {
        name: name.clone(),
        api_url,
        api_key,
        category,
        config,
    };
    if let Err(error) = ctx.db.create_provider(&provider, oauth.as_ref()).await {
        send_provider_error(ctx, provider_error_message(error));
        return;
    }

    // The acknowledgement is emitted only after the transaction commits.
    let _ = ctx
        .tx
        .send(ServerMessage::ProviderAdded { name: name.clone() });
    send_provider_list(ctx).await;

    // Auto-refresh LLM catalogs so a newly-created provider is usable right
    // away. A refresh failure never removes the committed provider.
    if category != ProviderCategory::Llm {
        return;
    }
    let (cached, refresh_err) =
        get_cached_models_with_refresh(ctx.db, ctx.http_client, &provider, true, None).await;
    let models: Vec<_> = cached.iter().map(cached_to_summary).collect();
    let _ = ctx.tx.send(ServerMessage::ProviderModelsRefreshed {
        provider_name: name,
        models,
    });
    if refresh_err.is_some() {
        send_provider_error(
            ctx,
            "Provider catalog refresh failed; the provider was saved.",
        );
    }
}

pub(crate) async fn handle_refresh_models(
    ctx: &DispatchCtx<'_>,
    active_model: &ActiveModelState,
    provider_name: Option<String>,
) {
    let target_name = provider_name.unwrap_or_else(|| active_model.provider.clone());
    match ctx.db.get_provider(&target_name).await {
        Ok(Some(provider)) => {
            if provider.category != ProviderCategory::Llm {
                send_provider_error(ctx, "Only LLM providers have model catalogs.");
                return;
            }
            let (cached, refresh_err) =
                get_cached_models_with_refresh(ctx.db, ctx.http_client, &provider, true, None)
                    .await;
            let models: Vec<_> = cached.iter().map(cached_to_summary).collect();
            let _ = ctx.tx.send(ServerMessage::ProviderModelsRefreshed {
                provider_name: target_name,
                models,
            });
            if refresh_err.is_some() {
                send_provider_error(
                    ctx,
                    "Provider catalog refresh failed; cached models were kept.",
                );
            }
        }
        Ok(None) => send_provider_error(
            ctx,
            format!("Provider '{}' is not configured.", target_name),
        ),
        Err(_) => send_provider_error(ctx, "Failed to load provider configuration."),
    }
}

pub(crate) async fn handle_update_provider(
    ctx: &DispatchCtx<'_>,
    active_model: &mut ActiveModelState,
    name: String,
    update: ProviderUpdate,
) {
    let refresh_catalog = update.api_url.is_some() || update.credential.is_change();

    let updated = match ctx.db.update_provider(&name, &update).await {
        Ok(provider) => provider,
        Err(error) => {
            send_provider_error(ctx, provider_error_message(error));
            return;
        }
    };

    if active_model.provider == name {
        active_model.provider = updated.name.clone();
        active_model.api_url = updated.api_url.clone();
        active_model.api_key = crate::server::credentials::stored_bearer(
            ctx.db.as_ref(),
            &updated.name,
            updated.api_key.as_deref(),
        )
        .await
        .unwrap_or(None);
    }

    // Keep in-memory session model records aligned with a committed rename.
    if updated.name != name {
        let sessions = ctx.sessions.read().await;
        for session in sessions.values() {
            session.replace_provider_name(&name, &updated.name).await;
        }
    }

    let _ = ctx.tx.send(ServerMessage::ProviderAdded {
        name: updated.name.clone(),
    });
    send_provider_list(ctx).await;

    if updated.category != ProviderCategory::Llm {
        return;
    }
    let (cached, refresh_err) =
        get_cached_models_with_refresh(ctx.db, ctx.http_client, &updated, refresh_catalog, None)
            .await;
    let models: Vec<_> = cached.iter().map(cached_to_summary).collect();
    let _ = ctx.tx.send(ServerMessage::ProviderModelsRefreshed {
        provider_name: updated.name,
        models,
    });
    if refresh_err.is_some() {
        send_provider_error(
            ctx,
            "Provider catalog refresh failed; cached models were kept.",
        );
    }
}

pub(crate) async fn handle_remove_provider(ctx: &DispatchCtx<'_>, name: String) {
    match ctx.db.delete_provider(&name).await {
        Ok(()) => {
            let _ = ctx.tx.send(ServerMessage::ProviderRemoved { name });
            send_provider_list(ctx).await;
        }
        Err(error) => send_provider_error(ctx, provider_error_message(error)),
    }
}

fn provider_error_message(error: ProviderRepositoryError) -> String {
    error.to_string()
}
