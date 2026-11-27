//! Queued prompts above the composer and the attachment chips inside it.

use crate::callbacks::{ClickHandler, QuedMoveHandler, StrHandler};

use gpui::{
    App, ClickEvent, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::queued_arrow;
use crate::skills::Skill;
use crate::state::QueuedPrompt;
use crate::theme::{FONT_MONO, FONT_SANS, Theme};
use crate::views::chat::truncate;

/// The qued prompts above the composer. Each row carries a `Steer` control on
/// its right: it promotes that prompt out of the queue and into the running
/// answer instead of waiting for the current turn to finish.
pub(super) fn queued_prompts(
    theme: Theme,
    queued: Vec<QueuedPrompt>,
    on_ster: StrHandler,
    on_remove: StrHandler,
    on_move: QuedMoveHandler,
) -> impl IntoElement {
    let count = queued.len();
    let last = count.saturating_sub(1);
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .mb(px(8.))
        // The count is the queue's own state, so it is stated once, above it.
        .child(
            div()
                .id("qued-head")
                .debug_selector(|| "qued-head".into())
                .flex()
                .items_center()
                .gap(px(6.))
                .font_family(FONT_SANS)
                .text_size(px(10.))
                .text_color(theme.muted_foreground)
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Queued · {count}")),
                )
                .child(div().child("↑↓ reorder · × remove")),
        )
        .children(queued.into_iter().enumerate().map(move |(index, qp)| {
            let ster = on_ster.clone();
            let remove = on_remove.clone();
            let up = on_move.clone();
            let down = on_move.clone();
            let ster_id = qp.id.clone();
            let remove_id = qp.id.clone();
            let up_id = qp.id.clone();
            let down_id = qp.id.clone();
            let selector = format!("ster-{}", qp.id);
            let remove_selector = format!("remove-qued-{}", qp.id);
            let up_selector = format!("qued-up-{}", qp.id);
            let down_selector = format!("qued-down-{}", qp.id);
            div()
                .id(qp.id.clone())
                .bg(theme.prompt)
                .border_l_2()
                .border_color(theme.brand)
                .px(px(9.))
                .py(px(5.))
                .flex()
                .items_center()
                .gap(px(7.))
                .font_family(FONT_SANS)
                .text_size(px(11.))
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(FONT_MONO)
                        .text_size(px(10.))
                        .text_color(theme.muted_foreground)
                        .child(format!("{}", index + 1)),
                )
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(if index == 0 { "Queued next" } else { "Queued" }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "{} {}",
                            queued_arrow(&qp.mode),
                            truncate(&qp.content, 80)
                        )),
                )
                // Order is the point of a queue, so reordering is a control and
                // not a gesture: no drag, no hover-only affordance.
                .child(qued_control(
                    theme,
                    up_selector,
                    "↑",
                    "Move earlier",
                    index == 0,
                    move |event, window, cx| up(up_id.clone(), -1, event, window, cx),
                ))
                .child(qued_control(
                    theme,
                    down_selector,
                    "↓",
                    "Move later",
                    index == last,
                    move |event, window, cx| down(down_id.clone(), 1, event, window, cx),
                ))
                .child(qued_control(
                    theme,
                    remove_selector,
                    "×",
                    "Remove from the queue",
                    false,
                    move |event, window, cx| {
                        remove(remove_id.clone(), event, window, cx);
                    },
                ))
                .child(
                    div()
                        .id(selector.clone())
                        .debug_selector(move || selector)
                        .flex_shrink_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.brand)
                        .underline()
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.foreground))
                        .on_click(move |event, window, cx| ster(ster_id.clone(), event, window, cx))
                        .child("Steer"),
                )
        }))
}

/// One queue control. Disabled at the ends of the list rather than removed, so
/// the row does not reflow as prompts move.
fn qued_control(
    theme: Theme,
    id: String,
    glyph: &'static str,
    label: &'static str,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id.clone())
        .debug_selector(move || id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .px(px(4.))
        .rounded(px(3.))
        .flex_shrink_0()
        .text_color(if disabled {
            theme.border
        } else {
            theme.muted_foreground
        })
        .cursor_pointer()
        .hover(|style| style.bg(theme.accent).text_color(theme.foreground))
        .on_click(move |event, window, cx| {
            if disabled {
                return;
            }
            on_click(event, window, cx);
        })
        .child(glyph)
}

pub(super) fn attachment_row(
    theme: Theme,
    attachments: &[(String, String)],
    on_remove: StrHandler,
) -> impl IntoElement {
    div()
        .px(px(10.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(attachments.iter().map(|(name, _)| {
            let remove = on_remove.clone();
            let chip_name = name.clone();
            div()
                .id(format!("att-{name}"))
                .px(px(8.))
                .py(px(6.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.card)
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .font_family(FONT_MONO)
                        .text_size(px(11.))
                        .child(name.clone()),
                )
                .child(
                    div()
                        .id(format!("rm-att-{name}"))
                        .px(px(4.))
                        .font_family(FONT_SANS)
                        .text_size(px(14.))
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .on_click(move |event, window, cx| {
                            remove(chip_name.clone(), event, window, cx)
                        })
                        .child("×"),
                )
        }))
}

/// The skill staged for the next prompt. It sits inside the composer because it
/// is part of what will be sent, not an attachment to the window.
pub(super) fn selected_skill_chip(
    theme: Theme,
    skill: &Skill,
    on_clear: ClickHandler,
) -> impl IntoElement {
    div()
        .id("selected-skill")
        .debug_selector(|| "selected-skill".into())
        .mx(px(10.))
        .mt(px(8.))
        .px(px(8.))
        .py(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .flex()
        .items_center()
        .gap(px(7.))
        .child(
            div()
                .flex_shrink_0()
                .font_family(FONT_SANS)
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.brand)
                .child("SKILL"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(FONT_MONO)
                .text_size(px(11.))
                .text_color(theme.foreground)
                .child(skill.name.clone()),
        )
        .child(
            div()
                .id("clear-skill")
                .debug_selector(|| "clear-skill".into())
                .px(px(4.))
                .font_family(FONT_SANS)
                .text_size(px(14.))
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.foreground))
                .on_click(move |event, window, cx| on_clear(event, window, cx))
                .child("×"),
        )
}
