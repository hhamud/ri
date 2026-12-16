use super::*;

mod limits_tests;
mod settings_section_tests;
mod skill_palette_tests;
use ri_sdk::config::{ProviderCategory, ProviderCredentialKind, ProviderSummary};
use ri_sdk::protocol::ModelSummaryData;

use crate::state::ProviderTab;
use crate::state::model::ConnectionStatus;
use crate::state::model::{AppState, CompletionPing, SessionState};
use crate::state::model::{ProviderRefresh, ProviderRefreshState};
use crate::state::turn_wants_reader;
use crate::theme::Frost;
use crate::theme::ThemeId;

fn model(id: &str, provider: &str) -> ModelSummaryData {
    ModelSummaryData {
        id: id.into(),
        provider: provider.into(),
        owned_by: None,
        context_window: None,
        max_tokens: None,
        capabilities: None,
    }
}

fn provider(name: &str) -> ProviderSummary {
    ProviderSummary {
        name: name.into(),
        api_url: format!("https://{name}.example/v1"),
        category: ProviderCategory::Llm,
        config: None,
        credential_kind: ProviderCredentialKind::None,
        oauth_status: None,
        cached_model_count: 0,
    }
}

#[test]
fn provider_models_refreshed_fills_empty_picker() {
    let state = AppState {
        providers: vec![provider("acme")],
        ..AppState::default()
    };
    let next = apply_action(
        state,
        ChatAction::ProviderModelsRefreshed {
            provider_name: "acme".into(),
            models: vec![model("acme-mini", "acme"), model("acme-pro", "acme")],
        },
    );
    assert_eq!(next.models.len(), 2);
    assert_eq!(next.models[0].id, "acme-mini");
    assert_eq!(
        next.provider_refresh["acme"].state,
        ProviderRefreshState::Idle
    );
}

#[test]
fn provider_models_refreshed_keeps_other_providers() {
    let state = AppState {
        providers: vec![provider("acme"), provider("other")],
        models: vec![model("acme-old", "acme"), model("other-1", "other")],
        ..AppState::default()
    };
    let next = apply_action(
        state,
        ChatAction::ProviderModelsRefreshed {
            provider_name: "acme".into(),
            models: vec![model("acme-new", "acme")],
        },
    );
    let ids: Vec<_> = next.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["other-1", "acme-new"]);
}

#[test]
fn empty_refresh_marks_failed_and_drops_stale() {
    let mut state = AppState {
        providers: vec![provider("acme")],
        models: vec![model("acme-old", "acme")],
        ..AppState::default()
    };
    state.provider_refresh.insert(
        "acme".into(),
        ProviderRefresh {
            state: ProviderRefreshState::Refreshing,
            fetched_at: None,
            models: Vec::new(),
        },
    );
    let next = apply_action(
        state,
        ChatAction::ProviderModelsRefreshed {
            provider_name: "acme".into(),
            models: vec![],
        },
    );
    assert!(next.models.is_empty());
    assert_eq!(
        next.provider_refresh["acme"].state,
        ProviderRefreshState::Failed
    );
}

#[test]
fn frost_cycles_through_every_level_and_returns_to_off() {
    let mut state = AppState::default();
    assert_eq!(
        state.frost,
        Frost::Off,
        "a fresh state matches the opaque mock"
    );

    let mut seen = vec![state.frost];
    for _ in 0..4 {
        state = apply_action(state, ChatAction::CycleFrost);
        seen.push(state.frost);
    }

    assert_eq!(
        seen,
        vec![Frost::Off, Frost::Low, Frost::Med, Frost::High, Frost::Off,]
    );
    assert_eq!(
        seen.last(),
        seen.first(),
        "cycling must be a closed loop, or a level is unreachable"
    );
}

#[test]
fn completion_ping_defaults_on_and_switches_independently() {
    let state = AppState::default();
    assert_eq!(
        state.completion_ping,
        CompletionPing::On,
        "a fresh install should notify when a turn finishes"
    );

    let state = apply_action(
        state,
        ChatAction::SetCompletionPing {
            ping: CompletionPing::Off,
        },
    );
    assert_eq!(state.completion_ping, CompletionPing::Off);

    let state = apply_action(
        state,
        ChatAction::SetCompletionPing {
            ping: CompletionPing::On,
        },
    );
    assert_eq!(state.completion_ping, CompletionPing::On);
}

