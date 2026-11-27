//! The settings page's draft: which fields differ from what is saved, where the
//! page says so, and what Save and Discard do about it.
//!
//! Contract: the dot is per section, the footer counts the section's unsaved
//! fields and names the reason Save is unavailable, a draft survives switching
//! sections, Discard restores the saved value, and ⌘S saves the section on
//! screen.
//!
//! These need GPUI's `test-support` (debug selectors, simulated input), so the
//! module is compiled behind the `visual-capture` feature like the other
//! whole-app interaction tests.

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::ClientMessage;

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{AppPage, ChatAction};
use crate::transport::TransportHandle;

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

fn go_settings(cx: &mut VisualTestContext, desktop: &Desktop) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.dispatch(
                ChatAction::SetPage {
                    page: AppPage::Settings,
                },
                cx,
            )
        });
    });
    cx.run_until_parked();
}

/// Type the shape of a draft without going through the keyboard: the field is
/// the draft, so writing to it is what a reader's keystrokes do.
fn set_field(cx: &mut VisualTestContext, desktop: &Desktop, which: Field, text: &str) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            let input = match which {
                Field::BackendUrl => &app.backend_input,
                Field::NetAllowlist => &app.cage_net_allowlist_input,
            };
            input.update(cx, |input, cx| input.set_text(text.to_string(), cx));
        });
    });
    cx.run_until_parked();
}

#[derive(Clone, Copy)]
enum Field {
    BackendUrl,
    NetAllowlist,
}

fn field_text(cx: &mut VisualTestContext, desktop: &Desktop, which: Field) -> String {
    cx.update(|_, cx| {
        let app = desktop.app.read(cx);
        match which {
            Field::BackendUrl => app.backend_input.read(cx).text(),
            Field::NetAllowlist => app.cage_net_allowlist_input.read(cx).text(),
        }
    })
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

fn state_of<T>(cx: &mut VisualTestContext, desktop: &Desktop, read: impl Fn(&RiApp) -> T) -> T {
    cx.update(|_, cx| read(desktop.app.read(cx)))
}

/// Nothing unsaved means no footer and no dot: the page is not a form that is
/// always asking for something.
#[gpui::test]
fn a_clean_page_has_no_dot_and_no_footer(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);

    assert!(mounted(cx, "settings-footer") == false);
    assert!(!mounted(cx, "settings-dirty-General"));
    assert!(!mounted(cx, "settings-dirty-Development"));
    assert!(!mounted(cx, "settings-saved"));
}

/// An edit marks its own section — not the other one — and the footer counts it.
#[gpui::test]
fn an_edit_marks_its_section_and_the_footer_counts_it(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);

    set_field(cx, &desktop, Field::BackendUrl, "http://127.0.0.1:9999");
    assert!(mounted(cx, "settings-dirty-General"));
    assert!(
        !mounted(cx, "settings-dirty-Development"),
        "a draft is one section's business"
    );
    assert!(mounted(cx, "settings-footer"));
    assert!(mounted(cx, "settings-footer-count"));
    // The footer is below the scrolling body, not over it: the last field can
    // always be scrolled clear of it.
    let body = cx
        .debug_bounds("settings-body")
        .expect("the scrolling body");
    let footer = cx.debug_bounds("settings-footer").expect("the footer");
    assert!(
        footer.origin.y >= body.bottom(),
        "the footer starts where the body ends: {:?} / {:?}",
        footer.origin.y,
        body.bottom()
    );
    assert!(mounted(cx, "settings-save"));
    assert!(mounted(cx, "settings-discard"));
    // A valid URL is saveable, so the footer states no blocker.
    assert!(!mounted(cx, "settings-footer-blocker"));
}

/// A field that cannot be saved keeps Save out of reach and says why, beside the
/// field once the reader has left it and in the footer straight away.
#[gpui::test]
fn an_invalid_field_disables_save_and_states_why(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);

    set_field(cx, &desktop, Field::BackendUrl, "nope");
    assert!(mounted(cx, "settings-footer-blocker"));
    assert!(
        !mounted(cx, "settings-footer-count"),
        "the reason replaces the count"
    );

    // Pressing Save writes nothing: it marks the messages due, so the field
    // says what is wrong too.
    click(cx, "settings-save");
    assert!(mounted(cx, "settings-error-backend-url"));
    assert!(!state_of(cx, &desktop, |app| app.state.settings_saved));
    assert_eq!(
        field_text(cx, &desktop, Field::BackendUrl),
        "nope",
        "a refused save leaves the draft alone"
    );
    assert!(
        desktop.transport.take_recorded().is_empty(),
        "nothing was sent"
    );
}

/// Discard restores the saved value and takes the dot with it.
#[gpui::test]
fn discard_restores_the_saved_value_and_clears_the_dot(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);
    let saved = field_text(cx, &desktop, Field::BackendUrl);

    set_field(cx, &desktop, Field::BackendUrl, "http://127.0.0.1:9999");
    assert!(mounted(cx, "settings-dirty-General"));

    click(cx, "settings-discard");
    assert_eq!(field_text(cx, &desktop, Field::BackendUrl), saved);
    assert!(!mounted(cx, "settings-dirty-General"));
    assert!(!mounted(cx, "settings-footer"));
    assert!(!state_of(cx, &desktop, |app| app
        .state
        .settings_save_attempted));
}

/// A draft survives a section switch: the fields are the draft, and switching
/// must not refill them from the saved copy.
#[gpui::test]
fn a_draft_survives_switching_sections(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);

    click(cx, "nav-Development");
    set_field(cx, &desktop, Field::NetAllowlist, "10.0.0.0/8");
    assert!(mounted(cx, "settings-dirty-Development"));

    click(cx, "nav-Audit");
    assert!(
        !mounted(cx, "settings-footer"),
        "the footer speaks for the section on screen"
    );
    click(cx, "nav-Development");
    assert_eq!(field_text(cx, &desktop, Field::NetAllowlist), "10.0.0.0/8");
    assert!(mounted(cx, "settings-dirty-Development"));
    assert!(mounted(cx, "settings-footer"));
}

/// ⌘S saves the section on screen, sends one command, confirms it, and takes
/// the dot down with the draft.
#[gpui::test]
fn cmd_s_saves_the_section_and_confirms_it(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    go_settings(cx, &desktop);
    click(cx, "nav-Development");

    set_field(cx, &desktop, Field::NetAllowlist, "10.0.0.0/8");
    desktop.transport.take_recorded();
    cx.simulate_keystrokes("cmd-s");
    cx.run_until_parked();

    let sent = desktop.transport.take_recorded();
    assert!(
        sent.iter()
            .any(|message| matches!(message, ClientMessage::SetCageSettings { .. })),
        "the section's own save ran: {sent:?}"
    );
    assert!(
        state_of(cx, &desktop, |app| app.state.settings_saved),
        "the footer confirms the save"
    );
    assert!(!mounted(cx, "settings-dirty-Development"));
    assert!(!mounted(cx, "settings-footer"));
    assert!(mounted(cx, "settings-saved"));
    assert_eq!(
        state_of(cx, &desktop, |app| app
            .state
            .cage_policy
            .net_allowlist
            .clone()),
        vec!["10.0.0.0/8".to_string()],
        "the saved copy is what the fields are compared against"
    );
}
