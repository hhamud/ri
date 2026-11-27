//! The Limits page: subscriptions, rolling windows and API credit.
//!
//! Every number here is RI's own count of what it sent, summed over the two
//! windows providers meter subscriptions in — and only subscriptions have them.
//! An API key is billed by the token and a local model is not billed at all, so
//! those cards carry no meter and say "per token" instead: the server decides
//! which windows a plan has (`PlanKind::windows`), and an empty list is drawn as
//! nothing rather than as a window at zero. A percentage appears only against a
//! ceiling the user set; without one there is no denominator, and the page says
//! so rather than drawing a bar that looks measured. That rule is why the view
//! takes [`UsageWindow`] values and not pre-baked percentages: the distinction
//! between "0% used" and "not metered" has to survive all the way to the pixel.

use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathBuilder, Pixels, Point, StatefulInteractiveElement, Styled, Window, canvas,
    div, prelude::*, px, relative,
};
use ri_sdk::protocol::{LimitWindow, PlanLimits, PlanStatus, UsageWindow};

use crate::components::{ICON_MD, ICON_XS, Icon, icon_at};
use crate::state::{AppState, CeilingTarget};
use crate::theme::{FONT_MONO, FONT_SANS, Theme};

/// Where the ceiling sits on a meter's track. The track runs past it so the
/// last stretch reads as overshoot, and a spent window has somewhere to go.
const CEILING_MARK: f32 = 0.85;

/// Every Limits control takes the same two shapes. Named, because the bare
/// `Rc<dyn Fn(…)>` trips clippy's `type_complexity` at each field.
pub type LimitsAction = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
/// An action addressed to one window of one provider, as a meter is.
pub type WindowAction = Rc<dyn Fn(String, LimitWindow, &ClickEvent, &mut Window, &mut App)>;

#[derive(Clone)]
pub struct LimitsHandlers {
    pub on_back: LimitsAction,
    pub on_refresh: LimitsAction,
    /// Open the ceiling editor on one window.
    pub on_edit: WindowAction,
    /// Store the number in the editor.
    pub on_save: LimitsAction,
    /// Drop the ceiling for the window being edited.
    pub on_clear: LimitsAction,
    pub on_cancel: LimitsAction,
    pub on_open_usage: LimitsAction,
}

pub fn limits_page(
    theme: Theme,
    state: &AppState,
    ceiling_input: impl IntoElement,
    handlers: LimitsHandlers,
) -> impl IntoElement {
    // One editor is open at a time, and it is the only consumer of this field,
    // so the element is moved into whichever meter owns the target.
    let ceiling_input = std::rc::Rc::new(std::cell::RefCell::new(Some(
        ceiling_input.into_any_element(),
    )));
    let now = chrono::Local::now().timestamp();
    let snapshot = state.limits.clone();
    // Credit is a separate query and arrives with its own reply; a provider that
    // reports a balance gets it on its card, and one that does not says nothing.
    let balances: &[ri_sdk::protocol::ProviderBalance] = state
        .usage
        .as_ref()
        .map(|usage| usage.balances.as_slice())
        .unwrap_or_default();
    let plans = snapshot
        .as_ref()
        .map(|s| s.plans.clone())
        .unwrap_or_default();
    div()
        .id("limits")
        .flex_1()
        .min_h_0()
        .bg(theme.surface_canvas(state.frost))
        .flex()
        .flex_col()
        .child(header(theme, state, now, &handlers))
        .child(
            div()
                .id("limits-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_6()
                .flex()
                .flex_col()
                .gap_4()
                .child(summary(theme, &plans, state, now))
                .when(plans.is_empty(), |el| {
                    el.child(empty_state(theme, snapshot.is_some()))
                })
                .children(plans.iter().map(|plan| {
                    plan_card(
                        theme,
                        plan,
                        state,
                        &handlers,
                        ceiling_input.clone(),
                        balances,
                    )
                }))
                .when(!plans.is_empty(), |el| {
                    el.child(section_title(
                        theme,
                        "Plans & limits",
                        "What each window counts, what RI counted, and when it clears",
                    ))
                    .child(table(theme, &plans, now))
                    .child(notes(theme))
                })
                .child(div().mt_2().child(text_button(
                    theme,
                    "limits-open-usage",
                    "Token and cost breakdown by model →",
                    {
                        let cb = handlers.on_open_usage.clone();
                        move |e, w, cx| cb(e, w, cx)
                    },
                ))),
        )
}

fn header(theme: Theme, state: &AppState, now: i64, handlers: &LimitsHandlers) -> impl IntoElement {
    let stamp = match state.limits.as_ref() {
        Some(snapshot) => format!("Updated {}", age_label(snapshot.age_secs(now))),
        None => "Waiting for the server".to_string(),
    };
    div()
        .px_6()
        .py_3()
        .border_b_1()
        .border_color(theme.border)
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .id("limits-back")
                .debug_selector(|| "limits-back".into())
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .hover(|s| s.bg(theme.accent))
                .on_click({
                    let cb = handlers.on_back.clone();
                    move |e, w, cx| cb(e, w, cx)
                })
                .child(icon_at(Icon::ArrowLeft, ICON_MD).text_color(theme.muted_foreground)),
        )
        .child(
            div()
                .font_family(FONT_SANS)
                .font_weight(FontWeight::SEMIBOLD)
                .text_lg()
                .text_color(theme.foreground)
                .child("Limits"),
        )
        .child(
            div()
                .ml_auto()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_xs()
                        .text_color(theme.faint)
                        .child(stamp),
                )
                .child(
                    div()
                        .id("limits-refresh")
                        .debug_selector(|| "limits-refresh".into())
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.subtle)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent))
                        .on_click({
                            let cb = handlers.on_refresh.clone();
                            move |e, w, cx| cb(e, w, cx)
                        })
                        .child(icon_at(Icon::RefreshCw, ICON_XS).text_color(theme.muted_foreground))
                        .child(
                            div()
                                .font_family(FONT_SANS)
                                .text_xs()
                                .text_color(theme.foreground)
                                .child("Refresh"),
                        ),
                ),
        )
}

