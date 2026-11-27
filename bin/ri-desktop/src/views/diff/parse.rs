use std::ops::Range;

use gpui::SharedString;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Same,
    Added,
    Removed,
}

/// Old and new word segments, each tagged with what changed.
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

/// How a file changed, as the strip's status letter names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffStatus {
    Added,
    Deleted,
    Renamed,
    Binary,
    Modified,
}

impl DiffStatus {
    /// The single letter `ri-web`'s file list shows next to a path.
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

/// One row of a hunk, with the number it carries on each side.
#[derive(Debug, Clone)]
pub struct DiffLine {
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub kind: DiffKind,
    /// The raw line, sign included, so the code column reads like the diff.
    pub content: SharedString,
}

/// A changed row that differs only in whitespace: a `+` or `-` whose text is
/// blank. A context row is never counted — it is not a change, and hiding it
/// would misplace the two line numbers around it.
pub fn is_whitespace_only(line: &DiffLine) -> bool {
    line.kind != DiffKind::Same
        && line
            .content
            .strip_prefix(['+', '-'])
            .is_some_and(|text| text.trim().is_empty())
}

#[derive(Debug, Clone)]
pub struct DiffHunk {
    /// The `@@ ... @@` line, shown above its rows.
    pub header: SharedString,
    /// Slice range into [`ParsedChangeset::lines`].
    pub lines: Range<usize>,
    pub additions: usize,
    pub deletions: usize,
}

impl DiffHunk {
    /// The additions and deletions inside this hunk, for its own disclosure:
    /// `+4 -4`. Precomputed while building the rows, so rendering is O(1).
    pub fn stats(&self) -> (usize, usize) {
        (self.additions, self.deletions)
    }
}

#[derive(Debug, Clone)]
pub struct ParsedFile {
    pub path: SharedString,
    pub status: DiffStatus,
    pub additions: usize,
    pub deletions: usize,
    /// Slice range into [`ParsedChangeset::hunks`].
    pub hunks: Range<usize>,
}

/// A parsed unified diff stored in three flat contiguous buffers (`files`,
/// `hunks`, `lines`) indexed by `Range<usize>`, eliminating 3-level nested
/// `Vec` allocations and pointer chasing.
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

    /// The rows a reader is shown, and how many the whitespace mode hid.
    ///
    /// Hiding is a rendering decision: the rows that come back are borrows of
    /// the parsed hunk, so the patch, the counts and anything copied from it are
    /// the same as before the toggle.
    pub fn hunk_visible<'a>(
        &'a self,
        hunk: &DiffHunk,
        ignore_whitespace: bool,
    ) -> (Vec<&'a DiffLine>, usize) {
        let lines = self.hunk_lines(hunk);
        let mut shown = Vec::with_capacity(lines.len());
        let mut hidden = 0;
        for line in lines {
            if ignore_whitespace && is_whitespace_only(line) {
                hidden += 1;
            } else {
                shown.push(line);
            }
        }
        (shown, hidden)
    }
}

/// The changeset's own arithmetic, summed from the parsed files rather than
/// counted out of the raw patch: the tree rows, the strip and the header all
/// read the same numbers.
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

    /// `3 files · +42 -17`. One file is spelled in the singular: `1 files`
    /// reads like a bug.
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

/// `+42 -17`, the one spelling the tree rows and the strip share.
pub fn counts_label(additions: usize, deletions: usize) -> String {
    format!("+{additions} -{deletions}")
}

/// `@@ -old,len +new,len @@` -> the two starting line numbers, so a hunk can
/// number both sides of the change.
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

/// The numbers one diff row carries, and its sign.
///
/// The counters hold the number of the *next* line on each side, so a row is
/// numbered *before* it advances: the first row under a hunk header is the
/// hunk's start, not the start plus one. A `-` moves only the old side and a `+`
/// only the new one, which is what keeps the two columns aligned across a hunk.
/// Shared with the transcript's inline gutter, so both number a diff the same.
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

    // Detect git-diff headers upfront so bare unified diffs from the server
    // parse on the first try instead of failing gitdiff() and re-parsing.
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
            diffy::patch_set::FileOperation::Copy { to, .. } => {
                (clean_path(to), DiffStatus::Added)
            }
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
                    changeset.lines.push(DiffLine {
                        old,
                        new,
                        kind,
                        content: content.into(),
                    });
                }
                file_additions += hunk_additions;
                file_deletions += hunk_deletions;
                let lines_end = changeset.lines.len();
                changeset.hunks.push(DiffHunk {
                    header,
                    lines: lines_start..lines_end,
                    additions: hunk_additions,
                    deletions: hunk_deletions,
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