#[test]
fn only_a_finished_turn_wants_the_reader() {
    let busy = AppState {
        active_session_id: Some("s".into()),
        session_states: std::collections::HashMap::from([(
            "s".to_string(),
            SessionState {
                is_processing: true,
                ..Default::default()
            },
        )]),
        ..AppState::default()
    };
    let complete = ChatAction::InteractionComplete {
        session_id: "s".into(),
        usage: ri_sdk::protocol::TokenUsage {
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            cache_hit_tokens: 0,
            cache_miss_tokens: 0,
        },
        model: None,
    };
    let failed = ChatAction::Error {
        session_id: "s".into(),
        message: "provider unreachable".into(),
    };

    assert!(turn_wants_reader(&complete, &AppState::default()));
    assert!(
        turn_wants_reader(&failed, &busy),
        "a failure ends the turn the reader is waiting on"
    );

    let idle = AppState {
        session_states: std::collections::HashMap::from([(
            "s".to_string(),
            SessionState::default(),
        )]),
        ..busy.clone()
    };
    assert!(
        !turn_wants_reader(&failed, &idle),
        "a failure against an idle session is not a finished turn"
    );
    assert!(!turn_wants_reader(
        &ChatAction::Interrupted {
            session_id: "s".into()
        },
        &busy
    ));

    let quiet = AppState {
        completion_ping: CompletionPing::Off,
        ..busy
    };
    assert!(!turn_wants_reader(&complete, &quiet));
}

#[test]
fn toggle_theme_and_session_routing() {
    let state = apply_action(AppState::default(), ChatAction::ToggleTheme);
    assert_eq!(state.theme, ThemeId::Light);
    let state = apply_action(
        state,
        ChatAction::SetActiveSession {
            session_id: "s1".into(),
        },
    );
    assert_eq!(state.active_session_id.as_deref(), Some("s1"));
    assert!(state.session_states.contains_key("s1"));
    let state = apply_action(
        state,
        ChatAction::SetStatus {
            status: ConnectionStatus::Connected,
        },
    );
    assert_eq!(state.status, ConnectionStatus::Connected);
}

#[test]
fn file_delete_all_confirmation_opens_and_cancels() {
    let state = apply_action(
        AppState::default(),
        ChatAction::SetFileDeleteAllConfirm { confirm: true },
    );
    assert!(state.file_delete_all_confirm);

    let state = apply_action(
        state,
        ChatAction::SetFileDeleteAllConfirm { confirm: false },
    );
    assert!(!state.file_delete_all_confirm);
}

#[test]
fn files_uploading_clears_on_list() {
    let state = apply_action(
        AppState::default(),
        ChatAction::SetFilesUploading { uploading: true },
    );
    assert!(state.files_uploading);

    let state = apply_action(
        state,
        ChatAction::WorkspaceFilesLoaded { files: Vec::new() },
    );
    assert!(!state.files_uploading);
}

#[test]
fn provider_edit_delete_and_tab_flow() {
    let state = apply_action(
        AppState::default(),
        ChatAction::SetProviderTab {
            tab: ProviderTab::Misc,
        },
    );
    assert_eq!(state.provider_tab, ProviderTab::Misc);

    let state = apply_action(
        state,
        ChatAction::SetEditingProvider {
            name: Some("acme".into()),
        },
    );
    assert_eq!(state.editing_provider.as_deref(), Some("acme"));

    let state = apply_action(state, ChatAction::ToggleClearProviderCredential);
    assert!(state.clear_provider_credential);

    let state = apply_action(
        state,
        ChatAction::SetEditingProvider {
            name: Some("other".into()),
        },
    );
    assert!(!state.clear_provider_credential);

    let state = apply_action(
        state,
        ChatAction::SetDeletingProvider {
            name: Some("acme".into()),
        },
    );
    assert_eq!(state.deleting_provider.as_deref(), Some("acme"));
    let state = apply_action(state, ChatAction::SetDeletingProvider { name: None });
    assert!(state.deleting_provider.is_none());
}

#[test]
fn model_change_without_a_session_leaves_the_shell_empty() {
    let next = apply_action(
        AppState::default(),
        ChatAction::ModelChanged {
            model_id: "gpt".into(),
        },
    );
    assert!(next.active_session_id.is_none());
    assert!(next.session_states.is_empty());
}

#[test]
fn model_and_profile_changes_land_on_the_active_session() {
    let state = apply_action(
        AppState::default(),
        ChatAction::SetActiveSession {
            session_id: "s".into(),
        },
    );
    let state = apply_action(
        state,
        ChatAction::ModelChanged {
            model_id: "gpt".into(),
        },
    );
    assert_eq!(state.session_states["s"].active_model, "gpt");
}

#[test]
fn a_blank_provider_name_is_not_stored() {
    let next = apply_action(
        AppState::default(),
        ChatAction::ProviderAdded {
            provider: provider(""),
        },
    );
    assert!(next.providers.is_empty());
    assert!(next.provider_refresh.is_empty());
}

