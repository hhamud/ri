//! Multi-session integration tests against a real in-process `ri_server_host`
//! server AND stateful model-based `proptest` fuzzing of the desktop session
//! adoption, prompt queueing, and event routing state machine.
//!
//! Unlike the GPUI visual-capture suite, these tests run under plain
//! `cargo test -p ri_desktop_app` so every test run exercises both real
//! client↔server multi-session interleavings and randomized state-machine
//! exploration.

use std::collections::{HashMap, HashSet, VecDeque};

use proptest::prelude::*;
use ri_sdk::protocol::{
    ClientMessage, ErrorCode, HistoryEntry, PromptMode, ServerMessage, SessionSummaryData,
};

use super::{PendingNewSession, authenticated_opens_session};
use crate::state::{
    AppState, ChatAction, MessageRole, StreamingAccumulators, apply_action, handle_server_message,
};

/// Minimal headless mirror of `RiApp`'s session-adoption, pending-prompt, and
/// outgoing-command logic wired directly to the production `handle_server_message`,
/// `apply_action`, and `authenticated_opens_session` functions.
struct DesktopSessionMachine {
    state: AppState,
    accumulators: StreamingAccumulators,
    pending_new_session: Option<PendingNewSession>,
    pending_prompts: VecDeque<String>,
    sent: Vec<ClientMessage>,
}

impl DesktopSessionMachine {
    fn new() -> Self {
        Self {
            state: AppState::default(),
            accumulators: StreamingAccumulators::default(),
            pending_new_session: None,
            pending_prompts: VecDeque::new(),
            sent: Vec::new(),
        }
    }

    fn dispatch(&mut self, action: ChatAction) {
        self.state = apply_action(self.state.clone(), action);
    }

    fn begin_pending_new_session(&mut self) {
        let mut known_sessions = HashSet::new();
        if let Some(active) = &self.state.active_session_id {
            known_sessions.insert(active.clone());
        }
        for id in self.state.session_states.keys() {
            known_sessions.insert(id.clone());
        }
        for summary in &self.state.sessions {
            known_sessions.insert(summary.session_id.clone());
        }
        if let Some(existing) = &self.pending_new_session {
            known_sessions.extend(existing.known_sessions.iter().cloned());
        }
        self.pending_new_session = Some(PendingNewSession { known_sessions });
    }

    /// Mirrors `RiApp::start_new_session_in`: marks `pending_new_session` while
    /// keeping `active_session_id` untouched until the fresh session authenticates.
    fn start_new_session(&mut self) -> ClientMessage {
        self.begin_pending_new_session();
        let msg = ClientMessage::NewSession;
        self.sent.push(msg.clone());
        msg
    }

    fn select_session(&mut self, session_id: String) -> ClientMessage {
        self.pending_new_session = None;
        self.pending_prompts.clear();
        self.dispatch(ChatAction::SetActiveSession {
            session_id: session_id.clone(),
        });
        let msg = ClientMessage::AttachSession {
            session_id: Some(session_id),
        };
        self.sent.push(msg.clone());
        msg
    }

    /// Mirrors switching to a workspace that has no sessions yet.
    fn clear_active_session(&mut self) {
        self.pending_new_session = None;
        self.pending_prompts.clear();
        self.state.active_session_id = None;
    }

    /// Mirrors `RiApp::submit_prompt` / `RiApp::send_content`.
    fn submit_prompt(&mut self, content: String) -> Vec<ClientMessage> {
        let mut emitted = Vec::new();
        if self.pending_new_session.is_some() {
            self.pending_prompts.push_back(content);
            return emitted;
        }
        let Some(session_id) = self.state.active_session_id.clone() else {
            self.pending_prompts.push_back(content);
            emitted.push(self.start_new_session());
            return emitted;
        };
        emitted.push(self.send_content(session_id, content, PromptMode::Steer));
        emitted
    }

    fn send_content(
        &mut self,
        session_id: String,
        content: String,
        mode: PromptMode,
    ) -> ClientMessage {
        self.dispatch(ChatAction::SendMessage {
            session_id: session_id.clone(),
            content: content.clone(),
            mode: Some(mode.clone()),
            artifact_chip: None,
            content_blocks: None,
        });
        let msg = ClientMessage::Prompt {
            content,
            session_id: Some(session_id),
            attachments: None,
            mode,
        };
        self.sent.push(msg.clone());
        msg
    }

    fn interrupt(&mut self) -> ClientMessage {
        if let Some(sid) = self.state.active_session_id.clone() {
            let msg = ClientMessage::InterruptSession {
                session_id: sid.clone(),
            };
            self.sent.push(msg.clone());
            self.dispatch(ChatAction::Interrupted { session_id: sid });
            msg
        } else {
            let msg = ClientMessage::Interrupt;
            self.sent.push(msg.clone());
            msg
        }
    }

