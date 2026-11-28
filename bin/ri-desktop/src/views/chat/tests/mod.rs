use super::rich::highlight_code;
use super::*;
use ri_sdk::protocol::PromptMode;

/// `code_block` re-tokenizes every code block on every frame. This measures
/// what that costs, so the second per-frame full-history expense can be
/// judged on evidence rather than suspected.
/// Run with: `cargo test -p ri-desktop --release highlight_perf -- --nocapture`
#[test]
fn highlight_perf_report() {
    use std::time::Instant;

    let palette = SyntaxPalette::for_theme(&Theme::get(crate::theme::ThemeId::Nord));
    // A representative fenced block: ~40 lines of Rust.
    let block: String = (0..40)
            .map(|i| format!("fn handler_{i}(value: usize) -> usize {{\n    let scaled = value * {i};\n    scaled + 1\n}}\n"))
            .collect();

    let t = Instant::now();
    for _ in 0..200 {
        std::hint::black_box(highlight_code(&block, palette));
    }
    let per_block = t.elapsed().as_secs_f64() * 1000.0 / 200.0;

    let t_spans = Instant::now();
    for _ in 0..200 {
        for line in block.split('\n') {
            std::hint::black_box(line_color_spans(line, "rust", palette));
        }
    }
    let per_block_spans = t_spans.elapsed().as_secs_f64() * 1000.0 / 200.0;

    // A code-heavy history: 32 such blocks on screen.
    println!(
        "\n  code block ({:.1} KB of Rust): {per_block:.3} ms/tokenize (spans: {per_block_spans:.3} ms)",
        block.len() as f64 / 1024.0
    );
    println!(
        "  32 blocks per frame:                  {:.3} ms/frame (spans: {:.3} ms/frame)\n",
        per_block * 32.0,
        per_block_spans * 32.0
    );
}

#[test]
fn the_composer_lines_up_with_the_message_body() {
    for width in [480., 560., 800., 900., 1200., 1600.] {
        let metrics = turn_metrics(width);
        assert_eq!(
            metrics.composer_inset,
            metrics.rail + metrics.gap,
            "width {width}"
        );
    }
}

#[test]
fn queued_arrows_match_electron_modes() {
    assert_eq!(queued_arrow(&PromptMode::Steer), "→");
    assert_eq!(queued_arrow(&PromptMode::FollowUp), "↳");
}

/// The reasoning defect was that the entire chain of thought went into the
/// transcript as one `Thinking: {…}` line. The collapsed form must therefore
/// be bounded no matter how long the chain is.
#[test]
fn a_long_chain_of_thought_collapses_to_one_bounded_line() {
    let chain = "The frame cost is linear in message count, not in what is visible. ".repeat(500);
    assert!(
        chain.len() > 30_000,
        "fixture should be a genuinely long chain"
    );

    let preview = reasoning_preview(&chain);
    assert_eq!(
        preview.chars().count(),
        REASONING_PREVIEW_CHARS,
        "an over-long chain must be truncated to the cap"
    );
    assert!(
        !preview.contains('\n'),
        "newlines must collapse, or the preview is not one line"
    );
}

/// Short reasoning should come through intact rather than being padded or
/// mangled — the preview is a convenience, not a transformation.
#[test]
fn short_reasoning_is_preserved_verbatim() {
    assert_eq!(
        reasoning_preview("Frame cost is linear."),
        "Frame cost is linear."
    );
    // Runs of whitespace collapse to single spaces, so multi-line reasoning
    // still reads as one line.
    assert_eq!(reasoning_preview("one\n\n  two\tthree"), "one two three");
}

/// The `+++`/`---` file headers are not changes. Counting them would report
/// every changed file as both gaining and losing a line, which is the sort of
/// wrong-but-plausible number that survives review.
#[test]
fn diff_stat_ignores_file_headers() {
    let diff = "--- a/src/app.rs\n+++ b/src/app.rs\n@@ -1,3 +1,4 @@\n context\n-removed\n+added\n+added too";
    assert_eq!(diff_stat(diff), (2, 1));
    assert_eq!(diff_stat(""), (0, 0));
}

