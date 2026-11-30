//! WebSocket server implementation using ri-sdk

use axum::{
    extract::{Path as AxumPath, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
    Router,
};
use http::{is_authorized, AuthQuery};

use ri_sdk::{config::ServerConfig, protocol::ServerMessage, registry::ToolRegistry};
use session_hub::SessionHub;
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};
use tokio::sync::{mpsc, RwLock};
use tower_http::cors::{Any, CorsLayer};

// Re-export extensions
use crate::server::db::message::MessageRepository;

// Re-export modules for extensions
pub mod db;

pub(crate) mod alerts;
pub(crate) mod credentials;

mod app_connection;
#[cfg(test)]
mod credential_keepalive;
pub(crate) mod dispatch;
pub(crate) mod helpers;
pub(crate) mod http;
pub(crate) mod rpc;
pub(crate) mod session_engine;
pub(crate) mod session_host;
pub(crate) mod session_hub;
pub(crate) mod types;
pub(crate) mod workspace_session;

/// Open the database and load the server configuration.
pub async fn load_config(db_path: &Path) -> anyhow::Result<ServerConfig> {
    let db = db::Database::open(db_path).await?;
    db::config::ConfigRepository::load_config(&db)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e))
}

/// The server
#[derive(Clone)]
pub struct Server {
    pub(crate) rpc: Arc<rpc::Runtime>,
    pub(crate) config: ServerConfig,
    pub(crate) runtime: Arc<crate::runtime_config::RuntimeConfig>,
    pub(crate) tool_registry: Arc<ToolRegistry>,
    pub(crate) http_client: reqwest::Client,
    pub(crate) model_config: ri_sdk::config::ModelConfig,
    pub(crate) api_key: Option<String>,
    pub(crate) sessions: SessionHub,
    pub(crate) db: Arc<db::Database>,
    pub(crate) subscriber_map:
        Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    pub(crate) session_engines: Arc<RwLock<HashMap<String, session_engine::SessionEngineHandle>>>,
    pub(crate) usage_store: crate::usage_tracking::UsageStore,
    pub(crate) cage_coordinator: Arc<crate::cage::CageCoordinator>,
}

// Re-export types used by mod.rs
use types::ActiveProfileState;

impl Server {
    /// The shared state a per-session engine runs on.
    pub(crate) fn engine_services(&self) -> session_engine::EngineServices {
        session_engine::EngineServices {
            tool_registry: self.tool_registry.clone(),
            http_client: self.http_client.clone(),
            model_config: self.model_config.clone(),
            db: self.db.clone(),
            usage: self.usage_store.clone(),
            subscriber_map: self.subscriber_map.clone(),
            session_engines: self.session_engines.clone(),
            cage_coordinator: self.cage_coordinator.clone(),
        }
    }

    /// Create a new server
    pub async fn new(config: ServerConfig) -> anyhow::Result<Self> {
        Self::new_with_database(config, crate::runtime_config::default_database_path()?).await
    }

    /// Create a server backed by an explicit SQLite database.
    pub async fn new_with_database(
        config: ServerConfig,
        db_path: impl AsRef<Path>,
    ) -> anyhow::Result<Self> {
        let runtime = crate::runtime_config::RuntimeConfig::from_server_config(&config)?;
        Self::new_with_runtime(config, db_path, runtime).await
    }

