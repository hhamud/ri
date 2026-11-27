//! Controls a row keeps out of the way until the reader is on it.
//!
//! A row that draws its actions at rest is a row of three always-present hit
//! targets. A row that draws them only on hover is a row the keyboard cannot
//! reach. These controls appear on either: the row is hovered, or the control
//! itself takes focus.

use gpui::{
    InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, div,
    px,
};

use crate::callbacks::ClickHandler;
use crate::theme::Theme;

/// A row control revealed by hovering the row it belongs to, or by focusing the
/// control itself. `group` is the row's own `group(...)` name, so one row type
/// reveals only its own controls.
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
