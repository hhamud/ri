//! The working-tree diff response has to reach the reducer with its payload
//! intact, or the panel silently shows the agent's patch instead.

use super::super::*;
use crate::state::ChatAction;
use ri_sdk::protocol::ServerMessage;
use ri_sdk::protocol::workspace::WorkspaceDiffData;

fn data() -> WorkspaceDiffData {
    WorkspaceDiffData {
        workspace_id: "ws-1".into(),
        is_git_repo: true,
        root_dir: "/repos/project".into(),
        branch: Some("main".into()),
        diff: "@@ -1 +1 @@\n-old\n+new\n".into(),
        stat: " 1 file changed".into(),
        untracked: Vec::new(),
        truncated: false,
        error: None,
    }
}

#[test]
fn a_workspace_diff_message_becomes_a_loaded_action() {
    let state = AppState::default();
    let mut acc = StreamingAccumulators::default();
    let actions = handle_server_message(
        &ServerMessage::WorkspaceDiff { diff: data() },
        &mut acc,
        &state,
    );

    let loaded = actions
        .iter()
        .find_map(|action| match action {
            ChatAction::WorkspaceDiffLoaded { diff } => Some(diff.clone()),
            _ => None,
        })
        .expect("the diff is routed to the reducer");

    assert_eq!(loaded.branch.as_deref(), Some("main"));
    assert!(loaded.diff.contains("+new"), "the patch travels verbatim");
    assert_eq!(loaded.root_dir, "/repos/project");
}
