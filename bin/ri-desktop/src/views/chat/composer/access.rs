use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    div, prelude::*, px,
};
use ri_sdk::protocol::{HostAccessScope, SessionAccessMode, SessionAccessPolicy};

use crate::callbacks::{ClickHandler, SessionAccessHandler};
use crate::components::{ICON_XS, Icon, click_away, icon_at, menu_shell};
use crate::state::AppState;
use crate::theme::{FONT_MONO, FONT_SANS, Theme};
use crate::views::chat::ComposerHandlers;

/// Clickable execution-access chip in the composer toolbar, with the 3-tier
/// popover anchored directly above it when `state.access_menu_open` is true.
pub(super) fn access_chip(
    theme: Theme,
    state: &AppState,
    handlers: &ComposerHandlers,
) -> impl IntoElement {
    let policy = state.current_session().map(|s| &s.access_policy);
    let mode = policy.map(|p| p.mode).unwrap_or_default();
    let rule_count = policy.map(|p| p.extra_fs_rules.len()).unwrap_or(0);
    let (label, fg, bg, border, dot_color) = match mode {
        SessionAccessMode::Workspace => (
            "Cage".to_string(),
            theme.muted_foreground,
            theme.subtle.opacity(0.),
            theme.border.opacity(0.),
            Some(theme.brand),
        ),
        SessionAccessMode::Custom => {
            let text = if rule_count > 0 {
                format!("Custom ({rule_count})")
            } else {
                "Custom".to_string()
            };
            (
                text,
                theme.warning,
                theme.warning.opacity(0.14),
                theme.warning.opacity(0.45),
                Some(theme.warning),
            )
        }
        SessionAccessMode::FullHost => (
            "⚡ Full Computer".to_string(),
            theme.destructive,
            theme.destructive.opacity(0.16),
            theme.destructive.opacity(0.55),
            None,
        ),
    };
    let on_toggle = handlers.on_access_menu.clone();
    // The chip and the popover it opens are one anchor: a press on either is
    // the popover, a press anywhere else puts it away.
    click_away(state.access_menu_open, handlers.on_press_away.clone())
        .relative()
        .flex_shrink_0()
        .child(
            div()
                .id("composer-access-chip")
                .debug_selector(|| "composer-access-chip".into())
                .px(px(6.))
                .py(px(4.))
                .rounded(px(4.))
                .bg(bg)
                .border_1()
                .border_color(border)
                .flex()
                .items_center()
                .gap(px(4.))
                .cursor_pointer()
                .font_family(FONT_SANS)
                .font_weight(if mode == SessionAccessMode::Workspace {
                    FontWeight::NORMAL
                } else {
                    FontWeight::MEDIUM
                })
                .text_size(px(11.))
                .text_color(fg)
                .hover(move |s| {
                    if mode == SessionAccessMode::Workspace {
                        s.bg(theme.subtle).text_color(theme.foreground)
                    } else {
                        s.opacity(0.88)
                    }
                })
                .on_click(move |event, window, cx| on_toggle(event, window, cx))
                .when_some(dot_color, |el, color| {
                    el.child(div().size(px(5.)).rounded_full().bg(color))
                })
                .child(label)
                .child(icon_at(Icon::ChevronDown, ICON_XS).text_color(fg)),
        )
        .when(state.access_menu_open, |el| {
            el.child(gpui::deferred(access_popover(theme, state, handlers)))
        })
}

