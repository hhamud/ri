//! Session search: `⌘F` opens it, the rows say where a session lives and when
//! it was last touched, the keyboard moves the highlight, Enter opens it, and a
//! search with no hits offers the way back instead of a blank panel.

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::ServerMessage;

use super::super::{OpenSearch, RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::transport::{TransportEvent, TransportHandle};

struct Desktop {
    app: Entity<RiApp>,
    inject: async_channel::Sender<TransportEvent>,
}

fn boot(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, inject) = TransportHandle::scripted();
    let (app, cx) =
        cx.add_window_view(|_, cx| RiApp::new_offline(cx, transport, BootstrapConfig::default()));
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    (Desktop { app, inject }, cx)
}

/// What ⌘F reaches. Focus is set the way the binding's handler sets it.
fn open_search(desktop: &Desktop, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        desktop.app.update(cx, |app, cx| {
            app.open_search(&OpenSearch, window, cx);
        });
    });
    cx.run_until_parked();
}

fn push(desktop: &Desktop, cx: &mut VisualTestContext, message: ServerMessage) {
    desktop
        .inject
        .try_send(TransportEvent::message(message))
        .unwrap();
    cx.run_until_parked();
}

fn two_sessions(desktop: &Desktop, cx: &mut VisualTestContext) {
    push(
        desktop,
        cx,
        ServerMessage::SessionsList {
            sessions: vec![
                ri_sdk::protocol::SessionSummaryData {
                    session_id: "s1".into(),
                    name: "Harden checkout".into(),
                    message_count: 12,
                    created_at: "2026-10-26T09:41:00Z".into(),
                    is_pinned: false,
                    run_state: Default::default(),
                    workspace_id: "general".into(),
                    is_archived: false,
                    parent_session_id: None,
                    access_mode: Default::default(),
                },
                ri_sdk::protocol::SessionSummaryData {
                    session_id: "s2".into(),
                    name: "Retry keys".into(),
                    message_count: 3,
                    created_at: "2026-10-26T08:00:00Z".into(),
                    is_pinned: false,
                    run_state: Default::default(),
                    workspace_id: "general".into(),
                    is_archived: false,
                    parent_session_id: None,
                    access_mode: Default::default(),
                },
            ],
        },
    );
}

/// ⌘F opens the dialog and the footer states the keys it answers to.
#[gpui::test]
fn cmd_f_opens_the_search_dialog(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    two_sessions(&desktop, cx);
    open_search(&desktop, cx);
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("search-footer").is_some(),
        "the dialog is open"
    );
    assert!(
        cx.debug_bounds("search-context").is_some(),
        "the list says what it is filtered by"
    );
}

/// Enter opens the highlighted row. The first row is highlighted on open, so a
/// reader can type a name and press Enter without touching the mouse.
#[gpui::test]
fn enter_opens_the_highlighted_session(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    two_sessions(&desktop, cx);
    push(
        &desktop,
        cx,
        ServerMessage::authenticated_with_thinking(
            "s1",
            "fixture-model",
            "high",
            Some("general".into()),
            true,
        ),
    );
    open_search(&desktop, cx);
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone()),
        Some("s1".into())
    );
    assert!(
        cx.debug_bounds("search-footer").is_none(),
        "choosing a row closes the dialog"
    );
}

/// A search with no hits names the query and offers the clear, not a blank box.
#[gpui::test]
fn a_search_with_no_hits_offers_the_way_back(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    two_sessions(&desktop, cx);
    open_search(&desktop, cx);
    cx.run_until_parked();
    // Type it: the field is the source of truth for the query, and the shell
    // copies the field into state on every frame.
    cx.simulate_input("nothing-matches");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("search-empty").is_some(),
        "the empty state explains the miss"
    );
    let clear = cx
        .debug_bounds("search-empty-action")
        .expect("and offers the way back");
    cx.simulate_click(clear.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.session_query.clone()),
        ""
    );
}
