use std::{collections::HashMap, sync::Arc};

use async_trait::async_trait;
use ri_sdk::protocol::{PromptMode, ServerMessage};
use tokio::sync::{mpsc, RwLock};

use super::{
    db::Database,
    session_engine::{PromptRequest, SessionEngineHandle},
    session_hub::SessionHub,
};

const MAX_PENDING_ALERTS: i64 = 64;

#[async_trait]
pub(crate) trait AlertSink: Send + Sync {
    async fn alert(&self, session_id: &str, run_id: &str, content: String) -> Result<(), String>;
}

pub(crate) async fn enqueue(
    db: &Database,
    session_id: &str,
    run_id: &str,
    content: &str,
) -> Result<i64, sqlx::Error> {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO pending_alerts (session_id, run_id, content) VALUES (?, ?, ?) RETURNING id",
    )
    .bind(session_id)
    .bind(run_id)
    .bind(content)
    .fetch_one(db.pool())
    .await?;
    sqlx::query(
        "DELETE FROM pending_alerts WHERE id NOT IN \
         (SELECT id FROM pending_alerts ORDER BY id DESC LIMIT ?)",
    )
    .bind(MAX_PENDING_ALERTS)
    .execute(db.pool())
    .await?;
    Ok(id)
}

pub(crate) async fn announce_interrupted_runs(db: &Database) -> usize {
    let orphans = match sqlx::query_as::<_, (String, String)>(
        "SELECT DISTINCT run_id, parent_session_id FROM subagent_runs \
         WHERE status = 'running' AND run_id != ''",
    )
    .fetch_all(db.pool())
    .await
    {
        Ok(orphans) => orphans,
        Err(error) => {
            log::warn!("alerts: cannot look for interrupted runs: {error}");
            return 0;
        }
    };
    if let Err(error) =
        sqlx::query("UPDATE subagent_runs SET status = 'interrupted' WHERE status = 'running'")
            .execute(db.pool())
            .await
    {
        log::warn!("alerts: cannot mark interrupted runs: {error}");
        return 0;
    }
    for (run_id, parent) in &orphans {
        let content = format!(
            "[subagents] run {run_id} was interrupted by a server restart: its children stopped \
             before finishing. Their transcripts and any partial output are in this workspace's \
             database (`subagent_runs`); start the work again with `subagents run` if you still \
             need it. Node output already reported is unaffected."
        );
        if let Err(error) = enqueue(db, parent, run_id, &content).await {
            log::warn!("alerts: cannot queue the restart notice for {parent}: {error}");
        }
    }
    orphans.len()
}

pub(crate) async fn take_pending(db: &Database, session_id: &str) -> Vec<(i64, String)> {
    match sqlx::query_as::<_, (i64, String)>(
        "SELECT id, content FROM pending_alerts WHERE session_id = ? ORDER BY id",
    )
    .bind(session_id)
    .fetch_all(db.pool())
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            log::warn!("alerts: cannot read the queue for {session_id}: {error}");
            Vec::new()
        }
    }
}

pub(crate) async fn delivered(db: &Database, id: i64) {
    if let Err(error) = sqlx::query("DELETE FROM pending_alerts WHERE id = ?")
        .bind(id)
        .execute(db.pool())
        .await
    {
        log::warn!("alerts: cannot clear delivered alert {id}: {error}");
    }
}

#[derive(Clone)]
pub(crate) struct SessionAlerts {
    db: Arc<Database>,
    sessions: SessionHub,
    engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    subscribers: Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
}

impl SessionAlerts {
    pub(crate) fn new(
        db: Arc<Database>,
        sessions: SessionHub,
        engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
        subscribers: Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    ) -> Self {
        Self {
            db,
            sessions,
            engines,
            subscribers,
        }
    }
}

#[expect(
    clippy::type_complexity,
    reason = "the subscriber map is the server's shared fan-out handle; a newtype would only rename the same type at every call site"
)]
pub(crate) fn fanout(
    subscribers: &Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    session_id: &str,
) -> mpsc::UnboundedSender<ServerMessage> {
    let (tx, mut rx) = mpsc::unbounded_channel::<ServerMessage>();
    let subscribers = subscribers.clone();
    let session_id = session_id.to_string();
    tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            let mut map = subscribers.write().await;
            if let Some(senders) = map.get_mut(&session_id) {
                senders.retain(|sender| sender.send(message.clone()).is_ok());
            }
        }
    });
    tx
}

