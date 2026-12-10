use crate::callbacks::{
    ClickHandler, HunkHandler, IndexHandler, StepHandler, StrHandler, UndoFileHandler,
};

use gpui::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ListState, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::*, px,
};
use ri_sdk::protocol::{UndoChangeKind, UndoTurnSummary};
use std::rc::Rc;

use crate::components::{ICON_MD, ICON_XS, Icon, icon_at};
use crate::state::AppState;
use crate::theme::{FONT_MONO, FONT_SANS, SyntaxPalette, Theme};

mod parse;
pub use parse::{
    ChangesetTotals, DiffHunk, DiffKind, DiffLine, DiffStatus, ParsedChangeset, ParsedFile,
    compute_word_diff, counts_label, diff_row_numbers, hunk_starts, is_whitespace_only,
    parse_unified_diff,
};

pub struct DiffHandlers {
    pub on_wrap: ClickHandler,
    pub on_whitespace: ClickHandler,
    pub on_select_file: IndexHandler,
    pub on_toggle_hunk: HunkHandler,
    pub on_close: ClickHandler,
    pub on_toggle_undo_history: ClickHandler,
    pub on_toggle_undo_turn: StrHandler,
    pub on_undo_turn: StrHandler,
    pub on_redo_turn: StrHandler,
    pub on_undo_step: StepHandler,
    pub on_undo_file: UndoFileHandler,
    /// Show the patch the agent's tool calls produced.
    pub on_show_turns: ClickHandler,
    /// Show the git working tree instead.
    pub on_show_tree: ClickHandler,
    /// Ask the server for the working tree again.
    pub on_refresh_diff: ClickHandler,
}

const DIFF_BODY_MAX_ROWS: usize = 500;

pub const DIFF_FILE_ROW_HEIGHT: f32 = 24.;

const DIFF_FILE_TREE_MAX_HEIGHT: f32 = 160.;

/// Every diff body row is one line of monospaced text, so the list can be given a
/// uniform height hint before any row has been measured.
pub const DIFF_ROW_HEIGHT: f32 = 18.;

/// One row of the diff body.
///
/// The whole row plan is built once per (changeset, selected file, folds,
/// whitespace mode) and then reused by every frame: a frame maps a row index to
/// an element and nothing else. `Line` rows carry absolute indices into
/// [`ParsedChangeset::lines`], so no row borrows the changeset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffRow {
    Hunk { hunk: usize, folded: bool },
    Line { line: usize, rendered: usize },
    Folded { hunk: usize, lines: usize },
    WhitespaceNote { hidden: usize },
    Truncated { hidden: usize },
}

/// A prepared diff body: the rows to draw, the syntax state each row's line
/// starts in, and the changeset those rows index into.
pub struct DiffBody {
    pub changeset: Option<Rc<ParsedChangeset>>,
    pub rows: Vec<DiffRow>,
    /// Lexer state the row's line begins in, parallel to `rows`. Only `Line`
    /// rows use it, which is what lets a frame highlight just the handful of
    /// rows the list asks for without losing multi-line comment/string state.
    pub lexer_starts: Vec<crate::syntax::LexerState>,
    pub hunk_range: std::ops::Range<usize>,
    pub lang: crate::syntax::Language,
    pub path: SharedString,
    pub file: usize,
    pub files: usize,
    pub hidden_whitespace: usize,
    pub hide_whitespace: bool,
    pub parsing: bool,
}

impl DiffBody {
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn row(&self, index: usize) -> Option<DiffRow> {
        self.rows.get(index).copied()
    }

    pub fn hunk(&self, index: usize) -> Option<&DiffHunk> {
        let changeset = self.changeset.as_deref()?;
        changeset.hunks.get(self.hunk_range.start + index)
    }

    pub fn line(&self, index: usize) -> Option<&DiffLine> {
        self.changeset.as_deref()?.lines.get(index)
    }
}

/// What a [`DiffBody`] was built from. Cheap to compute, so it is compared on
/// every frame; the body is rebuilt only when this changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiffBodyKey {
    changeset: Option<usize>,
    parsing: bool,
    file: usize,
    hide_whitespace: bool,
    folds: u64,
}

impl DiffBodyKey {
    pub fn of(state: &AppState, changeset: Option<&Rc<ParsedChangeset>>, parsing: bool) -> Self {
        let total = changeset.map_or(0, |changeset| changeset.files.len());
        Self {
            changeset: changeset.map(|changeset| Rc::as_ptr(changeset) as usize),
            parsing,
            file: state.diff_file_index.min(total.saturating_sub(1)),
            hide_whitespace: state.diff_whitespace,
            folds: fold_key(&state.collapsed_hunks),
        }
    }
}

