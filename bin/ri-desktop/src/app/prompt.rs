use super::*;

/// What asked to submit. Enter and the button disagree while a run is going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PromptTrigger {
    Enter,
    Tab,
    Button,
}

/// The composer action for one trigger. Delete All steals Enter. Tab does
/// nothing unless the composer itself is focused.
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
        // The primary button queues a follow-up while a run is going.
        // Enter still steers.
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
        // While the model menu is up, Enter picks its highlighted row rather
        // than sending the draft behind it.
        if self.open_highlighted_model(cx) {
            return;
        }
        // While the search dialog is up, Enter opens its highlighted row rather
        // than sending the draft behind it.
        if self.open_highlighted_search_hit(cx) {
            return;
        }
        let draft = self.composer.read(cx).text();
        // While the picker is up, Enter chooses the highlighted skill instead
        // of sending the command text to the model.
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
        // While the search dialog is up, Enter opens its highlighted row rather
        // than sending the draft behind it.
        if self.open_highlighted_search_hit(cx) {
            return;
        }
        // Tab queues a follow-up; an open menu has nothing for it to queue.
        if self.state.model_menu_open {
            return;
        }
        let draft = self.composer.read(cx).text();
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

    /// Ask the server for a new session in the active workspace. The reply's
    /// `Authenticated` adopts it as the active session, because this sets
    /// `pending_new_session`.
    pub(super) fn start_new_session(&mut self) {
        let workspace = self.state.active_workspace_id.clone();
        self.start_new_session_in(workspace);
    }

    /// Create a session in an explicit workspace (`None` or `"general"` means the
    /// general workspace).
    ///
    /// Every path that creates a session must come through here. Adoption happens
    /// in the `Authenticated` arm, which only switches when `pending_new_session`
    /// is set or no session is active — so sending `new_session` directly would
    /// create a session server-side and leave the user looking at the old one.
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
        // The staged skill is spent here: the message carries its instructions
        // once, and the chip is gone whether or not the send goes through.
        let content = self.take_selected_skill(&content, cx);
        if content.trim().is_empty() {
            return;
        }
        self.composer.update(cx, |input, cx| input.clear(cx));
        // If a new session is in flight, hold the prompt for that incoming
        // session instead of diverting it into the previously active session.
        if self.state.active_session_id.is_some() && !self.has_pending_new_session() {
            self.send_content(content, mode, cx);
        } else {
            self.pending_prompts.push_back(content);
            // Eager creation at startup normally means a session already exists.
            // If the prompt lands before that completes, do not ask for a second
            // session; the first one is still coming and will carry this prompt.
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

    /// Promote one qued prompt out of the queue. The prompt leaves the queue
    /// immediately and is sent as a `Steer`, so the server injects it into the
    /// in-flight interaction instead of waiting for the current turn to settle.
    /// An id that is no longer qued is a no-op.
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

    /// Ask for a failed tool call again. The server has no replay message, so
    /// this is a prompt that names the call and its arguments and lets the model
    /// issue it as a new step. The failed row keeps its output and its timing,
    /// and nothing is retried without the reader asking.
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
