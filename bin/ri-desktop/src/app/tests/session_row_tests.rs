//! The session row's actions: pin stays on the row, archive and delete live
//! behind one labelled menu, and deleting asks first.
//!
//! These need GPUI's `test-support` (debug selectors, simulated input), so the
//! module is compiled behind the `visual-capture` feature like the other
//! whole-app interaction tests.

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{ClientMessage, SessionSummaryData};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::ChatAction;
use crate::transport::TransportHandle;

fn session(id: &str) -> SessionSummaryData {
    SessionSummaryData {
        session_id: id.into(),
        name: format!("Session {id}"),
        message_count: 12,
        created_at: "2026-01-01T00:00:00Z".into(),
        is_pinned: false,
        run_state: ri_sdk::message::RunState::Idle,
        workspace_id: "general".into(),
        is_archived: false,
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

fn seed(cx: &mut VisualTestContext, desktop: &Desktop, sessions: Vec<SessionSummaryData>) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.dispatch(ChatAction::SessionsLoaded { sessions }, cx)
        });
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

/// Recorded delete commands as (session_id, confirmed).
fn deletes(transport: &TransportHandle) -> Vec<(String, bool)> {
    transport
        .take_recorded()
        .into_iter()
        .filter_map(|message| match message {
            ClientMessage::DeleteSession {
                session_id,
                confirmed,
            } => Some((session_id, confirmed)),
            _ => None,
        })
        .collect()
}

/// The row's own control opens the menu, and the two actions that used to sit
/// beside Pin are now inside it — the destructive one below a rule.
#[gpui::test]
fn the_row_actions_live_in_one_labelled_menu(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, vec![session("act-1")]);

    // At rest the row carries pin and the menu control; archive and delete are
    // not targets the reader can hit by accident.
    assert!(mounted(cx, "pin-act-1"));
    assert!(mounted(cx, "more-act-1"));
    assert!(!mounted(cx, "archive-act-1"));
    assert!(!mounted(cx, "delete-act-1"));

    click(cx, "more-act-1");
    assert!(mounted(cx, "session-menu-act-1"));
    assert!(mounted(cx, "archive-act-1"));
    assert!(mounted(cx, "delete-act-1"));

    // The delete item sits below the archive item, so the destructive action is
    // never the neighbour of a harmless one.
    let archive = cx.debug_bounds("archive-act-1").expect("archive row");
    let delete = cx.debug_bounds("delete-act-1").expect("delete row");
    assert!(
        delete.origin.y >= archive.origin.y + archive.size.height,
        "the divider separates delete from archive"
    );

    // One menu at a time: the control closes what it opened.
    click(cx, "more-act-1");
    assert!(!mounted(cx, "session-menu-act-1"));
}

#[gpui::test]
fn opening_another_rows_menu_closes_the_first(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    // The third row sits below the popover the first row opens, so its own
    // control is still reachable: one open menu, and the way to the next.
    seed(
        cx,
        &desktop,
        vec![session("act-1"), session("act-2"), session("act-3")],
    );

    click(cx, "more-act-1");
    assert!(mounted(cx, "session-menu-act-1"));
    click(cx, "more-act-3");
    assert!(mounted(cx, "session-menu-act-3"));
    assert!(
        !mounted(cx, "session-menu-act-1"),
        "a row owns the one open menu"
    );
    assert!(!mounted(cx, "archive-act-1"));
    assert!(mounted(cx, "archive-act-3"));
}

/// Delete asks, names the session, and only then sends the command.
#[gpui::test]
fn deleting_a_session_asks_first_and_names_it(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, vec![session("act-1")]);
    desktop.transport.take_recorded();

    click(cx, "more-act-1");
    click(cx, "delete-act-1");
    assert!(mounted(cx, "delete-session-modal"));
    assert!(
        deletes(&desktop.transport).is_empty(),
        "opening the confirmation deletes nothing"
    );
    // The request names the session, so the confirmation cannot be answered
    // about the wrong row.
    let request = cx.update(|_, cx| desktop.app.read(cx).state.session_delete.clone());
    let request = request.expect("the confirmation is pending");
    assert_eq!(request.session_id, "act-1");
    assert_eq!(request.name, "Session act-1");

    // Cancel leaves the session alone.
    click(cx, "cancel-delete-session");
    assert!(!mounted(cx, "delete-session-modal"));
    assert!(deletes(&desktop.transport).is_empty());
    assert!(mounted(cx, "act-1"), "the row is still listed");

    // Cancelling puts the reader back where they were: the row and its open
    // menu, so the harmless action is still one click away.
    assert!(mounted(cx, "session-menu-act-1"));
    // Confirming is the only path that sends the command.
    click(cx, "delete-act-1");
    click(cx, "confirm-delete-session");
    assert_eq!(
        deletes(&desktop.transport),
        vec![("act-1".to_string(), true)]
    );
    assert!(!mounted(cx, "delete-session-modal"));
}

/// Escape takes the surface it opened: the confirmation, then the menu, and the
/// drawer only once both are gone.
#[gpui::test]
fn escape_closes_the_menu_before_the_drawer(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, vec![session("act-1")]);

    click(cx, "more-act-1");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!mounted(cx, "session-menu-act-1"));
    assert!(mounted(cx, "act-1"), "the drawer stays where it was");

    click(cx, "more-act-1");
    click(cx, "delete-act-1");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!mounted(cx, "delete-session-modal"));
    assert!(mounted(cx, "act-1"));
}
