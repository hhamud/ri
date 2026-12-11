use std::rc::Rc;

use gpui::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::*, px,
};
use ri_sdk::config::{OAuthStatus, ProviderCredentialKind, ProviderSummary, ThinkingLevel};
use ri_sdk::protocol::{PlanLimits, UsageWindow};

use super::limits::{countdown_label, percent_label, tokens_label};
use crate::callbacks::{
    BoolHandler, CageRuleHandler, ClickHandler, CompletionPingHandler, IndexHandler,
    NetPostureHandler, SettingsSectionHandler, StrHandler, ThinkingHandler,
};
use crate::components::{ICON_MD, Icon, icon_at};
use crate::platform::credentials::MigrationStatus;
use crate::settings_draft::{SettingsDraft, SettingsField};
use crate::state::{AppState, CompletionPing, ConnectionStatus, NetPosture, SettingsSection};
use crate::theme::{FONT_MONO, FONT_SANS, Theme};

mod widgets;
use widgets::*;

#[derive(Clone)]
pub struct SettingsHandlers {
    pub on_save_connection: ClickHandler,
    pub on_save_serper_key: ClickHandler,
    pub on_reconnect: ClickHandler,
    pub on_thinking: ThinkingHandler,
    pub on_default_model: StrHandler,
    pub on_net_posture: NetPostureHandler,
    pub on_cage_loopback: BoolHandler,
    pub on_cage_allow_unrestricted_host: BoolHandler,
    pub on_cage_default_credential_guard: BoolHandler,
    pub on_completion_ping: CompletionPingHandler,
    pub on_add_cage_rule: ClickHandler,
    pub on_update_cage_rule: CageRuleHandler,
    pub on_remove_cage_rule: IndexHandler,
    pub on_open_usage: ClickHandler,
    pub on_open_limits: ClickHandler,
    pub on_open_files: ClickHandler,
    pub on_section: SettingsSectionHandler,
    pub on_save_section: ClickHandler,
    pub on_discard: ClickHandler,
    pub on_back: ClickHandler,
}

pub struct SettingsInputs {
    pub general: GeneralInputs,
    pub provider_panel: AnyElement,
    pub machine: MachineInputs,
}

pub struct GeneralInputs {
    pub backend: AnyElement,
    pub token: AnyElement,
    pub serper_key: AnyElement,
}

pub struct MachineInputs {
    pub net_allowlist: AnyElement,
    pub net_dns: AnyElement,
    pub exec_dirs: AnyElement,
    pub protected_paths: AnyElement,
    pub pids: AnyElement,
    pub timeout: AnyElement,
    pub idle_timeout: AnyElement,
    pub rule_path: AnyElement,
}

pub fn settings_page(
    theme: Theme,
    state: &AppState,
    draft: &SettingsDraft,
    backend: &str,
    migration: MigrationStatus,
    inputs: SettingsInputs,
    handlers: SettingsHandlers,
) -> impl IntoElement {
    let SettingsInputs {
        general,
        provider_panel,
        machine,
    } = inputs;
    let section = state.settings_section;
    let body = match section {
        SettingsSection::Accounts => accounts_body(theme, state, provider_panel),
        SettingsSection::Costs => costs_body(theme, state),
        SettingsSection::General => {
            general_body(theme, state, draft, backend, migration, general, &handlers)
        }
        SettingsSection::Notifications => notifications_body(theme, state, &handlers),
        SettingsSection::Machine => machine_body(theme, state, draft, machine, &handlers),
        SettingsSection::Audit => audit_body(theme, state),
    };
    div()
        .id("settings")
        .flex_1()
        .min_h_0()
        .bg(theme.surface_canvas(state.frost))
        .flex()
        .flex_col()
        .child(title_bar(theme, &handlers))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(nav_rail(theme, state, draft, &handlers))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .debug_selector(move || section.selector().to_string())
                                .child(pane_head(
                                    theme,
                                    section.as_str(),
                                    section.description(),
                                    section_acts(theme, section, &handlers),
                                )),
                        )
                        .child(
                            div()
                                .id(format!("settings-body-{}", section.key()))
                                .debug_selector(|| "settings-body".to_string())
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .p_6()
                                .pb_8()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(body),
                        ),
                ),
        )
        .when_some(
            settings_footer(
                theme,
                draft,
                section,
                state.settings_saved,
                handlers.on_save_section.clone(),
                handlers.on_discard.clone(),
            ),
            |el, footer| el.child(footer),
        )
}

