use super::*;
use ri_sdk::config::ThinkingLevel;
use ri_sdk::protocol::{HistoryEntry, ModelSummaryData, SessionSummaryData, TokenUsage};

use crate::state::apply_action;

fn drive(
    state: AppState,
    acc: StreamingAccumulators,
    msg: ServerMessage,
) -> (AppState, StreamingAccumulators, Vec<ChatAction>) {
    let mut acc = acc;
    let actions = handle_server_message(&msg, &mut acc, &state);
    let mut next = state;
    for action in actions.clone() {
        next = apply_action(next, action);
    }
    (next, acc, actions)
}

#[test]
fn upload_failure_stays_on_the_banner_and_drops_that_file() {
    let mut acc = StreamingAccumulators::default();
    let app = AppState {
        active_session_id: Some("sess".into()),
        ..AppState::default()
    };
    let msg = ServerMessage::WorkspaceFileActionFailed {
        action: ri_sdk::protocol::workspace::WorkspaceFileAction::Upload,
        file_name: Some("note.txt".into()),
        message: "upload workspace file: db error: nul".into(),
    };
    let actions = handle_server_message(&msg, &mut acc, &app);
    assert!(actions.iter().any(|action| matches!(
        action,
        ChatAction::SetAttachError { message: Some(text) } if text.contains("db error")
    )));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, ChatAction::SetFilesUploading { uploading: false }))
    );
    assert!(actions.iter().any(|action| matches!(
        action,
        ChatAction::RemoveAttachment { name } if name == "note.txt"
    )));
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, ChatAction::Error { .. }))
    );
}

#[test]
fn chunks_route_to_streaming_session() {
    let mut acc = StreamingAccumulators::default();
    let app = AppState::default();
    let auth = ServerMessage::Authenticated {
        session_id: "abc".into(),
        model: "m".into(),
        thinking_level: Some("high".into()),
        agent_id: None,
        history_replay_expected: false,
    };
    let actions = handle_server_message(&auth, &mut acc, &app);
    assert!(
        actions.iter().any(
            |a| matches!(a, ChatAction::Authenticated { session_id, .. } if session_id == "abc")
        )
    );
    let chunk = ServerMessage::MessageChunk {
        content: "hi".into(),
        reasoning: None,
        session_id: String::new(),
    };
    let actions = handle_server_message(&chunk, &mut acc, &app);
    assert!(matches!(
        &actions[0],
        ChatAction::Chunk { session_id, content, .. } if session_id == "abc" && content == "hi"
    ));
    let complete = ServerMessage::InteractionComplete {
        usage: TokenUsage {
            prompt_tokens: 1,
            completion_tokens: 1,
            total_tokens: 2,
            cache_hit_tokens: 0,
            cache_miss_tokens: 0,
        },
        model: None,
        provider: None,
        session_id: Some("abc".into()),
    };
    handle_server_message(&complete, &mut acc, &app);
    assert!(acc.streaming_session_stack.is_empty());
}

#[test]
fn persisted_entry_routes_by_session_after_stream_ends() {
    let wire = ServerMessage::EntryPersisted {
        session_id: "session-a".into(),
        role: ri_sdk::session::MessageRole::Assistant,
        entry_id: "entry-1".into(),
        content: "Answer".into(),
    };
    let encoded = serde_json::to_string(&wire).unwrap();
    let decoded: ServerMessage = serde_json::from_str(&encoded).unwrap();
    let actions = handle_server_message(
        &decoded,
        &mut StreamingAccumulators::default(),
        &AppState::default(),
    );
    assert!(matches!(
        &actions[..],
        [ChatAction::EntryPersisted { session_id, entry_id, .. }]
            if session_id == "session-a" && entry_id == "entry-1"
    ));
}

/// A fold the engine made on its own reaches the transcript as a system row in
/// the session the frame named, carrying the numbers the notice gave.
#[test]
fn context_compacted_lands_as_a_divider_in_its_own_session() {
    let wire = ServerMessage::ContextCompacted {
        session_id: "session-a".into(),
        folded_messages: 24,
        kept_messages: 0,
        tokens_before: 148_200,
        tokens_after: 6_100,
        reason: "context-window pressure".into(),
    };
    let (state, _, actions) = drive(AppState::default(), StreamingAccumulators::default(), wire);
    assert!(matches!(
        &actions[..],
        [ChatAction::ContextCompacted {
            session_id,
            folded_messages: 24,
            ..
        }] if session_id == "session-a"
    ));
    let row = state
        .session_states
        .get("session-a")
        .and_then(|session| session.messages.first())
        .expect("the divider is in the transcript");
    assert_eq!(row.role, crate::state::MessageRole::System);
    assert_eq!(row.entry_type, Some(ri_sdk::message::EntryKind::Compaction));
    assert_eq!(
        row.content,
        "Auto-compacted 24 messages · 148.2k → 6.1k tokens · context-window pressure"
    );
}

