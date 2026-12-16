use super::*;
use crate::state::NetPosture;

pub(super) fn apply_catalog(state: AppState, action: ChatAction) -> AppState {
    match action {
        ChatAction::SetStatus { status } => {
            let mut state = state;
            if status != crate::state::ConnectionStatus::Connected {
                for session in state.session_states.values_mut() {
                    session.connection_retry = None;
                }
            }
            AppState { status, ..state }
        }
        ChatAction::AuditEvent { event } => {
            let mut audit_events = vec![event];
            audit_events.extend(state.audit_events);
            audit_events.truncate(500);
            AppState {
                audit_events,
                ..state
            }
        }
        ChatAction::SetNetPosture { posture } => AppState {
            net_posture: posture,
            cage_policy: ri_sdk::protocol::CagePolicySettings {
                net_posture: posture.as_str().into(),
                ..state.cage_policy
            },
            ..state
        },
        ChatAction::SetCageSettings { connect_loopback } => AppState {
            cage_connect_loopback: connect_loopback,
            ..state
        },
        ChatAction::SetCageHostSettings {
            allow_unrestricted_host,
            default_credential_guard,
        } => AppState {
            cage_allow_unrestricted_host: allow_unrestricted_host,
            cage_default_credential_guard: default_credential_guard,
            ..state
        },
        ChatAction::CageSettingsLoaded { settings } => AppState {
            net_posture: NetPosture::parse(&settings.net_posture),
            cage_connect_loopback: settings.connect_loopback,
            cage_allow_unrestricted_host: settings.allow_unrestricted_host,
            cage_default_credential_guard: settings.default_credential_guard,
            cage_policy: settings,
            cage_notice: None,
            ..state
        },
        ChatAction::SessionAccessUpdated {
            session_id,
            policy,
            effective_cwd,
        } => {
            let mut next = state;
            let mode = policy.mode;
            update_session(&mut next.session_states, &session_id, |mut s| {
                s.access_policy = policy.clone();
                s.effective_cwd = effective_cwd.clone();
                s
            });
            for summary in &mut next.sessions {
                if summary.session_id == session_id {
                    summary.access_mode = mode;
                }
            }
            if next.active_session_id.as_deref() == Some(session_id.as_str())
                && !next.access_menu_open
            {
                next.access_draft = policy;
            }
            next
        }
        ChatAction::UndoHistoryLoaded { session_id, turns } => {
            let mut next = state;
            update_session(&mut next.session_states, &session_id, |mut s| {
                s.undo_turns = turns;
                s
            });
            next
        }
        ChatAction::UndoResultReceived { result, turns } => {
            let mut next = state;
            update_session(&mut next.session_states, &result.session_id, |mut s| {
                s.undo_turns = turns;
                s
            });
            next.undo_pending = false;
            let last_target = next.undo_last_request.take();
            if !result.ok && !result.conflicts.is_empty() {
                let target = last_target.unwrap_or_else(|| {
                    if result.action == "redo_turn" {
                        crate::state::UndoRetryTarget::RedoTurn { turn_id: None }
                    } else {
                        crate::state::UndoRetryTarget::Turn { turn_id: None }
                    }
                });
                next.undo_conflict = Some(crate::state::UndoConflictPrompt {
                    session_id: result.session_id,
                    target,
                    message: result.message,
                    conflicts: result.conflicts,
                });
            } else {
                next.undo_conflict = None;
            }
            next
        }
        ChatAction::SetCageRules { rules } => AppState {
            cage_policy: ri_sdk::protocol::CagePolicySettings {
                fs_rules: rules,
                ..state.cage_policy
            },
            ..state
        },
        ChatAction::SetCageNotice { notice } => AppState {
            cage_notice: notice,
            ..state
        },
        ChatAction::ModelsLoaded { models } => AppState { models, ..state },
        ChatAction::ModelChanged { model_id } => {
            let Some(session_id) = state.active_session_id.clone() else {
                return state;
            };
            let mut next = state;
            update_session(&mut next.session_states, &session_id, |mut s| {
                s.active_model = model_id;
                s
            });
            next
        }
        ChatAction::WorkspacesLoaded { workspaces } => AppState {
            workspaces,
            ..state
        },
        ChatAction::TodosListed {
            workspace_id,
            todos,
        } => AppState {
            todos,
            todos_workspace: Some(workspace_id.clone()),
            ..state
        },
        ChatAction::TodoUpserted { todo } => {
            let mut todos = state.todos;
            match todos.iter().position(|t| t.id == todo.id) {
                Some(index) => todos[index] = todo,
                None => todos.push(todo),
            }
            AppState { todos, ..state }
        }
        ChatAction::TodoRemoved { todo_id } => {
            let mut todos = state.todos;
            todos.retain(|t| t.id != todo_id);
            AppState { todos, ..state }
        }
        ChatAction::SetTodoColumn { column } => AppState {
            todo_column: column,
            ..state
        },
        ChatAction::WorkspaceUpsert { workspace } => {
            let previous = state.workspaces.iter().find(|w| w.id == workspace.id);
            let workspace = match previous {
                Some(previous) => ri_sdk::protocol::WorkspaceSummary {
                    open_todo_count: previous.open_todo_count,
                    due_todo_count: previous.due_todo_count,
                    ..workspace
                },
                None => workspace,
            };
            let mut workspaces: Vec<_> = state
                .workspaces
                .into_iter()
                .filter(|w| w.id != workspace.id)
                .collect();
            let id = workspace.id.clone();
            workspaces.push(workspace);
            super::adopt_workspace(
                AppState {
                    workspaces,
                    ..state
                },
                id,
            )
        }
        ChatAction::ServerDirectoriesLoaded {
            path,
            parent,
            entries,
        } => AppState {
            server_directories: Some(ServerDirectories {
                path,
                parent,
                entries,
            }),
            ..state
        },
        ChatAction::SetActiveWorkspace { workspace_id } => AppState {
            active_workspace_id: workspace_id,
            // The choice covers the session that is open now, so the next list
            // refresh does not quietly adopt its workspace again.
            rail_scope_followed: state.active_session_id.clone(),
            ..state
        },
        ChatAction::AgentsMdLoaded {
            workspace_id,
            content,
        } => AppState {
            agents_md: Some(AgentsMd {
                workspace_id,
                content,
            }),
            ..state
        },
        ChatAction::ServerConfigLoaded {
            default_model,
            default_thinking_level,
            serper_configured,
        } => AppState {
            default_model,
            default_thinking_level,
            serper_configured,
            ..state
        },
        ChatAction::SessionsLoaded { sessions } => {
            let local_turn: std::collections::HashSet<String> = state
                .sessions
                .iter()
                .filter(|s| s.run_state.is_running())
                .filter(|s| {
                    state
                        .session_states
                        .get(&s.session_id)
                        .is_some_and(|live| live.is_processing)
                })
                .map(|s| s.session_id.clone())
                .collect();
            let sessions: Vec<_> = sessions
                .into_iter()
                .map(|mut s| {
                    if local_turn.contains(&s.session_id) {
                        s.run_state = ri_sdk::message::RunState::Running;
                    }
                    s
                })
                .collect();
            let mut active_workspace_id = state.active_workspace_id.clone();
            let mut rail_scope_followed = state.rail_scope_followed.clone();
            if let Some(active) = state.active_session_id.as_ref()
                && state.rail_scope_followed.as_deref() != Some(active.as_str())
                && let Some(found) = sessions.iter().find(|s| &s.session_id == active)
            {
                active_workspace_id = if found.workspace_id.is_empty() {
                    None
                } else {
                    Some(found.workspace_id.clone())
                };
                rail_scope_followed = Some(active.clone());
            }
            let ready_sessions = super::ready_after(&state, &sessions);
            AppState {
                sessions,
                sessions_loaded: true,
                active_workspace_id,
                rail_scope_followed,
                ready_sessions,
                ..state
            }
        }
        ChatAction::RemoveSession { session_id } => {
            let sessions: Vec<_> = state
                .sessions
                .into_iter()
                .filter(|s| s.session_id != session_id)
                .collect();
            if state.active_session_id.as_deref() == Some(session_id.as_str()) {
                let mut session_states = state.session_states;
                session_states.remove(&session_id);
                AppState {
                    sessions,
                    active_session_id: None,
                    session_states,
                    ..state
                }
            } else {
                AppState { sessions, ..state }
            }
        }
        ChatAction::ClearSessions => AppState {
            sessions: Vec::new(),
            active_session_id: None,
            session_states: Default::default(),
            ..state
        },
        ChatAction::ProvidersLoaded { providers } => AppState {
            providers,
            provider_error: None,
            ..state
        },
        ChatAction::ProviderAdded { provider } => {
            if provider.name.is_empty() {
                return state;
            }
            let mut providers = state.providers;
            let mut provider_refresh = state.provider_refresh;
            if let Some(existing) = providers.iter_mut().find(|p| p.name == provider.name) {
                *existing = provider.clone();
            } else {
                providers.push(provider.clone());
            }
            provider_refresh.insert(
                provider.name.clone(),
                ProviderRefresh {
                    state: ProviderRefreshState::Refreshing,
                    fetched_at: None,
                    models: Vec::new(),
                },
            );
            AppState {
                providers,
                provider_refresh,
                ..state
            }
        }
        ChatAction::ProviderRemoved { name } => {
            let providers: Vec<_> = state
                .providers
                .into_iter()
                .filter(|p| p.name != name)
                .collect();
            let mut provider_refresh = state.provider_refresh;
            provider_refresh.remove(&name);
            AppState {
                providers,
                provider_refresh,
                ..state
            }
        }
        ChatAction::ProviderError { message } => AppState {
            provider_error: message,
            ..state
        },
        ChatAction::SetProviderTab { tab } => AppState {
            provider_tab: tab,
            ..state
        },
        ChatAction::SetEditingProvider { name } => AppState {
            editing_provider: name,
            clear_provider_credential: false,
            ..state
        },
        ChatAction::SetDeletingProvider { name } => AppState {
            deleting_provider: name,
            ..state
        },
        ChatAction::ToggleClearProviderCredential => AppState {
            clear_provider_credential: !state.clear_provider_credential,
            ..state
        },
        ChatAction::ProviderRefreshState {
            provider_name,
            state: refresh_state,
            fetched_at,
        } => {
            let mut provider_refresh = state.provider_refresh;
            let prev = provider_refresh
                .get(&provider_name)
                .cloned()
                .unwrap_or(ProviderRefresh {
                    state: ProviderRefreshState::Idle,
                    fetched_at: None,
                    models: Vec::new(),
                });
            provider_refresh.insert(
                provider_name,
                ProviderRefresh {
                    state: refresh_state,
                    fetched_at: fetched_at.or(prev.fetched_at),
                    models: prev.models,
                },
            );
            AppState {
                provider_refresh,
                ..state
            }
        }
        ChatAction::ProviderModelsRefreshed {
            provider_name,
            models,
        } => {
            let prev = state
                .provider_refresh
                .get(&provider_name)
                .cloned()
                .unwrap_or(ProviderRefresh {
                    state: ProviderRefreshState::Idle,
                    fetched_at: None,
                    models: Vec::new(),
                });
            let is_empty = models.is_empty();
            let next_state = if is_empty {
                if prev.state == ProviderRefreshState::Refreshing {
                    ProviderRefreshState::Failed
                } else {
                    prev.state
                }
            } else {
                ProviderRefreshState::Idle
            };
            let provider_known = state.providers.iter().any(|p| p.name == provider_name);
            let other_models: Vec<_> = state
                .models
                .into_iter()
                .filter(|m| m.provider != provider_name)
                .collect();
            let merged = if provider_known && !is_empty {
                let mut merged = other_models;
                merged.extend(models.clone());
                merged
            } else {
                other_models
            };
            let count = models.len() as u32;
            let providers: Vec<_> = state
                .providers
                .into_iter()
                .map(|mut p| {
                    if p.name == provider_name {
                        p.cached_model_count = count;
                    }
                    p
                })
                .collect();
            let mut provider_refresh = state.provider_refresh;
            provider_refresh.insert(
                provider_name,
                ProviderRefresh {
                    state: next_state,
                    fetched_at: prev.fetched_at,
                    models,
                },
            );
            AppState {
                providers,
                models: merged,
                provider_refresh,
                ..state
            }
        }
        _ => state,
    }
}

