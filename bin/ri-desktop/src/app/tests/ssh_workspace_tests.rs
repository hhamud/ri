//! The "add a workspace over SSH" flow.
//!
//! Step one is the command; step two is a folder on the machine that command
//! reaches. These tests drive both steps through the real modal, and check the
//! commands the desktop sends and the frames it renders after each reply.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{
    ClientMessage, ErrorCode, ServerMessage, WorkspaceActionPayload, WorkspaceData,
    WorkspaceSummary,
};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{AppPage, ChatAction, SshPicker};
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

fn entry(name: &str, path: &str) -> ri_sdk::protocol::ServerDirectoryEntry {
    ri_sdk::protocol::ServerDirectoryEntry {
        name: name.into(),
        path: path.into(),
        is_dir: true,
    }
}

struct Desktop {
    app: Entity<RiApp>,
    transport: TransportHandle,
    inject: async_channel::Sender<TransportEvent>,
}

fn boot(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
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

/// The SSH-related commands the desktop sent, in order.
fn ssh_commands(transport: &TransportHandle) -> Vec<String> {
    transport
        .take_recorded()
        .into_iter()
        .filter_map(|message| match message {
            ClientMessage::WorkspaceAction { action } => Some(match action {
                WorkspaceActionPayload::ConnectSsh { command } => format!("connect:{command}"),
                WorkspaceActionPayload::ListRemoteDirectories { command, path } => {
                    format!("list:{command}:{path}")
                }
                WorkspaceActionPayload::RegisterSshWorkspace { command, path, .. } => {
                    format!("register:{command}:{path}")
                }
                other => format!("other:{other:?}"),
            }),
            _ => None,
        })
        .collect()
}

fn picker(app: &Entity<RiApp>, cx: &mut VisualTestContext) -> Option<SshPicker> {
    cx.read_entity(app, |app, _| app.state.ssh_picker.clone())
}

fn set_command(desktop: &Desktop, cx: &mut VisualTestContext, text: &str) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.ssh_command_input
                .update(cx, |input, cx| input.set_text(text, cx));
        });
    });
    cx.run_until_parked();
}

/// Drawer loaded in the projects view, where the "Add over SSH" row lives.
fn load(desktop: &Desktop, cx: &mut VisualTestContext) {
    dispatch(
        &desktop.app,
        cx,
        ChatAction::WorkspacesLoaded {
            workspaces: vec![workspace("general", "General")],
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
        ChatAction::SetPage {
            page: AppPage::Chat,
        },
    );
    click(cx, "all-projects");
    desktop.transport.take_recorded();
}

fn connected(desktop: &Desktop, cx: &mut VisualTestContext) {
    push(
        desktop,
        cx,
        TransportEvent::message(ServerMessage::SshConnected {
            command: "ssh me@build-box".into(),
            home: "/home/me".into(),
            path: "/home/me".into(),
            parent: Some("/home".into()),
            entries: vec![
                entry("project", "/home/me/project"),
                entry("logs", "/home/me/logs"),
            ],
        }),
    );
}

#[gpui::test]
fn p1_ssh_workspace_asks_for_the_command_then_lists_the_home_directory(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    assert!(!mounted(cx, "ssh-picker"));

    click(cx, "ssh-workspace");
    assert!(
        mounted(cx, "ssh-picker"),
        "the modal opens on the command step"
    );
    assert_eq!(picker(&desktop.app, cx).map(|p| p.pending), Some(false));
    assert!(mounted(cx, "ssh-connect"));
    assert!(
        !mounted(cx, "ssh-use"),
        "no folder is offered before connecting"
    );
    assert!(
        ssh_commands(&desktop.transport).is_empty(),
        "opening the modal sends nothing"
    );

    set_command(&desktop, cx, "  ssh me@build-box  ");
    click(cx, "ssh-connect");
    assert_eq!(
        ssh_commands(&desktop.transport),
        vec!["connect:ssh me@build-box".to_string()],
        "the command is trimmed and sent as typed otherwise"
    );
    assert!(mounted(cx, "ssh-pending"), "the round trip is visible");
    assert!(mounted(cx, "ssh-connect"), "still on the command step");

    connected(&desktop, cx);
    assert_eq!(
        picker(&desktop.app, cx).and_then(|p| p.home.clone()),
        Some("/home/me".to_string())
    );
    assert!(mounted(cx, "ssh-dir-/home/me/project"));
    assert!(mounted(cx, "ssh-dir-/home/me/logs"));
    assert!(mounted(cx, "ssh-use"), "the home directory is pickable");
    assert!(!mounted(cx, "ssh-connect"), "the command step is behind us");
}

#[gpui::test]
fn p2_folders_navigate_within_the_same_command(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "ssh-workspace");
    set_command(&desktop, cx, "ssh me@build-box");
    click(cx, "ssh-connect");
    connected(&desktop, cx);
    desktop.transport.take_recorded();

    click(cx, "ssh-dir-/home/me/project");
    assert_eq!(
        ssh_commands(&desktop.transport),
        vec!["list:ssh me@build-box:/home/me/project".to_string()]
    );
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::RemoteDirectories {
            command: "ssh me@build-box".into(),
            path: "/home/me/project".into(),
            parent: Some("/home/me".into()),
            entries: vec![entry("src", "/home/me/project/src")],
        }),
    );
    assert!(mounted(cx, "ssh-dir-/home/me/project/src"));
    assert!(!mounted(cx, "ssh-dir-/home/me/project"));
    assert_eq!(
        picker(&desktop.app, cx).map(|p| p.path),
        Some("/home/me/project".to_string())
    );

    click(cx, "ssh-parent");
    assert_eq!(
        ssh_commands(&desktop.transport),
        vec!["list:ssh me@build-box:/home/me".to_string()]
    );
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::RemoteDirectories {
            command: "ssh me@build-box".into(),
            path: "/home/me".into(),
            parent: Some("/home".into()),
            entries: vec![entry("project", "/home/me/project")],
        }),
    );
    assert!(mounted(cx, "ssh-dir-/home/me/project"));
}