/// 3-tier Session Execution Access popover anchored above the composer chip.
pub(super) fn access_popover(
    theme: Theme,
    state: &AppState,
    handlers: &ComposerHandlers,
) -> impl IntoElement {
    let draft = state.access_draft.clone();
    let active_mode = state
        .current_session()
        .map(|s| s.access_policy.mode)
        .unwrap_or_default();
    let allow_host = state.cage_policy.allow_unrestricted_host;
    let default_guard = state.cage_policy.default_credential_guard;
    let cwd_hint = state
        .current_session()
        .map(|s| s.effective_cwd.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| format!("cwd: {s}"));

    let can_apply = !(draft.mode == SessionAccessMode::FullHost && !allow_host);

    menu_shell("access-menu", theme, state.frost, 380.)
        .w(px(380.))
        .absolute()
        .bottom(px(36.))
        .left(px(0.))
        .p(px(12.))
        .gap(px(10.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.5))
                        .text_color(theme.popover_foreground)
                        .child("Session Execution Access"),
                )
                .when_some(cwd_hint, |el, hint| {
                    el.child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .font_family(FONT_MONO)
                            .text_size(px(10.))
                            .text_color(theme.muted_foreground)
                            .child(hint),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(tier_card(
                    theme,
                    "tier-workspace",
                    "Workspace Cage",
                    "Sandboxed to this workspace. Credentials and host files stay isolated.",
                    theme.brand,
                    draft.mode == SessionAccessMode::Workspace,
                    {
                        let mut next = draft.clone();
                        next.mode = SessionAccessMode::Workspace;
                        let on_draft = handlers.on_set_access_draft.clone();
                        Rc::new(move |e, w, cx| on_draft(next.clone(), e, w, cx))
                    },
                ))
                .child(tier_card(
                    theme,
                    "tier-custom",
                    "Custom Access",
                    "Workspace cage plus extra folders or localhost access for this session.",
                    theme.warning,
                    draft.mode == SessionAccessMode::Custom,
                    {
                        let mut next = draft.clone();
                        next.mode = SessionAccessMode::Custom;
                        let on_draft = handlers.on_set_access_draft.clone();
                        Rc::new(move |e, w, cx| on_draft(next.clone(), e, w, cx))
                    },
                ))
                .child(tier_card(
                    theme,
                    "tier-full-host",
                    "⚡ Full Computer",
                    "Run commands directly on this Mac outside the workspace cage.",
                    theme.destructive,
                    draft.mode == SessionAccessMode::FullHost,
                    {
                        let mut next = draft.clone();
                        if next.mode != SessionAccessMode::FullHost {
                            next.credential_guard = default_guard;
                            next.scope = HostAccessScope::Session;
                        }
                        next.mode = SessionAccessMode::FullHost;
                        let on_draft = handlers.on_set_access_draft.clone();
                        Rc::new(move |e, w, cx| on_draft(next.clone(), e, w, cx))
                    },
                )),
        )
        .when(draft.mode == SessionAccessMode::Custom, |el| {
            el.child(custom_subpanel(
                theme,
                &draft,
                handlers.on_set_access_draft.clone(),
                handlers.on_add_access_rule.clone(),
                handlers.access_rule_path_input.clone(),
            ))
        })
        .when(draft.mode == SessionAccessMode::FullHost, |el| {
            el.child(full_host_subpanel(
                theme,
                &draft,
                allow_host,
                handlers.on_set_access_draft.clone(),
                handlers.on_open_dev_settings.clone(),
            ))
        })
        .child(
            div()
                .pt(px(8.))
                .border_t_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .id("access-cancel")
                        .px(px(9.))
                        .py(px(5.))
                        .rounded(px(5.))
                        .font_family(FONT_SANS)
                        .text_size(px(11.5))
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.subtle).text_color(theme.foreground))
                        .on_click({
                            let cb = handlers.on_access_menu.clone();
                            move |e, w, cx| cb(e, w, cx)
                        })
                        .child("Cancel"),
                )
                .when(active_mode != SessionAccessMode::Workspace, |el| {
                    el.child(
                        div()
                            .id("access-quick-relock")
                            .px(px(9.))
                            .py(px(5.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(theme.border)
                            .font_family(FONT_SANS)
                            .text_size(px(11.5))
                            .text_color(theme.foreground)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.subtle))
                            .on_click({
                                let cb = handlers.on_relock_access.clone();
                                move |e, w, cx| cb(e, w, cx)
                            })
                            .child("Re-lock"),
                    )
                })
                .child(div().flex_1())
                .child({
                    let is_host = draft.mode == SessionAccessMode::FullHost;
                    let apply_bg = if is_host {
                        theme.destructive
                    } else {
                        theme.primary
                    };
                    let apply_fg = if is_host {
                        theme.destructive_foreground
                    } else {
                        theme.primary_foreground
                    };
                    let apply_label = if is_host {
                        "⚡ Unlock Full Computer"
                    } else {
                        "Apply"
                    };
                    let on_apply = handlers.on_apply_access.clone();
                    let policy_to_apply = draft.clone();
                    div()
                        .id("access-apply")
                        .debug_selector(|| "access-apply".into())
                        .px(px(11.))
                        .py(px(5.))
                        .rounded(px(5.))
                        .bg(apply_bg)
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(11.5))
                        .text_color(apply_fg)
                        .opacity(if can_apply { 1. } else { 0.42 })
                        .when(can_apply, |el| {
                            el.cursor_pointer().hover(|s| s.opacity(0.9)).on_click(
                                move |e, w, cx| on_apply(policy_to_apply.clone(), e, w, cx),
                            )
                        })
                        .child(apply_label)
                }),
        )
}

