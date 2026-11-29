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

    /// Toggle a disclosure row (reasoning, or a tool's output well).
    ///
    /// View state, so it does not go through the reducer: it is not part of the
    /// transcript and must not be persisted or synced to the server.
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

    /// Work logs start closed. The toggle compares against this so the first
    /// click opens the bar instead of recording a close on an already-closed log.
    pub(super) fn turn_auto_open(&self, _number: u32) -> bool {
        false
    }

    pub(super) fn toggle_theme(&mut self, _: &ToggleTheme, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::ToggleTheme, cx);
    }

    /// Steps the frost ladder. Reaches Off in three presses, so the reversible
    /// level is always close by.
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
            // Match Electron's onRequestSessions: refresh the list on open.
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
        self.refresh_files(cx);
    }

    pub(super) fn folder_workspace_id(&self) -> Option<String> {
        self.state
            .active_workspace_id
            .clone()
            .filter(|id| id != "general" && !id.is_empty())
    }

    pub(super) fn refresh_files(&mut self, cx: &mut Context<Self>) {
        if let Some(workspace_id) = self.folder_workspace_id() {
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

    /// Ask for the whole page. Ceilings, windows and resets move together, so
    /// one round trip answers both the first paint and every later edit.
    pub(super) fn refresh_limits(&mut self, cx: &mut Context<Self>) {
        self.transport.send(ClientMessage::GetLimits);
        // Credit is a separate query: the server has to ask the provider for it,
        // and a slow provider must not hold up the page.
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

    /// ctrl-r with the picker up: rescan the skill directories and report what
    /// changed, without closing the picker or losing the typed prompt.
    pub(super) fn refresh_skills_action(
        &mut self,
        _: &RefreshSkills,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_skills(cx);
    }

    /// Open the ceiling editor on one window, prefilled with what is stored so
    /// an edit starts from the current number rather than an empty field.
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
        // The point of opening the editor is typing in it, so the field takes
        // focus rather than the shell keeping it.
        window.focus(&self.limit_input.read(cx).focus_handle(cx), cx);
    }

    /// Store what is in the editor. An unparseable number stays in the field with
    /// the reason beside it, rather than being silently dropped.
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

    /// Drop the ceiling for the window being edited, which returns it to
    /// "counted, not metered".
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

    /// The checklist fold, from anywhere on the shell. The card's own button
    /// and this binding dispatch the same action, so there is one implementation.
    pub(super) fn toggle_checklist(
        &mut self,
        _: &ToggleChecklist,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(crate::state::ChatAction::ToggleExecutionChecklist, cx);
        cx.notify();
    }

    /// ⌘F. Focus goes to the dialog's field so a search starts with typing.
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

    /// Empty the session search. The field is the source of truth, so clearing
    /// state alone is undone by the next sync.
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

    /// A press away from a menu or popover. The same way out Escape is, from
    /// the other input device: the filter goes with the menu, so the next
    /// opening starts from every model, and every anchored surface closes.
    pub(super) fn dismiss_popovers(&mut self, cx: &mut Context<Self>) {
        // A dialog came from the surface behind it and sits over it: the press
        // that answers the dialog is the dialog's, and the menu it was opened
        // from is still there once it closes.
        if self.dialog_open() {
            return;
        }
        self.model_filter.update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::CloseMenus, cx);
    }

    /// Whether a confirmation, a picker or another whole-window dialog is up.
    /// Each of these is drawn over everything else and answers its own
    /// presses, so the app treats a press inside one as meant for it.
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
        // The editor is drawn over the picker, so Escape dismisses it first and
        // leaves the list underneath where it was.
        if self.skill_editor.is_some() {
            self.close_skill_editor(cx);
            return;
        }
        // A menu opened from the composer is over the transcript, so it is the
        // next thing Escape takes. The filter goes with it: reopening the menu
        // starts from every model.
        if self.state.model_menu_open
            || self.state.thinking_menu_open
            || self.state.header_menu_open
            || self.state.access_menu_open
        {
            self.dismiss_popovers(cx);
            return;
        }
        // Escape closes the picker next; the draft that named it stays, and
        // the next keystroke opens it again with a fresh filter.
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
        // The confirmation is over everything else, so it is what Escape takes
        // first; the row menu it came from is next.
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
        // The jump-to-latest pill is the last thing Escape takes: it is a
        // position hint, not a surface. Dismissing it leaves the reader exactly
        // where they were reading, and the next return to the tail offers it
        // again.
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

    /// Open a session's `⋯` menu, or close the one that is open.
    ///
    /// One menu at a time: the drawer draws the menu inside the row it belongs
    /// to, so a second open menu would overlap the first.
    pub(super) fn toggle_session_menu(&mut self, session_id: String, cx: &mut Context<Self>) {
        let next = if self.state.session_menu.as_deref() == Some(session_id.as_str()) {
            None
        } else {
            Some(session_id)
        };
        self.dispatch(ChatAction::SetSessionMenu { session_id: next }, cx);
    }

    /// Ask before ending a session. The menu's Delete item calls this, never
    /// `delete_session`: a transcript cannot be recovered once it is gone.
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
        // The confirmation asked for this, so it closes with the answer —
        // and so does the row menu it was asked from.
        self.dispatch(ChatAction::DismissDeleteSession, cx);
        self.dispatch(ChatAction::SetSessionMenu { session_id: None }, cx);
        // Deleting ends the session, so the browser it was holding is released
        // now rather than waiting for the list to come back without it.
        self.browser.release(&session_id);
        self.transport.send(ClientMessage::DeleteSession {
            session_id,
            confirmed: true,
        });
        cx.notify();
    }

    /// Archive one session. The session leaves the active list once the server
    /// broadcasts the refreshed `SessionsList`.
    pub(super) fn archive_session(&mut self, session_id: String, cx: &mut Context<Self>) {
        self.transport.send(archive_command(&session_id));
        // The menu this came from has done its job.
        self.dispatch(ChatAction::SetSessionMenu { session_id: None }, cx);
        cx.notify();
    }

    /// Return one archived session to the active list.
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

    /// Open the SSH workspace modal at step one, where the command goes.
    pub(super) fn open_ssh_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ssh_command_input
            .update(cx, |input, cx| input.clear(cx));
        self.dispatch(ChatAction::SetSshPickerOpen { open: true }, cx);
        window.focus(&self.ssh_command_input.focus_handle(cx), cx);
    }

    /// Step one: hand the command to the server, which parses it, runs `ssh`
    /// and answers with the remote home directory and its first listing.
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

    /// Step two: list another folder on the machine the command reaches.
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

    /// Step two: register the folder currently listed as a workspace.
    pub(super) fn register_picked_ssh_dir(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.state.ssh_picker.clone() else {
            return;
        };
        if picker.command.is_empty() || picker.path.is_empty() {
            return;
        }
        // The modal stays open until the server answers: a refused folder has
        // to come back with its reason instead of disappearing with the modal.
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
        // Electron only enables Delete All once the user types DELETE ALL;
        // the server enforces the same confirmation string.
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
    }
}

/// The exact command that archives `session_id`. Kept pure so the wire shape is
/// testable without a GPUI context.
pub(super) fn archive_command(session_id: &str) -> ClientMessage {
    ClientMessage::WorkspaceAction {
        action: WorkspaceActionPayload::ArchiveSession {
            session_id: session_id.to_string(),
        },
    }
}

/// The exact command that unarchives `session_id`.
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

    /// R5: each control sends exactly one archive/unarchive command naming its
    /// own session, wrapped in a `WorkspaceAction` like every workspace change.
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
        // The same id must not produce the same verb for both controls.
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