#[test]
fn directory_frames_apply_once_and_ignored_frames_apply_nothing() {
    let session = SessionSummaryData {
        session_id: "s-1".into(),
        name: "Notes".into(),
        message_count: 2,
        created_at: "2026-01-01T00:00:00Z".into(),
        is_pinned: false,
        run_state: ri_sdk::message::RunState::Idle,
        workspace_id: "general".into(),
        is_archived: false,
        parent_session_id: None,
        access_mode: Default::default(),
    };
    let (state, _, actions) = drive(
        AppState::default(),
        StreamingAccumulators::default(),
        ServerMessage::SessionsList {
            sessions: vec![session],
        },
    );
    assert_eq!(actions.len(), 1);
    assert_eq!(state.sessions.len(), 1);
    assert_eq!(state.sessions[0].name, "Notes");

    let (cleared, _, actions) = drive(
        state,
        StreamingAccumulators::default(),
        ServerMessage::AllSessionsDeleted,
    );
    assert_eq!(actions.len(), 1);
    assert!(cleared.sessions.is_empty());

    let model = ModelSummaryData {
        id: "acme-mini".into(),
        provider: "acme".into(),
        owned_by: None,
        context_window: None,
        max_tokens: None,
        capabilities: None,
    };
    let (state, _, actions) = drive(
        AppState::default(),
        StreamingAccumulators::default(),
        ServerMessage::ModelsList {
            models: vec![model],
            current_model: "acme-mini".into(),
        },
    );
    assert_eq!(actions.len(), 1);
    assert_eq!(state.models.len(), 1);

    let (state, _, _) = drive(
        AppState::default(),
        StreamingAccumulators::default(),
        ServerMessage::ServerConfig {
            default_model: "acme-mini".into(),
            default_thinking_level: "low".into(),
            serper_configured: true,
        },
    );
    assert_eq!(state.default_model, "acme-mini");
    assert_eq!(state.default_thinking_level, ThinkingLevel::Low);
    assert!(state.serper_configured);

    let (state, _, actions) = drive(
        AppState::default(),
        StreamingAccumulators::default(),
        ServerMessage::ProviderAdded {
            name: "acme".into(),
        },
    );
    assert_eq!(actions.len(), 1);
    assert!(state.providers.is_empty());
    assert_eq!(
        state.provider_refresh["acme"].state,
        crate::state::model::ProviderRefreshState::Refreshing
    );

    for ignored in [
        ServerMessage::Pong,
        ServerMessage::WorkspaceFilesUpdated {
            workspace_id: "proj".into(),
        },
    ] {
        let (state, _, actions) = drive(
            AppState::default(),
            StreamingAccumulators::default(),
            ignored,
        );
        assert!(actions.is_empty());
        assert!(state.sessions.is_empty());
        assert!(state.models.is_empty());
    }
}

#[test]
fn a_chunk_before_auth_is_dropped_and_one_after_lands_in_that_session() {
    let (state, acc, actions) = drive(
        AppState::default(),
        StreamingAccumulators::default(),
        ServerMessage::MessageChunk {
            content: "too soon".into(),
            reasoning: None,
            session_id: String::new(),
        },
    );
    assert!(actions.is_empty());
    assert!(state.session_states.is_empty());
    assert!(acc.streaming_session_stack.is_empty());

    let (state, acc, actions) = drive(
        AppState::default(),
        StreamingAccumulators::default(),
        ServerMessage::Authenticated {
            session_id: "abc".into(),
            model: "m".into(),
            thinking_level: Some("low".into()),
            agent_id: None,
            history_replay_expected: false,
        },
    );
    assert_eq!(actions.len(), 1);
    assert_eq!(state.session_states["abc"].active_model, "m");
    assert_eq!(
        state.session_states["abc"].thinking_level,
        ThinkingLevel::Low
    );

    let (state, acc, actions) = drive(
        state,
        acc,
        ServerMessage::MessageChunk {
            content: "hi".into(),
            reasoning: Some("looking".into()),
            session_id: String::new(),
        },
    );
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        &actions[0],
        ChatAction::Chunk { session_id, content, .. } if session_id == "abc" && content == "hi"
    ));
    let session = &state.session_states["abc"];
    assert_eq!(session.stream_buffer, "hi");
    assert_eq!(session.reasoning_buffer, "looking");
    assert!(session.is_streaming);
    assert!(
        state
            .sessions
            .iter()
            .any(|row| row.session_id == "abc" && row.run_state.is_running())
    );
    assert_eq!(acc.current_streaming_session_id(), Some("abc"));
}

