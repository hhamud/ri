use crate::callbacks::ClickHandler;

use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    deferred, div, prelude::*, px,
};

use super::HeaderHandlers;
use crate::components::{ICON_LG, ICON_MD, Icon, MENU_WIDTH, click_away, icon_at, menu_shell};
use crate::state::{AppPage, AppState};
use crate::theme::{
    FONT_MONO, FONT_SANS, Frost, SESSION_DRAWER_WIDTH, TRAFFIC_LIGHT_CLEARANCE, Theme, ThemeId,
};
use crate::views::sessions::current_title;

pub fn chat_header(
    theme: Theme,
    state: &AppState,
    handlers: HeaderHandlers,
    width_px: f32,
    at_window_origin: bool,
) -> impl IntoElement {
    let session_title = current_title(state);
    let crumb = workspace_crumb(state).filter(|_| width_px >= 560.0);
    // A delegated session keeps its lineage in the breadcrumb, so collapsing
    // the group in the drawer still leaves the way back to the parent visible.
    let parent = state
        .active_subagent_parent()
        .map(|parent| (parent.session_id.clone(), parent.name.clone()));
    let crumb_visible = width_px >= 560.0;
    // A docked drawer already shifts this column past the window buttons.
    // An overlay drawer covers the left of the window, so the title starts
    // where that drawer ends. Otherwise the column itself clears the buttons.
    let inset = if !at_window_origin {
        34.0
    } else if state.drawer_open {
        SESSION_DRAWER_WIDTH
    } else {
        TRAFFIC_LIGHT_CLEARANCE
    };
    let session = state.current_session();
    let has_artifact = session.and_then(|s| s.artifact.as_ref()).is_some();
    let has_pdf = session.and_then(|s| s.pdf_panel.as_ref()).is_some();
    let undo_turns = session.map(|s| s.undo_turns.as_slice()).unwrap_or(&[]);
    let latest_active_turn = undo_turns.iter().find(|t| !t.undone);
    let has_redo = undo_turns.iter().any(|t| t.undone);
    let total_undo_turns = undo_turns.len();
    let changes = session_change_count(state);
    let dark = theme.id == ThemeId::Nord;
    // The header is the menu's anchor: the control that opens it hangs at the
    // end of this row and the menu below the row, so a press inside the header
    // is the header's, and a press anywhere else in the window puts the menu
    // away.
    click_away(state.header_menu_open, handlers.on_press_away.clone())
        .id("chat-header")
        .w_full()
        .h(px(58.))
        .flex()
        .items_center()
        .gap(px(16.))
        .pl(px(inset))
        .pr(px(25.))
        .bg(theme.surface_canvas(state.frost))
        .border_b_1()
        .border_color(theme.border)
        .when(!state.drawer_open, |el| {
            el.child(icon_btn(
                theme,
                "toggle-drawer",
                Icon::Menu,
                ICON_LG,
                false,
                handlers.on_toggle.clone(),
            ))
        })
        .child(
            div()
                .id("go-chat")
                .debug_selector(|| "go-chat".into())
                .flex()
                .items_baseline()
                .gap(px(9.))
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .cursor_pointer()
                .on_click({
                    let cb = handlers.on_home.clone();
                    move |event, window, cx| cb(event, window, cx)
                })
                .when_some(crumb, |el, crumb| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .font_family(FONT_SANS)
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(crumb),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(FONT_SANS)
                            .text_size(px(12.))
                            .text_color(theme.border)
                            .child("/"),
                    )
                })
                .when(crumb_visible, |el| {
                    el.when_some(parent, |el, (parent_id, parent_name)| {
                        let cb = handlers.on_select_session.clone();
                        el.child(
                            div()
                                .id("open-parent-session")
                                .debug_selector(|| "open-parent-session".into())
                                .flex_shrink_0()
                                .max_w(px(220.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .font_family(FONT_SANS)
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .cursor_pointer()
                                .hover(|s| s.text_color(theme.foreground))
                                .on_click(move |event, window, cx| {
                                    cb(parent_id.clone(), event, window, cx)
                                })
                                .child(parent_name),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(FONT_SANS)
                                .text_size(px(12.))
                                .text_color(theme.border)
                                .child("/"),
                        )
                    })
                })
                .when_some(session_title, |el, title| {
                    el.child(
                        div()
                            .min_w_0()
                            .font_family(FONT_SANS)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .text_color(theme.foreground)
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(title),
                    )
                }),
        )
        .child(
            div()
                .ml_auto()
                .flex()
                .items_center()
                .gap(px(4.))
                .flex_shrink_0()
                .child(header_access_pill(
                    theme,
                    state,
                    handlers.on_access_menu.clone(),
                ))
                .when_some(latest_active_turn, |el, turn| {
                    el.child(header_undo_btn(
                        theme,
                        "header-undo-btn",
                        "Undo",
                        turn.file_count,
                        state.undo_pending,
                        handlers.on_undo_latest.clone(),
                    ))
                })
                .when(has_redo, |el| {
                    el.child(header_undo_btn(
                        theme,
                        "header-redo-btn",
                        "Redo",
                        0,
                        state.undo_pending,
                        handlers.on_redo_latest.clone(),
                    ))
                })
                .when(total_undo_turns > 0, |el| {
                    el.child(header_text_btn(
                        theme,
                        "header-undo-history",
                        None,
                        "History",
                        total_undo_turns,
                        state.diff_open,
                        handlers.on_open_undo_history.clone(),
                    ))
                })
                .child(header_text_btn(
                    theme,
                    "open-files",
                    None,
                    "Changes",
                    changes,
                    state.page == AppPage::Files,
                    handlers.on_files.clone(),
                ))
                .child(header_text_btn(
                    theme,
                    "theme",
                    Some(if dark { Icon::Sun } else { Icon::Moon }),
                    if dark { "Light" } else { "Dark" },
                    0,
                    false,
                    handlers.on_theme.clone(),
                ))
                .child(icon_btn(
                    theme,
                    "add-action",
                    Icon::MoreHorizontal,
                    ICON_MD,
                    state.header_menu_open,
                    handlers.on_more.clone(),
                )),
        )
        .when(state.header_menu_open, move |el| {
            // The reading column is the next sibling and paints after this header,
            // so an absolute menu here is covered. `deferred` paints after that pass.
            el.child(deferred(header_menu(
                theme,
                state.frost,
                HeaderMenuFlags {
                    can_open_zed: state.can_open_zed,
                    has_artifact,
                    has_pdf,
                },
                &handlers,
            )))
        })
}

