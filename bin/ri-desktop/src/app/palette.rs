use super::*;
use crate::actions::OpenPalette;
use crate::state::PaletteScope;
use gpui::{WeakEntity, div, px};

/// The unified search palette: one query, grouped results, keyboard driven.
impl RiApp {
    pub(super) fn open_palette(
        &mut self,
        _: &OpenPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(ChatAction::SetPaletteOpen { open: true }, cx);
        window.focus(&self.palette_input.read(cx).focus_handle(cx), cx);
        self.palette_search(cx);
        cx.notify();
    }

    /// Send the current query and scope to the server. An empty query has
    /// nothing to search, so results clear locally instead.
    pub(super) fn palette_search(&mut self, cx: &mut Context<Self>) {
        let query = self.state.palette_query.trim().to_string();
        if query.is_empty() {
            self.dispatch(
                ChatAction::SearchResultsLoaded {
                    query: self.state.palette_query.clone(),
                    results: Vec::new(),
                },
                cx,
            );
            return;
        }
        self.transport.send(ClientMessage::UnifiedSearch {
            query,
            scope: self.state.palette_scope.kinds(),
        });
    }

    pub(super) fn palette_scope_chosen(&mut self, scope: PaletteScope, cx: &mut Context<Self>) {
        if self.state.palette_scope == scope {
            return;
        }
        self.dispatch(ChatAction::SetPaletteScope { scope }, cx);
        self.palette_search(cx);
        cx.notify();
    }

    /// Enter inside the palette: jump to the highlighted result, or close.
    pub(super) fn palette_jump(&mut self, cx: &mut Context<Self>) {
        let Some(result) = self
            .state
            .palette_results
            .get(self.state.palette_selected)
            .cloned()
        else {
            self.dispatch(ChatAction::SetPaletteOpen { open: false }, cx);
            cx.notify();
            return;
        };
        let workspace_id = if result.workspace_id.is_empty() {
            None
        } else {
            Some(result.workspace_id.clone())
        };
        match result.kind.as_str() {
            "file" | "todo" | "context" => {
                if let Some(workspace_id) = workspace_id {
                    self.dispatch(
                        ChatAction::SetActiveWorkspace {
                            workspace_id: Some(workspace_id),
                        },
                        cx,
                    );
                }
                self.dispatch(
                    ChatAction::SetPage {
                        page: AppPage::Files,
                    },
                    cx,
                );
                self.refresh_files(cx);
                if result.kind == "file" {
                    self.preview_file(result.ref_id.clone(), cx);
                }
            }
            "chat" | "artifact" => {
                self.select_session(result.ref_id.clone(), cx);
                if result.kind == "artifact" {
                    let artifact_open = self
                        .state
                        .current_session()
                        .and_then(|session| session.artifact.as_ref())
                        .is_some();
                    if !artifact_open {
                        self.toggle_artifact_panel(cx);
                    }
                }
            }
            _ => {}
        }
        self.dispatch(ChatAction::SetPaletteOpen { open: false }, cx);
        cx.notify();
    }

    /// Flatten results into the group order the palette draws them in, so the
    /// selection index and the drawing agree.
    fn grouped_results(&self) -> Vec<(String, Vec<ri_sdk::protocol::workspace::SearchResult>)> {
        let kinds = ["file", "chat", "artifact", "todo", "context"];
        let mut groups = Vec::new();
        for kind in kinds {
            let items: Vec<_> = self
                .state
                .palette_results
                .iter()
                .filter(|result| result.kind == kind)
                .cloned()
                .collect();
            if !items.is_empty() {
                groups.push((kind.to_string(), items));
            }
        }
        let rest: Vec<_> = self
            .state
            .palette_results
            .iter()
            .filter(|result| !kinds.contains(&result.kind.as_str()))
            .cloned()
            .collect();
        if !rest.is_empty() {
            groups.push(("other".to_string(), rest));
        }
        groups
    }