#[test]
fn fork_follows_the_active_session() {
    let state = apply_action(
        AppState::default(),
        ChatAction::SetActiveSession {
            session_id: "s".into(),
        },
    );

    let (_, _, actions) = drive(
        state.clone(),
        StreamingAccumulators::default(),
        ServerMessage::MessageRemoved {
            entry_id: "missing".into(),
        },
    );
    assert!(matches!(
        actions.as_slice(),
        [ChatAction::RemoveMessage { session_id, entry_id }]
            if session_id == "s" && entry_id == "missing"
    ));

    let (state, _, actions) = drive(
        state,
        StreamingAccumulators::default(),
        ServerMessage::ForkCompleted {
            new_session_id: "fork-1".into(),
            parent_session_id: "s".into(),
            entry_id: "e".into(),
            parent_name: None,
        },
    );
    assert_eq!(actions.len(), 1);
    assert_eq!(state.active_session_id.as_deref(), Some("fork-1"));
    assert!(state.session_states.contains_key("fork-1"));
}

fn authenticated(session_id: &str, history_replay_expected: bool) -> ServerMessage {
    ServerMessage::Authenticated {
        session_id: session_id.into(),
        model: "m".into(),
        thinking_level: Some("high".into()),
        agent_id: None,
        history_replay_expected,
    }
}

#[test]
fn a_live_stream_stays_on_the_session_that_started_it() {
    let (state, acc, _) = drive(
        AppState::default(),
        StreamingAccumulators::default(),
        authenticated("A", false),
    );
    assert_eq!(acc.current_streaming_session_id(), Some("A"));

    let state = apply_action(
        state,
        ChatAction::SetActiveSession {
            session_id: "B".into(),
        },
    );
    let (state, acc, actions) = drive(
        state,
        acc,
        ServerMessage::MessageChunk {
            content: "for-a".into(),
            reasoning: None,
            session_id: String::new(),
        },
    );
    assert!(matches!(
        actions.as_slice(),
        [ChatAction::Chunk { session_id, content, .. }]
            if session_id == "A" && content == "for-a"
    ));
    assert_eq!(state.session_states["A"].stream_buffer, "for-a");
    assert!(
        state
            .session_states
            .get("B")
            .is_none_or(|session| session.stream_buffer.is_empty())
    );
    assert_eq!(acc.current_streaming_session_id(), Some("A"));
}

/// The server tags live-stream events with their session. A chunk for a
/// background session must land in that session even while another session is
/// attached and sits on top of the streaming stack; an untagged chunk (older
/// server) still falls back to the attached session.
#[test]
fn a_background_sessions_chunk_does_not_land_in_the_attached_session() {
    let (state, acc, _) = drive(
        AppState::default(),
        StreamingAccumulators::default(),
        authenticated("A", false),
    );
    let (state, acc, _) = drive(state, acc, authenticated("B", false));
    assert_eq!(acc.current_streaming_session_id(), Some("B"));

    let (state, acc, actions) = drive(
        state,
        acc,
        ServerMessage::MessageChunk {
            content: "for-a".into(),
            reasoning: Some("thinking for A".into()),
            session_id: "A".into(),
        },
    );
    assert!(
        matches!(
            actions.as_slice(),
            [ChatAction::Chunk { session_id, content, .. }]
                if session_id == "A" && content == "for-a"
        ),
        "a tagged chunk belongs to its own session: {actions:?}"
    );
    assert_eq!(state.session_states["A"].stream_buffer, "for-a");
    assert_eq!(state.session_states["A"].reasoning_buffer, "thinking for A");
    assert!(
        state.session_states.get("B").is_none_or(
            |session| session.stream_buffer.is_empty() && session.reasoning_buffer.is_empty()
        ),
        "the attached session must stay untouched"
    );

    // Legacy fallback: an untagged chunk still follows the streaming stack.
    let (_state, _acc, actions) = drive(
        state,
        acc,
        ServerMessage::MessageChunk {
            content: "legacy".into(),
            reasoning: None,
            session_id: String::new(),
        },
    );
    assert!(matches!(
        actions.as_slice(),
        [ChatAction::Chunk { session_id, .. }] if session_id == "B"
    ));
}

