use super::*;

mod limits_tests;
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

/// Frost must cycle through all four levels and return to Off. A fresh
/// state starts at Off, which is the opaque proposal.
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

/// The finished-turn ping is on unless turned off, and the toggle is a plain
/// shell-level flag: no session is involved.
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

/// Which actions make the desktop ping: a finished turn always, a failure only
/// when it ends a running turn, and nothing while the preference is off.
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

    // Opening another edit resets the clear toggle.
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

/// A listed session, as the server's snapshot describes it.
fn listed(id: &str, parent: Option<&str>, running: bool) -> ri_sdk::protocol::SessionSummaryData {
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
        workspace_id: "general".into(),
        is_archived: false,
        parent_session_id: parent.map(str::to_string),
        access_mode: Default::default(),
    }
}

/// A delegated child finishing is announced only by the sessions list. Holding
/// on to the old local state left the drawer (row dot, "Running" meta, and the
/// collapsed "1 running" summary) describing a session whose transcript was
/// already complete.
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

/// The turn this client is driving stays lit. Its list can be built a moment
/// before the engine picks the prompt up, and blanking the indicator then
/// would read as a finished turn.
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
