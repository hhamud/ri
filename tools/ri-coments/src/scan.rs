// coments:allow: the classification rules are subtle enough to need prose and a citation.
//! Comment scanning, classification and removal for Rust sources.
//!
//! Classification follows the [Rust Reference]: `///` and `/** … */` are outer
//! doc comments, `//!` and `/*! … */` are inner doc comments, and slash runs of
//! four or more (`////`, `/*** … */`) are ordinary comments.
//!
//! `#[doc = "…"]` is *not* a comment — it is an attribute — so it is reported
//! separately and left in place by [`strip`], which keeps the tool honest about
//! what it can and cannot remove without rewriting the AST.
//!
//! [Rust Reference]: https://doc.rust-lang.org/reference/comments.html

use std::ops::Range;

use rustc_lexer::{tokenize, TokenKind};

/// The five things this tool can find in a Rust source file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// `// …`
    Line,
    /// `/* … */`
    Block,
    /// `/// …`, `/** … */`
    DocOuter,
    /// `//! …`, `/*! … */`
    DocInner,
    /// `#[doc = "…"]` — an attribute, not a comment.
    DocAttr,
}

impl Kind {
    /// Stable, short name used in output.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Line => "comment",
            Kind::Block => "block",
            Kind::DocOuter => "doc",
            Kind::DocInner => "doc-inner",
            Kind::DocAttr => "doc-attr",
        }
    }

    pub(crate) fn idx(self) -> usize {
        match self {
            Kind::Line => 0,
            Kind::Block => 1,
            Kind::DocOuter => 2,
            Kind::DocInner => 3,
            Kind::DocAttr => 4,
        }
    }

    pub(crate) const ALL: [Kind; 5] = [
        Kind::Line,
        Kind::Block,
        Kind::DocOuter,
        Kind::DocInner,
        Kind::DocAttr,
    ];
}

/// One comment found in a source file.
#[derive(Clone, Debug)]
pub struct Comment {
    pub kind: Kind,
    /// 1-based line of the first character of the comment.
    pub line: usize,
    /// 1-based column (in characters) of the first character of the comment.
    pub col: usize,
    /// Byte range of the whole comment, delimiters included.
    pub range: Range<usize>,
    /// Comment text, trimmed to its first line for display.
    pub text: String,
}

/// Counts per [`Kind`], plus the number of comment bytes seen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally([usize; 5]);

impl Tally {
    /// Add another tally into this one.
    pub fn merge(&mut self, other: Tally) {
        for (slot, add) in self.0.iter_mut().zip(other.0) {
            *slot += add;
        }
    }

    pub fn get(self, kind: Kind) -> usize {
        self.0[kind.idx()]
    }

    /// Every comment found, doc attributes included.
    pub fn total(self) -> usize {
        self.0.iter().sum()
    }

    /// Every *comment* found, doc attributes excluded (they are attributes).
    pub fn comments(self) -> usize {
        Kind::ALL
            .iter()
            .filter(|k| !matches!(k, Kind::DocAttr))
            .map(|k| self.get(*k))
            .sum()
    }

    /// Plain `//`/`/* */` comments, i.e. total minus the documented items.
    pub fn plain(self) -> usize {
        self.get(Kind::Line) + self.get(Kind::Block)
    }

    /// Doc comments and doc attributes.
    pub fn documented(self) -> usize {
        self.total() - self.plain()
    }
}

/// Label used for [`Kind::DocAttr`] hits, which have no comment text of their own.
const DOC_ATTR_LABEL: &str = "#[doc = \"…\"]";

/// A position in the source, captured when a token starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Anchor {
    line: usize,
    col: usize,
    offset: usize,
}

/// Where the scanner is, in 1-based line and column terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cursor {
    line: usize,
    col: usize,
}

impl Default for Cursor {
    fn default() -> Self {
        // 1-based, like every editor and compiler diagnostic.
        Cursor { line: 1, col: 1 }
    }
}