#[test]
fn history_replay_does_not_steal_an_open_stream() {
    let (state, acc, _) = drive(
        AppState::default(),
        StreamingAccumulators::default(),
        authenticated("A", false),
    );
    let (state, acc, _) = drive(state, acc, authenticated("B", true));
    assert_eq!(acc.current_streaming_session_id(), Some("A"));
    assert_eq!(acc.history_collecting_for_session_id.as_deref(), Some("B"));

    let (state, acc, actions) = drive(
        state,
        acc,
        ServerMessage::MessageChunk {
            content: "live".into(),
            reasoning: None,
            session_id: String::new(),
        },
    );
    assert!(matches!(
        &actions[0],
        ChatAction::Chunk { session_id, .. } if session_id == "A"
    ));

    let (state, acc, actions) = drive(
        state,
        acc,
        ServerMessage::HistoryBatch {
            session_id: Some("B".into()),
            entries: vec![HistoryEntry {
                role: ri_sdk::session::MessageRole::User,
                content: "earlier".into(),
                content_blocks: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning: None,
                tool_presentation: None,
                tool_success: None,
                entry_index: Some(0),
                entry_id: Some("old-1".into()),
                created_at: None,
            }],
        },
    );
    assert!(actions.iter().any(|action| matches!(
        action,
        ChatAction::HistoryReplay { session_id, messages } if session_id == "B" && messages.len() == 1
    )));
    assert!(actions.iter().any(|action| matches!(
        action,
        ChatAction::HistoryDone { session_id } if session_id == "B"
    )));
    assert_eq!(state.session_states["A"].stream_buffer, "live");
    assert_eq!(state.session_states["B"].messages[0].content, "earlier");
    assert!(acc.history_collecting_for_session_id.is_none());
    assert_eq!(acc.current_streaming_session_id(), Some("A"));
}

#[test]
fn interleaved_stream_auth_from_running_session_does_not_steal_new_session_history_batch() {
    let (state, acc, _) = drive(
        AppState::default(),
        StreamingAccumulators::default(),
        authenticated("A", false),
    );
    // New session B arrives expecting history replay.
    let (state, acc, _) = drive(state, acc, authenticated("B", true));
    assert_eq!(acc.history_collecting_for_session_id.as_deref(), Some("B"));
    // Running session A emits a non-replay Authenticated (e.g. next turn start / thinking echo)
    // AND a tagged background HistoryBatch before B's HistoryBatch arrives.
    let (state, acc, _) = drive(state, acc, authenticated("A", false));
    assert_eq!(acc.history_collecting_for_session_id.as_deref(), Some("B"));
    assert_eq!(acc.streaming_session_stack, vec!["A".to_string()]);
    let (state, acc, _) = drive(
        state,
        acc,
        ServerMessage::HistoryBatch {
            session_id: Some("A".into()),
            entries: vec![HistoryEntry {
                role: ri_sdk::session::MessageRole::User,
                content: "for-a".into(),
                content_blocks: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning: None,
                tool_presentation: None,
                tool_success: None,
                entry_index: Some(0),
                entry_id: Some("a-1".into()),
                created_at: None,
            }],
        },
    );
    // Tagged HistoryBatch for A must route to A while keeping B's pending collection intact.
    assert_eq!(state.session_states["A"].messages[0].content, "for-a");
    assert_eq!(acc.history_collecting_for_session_id.as_deref(), Some("B"));

    let (state, acc, actions) = drive(
        state,
        acc,
        ServerMessage::HistoryBatch {
            session_id: None,
            entries: vec![HistoryEntry {
                role: ri_sdk::session::MessageRole::User,
                content: "for-b".into(),
                content_blocks: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning: None,
                tool_presentation: None,
                tool_success: None,
                entry_index: Some(0),
                entry_id: Some("b-1".into()),
                created_at: None,
            }],
        },
    );
    assert!(actions.iter().any(|action| matches!(
        action,
        ChatAction::HistoryReplay { session_id, .. } if session_id == "B"
    )));
    assert_eq!(state.session_states["B"].messages[0].content, "for-b");
    assert_eq!(state.session_states["A"].messages.len(), 1);
    assert!(acc.history_collecting_for_session_id.is_none());
}

