use super::*;
use crate::state::ToastTone;

pub(super) fn route_directory(
    msg: &ServerMessage,
    _acc: &mut StreamingAccumulators,
    app_state: &AppState,
    actions: &mut Vec<ChatAction>,
) {
    match msg {
        ServerMessage::SessionsList { sessions } => {
            actions.push(ChatAction::SessionsLoaded {
                sessions: sessions.clone(),
            });
        }
        ServerMessage::ModelsList { models, .. } => {
            actions.push(ChatAction::ModelsLoaded {
                models: models.clone(),
            });
        }
        ServerMessage::ModelChanged { model_id, .. } => {
            actions.push(ChatAction::ModelChanged {
                model_id: model_id.clone(),
            });
        }
        ServerMessage::ProvidersList { providers } => {
            actions.push(ChatAction::ProvidersLoaded {
                providers: providers.clone(),
            });
        }
        ServerMessage::ProviderAdded { name } => {
            actions.push(ChatAction::ProviderRefreshState {
                provider_name: name.clone(),
                state: ProviderRefreshState::Refreshing,
                fetched_at: None,
            });
        }
        ServerMessage::ProviderRemoved { name } => {
            actions.push(ChatAction::ProviderRemoved { name: name.clone() });
        }
        ServerMessage::ProviderModelsRefreshed {
            provider_name,
            models,
        } => {
            actions.push(ChatAction::ProviderModelsRefreshed {
                provider_name: provider_name.clone(),
                models: models.clone(),
            });
        }
        ServerMessage::SessionDeleted { session_id } => {
            actions.push(ChatAction::RemoveSession {
                session_id: session_id.clone(),
            });
        }
        ServerMessage::AllSessionsDeleted => actions.push(ChatAction::ClearSessions),
        ServerMessage::ForkCompleted { new_session_id, .. } => {
            actions.push(ChatAction::SetActiveSession {
                session_id: new_session_id.clone(),
            });
        }
        ServerMessage::MessageRemoved { entry_id } => {
            if let Some(sid) = app_state.active_session_id.clone() {
                actions.push(ChatAction::RemoveMessage {
                    session_id: sid,
                    entry_id: entry_id.clone(),
                });
            }
        }
        ServerMessage::CageAuditEvent {
            session_id,
            hook,
            denied,
            path,
            pid,
            ts,
            tool,
        } => {
            actions.push(ChatAction::AuditEvent {
                event: AuditEventData {
                    session_id: session_id.clone(),
                    hook: hook.clone(),
                    denied: *denied,
                    path: path.clone(),
                    pid: *pid,
                    ts: ts.clone(),
                    tool: tool.clone(),
                },
            });
        }
        ServerMessage::NetPosture { posture } => {
            actions.push(ChatAction::SetNetPosture { posture: *posture });
        }
        ServerMessage::CageSettings { settings } => {
            actions.push(ChatAction::CageSettingsLoaded {
                settings: settings.clone(),
            });
        }
        ServerMessage::SessionAccessUpdated {
            session_id,
            policy,
            effective_cwd,
        } => {
            actions.push(ChatAction::SessionAccessUpdated {
                session_id: session_id.clone(),
                policy: policy.clone(),
                effective_cwd: effective_cwd.clone(),
            });
        }
        ServerMessage::UndoHistory { session_id, turns } => {
            actions.push(ChatAction::UndoHistoryLoaded {
                session_id: session_id.clone(),
                turns: turns.clone(),
            });
        }
        ServerMessage::UndoResult { result, turns } => {
            actions.push(ChatAction::UndoResultReceived {
                result: result.clone(),
                turns: turns.clone(),
            });
            if result.ok {
                actions.push(ChatAction::PushToast {
                    tone: ToastTone::Success,
                    message: result.message.clone(),
                });
            } else if result.conflicts.is_empty() && !result.message.is_empty() {
                actions.push(ChatAction::PushToast {
                    tone: ToastTone::Info,
                    message: result.message.clone(),
                });
            }
        }
        ServerMessage::UsageData {
            total_prompt_tokens,
            total_completion_tokens,
            cache_hit_tokens,
            cache_miss_tokens,
            request_count,
            model_costs,
            daily,
            recent,
        } => {
            actions.push(ChatAction::UsageLoaded {
                total_prompt_tokens: *total_prompt_tokens,
                total_completion_tokens: *total_completion_tokens,
                cache_hit_tokens: *cache_hit_tokens,
                cache_miss_tokens: *cache_miss_tokens,
                request_count: *request_count,
                model_costs: model_costs.clone(),
                daily: daily.clone(),
                recent: recent.clone(),
            });
        }
        ServerMessage::LimitsData {
            plans,
            generated_at,
        } => {
            actions.push(ChatAction::LimitsLoaded {
                plans: plans.clone(),
                generated_at: *generated_at,
            });
        }
        ServerMessage::BalanceData { provider_balance } => {
            actions.push(ChatAction::BalanceLoaded {
                balances: provider_balance.clone(),
            });
        }
        ServerMessage::WorkspacesList { workspaces } => {
            actions.push(ChatAction::WorkspacesLoaded {
                workspaces: workspaces.clone(),
            });
        }
        ServerMessage::WorkspaceUpdated { workspace } => {
            actions.push(ChatAction::WorkspaceUpsert {
                workspace: workspace.clone(),
            });
        }
        ServerMessage::WorkspaceSnapshot { workspace } => {
            actions.push(ChatAction::WorkspaceUpsert {
                workspace: ri_sdk::protocol::WorkspaceSummary {
                    id: workspace.id.clone(),
                    name: workspace.name.clone(),
                    description: workspace.description.clone(),
                    root_dir: workspace.root_dir.clone(),
                    ssh_command: workspace.ssh_command.clone(),
                    session_count: 0,
                    open_todo_count: 0,
                    due_todo_count: 0,
                    updated_at: workspace.updated_at.clone(),
                },
            });
        }
        ServerMessage::TodosList {
            workspace_id,
            todos,
        } => {
            actions.push(ChatAction::TodosListed {
                workspace_id: workspace_id.clone(),
                todos: todos.clone(),
            });
        }
        ServerMessage::TodoUpdate { todo } => {
            actions.push(ChatAction::TodoUpserted { todo: todo.clone() });
        }
        ServerMessage::TodoDeleted { todo_id, .. } => {
            actions.push(ChatAction::TodoRemoved {
                todo_id: todo_id.clone(),
            });
        }
        ServerMessage::GithubPush { message, .. } => {
            actions.push(ChatAction::SetZedNotice {
                notice: Some(message.clone()),
            });
        }
        ServerMessage::GithubLogin {
            user_code,
            verification_uri,
        } => {
            actions.push(ChatAction::SetGithubDeviceCode {
                code: Some(user_code.clone()),
            });
            actions.push(ChatAction::SetZedNotice {
                notice: Some(format!(
                    "The GitHub code is {user_code}. Approve at {verification_uri}."
                )),
            });
        }
        ServerMessage::GithubRepos { repos } => {
            actions.push(ChatAction::SetGithubRepos {
                repos: repos.clone(),
            });
        }
        ServerMessage::GithubAccount { login } => {
            actions.push(ChatAction::SetGithubDeviceCode { code: None });
            actions.push(ChatAction::SetGithubLogin {
                login: Some(login.clone()),
            });
            actions.push(ChatAction::SetZedNotice {
                notice: Some(format!("GitHub added as {login}")),
            });
        }
        ServerMessage::ServerDirectories {
            path,
            parent,
            entries,
        } => {
            actions.push(ChatAction::ServerDirectoriesLoaded {
                path: path.clone(),
                parent: parent.clone(),
                entries: entries.clone(),
            });
        }
        ServerMessage::SshConnected {
            command,
            home,
            path,
            parent,
            entries,
        } => {
            actions.push(ChatAction::SshPickerConnected {
                command: command.clone(),
                home: home.clone(),
                path: path.clone(),
                parent: parent.clone(),
                entries: entries.clone(),
            });
        }
        ServerMessage::RemoteDirectories {
            path,
            parent,
            entries,
            ..
        } => {
            actions.push(ChatAction::SshPickerListed {
                path: path.clone(),
                parent: parent.clone(),
                entries: entries.clone(),
            });
        }
        ServerMessage::SshOperationFailed { message, .. } => {
            actions.push(ChatAction::SshPickerFailed {
                message: message.clone(),
            });
        }
        ServerMessage::AgentsMd {
            workspace_id,
            content,
        } => {
            actions.push(ChatAction::AgentsMdLoaded {
                workspace_id: workspace_id.clone(),
                content: content.clone(),
            });
            actions.push(ChatAction::SetAgentsMdOpen { open: true });
        }
        ServerMessage::WorkspaceFilesListV2 { files, .. } => {
            actions.push(ChatAction::WorkspaceFilesLoaded {
                files: files.clone(),
            });
        }
        ServerMessage::WorkspaceFilesUpdated { .. } => {}
        ServerMessage::ServerConfig {
            default_model,
            default_thinking_level,
            serper_configured,
        } => {
            actions.push(ChatAction::ServerConfigLoaded {
                default_model: default_model.clone(),
                default_thinking_level: super::super::model::parse_thinking_level(
                    default_thinking_level,
                ),
                serper_configured: *serper_configured,
            });
        }
        _ => {}
    }
}
