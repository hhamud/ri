use super::*;
use ri_sdk::config::ProviderCategory;
use ri_sdk::protocol::SessionSummaryData;

use crate::state::{ProviderRefreshState, ProviderTab};

#[test]
fn upload_path_matches_the_shared_directory() {
    assert_eq!(
        upload_attachment_path("notes/draft.txt"),
        ("draft.txt".into(), "shared/draft.txt".into())
    );
    assert_eq!(
        upload_attachment_path(".."),
        ("file".into(), "shared/file".into())
    );
    assert_eq!(
        upload_attachment_path("a\\b:c.txt"),
        ("abc.txt".into(), "shared/abc.txt".into())
    );
}

#[test]
fn steer_hint_matches_electron_conditions() {
    use crate::state::SessionState;
    let idle = AppState::default();
    assert!(!composer_steer_hint(&idle, "hello"));

    let mut st = AppState {
        active_session_id: Some("s".into()),
        ..AppState::default()
    };
    st.session_states.insert(
        "s".into(),
        SessionState {
            is_processing: true,
            ..SessionState::default()
        },
    );
    assert!(!composer_steer_hint(&st, "   "));
    assert!(composer_steer_hint(&st, "keep going"));

    let mut queued = st.clone();
    queued
        .session_states
        .get_mut("s")
        .unwrap()
        .queued_prompts
        .push(crate::state::QueuedPrompt {
            id: "q1".into(),
            content: "earlier".into(),
            mode: PromptMode::Steer,
            timestamp: 0,
            entry_id: None,
        });
    assert!(!composer_steer_hint(&queued, "keep going"));
}

#[test]
fn provider_filter_matches_electron_table() {
    assert!(provider_visible(
        &ProviderCategory::Llm,
        ProviderTab::Llm,
        "deepseek",
        "https://api.deepseek.com/v1",
        ""
    ));
    assert!(!provider_visible(
        &ProviderCategory::Misc,
        ProviderTab::Llm,
        "fastmail",
        "https://api.fastmail.com",
        ""
    ));
    assert!(provider_visible(
        &ProviderCategory::Misc,
        ProviderTab::Misc,
        "fastmail",
        "https://api.fastmail.com",
        "fast"
    ));
    assert!(!provider_visible(
        &ProviderCategory::Llm,
        ProviderTab::Llm,
        "deepseek",
        "https://api.deepseek.com/v1",
        "mimo"
    ));
    assert!(provider_visible(
        &ProviderCategory::Llm,
        ProviderTab::Llm,
        "deepseek",
        "https://api.deepseek.com/v1",
        "DEEPSEEK"
    ));
}

#[test]
fn refresh_badges_match_electron_labels() {
    assert_eq!(
        refresh_badge(ProviderRefreshState::Refreshing),
        "Refreshing"
    );
    assert_eq!(refresh_badge(ProviderRefreshState::Failed), "Failed");
    assert_eq!(refresh_badge(ProviderRefreshState::Idle), "Ready");
}

#[test]
fn delete_all_requires_exact_confirmation_text() {
    assert!(delete_all_armed("DELETE ALL"));
    assert!(!delete_all_armed(""));
    assert!(!delete_all_armed("delete all"));
    assert!(!delete_all_armed("DELETE ALL "));
    assert!(!delete_all_armed("DELETE"));
}

#[test]
fn encodes_nested_workspace_paths() {
    assert_eq!(
        encode_workspace_relative_path("shared/invoice.pdf"),
        "shared/invoice%2Epdf"
    );
}

#[test]
fn builds_authenticated_workspace_file_url() {
    let url = build_workspace_file_url(
        "https://ri.example/",
        "workspace 1",
        "shared/report final.pdf",
        "token + value",
    )
    .unwrap();
    assert_eq!(
        url,
        "https://ri.example/files/workspace%201/shared/report%20final%2Epdf?token=token+%2B+value"
    );
}

