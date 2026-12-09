use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{ClientMessage, SessionSummaryData, WorkspaceActionPayload};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::ChatAction;
use crate::transport::TransportHandle;

fn session(id: &str, archived: bool) -> SessionSummaryData {
    SessionSummaryData {
        session_id: id.into(),
        name: id.into(),
        message_count: 1,
        created_at: "2026-01-01T00:00:00Z".into(),
        is_pinned: false,
        run_state: ri_sdk::message::RunState::Idle,
        workspace_id: "general".into(),
        is_archived: archived,
        parent_session_id: None,
        access_mode: Default::default(),
    }
}

struct Desktop {
    app: Entity<RiApp>,
    transport: TransportHandle,
}

fn boot(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, _inject) = TransportHandle::scripted();
    let transport_for_app = transport.clone();
    let (app, cx) = cx.add_window_view(|_, cx| {
        RiApp::new_offline(cx, transport_for_app, BootstrapConfig::default())
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    (Desktop { app, transport }, cx)
}

fn dispatch(app: &Entity<RiApp>, cx: &mut VisualTestContext, action: ChatAction) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.dispatch(action, cx));
    });
    cx.run_until_parked();
}

fn seed(cx: &mut VisualTestContext, desktop: &Desktop, sessions: Vec<SessionSummaryData>) {
    dispatch(&desktop.app, cx, ChatAction::SessionsLoaded { sessions });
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

fn archive_commands(transport: &TransportHandle) -> Vec<(String, String)> {
    transport
        .take_recorded()
        .into_iter()
        .filter_map(|message| match message {
            ClientMessage::WorkspaceAction {
                action: WorkspaceActionPayload::ArchiveSession { session_id },
            } => Some(("archive".to_string(), session_id)),
            ClientMessage::WorkspaceAction {
                action: WorkspaceActionPayload::UnarchiveSession { session_id },
            } => Some(("unarchive".to_string(), session_id)),
            _ => None,
        })
        .collect()
}

#[gpui::test]
fn views_partition_rows_and_expose_the_matching_control(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(
        cx,
        &desktop,
        vec![
            session("act-1", false),
            session("arch-1", true),
            session("act-2", false),
        ],
    );

    assert!(mounted(cx, "act-1") && mounted(cx, "act-2"));
    assert!(
        !mounted(cx, "arch-1"),
        "an archived row sits behind the section"
    );
    assert!(
        mounted(cx, "archived-section"),
        "the section header is always there"
    );
    assert!(!mounted(cx, "archive-act-1"));
    assert!(!mounted(cx, "delete-act-1"));
    click(cx, "more-act-1");
    assert!(mounted(cx, "archive-act-1"));
    assert!(!mounted(cx, "unarchive-act-1"));
    click(cx, "more-act-1");
    assert!(!mounted(cx, "archive-act-1"));

    click(cx, "archived-section");
    assert!(mounted(cx, "act-1") && mounted(cx, "act-2"));
    assert!(
        mounted(cx, "arch-1"),
        "the archived row shows in the section"
    );
    click(cx, "more-arch-1");
    assert!(mounted(cx, "unarchive-arch-1"));
    assert!(!mounted(cx, "archive-arch-1"));

    click(cx, "archived-section");
    assert!(!mounted(cx, "arch-1"));
    assert!(mounted(cx, "act-1"));
}

#[gpui::test]
fn controls_send_only_their_own_session_command(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(
        cx,
        &desktop,
        vec![session("act-1", false), session("arch-1", true)],
    );

    desktop.transport.take_recorded();
    click(cx, "more-act-1");
    click(cx, "archive-act-1");
    assert_eq!(
        archive_commands(&desktop.transport),
        vec![("archive".to_string(), "act-1".to_string())]
    );
    assert!(!mounted(cx, "archive-act-1"));

    click(cx, "archived-section");
    desktop.transport.take_recorded();
    click(cx, "more-arch-1");
    click(cx, "unarchive-arch-1");
    assert_eq!(
        archive_commands(&desktop.transport),
        vec![("unarchive".to_string(), "arch-1".to_string())]
    );
}

#[gpui::test]
fn each_surface_shows_its_own_empty_note(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, vec![session("act-1", false)]);

    assert!(!mounted(cx, "drawer-empty-active"));
    click(cx, "archived-section");
    assert!(mounted(cx, "drawer-empty-archived"));
    assert!(!mounted(cx, "drawer-empty-active"));

    seed(cx, &desktop, vec![session("arch-1", true)]);
    assert!(!mounted(cx, "arch-1") || mounted(cx, "archived-section"));
    assert!(mounted(cx, "drawer-empty-active"));
    assert!(
        mounted(cx, "arch-1"),
        "the open section still lists the row"
    );
    assert!(!mounted(cx, "drawer-empty-archived"));
}