/// Order-independent digest of the folded hunks. Folding is what invalidates a
/// body, and a set of a few `(path, hunk)` pairs is far cheaper to digest than it
/// is to snapshot or sort on every frame.
fn fold_key(folds: &std::collections::HashSet<(String, usize)>) -> u64 {
    let mut key = 0xcbf2_9ce4_8422_2325u64 ^ (folds.len() as u64).rotate_left(32);
    for (path, index) in folds {
        let mut entry = 0xcbf2_9ce4_8422_2325u64;
        for byte in path.as_bytes() {
            entry ^= u64::from(*byte);
            entry = entry.wrapping_mul(0x0100_0000_01b3);
        }
        entry ^= (*index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        key ^= entry;
    }
    key
}

/// Build the diff body rows once, off the frame path.
///
/// Whitespace visibility, hunk folding and truncation are all decided here, so a
/// frame does zero filtering and zero allocation to find out what a row is.
pub fn build_diff_body(
    theme: Theme,
    state: &AppState,
    changeset: Option<Rc<ParsedChangeset>>,
    parsing: bool,
) -> DiffBody {
    let hide_whitespace = state.diff_whitespace;
    let mut body = DiffBody {
        changeset: None,
        rows: Vec::new(),
        lexer_starts: Vec::new(),
        hunk_range: 0..0,
        lang: crate::syntax::Language::Plain,
        path: SharedString::default(),
        file: 0,
        files: 0,
        hidden_whitespace: 0,
        hide_whitespace,
        parsing,
    };
    let Some(changeset) = changeset else {
        return body;
    };
    body.files = changeset.files.len();
    let selected = state.diff_file_index.min(body.files.saturating_sub(1));
    body.file = selected;
    body.changeset = Some(Rc::clone(&changeset));
    let Some(file) = changeset.files.get(selected) else {
        return body;
    };
    body.path = file.path.clone();
    body.hunk_range = file.hunks.clone();
    body.lang =
        crate::syntax::Language::from_path(&file.path).unwrap_or(crate::syntax::Language::Plain);
    let palette = SyntaxPalette::for_theme(&theme);
    let folds = &state.collapsed_hunks;
    let hunks = changeset.file_hunks(file);
    body.rows.reserve(hunks.len().saturating_mul(2));
    body.lexer_starts.reserve(hunks.len().saturating_mul(2));

    let mut lexer = crate::syntax::LexerState::default();
    let mut rendered = 0usize;
    let mut hidden_whitespace = 0usize;
    let mut visible_total = 0usize;
    for (index, hunk) in hunks.iter().enumerate() {
        let folded = !folds.is_empty()
            && folds
                .iter()
                .any(|(path, hunk_ix)| *hunk_ix == index && path.as_str() == file.path.as_ref());
        body.rows.push(DiffRow::Hunk {
            hunk: index,
            folded,
        });
        body.lexer_starts.push(crate::syntax::LexerState::default());
        // The note only appears in whitespace mode, which is also the only mode
        // that hides anything: `hidden_whitespace` is the count of rows this
        // body actually dropped.
        let hidden = if hide_whitespace {
            changeset.hunk_hidden_whitespace(hunk)
        } else {
            0
        };
        hidden_whitespace += hidden;
        let shown = changeset.hunk_visible_len(hunk, hide_whitespace);
        if folded {
            // A folded hunk draws none of its rows, but the lexer still has to
            // walk them: the next hunk's first line inherits this one's state.
            for line in changeset.hunk_lines(hunk) {
                crate::syntax::highlight_line_styles(&line.content, body.lang, &mut lexer, palette);
            }
            body.rows.push(DiffRow::Folded {
                hunk: index,
                lines: shown,
            });
            body.lexer_starts.push(crate::syntax::LexerState::default());
            continue;
        }
        visible_total += shown;
        for (offset, line) in changeset.hunk_lines(hunk).iter().enumerate() {
            if rendered < DIFF_BODY_MAX_ROWS && !(hide_whitespace && line.whitespace_only) {
                body.rows.push(DiffRow::Line {
                    line: hunk.lines.start + offset,
                    rendered,
                });
                body.lexer_starts.push(lexer);
                rendered += 1;
            }
            crate::syntax::highlight_line_styles(&line.content, body.lang, &mut lexer, palette);
        }
        if rendered >= DIFF_BODY_MAX_ROWS {
            break;
        }
    }
    body.hidden_whitespace = hidden_whitespace;
    if hidden_whitespace > 0 {
        body.rows.push(DiffRow::WhitespaceNote {
            hidden: hidden_whitespace,
        });
        body.lexer_starts.push(crate::syntax::LexerState::default());
    }
    if visible_total > rendered {
        body.rows.push(DiffRow::Truncated {
            hidden: visible_total.saturating_sub(rendered),
        });
        body.lexer_starts.push(crate::syntax::LexerState::default());
    }
    body
}

fn status_color(theme: Theme, status: DiffStatus) -> gpui::Rgba {
    match status {
        DiffStatus::Added => theme.success,
        DiffStatus::Deleted => theme.destructive,
        DiffStatus::Renamed => theme.info,
        DiffStatus::Binary => theme.muted_foreground,
        DiffStatus::Modified => theme.warning,
    }
}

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

fn diff_file_row(
    theme: Theme,
    file: &ParsedFile,
    index: usize,
    selected: bool,
    on_select_file: &IndexHandler,
) -> AnyElement {
    let (additions, deletions) = (file.additions, file.deletions);
    let row_selector = format!("diff-file-{index}");
    let on_select_file = on_select_file.clone();
    div()
        .id(row_selector.clone())
        .debug_selector(move || row_selector.clone())
        .h(px(DIFF_FILE_ROW_HEIGHT))
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .rounded_md()
        .bg(if selected { theme.accent } else { theme.card })
        .cursor_pointer()
        .role(Role::Button)
        .aria_label(format!(
            "{} {} {}",
            file.status.letter(),
            file.path,
            counts_label(additions, deletions)
        ))
        .on_click(move |e, w, cx| on_select_file(index, e, w, cx))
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
        .child(counts(theme, additions, deletions))
        .into_any_element()
}

/// Draw one prepared body row. Called only for rows the virtualised list asks
/// for, so syntax highlighting is bounded by the viewport, not by the diff.
fn diff_row(
    theme: Theme,
    body: &DiffBody,
    index: usize,
    wrap: bool,
    palette: SyntaxPalette,
    on_toggle_hunk: &HunkHandler,
) -> AnyElement {
    let Some(row) = body.row(index) else {
        return div().into_any_element();
    };
    match row {
        DiffRow::Hunk { hunk, folded } => match body.hunk(hunk) {
            Some(hunk_ref) => {
                hunk_header(theme, &body.path, hunk, hunk_ref, folded, on_toggle_hunk)
                    .into_any_element()
            }
            None => div().into_any_element(),
        },
        DiffRow::Folded { hunk, lines } => folded_summary(theme, hunk, lines).into_any_element(),
        DiffRow::WhitespaceNote { hidden } => whitespace_note(theme, hidden),
        DiffRow::Truncated { hidden } => truncated_note(theme, hidden),
        DiffRow::Line { line, rendered } => {
            diff_line_row(theme, body, index, line, rendered, wrap, palette)
        }
    }
}

fn diff_line_row(
    theme: Theme,
    body: &DiffBody,
    index: usize,
    line_ix: usize,
    rendered: usize,
    wrap: bool,
    palette: SyntaxPalette,
) -> AnyElement {
    let Some(line) = body.line(line_ix) else {
        return div().into_any_element();
    };
    let wash = match line.kind {
        DiffKind::Added => Some(theme.success.opacity(0.12)),
        DiffKind::Removed => Some(theme.destructive.opacity(0.12)),
        DiffKind::Same => None,
    };
    let text = match line.kind {
        DiffKind::Same => theme.foreground.opacity(0.85),
        _ => theme.foreground,
    };
    let mut lexer = body.lexer_starts.get(index).copied().unwrap_or_default();
    let highlights =
        crate::syntax::highlight_line_styles(&line.content, body.lang, &mut lexer, palette);
    let code_el: AnyElement = if highlights.is_empty() {
        line.content.clone().into_any_element()
    } else {
        gpui::StyledText::new(line.content.clone())
            .with_highlights(highlights)
            .into_any_element()
    };
    let row_selector = format!("diff-line-{rendered}");
    div()
        .id(row_selector.clone())
        .debug_selector(move || row_selector.clone())
        .flex()
        .items_start()
        .font_family(FONT_MONO)
        .text_size(px(11.))
        .line_height(px(DIFF_ROW_HEIGHT))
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
        .into_any_element()
}

fn whitespace_note(theme: Theme, hidden: usize) -> AnyElement {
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
            hidden,
            if hidden == 1 { "" } else { "s" }
        ))
        .into_any_element()
}

