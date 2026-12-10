use super::*;
use crate::callbacks::{ClickHandler, StrHandler};
use crate::components::{MenuRow, click_away, menu_row, menu_shell, row_action};
use crate::theme::Frost;
use crate::views::Chrome;
use gpui::deferred;
use std::rc::Rc;

pub(in crate::views::sessions) struct SessionRowHandlers {
    pub(in crate::views::sessions) on_select: StrHandler,
    pub(in crate::views::sessions) on_pin: StrHandler,
    pub(in crate::views::sessions) on_archive: StrHandler,
    pub(in crate::views::sessions) on_unarchive: StrHandler,
    pub(in crate::views::sessions) on_menu: StrHandler,
    pub(in crate::views::sessions) on_request_delete: StrHandler,
    pub(in crate::views::sessions) on_press_away: OutsidePress,
}

const SESSION_MENU_WIDTH: f32 = 188.;

pub(in crate::views::sessions) struct SessionRow {
    chrome: Chrome,
    session: SessionSummaryData,
    workspace_name: Option<String>,
    selected: bool,
    menu_open: bool,
    now: DateTime<chrono::FixedOffset>,
    handlers: SessionRowHandlers,
}

impl SessionRow {
    pub(in crate::views::sessions) fn new(
        chrome: Chrome,
        session: SessionSummaryData,
        now: DateTime<chrono::FixedOffset>,
        handlers: SessionRowHandlers,
    ) -> Self {
        Self {
            chrome,
            session,
            workspace_name: None,
            selected: false,
            menu_open: false,
            now,
            handlers,
        }
    }

    #[must_use]
    pub(in crate::views::sessions) fn workspace(mut self, workspace_name: Option<String>) -> Self {
        self.workspace_name = workspace_name;
        self
    }

    #[must_use]
    pub(in crate::views::sessions) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    #[must_use]
    pub(in crate::views::sessions) fn menu_open(mut self, menu_open: bool) -> Self {
        self.menu_open = menu_open;
        self
    }

