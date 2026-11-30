//! Session dispatch handlers extracted for readability.
//! Each function handles a ClientMessage variant related to session lifecycle, tree, and messages.

use super::super::{db, session_engine::SessionEngineHandle, subscribe_to_session};
use crate::server::helpers::{
    apply_profile_defaults, hydrate_active_model_from_provider, persist_active_model,
    restore_active_model_from_session, send_session_authenticated_history,
};
use crate::server::{
    db::session::SessionRepository,
    types::{ActiveModelState, ActiveProfileState},
};
use ri_sdk::{
    config::ModelConfig,
    protocol::{ErrorCode, ServerMessage},
    registry::ToolRegistry,
    session::SessionEntry,
};
use ri_session::SessionManager;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc},
};
use tokio::sync::{mpsc, RwLock};

pub(crate) struct DispatchCtx<'a> {
    pub runtime: &'a crate::runtime_config::RuntimeConfig,
    pub(crate) tx: &'a mpsc::UnboundedSender<ServerMessage>,
    pub(crate) tool_registry: &'a Arc<ToolRegistry>,
    pub(crate) http_client: &'a reqwest::Client,
    pub(crate) model_config: &'a ModelConfig,
    pub(crate) api_key: &'a Option<String>,
    pub(crate) sessions: &'a crate::server::session_hub::SessionHub,
    pub(crate) cwd: &'a Path,
    pub(crate) db: &'a Arc<db::Database>,
    pub(crate) session_engines: &'a Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    #[allow(clippy::type_complexity)]
    pub(crate) subscribers:
        &'a Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    pub(crate) usage_store: &'a crate::usage_tracking::UsageStore,
    pub(crate) cage_coordinator: &'a Arc<crate::cage::CageCoordinator>,
}

/// Owned snapshot of the dispatch context for work that outlives a single
/// request.
///
/// The per-connection loop serialises messages that touch connection-scoped
/// state (selected session, model, profile). Commands that only touch shared
/// server state — archive cleanup, provider/config changes, workspace queries,
/// usage — can run on their own task. Cloning the shared handles here lets
/// those commands outlive the request while the connection keeps serving
/// session switches and attaches.
pub(crate) struct OwnedDispatchCtx {
    pub(crate) runtime: Arc<crate::runtime_config::RuntimeConfig>,
    pub(crate) tx: mpsc::UnboundedSender<ServerMessage>,
    pub(crate) tool_registry: Arc<ToolRegistry>,
    pub(crate) http_client: reqwest::Client,
    pub(crate) model_config: ModelConfig,
    pub(crate) api_key: Option<String>,
    pub(crate) sessions: crate::server::session_hub::SessionHub,
    pub(crate) cwd: PathBuf,
    pub(crate) db: Arc<db::Database>,
    pub(crate) session_engines: Arc<RwLock<HashMap<String, SessionEngineHandle>>>,
    pub(crate) subscribers: Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>,
    pub(crate) usage_store: crate::usage_tracking::UsageStore,
    pub(crate) cage_coordinator: Arc<crate::cage::CageCoordinator>,
}

impl OwnedDispatchCtx {
    pub(crate) fn new(ctx: &crate::server::types::ClientMessageContext<'_>) -> Self {
        Self {
            runtime: ctx.runtime.clone(),
            tx: ctx.tx.clone(),
            tool_registry: ctx.tool_registry.clone(),
            http_client: ctx.http_client.clone(),
            model_config: ctx.model_config.clone(),
            api_key: ctx.api_key.clone(),
            sessions: ctx.sessions.clone(),
            cwd: ctx.cwd.to_path_buf(),
            db: ctx.db.clone(),
            session_engines: ctx.session_engines.clone(),
            subscribers: ctx.subscribers.clone(),
            usage_store: ctx.usage_store.clone(),
            cage_coordinator: ctx.cage_coordinator.clone(),
        }
    }

    /// Borrow this snapshot as a full client-message context.
    ///
    /// Used for detached dispatches. The connection's `edit_handle` is
    /// intentionally absent: detached messages are connection-independent and
    /// must not mutate the in-flight edit slot.
    pub(crate) fn as_client_context(&self) -> crate::server::types::ClientMessageContext<'_> {
        crate::server::types::ClientMessageContext {
            runtime: self.runtime.clone(),
            tx: &self.tx,
            tool_registry: self.tool_registry.clone(),
            http_client: self.http_client.clone(),
            model_config: self.model_config.clone(),
            api_key: self.api_key.clone(),
            sessions: self.sessions.clone(),
            cwd: self.cwd.as_path(),
            db: self.db.clone(),
            subscribers: self.subscribers.clone(),
            session_engines: self.session_engines.clone(),
            usage_store: self.usage_store.clone(),
            cage_coordinator: self.cage_coordinator.clone(),
            edit_handle: None,
        }
    }
}

