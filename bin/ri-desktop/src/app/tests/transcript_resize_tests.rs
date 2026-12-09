use gpui::{AppContext, Entity, ListOffset, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::ServerMessage;

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::AppPage;
use crate::state::{Message, MessageRole};
use crate::transport::{TransportEvent, TransportHandle};

const MESSAGES: usize = 60;
const TRANSCRIPT_HINT: f32 = crate::app::chrome::TRANSCRIPT_HEIGHT_HINT;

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

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
    cx.run_until_parked();
}

fn authenticate(desktop: &Desktop, cx: &mut VisualTestContext) {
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
            "Message {index} with a body long enough to wrap across a couple of lines when the \
             transcript gets narrow, so its measured height changes with the panel's width."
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

fn seed_transcript(desktop: &Desktop, cx: &mut VisualTestContext) {
    authenticate(desktop, cx);
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            let session = app.state.session_states.get_mut("s").unwrap();
            for index in 0..MESSAGES {
                session.messages.push(message(index));
            }
            cx.notify();
        });
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.transcript
                .reset_with_uniform_height(MESSAGES, px(TRANSCRIPT_HINT));
            app.transcript.set_follow_mode(gpui::FollowMode::Tail);
            app.transcript.scroll_to_end();
            cx.notify();
        });
    });
    cx.run_until_parked();
}

#[derive(Clone, Copy, Debug)]
struct Geometry {
    max: f32,
    offset: f32,
    viewport_width: f32,
    viewport_height: f32,
}

fn geometry(desktop: &Desktop, cx: &mut VisualTestContext) -> Geometry {
    cx.read_entity(&desktop.app, |app, _| {
        let viewport = app.transcript.viewport_bounds();
        Geometry {
            max: f32::from(app.transcript.max_offset_for_scrollbar().y),
            offset: f32::from(app.transcript.scroll_px_offset_for_scrollbar().y),
            viewport_width: f32::from(viewport.size.width),
            viewport_height: f32::from(viewport.size.height),
        }
    })
}

fn assert_at_bottom(geometry: Geometry, why: &str) {
    assert!(
        (geometry.offset + geometry.max).abs() < 1.,
        "{why}: offset {} and max {} should meet at the bottom",
        geometry.offset,
        geometry.max
    );
}

#[gpui::test]
fn a_width_resize_keeps_the_whole_transcript_scrollable(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed_transcript(&desktop, cx);
    let before = geometry(&desktop, cx);
    assert!(
        before.max > 4000.,
        "the fixture starts scrollable: {before:?}"
    );
    assert_at_bottom(before, "a seeded transcript follows its tail");

    cx.simulate_resize(size(px(1000.), px(900.)));
    settle(cx);

    let after = geometry(&desktop, cx);
    assert!(
        after.viewport_width < before.viewport_width,
        "the resize narrows the transcript: {} -> {}",
        before.viewport_width,
        after.viewport_width
    );
    assert!(
        after.max > before.max * 0.75,
        "a width change must keep the extent, not collapse it to the measured \
         viewport: {} -> {}",
        before.max,
        after.max
    );
    assert_at_bottom(
        after,
        "a width change keeps a tail-following reader at the tail",
    );
}

#[gpui::test]
fn a_height_resize_moves_the_extent_by_the_viewport_delta(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed_transcript(&desktop, cx);
    let before = geometry(&desktop, cx);

    cx.simulate_resize(size(px(1440.), px(500.)));
    settle(cx);
    let after = geometry(&desktop, cx);

    assert_eq!(after.viewport_width, before.viewport_width);
    assert!(
        (after.max - (before.max + (before.viewport_height - after.viewport_height))).abs() < 1.,
        "losing {}px of viewport must add that much scroll range: {} -> {}",
        before.viewport_height - after.viewport_height,
        before.max,
        after.max
    );
    assert_at_bottom(after, "a height change keeps the tail");
}

#[gpui::test]
fn a_width_resize_preserves_a_reader_scrolled_up(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed_transcript(&desktop, cx);
    let before = geometry(&desktop, cx);

    cx.update(|_, cx| {
        desktop.app.update(cx, |app, _| {
            app.transcript.scroll_to(ListOffset {
                item_ix: 20,
                offset_in_item: px(0.),
            });
        });
    });
    cx.run_until_parked();
    assert!(
        !cx.read_entity(&desktop.app, |app, _| app.transcript.is_following_tail()),
        "scroll_to above the tail stops following"
    );

    cx.simulate_resize(size(px(1000.), px(900.)));
    settle(cx);

    let top = cx.read_entity(&desktop.app, |app, _| app.transcript.logical_scroll_top());
    assert_eq!(top.item_ix, 20, "the reader's row survives the reflow");
    let after = geometry(&desktop, cx);
    assert!(
        after.max > before.max * 0.75,
        "the rows below the reader are still reachable: {} -> {}",
        before.max,
        after.max
    );
    assert!(
        !cx.read_entity(&desktop.app, |app, _| app.transcript.is_following_tail()),
        "a reflow does not start following the tail behind the reader's back"
    );
}

#[gpui::test]
fn opening_a_side_panel_keeps_the_transcript_scrollable(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed_transcript(&desktop, cx);
    let before = geometry(&desktop, cx);

    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.state.page = AppPage::Files;
            cx.notify();
        });
    });
    settle(cx);

    let files_open = geometry(&desktop, cx);
    assert!(
        files_open.viewport_width < before.viewport_width,
        "the files column takes width from the transcript: {} -> {}",
        before.viewport_width,
        files_open.viewport_width
    );
    assert!(
        files_open.max > before.max * 0.75,
        "opening a panel must not collapse the extent: {} -> {}",
        before.max,
        files_open.max
    );
    assert_at_bottom(files_open, "opening a panel keeps the tail");

    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.state.page = AppPage::Chat;
            cx.notify();
        });
    });
    settle(cx);
    let closed = geometry(&desktop, cx);
    assert!(
        (closed.viewport_width - before.viewport_width).abs() < 1.,
        "closing the panel gives the width back: {} -> {}",
        files_open.viewport_width,
        closed.viewport_width
    );
    assert!(
        closed.max > before.max * 0.75,
        "closing a panel must not collapse the extent: {} -> {}",
        before.max,
        closed.max
    );
    assert_at_bottom(closed, "closing a panel keeps the tail");
}

#[gpui::test]
fn tail_following_survives_a_width_resize(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed_transcript(&desktop, cx);

    cx.simulate_resize(size(px(1000.), px(900.)));
    settle(cx);
    assert!(
        cx.read_entity(&desktop.app, |app, _| app.transcript.is_following_tail()),
        "a resize does not drop tail following"
    );

    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.transcript.scroll_to_end();
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert_at_bottom(
        geometry(&desktop, cx),
        "scroll_to_end still reaches the tail",
    );
}
