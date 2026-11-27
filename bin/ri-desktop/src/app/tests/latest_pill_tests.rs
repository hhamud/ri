//! The jump-to-latest pill: it appears only once the tail is genuinely out of
//! view, it counts what arrived below the reader, and it returns them to the
//! tail without ever covering the composer.

use gpui::{
    AppContext, Entity, ListOffset, Modifiers, TestAppContext, VisualTestContext, px, size,
};
use ri_sdk::protocol::ServerMessage;

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{Message, MessageRole};
use crate::transport::{TransportEvent, TransportHandle};
use crate::views::chat::LatestPill;

const MESSAGES: usize = 60;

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

fn push(desktop: &Desktop, cx: &mut VisualTestContext, event: TransportEvent) {
    desktop.inject.try_send(event).unwrap();
    cx.run_until_parked();
}

fn message(index: usize) -> Message {
    Message {
        id: format!("m{index}"),
        role: if index.is_multiple_of(2) {
            MessageRole::User
        } else {
            MessageRole::Assistant
        },
        content: format!(
            "Message {index} with a body long enough to wrap across a couple of lines so the \
             transcript is taller than its viewport."
        ),
        content_blocks: None,
        tool_calls: None,
        tool_name: None,
        tool_status: None,
        tool_args: None,
        tool_result: None,
        tool_presentation: None,
        tool_call_id: None,
        reasoning: None,
        timestamp: 0,
        usage: None,
        duration_ms: None,
        model_name: None,
        entry_index: None,
        entry_id: None,
        entry_type: None,
        annotation_notes: None,
        artifact_chip: None,
        mode: None,
    }
}

/// A long transcript at its tail, the way a finished history replay leaves it.
fn seed(desktop: &Desktop, cx: &mut VisualTestContext, count: usize) {
    push(
        desktop,
        cx,
        TransportEvent::message(ServerMessage::authenticated_with_thinking(
            "s",
            "fixture-model",
            "high",
            Some("general".into()),
            true,
        )),
    );
    append(desktop, cx, 0, count);
}

fn append(desktop: &Desktop, cx: &mut VisualTestContext, from: usize, to: usize) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            let session = app.state.session_states.get_mut("s").unwrap();
            for index in from..to {
                session.messages.push(message(index));
            }
            cx.notify();
        });
    });
    cx.run_until_parked();
}

fn to_tail(desktop: &Desktop, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.transcript.reset_with_uniform_height(
                app.transcript.item_count(),
                px(crate::app::chrome::TRANSCRIPT_HEIGHT_HINT),
            );
            app.transcript.set_follow_mode(gpui::FollowMode::Tail);
            app.transcript.scroll_to_end();
            cx.notify();
        });
    });
    cx.run_until_parked();
}

fn scroll_up(desktop: &Desktop, cx: &mut VisualTestContext, items: usize) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.transcript.scroll_to(ListOffset {
                item_ix: items,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
    });
    cx.run_until_parked();
}

fn pill(desktop: &Desktop, cx: &mut VisualTestContext) -> LatestPill {
    cx.read_entity(&desktop.app, |app, _| app.jump_pill)
}

/// The tail is visible, so there is nothing to return to: no pill, not even in
/// a session shorter than its viewport.
#[gpui::test]
fn no_pill_while_the_tail_is_on_screen(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(&desktop, cx, 3);
    to_tail(&desktop, cx);
    assert_eq!(pill(&desktop, cx), LatestPill::Hidden);
    assert!(
        cx.debug_bounds("latest-pill").is_none(),
        "a short session has no tail to return to"
    );

    seed(&desktop, cx, MESSAGES);
    to_tail(&desktop, cx);
    assert_eq!(pill(&desktop, cx), LatestPill::Hidden, "at the tail");
    assert!(cx.debug_bounds("latest-pill").is_none());
}

/// Scrolled up with nothing new, the pill offers the way back and sits in the
/// gap above the composer rather than over it.
#[gpui::test]
fn the_pill_appears_above_the_composer_when_scrolled_up(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(&desktop, cx, MESSAGES);
    to_tail(&desktop, cx);

    scroll_up(&desktop, cx, 4);
    assert_eq!(pill(&desktop, cx), LatestPill::Resting);

    let bounds = cx
        .debug_bounds("latest-pill")
        .expect("the pill is on screen once the tail is out of view");
    let composer = cx.debug_bounds("composer-field").expect("the composer");
    let send = cx.debug_bounds("send").expect("the send row");
    assert!(
        bounds.origin.y + bounds.size.height <= composer.origin.y,
        "the pill stays above the composer: {bounds:?} vs {composer:?}"
    );
    assert!(
        bounds.origin.y + bounds.size.height <= send.origin.y,
        "the pill never covers the send row: {bounds:?} vs {send:?}"
    );
}

/// The count is what arrived below the reader since they left the tail, not the
/// session's total.
#[gpui::test]
fn the_count_is_what_arrived_below_the_reader(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(&desktop, cx, MESSAGES);
    to_tail(&desktop, cx);
    scroll_up(&desktop, cx, 4);

    append(&desktop, cx, MESSAGES, MESSAGES + 3);
    assert_eq!(
        pill(&desktop, cx),
        LatestPill::Waiting(3),
        "three messages arrived below the viewport"
    );

    // Returning to the tail clears the count rather than banking it.
    to_tail(&desktop, cx);
    assert_eq!(pill(&desktop, cx), LatestPill::Hidden);
    scroll_up(&desktop, cx, 4);
    assert_eq!(
        pill(&desktop, cx),
        LatestPill::Resting,
        "the count is per departure from the tail"
    );
}

/// The click is the `End` binding: the reader lands on the tail and follows new
/// output again.
#[gpui::test]
fn clicking_the_pill_returns_to_the_tail(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(&desktop, cx, MESSAGES);
    to_tail(&desktop, cx);
    scroll_up(&desktop, cx, 4);

    let bounds = cx.debug_bounds("latest-pill").expect("the pill");
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();

    assert_eq!(pill(&desktop, cx), LatestPill::Hidden);
    assert!(cx.debug_bounds("latest-pill").is_none());
    cx.read_entity(&desktop.app, |app, _| {
        assert!(
            app.transcript.is_scrolled_to_end().unwrap_or(true),
            "the click leaves the viewport at the tail"
        );
        assert!(app.transcript.is_following_tail(), "and following it");
    });
}

/// Escape dismisses the pill without moving the reader.
#[gpui::test]
fn escape_dismisses_the_pill_without_moving(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(&desktop, cx, MESSAGES);
    to_tail(&desktop, cx);
    scroll_up(&desktop, cx, 4);
    let before = cx.read_entity(&desktop.app, |app, _| app.transcript.logical_scroll_top());
    assert!(cx.debug_bounds("latest-pill").is_some());

    // Keystrokes are routed through the focused element; the composer holds
    // focus while the reader is reading. Escape reaches the window binding from
    // there, as it does for every other surface.
    let composer = cx.debug_bounds("composer-field").expect("the composer");
    cx.simulate_click(composer.center(), Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    assert_eq!(pill(&desktop, cx), LatestPill::Hidden);
    assert!(cx.debug_bounds("latest-pill").is_none());
    let after = cx.read_entity(&desktop.app, |app, _| app.transcript.logical_scroll_top());
    assert_eq!(after.item_ix, before.item_ix, "the reader stays put");
    assert_eq!(after.offset_in_item, before.offset_in_item);

    // Back at the tail the offer returns the next time they leave it.
    to_tail(&desktop, cx);
    scroll_up(&desktop, cx, 4);
    assert_eq!(pill(&desktop, cx), LatestPill::Resting);
}