/// Registered workspace for this session, or the session cwd.
///
/// Prompts and direct tool calls both run here. The cage policy allows
/// this directory and denies the rest.
pub(crate) async fn direct_tool_working_dir(
    db: &db::Database,
    session: Option<&Arc<SessionManager>>,
) -> anyhow::Result<PathBuf> {
    let Some(session) = session else {
        return Ok(std::env::current_dir().unwrap_or_default());
    };

    let session_id = session.get_session_id();
    if let Some((working_dir,)) =
        sqlx::query_as::<_, (String,)>("SELECT working_dir FROM subagent_runs WHERE session_id = ?")
            .bind(session_id)
            .fetch_optional(db.read_pool())
            .await?
    {
        anyhow::ensure!(
            db.session_archived(session_id).await == Some(false),
            "session is archived"
        );
        let dir = PathBuf::from(working_dir);
        anyhow::ensure!(
            dir.is_dir(),
            "subagent workspace is missing: {}",
            dir.display()
        );
        return Ok(dir);
    }
    if let Some(worktree) = crate::workspaces::session_worktrees::get(db, session_id).await? {
        anyhow::ensure!(
            db.session_archived(session_id).await == Some(false),
            "session is archived"
        );
        let working_dir = worktree.working_dir();
        anyhow::ensure!(
            working_dir.is_dir(),
            "session worktree is missing: {}",
            working_dir.display()
        );
        return Ok(working_dir);
    }
    if let Some(workspace_id) = db.get_session_workspace(session_id).await {
        let store = crate::workspaces::WorkspaceStore::with_read_pool(
            db.pool().clone(),
            db.read_pool().clone(),
            crate::workspaces::WorkspaceStore::default_base_dir(),
        );
        if let Ok(Some(workspace)) = store.workspaces().get(&workspace_id).await {
            if !workspace.root_dir.is_empty() {
                return Ok(Path::new(&workspace.root_dir).to_path_buf());
            }
        }
    }

    Ok(session.get_cwd().to_path_buf())
}

/// Resolve the working directory taking the session's active `SessionAccessPolicy`
/// into account.
///
/// In `FullHost` mode, sessions not attached to a specific project workspace
/// (i.e. `"general"` or unset, with no managed worktree or subagent run) start
/// in `$HOME` rather than the internal `"general"` scratch workspace.
pub(crate) async fn direct_tool_working_dir_for_access(
    db: &db::Database,
    session: Option<&Arc<SessionManager>>,
    access: &ri_sdk::protocol::SessionAccessPolicy,
) -> anyhow::Result<PathBuf> {
    if access.mode == ri_sdk::protocol::SessionAccessMode::FullHost {
        if let Some(session) = session {
            let session_id = session.get_session_id();
            let has_subagent = sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM subagent_runs WHERE session_id = ?",
            )
            .bind(session_id)
            .fetch_one(db.read_pool())
            .await
            .unwrap_or(0)
                > 0;
            let has_worktree = crate::workspaces::session_worktrees::get(db, session_id)
                .await
                .ok()
                .flatten()
                .is_some();
            if !has_subagent && !has_worktree {
                let ws_id = db.get_session_workspace(session_id).await;
                if ws_id.is_none() || ws_id.as_deref() == Some("general") {
                    if let Some(home) = dirs_next::home_dir() {
                        return Ok(home);
                    }
                }
            }
        }
    }
    direct_tool_working_dir(db, session).await
}

/// Resolve a displayable `effective_cwd` for a session ID (used in
/// `SessionAccessUpdated` broadcasts).
pub(crate) async fn effective_cwd_for_session_id(
    db: &db::Database,
    sessions: &crate::server::session_hub::SessionHub,
    session_id: &str,
    access: &ri_sdk::protocol::SessionAccessPolicy,
) -> String {
    let loaded = sessions.read().await.get(session_id).cloned();
    if let Some(session) = loaded {
        return direct_tool_working_dir_for_access(db, Some(&session), access)
            .await
            .ok()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
    }
    if let Some(worktree) = crate::workspaces::session_worktrees::get(db, session_id)
        .await
        .ok()
        .flatten()
    {
        return worktree.working_dir().display().to_string();
    }
    let ws_id = db.get_session_workspace(session_id).await;
    if access.mode == ri_sdk::protocol::SessionAccessMode::FullHost
        && (ws_id.is_none() || ws_id.as_deref() == Some("general"))
    {
        return dirs_next::home_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
    }
    if let Some(workspace_id) = ws_id {
        let store = crate::workspaces::WorkspaceStore::with_read_pool(
            db.pool().clone(),
            db.read_pool().clone(),
            crate::workspaces::WorkspaceStore::default_base_dir(),
        );
        if let Ok(Some(workspace)) = store.workspaces().get(&workspace_id).await {
            if !workspace.root_dir.is_empty() {
                return workspace.root_dir;
            }
        }
    }
    String::new()
}