/// Clickable execution-access indicator pill in the top chat header.
fn header_access_pill(
    theme: Theme,
    state: &AppState,
    on_click: ClickHandler,
) -> impl IntoElement {
    use ri_sdk::protocol::SessionAccessMode;
    let policy = state
        .current_session()
        .map(|s| &s.access_policy);
    let mode = policy.map(|p| p.mode).unwrap_or_default();
    let rule_count = policy.map(|p| p.extra_fs_rules.len()).unwrap_or(0);
    let (label, dot_color, bg, border, fg) = match mode {
        SessionAccessMode::Workspace => (
            "Cage".to_string(),
            theme.brand,
            theme.subtle,
            theme.border,
            theme.muted_foreground,
        ),
        SessionAccessMode::Custom => {
            let text = if rule_count > 0 {
                format!(
                    "Custom · {} {}",
                    rule_count,
                    if rule_count == 1 { "path" } else { "paths" }
                )
            } else {
                "Custom".to_string()
            };
            (
                text,
                theme.warning,
                theme.warning.opacity(0.14),
                theme.warning.opacity(0.45),
                theme.warning,
            )
        }
        SessionAccessMode::FullHost => (
            "⚡ Full Computer".to_string(),
            theme.destructive,
            theme.destructive.opacity(0.16),
            theme.destructive.opacity(0.55),
            theme.destructive,
        ),
    };
    div()
        .id("header-access-pill")
        .debug_selector(|| "header-access-pill".into())
        .h(px(26.))
        .px(px(9.))
        .rounded(px(999.))
        .flex()
        .items_center()
        .gap(px(6.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .font_family(FONT_SANS)
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(11.5))
        .text_color(fg)
        .cursor_pointer()
        .hover(|s| s.opacity(0.88))
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .when(mode != SessionAccessMode::FullHost, |el| {
            el.child(div().size(px(6.)).rounded_full().bg(dot_color))
        })
        .child(label)
}

/// Persistent red warning strip shown directly below the header whenever the
/// active session has Full Computer (`SessionAccessMode::FullHost`) access.
pub fn host_access_banner(
    theme: Theme,
    state: &AppState,
    on_relock: ClickHandler,
    on_open_access: ClickHandler,
) -> gpui::AnyElement {
    use ri_sdk::protocol::{HostAccessScope, SessionAccessMode};
    let Some(session) = state.current_session() else {
        return div().into_any_element();
    };
    if session.access_policy.mode != SessionAccessMode::FullHost {
        return div().into_any_element();
    }
    let scope_text = match session.access_policy.scope {
        HostAccessScope::SingleTurn => "Next turn only (auto-relocks after reply)",
        HostAccessScope::Timed { .. } => "Timed window (auto-relocks on expiry)",
        HostAccessScope::Session => "Active for this session",
    };
    let guard_text = if session.access_policy.credential_guard {
        "Credential Guard ON"
    } else {
        "Unrestricted host — credentials accessible"
    };
    let cwd = if session.effective_cwd.is_empty() {
        "~".to_string()
    } else {
        session.effective_cwd.clone()
    };
    div()
        .id("host-access-banner")
        .debug_selector(|| "host-access-banner".into())
        .w_full()
        .px(px(20.))
        .py(px(7.))
        .bg(theme.destructive.opacity(0.14))
        .border_b_1()
        .border_color(theme.destructive.opacity(0.45))
        .flex()
        .items_center()
        .gap(px(10.))
        .font_family(FONT_SANS)
        .text_size(px(11.5))
        .child(
            div()
                .flex_shrink_0()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.destructive)
                .child("⚡ Full Computer Access"),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_color(theme.foreground)
                .child(scope_text),
        )
        .child(
            div()
                .flex_shrink_0()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(4.))
                .bg(if session.access_policy.credential_guard {
                    theme.warning.opacity(0.18)
                } else {
                    theme.destructive.opacity(0.22)
                })
                .font_family(FONT_MONO)
                .text_size(px(10.))
                .text_color(if session.access_policy.credential_guard {
                    theme.warning
                } else {
                    theme.destructive
                })
                .child(guard_text),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_family(FONT_MONO)
                .text_size(px(10.5))
                .text_color(theme.muted_foreground)
                .child(format!("cwd: {cwd}")),
        )
        .child(
            div()
                .id("host-banner-configure")
                .flex_shrink_0()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.card)
                .text_size(px(11.))
                .text_color(theme.foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.subtle))
                .on_click(move |e, w, cx| on_open_access(e, w, cx))
                .child("Configure"),
        )
        .child(
            div()
                .id("host-banner-relock")
                .debug_selector(|| "host-banner-relock".into())
                .flex_shrink_0()
                .px(px(9.))
                .py(px(3.))
                .rounded(px(5.))
                .bg(theme.destructive)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(11.))
                .text_color(theme.destructive_foreground)
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .on_click(move |e, w, cx| on_relock(e, w, cx))
                .child("Re-lock to Cage"),
        )
        .into_any_element()
}

