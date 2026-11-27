use super::*;
use crate::callbacks::{
    CageRuleHandler, ClickHandler, CompletionPingHandler, IndexHandler, NetPostureHandler,
    ThinkingHandler,
};
use crate::state::CompletionPing;
use std::rc::Rc;

pub(super) fn thinking_grid(
    theme: Theme,
    current: ThinkingLevel,
    on_select: ThinkingHandler,
) -> impl IntoElement {
    let levels = [
        (ThinkingLevel::None, "None", "No reasoning."),
        (ThinkingLevel::Minimal, "Minimal", "Fastest reasoning tier."),
        (
            ThinkingLevel::Low,
            "Low",
            "Faster responses, less reasoning.",
        ),
        (ThinkingLevel::Medium, "Med", "Balanced quality and speed."),
        (ThinkingLevel::High, "High", "Deeper reasoning, slower."),
        (ThinkingLevel::Max, "Max", "Highest reasoning depth."),
    ];
    div()
        .flex()
        .flex_wrap()
        .gap_2()
        .children(levels.into_iter().map(move |(level, label, desc)| {
            let selected = level == current;
            let on_select = on_select.clone();
            div()
                .id(format!("set-think-{}", level.as_str()))
                .w(px_col())
                .p_3()
                .rounded_lg()
                .bg(if selected { theme.primary } else { theme.card })
                .border_1()
                .border_color(if selected {
                    theme.primary
                } else {
                    theme.border
                })
                .cursor_pointer()
                .on_click(move |e, w, cx| on_select(level, e, w, cx))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if selected {
                            theme.primary_foreground
                        } else {
                            theme.foreground
                        })
                        .child(label),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if selected {
                            theme.primary_foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(desc),
                )
        }))
}

pub(super) fn px_col() -> gpui::Pixels {
    gpui::px(160.)
}

pub(super) fn posture_grid(
    theme: Theme,
    current: NetPosture,
    on_select: NetPostureHandler,
) -> impl IntoElement {
    let items = [
        (
            NetPosture::Hermetic,
            "Hermetic",
            "No network at all (cached uv tools only).",
        ),
        (
            NetPosture::Public,
            "Public",
            "Internet reachable; uvx self-provisioning works.",
        ),
        (
            NetPosture::Allowlist,
            "Allowlist",
            "Only explicitly allowed hosts.",
        ),
    ];
    div()
        .flex()
        .flex_wrap()
        .gap_2()
        .children(items.into_iter().map(move |(posture, label, desc)| {
            let selected = posture == current;
            let on_select = on_select.clone();
            div()
                .id(format!("set-posture-{}", posture.as_str()))
                .flex_1()
                .p_3()
                .rounded_lg()
                .bg(if selected { theme.primary } else { theme.card })
                .border_1()
                .border_color(if selected {
                    theme.primary
                } else {
                    theme.border
                })
                .cursor_pointer()
                .on_click(move |e, w, cx| on_select(posture, e, w, cx))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if selected {
                            theme.primary_foreground
                        } else {
                            theme.foreground
                        })
                        .child(label),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if selected {
                            theme.primary_foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(desc),
                )
        }))
}

pub(super) fn heading(theme: Theme, text: &'static str) -> impl IntoElement {
    div()
        .font_family(FONT_SANS)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.foreground)
        .text_lg()
        .child(text)
}

pub(super) fn card(
    theme: Theme,
    title: &'static str,
    build: impl FnOnce(gpui::Div) -> gpui::Div,
) -> impl IntoElement {
    let inner = div().flex().flex_col().gap_2();
    div()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .font_family(FONT_SANS)
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.card_foreground)
                .child(title),
        )
        .child(build(inner))
}

pub(super) fn row(theme: Theme, k: impl Into<String>, v: impl Into<String>) -> impl IntoElement {
    div()
        .flex()
        .justify_between()
        .gap_4()
        .child(
            div()
                .font_family(FONT_SANS)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(k.into()),
        )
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
                .child(v.into()),
        )
}

pub(super) fn labeled(
    theme: Theme,
    label: &'static str,
    field: impl IntoElement,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(field)
}

pub(super) fn primary_btn(
    theme: Theme,
    id: &'static str,
    label: &'static str,
    on_click: ClickHandler,
) -> impl IntoElement {
    primary_btn_enabled(theme, id, label, true, on_click)
}

/// A primary button that is offered only when it can do what it says. A
/// disabled Save stays visible and keeps its label, so the reader can see what
/// is missing rather than wonder where the button went.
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

/// A labelled field with the message it earned, when it has one.
///
/// The message sits under the field it is about, in the destructive colour, and
/// carries the field's id so a test can say which field is complaining.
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
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label),
        )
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

/// Electron's Workspace Shortcuts row: a full-width bordered link with a
/// leading glyph and a trailing `ArrowUpRight` affordance.
pub(super) fn shortcut_row(
    theme: Theme,
    id: &'static str,
    kind: Icon,
    label: &'static str,
    on_click: ClickHandler,
) -> impl IntoElement {
    div()
        .id(id)
        .w_full()
        .px_4()
        .py_3()
        .rounded_lg()
        .border_1()
        // Electron draws these rows with `border-border/40`.
        .border_color(theme.border.opacity(0.4))
        .flex()
        .items_center()
        .justify_between()
        .text_sm()
        .text_color(theme.foreground)
        .cursor_pointer()
        .hover(|s| s.bg(theme.accent))
        .on_click(move |e, w, cx| on_click(e, w, cx))
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(icon_at(kind, ICON_MD).text_color(theme.muted_foreground))
                .child(label),
        )
        .child(icon_at(Icon::ArrowUpRight, ICON_MD).text_color(theme.muted_foreground))
}

/// The finished-turn ping control. Its two buttons are exhaustive, so the
/// reader picks the state rather than toggling a flag. The description sits
/// under the title so a long sentence wraps inside the card instead of
/// widening the row past the window.
pub(super) fn completion_ping_switch(
    theme: Theme,
    current: CompletionPing,
    on_change: CompletionPingHandler,
) -> impl IntoElement {
    div()
        .id("completion-ping")
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(theme.foreground)
                        .child("Ping when a session finishes"),
                )
                .child(
                    div().flex().flex_shrink_0().gap_1().children(
                        [(CompletionPing::Off, "Off"), (CompletionPing::On, "On")]
                            .into_iter()
                            .map(|(state, name)| {
                                let selected = state == current;
                                let on_change = on_change.clone();
                                let selector = format!("completion-ping-{}", name.to_lowercase());
                                div()
                                    .id(selector.clone())
                                    .debug_selector({
                                        let selector = selector.clone();
                                        move || selector.clone()
                                    })
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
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
                                    .text_sm()
                                    .cursor_pointer()
                                    .on_click(move |e, w, cx| on_change(state, e, w, cx))
                                    .child(name)
                            }),
                    ),
                ),
        )
        .child(div().text_xs().text_color(theme.muted_foreground).child(
            "Plays the system alert sound on this computer when a turn ends and \
                     the session is waiting on you. Device-local, so it follows this \
                     window rather than the server: it does not change your system \
                     sound settings.",
        ))
}

pub(super) fn muted(theme: Theme, text: &'static str) -> impl IntoElement {
    div()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(text)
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
