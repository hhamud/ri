//! The thinking chip belongs to a session.
//!
//! Its reply, an `Authenticated` frame, is how the server reports which session
//! it holds — so on a connection that still holds another session a level
//! change could answer for one the reader is not looking at. A frame that owes
//! a history replay is the only one allowed to open a session.

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext, px, size};
use ri_sdk::config::ThinkingLevel;
use ri_sdk::protocol::{ClientMessage, ServerMessage};

use super::super::{RiApp, bind_app_keys};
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

fn push(desktop: &Desktop, cx: &mut VisualTestContext, message: ServerMessage) {
    desktop
        .inject
        .try_send(TransportEvent::message(message))
        .expect("the event pump is running");
    cx.run_until_parked();
}

fn active_session(desktop: &Desktop, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone())
}

fn think(desktop: &Desktop, cx: &mut VisualTestContext, level: ThinkingLevel) {
    cx.update(|_, cx| {
        desktop
            .app
            .update(cx, |app, cx| app.select_thinking(level, cx));
    });
    cx.run_until_parked();
}

/// The bug: a level change on a session the server still holds answered for
/// that session, and the app followed it away from the one it was opening.
#[gpui::test]
fn a_thinking_level_reply_never_opens_the_session_it_names(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    // A new session is on its way, so the next attach is the one to take.
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, _| app.start_new_session());
    });
    cx.run_until_parked();

    // The server answers the level change first, naming the session the
    // connection still holds: the last one that used Max.
    push(
        &desktop,
        cx,
        ServerMessage::authenticated_with_thinking(
            "last-max",
            "deepseek-chat",
            "max",
            Some("general".into()),
            false,
        ),
    );
    assert_eq!(
        active_session(&desktop, cx),
        None,
        "a state echo reports a session, it does not open one"
    );

    // The session that was asked for still arrives, and it is the one adopted.
    push(
        &desktop,
        cx,
        ServerMessage::authenticated_with_thinking(
            "fresh",
            "deepseek-chat",
            "max",
            Some("general".into()),
            true,
        ),
    );
    assert_eq!(active_session(&desktop, cx).as_deref(), Some("fresh"));
}

/// A level picked before any session is on screen is kept for the session that
/// arrives, rather than sent to the session the connection still holds.
#[gpui::test]
fn a_level_picked_before_the_session_arrives_lands_on_that_session(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);

    think(&desktop, cx, ThinkingLevel::Max);
    let (pending, sent_blind) = cx.read_entity(&desktop.app, |app, _| {
        let sent = app
            .transport
            .take_recorded()
            .iter()
            .any(|message| matches!(message, ClientMessage::SetThinkingLevel { .. }));
        (app.state.pending_thinking_level, sent)
    });
    assert_eq!(
        pending,
        Some(ThinkingLevel::Max),
        "the chip keeps the choice until a session can take it"
    );
    assert!(
        !sent_blind,
        "a level with no session to address is not sent"
    );

    push(
        &desktop,
        cx,
        ServerMessage::authenticated_with_thinking(
            "fresh",
            "deepseek-chat",
            "high",
            Some("general".into()),
            true,
        ),
    );

    let (level, pending, sent) = cx.read_entity(&desktop.app, |app, _| {
        let sent = app
            .transport
            .take_recorded()
            .into_iter()
            .find_map(|message| match message {
                ClientMessage::SetThinkingLevel { level } => Some(level),
                _ => None,
            });
        (
            app.state
                .current_session()
                .map(|session| session.thinking_level),
            app.state.pending_thinking_level,
            sent,
        )
    });
    assert_eq!(
        level,
        Some(ThinkingLevel::Max),
        "the new session starts on the level that was picked"
    );
    assert_eq!(sent, Some(ThinkingLevel::Max), "and the server is told");
    assert_eq!(pending, None, "the choice is spent, not replayed");
}
