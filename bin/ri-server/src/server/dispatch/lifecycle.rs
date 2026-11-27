//! Session lifecycle dispatch handlers — delete, delete all, toggle pin.

use super::super::db::session::SessionRepository;
use super::super::session_engine;
use super::session::{broadcast_sessions_list, DispatchCtx};
use ri_sdk::protocol::{ErrorCode, ServerMessage};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) async fn handle_delete_session(
    ctx: &DispatchCtx<'_>,
    session_engines: &Arc<
        tokio::sync::RwLock<HashMap<String, session_engine::SessionEngineHandle>>,
    >,
    session_id: String,
    confirmed: bool,
) {
    if !confirmed {
        let _ = ctx.tx.send(ServerMessage::error(
            ErrorCode::InvalidMessage,
            "Session deletion requires explicit confirmation.".to_string(),
        ));
        return;
    }
    let db_exists = ctx.db.session_exists(&session_id).await;
    if db_exists {
        tokio::join!(
            async {
                let _ = ctx.db.delete_session(&session_id).await;
            },
            async {
                // Deprovision the session's ri-cage (cgroup + map entries).
                // Best-effort: sessions also die with ripd.
                ctx.cage_coordinator.deprovision(&session_id).await;
                // Reclaim the session scratch: tooling caches and any staged GitHub
                // login it holds. Deleting the session is final, so the credential
                // must not outlive it. Best-effort: the session is already gone from
                // the database and the client's view.
                if let Err(error) = ctx.cage_coordinator.cleanup_scratch(&session_id).await {
                    log::warn!("deleted session {session_id} scratch cleanup failed: {error:#}");
                }
            },
        );
        // Cancel the per-session engine
        {
            let mut engines = session_engines.write().await;
            if let Some(handle) = engines.remove(&session_id) {
                handle.cancel_token.cancel();
            }
        }
        let _ = ctx.tx.send(ServerMessage::SessionDeleted {
            session_id: session_id.clone(),
        });
        // Broadcast updated session list to all connected clients
        broadcast_sessions_list(ctx.db.as_ref(), ctx.subscribers, ctx.session_engines).await;
    } else {
        let _ = ctx.tx.send(ServerMessage::error(
            ErrorCode::SessionNotFound,
            format!("Session {} not found", session_id),
        ));
    }
}

pub(crate) async fn handle_delete_all_sessions(
    ctx: &DispatchCtx<'_>,
    session_engines: &Arc<
        tokio::sync::RwLock<HashMap<String, session_engine::SessionEngineHandle>>,
    >,
    confirmation: Option<String>,
) {
    if confirmation.as_deref() != Some("DELETE ALL") {
        let _ = ctx.tx.send(ServerMessage::error(
            ErrorCode::InvalidMessage,
            "Deleting all sessions requires confirmation text.".to_string(),
        ));
        return;
    }
    if let Ok(ids) = ctx.db.get_session_ids().await {
        // Cancel all engines
        let _cancelled_ids: Vec<String> = {
            let mut engines = session_engines.write().await;
            engines
                .drain()
                .map(|(sid, handle)| {
                    handle.cancel_token.cancel();
                    sid
                })
                .collect()
        };
        tokio::join!(
            async {
                for id in &ids {
                    let _ = ctx.db.delete_session(id).await;
                }
            },
            futures::future::join_all(ids.iter().map(|id| async move {
                // As in the single-session delete: the scratch holds the session's
                // tooling caches and any staged GitHub login.
                if let Err(error) = ctx.cage_coordinator.cleanup_scratch(id).await {
                    log::warn!("deleted session {id} scratch cleanup failed: {error:#}");
                }
            })),
        );
    }
    let _ = ctx.tx.send(ServerMessage::AllSessionsDeleted);
    // Broadcast empty session list to all connected clients
    broadcast_sessions_list(ctx.db.as_ref(), ctx.subscribers, ctx.session_engines).await;
}

pub(crate) async fn handle_toggle_pin(ctx: &DispatchCtx<'_>, session_id: String) {
    let _ = ctx.db.toggle_pin(&session_id).await;
    // Broadcast updated session list so all clients see the pin change
    broadcast_sessions_list(ctx.db.as_ref(), ctx.subscribers, ctx.session_engines).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cage::{CageConfig, CageCoordinator};
    use crate::server::db::Database;
    use crate::server::session_engine::SessionEngineHandle;
    use crate::server::session_hub::SessionHub;
    use ri_sdk::config::ModelConfig;
    use ri_sdk::registry::ToolRegistry;
    use tempfile::TempDir;
    use tokio::sync::{mpsc, RwLock};

    /// Deleting a session is final, so the scratch that holds its tooling caches
    /// and any staged GitHub login must not outlive it. Archiving already
    /// reclaims the scratch; deleting used to leave it behind.
    #[tokio::test]
    async fn delete_session_reclaims_the_scratch_holding_the_staged_login() {
        let dir = TempDir::new().unwrap();
        let db = Arc::new(Database::open(&dir.path().join("test.db")).await.unwrap());
        db.ensure_session("s-delete").await;

        let scratch_dir = dir.path().join("scratch");
        let session_scratch = scratch_dir.join("s-delete");
        std::fs::create_dir_all(&session_scratch).unwrap();
        let staged = crate::cage::gh::session_token_path(&session_scratch);
        std::fs::write(&staged, "gho_fixture\n").unwrap();

        let (tx, _rx) = mpsc::unbounded_channel();
        let tool_registry = Arc::new(ToolRegistry::new());
        let http_client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("test HTTP client configuration is valid");
        let model_config = ModelConfig::default();
        let api_key = None;
        let sessions = SessionHub::new();
        let session_engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let subscribers = Arc::new(RwLock::new(HashMap::new()));
        let usage_store = crate::usage_tracking::UsageStore::new(db.pool().clone()).await;
        let cage_coordinator = Arc::new(CageCoordinator::new(CageConfig {
            scratch_dir: scratch_dir.clone(),
            ..CageConfig::default()
        }));
        let runtime = crate::runtime_config::RuntimeConfig::default();
        let ctx = DispatchCtx {
            runtime: &runtime,
            tx: &tx,
            tool_registry: &tool_registry,
            http_client: &http_client,
            model_config: &model_config,
            api_key: &api_key,
            sessions: &sessions,
            cwd: dir.path(),
            db: &db,
            session_engines: &session_engines,
            subscribers: &subscribers,
            usage_store: &usage_store,
            cage_coordinator: &cage_coordinator,
        };

        handle_delete_session(&ctx, &session_engines, "s-delete".to_string(), true).await;

        assert!(
            !db.session_exists("s-delete").await,
            "the deleted session must be gone from the database"
        );
        assert!(
            !staged.exists(),
            "the staged login must not outlive the session"
        );
        assert!(
            !session_scratch.exists(),
            "the session scratch must be reclaimed on delete"
        );
    }
}
