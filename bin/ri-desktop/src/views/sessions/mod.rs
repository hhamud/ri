use crate::callbacks::{ClickHandler, OutsidePress, StrHandler};
use crate::components::{EmptyAction, empty_state};
use std::collections::BTreeMap;

#[cfg(test)]
use chrono::Local;
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, TimeZone};
use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, StatefulInteractiveElement,
    Styled, div, prelude::*, px, rgb,
};
use ri_sdk::protocol::{SessionSummaryData, WorkspaceSummary};

use crate::components::{ICON_MD, ICON_SM, ICON_XS, Icon, icon_at};
use crate::state::{AppState, PROJECTS_LIST_KEY, session_in_workspace};
use crate::theme::{FONT_MONO, FONT_SANS, TITLEBAR_HEIGHT, TRAFFIC_LIGHT_CLEARANCE, Theme};

const GENERAL_WORKSPACE: &str = "general";
/// Stored in `collapsed_workspaces` so All projects can toggle without a new handler.
const PROJECTS_VIEW: &str = PROJECTS_LIST_KEY;

/// Docked session drawer width.
const DRAWER_WIDTH: f32 = 242.0;
/// Section kicker size (`.kicker` / `.day` are 11px).
const SECTION_LABEL: f32 = 11.0;
/// Idle session dot from the mock (`.dot`).
fn dot_idle() -> Rgba {
    rgb(0xb0b3b8)
}

mod rows;
use rows::*;

#[derive(Clone)]
pub struct DrawerHandlers {
    pub on_new: ClickHandler,
    pub on_new_host: ClickHandler,
    pub on_close: ClickHandler,
    pub on_back: ClickHandler,
    pub on_settings: ClickHandler,
    pub on_select: StrHandler,
    pub on_pin: StrHandler,
    pub on_archive: StrHandler,
    pub on_unarchive: StrHandler,
    pub on_toggle_archived: ClickHandler,
    /// Open or close one row's `⋯` menu.
    pub on_session_menu: StrHandler,
    /// Ask before deleting one session. The confirmation is what deletes.
    pub on_ask_delete: StrHandler,
    /// Delete the session the confirmation names. Only the confirmation calls
    /// this: no row action reaches it directly.
    pub on_delete: StrHandler,
    pub on_cancel_delete_session: ClickHandler,
    pub on_new_in: StrHandler,
    pub on_new_workspace: ClickHandler,
    pub on_agents: StrHandler,
    pub on_toggle_group: StrHandler,
    /// Expand/collapse the subagent sessions nested under one parent.
    pub on_toggle_subagents: StrHandler,
    pub on_choose: StrHandler,
    pub on_github: ClickHandler,
    /// Add a workspace on another machine, over SSH.
    pub on_ssh: ClickHandler,
    /// Empty the drawer's search field. The empty state offers this instead of a
    /// "new session" button, so a typo cannot read as an empty workspace.
    pub on_clear_search: ClickHandler,
    pub on_delete_all: ClickHandler,
    pub on_confirm_delete_all: ClickHandler,
    pub on_cancel_delete_all: ClickHandler,
    /// A press away from a row's `⋯` menu: put it away, the way Escape does.
    pub on_press_away: OutsidePress,
}

/// The empty-state note `(text, selector)` for the drawer's active list when it
/// rendered no rows. The archived section below it carries its own note.
pub(super) fn drawer_empty_state(querying: bool) -> (&'static str, &'static str) {
    if querying {
        ("No sessions match this search.", "drawer-empty-active")
    } else {
        ("No sessions in this workspace yet.", "drawer-empty-active")
    }
}