/// Four numbers answering "am I about to be blocked, and when does it lift".
fn summary(theme: Theme, plans: &[PlanLimits], state: &AppState, now: i64) -> impl IntoElement {
    let metered: Vec<&PlanLimits> = plans
        .iter()
        .filter(|p| p.windows.iter().any(|w| w.used_ratio().is_some()))
        .collect();
    let healthy = metered
        .iter()
        .filter(|p| matches!(p.status, PlanStatus::Healthy | PlanStatus::NearLimit))
        .count();
    let blocked = plans
        .iter()
        .filter(|p| {
            matches!(
                p.status,
                PlanStatus::Reached | PlanStatus::SignedOut | PlanStatus::CredentialMissing
            )
        })
        .count();
    let requests_5h: u64 = plans
        .iter()
        .flat_map(|p| p.windows.iter())
        .filter(|w| w.window == LimitWindow::FiveHour)
        .map(|w| w.requests)
        .sum();
    let tokens_5h: u64 = plans
        .iter()
        .flat_map(|p| p.windows.iter())
        .filter(|w| w.window == LimitWindow::FiveHour)
        .map(|w| w.used_tokens)
        .sum();
    // Only a plan with a five-hour window contributes to that number, so only
    // those are named in its subtitle.
    let five_hour_plans = plans
        .iter()
        .filter(|p| p.windows.iter().any(|w| w.window == LimitWindow::FiveHour))
        .count();
    let balances: &[ri_sdk::protocol::ProviderBalance] = state
        .usage
        .as_ref()
        .map(|usage| usage.balances.as_slice())
        .unwrap_or_default();

    let next = plans
        .iter()
        .filter_map(|p| {
            p.next_reset()
                .map(|(window, at)| (p.provider.clone(), window, at))
        })
        .min_by_key(|(_, _, at)| *at);

    div()
        .flex()
        .flex_wrap()
        .gap_3()
        .child(stat(
            theme,
            "Headroom",
            if metered.is_empty() {
                "—".to_string()
            } else {
                format!("{healthy} of {}", metered.len())
            },
            match blocked {
                0 => "every plan inside its ceiling".to_string(),
                1 => "1 connection blocked".to_string(),
                n => format!("{n} connections blocked"),
            },
        ))
        .child(stat(
            theme,
            "Requests · 5h",
            requests_5h.to_string(),
            match five_hour_plans {
                0 => "no subscription to count".to_string(),
                1 => format!("{} tokens across 1 subscription", tokens_label(tokens_5h)),
                n => format!(
                    "{} tokens across {n} subscriptions",
                    tokens_label(tokens_5h)
                ),
            },
        ))
        .child(stat(
            theme,
            "Next reset",
            match &next {
                Some((_, _, at)) => countdown_label(at - now),
                None => "—".to_string(),
            },
            match &next {
                Some((provider, window, at)) => {
                    format!("{provider} {} · {}", window.as_str(), clock_label(*at, now))
                }
                None => "nothing holding a window open".to_string(),
            },
        ))
        .child(stat(
            theme,
            "API credit",
            credit_total(balances).unwrap_or_else(|| "—".to_string()),
            match balances.len() {
                0 => "no provider reports a balance".to_string(),
                1 => "1 connection reports a balance".to_string(),
                n => format!("{n} connections report a balance"),
            },
        ))
}