fn truncated_note(theme: Theme, hidden: usize) -> AnyElement {
    div()
        .px_3()
        .py_2()
        .font_family(FONT_SANS)
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(format!("{hidden} more lines not shown"))
        .into_any_element()
}

fn parsing_row(theme: Theme) -> AnyElement {
    div()
        .id("diff-parsing")
        .debug_selector(|| "diff-parsing".to_string())
        .m_3()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted.opacity(0.2))
        .px_4()
        .py_3()
        .font_family(FONT_SANS)
        .text_sm()
        .text_color(theme.muted_foreground)
        .child("Parsing diff…")
        .into_any_element()
}

pub fn git_diff_panel(
    theme: Theme,
    state: &AppState,
    body: Rc<DiffBody>,
    list: ListState,
    file_list: ListState,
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
        on_show_turns,
        on_show_tree,
        on_refresh_diff,
    } = handlers;
    let undo_turns = state
        .current_session()
        .map(|s| s.undo_turns.as_slice())
        .unwrap_or(&[]);
    if body.changeset.is_none()
        && undo_turns.is_empty()
        && !body.parsing
        && state.diff_origin == crate::state::DiffOrigin::AgentTurns
    {
        // The agent-source panel with nothing at all in it is not worth a
        // frame. The working-tree source always draws: it has its own header to
        // report "not a git repository" and the control to switch back.
        return div().id("diff-empty");
    }
    let files: &[ParsedFile] = body
        .changeset
        .as_deref()
        .map(|changeset| changeset.files.as_slice())
        .unwrap_or(&[]);
    let wrap = state.wrap_diffs;
    let whitespace = state.diff_whitespace;
    let totals = ChangesetTotals::of(files);
    let total = files.len();
    let selected = body.file.min(total.saturating_sub(1));
    let selected_file = files.get(selected);
    let selected_undo_turn_id = selected_file
        .and_then(|file| find_active_turn_for_file(undo_turns, &file.path).map(str::to_string));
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

    // Which patch is on screen, and what the working tree has to say about
    // itself. The note doubles as the "why is this empty" explanation, so the
    // panel never has to guess at an error state.
    let origin = state.diff_origin;
    let working_tree = origin == crate::state::DiffOrigin::WorkingTree;
    let tree_note = working_tree.then(|| match state.workspace_diff.as_ref() {
        Some(diff) if !diff.pending => diff.summary(),
        Some(_) => "Asking git…".to_string(),
        None => "Asking git…".to_string(),
    });
    let source_row = div()
        .id("diff-source")
        .debug_selector(|| "diff-source".to_string())
        .flex()
        .items_center()
        .gap(px(6.))
        .px_3()
        .py_1()
        .border_b_1()
        .border_color(theme.border)
        .child(source_chip(
            theme,
            "diff-source-turns",
            crate::state::DiffOrigin::AgentTurns.label(),
            !working_tree,
            on_show_turns,
        ))
        .child(source_chip(
            theme,
            "diff-source-tree",
            crate::state::DiffOrigin::WorkingTree.label(),
            working_tree,
            on_show_tree,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .font_family(FONT_MONO)
                .text_size(px(10.))
                .text_color(theme.muted_foreground)
                .when_some(tree_note, |el, note| el.child(note)),
        )
        .when(working_tree, |el| {
            el.child(
                div()
                    .id("diff-refresh")
                    .debug_selector(|| "diff-refresh".to_string())
                    .flex_shrink_0()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .font_family(FONT_SANS)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .cursor_pointer()
                    .role(Role::Button)
                    .aria_label("Refresh the working tree diff")
                    .hover(|s| s.bg(theme.accent))
                    .on_click(move |e, w, cx| on_refresh_diff(e, w, cx))
                    .child("Refresh"),
            )
        });

    let tree = div()
        .id("diff-tree")
        .debug_selector(|| "diff-tree".to_string())
        .flex()
        .flex_col()
        .h(px(
            (total as f32 * DIFF_FILE_ROW_HEIGHT).min(DIFF_FILE_TREE_MAX_HEIGHT)
        ))
        .px_2()
        .py_1()
        .border_b_1()
        .border_color(theme.border)
        .children((total > 0).then(|| {
            let files = body.changeset.clone();
            let on_select_file = on_select_file.clone();
            gpui::list(file_list, move |index, _window, _cx| {
                let Some(file) = files.as_deref().and_then(|set| set.files.get(index)) else {
                    return div().into_any_element();
                };
                diff_file_row(theme, file, index, index == selected, &on_select_file)
            })
            .flex_1()
            .min_h_0()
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
                let pending = state.undo_pending();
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
                            btn.cursor_pointer().hover(|s| s.bg(theme.accent)).on_click(
                                move |e, w, cx| {
                                    on_undo_file(turn_id.clone(), rel_path.clone(), e, w, cx)
                                },
                            )
                        })
                        .child("Undo"),
                )
            })
    });

    let palette = SyntaxPalette::for_theme(&theme);
    let has_rows = !body.is_empty();
    let parsing = body.parsing;
    let body_rows = Rc::clone(&body);
    let toggle_hunk = on_toggle_hunk.clone();
    let body_el = div()
        .id("diff-body")
        .debug_selector(|| "diff-body".to_string())
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .bg(theme.surface_canvas(state.frost))
        .when(has_rows, move |el| {
            el.child(
                gpui::list(list, move |ix, _window, _cx| {
                    diff_row(theme, &body_rows, ix, wrap, palette, &toggle_hunk)
                })
                .flex_1()
                .min_h_0(),
            )
        })
        .when(parsing, |el| el.child(parsing_row(theme)))
        .when(!has_rows && !parsing, |el| {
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
        });

    let undo_section = (!undo_turns.is_empty()).then(|| {
        UndoHistory::new(
            theme,
            state,
            undo_turns,
            UndoHistoryHandlers {
                on_toggle_history: on_toggle_undo_history,
                on_toggle_turn: on_toggle_undo_turn,
                on_undo_turn,
                on_redo_turn,
                on_undo_step,
                on_undo_file,
            },
        )
        .render()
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
        .child(source_row)
        .children(undo_section)
        .when(total > 0, |el| el.child(tree))
        .children(strip)
        .child(body_el)
}

/// One of the two diff sources, drawn as a small toggle chip.
fn source_chip(
    theme: Theme,
    id: &'static str,
    label: &'static str,
    active: bool,
    on_click: ClickHandler,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex_shrink_0()
        .px_2()
        .py_1()
        .rounded_md()
        .font_family(FONT_SANS)
        .text_xs()
        .role(Role::Button)
        .aria_label(label)
        .when(active, |el| {
            el.bg(theme.accent).text_color(theme.foreground)
        })
        .when(!active, |el| el.text_color(theme.muted_foreground))
        .cursor_pointer()
        .hover(|s| s.bg(theme.subtle))
        .on_click(move |e, w, cx| on_click(e, w, cx))
        .child(label)
}

fn find_active_turn_for_file<'a>(turns: &'a [UndoTurnSummary], rel_path: &str) -> Option<&'a str> {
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

