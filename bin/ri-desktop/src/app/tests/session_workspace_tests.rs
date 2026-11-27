use gpui::{AppContext, Entity, Focusable, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{
    ClientMessage, ErrorCode, PromptMode, ServerMessage, SessionSummaryData, WorkspaceSummary,
};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{AppPage, ChatAction, ConnectionStatus, MessageRole};
use crate::transport::{TransportEvent, TransportHandle};

fn workspace(id: &str, name: &str) -> WorkspaceSummary {
    WorkspaceSummary {
        id: id.into(),
        name: name.into(),
        description: String::new(),
        root_dir: String::new(),
        ssh_command: String::new(),
        session_count: 0,
        open_todo_count: 0,
        due_todo_count: 0,
        updated_at: "2026-01-01T00:00:00Z".into(),
    }
}

fn session(id: &str, workspace_id: &str) -> SessionSummaryData {
    SessionSummaryData {
        session_id: id.into(),
        name: "Old".into(),
        message_count: 1,
        created_at: "2026-01-01T00:00:00Z".into(),
        is_pinned: false,
        run_state: ri_sdk::message::RunState::Idle,
        workspace_id: workspace_id.into(),
        is_archived: false,
        parent_session_id: None,
        access_mode: Default::default(),
    }
}

struct Desktop {
    app: Entity<RiApp>,
    transport: TransportHandle,
    inject: async_channel::Sender<TransportEvent>,
}

fn boot<'a>(cx: &'a mut TestAppContext) -> (Desktop, &'a mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, inject) = TransportHandle::scripted();
    let transport_for_app = transport.clone();
    let (app, cx) = cx.add_window_view(|_, cx| {
        RiApp::new_offline(cx, transport_for_app, BootstrapConfig::default())
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    (
        Desktop {
            app,
            transport,
            inject,
        },
        cx,
    )
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing rendered control {id}"));
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

fn dispatch(app: &Entity<RiApp>, cx: &mut VisualTestContext, action: ChatAction) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.dispatch(action, cx));
    });
    cx.run_until_parked();
}

fn message(code: ErrorCode, text: &str) -> TransportEvent {
    TransportEvent::message(ServerMessage::error(code, text))
}

fn refusal(code: ErrorCode, text: &str) -> TransportEvent {
    TransportEvent::message(ServerMessage::SessionInWorkspaceCreationFailed {
        code,
        message: text.to_string(),
    })
}

fn authenticated(session_id: &str) -> TransportEvent {
    TransportEvent::message(ServerMessage::authenticated_with_thinking(
        session_id,
        "fixture-model",
        "high",
        Some("general".into()),
        true,
    ))
}