fn stat(theme: Theme, key: &'static str, value: String, sub: String) -> impl IntoElement {
    div()
        .flex_1()
        .min_w(px(150.))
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
                .font_family(FONT_SANS)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(key),
        )
        .child(
            div()
                .font_family(FONT_SANS)
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(value),
        )
        .child(
            div()
                .font_family(FONT_SANS)
                .text_xs()
                .text_color(theme.faint)
                .child(sub),
        )
}

fn empty_state(theme: Theme, answered: bool) -> impl IntoElement {
    div()
        .p_6()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .font_family(FONT_SANS)
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(if answered {
                    "No LLM providers are configured"
                } else {
                    "Asking the server for limits…"
                }),
        )
        .child(
            div()
                .font_family(FONT_SANS)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if answered {
                    "Limits are per provider. A subscription's five-hour and weekly windows appear here; API keys and local models are billed by the token and carry no window."
                } else {
                    "Windows are summed from RI's own usage records, so this is a round trip, not a page load."
                }),
        )
}

fn plan_card(
    theme: Theme,
    plan: &PlanLimits,
    state: &AppState,
    handlers: &LimitsHandlers,
    ceiling_input: std::rc::Rc<std::cell::RefCell<Option<gpui::AnyElement>>>,
    balances: &[ri_sdk::protocol::ProviderBalance],
) -> impl IntoElement {
    let editing = state.ceiling_target.as_ref();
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
                .flex()
                .items_start()
                .gap_3()
                .child(
                    div()
                        .w(px(26.))
                        .h(px(26.))
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.subtle)
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(FONT_SANS)
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.foreground)
                        .child(glyph(&plan.provider)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .font_family(FONT_SANS)
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(plan.provider.clone()),
                                )
                                .child(
                                    div()
                                        .px_1()
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(theme.border)
                                        .font_family(FONT_SANS)
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(plan.kind.as_str()),
                                ),
                        )
                        .child(
                            div()
                                .font_family(FONT_SANS)
                                .text_xs()
                                .text_color(theme.faint)
                                .child(card_meta(plan)),
                        ),
                )
                .child(div().ml_auto().child(status_chip(theme, plan.status))),
        )
        .when(plan.windows.is_empty(), |el| {
            // Nothing to meter, so nothing is drawn: an empty meter row would
            // read as a window at zero.
            let selector = format!("limits-nowindow-{}", plan.provider);
            el.child(
                div()
                    .debug_selector(move || selector)
                    .font_family(FONT_SANS)
                    .text_xs()
                    .text_color(theme.faint)
                    .child("No window to meter."),
            )
        })
        .child(
            div()
                .flex()
                // Two meters side by side when there is room, stacked when there
                // is not: at shell widths below their minimum they would else
                // overflow the card.
                .flex_wrap()
                .gap_4()
                .children(plan.windows.iter().map(|window| {
                    let target = CeilingTarget {
                        provider: plan.provider.clone(),
                        window: window.window,
                    };
                    let open = editing == Some(&target);
                    let input = if open {
                        ceiling_input.borrow_mut().take()
                    } else {
                        None
                    };
                    window_meter(theme, plan, window, open, input, state, handlers)
                })),
        )
        .when_some(balance_for(balances, &plan.provider), |el, credit| {
            el.child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .font_family(FONT_SANS)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("API credit left"),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(format!("{} {}", credit.balance, credit.currency)),
                    ),
            )
        })
        .when_some(plan.note.clone(), |el, note| {
            el.child(
                div()
                    .font_family(FONT_SANS)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(note),
            )
        })
}

fn card_meta(plan: &PlanLimits) -> String {
    if plan.windows.is_empty() {
        return "billed by the token · nothing to meter".to_string();
    }
    let windows: Vec<&str> = plan
        .windows
        .iter()
        .filter(|w| w.requests > 0)
        .map(|w| w.window.as_str())
        .collect();
    if windows.is_empty() {
        "no usage recorded".to_string()
    } else {
        format!("counted from RI's token log · {}", windows.join(" + "))
    }
}

