use gpui::{
    InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, div,
    px,
};

use crate::callbacks::ClickHandler;
use crate::theme::Theme;

pub fn row_action(
    id: String,
    theme: Theme,
    label: &'static str,
    shown: bool,
    group: &'static str,
    on_click: ClickHandler,
    content: impl IntoElement,
) -> impl IntoElement {
    let selector = id.clone();
    div()
        .id(id)
        .debug_selector(move || selector.clone())
        .h(px(16.))
        .flex_shrink_0()
        .px(px(3.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .opacity(if shown { 1. } else { 0. })
        .group_hover(group, |style| style.opacity(1.))
        .focus(|style| style.opacity(1.))
        .hover(|style| style.bg(theme.accent))
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .child(content)
}
