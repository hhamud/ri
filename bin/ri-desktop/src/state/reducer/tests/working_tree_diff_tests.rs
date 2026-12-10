//! The Changes panel gained a second source: the real git working tree, as the
//! server reports it, alongside the agent's own tool-call patches.

use super::*;
use crate::state::model::DiffOrigin;
use crate::state::model::WorkspaceDiffState;
use ri_sdk::protocol::workspace::WorkspaceDiffData;

fn wire(diff: &str) -> WorkspaceDiffData {
    WorkspaceDiffData {
        workspace_id: "ws-1".into(),
        is_git_repo: true,
        root_dir: "/repos/project".into(),
        branch: Some("ri/session-1".into()),
        diff: diff.into(),
        stat: " a.txt | 2 +-".into(),
        untracked: vec!["notes.txt".into()],
        truncated: false,
        error: None,
    }
}

#[test]
fn a_working_tree_answer_lands_in_state_without_touching_the_selection() {
    let state = AppState {
        diff_file_index: 3,
        ..AppState::default()
    };
    let state = apply_action(
        state,
        ChatAction::WorkspaceDiffLoaded {
            diff: wire("patch"),
        },
    );

    let diff = state.workspace_diff.as_ref().expect("the patch is kept");
    assert_eq!(diff.diff, "patch");
    assert_eq!(diff.branch.as_deref(), Some("ri/session-1"));
    assert_eq!(diff.untracked, vec!["notes.txt".to_string()]);
    assert!(!diff.pending, "a landed answer is no longer in flight");
    assert_eq!(state.diff_file_index, 3);
}

#[test]
fn switching_source_resets_the_file_selection_and_the_folds() {
    let mut state = AppState {
        diff_file_index: 4,
        ..AppState::default()
    };
    state.collapsed_hunks.insert(("a.txt".into(), 2));

    let state = apply_action(
        state,
        ChatAction::SetDiffOrigin {
            origin: DiffOrigin::WorkingTree,
        },
    );

    assert_eq!(state.diff_origin, DiffOrigin::WorkingTree);
    assert_eq!(
        state.diff_file_index, 0,
        "an index into the agent's patch means nothing in the working tree"
    );
    assert!(
        state.collapsed_hunks.is_empty(),
        "folds are keyed by path and hunk of a different patch"
    );
}

#[test]
fn a_pending_request_keeps_the_previous_patch_visible() {
    let state = apply_action(
        AppState::default(),
        ChatAction::WorkspaceDiffLoaded {
            diff: wire("previous"),
        },
    );
    let state = apply_action(
        state,
        ChatAction::WorkspaceDiffRequested {
            workspace_id: "ws-1".into(),
        },
    );

    let diff = state.workspace_diff.as_ref().expect("still there");
    assert!(diff.pending, "the panel knows a refresh is out");
    assert_eq!(
        diff.diff, "previous",
        "refreshing must not blank the panel while it waits"
    );
}

#[test]
fn a_failed_request_surfaces_the_reason() {
    let state = apply_action(
        AppState::default(),
        ChatAction::WorkspaceDiffFailed {
            message: "workspace not found".into(),
        },
    );
    let diff = state.workspace_diff.as_ref().expect("the failure is kept");
    assert_eq!(diff.error.as_deref(), Some("workspace not found"));
    assert!(!diff.pending);
    assert_eq!(diff.summary(), "workspace not found");
}

#[test]
fn the_summary_says_what_an_empty_panel_means() {
    let plain = WorkspaceDiffState {
        is_git_repo: false,
        ..WorkspaceDiffState::default()
    };
    assert_eq!(
        plain.summary(),
        "Not a git repository",
        "a plain folder is not an error and says so"
    );

    let dirty = WorkspaceDiffState {
        is_git_repo: true,
        branch: Some("main".into()),
        untracked: vec!["a".into(), "b".into()],
        truncated: true,
        ..WorkspaceDiffState::default()
    };
    assert_eq!(dirty.summary(), "main · 2 untracked · truncated");

    let detached = WorkspaceDiffState {
        is_git_repo: true,
        ..WorkspaceDiffState::default()
    };
    assert_eq!(detached.summary(), "detached");
}