    /// Mirrors `RiApp::on_transport(TransportEvent::Message(..))`.
    fn on_server_message(&mut self, msg: &ServerMessage) -> Vec<ClientMessage> {
        let mut emitted = Vec::new();
        let known_before_auth = self.state.session_states.contains_key(match msg {
            ServerMessage::Authenticated { session_id, .. } => session_id.as_str(),
            _ => "",
        });
        let actions = handle_server_message(msg, &mut self.accumulators, &self.state);
        for action in actions {
            self.dispatch(action);
        }
        match msg {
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
                if opens {
                    self.pending_new_session = None;
                    self.dispatch(ChatAction::SetActiveSession {
                        session_id: session_id.clone(),
                    });
                    let mut first = true;
                    while let Some(prompt) = self.pending_prompts.pop_front() {
                        let mode = if first {
                            first = false;
                            PromptMode::Steer
                        } else {
                            PromptMode::FollowUp
                        };
                        emitted.push(self.send_content(session_id.clone(), prompt, mode));
                    }
                }
            }
            ServerMessage::SessionInWorkspaceCreationFailed { .. } => {
                self.pending_new_session = None;
                self.pending_prompts.clear();
            }
            _ => {}
        }
        emitted
    }
}

// ---------------------------------------------------------------------------
// Part 3a: Stateful model-based proptest fuzzing of the desktop state machine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Step {
    UserClickNewSession,
    UserSelectKnown(usize),
    UserClearActive,
    UserSubmitPrompt,
    UserInterrupt,
    ServerAuthNewSession,
    ServerAuthKnown {
        idx: usize,
        history_replay_expected: bool,
    },
    ServerHistoryBatch {
        idx: usize,
        tagged: bool,
    },
    ServerStreamChunk(usize),
    ServerInteractionComplete(usize),
    ServerCreationRefused,
    ServerUnrelatedError,
    ServerSessionsList,
}

fn step_strategy() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => Just(Step::UserClickNewSession),
        2 => (0usize..8).prop_map(Step::UserSelectKnown),
        1 => Just(Step::UserClearActive),
        4 => Just(Step::UserSubmitPrompt),
        2 => Just(Step::UserInterrupt),
        3 => Just(Step::ServerAuthNewSession),
        4 => ((0usize..8), any::<bool>()).prop_map(|(idx, history_replay_expected)| {
            Step::ServerAuthKnown {
                idx,
                history_replay_expected,
            }
        }),
        3 => ((0usize..8), any::<bool>()).prop_map(|(idx, tagged)| {
            Step::ServerHistoryBatch { idx, tagged }
        }),
        3 => (0usize..8).prop_map(Step::ServerStreamChunk),
        2 => (0usize..8).prop_map(Step::ServerInteractionComplete),
        1 => Just(Step::ServerCreationRefused),
        1 => Just(Step::ServerUnrelatedError),
        2 => Just(Step::ServerSessionsList),
    ]
}