pub fn session_drawer(
    theme: Theme,
    state: &AppState,
    _search: impl IntoElement,
    handlers: DrawerHandlers,
) -> impl IntoElement {
    if !state.drawer_open {
        return div().id("drawer-closed");
    }
    let frost = state.frost;
    let now = crate::views::chat::cached_local_now();
    // One menu at a time: the row that owns it reads this, the rest close.
    let open_menu = state.session_menu.clone();
    // Search lives in the shell dialog. Keep the day list stable behind it.
    let query = String::new();
    let workspace_names: BTreeMap<String, String> = if !query.is_empty() || state.archived_open {
        state
            .workspaces
            .iter()
            .map(|w| (w.id.clone(), w.name.clone()))
            .collect()
    } else {
        BTreeMap::new()
    };
    // The workspace grouping (and the active-workspace filter) belong to the
    // active list; archived sessions render in the section below it.
    let projects_view = state.collapsed_workspaces.contains(PROJECTS_VIEW);
    let chosen = state.active_workspace_id.as_deref();
    let sessions: Vec<SessionSummaryData> = state
        .sessions
        .iter()
        .filter(|s| {
            session_in_active_list(s, chosen)
                && (query.is_empty()
                    || matches_query(
                        s,
                        workspace_name(&workspace_names, &s.workspace_id).as_deref(),
                        &query,
                    ))
        })
        .cloned()
        .collect();
    // Delegated sessions nest under the session that delegated them instead of
    // repeating as top-level rows. Nesting is applied to each visible batch, so
    // a child whose parent is archived or filtered out stays reachable.
    let nested = nest_sessions(&sessions);
    let days = if projects_view {
        Vec::new()
    } else {
        group_by_day_at(&nested, now)
    };
    let groups = if projects_view {
        group_sessions_at(state, &nested, &query, now)
    } else {
        Vec::new()
    };
    // Archived sessions are listed in the drawer's Archived section, across
    // workspaces, below the active list. When collapsed, count top-level groups
    // without cloning every archived SessionSummaryData.
    let (archived, archived_count) = if state.archived_open {
        let archived_raw: Vec<SessionSummaryData> = state
            .sessions
            .iter()
            .filter(|s| s.is_archived)
            .cloned()
            .collect();
        let nested_archived = nest_sessions(&archived_raw);
        let count = nested_archived.len();
        (nested_archived, count)
    } else {
        (Vec::new(), count_top_level_archived(&state.sessions))
    };

    div()
        .id("session-drawer")
        .w(px(DRAWER_WIDTH))
        .h_full()
        .flex()
        .flex_col()
        .bg(theme.surface_chrome(state.frost))
        .overflow_hidden()
        .border_r_1()
        .border_color(theme.sidebar_border)
        .child(drawer_header(
            theme,
            handlers.on_new.clone(),
            handlers.on_close.clone(),
            handlers.on_back.clone(),
        ))
        .when(!projects_view, |el| {
            el.child(new_session_top_row(theme, handlers.on_new.clone()))
                .when(state.cage_policy.allow_unrestricted_host, |el| {
                    el.child(new_host_session_row(theme, handlers.on_new_host.clone()))
                })
                .child(workspace_card(
                    theme,
                    state,
                    handlers.on_toggle_group.clone(),
                ))
        })
        .when(projects_view, |el| {
            el.child(projects_button(
                theme,
                true,
                handlers.on_toggle_group.clone(),
                handlers.on_new_workspace.clone(),
            ))
            .child(kicker(theme, "Projects"))
        })
        .child(
            div()
                .id("session-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(8.))
                .pb(px(8.))
                .when(
                    state.sessions_loaded && !projects_view && days.is_empty(),
                    |el| {
                        let (text, id) = drawer_empty_state(!query.is_empty());
                        // A search that found nothing is not an empty drawer:
                        // it offers the way back, not a new session.
                        let action = if query.is_empty() {
                            Some(EmptyAction {
                                label: "New session",
                                shortcut: Some("⌘N"),
                                handler: handlers.on_new.clone(),
                            })
                        } else {
                            Some(EmptyAction {
                                label: "Clear search",
                                shortcut: None,
                                handler: handlers.on_clear_search.clone(),
                            })
                        };
                        let hint = if query.is_empty() {
                            Some("Sessions stay in the workspace they were started in.".to_string())
                        } else {
                            Some(format!("Nothing here matches “{query}”."))
                        };
                        el.child(empty_state(
                            theme,
                            id,
                            Icon::Search,
                            text.to_string(),
                            hint,
                            action,
                        ))
                    },
                )
                .when(
                    state.sessions_loaded && projects_view && groups.is_empty(),
                    |el| {
                        el.child(empty_note(
                            theme,
                            if query.is_empty() {
                                "No workspaces yet."
                            } else {
                                "No matching sessions."
                            },
                            "drawer-empty-projects",
                        ))
                    },
                )
                .when(state.sessions_loaded && !projects_view, {
                    let on_select = handlers.on_select.clone();
                    let on_pin = handlers.on_pin.clone();
                    let on_archive = handlers.on_archive.clone();
                    let on_unarchive = handlers.on_unarchive.clone();
                    let on_menu = handlers.on_session_menu.clone();
                    let on_request_delete = handlers.on_ask_delete.clone();
                    let on_toggle_subagents = handlers.on_toggle_subagents.clone();
                    let on_press_away = handlers.on_press_away.clone();
                    let active = state.active_session_id.clone();
                    let collapsed_subagents = state.collapsed_subagents.clone();
                    let open_menu = open_menu.clone();
                    move |el| {
                        el.children(days.into_iter().map(move |(label, sessions)| {
                            let on_select = on_select.clone();
                            let on_pin = on_pin.clone();
                            let on_archive = on_archive.clone();
                            let on_unarchive = on_unarchive.clone();
                            let on_menu = on_menu.clone();
                            let on_request_delete = on_request_delete.clone();
                            let on_toggle_subagents = on_toggle_subagents.clone();
                            let on_press_away = on_press_away.clone();
                            let active = active.clone();
                            let collapsed_subagents = collapsed_subagents.clone();
                            let open_menu = open_menu.clone();
                            div()
                                .child(day_label(theme, label))
                                .children(sessions.into_iter().map(move |nested| {
                                    let collapsed =
                                        collapsed_subagents.contains(&nested.parent.session_id);
                                    session_group(
                                        theme,
                                        frost,
                                        nested,
                                        None,
                                        active.clone(),
                                        collapsed,
                                        now,
                                        SessionGroupHandlers {
                                            row: SessionRowHandlers {
                                                on_select: on_select.clone(),
                                                on_pin: on_pin.clone(),
                                                on_archive: on_archive.clone(),
                                                on_unarchive: on_unarchive.clone(),
                                                on_menu: on_menu.clone(),
                                                on_request_delete: on_request_delete.clone(),
                                                on_press_away: on_press_away.clone(),
                                            },
                                            on_toggle: on_toggle_subagents.clone(),
                                            open_menu: open_menu.clone(),
                                        },
                                    )
                                }))
                        }))
                    }
                })
                .when(state.sessions_loaded && projects_view, {
                    let handlers_select = handlers.on_select.clone();
                    let handlers_pin = handlers.on_pin.clone();
                    let handlers_archive = handlers.on_archive.clone();
                    let handlers_unarchive = handlers.on_unarchive.clone();
                    let handlers_menu = handlers.on_session_menu.clone();
                    let handlers_request_delete = handlers.on_ask_delete.clone();
                    let handlers_new_in = handlers.on_new_in.clone();
                    let handlers_agents = handlers.on_agents.clone();
                    let handlers_toggle = handlers.on_toggle_group.clone();
                    let handlers_toggle_subagents = handlers.on_toggle_subagents.clone();
                    let handlers_choose = handlers.on_choose.clone();
                    let handlers_press_away = handlers.on_press_away.clone();
                    let on_new_workspace = handlers.on_new_workspace.clone();
                    let on_github = handlers.on_github.clone();
                    let on_ssh = handlers.on_ssh.clone();
                    let active = state.active_session_id.clone();
                    let collapsed = state.collapsed_workspaces.clone();
                    let collapsed_subagents = state.collapsed_subagents.clone();
                    let open_menu = open_menu.clone();
                    move |el| {
                        el.child(new_workspace_row(theme, on_new_workspace))
                            .child(ssh_row(theme, on_ssh))
                            .child(github_row(theme, on_github))
                            .children(groups.into_iter().map({
                                let handlers_select = handlers_select.clone();
                                let handlers_pin = handlers_pin.clone();
                                let handlers_archive = handlers_archive.clone();
                                let handlers_unarchive = handlers_unarchive.clone();
                                let handlers_menu = handlers_menu.clone();
                                let handlers_request_delete = handlers_request_delete.clone();
                                let handlers_new_in = handlers_new_in.clone();
                                let handlers_agents = handlers_agents.clone();
                                let handlers_toggle = handlers_toggle.clone();
                                let handlers_toggle_subagents = handlers_toggle_subagents.clone();
                                let handlers_choose = handlers_choose.clone();
                                let handlers_press_away = handlers_press_away.clone();
                                let active = active.clone();
                                let collapsed = collapsed.clone();
                                let collapsed_subagents = collapsed_subagents.clone();
                                let open_menu = open_menu.clone();
                                move |(wid, group)| {
                                    let is_collapsed = collapsed.contains(&wid);
                                    workspace_block(
                                        theme,
                                        frost,
                                        wid,
                                        group,
                                        is_collapsed,
                                        active.clone(),
                                        now,
                                        WorkspaceHandlers {
                                            on_select: handlers_select.clone(),
                                            on_pin: handlers_pin.clone(),
                                            on_archive: handlers_archive.clone(),
                                            on_unarchive: handlers_unarchive.clone(),
                                            on_menu: handlers_menu.clone(),
                                            on_request_delete: handlers_request_delete.clone(),
                                            open_menu: open_menu.clone(),
                                            collapsed_subagents: collapsed_subagents.clone(),
                                            on_new_in: handlers_new_in.clone(),
                                            on_agents: handlers_agents.clone(),
                                            on_toggle: handlers_toggle.clone(),
                                            on_choose: handlers_choose.clone(),
                                            on_toggle_subagents: handlers_toggle_subagents.clone(),
                                            on_press_away: handlers_press_away.clone(),
                                        },
                                    )
                                }
                            }))
                    }
                })
                .when(state.sessions_loaded, {
                    let on_select = handlers.on_select.clone();
                    let on_pin = handlers.on_pin.clone();
                    let on_archive = handlers.on_archive.clone();
                    let on_unarchive = handlers.on_unarchive.clone();
                    let on_menu = handlers.on_session_menu.clone();
                    let on_request_delete = handlers.on_ask_delete.clone();
                    let on_toggle = handlers.on_toggle_archived.clone();
                    let on_toggle_subagents = handlers.on_toggle_subagents.clone();
                    let on_press_away = handlers.on_press_away.clone();
                    let active = state.active_session_id.clone();
                    let workspace_names = workspace_names.clone();
                    let collapsed_subagents = state.collapsed_subagents.clone();
                    let open = state.archived_open;
                    let count = archived_count;
                    let none = archived_count == 0;
                    move |el| {
                        el.child(drawer_rule(theme))
                            .child(archived_section_header(theme, open, count, on_toggle))
                            .when(open, |el| {
                                el.children(archived.into_iter().map(|nested| {
                                    let collapsed =
                                        collapsed_subagents.contains(&nested.parent.session_id);
                                    let workspace = workspace_names
                                        .get(&nested.parent.workspace_id)
                                        .cloned()
                                        .unwrap_or_else(|| nested.parent.workspace_id.clone());
                                    session_group(
                                        theme,
                                        frost,
                                        nested,
                                        Some(workspace),
                                        active.clone(),
                                        collapsed,
                                        now,
                                        SessionGroupHandlers {
                                            row: SessionRowHandlers {
                                                on_select: on_select.clone(),
                                                on_pin: on_pin.clone(),
                                                on_archive: on_archive.clone(),
                                                on_unarchive: on_unarchive.clone(),
                                                on_menu: on_menu.clone(),
                                                on_request_delete: on_request_delete.clone(),
                                                on_press_away: on_press_away.clone(),
                                            },
                                            on_toggle: on_toggle_subagents.clone(),
                                            open_menu: open_menu.clone(),
                                        },
                                    )
                                }))
                                .when(none, |el| {
                                    el.child(empty_note(
                                        theme,
                                        "Nothing archived in this workspace set.",
                                        "drawer-empty-archived",
                                    ))
                                })
                            })
                    }
                }),
        )
        .child(account_row(
            theme,
            state.git_branch.as_deref(),
            !state.sessions.is_empty(),
            handlers.on_delete_all,
            handlers.on_settings,
        ))
}
/// Confirm ending one session.
///
/// The row menu asks for this rather than deleting: a session's transcript is
/// gone for good once it is deleted, so the one irreversible action in the
/// drawer is never one click from an open menu. The confirmation names the
/// session, so two rows with the same name cannot be confused.
pub fn session_delete_modal(
    theme: Theme,
    name: String,
    on_confirm: ClickHandler,
    on_cancel: ClickHandler,
) -> impl IntoElement {
    let title = if name.trim().is_empty() {
        "Untitled".to_string()
    } else {
        name.trim().to_string()
    };
    div()
        .id("delete-session-modal")
        .debug_selector(|| "delete-session-modal".to_string())
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::rgba(0x00000088))
        .on_click({
            let cb = on_cancel.clone();
            move |event, window, cx| {
                cx.stop_propagation();
                cb(event, window, cx)
            }
        })
        .child(
            div()
                .id("delete-session-card")
                .w(px(380.))
                .p_5()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .flex()
                .flex_col()
                .gap_3()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("Delete “{title}”?")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            "This permanently deletes the session and its transcript. This cannot be undone.",
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            div()
                                .id("cancel-delete-session")
                                .debug_selector(|| "cancel-delete-session".to_string())
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_xs()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .on_click(move |e, w, cx| on_cancel(e, w, cx))
                                .child("Cancel"),
                        )
                        .child(
                            div()
                                .id("confirm-delete-session")
                                .debug_selector(|| "confirm-delete-session".to_string())
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_xs()
                                .cursor_pointer()
                                .bg(theme.destructive)
                                .text_color(theme.destructive_foreground)
                                .hover(|s| s.opacity(0.9))
                                .on_click(move |e, w, cx| on_confirm(e, w, cx))
                                .child("Delete session"),
                        ),
                ),
        )
}

