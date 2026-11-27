use crate::callbacks::{
    ClickHandler, HunkHandler, IndexHandler, StepHandler, StrHandler, UndoFileHandler,
};

use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement,
    Styled, div, prelude::*, px,
};
use ri_sdk::protocol::{UndoChangeKind, UndoTurnSummary};

use crate::components::{ICON_MD, ICON_XS, Icon, icon_at};
use crate::state::AppState;
use crate::theme::{FONT_MONO, FONT_SANS, Theme};

mod parse;
pub use parse::{
    ChangesetTotals, DiffHunk, DiffKind, DiffLine, DiffStatus, ParsedChangeset, ParsedFile,
    compute_word_diff, counts_label, diff_row_numbers, hunk_starts, is_whitespace_only,
    parse_unified_diff,
};

/// The panel's controls, gathered into one value so a new control is a field
/// rather than a seventh positional argument.
pub struct DiffHandlers {
    pub on_wrap: ClickHandler,
    /// Show or hide changed lines that differ only in whitespace.
    pub on_whitespace: ClickHandler,
    pub on_select_file: IndexHandler,
    /// Fold or unfold one hunk: the file's path and the hunk's index.
    pub on_toggle_hunk: HunkHandler,
    pub on_close: ClickHandler,
    /// Expand or collapse the Undo History drawer inside the panel.
    pub on_toggle_undo_history: ClickHandler,
    /// Expand or collapse one turn in the Undo History drawer by turn id.
    pub on_toggle_undo_turn: StrHandler,
    /// Undo all active changes in one turn (by turn id).
    pub on_undo_turn: StrHandler,
    /// Redo all undone changes in one turn (by turn id).
    pub on_redo_turn: StrHandler,
    /// Surgically undo one tool step by step id.
    pub on_undo_step: StepHandler,
    /// Surgically undo one file inside a turn: `(turn_id, rel_path)`.
    pub on_undo_file: UndoFileHandler,
}

/// How many rows of one file the body lays out. `ri-web` renders a file's diff
/// whole; GPUI shapes every element it is given, so a five-thousand-line
/// changeset would be five thousand rows in one layout pass. The transcript's
/// inline gutter is capped for the same reason.
const DIFF_BODY_MAX_ROWS: usize = 500;

fn status_color(theme: Theme, status: DiffStatus) -> gpui::Rgba {
    match status {
        DiffStatus::Added => theme.success,
        DiffStatus::Deleted => theme.destructive,
        DiffStatus::Renamed => theme.info,
        DiffStatus::Binary => theme.muted_foreground,
        DiffStatus::Modified => theme.warning,
    }
}

/// `+42 -17`, in the colours the strip has always used for the two sides.
fn counts(theme: Theme, additions: usize, deletions: usize) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(4.))
        .font_family(FONT_MONO)
        .text_size(px(10.))
        .child(
            div()
                .text_color(theme.success)
                .child(format!("+{additions}")),
        )
        .child(
            div()
                .text_color(theme.destructive)
                .child(format!("-{deletions}")),
        )
}

/// One hunk's header, as the disclosure it now is: a chevron, the `@@` line, and
/// the hunk's own `+4 -4`. Clicking it folds the rows beneath without touching
/// the selected file or the panel's scroll position.
fn hunk_header(
    theme: Theme,
    path: &str,
    index: usize,
    hunk: &DiffHunk,
    folded: bool,
    on_toggle: &HunkHandler,
) -> impl IntoElement {
    let (additions, deletions) = hunk.stats();
    let label = if folded { "Unfold hunk" } else { "Fold hunk" };
    let handler = on_toggle.clone();
    let file = path.to_string();
    let selector = format!("diff-hunk-{index}");
    div()
        .id(format!("diff-hunk-{path}-{index}"))
        .debug_selector(move || selector.clone())
        .w_full()
        .flex()
        .items_center()
        .gap(px(6.))
        .font_family(FONT_MONO)
        .text_size(px(10.5))
        .line_height(px(18.))
        .bg(theme.info.opacity(0.08))
        .border_t_1()
        .border_color(theme.border)
        .px_3()
        .py_1()
        .text_color(theme.info)
        .cursor_pointer()
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .hover(|style| style.bg(theme.info.opacity(0.16)))
        .on_click(move |event, window, cx| handler(file.clone(), index, event, window, cx))
        .child(
            icon_at(
                if folded {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronDown
                },
                ICON_XS,
            )
            .text_color(theme.info),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(hunk.header.clone()),
        )
        .child(counts(theme, additions, deletions))
}

/// What a folded hunk leaves behind: one row that says how much is inside it.
fn folded_summary(theme: Theme, index: usize, lines: usize) -> impl IntoElement {
    let selector = format!("diff-hunk-folded-{index}");
    div()
        .id(format!("diff-hunk-folded-row-{index}"))
        .debug_selector(move || selector.clone())
        .px_3()
        .py(px(5.))
        .font_family(FONT_SANS)
        .text_size(px(10.))
        .text_color(theme.muted_foreground)
        .child(format!(
            "{} line{} folded",
            lines,
            if lines == 1 { "" } else { "s" }
        ))
}

