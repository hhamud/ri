use super::*;
use crate::state::ChatAction;

#[test]
fn send_message_queues_when_processing() {
    let state = SessionState {
        is_processing: true,
        ..SessionState::default()
    };
    let next = reduce_session(
        state,
        &ChatAction::SendMessage {
            session_id: "s".into(),
            content: "hello".into(),
            mode: None,
            artifact_chip: None,
            content_blocks: None,
        },
    );
    assert_eq!(next.queued_prompts.len(), 1);
    assert!(next.messages.is_empty());
}

#[test]
fn queued_follow_up_keeps_mode() {
    let state = SessionState {
        is_processing: true,
        ..SessionState::default()
    };
    let next = reduce_session(
        state,
        &ChatAction::SendMessage {
            session_id: "s".into(),
            content: "and another thing".into(),
            mode: Some(ri_sdk::protocol::PromptMode::FollowUp),
            artifact_chip: None,
            content_blocks: None,
        },
    );
    assert_eq!(next.queued_prompts.len(), 1);
    assert_eq!(
        next.queued_prompts[0].mode,
        ri_sdk::protocol::PromptMode::FollowUp
    );
}

fn qued_prompt(id: &str, content: &str, mode: PromptMode) -> QueuedPrompt {
    QueuedPrompt {
        id: id.into(),
        content: content.into(),
        mode,
        timestamp: 0,
        entry_id: None,
    }
}

/// `QueuedPrompt` deliberately has no `PartialEq`; compare the fields that
/// name a prompt: its id, its text, and its mode.
fn qued_list(state: &SessionState) -> Vec<(String, String, PromptMode)> {
    state
        .queued_prompts
        .iter()
        .map(|prompt| {
            (
                prompt.id.clone(),
                prompt.content.clone(),
                prompt.mode.clone(),
            )
        })
        .collect()
}

/// R4/R5: promoting a qued prompt takes that prompt out of the queue and puts
/// it in the transcript as the steer it is now running as.
#[test]
fn ster_queued_promotes_exactly_the_named_prompt() {
    let state = SessionState {
        is_processing: true,
        queued_prompts: vec![
            qued_prompt("queued-1", "first", PromptMode::FollowUp),
            qued_prompt("queued-2", "second", PromptMode::Steer),
        ],
        ..SessionState::default()
    };
    let next = reduce_session(
        state,
        &ChatAction::SterQueued {
            session_id: "s".into(),
            id: "queued-1".into(),
        },
    );
    assert_eq!(
        qued_list(&next),
        vec![(
            "queued-2".to_string(),
            "second".to_string(),
            PromptMode::Steer
        )]
    );
    assert_eq!(next.messages.len(), 1);
    assert_eq!(next.messages[0].role, MessageRole::User);
    assert_eq!(next.messages[0].content, "first");
    assert_eq!(next.messages[0].mode, Some(PromptMode::Steer));
    assert_eq!(next.messages[0].id, "msg-1");
    assert!(next.is_processing, "the run keeps going");
}

/// R4: the persisted entry attaches to the promoted prompt instead of adding a
/// second copy of it.
#[test]
fn ster_queued_message_takes_the_persisted_entry_id() {
    let state = SessionState {
        is_processing: true,
        queued_prompts: vec![qued_prompt("queued-1", "steer me", PromptMode::FollowUp)],
        ..SessionState::default()
    };
    let next = reduce_session(
        state,
        &ChatAction::SterQueued {
            session_id: "s".into(),
            id: "queued-1".into(),
        },
    );
    let next = reduce_session(
        next,
        &ChatAction::EntryPersisted {
            session_id: "s".into(),
            role: "user".into(),
            entry_id: "entry-9".into(),
            content: "steer me".into(),
        },
    );
    assert_eq!(next.messages.len(), 1);
    assert_eq!(next.messages[0].entry_id.as_deref(), Some("entry-9"));
}