fn push(desktop: &Desktop, cx: &mut VisualTestContext, event: TransportEvent) {
    desktop.inject.try_send(event).unwrap();
    cx.run_until_parked();
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CreateTarget {
    General,
    Workspace(String),
}

/// Independent of `start_new_session_in`: missing and `general` are plain
/// `NewSession`; every other id is that workspace.
fn expected_create(active: Option<&str>) -> CreateTarget {
    match active {
        Some(id) if id != "general" => CreateTarget::Workspace(id.to_string()),
        _ => CreateTarget::General,
    }
}

fn recorded_creates(transport: &TransportHandle) -> Vec<CreateTarget> {
    transport
        .take_recorded()
        .into_iter()
        .filter_map(|message| match message {
            ClientMessage::WorkspaceAction { .. } => {
                panic!("new session must not create a workspace")
            }
            ClientMessage::NewSession => Some(CreateTarget::General),
            ClientMessage::NewSessionInWorkspace { workspace_id } => {
                Some(CreateTarget::Workspace(workspace_id))
            }
            _ => None,
        })
        .collect()
}

fn prompts(transport: &TransportHandle) -> Vec<(String, PromptMode)> {
    transport
        .take_recorded()
        .into_iter()
        .filter_map(|message| match message {
            ClientMessage::Prompt { content, mode, .. } => Some((content, mode)),
            ClientMessage::GetNetPosture
            | ClientMessage::GetCageSettings
            | ClientMessage::NewSession
            | ClientMessage::NewSessionInWorkspace { .. } => None,
            other => panic!("unexpected command after adoption: {other:?}"),
        })
        .collect()
}

fn transcript(
    app: &Entity<RiApp>,
    cx: &mut VisualTestContext,
    session_id: &str,
) -> Vec<(MessageRole, String)> {
    cx.read_entity(app, |app, _| {
        app.state
            .session_states
            .get(session_id)
            .map(|session| {
                session
                    .messages
                    .iter()
                    .map(|message| (message.role, message.content.clone()))
                    .collect()
            })
            .unwrap_or_default()
    })
}

#[gpui::test]
fn p1_header_new_session_follows_the_active_workspace(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    let cases = [
        None,
        Some(""),
        Some("general"),
        Some("General"),
        Some("proj-a"),
        Some("proj-b"),
    ];
    let mut saw_plain = false;
    let mut saw_named = false;
    for active in cases {
        dispatch(
            &desktop.app,
            cx,
            ChatAction::SetPage {
                page: AppPage::Settings,
            },
        );
        dispatch(
            &desktop.app,
            cx,
            ChatAction::SetActiveWorkspace {
                workspace_id: active.map(str::to_string),
            },
        );
        desktop.transport.take_recorded();
        click(cx, "new-session");
        let creates = recorded_creates(&desktop.transport);
        assert_eq!(creates, vec![expected_create(active)]);
        let page = cx.read_entity(&desktop.app, |app, _| app.state.page);
        assert_eq!(page, AppPage::Chat);
        match &creates[0] {
            CreateTarget::General => saw_plain = true,
            CreateTarget::Workspace(_) => saw_named = true,
        }
    }
    assert_eq!(cases.len(), 6);
    assert!(saw_plain && saw_named);
}

#[gpui::test]
fn p2_project_row_targets_that_workspace(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    dispatch(
        &desktop.app,
        cx,
        ChatAction::WorkspacesLoaded {
            workspaces: vec![workspace("proj-a", "Alpha"), workspace("proj-b", "Beta")],
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SessionsLoaded { sessions: vec![] },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveWorkspace {
            workspace_id: Some("proj-a".into()),
        },
    );
    click(cx, "all-projects");
    desktop.transport.take_recorded();
    let row = cx
        .debug_bounds("toggle-proj-b")
        .expect("project row proj-b");
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    cx.run_until_parked();
    click(cx, "new-in-proj-b");
    assert_eq!(
        recorded_creates(&desktop.transport),
        vec![CreateTarget::Workspace("proj-b".into())]
    );
    let page = cx.read_entity(&desktop.app, |app, _| app.state.page);
    assert_eq!(page, AppPage::Chat);
}

#[gpui::test]
fn p3_reply_adopts_the_session_and_sends_one_draft(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetStatus {
            status: ConnectionStatus::Connected,
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveWorkspace {
            workspace_id: Some("proj-a".into()),
        },
    );
    let composer = cx.read_entity(&desktop.app, |app, _| app.composer.clone());
    cx.update(|window, cx| window.focus(&composer.focus_handle(cx), cx));
    cx.simulate_input("hello workspace");
    cx.run_until_parked();
    desktop.transport.take_recorded();
    click(cx, "send");
    assert_eq!(
        recorded_creates(&desktop.transport),
        vec![CreateTarget::Workspace("proj-a".into())]
    );
    let draft = cx.read_entity(&desktop.app, |app, cx| app.composer.read(cx).text());
    assert!(draft.is_empty());
    push(&desktop, cx, authenticated("created-1"));
    assert_eq!(
        prompts(&desktop.transport),
        vec![("hello workspace".into(), PromptMode::Steer)]
    );
    let active = cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone());
    assert_eq!(active.as_deref(), Some("created-1"));
    assert_eq!(
        transcript(&desktop.app, cx, "created-1"),
        vec![(MessageRole::User, "hello workspace".into())]
    );
    push(&desktop, cx, authenticated("created-2"));
    let active = cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone());
    assert_eq!(active.as_deref(), Some("created-1"));
    assert!(prompts(&desktop.transport).is_empty());
    assert_eq!(
        transcript(&desktop.app, cx, "created-1")
            .into_iter()
            .filter(|(_, content)| content == "hello workspace")
            .count(),
        1
    );
}

