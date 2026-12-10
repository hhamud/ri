use gpui::{Entity, ListOffset, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::tool::ToolPresentation;

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{ChatAction, DiffOrigin, Message, MessageRole, SessionState, ToolStatus};
use crate::transport::TransportHandle;
use crate::views::diff::DiffRow;
use ri_sdk::protocol::workspace::WorkspaceDiffData;

const TWO_FILES: &str = "--- a/one.txt\n+++ b/one.txt\n@@ -1,2 +1,3 @@\n keep\n-old\n+new\n+extra\n--- a/two.txt\n+++ b/two.txt\n@@ -1,2 +1,2 @@\n keep\n-\n+   \n";

fn long_diff() -> String {
    let mut diff = String::from("--- a/long.txt\n+++ b/long.txt\n");
    for start in [1, 41, 81] {
        diff.push_str(&format!("@@ -{start},40 +{start},40 @@\n"));
        for line in start..start + 40 {
            diff.push_str(&format!(" plain line {line}\n"));
        }
    }
    diff
}

struct Desktop {
    app: Entity<RiApp>,
}

fn boot(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, _inject) = TransportHandle::scripted();
    let transport_for_app = transport.clone();
    let (app, cx) = cx.add_window_view(|_, cx| {
        RiApp::new_offline(cx, transport_for_app, BootstrapConfig::default())
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    (Desktop { app }, cx)
}

fn seed(cx: &mut VisualTestContext, desktop: &Desktop, diff: &str) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.state.active_session_id = Some("s".into());
            let session = app
                .state
                .session_states
                .entry("s".into())
                .or_insert_with(SessionState::default);
            session.messages.push(Message {
                id: "m1".into(),
                role: MessageRole::Tool,
                content: String::new(),
                content_blocks: None,
                tool_calls: None,
                tool_name: Some("write".into()),
                tool_status: Some(ToolStatus::Success),
                tool_args: None,
                tool_result: None,
                tool_presentation: Some(ToolPresentation {
                    file_path: None,
                    content: None,
                    diff: Some(diff.to_string()),
                    operation: None,
                    evidence: None,
                }),
                tool_call_id: None,
                reasoning: None,
                timestamp: 0,
                usage: None,
                duration_ms: None,
                model_name: None,
                entry_index: None,
                entry_id: None,
                entry_type: None,
                annotation_notes: None,
                artifact_chip: None,
                mode: None,
            });
            app.state.diff_open = true;
            app.prime_diff_for_tests();
            cx.notify();
        });
    });
    cx.run_until_parked();
}

fn dispatch(cx: &mut VisualTestContext, desktop: &Desktop, action: ChatAction) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| app.dispatch(action, cx));
    });
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing rendered control {id}"));
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

fn mounted(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.debug_bounds(id).is_some()
}

fn drawn_rows(cx: &mut VisualTestContext) -> usize {
    (0..64)
        .take_while(|index| {
            let selector: &'static str = Box::leak(format!("diff-line-{index}").into_boxed_str());
            cx.debug_bounds(selector).is_some()
        })
        .count()
}

#[gpui::test]
fn the_panel_states_the_total_and_a_row_per_file(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, TWO_FILES);

    assert!(mounted(cx, "git-diff"));
    assert!(mounted(cx, "diff-file-0"));
    assert!(mounted(cx, "diff-file-1"));
    assert!(mounted(cx, "diff-hunk-0"));
    assert!(mounted(cx, "wrap-diff"));
    assert!(mounted(cx, "whitespace-diff"));
    assert!(!mounted(cx, "diff-whitespace-note"));

    assert!(mounted(cx, "diff-next-file"));
    let panel = cx.debug_bounds("git-diff").expect("the panel");
    for control in ["wrap-diff", "whitespace-diff"] {
        let bounds = cx.debug_bounds(control).expect(control);
        assert!(
            bounds.origin.x >= panel.origin.x && bounds.right() <= panel.right(),
            "{control} is inside the panel: {:?} in {:?}",
            bounds,
            panel
        );
    }
}

