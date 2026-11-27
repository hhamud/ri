use gpui::{Entity, TestAppContext, VisualTestContext, px, size};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::ChatAction;
use crate::transport::TransportHandle;

/// Independent of the layout. Close origin, three 14px buttons, 8px between
/// them, then 12px before the first app control.
fn reserved_right() -> f32 {
    14.0 + 3.0 * 14.0 + 2.0 * 8.0 + 12.0
}

fn boot<'a>(cx: &'a mut TestAppContext) -> (Entity<RiApp>, &'a mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, _inject) = TransportHandle::scripted();
    let (app, cx) =
        cx.add_window_view(|_, cx| RiApp::new_offline(cx, transport, BootstrapConfig::default()));
    (app, cx)
}

fn place(app: &Entity<RiApp>, cx: &mut VisualTestContext, width: f32, drawer_open: bool) {
    cx.simulate_resize(size(px(width), px(900.)));
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.dispatch(ChatAction::SetDrawer { open: drawer_open }, cx);
        });
    });
    cx.run_until_parked();
}

fn left(cx: &mut VisualTestContext, id: &'static str) -> Option<(f32, f32)> {
    cx.debug_bounds(id).map(|bounds| {
        let x = f32::from(bounds.origin.x);
        (x, x + f32::from(bounds.size.width))
    })
}

#[gpui::test]
fn p1_titlebar_controls_clear_the_window_buttons(cx: &mut TestAppContext) {
    let (app, cx) = boot(cx);
    let reserve = reserved_right();
    assert!((reserve - 84.0).abs() < f32::EPSILON);
    let mut saw_closed_menu = false;
    let mut saw_open = [false; 3];
    let mut saw_closed = [false; 3];
    for (index, width) in [480.0_f32, 800.0, 1440.0].into_iter().enumerate() {
        for drawer_open in [true, false] {
            place(&app, cx, width, drawer_open);
            let ids: &[&str] = if drawer_open {
                &[
                    "close-drawer",
                    "previous-session",
                    "new-session",
                    "go-chat",
                    "open-files",
                    "theme",
                    "add-action",
                ]
            } else {
                &[
                    "toggle-drawer",
                    "go-chat",
                    "open-files",
                    "theme",
                    "add-action",
                ]
            };
            let mut boxes = Vec::new();
            for id in ids {
                let Some(span) = left(cx, id) else {
                    continue;
                };
                assert!(
                    span.0 + 0.5 >= reserve,
                    "{id} at width {width} drawer {drawer_open} starts at {}, window buttons reserve {reserve}",
                    span.0
                );
                boxes.push((*id, span));
                if *id == "toggle-drawer" {
                    saw_closed_menu = true;
                }
            }
            assert!(boxes.len() >= 2, "width {width} drawer {drawer_open}");
            for (i, (left_id, left_span)) in boxes.iter().enumerate() {
                for (right_id, right_span) in boxes.iter().skip(i + 1) {
                    let overlap =
                        left_span.0 < right_span.1 - 0.5 && right_span.0 < left_span.1 - 0.5;
                    assert!(
                        !overlap,
                        "{left_id} overlaps {right_id} at width {width} drawer {drawer_open}"
                    );
                }
            }
            if drawer_open {
                saw_open[index] = true;
            } else {
                saw_closed[index] = true;
            }
        }
    }
    assert!(saw_closed_menu);
    assert_eq!(saw_open, [true, true, true]);
    assert_eq!(saw_closed, [true, true, true]);
}