#[cfg(test)]
mod cage_settings_tests {
    use super::*;
    use ri_sdk::protocol::{CageFsRule, CagePolicySettings};

    fn settings() -> CagePolicySettings {
        CagePolicySettings {
            connect_loopback: false,
            net_posture: "allowlist".into(),
            net_allowlist: vec!["10.0.0.0/8".into()],
            net_dns: vec!["127.0.0.53".into()],
            exec_dirs: vec!["/usr".into()],
            protected_paths: vec!["/srv/secrets".into()],
            fs_rules: vec![CageFsRule::new("/srv/data", true, false, false)],
            pids_max: Some(128),
            timeout_secs: 60,
            allow_unrestricted_host: true,
            default_credential_guard: true,
            unrestricted_idle_timeout_mins: Some(30),
        }
    }

    #[test]
    fn loaded_settings_replace_every_editor_field() {
        let state = apply_catalog(
            AppState {
                cage_notice: Some("old error".into()),
                ..AppState::default()
            },
            ChatAction::CageSettingsLoaded {
                settings: settings(),
            },
        );
        assert_eq!(state.cage_policy, settings());
        assert_eq!(state.net_posture, NetPosture::Allowlist);
        assert!(!state.cage_connect_loopback);
        assert_eq!(state.cage_notice, None);
    }