#[gpui::test]
fn folding_a_hunk_keeps_the_selected_file(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, TWO_FILES);

    click(cx, "diff-file-1");
    assert_eq!(
        cx.update(|_, cx| desktop.app.read(cx).state.diff_file_index),
        1
    );
    assert!(mounted(cx, "diff-line-0"));

    click(cx, "diff-hunk-0");
    assert!(mounted(cx, "diff-hunk-folded-0"));
    assert!(
        !mounted(cx, "diff-line-0"),
        "a folded hunk draws none of its rows"
    );
    assert!(mounted(cx, "diff-hunk-0"));
    assert_eq!(
        cx.update(|_, cx| desktop.app.read(cx).state.diff_file_index),
        1,
        "folding is not a selection"
    );
    assert!(cx.update(|_, cx| {
        desktop
            .app
            .read(cx)
            .state
            .collapsed_hunks
            .contains(&("two.txt".to_string(), 0))
    }));

    click(cx, "diff-hunk-0");
    assert!(!mounted(cx, "diff-hunk-folded-0"));
    assert!(mounted(cx, "diff-line-0"));
    assert!(
        cx.update(|_, cx| desktop.app.read(cx).state.collapsed_hunks.is_empty()),
        "unfolding forgets the fold"
    );
}

#[gpui::test]
fn whitespace_mode_hides_blank_changes_and_states_the_count(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, TWO_FILES);
    click(cx, "diff-file-1");

    let before = cx.update(|_, cx| {
        desktop
            .app
            .read(cx)
            .state
            .current_session()
            .and_then(|session| {
                session
                    .messages
                    .iter()
                    .rev()
                    .find_map(|message| message.tool_presentation.as_ref()?.diff.clone())
            })
    });
    assert_eq!(drawn_rows(cx), 3);
    assert!(!mounted(cx, "diff-whitespace-note"));

    click(cx, "whitespace-diff");
    assert_eq!(drawn_rows(cx), 1);
    assert!(mounted(cx, "diff-whitespace-note"));
    assert!(cx.update(|_, cx| desktop.app.read(cx).state.diff_whitespace));

    let after = cx.update(|_, cx| {
        desktop
            .app
            .read(cx)
            .state
            .current_session()
            .and_then(|session| {
                session
                    .messages
                    .iter()
                    .rev()
                    .find_map(|message| message.tool_presentation.as_ref()?.diff.clone())
            })
    });
    assert_eq!(before, after);

    click(cx, "whitespace-diff");
    assert_eq!(drawn_rows(cx), 3);
    assert!(!mounted(cx, "diff-whitespace-note"));
}

fn scroll_top(cx: &mut VisualTestContext, desktop: &Desktop) -> (usize, f32) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, _| {
            let top = app.diff_list.logical_scroll_top();
            (top.item_ix, f32::from(top.offset_in_item))
        })
    })
}

#[gpui::test]
fn folding_a_hunk_leaves_the_scroll_position_alone(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, &long_diff());
    cx.update(|_, cx| {
        desktop
            .app
            .update(cx, |app, _| app.diff_list.scroll_by(px(300.)));
    });
    cx.run_until_parked();
    let scrolled = scroll_top(cx, &desktop);
    assert!(
        scrolled.0 > 0 || scrolled.1 > 0.,
        "the body is scrolled away from the top: {scrolled:?}"
    );

    dispatch(
        cx,
        &desktop,
        ChatAction::ToggleDiffHunk {
            path: "long.txt".into(),
            hunk: 2,
        },
    );
    assert_eq!(
        scroll_top(cx, &desktop),
        scrolled,
        "folding a hunk below the reader leaves the scroll position alone"
    );
    assert!(
        cx.update(|_, cx| desktop
            .app
            .read(cx)
            .diff_body
            .as_ref()
            .is_some_and(|body| body
                .rows
                .iter()
                .any(|row| matches!(row, DiffRow::Folded { hunk: 2, .. })))),
        "the folded hunk is part of the prepared body"
    );

    // The folded summary of a hunk the reader can see is drawn, and the hunk's
    // own rows are not: virtualisation decides which of those are on screen, so
    // bring the fold into view first.
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            let row = app
                .diff_body
                .as_ref()
                .and_then(|body| {
                    body.rows
                        .iter()
                        .position(|row| matches!(row, DiffRow::Folded { hunk: 2, .. }))
                })
                .expect("the folded row");
            app.diff_list.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(mounted(cx, "diff-hunk-folded-2"));
    assert!(
        !mounted(cx, "diff-line-80"),
        "a folded hunk draws none of its own rows"
    );
}