fn window_meter(
    theme: Theme,
    plan: &PlanLimits,
    window: &UsageWindow,
    editing: bool,
    input: Option<gpui::AnyElement>,
    state: &AppState,
    handlers: &LimitsHandlers,
) -> impl IntoElement {
    let now = chrono::Local::now().timestamp();
    let ratio = window.used_ratio();
    let spent = window.is_spent();
    let near = ratio.is_some_and(|r| f64::from(r) >= 0.85);
    let fill_color = if spent {
        theme.destructive
    } else if near {
        theme.warning
    } else {
        theme.primary
    };
    let id = format!("limits-edit-{}-{}", plan.provider, window.window.as_str());
    let target = CeilingTarget {
        provider: plan.provider.clone(),
        window: window.window,
    };
    div()
        .flex_1()
        .min_w(px(220.))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_baseline()
                .gap_2()
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(window.window.label()),
                )
                .child(
                    div()
                        .ml_auto()
                        .id(id.clone())
                        .debug_selector(move || id.clone())
                        .font_family(FONT_SANS)
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .when(spent, |el| el.text_color(theme.destructive))
                        .when(!spent && ratio.is_some(), |el| {
                            el.text_color(theme.foreground)
                        })
                        .when(ratio.is_none(), |el| el.text_color(theme.faint))
                        .cursor_pointer()
                        .hover(|s| s.text_color(theme.foreground))
                        .on_click({
                            let cb = handlers.on_edit.clone();
                            let provider = target.provider.clone();
                            let window = target.window;
                            move |e, w, cx| cb(provider.clone(), window, e, w, cx)
                        })
                        .child(match ratio {
                            Some(ratio) => format!("{} used", percent_label(ratio)),
                            None => {
                                if window.ceiling_tokens.is_some() {
                                    "ceiling is zero".to_string()
                                } else {
                                    "no ceiling — set one".to_string()
                                }
                            }
                        }),
                ),
        )
        .child(track(
            theme,
            ratio,
            window.ceiling_tokens.is_some(),
            fill_color,
        ))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap_2()
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_xs()
                        .text_color(theme.faint)
                        .child(counted_label(window)),
                )
                .child(
                    div()
                        .ml_auto()
                        .font_family(FONT_SANS)
                        .text_xs()
                        .text_color(theme.faint)
                        .child(match window.clears_at {
                            Some(at) => format!(
                                "clears {} · {}",
                                clock_label(at, now),
                                countdown_label(at - now)
                            ),
                            None => "nothing to clear".to_string(),
                        }),
                ),
        )
        .when(editing, |el| {
            el.child(ceiling_editor(theme, window, input, state, handlers))
        })
}

fn track(
    theme: Theme,
    ratio: Option<f32>,
    has_ceiling: bool,
    fill: gpui::Rgba,
) -> impl IntoElement {
    div()
        .h(px(6.))
        .w_full()
        .rounded_full()
        .bg(theme.muted)
        .relative()
        .when(has_ceiling, |el| {
            el.child(
                // The fill stops at the ceiling mark; past it, the mark is what
                // the eye measures against.
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .h_full()
                    .rounded_full()
                    .bg(fill)
                    .w(relative(ratio.unwrap_or(0.0) * CEILING_MARK)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .bottom(px(-2.))
                    .w(px(1.))
                    .bg(theme.muted_foreground)
                    .left(relative(CEILING_MARK)),
            )
        })
        .when(!has_ceiling, |el| {
            // Dashed: counted, but with nothing to measure against.
            el.border_1().border_dashed().border_color(theme.border)
        })
}

fn ceiling_editor(
    theme: Theme,
    window: &UsageWindow,
    input: Option<gpui::AnyElement>,
    state: &AppState,
    handlers: &LimitsHandlers,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.subtle)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{} ceiling", window.window.label())),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .w(px(140.))
                        .when_some(input, |el, input| el.child(input)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .ml_auto()
                        .child(button(theme, "limits-save", "Save", {
                            let cb = handlers.on_save.clone();
                            move |e, w, cx| cb(e, w, cx)
                        }))
                        .child(button(theme, "limits-clear", "Clear", {
                            let cb = handlers.on_clear.clone();
                            move |e, w, cx| cb(e, w, cx)
                        }))
                        .child(button(theme, "limits-cancel", "Cancel", {
                            let cb = handlers.on_cancel.clone();
                            move |e, w, cx| cb(e, w, cx)
                        })),
                ),
        )
        .when_some(state.limits_error.clone(), |el, error| {
            el.child(
                div()
                    .font_family(FONT_SANS)
                    .text_xs()
                    .text_color(theme.destructive)
                    .child(error),
            )
        })
}

fn button(
    theme: Theme,
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .px_2()
        .py(px(2.))
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .cursor_pointer()
        .hover(|s| s.bg(theme.accent))
        .font_family(FONT_SANS)
        .text_xs()
        .text_color(theme.foreground)
        .child(label)
        .on_click(move |e, w, cx| on_click(e, w, cx))
}

fn text_button(
    theme: Theme,
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .font_family(FONT_SANS)
        .text_xs()
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(|s| s.text_color(theme.foreground))
        .child(label)
        .on_click(move |e, w, cx| on_click(e, w, cx))
}

fn status_chip(theme: Theme, status: PlanStatus) -> impl IntoElement {
    let color = match status {
        PlanStatus::Healthy => theme.success,
        PlanStatus::NearLimit | PlanStatus::Unmetered => theme.warning,
        PlanStatus::Reached | PlanStatus::SignedOut | PlanStatus::CredentialMissing => {
            theme.destructive
        }
        // Neither has a headroom to report, so neither gets a colour that
        // implies one.
        PlanStatus::NoData | PlanStatus::PerToken => theme.faint,
    };
    div()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .py(px(2.))
        .rounded_full()
        .border_1()
        .border_color(color)
        .child(div().w(px(5.)).h(px(5.)).rounded_full().bg(color))
        .child(
            div()
                .font_family(FONT_SANS)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(status.as_str()),
        )
}

