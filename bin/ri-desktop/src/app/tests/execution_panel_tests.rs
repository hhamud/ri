//! The execution-checklist panel beside the thread is resizeable.
//!
//! Contract: a plan's step titles are readable at the width the reader drags
//! to, and widening it never pushes the transcript out of the window. The
//! panel is docked to the window's right edge, so its left edge is the handle.

use gpui::{
    AppContext, Entity, Modifiers, MouseButton, ScrollDelta, ScrollSource, ScrollEvent, TestAppContext,
    TouchPhase, VisualTestContext, point, px, size,
};
use ri_sdk::execution::{ExecutionPlan, ExecutionStatus, ExecutionStep, StepStatus};
use ri_sdk::protocol::ServerMessage;

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{Message, MessageRole, SessionState, ToolStatus};
use crate::theme::{EXECUTION_PANEL_MAX, EXECUTION_PANEL_MIN, EXECUTION_PANEL_WIDTH};
use crate::transport::{TransportEvent, TransportHandle};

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

fn authenticated(session_id: &str) -> TransportEvent {
    TransportEvent::message(ServerMessage::authenticated_with_thinking(
        session_id,
        "fixture-model",
        "high",
        Some("general".into()),
        true,
    ))
}

/// A session whose latest successful tool result is an execution plan, which
/// is what mounts the checklist.
fn with_plan(desktop: &Desktop, cx: &mut VisualTestContext, step: &str) {
    with_plan_message(desktop, cx, plan_message(step));
}

fn with_plan_message(desktop: &Desktop, cx: &mut VisualTestContext, message: Message) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.state.active_session_id = Some("s".into());
            app.state
                .session_states
                .insert("s".into(), SessionState::default());
            let session = app.state.session_states.get_mut("s").unwrap();
            session.messages.push(message);
            cx.notify();
        });
    });
    cx.run_until_parked();
}

fn plan_message(step: &str) -> Message {
    plan_message_with(&[step])
}

fn plan_message_status(steps: &[&str], status: ExecutionStatus) -> Message {
    let mut message = plan_message_with(steps);
    let mut plan: ExecutionPlan =
        serde_json::from_str(message.tool_result.as_deref().unwrap()).unwrap();
    plan.status = status;
    message.tool_result = Some(serde_json::to_string(&plan).unwrap());
    message
}

fn plan_message_with(steps: &[&str]) -> Message {
    let plan = ExecutionPlan {
        goal: "Ship the resizeable checklist".into(),
        summary: "The panel follows the pointer.".into(),
        status: ExecutionStatus::Working,
        steps: steps
            .iter()
            .map(|title| ExecutionStep {
                title: (*title).into(),
                status: StepStatus::InProgress,
            })
            .collect(),
    };
    Message {
        id: "plan-1".into(),
        role: MessageRole::Tool,
        content: String::new(),
        content_blocks: None,
        tool_calls: None,
        tool_name: Some("execution_plan".into()),
        tool_status: Some(ToolStatus::Success),
        tool_args: None,
        tool_result: Some(serde_json::to_string(&plan).unwrap()),
        tool_presentation: None,
        tool_call_id: Some("call-1".into()),
        reasoning: None,
        timestamp: 0,
        usage: None,
        duration_ms: None,
        model_name: None,
        entry_index: Some(0),
        entry_id: None,
        entry_type: None,
        annotation_notes: None,
        artifact_chip: None,
        mode: None,
    }
}

fn panel_width(app: &Entity<RiApp>, cx: &mut VisualTestContext) -> f32 {
    cx.read_entity(app, |app, _| app.state.execution_panel_width.px())
}

fn boot_with_plan(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
    let (desktop, cx) = boot(cx);
    push(&desktop, cx, authenticated("s"));
    with_plan(
        &desktop,
        cx,
        "A step title long enough to need more room than the default panel allows",
    );
    (desktop, cx)
}