fn title_bar(theme: Theme, handlers: &SettingsHandlers) -> impl IntoElement {
    let on_back = handlers.on_back.clone();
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
                .id("settings-back")
                .debug_selector(|| "settings-back".to_string())
                .px_2()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .hover(|s| s.bg(theme.accent))
                .on_click(move |e, w, cx| on_back(e, w, cx))
                .child(icon_at(Icon::ArrowLeft, ICON_MD, theme.muted_foreground)),
        )
        .child(
            div()
                .font_family(crate::theme::FONT_SANS)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .text_lg()
                .child("Settings"),
        )
}

fn nav_rail(
    theme: Theme,
    state: &AppState,
    draft: &SettingsDraft,
    handlers: &SettingsHandlers,
) -> impl IntoElement {
    let section = state.settings_section;
    div()
        .id("settings-nav")
        .w(px(180.))
        .h_full()
        .flex_shrink_0()
        .border_r_1()
        .border_color(theme.border)
        .p_3()
        .flex()
        .flex_col()
        .gap_1()
        .children(SettingsSection::ALL.into_iter().map({
            let on_section = handlers.on_section.clone();
            move |item| {
                let active = item == section;
                let on_section = on_section.clone();
                let unsaved = draft.dirty_in(item).len();
                let dot = format!("settings-dirty-{}", item.key());
                let key = item.key();
                div()
                    .id(format!("nav-{}", key))
                    .debug_selector(move || format!("nav-{}", key))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(if active {
                        theme.accent
                    } else {
                        theme.background
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_sm()
                    .text_color(if active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .cursor_pointer()
                    .on_click(move |e, w, cx| on_section(item, e, w, cx))
                    .child(item.as_str())
                    .when(unsaved > 0, move |el| {
                        el.child(
                            div()
                                .id(dot.clone())
                                .debug_selector(move || dot.clone())
                                .size(px(6.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(theme.brand)
                                .aria_label(format!(
                                    "{unsaved} unsaved {}",
                                    if unsaved == 1 { "change" } else { "changes" }
                                )),
                        )
                    })
            }
        }))
}

fn section_acts(theme: Theme, section: SettingsSection, handlers: &SettingsHandlers) -> AnyElement {
    match section {
        SettingsSection::Costs => {
            let open_usage = handlers.on_open_usage.clone();
            let open_limits = handlers.on_open_limits.clone();
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(ghost(theme, "settings-open-usage", "Usage", open_usage))
                .child(ghost(theme, "settings-open-limits", "Limits", open_limits))
                .into_any_element()
        }
        _ => div().into_any_element(),
    }
}

const ACCOUNT_COLS: [f32; 4] = [0.0, 150.0, 60.0, 220.0];

fn accounts_body(theme: Theme, state: &AppState, provider_panel: AnyElement) -> AnyElement {
    let empty = state.providers.is_empty();
    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .w_full()
                .min_w_0()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.card)
                .flex()
                .flex_col()
                .child(table_head(
                    theme,
                    "accounts",
                    [
                        ("Account", ACCOUNT_COLS[0]),
                        ("Credential", ACCOUNT_COLS[1]),
                        ("Models", ACCOUNT_COLS[2]),
                        ("Usage windows", ACCOUNT_COLS[3]),
                    ],
                ))
                .when(empty, |el| {
                    el.child(
                        div()
                            .p_4()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(
                                "No provider is connected yet. Sign in below, or add an \
                                 OpenAI-compatible endpoint.",
                            ),
                    )
                })
                .children(
                    state
                        .providers
                        .iter()
                        .map(|provider| account_row(theme, provider, state)),
                ),
        )
        .when_some(state.provider_error.clone(), |el, error| {
            el.child(div().text_sm().text_color(theme.destructive).child(error))
        })
        .child(
            div()
                .w_full()
                .min_w_0()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.card)
                .p_4()
                .child(provider_panel),
        )
        .into_any_element()
}

fn account_row(theme: Theme, provider: &ProviderSummary, state: &AppState) -> impl IntoElement {
    let windows: Vec<&UsageWindow> = state
        .limits
        .as_ref()
        .and_then(|limits| limits.plan(&provider.name))
        .map(|plan: &PlanLimits| plan.windows.iter().collect())
        .unwrap_or_default();
    div()
        .flex()
        .items_center()
        .gap_3()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(theme.border.opacity(0.5))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(provider.name.clone()),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(provider.api_url.clone()),
                ),
        )
        .child(
            div()
                .id(format!("account-{}-credential", provider.name))
                .debug_selector({
                    let selector = format!("account-{}-credential", provider.name);
                    move || selector.clone()
                })
                .w(px(ACCOUNT_COLS[1]))
                .flex_shrink_0()
                .child(credential_chip(theme, provider)),
        )
        .child(
            div()
                .w(px(ACCOUNT_COLS[2]))
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("{}", provider.cached_model_count)),
        )
        .child(
            div()
                .w(px(ACCOUNT_COLS[3]))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .when(windows.is_empty(), |el| {
                    el.child(div().text_xs().text_color(theme.faint).child("not metered"))
                })
                .children(windows.into_iter().map(|window| window_line(theme, window))),
        )
}

