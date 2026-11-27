use crate::callbacks::{ClickHandler, UsageTabHandler};

use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    div, prelude::*, px, relative,
};

use crate::components::{ICON_MD, Icon, icon_at};
use crate::state::{AppState, UsageTab};
use crate::theme::{FONT_SANS, Theme};

pub fn usage_page(
    theme: Theme,
    state: &AppState,
    on_tab: UsageTabHandler,
    on_back: ClickHandler,
) -> impl IntoElement {
    let tab = state.usage_tab;
    div()
        .id("usage")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_6()
        .bg(theme.surface_canvas(state.frost))
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .id("usage-back")
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent))
                        .on_click({
                            let cb = on_back.clone();
                            move |e, w, cx| cb(e, w, cx)
                        })
                        .child(
                            icon_at(Icon::ArrowLeft, ICON_MD).text_color(theme.muted_foreground),
                        ),
                )
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Usage"),
                )
                .child(
                    div()
                        .ml_auto()
                        .flex()
                        .gap_1()
                        .p_1()
                        .rounded_lg()
                        .bg(theme.muted)
                        .children(
                            [UsageTab::Overview, UsageTab::ByModel, UsageTab::Log]
                                .into_iter()
                                .map({
                                    let on_tab = on_tab.clone();
                                    move |item| {
                                        let active = item == tab;
                                        let on_tab = on_tab.clone();
                                        div()
                                            .id(format!("usage-tab-{}", item.as_str()))
                                            .px_3()
                                            .py_1()
                                            .rounded_md()
                                            .bg(if active {
                                                theme.background
                                            } else {
                                                theme.muted
                                            })
                                            .text_xs()
                                            .text_color(if active {
                                                theme.foreground
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .cursor_pointer()
                                            .on_click(move |e, w, cx| on_tab(item, e, w, cx))
                                            .child(item.as_str())
                                    }
                                }),
                        ),
                ),
        )
        .when_some(state.usage.clone(), |el, u| {
            let max = *[
                u.total_prompt_tokens,
                u.total_completion_tokens,
                u.cache_hit_tokens,
                u.cache_miss_tokens,
                u.request_count,
            ]
            .iter()
            .max()
            .unwrap_or(&1)
            .max(&1);
            el.when(tab == UsageTab::Overview, |el| {
                el.child(metric(theme, "Prompt tokens", u.total_prompt_tokens, max))
                    .child(metric(
                        theme,
                        "Completion tokens",
                        u.total_completion_tokens,
                        max,
                    ))
                    .child(metric(theme, "Cache hit", u.cache_hit_tokens, max))
                    .child(metric(theme, "Cache miss", u.cache_miss_tokens, max))
                    .child(metric(theme, "Requests", u.request_count, max))
                    .when(!u.balances.is_empty(), |el| {
                        el.child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child("Balances"),
                        )
                        .children(u.balances.iter().cloned().map(|b| {
                            row_text(theme, b.provider, format!("{} {}", b.balance, b.currency))
                        }))
                    })
                    .when(!u.daily.is_empty(), |el| {
                        el.child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child("Daily"),
                        )
                        .children(
                            u.daily.iter().rev().take(30).cloned().map(|d| {
                                row_text(
                                    theme,
                                    d.date,
                                    format!(
                                        "hit {} · miss {} · out {}",
                                        d.cache_hit_tokens,
                                        d.cache_miss_tokens,
                                        d.completion_tokens
                                    ),
                                )
                            }),
                        )
                    })
            })
            .when(tab == UsageTab::ByModel, |el| {
                el.when(u.model_costs.is_empty(), |el| {
                    el.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("No per-model usage yet."),
                    )
                })
                .children(u.model_costs.iter().cloned().map(|m| {
                    row_text(
                        theme,
                        m.model,
                        format!("{} in / {} out", m.prompt_tokens, m.completion_tokens),
                    )
                }))
            })
            .when(tab == UsageTab::Log, |el| {
                el.when(u.recent.is_empty(), |el| {
                    el.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("No recent requests."),
                    )
                })
                .children(
                    u.recent.iter().take(50).cloned().map(|r| {
                        row_text(theme, format!("{} · {}", r.model, r.provider), r.timestamp)
                    }),
                )
            })
        })
        .when(state.usage.is_none(), |el| {
            el.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Unable to load usage data. Connect and retry."),
            )
        })
}

fn row_text(theme: Theme, k: impl Into<String>, v: impl Into<String>) -> impl IntoElement {
    div()
        .flex()
        .justify_between()
        .gap_4()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(k.into()),
        )
        .child(
            div()
                .flex_shrink_0()
                .max_w(px(160.))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_sm()
                .text_color(theme.foreground)
                .child(v.into()),
        )
}

fn metric(theme: Theme, label: &'static str, value: u64, max: u64) -> impl IntoElement {
    let share = if max == 0 {
        0.0
    } else {
        (value as f32 / max as f32).clamp(0.0, 1.0)
    };
    div()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(value.to_string()),
                ),
        )
        .child(
            div()
                .h(px(8.))
                .w_full()
                .rounded_full()
                .bg(theme.muted)
                .when(share > 0.0, |el| {
                    el.child(
                        div()
                            .h_full()
                            .w(relative(share))
                            .rounded_full()
                            .bg(theme.primary),
                    )
                }),
        )
}
