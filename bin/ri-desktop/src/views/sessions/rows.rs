use super::*;
use crate::callbacks::{ClickHandler, OutsidePress, StrHandler};
use crate::components::{MENU_WIDTH, MenuRow, click_away, menu_row, menu_shell};
use crate::theme::Frost;
use gpui::deferred;

mod session;
pub(in crate::views::sessions) use session::{
    SessionGroupHandlers, SessionRowHandlers, account_row, session_group,
};

pub(in crate::views::sessions) struct HeaderHandlers {
    pub(in crate::views::sessions) on_menu: ClickHandler,
    pub(in crate::views::sessions) on_close: ClickHandler,
    pub(in crate::views::sessions) on_back: ClickHandler,
    pub(in crate::views::sessions) on_new: ClickHandler,
    pub(in crate::views::sessions) on_new_host: ClickHandler,
    pub(in crate::views::sessions) on_new_workspace: ClickHandler,
    pub(in crate::views::sessions) on_github: ClickHandler,
    pub(in crate::views::sessions) on_ssh: ClickHandler,
    pub(in crate::views::sessions) on_press_away: OutsidePress,
}

struct CreationHandlers {
    on_new: ClickHandler,
    on_new_host: ClickHandler,
    on_new_workspace: ClickHandler,
    on_github: ClickHandler,
    on_ssh: ClickHandler,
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
                .child(icon_at(Icon::Plus, ICON_MD))
                .child(icon_at(Icon::ChevronDown, ICON_SM)),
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
    } = handlers;
    menu_shell("creation-menu", theme, frost, MENU_WIDTH)
        .debug_selector(|| "creation-menu".into())
        .absolute()
        .top(px(TITLEBAR_HEIGHT - 6.))
        .right(px(8.))
        .child(menu_row(
            theme,
            MenuRow::action("menu-new-session", Icon::Plus, "New session"),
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
        .child(menu_row(
            theme,
            MenuRow::action("menu-new-workspace", Icon::FolderPlus, "New workspace…"),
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
}

pub(super) fn workspace_card(
    theme: Theme,
    state: &AppState,
    on_new_in: StrHandler,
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
    let new_in = workspace.map(|workspace| workspace.id.clone());
    div()
        .px(px(12.))
        .pt(px(10.))
        .pb(px(6.))
        .child(
            div()
                .group("ws-title")
                .flex()
                .items_center()
                .gap(px(6.))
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
                        .child(count.to_string()),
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
                                move |e, w, cx| cb(id.clone(), e, w, cx)
                            })
                            .child(icon_at(Icon::Plus, ICON_SM)),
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
    pub(in crate::views::sessions) on_choose: StrHandler,
    pub(in crate::views::sessions) on_show_all: ClickHandler,
}

pub(super) fn workspace_rail(
    theme: Theme,
    state: &AppState,
    handlers: RailHandlers,
) -> impl IntoElement {
    let RailHandlers {
        on_new_workspace,
        on_choose,
        on_show_all,
    } = handlers;
    let active = state.active_workspace_id.clone();
    let entries = workspace_entries(state);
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
                .child(icon_at(Icon::Plus, ICON_SM)),
        )
        .child(
            div()
                .h(px(1.))
                .w(px(26.))
                .my(px(1.))
                .bg(theme.sidebar_border),
        )
        .children(entries.into_iter().map(move |(id, name)| {
            let running = workspace_running(&state.sessions, &id);
            let selected = active
                .as_deref()
                .is_some_and(|current| same_workspace(current, &id));
            rail_badge(
                theme,
                id,
                name,
                running,
                selected,
                on_choose.clone(),
                on_show_all.clone(),
            )
        }))
}

fn rail_badge(
    theme: Theme,
    id: String,
    name: String,
    running: usize,
    selected: bool,
    on_choose: StrHandler,
    on_show_all: ClickHandler,
) -> impl IntoElement {
    let letter = project_letter(&name);
    div()
        .id(format!("rail-{id}"))
        .debug_selector({
            let selector = format!("rail-{id}");
            move || selector
        })
        .relative()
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
        .text_size(px(12.))
        .text_color(if selected {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .cursor_pointer()
        .aria_label(name)
        .hover(|s| s.bg(theme.accent))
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
        .child(
            letter
                .map(|ch| ch.to_string())
                .unwrap_or_else(|| "•".to_string()),
        )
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
}