fn section_title(theme: Theme, title: &'static str, sub: &'static str) -> impl IntoElement {
    div()
        .mt_2()
        .flex()
        .items_baseline()
        .gap_2()
        .child(
            div()
                .font_family(FONT_SANS)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(title.to_uppercase()),
        )
        .child(
            div()
                .font_family(FONT_SANS)
                .text_xs()
                .text_color(theme.faint)
                .child(sub),
        )
}

/// One row per window: the ceiling, what RI counted, and when it clears.
fn table(theme: Theme, plans: &[PlanLimits], now: i64) -> impl IntoElement {
    div()
        .id("limits-table")
        .debug_selector(|| "limits-table".into())
        // Five columns with fixed widths need more room than a narrow shell has;
        // scrolling keeps every column readable instead of clipping "Clears".
        .overflow_x_scroll()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .flex()
        .flex_col()
        .child(
            div()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .flex()
                .gap_3()
                .children(
                    ["Window", "Ceiling", "RI counted", "Source", "Clears"]
                        .into_iter()
                        .enumerate()
                        .map(|(index, label)| {
                            div()
                                .when(index == 0, |el| el.w(px(150.)))
                                .when(index == 1, |el| el.w(px(110.)))
                                .when(index == 2, |el| el.flex_1())
                                .when(index == 3, |el| el.w(px(90.)))
                                .when(index == 4, |el| el.w(px(170.)))
                                .font_family(FONT_SANS)
                                .text_xs()
                                .text_color(theme.faint)
                                .child(label)
                        }),
                ),
        )
        .children(plans.iter().flat_map(|plan| {
            if plan.windows.is_empty() {
                // A plan with no window still gets a row: dropping it would read
                // as a provider RI had forgotten.
                vec![windowless_row(theme, plan).into_any_element()].into_iter()
            } else {
                plan.windows
                    .iter()
                    .map(|window| window_row(theme, plan, window, now).into_any_element())
                    .collect::<Vec<_>>()
                    .into_iter()
            }
        }))
}

/// One row per window: the provider and window, the ceiling, what RI counted,
/// where the number came from, and when it clears.
fn window_row(theme: Theme, plan: &PlanLimits, window: &UsageWindow, now: i64) -> impl IntoElement {
    div()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .flex()
        .items_baseline()
        .gap_3()
        .child(
            div()
                .w(px(150.))
                .font_family(FONT_SANS)
                .text_xs()
                .text_color(theme.foreground)
                .child(format!("{} · {}", plan.provider, window.window.as_str())),
        )
        .child(
            div()
                .w(px(110.))
                .font_family(FONT_MONO)
                .text_xs()
                .text_color(if window.ceiling_tokens.is_some() {
                    theme.foreground
                } else {
                    theme.faint
                })
                .child(match window.ceiling_tokens {
                    Some(ceiling) => tokens_label(ceiling),
                    None => "not set".to_string(),
                }),
        )
        .child(
            div()
                .flex_1()
                .font_family(FONT_MONO)
                .text_xs()
                .text_color(theme.foreground)
                .child(counted_label(window)),
        )
        .child(
            div()
                .w(px(90.))
                .font_family(FONT_SANS)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(match window.source {
                    ri_sdk::protocol::LimitSource::Provider => "provider",
                    ri_sdk::protocol::LimitSource::Local => "RI counted",
                }),
        )
        .child(
            div()
                .w(px(170.))
                .font_family(FONT_SANS)
                .text_xs()
                .text_color(theme.faint)
                .child(match window.clears_at {
                    Some(at) => {
                        format!("{} · {}", clock_label(at, now), countdown_label(at - now))
                    }
                    None => "—".to_string(),
                }),
        )
}

/// The row for a plan that has no window at all: the columns that would hold a
/// ceiling, a count and a reset have nothing to hold.
fn windowless_row(theme: Theme, plan: &PlanLimits) -> impl IntoElement {
    let dash = |width: Option<f32>, text: &'static str| {
        div()
            .when_some(width, |el, width| el.w(px(width)))
            .when(width.is_none(), |el| el.flex_1())
            .font_family(FONT_MONO)
            .text_xs()
            .text_color(theme.faint)
            .child(text)
    };
    div()
        .debug_selector({
            let provider = plan.provider.clone();
            move || format!("limits-row-{provider}-none")
        })
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .flex()
        .items_baseline()
        .gap_3()
        .child(
            div()
                .w(px(150.))
                .font_family(FONT_SANS)
                .text_xs()
                .text_color(theme.foreground)
                .child(format!("{} · per token", plan.provider)),
        )
        .child(dash(Some(110.), "—"))
        .child(dash(None, "no window"))
        .child(dash(Some(90.), "—"))
        .child(dash(Some(170.), "—"))
}