#[test]
fn a_tool_result_follows_its_call_after_the_stream_ends() {
    let (state, acc, _) = drive(
        AppState::default(),
        StreamingAccumulators::default(),
        authenticated("A", false),
    );
    let (state, acc, _) = drive(
        state,
        acc,
        ServerMessage::ToolCall {
            call_id: "call-1".into(),
            name: "read".into(),
            arguments: "{}".into(),
            session_id: String::new(),
        },
    );
    let (state, acc, _) = drive(
        state,
        acc,
        ServerMessage::InteractionComplete {
            usage: TokenUsage {
                prompt_tokens: 1,
                completion_tokens: 1,
                total_tokens: 2,
                cache_hit_tokens: 0,
                cache_miss_tokens: 0,
            },
            model: None,
            provider: None,
            session_id: Some("A".into()),
        },
    );
    assert!(acc.current_streaming_session_id().is_none());
    let state = apply_action(
        state,
        ChatAction::SetActiveSession {
            session_id: "B".into(),
        },
    );
    let (state, _, actions) = drive(
        state,
        acc,
        ServerMessage::ToolResult {
            call_id: "call-1".into(),
            output: "file body".into(),
            success: true,
            presentation: None,
            session_id: String::new(),
        },
    );
    assert!(matches!(
        actions.as_slice(),
        [ChatAction::ToolResult { session_id, call_id, .. }]
            if session_id == "A" && call_id == "call-1"
    ));
    assert!(
        state.session_states["A"]
            .messages
            .iter()
            .any(|message| message.tool_result.as_deref() == Some("file body"))
    );
    assert!(
        state
            .session_states
            .get("B")
            .is_none_or(|session| session.messages.is_empty())
    );
}

#[test]
fn panel_commands_never_reach_state_routing() {
    // The native browser owns panel messages. They are intercepted before
    // routing, so a control request can never open a page as a side effect of
    // being rejected, and an unauthenticated request can never mutate state.
    for session in [None, Some("s")] {
        let mut state = AppState::default();
        if let Some(session_id) = session {
            state = apply_action(
                state,
                ChatAction::SetActiveSession {
                    session_id: session_id.into(),
                },
            );
        }
        let before = state
            .session_states
            .get("s")
            .and_then(|s| s.browser_panel.clone());
        for message in [
            ServerMessage::PanelNavigate {
                request_id: "req".into(),
                session_id: session.map(str::to_owned),
                url: "https://example.test".into(),
                title: "Example".into(),
            },
            ServerMessage::PanelCancel {
                request_id: "req".into(),
                session_id: session.unwrap_or("s").into(),
            },
        ] {
            let (next, _, actions) =
                drive(state.clone(), StreamingAccumulators::default(), message);
            assert!(actions.is_empty());
            assert_eq!(
                next.session_states
                    .get("s")
                    .and_then(|s| s.browser_panel.clone()),
                before
            );
        }
    }
}

#[test]
fn connection_retry_routes_to_its_session_and_clears_on_recovery() {
    let mut app = AppState {
        active_session_id: Some("foreground".into()),
        ..Default::default()
    };
    app.session_states
        .insert("foreground".into(), Default::default());
    let status = ri_sdk::protocol::ConnectionRetryStatus {
        attempt: 2,
        max_attempts: 4,
        delay_ms: 1000,
        reason: "Connection failed".into(),
    };
    let (app, acc, _) = drive(
        app,
        StreamingAccumulators::default(),
        ServerMessage::ConnectionRetry {
            session_id: "background".into(),
            status: Some(status.clone()),
        },
    );
    assert_eq!(
        app.session_states["background"].connection_retry,
        Some(status)
    );
    assert!(app.session_states["foreground"].connection_retry.is_none());
    let (app, _, _) = drive(
        app,
        acc,
        ServerMessage::ConnectionRetry {
            session_id: "background".into(),
            status: None,
        },
    );
    assert!(app.session_states["background"].connection_retry.is_none());
}