#[gpui::test]
fn the_render_path_schedules_the_parse_instead_of_parsing(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, TWO_FILES);
    // Forget everything the seeding frames may have parsed, then ask the render
    // path -- exactly one frame's worth of work, with no executor pumping in
    // between -- what it would draw.
    let (parsing, cache_len, background_queued, body_parsed) = cx.update(|_, cx| {
        desktop.app.update(cx, |app, _| {
            app.diff_cache.clear();
            app.diff_parse.forget();
            app.diff_body = None;
            app.diff_body_key = None;
            let source = app.diff_source();
            let body = app.refresh_diff_body(&source);
            (
                source.parsing,
                app.diff_cache.len(),
                app.diff_parse.waiting().is_some(),
                body.changeset.is_some(),
            )
        })
    });
    assert!(parsing, "an unparsed diff is reported as in flight");
    assert_eq!(
        cache_len, 0,
        "the render path must never put a parse result in the cache itself"
    );
    assert!(background_queued, "the raw diff was handed to a worker");
    assert!(
        !body_parsed,
        "the body has no changeset until the parse lands"
    );

    // A body built while the parse is in flight knows it is parsing, which is
    // what makes the panel draw its placeholder instead of the empty state.
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, _| {
            app.diff_cache.clear();
            app.diff_parse.forget();
            app.diff_body = None;
            app.diff_body_key = None;
            let source = app.diff_source();
            let body = app.refresh_diff_body(&source);
            assert!(source.parsing);
            assert!(body.parsing, "the panel draws a parsing placeholder");
            assert!(body.rows.is_empty(), "and no diff rows");
        });
    });

    // Once the worker's result is in the cache the rows replace the placeholder.
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.prime_diff_for_tests();
            app.diff_parse.forget();
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(mounted(cx, "diff-hunk-0"));
    assert!(!mounted(cx, "diff-parsing"));
}

fn working_tree(diff: &str) -> WorkspaceDiffData {
    WorkspaceDiffData {
        workspace_id: "ws-1".into(),
        is_git_repo: true,
        root_dir: "/repos/project".into(),
        branch: Some("ri/session-1".into()),
        diff: diff.to_string(),
        stat: " src/git.txt | 3 ++-".into(),
        untracked: Vec::new(),
        truncated: false,
        error: None,
    }
}

#[gpui::test]
fn the_panel_switches_from_the_agent_patch_to_the_git_working_tree(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(
        cx,
        &desktop,
        "--- a/agent.txt\n+++ b/agent.txt\n@@ -1 +1 @@\n-from agent\n+agent edit\n",
    );

    // The switch is always reachable, and the tree is not fetched until asked.
    assert!(mounted(cx, "diff-source"));
    assert!(mounted(cx, "diff-source-turns"));
    assert!(
        !mounted(cx, "diff-refresh"),
        "the agent source has nothing to refresh"
    );

    dispatch(
        cx,
        &desktop,
        ChatAction::WorkspaceDiffLoaded {
            diff: working_tree(
                "--- a/src/git.txt\n+++ b/src/git.txt\n@@ -1,2 +1,3 @@\n context\n-gone\n+added\n+more\n",
            ),
        },
    );
    dispatch(
        cx,
        &desktop,
        ChatAction::SetDiffOrigin {
            origin: DiffOrigin::WorkingTree,
        },
    );
    // The app parses off the render path; a test primes the cache rather than
    // racing the blocking worker.
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.prime_workspace_diff_for_tests();
            cx.notify();
        });
    });
    cx.run_until_parked();

    assert!(mounted(cx, "diff-source-tree"));
    assert!(mounted(cx, "diff-refresh"));
    // What is drawn is the working tree's file, not the agent's.
    assert!(mounted(cx, "diff-file-0"));
    assert!(!mounted(cx, "diff-file-1"), "one file changed on disk");
    let drawn = cx.update(|_, cx| {
        desktop
            .app
            .read(cx)
            .diff_body
            .as_ref()
            .map(|body| body.path.to_string())
    });
    assert_eq!(
        drawn.as_deref(),
        Some("src/git.txt"),
        "the panel shows the file git reported"
    );
}