#[gpui::test]
fn p3_use_this_folder_registers_the_listed_path(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "ssh-workspace");
    set_command(&desktop, cx, "ssh me@build-box");
    click(cx, "ssh-connect");
    connected(&desktop, cx);
    desktop.transport.take_recorded();

    click(cx, "ssh-use");
    assert_eq!(
        ssh_commands(&desktop.transport),
        vec!["register:ssh me@build-box:/home/me".to_string()]
    );
    assert!(
        mounted(cx, "ssh-pending"),
        "the modal waits for the server's answer"
    );
    assert!(
        mounted(cx, "ssh-use"),
        "and keeps the folder in front of the person"
    );

    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::WorkspaceSnapshot {
            workspace: WorkspaceData {
                id: "ws-box".into(),
                name: "me".into(),
                description: "ssh:me@build-box".into(),
                root_dir: "/home/me".into(),
                ssh_command: "ssh me@build-box".into(),
                digests_enabled: true,
                columns: vec![],
                context_md: String::new(),
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
                archived_at: None,
            },
        }),
    );
    assert!(
        picker(&desktop.app, cx).is_none(),
        "the confirmation closes the modal"
    );
    let listed = cx.read_entity(&desktop.app, |app, _| {
        (
            app.state.workspaces.iter().any(|w| w.id == "ws-box"),
            app.state.toasts.last().map(|toast| toast.message.clone()),
        )
    });
    assert!(listed.0, "the new workspace joins the drawer");
    assert!(
        listed.1.as_deref().is_some_and(|n| n.contains("over SSH")),
        "the confirmation names the transport: {:?}",
        listed.1
    );
}

#[gpui::test]
fn p3b_a_refused_registration_keeps_the_folder_and_shows_why(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "ssh-workspace");
    set_command(&desktop, cx, "ssh me@build-box");
    click(cx, "ssh-connect");
    connected(&desktop, cx);
    click(cx, "ssh-use");
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::SshOperationFailed {
            code: ErrorCode::InvalidRequest,
            message: "`/home/me` is not a directory".into(),
        }),
    );
    assert!(mounted(cx, "ssh-use"), "the folder step is still open");
    assert!(mounted(cx, "ssh-error"));
    let state = picker(&desktop.app, cx).expect("modal still open");
    assert_eq!(
        state.error.as_deref(),
        Some("`/home/me` is not a directory")
    );
    assert!(!state.pending);
}

#[gpui::test]
fn p4_a_failed_connect_keeps_the_command_step(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "ssh-workspace");
    set_command(&desktop, cx, "ssh me@build-box");
    click(cx, "ssh-connect");
    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::SshOperationFailed {
            code: ErrorCode::InvalidRequest,
            message: "Permission denied (publickey).".into(),
        }),
    );
    assert!(mounted(cx, "ssh-error"));
    assert!(mounted(cx, "ssh-connect"), "the command can be corrected");
    assert!(!mounted(cx, "ssh-use"));
    let state = picker(&desktop.app, cx).expect("modal still open");
    assert_eq!(
        state.error.as_deref(),
        Some("Permission denied (publickey).")
    );
    assert!(!state.pending);

    // The next attempt clears the old failure.
    desktop.transport.take_recorded();
    click(cx, "ssh-connect");
    assert_eq!(
        ssh_commands(&desktop.transport),
        vec!["connect:ssh me@build-box".to_string()]
    );
    assert!(!mounted(cx, "ssh-error"));
}

#[gpui::test]
fn p5_an_empty_command_never_reaches_the_server(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "ssh-workspace");
    click(cx, "ssh-connect");
    assert!(
        ssh_commands(&desktop.transport).is_empty(),
        "an empty command is refused in the app"
    );
    assert!(mounted(cx, "ssh-error"));
    assert!(picker(&desktop.app, cx).is_some(), "the modal stays open");
}

#[gpui::test]
fn p6_back_returns_to_the_command_with_it_still_typed(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "ssh-workspace");
    set_command(&desktop, cx, "ssh me@build-box");
    click(cx, "ssh-connect");
    connected(&desktop, cx);

    click(cx, "ssh-back");
    assert!(mounted(cx, "ssh-connect"));
    assert!(!mounted(cx, "ssh-use"));
    assert_eq!(
        picker(&desktop.app, cx).map(|p| p.command),
        Some("ssh me@build-box".to_string()),
        "the command survives the trip back"
    );
}
