//! The popup surface every menu shares.
//!
//! A menu's rows belong to the view that owns them — the header lists actions,
//! the composer's pickers list models and thinking levels, the drawer lists a
//! session's own actions — but the shell around them is one shape: a padded
//! panel with 12px corners and a single soft shadow. Keeping it here means the
//! shadow, the corners and the padding cannot drift between three surfaces.

use gpui::{
    Div, ElementId, InteractiveElement, IntoElement, ParentElement, Role, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::*, px,
};

use crate::callbacks::ClickHandler;
use crate::components::{ICON_SM, Icon, icon_at};
use crate::theme::{FONT_SANS, Frost, Theme, ThemeId};

/// The mock's `.menu` width. A view that needs another width passes its own.
pub const MENU_WIDTH: f32 = 240.;

/// `.menu` in the design mock: 12px corners, 4px padding, and a
/// 0 12px 40px shadow. The scroll port is a child; overflow on this node would
/// clip the shadow.
pub fn menu_shell(
    id: impl Into<ElementId>,
    theme: Theme,
    frost: Frost,
    width: f32,
) -> Stateful<Div> {
    let alpha = if theme.id == ThemeId::Nord {
        0.35
    } else {
        0.08
    };
    let mut menu = div()
        .id(id)
        .w(px(width))
        .rounded(px(12.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface_pop(frost))
        .p(px(4.));
    menu.style().box_shadow = Some(vec![
        gpui::BoxShadow::new(px(0.), px(12.), gpui::hsla(0., 0., 0., alpha)).blur_radius(px(40.)),
    ]);
    menu
}

/// How a menu row reads: an ordinary action, or one that destroys something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuRowTone {
    Normal,
    Destructive,
}

/// One row of a menu: an icon, a label, and optionally a check.
pub struct MenuRow {
    pub id: String,
    /// Omitted when the label is enough, as on `Copy path` and on a choice.
    pub icon: Option<Icon>,
    pub label: String,
    pub tone: MenuRowTone,
    /// The row currently in effect, marked with a check.
    pub checked: bool,
}

impl MenuRow {
    /// An action row: an icon and a label.
    pub fn action(id: impl Into<String>, icon: Icon, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            icon: Some(icon),
            label: label.into(),
            tone: MenuRowTone::Normal,
            checked: false,
        }
    }

    /// A row with no icon: a label that already says what it does, or a choice
    /// whose check is the only mark it needs.
    pub fn plain(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            icon: None,
            ..Self::action(id, Icon::Square, label)
        }
    }

    /// A row that ends something, drawn in the destructive colour.
    pub fn destructive(id: impl Into<String>, icon: Icon, label: impl Into<String>) -> Self {
        Self {
            tone: MenuRowTone::Destructive,
            ..Self::action(id, icon, label)
        }
    }

    /// A row that states the choice in effect, checked while it is the active
    /// one. The check is the marker, so colour is never the only signal.
    pub fn choice(id: impl Into<String>, label: impl Into<String>, checked: bool) -> Self {
        Self {
            checked,
            ..Self::plain(id, label)
        }
    }
}

/// An icon-and-label menu row.
///
/// Focusable, so a menu can be walked with Tab and answered with Enter, and
/// labelled, so an icon never has to carry a meaning on its own.
pub fn menu_row(theme: Theme, row: MenuRow, on_click: ClickHandler) -> impl IntoElement {
    let MenuRow {
        id,
        icon,
        label,
        tone,
        checked,
    } = row;
    let selector = id.clone();
    let color = match tone {
        MenuRowTone::Normal => theme.popover_foreground,
        MenuRowTone::Destructive => theme.destructive,
    };
    let text = label.clone();
    div()
        .id(id)
        .debug_selector(move || selector.clone())
        .w_full()
        .px(px(8.))
        .py(px(6.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .min_w_0()
        .font_family(FONT_SANS)
        .text_size(px(12.))
        .text_color(color)
        .cursor_pointer()
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .hover(|style| style.bg(theme.accent))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx);
        })
        .when_some(icon, |el, kind| {
            el.child(icon_at(kind, ICON_SM).text_color(color))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(text),
        )
        .when(checked, |el| {
            el.child(div().text_color(theme.brand).child("✓"))
        })
}