/// Compact pill control for one-click Undo / Redo in the top chat header.
fn header_undo_btn(
    theme: Theme,
    id: &'static str,
    label: &'static str,
    file_count: usize,
    pending: bool,
    on_click: ClickHandler,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .h(px(28.))
        .px(px(9.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .gap(px(5.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.subtle)
        .font_family(FONT_SANS)
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(11.5))
        .text_color(if pending {
            theme.muted_foreground
        } else {
            theme.foreground
        })
        .when(pending, |el| el.opacity(0.55))
        .when(!pending, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.accent).border_color(theme.brand.opacity(0.6)))
                .on_click(move |event, window, cx| on_click(event, window, cx))
        })
        .child(label)
        .when(file_count > 0, |el| {
            el.child(
                div()
                    .font_family(FONT_MONO)
                    .text_size(px(10.))
                    .text_color(theme.brand)
                    .child(file_count.to_string()),
            )
        })
}

/// Warning strip shown below the header when an Undo/Redo detects that one or
/// more tracked files were modified on disk outside the session.
pub fn undo_conflict_banner(
    theme: Theme,
    state: &AppState,
    on_force: ClickHandler,
    on_dismiss: ClickHandler,
) -> gpui::AnyElement {
    let Some(prompt) = state.undo_conflict.as_ref() else {
        return div().into_any_element();
    };
    if state.active_session_id.as_deref() != Some(prompt.session_id.as_str()) {
        return div().into_any_element();
    }
    let summary_paths = prompt
        .conflicts
        .iter()
        .take(3)
        .map(|c| format!("{} ({})", c.rel_path, c.reason))
        .collect::<Vec<_>>()
        .join(" · ");
    let extra = prompt.conflicts.len().saturating_sub(3);
    let detail = if extra > 0 {
        format!("{summary_paths} · +{extra} more")
    } else {
        summary_paths
    };
    div()
        .id("undo-conflict-banner")
        .debug_selector(|| "undo-conflict-banner".into())
        .w_full()
        .px(px(20.))
        .py(px(7.))
        .bg(theme.warning.opacity(0.14))
        .border_b_1()
        .border_color(theme.warning.opacity(0.45))
        .flex()
        .items_center()
        .gap(px(10.))
        .font_family(FONT_SANS)
        .text_size(px(11.5))
        .child(
            div()
                .flex_shrink_0()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.warning)
                .child("Undo conflict"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(theme.foreground)
                .child(if detail.is_empty() {
                    prompt.message.clone()
                } else {
                    detail
                }),
        )
        .child(
            div()
                .id("undo-conflict-dismiss")
                .debug_selector(|| "undo-conflict-dismiss".into())
                .flex_shrink_0()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.card)
                .text_size(px(11.))
                .text_color(theme.foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.subtle))
                .on_click(move |e, w, cx| on_dismiss(e, w, cx))
                .child("Dismiss"),
        )
        .child(
            div()
                .id("undo-conflict-force")
                .debug_selector(|| "undo-conflict-force".into())
                .flex_shrink_0()
                .px(px(9.))
                .py(px(3.))
                .rounded(px(5.))
                .bg(theme.warning)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(11.))
                .text_color(theme.background)
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .on_click(move |e, w, cx| on_force(e, w, cx))
                .child("Force overwrite"),
        )
        .into_any_element()
}

