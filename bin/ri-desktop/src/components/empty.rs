//! One empty state, drawn the same way in the drawer, the files pane and search.
//!
//! An empty state is a question the reader arrived at by accident: the block
//! answers it, names the object they were looking at, and offers the one control
//! that gets them out. It stays inside the 242px drawer, so it has no room for a
//! paragraph.

use crate::callbacks::ClickHandler;
use crate::theme::{FONT_MONO, FONT_SANS, Theme};
use gpui::{IntoElement, ParentElement, Styled, div, prelude::*, px};

pub struct EmptyAction {
    pub label: &'static str,
    /// The key that does the same thing, where one exists.
    pub shortcut: Option<&'static str>,
    pub handler: ClickHandler,
}

/// A quiet icon, a sentence, and at most one action.
pub fn empty_state(
    theme: Theme,
    id: &'static str,
    icon: crate::components::Icon,
    title: String,
    hint: Option<String>,
    action: Option<EmptyAction>,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .px(px(12.))
        .py(px(22.))
        .child(
            div()
                .text_color(theme.muted_foreground)
                .opacity(0.7)
                .child(
                    crate::components::icon_at(icon, crate::components::ICON_MD)
                        .text_color(theme.muted_foreground),
                ),
        )
        .child(
            div()
                .font_family(FONT_SANS)
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(theme.foreground)
                .text_center()
                .child(title),
        )
        .when_some(hint, |el, hint| {
            el.child(
                div()
                    .font_family(FONT_SANS)
                    .text_size(px(11.))
                    .line_height(px(15.))
                    .text_color(theme.muted_foreground)
                    .text_center()
                    .child(hint),
            )
        })
        .when_some(action, |el, action| {
            el.child(
                div()
                    .id(format!("{id}-action"))
                    .debug_selector(move || format!("{id}-action"))
                    .role(gpui::Role::Button)
                    .aria_label(action.label)
                    .focusable()
                    .mt(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .cursor_pointer()
                    .font_family(FONT_SANS)
                    .text_size(px(11.))
                    .text_color(theme.foreground)
                    .hover(|style| style.bg(theme.accent))
                    .on_click(move |event, window, cx| (action.handler)(event, window, cx))
                    .child(action.label)
                    .when_some(action.shortcut, |el, shortcut| {
                        el.child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(9.))
                                .text_color(theme.muted_foreground)
                                .child(shortcut),
                        )
                    }),
            )
        })
}
