//! Auth dispatch handlers — session authentication and attachment.

use ri_session::SessionManager;
use super::super::db::session::SessionRepository;
use super::super::helpers::*;
use super::super::session_engine::{self, SessionEngineHandle};
use super::super::subscribe_to_session;
use super::super::types::{ActiveModelState, ActiveProfileState};
use super::session::DispatchCtx;
use ri_sdk::{
    protocol::{ErrorCode, ServerMessage},
};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};

pub(crate) async fn handle_authenticate(ctx: &DispatchCtx<'_>) {
    let _ = ctx.tx.send(ServerMessage::error(
        ErrorCode::InvalidMessage,
        "Authentication is handled during the HTTP/WebSocket upgrade; use attach_session or new_session to select a conversation.".to_string(),
    ));
}

#[allow(clippy::type_complexity)]
pub(crate) async fn handle_attach_session(
    ctx: &DispatchCtx<'_>,
    current_session: &mut Option<Arc<SessionManager>>,
    active_model: &mut ActiveModelState,
    active_profile: &mut ActiveProfileState,
    session_engines: &Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    subscribers: &Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    session_id: Option<String>,
) {
    let Some(target_session_id) = session_id else {
        let _ = ctx.tx.send(ServerMessage::error(
            ErrorCode::InvalidMessage,
            "Missing session id for attach".to_string(),
        ));
        return;
    };

    let mut found_in_memory = false;

    let attached = {
        let sessions_guard = ctx.sessions.read().await;
        sessions_guard.get(&target_session_id).cloned()
    };

    let session_arc = if let Some(session) = attached {
        found_in_memory = true;
        session
    } else if let Some(session) = {
        let guard = ctx.sessions.read().await;
        guard
            .values()
            .find(|s| s.get_session_id() == target_session_id.as_str())
            .cloned()
    } {
        found_in_memory = true;
        {
            let mut guard = ctx.sessions.write().await;
            guard.insert(target_session_id.clone(), session.clone());
        }
        session
    } else {
        // Look up session in DB (primary store)
        if !ctx.db.session_exists(&target_session_id).await {
            let _ = ctx.tx.send(ServerMessage::error(
                ErrorCode::SessionNotFound,
                format!("Session not found: {}", target_session_id),
            ));
            return;
        }

        // Subscribe to session updates
        subscribe_to_session(subscribers.as_ref(), &target_session_id, ctx.tx.clone()).await;

        // Create a new SessionManager for the engine loop
        let session = SessionManager::create(
            ctx.db.pool().clone().into(),
            ctx.cwd,
            Some(&target_session_id),
            None,
        )
        .with_read_pool(ctx.db.read_pool().clone().into());
        let session = Arc::new(session);
        let mut sessions_guard = ctx.sessions.write().await;
        sessions_guard.insert(target_session_id.clone(), session.clone());
        session
    };

    // Load the persisted model before resolving its provider and credentials.
    // A fresh SessionManager has no model until its history is loaded.
    if !found_in_memory {
        if let Err(error) = session_arc.load_from_db().await {
            let _ = ctx.tx.send(ServerMessage::error(
                ErrorCode::InternalError,
                format!("failed to load session history: {error}"),
            ));
            return;
        }
    }

    *current_session = Some(session_arc.clone());
    restore_active_model_from_session(
        ctx.db.as_ref(),
        active_model,
        ctx.model_config,
        current_session,
    )
    .await;
    let api_url = active_model.api_url.clone();
    hydrate_active_model_from_provider(&api_url, ctx.api_key.as_deref(), active_model).await;

    if let Some(session) = current_session.as_ref() {
        send_session_authenticated_history(
            ctx.db,
            ctx.tx,
            ctx.model_config,
            session,
            active_model,
            active_profile,
        )
        .await;
    }

    // Hydrate persisted per-session access policy (and auto-revert expired timed grants)
    // before spawning or resuming the engine so both the engine and client agree.
    {
        let stored = ctx
            .db
            .as_ref()
            .get_session_access_policy(&target_session_id)
            .await;
        let effective = ctx
            .cage_coordinator
            .hydrate_session_access(&target_session_id, stored.clone())
            .await;
        if stored != effective {
            let _ = ctx
                .db
                .as_ref()
                .set_session_access_policy(&target_session_id, &effective)
                .await;
        }
        let effective_cwd = super::session::effective_cwd_for_session_id(
            ctx.db.as_ref(),
            ctx.sessions,
            &target_session_id,
            &effective,
        )
        .await;
        let _ = ctx.tx.send(ServerMessage::SessionAccessUpdated {
            session_id: target_session_id.clone(),
            policy: effective,
            effective_cwd,
        });
    }

    // Ensure per-session engine exists for attached session
    {
        let target_id = session_arc.get_session_id().to_string();
        let engine_exists = {
            let engines = session_engines.read().await;
            engines.contains_key(&target_id)
        };
        if !engine_exists {
            let handle = session_engine::SessionEngine::spawn(
                session_engine::EngineServices {
                    tool_registry: ctx.tool_registry.clone(),
                    http_client: ctx.http_client.clone(),
                    model_config: ctx.model_config.clone(),
                    db: ctx.db.clone(),
                    usage: ctx.usage_store.clone(),
                    subscriber_map: Arc::clone(subscribers),
                    session_engines: session_engines.clone(),
                    cage_coordinator: ctx.cage_coordinator.clone(),
                },
                session_arc.clone(),
                active_model.model_id.clone(),
                active_profile.id().to_string(),
            );
            session_engines
                .write()
                .await
                .insert(target_id.clone(), handle);
        }
    }

    subscribe_to_session(subscribers.as_ref(), &target_session_id, ctx.tx.clone()).await;

    if let Some(tracker) = ctx.cage_coordinator.undo_tracker() {
        if let Ok(turns) = tracker.list_history(&target_session_id).await {
            let _ = ctx.tx.send(ServerMessage::UndoHistory {
                session_id: target_session_id,
                turns,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{db::provider::ProvidersRepository, Server};
    use ri_sdk::config::{ProviderConfig, ServerConfig};

    #[tokio::test]
    async fn attach_restores_persisted_provider_before_resolving_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::new_with_database(ServerConfig::default(), dir.path().join("ri.db"))
            .await
            .unwrap();
        server
            .db
            .upsert_provider(&ProviderConfig::new(
                "saved-provider",
                "https://saved.example.test/v1",
                Some("saved-test-key".into()),
            ))
            .await
            .unwrap();
        server
            .db
            .upsert_session("saved-session", "Saved")
            .await
            .unwrap();
        let saved = SessionManager::create(
            Arc::new(server.db.pool().clone()),
            dir.path(),
            Some("saved-session"),
            None,
        );
        saved
            .append_model_change("saved-provider", "saved-model")
            .await
            .unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let ctx = DispatchCtx {
            runtime: &server.runtime,
            tx: &tx,
            tool_registry: &server.tool_registry,
            http_client: &server.http_client,
            model_config: &server.model_config,
            api_key: &server.api_key,
            sessions: &server.sessions,
            cwd: dir.path(),
            db: &server.db,
            session_engines: &server.session_engines,
            subscribers: &server.subscriber_map,
            usage_store: &server.usage_store,
            cage_coordinator: &server.cage_coordinator,
        };
        let mut current = None;
        let mut active = ActiveModelState::from_model_config(&server.model_config);
        handle_attach_session(
            &ctx,
            &mut current,
            &mut active,
            &mut ActiveProfileState::new(),
            &server.session_engines,
            &server.subscriber_map,
            Some("saved-session".into()),
        )
        .await;
        assert_eq!(active.model_id, "saved-model");
        assert_eq!(active.provider, "saved-provider");
        assert_eq!(active.api_url, "https://saved.example.test/v1");
        assert_eq!(active.api_key.as_deref(), Some("saved-test-key"));
        while let Ok(message) = rx.try_recv() {
            assert!(
                !matches!(message, ServerMessage::Error { .. }),
                "{message:?}"
            );
        }
    }
}
