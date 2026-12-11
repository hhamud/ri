use super::super::actions::ChatAction;
use super::super::model::{
    AgentsMd, AppPage, AppState, FileDeleteRequest, ProviderRefresh, ProviderRefreshState,
    ServerDirectories, SessionDeleteRequest, SkillPalette, SshPicker, Toast, ToastTone,
    UsageSnapshot, WorkspaceDiffState,
};
use super::{reduce_session_action, update_session};
use crate::theme::Frost;
use std::collections::HashSet;

fn pick(picker: Option<SshPicker>) -> SshPicker {
    picker.unwrap_or_default()
}

pub(super) fn apply_shell(state: AppState, action: ChatAction) -> AppState {
    if matches!(
        action,
        ChatAction::SetStatus { .. }
            | ChatAction::AuditEvent { .. }
            | ChatAction::SetNetPosture { .. }
            | ChatAction::SetCageSettings { .. }
            | ChatAction::SetCageHostSettings { .. }
            | ChatAction::CageSettingsLoaded { .. }
            | ChatAction::SetCageRules { .. }
            | ChatAction::SetCageNotice { .. }
            | ChatAction::SessionAccessUpdated { .. }
            | ChatAction::UndoHistoryLoaded { .. }
            | ChatAction::UndoResultReceived { .. }
            | ChatAction::ModelsLoaded { .. }
            | ChatAction::ModelChanged { .. }
            | ChatAction::WorkspacesLoaded { .. }
            | ChatAction::WorkspaceUpsert { .. }
            | ChatAction::ServerDirectoriesLoaded { .. }
            | ChatAction::SetActiveWorkspace { .. }
            | ChatAction::AgentsMdLoaded { .. }
            | ChatAction::ServerConfigLoaded { .. }
            | ChatAction::SessionsLoaded { .. }
            | ChatAction::RemoveSession { .. }
            | ChatAction::ClearSessions
            | ChatAction::ProvidersLoaded { .. }
            | ChatAction::ProviderAdded { .. }
            | ChatAction::ProviderRemoved { .. }
            | ChatAction::ProviderError { .. }
            | ChatAction::SetProviderTab { .. }
            | ChatAction::SetEditingProvider { .. }
            | ChatAction::SetDeletingProvider { .. }
            | ChatAction::ToggleClearProviderCredential
            | ChatAction::ProviderRefreshState { .. }
            | ChatAction::ProviderModelsRefreshed { .. }
    ) {
        return apply_catalog(state, action);
    }
    match action {
        ChatAction::ToggleTheme => AppState {
            theme: state.theme.toggle(),
            ..state
        },
        ChatAction::SetCompletionPing { ping } => AppState {
            completion_ping: ping,
            ..state
        },
        ChatAction::CycleFrost => {
            let next = match state.frost {
                Frost::Off => Frost::Low,
                Frost::Low => Frost::Med,
                Frost::Med => Frost::High,
                Frost::High => Frost::Off,
            };
            AppState {
                frost: next,
                ..state
            }
        }
        ChatAction::SetActiveSession { session_id } => {
            let mut session_states = state.session_states;
            session_states.entry(session_id.clone()).or_default();
            let matched = state.sessions.iter().find(|s| s.session_id == session_id);
            let active_workspace_id = matched
                .map(|s| {
                    if s.workspace_id.is_empty() {
                        None
                    } else {
                        Some(s.workspace_id.clone())
                    }
                })
                .unwrap_or(state.active_workspace_id);
            let undo_conflict = state.undo_conflict.filter(|c| c.session_id == session_id);
            let mut ready_sessions = state.ready_sessions;
            ready_sessions.retain(|id| id != &session_id);
            AppState {
                session_states,
                active_session_id: Some(session_id.clone()),
                rail_scope_followed: Some(session_id),
                active_workspace_id,
                access_menu_open: false,
                undo_pending: false,
                undo_conflict,
                ready_sessions,
                ..state
            }
        }
        ChatAction::SetPendingThinkingLevel { level } => AppState {
            pending_thinking_level: level,
            ..state
        },
        ChatAction::SetPage { page } => AppState {
            page,
            model_menu_open: false,
            thinking_menu_open: false,
            header_menu_open: false,
            access_menu_open: false,
            ceiling_target: if page == AppPage::Limits {
                state.ceiling_target
            } else {
                None
            },
            limits_error: if page == AppPage::Limits {
                state.limits_error
            } else {
                None
            },
            ..state
        },
        ChatAction::ToggleDrawer => AppState {
            drawer_open: !state.drawer_open,
            rail_preview: if state.drawer_open {
                None
            } else {
                state.rail_preview
            },
            ..state
        },
        ChatAction::SetDrawer { open } => AppState {
            drawer_open: open,
            rail_preview: if open { state.rail_preview } else { None },
            ..state
        },
        ChatAction::ToggleArchived => AppState {
            archived_open: !state.archived_open,
            ..state
        },
        ChatAction::ToggleExecutionChecklist => {
            let mut state = state;
            if let Some(id) = state.active_session_id.clone()
                && let Some(session) = state.session_states.get_mut(&id)
            {
                session.execution_checklist_collapsed = !session.execution_checklist_collapsed;
            }
            state
        }
        ChatAction::SelectEvidence { id } => AppState {
            selected_evidence_id: id,
            ..state
        },
        ChatAction::SetZedNotice { notice } => match notice {
            Some(message) => {
                let mut state = state;
                state.toasts.push(Toast {
                    id: format!("toast-{}", state.toast_seq),
                    tone: ToastTone::Info,
                    message,
                });
                state.toast_seq += 1;
                state
            }
            None => state,
        },
        ChatAction::PushToast { tone, message } => {
            let mut state = state;
            state.toasts.push(Toast {
                id: format!("toast-{}", state.toast_seq),
                tone,
                message,
            });
            state.toast_seq += 1;
            state
        }
        ChatAction::DismissToast { id } => AppState {
            toasts: state
                .toasts
                .into_iter()
                .filter(|toast| toast.id != id)
                .collect(),
            ..state
        },
        ChatAction::SetCopiedCode { id } => AppState {
            copied_flash: id,
            ..state
        },
        ChatAction::SetCanOpenZed { available } => AppState {
            can_open_zed: available,
            ..state
        },
        ChatAction::SetDeleteAllConfirm { confirm } => AppState {
            delete_all_confirm: confirm,
            ..state
        },
        ChatAction::SetFileDeleteAllConfirm { confirm } => AppState {
            file_delete_all_confirm: confirm,
            ..state
        },
        ChatAction::SetSessionMenu { session_id } => AppState {
            session_menu: session_id,
            ..state
        },
        ChatAction::AskDeleteSession { session_id, name } => AppState {
            session_delete: Some(SessionDeleteRequest { session_id, name }),
            ..state
        },
        ChatAction::DismissDeleteSession => AppState {
            session_delete: None,
            ..state
        },
        ChatAction::SetFileMenu { path } => AppState {
            file_menu: path,
            ..state
        },
        ChatAction::AskDeleteFile { path, name } => AppState {
            file_delete: Some(FileDeleteRequest { path, name }),
            ..state
        },
        ChatAction::DismissDeleteFile => AppState {
            file_delete: None,
            ..state
        },
        ChatAction::SetFileSort { sort } => AppState {
            file_sort: sort,
            file_sort_menu_open: false,
            ..state
        },
        ChatAction::SetFileSortMenu { open } => AppState {
            file_sort_menu_open: open,
            ..state
        },
        ChatAction::SetSessionQuery { query } => AppState {
            session_query: query,
            search_highlight: 0,
            ..state
        },
        ChatAction::SetFileQuery { query } => AppState {
            file_query: query,
            ..state
        },
        ChatAction::SetProviderQuery { query } => AppState {
            provider_query: query,
            ..state
        },
        ChatAction::SetModelQuery { query } => AppState {
            model_query: query,
            model_highlight: 0,
            ..state
        },
        ChatAction::ToggleModelMenu => AppState {
            model_menu_open: !state.model_menu_open,
            model_query: String::new(),
            model_highlight: 0,
            thinking_menu_open: false,
            header_menu_open: false,
            access_menu_open: false,
            ..state
        },
        ChatAction::ToggleThinkingMenu => AppState {
            thinking_menu_open: !state.thinking_menu_open,
            model_menu_open: false,
            header_menu_open: false,
            access_menu_open: false,
            ..state
        },
        ChatAction::ToggleHeaderMenu => AppState {
            header_menu_open: !state.header_menu_open,
            model_menu_open: false,
            thinking_menu_open: false,
            access_menu_open: false,
            ..state
        },
        ChatAction::ToggleAccessMenu => {
            let opening = !state.access_menu_open;
            let access_draft = if opening {
                state
                    .current_session()
                    .map(|s| s.access_policy.clone())
                    .unwrap_or_default()
            } else {
                state.access_draft
            };
            AppState {
                access_menu_open: opening,
                access_draft,
                model_menu_open: false,
                thinking_menu_open: false,
                header_menu_open: false,
                ..state
            }
        }
        ChatAction::OpenAccessMenuWithMode { mode } => {
            let mut draft = state
                .current_session()
                .map(|s| s.access_policy.clone())
                .unwrap_or_default();
            if mode == ri_sdk::protocol::SessionAccessMode::FullHost
                && draft.mode != ri_sdk::protocol::SessionAccessMode::FullHost
            {
                draft.credential_guard = state.cage_policy.default_credential_guard;
                draft.scope = ri_sdk::protocol::HostAccessScope::Session;
            }
            draft.mode = mode;
            AppState {
                access_menu_open: true,
                access_draft: draft,
                model_menu_open: false,
                thinking_menu_open: false,
                header_menu_open: false,
                ..state
            }
        }
        ChatAction::SetAccessDraft { policy } => AppState {
            access_draft: policy,
            ..state
        },
        ChatAction::CloseMenus => AppState {
            model_menu_open: false,
            model_query: String::new(),
            model_highlight: 0,
            thinking_menu_open: false,
            header_menu_open: false,
            new_menu_open: false,
            access_menu_open: false,
            file_sort_menu_open: false,
            file_menu: None,
            session_menu: None,
            ..state
        },
        ChatAction::ToggleNewMenu => AppState {
            new_menu_open: !state.new_menu_open,
            ..state
        },
        ChatAction::SetDrawerQuery { query } => AppState {
            drawer_query: query,
            ..state
        },
        ChatAction::SetRailPreview { workspace_id } => AppState {
            rail_preview: workspace_id,
            ..state
        },
        ChatAction::MoveRailSlot { from, to } => AppState {
            rail_order: state.rail_move(from, to),
            ..state
        },
        ChatAction::ToggleWorkspaceManager => AppState {
            workspace_manager_open: !state.workspace_manager_open,
            new_menu_open: false,
            ..state
        },
        ChatAction::SetDrawerWidth { width } => AppState {
            drawer_width: crate::state::DrawerWidth::new(width),
            ..state
        },
        ChatAction::ToggleSubagentsCollapsed { parent_id } => {
            let mut collapsed_subagents = state.collapsed_subagents;
            if !collapsed_subagents.remove(&parent_id) {
                collapsed_subagents.insert(parent_id);
            }
            AppState {
                collapsed_subagents,
                ..state
            }
        }
        ChatAction::ToggleWrapDiffs => AppState {
            wrap_diffs: !state.wrap_diffs,
            ..state
        },
        ChatAction::ToggleDiffWhitespace => AppState {
            diff_whitespace: !state.diff_whitespace,
            ..state
        },
        ChatAction::ToggleDiffHunk { path, hunk } => {
            let mut collapsed = state.collapsed_hunks;
            if !collapsed.remove(&(path.clone(), hunk)) {
                collapsed.insert((path, hunk));
            }
            AppState {
                collapsed_hunks: collapsed,
                ..state
            }
        }
        ChatAction::WorkspaceFilesLoaded { files } => AppState {
            workspace_files: files,
            files_uploading: false,
            ..state
        },
        ChatAction::SetDiffOrigin { origin } => AppState {
            diff_origin: origin,
            // Each origin has its own file list, so reset the selection rather
            // than letting the index from one patch point into the other.
            diff_file_index: 0,
            collapsed_hunks: Default::default(),
            ..state
        },
        ChatAction::WorkspaceDiffRequested { workspace_id } => AppState {
            workspace_diff: Some(WorkspaceDiffState {
                workspace_id,
                pending: true,
                ..state.workspace_diff.clone().unwrap_or_default()
            }),
            ..state
        },
        ChatAction::WorkspaceDiffLoaded { diff } => AppState {
            workspace_diff: Some(WorkspaceDiffState::from_wire(diff)),
            ..state
        },
        ChatAction::WorkspaceDiffFailed { message } => AppState {
            workspace_diff: Some(WorkspaceDiffState {
                error: Some(message),
                pending: false,
                ..state.workspace_diff.clone().unwrap_or_default()
            }),
            ..state
        },
        ChatAction::SetFilePreview { preview } => AppState {
            file_preview: preview,
            ..state
        },
        ChatAction::SetFilesUploading { uploading } => AppState {
            files_uploading: uploading,
            ..state
        },
        ChatAction::SetAgentsMdOpen { open } => AppState {
            agents_md_open: open,
            ..state
        },
        ChatAction::SetDirPickerOpen { open } => AppState {
            dir_picker_open: open,
            ..state
        },
        ChatAction::SetGithubCloneOpen { open } => AppState {
            github_clone_open: open,
            ..state
        },
        ChatAction::SetSshPickerOpen { open } => AppState {
            ssh_picker: open.then(SshPicker::default),
            ..state
        },
        ChatAction::SshPickerCommand { command } => AppState {
            ssh_picker: Some(SshPicker {
                command,
                pending: true,
                error: None,
                ..pick(state.ssh_picker)
            }),
            ..state
        },
        ChatAction::SshPickerConnected {
            command,
            home,
            path,
            parent,
            entries,
        } => AppState {
            ssh_picker: Some(SshPicker {
                command,
                home: Some(home),
                path,
                parent,
                entries,
                error: None,
                pending: false,
            }),
            ..state
        },
        ChatAction::SshPickerListed {
            path,
            parent,
            entries,
        } => AppState {
            ssh_picker: Some(SshPicker {
                path,
                parent,
                entries,
                error: None,
                pending: false,
                ..pick(state.ssh_picker)
            }),
            ..state
        },
        ChatAction::SshPickerBack => AppState {
            ssh_picker: Some(SshPicker {
                command: pick(state.ssh_picker).command,
                ..SshPicker::default()
            }),
            ..state
        },
        ChatAction::SshPickerPending => AppState {
            ssh_picker: Some(SshPicker {
                pending: true,
                error: None,
                ..pick(state.ssh_picker)
            }),
            ..state
        },
        ChatAction::SshPickerFailed { message } => AppState {
            ssh_picker: Some(SshPicker {
                pending: false,
                error: Some(message),
                ..pick(state.ssh_picker)
            }),
            ..state
        },
        ChatAction::SetGithubLogin { login } => AppState {
            github_login: login,
            ..state
        },
        ChatAction::SetGithubDeviceCode { code } => AppState {
            github_device_code: code,
            ..state
        },
        ChatAction::SetGithubRepos { repos } => AppState {
            github_repos: repos,
            ..state
        },
        ChatAction::ChooseWorkspace { workspace_id } => adopt_workspace(state, workspace_id),
        ChatAction::SetSettingsSection { section } => AppState {
            settings_section: section,
            settings_save_attempted: false,
            settings_saved: false,
            ..state
        },
        ChatAction::SettingsSaved => AppState {
            settings_saved: true,
            settings_save_attempted: false,
            ..state
        },
        ChatAction::ClearSettingsSaved => AppState {
            settings_saved: false,
            ..state
        },
        ChatAction::SettingsSaveBlocked => AppState {
            settings_saved: false,
            settings_save_attempted: true,
            ..state
        },
        ChatAction::DiscardSettings => AppState {
            settings_saved: false,
            settings_save_attempted: false,
            ..state
        },
        ChatAction::AddAttachment { name, path } => {
            let mut pending_attachments = state.pending_attachments;
            pending_attachments.push((name, path));
            AppState {
                pending_attachments,
                ..state
            }
        }
        ChatAction::RemoveAttachment { name } => {
            let pending_attachments = state
                .pending_attachments
                .into_iter()
                .filter(|(n, _)| n != &name)
                .collect();
            AppState {
                pending_attachments,
                ..state
            }
        }
        ChatAction::ClearAttachments => AppState {
            pending_attachments: Vec::new(),
            ..state
        },
        ChatAction::SetDiffOpen { open } => AppState {
            diff_open: open,
            diff_file_index: if open { state.diff_file_index } else { 0 },
            collapsed_hunks: if open {
                state.collapsed_hunks
            } else {
                HashSet::new()
            },
            ..state
        },
        ChatAction::SetDiffFileIndex { index } => AppState {
            diff_file_index: index,
            ..state
        },
        ChatAction::SetUndoPending { target } => AppState {
            undo_pending: target.is_some(),
            undo_last_request: target,
            undo_conflict: None,
            ..state
        },
        ChatAction::DismissUndoConflict => AppState {
            undo_conflict: None,
            ..state
        },
        ChatAction::ToggleUndoHistory => AppState {
            undo_history_open: !state.undo_history_open,
            ..state
        },
        ChatAction::ToggleUndoTurnExpanded { turn_id } => {
            let mut expanded = state.expanded_undo_turns;
            if !expanded.remove(&turn_id) {
                expanded.insert(turn_id);
            }
            AppState {
                expanded_undo_turns: expanded,
                ..state
            }
        }
        ChatAction::SetUsageTab { tab } => AppState {
            usage_tab: tab,
            ..state
        },
        ChatAction::SetSuperGrokNotice { notice } => AppState {
            super_grok_notice: notice,
            ..state
        },
        ChatAction::SetAttachError { message } => AppState {
            attach_error: message,
            ..state
        },
        ChatAction::SkillsLoaded { roots, skills } => AppState {
            skill_roots: roots,
            skills,
            ..state
        },
        ChatAction::OpenSkillPalette { draft } => AppState {
            skill_palette: SkillPalette::Open { draft, index: 0 },
            skill_notice: None,
            ..state
        },
        ChatAction::MoveSkillPalette { index } => {
            let SkillPalette::Open { draft, .. } = &state.skill_palette else {
                return state;
            };
            AppState {
                skill_palette: SkillPalette::Open {
                    draft: draft.clone(),
                    index,
                },
                ..state
            }
        }
        ChatAction::DismissSkillPalette { draft } => AppState {
            skill_palette: SkillPalette::Dismissed { draft },
            ..state
        },
        ChatAction::CloseSkillPalette => AppState {
            skill_palette: SkillPalette::Closed,
            skill_notice: None,
            ..state
        },
        ChatAction::SelectSkill { skill } => AppState {
            selected_skill: Some(skill),
            skill_palette: SkillPalette::Closed,
            skill_notice: None,
            ..state
        },
        ChatAction::ClearSkill => AppState {
            selected_skill: None,
            ..state
        },
        ChatAction::SetSkillNotice { notice } => AppState {
            skill_notice: notice,
            ..state
        },
        ChatAction::UsageLoaded {
            total_prompt_tokens,
            total_completion_tokens,
            cache_hit_tokens,
            cache_miss_tokens,
            request_count,
            model_costs,
            daily,
            recent,
        } => AppState {
            usage: Some(UsageSnapshot {
                total_prompt_tokens,
                total_completion_tokens,
                cache_hit_tokens,
                cache_miss_tokens,
                request_count,
                model_costs,
                daily,
                recent,
                balances: state.usage.clone().map(|u| u.balances).unwrap_or_default(),
            }),
            ..state
        },
        ChatAction::LimitsLoaded {
            plans,
            generated_at,
        } => AppState {
            limits: Some(crate::state::LimitsSnapshot {
                plans,
                generated_at,
                received_at: now_secs(),
            }),
            limits_error: None,
            ..state
        },
        ChatAction::SetCeilingTarget { target } => AppState {
            ceiling_target: target,
            limits_error: None,
            ..state
        },
        ChatAction::SetLimitsError { message } => AppState {
            limits_error: message,
            ..state
        },
        ChatAction::BalanceLoaded { balances } => {
            let mut usage = state.usage.unwrap_or_default();
            usage.balances = balances;
            AppState {
                usage: Some(usage),
                ..state
            }
        }
        other => reduce_session_action(state, other),
    }
}