/// A plan mounts the checklist at its design width, with a handle on its left
/// edge and no clipping of the panel's own frame.
#[gpui::test]
fn a_plan_mounts_the_panel_at_its_default_width(cx: &mut TestAppContext) {
    let (desktop, cx) = boot_with_plan(cx);
    assert_eq!(panel_width(&desktop.app, cx), EXECUTION_PANEL_WIDTH);

    let panel = cx
        .debug_bounds("execution-panel")
        .expect("the plan mounts the checklist panel");
    assert_eq!(
        f32::from(panel.size.width),
        EXECUTION_PANEL_WIDTH,
        "the panel is laid out at the width the state holds"
    );
    assert!(
        cx.debug_bounds("execution-resize-handle").is_some(),
        "the panel's left edge is grabbable"
    );
    // The docked panel folds too now. It has the window's height, but a plan
    // that has been read once should still be able to get out of the way.
    assert!(
        cx.debug_bounds("execution-collapse-toggle").is_some(),
        "the docked panel offers the same named fold"
    );
}

/// Below the wide-panel breakpoint the checklist sits above the composer
/// instead. It must use the same centered reading column and rail inset as the
/// input field: the card and the composer share left and right edges.
#[gpui::test]
fn the_checklist_above_the_composer_matches_the_composer_width(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    cx.simulate_resize(size(px(760.), px(900.)));
    cx.run_until_parked();
    push(&desktop, cx, authenticated("s"));
    with_plan(&desktop, cx, "Validate");

    let checklist = cx
        .debug_bounds("execution-checklist")
        .expect("the narrow layout puts the checklist above the composer");
    let composer = cx
        .debug_bounds("composer-field")
        .expect("the composer field is laid out");
    assert!(
        (f32::from(checklist.origin.x) - f32::from(composer.origin.x)).abs() < 0.5,
        "checklist starts at {}, composer at {}",
        checklist.origin.x,
        composer.origin.x
    );
    assert!(
        (f32::from(checklist.size.width) - f32::from(composer.size.width)).abs() < 0.5,
        "checklist is {} wide, composer is {}",
        checklist.size.width,
        composer.size.width
    );
}

/// The card above the composer is a disclosure: folding it leaves one status
/// line, and the transcript gets everything else back. The control opens it
/// again without losing the plan.
#[gpui::test]
fn the_checklist_above_the_composer_collapses_to_its_header(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    cx.simulate_resize(size(px(760.), px(900.)));
    cx.run_until_parked();
    push(&desktop, cx, authenticated("s"));
    with_plan(&desktop, cx, "Validate");

    let expanded = cx
        .debug_bounds("execution-checklist")
        .expect("the narrow layout puts the checklist above the composer");
    let list = cx
        .debug_bounds("execution-steps")
        .expect("an open card lists every step");
    let row = cx.debug_bounds("execution-step-0").expect("the first step");
    assert!(
        (f32::from(list.size.height) - f32::from(row.size.height)).abs() < 0.5
            && list.bottom() == row.bottom(),
        "the card above the composer leaves no blank block under its last step"
    );
    let toggle = cx
        .debug_bounds("execution-collapse-toggle")
        .expect("the in-thread card offers a disclosure");

    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(
        cx.read_entity(&desktop.app, |app, _| {
            app.state
                .current_session()
                .is_some_and(|session| session.execution_checklist_collapsed)
        }),
        "the disclosure folds the card"
    );
    let collapsed = cx
        .debug_bounds("execution-checklist")
        .expect("the folded card is still on screen");
    assert!(
        cx.debug_bounds("execution-steps").is_none()
            && cx.debug_bounds("execution-step-0").is_none(),
        "a folded card hides the goal, summary, steps and footer"
    );
    assert!(
        f32::from(collapsed.size.height) < f32::from(expanded.size.height) / 2.,
        "folding returns most of the card's height to the transcript: {:?} -> {:?}",
        expanded.size.height,
        collapsed.size.height
    );
    let composer = cx.debug_bounds("composer-field").expect("the composer");
    assert!(
        (f32::from(collapsed.origin.x) - f32::from(composer.origin.x)).abs() < 0.5
            && (f32::from(collapsed.size.width) - f32::from(composer.size.width)).abs() < 0.5,
        "the folded card still lines up with the composer"
    );

    let toggle = cx
        .debug_bounds("execution-collapse-toggle")
        .expect("the folded card keeps its control");
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(
        !cx.read_entity(&desktop.app, |app, _| {
            app.state
                .current_session()
                .is_some_and(|session| session.execution_checklist_collapsed)
        }),
        "the same control opens the card again"
    );
    assert!(
        cx.debug_bounds("execution-steps").is_some(),
        "opening restores the plan in place"
    );
}