pub fn delete_all_modal(
    theme: Theme,
    delete_confirm: impl IntoElement,
    delete_armed: bool,
    on_confirm: ClickHandler,
    on_cancel: ClickHandler,
) -> impl IntoElement {
    div()
        .id("delete-all-modal")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::rgba(0x00000088))
        .on_click({
            let cb = on_cancel.clone();
            move |e, w, cx| cb(e, w, cx)
        })
        .child(
            div()
                .id("delete-all-card")
                .w(px(280.))
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.card)
                .flex()
                .flex_col()
                .gap_2()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_sm()
                        .text_color(theme.foreground)
                        .child("Delete All Sessions"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("This will permanently delete all sessions across all profiles. This action cannot be undone."),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Type DELETE ALL to confirm:"),
                )
                .child(delete_confirm)
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            div()
                                .id("cancel-delete-all")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_xs()
                                .cursor_pointer()
                                .on_click(move |e, w, cx| on_cancel(e, w, cx))
                                .child("Cancel"),
                        )
                        .child(
                            div()
                                .id("confirm-delete-all")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_xs()
                                .cursor_pointer()
                                .when(delete_armed, |el| {
                                    el.bg(theme.destructive)
                                        .text_color(theme.destructive_foreground)
                                })
                                .when(!delete_armed, |el| {
                                    el.text_color(theme.muted_foreground).opacity(0.5)
                                })
                                .on_click(move |e, w, cx| on_confirm(e, w, cx))
                                .child("Delete All"),
                        ),
                ),
        )
}