/// R6: an id that is not qued changes nothing, so a stale click cannot send a
/// prompt that is no longer there.
#[test]
fn ster_queued_ignores_an_id_that_is_not_qued() {
    let state = SessionState {
        is_processing: true,
        queued_prompts: vec![qued_prompt("queued-1", "first", PromptMode::FollowUp)],
        messages: vec![empty_message(
            "msg-0".into(),
            MessageRole::User,
            "already sent".into(),
            0,
        )],
        ..SessionState::default()
    };
    let next = reduce_session(
        state.clone(),
        &ChatAction::SterQueued {
            session_id: "s".into(),
            id: "queued-9".into(),
        },
    );
    assert_eq!(qued_list(&next), qued_list(&state));
    assert_eq!(next.messages.len(), state.messages.len());
}

#[test]
fn chunk_then_complete_flushes_assistant() {
    let state = SessionState::default();
    let state = reduce_session(
        state,
        &ChatAction::Chunk {
            session_id: "s".into(),
            content: "Hi".into(),
            reasoning: None,
        },
    );
    assert!(state.is_streaming);
    let state = reduce_session(
        state,
        &ChatAction::MessageComplete {
            session_id: "s".into(),
            message_id: "m".into(),
            usage: ri_sdk::protocol::TokenUsage {
                prompt_tokens: 1,
                completion_tokens: 1,
                total_tokens: 2,
                cache_hit_tokens: 0,
                cache_miss_tokens: 0,
            },
        },
    );
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.messages[0].content, "Hi");
    assert!(state.stream_buffer.is_empty());
    assert!(
        state.is_streaming,
        "message complete flushes the text and leaves the turn live"
    );
}

#[test]
fn removing_entry_truncates_that_entry_and_following_messages() {
    let mut state = SessionState::default();
    for id in ["first", "second", "third"] {
        state.messages.push(Message {
            entry_id: Some(id.into()),
            ..empty_message(id.into(), MessageRole::Assistant, id.into(), 0)
        });
    }
    let next = reduce_session(
        state,
        &ChatAction::RemoveMessage {
            session_id: "s".into(),
            entry_id: "second".into(),
        },
    );
    assert_eq!(next.messages.len(), 1);
    assert_eq!(next.messages[0].entry_id.as_deref(), Some("first"));
}

#[test]
fn persisted_entry_targets_matching_live_message() {
    let mut state = SessionState::default();
    state.messages.push(empty_message(
        "user".into(),
        MessageRole::User,
        "same text".into(),
        0,
    ));
    state.messages.push(empty_message(
        "assistant".into(),
        MessageRole::Assistant,
        "same text".into(),
        0,
    ));
    let next = reduce_session(
        state,
        &ChatAction::EntryPersisted {
            session_id: "s".into(),
            role: "assistant".into(),
            entry_id: "durable-id".into(),
            content: "same text".into(),
        },
    );
    assert!(next.messages[0].entry_id.is_none());
    assert_eq!(next.messages[1].entry_id.as_deref(), Some("durable-id"));
}

#[test]
fn persisted_queued_entry_keeps_its_id_when_flushed() {
    let mut state = SessionState::default();
    state.queued_prompts.push(QueuedPrompt {
        id: "queued-1".into(),
        content: "next".into(),
        mode: PromptMode::FollowUp,
        timestamp: 0,
        entry_id: None,
    });
    let state = reduce_session(
        state,
        &ChatAction::EntryPersisted {
            session_id: "s".into(),
            role: "user".into(),
            entry_id: "saved-next".into(),
            content: "next".into(),
        },
    );
    let next = reduce_session(
        state,
        &ChatAction::ProcessingStatus {
            session_id: "s".into(),
            active: true,
            queued: 0,
        },
    );
    assert_eq!(next.messages[0].entry_id.as_deref(), Some("saved-next"));
}

#[test]
fn interrupt_keeps_the_partial_answer_and_thought() {
    let state = reduce_session(
        SessionState::default(),
        &ChatAction::Chunk {
            session_id: "s".into(),
            content: "Partial".into(),
            reasoning: Some("checking".into()),
        },
    );
    let state = reduce_session(
        state,
        &ChatAction::Interrupted {
            session_id: "s".into(),
        },
    );
    assert!(!state.is_streaming);
    assert!(state.stream_buffer.is_empty());
    assert!(state.reasoning_buffer.is_empty());
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.messages[0].content, "Partial");
    assert_eq!(state.messages[0].reasoning.as_deref(), Some("checking"));
}