/// The gutter numbers both sides of a change from the hunk headers, so a
/// misparse would misnumber every line below it and look fine doing it.
#[test]
fn hunk_starts_reads_both_columns() {
    assert_eq!(hunk_starts("@@ -1,4 +1,5 @@"), Some((1, 1)));
    assert_eq!(
        hunk_starts("@@ -40,3 +41,4 @@ fn tool_panel() {"),
        Some((40, 41))
    );
    // A hunk that only adds lines starts the old side past the end.
    assert_eq!(hunk_starts("@@ -12 +12,3 @@"), Some((12, 12)));
    assert_eq!(hunk_starts("not a hunk"), None);
}

/// The first row under a hunk header carries the hunk's *start* number. The
/// fixture is the mockup's own hunk, whose first row is 1786 on both sides -
/// numbering after advancing would print 1787 there and be off by one for the
/// whole hunk, which reads as a plausible diff rather than a broken one.
#[test]
fn hunk_rows_are_numbered_before_they_advance() {
    let (mut old, mut new) = hunk_starts("@@ -1786,22 +1786,30 @@ impl RiApp").unwrap();
    assert_eq!((old, new), (1786, 1786));
    // A context line numbers both sides and moves both.
    let (o, n, sign) = diff_row_numbers(" fn transcript_at", &mut old, &mut new);
    assert_eq!((o, n, sign), (Some(1786), Some(1786), ""));
    assert_eq!((old, new), (1787, 1787));
    // A removal numbers the old side only, so the new column stays put.
    let (o, n, sign) = diff_row_numbers(
        "-    let messages = &self.state.messages;",
        &mut old,
        &mut new,
    );
    assert_eq!((o, n, sign), (Some(1787), None, "-"));
    assert_eq!((old, new), (1788, 1787));
    // An addition numbers the new side only, which is how a hunk that only
    // adds lines stays aligned with the old column.
    let (o, n, sign) = diff_row_numbers("+    // a comment", &mut old, &mut new);
    assert_eq!((o, n, sign), (None, Some(1787), "+"));
    assert_eq!((old, new), (1788, 1788));
    // A hunk that only adds lines starts the old side at zero and must not
    // number the first added line 1 twice over.
    let (mut old, mut new) = hunk_starts("@@ -0,0 +1,6 @@").unwrap();
    assert_eq!(
        diff_row_numbers("+def main():", &mut old, &mut new).1,
        Some(1)
    );
    assert_eq!(
        diff_row_numbers("+    print('Hello from RI')", &mut old, &mut new).1,
        Some(2)
    );
}

/// An annotation is a user message in the model but not a turn, so it must
/// not draw the rule that opens one - that would cut the transcript at a
/// place where nothing was said.
#[test]
fn annotations_do_not_open_a_turn() {
    let user = msg("u1", MessageRole::User);
    let mut note = msg("n1", MessageRole::User);
    note.entry_type = Some(ri_sdk::message::EntryKind::Annotation);
    let assistant = msg("a1", MessageRole::Assistant);
    assert!(!is_turn_start(0, &user), "first message has no rule");
    assert!(is_turn_start(1, &user), "a later user message opens a turn");
    assert!(!is_turn_start(2, &note), "an annotation is not a turn");
    assert!(
        !is_turn_start(3, &assistant),
        "assistant prose is not a turn"
    );
}

/// A message with everything unset, so a fixture only states what it means.
/// `Message` has no `Default` — twenty-two fields, most of them optional.
fn msg(id: &str, role: MessageRole) -> Message {
    Message {
        id: id.into(),
        role,
        content: String::new(),
        timestamp: 0,
        content_blocks: None,
        tool_calls: None,
        tool_name: None,
        tool_status: None,
        tool_args: None,
        tool_result: None,
        tool_presentation: None,
        tool_call_id: None,
        reasoning: None,
        usage: None,
        duration_ms: None,
        model_name: None,
        entry_index: None,
        entry_id: None,
        entry_type: None,
        annotation_notes: None,
        artifact_chip: None,
        mode: None,
    }
}

fn tool(id: &str, path: Option<&str>, diff: Option<&str>, ms: Option<u64>) -> Message {
    let mut message = msg(id, MessageRole::Tool);
    message.tool_name = Some("edit".into());
    message.duration_ms = ms;
    message.tool_presentation = Some(ri_sdk::tool::ToolPresentation {
        file_path: path.map(str::to_string),
        diff: diff.map(str::to_string),
        ..Default::default()
    });
    message
}

