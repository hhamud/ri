use super::*;
use crate::state::PaletteScope;
use ri_sdk::protocol::workspace::SearchResult;

fn result(kind: &str) -> SearchResult {
    SearchResult {
        kind: kind.into(),
        workspace_id: "w1".into(),
        workspace_name: "WS".into(),
        title: format!("{kind} hit"),
        snippet: "snippet".into(),
        ref_id: "r1".into(),
        updated_at: String::new(),
    }
}

fn with_query(state: AppState, query: &str) -> AppState {
    let state = apply_action(
        state,
        ChatAction::SetPaletteQuery {
            query: query.into(),
        },
    );
    apply_action(
        state,
        ChatAction::SearchResultsLoaded {
            query: query.into(),
            results: vec![result("file"), result("chat")],
        },
    )
}

#[test]
fn a_new_query_resets_the_palette_highlight() {
    let state = with_query(AppState::default(), "q");
    assert_eq!(state.palette_selected, 0);
    let moved = apply_action(state, ChatAction::PaletteMoved { delta: 1 });
    assert_eq!(moved.palette_selected, 1);
    let requery = apply_action(
        moved,
        ChatAction::SetPaletteQuery {
            query: "other".into(),
        },
    );
    assert_eq!(requery.palette_selected, 0);
}

fn palette_state() -> AppState {
    with_query(AppState::default(), "q")
}

#[test]
fn stale_search_results_are_dropped() {
    let state = AppState::default();
    let state = apply_action(
        state,
        ChatAction::SetPaletteQuery {
            query: "current".into(),
        },
    );
    let state = apply_action(
        state,
        ChatAction::SearchResultsLoaded {
            query: "older".into(),
            results: vec![result("file")],
        },
    );
    assert!(state.palette_results.is_empty());
}

#[test]
fn palette_movement_clamps_at_both_ends() {
    let state = palette_state();
    let down = apply_action(state.clone(), ChatAction::PaletteMoved { delta: 5 });
    assert_eq!(down.palette_selected, 1, "clamped to the last row");
    let up = apply_action(down, ChatAction::PaletteMoved { delta: -3 });
    assert_eq!(up.palette_selected, 0);
}

#[test]
fn scope_kinds_follow_the_joined_path_rule() {
    assert_eq!(PaletteScope::All.kinds(), None);
    assert_eq!(PaletteScope::Chats.kinds(), Some(vec!["chat".to_string()]));
    assert_eq!(
        PaletteScope::Artifacts.kinds(),
        Some(vec!["artifact".to_string()])
    );
}
