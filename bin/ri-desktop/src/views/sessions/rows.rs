use super::*;
use crate::callbacks::{ClickHandler, OutsidePress, StrHandler};
use crate::theme::Frost;
use std::rc::Rc;

mod session;
pub(in crate::views::sessions) use session::{
    SessionGroupHandlers, SessionRowHandlers, account_row, session_group,
};

pub(super) fn drawer_header(
    theme: Theme,
    on_new: ClickHandler,
    on_close: ClickHandler,
    on_back: ClickHandler,
) -> impl IntoElement {
    div()
        .id("drawer-header")
        .h(px(TITLEBAR_HEIGHT))
        .pl(px(TRAFFIC_LIGHT_CLEARANCE))
        .pr(px(12.))
        .flex()
        .items_center()
        .gap(px(8.))
        .border_b_1()
        .border_color(theme.sidebar_border)
        .child(
            div()
                .size(px(23.))
                .flex_shrink_0()
                .rounded(px(4.))
                .bg(theme.foreground)
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_SANS)
                .font_weight(FontWeight::BOLD)
                .text_size(px(8.))
                .text_color(theme.sidebar)
                .child("RI"),
        )
        .child(
            div()
                .min_w_0()
                .flex_shrink_1()
                .overflow_hidden()
                .text_ellipsis()
                .font_family(FONT_SANS)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(17.))
                .text_color(theme.foreground)
                .child("ri"),
        )
        .child(div().flex_1())
        .child(header_hit(
            "close-drawer",
            theme,
            on_close,
            icon_at(Icon::Menu, ICON_MD).text_color(theme.muted_foreground),
        ))
        .child(header_hit(
            "previous-session",
            theme,
            on_back,
            icon_at(Icon::ChevronLeft, ICON_MD).text_color(theme.muted_foreground),
        ))
        .child(
            div()
                .id("new-session")
                .debug_selector(|| "new-session".into())
                .size(px(28.))
                .flex_shrink_0()
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                .on_click(move |e, w, cx| on_new(e, w, cx))
                .child(icon_at(Icon::Plus, ICON_MD).text_color(theme.muted_foreground)),
        )
}