    #[test]
    fn rule_edits_leave_the_rest_of_the_policy_alone() {
        let original = settings();
        let rules = vec![
            CageFsRule::new("/srv/one", true, true, false),
            CageFsRule::new("/srv/two", false, false, false),
        ];
        let state = apply_catalog(
            AppState {
                cage_policy: original.clone(),
                ..AppState::default()
            },
            ChatAction::SetCageRules {
                rules: rules.clone(),
            },
        );
        assert_eq!(state.cage_policy.fs_rules, rules);
        assert_eq!(state.cage_policy.net_allowlist, original.net_allowlist);
        assert_eq!(state.cage_policy.exec_dirs, original.exec_dirs);
        assert_eq!(state.cage_policy.pids_max, original.pids_max);
    }

    #[test]
    fn host_settings_draft_toggles_without_mutating_saved_policy() {
        let saved = settings();
        let state = apply_catalog(
            AppState {
                cage_policy: saved.clone(),
                cage_allow_unrestricted_host: true,
                cage_default_credential_guard: true,
                ..AppState::default()
            },
            ChatAction::SetCageHostSettings {
                allow_unrestricted_host: false,
                default_credential_guard: false,
            },
        );
        assert!(!state.cage_allow_unrestricted_host);
        assert!(!state.cage_default_credential_guard);
        assert!(state.cage_policy.allow_unrestricted_host);
        assert!(state.cage_policy.default_credential_guard);
    }