    pub async fn new_with_runtime(
        config: ServerConfig,
        db_path: impl AsRef<Path>,
        runtime: crate::runtime_config::RuntimeConfig,
    ) -> anyhow::Result<Self> {
        // One store: the runtime is resolved from the database row (and the
        // built-in defaults) before anything else reads the configuration, so
        // every consumer below sees a single, merged config.
        let mut runtime = runtime;
        runtime.apply_server_settings(&config)?;

        // Create shared HTTP client. Provider connections use the transport
        // policy: a socket the provider retired while idle is never reused, so a
        // turn cannot die on a broken pipe.
        let builder = ri_sdk::transport::provider_client(Duration::from_secs(600))
            .connect_timeout(Duration::from_secs(30));
        // Sandboxed tests cannot query macOS SystemConfiguration, and reqwest
        // aborts the process on a NULL dynamic store rather than returning an
        // error. Production keeps normal system proxy discovery.
        #[cfg(test)]
        let builder = builder.no_proxy();
        let http_client = builder.build().expect("Failed to build reqwest client");

        // Open database BEFORE registry so extensions like kanban can check
        // Open the database before constructing extensions so dependencies are
        // available through explicit constructors/configuration.
        let db_path = db_path.as_ref();
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let db = db::Database::open(db_path).await?;
        let db = Arc::new(db);

        // Seed the "General" workspace (P2 desktop plan §5.1) so legacy
        // NewSession always has a home.
        let ws_store = crate::workspaces::WorkspaceStore::with_read_pool(
            db.pool().clone(),
            db.read_pool().clone(),
            crate::workspaces::WorkspaceStore::default_base_dir(),
        );
        if let Err(e) = ws_store.ensure_seeded().await {
            log::warn!("failed to seed General workspace: {e}");
        }

        let mut cage_config = runtime.cage.clone();
        let database_path = std::fs::canonicalize(db_path)?;
        for suffix in ["", "-wal", "-shm"] {
            let mut path = database_path.as_os_str().to_os_string();
            path.push(suffix);
            cage_config.protected_paths.push(path.into());
        }
        cage_config
            .protected_paths
            .push(runtime.github.token_path.clone());
        let undo_store_dir = crate::cage::default_undo_store_dir();
        cage_config.protected_paths.push(undo_store_dir.clone());
        let cage_coordinator = Arc::new(crate::cage::CageCoordinator::new(cage_config));
        let undo_tracker = Arc::new(crate::cage::UndoTracker::new(
            db.pool().clone(),
            undo_store_dir,
        ));
        cage_coordinator.attach_undo_tracker(Arc::clone(&undo_tracker));
        tokio::spawn(async move {
            if let Ok(removed) = undo_tracker.gc_blobs().await {
                if removed > 0 {
                    log::info!("undo blob GC evicted {removed} unreferenced backup blobs");
                }
            }
        });
        for worktree in crate::workspaces::session_worktrees::all(&db).await? {
            cage_coordinator.register_worktree(&worktree).await;
        }

        // Recover terminal metadata after an interrupted server process, and
        // restore only the same worktree grants the parent already held. A run
        // that was live then has no supervisor left to report it, so it leaves
        // a notice queued for its parent rather than silence.
        alerts::announce_interrupted_runs(&db).await;
        for (child, parent) in sqlx::query_as::<_, (String, String)>(
            "SELECT session_id, parent_session_id FROM subagent_runs",
        )
        .fetch_all(db.pool())
        .await?
        {
            cage_coordinator
                .inherit_subagent_worktree(&parent, &child)
                .await;
        }

        let usage_store = crate::usage_tracking::UsageStore::new(db.pool().clone()).await;

        // Session maps exist before the tool registry so the subagents tool can
        // be handed the sink it needs to report a finished run back to its parent.
        let sessions: SessionHub = SessionHub::new();
        let subscriber_map: Arc<
            RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>,
        > = Arc::new(RwLock::new(HashMap::new()));
        let session_engines: Arc<RwLock<HashMap<String, session_engine::SessionEngineHandle>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let alerts: Arc<dyn alerts::AlertSink> = Arc::new(alerts::SessionAlerts::new(
            db.clone(),
            sessions.clone(),
            session_engines.clone(),
            subscriber_map.clone(),
        ));

        // Build the tool registry after loading persisted configuration.
        let mut tool_registry =
            crate::extensions::default_registry_with_cage(cage_coordinator.clone())
                .map_err(|e| anyhow::anyhow!("Failed to create tool registry: {}", e))?;
        tool_registry
            .register(Box::new(crate::extensions::browser::BrowserExtension::new(
                db.clone(),
            )))
            .map_err(|e| anyhow::anyhow!("Failed to register browser tool: {e}"))?;

        // `web_search` calls Serper from this process, so the key stays out of
        // the caged session's environment and reachable only through the tool.
        tool_registry
            .register(Box::new(crate::extensions::serper::SerperExtension::new(
                db.clone(),
                http_client.clone(),
            )))
            .map_err(|e| anyhow::anyhow!("Failed to register web_search tool: {e}"))?;

        // `web_fetch` holds no credential; it registers here because its
        // JavaScript fallback drives the desktop browser panel, which only the
        // server's event channel can reach.
        tool_registry
            .register(Box::new(
                crate::extensions::web_fetch::WebFetchExtension::new(db.clone()),
            ))
            .map_err(|e| anyhow::anyhow!("Failed to register web_fetch tool: {e}"))?;

        // Children inherit only caged bash and execution progress, not delegation
        // or interactive browser control. Their conversations remain independent.
        let child_registry = Arc::new(
            crate::extensions::default_registry_with_cage(cage_coordinator.clone())
                .map_err(|e| anyhow::anyhow!("Failed to create subagent registry: {e}"))?,
        );
        // A child runs as a first-class session on this registry, with the
        // server's maps so it is visible while it works.
        let host = crate::server::session_host::SessionHost::new(
            session_engine::EngineServices {
                tool_registry: child_registry.clone(),
                http_client: http_client.clone(),
                model_config: config.model.clone(),
                db: db.clone(),
                usage: usage_store.clone(),
                subscriber_map: subscriber_map.clone(),
                session_engines: session_engines.clone(),
                cage_coordinator: cage_coordinator.clone(),
            },
            sessions.clone(),
        );
        tool_registry
            .register(Box::new(
                crate::extensions::subagents::SubagentsExtension::new(
                    db.clone(),
                    http_client.clone(),
                    config.model.clone(),
                    cage_coordinator.clone(),
                    Some(alerts.clone()),
                    Some(host),
                )
                .await?,
            ))
            .map_err(|e| anyhow::anyhow!("Failed to register subagents: {e}"))?;

        log::info!("✓ Loaded {} tools", tool_registry.count());
        for name in tool_registry.names() {
            log::debug!("  - {}", name);
        }

        let model_config = config.model.clone();
        let api_key = config.model.api_key.clone();

        // Containment: ri-cage only. Audit feed runs regardless — it only
        // forwards events once ripd is writing them.
        let cage_config = cage_coordinator.config().await;
        if cage_coordinator.is_available() {
            log::info!("Containment: {}", cage_coordinator.backend_name());
        } else {
            log::warn!(
                "Containment unavailable: {}; tool execution will fail closed",
                cage_coordinator.backend_name()
            );
        }
        crate::cage::start_audit_tail(subscriber_map.clone(), cage_config.audit_dir);

        let rpc = Arc::new(rpc::Runtime::new(&db, config.max_connections).await?);
        Ok(Self {
            rpc,
            runtime: Arc::new(runtime),
            config,
            tool_registry: Arc::new(tool_registry),
            http_client,
            model_config,
            api_key,
            sessions,
            db,
            subscriber_map,
            session_engines,
            usage_store,
            cage_coordinator,
        })
    }

