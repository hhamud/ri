use super::*;

impl RiApp {
    pub(super) fn select_session(&mut self, session_id: String, cx: &mut Context<Self>) {
        self.search_open = false;
        self.pending_new_session = None;
        self.pending_prompts.clear();
        self.dispatch(
            ChatAction::SetActiveSession {
                session_id: session_id.clone(),
            },
            cx,
        );
        self.dispatch(
            ChatAction::SetPage {
                page: AppPage::Chat,
            },
            cx,
        );
        self.transport.send(ClientMessage::AttachSession {
            session_id: Some(session_id),
        });
    }

    pub(super) fn interrupt(&mut self, _: &Interrupt, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(sid) = self.state.active_session_id.clone() {
            self.transport.send(ClientMessage::InterruptSession {
                session_id: sid.clone(),
            });
            self.dispatch(ChatAction::Interrupted { session_id: sid }, cx);
        } else {
            self.transport.send(ClientMessage::Interrupt);
        }
    }

    pub(super) fn toggle_disclosure(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(number) = worklog_number(&id) {
            let open_key = format!("worklog-{number}");
            let closed_key = format!("{open_key}:closed");
            let user_opened = self.expanded.contains(&open_key);
            let user_closed = self.expanded.contains(&closed_key);
            let currently = crate::views::chat::work_log_open(
                self.turn_auto_open(number),
                user_opened,
                user_closed,
            );
            self.expanded.remove(&open_key);
            self.expanded.remove(&closed_key);
            if currently {
                self.expanded.insert(closed_key);
            } else {
                self.expanded.insert(open_key);
            }
        } else if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        let count = self.transcript.item_count();
        if count > 0 {
            self.transcript.remeasure_items(0..count);
        }
        cx.notify();
    }

    pub(super) fn turn_auto_open(&self, _number: u32) -> bool {
        false
    }

