use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{
    ClientMessage, ErrorCode, ServerMessage, WorkspaceActionPayload, WorkspaceData,
    WorkspaceFileActionPayload, WorkspaceFileData, WorkspaceSummary,
};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{AppPage, ChatAction, PROJECTS_LIST_KEY};
use crate::transport::{TransportEvent, TransportHandle};

fn workspace(id: &str, name: &str, description: &str) -> WorkspaceSummary {
    WorkspaceSummary {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        root_dir: format!("/tmp/{id}"),
        ssh_command: String::new(),
        session_count: 1,
        open_todo_count: 0,
        due_todo_count: 0,
        updated_at: "2026-01-01T00:00:00Z".into(),
    }
}

fn session(id: &str, workspace_id: &str) -> ri_sdk::protocol::SessionSummaryData {
    ri_sdk::protocol::SessionSummaryData {
        session_id: id.into(),
        name: id.into(),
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

fn dispatch(app: &Entity<RiApp>, cx: &mut VisualTestContext, action: ChatAction) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.dispatch(action, cx));
    });
    cx.run_until_parked();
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

fn mounted(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.debug_bounds(id).is_some()
}

fn push(desktop: &Desktop, cx: &mut VisualTestContext, event: TransportEvent) {
    desktop.inject.try_send(event).unwrap();
    cx.run_until_parked();
}

fn workspace_commands(transport: &TransportHandle) -> Vec<String> {
    transport
        .take_recorded()
        .into_iter()
        .filter_map(|message| match message {
            ClientMessage::WorkspaceAction { action } => Some(match action {
                WorkspaceActionPayload::CloneGithubWorkspace { spec } => format!("clone:{spec}"),
                WorkspaceActionPayload::StartGithubLogin => "start-github-login".into(),
                WorkspaceActionPayload::ListGithubRepos => "list-github-repos".into(),
                WorkspaceActionPayload::ForkGithubWorkspace { spec } => format!("fork:{spec}"),
                other => format!("other:{other:?}"),
            }),
            ClientMessage::NewSession => Some("new-session".into()),
            ClientMessage::NewSessionInWorkspace { workspace_id } => {
                Some(format!("new-in:{workspace_id}"))
            }
            _ => None,
        })
        .collect()
}

fn load(desktop: &Desktop, cx: &mut VisualTestContext) {
    dispatch(
        &desktop.app,
        cx,
        ChatAction::WorkspacesLoaded {
            workspaces: vec![
                workspace("proj-a", "Alpha", ""),
                workspace("proj-b", "Beta", ""),
                workspace("general", "General", ""),
            ],
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SessionsLoaded {
            sessions: vec![
                session("sess-a", "proj-a"),
                session("sess-b", "proj-b"),
                session("sess-g", ""),
            ],
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetPage {
            page: AppPage::Chat,
        },
    );
}

fn active_workspace(app: &Entity<RiApp>, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(app, |app, _| app.state.active_workspace_id.clone())
}

fn active_session(app: &Entity<RiApp>, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(app, |app, _| app.state.active_session_id.clone())
}

#[gpui::test]
fn p1_choosing_a_workspace_filters_its_sessions(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    assert!(mounted(cx, "sess-a") && mounted(cx, "sess-b") && mounted(cx, "sess-g"));
    desktop.transport.take_recorded();
    click(cx, "all-projects");
    click(cx, "choose-proj-b");
    assert_eq!(
        active_workspace(&desktop.app, cx).as_deref(),
        Some("proj-b")
    );
    assert!(workspace_commands(&desktop.transport).is_empty());
    let collapsed = cx.read_entity(&desktop.app, |app, _| {
        app.state.collapsed_workspaces.clone()
    });
    assert!(!collapsed.contains(PROJECTS_LIST_KEY));
    assert!(!collapsed.contains("proj-b"));
    assert!(mounted(cx, "sess-b"));
    assert!(!mounted(cx, "sess-a") && !mounted(cx, "sess-g"));

    click(cx, "all-projects");
    desktop.transport.take_recorded();
    click(cx, "choose-general");
    assert_eq!(
        active_workspace(&desktop.app, cx).as_deref(),
        Some("general")
    );
    assert!(mounted(cx, "sess-g"));
    assert!(!mounted(cx, "sess-a") && !mounted(cx, "sess-b"));
    assert!(workspace_commands(&desktop.transport).is_empty());

    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveSession {
            session_id: "sess-b".into(),
        },
    );
    click(cx, "all-projects");
    click(cx, "choose-proj-b");
    assert_eq!(active_session(&desktop.app, cx).as_deref(), Some("sess-b"));
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.sessions.len()),
        3
    );

    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveSession {
            session_id: "sess-a".into(),
        },
    );
    click(cx, "all-projects");
    click(cx, "choose-proj-b");
    assert_eq!(active_session(&desktop.app, cx), None);
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.sessions.len()),
        3
    );
}

