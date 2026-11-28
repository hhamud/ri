//! WebSocket handlers for the P2 workspace domain: project workspaces,
//! kanban todos, context.md, inbox triage/routing, unified search, and
//! workspace-bound session creation.
//!
//! All state lives server-side (ri-engine SQLite + workspace dirs); the
//! desktop is a thin projection.

use super::session::DispatchCtx;
use crate::server::helpers::{
    apply_profile_defaults, hydrate_active_model_from_provider, persist_active_model,
    send_session_authenticated_history,
};
use crate::workspaces::context::ContextError;
use crate::workspaces::WorkspaceStore;
use ri_sdk::protocol::{ErrorCode, ServerMessage};
use ri_session::SessionManager;
use ri_sdk::protocol::workspace::{
    ServerDirectoryEntry, TodoActionPayload, WorkspaceActionPayload,
};
use std::path::PathBuf;
use std::sync::Arc;

/// Build the shared WorkspaceStore for a dispatch context (default base dir).
fn store(db: &crate::server::db::Database) -> WorkspaceStore {
    WorkspaceStore::with_read_pool(
        db.pool().clone(),
        db.read_pool().clone(),
        WorkspaceStore::default_base_dir(),
    )
}

fn send_error(
    tx: &tokio::sync::mpsc::UnboundedSender<ServerMessage>,
    code: ErrorCode,
    msg: impl Into<String>,
) {
    let _ = tx.send(ServerMessage::error(code, msg.into()));
}

/// Report an SSH workspace failure in the modal that asked for it, carrying
/// ssh's own sentence rather than a protocol code.
fn send_ssh_error(
    tx: &tokio::sync::mpsc::UnboundedSender<ServerMessage>,
    message: impl Into<String>,
) {
    let _ = tx.send(ServerMessage::SshOperationFailed {
        code: ErrorCode::InvalidRequest,
        message: message.into(),
    });
}

/// Report something the archive left behind. These are toasts: the session was
/// archived either way, so they must not land in the transcript as errors.
fn send_notice(tx: &tokio::sync::mpsc::UnboundedSender<ServerMessage>, msg: impl Into<String>) {
    let _ = tx.send(ServerMessage::notice(msg.into()));
}

// ── Workspaces ────────────────────────────────────────────────────────────