impl SessionAlerts {
    async fn post(&self, session_id: &str, content: String) -> Result<(), String> {
        let handle = self
            .engines
            .read()
            .await
            .get(session_id)
            .cloned()
            .ok_or_else(|| format!("session {session_id} has no running engine"))?;
        let session = self
            .sessions
            .read()
            .await
            .get(session_id)
            .cloned()
            .ok_or_else(|| format!("session {session_id} is not open"))?;
        let context = session.build_model_context().await;
        let request = PromptRequest {
            completion: None,
            content,
            history: context.messages,
            compacted_summary: context.summary.map(|summary| summary.text),
            tx: fanout(&self.subscribers, session_id),
            cancel_token: handle.cancel_token.child_token(),
            attachments: None,
            supports_vision: false,
            mode: PromptMode::FollowUp,
            instructions: None,
        };
        handle
            .prompt_tx
            .send(request)
            .map_err(|_| format!("session {session_id} engine has shut down"))
    }
}

#[async_trait]
impl AlertSink for SessionAlerts {
    async fn alert(&self, session_id: &str, run_id: &str, content: String) -> Result<(), String> {
        let id = match enqueue(&self.db, session_id, run_id, &content).await {
            Ok(id) => Some(id),
            Err(error) => {
                log::warn!("alerts: cannot queue the alert for {session_id}: {error}");
                None
            }
        };
        match self.post(session_id, content).await {
            Ok(()) => {
                if let Some(id) = id {
                    delivered(&self.db, id).await;
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
pub(crate) struct RecordingSink {
    alerts: mpsc::UnboundedSender<(String, String)>,
}

#[cfg(test)]
impl RecordingSink {
    pub(crate) fn new() -> (Self, mpsc::UnboundedReceiver<(String, String)>) {
        let (alerts, receiver) = mpsc::unbounded_channel();
        (Self { alerts }, receiver)
    }
}

#[cfg(test)]
#[async_trait]
impl AlertSink for RecordingSink {
    async fn alert(&self, session_id: &str, _run_id: &str, content: String) -> Result<(), String> {
        self.alerts
            .send((session_id.to_string(), content))
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::session::SessionRepository;
    use std::{path::PathBuf, sync::atomic::AtomicBool};

    async fn harness() -> (
        tempfile::TempDir,
        SessionAlerts,
        mpsc::UnboundedReceiver<PromptRequest>,
        Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            crate::server::db::Database::open(&dir.path().join("alerts.db"))
                .await
                .unwrap(),
        );
        db.ensure_session("parent").await;
        let session = Arc::new(ri_session::SessionManager::create(
            Arc::new(db.pool().clone()),
            &PathBuf::from("/workspace"),
            Some("parent"),
            None,
        ));
        let hub = SessionHub::new();
        hub.write().await.insert("parent".to_string(), session);

        let (prompt_tx, prompt_rx) = mpsc::unbounded_channel();
        let engines = Arc::new(RwLock::new(HashMap::from([(
            "parent".to_string(),
            SessionEngineHandle {
                prompt_tx,
                cancel_token: tokio_util::sync::CancellationToken::new(),
                running: Arc::new(AtomicBool::new(false)),
            },
        )])));
        let subscribers = Arc::new(RwLock::new(HashMap::new()));
        let alerts = SessionAlerts::new(db.clone(), hub, engines, subscribers.clone());
        (dir, alerts, prompt_rx, subscribers)
    }

    async fn pending_rows(alerts: &SessionAlerts, session_id: &str) -> Vec<(String, String)> {
        sqlx::query_as(
            "SELECT run_id, content FROM pending_alerts WHERE session_id = ? ORDER BY id",
        )
        .bind(session_id)
        .fetch_all(alerts.db.pool())
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn an_alert_that_cannot_be_delivered_waits_for_the_next_engine() {
        let (_dir, alerts, _prompts, _subs) = harness().await;
        alerts.engines.write().await.remove("parent");

        let error = alerts
            .alert("parent", "r-9", "run r-9 finished".into())
            .await
            .unwrap_err();
        assert!(error.contains("no running engine"), "{error}");
        assert_eq!(
            pending_rows(&alerts, "parent").await,
            vec![("r-9".to_string(), "run r-9 finished".to_string())],
            "the undelivered alert is kept"
        );

        let queued = take_pending(&alerts.db, "parent").await;
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].1, "run r-9 finished");
        delivered(&alerts.db, queued[0].0).await;
        assert!(pending_rows(&alerts, "parent").await.is_empty());
    }

    #[tokio::test]
    async fn a_delivered_alert_is_not_left_queued() {
        let (_dir, alerts, mut prompts, _subs) = harness().await;
        alerts.alert("parent", "r-1", "first".into()).await.unwrap();
        assert_eq!(prompts.recv().await.unwrap().content, "first");
        assert!(pending_rows(&alerts, "parent").await.is_empty());
    }

    #[tokio::test]
    async fn the_undelivered_queue_is_bounded() {
        let (_dir, alerts, _prompts, _subs) = harness().await;
        alerts.engines.write().await.remove("parent");
        for index in 0..(MAX_PENDING_ALERTS + 5) {
            let _ = alerts.alert("parent", "r", format!("alert {index}")).await;
        }
        let queued = pending_rows(&alerts, "parent").await;
        assert_eq!(queued.len() as i64, MAX_PENDING_ALERTS);
        assert_eq!(queued.first().unwrap().1, "alert 5", "oldest are dropped");
        assert_eq!(queued.last().unwrap().1, "alert 68", "newest are kept");
    }

    #[tokio::test]
    async fn interrupted_runs_are_announced_once() {
        let (_dir, alerts, _prompts, _subs) = harness().await;
        for node in ["api", "tests"] {
            alerts
                .db
                .upsert_session(&format!("child-{node}"), node)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO subagent_runs \
                 (session_id, parent_session_id, node_id, run_id, working_dir, status) \
                 VALUES (?, 'parent', ?, 'r-cut', '/workspace', 'running')",
            )
            .bind(format!("child-{node}"))
            .bind(node)
            .execute(alerts.db.pool())
            .await
            .unwrap();
        }

        assert_eq!(announce_interrupted_runs(&alerts.db).await, 1);
        let queued = pending_rows(&alerts, "parent").await;
        assert_eq!(queued.len(), 1, "one notice per run, not per node");
        assert!(queued[0].1.contains("r-cut"), "{queued:?}");
        assert!(queued[0].1.contains("restart"), "{queued:?}");
        let status: (String,) =
            sqlx::query_as("SELECT status FROM subagent_runs WHERE session_id = 'child-api'")
                .fetch_one(alerts.db.pool())
                .await
                .unwrap();
        assert_eq!(status.0, "interrupted");

        assert_eq!(announce_interrupted_runs(&alerts.db).await, 0);
        assert_eq!(pending_rows(&alerts, "parent").await.len(), 1);
    }

    #[tokio::test]
    async fn an_alert_becomes_the_parents_next_turn() {
        let (_dir, alerts, mut prompts, _subs) = harness().await;
        alerts
            .alert("parent", "r-1", "run r-1 finished".into())
            .await
            .unwrap();
        let request = prompts
            .recv()
            .await
            .expect("the engine was handed the alert");
        assert_eq!(request.content, "run r-1 finished");
        assert!(matches!(request.mode, PromptMode::FollowUp));
        assert!(request.attachments.is_none());
        assert!(!request.supports_vision);
    }

    #[tokio::test]
    async fn the_alert_reaches_clients_viewing_the_session() {
        let (_dir, alerts, mut prompts, subscribers) = harness().await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        subscribers
            .write()
            .await
            .entry("parent".to_string())
            .or_default()
            .push(tx);

        alerts
            .alert("parent", "r-1", "digest".into())
            .await
            .unwrap();
        let request = prompts.recv().await.unwrap();
        let _ = request
            .tx
            .send(ServerMessage::processing_status("parent", true, 0));
        let forwarded = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("subscriber saw nothing")
            .expect("subscriber channel closed");
        assert!(matches!(forwarded, ServerMessage::ProcessingStatus { .. }));
    }

    #[tokio::test]
    async fn an_alert_without_a_live_engine_is_an_error_not_a_hang() {
        let (_dir, alerts, _prompts, _subs) = harness().await;
        let error = alerts
            .alert("closed", "r-2", "digest".into())
            .await
            .unwrap_err();
        assert!(error.contains("no running engine"), "{error}");
        assert!(alerts.alert("parent", "r-3", String::new()).await.is_ok());
    }
}