#[gpui::test]
fn p4_list_groups_the_session_and_a_second_create_keeps_the_first(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    dispatch(
        &desktop.app,
        cx,
        ChatAction::WorkspacesLoaded {
            workspaces: vec![workspace("proj-a", "Alpha")],
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SessionsLoaded {
            sessions: vec![session("old", "proj-a")],
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveSession {
            session_id: "old".into(),
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SendMessage {
            session_id: "old".into(),
            content: "keep me".into(),
            mode: Some(PromptMode::Steer),
            artifact_chip: None,
            content_blocks: None,
        },
    );
    desktop.transport.take_recorded();
    click(cx, "new-session");
    assert_eq!(
        recorded_creates(&desktop.transport),
        vec![CreateTarget::Workspace("proj-a".into())]
    );
    push(&desktop, cx, authenticated("created-1"));
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::SessionsList {
            sessions: vec![session("old", "proj-a"), session("created-1", "proj-a")],
        }),
    );
    let active = cx.read_entity(&desktop.app, |app, _| {
        (
            app.state.active_session_id.clone(),
            app.state.active_workspace_id.clone(),
        )
    });
    assert_eq!(active.0.as_deref(), Some("created-1"));
    assert_eq!(active.1.as_deref(), Some("proj-a"));
    assert_eq!(
        transcript(&desktop.app, cx, "old"),
        vec![(MessageRole::User, "keep me".into())]
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SendMessage {
            session_id: "created-1".into(),
            content: "first session note".into(),
            mode: Some(PromptMode::Steer),
            artifact_chip: None,
            content_blocks: None,
        },
    );
    desktop.transport.take_recorded();
    click(cx, "new-session");
    assert_eq!(
        recorded_creates(&desktop.transport),
        vec![CreateTarget::Workspace("proj-a".into())]
    );
    push(&desktop, cx, authenticated("created-2"));
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::SessionsList {
            sessions: vec![
                session("old", "proj-a"),
                session("created-1", "proj-a"),
                session("created-2", "proj-a"),
            ],
        }),
    );
    let active = cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone());
    assert_eq!(active.as_deref(), Some("created-2"));
    assert_eq!(
        transcript(&desktop.app, cx, "created-1"),
        vec![(MessageRole::User, "first session note".into())]
    );
    assert_eq!(
        transcript(&desktop.app, cx, "old"),
        vec![(MessageRole::User, "keep me".into())]
    );
}

fn seed_old_session(desktop: &Desktop, cx: &mut VisualTestContext) {
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SessionsLoaded {
            sessions: vec![session("old", "proj-a")],
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveSession {
            session_id: "old".into(),
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SendMessage {
            session_id: "old".into(),
            content: "keep me".into(),
            mode: Some(PromptMode::Steer),
            artifact_chip: None,
            content_blocks: None,
        },
    );
}

#[gpui::test]
fn p7_unrelated_error_still_adopts_the_new_session(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed_old_session(&desktop, cx);
    desktop.transport.take_recorded();
    click(cx, "new-session");
    assert_eq!(
        recorded_creates(&desktop.transport),
        vec![CreateTarget::Workspace("proj-a".into())]
    );
    push(
        &desktop,
        cx,
        message(ErrorCode::InternalError, "tool exploded"),
    );
    push(&desktop, cx, authenticated("created-1"));
    let active = cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone());
    assert_eq!(
        active.as_deref(),
        Some("created-1"),
        "an unrelated error leaves the outstanding create in place"
    );
}

#[gpui::test]
fn p7_refusal_does_not_adopt_a_later_session(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed_old_session(&desktop, cx);
    desktop.transport.take_recorded();
    click(cx, "new-session");
    assert_eq!(
        recorded_creates(&desktop.transport),
        vec![CreateTarget::Workspace("proj-a".into())]
    );
    push(
        &desktop,
        cx,
        refusal(ErrorCode::SessionNotFound, "workspace not found"),
    );
    assert_eq!(
        transcript(&desktop.app, cx, "old"),
        vec![
            (MessageRole::User, "keep me".into()),
            (MessageRole::Error, "workspace not found".into()),
        ]
    );
    push(&desktop, cx, authenticated("created-9"));
    let active = cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone());
    assert_eq!(active.as_deref(), Some("old"));
    assert_eq!(
        transcript(&desktop.app, cx, "old")
            .into_iter()
            .filter(|(role, content)| *role == MessageRole::User && content == "keep me")
            .count(),
        1
    );
}

