use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{ServerMessage, TokenUsage};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::platform::prefs::DesktopPrefs;
use crate::state::{AppPage, ChatAction, CompletionPing};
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
    cx.simulate_resize(size(px(1440.), px(2000.)));
    cx.run_until_parked();
    (Desktop { app, inject }, cx)
}

fn push(desktop: &Desktop, cx: &mut VisualTestContext, message: ServerMessage) {
    desktop
        .inject
        .try_send(TransportEvent::message(message))
        .unwrap();
    cx.run_until_parked();
}

fn usage() -> TokenUsage {
    TokenUsage {
        prompt_tokens: 10,
        completion_tokens: 20,
        total_tokens: 30,
        cache_hit_tokens: 0,
        cache_miss_tokens: 0,
    }
}

fn completion(session_id: &str) -> ServerMessage {
    ServerMessage::interaction_complete_attributed(
        usage(),
        "fixture-model",
        Some("fixture-provider".into()),
        Some(session_id.into()),
    )
}

fn open_settings(app: &Entity<RiApp>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.dispatch(
                ChatAction::SetPage {
                    page: AppPage::Settings,
                },
                cx,
            );
        });
    });
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing rendered control {id}"));
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

fn ping(app: &Entity<RiApp>, cx: &mut VisualTestContext) -> CompletionPing {
    cx.read_entity(app, |app, _| app.state.completion_ping)
}

#[gpui::test]
fn a_server_completion_asks_for_one_cue(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    crate::platform::notify::take_pings();

    push(
        &desktop,
        cx,
        ServerMessage::authenticated("s-1", "fixture-model"),
    );
    push(
        &desktop,
        cx,
        ServerMessage::MessageChunk {
            content: "working".into(),
            reasoning: None,
            session_id: "s-1".into(),
        },
    );
    push(
        &desktop,
        cx,
        ServerMessage::MessageChunk {
            content: " done".into(),
            reasoning: None,
            session_id: "s-1".into(),
        },
    );
    assert_eq!(
        crate::platform::notify::take_pings(),
        0,
        "chunks are not the end of a turn"
    );

    push(&desktop, cx, completion("s-1"));
    assert_eq!(
        crate::platform::notify::take_pings(),
        1,
        "the completion event is the cue"
    );
}

#[gpui::test]
fn switching_the_ping_off_keeps_the_turn_finishing_quietly(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    let app = desktop.app.clone();

    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.dispatch(
                ChatAction::SetCompletionPing {
                    ping: CompletionPing::Off,
                },
                cx,
            );
        });
    });
    crate::platform::notify::take_pings();

    push(
        &desktop,
        cx,
        ServerMessage::authenticated("s-1", "fixture-model"),
    );
    push(&desktop, cx, completion("s-1"));
    assert_eq!(crate::platform::notify::take_pings(), 0);
    let processing = cx.read_entity(&app, |app, _| {
        app.state
            .session_states
            .get("s-1")
            .map(|session| session.is_processing)
    });
    assert_eq!(
        processing,
        Some(false),
        "the turn still settles while quiet"
    );
}

#[gpui::test]
fn settings_switch_turns_the_ping_off_and_persists_it(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    let app = desktop.app.clone();
    open_settings(&app, cx);
    click(cx, "nav-notifications");

    assert!(cx.debug_bounds("completion-ping-on").is_some());
    assert!(cx.debug_bounds("completion-ping-off").is_some());
    assert_eq!(ping(&app, cx), CompletionPing::On, "a fresh install pings");

    click(cx, "completion-ping-off");
    assert_eq!(
        ping(&app, cx),
        CompletionPing::Off,
        "Off must silence the cue"
    );

    let path = cx.read_entity(&app, |app, _| app.prefs_path.clone());
    assert_eq!(
        DesktopPrefs::load_from(&path).unwrap(),
        DesktopPrefs {
            completion_ping: CompletionPing::Off
        }
    );

    click(cx, "completion-ping-on");
    assert_eq!(ping(&app, cx), CompletionPing::On);
    assert_eq!(
        DesktopPrefs::load_from(&path).unwrap().completion_ping,
        CompletionPing::On,
        "On must be remembered too"
    );
}

#[gpui::test]
fn the_switch_stays_inside_a_narrow_window(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    open_settings(&desktop.app, cx);
    click(cx, "nav-notifications");
    for width in [720.0_f32, 900.0, 1440.0] {
        cx.simulate_resize(size(px(width), px(900.)));
        cx.run_until_parked();
        let bounds = cx
            .debug_bounds("completion-ping-off")
            .unwrap_or_else(|| panic!("missing switch at width {width}"));
        assert!(
            bounds.origin.x >= px(0.) && bounds.origin.x + bounds.size.width <= px(width),
            "switch at width {width} spans {}..{}",
            bounds.origin.x,
            bounds.origin.x + bounds.size.width
        );
    }
}
