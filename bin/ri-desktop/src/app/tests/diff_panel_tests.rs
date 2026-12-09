use gpui::{
    Entity, Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext, TouchPhase,
    VisualTestContext, point, px, size,
};
use ri_sdk::tool::ToolPresentation;

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{ChatAction, Message, MessageRole, SessionState, ToolStatus};
use crate::transport::TransportHandle;

const TWO_FILES: &str = "--- a/one.txt\n+++ b/one.txt\n@@ -1,2 +1,3 @@\n keep\n-old\n+new\n+extra\n--- a/two.txt\n+++ b/two.txt\n@@ -1,2 +1,2 @@\n keep\n-\n+   \n";

fn long_diff() -> String {
    let mut diff = String::from("--- a/long.txt\n+++ b/long.txt\n");
    for start in [1, 41, 81] {
        diff.push_str(&format!("@@ -{start},40 +{start},40 @@\n"));
        for line in start..start + 40 {
            diff.push_str(&format!(" plain line {line}\n"));
        }
    }
    diff
}

struct Desktop {
    app: Entity<RiApp>,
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
    (Desktop { app }, cx)
}

fn seed(cx: &mut VisualTestContext, desktop: &Desktop, diff: &str) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.state.active_session_id = Some("s".into());
            let session = app
                .state
                .session_states
                .entry("s".into())
                .or_insert_with(SessionState::default);
            session.messages.push(Message {
                id: "m1".into(),
                role: MessageRole::Tool,
                content: String::new(),
                content_blocks: None,
                tool_calls: None,
                tool_name: Some("write".into()),
                tool_status: Some(ToolStatus::Success),
                tool_args: None,
                tool_result: None,
                tool_presentation: Some(ToolPresentation {
                    file_path: None,
                    content: None,
                    diff: Some(diff.to_string()),
                    operation: None,
                    evidence: None,
                }),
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
            });
            app.state.diff_open = true;
            cx.notify();
        });
    });
    cx.run_until_parked();
}

fn dispatch(cx: &mut VisualTestContext, desktop: &Desktop, action: ChatAction) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| app.dispatch(action, cx));
    });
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

fn drawn_rows(cx: &mut VisualTestContext) -> usize {
    (0..64)
        .take_while(|index| {
            let selector: &'static str = Box::leak(format!("diff-line-{index}").into_boxed_str());
            cx.debug_bounds(selector).is_some()
        })
        .count()
}

#[gpui::test]
fn the_panel_states_the_total_and_a_row_per_file(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, TWO_FILES);

    assert!(mounted(cx, "git-diff"));
    assert!(mounted(cx, "diff-file-0"));
    assert!(mounted(cx, "diff-file-1"));
    assert!(mounted(cx, "diff-hunk-0"));
    assert!(mounted(cx, "wrap-diff"));
    assert!(mounted(cx, "whitespace-diff"));
    assert!(!mounted(cx, "diff-whitespace-note"));

    assert!(mounted(cx, "diff-next-file"));
    let panel = cx.debug_bounds("git-diff").expect("the panel");
    for control in ["wrap-diff", "whitespace-diff"] {
        let bounds = cx.debug_bounds(control).expect(control);
        assert!(
            bounds.origin.x >= panel.origin.x && bounds.right() <= panel.right(),
            "{control} is inside the panel: {:?} in {:?}",
            bounds,
            panel
        );
    }
}

#[gpui::test]
fn folding_a_hunk_keeps_the_selected_file(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, TWO_FILES);

    click(cx, "diff-file-1");
    assert_eq!(
        cx.update(|_, cx| desktop.app.read(cx).state.diff_file_index),
        1
    );
    assert!(mounted(cx, "diff-line-0"));

    click(cx, "diff-hunk-0");
    assert!(mounted(cx, "diff-hunk-folded-0"));
    assert!(
        !mounted(cx, "diff-line-0"),
        "a folded hunk draws none of its rows"
    );
    assert!(mounted(cx, "diff-hunk-0"));
    assert_eq!(
        cx.update(|_, cx| desktop.app.read(cx).state.diff_file_index),
        1,
        "folding is not a selection"
    );
    assert!(cx.update(|_, cx| {
        desktop
            .app
            .read(cx)
            .state
            .collapsed_hunks
            .contains(&("two.txt".to_string(), 0))
    }));

    click(cx, "diff-hunk-0");
    assert!(!mounted(cx, "diff-hunk-folded-0"));
    assert!(mounted(cx, "diff-line-0"));
    assert!(
        cx.update(|_, cx| desktop.app.read(cx).state.collapsed_hunks.is_empty()),
        "unfolding forgets the fold"
    );
}

#[gpui::test]
fn whitespace_mode_hides_blank_changes_and_states_the_count(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, TWO_FILES);
    click(cx, "diff-file-1");

    let before = cx.update(|_, cx| {
        desktop
            .app
            .read(cx)
            .state
            .current_session()
            .and_then(|session| {
                session
                    .messages
                    .iter()
                    .rev()
                    .find_map(|message| message.tool_presentation.as_ref()?.diff.clone())
            })
    });
    assert_eq!(drawn_rows(cx), 3);
    assert!(!mounted(cx, "diff-whitespace-note"));

    click(cx, "whitespace-diff");
    assert_eq!(drawn_rows(cx), 1);
    assert!(mounted(cx, "diff-whitespace-note"));
    assert!(cx.update(|_, cx| desktop.app.read(cx).state.diff_whitespace));

    let after = cx.update(|_, cx| {
        desktop
            .app
            .read(cx)
            .state
            .current_session()
            .and_then(|session| {
                session
                    .messages
                    .iter()
                    .rev()
                    .find_map(|message| message.tool_presentation.as_ref()?.diff.clone())
            })
    });
    assert_eq!(before, after);

    click(cx, "whitespace-diff");
    assert_eq!(drawn_rows(cx), 3);
    assert!(!mounted(cx, "diff-whitespace-note"));
}

#[gpui::test]
fn folding_a_hunk_leaves_the_scroll_position_alone(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, &long_diff());
    let body = cx.debug_bounds("diff-body").expect("the scrolling body");
    cx.simulate_event(ScrollEvent {
        position: body.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-300.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.run_until_parked();
    let first_before = cx
        .debug_bounds("diff-hunk-0")
        .expect("the first hunk's header");
    let last_before = cx
        .debug_bounds("diff-hunk-2")
        .expect("the last hunk's header");

    dispatch(
        cx,
        &desktop,
        ChatAction::ToggleDiffHunk {
            path: "long.txt".into(),
            hunk: 2,
        },
    );
    let first_after = cx
        .debug_bounds("diff-hunk-0")
        .expect("the first header is untouched");
    let last_after = cx
        .debug_bounds("diff-hunk-2")
        .expect("the header stays, folded");
    assert!(
        first_after.origin.y == first_before.origin.y,
        "the panel did not scroll: {:?} -> {:?}",
        first_before.origin.y,
        first_after.origin.y
    );
    assert!(
        last_after.origin.y == last_before.origin.y,
        "the folded header stayed where it was: {:?} -> {:?}",
        last_before.origin.y,
        last_after.origin.y
    );
    assert!(mounted(cx, "diff-hunk-folded-2"));
}
