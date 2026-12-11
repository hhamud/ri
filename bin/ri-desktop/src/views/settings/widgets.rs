use super::*;
use crate::callbacks::{CageRuleHandler, ClickHandler, IndexHandler};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    Neutral,
    Ok,
    Warn,
    Danger,
    Info,
}

impl Tone {
    fn color(self, theme: Theme) -> gpui::Rgba {
        match self {
            Tone::Neutral => theme.muted_foreground,
            Tone::Ok => theme.success,
            Tone::Warn => theme.warning,
            Tone::Danger => theme.destructive,
            Tone::Info => theme.info,
        }
    }

    fn wash(self, theme: Theme) -> gpui::Rgba {
        self.color(theme).opacity(0.14)
    }
}

pub(super) fn pane_head(
    theme: Theme,
    title: &'static str,
    desc: &'static str,
    acts: impl IntoElement,
) -> impl IntoElement {
    div()
        .flex()
        .items_start()
        .justify_between()
        .gap_4()
        .px_6()
        .py_4()
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(title),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(desc),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_2()
                .child(acts),
        )
}

pub(super) fn setcard(
    theme: Theme,
    icon: Icon,
    title: &'static str,
    hint: &'static str,
    build: impl FnOnce(gpui::Div) -> gpui::Div,
) -> impl IntoElement {
    card_shell(
        theme,
        icon,
        title,
        hint,
        build(div().flex().flex_col().px_4().pb_3()),
    )
}

pub(super) fn setcard_flush(
    theme: Theme,
    icon: Icon,
    title: &'static str,
    hint: &'static str,
    build: impl FnOnce(gpui::Div) -> gpui::Div,
) -> impl IntoElement {
    card_shell(theme, icon, title, hint, build(div().flex().flex_col()))
}

fn card_shell(
    theme: Theme,
    icon: Icon,
    title: &'static str,
    hint: &'static str,
    body: gpui::Div,
) -> impl IntoElement {
    div()
        .w_full()
        .min_w_0()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .pt_3()
                .pb_2()
                .border_b_1()
                .border_color(theme.border)
                .child(icon_at(icon, 13., theme.faint))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .font_family(FONT_SANS)
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.card_foreground)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(hint),
                        ),
                ),
        )
        .child(body)
}

pub(super) fn crow(
    theme: Theme,
    label: impl Into<String>,
    desc: Option<String>,
    control: impl IntoElement,
) -> impl IntoElement {
    crow_with(theme, label, desc, control.into_any_element(), true)
}

pub(super) fn crow_last(
    theme: Theme,
    label: impl Into<String>,
    desc: Option<String>,
    control: impl IntoElement,
) -> impl IntoElement {
    crow_with(theme, label, desc, control.into_any_element(), false)
}

fn crow_with(
    theme: Theme,
    label: impl Into<String>,
    desc: Option<String>,
    control: AnyElement,
    divider: bool,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_4()
        .py_2()
        .when(divider, |el| {
            el.border_b_1().border_color(theme.border.opacity(0.6))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(label.into()),
                )
                .when_some(desc, |el, desc| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(desc),
                    )
                }),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_2()
                .child(control),
        )
}

pub(super) fn crow_wide(
    theme: Theme,
    label: &'static str,
    control: impl IntoElement,
) -> impl IntoElement {
    crow_wide_with(theme, label, control.into_any_element(), true)
}

pub(super) fn crow_wide_last(
    theme: Theme,
    label: &'static str,
    control: impl IntoElement,
) -> impl IntoElement {
    crow_wide_with(theme, label, control.into_any_element(), false)
}

fn crow_wide_with(
    theme: Theme,
    label: &'static str,
    control: AnyElement,
    divider: bool,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .py_2()
        .when(divider, |el| {
            el.border_b_1().border_color(theme.border.opacity(0.6))
        })
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(control),
        )
}

pub(super) fn tile(
    theme: Theme,
    key: &'static str,
    value: String,
    detail: String,
) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(key),
        )
        .child(
            div()
                .font_family(FONT_SANS)
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(value),
        )
        .child(div().text_xs().text_color(theme.faint).child(detail))
}

pub(super) fn chip(theme: Theme, label: impl Into<String>, tone: Tone) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(tone.wash(theme))
        .font_family(FONT_SANS)
        .text_size(px(11.))
        .text_color(tone.color(theme))
        .child(label.into())
}

pub(super) fn meter(theme: Theme, ratio: Option<f32>, width: f32, tone: Tone) -> impl IntoElement {
    let fill = ratio.unwrap_or(0.0).clamp(0.0, 1.0);
    let color = tone.color(theme);
    div()
        .w(px(width))
        .h(px(4.))
        .flex_shrink_0()
        .rounded_full()
        .bg(theme.border)
        .when(fill > 0.0, move |el| {
            el.child(
                div()
                    .h_full()
                    .w(gpui::relative(fill))
                    .rounded_full()
                    .bg(color),
            )
        })
}

pub(super) fn note_line(theme: Theme, icon: Icon, text: impl Into<String>) -> impl IntoElement {
    div()
        .flex()
        .items_start()
        .gap_2()
        .py_2()
        .child(icon_at(icon, 12., theme.faint))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text.into()),
        )
}