pub(crate) async fn handle_get_tree(
    ctx: &DispatchCtx<'_>,
    current_session: &Option<Arc<SessionManager>>,
) {
    let session = match current_session.as_ref() {
        Some(s) => s,
        None => return,
    };

    let tree = session.get_tree_structure().await;
    let session_id = session.get_session_id().to_string();
    let mut nodes = Vec::new();

    fn build_nodes(
        tree: &HashMap<String, Vec<SessionEntry>>,
        parent_id: &str,
        depth: usize,
        session_id: &str,
        nodes: &mut Vec<ri_sdk::protocol::TreeNode>,
    ) {
        if let Some(children) = tree.get(parent_id) {
            for entry in children {
                let (role, preview, entry_type) = match entry {
                    SessionEntry::Message(msg) => {
                        let role = msg.message().role;
                        let preview = msg
                            .message()
                            .content
                            .clone()
                            .unwrap_or_default()
                            .chars()
                            .take(50)
                            .collect::<String>();
                        let entry_type = if msg.message().tool_calls.is_some() {
                            ri_sdk::message::EntryKind::ToolCall
                        } else {
                            ri_sdk::message::EntryKind::Message
                        };
                        (role, preview, entry_type)
                    }
                    SessionEntry::BranchSummary(summary) => (
                        ri_sdk::message::MessageRole::Assistant,
                        summary.summary.clone(),
                        ri_sdk::message::EntryKind::Branch,
                    ),
                    SessionEntry::ThinkingLevelChange(_) => (
                        ri_sdk::message::MessageRole::System,
                        "(thinking level change)".to_string(),
                        ri_sdk::message::EntryKind::ThinkingLevelChange,
                    ),
                    SessionEntry::ModelChange(_) => (
                        ri_sdk::message::MessageRole::System,
                        "(model change)".to_string(),
                        ri_sdk::message::EntryKind::ModelChange,
                    ),
                    _ => (
                        ri_sdk::message::MessageRole::System,
                        "(metadata)".to_string(),
                        ri_sdk::message::EntryKind::Other,
                    ),
                };

                let has_children = tree.contains_key(entry.id());
                nodes.push(ri_sdk::protocol::TreeNode {
                    id: entry.id().to_string(),
                    parent_id: if parent_id == session_id {
                        None
                    } else {
                        Some(parent_id.to_string())
                    },
                    role,
                    preview,
                    depth,
                    has_children,
                    entry_type,
                });

                build_nodes(tree, entry.id(), depth + 1, session_id, nodes);
            }
        }
    }

    build_nodes(&tree, &session_id, 0, &session_id, &mut nodes);
    let _ = ctx.tx.send(ServerMessage::TreeData { nodes });
}

pub(crate) async fn handle_return_to_parent(
    ctx: &DispatchCtx<'_>,
    current_session: &mut Option<Arc<SessionManager>>,
    active_model: &mut ActiveModelState,
    active_profile: &ActiveProfileState,
) {
    let tx = ctx.tx;
    let model_config = ctx.model_config;
    let api_key = ctx.api_key;
    let sessions = ctx.sessions;
    let tool_registry = ctx.tool_registry;
    if let Some(ref session) = current_session {
        if let Some(parent_id) = session.get_parent_session_id().await {
            let parent_session = {
                let sessions_guard = sessions.read().await;
                sessions_guard.get(&parent_id).cloned()
            };
            if let Some(parent) = parent_session {
                *current_session = Some(parent.clone());
                restore_active_model_from_session(
                    ctx.db.as_ref(),
                    active_model,
                    model_config,
                    current_session,
                )
                .await;
                let api_url = active_model.api_url.clone();
                hydrate_active_model_from_provider(&api_url, api_key.as_deref(), active_model)
                    .await;
                send_session_authenticated_history(
                    ctx.db,
                    tx,
                    model_config,
                    &parent,
                    active_model,
                    active_profile,
                )
                .await;
            } else if ctx.db.as_ref().session_exists(&parent_id).await {
                // Load parent from DB
                let new_session = SessionManager::create(
                    ctx.db.pool().clone().into(),
                    ctx.cwd,
                    Some(&parent_id),
                    None,
                )
                .with_read_pool(ctx.db.read_pool().clone().into());
                let parent_arc = Arc::new(new_session);
                if let Err(error) = parent_arc.load_from_db().await {
                    let _ = ctx.tx.send(ServerMessage::error(
                        ErrorCode::InternalError,
                        format!("failed to load parent session: {error}"),
                    ));
                    return;
                }
                {
                    let mut sessions_guard = sessions.write().await;
                    sessions_guard.insert(parent_id.clone(), parent_arc.clone());
                }
                *current_session = Some(parent_arc.clone());
                restore_active_model_from_session(
                    ctx.db.as_ref(),
                    active_model,
                    model_config,
                    current_session,
                )
                .await;
                let api_url = active_model.api_url.clone();
                hydrate_active_model_from_provider(&api_url, api_key.as_deref(), active_model)
                    .await;
                send_session_authenticated_history(
                    ctx.db,
                    tx,
                    model_config,
                    &parent_arc,
                    active_model,
                    active_profile,
                )
                .await;
            } else {
                let _ = tx.send(ServerMessage::error(
                    ErrorCode::SessionNotFound,
                    "Parent session not found".to_string(),
                ));
            }
            let _ = tool_registry; // used if needed
        } else {
            let _ = tx.send(ServerMessage::error(
                ErrorCode::InvalidMessage,
                "Current session has no parent session".to_string(),
            ));
        }
    } else {
        let _ = tx.send(ServerMessage::error(
            ErrorCode::InvalidMessage,
            "No active session".to_string(),
        ));
    }
}