    pub(super) fn toggle_theme(&mut self, _: &ToggleTheme, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::ToggleTheme, cx);
    }

    pub(super) fn cycle_frost(&mut self, _: &CycleFrost, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::CycleFrost, cx);
    }

    pub(super) fn toggle_theme_click(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_theme(&ToggleTheme, window, cx);
    }

    pub(super) fn toggle_sessions(
        &mut self,
        _: &ToggleSessions,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(ChatAction::ToggleDrawer, cx);
        if self.state.drawer_open {
            self.transport.send(ClientMessage::GetSessions);
        }
    }

    pub(super) fn toggle_sessions_click(
        &mut self,
        e: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = e;
        self.toggle_sessions(&ToggleSessions, window, cx);
    }

    pub(super) fn open_settings(
        &mut self,
        _: &OpenSettings,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(
            ChatAction::SetPage {
                page: AppPage::Settings,
            },
            cx,
        );
    }

    pub(super) fn open_settings_click(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(&OpenSettings, window, cx);
    }

    pub(super) fn open_files(&mut self, _: &OpenFiles, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(
            ChatAction::SetPage {
                page: AppPage::Files,
            },
            cx,
        );
        // A click on Files used to fire a `ListWorkspaceFiles` round trip even
        // when the list had just been loaded for the same workspace. Reuse that
        // request inside a short window instead; the explicit Refresh button and
        // `ServerMessage::WorkspaceFilesUpdated` both call `refresh_files`
        // directly, so neither is ever suppressed by this.
        let workspace_id = self.folder_workspace_id();
        let last = self
            .files_requested
            .as_ref()
            .map(|(id, at)| (id.as_str(), *at));
        if files_request_is_fresh(last, workspace_id.as_deref(), std::time::Instant::now()) {
            return;
        }
        self.refresh_files(cx);
    }

    pub(super) fn folder_workspace_id(&self) -> Option<String> {
        self.state
            .active_workspace_id
            .clone()
            .filter(|id| id != "general" && !id.is_empty())
    }

    /// Ask the server for the workspace's real git working-tree diff.
    ///
    /// The panel is useful the instant it opens (it shows the last agent patch),
    /// so this never blocks: the request is fired, the previous answer stays on
    /// screen, and `ServerMessage::WorkspaceDiff` replaces it when it lands.
    pub(super) fn request_workspace_diff(&mut self, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.folder_workspace_id() else {
            return;
        };
        self.dispatch(
            ChatAction::WorkspaceDiffRequested {
                workspace_id: workspace_id.clone(),
            },
            cx,
        );
        self.transport.send(ClientMessage::WorkspaceFileAction {
            action: WorkspaceFileActionPayload::GetWorkspaceDiff {
                workspace_id,
                session_id: self.state.active_session_id.clone(),
            },
        });
    }

    /// Show a diff origin, fetching the working tree the first time it is asked
    /// for so the panel is never blank while it waits.
    pub(super) fn show_diff_origin(
        &mut self,
        origin: crate::state::DiffOrigin,
        cx: &mut Context<Self>,
    ) {
        if self.state.diff_origin == origin {
            return;
        }
        self.dispatch(ChatAction::SetDiffOrigin { origin }, cx);
        if origin == crate::state::DiffOrigin::WorkingTree {
            self.request_workspace_diff(cx);
        }
    }

    pub(super) fn refresh_files(&mut self, cx: &mut Context<Self>) {
        if let Some(workspace_id) = self.folder_workspace_id() {
            self.files_requested = Some((workspace_id.clone(), std::time::Instant::now()));
            self.transport.send(ClientMessage::WorkspaceFileAction {
                action: WorkspaceFileActionPayload::ListWorkspaceFiles {
                    workspace_id,
                    path: None,
                },
            });
        } else {
            self.dispatch(ChatAction::WorkspaceFilesLoaded { files: Vec::new() }, cx);
            self.dispatch(ChatAction::SetFilePreview { preview: None }, cx);
        }
    }

    pub(super) fn open_files_click(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_files(&OpenFiles, window, cx);
    }

    pub(super) fn open_usage(&mut self, _: &OpenUsage, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(
            ChatAction::SetPage {
                page: AppPage::Usage,
            },
            cx,
        );
        self.transport.send(ClientMessage::GetUsage);
        self.transport.send(ClientMessage::GetBalance);
    }

    pub(super) fn open_usage_click(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_usage(&OpenUsage, window, cx);
    }

    pub(super) fn open_limits(&mut self, _: &OpenLimits, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(
            ChatAction::SetPage {
                page: AppPage::Limits,
            },
            cx,
        );
        self.refresh_limits(cx);
    }

    pub(super) fn open_limits_click(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_limits(&OpenLimits, window, cx);
    }

    pub(super) fn refresh_limits(&mut self, cx: &mut Context<Self>) {
        self.transport.send(ClientMessage::GetLimits);
        self.transport.send(ClientMessage::GetBalance);
        cx.notify();
    }

    pub(super) fn refresh_limits_click(
        &mut self,
        _: &ClickEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_limits(cx);
    }

    pub(super) fn refresh_skills_action(
        &mut self,
        _: &RefreshSkills,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_skills(cx);
    }

    pub(super) fn edit_ceiling(
        &mut self,
        provider: String,
        window_kind: ri_sdk::protocol::LimitWindow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .state
            .limits
            .as_ref()
            .and_then(|limits| limits.plans.iter().find(|p| p.provider == provider))
            .and_then(|plan| plan.windows.iter().find(|w| w.window == window_kind))
            .and_then(|w| w.ceiling_tokens);
        let text = current.map(|tokens| tokens.to_string()).unwrap_or_default();
        let theme = Theme::get(self.state.theme);
        self.limit_input.update(cx, |input, cx| {
            input.set_theme(theme);
            input.set_placeholder(format!("{} ceiling in tokens", window_kind.as_str()), cx);
            input.set_text(text, cx);
        });
        self.dispatch(
            ChatAction::SetCeilingTarget {
                target: Some(CeilingTarget {
                    provider,
                    window: window_kind,
                }),
            },
            cx,
        );
        window.focus(&self.limit_input.read(cx).focus_handle(cx), cx);
    }

    pub(super) fn save_ceiling(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.state.ceiling_target.clone() else {
            return;
        };
        let text = self.limit_input.read(cx).text();
        match crate::views::limits::parse_ceiling(&text) {
            Ok(tokens) => {
                self.transport.send(ClientMessage::SetProviderCeiling {
                    provider: target.provider,
                    window: target.window,
                    tokens,
                });
                self.dispatch(ChatAction::SetCeilingTarget { target: None }, cx);
            }
            Err(message) => self.dispatch(
                ChatAction::SetLimitsError {
                    message: Some(message),
                },
                cx,
            ),
        }
    }

    pub(super) fn clear_ceiling(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.state.ceiling_target.clone() else {
            return;
        };
        self.transport.send(ClientMessage::SetProviderCeiling {
            provider: target.provider,
            window: target.window,
            tokens: None,
        });
        self.dispatch(ChatAction::SetCeilingTarget { target: None }, cx);
    }

    pub(super) fn cancel_ceiling(&mut self, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::SetCeilingTarget { target: None }, cx);
    }

    pub(super) fn go_chat_click(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(
            ChatAction::SetPage {
                page: AppPage::Chat,
            },
            cx,
        );
    }

    pub(super) fn new_session(&mut self, _: &NewSession, _: &mut Window, cx: &mut Context<Self>) {
        self.start_new_session();
        self.dispatch(
            ChatAction::SetPage {
                page: AppPage::Chat,
            },
            cx,
        );
    }

    pub(super) fn toggle_checklist(
        &mut self,
        _: &ToggleChecklist,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(crate::state::ChatAction::ToggleExecutionChecklist, cx);
        cx.notify();
    }

    pub(super) fn open_search(
        &mut self,
        _: &OpenSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.header_menu_open = false;
        self.search_open = true;
        window.focus(&self.search.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search.update(cx, |input, cx| input.clear(cx));
        self.dispatch(
            crate::state::ChatAction::SetSessionQuery {
                query: String::new(),
            },
            cx,
        );
        cx.notify();
    }

    pub(super) fn dismiss_popovers(&mut self, cx: &mut Context<Self>) {
        if self.dialog_open() {
            return;
        }
        self.model_filter.update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::CloseMenus, cx);
    }

    fn dialog_open(&self) -> bool {
        self.search_open
            || self.skill_editor.is_some()
            || self.state.delete_all_confirm
            || self.state.session_delete.is_some()
            || self.state.file_delete_all_confirm
            || self.state.file_delete.is_some()
            || self.state.dir_picker_open
            || self.state.ssh_picker.is_some()
            || self.state.github_clone_open
            || self.state.github_device_code.is_some()
            || self.state.agents_md_open
    }

    pub(super) fn close_panel(&mut self, _: &ClosePanel, _: &mut Window, cx: &mut Context<Self>) {
        if self.skill_editor.is_some() {
            self.close_skill_editor(cx);
            return;
        }
        if self.state.model_menu_open
            || self.state.thinking_menu_open
            || self.state.header_menu_open
            || self.state.access_menu_open
        {
            self.dismiss_popovers(cx);
            return;
        }
        let draft = self.composer.read(cx).text();
        if self.state.skill_palette.query(&draft).is_some() {
            self.dispatch(ChatAction::DismissSkillPalette { draft }, cx);
            return;
        }
        if self.search_open {
            self.search_open = false;
            cx.notify();
            return;
        }
        if self.state.session_delete.is_some() {
            self.dismiss_delete_session(cx);
            return;
        }
        if self.state.file_delete.is_some() {
            self.dismiss_delete_file(cx);
            return;
        }
        if self.state.file_menu.is_some() {
            self.dispatch(ChatAction::SetFileMenu { path: None }, cx);
            return;
        }
        if self.state.file_sort_menu_open {
            self.dispatch(ChatAction::SetFileSortMenu { open: false }, cx);
            return;
        }
        if self.state.session_menu.is_some() {
            self.dispatch(ChatAction::SetSessionMenu { session_id: None }, cx);
            return;
        }
        if self.state.delete_all_confirm {
            self.close_delete_all_confirm(cx);
            return;
        }
        if self.state.diff_open {
            self.dispatch(ChatAction::SetDiffOpen { open: false }, cx);
            return;
        }
        if self.state.page != AppPage::Chat {
            self.dispatch(
                ChatAction::SetPage {
                    page: AppPage::Chat,
                },
                cx,
            );
            return;
        }
        if let Some(sid) = self.state.active_session_id.clone() {
            self.dispatch(ChatAction::SetDrawer { open: false }, cx);
            self.dispatch(
                ChatAction::ArtifactClose {
                    session_id: sid.clone(),
                },
                cx,
            );
            self.dispatch(
                ChatAction::PdfClose {
                    session_id: sid.clone(),
                },
                cx,
            );
            self.dispatch(ChatAction::BrowserClose { session_id: sid }, cx);
        }
        if self.jump_pill.shown() {
            self.jump_pill = LatestPill::Hidden;
            self.latest_pill_dismissed = true;
            cx.notify();
        }
    }

    pub(super) fn export_session(
        &mut self,
        _: &ExportSession,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.state.active_session_id.clone() else {
            return;
        };
        let Some(sess) = self.state.session_states.get(&session_id) else {
            return;
        };
        let mut lines = vec![format!("# RI Session: {session_id}\n")];
        for m in &sess.messages {
            let role = match m.role {
                crate::state::MessageRole::User => "You".into(),
                crate::state::MessageRole::Assistant => "Assistant".into(),
                crate::state::MessageRole::Tool => {
                    format!("Tool: {}", m.tool_name.as_deref().unwrap_or(""))
                }
                crate::state::MessageRole::Error => "Error".into(),
                crate::state::MessageRole::System => "System".into(),
            };
            lines.push(format!("## {role}\n"));
            if let Some(r) = &m.reasoning {
                lines.push(format!("> {r}\n"));
            }
            if !m.content.is_empty() {
                lines.push(format!("{}\n", m.content));
            }
            if let Some(result) = &m.tool_result {
                lines.push(format!("```\n{result}\n```\n"));
            }
        }
        let dir = crate::platform::config::native_config_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("ri-session-{session_id}.md"));
        match std::fs::write(&path, lines.join("\n")) {
            Ok(()) => self.dispatch(
                ChatAction::SetZedNotice {
                    notice: Some(format!("Exported {}", path.display())),
                },
                cx,
            ),
            Err(e) => self.dispatch(
                ChatAction::SetZedNotice {
                    notice: Some(format!("Export failed: {e}")),
                },
                cx,
            ),
        }
    }

    pub(super) fn insert_newline(
        &mut self,
        _: &InsertNewline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer.update(cx, |input, cx| {
            gpui::EntityInputHandler::replace_text_in_range(input, None, "\n", window, cx);
        });
    }

    pub(super) fn pin_session(&mut self, session_id: String, cx: &mut Context<Self>) {
        self.transport.send(ClientMessage::TogglePin { session_id });
        cx.notify();
    }

    pub(super) fn toggle_session_menu(&mut self, session_id: String, cx: &mut Context<Self>) {
        let next = if self.state.session_menu.as_deref() == Some(session_id.as_str()) {
            None
        } else {
            Some(session_id)
        };
        self.dispatch(ChatAction::SetSessionMenu { session_id: next }, cx);
    }

    pub(super) fn request_delete_session(&mut self, session_id: String, cx: &mut Context<Self>) {
        let name = self
            .state
            .sessions
            .iter()
            .find(|session| session.session_id == session_id)
            .map(|session| session.name.clone())
            .unwrap_or_default();
        self.dispatch(ChatAction::AskDeleteSession { session_id, name }, cx);
    }

    pub(super) fn dismiss_delete_session(&mut self, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::DismissDeleteSession, cx);
    }

    pub(super) fn delete_session(&mut self, session_id: String, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::DismissDeleteSession, cx);
        self.dispatch(ChatAction::SetSessionMenu { session_id: None }, cx);
        self.browser.release(&session_id);
        self.transport.send(ClientMessage::DeleteSession {
            session_id,
            confirmed: true,
        });
        cx.notify();
    }

    pub(super) fn archive_session(&mut self, session_id: String, cx: &mut Context<Self>) {
        self.transport.send(archive_command(&session_id));
        self.dispatch(ChatAction::SetSessionMenu { session_id: None }, cx);
        cx.notify();
    }

    pub(super) fn unarchive_session(&mut self, session_id: String, cx: &mut Context<Self>) {
        self.transport.send(unarchive_command(&session_id));
        self.dispatch(ChatAction::SetSessionMenu { session_id: None }, cx);
        cx.notify();
    }

    pub(super) fn new_session_in(&mut self, workspace_id: String, cx: &mut Context<Self>) {
        self.start_new_session_in(Some(workspace_id));
        self.dispatch(
            ChatAction::SetPage {
                page: AppPage::Chat,
            },
            cx,
        );
    }

    pub(super) fn open_dir_picker(&mut self, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::SetDirPickerOpen { open: true }, cx);
        self.transport.send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::ListServerDirectories {
                path: String::new(),
            },
        });
    }

    pub(super) fn navigate_dir_picker(&mut self, path: String, cx: &mut Context<Self>) {
        self.transport.send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::ListServerDirectories { path },
        });
        cx.notify();
    }

    pub(super) fn open_ssh_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ssh_command_input
            .update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::SetSshPickerOpen { open: true }, cx);
        window.focus(&self.ssh_command_input.focus_handle(cx), cx);
    }

    pub(super) fn connect_ssh(&mut self, cx: &mut Context<Self>) {
        let command = self.ssh_command_input.read(cx).text().trim().to_string();
        if command.is_empty() {
            self.dispatch(
                ChatAction::SshPickerFailed {
                    message: "Enter an ssh command, for example ssh me@build-box".into(),
                },
                cx,
            );
            return;
        }
        self.dispatch(
            ChatAction::SshPickerCommand {
                command: command.clone(),
            },
            cx,
        );
        self.transport.send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::ConnectSsh { command },
        });
        cx.notify();
    }

    pub(super) fn navigate_ssh_picker(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(command) = self
            .state
            .ssh_picker
            .as_ref()
            .map(|picker| picker.command.clone())
        else {
            return;
        };
        self.dispatch(ChatAction::SshPickerPending, cx);
        self.transport.send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::ListRemoteDirectories { command, path },
        });
        cx.notify();
    }

    pub(super) fn register_picked_ssh_dir(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.state.ssh_picker.clone() else {
            return;
        };
        if picker.command.is_empty() || picker.path.is_empty() {
            return;
        }
        self.pending_ssh_workspace = true;
        self.dispatch(ChatAction::SshPickerPending, cx);
        self.transport.send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::RegisterSshWorkspace {
                command: picker.command,
                path: picker.path,
                name: None,
            },
        });
        cx.notify();
    }

    pub(super) fn open_github(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.github_login.is_none() {
            self.github_repo_after_login = true;
            if !self.github_login_started {
                self.github_login_started = true;
                self.transport.send(ClientMessage::WorkspaceAction {
                    action: WorkspaceActionPayload::StartGithubLogin,
                });
            }
            return;
        }
        self.open_github_clone(window, cx);
    }

    pub(super) fn open_github_clone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_github_repo_field(cx);
        window.focus(&self.github_input.focus_handle(cx), cx);
    }

    pub(super) fn show_github_repo_field(&mut self, cx: &mut Context<Self>) {
        self.github_input.update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::SetGithubRepos { repos: Vec::new() }, cx);
        self.dispatch(ChatAction::SetGithubCloneOpen { open: true }, cx);
        self.transport.send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::ListGithubRepos,
        });
    }

    pub(super) fn clone_listed_github_repo(&mut self, spec: String, cx: &mut Context<Self>) {
        self.pending_github_clone = true;
        self.transport.send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::CloneGithubWorkspace { spec },
        });
        self.github_input.update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::SetGithubRepos { repos: Vec::new() }, cx);
        self.dispatch(ChatAction::SetGithubCloneOpen { open: false }, cx);
    }

    pub(super) fn register_picked_dir(&mut self, cx: &mut Context<Self>) {
        let Some(dirs) = self.state.server_directories.clone() else {
            return;
        };
        if dirs.path.is_empty() {
            return;
        }
        self.transport.send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::RegisterWorkspace {
                path: dirs.path,
                name: None,
            },
        });
        self.dispatch(ChatAction::SetDirPickerOpen { open: false }, cx);
    }

    pub(super) fn edit_agents_md(&mut self, workspace_id: String, cx: &mut Context<Self>) {
        self.transport.send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::GetAgentsMd { workspace_id },
        });
        cx.notify();
    }

    pub(super) fn save_agents_md(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.state.agents_md.clone() else {
            return;
        };
        let content = self.agents_input.read(cx).text();
        self.transport.send(ClientMessage::WorkspaceAction {
            action: WorkspaceActionPayload::SaveAgentsMd {
                workspace_id: doc.workspace_id,
                content,
            },
        });
        self.dispatch(ChatAction::SetAgentsMdOpen { open: false }, cx);
    }

    pub(super) fn open_delete_all_confirm(&mut self, cx: &mut Context<Self>) {
        self.delete_confirm.update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::SetDeleteAllConfirm { confirm: true }, cx);
    }

    pub(super) fn close_delete_all_confirm(&mut self, cx: &mut Context<Self>) {
        self.delete_confirm.update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::SetDeleteAllConfirm { confirm: false }, cx);
    }

    pub(super) fn confirm_delete_all(&mut self, cx: &mut Context<Self>) {
        if !delete_all_armed(&self.delete_confirm.read(cx).text()) {
            return;
        }
        self.transport.send(ClientMessage::DeleteAllSessions {
            confirmation: Some("DELETE ALL".into()),
        });
        self.close_delete_all_confirm(cx);
    }

    pub(super) fn send_undo_turn(
        &mut self,
        turn_id: Option<String>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.state.active_session_id.clone() else {
            return;
        };
        if self.state.undo_pending {
            return;
        }
        self.dispatch(
            ChatAction::SetUndoPending {
                target: Some(crate::state::UndoRetryTarget::Turn {
                    turn_id: turn_id.clone(),
                }),
            },
            cx,
        );
        self.transport.send(ClientMessage::UndoTurn {
            session_id,
            turn_id,
            force,
        });
    }

    pub(super) fn send_redo_turn(
        &mut self,
        turn_id: Option<String>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.state.active_session_id.clone() else {
            return;
        };
        if self.state.undo_pending {
            return;
        }
        self.dispatch(
            ChatAction::SetUndoPending {
                target: Some(crate::state::UndoRetryTarget::RedoTurn {
                    turn_id: turn_id.clone(),
                }),
            },
            cx,
        );
        self.transport.send(ClientMessage::RedoTurn {
            session_id,
            turn_id,
            force,
        });
    }

    pub(super) fn send_undo_step(&mut self, step_id: i64, force: bool, cx: &mut Context<Self>) {
        let Some(session_id) = self.state.active_session_id.clone() else {
            return;
        };
        if self.state.undo_pending {
            return;
        }
        self.dispatch(
            ChatAction::SetUndoPending {
                target: Some(crate::state::UndoRetryTarget::Step { step_id }),
            },
            cx,
        );
        self.transport.send(ClientMessage::UndoStep {
            session_id,
            step_id,
            force,
        });
    }

    pub(super) fn send_undo_file(
        &mut self,
        turn_id: String,
        rel_path: String,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.state.active_session_id.clone() else {
            return;
        };
        if self.state.undo_pending {
            return;
        }
        self.dispatch(
            ChatAction::SetUndoPending {
                target: Some(crate::state::UndoRetryTarget::File {
                    turn_id: turn_id.clone(),
                    rel_path: rel_path.clone(),
                }),
            },
            cx,
        );
        self.transport.send(ClientMessage::UndoFile {
            session_id,
            turn_id,
            rel_path,
            force,
        });
    }

    pub(super) fn force_retry_undo_conflict(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.state.undo_conflict.clone() else {
            return;
        };
        match prompt.target {
            crate::state::UndoRetryTarget::Turn { turn_id } => {
                self.send_undo_turn(turn_id, true, cx)
            }
            crate::state::UndoRetryTarget::Step { step_id } => {
                self.send_undo_step(step_id, true, cx)
            }
            crate::state::UndoRetryTarget::File { turn_id, rel_path } => {
                self.send_undo_file(turn_id, rel_path, true, cx)
            }
            crate::state::UndoRetryTarget::RedoTurn { turn_id } => {
                self.send_redo_turn(turn_id, true, cx)
            }
        }
    }

    pub(super) fn toggle_undo_history_panel(&mut self, cx: &mut Context<Self>) {
        let next_open = !self.state.diff_open;
        if next_open {
            if !self.state.undo_history_open {
                self.dispatch(ChatAction::ToggleUndoHistory, cx);
            }
            if let Some(session_id) = self.state.active_session_id.clone() {
                self.transport
                    .send(ClientMessage::GetUndoHistory { session_id });
            }
        }
        self.dispatch(ChatAction::SetDiffOpen { open: next_open }, cx);
        // Fetch the working tree up front so switching the panel to it is
        // instant instead of a spinner.
        if next_open {
            self.request_workspace_diff(cx);
        }
    }
}