    #[test]
    fn session_access_updated_syncs_session_state_and_summary_mode() {
        use ri_sdk::protocol::{
            HostAccessScope, SessionAccessMode, SessionAccessPolicy, SessionSummaryData,
        };
        let mut state = AppState {
            active_session_id: Some("s1".into()),
            sessions: vec![SessionSummaryData {
                session_id: "s1".into(),
                name: "Test".into(),
                message_count: 1,
                created_at: String::new(),
                is_pinned: false,
                run_state: Default::default(),
                workspace_id: "general".into(),
                is_archived: false,
                parent_session_id: None,
                access_mode: SessionAccessMode::Workspace,
            }],
            ..AppState::default()
        };
        let policy = SessionAccessPolicy::full_host(HostAccessScope::SingleTurn, true);
        state = apply_catalog(
            state,
            ChatAction::SessionAccessUpdated {
                session_id: "s1".into(),
                policy: policy.clone(),
                effective_cwd: "/Users/user".into(),
            },
        );
        let live = state.session_states.get("s1").expect("session state");
        assert_eq!(live.access_policy, policy);
        assert_eq!(live.effective_cwd, "/Users/user");
        assert_eq!(state.sessions[0].access_mode, SessionAccessMode::FullHost);
        assert_eq!(state.access_draft, policy);
    }