/// The summary line is the entire point of collapsing a run, so it has to be
/// right about all four numbers.
#[test]
fn a_run_summarises_its_calls() {
    let run = vec![
        tool(
            "a",
            Some("src/app.rs"),
            Some("+one\n+two\n-gone"),
            Some(1_000),
        ),
        tool("b", Some("src/app.rs"), Some("+three"), Some(1_500)),
        tool("c", Some("src/theme.rs"), None, Some(400)),
    ];
    let summary = run_summary(&run);

    assert_eq!(summary.actions, 3);
    // One *distinct* path reported changed lines, though app.rs appears twice.
    // The third call read a file and reported no diff, so it claims no change.
    assert_eq!(summary.files, 1);
    assert_eq!(summary.added, 3);
    assert_eq!(summary.removed, 1);
    assert_eq!(summary.ms, 2_900);
    assert_eq!(
        summary.line(),
        "3 actions  ·  1 file changed  ·  +3 −1  ·  2.9s"
    );
}

#[test]
fn a_live_thought_is_the_work_log_summary() {
    let long = "The frame cost is linear in message count. ".repeat(20);
    let summary = work_bar_summary("3 actions", Some(&long));
    assert!(summary.starts_with("3 actions · "));
    assert_eq!(
        summary.chars().count(),
        "3 actions · ".chars().count() + REASONING_PREVIEW_CHARS
    );
    assert_eq!(
        work_bar_summary("3 actions", Some("plan the list")),
        "3 actions · plan the list"
    );
    assert_eq!(work_bar_summary("Thinking", None), "");
    assert_eq!(work_bar_summary("", None), "");
    assert_eq!(work_bar_summary("", Some("plan the list")), "plan the list");
}

#[test]
fn a_plain_answer_is_not_a_work_log() {
    let user = TurnPlace {
        number: 1,
        opens: true,
        ..TurnPlace::default()
    };
    let plain = streaming_place(user, false);
    assert!(!plain.work_head);
    assert!(!plain.work_tail);
    assert!(plain.live);

    let thought = streaming_place(user, true);
    assert!(thought.work_head && thought.work_tail);

    let mut tool = user;
    tool.opens = false;
    tool.work_head = true;
    tool.work_tail = true;
    let continued = streaming_place(tool, true);
    assert!(!continued.work_head);
    assert!(continued.work_tail);
    let released = release_stream_tail(tool);
    assert!(released.work_head);
    assert!(!released.work_tail);

    assert!(show_thinking_body(true, true));
    assert!(
        !show_thinking_body(false, true),
        "a closed log hides the thought"
    );
    assert!(
        !show_thinking_body(true, false),
        "a row with no thought draws none"
    );
    assert_eq!(truncate("héllo world", 4), "héll…");
}

/// A closed work log hides its machinery and nothing else. A tool call folds
/// away; a row with no prose of its own folds away. Prose the model wrote
/// before calling a tool stays on the page — hiding it erased a streamed answer
/// the moment the model kept working.
#[test]
fn a_closed_log_folds_machinery_but_never_prose() {
    let body = TurnPlace {
        number: 1,
        ..TurnPlace::default()
    };
    assert!(
        body.folds_into_log(MessageRole::Tool, false),
        "a tool call is machinery"
    );
    assert!(
        body.folds_into_log(MessageRole::Assistant, false),
        "a row with no prose is machinery"
    );
    assert!(
        !body.folds_into_log(MessageRole::Assistant, true),
        "prose stays on the page"
    );
    let head = TurnPlace {
        number: 1,
        work_head: true,
        ..TurnPlace::default()
    };
    assert!(
        !head.folds_into_log(MessageRole::Tool, false),
        "the head carries the summary and always paints"
    );
}

#[test]
fn a_click_overrides_a_live_or_failed_work_log() {
    assert!(
        work_log_open(true, false, false),
        "auto_open still opens when a caller asks for it"
    );
    assert!(
        !work_log_open(true, false, true),
        "closing a live log stays closed"
    );
    assert!(
        work_log_open(false, true, false),
        "opening a finished log stays open"
    );
    assert!(!work_log_open(false, false, false));
    assert!(!work_log_open(true, true, true), "an explicit close wins");
}