pub(crate) use parts::relative_when;
mod parts;
use parts::*;

pub fn current_title(state: &AppState) -> Option<String> {
    state
        .active_session_id
        .as_ref()
        .and_then(|id| state.sessions.iter().find(|s| &s.session_id == id))
        .map(|s| s.name.clone())
        .filter(|s| !s.is_empty() && s != "RI")
}

#[cfg(test)]
mod tests {
    use super::parts::{
        absolute_when_at, group_by_day, message_count_label, nest_sessions, relative_when,
        session_in_active_list, session_meta_lead,
    };
    use super::rows::display_root;
    use chrono::{Local, TimeZone};
    use ri_sdk::protocol::SessionSummaryData;

    fn sess(id: &str, workspace_id: &str, archived: bool) -> SessionSummaryData {
        SessionSummaryData {
            session_id: id.into(),
            name: id.into(),
            message_count: 1,
            created_at: "2026-01-01T00:00:00Z".into(),
            is_pinned: false,
            run_state: ri_sdk::message::RunState::Idle,
            workspace_id: workspace_id.into(),
            is_archived: archived,
            parent_session_id: None,
            access_mode: Default::default(),
        }
    }

    /// R3, R4: the active list holds the non-archived sessions of the chosen
    /// workspace; archived sessions belong to the section below it and never
    /// join the list. Enumerated exhaustively over archive state x workspace x
    /// chosen workspace.
    #[test]
    fn active_list_excludes_archived_and_filters_by_workspace() {
        let sessions = [
            sess("g-active", "general", false),
            sess("g-archived", "general", true),
            sess("a-active", "proj-a", false),
            sess("a-archived", "proj-a", true),
        ];
        let chosen_cases: [Option<&str>; 4] = [None, Some(""), Some("general"), Some("proj-a")];
        for chosen in chosen_cases {
            for session in &sessions {
                // Independent oracle: with no chosen workspace there is no
                // workspace filter; empty and "general" are the one general
                // workspace; a named choice holds exactly its own id.
                let ws = session.workspace_id.as_str();
                let in_scope = match chosen {
                    None => true,
                    Some(id) if id.is_empty() || id == "general" => {
                        ws.is_empty() || ws == "general"
                    }
                    Some(id) => ws == id,
                };
                let want = !session.is_archived && in_scope;
                assert_eq!(
                    session_in_active_list(session, chosen),
                    want,
                    "active membership of {} under chosen {chosen:?}",
                    session.session_id
                );
                assert!(
                    !(session.is_archived && session_in_active_list(session, chosen)),
                    "an archived session never joins the active list"
                );
            }
        }
    }