pub(super) fn archive_command(session_id: &str) -> ClientMessage {
    ClientMessage::WorkspaceAction {
        action: WorkspaceActionPayload::ArchiveSession {
            session_id: session_id.to_string(),
        },
    }
}

pub(super) fn unarchive_command(session_id: &str) -> ClientMessage {
    ClientMessage::WorkspaceAction {
        action: WorkspaceActionPayload::UnarchiveSession {
            session_id: session_id.to_string(),
        },
    }
}

#[cfg(test)]
mod archive_command_tests {
    use super::{archive_command, unarchive_command};
    use ri_sdk::protocol::{ClientMessage, WorkspaceActionPayload};

    #[test]
    fn archive_and_unarchive_name_only_their_session() {
        match archive_command("s-1") {
            ClientMessage::WorkspaceAction {
                action: WorkspaceActionPayload::ArchiveSession { session_id },
            } => assert_eq!(session_id, "s-1"),
            other => panic!("archive sent {other:?}"),
        }
        match unarchive_command("s-2") {
            ClientMessage::WorkspaceAction {
                action: WorkspaceActionPayload::UnarchiveSession { session_id },
            } => assert_eq!(session_id, "s-2"),
            other => panic!("unarchive sent {other:?}"),
        }
        assert!(matches!(
            archive_command("s-1"),
            ClientMessage::WorkspaceAction {
                action: WorkspaceActionPayload::ArchiveSession { .. }
            }
        ));
        assert!(matches!(
            unarchive_command("s-1"),
            ClientMessage::WorkspaceAction {
                action: WorkspaceActionPayload::UnarchiveSession { .. }
            }
        ));
    }
}