/// The changeset review surface: which files changed, and one file's hunks with
/// both line numbers.
///
/// The change-snapshot list that used to sit here is gone. `ri-web` keeps the
/// snapshots as an allow-list behind the message row's Undo and renders none of
/// them; drawing one row per recorded change turned this panel into a wall of
/// identical `restore_changeset` rows with the diff itself pushed out of the
/// window - which is exactly how a demo workspace with a few hundred snapshots
/// made the panel unusable.
pub fn git_diff_panel(
    theme: Theme,
    state: &AppState,
    parsed: Option<&ParsedChangeset>,
    workspace: Option<String>,
    handlers: DiffHandlers,
) -> impl IntoElement {
    let DiffHandlers {
        on_wrap,
        on_whitespace,
        on_select_file,
        on_toggle_hunk,
        on_close,
        on_toggle_undo_history,
        on_toggle_undo_turn,
        on_undo_turn,
        on_redo_turn,
        on_undo_step,
        on_undo_file,
    } = handlers;
    let undo_turns = state
        .current_session()
        .map(|s| s.undo_turns.as_slice())
        .unwrap_or(&[]);
    let empty_changeset = ParsedChangeset::default();
    if parsed.is_none() && undo_turns.is_empty() {
        return div().id("diff-empty");
    }
    let changeset = parsed.unwrap_or(&empty_changeset);
    let files = &changeset.files;
    let wrap = state.wrap_diffs;
    let whitespace = state.diff_whitespace;
    let totals = ChangesetTotals::of(files);
    let total = files.len();
    let selected = state.diff_file_index.min(total.saturating_sub(1));
    let selected_file = files.get(selected);
    let selected_undo_turn_id = selected_file.and_then(|file| {
        find_active_turn_for_file(undo_turns, &file.path).map(str::to_string)
    });
    // The changeset total belongs in the subtitle: the header is where a reader
    // asks how much changed, and `Git diff` alone answers nothing.
    let subtitle = if total > 0 {
        format!(
            "{} · {}",
            workspace.as_deref().unwrap_or("Workspace"),
            totals.summary()
        )
    } else {
        format!(
            "{} · {} tracked turn{}",
            workspace.as_deref().unwrap_or("Workspace"),
            undo_turns.len(),
            if undo_turns.len() == 1 { "" } else { "s" }
        )
    };

    let header = div()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .child(icon_at(Icon::FileText, ICON_MD).text_color(theme.info))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_sm()
                        .text_color(theme.foreground)
                        .child("Git diff"),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .font_family(FONT_SANS)
                        .text_size(px(10.))
                        .text_color(theme.muted_foreground)
                        .child(subtitle),
                ),
        )
        .when(selected > 0, |el| {
            let on_select_file = on_select_file.clone();
            el.child(
                div()
                    .id("diff-prev-file")
                    .debug_selector(|| "diff-prev-file".to_string())
                    .p_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent))
                    .on_click(move |e, w, cx| on_select_file(selected - 1, e, w, cx))
                    .child(icon_at(Icon::ChevronLeft, ICON_MD).text_color(theme.muted_foreground)),
            )
        })
        .when(total > 1 && selected + 1 < total, |el| {
            let on_select_file = on_select_file.clone();
            el.child(
                div()
                    .id("diff-next-file")
                    .debug_selector(|| "diff-next-file".to_string())
                    .p_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent))
                    .on_click(move |e, w, cx| on_select_file(selected + 1, e, w, cx))
                    .child(icon_at(Icon::ChevronRight, ICON_MD).text_color(theme.muted_foreground)),
            )
        })
        .child(
            div()
                .id("close-diff")
                .p_1()
                .rounded_md()
                .cursor_pointer()
                .hover(|s| s.bg(theme.accent))
                .on_click({
                    let cb = on_close.clone();
                    move |e, w, cx| cb(e, w, cx)
                })
                .child(icon_at(Icon::X, ICON_MD).text_color(theme.muted_foreground)),
        );

    let tree = div()
        .id("diff-tree")
        .max_h(px(160.))
        .overflow_y_scroll()
        .px_2()
        .py_1()
        .border_b_1()
        .border_color(theme.border)
        .children(files.iter().enumerate().map({
            let on_select_file = on_select_file.clone();
            move |(i, file)| {
                let active = i == selected;
                let on_select_file = on_select_file.clone();
                let (additions, deletions) = (file.additions, file.deletions);
                let row_selector = format!("diff-file-{i}");
                div()
                    .id(row_selector.clone())
                    .debug_selector(move || row_selector.clone())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(if active { theme.accent } else { theme.card })
                    .cursor_pointer()
                    .role(Role::Button)
                    .aria_label(format!(
                        "{} {} {}",
                        file.status.letter(),
                        file.path,
                        counts_label(additions, deletions)
                    ))
                    .on_click(move |e, w, cx| on_select_file(i, e, w, cx))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_xs()
                            .text_color(status_color(theme, file.status))
                            .child(file.status.letter()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .font_family(FONT_MONO)
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(file.path.clone()),
                    )
                    // The same counts the strip shows for the file it draws:
                    // one changeset, one arithmetic, two places to read it.
                    .child(counts(theme, additions, deletions))
            }
        }));

    let strip = selected_file.map(|file| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_shrink_0()
                    .font_family(FONT_MONO)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_xs()
                    .text_color(status_color(theme, file.status))
                    .child(file.status.letter()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_family(FONT_MONO)
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(file.path.clone()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_family(FONT_MONO)
                    .text_size(px(10.))
                    .text_color(theme.muted_foreground)
                    .child(format!("{} / {}", selected + 1, total)),
            )
            .child(counts(theme, file.additions, file.deletions))
            .child(
                div()
                    .id("wrap-diff")
                    .debug_selector(|| "wrap-diff".to_string())
                    .flex_shrink_0()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .font_family(FONT_SANS)
                    .text_xs()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent))
                    .on_click({
                        let cb = on_wrap.clone();
                        move |e, w, cx| cb(e, w, cx)
                    })
                    .child(if wrap { "Unwrap" } else { "Wrap" }),
            )
            .child(
                div()
                    .id("whitespace-diff")
                    .debug_selector(|| "whitespace-diff".to_string())
                    .flex_shrink_0()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .font_family(FONT_SANS)
                    .text_xs()
                    .cursor_pointer()
                    // The toggle states itself with a word and a wash; the note
                    // under the last hunk says how much it hid.
                    .role(Role::Button)
                    .aria_label("Hide whitespace-only changes")
                    .when(whitespace, |el| {
                        el.bg(theme.accent).text_color(theme.foreground)
                    })
                    .when(!whitespace, |el| el.text_color(theme.muted_foreground))
                    .hover(|s| s.bg(theme.accent))
                    .on_click({
                        let cb = on_whitespace.clone();
                        move |e, w, cx| cb(e, w, cx)
                    })
                    .child("Whitespace"),
            )
            .when_some(selected_undo_turn_id.clone(), |el, turn_id| {
                let rel_path = file.path.to_string();
                let on_undo_file = on_undo_file.clone();
                let pending = state.undo_pending;
                el.child(
                    div()
                        .id("diff-undo-selected-file")
                        .debug_selector(|| "diff-undo-selected-file".to_string())
                        .flex_shrink_0()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.subtle)
                        .font_family(FONT_SANS)
                        .text_xs()
                        .text_color(if pending {
                            theme.muted_foreground
                        } else {
                            theme.foreground
                        })
                        .when(pending, |btn| btn.opacity(0.55))
                        .when(!pending, |btn| {
                            btn.cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .on_click(move |e, w, cx| {
                                    on_undo_file(turn_id.clone(), rel_path.clone(), e, w, cx)
                                })
                        })
                        .child("Undo"),
                )
            })
    });

    let mut rows: Vec<gpui::AnyElement> = Vec::new();
    let mut rendered = 0usize;
    // Rows the whitespace mode hid, and rows this panel would draw if nothing
    // were folded. The first is stated under the last hunk; the second is what
    // the truncation note counts against.
    let mut hidden_whitespace = 0usize;
    let mut visible_total = 0usize;
    if let Some(file) = selected_file {
        let has_collapsed = !state.collapsed_hunks.is_empty();
        let file_lang =
            crate::syntax::Language::from_path(&file.path).unwrap_or(crate::syntax::Language::Plain);
        let palette = crate::theme::SyntaxPalette::for_theme(&theme);
        for (index, hunk) in changeset.file_hunks(file).iter().enumerate() {
            let folded =
                has_collapsed && state.collapsed_hunks.contains(&(file.path.to_string(), index));
            rows.push(
                hunk_header(theme, &file.path, index, hunk, folded, &on_toggle_hunk)
                    .into_any_element(),
            );
            let (shown, hidden) = changeset.hunk_visible(hunk, whitespace);
            hidden_whitespace += hidden;
            if folded {
                // The rows are gone from the layout, not from the diff: the
                // header above still carries the hunk's `+4 -4`.
                rows.push(folded_summary(theme, index, shown.len()).into_any_element());
                continue;
            }
            visible_total += shown.len();
            let mut lex_state = crate::syntax::LexerState::default();
            for line in shown {
                let wash = match line.kind {
                    DiffKind::Added => Some(theme.success.opacity(0.12)),
                    DiffKind::Removed => Some(theme.destructive.opacity(0.12)),
                    DiffKind::Same => None,
                };
                let text = match line.kind {
                    DiffKind::Same => theme.foreground.opacity(0.85),
                    _ => theme.foreground,
                };
                let highlights = crate::syntax::highlight_line_styles(
                    &line.content,
                    file_lang,
                    &mut lex_state,
                    palette,
                );
                let code_el: gpui::AnyElement = if highlights.is_empty() {
                    line.content.clone().into_any_element()
                } else {
                    gpui::StyledText::new(line.content.clone())
                        .with_highlights(highlights)
                        .into_any_element()
                };
                // Named by its drawn position, so a test can say how many rows
                // the panel is showing without reading the code column.
                let row_selector = format!("diff-line-{rendered}");
                rows.push(
                    div()
                        .id(format!("diff-line-{row_selector}"))
                        .debug_selector(move || row_selector.clone())
                        .flex()
                        .items_start()
                        .font_family(FONT_MONO)
                        .text_size(px(11.))
                        .line_height(px(18.))
                        .when_some(wash, |el, wash| el.bg(wash))
                        .child(
                            div()
                                .w(px(42.))
                                .flex_shrink_0()
                                .border_r_1()
                                .border_color(theme.border)
                                .pr_2()
                                .text_right()
                                .text_color(theme.muted_foreground.opacity(0.55))
                                .child(line.old.map_or_else(String::new, |v| v.to_string())),
                        )
                        .child(
                            div()
                                .w(px(42.))
                                .flex_shrink_0()
                                .border_r_1()
                                .border_color(theme.border)
                                .pr_2()
                                .text_right()
                                .text_color(theme.muted_foreground.opacity(0.55))
                                .child(line.new.map_or_else(String::new, |v| v.to_string())),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .pl_3()
                                .text_color(text)
                                .when(!wrap, |el| el.whitespace_nowrap())
                                .child(code_el),
                        )
                        .into_any_element(),
                );
                rendered += 1;
                if rendered >= DIFF_BODY_MAX_ROWS {
                    break;
                }
            }
            if rendered >= DIFF_BODY_MAX_ROWS {
                break;
            }
        }
        if hidden_whitespace > 0 {
            rows.push(
                div()
                    .id("diff-whitespace-note")
                    .debug_selector(|| "diff-whitespace-note".to_string())
                    .px_3()
                    .py(px(6.))
                    .font_family(FONT_SANS)
                    .text_size(px(10.))
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} whitespace-only line{} hidden",
                        hidden_whitespace,
                        if hidden_whitespace == 1 { "" } else { "s" }
                    ))
                    .into_any_element(),
            );
        }
        if visible_total > rendered {
            rows.push(
                div()
                    .px_3()
                    .py_2()
                    .font_family(FONT_SANS)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} more lines not shown",
                        visible_total.saturating_sub(rendered)
                    ))
                    .into_any_element(),
            );
        }
    }

    let body = div()
        .id("diff-body")
        .debug_selector(|| "diff-body".to_string())
        .flex_1()
        .min_h_0()
        .min_w_0()
        .overflow_y_scroll()
        .when(!wrap, |el| el.overflow_x_scroll())
        .bg(theme.surface_canvas(state.frost))
        .when(rows.is_empty(), |el| {
            el.child(
                div()
                    .m_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted.opacity(0.2))
                    .px_4()
                    .py_6()
                    .font_family(FONT_SANS)
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(if total == 0 {
                        "No textual hunks to display."
                    } else {
                        "This file has no textual hunks to display."
                    }),
            )
        })
        .children(rows);

    let undo_section = (!undo_turns.is_empty()).then(|| {
        undo_history_section(
            theme,
            state,
            undo_turns,
            on_toggle_undo_history,
            on_toggle_undo_turn,
            on_undo_turn,
            on_redo_turn,
            on_undo_step,
            on_undo_file,
        )
    });

    div()
        .id("git-diff")
        .debug_selector(|| "git-diff".to_string())
        .w(px(420.))
        .min_w_0()
        .overflow_hidden()
        .h_full()
        .border_l_1()
        .border_color(theme.border)
        .bg(theme.surface_chrome(state.frost))
        .flex()
        .flex_col()
        .child(header)
        .children(undo_section)
        .when(total > 0, |el| el.child(tree))
        .children(strip)
        .child(body)
}