pub(crate) async fn handle_workspace_action(ctx: &DispatchCtx<'_>, action: WorkspaceActionPayload) {
    let store = store(ctx.db);
    match action {
        WorkspaceActionPayload::ListWorkspaces => {
            store.ensure_seeded().await.ok();
            match store.summaries().await {
                Ok(workspaces) => {
                    let _ = ctx.tx.send(ServerMessage::WorkspacesList { workspaces });
                }
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("list workspaces: {e}"),
                ),
            }
        }
        WorkspaceActionPayload::CreateWorkspace {
            name,
            description,
            columns,
        } => match store
            .workspaces()
            .create(&name, description.as_deref(), columns.as_deref())
            .await
        {
            Ok(workspace) => {
                let _ = ctx.tx.send(ServerMessage::WorkspaceSnapshot { workspace });
                broadcast_workspaces(ctx).await;
            }
            Err(e) => send_error(
                ctx.tx,
                ErrorCode::InternalError,
                format!("create workspace: {e}"),
            ),
        },
        WorkspaceActionPayload::GetWorkspace { workspace_id } => {
            match store.workspace_data(&workspace_id).await {
                Ok(Some(workspace)) => {
                    let _ = ctx.tx.send(ServerMessage::WorkspaceSnapshot { workspace });
                }
                Ok(None) => send_error(ctx.tx, ErrorCode::SessionNotFound, "workspace not found"),
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("get workspace: {e}"),
                ),
            }
        }
        WorkspaceActionPayload::UpdateWorkspace {
            workspace_id,
            name,
            description,
            columns,
            digests_enabled,
        } => {
            match store
                .workspaces()
                .update(
                    &workspace_id,
                    name.as_deref(),
                    description.as_deref(),
                    columns.as_deref(),
                    digests_enabled,
                )
                .await
            {
                Ok(Some(_)) => {
                    send_workspaces_list(ctx).await;
                }
                Ok(None) => send_error(ctx.tx, ErrorCode::SessionNotFound, "workspace not found"),
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("update workspace: {e}"),
                ),
            }
        }
        WorkspaceActionPayload::ArchiveWorkspace { workspace_id } => {
            if let Err(e) = store.workspaces().archive(&workspace_id).await {
                send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("archive workspace: {e}"),
                );
            } else {
                send_workspaces_list(ctx).await;
            }
        }
        WorkspaceActionPayload::DeleteWorkspace {
            workspace_id,
            confirmed,
        } => {
            if !confirmed {
                send_error(
                    ctx.tx,
                    ErrorCode::InvalidMessage,
                    "workspace deletion requires confirmation",
                );
                return;
            }
            if workspace_id == crate::workspaces::GENERAL_WORKSPACE_ID {
                send_error(
                    ctx.tx,
                    ErrorCode::InvalidMessage,
                    "the General workspace cannot be deleted",
                );
                return;
            }
            match store.workspaces().delete(&workspace_id).await {
                Ok(()) => send_workspaces_list(ctx).await,
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("delete workspace: {e}"),
                ),
            }
        }
        WorkspaceActionPayload::SaveContext {
            workspace_id,
            content,
        } => match store.context().save(&workspace_id, &content).await {
            Ok(_) => {
                let snapshot = store
                    .workspace_data(&workspace_id)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| ri_sdk::protocol::workspace::WorkspaceData {
                        id: workspace_id.clone(),
                        name: workspace_id.clone(),
                        description: String::new(),
                        root_dir: String::new(),
                        ssh_command: String::new(),
                        columns: vec![],
                        context_md: content.clone(),
                        digests_enabled: true,
                        created_at: String::new(),
                        updated_at: String::new(),
                        archived_at: None,
                    });
                let _ = ctx.tx.send(ServerMessage::WorkspaceSnapshot {
                    workspace: snapshot,
                });
                broadcast_workspaces(ctx).await;
            }
            Err(e) => send_error(
                ctx.tx,
                ErrorCode::InvalidMessage,
                format!("save context: {e}"),
            ),
        },
        WorkspaceActionPayload::GetContextVersions { workspace_id } => {
            match store.context().versions(&workspace_id).await {
                Ok(versions) => {
                    let _ = ctx.tx.send(ServerMessage::ContextVersions {
                        workspace_id,
                        versions,
                    });
                }
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("context versions: {e}"),
                ),
            }
        }
        WorkspaceActionPayload::RestoreContext {
            workspace_id,
            version_id,
        } => match store.context().restore(&workspace_id, version_id).await {
            Ok(content) => {
                let snapshot = store
                    .workspace_data(&workspace_id)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| ri_sdk::protocol::workspace::WorkspaceData {
                        id: workspace_id.clone(),
                        name: workspace_id.clone(),
                        description: String::new(),
                        root_dir: String::new(),
                        ssh_command: String::new(),
                        columns: vec![],
                        context_md: content,
                        digests_enabled: true,
                        created_at: String::new(),
                        updated_at: String::new(),
                        archived_at: None,
                    });
                let _ = ctx.tx.send(ServerMessage::WorkspaceSnapshot {
                    workspace: snapshot,
                });
                broadcast_workspaces(ctx).await;
            }
            Err(ContextError::NotFound(_)) => {
                send_error(
                    ctx.tx,
                    ErrorCode::SessionNotFound,
                    "context version not found",
                );
            }
            Err(e) => send_error(
                ctx.tx,
                ErrorCode::InternalError,
                format!("restore context: {e}"),
            ),
        },
        WorkspaceActionPayload::GetAgentsMd { workspace_id } => {
            match store.read_agents_md(&workspace_id).await {
                Ok(content) => {
                    let _ = ctx.tx.send(ServerMessage::AgentsMd {
                        workspace_id,
                        content,
                    });
                }
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("get agents.md: {e}"),
                ),
            }
        }
        WorkspaceActionPayload::SaveAgentsMd {
            workspace_id,
            content,
        } => match store.write_agents_md(&workspace_id, &content).await {
            Ok(saved) => {
                let _ = ctx.tx.send(ServerMessage::AgentsMd {
                    workspace_id,
                    content: saved,
                });
            }
            Err(sqlx::Error::RowNotFound) => {
                send_error(ctx.tx, ErrorCode::SessionNotFound, "workspace not found");
            }
            Err(e) => send_error(
                ctx.tx,
                ErrorCode::InvalidMessage,
                format!("save agents.md: {e}"),
            ),
        },
        WorkspaceActionPayload::ListWorkspaceSessions { workspace_id } => {
            let sessions = list_workspace_sessions(ctx, &workspace_id).await;
            let _ = ctx.tx.send(ServerMessage::WorkspaceSessions {
                workspace_id,
                sessions,
            });
        }
        WorkspaceActionPayload::ListServerDirectories { path } => {
            handle_list_server_directories(ctx, &path).await;
        }
        WorkspaceActionPayload::ConnectSsh { command } => {
            // One round trip answers both steps: the command works, and here is
            // the home directory to start picking from.
            match crate::workspaces::remote::list(&command, "").await {
                Ok(listing) => {
                    let _ = ctx.tx.send(ServerMessage::SshConnected {
                        command,
                        home: listing.home,
                        path: listing.path,
                        parent: listing.parent,
                        entries: listing.entries,
                    });
                }
                Err(error) => send_ssh_error(ctx.tx, error.message()),
            }
        }
        WorkspaceActionPayload::ListRemoteDirectories { command, path } => {
            match crate::workspaces::remote::list(&command, &path).await {
                Ok(listing) => {
                    let _ = ctx.tx.send(ServerMessage::RemoteDirectories {
                        command,
                        path: listing.path,
                        parent: listing.parent,
                        entries: listing.entries,
                    });
                }
                Err(error) => send_ssh_error(ctx.tx, error.message()),
            }
        }
        WorkspaceActionPayload::RegisterSshWorkspace {
            command,
            path,
            name,
        } => {
            match store
                .workspaces()
                .create_at_remote(&command, &path, name.as_deref())
                .await
            {
                Ok(workspace) => {
                    let _ = ctx.tx.send(ServerMessage::WorkspaceSnapshot { workspace });
                    broadcast_workspaces(ctx).await;
                }
                Err(e) => {
                    send_ssh_error(ctx.tx, format!("register SSH workspace: {e}"));
                }
            }
        }
        WorkspaceActionPayload::RegisterWorkspace { path, name } => {
            match store
                .workspaces()
                .create_at_path(&path, name.as_deref())
                .await
            {
                Ok(workspace) => {
                    let workspace =
                        match crate::workspaces::github::note_github_checkout(&store, workspace)
                            .await
                        {
                            Ok(workspace) => workspace,
                            Err(e) => {
                                send_error(
                                    ctx.tx,
                                    ErrorCode::InvalidRequest,
                                    format!("register workspace: {e}"),
                                );
                                return;
                            }
                        };
                    let _ = ctx.tx.send(ServerMessage::WorkspaceSnapshot { workspace });
                    broadcast_workspaces(ctx).await;
                }
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InvalidRequest,
                    format!("register workspace: {e}"),
                ),
            }
        }
        WorkspaceActionPayload::CloneGithubWorkspace { spec } => {
            let root = ctx.runtime.github.projects_root.clone();
            match crate::workspaces::github::clone_github_workspace(
                &ctx.runtime.github,
                ctx.http_client,
                &store,
                &root,
                &spec,
            )
            .await
            {
                Ok(workspace) => {
                    let _ = ctx.tx.send(ServerMessage::WorkspaceSnapshot { workspace });
                    broadcast_workspaces(ctx).await;
                }
                Err(crate::workspaces::github::GithubError::Archived) => {
                    send_error(ctx.tx, ErrorCode::InvalidMessage, "workspace is archived");
                }
                Err(err) => send_github_error(ctx.tx, ErrorCode::InvalidRequest, err.to_string()),
            }
        }
        WorkspaceActionPayload::PushGithubWorkspace { workspace_id } => {
            match crate::workspaces::github::push_github_workspace(
                &ctx.runtime.github,
                ctx.http_client,
                &store,
                &workspace_id,
            )
            .await
            {
                Ok(message) => {
                    let _ = ctx.tx.send(ServerMessage::GithubPush {
                        workspace_id,
                        message,
                    });
                }
                Err(crate::workspaces::github::GithubError::NotFound) => {
                    send_github_error(
                        ctx.tx,
                        ErrorCode::SessionNotFound,
                        "github workspace not found".to_string(),
                    );
                }
                Err(crate::workspaces::github::GithubError::Archived) => {
                    send_github_error(
                        ctx.tx,
                        ErrorCode::InvalidMessage,
                        "github workspace is archived".to_string(),
                    );
                }
                Err(err) => send_github_error(ctx.tx, ErrorCode::InvalidRequest, err.to_string()),
            }
        }
        WorkspaceActionPayload::ForkGithubWorkspace { spec } => {
            let root = ctx.runtime.github.projects_root.clone();
            match crate::workspaces::github::fork_github_workspace(
                &ctx.runtime.github,
                ctx.http_client,
                &store,
                &root,
                &spec,
            )
            .await
            {
                Ok(workspace) => {
                    let _ = ctx.tx.send(ServerMessage::WorkspaceSnapshot { workspace });
                    broadcast_workspaces(ctx).await;
                }
                Err(crate::workspaces::github::GithubError::Archived) => {
                    send_error(ctx.tx, ErrorCode::InvalidMessage, "workspace is archived");
                }
                Err(err) => send_github_error(ctx.tx, ErrorCode::InvalidRequest, err.to_string()),
            }
        }
        WorkspaceActionPayload::ListGithubRepos => {
            match crate::workspaces::github::list_github_repos(&ctx.runtime.github, ctx.http_client)
                .await
            {
                Ok(repos) => {
                    let _ = ctx.tx.send(ServerMessage::GithubRepos { repos });
                }
                Err(err) => send_github_error(ctx.tx, ErrorCode::InvalidRequest, err.to_string()),
            }
        }
        WorkspaceActionPayload::StartGithubLogin => {
            match crate::workspaces::github::start_github_login(
                &ctx.runtime.github,
                ctx.http_client,
            )
            .await
            {
                Ok(prompt) => {
                    let _ = ctx.tx.send(ServerMessage::GithubLogin {
                        user_code: prompt.user_code,
                        verification_uri: prompt.verification_uri,
                    });
                    match crate::workspaces::github::complete_github_login(
                        &ctx.runtime.github,
                        ctx.http_client,
                        &prompt.device_code,
                        prompt.interval,
                    )
                    .await
                    {
                        Ok(login) => {
                            let _ = ctx.tx.send(ServerMessage::GithubAccount { login });
                        }
                        Err(err) => {
                            send_github_error(ctx.tx, ErrorCode::InvalidRequest, err.to_string())
                        }
                    }
                }
                Err(err) => send_github_error(ctx.tx, ErrorCode::InvalidRequest, err.to_string()),
            }
        }
        WorkspaceActionPayload::RepointWorkspace { workspace_id, path } => {
            // A remote workspace's folder belongs to its machine; re-pointing
            // it at a local path would leave the command pointing elsewhere.
            match store.workspaces().get(&workspace_id).await {
                Ok(Some(workspace)) if !workspace.ssh_command.is_empty() => {
                    send_error(
                        ctx.tx,
                        ErrorCode::InvalidRequest,
                        format!(
                            "`{}` is on {} over SSH; add a workspace for a local folder instead",
                            workspace.root_dir, workspace.ssh_command
                        ),
                    );
                    return;
                }
                Ok(_) => {}
                Err(e) => {
                    send_error(
                        ctx.tx,
                        ErrorCode::InternalError,
                        format!("get workspace: {e}"),
                    );
                    return;
                }
            }
            match store.workspaces().set_root_dir(&workspace_id, &path).await {
                Ok(Some(workspace)) => {
                    let _ = ctx.tx.send(ServerMessage::WorkspaceSnapshot { workspace });
                    broadcast_workspaces(ctx).await;
                }
                Ok(None) => send_error(ctx.tx, ErrorCode::SessionNotFound, "workspace not found"),
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InvalidRequest,
                    format!("repoint workspace: {e}"),
                ),
            }
        }
        WorkspaceActionPayload::ArchiveSession { session_id } => {
            // The reply the user is waiting for is the drawer update, not the
            // disk: flipping the flag and broadcasting costs ~1 ms, while
            // deleting a checkout and a build cache takes seconds on a real
            // session. Take the whole lineage out of the Active list first,
            // then hand the filesystem work to a task.
            let archive = match begin_archive(ctx, &session_id).await {
                Ok(archive) => archive,
                Err((code, message)) => {
                    send_error(ctx.tx, code, message);
                    return;
                }
            };
            for notice in archive.notices {
                send_notice(ctx.tx, notice);
            }
            let touched: std::collections::BTreeSet<String> = archive
                .reclaim
                .sessions
                .iter()
                .map(|(workspace_id, _, _)| workspace_id.clone())
                .collect();
            for workspace_id in touched {
                let sessions = list_workspace_sessions(ctx, &workspace_id).await;
                let _ = ctx.tx.send(ServerMessage::WorkspaceSessions {
                    workspace_id,
                    sessions,
                });
            }
            broadcast_workspaces(ctx).await;
            // Refresh every client's global session list so the new archived
            // flags drive each drawer's Active/Archived view — the parent's and
            // its children's alike.
            super::session::broadcast_sessions_list(
                ctx.db.as_ref(),
                ctx.subscribers,
                ctx.session_engines,
            )
            .await;
            archive.reclaim.spawn();
        }
        WorkspaceActionPayload::UnarchiveSession { session_id } => {
            use crate::server::db::session::SessionRepository;
            let lock = ctx.db.session_worktree_lock(&session_id).await;
            let Ok(_guard) = lock.try_lock() else {
                send_error(
                    ctx.tx,
                    ErrorCode::WriteConflict,
                    "session is running; unarchive after execution finishes",
                );
                return;
            };
            if !ctx.db.session_exists(&session_id).await {
                send_error(ctx.tx, ErrorCode::SessionNotFound, "session not found");
                return;
            }
            match crate::workspaces::session_worktrees::get(ctx.db, &session_id).await {
                Ok(Some(worktree)) => {
                    if let Err(error) = worktree.restore().await {
                        send_error(
                            ctx.tx,
                            ErrorCode::InvalidRequest,
                            format!("restore session worktree: {error:#}"),
                        );
                        return;
                    }
                    ctx.cage_coordinator.register_worktree(&worktree).await;
                }
                Ok(None) => {}
                Err(error) => {
                    send_error(
                        ctx.tx,
                        ErrorCode::InternalError,
                        format!("load session worktree: {error:#}"),
                    );
                    return;
                }
            }
            match ctx.db.set_session_archived(&session_id, false).await {
                Ok(()) => {
                    // Reply directly so the client can refresh (same as
                    // archive) — never leave an action without a response.
                    let ws = ctx
                        .db
                        .get_session_workspace(&session_id)
                        .await
                        .unwrap_or_else(|| "general".to_string());
                    let sessions = list_workspace_sessions(ctx, &ws).await;
                    let _ = ctx.tx.send(ServerMessage::WorkspaceSessions {
                        workspace_id: ws,
                        sessions,
                    });
                    broadcast_workspaces(ctx).await;
                    // Refresh every client's global session list so the
                    // cleared archived flag returns the session to Active.
                    super::session::broadcast_sessions_list(
                        ctx.db.as_ref(),
                        ctx.subscribers,
                        ctx.session_engines,
                    )
                    .await;
                }
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("unarchive session: {e}"),
                ),
            }
        }
    }
}

