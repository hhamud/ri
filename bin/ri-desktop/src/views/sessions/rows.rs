use super::*;
use crate::callbacks::{
    ClickHandler, OutsidePress, RailMoveHandler, RailPreviewHandler, StrHandler,
};
use crate::components::{MENU_WIDTH, MenuRow, click_away, menu_label, menu_row, menu_shell};
use crate::theme::Frost;
use gpui::deferred;

mod session;
pub(in crate::views::sessions) use session::{
    SessionGroupHandlers, SessionRowHandlers, account_row, session_group,
};

/// The keys the app actually binds for the menu's first row, and for a new
/// workspace. Both are checked against `bind_app_keys`.
const SESSION_KEYS: &str = "⌘N";
const WORKSPACE_KEYS: &str = "⌘⇧N";

pub(in crate::views::sessions) struct HeaderHandlers {
    pub(in crate::views::sessions) on_menu: ClickHandler,
    pub(in crate::views::sessions) on_close: ClickHandler,
    pub(in crate::views::sessions) on_back: ClickHandler,
    pub(in crate::views::sessions) on_new: ClickHandler,
    pub(in crate::views::sessions) on_new_host: ClickHandler,
    pub(in crate::views::sessions) on_new_workspace: ClickHandler,
    pub(in crate::views::sessions) on_github: ClickHandler,
    pub(in crate::views::sessions) on_ssh: ClickHandler,
    pub(in crate::views::sessions) on_manage: ClickHandler,
    pub(in crate::views::sessions) on_press_away: OutsidePress,
}

struct CreationHandlers {
    on_new: ClickHandler,
    on_new_host: ClickHandler,
    on_new_workspace: ClickHandler,
    on_github: ClickHandler,
    on_ssh: ClickHandler,
    on_manage: ClickHandler,
}

pub(super) fn drawer_header(
    theme: Theme,
    frost: Frost,
    open: bool,
    allow_host: bool,
    handlers: HeaderHandlers,
) -> impl IntoElement {
    let HeaderHandlers {
        on_menu,
        on_close,
        on_back,
        on_new,
        on_new_host,
        on_new_workspace,
        on_github,
        on_ssh,
        on_manage,
        on_press_away,
    } = handlers;
    click_away(open, on_press_away)
        .id("drawer-header")
        .relative()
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
            icon_at(Icon::Menu, ICON_MD, theme.muted_foreground),
        ))
        .child(header_hit(
            "previous-session",
            theme,
            on_back,
            icon_at(Icon::ChevronLeft, ICON_MD, theme.muted_foreground),
        ))
        .child(
            div()
                .id("new-menu")
                .debug_selector(|| "new-menu".into())
                .h(px(26.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(1.))
                .px(px(4.))
                .rounded(px(7.))
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .when(open, |el| el.bg(theme.accent).text_color(theme.foreground))
                .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                .on_click(move |e, w, cx| on_menu(e, w, cx))
                .child(icon_at(Icon::Plus, ICON_MD, theme.muted_foreground))
                .child(icon_at(Icon::ChevronDown, ICON_SM, theme.muted_foreground)),
        )
        .when(open, move |el| {
            el.child(deferred(creation_menu(
                theme,
                frost,
                allow_host,
                CreationHandlers {
                    on_new,
                    on_new_host,
                    on_new_workspace,
                    on_github,
                    on_ssh,
                    on_manage,
                },
            )))
        })
}

fn creation_menu(
    theme: Theme,
    frost: Frost,
    allow_host: bool,
    handlers: CreationHandlers,
) -> impl IntoElement {
    let CreationHandlers {
        on_new,
        on_new_host,
        on_new_workspace,
        on_github,
        on_ssh,
        on_manage,
    } = handlers;
    menu_shell("creation-menu", theme, frost, MENU_WIDTH)
        .debug_selector(|| "creation-menu".into())
        .absolute()
        .top(px(TITLEBAR_HEIGHT - 6.))
        .right(px(8.))
        .child(menu_label(theme, "New"))
        .child(menu_row(
            theme,
            MenuRow::action("menu-new-session", Icon::Plus, "New session").shortcut(SESSION_KEYS),
            on_new,
        ))
        .when(allow_host, |el| {
            el.child(menu_row(
                theme,
                MenuRow::action(
                    "menu-new-host-session",
                    Icon::ShieldCheck,
                    "New full-computer session",
                ),
                on_new_host,
            ))
        })
        .child(div().mx(px(4.)).my(px(3.)).h(px(1.)).bg(theme.border))
        .child(menu_label(theme, "Add a workspace"))
        .child(menu_row(
            theme,
            MenuRow::action("menu-new-workspace", Icon::FolderPlus, "New workspace…")
                .shortcut(WORKSPACE_KEYS),
            on_new_workspace,
        ))
        .child(menu_row(
            theme,
            MenuRow::action(
                "menu-new-github",
                Icon::GitBranch,
                "From GitHub repository…",
            ),
            on_github,
        ))
        .child(menu_row(
            theme,
            MenuRow::action("menu-new-ssh", Icon::Globe, "Over SSH…"),
            on_ssh,
        ))
        .child(div().mx(px(4.)).my(px(3.)).h(px(1.)).bg(theme.border))
        .child(menu_row(
            theme,
            MenuRow::action(
                "menu-manage-workspaces",
                Icon::Settings,
                "Manage workspaces…",
            ),
            on_manage,
        ))
}

