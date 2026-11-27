//! Panel dispatch handlers — web panel state, actions, snapshots.

use ri_session::SessionManager;
use super::session::DispatchCtx;
use ri_sdk::{
    protocol::client::PanelImage,
    session::PanelState,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// The stored result of one panel command: written here, read back by the
/// browser extension, so both sides agree on one shape instead of re-deriving
/// it from untyped keys. Absent fields are omitted, which is also what the
/// extension means by "no image" and "no page text".
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct PanelResult {
    /// Acknowledgement commands only; `ok = false` records a refusal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) outer_html: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) image: Option<PanelImage>,
}

impl PanelResult {
    pub(crate) fn failure(message: &str) -> Self {
        Self {
            error: Some(message.to_owned()),
            ..Self::default()
        }
    }
    pub(crate) fn json(&self) -> String {
        serde_json::to_string(self).expect("panel results serialize")
    }
}

pub(crate) async fn handle_save_panel_state(
    ctx: &DispatchCtx<'_>,
    current_session: &Option<Arc<SessionManager>>,
    panel_state: PanelState,
) {
    if let Some(session) = current_session {
        if let Err(e) = session.save_panel_state(&panel_state).await {
            let _ = ctx.tx.send(ri_sdk::protocol::ServerMessage::error(
                ri_sdk::protocol::ErrorCode::InternalError,
                format!("Failed to persist panel state: {e}"),
            ));
        }
    }
}

/// Panel replies are accepted only from the session that owns the request.
async fn owns_request(
    ctx: &DispatchCtx<'_>,
    current_session: &Option<Arc<SessionManager>>,
    request_id: &str,
) -> bool {
    let Some(active) = current_session
        .as_ref()
        .map(|session| session.get_session_id())
    else {
        return false;
    };
    matches!(ctx.db.panel_command_session(request_id).await, Ok(Some(owner)) if owner == active)
}

pub(crate) async fn handle_panel_action_ack(
    ctx: &DispatchCtx<'_>,
    current_session: &Option<Arc<SessionManager>>,
    request_id: String,
    ok: bool,
    error: Option<String>,
) {
    if !owns_request(ctx, current_session, &request_id).await {
        return;
    }
    let status = if ok { "ok" } else { "error" };
    let result = match error {
        Some(error) => PanelResult {
            error: Some(error),
            ..PanelResult::default()
        },
        None => PanelResult {
            ok: Some(ok),
            ..PanelResult::default()
        },
    };
    let _ = ctx
        .db
        .update_panel_command_result(&request_id, status, &result.json())
        .await;
}

pub(crate) async fn handle_panel_snapshot(
    ctx: &DispatchCtx<'_>,
    current_session: &Option<Arc<SessionManager>>,
    request_id: String,
    text: Option<String>,
    outer_html: Option<String>,
    image: Option<PanelImage>,
) {
    if !owns_request(ctx, current_session, &request_id).await {
        return;
    }
    let result = PanelResult {
        text,
        outer_html,
        image,
        ..PanelResult::default()
    };
    let _ = ctx
        .db
        .update_panel_command_result(&request_id, "ok", &result.json())
        .await;
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::cage::{CageConfig, CageCoordinator};
    use crate::extensions::browser::BrowserExtension;
    use crate::runtime_config::RuntimeConfig;
    use crate::server::db::Database;
    use crate::server::session_engine::SessionEngineHandle;
    use crate::server::session_hub::SessionHub;
    use crate::usage_tracking::UsageStore;
    use ri_sdk::config::ModelConfig;
    use ri_sdk::engine_event::EngineEvent;
    use ri_sdk::extension::{Extension, ToolArguments, ToolContext, ToolOutcome};
    use ri_sdk::protocol::{PanelActionKind, ServerMessage};
    use ri_sdk::registry::ToolRegistry;
    use std::collections::HashMap;
    use tempfile::TempDir;
    use tokio::sync::{mpsc, RwLock};

    /// Everything a `DispatchCtx` borrows, so a test can answer a request
    /// through the same handlers the server uses. Shared with the sibling
    /// dispatch test modules so they exercise handlers, not just pure functions.
    pub(crate) struct World {
        pub(crate) dir: TempDir,
        pub(crate) db: Arc<Database>,
        pub(crate) tx: mpsc::UnboundedSender<ServerMessage>,
        /// What the handler under test sent back.
        pub(crate) rx: mpsc::UnboundedReceiver<ServerMessage>,
        pub(crate) runtime: RuntimeConfig,
        pub(crate) tool_registry: Arc<ToolRegistry>,
        pub(crate) http_client: reqwest::Client,
        pub(crate) model_config: ModelConfig,
        pub(crate) api_key: Option<String>,
        pub(crate) sessions: SessionHub,
        pub(crate) session_engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
        pub(crate) subscribers:
            Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
        pub(crate) usage_store: UsageStore,
        pub(crate) cage_coordinator: Arc<CageCoordinator>,
    }

    impl World {
        pub(crate) async fn open() -> Self {
            let dir = TempDir::new().unwrap();
            let db = Arc::new(Database::open(&dir.path().join("panel.db")).await.unwrap());
            let (tx, rx) = mpsc::unbounded_channel();
            let usage_store = UsageStore::new(db.pool().clone()).await;
            let cage_coordinator = Arc::new(CageCoordinator::new(CageConfig {
                scratch_dir: dir.path().join("scratch"),
                ..CageConfig::default()
            }));
            Self {
                dir,
                db,
                tx,
                rx,
                runtime: RuntimeConfig::default(),
                tool_registry: Arc::new(ToolRegistry::new()),
                http_client: reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .expect("test HTTP client"),
                model_config: ModelConfig::default(),
                api_key: None,
                sessions: SessionHub::new(),
                session_engines: Arc::new(RwLock::new(HashMap::new())),
                subscribers: Arc::new(RwLock::new(HashMap::new())),
                usage_store,
                cage_coordinator,
            }
        }

        pub(crate) fn ctx(&self) -> DispatchCtx<'_> {
            DispatchCtx {
                runtime: &self.runtime,
                tx: &self.tx,
                tool_registry: &self.tool_registry,
                http_client: &self.http_client,
                model_config: &self.model_config,
                api_key: &self.api_key,
                sessions: &self.sessions,
                cwd: self.dir.path(),
                db: &self.db,
                session_engines: &self.session_engines,
                subscribers: &self.subscribers,
                usage_store: &self.usage_store,
                cage_coordinator: &self.cage_coordinator,
            }
        }

        /// A session manager backed by a real `sessions` row: panel requests
        /// reference the owner by foreign key, exactly as at runtime.
        async fn session(&self, id: &str) -> Arc<SessionManager> {
            sqlx::query("INSERT INTO sessions (id, profile_id, title) VALUES (?, '', 'test')")
                .bind(id)
                .execute(self.db.pool())
                .await
                .expect("session row");
            Arc::new(SessionManager::create(
                self.db.pool().clone().into(),
                self.dir.path(),
                Some(id),
                None,
            ))
        }

        async fn row(&self, request_id: &str) -> crate::server::db::PanelCommandRow {
            self.db
                .get_panel_command_result(request_id)
                .await
                .unwrap()
                .expect("queued request")
        }
    }

    /// The whole handshake: the tool queues a request and waits, the embedded
    /// host answers it with a snapshot, and the page text is what the model
    /// gets back rather than a timeout.
    #[tokio::test]
    async fn desktop_snapshot_reaches_the_waiting_tool() {
        let world = World::open().await;
        let session = world.session("s-1").await;
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let desktop = async {
            let request = match events_rx.recv().await.expect("the tool emits a command") {
                EngineEvent::PanelCommand {
                    request_id, action, ..
                } => {
                    assert_eq!(action, PanelActionKind::Extract);
                    request_id
                }
                other => panic!("expected a panel command, got {other:?}"),
            };
            handle_panel_snapshot(
                &world.ctx(),
                &Some(session),
                request,
                Some("hello".into()),
                Some("<body>hello</body>".into()),
                None,
            )
            .await;
        };
        let browser = BrowserExtension::new(world.db.clone());
        let tool_ctx = ToolContext {
            working_dir: world.dir.path().to_path_buf(),
            engine_event_tx: Some(events_tx),
            session_id: Some("s-1".into()),
            ..ToolContext::default()
        };
        let tool = browser.execute(ToolArguments::new(r#"{"action":"extract"}"#), &tool_ctx);
        // Bounded so a broken handshake fails instead of waiting forever.
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(tool, desktop)
        })
        .await
        .expect("the handshake finishes");
        let result = result.unwrap();
        assert!(matches!(result.outcome, ToolOutcome::Success), "{result:?}");
        assert!(
            result.output.contains(r#""text":"hello""#),
            "{}",
            result.output
        );
    }

    /// A snapshot that carries no page text still completes the request: a
    /// page command that found nothing must not leave the tool waiting.
    /// Replies are also accepted only from the session that asked.
    #[tokio::test]
    async fn only_the_owning_session_answers_a_request() {
        let world = World::open().await;
        let owner = world.session("owner").await;
        let intruder = world.session("intruder").await;
        world
            .db
            .save_panel_command("owner", "req-1", "extract", None, None, None, None)
            .await
            .unwrap();
        handle_panel_snapshot(
            &world.ctx(),
            &Some(intruder),
            "req-1".into(),
            Some("spoofed".into()),
            None,
            None,
        )
        .await;
        assert_eq!(world.row("req-1").await.status, "pending");
        handle_panel_snapshot(&world.ctx(), &Some(owner), "req-1".into(), None, None, None).await;
        let row = world.row("req-1").await;
        assert_eq!(row.status, "ok");
        assert_eq!(row.result.as_deref(), Some("{}"));
    }
}