use std::rc::Rc;

fn tier_card(
    theme: Theme,
    id: &'static str,
    title: &'static str,
    description: &'static str,
    accent: gpui::Rgba,
    selected: bool,
    on_click: ClickHandler,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .w_full()
        .px(px(10.))
        .py(px(8.))
        .rounded(px(7.))
        .border_1()
        .border_color(if selected {
            accent.opacity(0.75)
        } else {
            theme.border
        })
        .bg(if selected {
            accent.opacity(0.11)
        } else {
            theme.card.opacity(0.5)
        })
        .flex()
        .items_start()
        .gap(px(8.))
        .cursor_pointer()
        .hover(move |s| {
            if selected {
                s
            } else {
                s.bg(theme.subtle).border_color(accent.opacity(0.45))
            }
        })
        .on_click(move |e, w, cx| on_click(e, w, cx))
        .child(
            div()
                .mt(px(2.))
                .size(px(13.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(if selected { accent } else { theme.border })
                .flex()
                .items_center()
                .justify_center()
                .when(selected, |el| {
                    el.child(div().size(px(7.)).rounded_full().bg(accent))
                }),
        )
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
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.))
                        .text_color(if selected { accent } else { theme.foreground })
                        .child(title),
                )
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_size(px(10.5))
                        .text_color(theme.muted_foreground)
                        .child(description),
                ),
        )
}