pub(crate) async fn handle_fork(
    ctx: &DispatchCtx<'_>,
    current_session: &mut Option<Arc<SessionManager>>,
    active_model: &mut ActiveModelState,
    active_profile: &mut ActiveProfileState,
    entry_id: String,
) {
    let tx = ctx.tx;
    let model_config = ctx.model_config;
    let api_key = ctx.api_key;
    let sessions = ctx.sessions;
    if let Some(ref session) = current_session {
        match session.branch(&entry_id).await {
            Ok(()) => match session.create_fork(&entry_id).await {
                Ok(forked_session) => {
                    let forked_id = forked_session.get_session_id().to_string();
                    // Capture before *current_session is reassigned to the fork.
                    let parent_id = session.get_session_id().to_string();
                    let forked_arc = Arc::new(forked_session);
                    {
                        let mut sessions_guard = sessions.write().await;
                        sessions_guard.insert(forked_id.clone(), forked_arc.clone());
                    }
                    *current_session = Some(forked_arc.clone());

                    // Persist the forked session to the DB so it appears in the
                    // session drawer and survives restarts.
                    let parent_workspace = ctx.db.as_ref().get_session_workspace(&parent_id).await;
                    if let Some(workspace_id) = parent_workspace {
                        let _ = ctx
                            .db
                            .as_ref()
                            .ensure_session_in_workspace(&forked_id, &workspace_id)
                            .await;
                    } else {
                        ctx.db.as_ref().ensure_session(&forked_id).await;
                    }
                    if let Err(e) = forked_arc.sync_all_to_db().await {
                        log::error!("failed to persist forked session: {e}");
                    }

                    // Name the fork so the drawer can show the [fork] badge.
                    // generate_session_title skips non-empty titles, so this sticks.
                    let parent_title = ctx
                        .db
                        .as_ref()
                        .list_sessions()
                        .await
                        .ok()
                        .and_then(|rows| {
                            rows.into_iter()
                                .find(|s| s.session_id == parent_id)
                                .map(|s| s.title)
                        })
                        .filter(|t| !t.trim().is_empty())
                        .unwrap_or_else(|| "Untitled".to_string());
                    let fork_title = format!("[fork] {parent_title}");
                    if let Err(e) = ctx
                        .db
                        .as_ref()
                        .upsert_session(&forked_id, &fork_title)
                        .await
                    {
                        log::warn!("failed to title fork {forked_id}: {e}");
                    }

                    restore_active_model_from_session(
                        ctx.db.as_ref(),
                        active_model,
                        model_config,
                        current_session,
                    )
                    .await;
                    let api_url = active_model.api_url.clone();
                    hydrate_active_model_from_provider(&api_url, api_key.as_deref(), active_model)
                        .await;
                    send_session_authenticated_history(
                        ctx.db,
                        tx,
                        model_config,
                        &forked_arc,
                        active_model,
                        active_profile,
                    )
                    .await;

                    let _ = tx.send(ServerMessage::ForkCompleted {
                        new_session_id: forked_id.clone(),
                        parent_session_id: parent_id,
                        entry_id,
                        parent_name: Some(parent_title),
                    });

                    // Broadcast updated session list to all connected clients
                    broadcast_sessions_list(ctx.db.as_ref(), ctx.subscribers, ctx.session_engines)
                        .await;
                }
                Err(e) => {
                    let _ = tx.send(ServerMessage::error(
                        ErrorCode::SessionNotFound,
                        format!("Failed to load forked session: {}", e),
                    ));
                }
            },
            Err(e) => {
                let _ = tx.send(ServerMessage::error(
                    ErrorCode::SessionNotFound,
                    format!("Failed to create fork: {}", e),
                ));
            }
        }
    }
}