/// `studio / layout` when the workspace name and its root directory differ.
fn workspace_crumb(state: &AppState) -> Option<String> {
    let id = state.active_workspace_id.as_deref()?;
    if id.is_empty() || id == "general" {
        return None;
    }
    let workspace = state.workspaces.iter().find(|w| w.id == id)?;
    let name = workspace.name.trim();
    if name.is_empty() {
        return None;
    }
    let root = std::path::Path::new(&workspace.root_dir)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match root {
        Some(root) if root != name => Some(format!("{root} / {name}")),
        _ => Some(name.to_string()),
    }
}

/// Optional entries the menu offers for the current session.
#[derive(Clone, Copy)]
pub(in crate::views::chat) struct HeaderMenuFlags {
    pub(in crate::views::chat) can_open_zed: bool,
    pub(in crate::views::chat) has_artifact: bool,
    pub(in crate::views::chat) has_pdf: bool,
}

fn header_menu(
    theme: Theme,
    frost: Frost,
    flags: HeaderMenuFlags,
    handlers: &HeaderHandlers,
) -> impl IntoElement {
    let HeaderMenuFlags {
        can_open_zed,
        has_artifact,
        has_pdf,
    } = flags;
    let on_search = handlers.on_search.clone();
    let on_new = handlers.on_new.clone();
    let on_export = handlers.on_export.clone();
    let on_settings = handlers.on_settings.clone();
    let on_zed = handlers.on_zed.clone();
    let on_browser = handlers.on_browser.clone();
    let on_pdf = handlers.on_pdf.clone();
    let on_artifact = handlers.on_artifact.clone();
    menu_shell("header-menu", theme, frost, MENU_WIDTH)
        .absolute()
        .top(px(46.))
        .right(px(12.))
        .child(menu_item(
            theme,
            "menu-search",
            Icon::Search,
            "Search sessions",
            on_search,
        ))
        .child(menu_item(
            theme,
            "menu-new",
            Icon::Plus,
            "New session",
            on_new,
        ))
        .child(menu_item(
            theme,
            "export",
            Icon::Download,
            "Export markdown",
            on_export,
        ))
        .child(menu_item(
            theme,
            "menu-settings",
            Icon::Settings,
            "Settings",
            on_settings,
        ))
        .when(can_open_zed, |el| {
            el.child(menu_item(
                theme,
                "open-zed",
                Icon::ExternalLink,
                "Open in Zed",
                on_zed,
            ))
        })
        .child(menu_item(
            theme,
            "menu-browser",
            Icon::Globe,
            "Browser",
            on_browser,
        ))
        .when(has_pdf, |el| {
            el.child(menu_item(theme, "menu-pdf", Icon::FileText, "PDF", on_pdf))
        })
        .when(has_artifact, |el| {
            el.child(menu_item(
                theme,
                "menu-artifact",
                Icon::FileCode,
                "Artifact",
                on_artifact,
            ))
        })
}

