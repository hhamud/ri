use super::*;
use crate::components::click_away;
use crate::theme::Frost;

/// What the manager can do: open a workspace, start one, or close.
pub(super) struct ManagerHandlers {
    pub(super) on_choose: StrHandler,
    pub(super) on_new_workspace: ClickHandler,
    pub(super) on_close: ClickHandler,
    pub(super) on_press_away: OutsidePress,
}

/// The list behind the scope head's caret and the menu's "Manage workspaces…".
///
/// The rail answers "which workspace" at a glance; this answers "what is in
/// them" — path, session count, running sessions — which a 46px badge cannot.
pub(super) fn workspace_manager(
    theme: Theme,
    frost: Frost,
    state: &AppState,
    handlers: ManagerHandlers,
) -> impl IntoElement {
    let ManagerHandlers {
        on_choose,
        on_new_workspace,
        on_close,
        on_press_away,
    } = handlers;
    let entries = state.rail_entries();
    let close_header = on_close.clone();
    click_away(true, on_press_away)
        .id("workspace-manager")
        .debug_selector(|| "workspace-manager".into())
        .absolute()
        .left(px(8.))
        .right(px(8.))
        .top(px(TITLEBAR_HEIGHT + 4.))
        .p(px(4.))
        .rounded(px(12.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface_pop(frost))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .pt(px(6.))
                .pb(px(4.))
                .child(
                    div()
                        .flex_1()
                        .font_family(FONT_SANS)
                        .text_size(px(10.))
                        .text_color(theme.faint)
                        .child("Workspaces"),
                )
                .child(
                    div()
                        .id("manager-close")
                        .debug_selector(|| "manager-close".into())
                        .size(px(20.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                        .on_click(move |e, w, cx| close_header(e, w, cx))
                        .child(icon_at(Icon::X, ICON_SM, theme.muted_foreground)),
                ),
        )
        .children(
            entries
                .into_iter()
                .enumerate()
                .map(move |(index, (id, name))| {
                    let running = workspace_running(&state.sessions, &id);
                    let count = state
                        .sessions
                        .iter()
                        .filter(|session| {
                            !session.is_archived && session_in_workspace(&session.workspace_id, &id)
                        })
                        .count();
                    let path = state
                        .workspaces
                        .iter()
                        .find(|workspace| workspace.id == id)
                        .map(|workspace| display_root(&workspace.root_dir))
                        .filter(|path| !path.is_empty());
                    let selected = state
                        .active_workspace_id
                        .as_deref()
                        .is_some_and(|current| same_workspace(current, &id));
                    let select = on_choose.clone();
                    let close = on_close.clone();
                    let row_id = id.clone();
                    div()
                        .id(format!("manage-{id}"))
                        .debug_selector({
                            let selector = format!("manage-{id}");
                            move || selector.clone()
                        })
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_w_0()
                        .cursor_pointer()
                        .when(selected, |el| el.bg(theme.accent))
                        .hover(|s| s.bg(theme.accent))
                        .on_click(move |e, w, cx| {
                            cx.stop_propagation();
                            select(row_id.clone(), e, w, cx);
                            close(e, w, cx);
                        })
                        .child(
                            div()
                                .size(px(22.))
                                .flex_shrink_0()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(theme.sidebar_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(FONT_SANS)
                                .font_weight(FontWeight::BOLD)
                                .text_size(px(if rail_monogram(&name).chars().count() > 1 {
                                    8.
                                } else {
                                    10.
                                }))
                                .text_color(theme.muted_foreground)
                                .child(rail_monogram(&name)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .font_family(FONT_SANS)
                                        .text_size(px(12.))
                                        .text_color(theme.foreground)
                                        .child(if name.trim().is_empty() {
                                            format!("Workspace {index}")
                                        } else {
                                            name.clone()
                                        }),
                                )
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .font_family(FONT_MONO)
                                        .text_size(px(9.))
                                        .text_color(theme.muted_foreground)
                                        .child(match path {
                                            Some(path) => path,
                                            None => session_count_label(count, running),
                                        }),
                                ),
                        )
                        .when(count > 0, |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(9.))
                                    .text_color(theme.faint)
                                    .child(session_count_label(count, running)),
                            )
                        })
                }),
        )
        .child(div().mx(px(4.)).my(px(3.)).h(px(1.)).bg(theme.border))
        .child(
            div()
                .id("manage-new-workspace")
                .debug_selector(|| "manage-new-workspace".into())
                .px(px(8.))
                .py(px(6.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(12.))
                .text_color(theme.popover_foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.accent))
                .on_click(move |e, w, cx| on_new_workspace(e, w, cx))
                .child(icon_at(Icon::FolderPlus, ICON_SM, theme.popover_foreground))
                .child("New workspace…"),
        )
}

/// "12 sessions · 1 running", dropping either half when it would read as noise.
fn session_count_label(count: usize, running: usize) -> String {
    let sessions = match count {
        1 => "1 session".to_string(),
        other => format!("{other} sessions"),
    };
    match running {
        0 => sessions,
        1 => format!("{sessions} · 1 running"),
        other => format!("{sessions} · {other} running"),
    }
}
