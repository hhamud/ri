use crate::callbacks::{
    BoolHandler, CageRuleHandler, ClickHandler, CompletionPingHandler, IndexHandler,
    NetPostureHandler, SettingsSectionHandler, StrHandler, ThinkingHandler,
};

use gpui::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::*, px,
};
use ri_sdk::config::ThinkingLevel;

use crate::components::{ICON_MD, Icon, icon_at};
use crate::platform::credentials::MigrationStatus;
use crate::settings_draft::{SettingsDraft, SettingsField};
use crate::state::{AppState, NetPosture, SettingsSection};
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
    pub on_save_cage_settings: ClickHandler,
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
    /// The footer's Save: the current section, in one press.
    pub on_save_section: ClickHandler,
    /// The footer's Discard: put the current section's fields back.
    pub on_discard: ClickHandler,
    pub on_back: ClickHandler,
}

/// Fields and panels the settings page embeds. Built by the caller so the page
/// stays a pure function of its inputs.
pub struct SettingsInputs {
    pub backend: AnyElement,
    pub token: AnyElement,
    pub serper_key: AnyElement,
    pub provider_panel: AnyElement,
    pub cage_net_allowlist: AnyElement,
    pub cage_net_dns: AnyElement,
    pub cage_exec_dirs: AnyElement,
    pub cage_protected_paths: AnyElement,
    pub cage_pids: AnyElement,
    pub cage_timeout: AnyElement,
    pub cage_idle_timeout: AnyElement,
    pub cage_rule_path: AnyElement,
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
        backend: backend_input,
        token: token_input,
        serper_key: serper_key_input,
        provider_panel,
        cage_net_allowlist: cage_net_allowlist_input,
        cage_net_dns: cage_net_dns_input,
        cage_exec_dirs: cage_exec_dirs_input,
        cage_protected_paths: cage_protected_paths_input,
        cage_pids: cage_pids_input,
        cage_timeout: cage_timeout_input,
        cage_idle_timeout: cage_idle_timeout_input,
        cage_rule_path: cage_rule_path_input,
    } = inputs;
    let default_model = if state.default_model.is_empty() {
        state
            .models
            .first()
            .map(|m| m.id.clone())
            .unwrap_or_default()
    } else {
        state.default_model.clone()
    };
    let section = state.settings_section;
    let nav = [
        SettingsSection::General,
        SettingsSection::Development,
        SettingsSection::Providers,
        SettingsSection::Audit,
    ];
    div()
        .id("settings")
        .flex_1()
        .min_h_0()
        .bg(theme.surface_canvas(state.frost))
        .flex()
        .flex_col()
        .child(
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
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent))
                        .on_click({
                            let cb = handlers.on_back.clone();
                            move |e, w, cx| cb(e, w, cx)
                        })
                        .child(icon_at(Icon::ArrowLeft, ICON_MD).text_color(theme.muted_foreground)),
                )
                .child(heading(theme, "Settings")),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(
                    div()
                        .id("settings-nav")
                        .w(px(180.))
                        .h_full()
                        .border_r_1()
                        .border_color(theme.border)
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(nav.into_iter().map({
                            let on_section = handlers.on_section.clone();
                            move |item| {
                                let active = item == section;
                                let on_section = on_section.clone();
                                let unsaved = draft.dirty_in(item).len();
                                let dot = format!("settings-dirty-{}", item.as_str());
                                let selector = format!("nav-{}", item.as_str());
                                div()
                                    .id(format!("nav-{}", item.as_str()))
                                    .debug_selector({
                                        let selector = selector.clone();
                                        move || selector.clone()
                                    })
                                    .px_3()
                                    .py_2()
                                    .rounded_md()
                                    .bg(if active { theme.accent } else { theme.background })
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
                                    // A dot, not a count: the reader needs to
                                    // know where the edits are, and the footer
                                    // says how many.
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
                        })),
                )
                .child(
                    div()
                        .id(format!("settings-body-{}", section.as_str()))
                        .debug_selector(|| "settings-body".to_string())
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_6()
                        // The footer is a sibling, never an overlay; the room
                        // below the last field is for reading, not for room.
                        .pb_8()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .child(heading(theme, section.as_str()))
                        .when(section == SettingsSection::General, |el| {
                            el.child(card(theme, "Connection", |inner| {
                                inner
                                    .child(row(theme, "Current backend", backend))
                                    .child(muted(
                                        theme,
                                        "Choose a local server or a remote gateway. The address is saved \
                                         on this machine and used the next time you open ri.",
                                    ))
                                    .child(row(
                                        theme,
                                        "Auth token",
                                        match migration {
                                            MigrationStatus::NativeKeychain => "Stored on this machine",
                                            MigrationStatus::ReentryRequired => {
                                                "Electron token.bin cannot be decrypted — re-enter the token"
                                            }
                                            MigrationStatus::Unavailable => "Not set",
                                        },
                                    ))
                                    .child(row(theme, "Status", state.status.as_str()))
                                    .when_some(state.connection_error.clone(), |el, error| {
                                        el.child(div().text_sm().text_color(theme.destructive).child(error))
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
                                            // A Save that would be refused is not
                                            // offered: the footer says why, and
                                            // the field says where.
                                            .child(primary_btn_enabled(
                                                theme,
                                                "save-connection",
                                                "Save and connect",
                                                draft.blocker(SettingsSection::General).is_none(),
                                                handlers.on_save_connection.clone(),
                                            ))
                                            .child(ghost(
                                                theme,
                                                "reconnect",
                                                "Reconnect",
                                                handlers.on_reconnect.clone(),
                                            )),
                                    )
                            }))
                            .child(card(theme, "Web search", |inner| {
                                inner
                                    .child(row(
                                        theme,
                                        "Serper key",
                                        if state.serper_configured {
                                            "Stored on the server"
                                        } else {
                                            "Not set — web_search is unavailable"
                                        },
                                    ))
                                    .child(muted(
                                        theme,
                                        "web_search reaches Google results through Serper. The key is \
                                         held by the server and never enters a caged session, so the \
                                         model can search without holding the credential. Saving and \
                                         clearing both take effect on the next call, with no restart.",
                                    ))
                                    .child(labeled_checked(
                                        theme,
                                        SettingsField::SerperKey,
                                        "Serper API key",
                                        serper_key_input,
                                        draft.shown_problem(SettingsField::SerperKey),
                                    ))
                                    .child(
                                        div().flex().gap_2().child(primary_btn(
                                            theme,
                                            "save-serper-key",
                                            "Save key",
                                            handlers.on_save_serper_key.clone(),
                                        )),
                                    )
                            }))
                            .child(card(theme, "General", |inner| {
                                inner
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Default Model"),
                                    )
                                    .children(state.models.iter().cloned().map({
                                        let on_default = handlers.on_default_model.clone();
                                        let current = default_model.clone();
                                        move |m| {
                                            let selected = m.id == current;
                                            let id = m.id.clone();
                                            let on_default = on_default.clone();
                                            div()
                                                .id(format!("def-model-{}", m.id))
                                                .px_2()
                                                .py_1()
                                                .rounded_md()
                                                .bg(if selected { theme.primary } else { theme.card })
                                                .text_color(if selected {
                                                    theme.primary_foreground
                                                } else {
                                                    theme.foreground
                                                })
                                                .text_sm()
                                                .cursor_pointer()
                                                .on_click(move |e, w, cx| on_default(id.clone(), e, w, cx))
                                                .child(format!("{} / {}", m.provider, m.id))
                                        }
                                    }))
                                    .child(
                                        div()
                                            .mt_2()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Default Thinking Level"),
                                    )
                                    .child(thinking_grid(
                                        theme,
                                        state.default_thinking_level,
                                        handlers.on_thinking.clone(),
                                    ))
                                    .child(
                                        div()
                                            .mt_2()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("Session Net Posture"),
                                    )
                                    .child(posture_grid(
                                        theme,
                                        state.net_posture,
                                        handlers.on_net_posture.clone(),
                                    ))
                            }))
                            .child(card(theme, "Notifications", |inner| {
                                inner.child(completion_ping_switch(
                                    theme,
                                    state.completion_ping,
                                    handlers.on_completion_ping.clone(),
                                ))
                            }))
                            .child(card(theme, "Workspace Shortcuts", |inner| {
                                inner
                                    .child(shortcut_row(
                                        theme,
                                        "settings-usage",
                                        Icon::BarChart3,
                                        "Usage & Costs",
                                        handlers.on_open_usage.clone(),
                                    ))
                                    .child(shortcut_row(
                                        theme,
                                        "settings-limits",
                                        Icon::ShieldCheck,
                                        "Limits",
                                        handlers.on_open_limits.clone(),
                                    ))
                                    .child(shortcut_row(
                                        theme,
                                        "settings-files",
                                        Icon::FolderOpen,
                                        "Files",
                                        handlers.on_open_files.clone(),
                                    ))
                            }))
                        })
                        .when(section == SettingsSection::Development, |el| {
                            let on_save = handlers.on_save_cage_settings.clone();
                            let loopback = state.cage_connect_loopback;
                            let on_add_rule = handlers.on_add_cage_rule.clone();
                            let on_update_rule = handlers.on_update_cage_rule.clone();
                            let on_remove_rule = handlers.on_remove_cage_rule.clone();
                            let rules = state.cage_policy.fs_rules.clone();
                            el.child(card(theme, "Filesystem permissions", |inner| {
                                inner
                                    .child(muted(
                                        theme,
                                        "Extra read, write and execute grants for new sessions. \
                                         A rule with every mode off denies the path. Built-in \
                                         denies for credentials, protected paths and other \
                                         sessions always win.",
                                    ))
                                    .when(rules.is_empty(), |el| {
                                        el.child(muted(theme, "No extra filesystem rules."))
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
                                    .child(labeled(
                                        theme,
                                        "Add a path",
                                        cage_rule_path_input,
                                    ))
                                    .child(primary_btn(
                                        theme,
                                        "add-cage-rule",
                                        "Add read rule",
                                        on_add_rule,
                                    ))
                            }))
                            .child(card(theme, "Network", |inner| {
                                inner
                                    .child(labeled_checked(
                                        theme,
                                        SettingsField::NetAllowlist,
                                        "Allowed destinations (CIDRs or addresses, comma separated)",
                                        cage_net_allowlist_input,
                                        draft.shown_problem(SettingsField::NetAllowlist),
                                    ))
                                    .child(labeled_checked(
                                        theme,
                                        SettingsField::NetDns,
                                        "DNS resolvers (comma separated)",
                                        cage_net_dns_input,
                                        draft.shown_problem(SettingsField::NetDns),
                                    ))
                            }))
                            .child(card(theme, "Paths and limits", |inner| {
                                inner
                                    .child(labeled_checked(
                                        theme,
                                        SettingsField::ExecDirs,
                                        "Shared executable directories (comma separated)",
                                        cage_exec_dirs_input,
                                        draft.shown_problem(SettingsField::ExecDirs),
                                    ))
                                    .child(labeled_checked(
                                        theme,
                                        SettingsField::ProtectedPaths,
                                        "Protected paths (comma separated)",
                                        cage_protected_paths_input,
                                        draft.shown_problem(SettingsField::ProtectedPaths),
                                    ))
                                    .child(labeled_checked(
                                        theme,
                                        SettingsField::PidLimit,
                                        "Process limit for a session",
                                        cage_pids_input,
                                        draft.shown_problem(SettingsField::PidLimit),
                                    ))
                                    .child(labeled_checked(
                                        theme,
                                        SettingsField::CommandTimeout,
                                        "Default command timeout in seconds",
                                        cage_timeout_input,
                                        draft.shown_problem(SettingsField::CommandTimeout),
                                    ))
                            }))
                            .child(card(theme, "Host access & Full Computer mode", |inner| {
                                let allow_host = state.cage_allow_unrestricted_host;
                                let default_guard = state.cage_default_credential_guard;
                                let on_allow_host =
                                    handlers.on_cage_allow_unrestricted_host.clone();
                                let on_default_guard =
                                    handlers.on_cage_default_credential_guard.clone();
                                inner
                                    .child(muted(
                                        theme,
                                        "Allow individual sessions to opt out of the workspace cage \
                                         and run commands directly on this computer. Sessions always \
                                         start caged unless you explicitly unlock them or start a \
                                         Full Computer session. Every host-mode command is written \
                                         to the audit log.",
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child("Allow Full Computer sessions:"),
                                            )
                                            .children([false, true].into_iter().map(move |enabled| {
                                                let selected = enabled == allow_host;
                                                let on_allow_host = on_allow_host.clone();
                                                div()
                                                    .id(if enabled {
                                                        "cage-allow-host-on"
                                                    } else {
                                                        "cage-allow-host-off"
                                                    })
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_md()
                                                    .bg(if selected {
                                                        if enabled {
                                                            theme.destructive
                                                        } else {
                                                            theme.primary
                                                        }
                                                    } else {
                                                        theme.card
                                                    })
                                                    .text_color(if selected {
                                                        if enabled {
                                                            theme.destructive_foreground
                                                        } else {
                                                            theme.primary_foreground
                                                        }
                                                    } else {
                                                        theme.foreground
                                                    })
                                                    .text_sm()
                                                    .cursor_pointer()
                                                    .on_click(move |e, w, cx| {
                                                        on_allow_host(enabled, e, w, cx)
                                                    })
                                                    .child(if enabled { "Allowed" } else { "Disabled" })
                                            })),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child("Default to Credential Guard:"),
                                            )
                                            .children([true, false].into_iter().map(move |enabled| {
                                                let selected = enabled == default_guard;
                                                let on_default_guard = on_default_guard.clone();
                                                div()
                                                    .id(if enabled {
                                                        "cage-cred-guard-on"
                                                    } else {
                                                        "cage-cred-guard-off"
                                                    })
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_md()
                                                    .bg(if selected {
                                                        theme.primary
                                                    } else {
                                                        theme.card
                                                    })
                                                    .text_color(if selected {
                                                        theme.primary_foreground
                                                    } else {
                                                        theme.foreground
                                                    })
                                                    .text_sm()
                                                    .cursor_pointer()
                                                    .on_click(move |e, w, cx| {
                                                        on_default_guard(enabled, e, w, cx)
                                                    })
                                                    .child(if enabled {
                                                        "On (protects ~/.ssh & Keychains)"
                                                    } else {
                                                        "Off"
                                                    })
                                            })),
                                    )
                                    .child(labeled_checked(
                                        theme,
                                        SettingsField::UnrestrictedIdleMins,
                                        "Auto-expire Full Computer after idle (minutes, blank or 0 = never)",
                                        cage_idle_timeout_input,
                                        draft.shown_problem(SettingsField::UnrestrictedIdleMins),
                                    ))
                            }))
                            .child(card(theme, "Session loopback", |inner| {
                                inner
                                    .child(muted(
                                        theme,
                                        "Allow a session to connect to TCP listeners it created \
                                         itself (local dev servers and tests). Host services and \
                                         other sessions stay unreachable.",
                                    ))
                                    .children([false, true].into_iter().map({
                                        let on_loopback = handlers.on_cage_loopback.clone();
                                        move |enabled| {
                                            let selected = enabled == loopback;
                                            let on_loopback = on_loopback.clone();
                                            div()
                                                .id(if enabled {
                                                    "cage-loopback-on"
                                                } else {
                                                    "cage-loopback-off"
                                                })
                                                .px_2()
                                                .py_1()
                                                .rounded_md()
                                                .bg(if selected {
                                                    theme.primary
                                                } else {
                                                    theme.card
                                                })
                                                .text_color(if selected {
                                                    theme.primary_foreground
                                                } else {
                                                    theme.foreground
                                                })
                                                .text_sm()
                                                .cursor_pointer()
                                                .on_click(move |e, w, cx| on_loopback(enabled, e, w, cx))
                                                .child(if enabled { "Allowed" } else { "Blocked" })
                                        }
                                    }))
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .when_some(state.cage_notice.clone(), |el, notice| {
                                        el.child(
                                            div()
                                                .text_sm()
                                                .text_color(theme.destructive)
                                                .child(notice),
                                        )
                                    })
                                    .child(primary_btn_enabled(
                                        theme,
                                        "save-cage-settings",
                                        "Save development settings",
                                        draft.blocker(SettingsSection::Development).is_none(),
                                        on_save,
                                    )),
                            )
                        })
                        .when(section == SettingsSection::Providers, |el| el.child(provider_panel))
                        .when(section == SettingsSection::Audit, |el| {
                            el.child(card(theme, "Audit", |inner| {
                                inner
                                    .child(row(theme, "Net posture", state.net_posture.as_str()))
                                    .child(row(
                                        theme,
                                        "Full Computer mode",
                                        if state.cage_policy.allow_unrestricted_host {
                                            "Allowed (per-session opt-in)"
                                        } else {
                                            "Disabled"
                                        },
                                    ))
                                    .when(state.audit_events.is_empty(), |el| {
                                        el.child(muted(theme, "No audit events recorded yet."))
                                    })
                                    .children(state.audit_events.iter().take(40).map(|ev| {
                                        let (pill_label, pill_bg, pill_fg) =
                                            if ev.hook == "host_unrestricted" {
                                                (
                                                    "UNRESTRICTED",
                                                    theme.destructive.opacity(0.16),
                                                    theme.destructive,
                                                )
                                            } else if ev.hook == "host_guarded" {
                                                (
                                                    "GUARDED",
                                                    theme.warning.opacity(0.18),
                                                    theme.warning,
                                                )
                                            } else if ev.denied {
                                                (
                                                    "DENIED",
                                                    theme.destructive.opacity(0.14),
                                                    theme.destructive,
                                                )
                                            } else {
                                                (
                                                    "ALLOWED",
                                                    theme.success.opacity(0.15),
                                                    theme.success,
                                                )
                                            };
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .py(px(3.))
                                            .border_b_1()
                                            .border_color(theme.border.opacity(0.45))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(6.))
                                                    .py(px(2.))
                                                    .rounded(px(4.))
                                                    .bg(pill_bg)
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(9.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pill_fg)
                                                    .child(pill_label),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(11.))
                                                    .text_color(theme.muted_foreground)
                                                    .child(ev.hook.clone()),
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
                                                    .child(ev.path.clone()),
                                            )
                                    }))
                            }))
                        }),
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

/// The footer the whole page shares: what is unsaved, the one control that
/// writes it, and the one that throws it away.
///
/// It is a sibling of the scrolling body rather than a layer over it, so it can
/// never sit on the last field. It appears only when there is something to say —
/// unsaved edits in the section on screen, or the confirmation of a save that
/// just landed.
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
                        // The reason Save is not offered, in the field's own
                        // words.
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
