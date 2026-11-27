//! WebSocket message dispatch — extracted from server.rs.
//! Contains `handle_client_message` and per-concern handler modules.
//!
//! Architectural note: This is a match-based dispatcher over 30+ ClientMessage
//! variants. Rust does not support splitting match arms across files, so the
//! dispatcher lives here and delegates to handler modules organised by concern:
//!
//! | Module      | Concern                                |
//! |-------------|----------------------------------------|
//! | `auth`      | Authenticate, AttachSession            |
//! | `session`   | NewSession, Fork, GetTree, RunTool, …  |
//! | `models`    | Model/profile selection, params        |
//! | `providers` | Provider CRUD, model catalog refresh   |
//! | `messages`  | Edit, remove, fetch entry content      |
//! | `lifecycle` | Delete session, toggle pin             |
//! | `panel`     | Web panel state, actions, cookies      |
//! | `tools`     | List available tools                   |
//! | (profiles removed — agents.md + server_config) |
//! | `artifacts` | Save artifact versions                 |

use ri_session::SessionManager;
pub mod auth;
pub mod lifecycle;
pub mod limits;
pub mod messages;
pub mod models;
pub mod panel;
pub mod providers;
pub mod session;
pub mod tools;
pub mod usage;
pub mod workspaces;

#[cfg(test)]
mod github_workspace;
#[cfg(test)]
mod serper_settings;
#[cfg(test)]
mod session_in_workspace;

use session::{DispatchCtx, OwnedDispatchCtx};

use super::types::{ActiveModelState, ActiveProfileState};
use crate::cage::{normalize_policy_settings, validate_policy_rule_budget};
use crate::server::db::config::ConfigRepository;
use crate::server::types::ClientMessageContext;
use ri_sdk::{
    protocol::{ClientMessage, ErrorCode, ServerMessage},
};
use std::sync::Arc;

/// Map the live cage config's network mode back to the wire posture. A backend
/// without a network filter narrows the live mode to `deny`, so the client sees
/// what sessions actually get rather than the stored request.
fn effective_net_posture(config: &crate::cage::CageConfig) -> ri_sdk::config::NetPosture {
    match config.net_mode.as_str() {
        "deny" => ri_sdk::config::NetPosture::Hermetic,
        "allowlist" => ri_sdk::config::NetPosture::Allowlist,
        _ => ri_sdk::config::NetPosture::Public,
    }
}

pub(crate) async fn handle_client_message(
    msg: ClientMessage,
    ctx: ClientMessageContext<'_>,
    active_model: &mut ActiveModelState,
    active_profile: &mut ActiveProfileState,
    current_session: &mut Option<Arc<SessionManager>>,
) {
    // The per-connection loop is serial because `active_model`,
    // `active_profile`, and `current_session` are connection-scoped state.
    // Messages that do not read or mutate that state are independent commands
    // (archive cleanup, provider/config updates, workspace queries, usage, …).
    // Dispatch those on their own task so a slow one cannot hold up a session
    // switch or attach that follows it. Session-selection commands still run
    // in arrival order on the connection loop.
    if is_connection_independent(&msg) {
        let owned = OwnedDispatchCtx::new(&ctx);
        let mut detached_model = ActiveModelState::clone(active_model);
        let mut detached_profile = *active_profile;
        let mut detached_session = (*current_session).clone();
        tokio::spawn(async move {
            let detached_ctx = owned.as_client_context();
            handle_client_message_iner(
                msg,
                detached_ctx,
                &mut detached_model,
                &mut detached_profile,
                &mut detached_session,
            )
            .await;
        });
        return;
    }

    handle_client_message_iner(msg, ctx, active_model, active_profile, current_session).await;
}

