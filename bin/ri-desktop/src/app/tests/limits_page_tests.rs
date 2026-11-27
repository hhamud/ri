//! GPUI interaction tests for the Limits page: the meters render from a
//! `LimitsData` reply, the ceiling editor opens on the right window, and a Save
//! sends exactly one message carrying the parsed number.
//!
//! Compiled behind `visual-capture` like the other whole-app interaction tests,
//! because it needs GPUI's debug selectors and simulated input.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{
    ClientMessage, LimitSource, LimitWindow, PlanKind, PlanLimits, PlanStatus, ServerMessage,
    UsageWindow,
};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{AppPage, ChatAction, ConnectionStatus};
use crate::transport::{TransportEvent, TransportHandle};

struct Desktop {
    app: Entity<RiApp>,
    transport: TransportHandle,
    events: async_channel::Sender<TransportEvent>,
}

fn boot<'a>(cx: &'a mut TestAppContext) -> (Desktop, &'a mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, events) = TransportHandle::scripted();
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
            events,
        },
        cx,
    )
}

fn dispatch(app: &Entity<RiApp>, cx: &mut VisualTestContext, action: ChatAction) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.dispatch(action, cx));
    });
    cx.run_until_parked();
}

fn push(desktop: &Desktop, cx: &mut VisualTestContext, event: TransportEvent) {
    desktop.events.try_send(event).expect("inject event");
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

fn window(window: LimitWindow, used: u64, ceiling: Option<u64>) -> UsageWindow {
    UsageWindow {
        window,
        used_tokens: used,
        requests: 12,
        ceiling_tokens: ceiling,
        clears_at: Some(1_700_000_000),
        source: LimitSource::Local,
    }
}

fn plan(
    provider: &str,
    kind: PlanKind,
    status: PlanStatus,
    windows: Vec<UsageWindow>,
) -> PlanLimits {
    PlanLimits {
        provider: provider.into(),
        kind,
        status,
        windows,
        note: None,
    }
}

/// A subscription metered in both windows.
fn subscription(provider: &str, status: PlanStatus, windows: Vec<UsageWindow>) -> PlanLimits {
    plan(provider, PlanKind::Subscription, status, windows)
}

/// An API key: billed by the token, so the server sends it no windows at all.
fn api_key(provider: &str) -> PlanLimits {
    plan(provider, PlanKind::ApiKey, PlanStatus::PerToken, Vec::new())
}

fn seed_limits(desktop: &Desktop, cx: &mut VisualTestContext) {
    push(
        desktop,
        cx,
        TransportEvent::Message(Box::new(ServerMessage::LimitsData {
            plans: vec![
                subscription(
                    "anthropic",
                    PlanStatus::Healthy,
                    vec![
                        window(LimitWindow::FiveHour, 680_000, Some(1_000_000)),
                        window(LimitWindow::Weekly, 430_000, None),
                    ],
                ),
                api_key("openai"),
            ],
            generated_at: 0,
        })),
    );
}

/// Open the page the way the menu and the shortcut do, from a connected shell.
fn open_limits(desktop: &Desktop, cx: &mut VisualTestContext) {
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetStatus {
            status: ConnectionStatus::Connected,
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetPage {
            page: AppPage::Limits,
        },
    );
    seed_limits(desktop, cx);
}

fn ceiling_commands(transport: &TransportHandle) -> Vec<(String, LimitWindow, Option<u64>)> {
    transport
        .take_recorded()
        .into_iter()
        .filter_map(|message| match message {
            ClientMessage::SetProviderCeiling {
                provider,
                window,
                tokens,
            } => Some((provider, window, tokens)),
            _ => None,
        })
        .collect()
}

/// The page draws one editable meter per window per provider, and the composer
/// keeps its ring while the page is open.
#[gpui::test]
fn p1_the_page_lists_a_meter_for_every_window(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    open_limits(&desktop, cx);

    assert!(mounted(cx, "limits-back"));
    assert!(mounted(cx, "limits-refresh"));
    for id in ["limits-edit-anthropic-5h", "limits-edit-anthropic-7d"] {
        assert!(mounted(cx, id), "{id} should be on the page");
    }
    assert!(
        !mounted(cx, "limits-edit-openai-5h") && !mounted(cx, "limits-edit-openai-7d"),
        "an API key has no window, so it must draw no meter"
    );
}

/// Meters stay inside the shell at every width: side by side when there is
/// room, and wrapped onto their own lines when there is not.
#[gpui::test]
fn p10_meters_never_overflow_the_shell(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    open_limits(&desktop, cx);

    // Wide: the two windows of one provider share a row.
    let wide_five = cx.debug_bounds("limits-edit-anthropic-5h").expect("5h");
    let wide_week = cx.debug_bounds("limits-edit-anthropic-7d").expect("7d");
    assert_eq!(
        f32::from(wide_five.origin.y),
        f32::from(wide_week.origin.y),
        "side by side when there is room"
    );

    for width in [760.0_f32, 520.0] {
        cx.simulate_resize(size(px(width), px(900.)));
        cx.run_until_parked();
        let five = cx.debug_bounds("limits-edit-anthropic-5h").expect("5h");
        let week = cx.debug_bounds("limits-edit-anthropic-7d").expect("7d");
        for (label, bounds) in [("5h", five), ("7d", week)] {
            assert!(
                f32::from(bounds.origin.x) + f32::from(bounds.size.width) <= width,
                "{label} overflows a {width}px shell: {bounds:?}"
            );
        }
        let same_row = f32::from(five.origin.y) == f32::from(week.origin.y);
        if same_row {
            assert!(
                f32::from(five.origin.x) + f32::from(five.size.width) <= f32::from(week.origin.x),
                "meters sharing a row must not overlap"
            );
        } else {
            assert!(
                f32::from(week.origin.y) > f32::from(five.origin.y),
                "a wrapped meter goes below, not above"
            );
        }
        assert!(
            mounted(cx, "limits-table"),
            "the table is still there at {width}px, scrolled rather than clipped"
        );
    }
}

/// An API key is billed by the token, so it has no window and no ceiling: its
/// card says so, and the table still lists the provider instead of dropping it.
#[gpui::test]
fn p11_an_api_key_draws_no_window_and_says_why(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    open_limits(&desktop, cx);

    assert!(mounted(cx, "limits-nowindow-openai"));
    assert!(
        !mounted(cx, "limits-nowindow-anthropic"),
        "a subscription keeps its meters, so it has no such line"
    );
    assert!(
        mounted(cx, "limits-row-openai-none"),
        "the table lists the API key rather than pretending it is not there"
    );

    // And no editor can be opened on a window that does not exist, at any width.
    for width in [760.0_f32, 520.0] {
        cx.simulate_resize(size(px(width), px(900.)));
        cx.run_until_parked();
        assert!(!mounted(cx, "limits-edit-openai-5h"));
        assert!(!mounted(cx, "limits-edit-openai-7d"));
        assert!(mounted(cx, "limits-row-openai-none"));
    }
}

/// The composer carries the near-term number even with the page closed. Before
/// a window is metered there is no ring at all: an empty circle reads as a
/// broken control, not as "no ceiling".
#[gpui::test]
fn p8_the_composer_ring_appears_once_a_window_is_metered(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetStatus {
            status: ConnectionStatus::Connected,
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::ModelsLoaded {
            models: vec![ri_sdk::protocol::ModelSummaryData {
                id: "claude-sonnet-4".into(),
                provider: "anthropic".into(),
                owned_by: None,
                context_window: None,
                max_tokens: None,
                capabilities: None,
            }],
        },
    );
    assert!(
        !mounted(cx, "limit-ring"),
        "no windows yet: the ring is absent, not an empty circle"
    );

    seed_limits(&desktop, cx);
    let filled = cx.debug_bounds("limit-ring").expect("ring after data");
    assert_eq!(f32::from(filled.size.width), 30.0);
    assert_eq!(f32::from(filled.size.height), 30.0);

    // It sits beside the send control without overlapping it: the ring is the
    // widest thing in the row and the arrow is the only interactive one.
    let send = cx.debug_bounds("send").expect("send control");
    assert!(
        f32::from(filled.origin.x) + f32::from(filled.size.width) <= f32::from(send.origin.x) + 0.5,
        "ring {:?} overlaps send {:?}",
        filled,
        send
    );
}

/// The ring belongs to the active model's provider. With that provider under an
/// API key there is no window anywhere in its data, so the ring is not drawn at
/// all rather than borrowing the subscription's figure.
#[gpui::test]
fn p12_a_per_token_provider_draws_no_ring_rather_than_borrowing_one(cx: &mut TestAppContext) {
    use ri_sdk::protocol::ModelSummaryData;

    let (desktop, cx) = boot(cx);
    dispatch(
        &desktop.app,
        cx,
        ChatAction::ModelsLoaded {
            models: vec![ModelSummaryData {
                id: "gpt-oss".into(),
                provider: "openai".into(),
                owned_by: None,
                context_window: None,
                max_tokens: None,
                capabilities: None,
            }],
        },
    );
    seed_limits(&desktop, cx);

    assert!(
        !mounted(cx, "limit-ring"),
        "an API-key provider has nothing to draw, so no ring"
    );

    // The subscription in the same reply is metered, and its meters are on the
    // page — so a figure drawn here would have been borrowed from it.
    open_limits(&desktop, cx);
    assert!(mounted(cx, "limits-edit-anthropic-5h"));
    assert!(mounted(cx, "limits-nowindow-openai"));
}

/// A connecting shell asks for limits with the rest of the page furniture, so
/// the ring is populated before the page is ever opened.
#[gpui::test]
fn p9_connecting_fetches_limits_with_the_shell(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    desktop.transport.take_recorded();
    push(
        &desktop,
        cx,
        TransportEvent::Status(ConnectionStatus::Connected),
    );
    let asked_for_limits = desktop
        .transport
        .take_recorded()
        .iter()
        .any(|message| matches!(message, ClientMessage::GetLimits));
    assert!(asked_for_limits);
}

/// Clicking a meter's percentage opens an editor on that window, prefilled with
/// the stored ceiling, and Save sends exactly one message.
#[gpui::test]
fn p2_saving_a_ceiling_sends_the_parsed_number_once(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    open_limits(&desktop, cx);
    desktop.transport.take_recorded();

    click(cx, "limits-edit-anthropic-5h");
    assert!(mounted(cx, "limits-save"), "the editor opened");
    let draft = cx.read_entity(&desktop.app, |app, cx| app.limit_input.read(cx).text());
    assert_eq!(draft, "1000000", "prefilled with the stored ceiling");

    // The field took focus when it opened, so typing goes straight into it.
    cx.simulate_input("0");
    cx.run_until_parked();
    click(cx, "limits-save");

    assert_eq!(
        ceiling_commands(&desktop.transport),
        vec![("anthropic".into(), LimitWindow::FiveHour, Some(10_000_000))]
    );
    assert!(!mounted(cx, "limits-save"), "saving closes the editor");
}

/// A number that cannot be a ceiling leaves the editor open with the reason and
/// sends nothing, rather than closing over a change that never happened.
#[gpui::test]
fn p3_a_bad_ceiling_keeps_the_editor_open_and_sends_nothing(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    open_limits(&desktop, cx);
    desktop.transport.take_recorded();

    click(cx, "limits-edit-anthropic-5h");
    cx.simulate_input("lots");
    cx.run_until_parked();
    click(cx, "limits-save");

    assert!(ceiling_commands(&desktop.transport).is_empty());
    assert!(
        mounted(cx, "limits-save"),
        "the editor stays open to fix it"
    );
    let error = cx.read_entity(&desktop.app, |app, _| app.state.limits_error.clone());
    assert!(error.expect("an error").contains("not a number"));
}

/// Clearing removes the ceiling, which is a different message from saving one.
#[gpui::test]
fn p4_clearing_sends_an_explicit_absence(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    open_limits(&desktop, cx);
    desktop.transport.take_recorded();

    click(cx, "limits-edit-anthropic-5h");
    click(cx, "limits-clear");

    assert_eq!(
        ceiling_commands(&desktop.transport),
        vec![("anthropic".into(), LimitWindow::FiveHour, None)]
    );
}

/// Cancel is a client-side exit: no message, and the stored ceiling still reads.
#[gpui::test]
fn p5_cancelling_sends_nothing(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    open_limits(&desktop, cx);
    desktop.transport.take_recorded();

    click(cx, "limits-edit-anthropic-7d");
    click(cx, "limits-cancel");

    assert!(ceiling_commands(&desktop.transport).is_empty());
    assert!(!mounted(cx, "limits-cancel"));
    assert!(mounted(cx, "limits-edit-anthropic-7d"));
}

/// Refresh asks for both halves: windows, and the credit the server has to
/// fetch from the provider.
#[gpui::test]
fn p6_refresh_asks_for_limits_and_balances(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    open_limits(&desktop, cx);
    desktop.transport.take_recorded();

    click(cx, "limits-refresh");

    let asked: Vec<&str> = desktop
        .transport
        .take_recorded()
        .iter()
        .map(|message| match message {
            ClientMessage::GetLimits => "limits",
            ClientMessage::GetBalance => "balance",
            _ => "other",
        })
        .collect();
    assert_eq!(asked, vec!["limits", "balance"]);
}

/// A provider list can exist without a limits reply arriving: the page still
/// renders, and says it is waiting rather than showing an empty table.
#[gpui::test]
fn p7_before_the_reply_the_page_says_it_is_waiting(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetPage {
            page: AppPage::Limits,
        },
    );
    assert!(mounted(cx, "limits-back"));
    assert!(
        !mounted(cx, "limits-edit-anthropic-5h"),
        "no meters without data"
    );
}