/// Clients treat the newest list as the truth about what is running, so a
/// snapshot must never overtake a newer one. Two turns ending at once can
/// otherwise send a list taken while a session was still busy after the list
/// that announced it idle, and the session reads as Running again. Every
/// snapshot is built and sent while holding this, which makes build order send
/// order for every client.
static LIST_SNAPSHOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Build a SessionsList ServerMessage from the database.
/// Uses a COUNT query per session instead of loading full message rows.
pub(crate) async fn build_sessions_list(
    db: &db::Database,
    engines: &RwLock<HashMap<String, SessionEngineHandle>>,
) -> ServerMessage {
    #[derive(sqlx::FromRow)]
    struct SessionListRow {
        id: String,
        title: String,
        is_pinned: bool,
        created_at: String,
        workspace_id: String,
        archived: bool,
        access_policy_json: String,
        parent_session_id: Option<String>,
        message_count: i64,
    }

    let running = engines.read().await;
    // Fetch sessions, subagent lineage, and per-session message counts in one
    // query (covering index scan on idx_messages_session) instead of N+2 queries.
    let rows: Vec<SessionListRow> = sqlx::query_as(
        "SELECT s.id, s.title, s.is_pinned, s.created_at, s.workspace_id,
                (s.archived_at IS NOT NULL) AS archived,
                s.access_policy_json,
                sr.parent_session_id,
                COALESCE(mc.cnt, 0) AS message_count
         FROM sessions s
         LEFT JOIN subagent_runs sr ON sr.session_id = s.id
         LEFT JOIN (
             SELECT session_id, COUNT(*) AS cnt
             FROM messages
             GROUP BY session_id
         ) mc ON mc.session_id = s.id
         ORDER BY s.updated_at DESC",
    )
    .fetch_all(db.read_pool())
    .await
    .unwrap_or_default();

    let sessions_data = rows
        .into_iter()
        .map(|s| {
            let name = if s.title.is_empty() {
                "Untitled".to_string()
            } else {
                s.title.chars().take(30).collect()
            };
            let run_state = if running
                .get(&s.id)
                .map(|h| h.running.load(Ordering::Relaxed))
                .unwrap_or(false)
            {
                ri_sdk::message::RunState::Running
            } else {
                ri_sdk::message::RunState::Idle
            };
            let access_mode = parse_effective_access_mode(&s.access_policy_json);
            ri_sdk::protocol::SessionSummaryData {
                session_id: s.id,
                name,
                message_count: s.message_count.max(0) as usize,
                created_at: s.created_at,
                is_pinned: s.is_pinned,
                run_state,
                workspace_id: s.workspace_id,
                is_archived: s.archived,
                parent_session_id: s.parent_session_id,
                access_mode,
            }
        })
        .collect();
    ServerMessage::SessionsList {
        sessions: sessions_data,
    }
}

fn parse_effective_access_mode(raw: &str) -> ri_sdk::protocol::SessionAccessMode {
    use ri_sdk::protocol::{HostAccessScope, SessionAccessMode, SessionAccessPolicy};
    if raw.trim().is_empty() {
        return SessionAccessMode::Workspace;
    }
    let Ok(policy) = serde_json::from_str::<SessionAccessPolicy>(raw) else {
        return SessionAccessMode::Workspace;
    };
    if policy.mode == SessionAccessMode::FullHost {
        if let HostAccessScope::Timed { expires_at_unix } = policy.scope {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            if now >= expires_at_unix {
                return SessionAccessMode::Workspace;
            }
        }
    }
    policy.mode
}

/// Broadcast SessionsList to all connected WebSocket clients.
/// Prunes dead senders (closed channels) to prevent memory leaks from
/// disconnected WebSocket connections. Removes empty Vec entries.
pub(crate) async fn broadcast_sessions_list(
    db: &db::Database,
    subscribers: &RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>,
    engines: &RwLock<HashMap<String, SessionEngineHandle>>,
) {
    let _serialized = LIST_SNAPSHOT.lock().await;
    let list = build_sessions_list(db, engines).await;
    let mut sub = subscribers.write().await;
    sub.retain(|_session_id, senders| {
        senders.retain(|tx| tx.send(list.clone()).is_ok());
        !senders.is_empty()
    });
}

