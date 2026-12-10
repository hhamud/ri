use crate::callbacks::ClickHandler;

use gpui::{
    ExternalPaths, FontWeight, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    StatefulInteractiveElement, Styled, div, prelude::*, px,
};
use ri_sdk::config::{ThinkingLevel, model_supports_reasoning_effort};
use ri_sdk::protocol::PromptMode;

use super::{ComposerHandlers, READING_PX, column_side, turn_metrics};
use crate::components::{ICON_XS, Icon, MENU_WIDTH, click_away, icon_at, menu_shell};
use crate::state::AppState;
use crate::theme::{FONT_MONO, FONT_SANS, Theme};
use crate::views::limits::limit_ring;

mod access;
mod menus;
mod palette;
mod queue;
use access::access_chip;
pub(crate) use menus::{filtered_models, model_filter_shown, model_row_item_index};
use menus::{model_menu, short_model_name, thinking_menu};
use palette::{SkillPalette, SkillPaletteHandlers};

pub fn context_bar(_theme: Theme, _state: &AppState) -> impl IntoElement {
    div().id("context-bar")
}

pub(in crate::views::chat) fn fmt_tokens(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f32 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f32 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn queued_arrow(mode: &PromptMode) -> &'static str {
    match mode {
        PromptMode::FollowUp => "↳",
        PromptMode::Steer => "→",
    }
}

pub(in crate::views::chat) fn composer_hint(
    state: &AppState,
    show_steer_hint: bool,
    connected: bool,
    status: &str,
) -> String {
    if state.active_subagent_parent().is_some() {
        return if connected {
            "Enter to send to this subagent · Shift Enter for a new line".to_string()
        } else {
            status.to_string()
        };
    }
    if show_steer_hint {
        "Enter to steer · Queue adds a follow-up".to_string()
    } else if !connected {
        status.to_string()
    } else {
        "Enter to send · Shift Enter for a new line · /skills for skills".to_string()
    }
}

pub struct ComposerChrome<'a> {
    theme: Theme,
    state: &'a AppState,
    draft: &'a str,
    width_px: f32,
    palette_scroll: &'a ScrollHandle,
    handlers: ComposerHandlers,
    steer_hint: bool,
}

impl<'a> ComposerChrome<'a> {
    pub fn new(
        theme: Theme,
        state: &'a AppState,
        draft: &'a str,
        width_px: f32,
        palette_scroll: &'a ScrollHandle,
        handlers: ComposerHandlers,
    ) -> Self {
        Self {
            theme,
            state,
            draft,
            width_px,
            palette_scroll,
            handlers,
            steer_hint: false,
        }
    }

    #[must_use]
    pub fn steer_hint(mut self, show: bool) -> Self {
        self.steer_hint = show;
        self
    }

