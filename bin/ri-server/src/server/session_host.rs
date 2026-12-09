use ri_session::SessionManager;
use std::sync::Arc;

use ri_sdk::config::ModelConfig;

use super::{
    session_engine::{EngineServices, SessionEngine, SessionEngineHandle},
    session_hub::SessionHub,
};

#[derive(Clone)]
pub(crate) struct SessionHost {
    services: EngineServices,
    sessions: SessionHub,
}

impl SessionHost {
    pub(crate) fn new(services: EngineServices, sessions: SessionHub) -> Self {
        Self { services, sessions }
    }

    #[cfg(test)]
    pub(crate) fn tool_registry(&self) -> &ri_sdk::registry::ToolRegistry {
        &self.services.tool_registry
    }

    pub(crate) async fn open_engine(
        &self,
        session: Arc<SessionManager>,
        model: ModelConfig,
        provider: String,
    ) -> SessionEngineHandle {
        let session_id = session.get_session_id().to_string();
        let handle = SessionEngine::spawn(
            EngineServices {
                model_config: model.clone(),
                ..self.services.clone()
            },
            session.clone(),
            model.model.clone(),
            provider,
        );
        self.services
            .session_engines
            .write()
            .await
            .insert(session_id.clone(), handle.clone());
        self.sessions.write().await.insert(session_id, session);
        handle
    }

    pub(crate) async fn close_engine(&self, session_id: &str, handle: &SessionEngineHandle) {
        handle.cancel_token.cancel();
        self.services
            .session_engines
            .write()
            .await
            .remove(session_id);
        self.sessions.write().await.remove(session_id);
        crate::server::dispatch::session::broadcast_sessions_list(
            self.services.db.as_ref(),
            &self.services.subscriber_map,
            &self.services.session_engines,
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::{SessionHost, SessionHub};
    use crate::server::db::{session::SessionRepository, Database};
    use crate::server::dispatch::session::build_sessions_list;
    use crate::server::session_engine::{EngineServices, SessionEngineHandle};
    use ri_sdk::config::ModelConfig;
    use ri_sdk::protocol::ServerMessage;
    use ri_sdk::registry::ToolRegistry;
    use std::{
        collections::HashMap,
        sync::{atomic::AtomicBool, Arc},
    };
    use tokio::sync::{mpsc, RwLock};
    use tokio_util::sync::CancellationToken;

    async fn host(
        db: Arc<Database>,
    ) -> (
        SessionHost,
        mpsc::UnboundedReceiver<ServerMessage>,
        Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    ) {
        let subscriber_map = Arc::new(RwLock::new(HashMap::new()));
        let (tx, rx) = mpsc::unbounded_channel();
        subscriber_map
            .write()
            .await
            .insert("parent".to_string(), vec![tx]);
        let session_engines = Arc::new(RwLock::new(HashMap::new()));
        let services = EngineServices {
            tool_registry: Arc::new(ToolRegistry::new()),
            http_client: reqwest::Client::builder().no_proxy().build().unwrap(),
            model_config: ModelConfig::default(),
            usage: crate::usage_tracking::UsageStore::open(db.pool().clone(), None).await,
            subscriber_map,
            session_engines: session_engines.clone(),
            db,
            cage_coordinator: Arc::new(crate::cage::CageCoordinator::new(Default::default())),
        };
        (
            SessionHost::new(services, SessionHub::new()),
            rx,
            session_engines,
        )
    }

    #[tokio::test]
    async fn closing_a_child_engine_announces_it_idle() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Arc::new(Database::open(&dir.path().join("child.db")).await.unwrap());
        db.upsert_session("parent", "Parent").await.unwrap();
        db.upsert_session("child", "Child").await.unwrap();
        sqlx::query(
            "INSERT INTO subagent_runs (session_id, parent_session_id, node_id, working_dir, status) \
             VALUES ('child', 'parent', 'api', '/tmp', 'running')",
        )
        .execute(db.pool())
        .await
        .unwrap();

        let (host, mut events, engines) = host(db.clone()).await;
        let (prompt_tx, _prompt_rx) = mpsc::unbounded_channel();
        let handle = SessionEngineHandle {
            prompt_tx,
            cancel_token: CancellationToken::new(),
            running: Arc::new(AtomicBool::new(true)),
        };
        engines
            .write()
            .await
            .insert("child".to_string(), handle.clone());

        let ServerMessage::SessionsList { sessions } = build_sessions_list(&db, &engines).await
        else {
            panic!("the list message is what this builds");
        };
        assert!(sessions
            .iter()
            .find(|s| s.session_id == "child")
            .unwrap()
            .run_state
            .is_running());

        host.close_engine("child", &handle).await;

        let child = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match events.recv().await {
                    Some(ServerMessage::SessionsList { sessions }) => {
                        break sessions
                            .into_iter()
                            .find(|s| s.session_id == "child")
                            .expect("the child stays listed after its turn");
                    }
                    Some(_) => continue,
                    None => panic!("closing the engine announced nothing"),
                }
            }
        })
        .await
        .expect("closing a child's engine announced nothing");
        assert_eq!(
            child.run_state,
            ri_sdk::message::RunState::Idle,
            "a finished child must not keep reading as Running"
        );
    }
}
