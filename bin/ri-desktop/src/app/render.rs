use super::*;

use crate::views::limits::{LimitsHandlers, limits_page};

/// Whether a GPUI surface in this frame reaches over the browser pane.
///
/// Native subviews sit above GPUI's Metal surface, so anything drawn across the
/// pane has to take the view down first or the view swallows its input. Only
/// window-wide modals and the header menu do that: the header runs the full
/// width above the pane, while the model and thinking menus hang inside the
/// reading column, to the left of it. Counting those two here blanked the pane
/// every time the reader picked a model, for a menu that never covers it.
fn covers_browser_pane(
    state: &AppState,
    search_open: bool,
    skill_editor_open: bool,
    width: f32,
) -> bool {
    search_open
        || state.delete_all_confirm
        || state.session_delete.is_some()
        || state.file_delete_all_confirm
        || state.dir_picker_open
        || state.ssh_picker.is_some()
        || state.github_clone_open
        || state.github_device_code.is_some()
        || state.agents_md_open
        || skill_editor_open
        || state.header_menu_open
        || (state.drawer_open && width <= NARROW_SHELL)
}

const ASYNC_DIFF_THRESHOLD_BYTES: usize = 64 * 1024;

/// Read the current git branch directly from `.git/HEAD` (including worktree
/// `gitdir:` indirection and parent-directory discovery) without spawning a
/// `git` subprocess.
fn read_git_branch(root: &std::path::Path) -> Option<String> {
    let mut dir = Some(root);
    let git_dir = loop {
        let current = dir?;
        let candidate = current.join(".git");
        if candidate.is_dir() {
            break candidate;
        }
        if candidate.is_file() {
            let content = std::fs::read_to_string(&candidate).ok()?;
            let rest = content.trim().strip_prefix("gitdir:")?.trim();
            let path = std::path::Path::new(rest);
            break if path.is_absolute() {
                path.to_path_buf()
            } else {
                current.join(path)
            };
        }
        dir = current.parent();
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let branch = head.trim().strip_prefix("ref: refs/heads/")?.trim();
    (!branch.is_empty()).then(|| branch.to_string())
}

impl RiApp {
    /// Build and cache static UI handler bundles once per `RiApp` instance so
    /// every render frame reuses the existing `Rc` closures instead of boxing
    /// ~50–60 new closures per frame.
    fn ensure_handlers(&mut self, cx: &Context<Self>) -> &CachedHandlers {
        if self.cached_handlers.is_none() {
            let entity = cx.entity().downgrade();
            let drawer = self.drawer_handlers(entity.clone());
            let header = self.header_handlers(entity.clone());
            let messages_base = self.message_handlers(entity.clone());
            let composer_base = self.composer_handlers(entity.clone());
            let settings = self.settings_handlers(entity.clone());
            let files = self.files_handlers(entity.clone());
            let open_parent: crate::callbacks::StrHandler = Rc::new({
                let entity = entity.clone();
                move |id: String, _: &ClickEvent, _: &mut Window, cx: &mut App| {
                    entity.update(cx, |app, cx| app.select_session(id, cx)).ok();
                }
            });
            let execution_toggle: crate::callbacks::ClickHandler = Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.dispatch(ChatAction::ToggleExecutionChecklist, cx)
                        })
                        .ok();
                }
            });
            let execution_resume: crate::callbacks::ClickHandler = Rc::new({
                let entity = entity.clone();
                move |_, _, cx| {
                    entity
                        .update(cx, |app, cx| {
                            if app
                                .state
                                .current_session()
                                .is_some_and(|s| !s.is_processing)
                            {
                                app.send_content(
                                    "Resume the execution checklist. Reconcile completed work with the actual files, then implement every remaining unblocked step and validate the result.".into(),
                                    PromptMode::Steer,
                                    cx,
                                );
                            }
                        })
                        .ok();
                }
            });
            let limits = LimitsHandlers {
                on_back: Rc::new({
                    let entity = entity.clone();
                    move |e, w, cx| {
                        entity
                            .update(cx, |app, cx| app.go_chat_click(e, w, cx))
                            .ok();
                    }
                }),
                on_refresh: Rc::new({
                    let entity = entity.clone();
                    move |e, w, cx| {
                        entity
                            .update(cx, |app, cx| app.refresh_limits_click(e, w, cx))
                            .ok();
                    }
                }),
                on_edit: Rc::new({
                    let entity = entity.clone();
                    move |provider, window_kind, _, window, cx| {
                        entity
                            .update(cx, |app, cx| {
                                app.edit_ceiling(provider.clone(), window_kind, window, cx)
                            })
                            .ok();
                    }
                }),
                on_save: Rc::new({
                    let entity = entity.clone();
                    move |_, _, cx| {
                        entity.update(cx, |app, cx| app.save_ceiling(cx)).ok();
                    }
                }),
                on_clear: Rc::new({
                    let entity = entity.clone();
                    move |_, _, cx| {
                        entity.update(cx, |app, cx| app.clear_ceiling(cx)).ok();
                    }
                }),
                on_cancel: Rc::new({
                    let entity = entity.clone();
                    move |_, _, cx| {
                        entity.update(cx, |app, cx| app.cancel_ceiling(cx)).ok();
                    }
                }),
                on_open_usage: Rc::new({
                    let entity = entity.clone();
                    move |e, w, cx| {
                        entity
                            .update(cx, |app, cx| app.open_usage_click(e, w, cx))
                            .ok();
                    }
                }),
            };
            self.cached_handlers = Some(CachedHandlers {
                drawer,
                header,
                messages_base,
                composer_base,
                settings,
                files,
                limits,
                open_parent,
                execution_toggle,
                execution_resume,
            });
        }
        self.cached_handlers.as_ref().expect("cached handlers")
    }

    /// Return the parsed unified diff for the active session's latest changeset,
    /// reusing the multi-session LRU across frames and offloading large cold
    /// diffs (>= 64 KB) to Tokio's blocking pool.
    fn cached_diff(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<Rc<crate::views::diff::ParsedChangeset>> {
        let (sid, msg_id, raw_len, raw_owned) = {
            let session = self.state.current_session()?;
            let (msg_id, raw_diff) = session.messages.iter().rev().find_map(|m| {
                m.tool_presentation
                    .as_ref()
                    .and_then(|p| p.diff.as_deref())
                    .map(|d| (m.id.as_str(), d))
            })?;
            let sid = self.state.active_session_id.as_deref().unwrap_or("");
            if let Some(pos) = self
                .diff_cache
                .iter()
                .position(|(s, m, l, _)| s == sid && m == msg_id && *l == raw_diff.len())
            {
                if let Some(entry) = self.diff_cache.remove(pos) {
                    let rc = Rc::clone(&entry.3);
                    self.diff_cache.push_back(entry);
                    return Some(rc);
                }
            }
            if raw_diff.len() < ASYNC_DIFF_THRESHOLD_BYTES {
                let parsed = crate::views::diff::parse_unified_diff(raw_diff);
                let sid = sid.to_string();
                let msg_id = msg_id.to_string();
                let raw_len = raw_diff.len();
                return Some(self.cache_parsed_diff(sid, msg_id, raw_len, parsed));
            }
            (
                sid.to_string(),
                msg_id.to_string(),
                raw_diff.len(),
                raw_diff.to_string(),
            )
        };

        let key = (sid, msg_id, raw_len);
        if self.pending_diff_key.as_ref() != Some(&key) {
            self.pending_diff_key = Some(key.clone());
            let (tx, rx) = async_channel::bounded(1);
            crate::transport::shared_tokio_handle().spawn_blocking(move || {
                let parsed = crate::views::diff::parse_unified_diff(&raw_owned);
                let _ = tx.send_blocking((key, parsed));
            });
            cx.spawn(async move |this, cx| {
                let Ok((key, parsed)) = rx.recv().await else {
                    return;
                };
                this.update(cx, |app, cx| {
                    if app.pending_diff_key.as_ref() == Some(&key) {
                        app.pending_diff_key = None;
                    }
                    app.cache_parsed_diff(key.0, key.1, key.2, parsed);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        Some(Rc::new(crate::views::diff::ParsedChangeset::default()))
    }
}

impl Render for RiApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_inputs(cx);
        // A new session reuses message ids. Drop the span so it cannot highlight
        // the wrong row after the list resets.
        if self.transcript_session != self.state.active_session_id {
            self.prose.update(cx, |sel, _| sel.clear());
        }
        let transcript_count = self.sync_transcript(cx);
        self.sync_transcript_width();
        // Read from the list's own offset, so it also follows a wheel or a
        // scrollbar drag, neither of which passes through the key bindings.
        let jump_pill = self.refresh_jump_pill();
        if self.state.agents_md_open
            && let Some(doc) = self.state.agents_md.as_ref()
            && self.agents_input.read(cx).text_ref() != doc.content
        {
            let content = doc.content.clone();
            self.agents_input
                .update(cx, |input, cx| input.set_text(content, cx));
        }
        let root = self
            .state
            .active_workspace_id
            .as_ref()
            .and_then(|id| self.state.workspaces.iter().find(|w| &w.id == id))
            .map(|w| w.root_dir.clone())
            .filter(|p| !p.is_empty());
        if self.branch_root != root {
            self.branch_root = root.clone();
            self.state.git_branch = None;
            self.state.can_open_zed = root.as_deref().is_some_and(can_open_in_zed);
            if let Some(branch_root) = root.clone() {
                let (tx, rx) = async_channel::bounded(1);
                let lookup_root = branch_root.clone();
                crate::transport::shared_tokio_handle().spawn_blocking(move || {
                    let branch = read_git_branch(std::path::Path::new(&lookup_root));
                    let _ = tx.send_blocking(branch);
                });
                cx.spawn(async move |this, cx| {
                    let Ok(branch) = rx.recv().await else {
                        return;
                    };
                    this.update(cx, |app, cx| {
                        if app.branch_root.as_deref() == Some(branch_root.as_str()) {
                            app.state.git_branch = branch;
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
        }
        let theme = Theme::get(self.state.theme);
        let frost = self.state.frost;
        let width = window.bounds().size.width;
        let accessors = self.transcript_accessors(cx);
        let session = self.state.current_session();
        let show_artifact = session.and_then(|s| s.artifact.as_ref()).is_some();
        let show_pdf = session.and_then(|s| s.pdf_panel.as_ref()).is_some() && !show_artifact;
        let show_browser = session.is_some_and(|s| s.browser_shown());
        let show_diff = self.state.diff_open && !show_artifact && !show_pdf && !show_browser;
        let cached_diff = if show_diff {
            self.cached_diff(cx)
        } else {
            None
        };
        let session = self.state.current_session();
        let browser_covered = covers_browser_pane(
            &self.state,
            self.search_open,
            self.skill_editor.is_some(),
            f32::from(width),
        );
        // All retained pages can run commands, but only this session's view
        // may be composited. Switching never destroys a page or its history.
        self.browser.prepare(window);
        let browser_open = session.and_then(|s| s.browser_panel.as_ref()).is_some();
        let browser_drawn = self.browser.sync(
            self.state
                .active_session_id
                .as_deref()
                .filter(|_| browser_open),
            show_browser && !browser_covered,
        );
        let browser_drawing = if browser_drawn {
            PaneDrawing::Painted
        } else {
            PaneDrawing::Hidden
        };
        if show_browser {
            let url = session
                .and_then(|s| s.browser_panel.as_ref())
                .map(|p| p.url.clone())
                .unwrap();
            // Only state navigation overwrites the editor, not unrelated frames
            // (the reader may be in the middle of typing another address).
            let location = (
                self.state.active_session_id.clone().unwrap_or_default(),
                url.clone(),
            );
            if self.browser_location.as_ref() != Some(&location) {
                self.browser_address
                    .update(cx, |input, cx| input.set_text(url, cx));
                self.browser_location = Some(location);
            }
        } else {
            self.browser_location = None;
        }

        let entity = cx.entity().downgrade();
        let (
            drawer,
            header,
            open_parent,
            mut messages,
            mut composer,
            execution_toggle,
            execution_resume,
            settings,
            files,
            limits_handlers,
        ) = {
            let h = self.ensure_handlers(cx);
            (
                h.drawer.clone(),
                h.header.clone(),
                h.open_parent.clone(),
                h.messages_base.clone(),
                h.composer_base.clone(),
                h.execution_toggle.clone(),
                h.execution_resume.clone(),
                h.settings.clone(),
                h.files.clone(),
                h.limits.clone(),
            )
        };
        messages.copied_flash = self.state.copied_flash.clone();
        messages.idle = !self
            .state
            .current_session()
            .is_some_and(|session| session.is_processing);
        messages.session_access_mode = self
            .state
            .current_session()
            .map(|s| s.access_policy.mode)
            .unwrap_or_default();
        messages.allow_unrestricted_host = self.state.cage_policy.allow_unrestricted_host;
        composer.qued_count = self
            .state
            .current_session()
            .map_or(0, |session| session.queued_prompts.len());
        let host_banner_relock = composer.on_relock_access.clone();
        let host_banner_open_access = composer.on_access_menu.clone();
        let execution_pause = composer.on_stop.clone();
        let execution_panel = |width_px: Option<f32>| {
            crate::views::chat::execution_checklist_with_plan(
                theme,
                self.state.current_session(),
                self.execution_plan.as_deref(),
                execution_pause.clone(),
                execution_resume.clone(),
                width_px,
                // Both placements fold now, and the flag is the session's, so
                // the docked panel and the card above the composer agree.
                self.state
                    .current_session()
                    .is_some_and(|session| session.execution_checklist_collapsed),
                Some(execution_toggle.clone()),
            )
        };

        let changeset_workspace = self.state.active_workspace_id.as_ref().and_then(|id| {
            self.state
                .workspaces
                .iter()
                .find(|workspace| &workspace.id == id)
                .map(|workspace| workspace.name.clone())
        });

        let confirm_delete_all = drawer.on_confirm_delete_all.clone();
        let cancel_delete_all = drawer.on_cancel_delete_all.clone();
        let confirm_delete_session = drawer.on_delete.clone();
        let cancel_delete_session = drawer.on_cancel_delete_session.clone();
        let delete_armed = self.state.delete_all_confirm
            && delete_all_armed(self.delete_confirm.read(cx).text_ref());
        // Read once: the picker, the steer hint, and Send's enabled state all
        // describe the same draft.
        let composer_draft = self.composer.read(cx).text();
        // Viewport breakpoint matches the mock. A docked drawer consumes its
        // own width, so the files column uses whatever is left beside it.
        let width_px = f32::from(width);
        let narrow_shell = width_px <= NARROW_SHELL;
        let drawer_docked = self.state.drawer_open && !narrow_shell;
        let content_px = if drawer_docked {
            (width_px - SESSION_DRAWER_WIDTH).max(0.0)
        } else {
            width_px
        };
        let mut docked_drawer = None;
        let mut overlay_drawer = None;
        if self.state.drawer_open || !narrow_shell {
            let view =
                session_drawer(theme, &self.state, self.search.clone(), drawer).into_any_element();
            if narrow_shell {
                overlay_drawer = Some(view);
            } else {
                docked_drawer = Some(view);
            }
        }
        div()
            .id("ri-shell")
            .font_features(gpui::FontFeatures::disable_ligatures())
            .key_context("RiApp")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::send_prompt))
            .on_action(cx.listener(Self::queue_follow_up))
            .on_action(cx.listener(Self::interrupt))
            .on_action(cx.listener(Self::toggle_theme))
            .on_action(cx.listener(|this, _: &ToggleBrowser, _, cx| this.toggle_browser_panel(cx)))
            .on_action(cx.listener(Self::cycle_frost))
            .on_action(cx.listener(Self::toggle_sessions))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::open_files))
            .on_action(cx.listener(Self::open_usage))
            .on_action(cx.listener(Self::open_limits))
            .on_action(cx.listener(Self::refresh_skills_action))
            .on_action(cx.listener(Self::toggle_checklist))
            .on_action(cx.listener(Self::open_search))
            .on_action(cx.listener(Self::new_session))
            .on_action(cx.listener(Self::close_panel))
            .on_action(cx.listener(Self::export_session))
            .on_action(cx.listener(Self::save_settings))
            .on_action(cx.listener(Self::insert_newline))
            .on_action(cx.listener(Self::copy_transcript))
            .on_action(cx.listener(Self::paste_to_composer))
            .on_action(cx.listener(Self::scroll_page_up))
            .on_action(cx.listener(Self::scroll_page_down))
            .on_action(cx.listener(Self::scroll_to_top))
            .on_action(cx.listener(Self::scroll_to_bottom))
            .on_action(|_: &Quit, _window, cx| cx.quit())
            .size_full()
            .flex()
            .flex_col()
            // No background on the root. The canvas belongs to the reading region
            // and chrome belongs to the header, so that each surface composites
            // against the window's blurred backdrop exactly *once*. Painting the
            // canvas here instead would put the header on top of the canvas, and
            // two translucent layers multiply: 50% chrome over 68% canvas reads as
            // ~84% opaque, which is not the ladder the theme describes.
            .font_family(FONT_SANS)
            .text_color(theme.foreground)
            .child(frost_scrim(theme, frost))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .min_w_0()
                    .relative()
                    .overflow_hidden()
                    .when_some(docked_drawer, |el, drawer| el.child(drawer))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(chat_header(
                                theme,
                                &self.state,
                                header,
                                content_px,
                                !drawer_docked,
                            ))
                            .child(host_access_banner(
                                theme,
                                &self.state,
                                host_banner_relock,
                                host_banner_open_access,
                            ))
                            .child(undo_conflict_banner(
                                theme,
                                &self.state,
                                Rc::new({
                                    let entity = entity.clone();
                                    move |_, _, cx| {
                                        entity
                                            .update(cx, |app, cx| app.force_retry_undo_conflict(cx))
                                            .ok();
                                    }
                                }),
                                Rc::new({
                                    let entity = entity.clone();
                                    move |_, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.dispatch(ChatAction::DismissUndoConflict, cx)
                                            })
                                            .ok();
                                    }
                                }),
                            ))
                            .child(match self.state.page {
                                // Chat and Files share one transcript. Files adds a
                                // column on the right of that column; it does not
                                // replace the message list or the composer.
                                AppPage::Chat | AppPage::Files => {
                                    let files_open = self.state.page == AppPage::Files;
                                    let files_narrow = files_open && content_px <= NARROW_SHELL;
                                    let checklist_wide = content_px >= 900.
                                        && !files_open
                                        && !show_browser
                                        && !show_artifact
                                        && !show_pdf
                                        && !show_diff;
                                    // The panel is clamped against the room it
                                    // leaves, not just its own bounds: a width
                                    // dragged out on a wide window must not
                                    // squeeze the thread when the window shrinks.
                                    let checklist_open =
                                        checklist_wide && self.execution_plan.is_some();
                                    let checklist_px = if checklist_open {
                                        ExecutionPanelWidth::within(
                                            self.state.execution_panel_width.px(),
                                            content_px,
                                        )
                                        .px()
                                    } else {
                                        0.
                                    };
                                    // The thread reflows to what is left beside
                                    // the panel, so its reading metrics follow the
                                    // width the reader dragged to.
                                    let thread_px = (content_px
                                        - checklist_px
                                        - if checklist_open {
                                            EXECUTION_PANEL_RESIZE_HANDLE
                                        } else {
                                            0.
                                        })
                                    .max(0.);
                                    let files_width = px(content_px.min(FILES_COLUMN_WIDTH));
                                    div()
                                        .id("chat-body")
                                        .flex_1()
                                        .min_h_0()
                                        .min_w_0()
                                        .flex()
                                        .flex_row()
                                        .relative()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .min_h_0()
                                                .flex()
                                                .flex_col()
                                                // The reading region owns the canvas: the
                                                // transcript, the context bar and the
                                                // composer all sit on one surface. The header
                                                // is a sibling, not a child, so it is not
                                                // composited on top of this.
                                                .bg(theme.surface_canvas(frost))
                                                .child(crate::views::chat::delegation_banner(
                                                    theme,
                                                    &self.state,
                                                    open_parent.clone(),
                                                ))
                                                .child(
                                                    div()
                                                        .relative()
                                                        .flex_1()
                                                        .min_h_0()
                                                        .min_w_0()
                                                        .flex()
                                                        .flex_col()
                                                        .child(message_list(
                                                            theme,
                                                            messages,
                                                            self.transcript.clone(),
                                                            transcript_count,
                                                            accessors,
                                                            ListFrame {
                                                                frost,
                                                                width_px: thread_px,
                                                                kicker: crate::views::chat::session_kicker_for_turns(
                                                                    self.turn_index
                                                                        .last()
                                                                        .map_or(0, |p| p.number as usize),
                                                                ),
                                                                observed_width: self
                                                                    .transcript_observed_width
                                                                    .clone(),
                                                                view: cx.entity_id(),
                                                            },
                                                        ))
                                                        .when(jump_pill.shown(), |el| {
                                                            // The gap between the last
                                                            // message and the context bar.
                                                            // Inside this frame, so it cannot
                                                            // reach the composer hint or the
                                                            // send row however tall the queue
                                                            // makes the composer.
                                                            el.child(
                                                                div()
                                                                    .absolute()
                                                                    .bottom(px(10.))
                                                                    .left(px(0.))
                                                                    .right(px(0.))
                                                                    .flex()
                                                                    .justify_center()
                                                                    .child(latest_pill_button(
                                                                        theme,
                                                                        frost,
                                                                        jump_pill,
                                                                        Rc::new(cx.listener(
                                                                            |this,
                                                                             _: &ClickEvent,
                                                                             _,
                                                                             cx| {
                                                                                this.scroll_transcript(
                                                                                    ChatScroll::End,
                                                                                    cx,
                                                                                )
                                                                            },
                                                                        )),
                                                                    )),
                                                            )
                                                        })
                                                        .when(!self.state.toasts.is_empty(), |el| {
                                                            let entity = cx.entity();
                                                            el.child(
                                                                div()
                                                                    .absolute()
                                                                    // Anchored to the top of the
                                                                    // transcript frame: the composer's
                                                                    // height changes with the queue and
                                                                    // attachments, and a toast pinned to
                                                                    // a guessed offset would land on it.
                                                                    .top(px(12.))
                                                                    .right(px(16.))
                                                                    .child(self.toasts(
                                                                        theme,
                                                                        Rc::new(
                                                                            move |id, _, _, cx| {
                                                                                entity
                                                                                    .update(cx, |app, cx| {
                                                                                        app.dispatch(
                                                                                            ChatAction::DismissToast {
                                                                                                id: id.clone(),
                                                                                            },
                                                                                            cx,
                                                                                        )
                                                                                    });
                                                                            },
                                                                        ),
                                                                    )),
                                                            )
                                                        }),
                                                )
                                                .child(crate::views::chat::connection_retry_status(
                                                    theme,
                                                    &self.state,
                                                ))
                                                .when(!checklist_wide, |el| {
                                                    el.child(execution_panel(Some(thread_px)))
                                                })
                                                .child(context_bar(theme, &self.state))
                                                .child(composer_chrome(
                                                    theme,
                                                    &self.state,
                                                    self.composer.clone(),
                                                    composer_steer_hint(
                                                        &self.state,
                                                        &composer_draft,
                                                    ),
                                                    &composer_draft,
                                                    thread_px,
                                                    &self.skill_palette_scroll,
                                                    composer,
                                                )),
                                        )
                                        .when(checklist_open, |el| {
                                            el.child(execution_panel_resize_handle(
                                                    theme,
                                                    cx.listener(
                                                        move |this,
                                                              event: &gpui::DragMoveEvent<()>,
                                                              window,
                                                              cx| {
                                                            // The panel is docked to the
                                                            // window's right edge, so the
                                                            // pointer's distance from that
                                                            // edge is the width being dragged
                                                            // to.
                                                            let pointer =
                                                                f32::from(event.event.position.x);
                                                            let width = f32::from(
                                                                window.bounds().size.width,
                                                            ) - pointer;
                                                            let width =
                                                                ExecutionPanelWidth::within(
                                                                    width, content_px,
                                                                );
                                                            if width
                                                                != this.state.execution_panel_width
                                                            {
                                                                this.state.execution_panel_width =
                                                                    width;
                                                                cx.notify();
                                                            }
                                                        },
                                                    ),
                                                ))
                                                .child(
                                                    div()
                                                        .id("execution-panel")
                                                        .debug_selector(|| {
                                                            "execution-panel".into()
                                                        })
                                                        .flex()
                                                        .flex_col()
                                                        .min_h_0()
                                                        .w(px(checklist_px))
                                                        .flex_shrink_0()
                                                        // A plan taller than the
                                                        // window stays reachable
                                                        // instead of being cut
                                                        // off at the panel's edge.
                                                        .overflow_x_hidden()
                                                        .overflow_y_scroll()
                                                        .border_l_1()
                                                        .border_color(theme.sidebar_border)
                                                        .child(execution_panel(None)),
                                                )
                                        })
                                        .when(files_narrow, |el| {
                                            let close = files.on_back.clone();
                                            el.child(
                                                div()
                                                    .id("files-scrim")
                                                    .absolute()
                                                    .top_0()
                                                    .right_0()
                                                    .bottom_0()
                                                    .left_0()
                                                    .bg(gpui::rgba(0x0000002e))
                                                    .on_click(move |e, w, cx| close(e, w, cx)),
                                            )
                                        })
                                        .when(files_open, |el| {
                                            el.child(
                                                div()
                                                    .id("files-slot")
                                                    .flex()
                                                    .flex_col()
                                                    .min_h_0()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .border_l_1()
                                                    .border_color(theme.sidebar_border)
                                                    .when(files_narrow, |slot| {
                                                        // Chrome at 0.86 lets the thread through.
                                                        // Pop is the near-opaque overlay backing.
                                                        slot.absolute()
                                                            .top_0()
                                                            .right_0()
                                                            .bottom_0()
                                                            .w(files_width)
                                                            .bg(theme.surface_pop(frost))
                                                    })
                                                    .when(!files_narrow, |slot| {
                                                        slot.flex_none()
                                                            .w(px(FILES_COLUMN_WIDTH))
                                                            .h_full()
                                                    })
                                                    .child(files_page(
                                                        theme,
                                                        &self.state,
                                                        self.file_search.clone(),
                                                        files,
                                                    )),
                                            )
                                        })
                                        .into_any_element()
                                }
                                AppPage::Settings => settings_page(
                                    theme,
                                    &self.state,
                                    &self.settings_draft_in(window, cx),
                                    &self.backend,
                                    self.migration,
                                    SettingsInputs {
                                        backend: self.backend_input.clone().into_any_element(),
                                        token: self.token_input.clone().into_any_element(),
                                        serper_key: self
                                            .serper_key_input
                                            .clone()
                                            .into_any_element(),
                                        provider_panel: self
                                            .provider_panel
                                            .clone()
                                            .into_any_element(),
                                        cage_net_allowlist: self
                                            .cage_net_allowlist_input
                                            .clone()
                                            .into_any_element(),
                                        cage_net_dns: self
                                            .cage_net_dns_input
                                            .clone()
                                            .into_any_element(),
                                        cage_exec_dirs: self
                                            .cage_exec_dirs_input
                                            .clone()
                                            .into_any_element(),
                                        cage_protected_paths: self
                                            .cage_protected_paths_input
                                            .clone()
                                            .into_any_element(),
                                        cage_pids: self.cage_pids_input.clone().into_any_element(),
                                        cage_timeout: self
                                            .cage_timeout_input
                                            .clone()
                                            .into_any_element(),
                                        cage_idle_timeout: self
                                            .cage_idle_timeout_input
                                            .clone()
                                            .into_any_element(),
                                        cage_rule_path: self
                                            .cage_rule_path_input
                                            .clone()
                                            .into_any_element(),
                                    },
                                    settings,
                                )
                                .into_any_element(),
                                AppPage::Usage => usage_page(
                                    theme,
                                    &self.state,
                                    Rc::new({
                                        let entity = entity.clone();
                                        move |tab, _, _, cx| {
                                            entity
                                                .update(cx, |app, cx| {
                                                    app.dispatch(
                                                        ChatAction::SetUsageTab { tab },
                                                        cx,
                                                    )
                                                })
                                                .ok();
                                        }
                                    }),
                                    Rc::new({
                                        let entity = entity.clone();
                                        move |e, w, cx| {
                                            entity
                                                .update(cx, |app, cx| app.go_chat_click(e, w, cx))
                                                .ok();
                                        }
                                    }),
                                )
                                .into_any_element(),
                                AppPage::Limits => limits_page(
                                    theme,
                                    &self.state,
                                    self.limit_input.clone(),
                                    limits_handlers,
                                )
                                .into_any_element(),
                            }),
                    )
                    .when(show_diff, |el| {
                        el.child(git_diff_panel(
                            theme,
                            &self.state,
                            cached_diff.as_deref(),
                            changeset_workspace.clone(),
                            DiffHandlers {
                                on_wrap: Rc::new(cx.listener(|this, _, _, cx| {
                                    this.dispatch(ChatAction::ToggleWrapDiffs, cx)
                                })),
                                on_whitespace: Rc::new(cx.listener(|this, _, _, cx| {
                                    this.dispatch(ChatAction::ToggleDiffWhitespace, cx)
                                })),
                                on_select_file: Rc::new({
                                    let entity = entity.clone();
                                    move |index, _, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.dispatch(
                                                    ChatAction::SetDiffFileIndex { index },
                                                    cx,
                                                )
                                            })
                                            .ok();
                                    }
                                }),
                                on_toggle_hunk: Rc::new({
                                    let entity = entity.clone();
                                    move |path, hunk, _, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.dispatch(
                                                    ChatAction::ToggleDiffHunk { path, hunk },
                                                    cx,
                                                )
                                            })
                                            .ok();
                                    }
                                }),
                                on_close: Rc::new({
                                    let entity = entity.clone();
                                    move |_, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.dispatch(
                                                    ChatAction::SetDiffOpen { open: false },
                                                    cx,
                                                )
                                            })
                                            .ok();
                                    }
                                }),
                                on_toggle_undo_history: Rc::new({
                                    let entity = entity.clone();
                                    move |_, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.dispatch(ChatAction::ToggleUndoHistory, cx)
                                            })
                                            .ok();
                                    }
                                }),
                                on_toggle_undo_turn: Rc::new({
                                    let entity = entity.clone();
                                    move |turn_id, _, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.dispatch(
                                                    ChatAction::ToggleUndoTurnExpanded { turn_id },
                                                    cx,
                                                )
                                            })
                                            .ok();
                                    }
                                }),
                                on_undo_turn: Rc::new({
                                    let entity = entity.clone();
                                    move |turn_id, _, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.send_undo_turn(Some(turn_id), false, cx)
                                            })
                                            .ok();
                                    }
                                }),
                                on_redo_turn: Rc::new({
                                    let entity = entity.clone();
                                    move |turn_id, _, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.send_redo_turn(Some(turn_id), false, cx)
                                            })
                                            .ok();
                                    }
                                }),
                                on_undo_step: Rc::new({
                                    let entity = entity.clone();
                                    move |step_id, _, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.send_undo_step(step_id, false, cx)
                                            })
                                            .ok();
                                    }
                                }),
                                on_undo_file: Rc::new({
                                    let entity = entity.clone();
                                    move |turn_id, rel_path, _, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.send_undo_file(turn_id, rel_path, false, cx)
                                            })
                                            .ok();
                                    }
                                }),
                            },
                        ))
                    })
                    .when(show_artifact, |el| {
                        el.child(artifact_workspace(
                            theme,
                            &self.state,
                            width.into(),
                            cx.listener(|this, _, _, cx| {
                                if let Some(sid) = this.state.active_session_id.clone() {
                                    this.dispatch(
                                        ChatAction::ArtifactClose { session_id: sid },
                                        cx,
                                    );
                                }
                            }),
                        ))
                    })
                    .when(show_pdf, |el| {
                        el.child(pdf_panel(
                            theme,
                            &self.state,
                            cx.listener(|this, _, _, cx| {
                                if let Some(sid) = this.state.active_session_id.clone() {
                                    this.dispatch(ChatAction::PdfClose { session_id: sid }, cx);
                                }
                            }),
                            cx.listener(|this, _, _, cx| {
                                if let Some(sid) = this.state.active_session_id.clone() {
                                    this.dispatch(ChatAction::PdfRefresh { session_id: sid }, cx);
                                    this.transport.send(ClientMessage::RunTool {
                                        name: "pdf_refresh".into(),
                                        arguments: "{}".into(),
                                    });
                                }
                            }),
                        ))
                    })
                    .when(show_browser, |el| {
                        el.child(browser_resize_handle(
                            theme,
                            cx.listener(
                                move |this, event: &gpui::DragMoveEvent<()>, window, cx| {
                                    // The pane is docked to the window's right edge,
                                    // so the pointer's distance from that edge is
                                    // exactly the width the reader is dragging to.
                                    let pointer = f32::from(event.event.position.x);
                                    let width = f32::from(window.bounds().size.width) - pointer;
                                    let width = BrowserWidth::within(width, content_px);
                                    if width != this.state.browser_width {
                                        this.state.browser_width = width;
                                        cx.notify();
                                    }
                                },
                            ),
                        ))
                        .child(browser_panel(
                            theme,
                            &self.state,
                            BrowserPane {
                                host: self.browser.clone(),
                                width: self.state.browser_width,
                                drawing: browser_drawing,
                            },
                            self.browser_address.clone(),
                            BrowserHandlers {
                                on_back: Rc::new(cx.listener(|this, _, _, cx| {
                                    if let Some(id) = &this.state.active_session_id {
                                        this.browser.history(id, false);
                                        cx.notify();
                                    }
                                })),
                                on_forward: Rc::new(cx.listener(|this, _, _, cx| {
                                    if let Some(id) = &this.state.active_session_id {
                                        this.browser.history(id, true);
                                        cx.notify();
                                    }
                                })),
                                on_go: Rc::new(cx.listener(|this, _, _, cx| {
                                    let url =
                                        this.browser_address.read(cx).text().trim().to_owned();
                                    if crate::platform::browser::navigation::valid_address(&url)
                                        && let Some(session_id) =
                                            this.state.active_session_id.clone()
                                    {
                                        this.dispatch(
                                            ChatAction::BrowserNavigate { session_id, url },
                                            cx,
                                        );
                                    }
                                })),
                                on_close: Rc::new(cx.listener(|this, _, _, cx| {
                                    if let Some(sid) = this.state.active_session_id.clone() {
                                        this.dispatch(
                                            ChatAction::BrowserClose { session_id: sid },
                                            cx,
                                        );
                                    }
                                })),
                                on_open_external: Rc::new(cx.listener(|this, _, _, _cx| {
                                    if let Some(url) = this
                                        .state
                                        .current_session()
                                        .and_then(|s| s.browser_panel.as_ref())
                                        .map(|p| p.url.clone())
                                    {
                                        let _ = open_external(&url);
                                    }
                                })),
                            },
                        ))
                    })
                    .when_some(overlay_drawer, |el, drawer| {
                        let entity = entity.clone();
                        el.child(
                            div()
                                .id("sidebar-scrim")
                                .absolute()
                                .inset_0()
                                .bg(gpui::rgba(0x00000040))
                                .on_click(move |_, _, cx| {
                                    entity
                                        .update(cx, |app, cx| {
                                            app.dispatch(ChatAction::SetDrawer { open: false }, cx)
                                        })
                                        .ok();
                                }),
                        )
                        .child(
                            div()
                                .id("sidebar-overlay")
                                .absolute()
                                .top_0()
                                .left_0()
                                .bottom_0()
                                .w(px(SESSION_DRAWER_WIDTH))
                                .child(drawer),
                        )
                    }),
            )
            .when(self.search_open, |el| {
                el.child(self.session_search_dialog(theme, frost, window, entity.clone()))
            })
            .when_some(self.state.session_delete.clone(), move |el, request| {
                let id = request.session_id.clone();
                let confirm = confirm_delete_session.clone();
                let on_confirm: crate::callbacks::ClickHandler =
                    Rc::new(move |e, w, cx| confirm(id.clone(), e, w, cx));
                el.child(session_delete_modal(
                    theme,
                    request.name.clone(),
                    on_confirm,
                    cancel_delete_session.clone(),
                ))
            })
            .when(self.state.delete_all_confirm, |el| {
                el.child(delete_all_modal(
                    theme,
                    self.delete_confirm.clone(),
                    delete_armed,
                    confirm_delete_all.clone(),
                    cancel_delete_all.clone(),
                ))
            })
            .when(self.state.dir_picker_open, |el| {
                el.child(self.dir_picker_modal(theme, cx))
            })
            .when(self.state.ssh_picker.is_some(), |el| {
                el.child(self.ssh_picker_modal(theme, cx))
            })
            .when_some(self.state.github_device_code.clone(), |el, code| {
                el.child(self.github_login_modal(theme, code))
            })
            .when(self.state.github_clone_open, |el| {
                el.child(self.github_clone_modal(theme, cx))
            })
            .when(self.state.agents_md_open, |el| {
                el.child(self.agents_md_modal(theme, cx))
            })
            .when(self.skill_editor.is_some(), |el| {
                el.child(self.skill_editor_modal(theme, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(set: impl FnOnce(&mut AppState)) -> bool {
        let mut state = AppState::default();
        set(&mut state);
        covers_browser_pane(&state, false, false, 1440.)
    }

    /// The model and thinking menus hang inside the reading column, so they
    /// never reach the pane: opening one must leave the page on screen. Hiding
    /// the native view for them blanked the pane on every model change.
    #[test]
    fn the_models_own_menus_do_not_reach_the_browser_pane() {
        assert!(!covers_browser_pane(
            &AppState::default(),
            false,
            false,
            1440.
        ));
        assert!(!opened(|state| state.model_menu_open = true));
        assert!(!opened(|state| state.thinking_menu_open = true));
    }

    /// What does reach it still has to take the view down first, or the view
    /// sits on top of the surface and swallows its clicks: the header menu is
    /// drawn across the window's right edge, where the pane is docked.
    #[test]
    fn what_covers_the_pane_takes_the_view_down_first() {
        assert!(opened(|state| state.header_menu_open = true));
        assert!(opened(|state| state.delete_all_confirm = true));
        assert!(opened(|state| state.file_delete_all_confirm = true));
        assert!(opened(|state| {
            state.session_delete = Some(crate::state::SessionDeleteRequest {
                session_id: "s1".into(),
                name: "A session".into(),
            })
        }));
        assert!(opened(|state| state.dir_picker_open = true));
        assert!(opened(|state| state.ssh_picker = Some(Default::default())));
        assert!(opened(|state| state.github_clone_open = true));
        assert!(opened(|state| state.agents_md_open = true));
        assert!(
            covers_browser_pane(&AppState::default(), true, false, 1440.),
            "search"
        );
        assert!(
            covers_browser_pane(&AppState::default(), false, true, 1440.),
            "the skill editor's card spans the reading column"
        );
    }

    /// The drawer is opaque over the pane only while it overlays it; docked, it
    /// takes its own column and the pane beside it is still visible.
    #[test]
    fn the_drawer_covers_the_pane_only_while_it_overlays_it() {
        let state = AppState {
            drawer_open: true,
            ..AppState::default()
        };
        assert!(covers_browser_pane(&state, false, false, NARROW_SHELL - 1.));
        assert!(!covers_browser_pane(
            &state,
            false,
            false,
            NARROW_SHELL + 1.
        ));
    }

    #[test]
    fn read_git_branch_handles_repo_worktree_subdir_and_detached_head() {
        let base = std::env::temp_dir().join(format!(
            "ri_git_branch_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let repo = base.join("repo");
        let sub = repo.join("a/b");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(read_git_branch(&repo).as_deref(), Some("main"));
        assert_eq!(read_git_branch(&sub).as_deref(), Some("main"));

        // Detached HEAD returns None.
        std::fs::write(
            repo.join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(read_git_branch(&repo), None);

        // Worktree `.git` file with gitdir: indirection.
        let wt = base.join("worktree");
        let wt_git = base.join("wt_meta");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::create_dir_all(&wt_git).unwrap();
        std::fs::write(wt_git.join("HEAD"), "ref: refs/heads/feat/fast-ui\n").unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", wt_git.display())).unwrap();
        assert_eq!(read_git_branch(&wt).as_deref(), Some("feat/fast-ui"));

        let _ = std::fs::remove_dir_all(&base);
    }
}