/// The workspace a session is drawn in ("general" when unbound).
async fn session_workspace(ctx: &DispatchCtx<'_>, session_id: &str) -> String {
    use crate::server::db::session::SessionRepository;
    ctx.db
        .get_session_workspace(session_id)
        .await
        .unwrap_or_else(|| "general".to_string())
}

/// An archive whose drawer update is already done: the flags are flipped and
/// broadcast, and only filesystem work is left.
struct ArchiveStart {
    /// The reclamation to run once every client has been told.
    reclaim: ArchiveReclaim,
    /// What the requester should be told right away — a lineage that could not
    /// be fully taken, a cascade that could not be resolved.
    notices: Vec<String>,
}

/// The work an archive leaves behind, and the handles it needs to do it after
/// the reply has gone out.
struct ArchiveReclaim {
    db: Arc<crate::server::db::Database>,
    cage_coordinator: Arc<crate::cage::CageCoordinator>,
    notices: tokio::sync::mpsc::UnboundedSender<ServerMessage>,
    /// `(workspace_id, session_id, guard)` per session, parents before children.
    /// The worktree lock is held for each one: it is what excludes prompts and
    /// direct tools from a checkout that is about to be deleted.
    sessions: Vec<(String, String, tokio::sync::OwnedMutexGuard<()>)>,
}