pub(crate) async fn handle_getsessions(
    ctx: &DispatchCtx<'_>,
    _cs: &mut Option<Arc<SessionManager>>,
    _am: &mut ActiveModelState,
    _ap: &ActiveProfileState,
) {
    let serialized = LIST_SNAPSHOT.lock().await;
    let list = build_sessions_list(ctx.db.as_ref(), ctx.session_engines).await;
    let _ = ctx.tx.send(list);
    drop(serialized);
    // The client just asked what is running, so it is about to work in one of
    // these projects. Refresh them off the request path and the new session that
    // follows forks without paying a network round trip.
    let db = ctx.db.clone();
    let token = crate::workspaces::github::read_token(&ctx.runtime.github);
    // Detached: the list is already sent, and warming never blocks it.
    drop(tokio::spawn(async move {
        crate::workspaces::session_worktrees::prefetch_registered(db.as_ref(), token).await;
    }));
}

pub(crate) async fn handle_runtool(
    ctx: &DispatchCtx<'_>,
    current_session: &mut Option<Arc<SessionManager>>,
    _am: &mut ActiveModelState,
    _ap: &ActiveProfileState,
    name: String,
    arguments: String,
) {
    let tx = ctx.tx;
    let session_id = current_session
        .as_ref()
        .map(|s| s.get_session_id().to_string());
    let _execution_guard = if let Some(id) = &session_id {
        Some(ctx.db.session_worktree_lock(id).await.lock_owned().await)
    } else {
        None
    };
    let access_policy = match session_id.as_deref() {
        Some(id) => ctx.cage_coordinator.effective_session_access(id).await,
        None => ri_sdk::protocol::SessionAccessPolicy::default(),
    };
    // Direct tool calls must resolve workspace files from the registered
    // workspace root, while falling back to the session cwd for legacy and
    // unregistered sessions (or $HOME in FullHost general sessions).
    let working_dir = match direct_tool_working_dir_for_access(
        ctx.db.as_ref(),
        current_session.as_ref(),
        &access_policy,
    )
    .await
    {
        Ok(dir) => dir,
        Err(error) => {
            let _ = tx.send(ServerMessage::error(
                ErrorCode::InvalidRequest,
                error.to_string(),
            ));
            return;
        }
    };
    let call_id = format!("direct-{}", uuid::Uuid::new_v4());
    let tctx = ri_sdk::ToolContext {
        working_dir: working_dir.clone(),
        progress_tx: Some(tx.clone()),
        session_id: session_id.clone(),
        current_tool_call_id: Some(call_id.clone()),
        ..Default::default()
    };
    let _ = tx.send(ServerMessage::ToolCall {
        call_id: call_id.clone(),
        name: name.clone(),
        arguments: arguments.clone(),
        session_id: session_id.clone().unwrap_or_default(),
    });
    match ctx.tool_registry.execute(&name, &arguments, &tctx).await {
        Ok(result) => {
            let _ = tx.send(ServerMessage::tool_result(
                session_id.clone().unwrap_or_default(),
                call_id,
                tool_result_output(&result),
                result.is_success(),
                result.presentation,
            ));
        }
        Err(e) => {
            let _ = tx.send(ServerMessage::error(
                ErrorCode::ToolExecutionFailed,
                format!("Direct tool execution failed: {}", e),
            ));
        }
    }
}

pub(crate) async fn handle_newsession(
    ctx: &DispatchCtx<'_>,
    current_session: &mut Option<Arc<SessionManager>>,
    active_model: &mut ActiveModelState,
    active_profile: &mut ActiveProfileState,
) {
    let tx = ctx.tx;
    let model_config = ctx.model_config;
    let api_key = ctx.api_key;
    let sessions = ctx.sessions;
    let cwd = ctx.cwd;
    let session = SessionManager::create(ctx.db.pool().clone().into(), cwd, None, None)
        .with_read_pool(ctx.db.read_pool().clone().into());
    let session_id = session.get_session_id().to_string();
    let session_arc = Arc::new(session);
    {
        let mut g = sessions.write().await;
        g.insert(session_id.clone(), session_arc.clone());
    }
    *current_session = Some(session_arc.clone());
    ctx.db.as_ref().ensure_session(&session_id).await;
    if let Err(error) =
        apply_profile_defaults(ctx.db.as_ref(), &session_arc, active_model, active_profile).await
    {
        let _ = ctx.tx.send(ServerMessage::error(
            ErrorCode::InternalError,
            format!("Failed to persist session configuration: {error}"),
        ));
        return;
    }
    let api_url = active_model.api_url.clone();
    hydrate_active_model_from_provider(&api_url, api_key.as_deref(), active_model).await;
    if let Err(error) = persist_active_model(&session_arc, active_model).await {
        let _ = ctx.tx.send(ServerMessage::error(
            ErrorCode::InternalError,
            format!("Failed to persist session configuration: {error}"),
        ));
        return;
    }
    send_session_authenticated_history(
        ctx.db,
        tx,
        model_config,
        &session_arc,
        active_model,
        active_profile,
    )
    .await;

    let default_policy = ri_sdk::protocol::SessionAccessPolicy::default();
    let effective_cwd =
        effective_cwd_for_session_id(ctx.db.as_ref(), ctx.sessions, &session_id, &default_policy)
            .await;
    let _ = tx.send(ServerMessage::SessionAccessUpdated {
        session_id: session_id.clone(),
        policy: default_policy,
        effective_cwd,
    });

    subscribe_to_session(ctx.subscribers.as_ref(), &session_id, ctx.tx.clone()).await;

    // Broadcast updated session list to all connected clients
    broadcast_sessions_list(ctx.db.as_ref(), ctx.subscribers, ctx.session_engines).await;
}