    pub(super) fn palette_modal(
        &self,
        theme: Theme,
        frost: crate::theme::Frost,
        window: &Window,
        entity: WeakEntity<Self>,
    ) -> impl IntoElement {
        let entity = entity.clone();
        let query = self.state.palette_query.trim();
        let groups = self.grouped_results();
        let selected = self.state.palette_selected;
        let mut offset = 0usize;
        let height = f32::from(window.bounds().size.height);
        let scope = self.state.palette_scope;

        let card = div()
            .id("search-palette-card")
            .w(px(560.))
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
            .on_click(|_, _, cx| cx.stop_propagation());

        let card = card.child(self.palette_input.clone()).child(
            div()
                .id("palette-scopes")
                .debug_selector(|| "palette-scopes".into())
                .px(px(10.))
                .py(px(6.))
                .flex()
                .items_center()
                .gap(px(6.))
                .font_family(crate::theme::FONT_MONO)
                .text_size(px(10.))
                .children(PaletteScope::ALL.into_iter().map(|scope_option| {
                    let entity = entity.clone();
                    let active = scope_option == scope;
                    div()
                        .id(format!("palette-scope-{}", scope_option.label()))
                        .debug_selector(move || format!("palette-scope-{}", scope_option.label()))
                        .role(gpui::Role::Button)
                        .px(px(6.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(if active {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .when(active, |el| el.bg(theme.accent))
                        .hover(|style| style.bg(theme.accent))
                        .on_click(move |_, _, cx| {
                            entity
                                .update(cx, |app, cx| app.palette_scope_chosen(scope_option, cx))
                                .ok();
                        })
                        .child(scope_option.label())
                })),
        );

        let body = if groups.is_empty() {
            div()
                .id("palette-results")
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .child(if query.is_empty() {
                    "Type to search files, chats, and artifacts.".to_string()
                } else {
                    format!("No matches for “{query}”.")
                })
        } else {
            let mut body = div()
                .id("palette-results")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .pb(px(4.));
            for (kind, items) in groups {
                body = body.child(
                    div()
                        .px(px(10.))
                        .pt(px(6.))
                        .pb(px(2.))
                        .font_family(crate::theme::FONT_MONO)
                        .text_size(px(9.5))
                        .text_color(theme.muted_foreground)
                        .child(kind_label(&kind)),
                );
                for item in items {
                    let index = offset;
                    offset += 1;
                    let entity = entity.clone();
                    let title = item.title.clone();
                    let snippet = item.snippet.clone();
                    let workspace_name = item.workspace_name.clone();
                    let selected_now = index == selected;
                    body = body.child(
                        div()
                            .id(format!("palette-hit-{index}"))
                            .debug_selector(move || format!("palette-hit-{index}"))
                            .w_full()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(8.))
                            .text_size(px(13.))
                            .text_color(theme.foreground)
                            .when(selected_now, |el| el.bg(theme.accent))
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.accent))
                            .on_click(move |_, _, cx| {
                                entity
                                    .update(cx, |app, cx| {
                                        app.dispatch(
                                            ChatAction::PaletteMoved {
                                                delta: index as i32
                                                    - app.state.palette_selected as i32,
                                            },
                                            cx,
                                        );
                                        app.palette_jump(cx);
                                    })
                                    .ok();
                            })
                            .child(
                                div().flex().flex_col().gap(px(2.)).child(title).child(
                                    div()
                                        .font_family(crate::theme::FONT_MONO)
                                        .text_size(px(10.))
                                        .text_color(theme.muted_foreground)
                                        .child(if snippet.is_empty() {
                                            workspace_name
                                        } else {
                                            format!("{workspace_name} · {snippet}")
                                        }),
                                ),
                            ),
                    );
                }
            }
            body
        };

        div()
            .id("search-palette")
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
                            app.dispatch(ChatAction::SetPaletteOpen { open: false }, cx);
                            cx.notify();
                        })
                        .ok();
                }
            })
            .child(
                card.child(body).child(
                    div()
                        .id("palette-footer")
                        .debug_selector(|| "palette-footer".into())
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
                        .child("⌘K opens · esc closes")
                        .child(div().flex_1())
                        .child("↑↓ move · ↵ open"),
                ),
            )
    }
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "file" => "Files",
        "chat" => "Chats",
        "artifact" => "Artifacts",
        "todo" => "Todos",
        "context" => "Context",
        _ => "Other",
    }
}