#[gpui::test]
fn a_clean_working_tree_still_offers_the_way_back(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, TWO_FILES);
    // A repository with nothing changed: the early empty state must not swallow
    // the source switch, or the reader is trapped in an empty panel.
    dispatch(
        cx,
        &desktop,
        ChatAction::WorkspaceDiffLoaded {
            diff: working_tree(""),
        },
    );
    dispatch(
        cx,
        &desktop,
        ChatAction::SetDiffOrigin {
            origin: DiffOrigin::WorkingTree,
        },
    );

    assert!(!mounted(cx, "diff-empty"), "the tree view still draws");
    assert!(mounted(cx, "diff-source-turns"), "and can switch back");
    assert!(mounted(cx, "diff-source-tree"));
}

#[gpui::test]
fn a_plain_folder_says_it_is_not_a_repository(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, TWO_FILES);
    dispatch(
        cx,
        &desktop,
        ChatAction::WorkspaceDiffLoaded {
            diff: WorkspaceDiffData {
                workspace_id: "ws-1".into(),
                is_git_repo: false,
                root_dir: "/tmp/notes".into(),
                branch: None,
                diff: String::new(),
                stat: String::new(),
                untracked: Vec::new(),
                truncated: false,
                error: None,
            },
        },
    );
    dispatch(
        cx,
        &desktop,
        ChatAction::SetDiffOrigin {
            origin: DiffOrigin::WorkingTree,
        },
    );

    let note = cx.update(|_, cx| {
        desktop
            .app
            .read(cx)
            .state
            .workspace_diff
            .as_ref()
            .map(|diff| diff.summary())
    });
    assert_eq!(note.as_deref(), Some("Not a git repository"));
    assert!(mounted(cx, "diff-source-tree"));
}

fn many_files(count: usize) -> String {
    let mut diff = String::new();
    for index in 0..count {
        diff.push_str(&format!(
            "--- a/f{index}.txt\n+++ b/f{index}.txt\n@@ -1 +1 @@\n-old {index}\n+new {index}\n"
        ));
    }
    diff
}

fn body_pointer(cx: &mut VisualTestContext, desktop: &Desktop) -> Option<usize> {
    cx.update(|_, cx| {
        desktop
            .app
            .read(cx)
            .diff_body
            .as_ref()
            .map(|body| std::rc::Rc::as_ptr(body) as usize)
    })
}

#[gpui::test]
fn a_frame_of_an_unchanged_panel_rebuilds_nothing(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, &many_files(120));
    let first = body_pointer(cx, &desktop).expect("the seeded frames prepared a body");

    for frame in 0..5 {
        cx.update(|_, cx| {
            desktop.app.update(cx, |_, cx| cx.notify());
        });
        cx.run_until_parked();
        assert_eq!(
            body_pointer(cx, &desktop),
            Some(first),
            "frame {frame} rebuilt a body nothing had changed"
        );
        assert!(
            cx.update(|_, cx| desktop.app.read(cx).diff_parse.waiting().is_none()),
            "frame {frame} asked for a parse the cache already had"
        );
    }

    dispatch(
        cx,
        &desktop,
        ChatAction::ToggleDiffHunk {
            path: "f0.txt".into(),
            hunk: 0,
        },
    );
    assert_ne!(
        body_pointer(cx, &desktop),
        Some(first),
        "a fold is a reason to build a new body"
    );
}

#[gpui::test]
fn a_wide_change_set_draws_only_the_file_rows_on_screen(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, &many_files(120));

    assert_eq!(
        cx.update(|_, cx| desktop.app.read(cx).diff_file_list.item_count()),
        120,
        "the tree knows how many files the changeset has"
    );
    assert!(mounted(cx, "diff-file-0"), "the first file is on screen");
    assert!(
        !mounted(cx, "diff-file-100"),
        "a file below the fold is not built at all"
    );
    let tree = cx.debug_bounds("diff-tree").expect("the file tree");
    assert_eq!(
        tree.size.height,
        px(160.),
        "the tree stops at its cap instead of growing with the change set"
    );
    assert!(
        mounted(cx, "diff-hunk-0"),
        "the body of the selected file still draws"
    );
}