    /// R9: the active list keeps its two notes (empty vs filtered); the
    /// archived section carries its own note and selector. The copy names the
    /// workspace and the search, because "No sessions yet" was answering a
    /// question the reader had not asked.
    #[test]
    fn empty_drawer_notes_are_list_specific() {
        use super::drawer_empty_state;
        assert_eq!(
            drawer_empty_state(false),
            ("No sessions in this workspace yet.", "drawer-empty-active")
        );
        assert_eq!(
            drawer_empty_state(true),
            ("No sessions match this search.", "drawer-empty-active")
        );
    }

    fn child(mut session: SessionSummaryData, parent: &str) -> SessionSummaryData {
        session.parent_session_id = Some(parent.into());
        session
    }

    /// A delegated session is listed once, under the session that delegated it.
    /// The child keeps its own row (and so its own conversation), which is the
    /// difference between nesting and merging.
    #[test]
    fn delegated_sessions_nest_under_their_parent() {
        let sessions = vec![
            sess("main", "general", false),
            child(sess("kid", "general", false), "main"),
            sess("other", "general", false),
        ];
        let nested = nest_sessions(&sessions);
        assert_eq!(
            nested
                .iter()
                .map(|group| group.parent.session_id.as_str())
                .collect::<Vec<_>>(),
            ["main", "other"],
            "the child is not a top-level row of its own"
        );
        assert_eq!(nested[0].children.len(), 1);
        assert_eq!(nested[0].children[0].session_id, "kid");
        assert!(nested[1].children.is_empty());
        assert_eq!(nested[0].summary(), "1 subagent · all idle");
    }

