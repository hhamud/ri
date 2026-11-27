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

/// Whether this action ends a turn in a way that leaves a session waiting on the
/// reader, which is the moment the desktop cue is for.
///
/// `InteractionComplete` is the normal finish and arrives even for a session
/// this window is not showing, so it always counts. An `Error` ends a turn only
/// while one is running: a failure report that arrives against an idle session
/// (a rejected side request, say) does not deserve a ping. Interrupts are
/// skipped because the reader caused them and is already looking.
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