struct UndoHistoryHandlers {
    on_toggle_history: ClickHandler,
    on_toggle_turn: StrHandler,
    on_undo_turn: StrHandler,
    on_redo_turn: StrHandler,
    on_undo_step: StepHandler,
    on_undo_file: UndoFileHandler,
}

struct UndoHistory<'a> {
    theme: Theme,
    state: &'a AppState,
    turns: &'a [UndoTurnSummary],
    handlers: UndoHistoryHandlers,
}

impl<'a> UndoHistory<'a> {
    fn new(
        theme: Theme,
        state: &'a AppState,
        turns: &'a [UndoTurnSummary],
        handlers: UndoHistoryHandlers,
    ) -> Self {
        Self {
            theme,
            state,
            turns,
            handlers,
        }
    }

    fn render(self) -> impl IntoElement {
        let Self {
            theme,
            state,
            turns,
            handlers,
        } = self;
        let UndoHistoryHandlers {
            on_toggle_history,
            on_toggle_turn,
            on_undo_turn,
            on_redo_turn,
            on_undo_step,
            on_undo_file,
        } = handlers;
        let open = state.undo_history_open;
        let pending = state.undo_pending();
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let hunk = &changeset.file_hunks(&files[0])[0];
        let lines = changeset.hunk_lines(hunk);
        assert_eq!((lines[0].old, lines[0].new), (None, Some(1)));
        assert_eq!((lines[4].old, lines[4].new), (None, Some(5)));
        assert!(lines.iter().all(|line| line.old.is_none()));
    }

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