/// Whether a message is safe to run outside the connection's serial path.
///
/// Everything in this list only touches shared server state (DB, providers,
/// workspaces, usage, config) or sends a self-contained reply. Anything that
/// reads or writes the connection's selected session/model/profile stays on
/// the serial path so commands like NewSession then AttachSession remain
/// ordered.
fn is_connection_independent(msg: &ClientMessage) -> bool {
    matches!(
        msg,
        ClientMessage::Authenticate { .. }
            | ClientMessage::Ping
            | ClientMessage::SetNetPosture { .. }
            | ClientMessage::GetNetPosture
            | ClientMessage::SetCageSettings { .. }
            | ClientMessage::GetCageSettings
            | ClientMessage::SetSessionAccess { .. }
            | ClientMessage::GetSessionAccess { .. }
            | ClientMessage::GetProviders
            | ClientMessage::AddProvider { .. }
            | ClientMessage::RemoveProvider { .. }
            | ClientMessage::GetTools
            | ClientMessage::WorkspaceAction { .. }
            | ClientMessage::WorkspaceFileAction { .. }
            | ClientMessage::TodoAction { .. }
            | ClientMessage::UnifiedSearch { .. }
            | ClientMessage::ResolveMentions { .. }
            | ClientMessage::GetUsage
            | ClientMessage::GetBalance
            | ClientMessage::GetLimits
            | ClientMessage::SetProviderCeiling { .. }
            | ClientMessage::UpdateConfig { .. }
            | ClientMessage::GetServerConfig
            | ClientMessage::SetSerperKey { .. }
            | ClientMessage::GetUndoHistory { .. }
            | ClientMessage::UndoTurn { .. }
            | ClientMessage::UndoStep { .. }
            | ClientMessage::UndoFile { .. }
            | ClientMessage::RedoTurn { .. }
    )
}

/// The `server_config` reply. Built in one place so a setting reported by one
/// code path cannot be forgotten by another. Key presence is a bool: the secret
/// never leaves the server.
fn server_config_message(config: &ri_sdk::config::ServerConfig) -> ServerMessage {
    ServerMessage::ServerConfig {
        default_model: config.model.model.clone(),
        default_thinking_level: config.model.thinking_level.as_str().to_string(),
        serper_configured: config
            .serper_api_key
            .as_deref()
            .is_some_and(|key| !key.trim().is_empty()),
    }
}

