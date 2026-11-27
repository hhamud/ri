//! One client's application session: the state the desktop protocol used to
//! keep inside its socket loop.
//!
//! The `/v2/rpc` adapter drives this state machine through dedicated interactive
//! methods and the remaining `app.command` operations, so
//! "prompt", "interrupt", "attach session" and every dispatched operation have
//! exactly one implementation. Nothing here knows how the messages are carried.

use ri_session::SessionManager;
use ri_sdk::{
    protocol::{ClientMessage, ErrorCode, ServerMessage},
};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::mpsc;

use super::{
    dispatch,
    helpers::{
        apply_profile_defaults, hydrate_active_model_from_provider, persist_active_model,
        resolve_attachments, resolve_startup_profile,
    },
    session_engine, subscribe_to_session,
    types::{ActiveModelState, ActiveProfileState, ClientMessageContext},
    Server,
};

/// Whether the connection should keep serving after a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keep {
    Serving,
    /// The message ended the session: the transport must close.
    Close,
}

pub(crate) struct AppConnection {
    server: Server,
    cwd: PathBuf,
    tx: mpsc::UnboundedSender<ServerMessage>,
    current_session: Option<Arc<SessionManager>>,
    active_model: ActiveModelState,
    active_profile: ActiveProfileState,
    edit_handle: Option<tokio::task::JoinHandle<()>>,
}