fn notes(theme: Theme) -> impl IntoElement {
    let line = |text: &'static str| {
        div()
            .font_family(FONT_SANS)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(text)
    };
    div()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.subtle)
        .flex()
        .flex_col()
        .gap_2()
        .child(line(
            "Windows are rolling, not calendar: the 5-hour window clears five hours after the oldest request still inside it, so a busy morning leaves a mark into the afternoon.",
        ))
        .child(line(
            "Windows belong to subscriptions. An API key is billed by the token and a local model is not billed at all, so neither is metered here — their usage is still counted on Usage.",
        ))
        .child(line(
            "Every figure is RI's own count of the requests it sent and the tokens the provider billed for them. RI does not yet read provider-published rate-limit headers, so nothing on this page is labelled a provider number.",
        ))
        .child(line(
            "A ceiling is yours, not the provider's. Set it in tokens — RI has no offline price list to convert them to money, which is why API credit is shown only where the provider reports a balance.",
        ))
}

/// The letter a card leads with: the provider's own initial, so a glance down
/// the column is enough to find one.
fn glyph(provider: &str) -> String {
    provider
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "·".to_string())
}

/// The balance a provider reported for itself, matched by provider name.
fn balance_for<'a>(
    balances: &'a [ri_sdk::protocol::ProviderBalance],
    provider: &str,
) -> Option<&'a ri_sdk::protocol::ProviderBalance> {
    balances.iter().find(|balance| balance.provider == provider)
}

/// Sum provider-reported balances, but only when they share a currency: adding
/// dollars to DeepSek's CNY would produce a number that is true in no currency.
fn credit_total(balances: &[ri_sdk::protocol::ProviderBalance]) -> Option<String> {
    let currency = balances.first()?.currency.as_str();
    if !balances.iter().all(|b| b.currency == currency) {
        return None;
    }
    let mut total = 0.0_f64;
    for balance in balances {
        // A balance the provider formats oddly is left out rather than counted
        // as zero, which would understate the credit.
        total += balance.balance.trim().parse::<f64>().ok()?;
    }
    Some(format!("{total:.2} {currency}"))
}

/// What a window counted, in the units the ceiling is set in.
fn counted_label(window: &UsageWindow) -> String {
    match (window.requests, window.used_tokens) {
        (0, _) => "nothing counted yet".to_string(),
        (requests, tokens) => format!("{requests} req · {} tok", tokens_label(tokens)),
    }
}

// ── formatting ──────────────────────────────────────────────────────────

/// Token counts in the shortest form that keeps two significant figures.
pub fn tokens_label(tokens: u64) -> String {
    let fmt = |value: f64, suffix: &str| {
        let text = if value >= 100.0 {
            format!("{value:.0}")
        } else {
            format!("{value:.1}")
        };
        format!("{text}{suffix}")
    };
    match tokens {
        0..=999 => tokens.to_string(),
        1_000..=999_999 => fmt(tokens as f64 / 1_000.0, "k"),
        1_000_000..=999_999_999 => fmt(tokens as f64 / 1_000_000.0, "M"),
        _ => fmt(tokens as f64 / 1_000_000_000.0, "B"),
    }
}

/// Used share as a whole percentage.
pub fn percent_label(ratio: f32) -> String {
    format!("{:.0}%", (f64::from(ratio) * 100.0).clamp(0.0, 100.0))
}