impl ArchiveReclaim {
    /// Reclaim in the background. Deleting a checkout and a tool cache is
    /// seconds of disk work on a real session and it changes nothing the user
    /// is looking at, so it must not sit between the click and the drawer.
    ///
    /// One session at a time: they share the disk, so overlapping them buys
    /// nothing and makes a failure harder to attribute.
    ///
    /// Deliberately untied to shutdown, like the undo-blob GC and the worktree
    /// prefetch: this is best-effort disk maintenance whose durable half (the
    /// archived flags) is committed before the task exists. A process that dies
    /// mid-reclaim leaves a checkout or a cache behind, and the next archive of
    /// that session removes it — [`Worktree::archive`] treats a missing checkout
    /// as done, so reclamation is idempotent. That is the same window the inline
    /// reclaim had, minus the reply the user was waiting on; making shutdown wait
    /// for it would put those seconds on the exit path instead.
    ///
    /// [`Worktree::archive`]: crate::workspaces::session_worktrees::Worktree::archive
    fn spawn(self) {
        let ArchiveReclaim {
            db,
            cage_coordinator,
            notices,
            sessions,
        } = self;
        tokio::spawn(async move {
            for (_, session_id, _guard) in sessions {
                for notice in reclaim(&db, &cage_coordinator, &session_id).await {
                    let _ = notices.send(ServerMessage::notice(notice));
                }
            }
        });
    }
}

