use std::ops::Range;

use gpui::SharedString;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Same,
    Added,
    Removed,
}

pub type WordSides = (Vec<(String, DiffKind)>, Vec<(String, DiffKind)>);

fn join_words(src: &str) -> String {
    let mut out = String::with_capacity(src.len() + 16);
    for (i, token) in src.split_inclusive(char::is_whitespace).enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(token);
    }
    out
}

fn push_merged(out: &mut Vec<(String, DiffKind)>, word: &str, kind: DiffKind) {
    if let Some(last) = out.last_mut()
        && last.1 == kind
    {
        last.0.push_str(word);
        return;
    }
    out.push((word.to_string(), kind));
}

pub fn compute_word_diff(old: &str, new: &str) -> WordSides {
    let old_text = join_words(old);
    let new_text = join_words(new);
    let patch = diffy::create_patch(&old_text, &new_text);
    let mut old_segs = Vec::new();
    let mut new_segs = Vec::new();
    for hunk in patch.hunks() {
        for line in hunk.lines() {
            match line {
                diffy::Line::Context(text) => {
                    let word = text.trim_end_matches(['\r', '\n']);
                    push_merged(&mut old_segs, word, DiffKind::Same);
                    push_merged(&mut new_segs, word, DiffKind::Same);
                }
                diffy::Line::Delete(text) => {
                    push_merged(
                        &mut old_segs,
                        text.trim_end_matches(['\r', '\n']),
                        DiffKind::Removed,
                    );
                }
                diffy::Line::Insert(text) => {
                    push_merged(
                        &mut new_segs,
                        text.trim_end_matches(['\r', '\n']),
                        DiffKind::Added,
                    );
                }
            }
        }
    }
    (old_segs, new_segs)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffStatus {
    Added,
    Deleted,
    Renamed,
    Binary,
    Modified,
}

impl DiffStatus {
    pub fn letter(self) -> &'static str {
        match self {
            DiffStatus::Added => "A",
            DiffStatus::Deleted => "D",
            DiffStatus::Renamed => "R",
            DiffStatus::Binary => "B",
            DiffStatus::Modified => "M",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiffLine {
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub kind: DiffKind,
    pub content: SharedString,
    /// Decided once, when the line is parsed: an added or removed line whose
    /// text is nothing but whitespace. `diff_whitespace` hides exactly these
    /// lines, so the render path never has to look at a line's text to know.
    pub whitespace_only: bool,
}

/// A changed row that carries no text: `+` or `-` followed only by whitespace.
pub fn is_whitespace_only(line: &DiffLine) -> bool {
    line.kind != DiffKind::Same
        && line
            .content
            .strip_prefix(['+', '-'])
            .is_some_and(|text| text.trim().is_empty())
}

#[derive(Debug, Clone)]
pub struct DiffHunk {
    pub header: SharedString,
    pub lines: Range<usize>,
    pub additions: usize,
    pub deletions: usize,
    /// How many of `lines` whitespace mode hides. Counted once at parse time.
    pub hidden_whitespace: usize,
    /// Absolute indices into [`ParsedChangeset::lines`] that stay visible when
    /// whitespace mode hides blank changes. Empty when `hidden_whitespace == 0`,
    /// where the contiguous `lines` range is already the visible set; otherwise
    /// `kept.len() == lines.len() - hidden_whitespace`.
    pub kept: Vec<u32>,
}

impl DiffHunk {
    pub fn stats(&self) -> (usize, usize) {
        (self.additions, self.deletions)
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Rows this hunk draws, for both whitespace modes. O(1).
    pub fn visible_len(&self, hide_whitespace: bool) -> usize {
        if hide_whitespace {
            self.lines.len() - self.hidden_whitespace
        } else {
            self.lines.len()
        }
    }

    /// Absolute index of the `index`th visible line, for both whitespace modes. O(1).
    pub fn visible_line_ix(&self, index: usize, hide_whitespace: bool) -> Option<usize> {
        if hide_whitespace && self.hidden_whitespace > 0 {
            self.kept.get(index).map(|&ix| ix as usize)
        } else if index < self.lines.len() {
            Some(self.lines.start + index)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone)]
pub struct ParsedFile {
    pub path: SharedString,
    pub status: DiffStatus,
    pub additions: usize,
    pub deletions: usize,
    pub hunks: Range<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedChangeset {
    pub files: Vec<ParsedFile>,
    pub hunks: Vec<DiffHunk>,
    pub lines: Vec<DiffLine>,
}

impl ParsedChangeset {
    pub fn file_hunks(&self, file: &ParsedFile) -> &[DiffHunk] {
        &self.hunks[file.hunks.clone()]
    }

    pub fn hunk_lines(&self, hunk: &DiffHunk) -> &[DiffLine] {
        &self.lines[hunk.lines.clone()]
    }

    /// Lines this hunk hides when whitespace mode is on, precomputed. O(1).
    pub fn hunk_hidden_whitespace(&self, hunk: &DiffHunk) -> usize {
        hunk.hidden_whitespace
    }

    /// Lines this hunk draws in the given whitespace mode, precomputed. O(1).
    pub fn hunk_visible_len(&self, hunk: &DiffHunk, hide_whitespace: bool) -> usize {
        hunk.visible_len(hide_whitespace)
    }

    /// The `index`th visible line of a hunk, in the given whitespace mode.
    /// No filtering, no allocation. O(1).
    pub fn hunk_visible_line(
        &self,
        hunk: &DiffHunk,
        hide_whitespace: bool,
        index: usize,
    ) -> Option<&DiffLine> {
        hunk.visible_line_ix(index, hide_whitespace)
            .and_then(|ix| self.lines.get(ix))
    }

    /// Absolute index into `lines` of the `index`th visible line. O(1).
    pub fn hunk_visible_ix(
        &self,
        hunk: &DiffHunk,
        hide_whitespace: bool,
        index: usize,
    ) -> Option<usize> {
        hunk.visible_line_ix(index, hide_whitespace)
    }

    /// Materialises a hunk's visible lines plus its hidden count.
    ///
    /// Allocation helper for tests and one-off inspection; the render path uses
    /// [`Self::hunk_visible_len`] and [`Self::hunk_visible_line`] instead.
    pub fn hunk_visible<'a>(
        &'a self,
        hunk: &DiffHunk,
        hide_whitespace: bool,
    ) -> (Vec<&'a DiffLine>, usize) {
        let len = self.hunk_visible_len(hunk, hide_whitespace);
        let mut shown = Vec::with_capacity(len);
        for index in 0..len {
            if let Some(line) = self.hunk_visible_line(hunk, hide_whitespace, index) {
                shown.push(line);
            }
        }
        let hidden = if hide_whitespace {
            self.hunk_hidden_whitespace(hunk)
        } else {
            0
        };
        (shown, hidden)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChangesetTotals {
    pub files: usize,
    pub additions: usize,
    pub deletions: usize,
}

impl ChangesetTotals {
    pub fn of(files: &[ParsedFile]) -> Self {
        Self {
            files: files.len(),
            additions: files.iter().map(|file| file.additions).sum(),
            deletions: files.iter().map(|file| file.deletions).sum(),
        }
    }

    pub fn summary(&self) -> String {
        format!(
            "{} file{} · +{} -{}",
            self.files,
            if self.files == 1 { "" } else { "s" },
            self.additions,
            self.deletions
        )
    }
}

pub fn counts_label(additions: usize, deletions: usize) -> String {
    format!("+{additions} -{deletions}")
}

pub fn hunk_starts(line: &str) -> Option<(usize, usize)> {
    let mut tokens = line.split_whitespace();
    if tokens.next()? != "@@" {
        return None;
    }
    let old = tokens
        .next()?
        .trim_start_matches('-')
        .split(',')
        .next()?
        .parse()
        .ok()?;
    let new = tokens
        .next()?
        .trim_start_matches('+')
        .split(',')
        .next()?
        .parse()
        .ok()?;
    Some((old, new))
}

pub fn diff_row_numbers(
    line: &str,
    old_ln: &mut usize,
    new_ln: &mut usize,
) -> (Option<usize>, Option<usize>, &'static str) {
    match line.as_bytes().first() {
        Some(b'+') => {
            let number = *new_ln;
            *new_ln += 1;
            (None, Some(number), "+")
        }
        Some(b'-') => {
            let number = *old_ln;
            *old_ln += 1;
            (Some(number), None, "-")
        }
        _ => {
            let old_number = *old_ln;
            let new_number = *new_ln;
            *old_ln += 1;
            *new_ln += 1;
            (Some(old_number), Some(new_number), "")
        }
    }
}

fn clean_path(path: &str) -> &str {
    path.strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path)
}

pub fn parse_unified_diff(diff: &str) -> ParsedChangeset {
    use diffy::patch_set::{ParseOptions, PatchSet};

    let is_git = diff.starts_with("diff --git ") || diff.contains("\ndiff --git ");
    let (primary, fallback) = if is_git {
        (ParseOptions::gitdiff(), ParseOptions::unidiff())
    } else {
        (ParseOptions::unidiff(), ParseOptions::gitdiff())
    };
    let parsed = PatchSet::parse(diff, primary)
        .collect::<Result<Vec<_>, _>>()
        .or_else(|_| PatchSet::parse(diff, fallback).collect::<Result<Vec<_>, _>>());
    let Ok(patches) = parsed else {
        return ParsedChangeset::default();
    };

    let mut changeset = ParsedChangeset {
        files: Vec::with_capacity(patches.len()),
        hunks: Vec::with_capacity(patches.len()),
        lines: Vec::with_capacity(diff.len() / 40),
    };
    for file_patch in patches {
        let (path_str, status) = match file_patch.operation() {
            diffy::patch_set::FileOperation::Create(path) => (clean_path(path), DiffStatus::Added),
            diffy::patch_set::FileOperation::Delete(path) => {
                (clean_path(path), DiffStatus::Deleted)
            }
            diffy::patch_set::FileOperation::Rename { to, .. } => {
                (clean_path(to), DiffStatus::Renamed)
            }
            diffy::patch_set::FileOperation::Copy { to, .. } => (clean_path(to), DiffStatus::Added),
            diffy::patch_set::FileOperation::Modify { original, modified } => {
                let path = clean_path(modified);
                let status = if clean_path(original) == path {
                    DiffStatus::Modified
                } else {
                    DiffStatus::Renamed
                };
                (path, status)
            }
        };

        let status = if file_patch.patch().is_binary() {
            DiffStatus::Binary
        } else {
            status
        };
        let mut file_additions = 0usize;
        let mut file_deletions = 0usize;
        let hunks_start = changeset.hunks.len();

        if let Some(patch) = file_patch.patch().as_text() {
            for hunk in patch.hunks() {
                let old_range = hunk.old_range();
                let new_range = hunk.new_range();
                let context = hunk
                    .function_context()
                    .map(|text| text.trim_end_matches(['\r', '\n']))
                    .unwrap_or("");
                let header: SharedString = if context.is_empty() {
                    format!("@@ {old_range} {new_range} @@").into()
                } else {
                    format!("@@ {old_range} {new_range} @@ {context}").into()
                };

                let mut old_line = old_range.start();
                let mut new_line = new_range.start();
                let mut hunk_additions = 0usize;
                let mut hunk_deletions = 0usize;
                let mut hidden_whitespace = 0usize;
                let lines_start = changeset.lines.len();
                for line in hunk.lines() {
                    let (old, new, kind, sign, text) = match line {
                        diffy::Line::Context(text) => {
                            let old = old_line;
                            let new = new_line;
                            old_line += 1;
                            new_line += 1;
                            (Some(old), Some(new), DiffKind::Same, ' ', *text)
                        }
                        diffy::Line::Delete(text) => {
                            let old = old_line;
                            old_line += 1;
                            hunk_deletions += 1;
                            (Some(old), None, DiffKind::Removed, '-', *text)
                        }
                        diffy::Line::Insert(text) => {
                            let new = new_line;
                            new_line += 1;
                            hunk_additions += 1;
                            (None, Some(new), DiffKind::Added, '+', *text)
                        }
                    };
                    let body = text.trim_end_matches(['\r', '\n']);
                    let mut content = String::with_capacity(1 + body.len());
                    content.push(sign);
                    content.push_str(body);
                    let line = DiffLine {
                        old,
                        new,
                        kind,
                        content: content.into(),
                        whitespace_only: false,
                    };
                    let whitespace_only = is_whitespace_only(&line);
                    if whitespace_only {
                        hidden_whitespace += 1;
                    }
                    changeset.lines.push(DiffLine {
                        whitespace_only,
                        ..line
                    });
                }
                file_additions += hunk_additions;
                file_deletions += hunk_deletions;
                let lines_end = changeset.lines.len();
                // Only hunks that actually hide rows pay for the index.
                let kept = if hidden_whitespace == 0 {
                    Vec::new()
                } else {
                    (lines_start..lines_end)
                        .filter(|&ix| !changeset.lines[ix].whitespace_only)
                        .map(|ix| ix as u32)
                        .collect()
                };
                changeset.hunks.push(DiffHunk {
                    header,
                    lines: lines_start..lines_end,
                    additions: hunk_additions,
                    deletions: hunk_deletions,
                    hidden_whitespace,
                    kept,
                });
            }
        }
        let hunks_end = changeset.hunks.len();
        changeset.files.push(ParsedFile {
            path: path_str.to_string().into(),
            status,
            additions: file_additions,
            deletions: file_deletions,
            hunks: hunks_start..hunks_end,
        });
    }
    changeset
}