/// Create a new host-scoped ("Full Computer") session rooted at `$HOME` rather
/// than a specific project workspace. Gated by `allow_unrestricted_host`.
pub(crate) async fn handle_new_host_session(
    ctx: &DispatchCtx<'_>,
    current_session: &mut Option<Arc<SessionManager>>,
    active_model: &mut ActiveModelState,
    active_profile: &mut ActiveProfileState,
    requested_policy: Option<ri_sdk::protocol::SessionAccessPolicy>,
) {
    use ri_sdk::protocol::{HostAccessScope, SessionAccessMode, SessionAccessPolicy};

    let cage_cfg = ctx.cage_coordinator.config().await;
    if !cage_cfg.allow_unrestricted_host {
        let _ = ctx.tx.send(ServerMessage::error(
            ErrorCode::InvalidRequest,
            "Full Computer mode is disabled in Server Settings -> Development".to_string(),
        ));
        return;
    }

    let mut policy = requested_policy.unwrap_or_else(|| {
        SessionAccessPolicy::full_host(HostAccessScope::Session, cage_cfg.default_credential_guard)
    });
    policy.mode = SessionAccessMode::FullHost;

    let home = dirs_next::home_dir().unwrap_or_else(|| ctx.cwd.to_path_buf());
    let session = SessionManager::create(ctx.db.pool().clone().into(), &home, None, None)
        .with_read_pool(ctx.db.read_pool().clone().into());
    let session_id = session.get_session_id().to_string();

    let effective = match ctx
        .cage_coordinator
        .set_session_access(&session_id, policy)
        .await
    {
        Ok(p) => p,
        Err(msg) => {
            let _ = ctx
                .tx
                .send(ServerMessage::error(ErrorCode::InvalidRequest, msg));
            return;
        }
    };

    let session_arc = Arc::new(session);
    {
        let mut g = ctx.sessions.write().await;
        g.insert(session_id.clone(), session_arc.clone());
    }
    *current_session = Some(session_arc.clone());
    ctx.db.as_ref().ensure_session(&session_id).await;
    if let Err(e) = ctx
        .db
        .as_ref()
        .set_session_access_policy(&session_id, &effective)
        .await
    {
        log::warn!("failed to persist host session access policy: {e}");
    }
    if let Err(error) =
        apply_profile_defaults(ctx.db.as_ref(), &session_arc, active_model, active_profile).await
    {
        let _ = ctx.tx.send(ServerMessage::error(
            ErrorCode::InternalError,
            format!("Failed to persist session configuration: {error}"),
        ));
        return;
    }
    let api_url = active_model.api_url.clone();
    hydrate_active_model_from_provider(&api_url, ctx.api_key.as_deref(), active_model).await;
    if let Err(error) = persist_active_model(&session_arc, active_model).await {
        let _ = ctx.tx.send(ServerMessage::error(
            ErrorCode::InternalError,
            format!("Failed to persist session configuration: {error}"),
        ));
        return;
    }
    send_session_authenticated_history(
        ctx.db,
        ctx.tx,
        ctx.model_config,
        &session_arc,
        active_model,
        active_profile,
    )
    .await;

    let effective_cwd = home.display().to_string();
    let _ = ctx.tx.send(ServerMessage::SessionAccessUpdated {
        session_id: session_id.clone(),
        policy: effective,
        effective_cwd,
    });

    subscribe_to_session(ctx.subscribers.as_ref(), &session_id, ctx.tx.clone()).await;
    broadcast_sessions_list(ctx.db.as_ref(), ctx.subscribers, ctx.session_engines).await;
}

