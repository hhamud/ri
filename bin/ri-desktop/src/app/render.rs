use super::*;

use crate::actions::{
    NewWorkspace, RailSlot1, RailSlot2, RailSlot3, RailSlot4, RailSlot5, RailSlot6, RailSlot7,
    RailSlot8, RailSlot9,
};
use crate::views::limits::{LimitsHandlers, limits_page};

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

    /// Where the diff panel's changeset comes from this frame.
    ///
    /// Parsing never happens on the render path. A cache hit renders at once; a
    /// miss hands the raw diff to the parse worker and renders a placeholder
    /// until it reports back, whatever the size of the diff.
    pub(super) fn diff_source(&mut self) -> DiffSource {
        if self.state.diff_origin == crate::state::DiffOrigin::WorkingTree {
            return self.workspace_diff_source();
        }
        let Some(key) = self.agent_patch_key() else {
            return DiffSource::default();
        };
        if self.diff_is_cached(&key) {
            return DiffSource {
                parsed: self.diff_cache_hit(&key),
                parsing: false,
            };
        }
        if !self.diff_parse.asked(&key)
            && let Some(raw) = self.agent_patch().map(str::to_string)
        {
            self.diff_parse.request(key, raw);
        }
        DiffSource {
            parsed: None,
            parsing: true,
        }
    }

    fn agent_patch_key(&self) -> Option<diff_parse::DiffKey> {
        let session = self.state.current_session()?;
        let (msg_id, raw_len) = session.messages.iter().rev().find_map(|message| {
            message
                .tool_presentation
                .as_ref()
                .and_then(|presentation| presentation.diff.as_deref())
                .map(|diff| (message.id.as_str(), diff.len()))
        })?;
        let sid = self.state.active_session_id.as_deref().unwrap_or("");
        Some((sid.to_string(), msg_id.to_string(), raw_len))
    }

    fn agent_patch(&self) -> Option<&str> {
        self.state
            .current_session()?
            .messages
            .iter()
            .rev()
            .find_map(|message| {
                message
                    .tool_presentation
                    .as_ref()
                    .and_then(|presentation| presentation.diff.as_deref())
            })
    }

    fn diff_cache_hit(
        &mut self,
        key: &diff_parse::DiffKey,
    ) -> Option<Rc<crate::views::diff::ParsedChangeset>> {
        let position = self
            .diff_cache
            .iter()
            .position(|(s, m, l, _)| s == &key.0 && m == &key.1 && *l == key.2)?;
        let entry = self.diff_cache.remove(position)?;
        let parsed = Rc::clone(&entry.3);
        self.diff_cache.push_back(entry);
        Some(parsed)
    }

    pub(super) fn diff_is_cached(&self, key: &diff_parse::DiffKey) -> bool {
        self.diff_cache
            .iter()
            .any(|(s, m, l, _)| s == &key.0 && m == &key.1 && *l == key.2)
    }

    /// The working-tree diff the server last reported, parsed through the same
    /// cache as an agent patch.
    ///
    /// The cache key uses a synthetic source id (`git:<workspace>`) so a
    /// workspace diff and the agent's last patch never collide in the LRU.
    fn workspace_diff_source(&mut self) -> DiffSource {
        let Some(key) = self.workspace_diff_key() else {
            return DiffSource {
                parsed: None,
                parsing: false,
            };
        };
        if self.diff_is_cached(&key) {
            return DiffSource {
                parsed: self.diff_cache_hit(&key),
                parsing: false,
            };
        }
        if !self.diff_parse.asked(&key)
            && let Some(raw) = self
                .state
                .workspace_diff
                .as_ref()
                .map(|diff| diff.diff.clone())
        {
            self.diff_parse.request(key, raw);
        }
        DiffSource {
            parsed: None,
            parsing: true,
        }
    }

    fn workspace_diff_key(&self) -> Option<diff_parse::DiffKey> {
        let diff = self.state.workspace_diff.as_ref()?;
        if !diff.is_git_repo || diff.diff.is_empty() {
            return None;
        }
        Some((
            format!("git:{}", diff.workspace_id),
            "working-tree".to_string(),
            diff.diff.len(),
        ))
    }

    /// The prepared diff body, rebuilt only when what it is made of changes.
    ///
    /// Streaming a token, scrolling, or any other repaint reuses the same
    /// `Rc<DiffBody>`: rows, fold state, whitespace filtering and per-row lexer
    /// state are all decided once, here, instead of once per frame.
    pub(super) fn refresh_diff_body(
        &mut self,
        source: &DiffSource,
    ) -> Rc<crate::views::diff::DiffBody> {
        let key = crate::views::diff::DiffBodyKey::of(
            &self.state,
            source.parsed.as_ref(),
            source.parsing,
        );
        if self.diff_body_key == Some(key)
            && let Some(body) = self.diff_body.as_ref()
        {
            return Rc::clone(body);
        }
        let theme = Theme::get(self.state.theme);
        let body = Rc::new(crate::views::diff::build_diff_body(
            theme,
            &self.state,
            source.parsed.clone(),
            source.parsing,
        ));
        self.install_diff_rows(&body);
        self.install_diff_files(&body);
        self.diff_body_key = Some(key);
        self.diff_body = Some(Rc::clone(&body));
        body
    }

    pub(super) fn pump_diff_parse(&self, cx: &mut Context<Self>) {
        let results = self.diff_parse.results();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(8))
                    .await;
                let mut landed: Vec<diff_parse::DiffParse> = Vec::new();
                while let Ok(result) = results.try_recv() {
                    landed.push(result);
                }
                let mut drew = false;
                let idle = this.update(cx, |app, cx| {
                    for (key, parsed) in landed {
                        drew = true;
                        app.diff_parse.settle(&key);
                        let (sid, msg_id, raw_len) = key;
                        app.cache_parsed_diff(sid, msg_id, raw_len, parsed);
                    }
                    if drew {
                        cx.notify();
                    }
                    if app.diff_parse.waiting().is_none() {
                        app.diff_pump_running = false;
                        return true;
                    }
                    false
                });
                if !matches!(idle, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn start_diff_pump(&mut self, cx: &mut Context<Self>) {
        if self.diff_pump_running {
            return;
        }
        self.diff_pump_running = true;
        self.pump_diff_parse(cx);
    }

    fn install_diff_files(&mut self, body: &crate::views::diff::DiffBody) {
        let count = body
            .changeset
            .as_deref()
            .map_or(0, |changeset| changeset.files.len());
        if self.diff_file_list.item_count() != count {
            self.diff_file_list
                .reset_with_uniform_height(count, px(crate::views::diff::DIFF_FILE_ROW_HEIGHT));
        }
    }

    fn install_diff_rows(&mut self, body: &crate::views::diff::DiffBody) {
        let count = body.rows.len();
        if self.diff_list.item_count() == count {
            // Same number of rows, possibly different content: keep the reader
            // where they were instead of snapping back to the top.
            self.diff_list.remeasure();
            return;
        }
        let anchor = self.diff_list.logical_scroll_top();
        self.diff_list
            .reset_with_uniform_height(count, px(crate::views::diff::DIFF_ROW_HEIGHT));
        if count > 0 && anchor.item_ix > 0 && anchor.offset_in_item > px(0.) {
            self.diff_list.scroll_to(ListOffset {
                item_ix: anchor.item_ix.min(count),
                offset_in_item: anchor.offset_in_item,
            });
        }
    }
}