#[gpui::test]
fn p2_chevron_only_collapses(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveWorkspace {
            workspace_id: Some("proj-a".into()),
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveSession {
            session_id: "sess-a".into(),
        },
    );
    click(cx, "all-projects");
    desktop.transport.take_recorded();
    click(cx, "toggle-proj-b");
    assert_eq!(
        active_workspace(&desktop.app, cx).as_deref(),
        Some("proj-a")
    );
    assert_eq!(active_session(&desktop.app, cx).as_deref(), Some("sess-a"));
    let collapsed = cx.read_entity(&desktop.app, |app, _| {
        app.state.collapsed_workspaces.clone()
    });
    assert!(collapsed.contains("proj-b"));
    assert!(collapsed.contains(PROJECTS_LIST_KEY));
    assert!(workspace_commands(&desktop.transport).is_empty());
    click(cx, "toggle-proj-b");
    let collapsed = cx.read_entity(&desktop.app, |app, _| {
        app.state.collapsed_workspaces.clone()
    });
    assert!(!collapsed.contains("proj-b"));
}

#[gpui::test]
fn p3_session_list_keeps_a_choice_until_a_session_is_active(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "all-projects");
    click(cx, "choose-proj-b");
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SessionsLoaded {
            sessions: vec![session("sess-a", "proj-a"), session("sess-b", "proj-b")],
        },
    );
    assert_eq!(
        active_workspace(&desktop.app, cx).as_deref(),
        Some("proj-b")
    );

    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveSession {
            session_id: "sess-a".into(),
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SessionsLoaded {
            sessions: vec![session("sess-a", "proj-a"), session("sess-b", "proj-b")],
        },
    );
    assert_eq!(
        active_workspace(&desktop.app, cx).as_deref(),
        Some("proj-a")
    );
    assert_eq!(active_session(&desktop.app, cx).as_deref(), Some("sess-a"));
}

#[gpui::test]
fn p4_snapshot_chooses_the_workspace(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "all-projects");
    assert!(mounted(cx, "choose-proj-a"));
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::WorkspaceSnapshot {
            workspace: WorkspaceData {
                id: "proj-c".into(),
                name: "acme/widgets".into(),
                description: "github:acme/widgets".into(),
                root_dir: "/tmp/acme/widgets".into(),
                ssh_command: String::new(),
                digests_enabled: true,
                columns: vec!["Backlog".into()],
                context_md: String::new(),
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
                archived_at: None,
            },
        }),
    );
    assert_eq!(
        active_workspace(&desktop.app, cx).as_deref(),
        Some("proj-c")
    );
    assert!(!cx.read_entity(&desktop.app, |app, _| {
        app.state.collapsed_workspaces.contains(PROJECTS_LIST_KEY)
    }));
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::WorkspacesList {
            workspaces: vec![
                workspace("proj-a", "Alpha", ""),
                workspace("proj-c", "acme/widgets", "github:acme/widgets"),
            ],
        }),
    );
    assert_eq!(
        active_workspace(&desktop.app, cx).as_deref(),
        Some("proj-c")
    );
    assert_eq!(active_session(&desktop.app, cx), None);
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::GithubOperationFailed {
            code: ErrorCode::InvalidRequest,
            message: "origin does not match the project".to_string(),
        }),
    );
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app
            .state
            .toasts
            .last()
            .map(|toast| toast.message.clone())),
        Some("origin does not match the project".into())
    );
}