fn custom_subpanel(
    theme: Theme,
    draft: &SessionAccessPolicy,
    on_draft: SessionAccessHandler,
    on_add_rule: ClickHandler,
    path_input: gpui::Entity<crate::components::TextInput>,
) -> impl IntoElement {
    let mut rules_col = div().flex().flex_col().gap(px(4.));
    if draft.extra_fs_rules.is_empty() {
        rules_col = rules_col.child(
            div()
                .font_family(FONT_SANS)
                .text_size(px(10.5))
                .text_color(theme.muted_foreground)
                .child("No extra folders granted yet."),
        );
    } else {
        for (idx, rule) in draft.extra_fs_rules.iter().enumerate() {
            let toggle_bit = |which: &'static str, active: bool| {
                let mut next = draft.clone();
                if let Some(r) = next.extra_fs_rules.get_mut(idx) {
                    match which {
                        "R" => r.read = !r.read,
                        "W" => r.write = !r.write,
                        "X" => r.exec = !r.exec,
                        _ => {}
                    }
                }
                let cb = on_draft.clone();
                div()
                    .id(format!("access-rule-{idx}-{which}"))
                    .px(px(5.))
                    .py(px(1.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(if active {
                        theme.warning.opacity(0.6)
                    } else {
                        theme.border
                    })
                    .bg(if active {
                        theme.warning.opacity(0.16)
                    } else {
                        theme.card.opacity(0.4)
                    })
                    .font_family(FONT_MONO)
                    .text_size(px(9.5))
                    .text_color(if active {
                        theme.warning
                    } else {
                        theme.muted_foreground
                    })
                    .cursor_pointer()
                    .on_click(move |e, w, cx| cb(next.clone(), e, w, cx))
                    .child(which)
            };
            let mut removed = draft.clone();
            removed.extra_fs_rules.remove(idx);
            let on_remove = on_draft.clone();
            rules_col = rules_col.child(
                div()
                    .w_full()
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .bg(theme.card.opacity(0.65))
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .font_family(FONT_MONO)
                            .text_size(px(10.5))
                            .text_color(theme.foreground)
                            .child(rule.path.clone()),
                    )
                    .child(toggle_bit("R", rule.read))
                    .child(toggle_bit("W", rule.write))
                    .child(toggle_bit("X", rule.exec))
                    .child(
                        div()
                            .id(format!("access-rule-del-{idx}"))
                            .px(px(4.))
                            .rounded(px(3.))
                            .font_family(FONT_SANS)
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.subtle).text_color(theme.destructive))
                            .on_click(move |e, w, cx| on_remove(removed.clone(), e, w, cx))
                            .child("×"),
                    ),
            );
        }
    }

    let mut toggled_localhost = draft.clone();
    toggled_localhost.allow_localhost = !draft.allow_localhost;
    let on_localhost = on_draft.clone();

    div()
        .p(px(9.))
        .rounded(px(7.))
        .bg(theme.warning.opacity(0.07))
        .border_1()
        .border_color(theme.warning.opacity(0.32))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .font_family(FONT_SANS)
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(11.))
                .text_color(theme.foreground)
                .child("Extra paths for this session"),
        )
        .child(rules_col)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .rounded(px(5.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.card)
                        .child(path_input),
                )
                .child(
                    div()
                        .id("access-add-rule")
                        .debug_selector(|| "access-add-rule".into())
                        .px(px(9.))
                        .py(px(5.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.card)
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(11.))
                        .text_color(theme.foreground)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.subtle))
                        .on_click(move |e, w, cx| on_add_rule(e, w, cx))
                        .child("Add"),
                ),
        )
        .child(popover_toggle(
            theme,
            "access-toggle-localhost",
            "Allow localhost / 127.0.0.1",
            "Connect to local dev servers, databases, or local LLM endpoints.",
            draft.allow_localhost,
            theme.warning,
            Rc::new(move |e, w, cx| on_localhost(toggled_localhost.clone(), e, w, cx)),
        ))
}