#[cfg(all(test, feature = "visual-capture"))]
impl RiApp {
    /// Parse the active session's diff inline and cache it.
    ///
    /// Render tests seed state directly and then expect a parsed panel; the app
    /// itself never parses on the render path, and waiting on the background
    /// worker from a test is a race, so tests prime the cache explicitly.
    pub(crate) fn prime_diff_for_tests(&mut self) {
        let Some(session) = self.state.current_session() else {
            return;
        };
        let found = session.messages.iter().rev().find_map(|message| {
            message
                .tool_presentation
                .as_ref()
                .and_then(|presentation| presentation.diff.as_deref())
                .map(|diff| (message.id.clone(), diff))
        });
        let Some((msg_id, raw_diff)) = found else {
            return;
        };
        let sid = self.state.active_session_id.clone().unwrap_or_default();
        let raw_len = raw_diff.len();
        if self
            .diff_cache
            .iter()
            .any(|(s, m, l, _)| *s == sid && *m == msg_id && *l == raw_len)
        {
            return;
        }
        let parsed = crate::views::diff::parse_unified_diff(raw_diff);
        self.cache_parsed_diff(sid, msg_id, raw_len, parsed);
    }

    /// The working-tree equivalent: parse the server's patch inline and cache it
    /// under the same synthetic key the render path looks up.
    pub(crate) fn prime_workspace_diff_for_tests(&mut self) {
        let Some(diff) = self.state.workspace_diff.as_ref().cloned() else {
            return;
        };
        if diff.diff.is_empty() {
            return;
        }
        let sid = format!("git:{}", diff.workspace_id);
        let source_id = "working-tree".to_string();
        let raw_len = diff.diff.len();
        if self
            .diff_cache
            .iter()
            .any(|(s, m, l, _)| *s == sid && *m == source_id && *l == raw_len)
        {
            return;
        }
        let parsed = crate::views::diff::parse_unified_diff(&diff.diff);
        self.cache_parsed_diff(sid, source_id, raw_len, parsed);
    }
}

/// What the diff panel can draw this frame.
#[derive(Default)]
pub(super) struct DiffSource {
    pub(super) parsed: Option<Rc<crate::views::diff::ParsedChangeset>>,
    pub(super) parsing: bool,
}

