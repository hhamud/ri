//! The agent opens and drives the desktop browser itself.
//!
//! There is no consent toggle and no "please open the Browser panel" round
//! trip: a command for the session on screen mounts the pane, takes it from a
//! covering artifact, and leaves the page in flight. These tests walk the whole
//! path from a server message to a laid-out panel, because "open in state but
//! never drawn" is exactly the failure this replaces.

use gpui::{
    AppContext, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size,
};
use ri_sdk::protocol::{ClientMessage, ServerMessage};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::ChatAction;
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

fn push(desktop: &Desktop, cx: &mut VisualTestContext, event: TransportEvent) {
    desktop.inject.try_send(event).unwrap();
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

fn navigate(session_id: Option<&str>, url: &str) -> TransportEvent {
    TransportEvent::message(ServerMessage::PanelNavigate {
        request_id: "r1".into(),
        session_id: session_id.map(str::to_owned),
        url: url.into(),
        title: "Agent browser".into(),
    })
}

fn dispatch(desktop: &Desktop, cx: &mut VisualTestContext, action: ChatAction) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| app.dispatch(action, cx));
    });
    cx.run_until_parked();
}

/// The page the session state says the browser is on, if a panel is open.
fn page(desktop: &Desktop, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(&desktop.app, |app, _| {
        app.state
            .current_session()
            .and_then(|session| session.browser_panel.clone())
            .map(|panel| panel.url)
    })
}

fn covered_by_artifact(desktop: &Desktop, cx: &mut VisualTestContext) -> bool {
    cx.read_entity(&desktop.app, |app, _| {
        app.state
            .current_session()
            .is_some_and(|session| session.artifact.is_some())
    })
}

/// Replies the desktop sent for browser commands: a refusal or an answer. A
/// command that is still running sends neither.
fn answers(desktop: &Desktop) -> Vec<ClientMessage> {
    desktop
        .transport
        .take_recorded()
        .into_iter()
        .filter(|message| {
            matches!(
                message,
                ClientMessage::PanelActionAck { .. } | ClientMessage::PanelSnapshot { .. }
            )
        })
        .collect()
}

/// The agent's first command is what opens the panel: nothing had to be
/// clicked, and nothing answers "open the Browser panel and enable access".
#[gpui::test]
fn an_agent_navigation_opens_the_panel_and_takes_the_pane(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    push(&desktop, cx, authenticated("s"));
    // The reader has never opened the browser, and an artifact owns the pane.
    assert_eq!(page(&desktop, cx), None);
    dispatch(
        &desktop,
        cx,
        ChatAction::ArtifactOpen {
            session_id: "s".into(),
            title: "notes.md".into(),
            content: "body".into(),
            evidence: None,
        },
    );
    assert!(covered_by_artifact(&desktop, cx));
    eprintln!("send laid out: {:?}", cx.debug_bounds("send"));

    push(&desktop, cx, navigate(Some("s"), "https://example.com/"));

    assert_eq!(page(&desktop, cx).as_deref(), Some("https://example.com/"));
    assert!(
        !covered_by_artifact(&desktop, cx),
        "the agent's page takes the pane from the artifact"
    );
    assert!(
        cx.debug_bounds("browser-panel").is_some(),
        "the panel is laid out, not only recorded in state"
    );
    assert!(
        answers(&desktop).is_empty(),
        "the command is in flight, not refused: {:?}",
        answers(&desktop)
    );
}

/// One command at a time: a second one while the first is still running is
/// answered, not silently dropped, and does not move the page.
#[gpui::test]
fn a_second_command_while_one_is_running_is_refused_as_busy(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    push(&desktop, cx, authenticated("s"));
    push(&desktop, cx, navigate(Some("s"), "https://a.test/"));
    assert_eq!(page(&desktop, cx).as_deref(), Some("https://a.test/"));

    push(&desktop, cx, navigate(Some("s"), "https://b.test/"));
    assert_eq!(
        page(&desktop, cx).as_deref(),
        Some("https://a.test/"),
        "the running command owns the page"
    );
    match answers(&desktop).as_slice() {
        [
            ClientMessage::PanelActionAck {
                ok: false,
                error: Some(error),
                ..
            },
        ] => assert!(error.contains("busy"), "unexpected reply: {error}"),
        other => panic!("expected one busy refusal, got {other:?}"),
    }
}

/// A session this connection does not know cannot allocate a page, and the
/// refusal says so rather than asking the reader to click.
#[gpui::test]
fn an_unknown_session_is_refused_without_opening_anything(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    push(&desktop, cx, authenticated("s"));

    push(
        &desktop,
        cx,
        navigate(Some("other"), "https://example.com/"),
    );

    assert_eq!(
        page(&desktop, cx),
        None,
        "a refused command must not open a panel"
    );
    match answers(&desktop).as_slice() {
        [
            ClientMessage::PanelActionAck {
                ok: false,
                error: Some(error),
                ..
            },
        ] => assert!(
            error.contains("unknown session"),
            "unexpected refusal: {error}"
        ),
        other => panic!("expected one refusal, got {other:?}"),
    }
}