    pub(in crate::views::sessions) fn render(self) -> impl IntoElement {
        let Self {
            chrome: Chrome { theme, frost },
            session,
            workspace_name,
            selected,
            menu_open,
            now,
            handlers,
        } = self;
        let SessionRowHandlers {
            on_select,
            on_pin,
            on_archive,
            on_unarchive,
            on_menu,
            on_request_delete,
            on_press_away,
        } = handlers;
        let title = if session.name.is_empty() {
            "Untitled".to_string()
        } else {
            session.name.replace("[fork] ", "")
        };
        let count = session.message_count;
        let running = session.run_state.is_running();
        let archived = session.is_archived;
        let workspace = if archived {
            workspace_name.as_deref()
        } else {
            None
        };
        let id = session.session_id.clone();
        let pin_id = format!("pin-{id}");
        let more_id = format!("more-{id}");
        let letter = workspace_name.as_deref().and_then(project_letter);
        let pinned = session.is_pinned;
        let selector = id.clone();
        let on_menu_click: ClickHandler = {
            let cb = on_menu;
            let id = id.clone();
            Rc::new(move |e, w, cx| cb(id.clone(), e, w, cx))
        };
        let on_pin_click: ClickHandler = {
            let cb = on_pin;
            let id = id.clone();
            Rc::new(move |e, w, cx| cb(id.clone(), e, w, cx))
        };
        let menu_id = id.clone();
        div()
            .id(id.clone())
            .debug_selector(move || selector)
            .group("session-row")
            .w_full()
            .px(px(12.))
            .py(px(9.))
            .rounded(px(5.))
            .flex()
            .items_start()
            .gap(px(6.))
            .when(selected, |el| {
                el.bg(theme.card).border_l_2().border_color(theme.brand)
            })
            .when(!selected, |el| el.hover(|s| s.bg(theme.secondary)))
            .text_color(theme.foreground)
            .font_family(FONT_SANS)
            .child(
                div()
                    .id(format!("select-{id}"))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .cursor_pointer()
                    .on_click({
                        let cb = on_select;
                        let id = id.clone();
                        move |e, w, cx| cb(id.clone(), e, w, cx)
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .when(running, |el| el.child(session_dot(theme, true, selected)))
                            .when_some(letter, |el, ch| el.child(letter_badge(theme, ch)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(px(12.))
                                    .child(title),
                            )
                            .when(
                                session.access_mode
                                    != ri_sdk::protocol::SessionAccessMode::Workspace,
                                |el| {
                                    let (badge_label, badge_color) = match session.access_mode {
                                        ri_sdk::protocol::SessionAccessMode::FullHost => {
                                            ("HOST", theme.destructive)
                                        }
                                        ri_sdk::protocol::SessionAccessMode::Custom => {
                                            ("CUSTOM", theme.warning)
                                        }
                                        ri_sdk::protocol::SessionAccessMode::Workspace => {
                                            ("", theme.muted_foreground)
                                        }
                                    };
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(4.))
                                            .py(px(1.))
                                            .rounded(px(3.))
                                            .bg(badge_color.opacity(0.16))
                                            .border_1()
                                            .border_color(badge_color.opacity(0.45))
                                            .font_family(FONT_MONO)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(8.5))
                                            .text_color(badge_color)
                                            .child(badge_label),
                                    )
                                },
                            ),
                    )
                    .child(session_meta(
                        theme,
                        &menu_id,
                        &session.created_at,
                        count,
                        running,
                        workspace,
                        now,
                    )),
            )
            .child({
                let strip_hover_bg = if selected {
                    theme.card
                } else {
                    theme.secondary
                };
                let strip_rest_bg = if selected {
                    theme.card
                } else if menu_open {
                    theme.secondary
                } else {
                    theme.surface_chrome(frost)
                };
                click_away(menu_open, on_press_away)
                    .relative()
                    .flex_shrink_0()
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .top(px(-1.))
                            .h(px(20.))
                            .pl(px(8.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .when(pinned || menu_open, |el| el.bg(strip_rest_bg))
                            .group_hover("session-row", move |s| s.bg(strip_hover_bg))
                            .child(row_action(
                                pin_id,
                                theme,
                                if pinned {
                                    "Unpin session"
                                } else {
                                    "Pin session"
                                },
                                pinned,
                                "session-row",
                                on_pin_click,
                                icon_at(Icon::Pin, ICON_SM).text_color(if pinned {
                                    theme.foreground
                                } else {
                                    theme.muted_foreground
                                }),
                            ))
                            .child(row_action(
                                more_id,
                                theme,
                                "Session actions",
                                menu_open,
                                "session-row",
                                on_menu_click,
                                icon_at(Icon::MoreHorizontal, ICON_SM)
                                    .text_color(theme.muted_foreground),
                            )),
                    )
                    .when(menu_open, |el| {
                        el.child(deferred(session_menu(
                            theme,
                            frost,
                            &menu_id,
                            archived,
                            SessionMenuHandlers {
                                on_archive,
                                on_unarchive,
                                on_request_delete,
                            },
                        )))
                    })
            })
    }
}

struct SessionMenuHandlers {
    on_archive: StrHandler,
    on_unarchive: StrHandler,
    on_request_delete: StrHandler,
}

fn session_menu(
    theme: Theme,
    frost: Frost,
    id: &str,
    archived: bool,
    handlers: SessionMenuHandlers,
) -> impl IntoElement {
    let SessionMenuHandlers {
        on_archive,
        on_unarchive,
        on_request_delete,
    } = handlers;
    let archive = if archived {
        menu_row(
            theme,
            MenuRow::action(
                format!("unarchive-{id}"),
                Icon::ArchiveRestore,
                "Restore session",
            ),
            {
                let cb = on_unarchive;
                let id = id.to_string();
                Rc::new(move |e, w, cx| cb(id.clone(), e, w, cx))
            },
        )
    } else {
        menu_row(
            theme,
            MenuRow::action(format!("archive-{id}"), Icon::Archive, "Archive session"),
            {
                let cb = on_archive;
                let id = id.to_string();
                Rc::new(move |e, w, cx| cb(id.clone(), e, w, cx))
            },
        )
    };
    let delete = menu_row(
        theme,
        MenuRow::destructive(format!("delete-{id}"), Icon::Trash2, "Delete session…"),
        {
            let cb = on_request_delete;
            let id = id.to_string();
            Rc::new(move |e, w, cx| cb(id.clone(), e, w, cx))
        },
    );
    let selector = format!("session-menu-{id}");
    menu_shell(
        format!("session-menu-{id}"),
        theme,
        frost,
        SESSION_MENU_WIDTH,
    )
    .debug_selector(move || selector)
    .absolute()
    .top(px(18.))
    .right(px(0.))
    .child(archive)
    .child(div().mx(px(4.)).my(px(3.)).h(px(1.)).bg(theme.border))
    .child(delete)
}