#[test]
fn download_path_avoids_overwriting_existing_file() {
    let directory = std::env::temp_dir().join(format!(
        "ri-download-target-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("report.pdf"), b"existing").unwrap();
    std::fs::write(directory.join("report (1).pdf"), b"existing").unwrap();

    let target = unique_download_path(&directory, "../report.pdf");
    assert_eq!(target, directory.join("report (2).pdf"));

    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn preview_caps_success_and_keeps_errors_short() {
    assert_eq!(
        format_file_preview(Ok(format!("hello {}", "(not an error)"))),
        "hello (not an error)"
    );
    let huge = "x".repeat(200_001);
    assert_eq!(
        format_file_preview(Ok(huge)),
        "(binary or too large to preview)"
    );
    assert_eq!(
        format_file_preview(Ok("a\u{0}b".into())),
        "(binary or too large to preview)"
    );
    // Mirrors Electron's TextPreview 20k slice.
    let long_ok = "y".repeat(21_000);
    assert_eq!(format_file_preview(Ok(long_ok)).chars().count(), 20_000);
    assert_eq!(
        format_file_preview(Err(crate::app::files::PreviewError::HttpStatus(404))),
        "preview returned HTTP 404"
    );
}

#[test]
fn file_kind_labels_match_electron_icons() {
    assert_eq!(file_kind_label("photo.png", "image/png"), "IMG");
    assert_eq!(file_kind_label("doc.pdf", "application/pdf"), "PDF");
    assert_eq!(file_kind_label("notes.md", "text/markdown"), "MD");
    assert_eq!(file_kind_label("main.rs", "text/plain"), "CODE");
    assert_eq!(file_kind_label("data.csv", "text/csv"), "TEXT");
    assert_eq!(
        file_kind_label("blob.bin", "application/octet-stream"),
        "FILE"
    );
}

#[test]
fn inline_previewable_matches_electron_is_previewable() {
    assert!(!is_inline_text_previewable("photo.png", "image/png"));
    assert!(!is_inline_text_previewable("doc.pdf", "application/pdf"));
    assert!(is_inline_text_previewable("notes.md", "text/markdown"));
    assert!(is_inline_text_previewable("main.rs", "text/plain"));
    assert!(!is_inline_text_previewable(
        "blob.bin",
        "application/octet-stream"
    ));
}

#[test]
fn non_text_kinds_get_external_view_placeholder() {
    let placeholder = preview_placeholder_for_kind("photo.png", "image/png", 12).unwrap();
    assert!(placeholder.contains("image"));
    assert!(placeholder.contains("View or Download"));
    assert!(preview_placeholder_for_kind("notes.md", "text/markdown", 12).is_none());
}

#[test]
fn collect_files_skips_symlink_cycles() {
    let root = std::env::temp_dir().join(format!("ri-collect-cycle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::write(root.join("a/file.txt"), b"ok").unwrap();
    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(&root, root.join("a/loop"));
    }
    let mut out = Vec::new();
    collect_files(std::slice::from_ref(&root), &mut out);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].file_name().unwrap(), "file.txt");
}

/// Assert the reader's *position*, not just a follow flag. An earlier version of
/// this checked only `is_following_tail`, which would pass even if the list had
/// jumped the reader to a different item.
#[test]
fn an_append_does_not_move_a_reader_who_scrolled_up() {
    let list = ListState::new(5, ListAlignment::Bottom, px(800.));
    list.set_follow_mode(FollowMode::Tail);
    list.scroll_to_end();
    list.pause_following_tail();
    list.scroll_to(ListOffset {
        item_ix: 2,
        offset_in_item: px(0.),
    });
    let before = list.logical_scroll_top();

    list.splice(5..5, 3); // three messages arrive

    let after = list.logical_scroll_top();
    assert_eq!(list.item_count(), 8);
    assert_eq!(
        after.item_ix, before.item_ix,
        "an append must leave the reader at the same item"
    );
}

/// The height hint must actually reach the items, since it is what sizes the scroll
/// extent before anything has been measured. This test exists because an earlier
/// revision used `ListState::new(0, ..).with_uniform_item_height(..)`, which applies
/// the hint to the items that exist *at that moment* - none - so every item later
/// added by `reset` or `splice` carried no hint and the extent came from only the
/// handful of measured rows.
#[test]
fn the_height_hint_reaches_the_items_and_sizes_the_scroll_extent() {
    let hint = px(120.);
    let none = max_offset_of(&ListState::new(0, ListAlignment::Bottom, px(800.)));

    let hinted = ListState::new(0, ListAlignment::Bottom, px(800.));
    hinted.reset_with_uniform_height(100, hint);
    assert!(
        max_offset_of(&hinted) > none,
        "reset_with_uniform_height must give the 100 items a scroll extent"
    );

    // The trap: applying the hint before the items exist does nothing, and items
    // added afterwards do not inherit it. This is why the app applies it at reset.
    let inert = ListState::new(0, ListAlignment::Bottom, px(800.)).with_uniform_item_height(hint);
    inert.reset(100);
    assert_eq!(
        max_offset_of(&inert),
        none,
        "a hint applied to an empty list must be inert"
    );
}

fn max_offset_of(list: &ListState) -> gpui::Pixels {
    list.max_offset_for_scrollbar().y
}

/// "Session switch resets to the tail" was previously asserted only as a
/// `transcript_sync` decision. This asserts the consequence.
///
/// The anchor is deliberately moved off the default first: with `Bottom` alignment
/// the *fallback* anchor is already the tail, so asserting the tail without first
/// displacing it would pass even if the Reset wiring did nothing. The meaningful
/// claim is that the previous session's position does not carry over.
#[test]
fn a_session_switch_does_not_inherit_the_previous_sessions_position() {
    let list = ListState::new(120, ListAlignment::Bottom, px(800.));
    list.scroll_to(ListOffset {
        item_ix: 10,
        offset_in_item: px(0.),
    });
    assert_eq!(list.logical_scroll_top().item_ix, 10);

    // The Reset branch, verbatim.
    list.reset_with_uniform_height(120, px(TRANSCRIPT_HEIGHT_HINT));
    list.set_follow_mode(FollowMode::Tail);
    list.scroll_to_end();

    assert_eq!(list.item_count(), 120);
    assert_eq!(
        list.logical_scroll_top().item_ix,
        120,
        "the previous session's anchor at item 10 must not carry over"
    );
    assert!(
        list.is_following_tail(),
        "a switched-to session follows its tail"
    );

    // Taking over from the reader stops the following, which is what makes the
    // assertion above more than a constant.
    list.scroll_by(px(-120.));
    assert!(
        !list.is_following_tail(),
        "scrolling up must stop the list following the tail"
    );
}

#[test]
fn chat_scroll_pages_move_and_home_end_pin_the_ends() {
    assert!(page_delta(600., true) < 0.);
    assert_eq!(page_delta(600., false), 552.);
    assert_eq!(page_delta(0., false), 480.);
    assert_eq!(page_delta(600., true), -page_delta(600., false));

    let list = ListState::new(40, ListAlignment::Bottom, px(800.));
    list.reset_with_uniform_height(40, px(120.));
    list.set_follow_mode(FollowMode::Tail);
    assert!(list.is_following_tail());

    list.scroll_by(px(page_delta(600., true)));
    assert!(!list.is_following_tail(), "page up leaves the live tail");

    list.scroll_to(ListOffset {
        item_ix: 0,
        offset_in_item: px(0.),
    });
    assert_eq!(list.logical_scroll_top().item_ix, 0);

    list.set_follow_mode(FollowMode::Tail);
    assert!(list.is_following_tail());
    assert_eq!(list.logical_scroll_top().item_ix, 40);
}

/// A panel collapse or expand changes the transcript's *width*, not its item
/// count. `list()` discards every cached height when the width changes
/// (`list.rs`, the `last_layout_bounds.size.width` check) but keeps
/// `logical_scroll_top`, so position survives a re-measure. What must not happen
/// is the sync treating it as a structural change: a `reset` clears
/// `logical_scroll_top` and would drop the reader back to the tail.
#[test]
fn a_panel_toggle_does_not_reset_the_transcript() {
    let list = ListState::new(5, ListAlignment::Bottom, px(800.));
    list.scroll_to(ListOffset {
        item_ix: 3,
        offset_in_item: px(0.),
    });
    assert_eq!(list.logical_scroll_top().item_ix, 3);

    // A panel toggle changes the transcript's width, not its message count, so the
    // sync must take the Unchanged path.
    assert_eq!(transcript_sync(false, 5, 5), TranscriptSync::Unchanged);
    assert_eq!(
        list.logical_scroll_top().item_ix,
        3,
        "an unchanged count must leave the reader where they were"
    );

    // The counterfactual, which is what makes the assertion above meaningful rather
    // than vacuous. `reset` clears the scroll anchor, and because the list is
    // bottom-aligned the default anchor is the *tail* (`list.rs`, `logical_scroll_top`
    // falls back to `items.summary().count` for `ListAlignment::Bottom`). So taking the
    // Reset path on a width change would yank a reader who was at item 3 down to the
    // newest message, losing their place in the history.
    list.reset(5);
    assert_eq!(
        list.logical_scroll_top().item_ix,
        5,
        "reset drops the anchor, and a bottom-aligned list falls back to the tail"
    );
}

fn session(id: &str) -> SessionSummaryData {
    SessionSummaryData {
        session_id: id.to_string(),
        name: id.to_string(),
        message_count: 0,
        created_at: "2026-01-01T00:00:00Z".to_string(),
        is_pinned: false,
        run_state: ri_sdk::message::RunState::Idle,
        workspace_id: "general".to_string(),
        is_archived: false,
        parent_session_id: None,
        access_mode: Default::default(),
    }
}

/// Appending is the common case. It must splice rather than reset, or every
/// already-measured message loses its height on every token.
#[test]
fn appending_splices_instead_of_resetting() {
    assert_eq!(
        transcript_sync(false, 7, 5),
        TranscriptSync::Append { from: 5, count: 2 }
    );
    // A streaming message appearing after the history is an append too.
    assert_eq!(
        transcript_sync(false, 1, 0),
        TranscriptSync::Append { from: 0, count: 1 }
    );
}

/// Switching sessions renumbers everything, so the list must be rebuilt and
/// put back on the tail rather than treated as an append.
#[test]
fn switching_session_resets_even_when_the_count_grows() {
    assert_eq!(transcript_sync(true, 7, 5), TranscriptSync::Reset(7));
    assert_eq!(transcript_sync(true, 0, 0), TranscriptSync::Reset(0));
    // Shrinking within the same session must not renumber it either.
    assert_eq!(transcript_sync(false, 2, 9), TranscriptSync::Shrink(2));
}

/// No structural change is the steady state while scrolling, and it must not
/// touch the list at all - otherwise scrolling would reset heights.
#[test]
fn unchanged_size_touches_nothing() {
    assert_eq!(transcript_sync(false, 5, 5), TranscriptSync::Unchanged);
    assert_eq!(transcript_sync(false, 0, 0), TranscriptSync::Unchanged);
}

/// Tail-following is the framework's job now, but the wiring must ask for it:
/// the list defaults to `FollowMode::Normal`, which never follows.
#[test]
fn transcript_asks_for_tail_following() {
    let list = ListState::new(0, ListAlignment::Bottom, px(800.));
    assert!(!list.is_following_tail(), "Normal is the default");
    list.set_follow_mode(FollowMode::Tail);
    list.scroll_to_end();
    assert!(list.is_following_tail());
    // The reader scrolling away must be able to stop it following.
    list.pause_following_tail();
    assert!(!list.is_following_tail());
}

/// Appending while following keeps following, and appending after the reader
/// has paused must not drag them back to the tail.
#[test]
fn appends_respect_whether_the_reader_is_following() {
    let list = ListState::new(5, ListAlignment::Bottom, px(800.));
    list.set_follow_mode(FollowMode::Tail);
    list.scroll_to_end();
    list.splice(5..5, 3);
    assert_eq!(list.item_count(), 8);
    assert!(list.is_following_tail(), "following survives an append");

    list.pause_following_tail();
    list.splice(8..8, 3);
    assert_eq!(list.item_count(), 11);
    assert!(
        !list.is_following_tail(),
        "an append must not resume following for a reader who scrolled up"
    );
}

/// The first list after launch with no sessions must create one, so the
/// first prompt does not wait a round trip before appearing.
#[test]
fn launch_with_no_sessions_creates_one_eagerly() {
    assert_eq!(
        session_list_outcome(&[], None, false, false),
        SessionListOutcome::Create
    );
}

/// Deleting every session later must leave the drawer empty, matching
/// Electron, rather than instantly spawning a replacement.
#[test]
fn deleting_all_sessions_does_not_respawn_one() {
    assert_eq!(
        session_list_outcome(&[], None, false, true),
        SessionListOutcome::Nothing
    );
}

/// When sessions exist the app attaches to the most recent one, as before.
#[test]
fn existing_sessions_are_attached_not_created() {
    let sessions = vec![session("s-1"), session("s-2")];
    assert_eq!(
        session_list_outcome(&sessions, None, false, false),
        SessionListOutcome::Attach("s-1".into())
    );
}

/// R8: archived sessions stay listed but are never auto-attached; the client
/// opens the first non-archived session. With only archived sessions the
/// empty-list path applies (create once on the first list, nothing later).
#[test]
fn archived_sessions_are_never_auto_attached() {
    let mut archived = session("s-0");
    archived.is_archived = true;
    let sessions = vec![archived, session("s-1"), session("s-2")];
    assert_eq!(
        session_list_outcome(&sessions, None, false, false),
        SessionListOutcome::Attach("s-1".into())
    );

    let mut only_archived = session("s-9");
    only_archived.is_archived = true;
    assert_eq!(
        session_list_outcome(&[only_archived.clone()], None, false, false),
        SessionListOutcome::Create
    );
    assert_eq!(
        session_list_outcome(&[only_archived], None, false, true),
        SessionListOutcome::Nothing
    );
}

/// A prompt sent before the bootstrapped session arrives must not trigger a
/// second `new_session`, or the app would open two empty sessions.
#[test]
fn a_pending_session_prevents_a_second_one() {
    assert_eq!(
        session_list_outcome(&[], None, true, false),
        SessionListOutcome::Nothing
    );
    // And an already-active session is never re-created.
    assert_eq!(
        session_list_outcome(&[], Some("s-1"), false, false),
        SessionListOutcome::Nothing
    );
}

/// A thinking-level change is answered with the session the connection still
/// holds. That echo reports state; only a frame that owes a history replay may
/// open a session, or picking a level would move the reader elsewhere.
#[test]
fn a_thinking_level_echo_never_opens_a_session() {
    let known = std::collections::HashSet::from(["s-1".to_string(), "bg".to_string()]);
    assert!(!authenticated_opens_session(
        "s-1",
        false,
        None,
        Some("s-1"),
        true
    ));
    assert!(
        !authenticated_opens_session("fresh", false, Some(&known), None, false),
        "a new session is on its way, but this frame is not it"
    );
    assert!(!authenticated_opens_session(
        "s-2",
        true,
        None,
        Some("s-1"),
        false
    ));
    // Background history broadcasts from already-known sessions must never
    // steal an in-flight new-session request or yank an empty workspace view.
    assert!(
        !authenticated_opens_session("s-1", true, Some(&known), Some("s-1"), true),
        "the active session's history broadcast must not satisfy a new-session request"
    );
    assert!(
        !authenticated_opens_session("bg", true, Some(&known), Some("s-1"), true),
        "a background session's history broadcast must not satisfy a new-session request"
    );
    assert!(
        !authenticated_opens_session("bg", true, None, None, true),
        "a background session already loaded must not yank an empty workspace view"
    );
    // The brand-new session the app asked for, and the first one after launch, still open.
    assert!(authenticated_opens_session(
        "fresh",
        true,
        Some(&known),
        Some("s-1"),
        false
    ));
    assert!(authenticated_opens_session(
        "fresh", true, None, None, false
    ));
}

#[test]
fn enter_steers_the_button_queues_and_tab_stays_in_the_composer() {
    use super::prompt::{PromptDecision, PromptTrigger, decide_prompt};
    use ri_sdk::protocol::PromptMode;

    assert_eq!(
        decide_prompt(PromptTrigger::Enter, true, true, false),
        PromptDecision::Submit(PromptMode::Steer),
        "Enter steers even while a run is going"
    );
    assert_eq!(
        decide_prompt(PromptTrigger::Enter, false, true, true),
        PromptDecision::ConfirmDeleteAll
    );
    assert_eq!(
        decide_prompt(PromptTrigger::Button, true, true, false),
        PromptDecision::Submit(PromptMode::FollowUp)
    );
    assert_eq!(
        decide_prompt(PromptTrigger::Button, false, true, false),
        PromptDecision::Submit(PromptMode::Steer)
    );
    assert_eq!(
        decide_prompt(PromptTrigger::Tab, true, true, false),
        PromptDecision::Submit(PromptMode::FollowUp)
    );
    assert_eq!(
        decide_prompt(PromptTrigger::Tab, true, false, false),
        PromptDecision::Ignore,
        "Tab in another field sends nothing"
    );
    assert_eq!(
        decide_prompt(PromptTrigger::Tab, true, true, true),
        PromptDecision::Ignore,
        "Tab does not confirm Delete All and does not send behind it"
    );
}

#[cfg(feature = "visual-capture")]
mod archived_sessions_tests;
#[cfg(feature = "visual-capture")]
mod browser_agent_panel_tests;
#[cfg(feature = "visual-capture")]
mod click_away_tests;
#[cfg(feature = "visual-capture")]
mod compaction_divider_tests;
#[cfg(feature = "visual-capture")]
mod diff_panel_tests;
#[cfg(feature = "visual-capture")]
mod drawer_new_session_tests;
#[cfg(feature = "visual-capture")]
mod execution_panel_tests;
#[cfg(feature = "visual-capture")]
mod file_row_tests;
#[cfg(feature = "visual-capture")]
mod latest_pill_tests;
#[cfg(feature = "visual-capture")]
mod limits_page_tests;
#[cfg(feature = "visual-capture")]
mod model_menu_tests;
#[cfg(feature = "visual-capture")]
mod notification_tests;
#[cfg(feature = "visual-capture")]
mod search_dialog_tests;
#[cfg(feature = "visual-capture")]
mod session_row_tests;
#[cfg(feature = "visual-capture")]
mod session_workspace_tests;
#[cfg(feature = "visual-capture")]
mod settings_draft_tests;
#[cfg(feature = "visual-capture")]
mod skill_palette_tests;
#[cfg(feature = "visual-capture")]
mod ssh_workspace_tests;
#[cfg(feature = "visual-capture")]
mod ster_qued_tests;
#[cfg(feature = "visual-capture")]
mod subagent_sessions_tests;
#[cfg(feature = "visual-capture")]
mod thinking_level_tests;
#[cfg(feature = "visual-capture")]
mod toast_tests;
#[cfg(feature = "visual-capture")]
mod traffic_light_tests;
#[cfg(feature = "visual-capture")]
mod transcript_resize_tests;
#[cfg(feature = "visual-capture")]
mod workspace_choice_tests;
