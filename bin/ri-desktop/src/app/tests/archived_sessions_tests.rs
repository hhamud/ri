//! GPUI interaction tests for per-session archiving: the Archive/Unarchive
//! controls on session rows and the drawer's Active/Archived views.
//!
//! These need GPUI's `test-support` (debug selectors, simulated input), so the
//! module is compiled behind the `visual-capture` feature like the other
//! whole-app interaction tests.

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

fn boot<'a>(cx: &'a mut TestAppContext) -> (Desktop, &'a mut VisualTestContext) {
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

/// Recorded archive/unarchive commands as (verb, session_id).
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

/// R2, R3, R4, R6: the section lists the archived rows below the active list,
/// and each row shows the archive-or-unarchive control that matches its state.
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

    // The active list holds the non-archived rows; the archived row is hidden
    // while the section is collapsed, which is the default.
    assert!(mounted(cx, "act-1") && mounted(cx, "act-2"));
    assert!(
        !mounted(cx, "arch-1"),
        "an archived row sits behind the section"
    );
    assert!(
        mounted(cx, "archived-section"),
        "the section header is always there"
    );
    // Archive sits behind the row's menu, so the row itself offers neither
    // until the menu opens — and an active row offers Archive, never Unarchive.
    assert!(!mounted(cx, "archive-act-1"));
    assert!(!mounted(cx, "delete-act-1"));
    click(cx, "more-act-1");
    assert!(mounted(cx, "archive-act-1"));
    assert!(!mounted(cx, "unarchive-act-1"));
    // One menu at a time: closing it takes its items with it.
    click(cx, "more-act-1");
    assert!(!mounted(cx, "archive-act-1"));

    // Open the section: the archived row appears below the list, and the
    // active rows are still there (one list, one scroll).
    click(cx, "archived-section");
    assert!(mounted(cx, "act-1") && mounted(cx, "act-2"));
    assert!(
        mounted(cx, "arch-1"),
        "the archived row shows in the section"
    );
    // An archived row offers Unarchive, never Archive.
    click(cx, "more-arch-1");
    assert!(mounted(cx, "unarchive-arch-1"));
    assert!(!mounted(cx, "archive-arch-1"));

    // Collapsing hides it again.
    click(cx, "archived-section");
    assert!(!mounted(cx, "arch-1"));
    assert!(mounted(cx, "act-1"));
}

/// R5: the Archive control sends exactly its own session's command; the
/// Unarchive control sends the unarchive command for its own session.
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
    // The menu that sent the command is done; the next row must not inherit it.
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

/// R9: the list and the section each keep their own empty note.
#[gpui::test]
fn each_surface_shows_its_own_empty_note(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, vec![session("act-1", false)]);

    // The list is non-empty, so it has no note; the section is empty, so
    // opening it shows the archived note.
    assert!(!mounted(cx, "drawer-empty-active"));
    click(cx, "archived-section");
    assert!(mounted(cx, "drawer-empty-archived"));
    assert!(!mounted(cx, "drawer-empty-active"));

    // With every session archived, the list falls back to its own note and the
    // open section lists the row instead.
    seed(cx, &desktop, vec![session("arch-1", true)]);
    assert!(!mounted(cx, "arch-1") || mounted(cx, "archived-section"));
    assert!(mounted(cx, "drawer-empty-active"));
    assert!(
        mounted(cx, "arch-1"),
        "the open section still lists the row"
    );
    assert!(!mounted(cx, "drawer-empty-archived"));
}