#[test]
fn panel_updates_without_a_panel_leave_the_transcript_alone() {
    let mut state = SessionState::default();
    state.messages.push(empty_message(
        "user".into(),
        MessageRole::User,
        "Hi".into(),
        0,
    ));
    let next = reduce_session(
        state,
        &ChatAction::ArtifactUpdate {
            session_id: "s".into(),
            content: "draft".into(),
            evidence: None,
        },
    );
    assert!(next.artifact.is_none());
    assert_eq!(next.messages.len(), 1);
    assert_eq!(next.messages[0].content, "Hi");

    let next = reduce_session(
        SessionState::default(),
        &ChatAction::ArtifactVersionNavigate {
            session_id: "s".into(),
            index: 3,
        },
    );
    assert!(next.artifact.is_none());
    assert_eq!(next.artifact_version_index, -1);

    let next = reduce_session(
        SessionState::default(),
        &ChatAction::BrowserNavigate {
            session_id: "s".into(),
            url: "https://example.test".into(),
        },
    );
    assert!(next.browser_panel.is_none());

    let next = reduce_session(
        SessionState::default(),
        &ChatAction::PdfFieldUpdate {
            session_id: "s".into(),
            name: "name".into(),
            value: "Ada".into(),
        },
    );
    assert!(next.pdf_panel.is_none());

    let next = reduce_session(
        SessionState::default(),
        &ChatAction::ArtifactFocusChanged {
            session_id: "s".into(),
            focused: true,
        },
    );
    assert!(!next.artifact_focus);
}

/// `ctrl-b` while an artifact or PDF is open used to mount a panel that is
/// never drawn: the browser loses the pane to both, so the reader saw nothing
/// and the agent drove a page that existed only in state.
#[test]
fn opening_the_browser_takes_the_pane_from_an_artifact_or_pdf() {
    let state = reduce_session(
        SessionState::default(),
        &ChatAction::ArtifactOpen {
            session_id: "s".into(),
            title: "A".into(),
            content: "body".into(),
            evidence: None,
        },
    );
    let state = reduce_session(
        state,
        &ChatAction::PdfOpen {
            session_id: "s".into(),
            path: "notes.pdf".into(),
        },
    );
    assert!(state.artifact.is_none() && state.pdf_panel.is_some());

    let state = reduce_session(
        state,
        &ChatAction::BrowserOpen {
            session_id: "s".into(),
            url: "about:blank".into(),
            title: "Browser".into(),
        },
    );
    assert!(state.browser_panel.is_some());
    assert!(state.artifact.is_none());
    assert!(state.pdf_panel.is_none());
    assert!(!state.artifact_focus);
    // The panes stay restorable; taking the pane is not the same as closing them.
    assert!(state.last_artifact.is_some() && state.last_pdf.is_some());
}

#[test]
fn opening_one_panel_closes_the_others_and_navigation_updates_the_url() {
    let state = reduce_session(
        SessionState::default(),
        &ChatAction::BrowserOpen {
            session_id: "s".into(),
            url: "https://a.test".into(),
            title: "A".into(),
        },
    );
    let state = reduce_session(
        state,
        &ChatAction::BrowserNavigate {
            session_id: "s".into(),
            url: "https://b.test".into(),
        },
    );
    assert_eq!(
        state.browser_panel.as_ref().map(|panel| panel.url.as_str()),
        Some("https://b.test")
    );

    let state = reduce_session(
        state,
        &ChatAction::PdfOpen {
            session_id: "s".into(),
            path: "notes.pdf".into(),
        },
    );
    assert!(state.browser_panel.is_none());
    assert_eq!(
        state.pdf_panel.as_ref().map(|panel| panel.path.as_str()),
        Some("notes.pdf")
    );
    let state = reduce_session(
        state,
        &ChatAction::PdfFieldUpdate {
            session_id: "s".into(),
            name: "name".into(),
            value: "Ada".into(),
        },
    );
    assert_eq!(state.pdf_panel.as_ref().unwrap().fields[0].value, "Ada");
    let state = reduce_session(
        state,
        &ChatAction::PdfRefresh {
            session_id: "s".into(),
        },
    );
    assert_eq!(state.pdf_render_key, 1);

    let state = reduce_session(
        state,
        &ChatAction::FileProcessing {
            session_id: "s".into(),
            file_name: "notes.txt".into(),
        },
    );
    let processing = state.file_processing.as_ref().unwrap();
    assert_eq!(processing.file_name, "notes.txt");
    assert!(!processing.done);

    let state = reduce_session(
        state,
        &ChatAction::ArtifactOpen {
            session_id: "s".into(),
            title: "Plan".into(),
            content: "body".into(),
            evidence: None,
        },
    );
    assert!(state.artifact.is_some());
    let state = reduce_session(
        state,
        &ChatAction::ArtifactClose {
            session_id: "s".into(),
        },
    );
    assert!(state.artifact.is_none());
    assert!(!state.artifact_focus);
}