    #[test]
    fn a_deleted_file_takes_its_path_from_the_old_side() {
        let diff = "--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n";
        let changeset = parse_unified_diff(diff);
        let files = &changeset.files;
        assert_eq!(files[0].status, DiffStatus::Deleted);
        assert_eq!(files[0].path, "gone.txt");
        assert_eq!((files[0].additions, files[0].deletions), (0, 1));
    }

    const TWO_FILES: &str = "--- a/one.txt\n+++ b/one.txt\n@@ -1,2 +1,3 @@\n keep\n-old\n+new\n+extra\n--- a/two.txt\n+++ b/two.txt\n@@ -1,2 +1,2 @@\n keep\n-\n+  \n";

    #[test]
    fn the_changeset_total_is_summed_from_the_parsed_files() {
        let changeset = parse_unified_diff(TWO_FILES);
        let files = &changeset.files;
        let totals = ChangesetTotals::of(files);
        assert_eq!(totals.files, 2);
        assert_eq!(totals.additions, 3);
        assert_eq!(totals.deletions, 2);
        assert_eq!(totals.summary(), "2 files · +3 -2");
        assert_eq!(
            counts_label(files[0].additions, files[0].deletions),
            "+2 -1"
        );
        assert_eq!(
            counts_label(files[1].additions, files[1].deletions),
            "+1 -1"
        );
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
        assert_eq!(shown[0].content, " keep");
        assert_eq!(changeset.hunk_lines(hunk).len(), 3);
        assert_eq!(hunk.stats(), (1, 1));
    }

