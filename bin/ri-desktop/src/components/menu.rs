use gpui::{
    Div, ElementId, InteractiveElement, IntoElement, ParentElement, Role, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::*, px,
};

use crate::callbacks::ClickHandler;
use crate::components::{ICON_SM, Icon, icon_at};
use crate::theme::{FONT_SANS, Frost, Theme, ThemeId};

pub const MENU_WIDTH: f32 = 240.;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuRowTone {
    Normal,
    Destructive,
}

pub struct MenuRow {
    pub id: String,
    pub icon: Option<Icon>,
    pub label: String,
    pub tone: MenuRowTone,
    pub checked: bool,
    /// Keys that do the same thing. Only ever set where the app binds them, so
    /// the menu cannot advertise a shortcut that goes somewhere else.
    pub shortcut: Option<&'static str>,
}

impl MenuRow {
    pub fn action(id: impl Into<String>, icon: Icon, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            icon: Some(icon),
            label: label.into(),
            tone: MenuRowTone::Normal,
            checked: false,
            shortcut: None,
        }
    }

    #[must_use]
    pub fn shortcut(mut self, keys: &'static str) -> Self {
        self.shortcut = Some(keys);
        self
    }

    pub fn plain(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            icon: None,
            ..Self::action(id, Icon::Square, label)
        }
    }

    pub fn destructive(id: impl Into<String>, icon: Icon, label: impl Into<String>) -> Self {
        Self {
            tone: MenuRowTone::Destructive,
            ..Self::action(id, icon, label)
        }
    }

    pub fn choice(id: impl Into<String>, label: impl Into<String>, checked: bool) -> Self {
        Self {
            checked,
            ..Self::plain(id, label)
        }
    }
}

pub fn menu_row(theme: Theme, row: MenuRow, on_click: ClickHandler) -> impl IntoElement {
    let MenuRow {
        id,
        icon,
        label,
        tone,
        checked,
        shortcut,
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
        .when_some(shortcut, |el, keys| {
            el.child(
                div()
                    .flex_shrink_0()
                    .font_family(FONT_SANS)
                    .text_size(px(11.))
                    .text_color(theme.faint)
                    .child(keys),
            )
        })
}

/// A heading inside a menu, saying what the rows under it are for.
pub fn menu_label(theme: Theme, text: &'static str) -> impl IntoElement {
    div()
        .w_full()
        .px(px(8.))
        .pt(px(6.))
        .pb(px(2.))
        .font_family(FONT_SANS)
        .text_size(px(10.))
        .text_color(theme.faint)
        .child(text)
}