fn usage() -> ri_sdk::protocol::TokenUsage {
    ri_sdk::protocol::TokenUsage {
        prompt_tokens: 1,
        completion_tokens: 1,
        total_tokens: 2,
        cache_hit_tokens: 0,
        cache_miss_tokens: 0,
    }
}

#[test]
fn a_tool_call_ends_the_live_stream() {
    let state = reduce_session(
        SessionState::default(),
        &ChatAction::Chunk {
            session_id: "s".into(),
            content: "Hi".into(),
            reasoning: None,
        },
    );
    assert!(state.is_streaming);
    let state = reduce_session(
        state,
        &ChatAction::ToolCall {
            session_id: "s".into(),
            call_id: "call-1".into(),
            name: "read".into(),
            arguments: "{}".into(),
        },
    );
    assert!(!state.is_streaming);
    assert!(state.stream_buffer.is_empty());
    assert_eq!(state.messages.len(), 2);
    assert_eq!(state.messages[0].content, "Hi");
    assert_eq!(state.messages[1].id, "tool-call-1");
}

#[test]
fn interaction_complete_appends_the_queued_follow_up_after_the_answer_once() {
    let mut state = reduce_session(
        SessionState::default(),
        &ChatAction::Chunk {
            session_id: "s".into(),
            content: "Answer".into(),
            reasoning: None,
        },
    );
    state.is_processing = true;
    let state = reduce_session(
        state,
        &ChatAction::SendMessage {
            session_id: "s".into(),
            content: "later".into(),
            mode: Some(ri_sdk::protocol::PromptMode::FollowUp),
            artifact_chip: None,
            content_blocks: None,
        },
    );
    assert_eq!(state.queued_prompts.len(), 1);
    assert!(state.messages.is_empty());

    let state = reduce_session(
        state,
        &ChatAction::MessageComplete {
            session_id: "s".into(),
            message_id: "m".into(),
            usage: usage(),
        },
    );
    assert!(state.is_streaming);
    assert_eq!(state.queued_prompts.len(), 1);

    let state = reduce_session(
        state,
        &ChatAction::InteractionComplete {
            session_id: "s".into(),
            usage: usage(),
            model: None,
        },
    );
    assert!(!state.is_streaming);
    assert!(!state.run_state.is_running());
    assert!(!state.is_processing);
    assert!(state.queued_prompts.is_empty());
    assert_eq!(
        state
            .messages
            .iter()
            .map(|message| (message.role, message.content.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (MessageRole::Assistant, "Answer"),
            (MessageRole::User, "later"),
        ]
    );

    let again = reduce_session(
        state.clone(),
        &ChatAction::InteractionComplete {
            session_id: "s".into(),
            usage: usage(),
            model: None,
        },
    );
    assert_eq!(again.messages.len(), state.messages.len());

    // An idle status while the answer is still streaming must not lift the
    // follow-up above that answer. The completion above is what orders them.
    let mut early = reduce_session(
        SessionState::default(),
        &ChatAction::Chunk {
            session_id: "s".into(),
            content: "Answer".into(),
            reasoning: None,
        },
    );
    early.is_processing = true;
    let early = reduce_session(
        early,
        &ChatAction::SendMessage {
            session_id: "s".into(),
            content: "later".into(),
            mode: Some(ri_sdk::protocol::PromptMode::FollowUp),
            artifact_chip: None,
            content_blocks: None,
        },
    );
    let early = reduce_session(
        early,
        &ChatAction::ProcessingStatus {
            session_id: "s".into(),
            active: false,
            queued: 0,
        },
    );
    assert_eq!(early.queued_prompts.len(), 1);
    assert!(early.messages.is_empty());
    assert_eq!(early.stream_buffer, "Answer");
}

#[test]
fn connection_retry_clears_on_terminal_events_and_chunks() {
    let status = ri_sdk::protocol::ConnectionRetryStatus {
        attempt: 2,
        max_attempts: 4,
        delay_ms: 1000,
        reason: "Connection failed".into(),
    };
    let actions = [
        ChatAction::Chunk {
            session_id: "s".into(),
            content: "ok".into(),
            reasoning: None,
        },
        ChatAction::Interrupted {
            session_id: "s".into(),
        },
        ChatAction::InteractionComplete {
            session_id: "s".into(),
            usage: empty_usage(),
            model: None,
        },
        ChatAction::Error {
            session_id: "s".into(),
            message: "Connection failed".into(),
        },
        ChatAction::ProcessingStatus {
            session_id: "s".into(),
            active: false,
            queued: 0,
        },
    ];
    for action in actions {
        let session = SessionState {
            connection_retry: Some(status.clone()),
            ..Default::default()
        };
        let next = reduce_session(session, &action);
        assert!(next.connection_retry.is_none(), "{action:?}");
    }
}

#[test]
fn stream_reset_discards_only_uncommitted_output() {
    let state = SessionState {
        messages: vec![empty_message(
            "completed".into(),
            MessageRole::Assistant,
            "keep me".into(),
            0,
        )],
        stream_buffer: "partial answer".into(),
        reasoning_buffer: "partial reasoning".into(),
        is_processing: true,
        ..SessionState::default()
    };
    let state = reduce_session(
        state,
        &ChatAction::SendMessage {
            session_id: "s".into(),
            content: "queued".into(),
            mode: None,
            artifact_chip: None,
            content_blocks: None,
        },
    );
    let queued = state.queued_prompts.len();
    let next = reduce_session(
        state,
        &ChatAction::StreamReset {
            session_id: "s".into(),
        },
    );
    assert!(next.stream_buffer.is_empty());
    assert!(next.reasoning_buffer.is_empty());
    assert!(next.is_processing);
    assert_eq!(next.messages.len(), 1);
    assert_eq!(next.messages[0].content, "keep me");
    assert_eq!(next.queued_prompts.len(), queued);
}

/// Reordering moves one prompt and leaves the rest in order. A delta that would
/// leave the list is clamped, not applied, so the queue cannot be shuffled past
/// its own ends.
#[test]
fn qued_prompts_reorder_within_the_queue() {
    let state = SessionState {
        queued_prompts: vec![
            qued_prompt("queued-1", "first", PromptMode::FollowUp),
            qued_prompt("queued-2", "second", PromptMode::FollowUp),
            qued_prompt("queued-3", "third", PromptMode::FollowUp),
        ],
        ..SessionState::default()
    };
    let order = |state: &SessionState| {
        state
            .queued_prompts
            .iter()
            .map(|prompt| prompt.id.clone())
            .collect::<Vec<_>>()
    };

    let next = reduce_session(
        state,
        &ChatAction::MoveQueued {
            session_id: "s".into(),
            id: "queued-3".into(),
            delta: -1,
        },
    );
    assert_eq!(order(&next), vec!["queued-1", "queued-3", "queued-2"]);

    let next = reduce_session(
        next,
        &ChatAction::MoveQueued {
            session_id: "s".into(),
            id: "queued-1".into(),
            delta: -1,
        },
    );
    assert_eq!(
        order(&next),
        vec!["queued-1", "queued-3", "queued-2"],
        "the first prompt cannot move earlier"
    );
    assert_eq!(
        next.messages.len(),
        0,
        "reordering never writes the transcript"
    );
}

/// Removing drops exactly one prompt and leaves the draft alone.
#[test]
fn removing_a_qued_prompt_keeps_the_draft_and_transcript() {
    let state = SessionState {
        queued_prompts: vec![
            qued_prompt("queued-1", "first", PromptMode::FollowUp),
            qued_prompt("queued-2", "second", PromptMode::Steer),
        ],
        messages: vec![empty_message(
            "msg-0".into(),
            MessageRole::User,
            "already sent".into(),
            0,
        )],
        ..SessionState::default()
    };
    let next = reduce_session(
        state,
        &ChatAction::RemoveQueued {
            session_id: "s".into(),
            id: "queued-1".into(),
        },
    );
    assert_eq!(next.queued_prompts.len(), 1);
    assert_eq!(next.queued_prompts[0].id, "queued-2");
    assert_eq!(next.messages.len(), 1);
    assert_eq!(next.messages[0].content, "already sent");
}

/// The fold states three things at most: how many messages it replaced, what
/// the context cost on either side of it, and why it ran.
#[test]
fn compaction_line_states_the_fold_and_the_context_it_released() {
    assert_eq!(
        compaction_line(24, 0, 148_200, 6_100, "context-window pressure"),
        "Auto-compacted 24 messages · 148.2k → 6.1k tokens · context-window pressure"
    );
}

/// A count a reader scans, not a number they parse: no thousands separator to
/// misread, one fraction in the thousands, two in the millions, and never a
/// trailing `.0`.
#[test]
fn compaction_tokens_round_to_a_short_figure() {
    assert_eq!(compact_tokens(820), "820");
    assert_eq!(compact_tokens(6_100), "6.1k");
    assert_eq!(compact_tokens(12_000), "12k");
    assert_eq!(compact_tokens(148_200), "148.2k");
    assert_eq!(compact_tokens(1_480_000), "1.48M");
    assert_eq!(compact_tokens(2_000_000), "2M");
}

/// Nothing the engine did not report is invented: no token pair before a fold
/// measured one, no kept clause when nothing stayed verbatim, no trailing
/// separator for a reason the engine left out.
#[test]
fn compaction_line_omits_what_the_fold_did_not_report() {
    assert_eq!(compaction_line(1, 0, 0, 0, ""), "Auto-compacted 1 message");
    assert_eq!(
        compaction_line(3, 0, 820, 400, "   "),
        "Auto-compacted 3 messages · 820 → 400 tokens"
    );
}

/// A fold that kept a tail says so, between the count it replaced and the
/// context it released.
#[test]
fn compaction_line_names_the_messages_that_stayed_verbatim() {
    assert_eq!(
        compaction_line(40, 6, 1_480_000, 12_000, "step one finished"),
        "Auto-compacted 40 messages · kept 6 verbatim · 1.48M → 12k tokens · step one finished"
    );
}

/// The row is a fact about context, so it is a system row that carries no
/// `entry_index`: history replay has nothing to merge it onto, and the transcript
/// below it stays exactly what the server stored.
#[test]
fn context_compacted_appends_one_quiet_row() {
    let next = reduce_session(
        SessionState::default(),
        &ChatAction::ContextCompacted {
            session_id: "s".into(),
            folded_messages: 24,
            kept_messages: 0,
            tokens_before: 148_200,
            tokens_after: 6_100,
            reason: "context-window pressure".into(),
        },
    );
    assert_eq!(next.messages.len(), 1);
    let row = &next.messages[0];
    assert_eq!(row.role, MessageRole::System);
    assert_eq!(row.entry_type, Some(ri_sdk::message::EntryKind::Compaction));
    assert_eq!(row.entry_index, None);
    assert_eq!(
        row.content,
        "Auto-compacted 24 messages · 148.2k → 6.1k tokens · context-window pressure"
    );
    assert!(row.timestamp > 0);
    assert_eq!(next.messages_revision, 1, "the transcript repaints once");
}