#[gpui::test]
fn p7_refusal_with_no_session_still_bootstraps(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveWorkspace {
            workspace_id: Some("proj-a".into()),
        },
    );
    desktop.transport.take_recorded();
    click(cx, "new-session");
    assert_eq!(
        recorded_creates(&desktop.transport),
        vec![CreateTarget::Workspace("proj-a".into())]
    );
    push(
        &desktop,
        cx,
        refusal(ErrorCode::InvalidMessage, "workspace is archived"),
    );
    let notice = cx.read_entity(&desktop.app, |app, _| {
        app.state.toasts.last().map(|toast| toast.message.clone())
    });
    assert_eq!(notice.as_deref(), Some("workspace is archived"));
    desktop.transport.take_recorded();
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::SessionsList { sessions: vec![] }),
    );
    assert_eq!(
        recorded_creates(&desktop.transport),
        vec![CreateTarget::Workspace("proj-a".into())],
        "a refusal must not wedge the first empty session list"
    );
}

#[gpui::test]
fn p8_new_session_while_another_is_running_does_not_divert_prompt(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetStatus {
            status: ConnectionStatus::Connected,
        },
    );
    seed_old_session(&desktop, cx);
    // Simulate "old" actively running a turn.
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::processing_status("old", true, 0)),
    );
    desktop.transport.take_recorded();

    // User clicks New Session while "old" is still running.
    click(cx, "new-session");
    assert_eq!(
        recorded_creates(&desktop.transport),
        vec![CreateTarget::Workspace("proj-a".into())]
    );

    // Before the new session reply arrives, user types and submits a message.
    // It must NOT be diverted to "old".
    let composer = cx.read_entity(&desktop.app, |app, _| app.composer.clone());
    cx.update(|window, cx| window.focus(&composer.focus_handle(cx), cx));
    cx.simulate_input("message for new session");
    cx.run_until_parked();
    click(cx, "send");
    assert!(
        prompts(&desktop.transport).is_empty(),
        "prompt must wait for the pending new session rather than sending to the old one"
    );
    assert_eq!(
        transcript(&desktop.app, cx, "old"),
        vec![(MessageRole::User, "keep me".into())],
        "old session transcript must not receive the new session's prompt"
    );

    // Now the ongoing "old" session finishes and broadcasts its history
    // (Authenticated with history_replay_expected: true + HistoryBatch).
    // That background broadcast must NOT steal pending_new_session or flush the prompt into "old".
    push(&desktop, cx, authenticated("old"));
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::HistoryBatch {
            session_id: Some("old".into()),
            entries: vec![],
        }),
    );
    assert!(
        prompts(&desktop.transport).is_empty(),
        "background broadcast_history from old session must not divert pending prompt"
    );
    assert_eq!(
        transcript(&desktop.app, cx, "old"),
        vec![(MessageRole::User, "keep me".into())]
    );

    // Finally, the server's reply for the newly created session arrives.
    push(&desktop, cx, authenticated("created-new"));
    let active = cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone());
    assert_eq!(
        active.as_deref(),
        Some("created-new"),
        "new session must be adopted even after old session broadcast its history"
    );
    let sent_prompts: Vec<(Option<String>, String, PromptMode)> = desktop
        .transport
        .take_recorded()
        .into_iter()
        .filter_map(|m| match m {
            ClientMessage::Prompt {
                session_id,
                content,
                mode,
                ..
            } => Some((session_id, content, mode)),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent_prompts,
        vec![(
            Some("created-new".into()),
            "message for new session".into(),
            PromptMode::Steer,
        )]
    );
    assert_eq!(
        transcript(&desktop.app, cx, "created-new"),
        vec![(MessageRole::User, "message for new session".into())]
    );
    assert_eq!(
        transcript(&desktop.app, cx, "old"),
        vec![(MessageRole::User, "keep me".into())]
    );
}

#[gpui::test]
fn p8_background_history_broadcast_does_not_yank_empty_workspace(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    dispatch(
        &desktop.app,
        cx,
        ChatAction::WorkspacesLoaded {
            workspaces: vec![workspace("proj-a", "Alpha"), workspace("proj-b", "Beta")],
        },
    );
    seed_old_session(&desktop, cx);

    // Switch to another workspace with no active session (active_session_id -> None).
    dispatch(
        &desktop.app,
        cx,
        ChatAction::WorkspaceUpsert {
            workspace: workspace("proj-b", "Beta"),
        },
    );
    let active = cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone());
    assert_eq!(active, None);

    // The previously active session "old" finishes in the background and broadcasts history.
    push(&desktop, cx, authenticated("old"));
    let active = cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone());
    assert_eq!(
        active, None,
        "a finishing background session must not yank the user back out of another workspace"
    );
}

