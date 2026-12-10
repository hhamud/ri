use crate::callbacks::{
    ClickHandler, DragMoveHandler, OutsidePress, RailMoveHandler, RailPreviewHandler, StrHandler,
};
use crate::components::{EmptyAction, empty_state};
use std::collections::BTreeMap;

#[cfg(test)]
use chrono::Local;
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, TimeZone};
use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, StatefulInteractiveElement,
    Styled, deferred, div, prelude::*, px, rgb,
};
use ri_sdk::protocol::SessionSummaryData;

use crate::components::{ICON_MD, ICON_SM, ICON_XS, Icon, icon_at};
use crate::state::{AppState, session_in_workspace};
use crate::theme::{FONT_MONO, FONT_SANS, TITLEBAR_HEIGHT, TRAFFIC_LIGHT_CLEARANCE, Theme};

const GENERAL_WORKSPACE: &str = crate::state::GENERAL_WORKSPACE_ID;

const RAIL_WIDTH: f32 = 46.0;
const SECTION_LABEL: f32 = 11.0;
fn dot_idle() -> Rgba {
    rgb(0xb0b3b8)
}

mod manager;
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
    pub on_session_menu: StrHandler,
    pub on_ask_delete: StrHandler,
    pub on_delete: StrHandler,
    pub on_cancel_delete_session: ClickHandler,
    pub on_new_in: StrHandler,
    pub on_new_workspace: ClickHandler,
    pub on_agents: StrHandler,
    pub on_new_menu: ClickHandler,
    pub on_toggle_subagents: StrHandler,
    pub on_choose: StrHandler,
    pub on_show_all: ClickHandler,
    pub on_github: ClickHandler,
    pub on_ssh: ClickHandler,
    pub on_manage: ClickHandler,
    pub on_rail_move: RailMoveHandler,
    pub on_rail_preview: RailPreviewHandler,
    pub on_drawer_drag: DragMoveHandler<DrawerResizeDrag>,
    pub on_clear_search: ClickHandler,
    pub on_delete_all: ClickHandler,
    pub on_confirm_delete_all: ClickHandler,
    pub on_cancel_delete_all: ClickHandler,
    pub on_press_away: OutsidePress,
}

pub(super) fn drawer_empty_state(scoped: bool, querying: bool) -> (&'static str, &'static str) {
    if querying {
        ("No sessions match this search.", "drawer-empty-active")
    } else if scoped {
        ("No sessions in this workspace yet.", "drawer-empty-active")
    } else {
        ("Nothing here yet.", "drawer-empty-active")
    }
}

/// The payload of a drawer-edge drag. Its own type, so a drag started anywhere
/// else in the shell cannot resize the drawer on its way past.
#[derive(Clone)]
pub struct DrawerResizeDrag;

/// The drawer's right edge, as something that can be dragged.
pub(super) fn drawer_resize_handle(
    theme: Theme,
    on_drag_move: DragMoveHandler<DrawerResizeDrag>,
) -> impl IntoElement {
    div()
        .id("drawer-resize-handle")
        .debug_selector(|| "drawer-resize-handle".into())
        .absolute()
        .top_0()
        .right(px(0.))
        .w(px(5.))
        .h_full()
        .cursor(gpui::CursorStyle::ResizeLeftRight)
        .hover(move |el| el.bg(theme.info))
        .on_drag(DrawerResizeDrag, |_, _, _, cx| {
            cx.new(|_| DrawerResizeGhost)
        })
        .on_drag_move(
            move |event: &gpui::DragMoveEvent<DrawerResizeDrag>, window, cx| {
                on_drag_move(event, window, cx)
            },
        )
}

struct DrawerResizeGhost;