fn credential_chip(theme: Theme, provider: &ProviderSummary) -> AnyElement {
    let (label, tone) = match (&provider.credential_kind, provider.oauth_status.as_ref()) {
        (ProviderCredentialKind::OAuth, Some(OAuthStatus::Valid)) => {
            ("OAuth · signed in", Tone::Ok)
        }
        (ProviderCredentialKind::OAuth, Some(OAuthStatus::Expiring)) => {
            ("OAuth · expiring", Tone::Warn)
        }
        (ProviderCredentialKind::OAuth, Some(OAuthStatus::Expired)) => {
            ("OAuth · expired", Tone::Danger)
        }
        (ProviderCredentialKind::OAuth, Some(OAuthStatus::ReauthRequired)) => {
            ("OAuth · sign in again", Tone::Danger)
        }
        (ProviderCredentialKind::OAuth, None) => ("OAuth", Tone::Info),
        (ProviderCredentialKind::ApiKey, _) => ("API key", Tone::Info),
        (ProviderCredentialKind::None, _) => ("no credential", Tone::Neutral),
    };
    chip(theme, label, tone).into_any_element()
}

fn window_line(theme: Theme, window: &UsageWindow) -> impl IntoElement {
    let ratio = window.used_ratio();
    let tone = if window.is_spent() {
        Tone::Danger
    } else if ratio.unwrap_or(0.0) >= 0.8 {
        Tone::Warn
    } else {
        Tone::Info
    };
    let spent = match window.ceiling_tokens {
        Some(ceiling) => format!(
            "{} / {}",
            tokens_label(window.used_tokens),
            tokens_label(ceiling)
        ),
        None => format!("{} used", tokens_label(window.used_tokens)),
    };
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(18.))
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(window.window.as_str()),
        )
        .child(meter(theme, ratio, 64., tone))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(spent),
        )
}

