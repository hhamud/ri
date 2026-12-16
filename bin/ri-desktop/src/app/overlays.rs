use super::*;
use crate::callbacks::{KeyHandled, StrHandler};
use crate::components::{EmptyAction, ICON_SM, ICON_XS, Icon, empty_state, icon_at};
use crate::theme::{FONT_MONO, FONT_SANS};
use gpui::WeakEntity;

impl RiApp {
    pub(super) fn session_search_hits(
        &self,
        query: &str,
    ) -> Vec<ri_sdk::protocol::SessionSummaryData> {
        self.state
            .sessions
            .iter()
            .filter(|session| {
                query.is_empty()
                    || session.name.to_lowercase().contains(query)
                    || self.state.workspaces.iter().any(|workspace| {
                        workspace.id == session.workspace_id
                            && workspace.name.to_lowercase().contains(query)
                    })
            })
            .take(30)
            .cloned()
            .collect()
    }

    pub(super) fn search_highlight_taken(
        &mut self,
        delta: i32,
        cx: &mut Context<Self>,
    ) -> KeyHandled {
        if !self.search_open {
            return KeyHandled::Field;
        }
        let query = self.state.session_query.trim().to_lowercase();
        let count = self.session_search_hits(&query).len();
        if count == 0 {
            return KeyHandled::Owner;
        }
        let next = (self.state.search_highlight as i32 + delta).clamp(0, count as i32 - 1);
        self.state.search_highlight = next as usize;
        cx.notify();
        KeyHandled::Owner
    }

    pub(super) fn open_highlighted_search_hit(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.search_open {
            return false;
        }
        let query = self.state.session_query.trim().to_lowercase();
        let hits = self.session_search_hits(&query);
        let Some(session) = hits.get(
            self.state
                .search_highlight
                .min(hits.len().saturating_sub(1)),
        ) else {
            return true;
        };
        let id = session.session_id.clone();
        self.select_session(id, cx);
        self.search_open = false;
        true
    }

