use std::{collections::HashMap, ops::Deref, path::Path, sync::Arc};

use tokio::sync::RwLock;

use ri_session::SessionManager;
use tokio::sync::mpsc;

use crate::server::db::session::SessionRepository;
use crate::server::{db, subscribe_to_session, ActiveProfileState};
use ri_sdk::protocol::ServerMessage;

/// Owns the live, per-server session map.
#[derive(Clone, Default)]
pub(crate) struct SessionHub {
    sessions: Arc<RwLock<HashMap<String, Arc<SessionManager>>>>,
}

impl Deref for SessionHub {
    type Target = RwLock<HashMap<String, Arc<SessionManager>>>;

    fn deref(&self) -> &Self::Target {
        &self.sessions
    }
}

impl SessionHub {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) async fn ensure_prompt_session(
        &self,
        cwd: &Path,
        active_profile: &ActiveProfileState,
        current_session: &mut Option<Arc<SessionManager>>,
        db: &db::Database,
        subscribers: &RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>,
        tx: mpsc::UnboundedSender<ServerMessage>,
    ) -> Arc<SessionManager> {
        if let Some(session) = current_session.as_ref() {
            return session.clone();
        }
        let _ = active_profile;
        let session = SessionManager::create(db.pool().clone().into(), cwd, None, None)
            .with_read_pool(db.read_pool().clone().into());
        let session_arc = Arc::new(session);
        let session_id = session_arc.get_session_id().to_string();
        db.ensure_session(session_arc.get_session_id()).await;
        self.write().await.insert(
            session_arc.get_session_id().to_string(),
            session_arc.clone(),
        );
        subscribe_to_session(subscribers, &session_id, tx).await;
        *current_session = Some(session_arc.clone());
        session_arc
    }

    /// Resolve a specific existing session by id (from memory or SQLite) and
    /// ensure the caller is subscribed to its broadcasts. Returns `None` if the
    /// session does not exist so explicit-target prompts fail closed instead of
    /// diverting to another session.
    pub(crate) async fn resolve_existing_session(
        &self,
        session_id: &str,
        cwd: &Path,
        db: &db::Database,
        subscribers: &RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>,
        tx: mpsc::UnboundedSender<ServerMessage>,
    ) -> Option<Arc<SessionManager>> {
        if let Some(session) = self.read().await.get(session_id).cloned() {
            subscribe_to_session(subscribers, session_id, tx).await;
            return Some(session);
        }
        if !db.session_exists(session_id).await {
            return None;
        }
        let session = Arc::new(
            SessionManager::create(db.pool().clone().into(), cwd, Some(session_id), None)
                .with_read_pool(db.read_pool().clone().into()),
        );
        if session.load_from_db().await.is_err() {
            return None;
        }
        let session = {
            let mut sessions = self.write().await;
            sessions
                .entry(session_id.to_string())
                .or_insert(session)
                .clone()
        };
        subscribe_to_session(subscribers, session_id, tx).await;
        Some(session)
    }
}