pub(crate) async fn handle_set_session_access(
    ctx: &DispatchCtx<'_>,
    session_id: String,
    policy: ri_sdk::protocol::SessionAccessPolicy,
) {
    let effective = match ctx
        .cage_coordinator
        .set_session_access(&session_id, policy)
        .await
    {
        Ok(effective) => effective,
        Err(msg) => {
            let _ = ctx
                .tx
                .send(ServerMessage::error(ErrorCode::InvalidRequest, msg));
            return;
        }
    };
    if let Err(e) = ctx
        .db
        .as_ref()
        .set_session_access_policy(&session_id, &effective)
        .await
    {
        let _ = ctx.tx.send(ServerMessage::error(
            ErrorCode::InternalError,
            format!("Failed to persist session access policy: {e}"),
        ));
        return;
    }
    let effective_cwd =
        effective_cwd_for_session_id(ctx.db.as_ref(), ctx.sessions, &session_id, &effective).await;
    let update = ServerMessage::SessionAccessUpdated {
        session_id: session_id.clone(),
        policy: effective,
        effective_cwd,
    };
    // Reply to the caller and broadcast to every subscriber attached to this session.
    let _ = ctx.tx.send(update.clone());
    {
        let mut subs = ctx.subscribers.write().await;
        if let Some(senders) = subs.get_mut(&session_id) {
            senders.retain(|s| s.send(update.clone()).is_ok());
            if senders.is_empty() {
                subs.remove(&session_id);
            }
        }
    }
    broadcast_sessions_list(ctx.db.as_ref(), ctx.subscribers, ctx.session_engines).await;
}

pub(crate) async fn handle_get_session_access(ctx: &DispatchCtx<'_>, session_id: String) {
    let stored = ctx.db.as_ref().get_session_access_policy(&session_id).await;
    let effective = ctx
        .cage_coordinator
        .hydrate_session_access(&session_id, stored.clone())
        .await;
    if stored != effective {
        let _ = ctx
            .db
            .as_ref()
            .set_session_access_policy(&session_id, &effective)
            .await;
    }
    let effective_cwd =
        effective_cwd_for_session_id(ctx.db.as_ref(), ctx.sessions, &session_id, &effective).await;
    let _ = ctx.tx.send(ServerMessage::SessionAccessUpdated {
        session_id,
        policy: effective,
        effective_cwd,
    });
}

/// The text a client should see for a tool result. A failed tool carries its
/// reason in `error` (the cage maps a non-zero exit's combined output there),
/// so forwarding `output` alone renders an empty failure in the desktop.
/// Precedence mirrors the engine's, keeping a partial output only when no
/// error text exists.
fn tool_result_output(result: &ri_sdk::extension::ToolResult) -> String {
    if result.is_success() {
        return result.output.clone();
    }
    if let Some(error) = result.error_message().filter(|error| !error.is_empty()) {
        return error.to_string();
    }
    if !result.output.is_empty() {
        return result.output.clone();
    }
    "Unknown error".to_string()
}

#[cfg(test)]
mod tests {
    use super::{build_sessions_list, tool_result_output};
    use crate::server::db::session::SessionRepository;
    use ri_sdk::extension::ToolResult;
    use ri_sdk::protocol::ServerMessage;
    use std::collections::HashMap;
    use tokio::sync::RwLock;

    /// The drawer can only nest what the server tells it about: the sessions
    /// list has to carry lineage, and a main session must stay unmarked.
    #[tokio::test]
    async fn the_sessions_list_carries_subagent_lineage() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = crate::server::db::Database::open(&dir.path().join("list.db"))
            .await
            .unwrap();
        db.upsert_session("parent", "Parent").await.unwrap();
        db.upsert_session("child", "Child").await.unwrap();
        db.upsert_session("solo", "Solo").await.unwrap();
        sqlx::query(
            "INSERT INTO subagent_runs (session_id, parent_session_id, node_id, working_dir, status) \
             VALUES ('child', 'parent', 'api', '/tmp', 'completed')",
        )
        .execute(db.pool())
        .await
        .unwrap();

        let engines = RwLock::new(HashMap::new());
        let ServerMessage::SessionsList { sessions } = build_sessions_list(&db, &engines).await
        else {
            panic!("the list message is what this handler builds");
        };
        let lineage = |id: &str| {
            sessions
                .iter()
                .find(|session| session.session_id == id)
                .unwrap_or_else(|| panic!("{id} is listed"))
                .parent_session_id
                .clone()
        };
        assert_eq!(lineage("child").as_deref(), Some("parent"));
        assert_eq!(lineage("parent"), None, "a main session has no parent");
        assert_eq!(lineage("solo"), None);
    }

    #[test]
    fn failed_tool_results_keep_their_message() {
        // The cage's non-zero-exit mapping puts the combined output in `error`.
        assert_eq!(tool_result_output(&ToolResult::error("boom")), "boom");

        // A tool that reports a partial output with an empty error still
        // surfaces what it produced.
        let mut partial = ToolResult::error("");
        partial.output = "partial stdout".to_string();
        assert_eq!(tool_result_output(&partial), "partial stdout");

        // A failure with nothing to say is still legible.
        assert_eq!(tool_result_output(&ToolResult::error("")), "Unknown error");

        // Successes are untouched.
        assert_eq!(tool_result_output(&ToolResult::success("ok")), "ok");
    }
}
