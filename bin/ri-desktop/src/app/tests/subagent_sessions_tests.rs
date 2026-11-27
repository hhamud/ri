//! GPUI interaction tests for delegated sessions in the drawer: nesting under
//! the parent, the disclosure, and the way back from a child conversation.
//!
//! These need GPUI's `test-support` (debug selectors, simulated input), so the
//! module is compiled behind the `visual-capture` feature like the other
//! whole-app interaction tests.

use gpui::{AppContext, Entity, Focusable, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{ClientMessage, SessionSummaryData};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{ChatAction, ConnectionStatus};
use crate::transport::TransportHandle;

fn session(id: &str, parent: Option<&str>) -> SessionSummaryData {
    SessionSummaryData {
        session_id: id.into(),
        name: id.into(),
        message_count: 1,
        created_at: "2026-01-01T00:00:00Z".into(),
        is_pinned: false,
        run_state: ri_sdk::message::RunState::Idle,
        workspace_id: "general".into(),
        is_archived: false,
        parent_session_id: parent.map(str::to_string),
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

fn active_session(desktop: &Desktop, cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| desktop.app.read(cx).state.active_session_id.clone())
}

/// R1, R2: a delegated session is listed beneath the session that delegated it
/// and not again at the top level; the disclosure collapses it without
/// changing the selected conversation.
#[gpui::test]
fn children_nest_under_the_parent_and_the_disclosure_only_hides_them(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(
        cx,
        &desktop,
        vec![
            session("main", None),
            session("kid", Some("main")),
            session("other", None),
        ],
    );

    // The child is a row of its own, nested; it is not duplicated top-level.
    assert!(mounted(cx, "main") && mounted(cx, "other"));
    assert!(mounted(cx, "child-kid"), "the child renders nested");
    assert!(!mounted(cx, "kid"), "the child is not also a top-level row");
    assert!(
        mounted(cx, "disclose-main"),
        "the parent offers a disclosure"
    );
    assert!(
        !mounted(cx, "disclose-other"),
        "a parent with no children has nothing to disclose"
    );

    // Select the child, then collapse the group: the conversation must not
    // change under the pointer.
    click(cx, "child-kid");
    assert_eq!(active_session(&desktop, cx).as_deref(), Some("kid"));
    click(cx, "disclose-main");
    assert!(
        !mounted(cx, "child-kid"),
        "collapsing hides the nested rows"
    );
    assert!(
        mounted(cx, "summary-main"),
        "a collapsed group stays legible"
    );
    assert_eq!(
        active_session(&desktop, cx).as_deref(),
        Some("kid"),
        "collapsing never changes the selected conversation"
    );
    assert!(
        mounted(cx, "open-parent-session"),
        "the breadcrumb keeps orientation while the group is collapsed"
    );

    // Expanding brings the rows back, still nested: the collapsed summary is a
    // button too, so the group can be reopened wherever it is legible.
    click(cx, "summary-main");
    assert!(
        mounted(cx, "child-kid"),
        "the collapsed summary reopens the group"
    );
    assert!(!mounted(cx, "summary-main"), "an open group has no summary");
}

/// R3: a delegated session carries its lineage in the header and above the
/// transcript, and both routes lead back to the parent's conversation.
#[gpui::test]
fn a_child_shows_its_lineage_and_routes_back_to_the_parent(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(
        cx,
        &desktop,
        vec![session("main", None), session("kid", Some("main"))],
    );

    click(cx, "child-kid");
    assert!(mounted(cx, "delegation-banner") && mounted(cx, "delegation-parent"));
    assert!(mounted(cx, "open-parent-session"));

    click(cx, "open-parent-session");
    assert_eq!(active_session(&desktop, cx).as_deref(), Some("main"));
    assert!(
        !mounted(cx, "delegation-banner"),
        "a main session carries no delegation banner"
    );
}

/// R4: sending from a child's composer addresses the child's conversation. The
/// prompt carries the selected session id, not the parent's.
#[gpui::test]
fn a_message_from_a_child_targets_that_child(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(
        cx,
        &desktop,
        vec![session("main", None), session("kid", Some("main"))],
    );
    click(cx, "child-kid");
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetStatus {
            status: ConnectionStatus::Connected,
        },
    );

    let composer = cx.read_entity(&desktop.app, |app, _| app.composer.clone());
    cx.update(|window, cx| window.focus(&composer.focus_handle(cx), cx));
    cx.simulate_input("check the retry path");
    cx.run_until_parked();
    click(cx, "send");

    // The prompt itself carries no session: the conversation it belongs to is
    // the attached one, so the attach that precedes it is the assertion. A
    // prompt sent from a child's composer must never ride on the parent.
    let recorded = desktop.transport.take_recorded();
    let attached = recorded.iter().rev().find_map(|message| match message {
        ClientMessage::AttachSession { session_id } => Some(session_id.clone()),
        _ => None,
    });
    assert_eq!(attached.flatten().as_deref(), Some("kid"));
    assert!(
        recorded
            .iter()
            .any(|message| matches!(message, ClientMessage::Prompt { .. })),
        "the composer sends to the attached session"
    );
}
