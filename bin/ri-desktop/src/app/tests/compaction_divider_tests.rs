//! A compaction is a fact about context, not a turn.
//!
//! It draws as one slim line between the work it folded and the work that
//! follows: full width, a single row tall, no bubble, nothing to click. The
//! geometry is the assertion — "slim" is the whole point of the row, and a
//! regression that turned it back into a speech bubble would still pass a
//! state-level test.
//!
//! These need GPUI's `test-support` for debug selectors and a real layout
//! pass, so the module is compiled behind `visual-capture` like the other
//! whole-app interaction tests.

use gpui::{AppContext, Bounds, Entity, Pixels, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::ServerMessage;

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::ChatAction;
use crate::transport::{TransportEvent, TransportHandle};

struct Desktop {
    app: Entity<RiApp>,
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
    (Desktop { app, inject }, cx)
}

fn dispatch(app: &Entity<RiApp>, cx: &mut VisualTestContext, action: ChatAction) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.dispatch(action, cx));
    });
    cx.run_until_parked();
}

/// `debug_bounds` takes a `'static` selector, and a divider is named after the
/// message it was pushed as.
fn bounds(cx: &mut VisualTestContext, id: &str) -> Option<Bounds<Pixels>> {
    let selector: &'static str = Box::leak(id.to_string().into_boxed_str());
    cx.run_until_parked();
    cx.debug_bounds(selector)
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

/// The fold lands as one line, spans the transcript's width, and sits above
/// the composer — the engine's own numbers, and no turn furniture around them.
#[gpui::test]
fn a_fold_draws_as_one_slim_divider_not_a_bubble(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    desktop
        .inject
        .try_send(authenticated("s1"))
        .expect("the app takes the session");
    cx.run_until_parked();

    dispatch(
        &desktop.app,
        cx,
        ChatAction::ContextCompacted {
            session_id: "s1".into(),
            folded_messages: 24,
            kept_messages: 2,
            tokens_before: 148_200,
            tokens_after: 6_100,
            reason: "context-window pressure".into(),
        },
    );

    let (id, content) = cx.read_entity(&desktop.app, |app, _| {
        let state = &app.state.session_states["s1"];
        let row = state.messages.last().expect("the fold left a row");
        (row.id.clone(), row.content.clone())
    });
    assert_eq!(
        content,
        "Auto-compacted 24 messages · kept 2 verbatim · 148.2k → 6.1k tokens · context-window pressure"
    );

    let divider =
        bounds(cx, &format!("compaction-divider-{id}")).expect("the divider is on screen");
    let composer = bounds(cx, "composer-field").expect("the composer");
    assert!(
        divider.size.height >= px(12.),
        "the row is readable, not a bare hairline: {divider:?}"
    );
    assert!(
        divider.size.height <= px(30.),
        "one row tall, not a block: {divider:?}"
    );
    assert!(
        divider.size.width >= composer.size.width * 0.9,
        "the hairlines reach across the transcript: {divider:?} vs {composer:?}"
    );
    assert!(
        divider.origin.y + divider.size.height <= composer.origin.y,
        "the divider stays in the transcript, above the composer: {divider:?} vs {composer:?}"
    );
}
