use super::*;
use crate::platform::browser::embedded::Intercept;

fn coalesce_transport_event(batch: &mut Vec<TransportEvent>, next: TransportEvent) {
    if let (Some(TransportEvent::Message(prev)), TransportEvent::Message(curr)) =
        (batch.last_mut(), &next)
    {
        match (prev.as_mut(), curr.as_ref()) {
            (
                ServerMessage::MessageChunk {
                    content: prev_content,
                    reasoning: prev_reasoning,
                    session_id: prev_sid,
                },
                ServerMessage::MessageChunk {
                    content: curr_content,
                    reasoning: curr_reasoning,
                    session_id: curr_sid,
                },
            ) if prev_sid == curr_sid => {
                if !curr_content.is_empty() {
                    prev_content.push_str(curr_content);
                }
                if let Some(r) = curr_reasoning.as_deref()
                    && !r.is_empty()
                {
                    prev_reasoning.get_or_insert_with(String::new).push_str(r);
                }
                return;
            }
            (
                ServerMessage::ToolTextDelta {
                    call_id: prev_call,
                    name: prev_name,
                    text: prev_text,
                    session_id: prev_sid,
                },
                ServerMessage::ToolTextDelta {
                    call_id: curr_call,
                    name: curr_name,
                    text: curr_text,
                    session_id: curr_sid,
                },
            ) if prev_call == curr_call && prev_name == curr_name && prev_sid == curr_sid => {
                prev_text.push_str(curr_text);
                return;
            }
            _ => {}
        }
    }
    batch.push(next);
}