/// Archive a session and its delegated lineage: refuse a running one, flip the
/// whole lineage's flags in one statement, and hand back the reclamation.
///
/// Everything here is cheap by design — a lock, an engine flag, two queries and
/// one write. The expensive half (checkouts, cages, caches) is in
/// [`ArchiveReclaim`], so the reply does not wait for the disk.
async fn begin_archive(
    ctx: &DispatchCtx<'_>,
    session_id: &str,
) -> Result<ArchiveStart, (ErrorCode, String)> {
    use crate::server::db::session::SessionRepository;

    if !ctx.db.session_exists(session_id).await {
        return Err((ErrorCode::SessionNotFound, "session not found".to_string()));
    }
    // Refused while it runs: the engine and its tools own the checkout, and the
    // reclaim that follows deletes it.
    let guard = claim_engine(ctx, session_id).await?;

    let mut notices = Vec::new();
    // A session's delegated children are only reachable from it, so archiving
    // the parent takes them with it. Lineage lives in `subagent_runs`, not in
    // the client, and walks all the way down: a child that was reopened and
    // delegated in turn is included.
    let descendants = match ctx.db.delegated_descendants(session_id).await {
        Ok(descendants) => descendants,
        Err(error) => {
            // The parent is archived anyway; say the cascade did not run rather
            // than pretend the lineage was empty.
            log::warn!("archive cascade for {session_id} failed: {error}");
            notices.push("Session archived; delegated sessions could not be resolved".to_string());
            Vec::new()
        }
    };

    let mut claimed = vec![(session_id.to_string(), guard)];
    let mut stranded = 0usize;
    let mut stranded_reason = String::new();
    for child in descendants {
        // A row can outlive the session it names; nothing to archive.
        if !ctx.db.session_exists(&child).await {
            continue;
        }
        match claim_engine(ctx, &child).await {
            Ok(guard) => claimed.push((child, guard)),
            Err((_, message)) => {
                // The parent is archived either way. A child that is mid-run
                // keeps running and stays listed at the top level of the
                // drawer, so say so instead of failing the parent's archive.
                log::warn!("archive left delegated session {child} active: {message}");
                if stranded == 0 {
                    stranded_reason = message;
                }
                stranded += 1;
            }
        }
    }
    if stranded > 0 {
        notices.push(format!(
            "Session archived; {stranded} delegated session(s) stayed active: {stranded_reason}"
        ));
    }

    // One statement for the whole lineage: the update the client is waiting for
    // must not get slower with the number of sessions delegated to this one.
    let archived: Vec<String> = claimed.iter().map(|(id, _guard)| id.clone()).collect();
    ctx.db.archive_sessions(&archived).await.map_err(|error| {
        (
            ErrorCode::InternalError,
            format!("archive session: {error}"),
        )
    })?;

    // The workspace panels redraw from this list, so it is built now; the
    // reclamation below needs only the ids.
    let mut sessions = Vec::with_capacity(claimed.len());
    for (id, guard) in claimed {
        sessions.push((session_workspace(ctx, &id).await, id, guard));
    }

    Ok(ArchiveStart {
        reclaim: ArchiveReclaim {
            db: Arc::clone(ctx.db),
            cage_coordinator: Arc::clone(ctx.cage_coordinator),
            notices: ctx.tx.clone(),
            sessions,
        },
        notices,
    })
}

/// Take the worktree lock for one session and refuse it while its engine runs.
///
/// The returned guard is owned, so it can travel into the reclaim task and keep
/// prompts and direct tools out of the checkout until it has been deleted.
async fn claim_engine(
    ctx: &DispatchCtx<'_>,
    session_id: &str,
) -> Result<tokio::sync::OwnedMutexGuard<()>, (ErrorCode, String)> {
    let running = || {
        (
            ErrorCode::WriteConflict,
            "session is running; archive after execution finishes".to_string(),
        )
    };
    let lock = ctx.db.session_worktree_lock(session_id).await;
    let guard = Arc::clone(&lock).try_lock_owned().map_err(|_| running())?;
    if ctx
        .session_engines
        .read()
        .await
        .get(session_id)
        .is_some_and(|engine| engine.running.load(std::sync::atomic::Ordering::Relaxed))
    {
        return Err(running());
    }
    Ok(guard)
}

/// Reclaim one archived session's checkout, containment and scratch, and return
/// the notices worth showing the requester.
///
/// The session is already archived, so nothing here is an error: a checkout that
/// cannot be deleted is reported and left in place (retrying the archive tries
/// again).
async fn reclaim(
    db: &crate::server::db::Database,
    cage_coordinator: &crate::cage::CageCoordinator,
    session_id: &str,
) -> Vec<String> {
    let mut notices = Vec::new();
    match crate::workspaces::session_worktrees::get(db, session_id).await {
        Ok(Some(worktree)) => match worktree.archive().await {
            Ok(Some(reason)) => notices.push(format!(
                "Session archived; retained worktree ({reason}) at {}",
                worktree.checkout_dir
            )),
            Ok(None) => {}
            Err(error) => {
                log::warn!("archived session {session_id} worktree left in place: {error:#}");
                notices.push(format!(
                    "Session archived; worktree left in place: {error:#}"
                ));
            }
        },
        Ok(None) => {}
        Err(error) => {
            log::warn!("archived session {session_id} worktree lookup failed: {error:#}");
            notices.push(format!(
                "Session archived; could not read its worktree: {error:#}"
            ));
        }
    }
    // Containment before caches: the cage is what writes into the scratch.
    cage_coordinator.deprovision(session_id).await;
    if let Err(error) = cage_coordinator.cleanup_scratch(session_id).await {
        log::warn!("archived session {session_id} scratch cleanup failed: {error:#}");
        notices.push(format!(
            "Session archived; scratch cleanup failed: {error:#}"
        ));
    }
    notices
}

