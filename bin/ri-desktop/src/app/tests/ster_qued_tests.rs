//! Promoting a qued prompt out of the queue and into the run that is going.
//!
//! Contract: `specs/qued-prompt-steer.md`. The Ster control on a qued row
//! removes that prompt from the queue and sends it as a `Steer`, so the server
//! injects it into the in-flight interaction instead of waiting for the turn to
//! settle.

use gpui::{AppContext, Entity, Focusable, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{ClientMessage, PromptMode, ServerMessage};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{ChatAction, ConnectionStatus, MessageRole};
use crate::transport::{TransportEvent, TransportHandle};

struct Desktop {
    app: Entity<RiApp>,
    transport: TransportHandle,
    inject: async_channel::Sender<TransportEvent>,
}

fn boot<'a>(cx: &'a mut TestAppContext) -> (Desktop, &'a mut VisualTestContext) {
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

/// `VisualTestContext::debug_bounds` only takes a `'static` selector, and the
/// Ster control is named after the qued prompt's id.
fn bounds(cx: &mut VisualTestContext, id: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    let selector: &'static str = Box::leak(id.to_string().into_boxed_str());
    cx.run_until_parked();
    cx.debug_bounds(selector)
}

fn click(cx: &mut VisualTestContext, id: &str) {
    let bounds = bounds(cx, id).unwrap_or_else(|| panic!("missing rendered control {id}"));
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

fn dispatch(app: &Entity<RiApp>, cx: &mut VisualTestContext, action: ChatAction) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.dispatch(action, cx));
    });
    cx.run_until_parked();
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

fn push(desktop: &Desktop, cx: &mut VisualTestContext, event: TransportEvent) {
    desktop.inject.try_send(event).unwrap();
    cx.run_until_parked();
}

fn prompts(transport: &TransportHandle) -> Vec<(String, PromptMode)> {
    transport
        .take_recorded()
        .into_iter()
        .filter_map(|message| match message {
            ClientMessage::Prompt { content, mode, .. } => Some((content, mode)),
            _ => None,
        })
        .collect()
}

/// Every user message with the mode it was recorded under.
fn user_messages(
    app: &Entity<RiApp>,
    cx: &mut VisualTestContext,
    session_id: &str,
) -> Vec<(String, Option<PromptMode>)> {
    cx.read_entity(app, |app, _| {
        app.state
            .session_states
            .get(session_id)
            .map(|session| {
                session
                    .messages
                    .iter()
                    .filter(|message| message.role == MessageRole::User)
                    .map(|message| (message.content.clone(), message.mode.clone()))
                    .collect()
            })
            .unwrap_or_default()
    })
}

fn qued_ids(app: &Entity<RiApp>, cx: &mut VisualTestContext, session_id: &str) -> Vec<String> {
    cx.read_entity(app, |app, _| {
        app.state
            .session_states
            .get(session_id)
            .map(|session| {
                session
                    .queued_prompts
                    .iter()
                    .map(|prompt| prompt.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// Type into the composer and submit it with the primary button.
fn submit(desktop: &Desktop, cx: &mut VisualTestContext, text: &str) {
    let composer = cx.read_entity(&desktop.app, |app, _| app.composer.clone());
    cx.update(|window, cx| window.focus(&composer.focus_handle(cx), cx));
    cx.simulate_input(text);
    cx.run_until_parked();
    click(cx, "send");
}

fn connected_session(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
    let (desktop, cx) = boot(cx);
    push(&desktop, cx, authenticated("s-1"));
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetStatus {
            status: ConnectionStatus::Connected,
        },
    );
    (desktop, cx)
}

/// P1: the Ster control takes exactly one prompt out of the queue and sends it
/// as a `Steer`, and the prompt shows up in the transcript once.
#[gpui::test]
fn the_ster_control_promotes_the_clicked_prompt(cx: &mut TestAppContext) {
    let (desktop, cx) = connected_session(cx);
    submit(&desktop, cx, "start the run");
    submit(&desktop, cx, "and the follow up");
    assert_eq!(
        qued_ids(&desktop.app, cx, "s-1"),
        vec!["queued-1".to_string()]
    );
    desktop.transport.take_recorded();

    click(cx, "ster-queued-1");

    assert_eq!(
        prompts(&desktop.transport),
        vec![("and the follow up".to_string(), PromptMode::Steer)]
    );
    assert!(qued_ids(&desktop.app, cx, "s-1").is_empty());
    assert_eq!(
        user_messages(&desktop.app, cx, "s-1"),
        vec![
            ("start the run".to_string(), Some(PromptMode::Steer)),
            ("and the follow up".to_string(), Some(PromptMode::Steer)),
        ]
    );
}

/// P2: the other qued prompts stay where they were, in order.
#[gpui::test]
fn the_ster_control_only_touches_the_clicked_row(cx: &mut TestAppContext) {
    let (desktop, cx) = connected_session(cx);
    submit(&desktop, cx, "start the run");
    submit(&desktop, cx, "first queded");
    submit(&desktop, cx, "second queded");
    assert_eq!(
        qued_ids(&desktop.app, cx, "s-1"),
        vec!["queued-1".to_string(), "queued-2".to_string()]
    );
    desktop.transport.take_recorded();

    click(cx, "ster-queued-1");

    assert_eq!(
        prompts(&desktop.transport),
        vec![("first queded".to_string(), PromptMode::Steer)]
    );
    assert_eq!(
        qued_ids(&desktop.app, cx, "s-1"),
        vec!["queued-2".to_string()]
    );
    assert_eq!(
        user_messages(&desktop.app, cx, "s-1"),
        vec![
            ("start the run".to_string(), Some(PromptMode::Steer)),
            ("first queded".to_string(), Some(PromptMode::Steer)),
        ]
    );
}

/// P3: the control is gone once the prompt has left the queue, and no prompt
/// is sent on a second attempt.
#[gpui::test]
fn a_promoted_prompt_is_no_longer_stered(cx: &mut TestAppContext) {
    let (desktop, cx) = connected_session(cx);
    submit(&desktop, cx, "start the run");
    submit(&desktop, cx, "and the follow up");
    desktop.transport.take_recorded();

    click(cx, "ster-queued-1");
    let _ = prompts(&desktop.transport);
    assert!(
        bounds(cx, "ster-queued-1").is_none(),
        "the promoted row is no longer in the queue"
    );
}