fn full_host_subpanel(
    theme: Theme,
    draft: &SessionAccessPolicy,
    allow_host: bool,
    on_draft: SessionAccessHandler,
    on_open_dev_settings: ClickHandler,
) -> impl IntoElement {
    if !allow_host {
        return div()
            .p(px(10.))
            .rounded(px(7.))
            .bg(theme.destructive.opacity(0.08))
            .border_1()
            .border_color(theme.destructive.opacity(0.35))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .font_family(FONT_SANS)
                    .text_size(px(11.5))
                    .text_color(theme.foreground)
                    .child("Full Computer mode is disabled by server policy."),
            )
            .child(
                div()
                    .id("access-open-dev-settings")
                    .self_start()
                    .px(px(9.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(theme.destructive.opacity(0.5))
                    .bg(theme.destructive.opacity(0.14))
                    .font_family(FONT_SANS)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(11.))
                    .text_color(theme.destructive)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.88))
                    .on_click(move |e, w, cx| on_open_dev_settings(e, w, cx))
                    .child("Open Development settings"),
            );
    }

    let scope_btn =
        |id: &'static str, label: &'static str, selected: bool, next_scope: HostAccessScope| {
            let mut next = draft.clone();
            next.scope = next_scope;
            let cb = on_draft.clone();
            div()
                .id(id)
                .flex_1()
                .py(px(5.))
                .rounded(px(5.))
                .border_1()
                .border_color(if selected {
                    theme.destructive.opacity(0.75)
                } else {
                    theme.border
                })
                .bg(if selected {
                    theme.destructive.opacity(0.18)
                } else {
                    theme.card.opacity(0.5)
                })
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_SANS)
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_size(px(11.))
                .text_color(if selected {
                    theme.destructive
                } else {
                    theme.muted_foreground
                })
                .cursor_pointer()
                .hover(|s| s.bg(theme.destructive.opacity(0.14)))
                .on_click(move |e, w, cx| cb(next.clone(), e, w, cx))
                .child(label)
        };

    let now_unix = chrono::Utc::now().timestamp();
    let mut toggled_guard = draft.clone();
    toggled_guard.credential_guard = !draft.credential_guard;
    let on_guard = on_draft.clone();

    let mut toggled_subagents = draft.clone();
    toggled_subagents.subagents_inherit = !draft.subagents_inherit;
    let on_subagents = on_draft.clone();

    div()
        .p(px(10.))
        .rounded(px(7.))
        .bg(theme.destructive.opacity(0.08))
        .border_1()
        .border_color(theme.destructive.opacity(0.35))
        .flex()
        .flex_col()
        .gap(px(9.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(11.))
                        .text_color(theme.foreground)
                        .child("Duration"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(scope_btn(
                            "scope-single-turn",
                            "Next turn",
                            matches!(draft.scope, HostAccessScope::SingleTurn),
                            HostAccessScope::SingleTurn,
                        ))
                        .child(scope_btn(
                            "scope-timed-30m",
                            "30 min",
                            matches!(draft.scope, HostAccessScope::Timed { .. }),
                            HostAccessScope::Timed {
                                expires_at_unix: now_unix + 1800,
                            },
                        ))
                        .child(scope_btn(
                            "scope-session",
                            "This session",
                            matches!(draft.scope, HostAccessScope::Session),
                            HostAccessScope::Session,
                        )),
                ),
        )
        .child(popover_toggle(
            theme,
            "access-toggle-cred-guard",
            "Keep Credential Guard",
            "Block ~/.ssh, Keychains, protected paths, and ri's database while allowing host access.",
            draft.credential_guard,
            theme.warning,
            Rc::new(move |e, w, cx| on_guard(toggled_guard.clone(), e, w, cx)),
        ))
        .child(popover_toggle(
            theme,
            "access-toggle-subagents",
            "Allow subagents to inherit",
            "Off by default — delegated subagents stay inside the Workspace Cage.",
            draft.subagents_inherit,
            theme.destructive,
            Rc::new(move |e, w, cx| on_subagents(toggled_subagents.clone(), e, w, cx)),
        ))
}

fn popover_toggle(
    theme: Theme,
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    checked: bool,
    accent: gpui::Rgba,
    on_click: ClickHandler,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_start()
        .gap(px(8.))
        .cursor_pointer()
        .on_click(move |e, w, cx| on_click(e, w, cx))
        .child(
            div()
                .mt(px(2.))
                .size(px(14.))
                .flex_shrink_0()
                .rounded(px(3.))
                .border_1()
                .border_color(if checked { accent } else { theme.border })
                .bg(if checked {
                    accent.opacity(0.22)
                } else {
                    theme.card.opacity(0.5)
                })
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_SANS)
                .font_weight(FontWeight::BOLD)
                .text_size(px(10.))
                .text_color(accent)
                .child(if checked { "✓" } else { "" }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(11.))
                        .text_color(theme.foreground)
                        .child(title),
                )
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_size(px(10.))
                        .text_color(theme.muted_foreground)
                        .child(subtitle),
                ),
        )
}