/// How long a `ListWorkspaceFiles` request is considered to have covered the
/// workspace: opening Files again within this window reuses it.
const FILES_FRESH_WINDOW: std::time::Duration = std::time::Duration::from_millis(2000);

/// Whether the last file-list request already covers `workspace_id`.
///
/// `now` is a parameter so the window is testable without sleeping.
fn files_request_is_fresh(
    last: Option<(&str, std::time::Instant)>,
    workspace_id: Option<&str>,
    now: std::time::Instant,
) -> bool {
    let (Some(workspace_id), Some((requested_for, at))) = (workspace_id, last) else {
        return false;
    };
    requested_for == workspace_id && now.saturating_duration_since(at) < FILES_FRESH_WINDOW
}

#[cfg(test)]
mod tests {
    use super::{FILES_FRESH_WINDOW, files_request_is_fresh};
    use std::time::Instant;

    #[test]
    fn a_click_reuses_a_file_list_requested_moments_ago_for_the_same_workspace() {
        let now = Instant::now();
        let just_now = now - std::time::Duration::from_millis(200);
        assert!(files_request_is_fresh(
            Some(("ws-a", just_now)),
            Some("ws-a"),
            now
        ));
        assert!(
            !files_request_is_fresh(Some(("ws-a", just_now)), Some("ws-b"), now),
            "another workspace has not been listed"
        );
        assert!(
            !files_request_is_fresh(Some(("ws-a", just_now)), None, now),
            "the general workspace lists nothing"
        );
        assert!(
            !files_request_is_fresh(None, Some("ws-a"), now),
            "nothing has been listed yet"
        );
    }