fn file_lists(transport: &TransportHandle) -> Vec<(String, Option<String>)> {
    transport
        .take_recorded()
        .into_iter()
        .filter_map(|message| match message {
            ClientMessage::WorkspaceFileAction { action } => match action {
                WorkspaceFileActionPayload::ListWorkspaceFiles { workspace_id, path } => {
                    Some((workspace_id, path))
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn set_github_search(desktop: &Desktop, cx: &mut VisualTestContext, text: &str) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.github_input
                .update(cx, |input, cx| input.set_text(text, cx));
        });
    });
    cx.run_until_parked();
}

#[gpui::test]
fn p5_github_field_sends_only_an_accepted_spec(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "all-projects");
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::GithubAccount {
            login: "octocat".into(),
        }),
    );
    desktop.transport.take_recorded();
    click(cx, "github-project");
    assert!(cx.read_entity(&desktop.app, |app, _| app.state.github_clone_open));
    assert_eq!(
        workspace_commands(&desktop.transport),
        vec!["list-github-repos".to_string()]
    );
    assert!(!mounted(cx, "github-clone-submit"));
    assert!(!mounted(cx, "github-fork-submit"));
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::GithubRepos {
            repos: vec![
                "octocat/alpha".into(),
                "octocat/widgets".into(),
                "octocat/note-pad".into(),
            ],
        }),
    );
    assert!(mounted(cx, "github-repo-octocat/alpha"));
    assert!(mounted(cx, "github-repo-octocat/widgets"));
    assert!(mounted(cx, "github-repo-octocat/note-pad"));
    set_github_search(&desktop, cx, "WID");
    assert!(!mounted(cx, "github-repo-octocat/alpha"));
    assert!(mounted(cx, "github-repo-octocat/widgets"));
    assert!(!mounted(cx, "github-repo-octocat/note-pad"));
    set_github_search(&desktop, cx, "zzz");
    assert!(!mounted(cx, "github-repo-octocat/alpha"));
    assert!(!mounted(cx, "github-repo-octocat/widgets"));
    assert!(!mounted(cx, "github-repo-octocat/note-pad"));
    set_github_search(&desktop, cx, "");
    desktop.transport.take_recorded();
    click(cx, "github-repo-octocat/alpha");
    assert_eq!(
        workspace_commands(&desktop.transport),
        vec!["clone:octocat/alpha".to_string()]
    );
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::GithubOperationFailed {
            code: ErrorCode::InvalidRequest,
            message: "clone failed".to_string(),
        }),
    );
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.page),
        AppPage::Chat
    );
    assert!(file_lists(&desktop.transport).is_empty());
    click(cx, "github-project");
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::GithubRepos {
            repos: vec!["octocat/widgets".into()],
        }),
    );
    desktop.transport.take_recorded();
    click(cx, "github-repo-octocat/widgets");
    assert_eq!(
        workspace_commands(&desktop.transport),
        vec!["clone:octocat/widgets".to_string()]
    );
    assert!(!cx.read_entity(&desktop.app, |app, _| app.state.github_clone_open));
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::WorkspaceSnapshot {
            workspace: WorkspaceData {
                id: "ws-widgets".into(),
                name: "octocat/widgets".into(),
                description: "github:octocat/widgets".into(),
                root_dir: "/tmp/octocat/widgets".into(),
                ssh_command: String::new(),
                digests_enabled: true,
                columns: vec![],
                context_md: String::new(),
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
                archived_at: None,
            },
        }),
    );
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.page),
        AppPage::Files
    );
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.active_workspace_id.clone()),
        Some("ws-widgets".into())
    );
    assert_eq!(
        file_lists(&desktop.transport),
        vec![("ws-widgets".into(), None)]
    );
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::WorkspaceFilesListV2 {
            workspace_id: "ws-widgets".into(),
            files: vec![WorkspaceFileData {
                path: "README".into(),
                name: "README".into(),
                size: 12,
                mime: "text/plain".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
            }],
        }),
    );
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| {
            app.state
                .workspace_files
                .iter()
                .map(|file| file.name.clone())
                .collect::<Vec<_>>()
        }),
        vec!["README".to_string()]
    );
    assert!(mounted(cx, "file-README"));
    assert!(!mounted(cx, "upload-empty-files"));
}

