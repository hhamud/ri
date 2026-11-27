use super::*;
use crate::components::spinner;

/// The running ring's diameter, matching the 12px chrome of the bar.
const SPINNER_PX: f32 = 12.0;

/// The bar's summary. A tool head already carries its run. An aside that
/// opens the log does not, so the turn's later calls fill `work_summary`.
pub(in crate::views::chat) fn work_headline_for(row: &RowState, tool: bool) -> String {
    let summary = row
        .run
        .as_ref()
        .map(|run| run.summary)
        .filter(|summary| summary.actions > 0)
        .unwrap_or(row.work_summary);
    if summary.actions == 0 {
        if tool {
            "1 action".to_string()
        } else {
            String::new()
        }
    } else {
        work_headline(&summary)
    }
}

pub(in crate::views::chat) fn work_duration_for(row: &RowState) -> String {
    if row.metrics.gutter <= 14. {
        return String::new();
    }
    if row.place.live {
        return "live".to_string();
    }
    let ms = row
        .run
        .as_ref()
        .map(|run| run.summary.ms)
        .filter(|ms| *ms > 0)
        .unwrap_or(row.work_summary.ms);
    if ms == 0 {
        String::new()
    } else {
        format_work_duration(ms)
    }
}

/// The closed bar names the actions and, when the model left a thought, a
/// one-line preview. It never invents a "Thinking" label for a turn that has
/// neither.
pub fn work_bar_summary(actions: &str, reasoning: Option<&str>) -> String {
    let actions = if actions == "Thinking" { "" } else { actions };
    let preview = reasoning
        .map(reasoning_preview)
        .filter(|text| !text.is_empty());
    match (actions.is_empty(), preview) {
        (false, Some(preview)) => format!("{actions} · {preview}"),
        (true, Some(preview)) => preview,
        (false, None) => actions.to_string(),
        (true, None) => String::new(),
    }
}

/// The thinking step is part of the work log, drawn in its own place rather
/// than hoisted to the head: a thought that followed a tool call must appear
/// after it. Any row that produced a thought draws one while the log is open.
pub fn show_thinking_body(work_open: bool, has_thought: bool) -> bool {
    work_open && has_thought
}

/// The virtual row is the tail of a log that is still going. The stored row
/// must give that up, or both rows pad the bottom of the open log.
pub fn release_stream_tail(mut place: TurnPlace) -> TurnPlace {
    if place.work_head || place.work_tail {
        place.work_tail = false;
    }
    place
}

/// Where the in-progress row sits in the turn.
///
/// A plain answer is not work. The row heads a log only when this turn has no
/// log yet and the model is actually writing a thought.
pub fn streaming_place(prev: TurnPlace, has_reasoning: bool) -> TurnPlace {
    let in_turn = prev.number > 0;
    let continues = in_turn && (prev.work_head || prev.work_tail);
    TurnPlace {
        number: prev.number,
        opens: false,
        work_head: in_turn && !continues && has_reasoning,
        work_tail: in_turn && (continues || has_reasoning),
        forced: false,
        live: in_turn,
        narration: false,
    }
}

pub(in crate::views::chat) fn work_headline(summary: &RunSummary) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(48);
    let _ = write!(
        out,
        "{} action{}",
        summary.actions,
        if summary.actions == 1 { "" } else { "s" }
    );
    if summary.files > 0 {
        let _ = write!(
            out,
            " · {} file{} changed",
            summary.files,
            if summary.files == 1 { "" } else { "s" }
        );
    }
    if summary.added > 0 || summary.removed > 0 {
        let _ = write!(out, " · +{} −{}", summary.added, summary.removed);
    }
    out
}

/// `running` spins a ring before the duration while a tool call in this turn is
/// still in flight. It is separate from `live`, which is the model writing, and
/// from `error`, which is a call that finished badly.
/// What the collapsed work log bar says: its element id, one-line summary and
/// elapsed time.
pub(in crate::views::chat) struct WorklogHead {
    pub(in crate::views::chat) key: String,
    pub(in crate::views::chat) summary: String,
    pub(in crate::views::chat) duration: String,
}

pub(in crate::views::chat) fn worklog_bar(
    theme: Theme,
    head: WorklogHead,
    live: bool,
    error: bool,
    running: bool,
    open: bool,
    on_toggle: MessageAction,
) -> impl IntoElement {
    let WorklogHead {
        key,
        summary,
        duration,
    } = head;
    let summary_color = if error {
        theme.destructive
    } else if live {
        theme.brand
    } else {
        theme.muted_foreground
    };
    div()
        .id(format!("work-{key}"))
        .w_full()
        .mt(px(9.))
        .mb(px(if open { 0. } else { 24. }))
        .border_b_1()
        .border_color(theme.border)
        .cursor_pointer()
        .on_click({
            let key = key.clone();
            move |event, window, cx| on_toggle(key.clone(), event, window, cx)
        })
        .child(
            div()
                .h(px(34.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    icon_at(
                        if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        ICON_XS,
                    )
                    .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.))
                        .text_color(theme.foreground)
                        .child("Work log"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family(FONT_SANS)
                        .text_size(px(12.))
                        .text_color(summary_color)
                        .child(summary),
                )
                .when(running, |el| {
                    el.child(spinner(theme, format!("work-spinner-{key}"), SPINNER_PX))
                })
                .when(!duration.is_empty(), |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .text_size(px(10.))
                            .text_color(if live {
                                theme.brand
                            } else {
                                theme.muted_foreground
                            })
                            .child(duration),
                    )
                }),
        )
}

/// An aside the model wrote before calling a tool. Prose stays plain so it
/// does not pick up the answer's mark. A table in that aside still renders.
pub(in crate::views::chat) fn narration_step(
    theme: Theme,
    text: String,
    id: String,
    prose: Option<ProseHost>,
) -> impl IntoElement {
    let body = if text.as_bytes().contains(&b'|') {
        let cached = cached_markdown(&text, false);
        if cached.has_table() {
            markdown_block_cached(theme, &cached, id, false, prose, None, None).into_any_element()
        } else {
            drawn_text(&prose, id, text).into_any_element()
        }
    } else {
        drawn_text(&prose, id, text).into_any_element()
    };
    div()
        .mt(px(12.))
        .flex()
        .gap(px(6.))
        .child(
            div()
                .w(px(17.))
                .flex_shrink_0()
                .font_family(FONT_SANS)
                .text_size(px(12.))
                .text_color(theme.muted_foreground)
                .child("◇"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(FONT_SANS)
                .text_size(px(12.))
                .line_height(relative(1.45))
                .text_color(theme.muted_foreground)
                .child(body),
        )
}

pub(in crate::views::chat) fn thinking_step(
    theme: Theme,
    reasoning: String,
    id: String,
    prose: Option<ProseHost>,
) -> impl IntoElement {
    div()
        .mt(px(12.))
        .mb(px(12.))
        .flex()
        .gap(px(6.))
        .bg(theme.prompt)
        .border_l_2()
        .border_color(theme.brand)
        .px(px(9.))
        .py(px(8.))
        .child(
            div()
                .font_family(FONT_SANS)
                .text_size(px(12.))
                .text_color(theme.brand)
                .child("◇"),
        )
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.))
                        .text_color(theme.foreground)
                        .child("Thinking"),
                )
                .child(
                    div()
                        .mt(px(3.))
                        .font_family(FONT_SANS)
                        .text_size(px(12.))
                        .line_height(relative(1.45))
                        .text_color(theme.muted_foreground)
                        .child(drawn_text(&prose, id, reasoning)),
                ),
        )
}