impl Cursor {
    fn anchor(self, offset: usize) -> Anchor {
        Anchor {
            line: self.line,
            col: self.col,
            offset,
        }
    }

    /// Advance over one token's text.
    fn advance(&mut self, text: &str) {
        for byte in text.bytes() {
            if byte == b'\n' {
                self.line += 1;
                self.col = 1;
            } else {
                self.col += 1;
            }
        }
    }
}

/// Explicit state machine for `#[doc = "…"]`.
///
/// `#`, `[`, `doc`, `=` is a token *sequence*. Detecting it by peeking at
/// `tokens[i + 1]` and `tokens[i + 3]` spreads one idea across three helpers and
/// a chain of `.get()` calls; as a machine it is four states and one match. It
/// also recovers on its own: anything unexpected returns to
/// [`DocAttrState::Idle`], and a fresh `#` starts a new attempt, which is what
/// keeps `#[doc] #[doc = "x"]` working.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DocAttrState {
    Idle,
    /// Saw `#`.
    Pound(Anchor),
    /// Saw `#!`.
    PoundBang(Anchor),
    /// Saw `#[` or `#![`.
    Bracket(Anchor),
    /// Saw `#[doc`.
    Named(Anchor),
}

impl DocAttrState {
    /// Advance over one non-comment, non-whitespace token.
    ///
    /// Returns the next state and, when the attribute just completed, the anchor
    /// of its `#`.
    fn step(self, token: TokenKind, text: &str, at: Anchor) -> (Self, Option<Anchor>) {
        use DocAttrState::{Bracket, Idle, Named, Pound, PoundBang};
        match (self, token) {
            (Idle, TokenKind::Pound) => (Pound(at), None),
            (Pound(anchor), TokenKind::OpenBracket) => (Bracket(anchor), None),
            (Pound(anchor), TokenKind::Not) => (PoundBang(anchor), None),
            (PoundBang(anchor), TokenKind::OpenBracket) => (Bracket(anchor), None),
            (Bracket(anchor), TokenKind::Ident) if text == "doc" => (Named(anchor), None),
            (Named(anchor), TokenKind::Eq) => (Idle, Some(anchor)),
            // A stray `#` after a dead end starts a new attribute.
            (_, TokenKind::Pound) => (Pound(at), None),
            // Anything else abandons the attempt.
            _ => (Idle, None),
        }
    }
}

/// What a line amounts to once comments are gone. Ordered by strength so
/// [`mark`] can raise a line with one comparison, and matched on when rendering
/// so each case is stated once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LineKind {
    /// Nothing on it.
    Blank,
    /// Nothing but a comment: drop the content, keep the newline.
    CommentOnly,
    /// Real code, including interior lines of a multi-line literal.
    Code,
}

/// Find every comment (and doc attribute) in `src`.
///
/// Byte-accurate: the returned ranges index into `src` unchanged, and string,
/// char, raw-string, byte-string and lifetime literals are never mistaken for
/// comments because `tokenize` decides where literals start and end.
///
/// A comment is a single token, but a doc *attribute* (`#[doc = "…"]`) is a
/// token sequence, so the scanner carries one explicit state machine
/// ([`DocAttrState`]) alongside a position cursor. There is no lookahead and no
/// remembered index arithmetic: each token either advances the machine or
/// resets it.
pub fn comments(src: &str) -> Vec<Comment> {
    let mut found = Vec::new();
    let mut cursor = Cursor::default();
    let mut attr = DocAttrState::Idle;

    for (kind, start, end) in tokens(src) {
        let text = &src[start..end];
        match kind {
            // Whitespace neither starts nor breaks an attribute: `# [doc = …]`
            // is legal Rust, so `#` and `[` may be separated by spaces.
            TokenKind::Whitespace => {}
            TokenKind::LineComment => found.push(Comment {
                kind: from_line(text),
                line: cursor.line,
                col: cursor.col,
                range: start..end,
                text: first_line(text),
            }),
            // `terminated` is false only for a truncated file; still a comment.
            TokenKind::BlockComment { .. } => found.push(Comment {
                kind: from_block(text),
                line: cursor.line,
                col: cursor.col,
                range: start..end,
                text: first_line(text),
            }),
            _ => {
                let (next, complete) = attr.step(kind, text, cursor.anchor(start));
                attr = next;
                if let Some(anchor) = complete {
                    found.push(Comment {
                        kind: Kind::DocAttr,
                        line: anchor.line,
                        col: anchor.col,
                        range: anchor.offset..end,
                        text: DOC_ATTR_LABEL.to_string(),
                    });
                }
            }
        }

        cursor.advance(text);
    }

    found
}