fn costs_body(theme: Theme, state: &AppState) -> AnyElement {
    let now = chrono::Local::now().timestamp();
    let usage = state.usage.as_ref();
    let prompt = usage.map(|u| u.total_prompt_tokens).unwrap_or(0);
    let completion = usage.map(|u| u.total_completion_tokens).unwrap_or(0);
    let requests = usage.map(|u| u.request_count).unwrap_or(0);
    let hits = usage.map(|u| u.cache_hit_tokens).unwrap_or(0);
    let misses = usage.map(|u| u.cache_miss_tokens).unwrap_or(0);
    let measured = hits + misses;
    let cache_ratio = if measured == 0 {
        0.0
    } else {
        hits as f32 / measured as f32
    };
    let plans: Vec<PlanLimits> = state
        .limits
        .as_ref()
        .map(|limits| limits.plans.clone())
        .unwrap_or_default();
    let no_windows = plans.iter().all(|plan| plan.windows.is_empty());
    let mut window_rows = div().flex().flex_col();
    for plan in &plans {
        if plan.windows.is_empty() {
            window_rows = window_rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.5))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(theme.foreground)
                            .child(plan.provider.clone()),
                    )
                    .child(chip(theme, plan.kind.as_str(), Tone::Neutral))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.faint)
                            .child("billed per token"),
                    ),
            );
            continue;
        }
        for window in &plan.windows {
            window_rows = window_rows.child(
                div()
                    .id(format!(
                        "costs-window-{}-{}",
                        plan.provider,
                        window.window.as_str()
                    ))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.5))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(theme.foreground)
                            .child(plan.provider.clone()),
                    )
                    .child(chip(theme, window.window.as_str(), Tone::Neutral))
                    .child(meter(theme, window.used_ratio(), 120., window_tone(window)))
                    .child(
                        div()
                            .w(px(130.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(match window.ceiling_tokens {
                                Some(ceiling) => format!(
                                    "{} / {}",
                                    tokens_label(window.used_tokens),
                                    tokens_label(ceiling)
                                ),
                                None => format!("{} used", tokens_label(window.used_tokens)),
                            }),
                    )
                    .child(
                        div()
                            .w(px(90.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(match window.clears_at {
                                Some(at) => format!("clears {}", countdown_label(at - now)),
                                None => "no reset".to_string(),
                            }),
                    ),
            );
        }
    }
    let mut by_model = div().flex().flex_col();
    if let Some(usage) = usage {
        for cost in &usage.model_costs {
            by_model = by_model.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.5))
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
                            .child(cost.model.clone()),
                    )
                    .child(
                        div()
                            .w(px(150.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} in / {} out",
                                tokens_label(cost.prompt_tokens),
                                tokens_label(cost.completion_tokens)
                            )),
                    )
                    .child(
                        div()
                            .w(px(110.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{} cached", tokens_label(cost.cache_hit_tokens))),
                    )
                    .child(
                        div()
                            .w(px(90.))
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .text_sm()
                            .text_color(theme.foreground)
                            .child(format!("${:.2}", cost.cost)),
                    ),
            );
        }
    }
    let mut balances = div().flex().flex_col();
    if let Some(usage) = usage {
        for balance in &usage.balances {
            balances = balances.child(crow(
                theme,
                balance.provider.clone(),
                None,
                chip(
                    theme,
                    format!("{} {}", balance.balance, balance.currency),
                    Tone::Info,
                ),
            ));
        }
    }
    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_3()
                .child(tile(
                    theme,
                    "Tokens in",
                    tokens_label(prompt),
                    format!("{requests} requests"),
                ))
                .child(tile(
                    theme,
                    "Tokens out",
                    tokens_label(completion),
                    "Completion tokens".to_string(),
                ))
                .child(tile(
                    theme,
                    "Cache hit",
                    percent_label(cache_ratio),
                    format!("{} cached", tokens_label(hits)),
                ))
                .child(tile(
                    theme,
                    "Requests",
                    requests.to_string(),
                    "Recorded on this server".to_string(),
                )),
        )
        .child(setcard_flush(
            theme,
            Icon::ShieldCheck,
            "Windows",
            "What each plan counts, against the ceiling that stops it",
            |inner| {
                inner
                    .when(no_windows, |el| {
                        el.child(
                            div()
                                .px_4()
                                .py_3()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("No plan limits reported yet."),
                        )
                    })
                    .child(window_rows)
            },
        ))
        .child(setcard_flush(
            theme,
            Icon::BarChart3,
            "By model",
            "Tokens and spend this server recorded for each model",
            |inner| {
                inner
                    .when(usage.is_none(), |el| {
                        el.child(
                            div()
                                .px_4()
                                .py_3()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("No usage recorded yet."),
                        )
                    })
                    .child(by_model)
            },
        ))
        .child(setcard(
            theme,
            Icon::Globe,
            "Balances",
            "Prepaid credit the provider reports",
            |inner| {
                inner
                    .when(
                        state
                            .usage
                            .as_ref()
                            .map(|usage| usage.balances.is_empty())
                            .unwrap_or(true),
                        |el| {
                            el.child(
                                div()
                                    .py_3()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("No prepaid balance reported."),
                            )
                        },
                    )
                    .child(balances)
                    .child(note_line(
                        theme,
                        Icon::ShieldCheck,
                        "Spend comes from the price table the server keeps, so a plan that \
                         bills flat shows tokens without a dollar figure.",
                    ))
            },
        ))
        .into_any_element()
}

fn window_tone(window: &UsageWindow) -> Tone {
    if window.is_spent() {
        Tone::Danger
    } else if window.used_ratio().unwrap_or(0.0) >= 0.8 {
        Tone::Warn
    } else {
        Tone::Info
    }
}