#[test]
fn connection_retry_clears_on_disconnect() {
    let mut app = AppState::default();
    let session = crate::state::SessionState {
        connection_retry: Some(ri_sdk::protocol::ConnectionRetryStatus {
            attempt: 2,
            max_attempts: 4,
            delay_ms: 1000,
            reason: "Connection failed".into(),
        }),
        ..Default::default()
    };
    app.session_states.insert("s".into(), session);
    let app = apply_action(
        app,
        ChatAction::SetStatus {
            status: ConnectionStatus::Disconnected,
        },
    );
    assert!(app.session_states["s"].connection_retry.is_none());
}

#[test]
fn stream_reset_routes_to_its_session_and_resets_partial_parsers() {
    let app = AppState::default();
    let mut acc = StreamingAccumulators {
        streaming_session_stack: vec!["foreground".into()],
        artifact_block_acc: "partial artifact".into(),
        artifact_block_in_progress: true,
        pdf_fill_acc: "partial pdf".into(),
        pdf_fill_in_progress: true,
        ..StreamingAccumulators::default()
    };
    let actions = handle_server_message(
        &ServerMessage::StreamReset {
            session_id: "background".into(),
        },
        &mut acc,
        &app,
    );
    assert!(
        matches!(&actions[..], [ChatAction::StreamReset { session_id }] if session_id == "background")
    );
    assert_eq!(acc.artifact_block_acc, "partial artifact");
    handle_server_message(
        &ServerMessage::StreamReset {
            session_id: "foreground".into(),
        },
        &mut acc,
        &app,
    );
    assert!(acc.artifact_block_acc.is_empty());
    assert!(!acc.artifact_block_in_progress);
    assert!(acc.pdf_fill_acc.is_empty());
    assert!(!acc.pdf_fill_in_progress);
    assert_eq!(acc.current_streaming_session_id(), Some("foreground"));
}

/// A refused ceiling is answered with `Error { InvalidRequest }`, and the reason
/// has to land under the editor that asked for it — the editor stays open, since
/// nothing was stored.
#[test]
fn a_refused_ceiling_shows_its_reason_where_the_editor_is() {
    let app = AppState {
        ceiling_target: Some(crate::state::CeilingTarget {
            provider: "openai".into(),
            window: ri_sdk::protocol::LimitWindow::FiveHour,
        }),
        ..AppState::default()
    };
    let (next, _, _) = drive(
        app,
        StreamingAccumulators::default(),
        ServerMessage::error(
            ri_sdk::protocol::ErrorCode::InvalidRequest,
            "Provider 'openai' has no 5-hour window: api key is billed by the token, not over a window",
        ),
    );
    let message = next.limits_error.expect("the reason shows on the page");
    assert!(message.contains("has no 5-hour window"), "{message}");
    assert!(
        next.ceiling_target.is_some(),
        "the editor stays open, because nothing was stored"
    );
}

/// Every other error keeps to itself: an editor left open is not an invitation
/// for unrelated failures to appear under it.
#[test]
fn an_unrelated_failure_does_not_land_in_the_ceiling_editor() {
    let app = AppState {
        ceiling_target: Some(crate::state::CeilingTarget {
            provider: "anthropic".into(),
            window: ri_sdk::protocol::LimitWindow::Weekly,
        }),
        ..AppState::default()
    };
    let (next, _, _) = drive(
        app,
        StreamingAccumulators::default(),
        ServerMessage::error(
            ri_sdk::protocol::ErrorCode::InternalError,
            "engine unavailable",
        ),
    );
    assert_eq!(next.limits_error, None, "not a ceiling complaint");
}

/// Archiving can leave a worktree behind. The server says so with `Notice`,
/// which is a toast: the archive itself worked, so nothing may be appended to
/// the transcript as a failed turn.
#[test]
fn a_retained_worktree_is_a_toast_not_a_chat_error() {
    let app = AppState {
        active_session_id: Some("sess".into()),
        ..AppState::default()
    };
    let text = "Session archived; retained worktree (dirty) at /tmp/wt";
    let (next, _, actions) = drive(
        app,
        StreamingAccumulators::default(),
        ServerMessage::notice(text),
    );
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, ChatAction::Error { .. })),
        "{actions:?}"
    );
    // The notice is now a toast: same message, dismissible, and out of the
    // transcript's way.
    assert_eq!(
        next.toasts.last().map(|toast| toast.message.as_str()),
        Some(text)
    );
}