    #[test]
    fn a_click_after_the_window_asks_the_server_again() {
        let now = Instant::now();
        let stale = now - FILES_FRESH_WINDOW - std::time::Duration::from_millis(1);
        assert!(!files_request_is_fresh(
            Some(("ws-a", stale)),
            Some("ws-a"),
            now
        ));
    }
}

impl RiApp {
    /// ⌘⇧N starts the same flow as the menu's "New workspace…" row.
    pub(super) fn new_workspace_from_keys(&mut self, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::CloseMenus, cx);
        self.open_dir_picker(cx);
    }

    /// ⌘1–⌘9 take the badge in that slot.
    ///
    /// The keyboard gets both meanings a click has: a slot that is already the
    /// scope clears it, and any other slot scopes the column to it.
    pub(super) fn select_rail_slot(&mut self, slot: usize, cx: &mut Context<Self>) {
        let Some((id, _)) = self.state.rail_entries().get(slot).cloned() else {
            return;
        };
        let selected = self
            .state
            .active_workspace_id
            .as_deref()
            .is_some_and(|current| {
                crate::state::session_in_workspace(current, &id)
                    && crate::state::session_in_workspace(&id, current)
            });
        let action = if selected {
            ChatAction::SetActiveWorkspace { workspace_id: None }
        } else {
            ChatAction::ChooseWorkspace { workspace_id: id }
        };
        self.dispatch(action, cx);
    }
}