/// Sessions bound to a workspace (plan §5.1).
async fn list_workspace_sessions(
    ctx: &DispatchCtx<'_>,
    workspace_id: &str,
) -> Vec<ri_sdk::protocol::workspace::WorkspaceSession> {
    use sqlx::FromRow;
    #[derive(FromRow)]
    struct Row {
        id: String,
        title: String,
        created_at: String,
        updated_at: String,
        is_pinned: i64,
        archived_at: Option<String>,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, title, created_at, updated_at, is_pinned, archived_at FROM sessions
         WHERE workspace_id = ? ORDER BY updated_at DESC",
    )
    .bind(workspace_id)
    .fetch_all(ctx.db.read_pool())
    .await
    .unwrap_or_default();
    rows.into_iter()
        .map(|r| ri_sdk::protocol::workspace::WorkspaceSession {
            session_id: r.id,
            title: if r.title.is_empty() {
                "Untitled".into()
            } else {
                r.title
            },
            created_at: r.created_at,
            updated_at: r.updated_at,
            is_pinned: r.is_pinned != 0,
            is_archived: r.archived_at.is_some(),
        })
        .collect()
}

/// Reply with the workspace list to the requester, then broadcast it.
async fn send_workspaces_list(ctx: &DispatchCtx<'_>) {
    let store = store(ctx.db);
    if let Ok(workspaces) = store.summaries().await {
        let _ = ctx.tx.send(ServerMessage::WorkspacesList {
            workspaces: workspaces.clone(),
        });
        broadcast_workspace_summaries(ctx, workspaces).await;
    }
}

/// Broadcast the workspace summary list to all subscribers.
async fn broadcast_workspaces(ctx: &DispatchCtx<'_>) {
    let store = store(ctx.db);
    if let Ok(workspaces) = store.summaries().await {
        broadcast_workspace_summaries(ctx, workspaces).await;
    }
}

async fn broadcast_workspace_summaries(
    ctx: &DispatchCtx<'_>,
    workspaces: Vec<ri_sdk::protocol::workspace::WorkspaceSummary>,
) {
    let msg = ServerMessage::WorkspacesList { workspaces };
    let mut subs = ctx.subscribers.write().await;
    subs.retain(|_, senders| {
        senders.retain(|tx| tx.send(msg.clone()).is_ok());
        !senders.is_empty()
    });
}

/// Reply to `list_server_directories`: subdirectories of `path` (empty =
/// server home), restricted to the server home tree. Directories only,
/// dotfiles skipped, sorted by name.
async fn handle_list_server_directories(ctx: &DispatchCtx<'_>, path: &str) {
    let Some(home) = dirs_next::home_dir() else {
        send_error(ctx.tx, ErrorCode::InternalError, "no home directory");
        return;
    };
    let home_canonical = match std::fs::canonicalize(&home) {
        Ok(c) => c,
        Err(_) => home.clone(),
    };

    let requested = if path.is_empty() {
        home_canonical.clone()
    } else {
        PathBuf::from(path)
    };
    let canonical = match std::fs::canonicalize(&requested) {
        Ok(c) => c,
        Err(e) => {
            send_error(
                ctx.tx,
                ErrorCode::InvalidRequest,
                format!("cannot access path: {e}"),
            );
            return;
        }
    };
    if !canonical.is_dir() || !canonical.starts_with(&home_canonical) {
        send_error(ctx.tx, ErrorCode::InvalidRequest, "path outside home");
        return;
    }

    let mut entries: Vec<ServerDirectoryEntry> = Vec::new();
    if let Ok(read) = std::fs::read_dir(&canonical) {
        for item in read.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if let Ok(ft) = item.file_type() {
                if ft.is_dir() {
                    entries.push(ServerDirectoryEntry {
                        name,
                        path: item.path().to_string_lossy().into_owned(),
                        is_dir: true,
                    });
                }
            }
        }
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));

    let parent = canonical
        .parent()
        .filter(|p| p.starts_with(&home_canonical))
        .map(|p| p.to_string_lossy().into_owned());

    let _ = ctx.tx.send(ServerMessage::ServerDirectories {
        path: canonical.to_string_lossy().into_owned(),
        parent,
        entries,
    });
}

// ── Todos ─────────────────────────────────────────────────────────────────