pub(super) fn workspace_card(
    theme: Theme,
    state: &AppState,
    on_new_in: StrHandler,
    on_switch: ClickHandler,
) -> impl IntoElement {
    let workspace = state
        .active_workspace_id
        .as_deref()
        .and_then(|id| state.workspaces.iter().find(|workspace| workspace.id == id));
    let name = workspace
        .map(|workspace| workspace.name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or("All workspaces");
    let path = workspace
        .map(|workspace| display_root(&workspace.root_dir))
        .filter(|path| !path.is_empty());
    let letter = workspace.and_then(|workspace| project_letter(workspace.name.trim()));
    let count = state
        .sessions
        .iter()
        .filter(|session| session_in_active_list(session, state.active_workspace_id.as_deref()))
        .count();
    let running = match state.active_workspace_id.as_deref() {
        Some(id) => workspace_running(&state.sessions, id),
        None => state
            .sessions
            .iter()
            .filter(|session| !session.is_archived && session.run_state.is_running())
            .count(),
    };
    // The head says what is happening, not how many rows there are: a running
    // count is the one number you cannot get by glancing at the list.
    let hint = if running > 0 {
        format!("{running} running")
    } else {
        count.to_string()
    };
    let new_in = workspace.map(|workspace| workspace.id.clone());
    div()
        .px(px(12.))
        .pt(px(10.))
        .pb(px(6.))
        .child(
            div()
                .id("workspace-scope")
                .debug_selector(|| "workspace-scope".into())
                .group("ws-title")
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(4.))
                .py(px(2.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(theme.accent))
                .on_click(move |e, w, cx| on_switch(e, w, cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .flex_1()
                        .when_some(letter, |el, ch| el.child(letter_badge(theme, ch)))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .font_family(FONT_SANS)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(13.))
                                .text_color(theme.foreground)
                                .child(name.to_string()),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(SECTION_LABEL))
                        .text_color(theme.muted_foreground)
                        .group_hover("ws-title", |s| s.opacity(0.))
                        .child(hint),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground)
                        .child(icon_at(Icon::ChevronDown, ICON_SM, theme.muted_foreground)),
                )
                .when_some(new_in, |el, wid| {
                    el.child(
                        div()
                            .id(format!("new-session-in-{wid}"))
                            .debug_selector({
                                let selector = format!("new-session-in-{wid}");
                                move || selector
                            })
                            .size(px(22.))
                            .flex_shrink_0()
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(0.)
                            .group_hover("ws-title", |s| s.opacity(1.))
                            .text_color(theme.muted_foreground)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.secondary).text_color(theme.foreground))
                            .on_click({
                                let cb = on_new_in;
                                let id = wid.clone();
                                move |e, w, cx| {
                                    cx.stop_propagation();
                                    cb(id.clone(), e, w, cx)
                                }
                            })
                            .child(icon_at(Icon::Plus, ICON_SM, theme.muted_foreground)),
                    )
                }),
        )
        .when_some(path, |el, path| {
            el.child(
                div()
                    .mt(px(2.))
                    .ml(px(20.))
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

pub(in crate::views::sessions) struct RailHandlers {
    pub(in crate::views::sessions) on_new_workspace: ClickHandler,
    pub(in crate::views::sessions) on_settings: ClickHandler,
    pub(in crate::views::sessions) on_choose: StrHandler,
    pub(in crate::views::sessions) on_show_all: ClickHandler,
    pub(in crate::views::sessions) on_move: RailMoveHandler,
    pub(in crate::views::sessions) on_preview: RailPreviewHandler,
}

/// A badge in flight. Doubles as the thing drawn under the pointer, so the drag
/// shows the mark it is moving.
#[derive(Clone)]
pub(in crate::views::sessions) struct RailDrag {
    from: usize,
    mark: String,
    theme: Theme,
}

impl Render for RailDrag {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .size(px(30.))
            .rounded(px(9.))
            .border_1()
            .border_color(self.theme.foreground.opacity(0.24))
            .bg(self.theme.card)
            .flex()
            .items_center()
            .justify_center()
            .font_family(FONT_SANS)
            .font_weight(FontWeight::BOLD)
            .text_size(px(11.))
            .text_color(self.theme.foreground)
            .child(self.mark.clone())
    }
}

pub(super) fn workspace_rail(
    theme: Theme,
    state: &AppState,
    handlers: RailHandlers,
) -> impl IntoElement {
    let RailHandlers {
        on_new_workspace,
        on_settings,
        on_choose,
        on_show_all,
        on_move,
        on_preview,
    } = handlers;
    let active = state.active_workspace_id.clone();
    let entries = state.rail_entries();
    div()
        .id("workspace-rail")
        .debug_selector(|| "workspace-rail".into())
        .w(px(RAIL_WIDTH))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(4.))
        .py(px(8.))
        .border_r_1()
        .border_color(theme.sidebar_border)
        .child(
            div()
                .id("rail-new-workspace")
                .debug_selector(|| "rail-new-workspace".into())
                .size(px(32.))
                .flex_shrink_0()
                .rounded(px(9.))
                .border_1()
                .border_color(theme.sidebar_border)
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                .on_click(move |e, w, cx| on_new_workspace(e, w, cx))
                .child(icon_at(Icon::Plus, ICON_SM, theme.muted_foreground)),
        )
        .child(
            div()
                .h(px(1.))
                .w(px(26.))
                .my(px(1.))
                .bg(theme.sidebar_border),
        )
        .children(
            entries
                .into_iter()
                .enumerate()
                .map(move |(index, (id, name))| {
                    let running = workspace_running(&state.sessions, &id);
                    let selected = active
                        .as_deref()
                        .is_some_and(|current| same_workspace(current, &id));
                    let path = state
                        .workspaces
                        .iter()
                        .find(|workspace| workspace.id == id)
                        .map(|workspace| display_root(&workspace.root_dir))
                        .filter(|path| !path.is_empty());
                    let previewed = state.rail_preview.as_deref() == Some(id.as_str());
                    rail_badge(
                        theme,
                        RailBadge {
                            index,
                            id,
                            name,
                            path,
                            running,
                            selected,
                            previewed,
                        },
                        on_choose.clone(),
                        on_show_all.clone(),
                        on_move.clone(),
                        on_preview.clone(),
                    )
                }),
        )
        .child(div().flex_1())
        .child(
            div()
                .id("rail-settings")
                .debug_selector(|| "rail-settings".into())
                .size(px(28.))
                .flex_shrink_0()
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                .on_click(move |e, w, cx| on_settings(e, w, cx))
                .child(icon_at(Icon::Settings, ICON_MD, theme.muted_foreground)),
        )
}

fn rail_badge(
    theme: Theme,
    badge: RailBadge,
    on_choose: StrHandler,
    on_show_all: ClickHandler,
    on_move: RailMoveHandler,
    on_preview: RailPreviewHandler,
) -> impl IntoElement {
    let RailBadge {
        index,
        id,
        name,
        path,
        running,
        selected,
        previewed,
    } = badge;
    let mark = rail_monogram(&name);
    let drag = RailDrag {
        from: index,
        mark: mark.clone(),
        theme,
    };
    let selector = format!("rail-{id}");
    let tooltip_selector = format!("rail-tooltip-{id}");
    let label = name.clone();
    div()
        .id(format!("rail-{id}"))
        .debug_selector(move || selector.clone())
        .relative()
        .group("rail-badge")
        .size(px(32.))
        .flex_shrink_0()
        .rounded(px(9.))
        .border_1()
        .border_color(if selected {
            theme.foreground.opacity(0.24)
        } else {
            theme.sidebar_border
        })
        .when(selected, |el| el.bg(theme.card))
        .flex()
        .items_center()
        .justify_center()
        .font_family(FONT_SANS)
        .font_weight(FontWeight::BOLD)
        .text_size(px(if mark.chars().count() > 1 { 10. } else { 12. }))
        .text_color(if selected {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .cursor_pointer()
        .aria_label(name)
        .hover(|s| s.bg(theme.accent))
        .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
        .can_drop(|_, _, _| true)
        .on_drop({
            let on_move = on_move.clone();
            move |drag: &RailDrag, window, cx| on_move(drag.from, index, window, cx)
        })
        .on_click({
            let choose = on_choose;
            let show_all = on_show_all;
            let wid = id.clone();
            move |e, w, cx| {
                cx.stop_propagation();
                if selected {
                    show_all(e, w, cx);
                } else {
                    choose(wid.clone(), e, w, cx);
                }
            }
        })
        .on_hover({
            let wid = id.clone();
            move |hovered, w, cx| {
                let preview = if *hovered { Some(wid.clone()) } else { None };
                on_preview(preview, w, cx);
            }
        })
        .child(mark)
        .when(running > 0, |el| {
            el.child(
                div()
                    .absolute()
                    .bottom(px(2.))
                    .right(px(3.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(theme.success),
            )
        })
        .when(previewed, |el| {
            el.child(deferred(
                div()
                    .debug_selector(move || tooltip_selector.clone())
                    .absolute()
                    .left(px(38.))
                    .top(px(-3.))
                    .w(px(150.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.sidebar_border)
                    .bg(theme.popover)
                    .font_family(FONT_SANS)
                    .text_size(px(11.))
                    .text_color(theme.foreground)
                    .child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(label),
                    )
                    .when_some(path, |el, path| {
                        el.child(
                            div()
                                .mt(px(1.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .font_family(FONT_MONO)
                                .text_size(px(9.))
                                .text_color(theme.muted_foreground)
                                .child(path),
                        )
                    }),
            ))
        })
}

/// Everything a badge draws, kept together because the rail builds one per slot
/// and a bare argument list of six was already hard to read at the call site.
struct RailBadge {
    index: usize,
    id: String,
    name: String,
    path: Option<String>,
    running: usize,
    selected: bool,
    previewed: bool,
}