pub(super) fn seg_button(
    theme: Theme,
    id: impl Into<gpui::SharedString>,
    label: impl Into<String>,
    selected: bool,
    on_click: ClickHandler,
) -> impl IntoElement {
    let selector: gpui::SharedString = id.into();
    div()
        .id(selector.clone())
        .debug_selector({
            let selector = selector.clone();
            move || selector.to_string()
        })
        .px_2()
        .py_1()
        .rounded(px(4.))
        .bg(if selected { theme.primary } else { theme.card })
        .border_1()
        .border_color(if selected {
            theme.primary
        } else {
            theme.border
        })
        .text_color(if selected {
            theme.primary_foreground
        } else {
            theme.foreground
        })
        .text_xs()
        .cursor_pointer()
        .on_click(move |e, w, cx| on_click(e, w, cx))
        .child(label.into())
}

pub(super) fn table_head(
    theme: Theme,
    id: &'static str,
    cols: impl IntoIterator<Item = (&'static str, f32)>,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_3()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .children(cols.into_iter().enumerate().map(|(index, (col, width))| {
            let cell = if width > 0.0 {
                div().w(px(width)).flex_shrink_0()
            } else {
                div().flex_1().min_w_0()
            };
            let selector = format!("{id}-head-{index}");
            cell.id(selector.clone())
                .debug_selector(move || selector.clone())
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(col)
        }))
}

pub(super) fn primary_btn(
    theme: Theme,
    id: &'static str,
    label: &'static str,
    on_click: ClickHandler,
) -> impl IntoElement {
    primary_btn_enabled(theme, id, label, true, on_click)
}

pub(super) fn primary_btn_enabled(
    theme: Theme,
    id: &'static str,
    label: &'static str,
    enabled: bool,
    on_click: ClickHandler,
) -> impl IntoElement {
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector.clone())
        .px_3()
        .py_1()
        .rounded_md()
        .bg(theme.primary)
        .text_color(theme.primary_foreground)
        .text_sm()
        .role(gpui::Role::Button)
        .aria_label(label)
        .when(enabled, |el| {
            el.cursor_pointer()
                .on_click(move |e, w, cx| on_click(e, w, cx))
        })
        .when(!enabled, |el| el.opacity(0.4).cursor_default())
        .child(label)
}

pub(super) fn labeled_checked(
    theme: Theme,
    field: crate::settings_draft::SettingsField,
    label: &'static str,
    input: impl IntoElement,
    problem: Option<String>,
) -> impl IntoElement {
    let selector = format!("settings-error-{}", field.key());
    div()
        .flex()
        .flex_col()
        .gap_1()
        .when(!label.is_empty(), |el| {
            el.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label),
            )
        })
        .child(input)
        .when_some(problem, move |el, problem| {
            el.child(
                div()
                    .id(selector.clone())
                    .debug_selector(move || selector.clone())
                    .text_xs()
                    .text_color(theme.destructive)
                    .child(problem),
            )
        })
}

pub(super) fn ghost(
    theme: Theme,
    id: impl Into<gpui::SharedString>,
    label: &'static str,
    on_click: ClickHandler,
) -> impl IntoElement {
    let selector: gpui::SharedString = id.into();
    div()
        .id(selector.clone())
        .debug_selector({
            let selector = selector.clone();
            move || selector.to_string()
        })
        .px_2()
        .py_1()
        .rounded_md()
        .text_xs()
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
        .on_click(move |e, w, cx| on_click(e, w, cx))
        .child(label)
}

pub(super) fn cage_rule_row(
    theme: Theme,
    index: usize,
    rule: &ri_sdk::protocol::CageFsRule,
    on_update: CageRuleHandler,
    on_remove: IndexHandler,
) -> impl IntoElement {
    let mode_chip = |label: &'static str, selected: bool, next: ri_sdk::protocol::CageFsRule| {
        let on_update = on_update.clone();
        div()
            .id(format!("cage-rule-{index}-{label}"))
            .px_2()
            .py_1()
            .rounded_md()
            .bg(if selected { theme.primary } else { theme.card })
            .text_color(if selected {
                theme.primary_foreground
            } else {
                theme.muted_foreground
            })
            .text_xs()
            .cursor_pointer()
            .on_click(move |e, w, cx| on_update(index, next.clone(), e, w, cx))
            .child(label)
    };
    let read = mode_chip(
        "R",
        rule.read,
        ri_sdk::protocol::CageFsRule {
            read: !rule.read,
            ..rule.clone()
        },
    );
    let write = mode_chip(
        "W",
        rule.write,
        ri_sdk::protocol::CageFsRule {
            write: !rule.write,
            ..rule.clone()
        },
    );
    let exec = mode_chip(
        "X",
        rule.exec,
        ri_sdk::protocol::CageFsRule {
            exec: !rule.exec,
            ..rule.clone()
        },
    );
    let remove = ghost(
        theme,
        format!("cage-rule-remove-{index}"),
        "Remove",
        Rc::new(move |e, w, cx| on_remove(index, e, w, cx)),
    );
    div()
        .id(format!("cage-rule-{index}"))
        .flex()
        .items_center()
        .gap_2()
        .p_2()
        .rounded_md()
        .bg(theme.card)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_family(FONT_MONO)
                .text_sm()
                .text_color(theme.foreground)
                .child(rule.path.clone()),
        )
        .child(read)
        .child(write)
        .child(exec)
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(rule.mode_label()),
        )
        .child(remove)
}
