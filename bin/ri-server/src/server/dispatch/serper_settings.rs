//! The web_search key as the client sees it: set, clear, and read back over the
//! wire. The setting is stored server-side, so the important assertions are that
//! the reply reports presence as a bool and never carries the key itself.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ri_sdk::config::ModelConfig;
use ri_sdk::protocol::{ClientMessage, ServerMessage};
use ri_sdk::registry::ToolRegistry;
use ri_session::SessionManager;
use tempfile::TempDir;
use tokio::sync::{mpsc, RwLock};

use crate::server::db::Database;
use crate::server::session_engine::SessionEngineHandle;
use crate::server::session_hub::SessionHub;
use crate::server::types::{ActiveModelState, ActiveProfileState, ClientMessageContext};

const KEY: &str = "sk-serper-live-123";

struct World {
    /// Keeps the temporary database directory alive.
    _dir: TempDir,
    db: Arc<Database>,
    cwd: PathBuf,
    runtime: Arc<crate::runtime_config::RuntimeConfig>,
    tool_registry: Arc<ToolRegistry>,
    http_client: reqwest::Client,
    model_config: ModelConfig,
    api_key: Option<String>,
    sessions: SessionHub,
    subscribers: Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    session_engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    usage_store: crate::usage_tracking::UsageStore,
    cage_coordinator: Arc<crate::cage::CageCoordinator>,
    tx: mpsc::UnboundedSender<ServerMessage>,
    rx: mpsc::UnboundedReceiver<ServerMessage>,
    active_model: ActiveModelState,
    active_profile: ActiveProfileState,
    current_session: Option<Arc<SessionManager>>,
}

impl World {
    async fn open() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("serper.db");
        Self::open_in(dir, &path).await
    }

    /// A second world over an existing database, as a restarted server.
    async fn open_at(path: &Path) -> Self {
        Self::open_in(TempDir::new().expect("temp dir"), path).await
    }

    async fn open_in(dir: TempDir, path: &Path) -> Self {
        let db = Arc::new(Database::open(path).await.expect("db"));
        let (tx, rx) = mpsc::unbounded_channel();
        let model_config = ModelConfig::default();
        Self {
            cwd: path.parent().unwrap_or(path).to_path_buf(),
            usage_store: crate::usage_tracking::UsageStore::new(db.pool().clone()).await,
            active_model: ActiveModelState::from_model_config(&model_config),
            active_profile: ActiveProfileState::new(),
            current_session: None,
            db,
            runtime: Default::default(),
            tool_registry: Arc::new(ToolRegistry::new()),
            http_client: reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("test client"),
            model_config,
            api_key: None,
            sessions: SessionHub::new(),
            subscribers: Arc::new(RwLock::new(HashMap::new())),
            session_engines: Arc::new(RwLock::new(HashMap::new())),
            cage_coordinator: Arc::new(crate::cage::CageCoordinator::new(
                crate::cage::CageConfig::default(),
            )),
            tx,
            rx,
            _dir: dir,
        }
    }

    async fn send(&mut self, msg: ClientMessage) -> Vec<ServerMessage> {
        let ctx = ClientMessageContext {
            runtime: Arc::clone(&self.runtime),
            tx: &self.tx,
            tool_registry: Arc::clone(&self.tool_registry),
            http_client: self.http_client.clone(),
            model_config: self.model_config.clone(),
            api_key: self.api_key.clone(),
            sessions: self.sessions.clone(),
            cwd: &self.cwd,
            db: Arc::clone(&self.db),
            subscribers: Arc::clone(&self.subscribers),
            session_engines: Arc::clone(&self.session_engines),
            usage_store: self.usage_store.clone(),
            cage_coordinator: Arc::clone(&self.cage_coordinator),
            edit_handle: None,
        };
        super::handle_client_message(
            msg,
            ctx,
            &mut self.active_model,
            &mut self.active_profile,
            &mut self.current_session,
        )
        .await;
        // Settings messages are connection-independent, so the dispatcher runs
        // them on their own task: the reply arrives asynchronously.
        let reply = tokio::time::timeout(std::time::Duration::from_secs(5), self.rx.recv())
            .await
            .expect("dispatch replied")
            .expect("channel open");
        let mut replies = vec![reply];
        while let Ok(Some(extra)) =
            tokio::time::timeout(std::time::Duration::from_millis(100), self.rx.recv()).await
        {
            replies.push(extra);
        }
        replies
    }

    /// Decode a message exactly as a client would send it, then dispatch it.
    async fn send_json(&mut self, wire: &str) -> Vec<ServerMessage> {
        let msg: ClientMessage = serde_json::from_str(wire).expect("client message decodes");
        self.send(msg).await
    }

    async fn stored_key(&self) -> Option<String> {
        use crate::server::db::config::ConfigRepository;
        self.db.load_config().await.expect("config").serper_api_key
    }
}