pub(super) fn workspace_card(
    theme: Theme,
    state: &AppState,
    on_toggle: StrHandler,
) -> impl IntoElement {
    let workspace = state
        .active_workspace_id
        .as_deref()
        .and_then(|id| state.workspaces.iter().find(|workspace| workspace.id == id));
    let name = workspace
        .map(|workspace| workspace.name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or("Workspace");
    let path = workspace
        .map(|workspace| display_root(&workspace.root_dir))
        .filter(|path| !path.is_empty());
    div()
        .px(px(12.))
        .pt(px(10.))
        .pb(px(8.))
        .child(
            div()
                .mx(px(10.))
                .mb(px(9.))
                .font_family(FONT_SANS)
                .text_size(px(11.))
                .text_color(theme.muted_foreground)
                .child("Workspace"),
        )
        .child(
            div()
                .id("all-projects")
                .debug_selector(|| "all-projects".into())
                .mx(px(10.))
                .flex()
                .items_center()
                .gap(px(7.))
                .cursor_pointer()
                .on_click(move |event, window, cx| {
                    on_toggle(PROJECTS_VIEW.to_string(), event, window, cx)
                })
                .child(icon_at(Icon::FolderOpen, ICON_SM).text_color(theme.muted_foreground))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.))
                        .text_color(theme.foreground)
                        .child(name.to_string()),
                ),
        )
        .when_some(path, |el, path| {
            el.child(
                div()
                    .mt(px(1.))
                    .ml(px(31.))
                    .mr(px(10.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_family(FONT_MONO)
                    .text_size(px(10.))
                    .text_color(theme.muted_foreground)
                    .child(path),
            )
        })
}

pub(super) fn display_root(root: &str) -> String {
    let trimmed = root.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    static HOME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let home = HOME.get_or_init(|| std::env::var("HOME").ok().filter(|h| !h.is_empty()));
    match home.as_deref() {
        Some(home) if trimmed.starts_with(home) => {
            format!("~{}", &trimmed[home.len()..])
        }
        _ => trimmed.to_string(),
    }
}

pub(super) fn projects_button(
    theme: Theme,
    active: bool,
    on_toggle: StrHandler,
    on_new_workspace: ClickHandler,
) -> impl IntoElement {
    div()
        .id("all-projects")
        .debug_selector(|| "all-projects".into())
        .group("projects-row")
        .mt(px(4.))
        .mx(px(10.))
        .mb(px(8.))
        .px(px(8.))
        .py(px(6.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .text_color(theme.foreground)
        .cursor_pointer()
        .when(active, |el| el.bg(theme.secondary))
        .hover(|s| s.bg(theme.accent))
        .on_click({
            let cb = on_toggle;
            move |e, w, cx| cb(PROJECTS_VIEW.to_string(), e, w, cx)
        })
        .child(
            icon_at(Icon::FolderOpen, ICON_MD)
                .text_color(theme.foreground)
                .flex_shrink_0(),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_family(FONT_SANS)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(13.))
                .child("All projects"),
        )
        .child(
            div()
                .id("header-new-workspace")
                .size(px(22.))
                .flex_shrink_0()
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .opacity(0.)
                .group_hover("projects-row", |s| s.opacity(1.))
                .text_color(theme.muted_foreground)
                .hover(|s| s.bg(theme.secondary).text_color(theme.foreground))
                .on_click({
                    let cb = on_new_workspace;
                    move |e, w, cx| {
                        cx.stop_propagation();
                        cb(e, w, cx);
                    }
                })
                .child(icon_at(Icon::FolderPlus, ICON_SM).text_color(theme.muted_foreground)),
        )
}

/// Row and card actions for one workspace group. All take the workspace id.
pub(in crate::views::sessions) struct WorkspaceHandlers {
    pub(in crate::views::sessions) on_select: StrHandler,
    pub(in crate::views::sessions) on_pin: StrHandler,
    pub(in crate::views::sessions) on_archive: StrHandler,
    pub(in crate::views::sessions) on_unarchive: StrHandler,
    /// Open or close one row's `⋯` menu.
    pub(in crate::views::sessions) on_menu: StrHandler,
    /// Ask before deleting one session.
    pub(in crate::views::sessions) on_request_delete: StrHandler,
    /// The session whose row menu is open, if any.
    pub(in crate::views::sessions) open_menu: Option<String>,
    /// Parent sessions whose nested subagents are collapsed in this block.
    pub(in crate::views::sessions) collapsed_subagents: std::collections::HashSet<String>,
    pub(in crate::views::sessions) on_new_in: StrHandler,
    pub(in crate::views::sessions) on_agents: StrHandler,
    pub(in crate::views::sessions) on_toggle: StrHandler,
    pub(in crate::views::sessions) on_choose: StrHandler,
    /// Expand/collapse the subagent sessions nested under one parent.
    pub(in crate::views::sessions) on_toggle_subagents: StrHandler,
    /// A press away from any row's menu: put it away.
    pub(in crate::views::sessions) on_press_away: OutsidePress,
}

// See `session_row`: a workspace block needs the same state its rows do.
#[allow(clippy::too_many_arguments)]
pub(super) fn workspace_block(
    theme: Theme,
    frost: Frost,
    wid: String,
    group: WorkspaceGroup,
    is_collapsed: bool,
    active: Option<String>,
    now: DateTime<chrono::FixedOffset>,
    handlers: WorkspaceHandlers,
) -> impl IntoElement {
    let WorkspaceHandlers {
        on_select,
        on_pin,
        on_archive,
        on_unarchive,
        on_menu,
        on_request_delete,
        open_menu,
        collapsed_subagents,
        on_new_in,
        on_agents,
        on_toggle,
        on_choose,
        on_toggle_subagents,
        on_press_away,
    } = handlers;
    let name = group.name.clone();
    let path = group.path.clone();
    let count = group.sessions.len();
    let folder = is_folder(&wid, &path);
    let letter = project_letter(&name);
    div()
        .id(format!("ws-{wid}"))
        .mb(px(2.))
        .child(
            div()
                .group("ws-row")
                .w_full()
                .h(px(32.))
                .px(px(8.))
                .rounded(px(10.))
                .flex()
                .items_center()
                .gap(px(6.))
                .hover(|s| s.bg(theme.accent))
                .child(
                    div()
                        .id(format!("toggle-{wid}"))
                        .debug_selector({
                            let selector = format!("toggle-{wid}");
                            move || selector
                        })
                        .text_color(theme.muted_foreground)
                        .flex_shrink_0()
                        .cursor_pointer()
                        .on_click({
                            let cb = on_toggle;
                            let id = wid.clone();
                            move |event, window, cx| cb(id.clone(), event, window, cx)
                        })
                        .child(
                            icon_at(
                                if is_collapsed {
                                    Icon::ChevronRight
                                } else {
                                    Icon::ChevronDown
                                },
                                ICON_SM,
                            )
                            .text_color(theme.muted_foreground),
                        ),
                )
                .when_some(letter, |el, ch| el.child(letter_badge(theme, ch)))
                .child(
                    div()
                        .id(format!("choose-{wid}"))
                        .debug_selector({
                            let selector = format!("choose-{wid}");
                            move || selector
                        })
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .font_family(FONT_SANS)
                        .text_size(px(13.))
                        .text_color(theme.foreground)
                        .cursor_pointer()
                        .on_click({
                            let cb = on_choose;
                            let id = wid.clone();
                            move |event, window, cx| {
                                cx.stop_propagation();
                                cb(id.clone(), event, window, cx);
                            }
                        })
                        .child(name.clone()),
                )
                .child(
                    div()
                        .relative()
                        .flex_shrink_0()
                        .h(px(16.))
                        .min_w(px(52.))
                        .flex()
                        .items_center()
                        .justify_end()
                        .child(
                            div()
                                .text_size(px(SECTION_LABEL))
                                .text_color(theme.muted_foreground)
                                .group_hover("ws-row", |s| s.opacity(0.))
                                .child(count.to_string()),
                        )
                        .child(
                            div()
                                .absolute()
                                .right_0()
                                .top_0()
                                .h_full()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .opacity(0.)
                                .group_hover("ws-row", |s| s.opacity(1.))
                                .child(hover_hit(
                                    format!("agents-{wid}"),
                                    theme,
                                    {
                                        let cb = on_agents;
                                        let id = wid.clone();
                                        Rc::new(move |e, w, cx| {
                                            cx.stop_propagation();
                                            cb(id.clone(), e, w, cx);
                                        })
                                    },
                                    "Edit",
                                ))
                                .child(hover_hit(
                                    format!("new-in-{wid}"),
                                    theme,
                                    {
                                        let cb = on_new_in;
                                        let id = wid.clone();
                                        Rc::new(move |e, w, cx| {
                                            cx.stop_propagation();
                                            cb(id.clone(), e, w, cx);
                                        })
                                    },
                                    "+",
                                )),
                        ),
                ),
        )
        .when(!path.is_empty() && !is_collapsed, |el| {
            el.child(
                div()
                    .px(px(8.))
                    .pb(px(2.))
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_family(FONT_MONO)
                    .text_size(px(SECTION_LABEL))
                    .text_color(theme.muted_foreground)
                    .child(path),
            )
        })
        .when(!folder && !is_collapsed, |el| {
            el.child(
                div()
                    .px(px(8.))
                    .pb(px(2.))
                    .text_size(px(SECTION_LABEL))
                    .text_color(theme.muted_foreground)
                    .child("Chat only — add a folder for files"),
            )
        })
        .when(!is_collapsed, |el| {
            let row_workspace = name;
            el.children(group.sessions.into_iter().map(move |nested| {
                let collapsed = collapsed_subagents.contains(&nested.parent.session_id);
                session_group(
                    theme,
                    frost,
                    nested,
                    Some(row_workspace.clone()),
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
        })
}

/// The always-visible New session control at the very top of the drawer's
/// workspace view — above the workspace card, the day-grouped list, and the
/// Archived section. It routes through the header `+`'s handler (`on_new`), so
/// it creates the session in the workspace the view is showing: an in-workspace
/// command when a workspace is chosen, and a plain `NewSession` when none is
/// chosen or the general workspace is showing.
///
/// It is the drawer's action row (`action_row`), not a treatment of its own,
/// and its `+` opens on the workspace card's own register — the column of the
/// card's folder row and its `Workspace` kicker — so it reads as the first row
/// of the block the card names rather than as a detached pill.
pub(super) fn new_session_top_row(theme: Theme, on_new: ClickHandler) -> impl IntoElement {
    div().px(px(8.)).pt(px(6.)).pb(px(2.)).child(action_row(
        theme,
        "new-session-top",
        14.,
        icon_at(Icon::Plus, ICON_SM)
            .text_color(theme.muted_foreground)
            .debug_selector(|| "new-session-top-icon".into()),
        "New session",
        on_new,
    ))
}

pub(super) fn new_host_session_row(theme: Theme, on_new_host: ClickHandler) -> impl IntoElement {
    div().px(px(8.)).pb(px(2.)).child(
        toned_action_row(
            theme,
            ActionTone::Destructive,
            "new-host-session-top",
            14.,
            div()
                .text_color(theme.destructive)
                .font_weight(FontWeight::SEMIBOLD)
                .child("⚡"),
            "New Full Computer session",
            on_new_host,
        )
        .text_color(theme.destructive),
    )
}

/// The drawer's labelled action row — `New session` at the top of the workspace
/// view, and `New workspace` / `Add repository` in the projects list. One
/// builder, so none of them can drift from the others: a full-width 32px chip
/// with 10px corners, a 13px label in `muted_foreground` that lifts to
/// `foreground` over the accent fill while the row is hovered, and a leading
/// glyph.
///
/// `inset` is the chip's left padding: the projects-list rows use the drawer's
/// usual 8px, while the workspace view's row opens on the workspace card's
/// register so its icon lines up with the card's rows.
pub(super) fn action_row(
    theme: Theme,
    id: &'static str,
    inset: f32,
    leading: impl IntoElement,
    label: &'static str,
    on_click: ClickHandler,
) -> gpui::Stateful<gpui::Div> {
    toned_action_row(
        theme,
        ActionTone::Accent,
        id,
        inset,
        leading,
        label,
        on_click,
    )
}

/// How an action row reads while the pointer is over it. An element holds one
/// hover style, so the tone is chosen here rather than painted over afterwards.
#[derive(Clone, Copy)]
pub(super) enum ActionTone {
    /// The drawer's usual lift onto the accent fill.
    Accent,
    /// The destructive wash that marks the full-computer session row.
    Destructive,
}

fn toned_action_row(
    theme: Theme,
    tone: ActionTone,
    id: &'static str,
    inset: f32,
    leading: impl IntoElement,
    label: &'static str,
    on_click: ClickHandler,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .w_full()
        .h(px(32.))
        .pl(px(inset))
        .pr(px(8.))
        .rounded(px(10.))
        .flex()
        .items_center()
        .gap(px(6.))
        .font_family(FONT_SANS)
        .text_size(px(13.))
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(move |s| match tone {
            ActionTone::Accent => s.bg(theme.accent).text_color(theme.foreground),
            ActionTone::Destructive => s
                .bg(theme.destructive.opacity(0.14))
                .text_color(theme.destructive),
        })
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .child(leading)
        .child(label)
}

pub(super) fn new_workspace_row(theme: Theme, on_new_workspace: ClickHandler) -> impl IntoElement {
    action_row(
        theme,
        "new-workspace",
        8.,
        "+",
        "New workspace",
        on_new_workspace,
    )
    .mb(px(4.))
}

/// Add a workspace that lives on another machine, picked over SSH.
pub(super) fn ssh_row(theme: Theme, on_ssh: ClickHandler) -> impl IntoElement {
    action_row(theme, "ssh-workspace", 8., "+", "Add over SSH", on_ssh).mb(px(4.))
}

pub(super) fn github_row(theme: Theme, on_github: ClickHandler) -> impl IntoElement {
    action_row(
        theme,
        "github-project",
        8.,
        "+",
        "Add repository",
        on_github,
    )
    .mb(px(4.))
}