/// Dragging the left edge left widens the panel and dragging right narrows it,
/// within the bounds the width type enforces.
#[gpui::test]
fn dragging_the_left_edge_resizes_the_panel(cx: &mut TestAppContext) {
    let (desktop, cx) = boot_with_plan(cx);
    let started = panel_width(&desktop.app, cx);

    let handle = cx
        .debug_bounds("execution-resize-handle")
        .expect("the panel has a draggable left edge");
    let grab = handle.center();
    // Hover first: hit testing follows the pointer, and a press only reaches
    // the edge it is actually over.
    cx.simulate_mouse_move(grab, None, Modifiers::default());
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    // Past the drag threshold: the move that starts the drag is spent on
    // starting it, which is also what stops a click from resizing the panel.
    cx.simulate_mouse_move(
        point(grab.x - px(12.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(px(700.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(
        panel_width(&desktop.app, cx) > started,
        "dragging left widens the panel: {} -> {}",
        started,
        panel_width(&desktop.app, cx)
    );

    let widened = panel_width(&desktop.app, cx);
    cx.simulate_mouse_move(
        point(px(1200.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(
        panel_width(&desktop.app, cx) < widened,
        "dragging right narrows it again"
    );

    // Right past the window edge, the panel stops at its minimum rather than
    // vanishing or spilling out of the frame.
    cx.simulate_mouse_move(
        point(px(1430.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert_eq!(panel_width(&desktop.app, cx), EXECUTION_PANEL_MIN);

    // And far left it stops at its maximum, leaving the thread readable.
    cx.simulate_mouse_move(
        point(px(300.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert_eq!(panel_width(&desktop.app, cx), EXECUTION_PANEL_MAX);

    // Released, it keeps the width it reached.
    cx.simulate_mouse_up(grab, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let released = panel_width(&desktop.app, cx);
    cx.run_until_parked();
    assert_eq!(panel_width(&desktop.app, cx), released);
}

/// The panel is hidden when the window is too narrow to hold both it and a
/// readable transcript; its last width comes back with the room.
#[gpui::test]
fn the_panel_returns_at_its_dragged_width(cx: &mut TestAppContext) {
    let (desktop, cx) = boot_with_plan(cx);
    let handle = cx.debug_bounds("execution-resize-handle").unwrap();
    let grab = handle.center();
    cx.simulate_mouse_move(grab, None, Modifiers::default());
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(grab.x - px(12.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(px(900.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_up(grab, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let dragged = panel_width(&desktop.app, cx);
    assert!(dragged > EXECUTION_PANEL_WIDTH);

    cx.simulate_resize(size(px(700.), px(900.)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("execution-panel").is_none(),
        "a narrow window shows the thread, not a squeezed panel"
    );

    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    assert_eq!(panel_width(&desktop.app, cx), dragged);
    assert!(cx.debug_bounds("execution-panel").is_some());
}

/// A title longer than the panel is wrapped, not clipped: the row grows with
/// every line, and neither the row nor the title spills past the panel.
#[gpui::test]
fn a_long_step_title_wraps_inside_the_panel(cx: &mut TestAppContext) {
    let (_desktop, cx) = boot_with_plan(cx);
    let panel = cx.debug_bounds("execution-panel").expect("the panel");
    let row = cx
        .debug_bounds("execution-step-0")
        .expect("the step row is laid out");
    let title = cx
        .debug_bounds("execution-step-title-0")
        .expect("the step title is laid out");

    assert!(
        f32::from(title.size.height) > 16.,
        "a long title takes more than one line: {:?}",
        title.size
    );
    let grown = f32::from(row.size.height) - f32::from(title.size.height);
    assert!(
        (grown - 16.).abs() < 0.5,
        "the row grows by its padding around every wrapped line, got {grown}"
    );
    assert!(
        row.right() <= panel.right() && title.right() <= panel.right(),
        "wrapped text stays inside the panel: row {}..{}, title {}..{}, panel ends {}",
        row.left(),
        row.right(),
        title.left(),
        title.right(),
        panel.right()
    );
}

/// A title that fits keeps the single-line row height. A short plan sizes the
/// list to its last row, so the docked card does not leave a blank block.
#[gpui::test]
fn short_rows_keep_their_height_and_the_list_hugs_a_short_plan(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    push(&desktop, cx, authenticated("s"));
    with_plan(&desktop, cx, "Validate");
    let row = cx.debug_bounds("execution-step-0").expect("one row");
    let height = f32::from(row.size.height);
    assert!(
        (height - 32.).abs() < 0.5,
        "one line of text plus its padding is the row height, got {height}"
    );
    let list = cx.debug_bounds("execution-steps").expect("the list");
    assert!(
        (f32::from(list.size.height) - height).abs() < 0.5 && list.bottom() == row.bottom(),
        "a one-step plan sizes the list to its last row instead of leaving a blank block: list {:?}, row {:?}",
        list.size,
        row.size
    );

    let four: Vec<&str> = (0..4).map(|_| "Validate").collect();
    with_plan_message(&desktop, cx, plan_message_with(&four));
    let list = cx.debug_bounds("execution-steps").expect("the list");
    assert!(
        (f32::from(list.size.height) - height * 4.).abs() < 0.5,
        "the list grows row by row instead of keeping a fixed frame, got {:?}",
        list.size.height
    );
    let panel = cx.debug_bounds("execution-panel").expect("the panel");
    let card = cx.debug_bounds("execution-checklist").expect("the card");
    assert!(
        card.bottom() < panel.bottom(),
        "a short plan leaves the card content-sized instead of filling the panel: card ends {:?}, panel ends {:?}",
        card.bottom(),
        panel.bottom()
    );
}

/// Docked, the panel itself is the scrollport: the whole card - header, goal,
/// summary, steps and footer - scrolls together. The step list is not a scroll
/// region of its own.
#[gpui::test]
fn the_docked_panel_scrolls_the_whole_card(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    push(&desktop, cx, authenticated("s"));
    let many: Vec<&str> = (0..40).map(|_| "Validate").collect();
    with_plan_message(&desktop, cx, plan_message_with(&many));

    let panel = cx.debug_bounds("execution-panel").expect("the panel");
    let card = cx.debug_bounds("execution-checklist").expect("the card");
    let list = cx.debug_bounds("execution-steps").expect("the list");
    assert!(
        card.bottom() > panel.bottom(),
        "a tall plan makes the whole card taller than the panel, so the panel \
         has something to scroll: card {:?}..{:?}, panel {:?}..{:?}",
        card.top(),
        card.bottom(),
        panel.top(),
        panel.bottom()
    );
    assert!(
        (f32::from(list.size.height) - 32. * many.len() as f32).abs() < 1.,
        "the step list keeps every row at its natural height instead of \
         becoming its own scroll region: {:?} for {} rows",
        list.size.height,
        many.len()
    );
    let row = cx.debug_bounds("execution-step-0").expect("a row");
    assert!(
        (f32::from(row.size.height) - 32.).abs() < 0.5,
        "rows are not squeezed to fit the panel, got {:?}",
        row.size.height
    );

    // A wheel gesture over the panel moves the whole card, not just the rows.
    let before = cx.debug_bounds("execution-checklist").expect("the card");
    cx.simulate_event(ScrollEvent {
        position: panel.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-200.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.run_until_parked();
    let after = cx.debug_bounds("execution-checklist").expect("the card");
    assert!(
        after.top() < before.top() - px(100.),
        "the whole card scrolls: top {:?} -> {:?}",
        before.top(),
        after.top()
    );
}

/// The docked panel's scroll range follows a window resize: the content keeps
/// its height, the panel gets shorter, and scrolling to the end still lands the
/// card's bottom inset on the new bottom edge.
#[gpui::test]
fn the_docked_panel_scroll_range_follows_a_height_resize(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    push(&desktop, cx, authenticated("s"));
    let many: Vec<&str> = (0..40).map(|_| "Validate").collect();
    with_plan_message(&desktop, cx, plan_message_with(&many));

    let panel = cx.debug_bounds("execution-panel").expect("the panel");
    let card = cx.debug_bounds("execution-checklist").expect("the card");
    assert_eq!(f32::from(panel.bottom()), 900.);
    let content_height = f32::from(card.size.height);

    cx.simulate_resize(size(px(1440.), px(600.)));
    cx.run_until_parked();

    let panel = cx.debug_bounds("execution-panel").expect("the panel");
    let card = cx.debug_bounds("execution-checklist").expect("the card");
    assert_eq!(f32::from(panel.bottom()), 600.);
    assert!(
        (f32::from(card.size.height) - content_height).abs() < 1.,
        "a height resize does not reflow the card: {} -> {}",
        content_height,
        f32::from(card.size.height)
    );

    // Scroll past the end; the panel clamps, and the card's bottom inset is
    // what meets the bottom edge.
    cx.simulate_event(ScrollEvent {
        position: panel.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-5000.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.run_until_parked();
    let card = cx.debug_bounds("execution-checklist").expect("the card");
    assert!(
        (f32::from(card.bottom()) - (f32::from(panel.bottom()) - 8.)).abs() < 1.,
        "at the end of the shorter panel the card's bottom inset sits on the \
         bottom edge: card ends {:?}, panel ends {:?}",
        card.bottom(),
        panel.bottom()
    );
}

/// The card above the composer is not docked against the window's bottom, so
/// it keeps the fixed cap that leaves the transcript room.
#[gpui::test]
fn the_in_thread_checklist_keeps_its_scroll_cap(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    cx.simulate_resize(size(px(760.), px(900.)));
    cx.run_until_parked();
    push(&desktop, cx, authenticated("s"));
    let many: Vec<&str> = (0..40).map(|_| "Validate").collect();
    with_plan_message(&desktop, cx, plan_message_with(&many));

    let list = cx.debug_bounds("execution-steps").expect("the list");
    assert_eq!(
        f32::from(list.size.height),
        240.,
        "the in-thread card still scrolls at its fixed cap"
    );
}

/// A plan that turns Blocked reopens a folded checklist, and says why: folding
/// hides detail, never a request for the reader.
#[gpui::test]
fn a_blocked_plan_reopens_a_folded_checklist(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    cx.simulate_resize(size(px(760.), px(900.)));
    cx.run_until_parked();
    push(&desktop, cx, authenticated("s"));
    with_plan(&desktop, cx, "Validate");

    let toggle = cx
        .debug_bounds("execution-collapse-toggle")
        .expect("the card offers its named fold");
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("execution-steps").is_none(),
        "the fold hides the steps"
    );

    // Append the new plan to the session rather than resetting it: this test is
    // about a fold that survives, so the session must survive too.
    let blocked = plan_message_status(&["Answer the question"], ExecutionStatus::Blocked);
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            if let Some(session) = app.state.session_states.get_mut("s") {
                session.messages.push(blocked);
            }
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("execution-steps").is_some(),
        "a blocked plan opens the card again"
    );
    assert!(
        cx.read_entity(&desktop.app, |app, _| {
            app.state
                .current_session()
                .is_some_and(|session| session.execution_checklist_collapsed)
        }),
        "the reader's fold is remembered; the rule is what opened the card"
    );
}

/// The fold belongs to the session it was set in. Folding one session must not
/// fold the next one.
#[gpui::test]
fn the_fold_is_remembered_per_session(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    cx.simulate_resize(size(px(760.), px(900.)));
    cx.run_until_parked();
    push(&desktop, cx, authenticated("s"));
    with_plan(&desktop, cx, "Validate");

    let toggle = cx
        .debug_bounds("execution-collapse-toggle")
        .expect("the card offers its named fold");
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.run_until_parked();

    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            let mut other = SessionState::default();
            other.messages.push(plan_message("Another plan"));
            app.state.session_states.insert("other".into(), other);
            app.state.active_session_id = Some("other".into());
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("execution-steps").is_some(),
        "a second session's checklist starts open"
    );
    assert!(
        !cx.read_entity(&desktop.app, |app, _| {
            app.state
                .current_session()
                .is_some_and(|session| session.execution_checklist_collapsed)
        }),
        "the first session's fold did not follow the reader here"
    );
}