pub(in crate::views::sessions) fn account_row(
    theme: Theme,
    branch: Option<&str>,
    can_delete_all: bool,
    on_delete_all: ClickHandler,
    on_settings: ClickHandler,
) -> impl IntoElement {
    div()
        .id("account")
        .group("account-row")
        .px(px(19.))
        .py(px(12.))
        .border_t_1()
        .border_color(theme.sidebar_border)
        .flex()
        .items_center()
        .gap(px(8.))
        .text_color(theme.muted_foreground)
        .font_family(FONT_SANS)
        .text_size(px(11.))
        .cursor_pointer()
        .on_click(move |e, w, cx| on_settings(e, w, cx))
        .child("Local workspace")
        .child(div().flex_1())
        .when_some(branch, |el, branch| {
            if branch.is_empty() {
                return el;
            }
            el.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(icon_at(Icon::GitBranch, ICON_SM).text_color(theme.muted_foreground))
                    .child(branch.to_string()),
            )
        })
        .when(can_delete_all, |el| {
            el.child(
                div()
                    .id("delete-all")
                    .size(px(22.))
                    .flex_shrink_0()
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(0.)
                    .group_hover("account-row", |s| s.opacity(1.))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.secondary))
                    .on_click(move |e, w, cx| {
                        cx.stop_propagation();
                        on_delete_all(e, w, cx)
                    })
                    .child(icon_at(Icon::Trash2, ICON_SM).text_color(theme.destructive)),
            )
        })
        .child(
            icon_at(Icon::Settings, ICON_MD)
                .text_color(theme.muted_foreground)
                .flex_shrink_0(),
        )
}

pub(in crate::views::sessions) struct SessionGroupHandlers {
    pub(in crate::views::sessions) row: SessionRowHandlers,
    pub(in crate::views::sessions) on_toggle: StrHandler,
    pub(in crate::views::sessions) open_menu: Option<String>,
}

pub(in crate::views::sessions) struct SessionGroupBlock {
    chrome: Chrome,
    group: SessionGroup,
    workspace_name: Option<String>,
    active: Option<String>,
    collapsed: bool,
    now: DateTime<chrono::FixedOffset>,
    handlers: SessionGroupHandlers,
}

impl SessionGroupBlock {
    pub(in crate::views::sessions) fn new(
        chrome: Chrome,
        group: SessionGroup,
        now: DateTime<chrono::FixedOffset>,
        handlers: SessionGroupHandlers,
    ) -> Self {
        Self {
            chrome,
            group,
            workspace_name: None,
            active: None,
            collapsed: false,
            now,
            handlers,
        }
    }

    #[must_use]
    pub(in crate::views::sessions) fn workspace(mut self, workspace_name: Option<String>) -> Self {
        self.workspace_name = workspace_name;
        self
    }

    #[must_use]
    pub(in crate::views::sessions) fn active(mut self, active: Option<String>) -> Self {
        self.active = active;
        self
    }

