use std::ops::Range;

use rustc_lexer::{tokenize, TokenKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Line,
    Block,
    DocOuter,
    DocInner,
    DocAttr,
}

impl Kind {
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

#[derive(Clone, Debug)]
pub struct Comment {
    pub kind: Kind,
    pub line: usize,
    pub col: usize,
    pub range: Range<usize>,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally([usize; 5]);

impl Tally {
    pub fn merge(&mut self, other: Tally) {
        for (slot, add) in self.0.iter_mut().zip(other.0) {
            *slot += add;
        }
    }

    pub fn get(self, kind: Kind) -> usize {
        self.0[kind.idx()]
    }

    pub fn total(self) -> usize {
        self.0.iter().sum()
    }

    pub fn comments(self) -> usize {
        Kind::ALL
            .iter()
            .filter(|k| !matches!(k, Kind::DocAttr))
            .map(|k| self.get(*k))
            .sum()
    }

    pub fn plain(self) -> usize {
        self.get(Kind::Line) + self.get(Kind::Block)
    }

    pub fn documented(self) -> usize {
        self.total() - self.plain()
    }
}

const DOC_ATTR_LABEL: &str = "#[doc = \"…\"]";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Anchor {
    line: usize,
    col: usize,
    offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cursor {
    line: usize,
    col: usize,
}

impl Default for Cursor {
    fn default() -> Self {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DocAttrState {
    Idle,
    Pound(Anchor),
    PoundBang(Anchor),
    Bracket(Anchor),
    Named(Anchor),
}

impl DocAttrState {
    fn step(self, token: TokenKind, text: &str, at: Anchor) -> (Self, Option<Anchor>) {
        use DocAttrState::{Bracket, Idle, Named, Pound, PoundBang};
        match (self, token) {
            (Idle, TokenKind::Pound) => (Pound(at), None),
            (Pound(anchor), TokenKind::OpenBracket) => (Bracket(anchor), None),
            (Pound(anchor), TokenKind::Not) => (PoundBang(anchor), None),
            (PoundBang(anchor), TokenKind::OpenBracket) => (Bracket(anchor), None),
            (Bracket(anchor), TokenKind::Ident) if text == "doc" => (Named(anchor), None),
            (Named(anchor), TokenKind::Eq) => (Idle, Some(anchor)),
            (_, TokenKind::Pound) => (Pound(at), None),
            _ => (Idle, None),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LineKind {
    Blank,
    CommentOnly,
    Code,
}

pub fn comments(src: &str) -> Vec<Comment> {
    let mut found = Vec::new();
    let mut cursor = Cursor::default();
    let mut attr = DocAttrState::Idle;

    for (kind, start, end) in tokens(src) {
        let text = &src[start..end];
        match kind {
            TokenKind::Whitespace => {}
            TokenKind::LineComment => found.push(Comment {
                kind: from_line(text),
                line: cursor.line,
                col: cursor.col,
                range: start..end,
                text: first_line(text),
            }),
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

pub fn tally(src: &str) -> Tally {
    let mut counts = Tally::default();
    for comment in comments(src) {
        counts.0[comment.kind.idx()] += 1;
    }
    counts
}

pub fn strip(src: &str) -> String {
    let blanked = blank_comments(src);
    let line_starts = line_starts(src);
    let kinds = classify_lines(src, &line_starts);
    let comment_starts: Vec<usize> = comments(src)
        .into_iter()
        .filter(|comment| comment.kind != Kind::DocAttr)
        .map(|comment| comment.range.start)
        .collect();

    let mut out = String::with_capacity(src.len());
    for (i, start) in line_starts.iter().copied().enumerate() {
        let end = line_starts.get(i + 1).copied().unwrap_or(src.len());
        let newline = end > start && src.as_bytes()[end - 1] == b'\n';
        match kinds[i] {
            LineKind::Code => {
                let stop = if newline { end - 1 } else { end };
                let tail = comment_starts
                    .iter()
                    .copied()
                    .filter(|c| *c >= start && *c < stop)
                    .find(|c| blanked[*c..stop].chars().all(char::is_whitespace));
                match tail {
                    Some(cut) => out.push_str(blanked[start..cut].trim_end_matches([' ', '\t'])),
                    None => out.push_str(&blanked[start..stop]),
                }
                if newline {
                    out.push('\n');
                }
            }
            LineKind::CommentOnly => {}
            LineKind::Blank => out.push_str(&blanked[start..end]),
        }
    }
    out
}

fn classify_lines(src: &str, line_starts: &[usize]) -> Vec<LineKind> {
    let mut kinds = vec![LineKind::Blank; line_starts.len()];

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

fn mark(kinds: &mut [LineKind], line_starts: &[usize], range: Range<usize>, kind: LineKind) {
    for line in lines_covered(line_starts, range.start, range.end) {
        if kind > kinds[line] {
            kinds[line] = kind;
        }
    }
}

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
    String::from_utf8(bytes).unwrap_or_else(|_| src.to_owned())
}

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

fn lines_covered(line_starts: &[usize], start: usize, end: usize) -> Range<usize> {
    let first = line_starts.partition_point(|line_start| *line_start <= start) - 1;
    let last_byte = end.saturating_sub(1).max(start);
    let last = line_starts.partition_point(|line_start| *line_start <= last_byte) - 1;
    first..last + 1
}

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

fn tokens(src: &str) -> Vec<(TokenKind, usize, usize)> {
    if src.is_empty() {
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