pub(crate) async fn handle_todo_action(ctx: &DispatchCtx<'_>, action: TodoActionPayload) {
    let store = store(ctx.db);
    let todos = store.todos();
    match action {
        TodoActionPayload::CreateTodo {
            workspace_id,
            title,
            notes,
            column,
            priority,
            due_date,
            parent_todo_id,
            links,
            session_id,
            source_email_id: _,
        } => {
            // Workspace must exist.
            if store
                .workspaces()
                .get(&workspace_id)
                .await
                .ok()
                .flatten()
                .is_none()
            {
                send_error(ctx.tx, ErrorCode::SessionNotFound, "workspace not found");
                return;
            }
            match todos
                .create(
                    &workspace_id,
                    &title,
                    notes.as_deref(),
                    column.as_deref(),
                    priority,
                    due_date.as_deref(),
                    parent_todo_id.as_deref(),
                    links.as_deref(),
                    session_id.as_deref(),
                )
                .await
            {
                Ok(todo) => {
                    let _ = ctx.tx.send(ServerMessage::TodoUpdate { todo });
                }
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("create todo: {e}"),
                ),
            }
        }
        TodoActionPayload::ListTodos { workspace_id } => match todos.list(&workspace_id).await {
            Ok(list) => {
                let _ = ctx.tx.send(ServerMessage::TodosList {
                    workspace_id,
                    todos: list,
                });
            }
            Err(e) => send_error(ctx.tx, ErrorCode::InternalError, format!("list todos: {e}")),
        },
        TodoActionPayload::UpdateTodo {
            todo_id,
            title,
            notes,
            column,
            priority,
            due_date,
        } => {
            match todos
                .update(
                    &todo_id,
                    title.as_deref(),
                    notes.as_deref(),
                    column.as_deref(),
                    priority,
                    due_date.as_deref(),
                )
                .await
            {
                Ok(Some(todo)) => {
                    let _ = ctx.tx.send(ServerMessage::TodoUpdate { todo });
                }
                Ok(None) => send_error(ctx.tx, ErrorCode::SessionNotFound, "todo not found"),
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("update todo: {e}"),
                ),
            }
        }
        TodoActionPayload::MoveTodo {
            todo_id,
            column,
            sort_order,
        } => match todos.move_to(&todo_id, &column, sort_order).await {
            Ok(Some(todo)) => {
                let _ = ctx.tx.send(ServerMessage::TodoUpdate { todo });
            }
            Ok(None) => send_error(ctx.tx, ErrorCode::SessionNotFound, "todo not found"),
            Err(e) => send_error(ctx.tx, ErrorCode::InternalError, format!("move todo: {e}")),
        },
        TodoActionPayload::CompleteTodo { todo_id, completed } => {
            match todos.set_completed(&todo_id, completed).await {
                Ok(Some(todo)) => {
                    let _ = ctx.tx.send(ServerMessage::TodoUpdate { todo });
                }
                Ok(None) => send_error(ctx.tx, ErrorCode::SessionNotFound, "todo not found"),
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("complete todo: {e}"),
                ),
            }
        }
        TodoActionPayload::ArchiveTodo { todo_id } => match todos.archive(&todo_id).await {
            Ok(()) => {
                let _ = ctx.tx.send(ServerMessage::TodoDeleted {
                    todo_id,
                    workspace_id: None,
                });
            }
            Err(e) => send_error(
                ctx.tx,
                ErrorCode::InternalError,
                format!("archive todo: {e}"),
            ),
        },
        TodoActionPayload::UndoTodo { todo_id } => match todos.undo(&todo_id).await {
            Ok(Some(todo)) => {
                let _ = ctx.tx.send(ServerMessage::TodoUpdate { todo });
            }
            Ok(None) => send_error(
                ctx.tx,
                ErrorCode::InvalidMessage,
                "nothing to undo for this todo",
            ),
            Err(e) => send_error(ctx.tx, ErrorCode::InternalError, format!("undo todo: {e}")),
        },
        TodoActionPayload::DeleteTodo { todo_id, confirmed } => {
            if !confirmed {
                send_error(
                    ctx.tx,
                    ErrorCode::InvalidMessage,
                    "todo deletion requires confirmation",
                );
                return;
            }
            // Look up workspace before delete for the broadcast.
            let workspace_id: Option<String> =
                sqlx::query_scalar("SELECT workspace_id FROM todos WHERE id = ?")
                    .bind(&todo_id)
                    .fetch_optional(ctx.db.read_pool())
                    .await
                    .ok()
                    .flatten();
            match todos.delete(&todo_id).await {
                Ok(()) => {
                    let _ = ctx.tx.send(ServerMessage::TodoDeleted {
                        todo_id,
                        workspace_id,
                    });
                }
                Err(e) => send_error(
                    ctx.tx,
                    ErrorCode::InternalError,
                    format!("delete todo: {e}"),
                ),
            }
        }
    }
}

pub(crate) async fn handle_workspace_file_action(
    ctx: &DispatchCtx<'_>,
    action: ri_sdk::protocol::workspace::WorkspaceFileActionPayload,
) {
    let store = store(ctx.db);
    match action {
        ri_sdk::protocol::workspace::WorkspaceFileActionPayload::ListWorkspaceFiles {
            workspace_id,
            path,
        } => match store.files().list(&workspace_id, path.as_deref()).await {
            Ok(files) => {
                let _ = ctx.tx.send(ServerMessage::WorkspaceFilesListV2 {
                    workspace_id,
                    files,
                });
            }
            Err(e) => {
                let _ = ctx.tx.send(ServerMessage::WorkspaceFileActionFailed {
                    action: ri_sdk::protocol::workspace::WorkspaceFileAction::List,
                    file_name: None,
                    message: format!("list workspace files: {e}"),
                });
            }
        },
        ri_sdk::protocol::workspace::WorkspaceFileActionPayload::UploadWorkspaceFile {
            workspace_id,
            path,
            name,
            data_b64,
        } => {
            if store
                .workspaces()
                .get(&workspace_id)
                .await
                .ok()
                .flatten()
                .is_none()
            {
                send_error(ctx.tx, ErrorCode::SessionNotFound, "workspace not found");
                return;
            }
            match store
                .files()
                .upload(&workspace_id, path.as_deref(), &name, &data_b64)
                .await
            {
                Ok(_file) => {
                    let _ = ctx
                        .tx
                        .send(ServerMessage::WorkspaceFilesUpdated { workspace_id });
                }
                Err(e) => {
                    let _ = ctx.tx.send(ServerMessage::WorkspaceFileActionFailed {
                        action: ri_sdk::protocol::workspace::WorkspaceFileAction::Upload,
                        file_name: Some(name),
                        message: format!("upload workspace file: {e}"),
                    });
                }
            }
        }
        ri_sdk::protocol::workspace::WorkspaceFileActionPayload::DeleteWorkspaceFile {
            workspace_id,
            path,
        } => match store.files().delete(&workspace_id, &path).await {
            Ok(()) => {
                let _ = ctx
                    .tx
                    .send(ServerMessage::WorkspaceFilesUpdated { workspace_id });
            }
            Err(e) => {
                let _ = ctx.tx.send(ServerMessage::WorkspaceFileActionFailed {
                    action: ri_sdk::protocol::workspace::WorkspaceFileAction::Delete,
                    file_name: None,
                    message: format!("delete workspace file: {e}"),
                });
            }
        },
        ri_sdk::protocol::workspace::WorkspaceFileActionPayload::RestoreWorkspaceFile {
            workspace_id,
            path,
        } => match store.files().restore(&workspace_id, &path).await {
            Ok(Some(_file)) => {
                let _ = ctx
                    .tx
                    .send(ServerMessage::WorkspaceFilesUpdated { workspace_id });
            }
            Ok(None) => send_error(
                ctx.tx,
                ErrorCode::SessionNotFound,
                format!("no trashed copy of {path}"),
            ),
            Err(e) => {
                let _ = ctx.tx.send(ServerMessage::WorkspaceFileActionFailed {
                    action: ri_sdk::protocol::workspace::WorkspaceFileAction::Restore,
                    file_name: None,
                    message: format!("restore workspace file: {e}"),
                });
            }
        },
    }
}