impl RiApp {
    pub(super) fn pump_events(&self, cx: &mut Context<Self>) {
        let events = self.transport.events.clone();
        cx.spawn(async move |this, cx| {
            // Drain ready events in bounded batches and coalesce adjacent
            // token/tool deltas so bursts update state and repaint once.
            let mut batch: Vec<TransportEvent> = Vec::with_capacity(16);
            while let Ok(first) = events.recv().await {
                batch.clear();
                batch.push(first);
                for _ in 0..63 {
                    match events.try_recv() {
                        Ok(ev) => coalesce_transport_event(&mut batch, ev),
                        Err(_) => break,
                    }
                }
                let ok = this.update(cx, |app, cx| {
                    for event in batch.drain(..) {
                        app.on_transport(event, cx);
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn on_transport(&mut self, event: TransportEvent, cx: &mut Context<Self>) {
        match event {
            TransportEvent::Status(status) => {
                if status != ConnectionStatus::Connected {
                    self.browser.disconnect();
                }
                self.dispatch(ChatAction::SetStatus { status }, cx);
                if status == ConnectionStatus::Connected {
                    self.state.connection_error = None;
                    if self.session_bootstrapped
                        && !self.has_pending_new_session()
                        && let Some(session_id) = self.state.active_session_id.clone()
                    {
                        self.transport.send(ClientMessage::AttachSession {
                            session_id: Some(session_id),
                        });
                    }
                    self.transport.send(ClientMessage::GetSessions);
                    self.transport.send(ClientMessage::GetModels);
                    self.transport.send(ClientMessage::GetProviders);
                    self.transport.send(ClientMessage::GetServerConfig);
                    self.transport.send(ClientMessage::GetNetPosture);
                    self.transport.send(ClientMessage::GetCageSettings);
                    // The composer's limit ring is on screen from the first
                    // frame, so its number is fetched with the rest of the shell
                    // rather than when the Limits page is opened.
                    self.transport.send(ClientMessage::GetLimits);
                    self.transport.send(ClientMessage::WorkspaceAction {
                        action: WorkspaceActionPayload::ListWorkspaces,
                    });
                }
            }
            TransportEvent::Message(msg) => {
                let msg = *msg;
                let known = self
                    .state
                    .sessions
                    .iter()
                    .map(|s| s.session_id.as_str())
                    .chain(self.state.active_session_id.as_deref());
                match self.browser.receive(&msg, known) {
                    Intercept::NotBrowser => {}
                    handed => {
                        // Replies are owed for every accepted or rejected request.
                        self.poll_browser(cx);
                        if let Intercept::Driving { session, page } = handed {
                            self.show_browser_page(&session, page, cx);
                        }
                        cx.notify();
                        return;
                    }
                }
                self.provider_panel
                    .update(cx, |panel, cx| panel.receive(&msg, cx));
                let known_before_auth = self.state.session_states.contains_key(match &msg {
                    ServerMessage::Authenticated { session_id, .. } => session_id.as_str(),
                    _ => "",
                });
                let actions = handle_server_message(&msg, &mut self.accumulators, &self.state);
                for action in actions {
                    self.dispatch(action, cx);
                }
                match &msg {
                    ServerMessage::Authenticated {
                        session_id,
                        history_replay_expected,
                        ..
                    } => {
                        let opens = authenticated_opens_session(
                            session_id,
                            *history_replay_expected,
                            self.pending_new_session
                                .as_ref()
                                .map(|pending| &pending.known_sessions),
                            self.state.active_session_id.as_deref(),
                            known_before_auth,
                        );
                        if opens
                            || self.state.active_session_id.as_deref() == Some(session_id.as_str())
                        {
                            self.transport.send(ClientMessage::GetNetPosture);
                            self.transport.send(ClientMessage::GetCageSettings);
                        }
                        if opens {
                            self.pending_new_session = None;
                            self.dispatch(
                                ChatAction::SetActiveSession {
                                    session_id: session_id.clone(),
                                },
                                cx,
                            );
                            // A level picked while no session was on screen was
                            // held back for the session about to arrive; this is
                            // it, and the change is addressed by its id.
                            if let Some(level) = self.state.pending_thinking_level {
                                self.transport
                                    .send(ClientMessage::SetThinkingLevel { level });
                                self.dispatch(
                                    ChatAction::ThinkingLevelChanged {
                                        session_id: session_id.clone(),
                                        level,
                                    },
                                    cx,
                                );
                                self.dispatch(
                                    ChatAction::SetPendingThinkingLevel { level: None },
                                    cx,
                                );
                            }
                            let mut first = true;
                            while let Some(prompt) = self.pending_prompts.pop_front() {
                                let mode = if first {
                                    first = false;
                                    PromptMode::Steer
                                } else {
                                    PromptMode::FollowUp
                                };
                                self.send_content(prompt, mode, cx);
                            }
                        }
                    }
                    ServerMessage::WorkspaceSnapshot { workspace } => {
                        if self.pending_ssh_workspace {
                            self.pending_ssh_workspace = false;
                            self.dispatch(ChatAction::SetSshPickerOpen { open: false }, cx);
                            self.dispatch(
                                ChatAction::SetZedNotice {
                                    notice: Some(format!(
                                        "Added {} at {} over SSH",
                                        workspace.name, workspace.root_dir
                                    )),
                                },
                                cx,
                            );
                        }
                        if self.pending_github_clone {
                            self.pending_github_clone = false;
                            self.dispatch(
                                ChatAction::SetPage {
                                    page: AppPage::Files,
                                },
                                cx,
                            );
                            self.refresh_files(cx);
                        }
                    }
                    ServerMessage::WorkspaceFilesUpdated { workspace_id } => {
                        self.transport.send(ClientMessage::WorkspaceFileAction {
                            action: WorkspaceFileActionPayload::ListWorkspaceFiles {
                                workspace_id: workspace_id.clone(),
                                path: None,
                            },
                        });
                    }
                    ServerMessage::UndoResult { result, .. } => {
                        if result.ok && self.state.page == AppPage::Files {
                            self.refresh_files(cx);
                        }
                    }
                    ServerMessage::SessionInWorkspaceCreationFailed { message, .. } => {
                        if self.pending_new_session.take().is_some() {
                            if let Some(restored) = self.pending_prompts.pop_front() {
                                let remaining: Vec<String> =
                                    self.pending_prompts.drain(..).collect();
                                let combined = if remaining.is_empty() {
                                    restored
                                } else {
                                    let mut parts = Vec::with_capacity(remaining.len() + 1);
                                    parts.push(restored);
                                    parts.extend(remaining);
                                    parts.join("\n\n")
                                };
                                if self.composer.read(cx).text().trim().is_empty() {
                                    self.composer
                                        .update(cx, |input, cx| input.set_text(combined, cx));
                                }
                            }
                            if self.state.active_session_id.is_none() {
                                self.dispatch(
                                    ChatAction::SetZedNotice {
                                        notice: Some(message.clone()),
                                    },
                                    cx,
                                );
                            }
                        }
                    }
                    ServerMessage::SshOperationFailed { .. } => {
                        // A refused registration leaves the modal open, so the
                        // reason is already in front of the person.
                        self.pending_ssh_workspace = false;
                    }
                    ServerMessage::GithubOperationFailed { message, .. } => {
                        if self.github_login_started {
                            self.github_login_started = false;
                            self.github_repo_after_login = false;
                        }
                        self.pending_github_clone = false;
                        let _ = message;
                    }
                    ServerMessage::Error { .. } => {}
                    ServerMessage::GithubLogin {
                        verification_uri, ..
                    } => {
                        cx.open_url(verification_uri);
                    }
                    ServerMessage::GithubAccount { .. } => {
                        self.github_login_started = false;
                        if self.github_repo_after_login {
                            self.github_repo_after_login = false;
                            self.show_github_repo_field(cx);
                        }
                    }
                    ServerMessage::SessionsList { sessions } => {
                        // A session that ends is what releases the browser it
                        // was holding; the refreshed list is where that becomes
                        // visible, whichever client deleted it.
                        self.release_ended_browser(sessions);
                        match session_list_outcome(
                            sessions,
                            self.state.active_session_id.as_deref(),
                            self.has_pending_new_session(),
                            self.session_bootstrapped,
                        ) {
                            SessionListOutcome::Attach(session_id) => {
                                self.dispatch(
                                    ChatAction::SetActiveSession {
                                        session_id: session_id.clone(),
                                    },
                                    cx,
                                );
                                self.transport.send(ClientMessage::AttachSession {
                                    session_id: Some(session_id),
                                });
                            }
                            SessionListOutcome::Create => self.start_new_session(),
                            SessionListOutcome::Nothing => {}
                        }
                        self.session_bootstrapped = true;
                    }
                    _ => {}
                }
            }
            TransportEvent::Error(message) => {
                self.state.connection_error = Some(message.clone());
                cx.notify();
                if let Some(sid) = self.state.active_session_id.clone() {
                    self.dispatch(
                        ChatAction::Error {
                            session_id: sid,
                            message,
                        },
                        cx,
                    );
                }
            }
        }
    }

    pub(super) fn poll_browser(&mut self, cx: &mut Context<Self>) {
        for reply in self.browser.poll() {
            self.transport.send(reply);
        }
        for (session_id, location) in self.browser.take_locations() {
            let shown = self
                .state
                .session_states
                .get(&session_id)
                .and_then(|s| s.browser_panel.as_ref())
                .is_some();
            if shown {
                self.dispatch(
                    ChatAction::BrowserNavigate {
                        session_id,
                        url: location.url,
                    },
                    cx,
                );
            }
        }
    }

    /// Destroy only browsers whose sessions have been removed.
    /// Archived sessions are still listed, so only a session the list no longer
    /// carries counts as ended.
    fn release_ended_browser(&self, sessions: &[SessionSummaryData]) {
        self.browser.retain_sessions(
            &sessions
                .iter()
                .map(|session| session.session_id.clone())
                .collect::<Vec<_>>(),
        );
    }

    /// Show the page an accepted command drives in its own session's pane. The
    /// agent opens the panel itself: a page it was told it may drive has to
    /// exist, so an artifact or PDF covering that pane gives way to it, and
    /// `page` is the URL the host accepted when the command navigated.
    ///
    /// Background commands update only their target session's panel state;
    /// they never change the active session or its visible browser.
    fn show_browser_page(&mut self, session: &str, page: Option<String>, cx: &mut Context<Self>) {
        let session_id = session.to_owned();
        if self
            .state
            .session_states
            .get(session)
            .is_some_and(|session| session.browser_shown())
        {
            if let Some(url) = page {
                // Keep the address bar and canvas on the page the host
                // accepted, not the one the reader had typed.
                self.dispatch(ChatAction::BrowserNavigate { session_id, url }, cx);
            }
            return;
        }
        self.dispatch(
            ChatAction::BrowserOpen {
                session_id,
                url: page.unwrap_or_else(|| "about:blank".to_owned()),
                title: "Agent browser".to_owned(),
            },
            cx,
        );
    }

    pub(super) fn dispatch(&mut self, action: ChatAction, cx: &mut Context<Self>) {
        // Informational toasts expire; errors stay until dismissed, because a
        // failure the reader did not see is a failure they will meet again.
        let expiring_toast = match &action {
            ChatAction::PushToast { tone, .. } if *tone != ToastTone::Error => Some(8),
            ChatAction::SetZedNotice { notice: Some(_) } => Some(8),
            _ => None,
        };
        // Same shape as the notice: the flash is state, and a timer clears it so
        // a copy on one block never leaves another block looking freshly copied.
        let clear_copied = matches!(&action, ChatAction::SetCopiedCode { id: Some(_) });
        // `Saved just now` is a sentence about a moment. A timer takes it down,
        // so it cannot still be claiming that an hour later.
        let clear_settings_saved = matches!(&action, ChatAction::SettingsSaved);
        // Decided before the reducer settles the turn, which is what clears
        // `is_processing`.
        let ping = crate::state::turn_wants_reader(&action, &self.state);
        let cage_settings = match &action {
            ChatAction::CageSettingsLoaded { settings } => Some(settings.clone()),
            _ => None,
        };
        let refresh_cage_inputs = matches!(
            &action,
            ChatAction::SetSettingsSection {
                section: SettingsSection::Development
            }
        );
        self.state = apply_action(std::mem::take(&mut self.state), action);
        if let Some(settings) = cage_settings {
            self.fill_cage_inputs(&settings, cx);
        } else if refresh_cage_inputs {
            // A draft the reader has not saved survives a section switch:
            // refilling from the server's copy would silently discard it.
            let draft = self.settings_draft(cx);
            if draft
                .dirty_in(crate::state::SettingsSection::Development)
                .is_empty()
            {
                let settings = self.state.cage_policy.clone();
                self.fill_cage_inputs(&settings, cx);
            }
        }
        if let Some(seconds) = expiring_toast {
            // The newest toast is the one this dispatch added.
            let id = self
                .state
                .toasts
                .last()
                .map(|toast| toast.id.clone())
                .unwrap_or_default();
            if !id.is_empty() {
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(seconds))
                        .await;
                    this.update(cx, |app, cx| {
                        app.dispatch(ChatAction::DismissToast { id }, cx);
                    })
                    .ok();
                })
                .detach();
            }
        }
        if clear_settings_saved {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(4))
                    .await;
                this.update(cx, |app, cx| {
                    app.dispatch(ChatAction::ClearSettingsSaved, cx);
                })
                .ok();
            })
            .detach();
        }
        if clear_copied {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1500))
                    .await;
                this.update(cx, |app, cx| {
                    app.dispatch(ChatAction::SetCopiedCode { id: None }, cx);
                })
                .ok();
            })
            .detach();
        }
        if ping {
            crate::platform::notify::ping();
        }
        let theme = Theme::get(self.state.theme);
        let placeholder = if self.state.status == ConnectionStatus::Connected {
            "Ask about this workspace…"
        } else {
            "Connecting..."
        };
        self.provider_panel
            .update(cx, |panel, cx| panel.set_theme(theme, cx));
        self.composer.update(cx, |input, cx| {
            input.set_theme(theme);
            input.set_placeholder(placeholder, cx);
        });
        for input in [
            &self.search,
            &self.model_filter,
            &self.file_search,
            &self.browser_address,
            &self.delete_confirm,
            &self.backend_input,
            &self.token_input,
            &self.serper_key_input,
            &self.agents_input,
            &self.skill_name_input,
            &self.skill_description_input,
            &self.skill_body_input,
            &self.github_input,
            &self.ssh_command_input,
            &self.cage_idle_timeout_input,
            &self.access_rule_path_input,
        ] {
            input.update(cx, |input, _| input.set_theme(theme));
        }
        cx.notify();
    }

    pub(super) fn sync_inputs(&mut self, cx: &mut Context<Self>) {
        {
            let query = self.search.read(cx).text_ref();
            if query != self.state.session_query {
                self.state.session_query.clear();
                self.state.session_query.push_str(query);
            }
        }
        {
            let file_query = self.file_search.read(cx).text_ref();
            if file_query != self.state.file_query {
                self.state.file_query.clear();
                self.state.file_query.push_str(file_query);
            }
        }
        let (paths, image) = self.composer.update(cx, |input, _| {
            (
                std::mem::take(&mut input.pending_paths),
                input.pending_image.take(),
            )
        });
        if !paths.is_empty() {
            self.ingest_paths(paths, cx);
        }
        if let Some((name, bytes)) = image {
            self.ingest_bytes(name, bytes, cx);
        }
    }
}