    /// Nesting is presentation, not the only record of lineage: a child whose
    /// parent is archived, deleted, or filtered out still has to be reachable,
    /// so it falls back to a top-level row instead of vanishing.
    #[test]
    fn a_child_whose_parent_is_not_listed_stays_top_level() {
        let orphan = nest_sessions(&[child(sess("kid", "general", false), "gone")]);
        assert_eq!(orphan.len(), 1);
        assert_eq!(orphan[0].parent.session_id, "kid");
        assert!(orphan[0].children.is_empty());

        // A self-parenting row is its own parent; it must not disappear into
        // its own children list.
        let self_parented = nest_sessions(&[child(sess("loop", "general", false), "loop")]);
        assert_eq!(self_parented.len(), 1);
        assert_eq!(self_parented[0].parent.session_id, "loop");
        assert!(self_parented[0].children.is_empty());
    }

    /// The day heading follows the parent: a child that ran across midnight
    /// belongs to its parent's bucket, or the group would split in two.
    #[test]
    fn day_buckets_follow_the_parent() {
        let now = chrono::Local::now();
        let yesterday = now - chrono::Duration::days(1);
        let mut parent = sess("main", "general", false);
        parent.created_at = now.to_rfc3339();
        let mut kid = child(sess("kid", "general", false), "main");
        kid.created_at = yesterday.to_rfc3339();
        let days = group_by_day(&nest_sessions(&[parent, kid]));
        assert_eq!(days.len(), 1, "a run across midnight is one group");
        assert_eq!(days[0].0, "Today");
        assert_eq!(days[0].1[0].children.len(), 1);
        assert_eq!(days[0].1[0].children[0].session_id, "kid");
    }