fn make_history_entry(content: &str) -> HistoryEntry {
    HistoryEntry {
        role: ri_sdk::session::MessageRole::User,
        content: content.to_string(),
        content_blocks: None,
        tool_calls: None,
        tool_call_id: None,
        reasoning: None,
        tool_presentation: None,
        tool_success: None,
        entry_index: Some(0),
        entry_id: Some(format!("hist-{content}")),
        created_at: None,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn desktop_multi_session_state_machine_never_diverts_prompts_or_hijacks_active_session(
        steps in proptest::collection::vec(step_strategy(), 15..55)
    ) {
        let mut machine = DesktopSessionMachine::new();
        let mut server_sessions: Vec<String> = vec!["s-0".to_string()];
        // Boot into an initial known session `s-0`.
        let boot_auth = ServerMessage::Authenticated {
            session_id: "s-0".to_string(),
            model: "test-model".to_string(),
            thinking_level: Some("high".to_string()),
            agent_id: None,
            history_replay_expected: true,
        };
        machine.on_server_message(&boot_auth);
        prop_assert_eq!(machine.state.active_session_id.as_deref(), Some("s-0"));

        let mut next_session_num: usize = 1;
        let mut next_prompt_num: usize = 1;
        // For every prompt queued while pending_new_session was active, record the
        // set of sessions that already existed when the prompt was queued so we can
        // prove it is NEVER sent to any pre-existing session.
        let mut forbidden_targets: HashMap<String, HashSet<String>> = HashMap::new();
        // Record the exact session each emitted prompt was sent to, to prove strict
        // transcript isolation across all sessions.
        let mut prompt_target: HashMap<String, String> = HashMap::new();
        let mut interrupted_sessions: HashSet<String> = HashSet::new();

        for (step_idx, step) in steps.into_iter().enumerate() {
            let active_before = machine.state.active_session_id.clone();
            let pending_before = machine.pending_new_session.is_some();

            match step {
                Step::UserClickNewSession => {
                    machine.start_new_session();
                    prop_assert!(machine.pending_new_session.is_some());
                    prop_assert_eq!(&machine.state.active_session_id, &active_before);
                }
                Step::UserSelectKnown(idx) => {
                    let target = server_sessions[idx % server_sessions.len()].clone();
                    machine.select_session(target.clone());
                    prop_assert_eq!(machine.state.active_session_id.as_deref(), Some(target.as_str()));
                    prop_assert!(machine.pending_new_session.is_none());
                    prop_assert!(machine.pending_prompts.is_empty());
                }
                Step::UserClearActive => {
                    machine.clear_active_session();
                    prop_assert!(machine.state.active_session_id.is_none());
                    prop_assert!(machine.pending_new_session.is_none());
                }
                Step::UserSubmitPrompt => {
                    let prompt = format!("prompt-{next_prompt_num}");
                    next_prompt_num += 1;
                    let pending_known = machine
                        .pending_new_session
                        .as_ref()
                        .map(|p| p.known_sessions.clone());
                    let no_active = machine.state.active_session_id.is_none();

                    let emitted = machine.submit_prompt(prompt.clone());

                    if let Some(known) = pending_known {
                        // Must queue without sending to any pre-existing session.
                        prop_assert!(emitted.is_empty());
                        forbidden_targets.insert(prompt, known);
                    } else if no_active {
                        // Implicitly starts a new session and queues the prompt.
                        prop_assert!(matches!(emitted.as_slice(), [ClientMessage::NewSession]));
                        let known = machine
                            .pending_new_session
                            .as_ref()
                            .unwrap()
                            .known_sessions
                            .clone();
                        forbidden_targets.insert(prompt, known);
                    } else {
                        // Immediately sent to the active session with explicit session_id.
                        prop_assert_eq!(emitted.len(), 1);
                        let ClientMessage::Prompt {
                            content,
                            session_id: Some(target),
                            ..
                        } = &emitted[0]
                        else {
                            return Err(TestCaseError::fail("expected explicit session_id on Prompt"));
                        };
                        prop_assert_eq!(content, &prompt);
                        prop_assert_eq!(Some(target.as_str()), active_before.as_deref());
                        prompt_target.insert(prompt, target.clone());
                    }
                }
                Step::UserInterrupt => {
                    let msg = machine.interrupt();
                    match (&active_before, msg) {
                        (Some(expected), ClientMessage::InterruptSession { session_id }) => {
                            prop_assert_eq!(&session_id, expected);
                            interrupted_sessions.insert(session_id);
                        }
                        (None, ClientMessage::Interrupt) => {}
                        other => {
                            return Err(TestCaseError::fail(format!(
                                "interrupt targeting mismatch: {other:?}"
                            )));
                        }
                    }
                }
                Step::ServerAuthNewSession => {
                    let fresh_id = format!("s-{next_session_num}");
                    next_session_num += 1;
                    server_sessions.push(fresh_id.clone());
                    let expected_queue: Vec<String> =
                        machine.pending_prompts.iter().cloned().collect();
                    let should_open = pending_before || active_before.is_none();

                    let emitted = machine.on_server_message(&ServerMessage::Authenticated {
                        session_id: fresh_id.clone(),
                        model: "test-model".to_string(),
                        thinking_level: Some("high".to_string()),
                        agent_id: None,
                        history_replay_expected: true,
                    });

                    if should_open {
                        prop_assert_eq!(
                            machine.state.active_session_id.as_deref(),
                            Some(fresh_id.as_str()),
                            "fresh session must be adopted when waiting or no session is active"
                        );
                        prop_assert!(machine.pending_new_session.is_none());
                        prop_assert!(machine.pending_prompts.is_empty());
                        prop_assert_eq!(emitted.len(), expected_queue.len());
                        for (i, (msg, expected_text)) in
                            emitted.iter().zip(expected_queue.iter()).enumerate()
                        {
                            let ClientMessage::Prompt {
                                content,
                                session_id: Some(target),
                                mode,
                                ..
                            } = msg
                            else {
                                return Err(TestCaseError::fail(
                                    "flushed prompt must carry explicit session_id",
                                ));
                            };
                            prop_assert_eq!(content, expected_text);
                            prop_assert_eq!(target, &fresh_id);
                            if i == 0 {
                                prop_assert_eq!(mode, &PromptMode::Steer);
                            } else {
                                prop_assert_eq!(mode, &PromptMode::FollowUp);
                            }
                            if let Some(forbidden) = forbidden_targets.get(content) {
                                prop_assert!(
                                    !forbidden.contains(target),
                                    "queued prompt {} diverted into pre-existing session {}",
                                    content,
                                    target
                                );
                            }
                            prompt_target.insert(content.clone(), target.clone());
                        }
                    } else {
                        // A session was already active and no creation was pending.
                        prop_assert_eq!(&machine.state.active_session_id, &active_before);
                        prop_assert!(emitted.is_empty());
                    }
                }
                Step::ServerAuthKnown {
                    idx,
                    history_replay_expected,
                } => {
                    let known_id = server_sessions[idx % server_sessions.len()].clone();
                    let was_known_to_desktop = machine.state.session_states.contains_key(&known_id)
                        || machine
                            .pending_new_session
                            .as_ref()
                            .is_some_and(|p| p.known_sessions.contains(&known_id));
                    let emitted = machine.on_server_message(&ServerMessage::Authenticated {
                        session_id: known_id.clone(),
                        model: "test-model".to_string(),
                        thinking_level: Some("high".to_string()),
                        agent_id: None,
                        history_replay_expected,
                    });

                    if was_known_to_desktop {
                        // Core anti-hijack invariant: an Authenticated event for any
                        // session already known to the desktop NEVER changes
                        // active_session_id, NEVER steals pending_new_session, and
                        // NEVER flushes pending prompts.
                        prop_assert_eq!(
                            &machine.state.active_session_id,
                            &active_before,
                            "background Authenticated for known session {} hijacked active_session_id",
                            known_id
                        );
                        prop_assert_eq!(
                            machine.pending_new_session.is_some(),
                            pending_before,
                            "background Authenticated for known session {} cleared pending_new_session",
                            known_id
                        );
                        prop_assert!(
                            emitted.is_empty(),
                            "background Authenticated for known session {} flushed queued prompts",
                            known_id
                        );
                    } else {
                        // If desktop hadn't learned about this server session yet, any
                        // flushed prompt must still never hit a forbidden pre-existing session.
                        for msg in emitted {
                            if let ClientMessage::Prompt {
                                content,
                                session_id: Some(target),
                                ..
                            } = msg
                            {
                                if let Some(forbidden) = forbidden_targets.get(&content) {
                                    prop_assert!(!forbidden.contains(&target));
                                }
                                prompt_target.insert(content, target);
                            }
                        }
                    }
                }
                Step::ServerHistoryBatch { idx, tagged } => {
                    let sid = server_sessions[idx % server_sessions.len()].clone();
                    let collecting_before =
                        machine.accumulators.history_collecting_for_session_id.clone();
                    let marker = if tagged {
                        format!("tagged-history-{step_idx}-for-{sid}")
                    } else {
                        format!("untagged-history-{step_idx}")
                    };
                    let emitted = machine.on_server_message(&ServerMessage::HistoryBatch {
                        session_id: tagged.then(|| sid.clone()),
                        entries: vec![make_history_entry(&marker)],
                    });
                    prop_assert!(emitted.is_empty());
                    prop_assert_eq!(&machine.state.active_session_id, &active_before);
                    prop_assert_eq!(machine.pending_new_session.is_some(), pending_before);
                    if tagged {
                        // A tagged HistoryBatch for `sid` must NEVER clear an unrelated
                        // session's `history_collecting_for_session_id`.
                        if let Some(ref other) = collecting_before
                            && other != &sid
                        {
                            prop_assert_eq!(
                                machine.accumulators.history_collecting_for_session_id.as_deref(),
                                Some(other.as_str())
                            );
                        }
                        // And `marker` must never appear in any session other than `sid`.
                        for (other_sid, sess) in &machine.state.session_states {
                            if other_sid != &sid {
                                prop_assert!(
                                    !sess.messages.iter().any(|m| m.content == marker),
                                    "tagged HistoryBatch for {} leaked into {}",
                                    sid,
                                    other_sid
                                );
                            }
                        }
                    }
                }
                Step::ServerStreamChunk(idx) => {
                    let sid = server_sessions[idx % server_sessions.len()].clone();
                    let emitted = machine.on_server_message(&ServerMessage::MessageChunk {
                        content: format!("chunk-for-{sid} "),
                        reasoning: None,
                        session_id: sid,
                    });
                    prop_assert!(emitted.is_empty());
                    prop_assert_eq!(&machine.state.active_session_id, &active_before);
                    prop_assert_eq!(machine.pending_new_session.is_some(), pending_before);
                }
                Step::ServerInteractionComplete(idx) => {
                    let sid = server_sessions[idx % server_sessions.len()].clone();
                    let emitted = machine.on_server_message(
                        &ServerMessage::interaction_complete_attributed(
                            ri_sdk::protocol::TokenUsage {
                                prompt_tokens: 0,
                                completion_tokens: 0,
                                total_tokens: 0,
                                cache_hit_tokens: 0,
                                cache_miss_tokens: 0,
                            },
                            "test-model",
                            Some("test".to_string()),
                            Some(sid),
                        ),
                    );
                    prop_assert!(emitted.is_empty());
                    prop_assert_eq!(&machine.state.active_session_id, &active_before);
                    prop_assert_eq!(machine.pending_new_session.is_some(), pending_before);
                }
                Step::ServerCreationRefused => {
                    machine.on_server_message(&ServerMessage::SessionInWorkspaceCreationFailed {
                        code: ErrorCode::InvalidMessage,
                        message: "workspace missing".to_string(),
                    });
                    prop_assert!(machine.pending_new_session.is_none());
                    prop_assert!(machine.pending_prompts.is_empty());
                }
                Step::ServerUnrelatedError => {
                    let emitted = machine.on_server_message(&ServerMessage::error(
                        ErrorCode::InternalError,
                        "transient background error",
                    ));
                    prop_assert!(emitted.is_empty());
                    prop_assert_eq!(&machine.state.active_session_id, &active_before);
                    prop_assert_eq!(machine.pending_new_session.is_some(), pending_before);
                }
                Step::ServerSessionsList => {
                    let sessions = server_sessions
                        .iter()
                        .map(|id| SessionSummaryData {
                            session_id: id.clone(),
                            name: id.clone(),
                            message_count: 0,
                            created_at: "2026-01-01T00:00:00Z".to_string(),
                            is_pinned: false,
                            run_state: Default::default(),
                            workspace_id: "general".to_string(),
                            is_archived: false,
                            parent_session_id: None,
                            access_mode: Default::default(),
                        })
                        .collect();
                    let emitted = machine.on_server_message(&ServerMessage::SessionsList { sessions });
                    prop_assert!(emitted.is_empty());
                    prop_assert_eq!(&machine.state.active_session_id, &active_before);
                    prop_assert_eq!(machine.pending_new_session.is_some(), pending_before);
                }
            }

            // Global transcript isolation invariant after every single step:
            // Every sent prompt must live ONLY in its intended target session
            // (in either `messages` or `queued_prompts` while processing), and
            // must NEVER appear in any other session's messages or queue.
            for (prompt, target_sid) in &prompt_target {
                for (sid, sess) in &machine.state.session_states {
                    let present = sess
                        .messages
                        .iter()
                        .any(|m| m.role == MessageRole::User && &m.content == prompt)
                        || sess.queued_prompts.iter().any(|q| &q.content == prompt);
                    if sid == target_sid {
                        if !interrupted_sessions.contains(target_sid) {
                            prop_assert!(
                                present,
                                "prompt {} missing from its target session {}",
                                prompt,
                                target_sid
                            );
                        }
                    } else {
                        prop_assert!(
                            !present,
                            "prompt {} for {} leaked into session {}",
                            prompt,
                            target_sid,
                            sid
                        );
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Part 2: Real client (TransportHandle + desktop state machine) <-> real
// `ri_server::server::Server` multi-session integration tests
// ---------------------------------------------------------------------------

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod real_server_integration {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    use crate::platform::config::BootstrapConfig;
    use crate::platform::credentials::CredentialStore;
    use crate::state::ConnectionStatus;
    use crate::transport::{TransportEvent, TransportHandle};

    /// What the fake provider needs to read back out of a captured request.
    /// Spelled out here instead of reusing the engine's own types: a mock that
    /// borrows the parser's schema cannot catch a schema mistake.
    #[derive(serde::Deserialize)]
    struct CapturedBody {
        #[serde(default)]
        messages: Vec<CapturedMessage>,
    }

    #[derive(serde::Deserialize)]
    struct CapturedMessage {
        #[serde(default)]
        content: Option<CapturedContent>,
    }

    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum CapturedContent {
        Text(String),
        Parts(Vec<CapturedPart>),
    }

    #[derive(serde::Deserialize)]
    struct CapturedPart {
        #[serde(default)]
        text: Option<String>,
    }

    fn extract_last_user_message(body: &str) -> String {
        let Ok(captured) = serde_json::from_str::<CapturedBody>(body) else {
            return String::new();
        };
        let Some(last) = captured.messages.last() else {
            return String::new();
        };
        match last.content.as_ref() {
            Some(CapturedContent::Text(text)) => text.clone(),
            Some(CapturedContent::Parts(parts)) => parts
                .iter()
                .filter_map(|part| part.text.as_deref())
                .collect::<String>(),
            None => String::new(),
        }
    }

    /// The fake provider answers with whatever the last user message said, so
    /// the scrape has to survive every shape the engine may send.
    #[test]
    fn the_fake_provider_reads_the_last_user_message_back_out() {
        let text = extract_last_user_message(
            r#"{"messages":[{"role":"user","content":"first"},{"role":"assistant","content":null},{"role":"user","content":"delay:5"}]}"#,
        );
        assert_eq!(text, "delay:5");

        let parts = extract_last_user_message(
            r#"{"messages":[{"role":"user","content":[{"type":"text","text":"two "},{"type":"text","text":"parts"}]}]}"#,
        );
        assert_eq!(parts, "two parts");

        assert_eq!(extract_last_user_message(r#"{"messages":[]}"#), "");
        assert_eq!(
            extract_last_user_message(r#"{"messages":[{"role":"user"}]}"#),
            ""
        );
        assert_eq!(extract_last_user_message("not json"), "");
    }

    /// One SSE chunk of the fake provider's reply, in the provider's wire shape.
    #[derive(serde::Serialize)]
    struct MockChunk {
        choices: Vec<MockChoice>,
        usage: MockUsage,
    }

    #[derive(serde::Serialize)]
    struct MockChoice {
        index: u32,
        delta: MockDelta,
        finish_reason: &'static str,
    }

    #[derive(serde::Serialize)]
    struct MockDelta {
        content: String,
    }

    #[derive(serde::Serialize)]
    struct MockUsage {
        prompt_tokens: u32,
        completion_tokens: u32,
        total_tokens: u32,
        prompt_cache_hit_tokens: u32,
    }

    fn mock_chunk(output: String) -> String {
        serde_json::to_string(&MockChunk {
            choices: vec![MockChoice {
                index: 0,
                delta: MockDelta { content: output },
                finish_reason: "stop",
            }],
            usage: MockUsage {
                prompt_tokens: 10,
                completion_tokens: 3,
                total_tokens: 13,
                prompt_cache_hit_tokens: 0,
            },
        })
        .expect("a mock chunk always serializes")
    }

    async fn serve_mock_sse_provider(listener: TcpListener, mut stop: oneshot::Receiver<()>) {
        loop {
            tokio::select! {
                _ = &mut stop => break,
                accepted = listener.accept() => {
                    let Ok((mut socket, _)) = accepted else { break };
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let header_end = loop {
                            let n = match socket.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => n,
                            };
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos + 4;
                            }
                        };
                        let headers = String::from_utf8_lossy(&buf[..header_end]);
                        if headers.starts_with("GET ") {
                            let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"data\":[]}";
                            let _ = socket.write_all(resp.as_bytes()).await;
                            return;
                        }
                        let content_len: usize = headers
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        while buf.len() < header_end + content_len {
                            let n = match socket.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => n,
                            };
                            buf.extend_from_slice(&chunk[..n]);
                        }
                        let body = String::from_utf8_lossy(&buf[header_end..header_end + content_len]);
                        let user = extract_last_user_message(&body);
                        if let Some(ms) = user.strip_prefix("delay:")
                            && let Ok(ms) = ms.trim().parse::<u64>()
                        {
                            tokio::time::sleep(Duration::from_millis(ms)).await;
                        }
                        let output = format!("answer:{user}");
                        let payload = mock_chunk(output);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {payload}\n\ndata: [DONE]\n\n"
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                    });
                }
            }
        }
    }

    struct RealWorld {
        transport: TransportHandle,
        machine: DesktopSessionMachine,
        server_stop: oneshot::Sender<()>,
        server_task: tokio::task::JoinHandle<anyhow::Result<()>>,
        provider_stop: oneshot::Sender<()>,
        provider_task: tokio::task::JoinHandle<()>,
        _dir: tempfile::TempDir,
    }

    impl RealWorld {
        async fn boot() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let provider_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let provider_url = format!("http://{}/v1", provider_listener.local_addr().unwrap());
            let (provider_stop, provider_rx) = oneshot::channel();
            let provider_task =
                tokio::spawn(serve_mock_sse_provider(provider_listener, provider_rx));

            let config = ri_sdk::ServerConfig {
                auth_token: None,
                model: ri_sdk::ModelConfig {
                    api_url: provider_url,
                    model: "test-model".to_string(),
                    api_key: Some("test-secret".to_string()),
                    ..Default::default()
                },
                ..Default::default()
            };
            let server = ri_server::server::Server::new_with_database(
                config,
                dir.path().join("desktop-integration.db"),
            )
            .await
            .unwrap();

            let server_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let backend = format!("http://{}", server_listener.local_addr().unwrap());
            let (server_stop, server_rx) = oneshot::channel();
            let server_task = tokio::spawn(server.serve_with_shutdown(server_listener, async {
                let _ = server_rx.await;
            }));

            let transport = TransportHandle::start(
                BootstrapConfig {
                    backend: Some(backend.clone()),
                    ..Default::default()
                },
                CredentialStore::for_backend(&backend),
            );
            transport.connect(None);

            let mut world = Self {
                transport,
                machine: DesktopSessionMachine::new(),
                server_stop,
                server_task,
                provider_stop,
                provider_task,
                _dir: dir,
            };

            // Wait for the real TransportHandle to complete WebSocket + RPC initialize.
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    match world.transport.events.recv().await.unwrap() {
                        TransportEvent::Status(ConnectionStatus::Connected) => break,
                        TransportEvent::Message(msg) => {
                            for out in world.machine.on_server_message(&msg) {
                                world.transport.send(out);
                            }
                        }
                        TransportEvent::Status(_) | TransportEvent::Error(_) => {}
                    }
                }
            })
            .await
            .expect("desktop transport must connect to real ri_server_host");

            world
        }

        async fn pump_until(
            &mut self,
            timeout: Duration,
            mut pred: impl FnMut(&DesktopSessionMachine, &ServerMessage) -> bool,
        ) {
            tokio::time::timeout(timeout, async {
                loop {
                    match self.transport.events.recv().await.unwrap() {
                        TransportEvent::Message(msg) => {
                            let emitted = self.machine.on_server_message(&msg);
                            for out in emitted {
                                self.transport.send(out);
                            }
                            if pred(&self.machine, &msg) {
                                break;
                            }
                        }
                        TransportEvent::Status(_) | TransportEvent::Error(_) => {}
                    }
                }
            })
            .await
            .expect("timed out waiting for expected real server state");
        }

        async fn shutdown(self) {
            self.transport.disconnect();
            let _ = self.server_stop.send(());
            let _ = self.provider_stop.send(());
            let _ = tokio::time::timeout(Duration::from_secs(5), self.server_task).await;
            let _ = tokio::time::timeout(Duration::from_secs(5), self.provider_task).await;
        }
    }

    #[tokio::test]
    async fn real_server_new_session_while_another_session_streams_stays_isolated() {
        let mut world = RealWorld::boot().await;

        // 1. Create Session A over real WebSocket RPC.
        let cmd = world.machine.start_new_session();
        world.transport.send(cmd);
        world
            .pump_until(Duration::from_secs(10), |m, _| {
                m.state.active_session_id.is_some()
            })
            .await;
        let session_a = world.machine.state.active_session_id.clone().unwrap();

        // 2. Start a slow turn on Session A (`delay:450`) so Session A stays actively
        //    running when we open Session B.
        for cmd in world.machine.submit_prompt("delay:450".to_string()) {
            world.transport.send(cmd);
        }

        // 3. While Session A is in flight, create Session B and IMMEDIATELY submit a
        //    prompt before Session B's Authenticated reply arrives.
        let new_cmd = world.machine.start_new_session();
        world.transport.send(new_cmd);
        let immediate = world
            .machine
            .submit_prompt("prompt-for-session-b".to_string());
        assert!(
            immediate.is_empty(),
            "prompt submitted while NewSession is pending must queue instead of diverting to Session A"
        );
        assert_eq!(world.machine.pending_prompts.len(), 1);

        // 4. Pump real server events until BOTH Session A and Session B complete.
        let mut session_b: Option<String> = None;
        let mut done_a = false;
        let mut done_b = false;
        let mut saw_tagged_history_a = false;

        world
            .pump_until(Duration::from_secs(15), |m, msg| {
                if session_b.is_none()
                    && let Some(active) = &m.state.active_session_id
                    && active != &session_a
                {
                    session_b = Some(active.clone());
                }
                // Once Session B is adopted, background events from Session A must
                // NEVER hijack active_session_id back to Session A!
                if let Some(ref sb) = session_b {
                    assert_eq!(
                        m.state.active_session_id.as_deref(),
                        Some(sb.as_str()),
                        "background event {msg:?} hijacked active_session_id away from {sb}"
                    );
                }
                match msg {
                    ServerMessage::HistoryBatch {
                        session_id: Some(sid),
                        ..
                    } if sid == &session_a => {
                        saw_tagged_history_a = true;
                    }
                    ServerMessage::InteractionComplete {
                        session_id: Some(sid),
                        ..
                    } => {
                        if sid == &session_a {
                            done_a = true;
                        } else if session_b.as_deref() == Some(sid.as_str()) {
                            done_b = true;
                        }
                    }
                    _ => {}
                }
                done_a && done_b
            })
            .await;

        let session_b = session_b.expect("Session B must be created and adopted");
        assert_ne!(session_a, session_b);
        assert!(
            world.machine.pending_prompts.is_empty(),
            "queued prompt must have flushed automatically to Session B"
        );
        assert!(
            saw_tagged_history_a,
            "real server must broadcast tagged HistoryBatch for Session A without hijacking Session B"
        );

        // 5. Verify strict end-to-end transcript isolation in desktop AppState.
        let transcript_a: Vec<String> = world.machine.state.session_states[&session_a]
            .messages
            .iter()
            .map(|m| m.content.clone())
            .collect();
        let transcript_b: Vec<String> = world.machine.state.session_states[&session_b]
            .messages
            .iter()
            .map(|m| m.content.clone())
            .collect();

        assert!(
            transcript_a.iter().any(|c| c.contains("answer:delay:450")),
            "Session A must finish its slow turn cleanly: {transcript_a:?}"
        );
        assert!(
            !transcript_a
                .iter()
                .any(|c| c.contains("prompt-for-session-b")),
            "Session B's prompt must never appear in Session A: {transcript_a:?}"
        );
        assert!(
            transcript_b
                .iter()
                .any(|c| c.contains("answer:prompt-for-session-b")),
            "Session B must receive its own response: {transcript_b:?}"
        );
        assert!(
            !transcript_b.iter().any(|c| c.contains("delay:450")),
            "Session A's turn must never leak into Session B: {transcript_b:?}"
        );

        world.shutdown().await;
    }

    #[tokio::test]
    async fn real_server_targeted_interrupt_only_cancels_active_session() {
        let mut world = RealWorld::boot().await;

        // Create Session A and start a slow turn (`delay:500`).
        let cmd = world.machine.start_new_session();
        world.transport.send(cmd);
        world
            .pump_until(Duration::from_secs(10), |m, _| {
                m.state.active_session_id.is_some()
            })
            .await;
        let session_a = world.machine.state.active_session_id.clone().unwrap();
        for cmd in world.machine.submit_prompt("delay:500".to_string()) {
            world.transport.send(cmd);
        }

        // Create Session B while Session A is running.
        let cmd = world.machine.start_new_session();
        world.transport.send(cmd);
        world
            .pump_until(Duration::from_secs(10), |m, _| {
                m.state
                    .active_session_id
                    .as_deref()
                    .is_some_and(|id| id != session_a)
            })
            .await;
        let session_b = world.machine.state.active_session_id.clone().unwrap();

        // Start a very slow turn on Session B and immediately interrupt ONLY Session B.
        for cmd in world.machine.submit_prompt("delay:3000".to_string()) {
            world.transport.send(cmd);
        }
        let interrupt_cmd = world.machine.interrupt();
        assert!(
            matches!(interrupt_cmd, ClientMessage::InterruptSession { ref session_id } if session_id == &session_b)
        );
        world.transport.send(interrupt_cmd);
        world
            .pump_until(Duration::from_secs(5), |_, msg| {
                matches!(msg, ServerMessage::InteractionInterrupted)
            })
            .await;

        // Follow up on Session B to verify it respawned cleanly while Session A finishes.
        for cmd in world.machine.submit_prompt("after-interrupt-b".to_string()) {
            world.transport.send(cmd);
        }

        let mut done_a = false;
        let mut done_b = false;
        world
            .pump_until(Duration::from_secs(15), |_, msg| {
                if let ServerMessage::InteractionComplete {
                    session_id: Some(sid),
                    ..
                } = msg
                {
                    if sid == &session_a {
                        done_a = true;
                    } else if sid == &session_b {
                        done_b = true;
                    }
                }
                done_a && done_b
            })
            .await;

        let transcript_a: Vec<String> = world.machine.state.session_states[&session_a]
            .messages
            .iter()
            .map(|m| m.content.clone())
            .collect();
        let transcript_b: Vec<String> = world.machine.state.session_states[&session_b]
            .messages
            .iter()
            .map(|m| m.content.clone())
            .collect();

        assert!(
            transcript_a.iter().any(|c| c.contains("answer:delay:500")),
            "Interrupting Session B must NOT cancel Session A: {transcript_a:?}"
        );
        assert!(
            transcript_b
                .iter()
                .any(|c| c.contains("answer:after-interrupt-b")),
            "Session B must remain usable after targeted interrupt: {transcript_b:?}"
        );

        world.shutdown().await;
    }
}