#[gpui::test]
fn p6_marked_workspace_has_no_push_control(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    dispatch(
        &desktop.app,
        cx,
        ChatAction::WorkspaceUpsert {
            workspace: workspace("proj-c", "acme/widgets", "github:acme/widgets"),
        },
    );
    desktop.transport.take_recorded();
    assert!(!mounted(cx, "push-active"));
    click(cx, "all-projects");
    assert!(!mounted(cx, "push-proj-c"));
    assert!(!mounted(cx, "push-proj-a"));
    assert!(workspace_commands(&desktop.transport).is_empty());
}

#[gpui::test]
fn p7_add_github_opens_the_approval_page(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "all-projects");
    assert!(!mounted(cx, "github-add"));
    desktop.transport.take_recorded();
    click(cx, "github-project");
    click(cx, "github-project");
    assert!(!cx.read_entity(&desktop.app, |app, _| app.state.github_clone_open));
    assert_eq!(
        workspace_commands(&desktop.transport),
        vec!["start-github-login".to_string()]
    );
    let approval = "https://github.com/login/device?user_code=WDJB-MJHT";
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::GithubLogin {
            user_code: "WDJB-MJHT".into(),
            verification_uri: approval.into(),
        }),
    );
    let notice = cx.read_entity(&desktop.app, |app, _| {
        app.state.toasts.last().map(|toast| toast.message.clone())
    });
    let notice = notice.unwrap_or_default();
    assert!(notice.contains("WDJB-MJHT"), "{notice}");
    assert!(notice.contains(approval), "{notice}");
    assert!(mounted(cx, "github-login-code"));
    assert_eq!(cx.opened_url().as_deref(), Some(approval));
    assert!(!cx.read_entity(&desktop.app, |app, _| app.state.github_clone_open));
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::GithubOperationFailed {
            code: ErrorCode::InvalidRequest,
            message: "access denied".to_string(),
        }),
    );
    assert!(!mounted(cx, "github-login-code"));
    assert!(!cx.read_entity(&desktop.app, |app, _| app.state.github_clone_open));
    desktop.transport.take_recorded();
    click(cx, "github-project");
    assert_eq!(
        workspace_commands(&desktop.transport),
        vec!["start-github-login".to_string()]
    );
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::GithubAccount {
            login: "octocat".into(),
        }),
    );
    let notice = cx.read_entity(&desktop.app, |app, _| {
        app.state.toasts.last().map(|toast| toast.message.clone())
    });
    let notice = notice.unwrap_or_default();
    assert!(notice.contains("GitHub added as octocat"), "{notice}");
    assert!(!mounted(cx, "github-login-code"));
    assert!(cx.read_entity(&desktop.app, |app, _| app.state.github_clone_open));
    assert_eq!(
        workspace_commands(&desktop.transport),
        vec!["list-github-repos".to_string()]
    );
    assert!(!mounted(cx, "github-clone-submit"));
    assert!(!mounted(cx, "github-fork-submit"));
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.github_login.clone())
            .as_deref(),
        Some("octocat")
    );
}