pub(super) fn adopt_workspace(mut state: AppState, workspace_id: String) -> AppState {
    let keep = state
        .active_session_id
        .as_ref()
        .and_then(|id| {
            state
                .sessions
                .iter()
                .find(|session| &session.session_id == id)
        })
        .is_some_and(|session| {
            crate::state::session_in_workspace(&session.workspace_id, &workspace_id)
        });
    if !keep {
        state.active_session_id = None;
    }
    state.active_workspace_id = Some(workspace_id);
    // An explicit choice is not re-derived from the session on the next load.
    state.rail_scope_followed = state.active_session_id.clone();
    state
}

/// The sessions that finished while a different session was on screen.
///
/// A session joins the list when a load shows it no longer running and it is not
/// the active one, and leaves it when a later load shows it running again, when
/// it is archived, or when the load stops carrying it. Opening the session
/// clears it, in `SetActiveSession`.
pub(super) fn ready_after(
    previous: &AppState,
    next: &[ri_sdk::protocol::SessionSummaryData],
) -> Vec<String> {
    let mut ready = previous.ready_sessions.clone();
    for session in next {
        let Some(before) = previous
            .sessions
            .iter()
            .find(|candidate| candidate.session_id == session.session_id)
        else {
            continue;
        };
        let finished_now = before.run_state.is_running() && !session.run_state.is_running();
        let watched = previous.active_session_id.as_deref() == Some(session.session_id.as_str());
        if finished_now && !watched && !session.is_archived && !ready.contains(&session.session_id)
        {
            ready.push(session.session_id.clone());
        }
        let settled = session.run_state.is_running() || session.is_archived;
        if settled {
            ready.retain(|id| id != &session.session_id);
        }
    }
    ready.retain(|id| next.iter().any(|session| &session.session_id == id));
    ready
}

mod catalog;
use catalog::apply_catalog;

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