/// The one `server_config` reply a request produces, as a bool.
fn configured(replies: &[ServerMessage]) -> bool {
    assert_eq!(replies.len(), 1, "expected one reply: {replies:?}");
    match &replies[0] {
        ServerMessage::ServerConfig {
            serper_configured, ..
        } => *serper_configured,
        other => panic!("expected server_config, got {other:?}"),
    }
}

/// The wire form, so a reply that echoed the key would show up here.
fn wire(replies: &[ServerMessage]) -> String {
    serde_json::to_string(replies).expect("replies serialize")
}

#[tokio::test]
async fn setting_the_key_reports_presence_and_stores_the_secret() {
    let mut world = World::open().await;

    let replies = world
        .send_json(r#"{"type":"set_serper_key","payload":{"api_key":"sk-serper-live-123"}}"#)
        .await;

    assert!(configured(&replies));
    assert!(
        !wire(&replies).contains(KEY),
        "the key must never be echoed: {}",
        wire(&replies)
    );
    assert_eq!(world.stored_key().await.as_deref(), Some(KEY));

    // A later read reports the same thing without re-reading the secret.
    let replies = world.send(ClientMessage::GetServerConfig).await;
    assert!(configured(&replies));
    assert!(!wire(&replies).contains(KEY));
}

#[tokio::test]
async fn clearing_the_key_reports_absence_and_forgets_it() {
    let mut world = World::open().await;
    world
        .send(ClientMessage::SetSerperKey {
            api_key: Some(KEY.to_owned()),
        })
        .await;
    assert_eq!(world.stored_key().await.as_deref(), Some(KEY));

    let replies = world
        .send(ClientMessage::SetSerperKey { api_key: None })
        .await;

    assert!(!configured(&replies));
    assert_eq!(world.stored_key().await, None);
}

#[tokio::test]
async fn clearing_needs_no_payload_on_the_wire() {
    let mut world = World::open().await;
    world
        .send(ClientMessage::SetSerperKey {
            api_key: Some(KEY.to_owned()),
        })
        .await;

    // The settings page clears the key by sending an empty payload.
    let replies = world
        .send_json(r#"{"type":"set_serper_key","payload":{}}"#)
        .await;

    assert!(!configured(&replies));
    assert_eq!(world.stored_key().await, None);
}

#[tokio::test]
async fn a_blank_key_is_stored_as_absent() {
    let mut world = World::open().await;
    world
        .send(ClientMessage::SetSerperKey {
            api_key: Some(KEY.to_owned()),
        })
        .await;

    // A whitespace-only field is the user pressing Save with nothing typed.
    let replies = world
        .send(ClientMessage::SetSerperKey {
            api_key: Some("   ".to_owned()),
        })
        .await;

    assert!(!configured(&replies));
    assert_eq!(
        world.stored_key().await,
        None,
        "a blank key must not be persisted as configured"
    );
}

#[tokio::test]
async fn the_key_survives_a_restart() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("serper.db");
    {
        let mut world = World::open_at(&path).await;
        let replies = world
            .send(ClientMessage::SetSerperKey {
                api_key: Some(KEY.to_owned()),
            })
            .await;
        assert!(configured(&replies));
    }

    // A fresh server process reading the same database: no key was handed to
    // it, yet web_search is configured.
    let mut restarted = World::open_at(&path).await;
    assert!(!wire(&restarted.send(ClientMessage::GetServerConfig).await).contains(KEY));
    assert!(configured(
        &restarted.send(ClientMessage::GetServerConfig).await
    ));
}