fn general_body(
    theme: Theme,
    state: &AppState,
    draft: &SettingsDraft,
    backend: &str,
    migration: MigrationStatus,
    inputs: GeneralInputs,
    handlers: &SettingsHandlers,
) -> AnyElement {
    let GeneralInputs {
        backend: backend_input,
        token: token_input,
        serper_key: serper_key_input,
    } = inputs;
    let default_model = if state.default_model.is_empty() {
        state
            .models
            .first()
            .map(|model| model.id.clone())
            .unwrap_or_default()
    } else {
        state.default_model.clone()
    };
    let status_tone = match state.status {
        ConnectionStatus::Connected => Tone::Ok,
        ConnectionStatus::Connecting => Tone::Info,
        ConnectionStatus::Disconnected => Tone::Neutral,
    };
    let save_connection = handlers.on_save_connection.clone();
    let reconnect = handlers.on_reconnect.clone();
    let save_serper = handlers.on_save_serper_key.clone();
    let open_files = handlers.on_open_files.clone();
    let on_default = handlers.on_default_model.clone();
    let current_model = default_model.clone();
    let model_chips = div()
        .flex()
        .flex_wrap()
        .gap_1()
        .children(state.models.iter().cloned().map({
            let on_default = on_default.clone();
            move |model| {
                let selected = model.id == current_model;
                let id = model.id.clone();
                let on_default = on_default.clone();
                seg_button(
                    theme,
                    format!("def-model-{}-{}", model.provider, model.id),
                    model.id.clone(),
                    selected,
                    Rc::new(move |e, w, cx| on_default(id.clone(), e, w, cx)),
                )
            }
        }));
    let thinking_row = thinking_seg(
        theme,
        state.default_thinking_level,
        handlers.on_thinking.clone(),
    );
    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(setcard(
            theme,
            Icon::Settings,
            "Connection",
            "Where ri sends its requests",
            |inner| {
                inner
                    .child(crow(
                        theme,
                        "Current backend",
                        None,
                        chip(theme, backend.to_string(), Tone::Neutral),
                    ))
                    .child(crow(
                        theme,
                        "Auth token",
                        None,
                        chip(
                            theme,
                            match migration {
                                MigrationStatus::NativeKeychain => "stored on this machine",
                                MigrationStatus::ReentryRequired => "re-enter the token",
                                MigrationStatus::Unavailable => "not set",
                            },
                            Tone::Neutral,
                        ),
                    ))
                    .child(crow(
                        theme,
                        "Status",
                        None,
                        chip(theme, state.status.as_str(), status_tone),
                    ))
                    .when_some(state.connection_error.clone(), |el, error| {
                        el.child(
                            div()
                                .py_2()
                                .text_sm()
                                .text_color(theme.destructive)
                                .child(error),
                        )
                    })
                    .child(labeled_checked(
                        theme,
                        SettingsField::BackendUrl,
                        "Backend URL",
                        backend_input,
                        draft.shown_problem(SettingsField::BackendUrl),
                    ))
                    .child(labeled_checked(
                        theme,
                        SettingsField::AuthToken,
                        "Auth token",
                        token_input,
                        draft.shown_problem(SettingsField::AuthToken),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .pt_2()
                            .child(primary_btn_enabled(
                                theme,
                                "save-connection",
                                "Save and connect",
                                draft.blocker(SettingsSection::General).is_none(),
                                save_connection,
                            ))
                            .child(ghost(theme, "reconnect", "Reconnect", reconnect)),
                    )
            },
        ))
        .child(setcard(
            theme,
            Icon::Globe,
            "Web search",
            "Reaches Google results through Serper",
            |inner| {
                inner
                    .child(crow(
                        theme,
                        "Serper key",
                        None,
                        chip(
                            theme,
                            if state.serper_configured {
                                "stored on the server"
                            } else {
                                "not set"
                            },
                            if state.serper_configured {
                                Tone::Ok
                            } else {
                                Tone::Warn
                            },
                        ),
                    ))
                    .child(note_line(
                        theme,
                        Icon::ShieldCheck,
                        "The key is held by the server and never enters a caged session, so \
                         the model can search without holding the credential.",
                    ))
                    .child(labeled_checked(
                        theme,
                        SettingsField::SerperKey,
                        "Serper API key",
                        serper_key_input,
                        draft.shown_problem(SettingsField::SerperKey),
                    ))
                    .child(div().pt_2().child(primary_btn(
                        theme,
                        "save-serper-key",
                        "Save key",
                        save_serper,
                    )))
            },
        ))
        .child(setcard(
            theme,
            Icon::SlidersHorizontal,
            "Defaults",
            "What a new session starts with",
            |inner| {
                inner
                    .child(crow_wide(theme, "Default model", model_chips))
                    .child(crow_wide_last(theme, "Reasoning", thinking_row))
            },
        ))
        .child(setcard(
            theme,
            Icon::FolderOpen,
            "Workspace",
            "Panels that hold their own page",
            |inner| {
                inner.child(crow_last(
                    theme,
                    "Files",
                    Some("Browse the workspace and preview files".to_string()),
                    ghost(theme, "settings-open-files", "Open", open_files),
                ))
            },
        ))
        .into_any_element()
}

fn thinking_seg(theme: Theme, current: ThinkingLevel, handler: ThinkingHandler) -> AnyElement {
    let levels = [
        (ThinkingLevel::None, "None"),
        (ThinkingLevel::Minimal, "Min"),
        (ThinkingLevel::Low, "Low"),
        (ThinkingLevel::Medium, "Med"),
        (ThinkingLevel::High, "High"),
        (ThinkingLevel::Max, "Max"),
    ];
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .children(levels.into_iter().map(move |(level, label)| {
            let on_select = handler.clone();
            seg_button(
                theme,
                format!("set-think-{}", level.as_str()),
                label,
                level == current,
                Rc::new(move |e, w, cx| on_select(level, e, w, cx)),
            )
        }))
        .into_any_element()
}

fn posture_seg(theme: Theme, current: NetPosture, handler: NetPostureHandler) -> AnyElement {
    let postures = [
        (NetPosture::Hermetic, "Hermetic"),
        (NetPosture::Public, "Public"),
        (NetPosture::Allowlist, "Allowlist"),
    ];
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .children(postures.into_iter().map(move |(posture, label)| {
            let on_select = handler.clone();
            seg_button(
                theme,
                format!("set-posture-{}", posture.as_str()),
                label,
                posture == current,
                Rc::new(move |e, w, cx| on_select(posture, e, w, cx)),
            )
        }))
        .into_any_element()
}

fn switcher(
    theme: Theme,
    prefix: &'static str,
    on_label: &'static str,
    off_label: &'static str,
    on: bool,
    handler: BoolHandler,
) -> AnyElement {
    let mut row = div().flex().items_center().gap_1();
    for (value, label) in [(false, off_label), (true, on_label)] {
        let on_click = handler.clone();
        row = row.child(seg_button(
            theme,
            format!("{prefix}-{}", if value { "on" } else { "off" }),
            label,
            value == on,
            Rc::new(move |e, w, cx| on_click(value, e, w, cx)),
        ));
    }
    row.into_any_element()
}

fn notifications_body(theme: Theme, state: &AppState, handlers: &SettingsHandlers) -> AnyElement {
    let ping = handlers.on_completion_ping.clone();
    let mut row = div().flex().items_center().gap_1();
    for (value, label) in [(CompletionPing::Off, "Off"), (CompletionPing::On, "On")] {
        let on_click = ping.clone();
        row = row.child(seg_button(
            theme,
            format!("completion-ping-{}", label.to_lowercase()),
            label,
            value == state.completion_ping,
            Rc::new(move |e, w, cx| on_click(value, e, w, cx)),
        ));
    }
    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(setcard(
            theme,
            Icon::Bell,
            "Desktop notifications",
            "Delivered while the window is in the background",
            |inner| {
                inner
                    .child(crow(
                        theme,
                        "Ping when a session finishes",
                        Some(
                            "Plays the system alert sound on this computer when a turn ends \
                             and the session is waiting on you."
                                .to_string(),
                        ),
                        row,
                    ))
                    .child(note_line(
                        theme,
                        Icon::Settings,
                        "Device-local, so it follows this window rather than the server: it \
                         does not change your system sound settings.",
                    ))
            },
        ))
        .into_any_element()
}

fn machine_body(
    theme: Theme,
    state: &AppState,
    draft: &SettingsDraft,
    inputs: MachineInputs,
    handlers: &SettingsHandlers,
) -> AnyElement {
    let MachineInputs {
        net_allowlist,
        net_dns,
        exec_dirs,
        protected_paths,
        pids,
        timeout,
        idle_timeout,
        rule_path,
    } = inputs;
    let rules = state.cage_policy.fs_rules.clone();
    let on_update_rule = handlers.on_update_cage_rule.clone();
    let on_remove_rule = handlers.on_remove_cage_rule.clone();
    let on_add_rule = handlers.on_add_cage_rule.clone();
    let loopback = switcher(
        theme,
        "cage-loopback",
        "Allowed",
        "Blocked",
        state.cage_connect_loopback,
        handlers.on_cage_loopback.clone(),
    );
    let host = switcher(
        theme,
        "cage-allow-host",
        "Allowed",
        "Disabled",
        state.cage_allow_unrestricted_host,
        handlers.on_cage_allow_unrestricted_host.clone(),
    );
    let guard = switcher(
        theme,
        "cage-cred-guard",
        "On",
        "Off",
        state.cage_default_credential_guard,
        handlers.on_cage_default_credential_guard.clone(),
    );
    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(setcard(
            theme,
            Icon::FolderOpen,
            "Filesystem",
            "Mounts inside the cage",
            |inner| {
                inner
                    .child(note_line(
                        theme,
                        Icon::ShieldCheck,
                        "A rule with every mode off denies the path. Built-in denies for \
                         credentials, protected paths and other sessions always win.",
                    ))
                    .when(rules.is_empty(), |el| {
                        el.child(
                            div()
                                .py_2()
                                .text_xs()
                                .text_color(theme.faint)
                                .child("No extra filesystem rules."),
                        )
                    })
                    .children(rules.iter().enumerate().map(|(index, rule)| {
                        cage_rule_row(
                            theme,
                            index,
                            rule,
                            on_update_rule.clone(),
                            on_remove_rule.clone(),
                        )
                    }))
                    .child(crow_wide_last(
                        theme,
                        "Add a path",
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(260.)).child(rule_path))
                            .child(primary_btn(
                                theme,
                                "add-cage-rule",
                                "Add read rule",
                                on_add_rule,
                            )),
                    ))
            },
        ))
        .child(setcard(
            theme,
            Icon::Globe,
            "Network",
            "Outbound traffic from a run",
            |inner| {
                inner
                    .child(crow_wide(
                        theme,
                        "Posture",
                        posture_seg(theme, state.net_posture, handlers.on_net_posture.clone()),
                    ))
                    .child(labeled_checked(
                        theme,
                        SettingsField::NetAllowlist,
                        "Allowed destinations (CIDRs or addresses, comma separated)",
                        net_allowlist,
                        draft.shown_problem(SettingsField::NetAllowlist),
                    ))
                    .child(labeled_checked(
                        theme,
                        SettingsField::NetDns,
                        "DNS resolvers (comma separated)",
                        net_dns,
                        draft.shown_problem(SettingsField::NetDns),
                    ))
            },
        ))
        .child(setcard(
            theme,
            Icon::Terminal,
            "Command limits",
            "Applies to every run in the cage",
            |inner| {
                inner
                    .child(crow(
                        theme,
                        "PID limit",
                        Some("Live processes per run".to_string()),
                        labeled_checked(
                            theme,
                            SettingsField::PidLimit,
                            "",
                            div().w(px(90.)).child(pids),
                            draft.shown_problem(SettingsField::PidLimit),
                        ),
                    ))
                    .child(crow(
                        theme,
                        "Command timeout",
                        Some("Seconds before a command is killed".to_string()),
                        labeled_checked(
                            theme,
                            SettingsField::CommandTimeout,
                            "",
                            div().w(px(90.)).child(timeout),
                            draft.shown_problem(SettingsField::CommandTimeout),
                        ),
                    ))
                    .child(crow(
                        theme,
                        "Loopback",
                        Some("A session may reach listeners it created itself".to_string()),
                        loopback,
                    ))
                    .child(labeled_checked(
                        theme,
                        SettingsField::ExecDirs,
                        "Shared executable directories (comma separated)",
                        exec_dirs,
                        draft.shown_problem(SettingsField::ExecDirs),
                    ))
                    .child(labeled_checked(
                        theme,
                        SettingsField::ProtectedPaths,
                        "Protected paths (comma separated)",
                        protected_paths,
                        draft.shown_problem(SettingsField::ProtectedPaths),
                    ))
            },
        ))
        .child(setcard(
            theme,
            Icon::ShieldAlert,
            "Host access",
            "Runs outside the cage",
            |inner| {
                inner
                    .child(crow(
                        theme,
                        "Full Computer",
                        Some(if state.cage_allow_unrestricted_host {
                            "Every run may opt out of the cage".to_string()
                        } else {
                            "Every run starts inside the cage".to_string()
                        }),
                        host,
                    ))
                    .child(crow(
                        theme,
                        "Credential Guard",
                        Some("Strips keychain and tokens from unrestricted runs".to_string()),
                        guard,
                    ))
                    .child(crow(
                        theme,
                        "Idle timeout",
                        Some("Ends an unrestricted run that stops working".to_string()),
                        labeled_checked(
                            theme,
                            SettingsField::UnrestrictedIdleMins,
                            "",
                            div().w(px(90.)).child(idle_timeout),
                            draft.shown_problem(SettingsField::UnrestrictedIdleMins),
                        ),
                    ))
                    .child(note_line(
                        theme,
                        Icon::ShieldAlert,
                        "Every unrestricted run is written to the audit log with the command \
                         that started it.",
                    ))
                    .when_some(state.cage_notice.clone(), |el, notice| {
                        el.child(
                            div()
                                .py_2()
                                .text_sm()
                                .text_color(theme.destructive)
                                .child(notice),
                        )
                    })
            },
        ))
        .into_any_element()
}