#[test]
fn workspace_upsert_replaces_the_same_id_and_selects_it() {
    use ri_sdk::protocol::WorkspaceSummary;

    let workspace = |id: &str, root: &str| WorkspaceSummary {
        id: id.into(),
        name: id.into(),
        description: String::new(),
        root_dir: root.into(),
        ssh_command: String::new(),
        session_count: 0,
        open_todo_count: 0,
        due_todo_count: 0,
        updated_at: String::new(),
    };
    let state = apply_action(
        AppState::default(),
        ChatAction::WorkspaceUpsert {
            workspace: workspace("proj", "/tmp/old"),
        },
    );
    let state = apply_action(
        state,
        ChatAction::WorkspaceUpsert {
            workspace: workspace("proj", "/tmp/new"),
        },
    );
    assert_eq!(state.workspaces.len(), 1);
    assert_eq!(state.workspaces[0].root_dir, "/tmp/new");
    assert_eq!(state.active_workspace_id.as_deref(), Some("proj"));
}

#[test]
fn the_rail_scopes_with_a_choice_and_clears_with_an_empty_scope() {
    let scoped = apply_action(
        AppState::default(),
        ChatAction::ChooseWorkspace {
            workspace_id: "proj".into(),
        },
    );
    assert_eq!(scoped.active_workspace_id.as_deref(), Some("proj"));
    let cleared = apply_action(
        AppState {
            active_session_id: Some("s-1".into()),
            ..scoped
        },
        ChatAction::SetActiveWorkspace { workspace_id: None },
    );
    assert_eq!(cleared.active_workspace_id, None);
    assert_eq!(cleared.active_session_id.as_deref(), Some("s-1"));
}

fn listed(id: &str, parent: Option<&str>, running: bool) -> ri_sdk::protocol::SessionSummaryData {
    listed_in_workspace(id, "general", parent, running)
}

fn listed_in(id: &str, workspace_id: &str, running: bool) -> ri_sdk::protocol::SessionSummaryData {
    listed_in_workspace(id, workspace_id, None, running)
}

fn listed_in_workspace(
    id: &str,
    workspace_id: &str,
    parent: Option<&str>,
    running: bool,
) -> ri_sdk::protocol::SessionSummaryData {
    ri_sdk::protocol::SessionSummaryData {
        session_id: id.into(),
        name: id.into(),
        message_count: 1,
        created_at: "2026-01-01T00:00:00Z".into(),
        is_pinned: false,
        run_state: if running {
            ri_sdk::message::RunState::Running
        } else {
            ri_sdk::message::RunState::Idle
        },
        workspace_id: workspace_id.into(),
        is_archived: false,
        parent_session_id: parent.map(str::to_string),
        access_mode: Default::default(),
    }
}

#[test]
fn a_list_that_says_a_child_is_idle_clears_its_running_row() {
    let state = AppState {
        sessions: vec![
            listed("main", None, false),
            listed("kid", Some("main"), true),
        ],
        ..AppState::default()
    };
    let next = apply_action(
        state,
        ChatAction::SessionsLoaded {
            sessions: vec![
                listed("main", None, false),
                listed("kid", Some("main"), false),
            ],
        },
    );
    let kid = next
        .sessions
        .iter()
        .find(|s| s.session_id == "kid")
        .expect("the child stays listed");
    assert_eq!(
        kid.run_state,
        ri_sdk::message::RunState::Idle,
        "the server's idle word must reach the delegated row"
    );
}

#[test]
fn a_turn_this_client_is_driving_survives_a_list_that_has_not_caught_up() {
    let live = SessionState {
        is_processing: true,
        run_state: ri_sdk::message::RunState::Running,
        ..SessionState::default()
    };
    let state = AppState {
        sessions: vec![listed("main", None, true)],
        session_states: std::collections::HashMap::from([("main".to_string(), live)]),
        ..AppState::default()
    };
    let next = apply_action(
        state,
        ChatAction::SessionsLoaded {
            sessions: vec![listed("main", None, false)],
        },
    );
    assert_eq!(
        next.sessions[0].run_state,
        ri_sdk::message::RunState::Running,
        "a live local turn must not be blanked by an early snapshot"
    );
}

#[test]
fn a_session_that_finished_while_you_were_elsewhere_goes_ready() {
    let state = AppState {
        sessions: vec![listed("main", None, false), listed("other", None, true)],
        active_session_id: Some("main".into()),
        ..AppState::default()
    };
    let next = apply_action(
        state,
        ChatAction::SessionsLoaded {
            sessions: vec![listed("main", None, false), listed("other", None, false)],
        },
    );
    assert_eq!(next.ready_sessions, vec!["other".to_string()]);

    let opened = apply_action(
        next,
        ChatAction::SetActiveSession {
            session_id: "other".into(),
        },
    );
    assert!(
        opened.ready_sessions.is_empty(),
        "opening the session is what clears the mark"
    );
}