// ── @-mentions (plan §6.4) ────────────────────────────────────────────────

pub(crate) async fn handle_resolve_mentions(ctx: &DispatchCtx<'_>, text: String) {
    // Todo mentions scope to a workspace when the text names one; the
    // desktop can also prefix its active workspace via a later protocol
    // extension. Resolution is best-effort and never fails the request.
    let matches =
        crate::workspaces::mentions::resolve_mentions(&text, None, ctx.db.read_pool()).await;
    let _ = ctx.tx.send(ServerMessage::MentionMatches { matches });
}

// ── Unified search ────────────────────────────────────────────────────────

pub(crate) async fn handle_unified_search(
    ctx: &DispatchCtx<'_>,
    query: String,
    scope: Option<Vec<String>>,
) {
    let store = store(ctx.db);
    let search = store.search();
    // Chat history & artifacts are part of unified search (plan §6.3) unless the
    // client explicitly scoped to workspace content kinds.
    let chat_scoped_out = scope
        .as_deref()
        .map(|s| !s.is_empty() && !s.iter().any(|k| k == "chat"))
        .unwrap_or(false);

    if chat_scoped_out {
        match search.query(&query, scope.as_deref()).await {
            Ok(results) => {
                let _ = ctx.tx.send(ServerMessage::SearchResults { query, results });
            }
            Err(e) => send_error(ctx.tx, ErrorCode::InternalError, format!("search: {e}")),
        }
        return;
    }

    let (ws_res, chat_res, art_res) = tokio::join!(
        search.query(&query, scope.as_deref()),
        search.query_chat(&query, 20),
        search.query_artifacts(&query, 20),
    );
    match ws_res {
        Ok(mut results) => {
            if let Ok(chat) = chat_res {
                results.extend(chat);
            }
            if let Ok(artifacts) = art_res {
                results.extend(artifacts);
            }
            let _ = ctx.tx.send(ServerMessage::SearchResults { query, results });
        }
        Err(e) => send_error(ctx.tx, ErrorCode::InternalError, format!("search: {e}")),
    }
}

// ── Workspace-bound session creation ──────────────────────────────────────

/// `new_session_in_workspace` — same as NewSession but the session is bound
/// to a workspace and context.md is preloaded into its system context.
pub(crate) async fn handle_newsession_in_workspace(
    ctx: &DispatchCtx<'_>,
    current_session: &mut Option<Arc<SessionManager>>,
    active_model: &mut crate::server::types::ActiveModelState,
    active_profile: &mut crate::server::types::ActiveProfileState,
    workspace_id: String,
) {
    use super::session::broadcast_sessions_list;
    let session_arc = match crate::server::workspace_session::create(
        ctx.db,
        ctx.runtime,
        ctx.cage_coordinator,
        ctx.sessions,
        &workspace_id,
        ctx.cwd,
    )
    .await
    {
        Ok(session) => session,
        Err(error) => {
            use crate::server::workspace_session::CreateError;
            // Preserve the desktop's two reply shapes: a domain failure it can
            // surface in the new-session flow, and a plain error otherwise.
            match &error {
                CreateError::NotFound => {
                    let _ = ctx
                        .tx
                        .send(ServerMessage::SessionInWorkspaceCreationFailed {
                            code: ErrorCode::SessionNotFound,
                            message: error.to_string(),
                        });
                }
                CreateError::Unavailable(_) => {
                    let _ = ctx
                        .tx
                        .send(ServerMessage::SessionInWorkspaceCreationFailed {
                            code: ErrorCode::InvalidMessage,
                            message: error.to_string(),
                        });
                }
                CreateError::Worktree(_) => {
                    send_error(ctx.tx, ErrorCode::InvalidRequest, error.to_string());
                }
                CreateError::Load(_) | CreateError::Persist(_) => {
                    send_error(ctx.tx, ErrorCode::InternalError, error.to_string());
                }
            }
            return;
        }
    };
    let session_id = session_arc.get_session_id().to_string();
    *current_session = Some(session_arc.clone());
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

    crate::server::subscribe_to_session(ctx.subscribers.as_ref(), &session_id, ctx.tx.clone())
        .await;

    broadcast_sessions_list(ctx.db.as_ref(), ctx.subscribers, ctx.session_engines).await;
}

fn send_github_error(
    tx: &tokio::sync::mpsc::UnboundedSender<ServerMessage>,
    code: ErrorCode,
    message: String,
) {
    let _ = tx.send(ServerMessage::GithubOperationFailed { code, message });
}