async fn handle_client_message_iner(
    msg: ClientMessage,
    ctx: ClientMessageContext<'_>,
    active_model: &mut ActiveModelState,
    active_profile: &mut ActiveProfileState,
    current_session: &mut Option<Arc<SessionManager>>,
) {
    let ClientMessageContext {
        runtime,
        tx,
        tool_registry,
        http_client,
        model_config,
        api_key,
        sessions,
        cwd,
        db,
        edit_handle: _edit_handle,
        subscribers,
        session_engines,
        usage_store,
        cage_coordinator,
    } = ctx;

    let dispatch_ctx = DispatchCtx {
        runtime: &runtime,
        tx,
        tool_registry: &tool_registry,
        http_client: &http_client,
        model_config: &model_config,
        api_key: &api_key,
        sessions: &sessions,
        cwd,
        db: &db,
        session_engines: &session_engines,
        subscribers: &subscribers,
        usage_store: &usage_store,
        cage_coordinator: &cage_coordinator,
    };

    match msg {
        // ── Auth ────────────────────────────────────────────────────────
        ClientMessage::Authenticate { .. } => {
            auth::handle_authenticate(&dispatch_ctx).await;
        }
        ClientMessage::AttachSession { session_id } => {
            auth::handle_attach_session(
                &dispatch_ctx,
                current_session,
                active_model,
                active_profile,
                &session_engines,
                &subscribers,
                session_id,
            )
            .await;
        }

        // ── Ping ────────────────────────────────────────────────────────
        ClientMessage::Ping => {
            let _ = tx.send(ServerMessage::pong());
        }

        // ── Session ─────────────────────────────────────────────────────
        ClientMessage::NewSession => {
            session::handle_newsession(
                &dispatch_ctx,
                current_session,
                active_model,
                active_profile,
            )
            .await;
        }
        ClientMessage::NewHostSession { policy } => {
            session::handle_new_host_session(
                &dispatch_ctx,
                current_session,
                active_model,
                active_profile,
                policy,
            )
            .await;
        }
        ClientMessage::Fork { entry_id } => {
            session::handle_fork(
                &dispatch_ctx,
                current_session,
                active_model,
                active_profile,
                entry_id,
            )
            .await;
        }
        ClientMessage::GetTree => {
            session::handle_get_tree(&dispatch_ctx, current_session).await;
        }
        ClientMessage::GetSessions => {
            session::handle_getsessions(
                &dispatch_ctx,
                current_session,
                active_model,
                active_profile,
            )
            .await;
        }
        ClientMessage::ReturnToParent => {
            session::handle_return_to_parent(
                &dispatch_ctx,
                current_session,
                active_model,
                active_profile,
            )
            .await;
        }
        ClientMessage::RunTool { name, arguments } => {
            session::handle_runtool(
                &dispatch_ctx,
                current_session,
                active_model,
                active_profile,
                name,
                arguments,
            )
            .await;
        }

        // ── Model & Profile Config ──────────────────────────────────────
        ClientMessage::GetModels => {
            models::handle_get_models(&dispatch_ctx, active_model, &api_key).await;
        }
        ClientMessage::SetModel { model_id, provider } => {
            models::handle_set_model(
                &dispatch_ctx,
                current_session,
                active_model,
                model_id,
                provider,
            )
            .await;
        }
        ClientMessage::SetThinkingLevel { level } => {
            models::handle_set_thinking_level(
                &dispatch_ctx,
                current_session,
                active_model,
                active_profile,
                level.as_str(),
            )
            .await;
        }
        ClientMessage::SetNetPosture { posture } => {
            // Persist + update the live cage override. The wire enum rejects
            // unknown postures before they reach this handler. A posture the
            // compiled backend cannot represent is reduced by the coordinator
            // (an address allowlist becomes hermetic); the stored row keeps what
            // the user asked for, so another backend can enforce it in full.
            let mut config = match db.load_config().await {
                Ok(c) => c,
                Err(e) => {
                    let _ = dispatch_ctx.tx.send(ServerMessage::error(
                        ErrorCode::InternalError,
                        format!("load config: {e}"),
                    ));
                    return;
                }
            };
            config.net_posture = posture;
            if let Err(e) = db.save_config(&config).await {
                let _ = dispatch_ctx.tx.send(ServerMessage::error(
                    ErrorCode::InternalError,
                    format!("save config: {e}"),
                ));
                return;
            }
            dispatch_ctx
                .cage_coordinator
                .set_net_posture(
                    posture.as_str(),
                    crate::cage::split_paths(&config.net_allowlist),
                )
                .await;
            let _ = dispatch_ctx.tx.send(ServerMessage::NetPosture { posture });
        }
        ClientMessage::GetNetPosture => {
            // Report what sessions actually get: the live cage config, which a
            // backend without address filtering narrows for an allowlist.
            let posture = effective_net_posture(&dispatch_ctx.cage_coordinator.config().await);
            let _ = dispatch_ctx.tx.send(ServerMessage::NetPosture { posture });
        }
        ClientMessage::SetCageSettings { settings } => {
            // Validate first: a malformed rule would otherwise persist and
            // surface only when the next session fails to provision.
            let settings = match normalize_policy_settings(&settings) {
                Ok(settings) => settings,
                Err(error) => {
                    let _ = dispatch_ctx
                        .tx
                        .send(ServerMessage::error(ErrorCode::InvalidRequest, error));
                    return;
                }
            };
            if settings.connect_loopback
                && !dispatch_ctx.cage_coordinator.supports_session_loopback()
            {
                let _ = dispatch_ctx.tx.send(ServerMessage::error(
                    ErrorCode::InvalidRequest,
                    format!(
                        "{} cannot attribute loopback listeners to a session; \
                         session loopback stays disabled",
                        dispatch_ctx.cage_coordinator.backend_name()
                    ),
                ));
                return;
            }
            let mut candidate = dispatch_ctx.cage_coordinator.config().await;
            candidate.apply_policy_settings(&settings);
            if let Err(error) = validate_policy_rule_budget(&candidate) {
                let _ = dispatch_ctx
                    .tx
                    .send(ServerMessage::error(ErrorCode::InvalidRequest, error));
                return;
            }
            let mut config = match db.load_config().await {
                Ok(c) => c,
                Err(e) => {
                    let _ = dispatch_ctx.tx.send(ServerMessage::error(
                        ErrorCode::InternalError,
                        format!("load config: {e}"),
                    ));
                    return;
                }
            };
            config.cage_connect_loopback = settings.connect_loopback;
            config.net_posture = ri_sdk::config::NetPosture::parse(&settings.net_posture);
            config.net_allowlist = settings.net_allowlist.join(",");
            config.cage_exec_dirs = settings.exec_dirs.join(",");
            config.cage_protected_paths = settings.protected_paths.join(",");
            config.cage_net_dns = settings.net_dns.join(",");
            config.cage_pids_max = settings.pids_max;
            config.cage_timeout_secs = settings.timeout_secs;
            config.cage_allow_unrestricted_host = settings.allow_unrestricted_host;
            config.cage_default_credential_guard = settings.default_credential_guard;
            config.cage_unrestricted_idle_mins = settings.unrestricted_idle_timeout_mins;
            config.cage_fs_rules = match serde_json::to_string(&settings.fs_rules) {
                Ok(json) => json,
                Err(e) => {
                    let _ = dispatch_ctx.tx.send(ServerMessage::error(
                        ErrorCode::InternalError,
                        format!("encode cage fs rules: {e}"),
                    ));
                    return;
                }
            };
            if let Err(e) = db.save_config(&config).await {
                let _ = dispatch_ctx.tx.send(ServerMessage::error(
                    ErrorCode::InternalError,
                    format!("save config: {e}"),
                ));
                return;
            }
            dispatch_ctx
                .cage_coordinator
                .set_cage_policy(&settings)
                .await;
            // Echo the effective defaults, not just the request payload, so
            // blank fields come back as the values new sessions will use.
            let settings = dispatch_ctx
                .cage_coordinator
                .config()
                .await
                .policy_settings();
            let _ = dispatch_ctx
                .tx
                .send(ServerMessage::CageSettings { settings });
        }
        ClientMessage::GetCageSettings => {
            let settings = dispatch_ctx
                .cage_coordinator
                .config()
                .await
                .policy_settings();
            let _ = dispatch_ctx
                .tx
                .send(ServerMessage::CageSettings { settings });
        }
        ClientMessage::SetSessionAccess { session_id, policy } => {
            session::handle_set_session_access(&dispatch_ctx, session_id, policy).await;
        }
        ClientMessage::GetSessionAccess { session_id } => {
            session::handle_get_session_access(&dispatch_ctx, session_id).await;
        }
        ClientMessage::SetMaxTokens { max_tokens } => {
            models::handle_set_max_tokens(&dispatch_ctx, current_session, active_model, max_tokens)
                .await;
        }
        ClientMessage::SetTemperature { temperature } => {
            models::handle_set_temperature(
                &dispatch_ctx,
                current_session,
                active_model,
                temperature,
            )
            .await;
        }
        // ── Providers ───────────────────────────────────────────────────
        ClientMessage::GetProviders => {
            providers::handle_get_providers(&dispatch_ctx).await;
        }
        ClientMessage::AddProvider {
            name,
            api_url,
            api_key,
            category,
            config,
            oauth,
            ..
        } => {
            providers::handle_add_provider(
                &dispatch_ctx,
                name,
                api_url,
                api_key,
                category,
                config,
                oauth,
            )
            .await;
        }
        ClientMessage::RefreshModels { provider_name } => {
            providers::handle_refresh_models(&dispatch_ctx, active_model, provider_name).await;
        }
        ClientMessage::UpdateProvider {
            name,
            new_name,
            api_url,
            credential,
            category,
            config,
            ..
        } => {
            providers::handle_update_provider(
                &dispatch_ctx,
                active_model,
                name,
                crate::server::db::provider::ProviderUpdate {
                    new_name,
                    api_url,
                    credential: match credential {
                        ri_sdk::protocol::ProviderCredentialUpdate::Keep => {
                            crate::server::db::provider::CredentialUpdate::Keep
                        }
                        ri_sdk::protocol::ProviderCredentialUpdate::SetApiKey { api_key } => {
                            crate::server::db::provider::CredentialUpdate::SetApiKey(api_key)
                        }
                        ri_sdk::protocol::ProviderCredentialUpdate::SetOAuth { oauth } => {
                            crate::server::db::provider::CredentialUpdate::SetOAuth(oauth)
                        }
                        ri_sdk::protocol::ProviderCredentialUpdate::Clear => {
                            crate::server::db::provider::CredentialUpdate::Clear
                        }
                    },
                    category,
                    config,
                },
            )
            .await;
        }
        ClientMessage::RemoveProvider { name } => {
            providers::handle_remove_provider(&dispatch_ctx, name).await;
        }

        // ── Messages ────────────────────────────────────────────────────
        ClientMessage::EditMessage {
            entry_id,
            entry_index,
            new_content,
            annotations,
        } => {
            messages::handle_edit_message(
                &dispatch_ctx,
                current_session,
                active_model,
                active_profile,
                _edit_handle,
                &subscribers,
                entry_id,
                entry_index,
                new_content,
                annotations,
            )
            .await;
        }
        ClientMessage::RemoveMessage { entry_id } => {
            messages::handle_remove_message(
                &dispatch_ctx,
                current_session,
                active_model,
                active_profile,
                &subscribers,
                entry_id,
            )
            .await;
        }
        ClientMessage::GetEntryContent { entry_index } => {
            messages::handle_get_entry_content(&dispatch_ctx, current_session, entry_index).await;
        }

        // ── Session Lifecycle ───────────────────────────────────────────
        ClientMessage::TogglePin { session_id } => {
            lifecycle::handle_toggle_pin(&dispatch_ctx, session_id).await;
        }
        ClientMessage::DeleteSession {
            session_id,
            confirmed,
        } => {
            lifecycle::handle_delete_session(
                &dispatch_ctx,
                &session_engines,
                session_id,
                confirmed,
            )
            .await;
        }
        ClientMessage::DeleteAllSessions { confirmation } => {
            lifecycle::handle_delete_all_sessions(&dispatch_ctx, &session_engines, confirmation)
                .await;
        }

        // ── Panel ───────────────────────────────────────────────────────
        ClientMessage::SavePanelState { panel_state } => {
            panel::handle_save_panel_state(&dispatch_ctx, current_session, panel_state).await;
        }
        ClientMessage::PanelActionAck {
            request_id,
            ok,
            error,
        } => {
            panel::handle_panel_action_ack(&dispatch_ctx, current_session, request_id, ok, error)
                .await;
        }
        ClientMessage::PanelSnapshot {
            request_id,
            text,
            outer_html,
            image,
        } => {
            panel::handle_panel_snapshot(
                &dispatch_ctx,
                current_session,
                request_id,
                text,
                outer_html,
                image,
            )
            .await;
        }
        // ── Tools ───────────────────────────────────────────────────────
        ClientMessage::GetTools => {
            tools::handle_get_tools(&dispatch_ctx).await;
        }

        // ── Workspaces / Todos / Search ──────────────────────────────────
        ClientMessage::NewSessionInWorkspace { workspace_id } => {
            workspaces::handle_newsession_in_workspace(
                &dispatch_ctx,
                current_session,
                active_model,
                active_profile,
                workspace_id,
            )
            .await;
        }
        ClientMessage::WorkspaceAction { action } => {
            workspaces::handle_workspace_action(&dispatch_ctx, action).await;
        }
        ClientMessage::WorkspaceFileAction { action } => {
            workspaces::handle_workspace_file_action(&dispatch_ctx, action).await;
        }
        ClientMessage::TodoAction { action } => {
            workspaces::handle_todo_action(&dispatch_ctx, action).await;
        }
        ClientMessage::UnifiedSearch { query, scope } => {
            workspaces::handle_unified_search(&dispatch_ctx, query, scope).await;
        }
        ClientMessage::ResolveMentions { text } => {
            workspaces::handle_resolve_mentions(&dispatch_ctx, text).await;
        }

        // ── Usage & Balance ────────────────────────────────────────────────
        ClientMessage::GetUsage => {
            usage::handle_get_usage(&dispatch_ctx).await;
        }
        ClientMessage::GetBalance => {
            usage::handle_get_balance(&dispatch_ctx).await;
        }
        ClientMessage::GetLimits => {
            limits::handle_get_limits(&dispatch_ctx).await;
        }
        ClientMessage::SetProviderCeiling {
            provider,
            window,
            tokens,
        } => {
            limits::handle_set_provider_ceiling(&dispatch_ctx, &provider, window, tokens).await;
        }

        ClientMessage::UpdateConfig {
            model,
            thinking_level,
            ..
        } => {
            let db = dispatch_ctx.db;
            let mut config = match db.load_config().await {
                Ok(c) => c,
                Err(e) => {
                    let _ = dispatch_ctx.tx.send(ServerMessage::error(
                        ErrorCode::InternalError,
                        format!("load config: {e}"),
                    ));
                    return;
                }
            };
            if let Some(model) = model {
                if !model.trim().is_empty() {
                    config.model.model = model;
                }
            }
            if let Some(level) = thinking_level {
                config.model.thinking_level = level;
            }
            if let Err(e) = db.save_config(&config).await {
                let _ = dispatch_ctx.tx.send(ServerMessage::error(
                    ErrorCode::InternalError,
                    format!("save config: {e}"),
                ));
                return;
            }
            let _ = dispatch_ctx.tx.send(server_config_message(&config));
        }
        ClientMessage::SetSerperKey { api_key } => {
            let mut config = match dispatch_ctx.db.load_config().await {
                Ok(config) => config,
                Err(e) => {
                    let _ = dispatch_ctx.tx.send(ServerMessage::error(
                        ErrorCode::InternalError,
                        format!("load config: {e}"),
                    ));
                    return;
                }
            };
            // Blank and whitespace-only both mean "no key": a stored " " would
            // otherwise report as configured while every call failed on auth.
            config.serper_api_key = api_key
                .map(|key| key.trim().to_owned())
                .filter(|key| !key.is_empty());
            if let Err(e) = dispatch_ctx.db.save_config(&config).await {
                let _ = dispatch_ctx.tx.send(ServerMessage::error(
                    ErrorCode::InternalError,
                    format!("save config: {e}"),
                ));
                return;
            }
            log::info!(
                "web_search key {}",
                if config.serper_api_key.is_some() {
                    "updated"
                } else {
                    "cleared"
                }
            );
            let _ = dispatch_ctx.tx.send(server_config_message(&config));
        }
        ClientMessage::GetServerConfig => match dispatch_ctx.db.load_config().await {
            Ok(config) => {
                let _ = dispatch_ctx.tx.send(server_config_message(&config));
            }
            Err(e) => {
                let _ = dispatch_ctx.tx.send(ServerMessage::error(
                    ErrorCode::InternalError,
                    format!("load config: {e}"),
                ));
            }
        },

        // ── Out-of-cage Change Tracking & Surgical Undo ─────────────────
        ClientMessage::GetUndoHistory { session_id } => {
            let turns = match dispatch_ctx.cage_coordinator.undo_tracker() {
                Some(tracker) => tracker.list_history(&session_id).await.unwrap_or_default(),
                None => Vec::new(),
            };
            let _ = dispatch_ctx
                .tx
                .send(ServerMessage::UndoHistory { session_id, turns });
        }
        ClientMessage::UndoTurn {
            session_id,
            turn_id,
            force,
        } => {
            let sid = session_id.clone();
            handle_undo_command(&dispatch_ctx, &session_id, |tracker| async move {
                tracker.undo_turn(&sid, turn_id.as_deref(), force).await
            })
            .await;
        }
        ClientMessage::UndoStep {
            session_id,
            step_id,
            force,
        } => {
            let sid = session_id.clone();
            handle_undo_command(&dispatch_ctx, &session_id, |tracker| async move {
                tracker.undo_step(&sid, step_id, force).await
            })
            .await;
        }
        ClientMessage::UndoFile {
            session_id,
            turn_id,
            rel_path,
            force,
        } => {
            let sid = session_id.clone();
            handle_undo_command(&dispatch_ctx, &session_id, |tracker| async move {
                tracker.undo_file(&sid, &turn_id, &rel_path, force).await
            })
            .await;
        }
        ClientMessage::RedoTurn {
            session_id,
            turn_id,
            force,
        } => {
            let sid = session_id.clone();
            handle_undo_command(&dispatch_ctx, &session_id, |tracker| async move {
                tracker.redo_turn(&sid, turn_id.as_deref(), force).await
            })
            .await;
        }

        _ => {
            log::warn!("Unhandled client message");
        }
    }
}