fn menu_item(
    theme: Theme,
    id: &'static str,
    kind: Icon,
    label: &'static str,
    on_click: ClickHandler,
) -> impl IntoElement {
    div()
        .id(id)
        .w_full()
        .px(px(8.))
        .py(px(7.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .font_family(FONT_SANS)
        .text_size(px(13.))
        .text_color(theme.popover_foreground)
        .cursor_pointer()
        .hover(|s| s.bg(theme.accent))
        .on_click(move |e, w, cx| on_click(e, w, cx))
        .child(icon_at(kind, ICON_MD).text_color(theme.popover_foreground))
        .child(label)
}

fn icon_btn(
    theme: Theme,
    id: &'static str,
    kind: Icon,
    icon_size: f32,
    active: bool,
    on_click: ClickHandler,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .size(px(28.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        // Idle fill was opaque `background`, a canvas chip on frosted chrome.
        .when(active, |el| el.bg(theme.accent))
        .text_color(if active {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .cursor_pointer()
        .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
        .on_click(move |e, w, cx| on_click(e, w, cx))
        .child(icon_at(kind, icon_size).text_color(if active {
            theme.foreground
        } else {
            theme.muted_foreground
        }))
}

/// Labeled header control from the proposal: quiet until hover, optional count.
fn header_text_btn(
    theme: Theme,
    id: &'static str,
    mark: Option<Icon>,
    label: &'static str,
    count: usize,
    active: bool,
    on_click: ClickHandler,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .h(px(30.))
        .px(px(10.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .gap(px(7.))
        .font_family(FONT_SANS)
        .text_size(px(12.))
        .text_color(if active {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .border_1()
        .border_color(if active {
            theme.border
        } else {
            theme.border.opacity(0.)
        })
        .when(active, |el| el.bg(theme.subtle))
        .cursor_pointer()
        .hover(|style| {
            style
                .bg(theme.subtle)
                .text_color(theme.foreground)
                .border_color(theme.border)
        })
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .when_some(mark, |el, mark| {
            el.child(icon_at(mark, 14.).text_color(theme.muted_foreground))
        })
        .child(label)
        .when(count > 0, |el| {
            el.child(
                div()
                    .font_family(FONT_MONO)
                    .text_size(px(10.))
                    .text_color(theme.brand)
                    .child(count.to_string()),
            )
        })
}

fn session_change_count(state: &AppState) -> usize {
    let Some(session) = state.current_session() else {
        return 0;
    };
    let mut paths = std::collections::HashSet::new();
    for message in &session.messages {
        if let Some(path) = message
            .tool_presentation
            .as_ref()
            .and_then(|presentation| presentation.file_path.as_ref())
        {
            paths.insert(path.clone());
        }
    }
    paths.len()
}
