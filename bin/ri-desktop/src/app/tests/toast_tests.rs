//! Notices are toasts: they stack, they sit above the composer, an error waits
//! for the reader, and a dismissal takes exactly one of them away.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{ChatAction, ToastTone};
use crate::transport::TransportHandle;

struct Desktop {
    app: Entity<RiApp>,
}

fn boot(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, _inject) = TransportHandle::scripted();
    let (app, cx) =
        cx.add_window_view(|_, cx| RiApp::new_offline(cx, transport, BootstrapConfig::default()));
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    (Desktop { app }, cx)
}

fn push(desktop: &Desktop, cx: &mut VisualTestContext, tone: ToastTone, message: &str) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.dispatch(
                ChatAction::PushToast {
                    tone,
                    message: message.to_string(),
                },
                cx,
            );
        });
    });
    cx.run_until_parked();
}

/// A successful copy is a toast above the composer, not a popover under the
/// header, and the reader can clear it.
#[gpui::test]
fn a_toast_appears_above_the_composer_and_dismisses(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    push(&desktop, cx, ToastTone::Success, "Copied");

    let toast = cx
        .debug_bounds("toast-toast-0")
        .expect("the toast is on screen");
    let composer = cx.debug_bounds("composer-field").expect("the composer");
    assert!(
        toast.origin.y + toast.size.height <= composer.origin.y,
        "the toast sits above the composer, not over it: {toast:?} vs {composer:?}"
    );

    let close = cx
        .debug_bounds("toast-close-toast-0")
        .expect("the toast has a close control");
    cx.simulate_click(close.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("toast-toast-0").is_none(),
        "dismissing removes exactly that toast"
    );
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.toasts.len()),
        0
    );
}

/// Three are shown; the rest are counted. An error sorts ahead of older
/// information, because it is the one that needs the reader.
#[gpui::test]
fn the_stack_caps_at_three_and_keeps_the_error(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    for message in ["first", "second", "third"] {
        push(&desktop, cx, ToastTone::Info, message);
    }
    push(&desktop, cx, ToastTone::Error, "Download failed");

    let shown = [
        "toast-toast-0",
        "toast-toast-1",
        "toast-toast-2",
        "toast-toast-3",
    ]
    .iter()
    .filter(|id| cx.debug_bounds(id).is_some())
    .count();
    assert_eq!(shown, 3, "three toasts at most");
    assert!(
        cx.debug_bounds("toast-toast-3").is_some(),
        "the error is one of the three that stays"
    );
    assert!(
        cx.debug_bounds("toast-toast-0").is_none(),
        "the oldest information yields its place first"
    );
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.toasts.len()),
        4,
        "the stack caps what it draws, not what it remembers"
    );
}