async fn handle_undo_command<F, Fut>(
    dispatch_ctx: &DispatchCtx<'_>,
    session_id: &str,
    op: F,
) where
    F: FnOnce(Arc<crate::cage::UndoTracker>) -> Fut,
    Fut: std::future::Future<
        Output = anyhow::Result<(
            ri_sdk::protocol::undo::UndoActionResult,
            Option<std::path::PathBuf>,
        )>,
    >,
{
    let Some(tracker) = dispatch_ctx.cage_coordinator.undo_tracker().cloned() else {
        let _ = dispatch_ctx.tx.send(ServerMessage::error(
            ErrorCode::InternalError,
            "undo tracking is not initialized on this server",
        ));
        return;
    };
    match op(Arc::clone(&tracker)).await {
        Ok((result, mutated_workspace)) => {
            if let Some(ws) = mutated_workspace {
                dispatch_ctx
                    .cage_coordinator
                    .mark_workspace_workers_dirty(&ws);
            }
            let turns = tracker.list_history(session_id).await.unwrap_or_default();
            let _ = dispatch_ctx.tx.send(ServerMessage::UndoResult {
                result,
                turns: turns.clone(),
            });
            // Broadcast refreshed history to any other connected clients on this session.
            let sub = dispatch_ctx.subscribers.read().await;
            if let Some(senders) = sub.get(session_id) {
                let update = ServerMessage::UndoHistory {
                    session_id: session_id.to_string(),
                    turns,
                };
                for sender in senders {
                    let _ = sender.send(update.clone());
                }
            }
        }
        Err(e) => {
            let _ = dispatch_ctx.tx.send(ServerMessage::error(
                ErrorCode::InternalError,
                format!("undo failed: {e:#}"),
            ));
        }
    }
}
