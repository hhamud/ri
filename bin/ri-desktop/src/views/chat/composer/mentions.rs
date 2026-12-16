use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    StatefulInteractiveElement, Styled, div, prelude::*, px,
};

use crate::app::mentions::{completed_mentions, mention_word_char};
use crate::callbacks::IndexHandler;
use crate::state::MentionPalette;
use crate::theme::{FONT_MONO, FONT_SANS, Theme};

const LIST_MAX_H: f32 = 220.;

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "workspace" => "# workspace",
        "todo" => "! todo",
        _ => "@",
    }
}

pub(in crate::views::chat) fn mention_palette(
    theme: Theme,
    frost: crate::theme::Frost,
    palette: &MentionPalette,
    scroll: &ScrollHandle,
    on_select: IndexHandler,
) -> impl IntoElement {
    let MentionPalette::Open {
        index,
        matches,
        resolved,
        ..
    } = palette
    else {
        return div().into_any_element();
    };
    let highlighted = *index;
    let count = matches.len();
    let rows = matches
        .iter()
        .enumerate()
        .map(|(row_index, m)| {
            let selected = row_index == highlighted;
            let id = format!("mention-row-{row_index}");
            let pick = on_select.clone();
            div()
                .id(id.clone())
                .debug_selector(move || id)
                .px(px(9.))
                .py(px(6.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .bg(if selected {
                    theme.subtle
                } else {
                    theme.surface_pop(frost)
                })
                .hover(|s| s.bg(theme.subtle))
                .on_click(move |event, window, cx| pick(row_index, event, window, cx))
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(FONT_MONO)
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.brand)
                        .child(kind_label(&m.kind)),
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
                        .text_color(theme.foreground)
                        .child(m.display.clone()),
                )
                .into_any_element()
        })
        .collect::<Vec<_>>();
    let status = if !*resolved {
        "Resolving…".to_string()
    } else if count == 0 {
        "No matching mentions".to_string()
    } else {
        format!("{count} matching")
    };
    div()
        .id("mention-palette")
        .debug_selector(|| "mention-palette".into())
        .w_full()
        .mb(px(6.))
        .border_1()
        .border_color(theme.border)
        .rounded(px(8.))
        .bg(theme.surface_pop(frost))
        .shadow_lg()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .px(px(9.))
                .py(px(6.))
                .flex()
                .items_center()
                .gap(px(6.))
                .border_b_1()
                .border_color(theme.border)
                .font_family(FONT_SANS)
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child("Mentions")
                .child(div().flex_1().min_w_0().child(status))
                .child("↑↓ choose · Enter insert · Esc close"),
        )
        .when(count > 0, |el| {
            el.child(
                div()
                    .id("mention-palette-list")
                    .debug_selector(|| "mention-palette-list".into())
                    .max_h(px(LIST_MAX_H))
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .py(px(4.))
                    .children(rows),
            )
        })
        .into_any_element()
}

pub(in crate::views::chat) fn mention_chip_row(
    theme: Theme,
    draft: &str,
    on_remove: IndexHandler,
) -> impl IntoElement {
    let tokens = completed_mentions(draft);
    if tokens.is_empty() {
        return div().into_any_element();
    }
    div()
        .id("mention-chips")
        .debug_selector(|| "mention-chips".into())
        .px(px(10.))
        .pt(px(8.))
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(px(6.))
        .children(tokens.into_iter().enumerate().map(|(index, token)| {
            let remove = on_remove.clone();
            let marker = draft[token.range.start..token.range.start + 1]
                .chars()
                .next()
                .unwrap_or('#');
            let word: String = token
                .word
                .chars()
                .filter(|c| mention_word_char(*c))
                .collect();
            div()
                .id(format!("mention-chip-{index}"))
                .debug_selector(move || format!("mention-chip-{index}"))
                .px(px(7.))
                .py(px(3.))
                .rounded(px(4.))
                .border_1()
                .border_color(theme.brand.opacity(0.4))
                .bg(theme.brand.opacity(0.08))
                .flex()
                .items_center()
                .gap(px(5.))
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.brand)
                        .child(format!("{marker}{word}")),
                )
                .child(
                    div()
                        .id(format!("rm-mention-{index}"))
                        .px(px(2.))
                        .font_family(FONT_SANS)
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .hover(|s| s.text_color(theme.foreground))
                        .on_click(move |event, window, cx| remove(index, event, window, cx))
                        .child("×"),
                )
                .into_any_element()
        }))
        .into_any_element()
}
