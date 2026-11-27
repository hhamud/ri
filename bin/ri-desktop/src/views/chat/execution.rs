//! Live checklist reconstructed from successful, persisted execution_plan results.
use super::*;
use ri_sdk::execution::{ExecutionPlan, ExecutionStatus, StepStatus};

/// Tallest the in-thread card's step list grows before it starts scrolling.
///
/// Only the in-thread card caps its list. The docked panel scrolls as a whole,
/// so its rows keep their natural height and no inner cap applies.
const EXECUTION_STEPS_MAX_HEIGHT: f32 = 240.;

pub fn has_execution_plan(session: Option<&SessionState>) -> bool {
    session.and_then(latest_plan).is_some()
}

pub fn latest_plan(session: &SessionState) -> Option<ExecutionPlan> {
    session
        .messages
        .iter()
        .rev()
        .filter(|m| {
            m.tool_name.as_deref() == Some("execution_plan")
                && m.tool_status == Some(ToolStatus::Success)
        })
        .find_map(|m| {
            let plan: ExecutionPlan = serde_json::from_str(m.tool_result.as_deref()?).ok()?;
            plan.validate().ok()?;
            Some(plan)
        })
}

/// The checklist panel's left edge: drag it and the panel widens or narrows.
///
/// The handle only reports the drag — the position of the pointer decides the
/// width — so it holds no state of its own and the panel follows the pointer
/// from the first move, however wide it already was.
pub fn execution_panel_resize_handle(
    theme: Theme,
    on_drag_move: impl Fn(&gpui::DragMoveEvent<()>, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .id("execution-resize-handle")
        .debug_selector(|| "execution-resize-handle".into())
        .w(px(EXECUTION_PANEL_RESIZE_HANDLE))
        .h_full()
        .flex_shrink_0()
        .cursor(CursorStyle::ResizeLeftRight)
        // The panel keeps its own hairline seam; the hit area only lights up
        // when the reader is about to grab it.
        .hover(move |el| el.bg(theme.info))
        .on_drag((), |_, _, _, cx| cx.new(|_| ExecutionResizeGhost))
        .on_drag_move(on_drag_move)
}

/// There is nothing to show under the pointer while the edge is dragged: the
/// panel itself is what moves.
struct ExecutionResizeGhost;

impl Render for ExecutionResizeGhost {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

pub fn execution_checklist(
    theme: Theme,
    session: Option<&SessionState>,
    on_pause: ClickHandler,
    on_resume: ClickHandler,
    width_px: Option<f32>,
    collapsed: bool,
    on_toggle: Option<ClickHandler>,
) -> AnyElement {
    let plan = session.and_then(latest_plan);
    execution_checklist_with_plan(
        theme,
        session,
        plan.as_ref(),
        on_pause,
        on_resume,
        width_px,
        collapsed,
        on_toggle,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn execution_checklist_with_plan(
    theme: Theme,
    session: Option<&SessionState>,
    plan: Option<&ExecutionPlan>,
    on_pause: ClickHandler,
    on_resume: ClickHandler,
    // `Some` when the card sits above the composer: it is then laid out in
    // the reading column, level with the message body. `None` docks it in the
    // side panel, where it keeps its own inset.
    width_px: Option<f32>,
    // Only the in-thread card folds. `Some` is the disclosure handler; the
    // docked panel passes `None` and always renders in full.
    collapsed: bool,
    on_toggle: Option<ClickHandler>,
) -> AnyElement {
    let (Some(session), Some(plan)) = (session, plan) else {
        return div().into_any_element();
    };
    let done = plan
        .steps
        .iter()
        .filter(|s| s.status == StepStatus::Complete)
        .count();
    let working = plan.status == ExecutionStatus::Working;
    let step_count = plan.steps.len();
    let label = match plan.status {
        ExecutionStatus::Clarifying => "Needs your input · answer in the composer",
        ExecutionStatus::Blocked => "Blocked · respond in the composer",
        ExecutionStatus::Complete => "Complete",
        ExecutionStatus::Working if session.is_processing => "Working",
        ExecutionStatus::Working => "Paused / unfinished",
    };
    // A fold is a reading preference. A plan that asks the reader for something
    // is not: those two statuses open the card whatever was folded, and the
    // reason is drawn under the header so it is clear why space came back.
    let asks_for_reader = matches!(
        plan.status,
        ExecutionStatus::Blocked | ExecutionStatus::Clarifying
    );
    let can_fold = on_toggle.is_some();
    let folded = collapsed && can_fold && !asks_for_reader;
    let reopened = collapsed && can_fold && asks_for_reader;
    let progress = div()
        .h(px(3.))
        .w_full()
        .flex_shrink_0()
        .bg(theme.subtle)
        .rounded(px(2.))
        .child(
            div()
                .h_full()
                .w(relative(if plan.steps.is_empty() {
                    0.
                } else {
                    done as f32 / plan.steps.len() as f32
                }))
                .bg(theme.brand),
        );
    let bar = |theme: Theme, done: usize, total: usize| {
        div()
            .h(px(3.))
            .flex_shrink_0()
            .bg(theme.subtle)
            .rounded(px(2.))
            .child(
                div()
                    .h_full()
                    .w(relative(if total == 0 {
                        0.
                    } else {
                        done as f32 / total as f32
                    }))
                    .bg(theme.brand),
            )
    };
    let goal = div()
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .flex_shrink_0()
        .child(plan.goal.clone());
    let summary = div()
        .text_size(px(12.))
        .text_color(theme.muted_foreground)
        .flex_shrink_0()
        .child(plan.summary.clone());
    // Wrapped rows, so a long title reads in full instead of trailing off
    // in an ellipsis: the row grows with the title and the list scrolls.
    let docked = width_px.is_none();
    let steps = {
        let steps = &plan.steps;
        div()
            .id("execution-steps")
            .debug_selector(|| "execution-steps".into())
            .w_full()
            .flex()
            .flex_col()
            .text_size(px(12.))
            .line_height(px(16.))
            // The docked panel scrolls the whole card - header, goal, summary,
            // steps and footer together - so its rows keep their natural
            // height and never become a scroll region of their own. The
            // in-thread card has no surrounding scroll container, so it caps
            // its list instead and leaves the transcript its room.
            .when(docked, |el| el.flex_shrink_0())
            .when(!docked, |el| {
                el.overflow_y_scroll()
                    .max_h(px(EXECUTION_STEPS_MAX_HEIGHT))
                    .pb(px(6.))
                    .flex_shrink_0()
            })
            .children(steps.iter().enumerate().map(|(i, step)| {
                let (mark, color) = match step.status {
                    StepStatus::Complete => ("✓", theme.success),
                    StepStatus::InProgress => ("◉", theme.brand),
                    StepStatus::Pending => ("○", theme.muted_foreground),
                };
                div()
                    .id(("execution-step", i))
                    .debug_selector(move || format!("execution-step-{i}"))
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    // The mark hangs off the first line of the title, not
                    // the middle of a wrapped block.
                    .items_start()
                    .gap(px(9.))
                    // A single line plus its padding is the old 32px row,
                    // so one-line plans keep the density they had.
                    .py(px(8.))
                    .child(div().flex_shrink_0().text_color(color).child(mark))
                    .child(
                        div()
                            .debug_selector(move || format!("execution-step-title-{i}"))
                            .flex_1()
                            .min_w_0()
                            .child(step.title.clone()),
                    )
            }))
    };
    let footer = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .flex_shrink_0()
        .child(
            div()
                .text_size(px(10.))
                .text_color(theme.faint)
                .child("Session checklist · workspace todos unchanged"),
        )
        .when(working && session.is_processing, |el| {
            el.child(
                div()
                    .id("execution-pause")
                    .cursor_pointer()
                    .px(px(10.))
                    .py(px(5.))
                    .border_1()
                    .border_color(theme.border)
                    .rounded(px(4.))
                    .text_size(px(12.))
                    .on_click(move |e, w, cx| on_pause(e, w, cx))
                    .child("Pause work"),
            )
        })
        .when(working && !session.is_processing, |el| {
            el.child(
                div()
                    .id("execution-resume")
                    .cursor_pointer()
                    .px(px(10.))
                    .py(px(5.))
                    .border_1()
                    .border_color(theme.border)
                    .rounded(px(4.))
                    .text_size(px(12.))
                    .on_click(move |e, w, cx| on_resume(e, w, cx))
                    .child("Resume work"),
            )
        });
    let toggle = on_toggle.clone().map(|on_toggle| {
        let label = if folded {
            "Show checklist"
        } else {
            "Hide checklist"
        };
        div()
            .id("execution-collapse-toggle")
            .debug_selector(|| "execution-collapse-toggle".into())
            .role(Role::Button)
            .aria_label(label)
            .focusable()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(6.))
            .py(px(3.))
            .rounded(px(4.))
            .cursor_pointer()
            .font_family(FONT_SANS)
            .text_size(px(11.))
            .text_color(theme.muted_foreground)
            .hover(|style| style.bg(theme.accent).text_color(theme.foreground))
            .on_click(move |e, w, cx| on_toggle(e, w, cx))
            .child(label)
            .child(
                icon_at(
                    if folded {
                        Icon::ChevronRight
                    } else {
                        Icon::ChevronDown
                    },
                    ICON_XS,
                )
                .text_color(theme.muted_foreground),
            )
            // The key is visible, not only in a tooltip: a tooltip is a hover
            // away, and the point of this control is that it explains itself.
            .child(
                div()
                    .px(px(3.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(theme.border)
                    .font_family(FONT_MONO)
                    .text_size(px(9.))
                    .text_color(theme.faint)
                    .child("⌥C"),
            )
    });
    let counter = div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .font_family(FONT_SANS)
        .text_size(px(11.))
        .text_color(theme.muted_foreground)
        .child(if folded {
            format!("{done} of {step_count}")
        } else if docked {
            format!("{done}/{step_count}")
        } else {
            format!("{done} of {step_count} steps complete")
        });
    let mut header = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .flex_shrink_0()
        .child(
            div()
                .flex_shrink_0()
                .font_family(FONT_MONO)
                .text_size(px(10.))
                .text_color(theme.brand)
                .child(label),
        );
    if folded {
        // One row: status, count, hairline, button. The steps come back when the
        // reader asks for them, and the progress stays visible either way.
        header = header
            .child(counter)
            .child(div().flex_1().min_w_0().child(bar(theme, done, step_count)));
    } else {
        header = header.child(div().flex_1().min_w_0()).child(counter);
    }
    if let Some(toggle) = toggle {
        header = header.child(toggle);
    }
    let card = div()
        .id("execution-checklist")
        .debug_selector(|| "execution-checklist".into())
        .w_full()
        // The in-thread card keeps its inset in the transcript. Docked, the
        // wrapper below owns the inset and the panel owns scrolling, so the
        // card is as tall as its content rather than capped to the panel.
        .when(!docked, |el| el.my(px(8.)))
        .when(docked, |el| el.flex_shrink_0())
        .when(folded, |el| el.px(px(8.)).py(px(4.)))
        .when(!folded, |el| el.p(px(14.)))
        .bg(theme.card)
        .border_1()
        .border_color(theme.border)
        .rounded(px(theme.radius_px))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(header)
        // A folded card is one row: the hairline rode into the header above.
        .when(!folded, |el| {
            el.child(progress).child(goal).child(summary).child(steps)
        })
        // Why the space came back, when the plan is the reason.
        .when(reopened, |el| {
            el.child(
                div()
                    .font_family(FONT_SANS)
                    .text_size(px(10.))
                    .text_color(theme.warning)
                    .child("Opened: the plan is waiting on you, so it cannot stay folded."),
            )
        })
        .when(!folded, |el| el.child(footer));
    match width_px {
        Some(width_px) => reading_column(width_px, card),
        // The panel is the scrollport: the wrapper and card are content-sized,
        // and the insets are part of the scrolled content. The whole card
        // therefore moves together instead of pinning its header and footer.
        None => div()
            .w_full()
            .px(px(24.))
            .py(px(8.))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(card)
            .into_any_element(),
    }
}

/// Place the checklist on the same centered reading frame as the transcript
/// and the composer, offset by the turn rail so its edges line up with the
/// message body and the input field rather than the full pane width.
fn reading_column(width_px: f32, card: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .px(px(column_side(width_px)))
        .flex()
        .flex_row()
        .justify_center()
        .child(
            div()
                .w_full()
                .max_w(px(READING_PX))
                .flex()
                .flex_row()
                .child(
                    div()
                        .w(px(turn_metrics(width_px).composer_inset))
                        .flex_shrink_0(),
                )
                .child(div().flex_1().min_w_0().child(card)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_updates_and_history_replay_produce_the_same_plan() {
        use crate::state::{ChatAction, reduce_session};
        let plan = r#"{"goal":"Search","summary":"Tests passed","status":"complete","steps":[{"title":"Validate","status":"complete"}]}"#;
        let call = ri_sdk::protocol::ToolCallInfo {
            id: "plan-1".into(),
            name: "execution_plan".into(),
            arguments: plan.into(),
        };
        let live = reduce_session(
            SessionState::default(),
            &ChatAction::ToolCall {
                session_id: "s".into(),
                call_id: call.id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            },
        );
        assert!(
            latest_plan(&live).is_none(),
            "do not render optimistic completion"
        );
        let live = reduce_session(
            live,
            &ChatAction::ToolResult {
                session_id: "s".into(),
                call_id: call.id.clone(),
                output: plan.into(),
                success: true,
                presentation: None,
            },
        );
        let history = reduce_session(
            SessionState::default(),
            &ChatAction::AddHistoryEntry {
                session_id: "s".into(),
                role: "assistant".into(),
                content: String::new(),
                tool_calls: Some(vec![call.clone()]),
                tool_call_id: None,
                reasoning: None,
                tool_presentation: None,
                tool_success: None,
                entry_index: Some(0),
                created_at: None,
            },
        );
        let history = reduce_session(
            history,
            &ChatAction::AddHistoryEntry {
                session_id: "s".into(),
                role: "tool".into(),
                content: plan.into(),
                tool_calls: None,
                tool_call_id: Some(call.id),
                reasoning: None,
                tool_presentation: None,
                tool_success: Some(true),
                entry_index: Some(1),
                created_at: None,
            },
        );
        assert_eq!(latest_plan(&live), latest_plan(&history));
        assert_eq!(
            latest_plan(&history).unwrap().status,
            ExecutionStatus::Complete
        );
        assert!(
            latest_plan(&SessionState::default()).is_none(),
            "session isolation"
        );
    }

    #[test]
    fn ignores_uncommitted_and_failed_progress() {
        let mut session = SessionState::default();
        assert!(latest_plan(&session).is_none());
        let plan = r#"{"goal":"Search","summary":"Building","status":"working","steps":[{"title":"Test","status":"pending"}]}"#;
        let message = Message {
            tool_name: Some("execution_plan".into()),
            tool_status: Some(ToolStatus::Success),
            tool_result: Some(plan.into()),
            ..super::super::streaming_message(&SessionState {
                stream_buffer: "stub".into(),
                ..SessionState::default()
            })
            .unwrap()
        };
        session.messages.push(message.clone());
        assert_eq!(
            latest_plan(&session).unwrap().status,
            ExecutionStatus::Working
        );
        let mut failed = message;
        failed.tool_status = Some(ToolStatus::Error);
        failed.tool_result = Some("bad json".into());
        session.messages.push(failed);
        assert!(latest_plan(&session).is_some());
    }
}