impl AppConnection {
    /// Open the per-connection state. `Err` carries a ready-to-send message.
    pub(crate) async fn open(
        server: Server,
        tx: mpsc::UnboundedSender<ServerMessage>,
    ) -> Result<Self, String> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let active_model = ActiveModelState::from_model_config(&server.model_config);
        let active_profile = match resolve_startup_profile(server.db.as_ref(), &cwd).await {
            Ok(profile) => profile,
            Err(err) => {
                return Err(format!("Failed to resolve startup profile: {}", err));
            }
        };
        subscribe_to_session(server.subscriber_map.as_ref(), "__sessions__", tx.clone()).await;
        Ok(Self {
            server,
            cwd,
            tx,
            current_session: None,
            active_model,
            active_profile,
            edit_handle: None,
        })
    }

    pub(crate) async fn handle(&mut self, message: ClientMessage) -> Keep {
        match message {
            ClientMessage::Prompt {
                content,
                session_id,
                attachments,
                mode,
            } => self.prompt(session_id, content, attachments, mode).await,
            ClientMessage::Interrupt => {
                self.interrupt(None).await;
                Keep::Serving
            }
            ClientMessage::InterruptSession { session_id } => {
                self.interrupt(Some(session_id)).await;
                Keep::Serving
            }
            other => {
                self.dispatch(other).await;
                Keep::Serving
            }
        }
    }

    async fn prompt(
        &mut self,
        target_session_id: Option<String>,
        content: String,
        attachments: Option<Vec<ri_sdk::protocol::AttachmentSpec>>,
        mode: ri_sdk::protocol::PromptMode,
    ) -> Keep {
        let session = match target_session_id {
            Some(target_id) => {
                match self
                    .server
                    .sessions
                    .resolve_existing_session(
                        &target_id,
                        &self.cwd,
                        self.server.db.as_ref(),
                        self.server.subscriber_map.as_ref(),
                        self.tx.clone(),
                    )
                    .await
                {
                    Some(session) => session,
                    None => {
                        let _ = self.tx.send(ServerMessage::error(
                            ErrorCode::SessionNotFound,
                            format!("Session not found: {target_id}"),
                        ));
                        return Keep::Serving;
                    }
                }
            }
            None => {
                self.server
                    .sessions
                    .ensure_prompt_session(
                        &self.cwd,
                        &self.active_profile,
                        &mut self.current_session,
                        self.server.db.as_ref(),
                        self.server.subscriber_map.as_ref(),
                        self.tx.clone(),
                    )
                    .await
            }
        };
        let session_id = session.get_session_id().to_string();

        // Always resolve by session id — never cache across session switches, or
        // a prompt or interrupt hits the wrong engine.
        let handle = {
            let mut engines = self.server.session_engines.write().await;
            if let Some(handle) = engines.get(&session_id) {
                handle.clone()
            } else {
                let handle = session_engine::SessionEngine::spawn(
                    self.server.engine_services(),
                    session.clone(),
                    self.active_model.model_id.clone(),
                    self.active_profile.id().to_string(),
                );
                engines.insert(session_id.clone(), handle.clone());
                handle
            }
        };

        if let Err(error) = apply_profile_defaults(
            self.server.db.as_ref(),
            &session,
            &mut self.active_model,
            &self.active_profile,
        )
        .await
        {
            let _ = self.tx.send(ServerMessage::error(
                ErrorCode::InternalError,
                format!("Failed to persist session configuration: {error}"),
            ));
            return Keep::Close;
        }
        let api_url = self.active_model.api_url.clone();
        hydrate_active_model_from_provider(
            &api_url,
            self.server.api_key.as_deref(),
            &mut self.active_model,
        )
        .await;
        if let Err(error) = persist_active_model(&session, &self.active_model).await {
            let _ = self.tx.send(ServerMessage::error(
                ErrorCode::InternalError,
                format!("Failed to persist session configuration: {error}"),
            ));
            return Keep::Close;
        }

        // Derived from the engine's token so an interrupt propagates into the
        // in-flight prompt: streaming aborts and the tool loop stops.
        let cancel_token = handle.cancel_token.child_token();

        // Compaction-aware history: the summary of folded steps plus the live
        // tail, never the full log.
        let model_context = session.build_model_context().await;
        let history = model_context.messages;
        let compacted_summary = model_context.summary.map(|summary| summary.text);

        let workspace_dir = session_workspace_root(self.server.db.as_ref(), &session_id)
            .await
            .unwrap_or_else(|| self.cwd.clone());
        let workspace_id = {
            use crate::server::db::session::SessionRepository;
            self.server.db.get_session_workspace(&session_id).await
        };
        let resolved = resolve_attachments(
            attachments.as_ref(),
            self.server.db.as_ref(),
            workspace_id.as_deref().unwrap_or_default(),
            &workspace_dir,
        )
        .await;

        let sent = handle.prompt_tx.send(session_engine::PromptRequest {
            completion: None,
            content,
            history,
            compacted_summary,
            tx: self.tx.clone(),
            cancel_token,
            attachments: resolved,
            supports_vision: self.active_model.supports_vision,
            mode,
            instructions: None,
        });
        if sent.is_err() {
            let _ = self.tx.send(ServerMessage::error(
                ErrorCode::InternalError,
                "Engine task has shut down.".to_string(),
            ));
        }
        Keep::Serving
    }

    async fn interrupt(&mut self, target_session_id: Option<String>) {
        // Resolve the engine by explicit target_session_id when provided,
        // falling back to current_session only for legacy untargeted interrupts.
        let target_session = match &target_session_id {
            Some(target_id) => self.server.sessions.read().await.get(target_id).cloned(),
            None => self.current_session.clone(),
        };
        let abort_edit = match (&target_session_id, &self.current_session) {
            (None, _) => true,
            (Some(target_id), Some(current)) => current.get_session_id() == target_id,
            (Some(_), None) => false,
        };
        if let Some(session) = target_session {
            let session_id = session.get_session_id().to_string();
            let mut engines = self.server.session_engines.write().await;
            if let Some(existing) = engines.get(&session_id) {
                existing.cancel_token.cancel();
            }
            // Respawn so the session stays usable after the interrupt.
            let new_handle = session_engine::SessionEngine::spawn(
                self.server.engine_services(),
                session.clone(),
                self.active_model.model_id.clone(),
                self.active_profile.id().to_string(),
            );
            engines.insert(session_id, new_handle);
        }
        if abort_edit {
            if let Some(handle) = self.edit_handle.take() {
                handle.abort();
            }
        }
        let _ = self.tx.send(ServerMessage::interaction_interrupted());
        let snapshot_session = target_session_id.or_else(|| {
            self.current_session
                .as_ref()
                .map(|session| session.get_session_id().to_string())
        });
        super::helpers::send_empty_task_snapshot(&self.tx, snapshot_session);
    }

    async fn dispatch(&mut self, message: ClientMessage) {
        let context = ClientMessageContext {
            runtime: self.server.runtime.clone(),
            tx: &self.tx,
            tool_registry: self.server.tool_registry.clone(),
            http_client: self.server.http_client.clone(),
            model_config: self.server.model_config.clone(),
            api_key: self.server.api_key.clone(),
            sessions: self.server.sessions.clone(),
            cwd: &self.cwd,
            db: self.server.db.clone(),
            subscribers: self.server.subscriber_map.clone(),
            session_engines: self.server.session_engines.clone(),
            usage_store: self.server.usage_store.clone(),
            cage_coordinator: self.server.cage_coordinator.clone(),
            edit_handle: Some(&mut self.edit_handle),
        };
        dispatch::handle_client_message(
            message,
            context,
            &mut self.active_model,
            &mut self.active_profile,
            &mut self.current_session,
        )
        .await;
    }

    /// Drop this connection's subscriptions and any work it started.
    pub(crate) async fn close(&mut self) {
        if let Some(handle) = self.edit_handle.take() {
            handle.abort();
        }
        let mut map = self.server.subscriber_map.write().await;
        map.retain(|_session_id, senders| {
            senders.retain(|sender| !sender.same_channel(&self.tx));
            !senders.is_empty()
        });
    }
}

/// Resolve the session's registered workspace root from the DB.
///
/// Returns `None` when the session has no workspace or the workspace has an
/// empty `root_dir`; callers fall back to the process cwd.
async fn session_workspace_root(
    db: &crate::server::db::Database,
    session_id: &str,
) -> Option<PathBuf> {
    use crate::server::db::session::SessionRepository;
    let workspace_id = db.get_session_workspace(session_id).await?;
    let store = crate::workspaces::WorkspaceStore::new(
        db.pool().clone(),
        crate::workspaces::WorkspaceStore::default_base_dir(),
    );
    let workspace = store.workspaces().get(&workspace_id).await.ok()??;
    if workspace.root_dir.is_empty() {
        return None;
    }
    Some(PathBuf::from(workspace.root_dir))
}