    /// Run the standalone server with graceful shutdown on SIGTERM/SIGINT.
    pub async fn run(self) -> anyhow::Result<()> {
        let listener = tokio::net::TcpListener::bind(&self.config.bind_addr).await?;
        self.serve_with_shutdown(listener, async {
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("install SIGTERM handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = sigterm.recv() => {},
            }
        })
        .await
    }

    /// Serve on a caller-owned listener. Embedded hosts control shutdown and
    /// retain ownership of their process signal handlers.
    pub async fn serve_with_shutdown(
        self,
        listener: tokio::net::TcpListener,
        shutdown: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> anyhow::Result<()> {
        log::info!("ri Server listening on {}", listener.local_addr()?);
        // Warm the registered projects as soon as the server knows about them.
        // A refresh costs two network round trips, so starting it at boot is what
        // keeps the first new session after a launch off the network entirely.
        {
            let db = self.db.clone();
            let token = crate::workspaces::github::read_token(&self.runtime.github);
            drop(tokio::spawn(async move {
                crate::workspaces::session_worktrees::prefetch_registered(db.as_ref(), token).await;
            }));
        }
        // NOTE: boot no longer creates ~/.ri/uploads — uploaded files live at
        // the registered workspace root. ~/.ri/uploads remains a read-only
        // fallback in file_serve_handler until the live-cleanup task.
        let app = Router::new()
            .route("/v2/rpc", get(rpc::handler))
            .route("/v2/rpc/schema", get(rpc::schema_handler))
            .route("/files/*path", get(file_serve_handler))
            .layer(
                CorsLayer::new()
                    .allow_origin(Any)
                    .allow_methods(Any)
                    .allow_headers(Any),
            )
            .with_state(self.clone());

        let rpc = self.rpc.clone();
        let stopped = async move {
            shutdown.await;
            rpc.stop();
        };
        let served = axum::serve(listener, app)
            .with_graceful_shutdown(stopped)
            .await;
        self.rpc.shutdown().await;
        served?;

        log::info!("Server shut down gracefully");
        Ok(())
    }
}

/// Serve one explicitly workspace-scoped file. Host paths and global temp
/// discovery are intentionally unsupported.
async fn file_serve_handler(
    State(server): State<Server>,
    AxumPath(path): AxumPath<String>,
    Query(q): Query<AuthQuery>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !is_authorized(&server.config, q.token.as_deref(), &headers) {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }
    let Some((workspace_id, relative)) = path.split_once('/') else {
        return (StatusCode::BAD_REQUEST, "workspace-scoped path required").into_response();
    };
    let Some(root_dir) = sqlx::query_scalar::<_, String>(
        "SELECT root_dir FROM workspaces WHERE id = ? AND root_dir IS NOT NULL AND root_dir != ''",
    )
    .bind(workspace_id)
    .fetch_optional(server.db.pool())
    .await
    .ok()
    .flatten() else {
        return (StatusCode::NOT_FOUND, "workspace not found").into_response();
    };
    let Ok(candidate) =
        crate::workspaces::files::resolve_workspace_path(std::path::Path::new(&root_dir), relative)
    else {
        return (StatusCode::BAD_REQUEST, "invalid workspace path").into_response();
    };
    if candidate.is_file() {
        let mime = mime_guess::from_path(&candidate).first_or_octet_stream();
        if let Ok(content) = tokio::fs::read(&candidate).await {
            return ([(header::CONTENT_TYPE, mime.to_string())], content).into_response();
        }
    }

    (StatusCode::NOT_FOUND, "File not found").into_response()
}

/// WebSocket handler
pub(crate) async fn subscribe_to_session(
    map: &RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>,
    session_id: &str,
    tx: mpsc::UnboundedSender<ServerMessage>,
) {
    let mut guard = map.write().await;
    let entry = guard.entry(session_id.to_string()).or_default();
    // Remove any existing sender pointing to the same channel before pushing
    // a new one. Prevents duplicate sender entries on reconnection.
    entry.retain(|s| !s.same_channel(&tx));
    entry.push(tx);
}

pub(crate) async fn broadcast_to_session(
    db: &Arc<db::Database>,
    map: &RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>,
    session_id: &str,
    active_model: &str,
    active_profile: &str,
) {
    let _ = (active_model, active_profile);
    let has_subscribers = {
        let sub = map.read().await;
        sub.get(session_id)
            .is_some_and(|senders| !senders.is_empty())
    };
    if !has_subscribers {
        return;
    }
    let Ok(msgs) = db.build_session_context(session_id).await else {
        return;
    };
    let mut entries = Vec::with_capacity(msgs.len());
    for (idx, msg) in msgs.iter().enumerate() {
        let content = msg.content.clone();
        entries.push(ri_sdk::protocol::HistoryEntry {
            role: msg.role,
            content,
            tool_calls: None,
            tool_call_id: msg.tool_call_id.clone(),
            reasoning: msg.reasoning.clone(),
            tool_presentation: None,
            tool_success: None,
            entry_index: Some(idx),
            entry_id: msg.entry_id.clone(),
            created_at: msg.created_at.clone(),
            content_blocks: msg.content_blocks.clone(),
        });
    }
    let batch = ServerMessage::HistoryBatch {
        session_id: Some(session_id.to_string()),
        entries,
    };
    let mut sub = map.write().await;
    if let Some(senders) = sub.get_mut(session_id) {
        // Prune dead senders (closed channels) during broadcast.
        senders.retain(|sender| sender.send(batch.clone()).is_ok());
        if senders.is_empty() {
            sub.remove(session_id);
        }
    }
}

pub(crate) fn send_processing_status(
    tx: &mpsc::UnboundedSender<ServerMessage>,
    session_id: &str,
    active: bool,
    queued: usize,
) {
    let _ = tx.send(ServerMessage::processing_status(session_id, active, queued));
}

pub(crate) fn provider_label_for_api_url(api_url: &str) -> String {
    if api_url.contains("localhost:1234") || api_url.contains("127.0.0.1:1234") {
        "lmstudio".to_string()
    } else {
        "local-openai-compatible".to_string()
    }
}

// ---- Upload, delete, balance, and file index moved to WS dispatch handlers ----

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    /// Verify that dead senders are correctly pruned from subscriber Vecs
    /// using the same retain-with-send pattern used by broadcast functions.
    /// This simulates a WebSocket connection that has been dropped (receiver
    /// goes away), confirming the Vec is properly cleaned up rather than
    /// holding the dead sender indefinitely.
    #[tokio::test]
    async fn test_prune_dead_subscriber_sender() {
        // Create a live channel pair
        let (tx, mut rx) = mpsc::unbounded_channel::<ServerMessage>();

        let mut senders: Vec<mpsc::UnboundedSender<ServerMessage>> = vec![tx.clone()];

        // Create a dummy message to send
        let msg = ServerMessage::processing_status("s", true, 0);

        // Live sender should survive retain
        senders.retain(|s| s.send(msg.clone()).is_ok());
        assert_eq!(senders.len(), 1, "live sender should be retained");

        // Consume the message so rx doesn't block the drop
        let _ = rx.recv().await;

        // Drop the receiver, simulating a disconnected WebSocket
        drop(rx);

        // Now the sender should fail to send and be pruned
        senders.retain(|s| s.send(msg.clone()).is_ok());
        assert_eq!(senders.len(), 0, "dead sender should be pruned");
    }

    /// Verify that subscribe_to_session deduplicates same-channel senders
    /// using same_channel comparison before pushing.
    #[tokio::test]
    async fn test_subscribe_dedup_same_channel() {
        let map = RwLock::new(HashMap::new());
        let (tx, _rx) = mpsc::unbounded_channel::<ServerMessage>();

        // Subscribe the same sender twice to the same session
        subscribe_to_session(&map, "session-1", tx.clone()).await;
        subscribe_to_session(&map, "session-1", tx.clone()).await;

        let guard = map.read().await;
        let senders = guard.get("session-1").unwrap();
        assert_eq!(senders.len(), 1, "duplicate subscribe should deduplicate");
    }
}