    /// The collapsed summary reports progress, so a hidden group cannot go
    /// quiet: the count is every child, the number beside it only the running
    /// ones.
    #[test]
    fn collapsed_summary_counts_children_and_running_ones() {
        let mut sessions = vec![sess("main", "general", false)];
        for id in ["a", "b", "c"] {
            sessions.push(child(sess(id, "general", false), "main"));
        }
        sessions[1].run_state = ri_sdk::message::RunState::Running;
        let nested = nest_sessions(&sessions);
        assert_eq!(nested[0].running_children(), 1);
        assert_eq!(nested[0].summary(), "3 subagents · 1 running");
    }

    #[test]
    fn display_root_folds_home_and_drops_blank_paths() {
        assert_eq!(display_root("   "), "");
        assert_eq!(display_root("/var/lib/ri"), "/var/lib/ri");
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            assert_eq!(display_root(&format!("{home}/proj")), "~/proj");
        }
    }

    #[test]
    fn relative_when_drops_a_timestamp_it_cannot_parse() {
        assert_eq!(relative_when("not-a-timestamp"), "");
        assert_eq!(relative_when(""), "");
    }

    /// One grammar for every row: a parent and a child differ in the workspace
    /// prefix the section adds, never in the order of what they say.
    #[test]
    fn every_session_row_shares_one_metadata_grammar() {
        assert_eq!(message_count_label(1), "1 message");
        assert_eq!(message_count_label(12), "12 messages");
        assert_eq!(session_meta_lead(12, false, None), "12 messages");
        assert_eq!(session_meta_lead(12, true, None), "Running · 12 messages");
        assert_eq!(
            session_meta_lead(3, false, Some("studio")),
            "studio · 3 messages"
        );
        // A row with no workspace and a whitespace-only name read the same.
        assert_eq!(session_meta_lead(3, false, Some("   ")), "3 messages");
        assert_eq!(session_meta_lead(3, false, Some("")), "3 messages");
    }

    /// The tooltip answers with a day and a time, and says nothing it cannot
    /// parse.
    #[test]
    fn an_absolute_stamp_names_the_day_and_the_time() {
        let now = Local.with_ymd_and_hms(2026, 3, 6, 10, 0, 0).unwrap();
        let same_year = Local.with_ymd_and_hms(2026, 3, 5, 9, 41, 0).unwrap();
        assert_eq!(
            absolute_when_at(&same_year.to_rfc3339(), now),
            "Thu 5 Mar, 09:41"
        );
        // A stamp from another year keeps it, so two March mornings cannot be
        // mistaken for each other.
        let last_year = Local.with_ymd_and_hms(2024, 3, 5, 9, 41, 0).unwrap();
        assert_eq!(
            absolute_when_at(&last_year.to_rfc3339(), now),
            "Tue 5 Mar 2024, 09:41"
        );
        assert_eq!(absolute_when_at("not-a-timestamp", now), "");
        assert_eq!(absolute_when_at("", now), "");
    }
}