    #[test]
    fn access_menu_toggle_and_open_with_mode_prepare_draft() {
        use crate::state::apply_action;
        use ri_sdk::protocol::{HostAccessScope, SessionAccessMode};
        let mut state = AppState {
            active_session_id: Some("s1".into()),
            cage_policy: settings(),
            ..AppState::default()
        };
        state = apply_action(state, ChatAction::ToggleAccessMenu);
        assert!(state.access_menu_open);
        assert_eq!(state.access_draft.mode, SessionAccessMode::Workspace);

        state = apply_action(state, ChatAction::ToggleAccessMenu);
        assert!(!state.access_menu_open);

        state = apply_action(
            state,
            ChatAction::OpenAccessMenuWithMode {
                mode: SessionAccessMode::FullHost,
            },
        );
        assert!(state.access_menu_open);
        assert_eq!(state.access_draft.mode, SessionAccessMode::FullHost);
        assert!(state.access_draft.credential_guard);
        assert_eq!(state.access_draft.scope, HostAccessScope::Session);
    }

    #[test]
    fn undo_conflict_and_result_state_transitions() {
        use crate::state::{
            StreamingAccumulators, ToastTone, UndoRetryTarget, apply_action, handle_server_message,
        };
        use ri_sdk::protocol::{
            ServerMessage, UndoActionResult, UndoChangeKind, UndoConflict, UndoFileChangeSummary,
            UndoStepSummary, UndoTurnSummary,
        };

        let sample_turn = |undone: bool| UndoTurnSummary {
            turn_id: "t1".into(),
            session_id: "s1".into(),
            workspace: "/tmp/ws".into(),
            label: "Fix parser".into(),
            created_at: "2026-11-27T01:00:00Z".into(),
            undone,
            file_count: 1,
            steps: vec![UndoStepSummary {
                step_id: 10,
                tool: "edit".into(),
                label: "edit src/lib.rs".into(),
                created_at: "2026-11-27T01:00:01Z".into(),
                undone,
                changes: vec![UndoFileChangeSummary {
                    id: 1,
                    rel_path: "src/lib.rs".into(),
                    kind: UndoChangeKind::Modified,
                    undone,
                    bytes_delta: 12,
                }],
            }],
        };

        let mut acc = StreamingAccumulators::default();
        let mut state = AppState {
            active_session_id: Some("s1".into()),
            ..AppState::default()
        };

        let actions = handle_server_message(
            &ServerMessage::UndoHistory {
                session_id: "s1".into(),
                turns: vec![sample_turn(false)],
            },
            &mut acc,
            &state,
        );
        for action in actions {
            state = apply_action(state, action);
        }
        assert_eq!(state.session_states["s1"].undo_turns.len(), 1);
        assert!(!state.session_states["s1"].undo_turns[0].undone);

        let target = UndoRetryTarget::Turn {
            turn_id: Some("t1".into()),
        };
        state = apply_action(
            state,
            ChatAction::SetUndoPending {
                target: Some(target.clone()),
            },
        );
        assert!(state.undo_pending);
        let actions = handle_server_message(
            &ServerMessage::UndoResult {
                result: UndoActionResult {
                    ok: false,
                    session_id: "s1".into(),
                    action: "undo_file".into(),
                    reverted_files: vec![],
                    conflicts: vec![UndoConflict {
                        rel_path: "src/lib.rs".into(),
                        reason: "modified externally".into(),
                    }],
                    message: "1 file diverged".into(),
                },
                turns: vec![sample_turn(false)],
            },
            &mut acc,
            &state,
        );
        for action in actions {
            state = apply_action(state, action);
        }
        assert!(!state.undo_pending);
        let conflict = state.undo_conflict.as_ref().expect("conflict prompt");
        assert_eq!(conflict.target, target);
        assert_eq!(conflict.conflicts.len(), 1);

        state = apply_action(
            state,
            ChatAction::SetUndoPending {
                target: Some(target),
            },
        );
        let actions = handle_server_message(
            &ServerMessage::UndoResult {
                result: UndoActionResult {
                    ok: true,
                    session_id: "s1".into(),
                    action: "undo_file".into(),
                    reverted_files: vec!["src/lib.rs".into()],
                    conflicts: vec![],
                    message: "Reverted 1 file".into(),
                },
                turns: vec![sample_turn(true)],
            },
            &mut acc,
            &state,
        );
        for action in actions {
            state = apply_action(state, action);
        }
        assert!(!state.undo_pending);
        assert!(state.undo_conflict.is_none());
        assert!(state.session_states["s1"].undo_turns[0].undone);
        assert!(
            state
                .toasts
                .iter()
                .any(|t| { t.tone == ToastTone::Success && t.message == "Reverted 1 file" })
        );
    }
}