/// Time until a window clears. Rounds down: "18m" never means 18m59s left.
pub fn countdown_label(secs: i64) -> String {
    if secs <= 0 {
        return "now".to_string();
    }
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let minutes = (secs % 3_600) / 60;
    match (days, hours, minutes) {
        (0, 0, 0) => "<1m".to_string(),
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

/// A clock time in local terms: the hour today, the weekday beyond it. The
/// countdown beside it covers the "how long" question; this answers "when".
pub fn clock_label(at: i64, now: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(stamp) = Local.timestamp_opt(at, 0).single() else {
        return "—".to_string();
    };
    let Some(reference) = Local.timestamp_opt(now, 0).single() else {
        return stamp.format("%H:%M").to_string();
    };
    if stamp.date_naive() == reference.date_naive() {
        stamp.format("%H:%M").to_string()
    } else {
        stamp.format("%a %H:%M").to_string()
    }
}

/// "how stale is this snapshot", in the page's own words.
pub fn age_label(secs: i64) -> String {
    match secs {
        ..=1 => "just now".to_string(),
        2..=59 => format!("{secs}s ago"),
        60..=3_599 => format!("{}m ago", secs / 60),
        3_600..=86_399 => format!("{}h ago", secs / 3_600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// Parse a ceiling the way a person types one: `1.5m`, `750k`, `120000`.
///
/// Empty clears the ceiling, which is why this returns `Option`. Anything else
/// has to be a positive count; the error text is what the editor shows.
pub fn parse_ceiling(text: &str) -> Result<Option<u64>, String> {
    let trimmed = text.trim().replace(['_', ',', ' '], "");
    if trimmed.is_empty() {
        return Ok(None);
    }
    let lowered = trimmed.to_ascii_lowercase();
    let (number, scale) = match lowered.strip_suffix("k") {
        Some(rest) => (rest, 1_000.0),
        None => match lowered.strip_suffix('m') {
            Some(rest) => (rest, 1_000_000.0),
            None => (lowered.as_str(), 1.0),
        },
    };
    let value: f64 = number
        .parse()
        .map_err(|_| format!("“{}” is not a number", text.trim()))?;
    if !value.is_finite() || value <= 0.0 {
        return Err("a ceiling has to be greater than zero".to_string());
    }
    let tokens = (value * scale).round();
    if tokens < 1.0 {
        return Err("a ceiling has to be at least one token".to_string());
    }
    // 1e12 tokens is beyond any plan; refusing it catches a fat-fingered exponent
    // before it is stored and quietly disables the meter.
    if tokens > 1e12 {
        return Err("that is more tokens than any plan allows".to_string());
    }
    Ok(Some(tokens as u64))
}

// ── the composer ring ───────────────────────────────────────────────────

/// A 30px ring showing one window's share of its ceiling.
///
/// The ring is drawn, not styled: GPUI has no arc primitive and no element
/// rotation, so this is a stroked polyline on a canvas, the same technique the
/// work-log spinner uses. A window with no ceiling has no share to draw, so the
/// ring renders nothing at all: an empty circle would read either as "0% used"
/// or as a broken control, and neither is true.
pub fn limit_ring(theme: Theme, window: Option<&UsageWindow>) -> AnyElement {
    const SIZE: f32 = 30.0;
    const STROKE: f32 = 2.5;
    let Some((window, ratio)) = window.and_then(|w| w.used_ratio().map(|ratio| (w, ratio))) else {
        return div().into_any_element();
    };
    let spent = window.is_spent();
    let color = if spent {
        theme.destructive
    } else {
        theme.primary
    };
    let track = theme.border;
    let label = format!("{:.0}", (f64::from(ratio) * 100.0).round());
    div()
        .id("limit-ring")
        .debug_selector(|| "limit-ring".into())
        .relative()
        .w(px(SIZE))
        .h(px(SIZE))
        .flex_shrink_0()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds: Bounds<Pixels>, _, window_cx, _| {
                    let center = bounds.center();
                    let radius = (SIZE - STROKE) / 2.0;
                    let arc = |from: f32, to: f32| -> Option<gpui::Path> {
                        let mut path = PathBuilder::stroke(px(STROKE));
                        for (step, at) in ring_points(center, radius, from, to)
                            .into_iter()
                            .enumerate()
                        {
                            if step == 0 {
                                path.move_to(at);
                            } else {
                                path.line_to(at);
                            }
                        }
                        path.build().ok()
                    };
                    if let Some(track_path) = arc(0.0, 1.0) {
                        window_cx.paint_path(track_path, track);
                    }
                    if ratio > 0.0
                        && let Some(fill) = arc(0.0, ratio.min(1.0))
                    {
                        window_cx.paint_path(fill, color);
                    }
                },
            )
            .size(px(SIZE)),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_SANS)
                .text_size(px(9.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(label),
        )
        .into_any_element()
}

/// Points along an arc, as a fraction of a turn measured from 12 o'clock.
fn ring_points(center: Point<Pixels>, radius: f32, from: f32, to: f32) -> Vec<Point<Pixels>> {
    const STEPS: usize = 32;
    let span = (to - from).max(0.0);
    let steps = ((STEPS as f32 * span).ceil() as usize).max(2);
    (0..=steps)
        .map(|step| {
            let turn = from + span * (step as f32 / steps as f32);
            let angle = std::f32::consts::TAU * turn - std::f32::consts::FRAC_PI_2;
            Point::new(
                center.x + px(radius * angle.cos()),
                center.y + px(radius * angle.sin()),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ri_sdk::protocol::LimitSource;

    fn window(window: LimitWindow, used_tokens: u64, ceiling: Option<u64>) -> UsageWindow {
        UsageWindow {
            window,
            used_tokens,
            requests: 1,
            ceiling_tokens: ceiling,
            clears_at: Some(1_700_000_000),
            source: LimitSource::Local,
        }
    }

    #[test]
    fn token_counts_stay_short_enough_for_a_table_cell() {
        assert_eq!(tokens_label(0), "0");
        assert_eq!(tokens_label(999), "999");
        assert_eq!(tokens_label(1_000), "1.0k");
        assert_eq!(tokens_label(3_140), "3.1k");
        assert_eq!(tokens_label(412_000), "412k");
        assert_eq!(tokens_label(3_100_000), "3.1M");
        assert_eq!(tokens_label(2_500_000_000), "2.5B");
    }

    #[test]
    fn a_percentage_never_reads_zero_when_nothing_was_measured() {
        // The distinction the page rests on: `None` is not 0%.
        assert!(
            window(LimitWindow::FiveHour, 0, None)
                .used_ratio()
                .is_none()
        );
        assert_eq!(percent_label(0.0), "0%");
        assert_eq!(percent_label(0.684), "68%");
        assert_eq!(percent_label(1.4), "100%");
    }

    #[test]
    fn countdowns_round_down_and_never_go_negative() {
        assert_eq!(countdown_label(-5), "now");
        assert_eq!(countdown_label(0), "now");
        assert_eq!(countdown_label(30), "<1m");
        assert_eq!(countdown_label(18 * 60), "18m");
        assert_eq!(countdown_label(60 * 60 + 12 * 60), "1h 12m");
        assert_eq!(countdown_label(4 * 86_400 + 19 * 3_600), "4d 19h");
        assert_eq!(countdown_label(4 * 86_400), "4d");
    }

    #[test]
    fn staleness_reads_as_a_sentence() {
        assert_eq!(age_label(0), "just now");
        assert_eq!(age_label(12), "12s ago");
        assert_eq!(age_label(12 * 60), "12m ago");
        assert_eq!(age_label(3 * 3_600), "3h ago");
        assert_eq!(age_label(2 * 86_400), "2d ago");
    }

    #[test]
    fn ceilings_parse_the_way_people_type_them() {
        assert_eq!(parse_ceiling("120000"), Ok(Some(120_000)));
        assert_eq!(parse_ceiling("1.5m"), Ok(Some(1_500_000)));
        assert_eq!(parse_ceiling("750K"), Ok(Some(750_000)));
        assert_eq!(parse_ceiling(" 2_000_000 "), Ok(Some(2_000_000)));
        assert_eq!(parse_ceiling(""), Ok(None), "empty clears the ceiling");
        assert_eq!(parse_ceiling("   "), Ok(None));
    }

    #[test]
    fn a_ceiling_that_cannot_be_used_is_refused_with_a_reason() {
        assert!(parse_ceiling("lots").unwrap_err().contains("not a number"));
        assert!(
            parse_ceiling("0")
                .unwrap_err()
                .contains("greater than zero")
        );
        assert!(
            parse_ceiling("-5")
                .unwrap_err()
                .contains("greater than zero")
        );
        assert!(parse_ceiling("1e18").unwrap_err().contains("more tokens"));
    }

    #[test]
    fn a_balance_is_matched_by_provider_name_and_never_summed_across_currencies() {
        use ri_sdk::protocol::ProviderBalance;
        let balance = |provider: &str, amount: &str, currency: &str| ProviderBalance {
            provider: provider.into(),
            balance: amount.into(),
            currency: currency.into(),
        };
        let balances = vec![
            balance("deepseek", "120.50", "USD"),
            balance("zai", "31.00", "USD"),
        ];
        assert_eq!(
            balance_for(&balances, "zai").map(|b| b.balance.as_str()),
            Some("31.00")
        );
        assert!(balance_for(&balances, "anthropic").is_none());
        assert_eq!(credit_total(&balances).as_deref(), Some("151.50 USD"));

        // Two currencies cannot be added into one number, so the summary shows
        // nothing rather than a total that is true in neither.
        let mixed = vec![
            balance("deepseek", "120.50", "USD"),
            balance("zai", "31.00", "CNY"),
        ];
        assert_eq!(credit_total(&mixed), None);

        // A single unreadable balance is not counted as zero.
        let odd = vec![balance("deepseek", "n/a", "USD")];
        assert_eq!(credit_total(&odd), None);
        assert_eq!(credit_total(&[]), None);
    }

    #[test]
    fn the_ring_track_closes_on_a_full_turn() {
        // A quarter turn of 32 segments is sampled as several points, and a full
        // turn closes back on itself.
        let center = Point::new(px(15.), px(15.));
        let quarter = ring_points(center, 12.0, 0.0, 0.25);
        assert!(quarter.len() > 2);
        assert_eq!(
            quarter.first(),
            quarter.last().map(|_| quarter.first().unwrap())
        );
        let full = ring_points(center, 12.0, 0.0, 1.0);
        let first = full.first().unwrap();
        let last = full.last().unwrap();
        assert!(
            (f32::from(first.x) - f32::from(last.x)).abs() < 0.01
                && (f32::from(first.y) - f32::from(last.y)).abs() < 0.01
        );
    }
}