#[cfg(test)]
mod coalesce_tests {
    use super::*;

    fn chunk(sid: &str, content: &str, reasoning: Option<&str>) -> TransportEvent {
        TransportEvent::Message(Box::new(ServerMessage::MessageChunk {
            content: content.to_string(),
            reasoning: reasoning.map(ToString::to_string),
            session_id: sid.to_string(),
        }))
    }

    fn tool_delta(sid: &str, call_id: &str, name: &str, text: &str) -> TransportEvent {
        TransportEvent::Message(Box::new(ServerMessage::ToolTextDelta {
            call_id: call_id.to_string(),
            name: name.to_string(),
            text: text.to_string(),
            session_id: sid.to_string(),
        }))
    }

    #[test]
    fn coalesces_adjacent_chunks_and_tool_deltas_within_same_session() {
        let mut batch = Vec::new();
        coalesce_transport_event(&mut batch, chunk("s1", "hello ", Some("think ")));
        coalesce_transport_event(&mut batch, chunk("s1", "world", Some("more")));
        coalesce_transport_event(&mut batch, chunk("s2", "other", None));
        coalesce_transport_event(&mut batch, tool_delta("s1", "c1", "bash", "line1\n"));
        coalesce_transport_event(&mut batch, tool_delta("s1", "c1", "bash", "line2\n"));
        coalesce_transport_event(&mut batch, tool_delta("s1", "c2", "bash", "other\n"));

        assert_eq!(batch.len(), 4);
        match &batch[0] {
            TransportEvent::Message(msg) => match msg.as_ref() {
                ServerMessage::MessageChunk {
                    content,
                    reasoning,
                    session_id,
                } => {
                    assert_eq!(content, "hello world");
                    assert_eq!(reasoning.as_deref(), Some("think more"));
                    assert_eq!(session_id, "s1");
                }
                other => panic!("unexpected: {other:?}"),
            },
            _ => panic!("expected message"),
        }
        match &batch[2] {
            TransportEvent::Message(msg) => match msg.as_ref() {
                ServerMessage::ToolTextDelta { text, call_id, .. } => {
                    assert_eq!(call_id, "c1");
                    assert_eq!(text, "line1\nline2\n");
                }
                other => panic!("unexpected: {other:?}"),
            },
            _ => panic!("expected message"),
        }
    }
}