/// The work-log ring spins only while a call is in flight. A failure keeps the
/// log open (`run_forced_open`) but must not read as live work.
#[test]
fn only_a_running_call_spins_the_work_log() {
    let mut call = tool("t", None, None, None);

    call.tool_status = Some(ToolStatus::Running);
    assert!(tool_running(&call));
    assert!(run_forced_open(&call));

    call.tool_status = Some(ToolStatus::Error);
    assert!(!tool_running(&call), "a failure is finished work");
    assert!(run_forced_open(&call), "but it still forces the log open");

    call.tool_status = Some(ToolStatus::Success);
    assert!(!tool_running(&call));
    assert!(!run_forced_open(&call));

    call.tool_status = None;
    assert!(!tool_running(&call));
}

#[test]
fn turns_number_user_prompts_and_collapse_the_work_between_them() {
    let mut user = msg("u", MessageRole::User);
    user.entry_type = None;
    let mut note = msg("n", MessageRole::User);
    note.entry_type = Some(ri_sdk::message::EntryKind::Annotation);
    let mut thinking = msg("a", MessageRole::Assistant);
    thinking.reasoning = Some("plan".into());
    thinking.content = "done".into();
    let mut failed = tool("t", Some("a.rs"), Some("+a"), None);
    failed.tool_status = Some(ToolStatus::Error);
    let messages = vec![user.clone(), failed, thinking.clone(), note, user, thinking];
    let places = turn_places(&messages);
    assert!(places[0].opens && places[0].number == 1);
    assert!(places[1].work_head && places[1].forced);
    assert!(!places[2].work_head);
    assert_eq!(places[2].number, 1);
    assert!(!places[3].opens);
    assert!(places[4].opens && places[4].number == 2);
    assert!(places[5].work_head && places[5].number == 2);
    assert!(
        !places[2].narration,
        "the answer after the tools stays the answer"
    );
}

/// "Now let me search" is said in order to call a tool. It belongs in the
/// work log. The reply after the calls is the answer.
#[test]
fn an_aside_before_a_tool_joins_the_work_log() {
    let user = msg("u", MessageRole::User);
    let mut aside = msg("a1", MessageRole::Assistant);
    aside.content = "Now let me search for any emails.".into();
    let mut call = msg("t", MessageRole::Tool);
    call.tool_name = Some("bash".into());
    let mut answer = msg("a2", MessageRole::Assistant);
    answer.content = "I searched the documents.".into();
    let places = turn_places(&[user, aside, call, answer]);
    assert!(places[1].narration && places[1].work_head);
    assert!(!places[2].work_head && places[2].work_tail);
    assert!(!places[3].narration && !places[3].work_head);

    let mut only = msg("a", MessageRole::Assistant);
    only.content = "Just the answer.".into();
    let places = turn_places(&[msg("u", MessageRole::User), only]);
    assert!(!places[1].narration);
    assert!(!places[1].work_head);
}

/// Thoughts interleave with the calls. A thought that follows a tool call stays
/// machinery in the same turn, so it draws where it happened. Hoisting the
/// turn's last thought to the head put it *above* the call it followed.
#[test]
fn a_thought_after_a_tool_call_stays_in_place() {
    let user = msg("u", MessageRole::User);
    let mut first = msg("t1", MessageRole::Assistant);
    first.reasoning = Some("plan the search".into());
    let mut call = msg("c", MessageRole::Tool);
    call.tool_name = Some("bash".into());
    let mut second = msg("t2", MessageRole::Assistant);
    second.reasoning = Some("revise after the result".into());
    let mut answer = msg("a", MessageRole::Assistant);
    answer.content = "done".into();

    let places = turn_places(&[user, first, call, second, answer]);
    // One turn. The first thought heads the log; the second stays inside it,
    // between the call and the answer, rather than being folded onto the head.
    assert_eq!(places[1].number, 1);
    assert!(places[1].work_head);
    assert_eq!(places[3].number, 1);
    assert!(!places[3].work_head);
    assert!(!places[3].narration, "a thought is not the prose aside");
    assert!(!places[4].work_head, "the answer is not work");
}