fn audit_body(theme: Theme, state: &AppState) -> AnyElement {
    let mut rows = div().flex().flex_col();
    for event in state.audit_events.iter().take(80) {
        let (label, tone) = if event.hook == "host_unrestricted" {
            ("UNRESTRICTED", Tone::Danger)
        } else if event.hook == "host_guarded" {
            ("GUARDED", Tone::Warn)
        } else if event.denied {
            ("DENIED", Tone::Danger)
        } else {
            ("ALLOWED", Tone::Ok)
        };
        rows = rows.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .py(px(3.))
                .border_b_1()
                .border_color(theme.border.opacity(0.45))
                .child(chip(theme, label, tone))
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(FONT_MONO)
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(event.hook.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .font_family(FONT_MONO)
                        .text_size(px(11.5))
                        .text_color(theme.foreground)
                        .child(event.path.clone()),
                ),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(setcard(
            theme,
            Icon::FileText,
            "Policy",
            "What the cage allows right now",
            |inner| {
                inner
                    .child(crow(
                        theme,
                        "Net posture",
                        None,
                        chip(theme, state.net_posture.as_str(), Tone::Neutral),
                    ))
                    .child(crow_last(
                        theme,
                        "Full Computer",
                        None,
                        chip(
                            theme,
                            if state.cage_policy.allow_unrestricted_host {
                                "allowed per session"
                            } else {
                                "disabled"
                            },
                            if state.cage_policy.allow_unrestricted_host {
                                Tone::Danger
                            } else {
                                Tone::Ok
                            },
                        ),
                    ))
            },
        ))
        .child(setcard_flush(
            theme,
            Icon::ShieldCheck,
            "Events",
            "Newest first, the last 80 decisions the cage made",
            |inner| {
                inner
                    .when(state.audit_events.is_empty(), |el| {
                        el.child(
                            div()
                                .px_4()
                                .py_3()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("No audit events recorded yet."),
                        )
                    })
                    .child(rows)
            },
        ))
        .into_any_element()
}

fn settings_footer(
    theme: Theme,
    draft: &SettingsDraft,
    section: SettingsSection,
    saved: bool,
    on_save: ClickHandler,
    on_discard: ClickHandler,
) -> Option<AnyElement> {
    let unsaved = draft.dirty_in(section);
    if unsaved.is_empty() {
        return saved.then(|| {
            div()
                .id("settings-saved")
                .debug_selector(|| "settings-saved".to_string())
                .flex()
                .items_center()
                .gap_2()
                .px_6()
                .py_3()
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.card)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(div().text_color(theme.success).child("✓"))
                .child("Saved just now")
                .into_any_element()
        });
    }
    let blocker = draft.blocker(section);
    let blocked = blocker.is_some();
    let elsewhere = draft.dirty_elsewhere(section);
    let count = unsaved.len();
    Some(
        div()
            .id("settings-footer")
            .debug_selector(|| "settings-footer".to_string())
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px_6()
            .py_3()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.card)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(match blocker {
                        Some((field, problem)) => div()
                            .id("settings-footer-blocker")
                            .debug_selector(|| "settings-footer-blocker".to_string())
                            .text_xs()
                            .text_color(theme.destructive)
                            .child(format!("{}: {problem}", field.label())),
                        None => div()
                            .id("settings-footer-count")
                            .debug_selector(|| "settings-footer-count".to_string())
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(format!(
                                "{count} unsaved {}",
                                if count == 1 { "change" } else { "changes" }
                            )),
                    })
                    .when(!elsewhere.is_empty(), |el| {
                        let names = elsewhere
                            .iter()
                            .map(|other| other.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        el.child(
                            div()
                                .id("settings-footer-elsewhere")
                                .debug_selector(|| "settings-footer-elsewhere".to_string())
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{names} also unsaved")),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(ghost(theme, "settings-discard", "Discard", on_discard))
                    .child(primary_btn_enabled(
                        theme,
                        "settings-save",
                        "Save changes",
                        !blocked,
                        on_save,
                    )),
            )
            .into_any_element(),
    )
}
