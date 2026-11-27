use super::*;

impl RiApp {
    pub(super) fn scroll_page_up(
        &mut self,
        _: &ScrollPageUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scroll_transcript(ChatScroll::PageUp, cx);
    }

    pub(super) fn scroll_page_down(
        &mut self,
        _: &ScrollPageDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scroll_transcript(ChatScroll::PageDown, cx);
    }

    pub(super) fn scroll_to_top(
        &mut self,
        _: &ScrollToTop,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scroll_transcript(ChatScroll::Top, cx);
    }

    pub(super) fn scroll_to_bottom(
        &mut self,
        _: &ScrollToBottom,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scroll_transcript(ChatScroll::End, cx);
    }

    /// Page Up and Page Down move by almost one viewport. Home jumps to the
    /// first message. End returns to the tail and follows new output again.
    pub(super) fn scroll_transcript(&mut self, which: ChatScroll, cx: &mut Context<Self>) {
        let viewport_h = f32::from(self.transcript.viewport_bounds().size.height);
        match which {
            ChatScroll::PageUp => {
                self.transcript.scroll_by(px(page_delta(viewport_h, true)));
            }
            ChatScroll::PageDown => {
                self.transcript.scroll_by(px(page_delta(viewport_h, false)));
            }
            ChatScroll::Top => {
                self.transcript.scroll_to(ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.),
                });
            }
            ChatScroll::End => {
                self.transcript.set_follow_mode(FollowMode::Tail);
            }
        }
        cx.notify();
    }

    pub(super) fn copy_transcript(
        &mut self,
        _: &CopyTranscript,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self.prose.read(cx).selected_text() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    pub(super) fn paste_to_composer(
        &mut self,
        _: &PasteToComposer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer
            .update(cx, |input, cx| input.paste_clipboard(window, cx));
    }

    /// Copy one fenced block, and light its own button rather than the whole
    /// transcript's. The notice still fires, so the copy is announced once.
    pub(super) fn copy_code(&mut self, block: String, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.dispatch(ChatAction::SetCopiedCode { id: Some(block) }, cx);
        self.dispatch(
            ChatAction::PushToast {
                tone: ToastTone::Success,
                message: "Copied".into(),
            },
            cx,
        );
    }

    pub(super) fn copy_text(&mut self, content: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(content));
        self.dispatch(
            ChatAction::PushToast {
                tone: ToastTone::Success,
                message: "Copied".into(),
            },
            cx,
        );
    }

    pub(super) fn fork_from(&mut self, entry_id: String, cx: &mut Context<Self>) {
        self.transport.send(ClientMessage::Fork { entry_id });
        cx.notify();
    }

    pub(super) fn edit_message(
        &mut self,
        entry_id: String,
        index: usize,
        content: String,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.state.active_session_id.clone() else {
            return;
        };
        let _ = entry_id;
        self.composer
            .update(cx, |input, cx| input.set_text(content.clone(), cx));
        self.dispatch(
            ChatAction::SetPendingEdit {
                session_id,
                index: index as i64,
                content,
            },
            cx,
        );
    }

    pub(super) fn remove_message(&mut self, entry_id: String, cx: &mut Context<Self>) {
        self.transport
            .send(ClientMessage::RemoveMessage { entry_id });
        cx.notify();
    }
}
