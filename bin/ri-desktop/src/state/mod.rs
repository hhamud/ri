mod actions;
mod model;
mod reducer;
mod routing;
mod session;

pub use actions::ChatAction;
pub use model::*;
pub use reducer::{apply_action, get_or_create_session, update_session};
pub use routing::{StreamingAccumulators, handle_server_message};
pub use session::reduce_session;

pub fn turn_wants_reader(action: &ChatAction, state: &AppState) -> bool {
    if state.completion_ping == CompletionPing::Off {
        return false;
    }
    match action {
        ChatAction::InteractionComplete { .. } => true,
        ChatAction::Error { session_id, .. } => state
            .session_states
            .get(session_id)
            .is_some_and(|session| session.is_processing || session.is_streaming),
        _ => false,
    }
}
