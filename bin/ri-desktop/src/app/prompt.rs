use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PromptTrigger {
    Enter,
    Tab,
    Button,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PromptDecision {
    ConfirmDeleteAll,
    Ignore,
    Submit(PromptMode),
}

pub(super) fn decide_prompt(
    trigger: PromptTrigger,
    processing: bool,
    composer_focused: bool,
    delete_all_confirm: bool,
) -> PromptDecision {
    match trigger {
        PromptTrigger::Enter => {
            if delete_all_confirm {
                PromptDecision::ConfirmDeleteAll
            } else {
                PromptDecision::Submit(PromptMode::Steer)
            }
        }
        PromptTrigger::Tab => {
            if !composer_focused || delete_all_confirm {
                PromptDecision::Ignore
            } else {
                PromptDecision::Submit(PromptMode::FollowUp)
            }
        }
        PromptTrigger::Button => PromptDecision::Submit(if processing {
            PromptMode::FollowUp
        } else {
            PromptMode::Steer
        }),
    }
}

impl RiApp {
    pub(super) fn send_prompt(
        &mut self,
        _: &SendPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_highlighted_model(cx) {
            return;
        }
        if self.open_highlighted_search_hit(cx) {
            return;
        }
        let draft = self.composer.read(cx).text();
        if self.accept_mention_if_open(cx) {
            return;
        }
        if self.state.skill_palette.query(&draft).is_some() {
            self.accept_skill_selection(&draft, window, cx);
            return;
        }
        let processing = self
            .state
            .current_session()
            .is_some_and(|session| session.is_processing);
        match decide_prompt(
            PromptTrigger::Enter,
            processing,
            true,
            self.state.delete_all_confirm,
        ) {
            PromptDecision::ConfirmDeleteAll => self.confirm_delete_all(cx),
            PromptDecision::Ignore => {}
            PromptDecision::Submit(mode) => {
                self.submit_prompt(draft, mode, cx);
            }
        }
    }

    pub(super) fn queue_follow_up(
        &mut self,
        _: &QueueFollowUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_highlighted_search_hit(cx) {
            return;
        }
        if self.state.model_menu_open {
            return;
        }
        let draft = self.composer.read(cx).text();
        if self.accept_mention_if_open(cx) {
            return;
        }
        if self.state.skill_palette.query(&draft).is_some() {
            self.accept_skill_selection(&draft, window, cx);
            return;
        }
        let processing = self
            .state
            .current_session()
            .is_some_and(|session| session.is_processing);
        let focused = self.composer.read(cx).focus_handle(cx).is_focused(window);
        match decide_prompt(
            PromptTrigger::Tab,
            processing,
            focused,
            self.state.delete_all_confirm,
        ) {
            PromptDecision::ConfirmDeleteAll | PromptDecision::Ignore => {}
            PromptDecision::Submit(mode) => {
                self.submit_prompt(draft, mode, cx);
            }
        }
    }

    pub(super) fn click_send(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = self.composer.read(cx).text();
        if self.accept_mention_if_open(cx) {
            return;
        }
        if self.state.skill_palette.query(&draft).is_some() {
            self.accept_skill_selection(&draft, window, cx);
            return;
        }
        let processing = self
            .state
            .current_session()
            .is_some_and(|session| session.is_processing);
        let PromptDecision::Submit(mode) = decide_prompt(
            PromptTrigger::Button,
            processing,
            true,
            self.state.delete_all_confirm,
        ) else {
            return;
        };
        self.submit_prompt(draft, mode, cx);
    }

    pub(super) fn click_stop(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.interrupt(&Interrupt, window, cx);
    }

    pub(super) fn start_new_session(&mut self) {
        let workspace = self.state.active_workspace_id.clone();
        self.start_new_session_in(workspace);
    }

    pub(super) fn start_new_session_in(&mut self, workspace_id: Option<String>) {
        self.begin_pending_new_session();
        if let Some(ws) = workspace_id.filter(|id| id != "general") {
            self.transport
                .send(ClientMessage::NewSessionInWorkspace { workspace_id: ws });
        } else {
            self.transport.send(ClientMessage::NewSession);
        }
    }

    pub(super) fn submit_prompt(
        &mut self,
        content: String,
        mode: PromptMode,
        cx: &mut Context<Self>,
    ) {
        let content = self.take_selected_skill(&content, cx);
        if content.trim().is_empty() {
            return;
        }
        self.composer.update(cx, |input, cx| input.clear(cx));
        if self.state.active_session_id.is_some() && !self.has_pending_new_session() {
            self.send_content(content, mode, cx);
        } else {
            self.pending_prompts.push_back(content);
            if !self.has_pending_new_session() {
                self.start_new_session();
            }
            self.dispatch(
                ChatAction::SetPage {
                    page: AppPage::Chat,
                },
                cx,
            );
        }
    }

    pub(super) fn ster_qued(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(session_id) = self.state.active_session_id.clone() else {
            return;
        };
        let content = self
            .state
            .session_states
            .get(&session_id)
            .and_then(|session| {
                session
                    .queued_prompts
                    .iter()
                    .find(|prompt| prompt.id == id)
                    .map(|prompt| prompt.content.clone())
            });
        let Some(content) = content else {
            return;
        };
        self.dispatch(
            ChatAction::SterQueued {
                session_id: session_id.clone(),
                id,
            },
            cx,
        );
        self.transport.send(ClientMessage::Prompt {
            content,
            session_id: Some(session_id),
            attachments: None,
            mode: PromptMode::Steer,
        });
    }

    pub(super) fn retry_tool(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(message) = self
            .state
            .current_session()
            .and_then(|session| session.messages.iter().find(|m| m.id == id))
            .cloned()
        else {
            return;
        };
        let tool = message
            .tool_name
            .clone()
            .unwrap_or_else(|| "tool".to_string());
        let args = message.tool_args.clone().unwrap_or_default();
        let prompt = if args.trim().is_empty() {
            format!("The {tool} call failed. Run it again with the same arguments.")
        } else {
            format!("The {tool} call failed. Run it again with the same arguments: {args}")
        };
        self.send_content(prompt, PromptMode::Steer, cx);
    }

    pub(super) fn send_content(
        &mut self,
        content: String,
        mode: PromptMode,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.state.active_session_id.clone() else {
            return;
        };
        if let Some(sess) = self.state.session_states.get(&session_id)
            && sess.pending_edit_index >= 0
        {
            let index = sess.pending_edit_index as usize;
            let entry_id = sess.messages.get(index).and_then(|m| m.entry_id.clone());
            self.transport.send(ClientMessage::EditMessage {
                entry_id,
                entry_index: index,
                new_content: content.clone(),
                annotations: None,
            });
            self.dispatch(ChatAction::ClearPendingEdit { session_id }, cx);
            return;
        }
        let content_blocks = image_content_blocks(&content, &self.state.pending_attachments);
        self.dispatch(
            ChatAction::SendMessage {
                session_id: session_id.clone(),
                content: content.clone(),
                mode: Some(mode.clone()),
                artifact_chip: None,
                content_blocks,
            },
            cx,
        );
        let attachments: Option<Vec<AttachmentSpec>> = if self.state.pending_attachments.is_empty()
        {
            None
        } else {
            Some(
                self.state
                    .pending_attachments
                    .iter()
                    .map(|(name, path)| AttachmentSpec {
                        name: name.clone(),
                        path: path.clone(),
                    })
                    .collect(),
            )
        };
        self.dispatch(ChatAction::ClearAttachments, cx);
        self.dispatch(ChatAction::SetAttachError { message: None }, cx);
        self.transport.send(ClientMessage::Prompt {
            content,
            session_id: Some(session_id),
            attachments,
            mode,
        });
    }
}