    pub(super) fn session_search_dialog(
        &self,
        theme: Theme,
        frost: crate::theme::Frost,
        window: &Window,
        entity: WeakEntity<Self>,
    ) -> impl IntoElement {
        let entity = entity.clone();
        let empty_entity = entity.clone();
        let query = self.state.session_query.trim().to_lowercase();
        let hits = self.session_search_hits(&query);
        let highlight = self
            .state
            .search_highlight
            .min(hits.len().saturating_sub(1));
        let found = hits.len();
        let height = f32::from(window.bounds().size.height);

        div()
            .id("session-search-dialog")
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x00000047))
            .flex()
            .justify_center()
            .items_start()
            .px(px(16.))
            .pt(px(height * 0.12))
            .on_click({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.search_open = false;
                            cx.notify();
                        })
                        .ok();
                }
            })
            .child(
                div()
                    .id("session-search-card")
                    .w(px(480.))
                    .max_w_full()
                    .max_h(px((height * 0.75).max(160.)))
                    .overflow_hidden()
                    .rounded(px(14.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface_pop(frost))
                    .p(px(8.))
                    .flex()
                    .flex_col()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(self.search.clone())
                    .child(
                        div()
                            .id("search-context")
                            .debug_selector(|| "search-context".into())
                            .px(px(10.))
                            .pb(px(4.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .font_family(crate::theme::FONT_MONO)
                            .text_size(px(10.))
                            .text_color(theme.muted_foreground)
                            .child(if query.is_empty() {
                                format!("{found} recent")
                            } else {
                                format!("{found} matching “{query}”")
                            })
                            .child(div().flex_1())
                            .when(!query.is_empty(), |el| {
                                let entity = entity.clone();
                                el.child(
                                    div()
                                        .id("search-clear")
                                        .debug_selector(|| "search-clear".into())
                                        .role(gpui::Role::Button)
                                        .aria_label("Clear search")
                                        .px(px(4.))
                                        .rounded(px(3.))
                                        .cursor_pointer()
                                        .hover(|style| style.bg(theme.accent))
                                        .on_click(move |_, _, cx| {
                                            entity.update(cx, |app, cx| app.clear_search(cx)).ok();
                                        })
                                        .child("Clear"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("session-search-hits")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .pb(px(4.))
                            .children(hits.into_iter().enumerate().map(move |(index, session)| {
                                let id = session.session_id.clone();
                                let entity = entity.clone();
                                let workspace_name = self
                                    .state
                                    .workspaces
                                    .iter()
                                    .find(|workspace| workspace.id == session.workspace_id)
                                    .map(|workspace| workspace.name.as_str())
                                    .unwrap_or("no workspace");
                                let when =
                                    crate::views::sessions::relative_when(&session.created_at);
                                let meta = if when.is_empty() {
                                    workspace_name.to_string()
                                } else {
                                    format!("{workspace_name} · {when}")
                                };
                                div()
                                    .id(format!("search-hit-{id}"))
                                    .w_full()
                                    .px(px(10.))
                                    .py(px(8.))
                                    .rounded(px(8.))
                                    .text_size(px(13.))
                                    .text_color(theme.foreground)
                                    .when(index == highlight, |el| el.bg(theme.accent))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.accent))
                                    .on_click(move |_, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.select_session(id.clone(), cx);
                                            })
                                            .ok();
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.))
                                            .child(if session.name.is_empty() {
                                                "Untitled".to_string()
                                            } else {
                                                session.name
                                            })
                                            .child(
                                                div()
                                                    .font_family(crate::theme::FONT_MONO)
                                                    .text_size(px(10.))
                                                    .text_color(theme.muted_foreground)
                                                    .child(meta),
                                            ),
                                    )
                            })),
                    )
                    .when(found == 0, |el| {
                        el.child(empty_state(
                            theme,
                            "search-empty",
                            Icon::Search,
                            if query.is_empty() {
                                "No sessions yet.".to_string()
                            } else {
                                format!("No sessions match “{query}”.")
                            },
                            if query.is_empty() {
                                Some("Start a session and it will be listed here.".to_string())
                            } else {
                                Some("Try a workspace name, or clear the search.".to_string())
                            },
                            (!query.is_empty()).then(|| {
                                let entity = empty_entity.clone();
                                EmptyAction {
                                    label: "Clear search",
                                    shortcut: None,
                                    handler: std::rc::Rc::new(move |_, _, cx: &mut gpui::App| {
                                        entity.update(cx, |app, cx| app.clear_search(cx)).ok();
                                    }),
                                }
                            }),
                        ))
                    })
                    .child(
                        div()
                            .id("search-footer")
                            .debug_selector(|| "search-footer".into())
                            .flex_shrink_0()
                            .px(px(10.))
                            .py(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .border_t_1()
                            .border_color(theme.border)
                            .font_family(crate::theme::FONT_MONO)
                            .text_size(px(9.5))
                            .text_color(theme.muted_foreground)
                            .child("⌘F opens · esc closes")
                            .child(div().flex_1())
                            .child("↑↓ move · ↵ open"),
                    ),
            )
    }

    pub(super) fn github_login_modal(&self, theme: Theme, code: String) -> impl IntoElement {
        div()
            .id("github-login")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000088))
            .child(
                div()
                    .id("github-login-card")
                    .w(px(420.))
                    .max_w_full()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.card)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Enter this code on GitHub"),
                    )
                    .child(
                        div()
                            .id("github-login-code")
                            .debug_selector(|| "github-login-code".into())
                            .text_xl()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(code),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(
                                "A GitHub page should open. Type this code there if it is not already filled.",
                            ),
                    ),
            )
    }

    fn github_repo_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.github_input.read(cx).text();
        let query = query.trim().to_ascii_lowercase();
        let rows: Vec<String> = self
            .state
            .github_repos
            .iter()
            .filter(|name| query.is_empty() || name.to_ascii_lowercase().contains(&query))
            .cloned()
            .collect();
        div()
            .id("github-repo-list")
            .max_h(px(280.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .children(rows.into_iter().map(|name| {
                let selector = format!("github-repo-{name}");
                let clicked = name.clone();
                div()
                    .id(selector.clone())
                    .debug_selector({
                        let selector = selector.clone();
                        move || selector.clone()
                    })
                    .px_2()
                    .py_1()
                    .text_xs()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.clone_listed_github_repo(clicked.clone(), cx)
                    }))
                    .child(name)
            }))
    }

    pub(super) fn github_clone_modal(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("github-clone")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000088))
            .child(
                div()
                    .id("github-clone-card")
                    .w(px(420.))
                    .max_w_full()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.card)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Clone one of your repositories"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Search your repositories, then choose one to clone."),
                    )
                    .child(self.github_input.clone())
                    .child(self.github_repo_list(cx))
                    .child(
                        div().flex().justify_end().gap_2().child(
                            div()
                                .id("github-cancel")
                                .debug_selector(|| "github-cancel".into())
                                .px_2()
                                .py_1()
                                .text_xs()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch(
                                        ChatAction::SetGithubRepos { repos: Vec::new() },
                                        cx,
                                    );
                                    this.dispatch(
                                        ChatAction::SetGithubCloneOpen { open: false },
                                        cx,
                                    )
                                }))
                                .child("Cancel"),
                        ),
                    ),
            )
    }

    pub(super) fn dir_picker_modal(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dirs = self.state.server_directories.clone();

        div()
            .id("dir-picker")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000088))
            .child(
                div()
                    .w(px(420.))
                    .max_w_full()
                    .max_h(px(520.))
                    .overflow_hidden()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.card)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child("Select workspace directory"),
                            )
                            .child(
                                div()
                                    .id("close-picker")
                                    .text_color(theme.muted_foreground)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch(
                                            ChatAction::SetDirPickerOpen { open: false },
                                            cx,
                                        )
                                    }))
                                    .child(icon_at(Icon::X, ICON_MD, theme.muted_foreground)),
                            ),
                    )
                    .child(
                        div()
                            .font_family(FONT_SANS)
                            .text_xs()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(theme.muted_foreground)
                            .child(
                                dirs.as_ref()
                                    .map(|d| {
                                        if d.path.is_empty() {
                                            "Home".into()
                                        } else {
                                            d.path.clone()
                                        }
                                    })
                                    .unwrap_or_else(|| "Loading…".into()),
                            ),
                    )
                    .when_some(dirs.clone().and_then(|d| d.parent), |el, parent| {
                        el.child(
                            div()
                                .id("picker-parent")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_sm()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_color(theme.muted_foreground)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.navigate_dir_picker(parent.clone(), cx)
                                }))
                                .child(icon_at(Icon::ChevronLeft, ICON_MD, theme.muted_foreground))
                                .child("Parent directory"),
                        )
                    })
                    .child(
                        div()
                            .id("picker-entries")
                            .flex_1()
                            .min_h(px(180.))
                            .overflow_y_scroll()
                            .children(
                                dirs.as_ref()
                                    .map(|d| d.entries.clone())
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(|entry| {
                                        let path = entry.path.clone();
                                        div()
                                            .id(format!("dir-{}", entry.path))
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .text_sm()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme.accent))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.navigate_dir_picker(path.clone(), cx)
                                            }))
                                            .child(entry.name)
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("picker-cancel")
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch(
                                            ChatAction::SetDirPickerOpen { open: false },
                                            cx,
                                        )
                                    }))
                                    .child("Cancel"),
                            )
                            .child(
                                div()
                                    .id("picker-use")
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .bg(theme.primary)
                                    .text_color(theme.primary_foreground)
                                    .cursor_pointer()
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.register_picked_dir(cx)),
                                    )
                                    .child("Use this folder"),
                            ),
                    ),
            )
    }

    pub(super) fn ssh_picker_modal(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let picker = self.state.ssh_picker.clone().unwrap_or_default();
        let step_one = picker.home.is_none();
        let error = picker.error.clone();
        let entries = picker.entries.clone();
        let path = picker.path.clone();
        let parent = picker.parent.clone();
        let pending = picker.pending;

        div()
            .id("ssh-picker")
            .debug_selector(|| "ssh-picker".into())
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000088))
            .child(
                div()
                    .w(px(440.))
                    .max_w_full()
                    .max_h(px(520.))
                    .overflow_hidden()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.card)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(if step_one {
                                        "Add a workspace over SSH"
                                    } else {
                                        "Choose a folder on that machine"
                                    }),
                            )
                            .child(
                                div()
                                    .id("ssh-close")
                                    .debug_selector(|| "ssh-close".into())
                                    .text_color(theme.muted_foreground)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch(
                                            ChatAction::SetSshPickerOpen { open: false },
                                            cx,
                                        )
                                    }))
                                    .child(
                                        icon_at(Icon::X, ICON_MD, theme.muted_foreground),
                                    ),
                            ),
                    )
                    .when(step_one, |el| {
                        el.child(
                            div()
                                .font_family(FONT_SANS)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(
                                    "The server runs this command, for example ssh me@build-box or ssh -p 2222 me@build-box.",
                                ),
                        )
                        .child(self.ssh_command_input.clone())
                    })
                    .when(!step_one, |el| {
                        el.child(
                            div()
                                .font_family(FONT_SANS)
                                .text_xs()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_color(theme.muted_foreground)
                                .child(picker.command.clone()),
                        )
                        .child(
                            div()
                                .font_family(FONT_SANS)
                                .text_xs()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_color(theme.foreground)
                                .child(path.clone()),
                        )
                        .when_some(parent, |el, parent| {
                            el.child(
                                div()
                                    .id("ssh-parent")
                                    .debug_selector(|| "ssh-parent".into())
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .text_sm()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_color(theme.muted_foreground)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.accent))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.navigate_ssh_picker(parent.clone(), cx)
                                    }))
                                    .child(
                                        icon_at(Icon::ChevronLeft, ICON_MD, theme.muted_foreground)
                                    )
                                    .child("Parent directory"),
                            )
                        })
                        .child(
                            div()
                                .id("ssh-entries")
                                .flex_1()
                                .min_h(px(180.))
                                .overflow_y_scroll()
                                .children(entries.into_iter().map(|entry| {
                                    let target = entry.path.clone();
                                    div()
                                        .id(format!("ssh-dir-{}", entry.path))
                                        .debug_selector({
                                            let path = entry.path.clone();
                                            move || format!("ssh-dir-{path}")
                                        })
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .text_sm()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.accent))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.navigate_ssh_picker(target.clone(), cx)
                                        }))
                                        .child(entry.name)
                                })),
                        )
                    })
                    .when(pending, |el| {
                        el.child(
                            div()
                                .id("ssh-pending")
                                .debug_selector(|| "ssh-pending".into())
                                .font_family(FONT_SANS)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if step_one {
                                    "Connecting…"
                                } else {
                                    "Listing…"
                                }),
                        )
                    })
                    .when_some(error, |el, error| {
                        el.child(
                            div()
                                .id("ssh-error")
                                .debug_selector(|| "ssh-error".into())
                                .font_family(FONT_SANS)
                                .text_xs()
                                .text_color(theme.destructive)
                                .child(error),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .when(step_one, |el| {
                                el.child(
                                    div()
                                        .id("ssh-cancel")
                                        .debug_selector(|| "ssh-cancel".into())
                                        .px_2()
                                        .py_1()
                                        .text_xs()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dispatch(
                                                ChatAction::SetSshPickerOpen { open: false },
                                                cx,
                                            )
                                        }))
                                        .child("Cancel"),
                                )
                                .child(
                                    div()
                                        .id("ssh-connect")
                                        .debug_selector(|| "ssh-connect".into())
                                        .px_2()
                                        .py_1()
                                        .text_xs()
                                        .bg(theme.primary)
                                        .text_color(theme.primary_foreground)
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.connect_ssh(cx)
                                        }))
                                        .child("Connect"),
                                )
                            })
                            .when(!step_one, |el| {
                                el.child(
                                    div()
                                        .id("ssh-back")
                                        .debug_selector(|| "ssh-back".into())
                                        .px_2()
                                        .py_1()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dispatch(ChatAction::SshPickerBack, cx)
                                        }))
                                        .child("Back"),
                                )
                                .child(
                                    div()
                                        .id("ssh-use")
                                        .debug_selector(|| "ssh-use".into())
                                        .px_2()
                                        .py_1()
                                        .text_xs()
                                        .bg(theme.primary)
                                        .text_color(theme.primary_foreground)
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.register_picked_ssh_dir(cx)
                                        }))
                                        .child("Use this folder"),
                                )
                            }),
                    ),
            )
    }

    pub(super) fn agents_md_modal(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("agents-md-modal")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000088))
            .child(
                div()
                    .w(px(480.))
                    .max_w_full()
                    .overflow_hidden()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.card)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("agents.md"),
                    )
                    .child(self.agents_input.clone())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("cancel-agents")
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch(
                                            ChatAction::SetAgentsMdOpen { open: false },
                                            cx,
                                        )
                                    }))
                                    .child("Cancel"),
                            )
                            .child(
                                div()
                                    .id("save-agents")
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .bg(theme.primary)
                                    .text_color(theme.primary_foreground)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| this.save_agents_md(cx)))
                                    .child("Save"),
                            ),
                    ),
            )
    }

    pub(super) fn context_versions_modal(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let doc = self.state.context_versions.clone();
        let compactions: Vec<String> = self
            .state
            .current_session()
            .map(|session| {
                session
                    .messages
                    .iter()
                    .filter(|message| {
                        message.entry_type == Some(ri_sdk::message::EntryKind::Compaction)
                    })
                    .rev()
                    .map(|message| message.content.clone())
                    .collect()
            })
            .unwrap_or_default();
        let workspace_label = doc
            .as_ref()
            .map(|doc| doc.workspace_id.clone())
            .unwrap_or_else(|| "no workspace".to_string());
        div()
            .id("context-versions-modal")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000088))
            .child(
                div()
                    .id("context-versions-card")
                    .debug_selector(|| "context-versions-card".into())
                    .w(px(640.))
                    .max_w_full()
                    .max_h_full()
                    .overflow_y_scroll()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.card)
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child("Context history"),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(workspace_label),
                            )
                            .child(
                                div()
                                    .id("context-history-refresh")
                                    .ml_auto()
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.accent))
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.open_context_history(cx)),
                                    )
                                    .child("Refresh"),
                            )
                            .child(
                                div()
                                    .id("context-history-close")
                                    .px_2()
                                    .py_1()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.accent))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch(
                                            ChatAction::SetContextVersionsOpen { open: false },
                                            cx,
                                        )
                                    }))
                                    .child(icon_at(Icon::X, ICON_SM, theme.muted_foreground)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.muted_foreground)
                                    .child("Compactions in this session"),
                            )
                            .when(compactions.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("No compactions yet."),
                                )
                            })
                            .children(compactions.into_iter().map(|line| {
                                div()
                                    .font_family(FONT_MONO)
                                    .text_xs()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .bg(theme.muted)
                                    .child(line)
                            })),
                    )
                    .child({
                        let expanded = self.state.context_versions_expanded;
                        let has_versions = doc
                            .as_ref()
                            .map(|doc| !doc.versions.is_empty())
                            .unwrap_or(false);
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.muted_foreground)
                                    .child("Saved context.md versions"),
                            )
                            .when(!has_versions, |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("No saved versions yet."),
                                )
                            })
                            .when_some(doc, |el, doc| {
                                el.children(doc.versions.into_iter().map(move |version| {
                                    let is_open = expanded == Some(version.id);
                                    let preview = version
                                        .content
                                        .lines()
                                        .next()
                                        .unwrap_or("")
                                        .chars()
                                        .take(96)
                                        .collect::<String>();
                                    div()
                                        .id(format!("context-version-{}", version.id))
                                        .debug_selector({
                                            let id = version.id;
                                            move || format!("context-version-{id}")
                                        })
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .bg(theme.muted)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.dispatch(
                                                ChatAction::ToggleContextVersion {
                                                    version_id: version.id,
                                                },
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .font_family(FONT_MONO)
                                                        .text_xs()
                                                        .child(version.created_at.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(format!(
                                                            "{} bytes",
                                                            version.content.len()
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(preview),
                                        )
                                        .when(is_open, |el| {
                                            el.child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_xs()
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_md()
                                                    .bg(theme.background)
                                                    .child(version.content.clone()),
                                            )
                                        })
                                }))
                            })
                    }),
            )
    }

    pub(super) fn skill_editor_modal(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let title = self
            .skill_editor
            .as_ref()
            .map(|editor| format!("Edit {}", editor.original.name))
            .unwrap_or_else(|| "Skill".to_string());
        div()
            .id("skill-editor-modal")
            .debug_selector(|| "skill-editor-modal".into())
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000088))
            .child(
                div()
                    .id("skill-editor-card")
                    .w(px(720.))
                    .max_w_full()
                    .max_h_full()
                    .overflow_y_scroll()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.card)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(field_label(theme, "Name"))
                    .child(self.skill_name_input.clone())
                    .child(field_label(theme, "Description"))
                    .child(self.skill_description_input.clone())
                    .child(field_label(theme, "Instructions"))
                    .child(self.skill_body_input.clone())
                    .when_some(self.state.skill_notice.clone(), |el, notice| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(notice),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("cancel-skill-editor")
                                    .debug_selector(|| "cancel-skill-editor".into())
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .cursor_pointer()
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.close_skill_editor(cx)),
                                    )
                                    .child("Cancel"),
                            )
                            .child(
                                div()
                                    .id("save-skill-editor")
                                    .debug_selector(|| "save-skill-editor".into())
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .bg(theme.primary)
                                    .text_color(theme.primary_foreground)
                                    .cursor_pointer()
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.save_skill_editor(cx)),
                                    )
                                    .child("Save"),
                            ),
                    ),
            )
    }

    pub(super) fn toasts(&self, theme: Theme, on_dismiss: StrHandler) -> impl IntoElement {
        let mut toasts: Vec<_> = self
            .state
            .toasts
            .iter()
            .filter(|toast| toast.tone == ToastTone::Error)
            .cloned()
            .collect();
        toasts.extend(
            self.state
                .toasts
                .iter()
                .filter(|toast| toast.tone != ToastTone::Error)
                .rev()
                .cloned(),
        );
        let extra = toasts.len().saturating_sub(3);
        toasts.truncate(3);
        div()
            .id("toast-stack")
            .debug_selector(|| "toast-stack".into())
            .w(px(320.))
            .flex()
            .flex_col()
            .items_end()
            .gap(px(6.))
            .children(toasts.into_iter().map(|toast| {
                let dismiss = on_dismiss.clone();
                let id = toast.id.clone();
                let (icon, tint) = match toast.tone {
                    ToastTone::Success => (Icon::ShieldCheck, theme.success),
                    ToastTone::Error => (Icon::X, theme.destructive),
                    ToastTone::Info => (Icon::Search, theme.muted_foreground),
                };
                div()
                    .id(format!("toast-{}", toast.id))
                    .debug_selector({
                        let id = toast.id.clone();
                        move || format!("toast-{id}")
                    })
                    .role(match toast.tone {
                        ToastTone::Error => gpui::Role::Alert,
                        _ => gpui::Role::Status,
                    })
                    .aria_label(toast.message.clone())
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .px(px(9.))
                    .py(px(7.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(if toast.tone == ToastTone::Error {
                        theme.destructive
                    } else {
                        theme.border
                    })
                    .bg(theme.surface_pop(self.state.frost))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(tint)
                            .child(icon_at(icon, ICON_SM, tint)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(FONT_SANS)
                            .text_size(px(11.5))
                            .line_height(px(15.))
                            .text_color(theme.foreground)
                            .child(toast.message),
                    )
                    .child(
                        div()
                            .id(format!("toast-close-{}", toast.id))
                            .debug_selector({
                                let id = toast.id.clone();
                                move || format!("toast-close-{id}")
                            })
                            .role(gpui::Role::Button)
                            .aria_label("Dismiss")
                            .focusable()
                            .flex_shrink_0()
                            .px(px(3.))
                            .rounded(px(3.))
                            .text_color(theme.muted_foreground)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.accent).text_color(theme.foreground))
                            .on_click(move |event, window, cx| {
                                cx.stop_propagation();
                                dismiss(id.clone(), event, window, cx);
                            })
                            .child(icon_at(Icon::X, ICON_XS, theme.muted_foreground)),
                    )
            }))
            .when(extra > 0, |el| {
                el.child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(9.5))
                        .text_color(theme.muted_foreground)
                        .child(format!("+{extra} more")),
                )
            })
    }
}

fn field_label(theme: Theme, text: &str) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text.to_string())
}