    pub fn render(self, input: impl IntoElement) -> impl IntoElement {
        let Self {
            theme,
            state,
            draft,
            width_px,
            palette_scroll,
            handlers,
            steer_hint: show_steer_hint,
        } = self;
        let draft_empty = draft.trim().is_empty() && state.selected_skill.is_none();
        let palette_query = state.skill_palette.query(draft).map(str::to_string);
        let connected = state.status == crate::state::ConnectionStatus::Connected;
        let processing = state
            .current_session()
            .map(|s| s.is_processing)
            .unwrap_or(false);
        let queued = state
            .current_session()
            .map(|s| s.queued_prompts.clone())
            .unwrap_or_default();
        let session = state.current_session();
        let model = session
            .map(|s| s.active_model.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| state.models.first().map(|m| m.id.clone()))
            .unwrap_or_else(|| "No model".into());
        let active_provider = state
            .models
            .iter()
            .find(|candidate| candidate.id == model)
            .map(|candidate| candidate.provider.clone());
        let ring_window = state
            .limits
            .as_ref()
            .and_then(|limits| limits.ring_window(active_provider.as_deref()))
            .cloned();
        let thinking = session
            .map(|s| s.thinking_level)
            .or(state.pending_thinking_level)
            .unwrap_or(ThinkingLevel::High);
        let show_thinking = model_supports_reasoning_effort(&model);
        let short_model = short_model_name(&model);
        let status = state.status.as_str();
        let _status_color = match state.status {
            crate::state::ConnectionStatus::Connected => theme.success,
            crate::state::ConnectionStatus::Connecting => theme.warning,
            crate::state::ConnectionStatus::Disconnected => theme.destructive,
        };
        let editing = session.map(|s| s.pending_edit_index >= 0).unwrap_or(false);
        let can_upload = state
            .active_workspace_id
            .as_deref()
            .is_some_and(|id| id != "general" && !id.is_empty());
        let selector = |id: &'static str, label: String, on_click: ClickHandler| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .px(px(5.))
                .py(px(4.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .gap(px(3.))
                .cursor_pointer()
                .font_family(FONT_SANS)
                .text_size(px(11.))
                .text_color(theme.muted_foreground)
                .hover(|style| style.bg(theme.subtle).text_color(theme.foreground))
                .on_click(move |event, window, cx| on_click(event, window, cx))
                .child(label)
                .child(icon_at(Icon::ChevronDown, ICON_XS).text_color(theme.brand))
        };
        let model_chip = click_away(
            state.model_menu_open || state.thinking_menu_open,
            handlers.on_press_away.clone(),
        )
        .relative()
        .flex_shrink_0()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(selector(
                    "model-chip",
                    short_model.clone(),
                    handlers.on_model_menu.clone(),
                ))
                .when(show_thinking, |el| {
                    el.child(
                        div()
                            .font_family(FONT_SANS)
                            .text_size(px(12.))
                            .text_color(theme.border)
                            .child("/"),
                    )
                    .child(selector(
                        "thinking-chip",
                        thinking.display_name().to_string(),
                        handlers.on_thinking_menu.clone(),
                    ))
                }),
        )
        .when(state.model_menu_open, |el| {
            el.child(gpui::deferred(model_menu(theme, state, &handlers)))
        })
        .when(state.thinking_menu_open && show_thinking, |el| {
            el.child(gpui::deferred(thinking_menu(
                theme,
                state.frost,
                thinking,
                handlers.on_select_thinking.clone(),
            )))
        });
        let access_mode = session.map(|s| s.access_policy.mode).unwrap_or_default();
        let access_chip_el = access_chip(theme, state, &handlers);
        let can_send = connected && !draft_empty;
        let metrics = turn_metrics(width_px);
        let is_full_host = access_mode == ri_sdk::protocol::SessionAccessMode::FullHost;
        let send_label = if processing {
            "Queue"
        } else if is_full_host {
            "⚡ Send"
        } else {
            "Send"
        };
        let composer_border = match access_mode {
            ri_sdk::protocol::SessionAccessMode::Workspace => theme.border,
            ri_sdk::protocol::SessionAccessMode::Custom => theme.warning.opacity(0.65),
            ri_sdk::protocol::SessionAccessMode::FullHost => theme.destructive.opacity(0.75),
        };
        let send_bg = if !processing && is_full_host {
            theme.destructive
        } else {
            theme.primary
        };
        let send_fg = if !processing && is_full_host {
            theme.destructive_foreground
        } else {
            theme.primary_foreground
        };
        div()
            .id("composer")
            .w_full()
            .pt(px(15.))
            .px(px(column_side(width_px)))
            .pb(px(16.))
            .bg(theme.surface_canvas(state.frost))
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .on_drop({
                let cb = handlers.on_drop_paths.clone();
                move |paths: &ExternalPaths, w, cx| {
                    cb(paths.paths().to_vec(), w, cx);
                }
            })
            .child(
                div().w_full().flex().flex_row().justify_center().child(
                    div()
                        .w_full()
                        .max_w(px(READING_PX))
                        .flex()
                        .flex_row()
                        .child(div().w(px(metrics.composer_inset)).flex_shrink_0())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .when(editing, |el| {
                                    el.child(
                                        div().w_full().text_xs().text_color(theme.warning).child(
                                            "Editing message — send to regenerate from here",
                                        ),
                                    )
                                })
                                .when_some(state.attach_error.clone(), |el, err| {
                                    el.child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_xs()
                                                    .text_color(theme.destructive)
                                                    .child(err),
                                            )
                                            .child(
                                                div()
                                                    .id("clear-attach-error")
                                                    .px_1()
                                                    .rounded_md()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(theme.accent))
                                                    .on_click({
                                                        let cb =
                                                            handlers.on_clear_attach_error.clone();
                                                        move |e, w, cx| cb(e, w, cx)
                                                    })
                                                    .child("×"),
                                            ),
                                    )
                                })
                                .when_some(palette_query, {
                                    let palette_handlers = SkillPaletteHandlers {
                                        on_select: handlers.on_select_skill.clone(),
                                        on_new: handlers.on_new_skill.clone(),
                                        on_edit: handlers.on_edit_skill.clone(),
                                        on_import: handlers.on_import_skill.clone(),
                                        on_refresh: handlers.on_refresh_skill.clone(),
                                    };
                                    move |el, query| {
                                        el.child(
                                            SkillPalette::new(
                                                theme,
                                                state,
                                                query,
                                                palette_scroll,
                                                palette_handlers,
                                            )
                                            .render(),
                                        )
                                    }
                                })
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .when(!queued.is_empty(), {
                                            let ster = handlers.on_ster_qued.clone();
                                            let remove = handlers.on_remove_qued.clone();
                                            let move_ = handlers.on_move_qued.clone();
                                            move |el| {
                                                el.child(queue::queued_prompts(
                                                    theme, queued, ster, remove, move_,
                                                ))
                                            }
                                        })
                                        .child(
                                            div()
                                                .id("composer-field")
                                                .debug_selector(|| "composer-field".into())
                                                .w_full()
                                                .border_1()
                                                .border_color(composer_border)
                                                .bg(theme.surface_pop(state.frost))
                                                .flex()
                                                .flex_col()
                                                .when_some(state.selected_skill.clone(), {
                                                    let on_clear_skill =
                                                        handlers.on_clear_skill.clone();
                                                    move |el, skill| {
                                                        el.child(queue::selected_skill_chip(
                                                            theme,
                                                            &skill,
                                                            on_clear_skill.clone(),
                                                        ))
                                                    }
                                                })
                                                .child(div().w_full().min_w_0().child(input))
                                                .when(!state.pending_attachments.is_empty(), |el| {
                                                    el.child(queue::attachment_row(
                                                        theme,
                                                        &state.pending_attachments,
                                                        handlers.on_remove_attachment.clone(),
                                                    ))
                                                })
                                                .child(
                                                    div()
                                                        .min_h(px(38.))
                                                        .px(px(8.))
                                                        .pb(px(7.))
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(8.))
                                                        .child(
                                                            div()
                                                                .id("attach")
                                                                .px(px(5.))
                                                                .py(px(4.))
                                                                .rounded(px(4.))
                                                                .flex()
                                                                .items_center()
                                                                .gap(px(4.))
                                                                .font_family(FONT_SANS)
                                                                .text_size(px(11.))
                                                                .text_color(theme.muted_foreground)
                                                                .opacity(if can_upload {
                                                                    1.
                                                                } else {
                                                                    0.43
                                                                })
                                                                .cursor_pointer()
                                                                .hover(|style| {
                                                                    style
                                                                        .bg(theme.subtle)
                                                                        .text_color(
                                                                            theme.foreground,
                                                                        )
                                                                })
                                                                .on_click({
                                                                    let cb =
                                                                        handlers.on_attach.clone();
                                                                    move |event, window, cx| {
                                                                        cb(event, window, cx)
                                                                    }
                                                                })
                                                                .child("+")
                                                                .when(width_px > 560., |el| {
                                                                    el.child("Add file")
                                                                }),
                                                        )
                                                        .child(model_chip)
                                                        .child(access_chip_el)
                                                        .child(limit_ring(
                                                            theme,
                                                            ring_window.as_ref(),
                                                        ))
                                                        .when(processing, |el| {
                                                            el.child(
                                                                div()
                                                                    .id("interrupt")
                                                                    .ml_auto()
                                                                    .px(px(10.))
                                                                    .py(px(5.))
                                                                    .rounded(px(4.))
                                                                    .border_1()
                                                                    .border_color(theme.border)
                                                                    .bg(theme.card)
                                                                    .font_family(FONT_SANS)
                                                                    .text_size(px(11.))
                                                                    .text_color(theme.foreground)
                                                                    .cursor_pointer()
                                                                    .hover(|style| {
                                                                        style.bg(theme.subtle)
                                                                    })
                                                                    .on_click({
                                                                        let cb = handlers
                                                                            .on_stop
                                                                            .clone();
                                                                        move |event, window, cx| {
                                                                            cb(event, window, cx)
                                                                        }
                                                                    })
                                                                    .child("Stop"),
                                                            )
                                                        })
                                                        .when(handlers.qued_count > 0, |el| {
                                                            el.child(
                                                                div()
                                                                    .id("qued-count")
                                                                    .debug_selector(|| {
                                                                        "qued-count".into()
                                                                    })
                                                                    .flex_shrink_0()
                                                                    .px(px(6.))
                                                                    .py(px(3.))
                                                                    .rounded(px(4.))
                                                                    .border_1()
                                                                    .border_color(theme.border)
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(px(9.5))
                                                                    .text_color(
                                                                        theme.muted_foreground,
                                                                    )
                                                                    .child(format!(
                                                                        "{} qued",
                                                                        handlers.qued_count
                                                                    )),
                                                            )
                                                        })
                                                        .child(
                                                            div()
                                                                .id("send")
                                                                .debug_selector(|| "send".into())
                                                                .when(!processing, |el| {
                                                                    el.ml_auto()
                                                                })
                                                                .min_w(px(54.))
                                                                .px(px(11.))
                                                                .py(px(5.))
                                                                .rounded(px(4.))
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .bg(send_bg)
                                                                .font_family(FONT_SANS)
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_size(px(11.))
                                                                .text_color(send_fg)
                                                                .opacity(if can_send {
                                                                    1.
                                                                } else {
                                                                    0.43
                                                                })
                                                                .when(can_send, |el| {
                                                                    el.cursor_pointer().on_click({
                                                                        let cb = handlers
                                                                            .on_send
                                                                            .clone();
                                                                        move |event, window, cx| {
                                                                            cb(event, window, cx)
                                                                        }
                                                                    })
                                                                })
                                                                .child(send_label),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .mt(px(7.))
                                                .font_family(FONT_SANS)
                                                .text_size(px(10.))
                                                .text_color(theme.muted_foreground)
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .child(composer_hint(
                                                    state,
                                                    show_steer_hint,
                                                    connected,
                                                    status,
                                                )),
                                        ),
                                ),
                        ),
                ),
            )
    }
}