    #[test]
    fn whitespace_only_means_a_changed_blank_row() {
        let changeset = parse_unified_diff(TWO_FILES);
        let hunk = &changeset.file_hunks(&changeset.files[1])[0];
        let lines = changeset.hunk_lines(hunk);
        assert!(!is_whitespace_only(&lines[0]), "context is not a change");
        assert!(is_whitespace_only(&lines[1]), "- with no text");
        assert!(is_whitespace_only(&lines[2]), "+ with only spaces");

        let kept = parse_unified_diff("--- a/x\n+++ b/x\n@@ -1 +1,2 @@\n same\n+added\n");
        let kept_hunk = &kept.file_hunks(&kept.files[0])[0];
        assert!(!is_whitespace_only(&kept.hunk_lines(kept_hunk)[1]));

        let single =
            parse_unified_diff("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-let a = 1;\n+let  a  =  1;\n");
        let single_hunk = &single.file_hunks(&single.files[0])[0];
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
    fn a_hunk_precomputes_what_whitespace_mode_hides() {
        let changeset = parse_unified_diff(TWO_FILES);
        let hunk = &changeset.file_hunks(&changeset.files[1])[0];
        assert_eq!(changeset.hunk_hidden_whitespace(hunk), 2);
        assert_eq!(changeset.hunk_visible_len(hunk, false), 3);
        assert_eq!(changeset.hunk_visible_len(hunk, true), 1);
        assert_eq!(hunk.kept.len(), 1, "only the context line survives");
        assert_eq!(
            changeset
                .hunk_visible_line(hunk, true, 0)
                .map(|line| line.content.as_ref()),
            Some(" keep")
        );
        assert!(changeset.hunk_visible_line(hunk, true, 1).is_none());
        // The precomputation agrees with the per-line predicate it replaced.
        let rescanned: Vec<&DiffLine> = changeset
            .hunk_lines(hunk)
            .iter()
            .filter(|line| !(is_whitespace_only(line)))
            .collect();
        assert_eq!(
            changeset.hunk_visible_len(hunk, true),
            rescanned.len(),
            "the precomputed visible count is exactly the scan"
        );
        assert_eq!(
            changeset.hunk_lines(hunk).len() - rescanned.len(),
            changeset.hunk_hidden_whitespace(hunk)
        );
    }

    #[test]
    fn a_hunk_that_is_entirely_whitespace_hides_completely() {
        let diff = "--- a/blank.txt\n+++ b/blank.txt\n@@ -1,2 +1,2 @@\n-\n-   \n+\n+\t\n";
        let changeset = parse_unified_diff(diff);
        let hunk = &changeset.file_hunks(&changeset.files[0])[0];
        assert_eq!(changeset.hunk_lines(hunk).len(), 4, "every row is a change");
        assert_eq!(changeset.hunk_hidden_whitespace(hunk), 4);
        assert_eq!(changeset.hunk_visible_len(hunk, false), 4);
        assert_eq!(changeset.hunk_visible_len(hunk, true), 0);
        assert!(hunk.kept.is_empty());
        assert!(changeset.hunk_visible_line(hunk, true, 0).is_none());
        let (shown, hidden) = changeset.hunk_visible(hunk, true);
        assert!(shown.is_empty());
        assert_eq!(hidden, 4);
    }

    #[test]
    fn a_hunk_with_no_blank_change_keeps_its_contiguous_range() {
        let changeset = parse_unified_diff("--- a/x\n+++ b/x\n@@ -1 +1,2 @@\n same\n+added\n");
        let hunk = &changeset.file_hunks(&changeset.files[0])[0];
        assert_eq!(changeset.hunk_hidden_whitespace(hunk), 0);
        assert!(hunk.kept.is_empty(), "no index is kept when nothing hides");
        assert_eq!(changeset.hunk_visible_len(hunk, true), 2);
        assert_eq!(
            changeset
                .hunk_visible_line(hunk, true, 1)
                .map(|line| line.content.as_ref()),
            Some("+added")
        );
    }

    fn body_state(files: &[&str]) -> ParsedChangeset {
        let mut diff = String::new();
        for path in files {
            diff.push_str(&format!(
                "--- a/{path}\n+++ b/{path}\n@@ -1,2 +1,3 @@\n keep\n-old\n+new\n+extra\n"
            ));
        }
        parse_unified_diff(&diff)
    }

    #[test]
    fn the_body_plan_draws_one_header_and_row_per_line() {
        let changeset = std::rc::Rc::new(body_state(&["one.txt"]));
        let state = AppState::default();
        let body = build_diff_body(Theme::get(state.theme), &state, Some(changeset), false);
        assert_eq!(
            body.rows,
            vec![
                DiffRow::Hunk {
                    hunk: 0,
                    folded: false
                },
                DiffRow::Line {
                    line: 0,
                    rendered: 0
                },
                DiffRow::Line {
                    line: 1,
                    rendered: 1
                },
                DiffRow::Line {
                    line: 2,
                    rendered: 2
                },
                DiffRow::Line {
                    line: 3,
                    rendered: 3
                },
            ]
        );
        assert_eq!(body.lexer_starts.len(), body.rows.len());
        assert_eq!(body.files, 1);
        assert_eq!(body.file, 0);
        assert!(!body.is_empty());
    }

    #[test]
    fn the_body_plan_folds_hides_and_truncates() {
        let changeset = std::rc::Rc::new(body_state(&["one.txt", "two.txt"]));
        let mut state = AppState {
            diff_file_index: 1,
            ..AppState::default()
        };
        state.collapsed_hunks.insert(("two.txt".into(), 0));
        let folded = build_diff_body(Theme::get(state.theme), &state, Some(changeset), false);
        assert!(folded.rows.contains(&DiffRow::Folded { hunk: 0, lines: 4 }));
        assert_eq!(
            folded
                .rows
                .iter()
                .filter(|row| matches!(row, DiffRow::Line { .. }))
                .count(),
            0,
            "a folded hunk draws no rows"
        );
        assert!(folded.hunk(0).is_some(), "the hunk is still addressable");
        assert_eq!(folded.path.as_ref(), "two.txt");

        let changeset = std::rc::Rc::new(parse_unified_diff(TWO_FILES));
        let state = AppState {
            diff_file_index: 1,
            diff_whitespace: true,
            ..AppState::default()
        };
        let hidden = build_diff_body(Theme::get(state.theme), &state, Some(changeset), false);
        assert_eq!(hidden.hidden_whitespace, 2);
        assert!(hidden.rows.contains(&DiffRow::WhitespaceNote { hidden: 2 }));
        assert_eq!(
            hidden
                .rows
                .iter()
                .filter(|row| matches!(row, DiffRow::Line { .. }))
                .count(),
            1,
            "only the context row survives whitespace mode"
        );

        // A file past the row cap keeps the truncation row.
        let mut diff = String::from("--- a/long.txt\n+++ b/long.txt\n@@ -1,600 +1,600 @@\n");
        for line in 0..600 {
            diff.push_str(&format!(" line {line}\n"));
        }
        let mut state = AppState::default();
        let capped = build_diff_body(
            Theme::get(state.theme),
            &state,
            Some(std::rc::Rc::new(parse_unified_diff(&diff))),
            false,
        );
        state.diff_open = true;
        assert_eq!(
            capped
                .rows
                .iter()
                .filter(|row| matches!(row, DiffRow::Line { .. }))
                .count(),
            DIFF_BODY_MAX_ROWS
        );
        assert!(matches!(
            capped.rows.last(),
            Some(DiffRow::Truncated { hidden: 100 })
        ));
    }

    #[test]
    fn an_empty_plan_reports_parsing_state() {
        let state = AppState::default();
        let body = build_diff_body(Theme::get(state.theme), &state, None, true);
        assert!(body.parsing);
        assert!(body.is_empty());
        assert!(body.changeset.is_none());
    }

    #[test]
    fn diffy_rejects_a_hunk_whose_count_does_not_match_its_body() {
        let changeset = parse_unified_diff("--- a/x\n+++ b/x\n@@ -1,9 +1,9 @@\n only-one-line\n");
        assert!(
            changeset.files.is_empty(),
            "malformed hunk must not be rendered as valid"
        );
    }

    /// A file large enough to hit the row cap, with mixed context, additions,
    /// removals and a whitespace-only change. Hunk headers have to agree with
    /// the body or the parser (rightly) rejects the patch.
    fn big_diff() -> String {
        let mut diff = String::from("--- a/big.rs\n+++ b/big.rs\n");
        for hunk in 0..20 {
            // 40 body lines: 10 removed, 10 added, 20 context. That makes the
            // old and new side 30 lines each.
            let start = hunk * 30 + 1;
            diff.push_str(&format!("@@ -{start},30 +{start},30 @@\n"));
            for line in 0..40 {
                let n = start + line;
                match line {
                    0 => diff.push_str("-   \n"),
                    1..=9 => diff.push_str(&format!("-let removed_{n} = {n};\n")),
                    10..=19 => diff.push_str(&format!("+let added_{n} = {n};\n")),
                    20..=29 => diff.push_str(&format!(" fn kept_{n}() {{\n")),
                    _ => diff.push_str(&format!("     let inner = {n};\n")),
                }
            }
        }
        diff
    }

    /// Prints what one repaint cost before the row plan existed, next to what it
    /// costs now. Run with `--nocapture`.
    ///
    /// "Before" is the old render loop's work, reproduced exactly: per frame, per
    /// hunk, allocate the visible line list, then syntax-highlight every visible
    /// line as the element tree is built. "After" is the plan built once plus a
    /// repaint that only indexes rows.
    #[test]
    fn perf_report_per_frame_diff_body_cost() {
        use std::time::Instant;

        let changeset = parse_unified_diff(&big_diff());
        let state = AppState::default();
        let theme = Theme::get(state.theme);
        let palette = SyntaxPalette::for_theme(&theme);
        let file = changeset.files.first().expect("one file").clone();
        let hunks = changeset.file_hunks(&file);
        let lines: usize = hunks
            .iter()
            .map(|hunk| changeset.hunk_lines(hunk).len())
            .sum();
        let lang = crate::syntax::Language::from_path(&file.path)
            .unwrap_or(crate::syntax::Language::Plain);

        const FRAMES: u32 = 20;
        let before = Instant::now();
        for _ in 0..FRAMES {
            let mut lexer = crate::syntax::LexerState::default();
            for hunk in hunks {
                let (shown, _) = changeset.hunk_visible(hunk, state.diff_whitespace);
                for line in shown {
                    let _ = crate::syntax::highlight_line_styles(
                        &line.content,
                        lang,
                        &mut lexer,
                        palette,
                    );
                }
            }
        }
        let before_ms = before.elapsed().as_secs_f64() * 1000.0 / f64::from(FRAMES);

        let plan = Instant::now();
        let body = build_diff_body(theme, &state, Some(std::rc::Rc::new(changeset)), false);
        let plan_ms = plan.elapsed().as_secs_f64() * 1000.0;

        let after = Instant::now();
        for _ in 0..FRAMES {
            let mut touched = 0usize;
            for index in 0..body.rows.len() {
                if body.row(index).is_some() {
                    touched += 1;
                }
            }
            std::hint::black_box(touched);
        }
        let after_ms = after.elapsed().as_secs_f64() * 1000.0 / f64::from(FRAMES);

        println!(
            "diff body: {lines} lines, {} rows drawn\n  \
             before (per repaint): {before_ms:.3} ms\n  \
             after  (per repaint): {after_ms:.3} ms\n  \
             plan built once:      {plan_ms:.3} ms",
            body.rows.len()
        );
        assert!(
            after_ms < before_ms,
            "a repaint must be cheaper than rebuilding and re-highlighting the body"
        );
    }
}