/// `grep … >/dev/null` is a command. The last path segment is `null`, which
/// is not the name of a file the call edited.
#[test]
fn a_shell_redirect_is_not_the_step_title() {
    let mut message = msg("t", MessageRole::Tool);
    message.tool_name = Some("bash".into());
    message.tool_args = Some(r#"{"command":"grep -rli waking . >/dev/null"}"#.into());
    let (title, note) = tool_heading(&message);
    assert_eq!(title, "Ran command");
    assert!(note.contains(">/dev/null"), "{note}");
    assert!(!title.contains("null"));

    let edited = tool("e", Some("src/views/chat.rs"), Some("+a\n-b"), None);
    let (title, note) = tool_heading(&edited);
    assert_eq!(title, "Edited chat.rs");
    assert_eq!(note, "+1 −1");
}

/// Zeros must not appear as claims. "0 files changed" reads as a fact when the
/// truth is that the calls did not report one.
#[test]
fn a_summary_omits_what_did_not_happen() {
    assert_eq!(
        run_summary(&[tool("a", None, None, None)]).line(),
        "1 action"
    );
    assert_eq!(
        run_summary(&[tool("a", Some("x.rs"), Some("+one"), Some(500))]).line(),
        "1 action  ·  1 file changed  ·  +1  ·  500ms"
    );
}

/// A `read` answers with the path it read and no diff. Taking that path as a
/// change drew a "Files changed" panel under an answer that edited nothing, one
/// row per file read with `+0 −0` beside it.
#[test]
fn a_read_is_not_a_changed_file() {
    let run = vec![
        tool("r1", Some("src/app.rs"), None, Some(40)),
        tool("r2", Some("src/theme.rs"), None, Some(40)),
    ];

    let summary = run_summary(&run);
    assert_eq!(summary.files, 0, "no call reported a changed line");
    assert_eq!(summary.line(), "2 actions  ·  80ms");

    let (files, excerpt) = run_files(&run);
    assert!(files.is_empty(), "nothing to list under the answer");
    assert!(excerpt.is_none(), "no diff to show");

    // The work log's own totals agree: two calls, no change. The head is the
    // thought that opened the turn, so it aggregates the two calls beneath it.
    let mut call_one = run[0].clone();
    let mut call_two = run[1].clone();
    call_one.tool_name = Some("read".into());
    call_two.tool_name = Some("read".into());
    let mut aside = msg("a", MessageRole::Assistant);
    aside.reasoning = Some("read the two files first".into());
    let messages = vec![msg("u", MessageRole::User), aside, call_one, call_two];
    let places = turn_places(&messages);
    let work = turn_work_index(&messages, &places);
    let head = work.head_at(1).expect("asides head the log");
    assert_eq!(head.summary.actions, 2);
    assert_eq!(head.summary.files, 0, "two reads are not two files changed");
}

/// A write of identical content changes no line, so it reports no change.
#[test]
fn a_diff_without_changed_lines_is_not_a_change() {
    let run = vec![tool("w", Some("src/app.rs"), Some("{}"), None)];
    assert_eq!(run_summary(&run).files, 0);
    assert!(run_files(&run).0.is_empty());
}

/// `+0 −0` is not a statement about anything, and a new file loses no lines.
#[test]
fn counts_state_only_the_side_that_happened() {
    assert_eq!(count_pair(0, 0), "");
    assert_eq!(count_pair(4, 0), "+4");
    assert_eq!(count_pair(0, 2), "−2");
    assert_eq!(count_pair(4, 2), "+4 −2");
    assert_eq!(count_sides(4, 0), (Some("+4".to_string()), None));
    assert_eq!(count_sides(0, 2), (None, Some("−2".to_string())));
    assert_eq!(count_sides(0, 0), (None, None));
}

/// A failure footer states the change it measured, and says "no files changed"
/// only when the call reported no diff at all.
#[test]
fn a_failed_call_states_the_change_it_measured() {
    assert_eq!(
        super::tools::failure_footer("boom", None),
        "Failed · no files changed"
    );
    assert_eq!(
        super::tools::failure_footer("boom", Some((3, 1))),
        "Failed · +3 −1"
    );
    assert_eq!(
        super::tools::failure_footer("boom", Some((3, 0))),
        "Failed · +3"
    );
    // A binary diff has lines on neither side; the verdict stands alone rather
    // than printing `+0 −0` or denying that a file changed.
    assert_eq!(super::tools::failure_footer("boom", Some((0, 0))), "Failed");
}

#[test]
fn prose_code_spans_cover_each_line() {
    let palette = SyntaxPalette::for_theme(&Theme::get(crate::theme::ThemeId::Nord));
    let line = "fn hi()";
    let spans = line_color_spans(line, "rust", palette);
    let mut covered = vec![false; line.len()];
    for (range, _) in &spans {
        assert!(line.is_char_boundary(range.start) && line.is_char_boundary(range.end));
        for index in range.clone() {
            assert!(!covered[index], "overlap at {index}");
            covered[index] = true;
        }
    }
    assert!(covered.iter().all(|bit| *bit), "a token was dropped");
}

#[test]
fn cached_markdown_reuses_rc_and_keeps_streaming_separate() {
    let sample = "# Heading\n\nSome prose with `inline` code.\n\n```rust\nfn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n```\n";
    let first = cached_markdown(sample, false);
    let second = cached_markdown(sample, false);
    assert!(
        Rc::ptr_eq(&first, &second),
        "finalized cache hit must return the same Rc without reparsing"
    );
    assert!(is_markdown_cached(sample));

    // Streaming slot should not pollute the finalized cache.
    let live_sample = "## Streaming draft\n\npartial token...";
    let s1 = cached_markdown(live_sample, true);
    let s2 = cached_markdown(live_sample, true);
    assert!(Rc::ptr_eq(&s1, &s2));
    assert!(!is_markdown_cached(live_sample));
}

#[test]
fn precomputed_carried_run_and_turn_work_index_match_turn_structure() {
    let user = msg("u1", MessageRole::User);
    let mut aside = msg("a1", MessageRole::Assistant);
    aside.content = "Checking the file first.".into();
    aside.reasoning = Some("inspecting layout".into());
    let mut call = tool("t1", Some("src/lib.rs"), Some("+1\n-0"), Some(120));
    call.tool_status = Some(ToolStatus::Error);
    let mut answer = msg("a2", MessageRole::Assistant);
    answer.content = "Done.".into();

    let messages = vec![user, aside, call, answer];
    let runs = run_index(&messages);
    let places = turn_places(&messages);
    let work = turn_work_index(&messages, &places);

    // Carried run from tool `t1` reaches the final answer `a2` in O(1).
    let carried = runs
        .carried_meta_at(3)
        .expect("answer should carry preceding tool run");
    assert_eq!(carried.files.len(), 1);
    assert_eq!(carried.files[0].path, "src/lib.rs");
    assert!(runs.tail_carried_meta().is_some());

    // Work head is the aside at index 1 and aggregates error/summary/preview.
    let head = work.head_at(1).expect("aside heads the turn work log");
    assert!(head.errored);
    assert!(!head.running);
    assert_eq!(head.summary.actions, 1);
    assert_eq!(head.preview.as_deref(), Some("inspecting layout"));
    assert!(work.head_at(3).is_none());
}

#[test]
fn pass2_perf_report() {
    let sample = "\
## Summary of optimizations\n\n\
We flattened the per-line token spans into contiguous `Vec` buffers and cached parsed blocks in a thread-local `Rc` LRU.\n\n\
```rust\n\
pub fn sum_squares(values: &[i64]) -> i64 {\n\
    let mut total = 0_i64;\n\
    for &value in values {\n\
        total += value * value;\n\
    }\n\
    total\n\
}\n\
```\n\n\
| Stage | Before | After |\n\
| --- | --- | --- |\n\
| Parse | O(N) | O(1) |\n\
| Refcount | Atomic | Local Rc |\n";

    // Cold parse (owned CachedMarkdown produced on Tokio blocking pool)
    let cold_iters = 1000usize;
    let t0 = std::time::Instant::now();
    let mut blocks = 0usize;
    for _ in 0..cold_iters {
        let parsed = parse_cached_markdown(gpui::SharedString::from(sample));
        blocks += parsed.block_count();
    }
    let cold_elapsed = t0.elapsed();

    // Warm UI-thread Rc LRU hit
    let _ = cached_markdown(sample, false);
    let warm_iters = 100_000usize;
    let t1 = std::time::Instant::now();
    for _ in 0..warm_iters {
        let hit = cached_markdown(sample, false);
        blocks += hit.block_count();
    }
    let warm_elapsed = t1.elapsed();
    std::hint::black_box(blocks);

    eprintln!(
        "perf[pass2]: cold parse_cached_markdown={}x in {:?} ({:.2} us/op), warm cached_markdown={}x in {:?} ({:.3} us/op)",
        cold_iters,
        cold_elapsed,
        cold_elapsed.as_secs_f64() * 1e6 / cold_iters as f64,
        warm_iters,
        warm_elapsed,
        warm_elapsed.as_secs_f64() * 1e6 / warm_iters as f64,
    );
}