#[test]
fn the_session_you_are_watching_the_whole_time_never_goes_ready() {
    let state = AppState {
        sessions: vec![listed("main", None, true)],
        active_session_id: Some("main".into()),
        ..AppState::default()
    };
    let next = apply_action(
        state,
        ChatAction::SessionsLoaded {
            sessions: vec![listed("main", None, false)],
        },
    );
    assert!(
        next.ready_sessions.is_empty(),
        "a session that finished on screen has nothing to announce"
    );
}

#[test]
fn a_cleared_scope_is_not_adopted_again_by_the_next_list() {
    let state = AppState {
        sessions: vec![listed("main", None, true)],
        active_session_id: Some("main".into()),
        active_workspace_id: Some("general".into()),
        ..AppState::default()
    };
    let cleared = apply_action(state, ChatAction::SetActiveWorkspace { workspace_id: None });
    assert_eq!(cleared.active_workspace_id, None);
    let refreshed = apply_action(
        cleared,
        ChatAction::SessionsLoaded {
            sessions: vec![listed("main", None, true)],
        },
    );
    assert_eq!(
        refreshed.active_workspace_id, None,
        "the summaries must not drag the scope back to the open session's workspace"
    );
}

#[test]
fn opening_a_session_in_another_workspace_scopes_the_column_to_it() {
    let state = AppState {
        sessions: vec![
            listed_in("main", "proj-a", false),
            listed_in("other", "proj-b", true),
        ],
        active_session_id: Some("main".into()),
        active_workspace_id: Some("proj-a".into()),
        rail_scope_followed: Some("main".into()),
        ..AppState::default()
    };
    let next = apply_action(
        state,
        ChatAction::SessionsLoaded {
            sessions: vec![
                listed_in("main", "proj-a", false),
                listed_in("other", "proj-b", true),
            ],
        },
    );
    assert_eq!(
        next.active_workspace_id,
        Some("proj-a".into()),
        "a refresh of the same session leaves the scope alone"
    );
}

#[test]
fn todo_actions_replace_list_merge_updates_and_drop_deletes() {
    use ri_sdk::protocol::workspace::TodoData;

    let todo = |id: &str, title: &str| TodoData {
        id: id.into(),
        workspace_id: "proj".into(),
        parent_todo_id: None,
        title: title.into(),
        notes: None,
        column: "backlog".into(),
        priority: 0,
        sort_order: 0.0,
        due_date: None,
        session_id: None,
        source_email_id: None,
        links: None,
        sub_todos: None,
        completed_at: None,
        archived_at: None,
        created_at: String::new(),
        updated_at: String::new(),
    };
    let state = apply_action(
        AppState::default(),
        ChatAction::TodosListed {
            workspace_id: "proj".into(),
            todos: vec![todo("a", "first"), todo("b", "second")],
        },
    );
    assert_eq!(state.todos.len(), 2);
    assert_eq!(state.todos_workspace.as_deref(), Some("proj"));

    let updated = apply_action(
        state,
        ChatAction::TodoUpserted {
            todo: todo("a", "renamed"),
        },
    );
    assert_eq!(updated.todos.len(), 2);
    assert_eq!(updated.todos[0].title, "renamed");

    let removed = apply_action(
        updated,
        ChatAction::TodoRemoved {
            todo_id: "b".into(),
        },
    );
    assert_eq!(removed.todos.len(), 1);
    assert_eq!(removed.todos[0].id, "a");
}

#[test]
fn workspace_upsert_keeps_todo_counts_it_already_had() {
    use ri_sdk::protocol::WorkspaceSummary;

    let workspace = |open: u64, due: u64| WorkspaceSummary {
        id: "proj".into(),
        name: "proj".into(),
        description: String::new(),
        root_dir: String::new(),
        ssh_command: String::new(),
        session_count: 0,
        open_todo_count: open,
        due_todo_count: due,
        updated_at: String::new(),
    };
    let state = apply_action(
        AppState::default(),
        ChatAction::WorkspacesLoaded {
            workspaces: vec![workspace(3, 1)],
        },
    );
    let next = apply_action(
        state,
        ChatAction::WorkspaceUpsert {
            workspace: workspace(0, 0),
        },
    );
    assert_eq!(next.workspaces[0].open_todo_count, 3);
    assert_eq!(next.workspaces[0].due_todo_count, 1);
}
