use super::actions::ChatAction;
use super::model::{AppState, SessionState};
use super::session::reduce_session;

pub fn get_or_create_session(
    session_states: &mut std::collections::HashMap<String, SessionState>,
    session_id: &str,
) -> SessionState {
    session_states
        .entry(session_id.to_string())
        .or_default()
        .clone()
}

pub fn update_session<F>(
    session_states: &mut std::collections::HashMap<String, SessionState>,
    session_id: &str,
    updater: F,
) where
    F: FnOnce(SessionState) -> SessionState,
{
    if let Some(slot) = session_states.get_mut(session_id) {
        let current = std::mem::take(slot);
        *slot = updater(current);
    } else {
        let updated = updater(SessionState::default());
        session_states.insert(session_id.to_string(), updated);
    }
}

pub fn apply_action(state: AppState, action: ChatAction) -> AppState {
    apply_shell(state, action)
}

pub(super) fn reduce_session_action(mut state: AppState, action: ChatAction) -> AppState {
    let Some(session_id) = action.session_id() else {
        return state;
    };
    if matches!(&action, ChatAction::Chunk { .. }) {
        let already_streaming = state.session_states.get(session_id).is_some_and(|s| {
            s.is_streaming && (!s.stream_buffer.is_empty() || !s.reasoning_buffer.is_empty())
        });
        if !already_streaming {
            if let Some(existing) = state
                .sessions
                .iter_mut()
                .find(|s| s.session_id == session_id)
            {
                existing.run_state = ri_sdk::message::RunState::Running;
            } else {
                state.sessions.push(ri_sdk::protocol::SessionSummaryData {
                    session_id: session_id.to_string(),
                    name: "Untitled".into(),
                    message_count: 0,
                    created_at: chrono::Utc::now().to_rfc3339(),
                    is_pinned: false,
                    run_state: ri_sdk::message::RunState::Running,
                    workspace_id: String::new(),
                    is_archived: false,
                    parent_session_id: None,
                    access_mode: Default::default(),
                });
            }
        }
    } else if matches!(
        &action,
        ChatAction::InteractionComplete { .. } | ChatAction::Interrupted { .. }
    ) {
        for s in &mut state.sessions {
            if s.session_id == session_id {
                s.run_state = ri_sdk::message::RunState::Idle;
            }
        }
    }
    update_session(&mut state.session_states, session_id, |s| {
        reduce_session(s, &action)
    });
    state
}

mod shell;
use shell::apply_shell;

#[cfg(test)]
mod tests;