impl gpui::Render for DrawerResizeGhost {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

pub fn session_drawer(
    theme: Theme,
    state: &AppState,
    search: impl IntoElement,
    handlers: DrawerHandlers,
) -> impl IntoElement {
    if !state.drawer_open {
        return div().id("drawer-closed");
    }
    let frost = state.frost;
    let now = crate::views::chat::cached_local_now();
    let open_menu = state.session_menu.clone();
    let query = state.drawer_query.trim().to_lowercase();
    let scoped = state.active_workspace_id.is_some();
    let ready_sessions = state.ready_sessions.clone();
    let ready_for_archived = ready_sessions.clone();
    let workspace_names: BTreeMap<String, String> = state
        .workspaces
        .iter()
        .map(|w| (w.id.clone(), w.name.clone()))
        .collect();
    let names_for_archived = workspace_names.clone();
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
    let nested = nest_sessions(&sessions);
    let days = group_by_day_at(&nested, now);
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
        .w(px(state.drawer_width.px()))
        .h_full()
        .flex()
        .flex_col()
        .bg(theme.surface_chrome(state.frost))
        .overflow_hidden()
        .border_r_1()
        .border_color(theme.sidebar_border)
        .child(drawer_header(
            theme,
            frost,
            state.new_menu_open,
            state.cage_policy.allow_unrestricted_host,
            HeaderHandlers {
                on_menu: handlers.on_new_menu.clone(),
                on_close: handlers.on_close.clone(),
                on_back: handlers.on_back.clone(),
                on_new: handlers.on_new.clone(),
                on_new_host: handlers.on_new_host.clone(),
                on_new_workspace: handlers.on_new_workspace.clone(),
                on_github: handlers.on_github.clone(),
                on_ssh: handlers.on_ssh.clone(),
                on_manage: handlers.on_manage.clone(),
                on_press_away: handlers.on_press_away.clone(),
            },
        ))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(workspace_rail(
                    theme,
                    state,
                    RailHandlers {
                        on_new_workspace: handlers.on_new_workspace.clone(),
                        on_settings: handlers.on_settings.clone(),
                        on_choose: handlers.on_choose.clone(),
                        on_show_all: handlers.on_show_all.clone(),
                        on_move: handlers.on_rail_move.clone(),
                        on_preview: handlers.on_rail_preview.clone(),
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().px(px(8.)).pt(px(8.)).child(search))
                        .child(workspace_card(
                            theme,
                            state,
                            handlers.on_new_in.clone(),
                            handlers.on_manage.clone(),
                        ))
                        .child(
                            div()
                                .id("session-list")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .px(px(8.))
                                .pb(px(8.))
                                .when(state.sessions_loaded && days.is_empty(), |el| {
                                    let (text, id) = drawer_empty_state(scoped, !query.is_empty());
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
                                        Some(
                                            "Sessions stay in the workspace they were started in."
                                                .to_string(),
                                        )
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
                                })
                                .when(state.sessions_loaded, {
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
                                        el.children(days.into_iter().map(
                                            move |(label, sessions)| {
                                                let on_select = on_select.clone();
                                                let on_pin = on_pin.clone();
                                                let on_archive = on_archive.clone();
                                                let on_unarchive = on_unarchive.clone();
                                                let on_menu = on_menu.clone();
                                                let on_request_delete = on_request_delete.clone();
                                                let on_toggle_subagents =
                                                    on_toggle_subagents.clone();
                                                let on_press_away = on_press_away.clone();
                                                let active = active.clone();
                                                let collapsed_subagents =
                                                    collapsed_subagents.clone();
                                                let open_menu = open_menu.clone();
                                                let names = workspace_names.clone();
                                                let ready_set = ready_sessions.clone();
                                                div().child(day_label(theme, label)).children(
                                                    sessions.into_iter().map(move |nested| {
                                                        let collapsed = collapsed_subagents
                                                            .contains(&nested.parent.session_id);
                                                        let workspace = row_workspace(
                                                            &names,
                                                            &nested.parent.workspace_id,
                                                            scoped,
                                                        );
                                                        let ready = ready_set.iter().any(|id| {
                                                            id == &nested.parent.session_id
                                                        });
                                                        session_group(
                                                            theme,
                                                            frost,
                                                            nested,
                                                            workspace,
                                                            active.clone(),
                                                            ready,
                                                            collapsed,
                                                            now,
                                                            SessionGroupHandlers {
                                                                row: SessionRowHandlers {
                                                                    on_select: on_select.clone(),
                                                                    on_pin: on_pin.clone(),
                                                                    on_archive: on_archive.clone(),
                                                                    on_unarchive: on_unarchive
                                                                        .clone(),
                                                                    on_menu: on_menu.clone(),
                                                                    on_request_delete:
                                                                        on_request_delete.clone(),
                                                                    on_press_away: on_press_away
                                                                        .clone(),
                                                                },
                                                                on_toggle: on_toggle_subagents
                                                                    .clone(),
                                                                open_menu: open_menu.clone(),
                                                            },
                                                        )
                                                    }),
                                                )
                                            },
                                        ))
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
                                    let workspace_names = names_for_archived.clone();
                                    let collapsed_subagents = state.collapsed_subagents.clone();
                                    let ready_sessions = ready_for_archived.clone();
                                    let open = state.archived_open;
                                    let count = archived_count;
                                    let none = archived_count == 0;
                                    move |el| {
                                        el.child(drawer_rule(theme))
                                            .child(archived_section_header(
                                                theme, open, count, on_toggle,
                                            ))
                                            .when(open, |el| {
                                                el.children(archived.into_iter().map(|nested| {
                                                    let collapsed = collapsed_subagents
                                                        .contains(&nested.parent.session_id);
                                                    let workspace = workspace_names
                                                        .get(&nested.parent.workspace_id)
                                                        .cloned()
                                                        .unwrap_or_else(|| {
                                                            nested.parent.workspace_id.clone()
                                                        });
                                                    let ready = ready_sessions
                                                        .iter()
                                                        .any(|id| id == &nested.parent.session_id);
                                                    session_group(
                                                        theme,
                                                        frost,
                                                        nested,
                                                        Some(workspace),
                                                        active.clone(),
                                                        ready,
                                                        collapsed,
                                                        now,
                                                        SessionGroupHandlers {
                                                            row: SessionRowHandlers {
                                                                on_select: on_select.clone(),
                                                                on_pin: on_pin.clone(),
                                                                on_archive: on_archive.clone(),
                                                                on_unarchive: on_unarchive.clone(),
                                                                on_menu: on_menu.clone(),
                                                                on_request_delete:
                                                                    on_request_delete.clone(),
                                                                on_press_away: on_press_away
                                                                    .clone(),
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
                        ),
                ),
        )
        .child(account_row(
            theme,
            state.git_branch.as_deref(),
            !state.sessions.is_empty(),
            handlers.on_delete_all,
            handlers.on_settings,
        ))
        .child(drawer_resize_handle(theme, handlers.on_drawer_drag))
        .when(state.workspace_manager_open, |el| {
            el.child(deferred(manager::workspace_manager(
                theme,
                frost,
                state,
                manager::ManagerHandlers {
                    on_choose: handlers.on_choose,
                    on_new_workspace: handlers.on_new_workspace,
                    on_close: handlers.on_manage,
                    on_press_away: handlers.on_press_away,
                },
            )))
        })
}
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
        absolute_when_at, group_by_day, message_count_label, nest_sessions, rail_monogram,
        relative_when, same_workspace, session_in_active_list, session_meta_lead,
        workspace_running,
    };
    use super::rows::display_root;
    use crate::state::AppState;
    use chrono::{Local, TimeZone};
    use ri_sdk::protocol::{SessionSummaryData, WorkspaceSummary};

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

    fn running(mut session: SessionSummaryData) -> SessionSummaryData {
        session.run_state = ri_sdk::message::RunState::Running;
        session
    }

    fn workspace(id: &str, name: &str) -> WorkspaceSummary {
        WorkspaceSummary {
            id: id.into(),
            name: name.into(),
            description: String::new(),
            root_dir: format!("/tmp/{id}"),
            ssh_command: String::new(),
            session_count: 0,
            open_todo_count: 0,
            due_todo_count: 0,
            updated_at: String::new(),
        }
    }

    #[test]
    fn same_workspace_treats_empty_and_general_as_one() {
        assert!(same_workspace("", "general"));
        assert!(same_workspace("general", ""));
        assert!(same_workspace("general", "general"));
        assert!(same_workspace("proj-a", "proj-a"));
        assert!(!same_workspace("proj-a", "proj-b"));
        assert!(!same_workspace("", "proj-a"));
    }

    #[test]
    fn rail_monogram_tells_apart_workspaces_that_share_an_initial() {
        assert_eq!(rail_monogram("acme-web"), "AW");
        assert_eq!(rail_monogram("acme-api"), "AA");
        assert_eq!(rail_monogram("acme_web api"), "AW");
        assert_eq!(rail_monogram("ri"), "R");
        assert_eq!(rail_monogram("General"), "G");
        assert_eq!(rail_monogram(""), "•");
        assert_eq!(rail_monogram("  --  "), "•");
    }

    #[test]
    fn rail_entries_append_general_once_after_the_declared_workspaces() {
        let mut state = AppState {
            workspaces: vec![workspace("proj-a", "alpha"), workspace("proj-b", "beta")],
            ..AppState::default()
        };
        assert_eq!(
            state.rail_entries(),
            vec![
                ("proj-a".to_string(), "alpha".to_string()),
                ("proj-b".to_string(), "beta".to_string()),
                ("general".to_string(), "General".to_string()),
            ]
        );
        state.workspaces.push(workspace("general", "General"));
        let entries = state.rail_entries();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries.iter().filter(|(id, _)| id == "general").count(), 1);
    }

    #[test]
    fn a_dragged_rail_order_pins_every_slot_it_names() {
        let state = AppState {
            workspaces: vec![
                workspace("proj-a", "alpha"),
                workspace("proj-b", "beta"),
                workspace("proj-c", "gamma"),
            ],
            ..AppState::default()
        };
        // Drag the third badge to the top: the order names all four slots, so a
        // later catalog refresh cannot reshuffle the ones the drag passed.
        let order = state.rail_move(2, 0);
        assert_eq!(
            order,
            vec!["proj-c", "proj-a", "proj-b", "general"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        );
        let reordered = AppState {
            rail_order: order,
            ..state
        };
        let entries: Vec<String> = reordered
            .rail_entries()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(entries, vec!["proj-c", "proj-a", "proj-b", "general"]);
    }

    #[test]
    fn a_new_workspace_falls_in_after_the_pinned_order() {
        let mut state = AppState {
            workspaces: vec![workspace("proj-a", "alpha"), workspace("proj-b", "beta")],
            rail_order: vec!["proj-b".into(), "proj-a".into()],
            ..AppState::default()
        };
        state.workspaces.push(workspace("proj-c", "gamma"));
        let entries: Vec<String> = state.rail_entries().into_iter().map(|(id, _)| id).collect();
        assert_eq!(entries, vec!["proj-b", "proj-a", "proj-c", "general"]);
    }

    #[test]
    fn rail_dot_counts_only_running_sessions_of_that_workspace() {
        let sessions = [
            running(sess("a-run", "proj-a", false)),
            sess("a-idle", "proj-a", false),
            running(sess("a-archived", "proj-a", true)),
            running(sess("b-run", "proj-b", false)),
            running(sess("g-run", "", false)),
        ];
        assert_eq!(workspace_running(&sessions, "proj-a"), 1);
        assert_eq!(workspace_running(&sessions, "proj-b"), 1);
        assert_eq!(workspace_running(&sessions, "general"), 1);
        assert_eq!(workspace_running(&sessions, "nobody"), 0);
    }

    #[test]
    fn empty_drawer_notes_are_list_specific() {
        use super::drawer_empty_state;
        assert_eq!(
            drawer_empty_state(true, false),
            ("No sessions in this workspace yet.", "drawer-empty-active")
        );
        assert_eq!(
            drawer_empty_state(true, true),
            ("No sessions match this search.", "drawer-empty-active")
        );
        // Cleared scope: there is no "this workspace" to name.
        assert_eq!(
            drawer_empty_state(false, false),
            ("Nothing here yet.", "drawer-empty-active")
        );
    }

    fn child(mut session: SessionSummaryData, parent: &str) -> SessionSummaryData {
        session.parent_session_id = Some(parent.into());
        session
    }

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

    #[test]
    fn a_child_whose_parent_is_not_listed_stays_top_level() {
        let orphan = nest_sessions(&[child(sess("kid", "general", false), "gone")]);
        assert_eq!(orphan.len(), 1);
        assert_eq!(orphan[0].parent.session_id, "kid");
        assert!(orphan[0].children.is_empty());

        let self_parented = nest_sessions(&[child(sess("loop", "general", false), "loop")]);
        assert_eq!(self_parented.len(), 1);
        assert_eq!(self_parented[0].parent.session_id, "loop");
        assert!(self_parented[0].children.is_empty());
    }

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
        assert_eq!(session_meta_lead(3, false, Some("   ")), "3 messages");
        assert_eq!(session_meta_lead(3, false, Some("")), "3 messages");
    }

    #[test]
    fn an_absolute_stamp_names_the_day_and_the_time() {
        let now = Local.with_ymd_and_hms(2026, 3, 6, 10, 0, 0).unwrap();
        let same_year = Local.with_ymd_and_hms(2026, 3, 5, 9, 41, 0).unwrap();
        assert_eq!(
            absolute_when_at(&same_year.to_rfc3339(), now),
            "Thu 5 Mar, 09:41"
        );
        let last_year = Local.with_ymd_and_hms(2024, 3, 5, 9, 41, 0).unwrap();
        assert_eq!(
            absolute_when_at(&last_year.to_rfc3339(), now),
            "Tue 5 Mar 2024, 09:41"
        );
        assert_eq!(absolute_when_at("not-a-timestamp", now), "");
        assert_eq!(absolute_when_at("", now), "");
    }
}