/// Count comments by kind without building [`Comment`] values.
pub fn tally(src: &str) -> Tally {
    let mut counts = Tally::default();
    for comment in comments(src) {
        counts.0[comment.kind.idx()] += 1;
    }
    counts
}

/// Return `src` with every comment blanked out.
///
/// Comments become spaces rather than disappearing, so byte offsets and line
/// numbers in the result match the original exactly; lines that held nothing but
/// a comment are then emptied so the output has no trailing whitespace. Doc
/// comments are removed too — that is the point — while `#[doc = "…"]`
/// attributes are attributes, not comments, and are left alone.
pub fn strip(src: &str) -> String {
    let blanked = blank_comments(src);
    let line_starts = line_starts(src);
    let kinds = classify_lines(src, &line_starts);

    let mut out = String::with_capacity(src.len());
    for (i, start) in line_starts.iter().copied().enumerate() {
        let end = line_starts.get(i + 1).copied().unwrap_or(src.len());
        match kinds[i] {
            // Real code: keep the blanked line byte for byte, so every surviving
            // column stays where the compiler left it.
            LineKind::Code => out.push_str(&blanked[start..end]),
            // Nothing but a comment: drop the line's content, keep the newline
            // so the file's line count does not move.
            LineKind::CommentOnly => {
                if end > start && src.as_bytes()[end - 1] == b'\n' {
                    out.push('\n');
                }
            }
            // Blank already, and not ours to touch: this is also where the
            // interior of a multi-line string literal survives untouched.
            LineKind::Blank => out.push_str(&blanked[start..end]),
        }
    }
    out
}

/// Decide, once, what each line of a file is.
///
/// Two passes over the same line index — code wins over comment, comment wins
/// over blank — rather than a render loop consulting two boolean arrays in
/// parallel.
fn classify_lines(src: &str, line_starts: &[usize]) -> Vec<LineKind> {
    let mut kinds = vec![LineKind::Blank; line_starts.len()];

    // A token that spans several lines (a multi-line string literal, say) marks
    // every line it touches as code, which is what protects its interior.
    for (kind, start, end) in tokens(src) {
        if matches!(
            kind,
            TokenKind::Whitespace | TokenKind::LineComment | TokenKind::BlockComment { .. }
        ) {
            continue;
        }
        mark(&mut kinds, line_starts, start..end, LineKind::Code);
    }

    for comment in comments(src) {
        if comment.kind == Kind::DocAttr {
            continue;
        }
        mark(
            &mut kinds,
            line_starts,
            comment.range,
            LineKind::CommentOnly,
        );
    }

    kinds
}

/// Raise every line in `range` to at least `kind` (see [`LineKind`]'s ordering).
fn mark(kinds: &mut [LineKind], line_starts: &[usize], range: Range<usize>, kind: LineKind) {
    for line in lines_covered(line_starts, range.start, range.end) {
        if kind > kinds[line] {
            kinds[line] = kind;
        }
    }
}