    #[must_use]
    pub(in crate::views::sessions) fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        self
    }

    pub(in crate::views::sessions) fn render(self) -> impl IntoElement {
        let Self {
            chrome,
            group,
            workspace_name,
            active,
            collapsed,
            now,
            handlers,
        } = self;
        let theme = chrome.theme;
        let SessionGroupHandlers {
            row,
            on_toggle,
            open_menu,
        } = handlers;
        let SessionRowHandlers {
            on_select,
            on_pin,
            on_archive,
            on_unarchive,
            on_menu,
            on_request_delete,
            on_press_away,
        } = row;
        let parent_id = group.parent.session_id.clone();
        let selected = active.as_deref() == Some(parent_id.as_str());
        let has_children = !group.children.is_empty();
        let summary = group.summary();
        let children_id = format!("subagents-{parent_id}");
        let menu_open = open_menu.as_deref() == Some(parent_id.as_str());
        let parent = SessionRow::new(
            chrome,
            group.parent,
            now,
            SessionRowHandlers {
                on_select: on_select.clone(),
                on_pin,
                on_archive,
                on_unarchive,
                on_menu,
                on_request_delete,
                on_press_away,
            },
        )
        .workspace(workspace_name)
        .selected(selected)
        .menu_open(menu_open)
        .render();
        div()
            .id(format!("group-{parent_id}"))
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .when(has_children, |el| {
                        let cb = on_toggle.clone();
                        let id = parent_id.clone();
                        el.child(
                            div()
                                .id(format!("disclose-{parent_id}"))
                                .debug_selector({
                                    let selector = format!("disclose-{parent_id}");
                                    move || selector
                                })
                                .absolute()
                                .left(px(1.))
                                .top_0()
                                .h_full()
                                .w(px(11.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(3.))
                                .text_color(theme.muted_foreground)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .on_click(move |event, window, cx| {
                                    cb(id.clone(), event, window, cx)
                                })
                                .child(
                                    icon_at(
                                        if collapsed {
                                            Icon::ChevronRight
                                        } else {
                                            Icon::ChevronDown
                                        },
                                        ICON_XS,
                                    )
                                    .text_color(theme.muted_foreground),
                                ),
                        )
                    })
                    .child(parent),
            )
            .when(has_children && collapsed, |el| {
                let cb = on_toggle.clone();
                let id = parent_id.clone();
                el.child(
                    div()
                        .id(format!("summary-{parent_id}"))
                        .debug_selector({
                            let selector = format!("summary-{parent_id}");
                            move || selector
                        })
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .ml(px(18.))
                        .pl(px(10.))
                        .pr(px(6.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.secondary))
                        .on_click(move |event, window, cx| cb(id.clone(), event, window, cx))
                        .font_family(FONT_SANS)
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(icon_at(Icon::GitBranch, ICON_XS).text_color(theme.faint))
                        .child(summary),
                )
            })
            .when(has_children && !collapsed, |el| {
                el.child(
                    div()
                        .id(children_id.clone())
                        .debug_selector({
                            let selector = children_id.clone();
                            move || selector.clone()
                        })
                        .ml(px(20.))
                        .pl(px(10.))
                        .pb(px(2.))
                        .border_l_1()
                        .border_color(theme.sidebar_border)
                        .flex()
                        .flex_col()
                        .children(group.children.into_iter().map(move |child| {
                            let selected = active.as_deref() == Some(child.session_id.as_str());
                            child_session_row(theme, child, selected, now, on_select.clone())
                        })),
                )
            })
    }
}

pub(in crate::views::sessions) fn child_session_row(
    theme: Theme,
    session: SessionSummaryData,
    selected: bool,
    now: DateTime<chrono::FixedOffset>,
    on_select: StrHandler,
) -> impl IntoElement {
    let id = session.session_id.clone();
    let title = if session.name.is_empty() {
        "Untitled".to_string()
    } else {
        session.name.clone()
    };
    let running = session.run_state.is_running();
    let count = session.message_count;
    let meta_id = id.clone();
    let selector = id.clone();
    div()
        .id(format!("child-{id}"))
        .debug_selector(move || format!("child-{selector}"))
        .w_full()
        .px(px(10.))
        .py(px(7.))
        .rounded(px(5.))
        .flex()
        .items_start()
        .gap(px(7.))
        .when(selected, |el| el.bg(theme.card))
        .when(!selected, |el| el.hover(|s| s.bg(theme.secondary)))
        .text_color(theme.foreground)
        .font_family(FONT_SANS)
        .cursor_pointer()
        .on_click(move |event, window, cx| on_select(id.clone(), event, window, cx))
        .child(
            div()
                .mt(px(4.))
                .flex_shrink_0()
                .child(session_dot(theme, running, selected)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(11.5))
                        .child(title),
                )
                .child(session_meta(
                    theme,
                    &meta_id,
                    &session.created_at,
                    count,
                    running,
                    None,
                    now,
                )),
        )
}