/// Every session keeps its own page. Switching conversations shows the page
/// that session was on, rather than locking the pane to whoever browsed first.
#[gpui::test]
fn another_threads_pane_shows_its_own_page(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    push(&desktop, cx, authenticated("a"));
    push(&desktop, cx, navigate(Some("a"), "https://example.com/"));
    assert!(cx.debug_bounds("browser-panel").is_some());

    dispatch(
        &desktop,
        cx,
        ChatAction::SetActiveSession {
            session_id: "b".into(),
        },
    );
    dispatch(
        &desktop,
        cx,
        ChatAction::BrowserOpen {
            session_id: "b".into(),
            url: "https://b.test/".into(),
            title: "Browser".into(),
        },
    );
    assert_eq!(page(&desktop, cx).as_deref(), Some("https://b.test/"));
    assert!(
        cx.debug_bounds("browser-panel").is_some(),
        "the pane paints b's own page, not a lock notice"
    );

    // Back where the first page lives: the same page, from the view it never
    // lost.
    dispatch(
        &desktop,
        cx,
        ChatAction::SetActiveSession {
            session_id: "a".into(),
        },
    );
    assert_eq!(page(&desktop, cx).as_deref(), Some("https://example.com/"));
}

fn summary(id: &str) -> ri_sdk::protocol::SessionSummaryData {
    ri_sdk::protocol::SessionSummaryData {
        session_id: id.into(),
        name: id.into(),
        message_count: 0,
        created_at: "2026-01-01T00:00:00Z".into(),
        is_pinned: false,
        run_state: ri_sdk::message::RunState::Idle,
        workspace_id: String::new(),
        is_archived: false,
        parent_session_id: None,
        access_mode: Default::default(),
    }
}

/// A background agent drives its own page while the reader stays on another
/// conversation. Nothing in the reader's pane changes, and no command is
/// refused for not being "the session on screen".
#[gpui::test]
fn a_background_session_drives_its_own_page(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    dispatch(
        &desktop,
        cx,
        ChatAction::SessionsLoaded {
            sessions: vec![summary("reader"), summary("agent")],
        },
    );
    push(&desktop, cx, authenticated("reader"));
    push(
        &desktop,
        cx,
        navigate(Some("reader"), "https://reader.test/"),
    );
    assert_eq!(page(&desktop, cx).as_deref(), Some("https://reader.test/"));

    push(&desktop, cx, navigate(Some("agent"), "https://agent.test/"));
    assert!(answers(&desktop).is_empty(), "the command ran, not refused");
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone())
            .as_deref(),
        Some("reader"),
        "the reader's conversation did not change"
    );
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| {
            app.state
                .session_states
                .get("agent")
                .and_then(|s| s.browser_panel.as_ref())
                .map(|p| p.url.clone())
        })
        .as_deref(),
        Some("https://agent.test/"),
        "the agent's own session holds its page"
    );
    assert_eq!(page(&desktop, cx).as_deref(), Some("https://reader.test/"));

    dispatch(
        &desktop,
        cx,
        ChatAction::SetActiveSession {
            session_id: "agent".into(),
        },
    );
    assert_eq!(page(&desktop, cx).as_deref(), Some("https://agent.test/"));
}

/// The pane's left edge is grabbable: dragging it left widens the browser and
/// dragging right narrows it, within the bounds the width type enforces.
#[gpui::test]
fn dragging_the_left_edge_resizes_the_pane(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    push(&desktop, cx, authenticated("s"));
    push(&desktop, cx, navigate(Some("s"), "https://example.com/"));
    let started = width(&desktop, cx);

    let handle = cx
        .debug_bounds("browser-resize-handle")
        .expect("the pane has a draggable left edge");
    let grab = handle.center();
    // Hover first: hit testing follows the pointer, and a press only reaches
    // the edge it is actually over.
    cx.simulate_mouse_move(grab, None, Modifiers::default());
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    // Past the drag threshold: the move that starts the drag is spent on
    // starting it, which is also what stops a click from resizing the pane.
    cx.simulate_mouse_move(
        point(grab.x - px(12.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    // Far left: the pane follows the pointer instead of stopping at the width
    // it started from.
    cx.simulate_mouse_move(
        point(px(300.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(
        width(&desktop, cx) > started,
        "dragging left widens the pane: {} -> {}",
        started,
        width(&desktop, cx)
    );

    let widened = width(&desktop, cx);
    cx.simulate_mouse_move(
        point(px(1200.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(
        width(&desktop, cx) < widened,
        "dragging right narrows it again"
    );
    cx.simulate_mouse_up(grab, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();

    // Released, it keeps the width it reached, so the next frame — or the next
    // command — finds the pane where the reader left it.
    let released = width(&desktop, cx);
    push(&desktop, cx, navigate(Some("s2"), "https://example.com/"));
    assert_eq!(width(&desktop, cx), released);
}

fn width(desktop: &Desktop, cx: &mut VisualTestContext) -> f32 {
    cx.read_entity(&desktop.app, |app, _| app.state.browser_width.px())
}