/// Find the most recent active (non-undone) turn that still has an un-reverted
/// change for `rel_path`.
fn find_active_turn_for_file<'a>(
    turns: &'a [UndoTurnSummary],
    rel_path: &str,
) -> Option<&'a str> {
    turns.iter().find_map(|turn| {
        let matched = turn.steps.iter().any(|step| {
            step.changes
                .iter()
                .any(|ch| !ch.undone && ch.rel_path == rel_path)
        });
        matched.then_some(turn.turn_id.as_str())
    })
}

fn undo_kind_meta(theme: Theme, kind: UndoChangeKind) -> (&'static str, gpui::Rgba) {
    match kind {
        UndoChangeKind::Created => ("A", theme.success),
        UndoChangeKind::Modified => ("M", theme.warning),
        UndoChangeKind::Deleted => ("D", theme.destructive),
    }
}

/// Compact collapsible Undo History drawer grouped by Turn, with expandable
/// per-step and per-file surgical undo rows.
#[allow(clippy::too_many_arguments)]
fn undo_history_section(
    theme: Theme,
    state: &AppState,
    turns: &[UndoTurnSummary],
    on_toggle_history: ClickHandler,
    on_toggle_turn: StrHandler,
    on_undo_turn: StrHandler,
    on_redo_turn: StrHandler,
    on_undo_step: StepHandler,
    on_undo_file: UndoFileHandler,
) -> impl IntoElement {
    let open = state.undo_history_open;
    let pending = state.undo_pending;
    let active_turns = turns.iter().filter(|t| !t.undone).count();
    let count_label = if active_turns == turns.len() {
        format!(
            "{} turn{}",
            turns.len(),
            if turns.len() == 1 { "" } else { "s" }
        )
    } else {
        format!("{active_turns}/{} active", turns.len())
    };

    div()
        .id("diff-undo-history")
        .debug_selector(|| "diff-undo-history".to_string())
        .border_b_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .child(
            div()
                .id("diff-undo-history-toggle")
                .debug_selector(|| "diff-undo-history-toggle".to_string())
                .px_3()
                .py(px(6.))
                .flex()
                .items_center()
                .gap(px(6.))
                .bg(theme.subtle.opacity(0.6))
                .cursor_pointer()
                .hover(|s| s.bg(theme.accent.opacity(0.7)))
                .on_click(move |e, w, cx| on_toggle_history(e, w, cx))
                .child(
                    icon_at(
                        if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        ICON_XS,
                    )
                    .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .flex_1()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(11.5))
                        .text_color(theme.foreground)
                        .child("Undo history"),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(10.))
                        .text_color(theme.muted_foreground)
                        .child(count_label),
                ),
        )
        .when(open, |el| {
            el.child(
                div()
                    .id("diff-undo-history-list")
                    .max_h(px(210.))
                    .overflow_y_scroll()
                    .px_2()
                    .py_1()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(turns.iter().enumerate().map(|(turn_idx, turn)| {
                        let expanded = state.expanded_undo_turns.contains(&turn.turn_id);
                        let turn_id_toggle = turn.turn_id.clone();
                        let turn_id_action = turn.turn_id.clone();
                        let on_toggle_turn = on_toggle_turn.clone();
                        let on_undo_turn = on_undo_turn.clone();
                        let on_redo_turn = on_redo_turn.clone();
                        let on_undo_step = on_undo_step.clone();
                        let on_undo_file = on_undo_file.clone();
                        let turn_label = if turn.label.trim().is_empty() {
                            format!("Turn {}", turns.len() - turn_idx)
                        } else {
                            turn.label.clone()
                        };
                        let turn_sel = format!("undo-turn-{turn_idx}");
                        let action_sel = if turn.undone {
                            format!("redo-turn-btn-{turn_idx}")
                        } else {
                            format!("undo-turn-btn-{turn_idx}")
                        };
                        let file_badge = format!(
                            "{} file{}",
                            turn.file_count,
                            if turn.file_count == 1 { "" } else { "s" }
                        );

                        div()
                            .id(turn_sel.clone())
                            .debug_selector(move || turn_sel.clone())
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border.opacity(0.7))
                            .bg(theme.card)
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .px_2()
                                    .py(px(5.))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .id(format!("undo-turn-expand-{turn_idx}"))
                                            .debug_selector(move || {
                                                format!("undo-turn-expand-{turn_idx}")
                                            })
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .cursor_pointer()
                                            .on_click(move |e, w, cx| {
                                                on_toggle_turn(turn_id_toggle.clone(), e, w, cx)
                                            })
                                            .child(
                                                icon_at(
                                                    if expanded {
                                                        Icon::ChevronDown
                                                    } else {
                                                        Icon::ChevronRight
                                                    },
                                                    ICON_XS,
                                                )
                                                .text_color(theme.muted_foreground),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .font_family(FONT_SANS)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_size(px(11.5))
                                                    .text_color(if turn.undone {
                                                        theme.muted_foreground
                                                    } else {
                                                        theme.foreground
                                                    })
                                                    .child(turn_label),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_family(FONT_MONO)
                                            .text_size(px(10.))
                                            .text_color(theme.muted_foreground)
                                            .child(file_badge),
                                    )
                                    .child({
                                        let undone = turn.undone;
                                        let action_sel_dbg = action_sel.clone();
                                        div()
                                            .id(action_sel)
                                            .debug_selector(move || action_sel_dbg.clone())
                                            .flex_shrink_0()
                                            .px(px(7.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .border_1()
                                            .border_color(if undone {
                                                theme.info.opacity(0.45)
                                            } else {
                                                theme.border
                                            })
                                            .bg(if undone {
                                                theme.info.opacity(0.12)
                                            } else {
                                                theme.subtle
                                            })
                                            .font_family(FONT_SANS)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_size(px(10.5))
                                            .text_color(if undone {
                                                theme.info
                                            } else {
                                                theme.foreground
                                            })
                                            .when(pending, |btn| btn.opacity(0.5))
                                            .when(!pending, |btn| {
                                                btn.cursor_pointer()
                                                    .hover(|s| s.bg(theme.accent))
                                                    .on_click(move |e, w, cx| {
                                                        if undone {
                                                            on_redo_turn(
                                                                turn_id_action.clone(),
                                                                e,
                                                                w,
                                                                cx,
                                                            );
                                                        } else {
                                                            on_undo_turn(
                                                                turn_id_action.clone(),
                                                                e,
                                                                w,
                                                                cx,
                                                            );
                                                        }
                                                    })
                                            })
                                            .child(if undone { "Redo" } else { "Undo" })
                                    }),
                            )
                            .when(expanded, |el| {
                                let turn_id_for_files = turn.turn_id.clone();
                                el.child(
                                    div()
                                        .border_t_1()
                                        .border_color(theme.border.opacity(0.6))
                                        .px_2()
                                        .py(px(4.))
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .children(turn.steps.iter().map(|step| {
                                            let step_id = step.step_id;
                                            let step_undone = step.undone;
                                            let on_undo_step = on_undo_step.clone();
                                            let on_undo_file = on_undo_file.clone();
                                            let turn_id_step = turn_id_for_files.clone();
                                            div()
                                                .id(format!("undo-step-{step_id}"))
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(5.))
                                                        .child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .px(px(4.))
                                                                .py(px(1.))
                                                                .rounded(px(3.))
                                                                .bg(theme.subtle)
                                                                .font_family(FONT_MONO)
                                                                .text_size(px(9.5))
                                                                .text_color(theme.muted_foreground)
                                                                .child(step.tool.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .overflow_hidden()
                                                                .text_ellipsis()
                                                                .whitespace_nowrap()
                                                                .font_family(FONT_MONO)
                                                                .text_size(px(10.))
                                                                .text_color(if step_undone {
                                                                    theme.muted_foreground
                                                                } else {
                                                                    theme.foreground
                                                                })
                                                                .child(step.label.clone()),
                                                        )
                                                        .when(!step_undone, |row| {
                                                            row.child(
                                                                div()
                                                                    .id(format!(
                                                                        "undo-step-btn-{step_id}"
                                                                    ))
                                                                    .flex_shrink_0()
                                                                    .px(px(5.))
                                                                    .py(px(1.))
                                                                    .rounded(px(3.))
                                                                    .font_family(FONT_SANS)
                                                                    .text_size(px(10.))
                                                                    .text_color(
                                                                        theme.muted_foreground,
                                                                    )
                                                                    .when(!pending, |btn| {
                                                                        btn.cursor_pointer()
                                                                            .hover(|s| {
                                                                                s.bg(theme.accent)
                                                                                    .text_color(
                                                                                        theme
                                                                                            .foreground,
                                                                                    )
                                                                            })
                                                                            .on_click(
                                                                                move |e, w, cx| {
                                                                                    on_undo_step(
                                                                                        step_id, e,
                                                                                        w, cx,
                                                                                    )
                                                                                },
                                                                            )
                                                                    })
                                                                    .child("Undo step"),
                                                            )
                                                        }),
                                                )
                                                .children(step.changes.iter().map(|ch| {
                                                    let (letter, color) =
                                                        undo_kind_meta(theme, ch.kind);
                                                    let ch_id = ch.id;
                                                    let ch_undone = ch.undone;
                                                    let rel_path = ch.rel_path.clone();
                                                    let turn_id_file = turn_id_step.clone();
                                                    let on_undo_file = on_undo_file.clone();
                                                    div()
                                                        .id(format!("undo-change-{ch_id}"))
                                                        .pl(px(14.))
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(5.))
                                                        .child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .font_family(FONT_MONO)
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_size(px(10.))
                                                                .text_color(color)
                                                                .child(letter),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .overflow_hidden()
                                                                .text_ellipsis()
                                                                .whitespace_nowrap()
                                                                .font_family(FONT_MONO)
                                                                .text_size(px(10.5))
                                                                .text_color(if ch_undone {
                                                                    theme.muted_foreground
                                                                } else {
                                                                    theme.foreground
                                                                })
                                                                .child(ch.rel_path.clone()),
                                                        )
                                                        .when(ch_undone, |row| {
                                                            row.child(
                                                                div()
                                                                    .flex_shrink_0()
                                                                    .font_family(FONT_SANS)
                                                                    .text_size(px(9.5))
                                                                    .text_color(
                                                                        theme.muted_foreground,
                                                                    )
                                                                    .child("undone"),
                                                            )
                                                        })
                                                        .when(!ch_undone, |row| {
                                                            row.child(
                                                                div()
                                                                    .id(format!(
                                                                        "undo-file-btn-{ch_id}"
                                                                    ))
                                                                    .flex_shrink_0()
                                                                    .px(px(5.))
                                                                    .py(px(1.))
                                                                    .rounded(px(3.))
                                                                    .font_family(FONT_SANS)
                                                                    .text_size(px(10.))
                                                                    .text_color(theme.brand)
                                                                    .when(!pending, |btn| {
                                                                        btn.cursor_pointer()
                                                                            .hover(|s| {
                                                                                s.bg(theme.accent)
                                                                            })
                                                                            .on_click(
                                                                                move |e, w, cx| {
                                                                                    on_undo_file(
                                                                                        turn_id_file
                                                                                            .clone(),
                                                                                        rel_path
                                                                                            .clone(),
                                                                                        e,
                                                                                        w,
                                                                                        cx,
                                                                                    )
                                                                                },
                                                                            )
                                                                    })
                                                                    .child("Undo"),
                                                            )
                                                        })
                                                }))
                                        })),
                                )
                            })
                    })),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The payload the server sends for a changeset is a *bare* unified diff - no
    /// `diff --git` line, so the file has to start at the `---`/`+++` pair.
    /// Recognising only the git header is what left the panel with an empty tree
    /// and no body for every real changeset.
    #[test]
    fn bare_unified_diff_parses_into_one_added_file() {
        let diff = "--- /dev/null\n+++ b/hello_ri.py\n@@ -0,0 +1,5 @@\n+def main():\n+    print('Hello from RI')\n+\n+if __name__ == '__main__':\n+    main()\n";
        let changeset = parse_unified_diff(diff);
        let files = &changeset.files;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "hello_ri.py");
        assert_eq!(files[0].status, DiffStatus::Added);
        assert_eq!(files[0].status.letter(), "A");
        assert_eq!((files[0].additions, files[0].deletions), (5, 0));
        // The first row under the hunk header is line 1, on both sides as the
        // hunk declares them.
        let hunk = &changeset.file_hunks(&files[0])[0];
        let lines = changeset.hunk_lines(hunk);
        assert_eq!((lines[0].old, lines[0].new), (None, Some(1)));
        assert_eq!((lines[4].old, lines[4].new), (None, Some(5)));
        assert!(lines.iter().all(|line| line.old.is_none()));
    }

    /// A git-style diff still parses, and its metadata lines are not content.
    #[test]
    fn git_header_diff_keeps_counts_and_both_columns() {
        let diff = "diff --git a/src/app.rs b/src/app.rs\nindex 1a2b..3c4d 100644\n--- a/src/app.rs\n+++ b/src/app.rs\n@@ -1,2 +1,3 @@\n context\n-removed\n+added\n+added too\n";
        let changeset = parse_unified_diff(diff);
        let files = &changeset.files;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "src/app.rs");
        assert_eq!(files[0].status, DiffStatus::Modified);
        assert_eq!((files[0].additions, files[0].deletions), (2, 1));
        let hunk = &changeset.file_hunks(&files[0])[0];
        let lines = changeset.hunk_lines(hunk);
        assert_eq!((lines[0].old, lines[0].new), (Some(1), Some(1)));
        assert_eq!((lines[1].old, lines[1].new), (Some(2), None));
        assert_eq!((lines[2].old, lines[2].new), (None, Some(2)));
        assert_eq!((lines[3].old, lines[3].new), (None, Some(3)));
    }

    /// Without a `diff --git` line, the next `---`/`+++` pair is the next file -
    /// not a second pair of headers for the file already open.
    #[test]
    fn a_second_file_starts_at_its_own_header() {
        let diff = "--- a/one.txt\n+++ b/one.txt\n@@ -1 +1 @@\n-old\n+new\n--- a/two.txt\n+++ b/two.txt\n@@ -1 +1 @@\n-x\n+y\n";
        let changeset = parse_unified_diff(diff);
        let files = &changeset.files;
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, "one.txt");
        assert_eq!(files[1].path, "two.txt");
        let hunk = &changeset.file_hunks(&files[1])[0];
        assert_eq!(changeset.hunk_lines(hunk)[0].content, "-x");
    }

    /// A deleted file has no new side, so its path comes from the old one.
    #[test]
    fn a_deleted_file_takes_its_path_from_the_old_side() {
        let diff = "--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n";
        let changeset = parse_unified_diff(diff);
        let files = &changeset.files;
        assert_eq!(files[0].status, DiffStatus::Deleted);
        assert_eq!(files[0].path, "gone.txt");
        assert_eq!((files[0].additions, files[0].deletions), (0, 1));
    }

    /// A changeset with two files, one of them carrying a blank line that
    /// differs only in whitespace: the case the Whitespace toggle exists for.
    const TWO_FILES: &str = "--- a/one.txt\n+++ b/one.txt\n@@ -1,2 +1,3 @@\n keep\n-old\n+new\n+extra\n--- a/two.txt\n+++ b/two.txt\n@@ -1,2 +1,2 @@\n keep\n-\n+  \n";

    /// The header's total is summed from the parsed files, so it can never
    /// disagree with the tree rows or the strip that read the same structs.
    #[test]
    fn the_changeset_total_is_summed_from_the_parsed_files() {
        let changeset = parse_unified_diff(TWO_FILES);
        let files = &changeset.files;
        let totals = ChangesetTotals::of(files);
        assert_eq!(totals.files, 2);
        assert_eq!(totals.additions, 3);
        assert_eq!(totals.deletions, 2);
        assert_eq!(totals.summary(), "2 files · +3 -2");
        // Every file's own label, which is what the tree and the strip print.
        assert_eq!(
            counts_label(files[0].additions, files[0].deletions),
            "+2 -1"
        );
        assert_eq!(
            counts_label(files[1].additions, files[1].deletions),
            "+1 -1"
        );
        // The two sides add up to the total they are printed beside.
        let summed: (usize, usize) = files.iter().fold((0, 0), |(adds, dels), file| {
            (adds + file.additions, dels + file.deletions)
        });
        assert_eq!(summed, (totals.additions, totals.deletions));
    }

    #[test]
    fn one_file_is_spelled_in_the_singular() {
        let changeset = parse_unified_diff(TWO_FILES);
        let one = ChangesetTotals::of(&changeset.files[..1]);
        assert_eq!(one.summary(), "1 file · +2 -1");
        assert_eq!(counts_label(0, 0), "+0 -0");
    }

    /// A hunk counts its own rows, and the whitespace mode reports what it
    /// hides without touching the rows themselves.
    #[test]
    fn a_hunk_counts_its_rows_and_what_whitespace_hides() {
        let changeset = parse_unified_diff(TWO_FILES);
        let hunk = &changeset.file_hunks(&changeset.files[1])[0];
        assert_eq!(hunk.stats(), (1, 1));
        assert_eq!(changeset.hunk_lines(hunk).len(), 3);

        let (shown, hidden) = changeset.hunk_visible(hunk, false);
        assert_eq!((shown.len(), hidden), (3, 0));
        let (shown, hidden) = changeset.hunk_visible(hunk, true);
        assert_eq!((shown.len(), hidden), (1, 2));
        // The row that remains is the same row: the mode borrows, it does not
        // rewrite the patch a copy would come from.
        assert_eq!(shown[0].content, " keep");
        assert_eq!(changeset.hunk_lines(hunk).len(), 3);
        assert_eq!(hunk.stats(), (1, 1));
    }

    /// Only a `+`/`-` with nothing but spaces is whitespace-only. A context row
    /// is not a change, and hiding one would misplace both line numbers around
    /// it.
    #[test]
    fn whitespace_only_means_a_changed_blank_row() {
        let changeset = parse_unified_diff(TWO_FILES);
        let hunk = &changeset.file_hunks(&changeset.files[1])[0];
        let lines = changeset.hunk_lines(hunk);
        assert!(
            !is_whitespace_only(&lines[0]),
            "context is not a change"
        );
        assert!(is_whitespace_only(&lines[1]), "- with no text");
        assert!(is_whitespace_only(&lines[2]), "+ with only spaces");

        let kept = parse_unified_diff("--- a/x\n+++ b/x\n@@ -1 +1,2 @@\n same\n+added\n");
        let kept_hunk = &kept.file_hunks(&kept.files[0])[0];
        assert!(!is_whitespace_only(&kept.hunk_lines(kept_hunk)[1]));

        let single =
            parse_unified_diff("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-let a = 1;\n+let  a  =  1;\n");
        let single_hunk = &single.file_hunks(&single.files[0])[0];
        // A row that changes the code, not only the spacing, is a change a
        // reader has to see even in Whitespace mode.
        assert!(
            single
                .hunk_lines(single_hunk)
                .iter()
                .all(|line| !is_whitespace_only(line))
        );
    }

    #[test]
    fn word_diff_marks_addition() {
        let (old, new) = compute_word_diff("hello world", "hello there world");
        assert!(
            new.iter()
                .any(|(t, k)| t.contains("there") && *k == DiffKind::Added)
        );
        assert!(old.iter().all(|(_, k)| *k != DiffKind::Added));
    }
    #[test]
    fn diffy_rename_carries_the_new_path() {
        let changeset = parse_unified_diff(
            "diff --git a/old.rs b/new.rs\nsimilarity index 100%\nrename from old.rs\nrename to new.rs\n",
        );
        assert_eq!(changeset.files.len(), 1);
        assert_eq!(changeset.files[0].status, DiffStatus::Renamed);
        assert_eq!(changeset.files[0].path, "new.rs");
    }

    #[test]
    fn diffy_binary_patch_is_binary() {
        let changeset = parse_unified_diff(
            "diff --git a/icon.png b/icon.png\nindex 1111111..2222222 100644\nBinary files a/icon.png and b/icon.png differ\n",
        );
        assert_eq!(changeset.files.len(), 1);
        assert_eq!(changeset.files[0].status, DiffStatus::Binary);
        assert_eq!(changeset.files[0].path, "icon.png");
    }

    #[test]
    fn diffy_rejects_a_hunk_whose_count_does_not_match_its_body() {
        let changeset = parse_unified_diff("--- a/x\n+++ b/x\n@@ -1,9 +1,9 @@\n only-one-line\n");
        assert!(
            changeset.files.is_empty(),
            "malformed hunk must not be rendered as valid"
        );
    }
}