impl Render for RiApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_inputs(cx);
        if self.transcript_session != self.state.active_session_id {
            self.prose.update(cx, |sel, _| sel.clear());
        }
        let transcript_count = self.sync_transcript(cx);
        self.sync_transcript_width();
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
        let diff_body = if show_diff {
            let source = self.diff_source();
            if source.parsing {
                self.start_diff_pump(cx);
            }
            Some(self.refresh_diff_body(&source))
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
        let composer_draft = self.composer.read(cx).text();
        let width_px = f32::from(width);
        let narrow_shell = width_px <= NARROW_SHELL;
        let drawer_docked = self.state.drawer_open && !narrow_shell;
        let content_px = if drawer_docked {
            (width_px - self.state.drawer_width.px()).max(0.0)
        } else {
            width_px
        };
        let mut docked_drawer = None;
        let mut overlay_drawer = None;
        if self.state.drawer_open || !narrow_shell {
            let view = session_drawer(theme, &self.state, self.drawer_search.clone(), drawer)
                .into_any_element();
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
            // The rail takes the keys the mockup promises: ⌘⇧N for a new
            // workspace, ⌘1–⌘9 for its slots in the order they are drawn.
            .on_action(cx.listener(|this, _: &NewWorkspace, _, cx| {
                this.new_workspace_from_keys(cx)
            }))
            .on_action(cx.listener(|this, _: &RailSlot1, _, cx| this.select_rail_slot(0, cx)))
            .on_action(cx.listener(|this, _: &RailSlot2, _, cx| this.select_rail_slot(1, cx)))
            .on_action(cx.listener(|this, _: &RailSlot3, _, cx| this.select_rail_slot(2, cx)))
            .on_action(cx.listener(|this, _: &RailSlot4, _, cx| this.select_rail_slot(3, cx)))
            .on_action(cx.listener(|this, _: &RailSlot5, _, cx| this.select_rail_slot(4, cx)))
            .on_action(cx.listener(|this, _: &RailSlot6, _, cx| this.select_rail_slot(5, cx)))
            .on_action(cx.listener(|this, _: &RailSlot7, _, cx| this.select_rail_slot(6, cx)))
            .on_action(cx.listener(|this, _: &RailSlot8, _, cx| this.select_rail_slot(7, cx)))
            .on_action(cx.listener(|this, _: &RailSlot9, _, cx| this.select_rail_slot(8, cx)))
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
                                &mut self.change_count,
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
                                AppPage::Chat | AppPage::Files => {
                                    let files_open = self.state.page == AppPage::Files;
                                    let files_narrow = files_open && content_px <= NARROW_SHELL;
                                    let checklist_wide = content_px >= 900.
                                        && !files_open
                                        && !show_browser
                                        && !show_artifact
                                        && !show_pdf
                                        && !show_diff;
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
                                                        .overflow_x_hidden()
                                                        .overflow_y_scroll()
                                                        .bg(theme.surface_chrome(frost))
                                                        .border_l_1()
                                                        .border_color(theme.border)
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
                                                        &mut self.file_list,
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
                                        general: GeneralInputs {
                                            backend: self
                                                .backend_input
                                                .clone()
                                                .into_any_element(),
                                            token: self.token_input.clone().into_any_element(),
                                            serper_key: self
                                                .serper_key_input
                                                .clone()
                                                .into_any_element(),
                                        },
                                        provider_panel: self
                                            .provider_panel
                                            .clone()
                                            .into_any_element(),
                                        machine: MachineInputs {
                                            net_allowlist: self
                                                .cage_net_allowlist_input
                                                .clone()
                                                .into_any_element(),
                                            net_dns: self
                                                .cage_net_dns_input
                                                .clone()
                                                .into_any_element(),
                                            exec_dirs: self
                                                .cage_exec_dirs_input
                                                .clone()
                                                .into_any_element(),
                                            protected_paths: self
                                                .cage_protected_paths_input
                                                .clone()
                                                .into_any_element(),
                                            pids: self
                                                .cage_pids_input
                                                .clone()
                                                .into_any_element(),
                                            timeout: self
                                                .cage_timeout_input
                                                .clone()
                                                .into_any_element(),
                                            idle_timeout: self
                                                .cage_idle_timeout_input
                                                .clone()
                                                .into_any_element(),
                                            rule_path: self
                                                .cage_rule_path_input
                                                .clone()
                                                .into_any_element(),
                                        },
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
                    .when_some(diff_body, |el, body| {
                        el.child(git_diff_panel(
                            theme,
                            &self.state,
                            body,
                            self.diff_list.clone(),
                            self.diff_file_list.clone(),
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
                                on_show_turns: Rc::new({
                                    let entity = entity.clone();
                                    move |_, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.show_diff_origin(
                                                    crate::state::DiffOrigin::AgentTurns,
                                                    cx,
                                                )
                                            })
                                            .ok();
                                    }
                                }),
                                on_show_tree: Rc::new({
                                    let entity = entity.clone();
                                    move |_, _, cx| {
                                        entity
                                            .update(cx, |app, cx| {
                                                app.show_diff_origin(
                                                    crate::state::DiffOrigin::WorkingTree,
                                                    cx,
                                                )
                                            })
                                            .ok();
                                    }
                                }),
                                on_refresh_diff: Rc::new({
                                    let entity = entity.clone();
                                    move |_, _, cx| {
                                        entity
                                            .update(cx, |app, cx| app.request_workspace_diff(cx))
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
                                .w(px(self.state.drawer_width.px()))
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

        std::fs::write(
            repo.join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(read_git_branch(&repo), None);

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