/// Replace every comment byte with a space, keeping line structure and offsets.
fn blank_comments(src: &str) -> String {
    let mut bytes = src.as_bytes().to_vec();
    for comment in comments(src) {
        if comment.kind == Kind::DocAttr {
            continue;
        }
        for byte in &mut bytes[comment.range] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    // Every replaced byte is now an ASCII space, so this cannot split a
    // multi-byte sequence: valid input stays valid UTF-8.
    String::from_utf8(bytes).unwrap_or_else(|_| src.to_owned())
}

/// Byte offset of the start of every line, in order.
fn line_starts(src: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(
        src.bytes()
            .enumerate()
            .filter(|(_, byte)| *byte == b'\n')
            .map(|(i, _)| i + 1)
            .filter(|start| *start < src.len()),
    );
    starts
}

/// Indices of the lines that `start..end` touches.
fn lines_covered(line_starts: &[usize], start: usize, end: usize) -> Range<usize> {
    let first = line_starts.partition_point(|line_start| *line_start <= start) - 1;
    let last_byte = end.saturating_sub(1).max(start);
    let last = line_starts.partition_point(|line_start| *line_start <= last_byte) - 1;
    first..last + 1
}

/// Check that stripping changed nothing but comments.
///
/// Compares the token streams of both versions, ignoring whitespace and
/// comments: if any other token differs — text, order or count — stripping
/// damaged the file and the caller must not write the result.
pub fn untouched_by_strip(src: &str, stripped: &str) -> Result<(), String> {
    let before = significant_tokens(src);
    let after = significant_tokens(stripped);

    for (i, (a, b)) in before.iter().zip(after.iter()).enumerate() {
        if a != b {
            return Err(format!("token {i} changed: expected {a:?}, found {b:?}"));
        }
    }
    if before.len() != after.len() {
        let which = if before.len() > after.len() {
            format!("expected tail {:?}", &before[after.len()..])
        } else {
            format!("unexpected tail {:?}", &after[before.len()..])
        };
        return Err(format!(
            "token count changed: {} -> {}; {which}",
            before.len(),
            after.len()
        ));
    }
    Ok(())
}

/// Non-whitespace, non-comment tokens as `kind:text` pairs.
fn significant_tokens(src: &str) -> Vec<String> {
    tokens(src)
        .into_iter()
        .filter(|(kind, _, _)| {
            !matches!(
                kind,
                TokenKind::Whitespace | TokenKind::LineComment | TokenKind::BlockComment { .. }
            )
        })
        .map(|(kind, start, end)| format!("{kind:?}:{}", &src[start..end]))
        .collect()
}

/// Every token with its absolute byte range, shebang excluded.
fn tokens(src: &str) -> Vec<(TokenKind, usize, usize)> {
    if src.is_empty() {
        // `tokenize` asserts non-empty input; an empty file has no tokens.
        return Vec::new();
    }
    let body_start = shebang_len(src);
    if body_start >= src.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut offset = body_start;
    for token in tokenize(&src[body_start..]) {
        let end = offset + token.len;
        out.push((token.kind, offset, end));
        offset = end;
    }
    out
}

/// Byte length of a leading `#!` shebang line, which is not Rust syntax.
fn shebang_len(src: &str) -> usize {
    rustc_lexer::strip_shebang(src).unwrap_or(0)
}

fn from_line(text: &str) -> Kind {
    if text.starts_with("//!") {
        Kind::DocInner
    } else if text.starts_with("///") && !text.starts_with("////") {
        Kind::DocOuter
    } else {
        Kind::Line
    }
}

fn from_block(text: &str) -> Kind {
    if text.starts_with("/*!") {
        Kind::DocInner
    } else if text.starts_with("/**") && !text.starts_with("/***") && text != "/**/" {
        Kind::DocOuter
    } else {
        Kind::Block
    }
}

/// First line of a comment, trimmed, for one-line-per-hit output.
fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(100).collect();
    if line.chars().count() > 100 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests;
