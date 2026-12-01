//! Shared, language-aware syntax highlighting engine for code blocks, file
//! previews, diff panels, inline diff excerpts, and tool outputs.
//!
//! Zero `Vec<Vec<T>>`: all line ranges and coalesced token spans are stored in
//! flat contiguous `Vec` buffers and cached in a UI-thread `Rc` LRU (zero
//! per-frame re-lexing and zero atomic refcount / write-buffer flushes).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ops::Range;
use std::rc::Rc;

use gpui::{HighlightStyle, Hsla, Rgba, SharedString};

use crate::theme::SyntaxPalette;

const HIGHLIGHT_CACHE_CAP: usize = 128;
const MAX_HIGHLIGHT_BYTES: usize = 160 * 1024;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Rust = 0,
    TypeScript = 1,
    JavaScript = 2,
    Python = 3,
    Go = 4,
    C = 5,
    Cpp = 6,
    Java = 7,
    Swift = 8,
    Kotlin = 9,
    Shell = 10,
    Toml = 11,
    Yaml = 12,
    Json = 13,
    Sql = 14,
    Html = 15,
    Css = 16,
    Markdown = 17,
    Diff = 18,
    Terminal = 19,
    Plain = 20,
}

impl Language {
    /// Detect programming language from a file path or filename.
    pub fn from_path(path: &str) -> Option<Self> {
        let base = path.rsplit(['/', '\\']).next().unwrap_or(path).trim();
        if base.is_empty() {
            return None;
        }
        match base {
            "Cargo.toml" | "Cargo.lock" => return Some(Self::Toml),
            "Makefile" | "Justfile" | "Dockerfile" | ".bashrc" | ".zshrc" | ".profile" => {
                return Some(Self::Shell);
            }
            "CMakeLists.txt" => return Some(Self::Toml),
            _ => {}
        }
        let (_, ext) = base.rsplit_once('.')?;
        Self::from_ext(ext)
    }

    /// Detect programming language from a Markdown fence language tag or file extension.
    pub fn from_fence(tag: &str) -> Option<Self> {
        let clean = tag
            .split(|c: char| c.is_ascii_whitespace() || c == ',' || c == '{')
            .next()
            .unwrap_or("")
            .trim()
            .trim_start_matches('.');
        if clean.is_empty() {
            return None;
        }
        Self::from_ext(clean)
    }

    fn from_ext(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "rs" | "rust" => Some(Self::Rust),
            "ts" | "tsx" | "mts" | "cts" | "typescript" => Some(Self::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" | "javascript" => Some(Self::JavaScript),
            "py" | "pyi" | "pyw" | "python" => Some(Self::Python),
            "go" | "golang" => Some(Self::Go),
            "c" | "h" => Some(Self::C),
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "c++" | "m" | "mm" | "zig" => {
                Some(Self::Cpp)
            }
            "java" | "cs" | "csharp" | "dart" => Some(Self::Java),
            "swift" => Some(Self::Swift),
            "kt" | "kts" | "kotlin" => Some(Self::Kotlin),
            "sh" | "bash" | "zsh" | "fish" | "shell" | "console" | "makefile" | "dockerfile" => {
                Some(Self::Shell)
            }
            "toml" | "ini" | "cfg" | "conf" | "env" => Some(Self::Toml),
            "yaml" | "yml" => Some(Self::Yaml),
            "json" | "jsonl" | "jsonc" => Some(Self::Json),
            "sql" | "sqlite" | "postgres" | "postgresql" => Some(Self::Sql),
            "html" | "htm" | "xml" | "svg" | "xhtml" => Some(Self::Html),
            "css" | "scss" | "sass" | "less" => Some(Self::Css),
            "md" | "mdx" | "markdown" => Some(Self::Markdown),
            "diff" | "patch" => Some(Self::Diff),
            "txt" | "text" | "plain" => Some(Self::Plain),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "ts",
            Self::JavaScript => "js",
            Self::Python => "python",
            Self::Go => "go",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Java => "java",
            Self::Swift => "swift",
            Self::Kotlin => "kotlin",
            Self::Shell => "sh",
            Self::Toml => "toml",
            Self::Yaml => "yaml",
            Self::Json => "json",
            Self::Sql => "sql",
            Self::Html => "html",
            Self::Css => "css",
            Self::Markdown => "md",
            Self::Diff => "diff",
            Self::Terminal => "output",
            Self::Plain => "text",
        }
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Comment,
    String,
    Number,
    Keyword,
    Function,
    Type,
    Property,
    Attribute,
    Tag,
    Punctuation,
    Deleted,
}

impl TokenKind {
    #[inline]
    pub fn resolve(self, palette: SyntaxPalette) -> Rgba {
        match self {
            Self::Comment => palette.comment,
            Self::String => palette.string,
            Self::Number => palette.number,
            Self::Keyword => palette.keyword,
            Self::Function => palette.function,
            Self::Type => palette.ty,
            Self::Property => palette.property,
            Self::Attribute => palette.attribute,
            Self::Tag => palette.tag,
            Self::Punctuation => palette.punctuation,
            Self::Deleted => palette.deleted,
        }
    }
}

/// Multi-line lexical state carried across consecutive lines of a file or block.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LexerState {
    /// Nesting depth of `/* ... */` (supports nested Rust block comments) or `<!-- ... -->`.
    pub block_comment_depth: u8,
    /// Active multi-line string delimiter: `b'"'` / `b'\''` (Python triple-quoted) or `b'`'` (JS/TS/Go).
    pub multiline_string: u8,
    /// Whether `Terminal` mode is currently inside an embedded `git diff` section.
    pub in_diff: bool,
    /// Target file language discovered from `diff --git a/... b/...` or supplied externally.
    pub diff_lang: Option<Language>,
}

/// Flat, theme-independent syntax-highlighted document.
pub struct CachedHighlight {
    pub source: SharedString,
    pub lang: Language,
    pub line_ranges: Vec<(u32, u32)>,
    pub spans: Vec<(u32, u32, TokenKind)>,
    pub line_span_ends: Vec<u32>,
}

impl CachedHighlight {
    #[inline]
    pub fn has_spans(&self) -> bool {
        !self.spans.is_empty()
    }

    #[inline]
    pub fn line_spans(&self, index: usize) -> &[(u32, u32, TokenKind)] {
        let start = if index == 0 {
            0
        } else {
            self.line_span_ends[index - 1] as usize
        };
        let end = self.line_span_ends[index] as usize;
        &self.spans[start..end]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    hash: u64,
    len: usize,
    lang: u8,
    diff_lang: u8,
    strip_gutter: bool,
}

#[inline]
fn cache_key(
    text: &str,
    lang: Language,
    diff_lang: Option<Language>,
    strip_gutter: bool,
) -> CacheKey {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in text.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    CacheKey {
        hash,
        len: text.len(),
        lang: lang as u8,
        diff_lang: diff_lang.map_or(255, |l| l as u8),
        strip_gutter,
    }
}

struct HighlightCache {
    entries: VecDeque<(CacheKey, Rc<CachedHighlight>)>,
    streaming_slot: Option<(CacheKey, Rc<CachedHighlight>)>,
}

impl HighlightCache {
    const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            streaming_slot: None,
        }
    }

    fn get(&mut self, key: CacheKey, text: &str) -> Option<Rc<CachedHighlight>> {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|(k, val)| *k == key && val.source.as_ref() == text)
            && let Some(entry) = self.entries.remove(pos)
        {
            let rc = Rc::clone(&entry.1);
            self.entries.push_back(entry);
            return Some(rc);
        }
        None
    }

    fn insert(&mut self, key: CacheKey, item: CachedHighlight) -> Rc<CachedHighlight> {
        if self.entries.len() >= HIGHLIGHT_CACHE_CAP {
            self.entries.pop_front();
        }
        let rc = Rc::new(item);
        self.entries.push_back((key, Rc::clone(&rc)));
        rc
    }
}

thread_local! {
    static HIGHLIGHT_CACHE: RefCell<HighlightCache> = const { RefCell::new(HighlightCache::new()) };
}

/// Fetch or build a flat `Rc<CachedHighlight>` on the UI thread.
pub fn cached_highlight(
    text: &str,
    lang: Language,
    diff_lang: Option<Language>,
    strip_gutter: bool,
    streaming: bool,
) -> Rc<CachedHighlight> {
    let key = cache_key(text, lang, diff_lang, strip_gutter);
    HIGHLIGHT_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if streaming {
            if let Some((k, rc)) = cache.streaming_slot.as_ref()
                && *k == key
                && rc.source.as_ref() == text
            {
                return Rc::clone(rc);
            }
            let rc = Rc::new(highlight_document(
                SharedString::from(text.to_string()),
                lang,
                diff_lang,
                strip_gutter,
            ));
            cache.streaming_slot = Some((key, Rc::clone(&rc)));
            return rc;
        }
        if let Some(hit) = cache.get(key, text) {
            return hit;
        }
        let parsed = highlight_document(
            SharedString::from(text.to_string()),
            lang,
            diff_lang,
            strip_gutter,
        );
        cache.insert(key, parsed)
    })
}

/// Build an owned `CachedHighlight` (safe to run on any thread).
pub fn highlight_document(
    source: SharedString,
    lang: Language,
    diff_lang: Option<Language>,
    strip_gutter: bool,
) -> CachedHighlight {
    let text = source.as_ref();
    let est_lines = text.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
    let mut line_ranges = Vec::with_capacity(est_lines);
    let mut line_span_ends = Vec::with_capacity(est_lines);
    let highlight = text.len() <= MAX_HIGHLIGHT_BYTES && lang != Language::Plain;
    let mut spans = if highlight {
        Vec::with_capacity((text.len() / 12).clamp(16, 4096))
    } else {
        Vec::new()
    };

    let mut state = LexerState {
        in_diff: lang == Language::Diff,
        diff_lang,
        ..Default::default()
    };
    let mut offset = 0usize;
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            offset += 1;
        }
        let end = offset + line.len();
        line_ranges.push((offset as u32, end as u32));
        if highlight && !line.is_empty() {
            if strip_gutter && !matches!(lang, Language::Diff | Language::Terminal) {
                scan_line_with_optional_gutter(line, lang, &mut state, &mut spans);
            } else {
                scan_line(line, lang, &mut state, &mut spans);
            }
        }
        line_span_ends.push(spans.len() as u32);
        offset = end;
    }

    CachedHighlight {
        source,
        lang,
        line_ranges,
        spans,
        line_span_ends,
    }
}

/// Highlight a single line into `Vec<(Range<usize>, HighlightStyle)>` for `gpui::StyledText`.
pub fn highlight_line_styles(
    line: &str,
    lang: Language,
    state: &mut LexerState,
    palette: SyntaxPalette,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if line.is_empty() || lang == Language::Plain {
        return Vec::new();
    }
    let mut raw = Vec::with_capacity((line.len() / 8).clamp(4, 32));
    scan_line(line, lang, state, &mut raw);
    let mut out = Vec::with_capacity(raw.len());
    for (s, e, kind) in raw {
        out.push((
            s as usize..e as usize,
            HighlightStyle {
                color: Some(kind.resolve(palette).into()),
                ..Default::default()
            },
        ));
    }
    out
}

/// Highlight a single line into `Vec<(Range<usize>, Hsla)>` for `SelectableText::color_spans`.
pub fn highlight_line_hsla(
    line: &str,
    lang: Language,
    state: &mut LexerState,
    palette: SyntaxPalette,
) -> Vec<(Range<usize>, Hsla)> {
    if line.is_empty() || lang == Language::Plain {
        return Vec::new();
    }
    let mut raw = Vec::with_capacity((line.len() / 8).clamp(4, 32));
    scan_line(line, lang, state, &mut raw);
    let mut out = Vec::with_capacity(raw.len());
    for (s, e, kind) in raw {
        out.push((s as usize..e as usize, kind.resolve(palette).into()));
    }
    out
}

/// Resolve a slice of flat `(start, end, TokenKind)` spans into `HighlightStyle` runs.
pub fn resolve_styles(
    spans: &[(u32, u32, TokenKind)],
    palette: SyntaxPalette,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut out = Vec::with_capacity(spans.len());
    for &(s, e, kind) in spans {
        out.push((
            s as usize..e as usize,
            HighlightStyle {
                color: Some(kind.resolve(palette).into()),
                ..Default::default()
            },
        ));
    }
    out
}

/// Resolve a slice of flat `(start, end, TokenKind)` spans into `Hsla` runs.
pub fn resolve_hsla(
    spans: &[(u32, u32, TokenKind)],
    palette: SyntaxPalette,
) -> Vec<(Range<usize>, Hsla)> {
    let mut out = Vec::with_capacity(spans.len());
    for &(s, e, kind) in spans {
        out.push((s as usize..e as usize, kind.resolve(palette).into()));
    }
    out
}

#[inline]
fn push_span(
    out: &mut Vec<(u32, u32, TokenKind)>,
    line_base: usize,
    start: usize,
    end: usize,
    kind: TokenKind,
) {
    if start >= end || kind == TokenKind::Punctuation {
        return;
    }
    let s = start as u32;
    let e = end as u32;
    if out.len() > line_base
        && let Some(last) = out.last_mut()
        && last.2 == kind
        && last.1 == s
    {
        last.1 = e;
        return;
    }
    out.push((s, e, kind));
}

/// Detect leading `read`-tool line-number prefixes like `  42 | code`,
/// `    42\tcode`, `  42→code`, or `42: code`, returning the byte end of the gutter.
pub fn line_number_gutter_end(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len && bytes[i] == b' ' {
        i += 1;
    }
    let digits_start = i;
    while i < len && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let digit_count = i - digits_start;
    if digit_count == 0 || digit_count > 6 || i >= len {
        return None;
    }
    let mut j = i;
    while j < len && bytes[j] == b' ' {
        j += 1;
    }
    if j < len && bytes[j] == b'|' {
        let end = if j + 1 < len && bytes[j + 1] == b' ' {
            j + 2
        } else {
            j + 1
        };
        return Some(end);
    }
    if bytes[i] == b'\t' {
        return Some(i + 1);
    }
    if line[i..].starts_with('→') {
        return Some(i + '→'.len_utf8());
    }
    if bytes[i] == b':' && i + 1 < len && bytes[i + 1] == b' ' && digits_start == 0 {
        return Some(i + 2);
    }
    None
}

fn scan_line_with_optional_gutter(
    line: &str,
    lang: Language,
    state: &mut LexerState,
    out: &mut Vec<(u32, u32, TokenKind)>,
) {
    let line_base = out.len();
    if let Some(gutter_end) = line_number_gutter_end(line) {
        push_span(out, line_base, 0, gutter_end, TokenKind::Comment);
        let rest = &line[gutter_end..];
        if !rest.is_empty() {
            let sub_base = out.len();
            scan_line(rest, lang, state, out);
            for span in &mut out[sub_base..] {
                span.0 += gutter_end as u32;
                span.1 += gutter_end as u32;
            }
        }
    } else {
        scan_line(line, lang, state, out);
    }
}

/// Scan a single line (no `\n`) in `lang`, updating multi-line `state` and
/// appending non-overlapping, sorted `(start, end, TokenKind)` spans.
pub fn scan_line(
    line: &str,
    lang: Language,
    state: &mut LexerState,
    out: &mut Vec<(u32, u32, TokenKind)>,
) {
    if line.is_empty() || lang == Language::Plain {
        return;
    }
    match lang {
        Language::Rust => scan_rust_line(line, state, out),
        Language::TypeScript | Language::JavaScript => scan_js_ts_line(line, lang, state, out),
        Language::Python => scan_python_line(line, state, out),
        Language::Go => scan_go_line(line, state, out),
        Language::C | Language::Cpp | Language::Java | Language::Swift | Language::Kotlin => {
            scan_c_like_line(line, lang, state, out)
        }
        Language::Shell => scan_shell_line(line, out),
        Language::Toml => scan_toml_line(line, out),
        Language::Yaml => scan_yaml_line(line, out),
        Language::Json => scan_json_line(line, out),
        Language::Sql => scan_sql_line(line, state, out),
        Language::Html => scan_html_line(line, state, out),
        Language::Css => scan_css_line(line, state, out),
        Language::Markdown => scan_markdown_line(line, out),
        Language::Diff => scan_diff_line(line, state, out),
        Language::Terminal => scan_terminal_line(line, state, out),
        Language::Plain => {}
    }
}

#[inline]
fn next_char_step(s: &str, i: usize) -> usize {
    match s.as_bytes().get(i) {
        Some(&b) if b < 0x80 => 1,
        // `get`, not indexing: an offset in the middle of a codepoint (a scanner
        // bug, or text truncated mid-char) must never panic the UI thread.
        Some(_) => s
            .get(i..)
            .and_then(|rest| rest.chars().next())
            .map_or(1, char::len_utf8),
        None => 1,
    }
}

/// Skip the escape sequence starting at `i` (a backslash) and return the offset
/// just past the escaped character. That character is a whole codepoint, not one
/// byte: after `"\…"` the scanner must not sit inside `…`.
#[inline]
fn skip_escape(s: &str, i: usize) -> usize {
    let mut j = i + 1;
    if j < s.len() {
        j += next_char_step(s, j);
    }
    j
}

#[inline]
fn is_pascal_type(word: &str) -> bool {
    let bytes = word.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_uppercase()
        && bytes[1..].iter().any(|b| b.is_ascii_lowercase())
}

#[inline]
fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

#[inline]
fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Continue or close a C-style `/* ... */` block comment (nested when `nested == true`).
///
/// `span_start` is where the comment token begins on this line — `i` for a `/*`
/// opened here, `0` for a continuation line, where the whole line is comment —
/// and `body_start` is where scanning resumes (just past the opening `/*`, or
/// `0` when the comment was already open). Deriving the span start from the
/// call site is what stops a comment that closes on its own line from reaching
/// back and rewriting the previous line's span.
/// Returns the byte offset after the consumed comment portion.
fn consume_block_comment(
    line: &str,
    span_start: usize,
    body_start: usize,
    depth: &mut u8,
    nested: bool,
    out: &mut Vec<(u32, u32, TokenKind)>,
    line_base: usize,
) -> usize {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = body_start;
    while i < len {
        if nested && bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            *depth = depth.saturating_add(1);
            i += 2;
            continue;
        }
        if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
            *depth = depth.saturating_sub(1);
            i += 2;
            if *depth == 0 {
                push_span(out, line_base, span_start, i, TokenKind::Comment);
                return i;
            }
            continue;
        }
        i += next_char_step(line, i);
    }
    push_span(out, line_base, span_start, len, TokenKind::Comment);
    len
}

fn scan_quoted_string(line: &str, start: usize, quote: u8) -> usize {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut end = start + 1;
    while end < len {
        if bytes[end] == b'\\' && end + 1 < len {
            end = skip_escape(line, end);
            continue;
        }
        if bytes[end] == quote {
            end += 1;
            break;
        }
        end += next_char_step(line, end);
    }
    line.floor_char_boundary(end.min(len))
}

fn scan_number(bytes: &[u8], start: usize) -> usize {
    let len = bytes.len();
    let mut end = start + 1;
    while end < len {
        let c = bytes[end];
        // Exponent markers, suffixes and unit names are part of the literal, and
        // so is the fractional part: `1.5` is one token, `1..2` is not.
        let fraction = c == b'.' && end + 1 < len && bytes[end + 1].is_ascii_digit();
        if c.is_ascii_alphanumeric() || c == b'_' || fraction {
            end += 1;
        } else {
            break;
        }
    }
    end
}

// ---------------------------------------------------------------------------
// Rust
// ---------------------------------------------------------------------------

fn scan_rust_line(line: &str, state: &mut LexerState, out: &mut Vec<(u32, u32, TokenKind)>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = 0usize;

    if state.block_comment_depth > 0 {
        i = consume_block_comment(
            line,
            0,
            0,
            &mut state.block_comment_depth,
            true,
            out,
            line_base,
        );
    }

    while i < len {
        let b = bytes[i];

        // Line / doc comments `//`, `///`, `//!`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }

        // Block comments `/* ... */` (nested in Rust)
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            state.block_comment_depth = 1;
            i = consume_block_comment(
                line,
                i,
                i + 2,
                &mut state.block_comment_depth,
                true,
                out,
                line_base,
            );
            continue;
        }

        // Attributes `#[...]` and `#![...]`
        if b == b'#' {
            let attr_start = i;
            let bracket = if i + 1 < len && bytes[i + 1] == b'[' {
                Some(i + 1)
            } else if i + 2 < len && bytes[i + 1] == b'!' && bytes[i + 2] == b'[' {
                Some(i + 2)
            } else {
                None
            };
            if let Some(mut j) = bracket {
                let mut depth = 0usize;
                let mut in_str = false;
                while j < len {
                    let c = bytes[j];
                    if in_str {
                        if c == b'\\' && j + 1 < len {
                            j += 2;
                            continue;
                        }
                        if c == b'"' {
                            in_str = false;
                        }
                    } else if c == b'"' {
                        in_str = true;
                    } else if c == b'[' {
                        depth += 1;
                    } else if c == b']' {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            j += 1;
                            break;
                        }
                    }
                    j += next_char_step(line, j);
                }
                push_span(out, line_base, attr_start, j, TokenKind::Attribute);
                i = j;
                continue;
            }
        }

        // Raw strings: `r"..."`, `r#"..."#`, `br#"..."#`, `b"..."`
        if (b == b'r' || b == b'b') && i + 1 < len {
            let mut j = i + 1;
            if b == b'b' && j < len && bytes[j] == b'r' {
                j += 1;
            }
            if b == b'b' && j == i + 1 && bytes[j] == b'"' {
                let end = scan_quoted_string(line, j, b'"');
                push_span(out, line_base, i, end, TokenKind::String);
                i = end;
                continue;
            }
            let hashes_start = j;
            while j < len && bytes[j] == b'#' {
                j += 1;
            }
            let hashes = j - hashes_start;
            if j < len && bytes[j] == b'"' && (b == b'r' || hashes_start > i + 1) {
                let mut end = j + 1;
                while end < len {
                    if bytes[end] == b'"' {
                        let mut k = end + 1;
                        let mut matched = 0usize;
                        while k < len && matched < hashes && bytes[k] == b'#' {
                            k += 1;
                            matched += 1;
                        }
                        if matched == hashes {
                            end = k;
                            break;
                        }
                    }
                    end += next_char_step(line, end);
                }
                push_span(out, line_base, i, end.min(len), TokenKind::String);
                i = end.min(len);
                continue;
            }
        }

        // Normal strings `"..."`
        if b == b'"' {
            let end = scan_quoted_string(line, i, b'"');
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }

        // Rust char literal vs lifetime `'a`, `'static`, `'_`!
        if b == b'\'' {
            if let Some(end) = match_rust_char_literal(line, i) {
                push_span(out, line_base, i, end, TokenKind::String);
                i = end;
                continue;
            }
            if i + 1 < len && is_ident_start(bytes[i + 1]) {
                let mut end = i + 2;
                while end < len && is_ident_cont(bytes[end]) {
                    end += 1;
                }
                push_span(out, line_base, i, end, TokenKind::Tag);
                i = end;
                continue;
            }
            i += 1;
            continue;
        }

        // Numbers
        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }

        // Identifiers, keywords, types, macros (`foo!`), functions (`foo(`)
        if is_ident_start(b) {
            let mut end = i + 1;
            while end < len && is_ident_cont(bytes[end]) {
                end += 1;
            }
            let word = &line[i..end];
            if end < len && bytes[end] == b'!' && (end + 1 >= len || bytes[end + 1] != b'=') {
                push_span(out, line_base, i, end + 1, TokenKind::Attribute);
                i = end + 1;
                continue;
            }
            let kind = if is_rust_keyword(word) {
                TokenKind::Keyword
            } else if is_rust_type(word) || is_pascal_type(word) {
                TokenKind::Type
            } else if end < len && bytes[end] == b'(' {
                TokenKind::Function
            } else if i > 0 && bytes[i - 1] == b'.' {
                TokenKind::Property
            } else {
                TokenKind::Punctuation
            };
            push_span(out, line_base, i, end, kind);
            i = end;
            continue;
        }

        i += next_char_step(line, i);
    }
}

/// Match Rust char literals `'a'`, `'\n'`, `'\x7f'`, `'\u{1234}'` without ever
/// mistaking lifetimes like `'a` or `'static` for strings.
fn match_rust_char_literal(line: &str, start: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    if start + 2 >= len || bytes[start] != b'\'' {
        return None;
    }
    if bytes[start + 1] == b'\\' {
        let mut j = start + 2;
        if j >= len {
            return None;
        }
        if bytes[j] == b'u' && j + 1 < len && bytes[j + 1] == b'{' {
            j += 2;
            while j < len && bytes[j] != b'}' && j - start < 14 {
                j += 1;
            }
            if j + 1 < len && bytes[j] == b'}' && bytes[j + 1] == b'\'' {
                return Some(j + 2);
            }
            return None;
        }
        if bytes[j] == b'x' && j + 3 < len && bytes[j + 3] == b'\'' {
            return Some(j + 4);
        }
        if j + 1 < len && bytes[j + 1] == b'\'' {
            return Some(j + 2);
        }
        return None;
    }
    let ch = line[start + 1..].chars().next()?;
    let close = start + 1 + ch.len_utf8();
    if close < len && bytes[close] == b'\'' {
        Some(close + 1)
    } else {
        None
    }
}

#[inline]
fn is_rust_keyword(w: &str) -> bool {
    matches!(
        w,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
    )
}

#[inline]
fn is_rust_type(w: &str) -> bool {
    matches!(
        w,
        "Self"
            | "bool"
            | "char"
            | "str"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
            | "Option"
            | "Result"
            | "Vec"
            | "String"
            | "Box"
            | "Rc"
            | "Arc"
            | "Some"
            | "None"
            | "Ok"
            | "Err"
    )
}

// ---------------------------------------------------------------------------
// TypeScript / JavaScript
// ---------------------------------------------------------------------------

fn scan_js_ts_line(
    line: &str,
    lang: Language,
    state: &mut LexerState,
    out: &mut Vec<(u32, u32, TokenKind)>,
) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = 0usize;

    if state.block_comment_depth > 0 {
        i = consume_block_comment(
            line,
            0,
            0,
            &mut state.block_comment_depth,
            false,
            out,
            line_base,
        );
    } else if state.multiline_string == b'`' {
        let mut end = 0usize;
        while end < len {
            if bytes[end] == b'\\' && end + 1 < len {
                end = skip_escape(line, end);
                continue;
            }
            if bytes[end] == b'`' {
                end += 1;
                state.multiline_string = 0;
                break;
            }
            end += next_char_step(line, end);
        }
        push_span(out, line_base, 0, end, TokenKind::String);
        i = end;
    }

    while i < len {
        let b = bytes[i];
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            state.block_comment_depth = 1;
            i = consume_block_comment(
                line,
                i,
                i + 2,
                &mut state.block_comment_depth,
                false,
                out,
                line_base,
            );
            continue;
        }
        if b == b'@' && i + 1 < len && is_ident_start(bytes[i + 1]) {
            let mut end = i + 2;
            while end < len && (is_ident_cont(bytes[end]) || bytes[end] == b'.') {
                end += 1;
            }
            push_span(out, line_base, i, end, TokenKind::Attribute);
            i = end;
            continue;
        }
        if b == b'"' || b == b'\'' {
            let end = scan_quoted_string(line, i, b);
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b == b'`' {
            let mut end = i + 1;
            let mut closed = false;
            while end < len {
                if bytes[end] == b'\\' && end + 1 < len {
                    end = skip_escape(line, end);
                    continue;
                }
                if bytes[end] == b'`' {
                    end += 1;
                    closed = true;
                    break;
                }
                end += next_char_step(line, end);
            }
            if !closed {
                state.multiline_string = b'`';
            }
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }
        if is_ident_start(b) || b == b'$' {
            let mut end = i + 1;
            while end < len && (is_ident_cont(bytes[end]) || bytes[end] == b'$') {
                end += 1;
            }
            let word = &line[i..end];
            let kind = if is_js_ts_keyword(word, lang == Language::TypeScript) {
                TokenKind::Keyword
            } else if is_ts_type(word) || is_pascal_type(word) {
                TokenKind::Type
            } else if end < len && bytes[end] == b'(' {
                TokenKind::Function
            } else if i > 0 && bytes[i - 1] == b'.' {
                TokenKind::Property
            } else {
                TokenKind::Punctuation
            };
            push_span(out, line_base, i, end, kind);
            i = end;
            continue;
        }
        i += next_char_step(line, i);
    }
}

#[inline]
fn is_js_ts_keyword(w: &str, ts: bool) -> bool {
    let base = matches!(
        w,
        "async"
            | "await"
            | "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "debugger"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "export"
            | "extends"
            | "false"
            | "finally"
            | "for"
            | "from"
            | "function"
            | "if"
            | "import"
            | "in"
            | "instanceof"
            | "let"
            | "new"
            | "null"
            | "of"
            | "return"
            | "static"
            | "super"
            | "switch"
            | "this"
            | "throw"
            | "true"
            | "try"
            | "typeof"
            | "undefined"
            | "var"
            | "void"
            | "while"
            | "yield"
    );
    base || (ts
        && matches!(
            w,
            "abstract"
                | "as"
                | "declare"
                | "enum"
                | "implements"
                | "interface"
                | "is"
                | "keyof"
                | "namespace"
                | "override"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "satisfies"
                | "type"
        ))
}

#[inline]
fn is_ts_type(w: &str) -> bool {
    matches!(
        w,
        "string"
            | "number"
            | "boolean"
            | "bigint"
            | "symbol"
            | "any"
            | "unknown"
            | "never"
            | "object"
            | "Promise"
            | "Array"
            | "Record"
            | "Map"
            | "Set"
    )
}

// ---------------------------------------------------------------------------
// Python
// ---------------------------------------------------------------------------

fn scan_python_line(line: &str, state: &mut LexerState, out: &mut Vec<(u32, u32, TokenKind)>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = 0usize;

    if state.multiline_string == b'"' || state.multiline_string == b'\'' {
        let q = state.multiline_string;
        let mut end = 0usize;
        while end < len {
            if bytes[end] == b'\\' && end + 1 < len {
                end = skip_escape(line, end);
                continue;
            }
            if end + 2 < len && bytes[end] == q && bytes[end + 1] == q && bytes[end + 2] == q {
                end += 3;
                state.multiline_string = 0;
                break;
            }
            end += next_char_step(line, end);
        }
        push_span(out, line_base, 0, end, TokenKind::String);
        i = end;
    }

    while i < len {
        let b = bytes[i];
        if b == b'#' {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if b == b'@' && i + 1 < len && is_ident_start(bytes[i + 1]) {
            let mut end = i + 2;
            while end < len && (is_ident_cont(bytes[end]) || bytes[end] == b'.') {
                end += 1;
            }
            push_span(out, line_base, i, end, TokenKind::Attribute);
            i = end;
            continue;
        }
        // String with optional prefix (`f"`, `r'`, `b"`, `rf"`)
        let str_quote = if b == b'"' || b == b'\'' {
            Some((i, b))
        } else if matches!(b, b'f' | b'F' | b'r' | b'R' | b'b' | b'B' | b'u' | b'U')
            && i + 1 < len
            && (bytes[i + 1] == b'"' || bytes[i + 1] == b'\'')
        {
            Some((i + 1, bytes[i + 1]))
        } else if matches!(b, b'f' | b'F' | b'r' | b'R' | b'b' | b'B')
            && i + 2 < len
            && matches!(bytes[i + 1], b'f' | b'F' | b'r' | b'R' | b'b' | b'B')
            && (bytes[i + 2] == b'"' || bytes[i + 2] == b'\'')
        {
            Some((i + 2, bytes[i + 2]))
        } else {
            None
        };
        if let Some((q_pos, q)) = str_quote {
            if q_pos + 2 < len && bytes[q_pos + 1] == q && bytes[q_pos + 2] == q {
                let mut end = q_pos + 3;
                let mut closed = false;
                while end < len {
                    if bytes[end] == b'\\' && end + 1 < len {
                        end = skip_escape(line, end);
                        continue;
                    }
                    if end + 2 < len
                        && bytes[end] == q
                        && bytes[end + 1] == q
                        && bytes[end + 2] == q
                    {
                        end += 3;
                        closed = true;
                        break;
                    }
                    end += next_char_step(line, end);
                }
                if !closed {
                    state.multiline_string = q;
                }
                push_span(out, line_base, i, end, TokenKind::String);
                i = end;
                continue;
            }
            let end = scan_quoted_string(line, q_pos, q);
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }
        if is_ident_start(b) {
            let mut end = i + 1;
            while end < len && is_ident_cont(bytes[end]) {
                end += 1;
            }
            let word = &line[i..end];
            let kind = if is_python_keyword(word) {
                TokenKind::Keyword
            } else if is_python_type(word) || is_pascal_type(word) {
                TokenKind::Type
            } else if end < len && bytes[end] == b'(' {
                TokenKind::Function
            } else if i > 0 && bytes[i - 1] == b'.' {
                TokenKind::Property
            } else {
                TokenKind::Punctuation
            };
            push_span(out, line_base, i, end, kind);
            i = end;
            continue;
        }
        i += next_char_step(line, i);
    }
}

#[inline]
fn is_python_keyword(w: &str) -> bool {
    matches!(
        w,
        "and"
            | "as"
            | "assert"
            | "async"
            | "await"
            | "break"
            | "case"
            | "class"
            | "continue"
            | "def"
            | "del"
            | "elif"
            | "else"
            | "except"
            | "False"
            | "finally"
            | "for"
            | "from"
            | "global"
            | "if"
            | "import"
            | "in"
            | "is"
            | "lambda"
            | "match"
            | "None"
            | "nonlocal"
            | "not"
            | "or"
            | "pass"
            | "raise"
            | "return"
            | "self"
            | "cls"
            | "True"
            | "try"
            | "while"
            | "with"
            | "yield"
    )
}

#[inline]
fn is_python_type(w: &str) -> bool {
    matches!(
        w,
        "int"
            | "float"
            | "str"
            | "bool"
            | "list"
            | "dict"
            | "set"
            | "tuple"
            | "bytes"
            | "object"
            | "Any"
            | "Optional"
            | "List"
            | "Dict"
            | "Tuple"
            | "Set"
            | "Union"
            | "Callable"
    )
}

// ---------------------------------------------------------------------------
// Go
// ---------------------------------------------------------------------------

fn scan_go_line(line: &str, state: &mut LexerState, out: &mut Vec<(u32, u32, TokenKind)>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = 0usize;

    if state.block_comment_depth > 0 {
        i = consume_block_comment(
            line,
            0,
            0,
            &mut state.block_comment_depth,
            false,
            out,
            line_base,
        );
    } else if state.multiline_string == b'`' {
        let mut end = 0usize;
        while end < len {
            if bytes[end] == b'`' {
                end += 1;
                state.multiline_string = 0;
                break;
            }
            end += next_char_step(line, end);
        }
        push_span(out, line_base, 0, end, TokenKind::String);
        i = end;
    }

    while i < len {
        let b = bytes[i];
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            state.block_comment_depth = 1;
            i = consume_block_comment(
                line,
                i,
                i + 2,
                &mut state.block_comment_depth,
                false,
                out,
                line_base,
            );
            continue;
        }
        if b == b'"' || b == b'\'' {
            let end = scan_quoted_string(line, i, b);
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b == b'`' {
            let mut end = i + 1;
            let mut closed = false;
            while end < len {
                if bytes[end] == b'`' {
                    end += 1;
                    closed = true;
                    break;
                }
                end += next_char_step(line, end);
            }
            if !closed {
                state.multiline_string = b'`';
            }
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }
        if is_ident_start(b) {
            let mut end = i + 1;
            while end < len && is_ident_cont(bytes[end]) {
                end += 1;
            }
            let word = &line[i..end];
            let kind = if matches!(
                word,
                "break"
                    | "case"
                    | "chan"
                    | "const"
                    | "continue"
                    | "default"
                    | "defer"
                    | "else"
                    | "fallthrough"
                    | "false"
                    | "for"
                    | "func"
                    | "go"
                    | "goto"
                    | "if"
                    | "import"
                    | "interface"
                    | "iota"
                    | "map"
                    | "nil"
                    | "package"
                    | "range"
                    | "return"
                    | "select"
                    | "struct"
                    | "switch"
                    | "true"
                    | "type"
                    | "var"
            ) {
                TokenKind::Keyword
            } else if matches!(
                word,
                "any"
                    | "bool"
                    | "byte"
                    | "comparable"
                    | "error"
                    | "float32"
                    | "float64"
                    | "int"
                    | "int8"
                    | "int16"
                    | "int32"
                    | "int64"
                    | "rune"
                    | "string"
                    | "uint"
                    | "uint8"
                    | "uint16"
                    | "uint32"
                    | "uint64"
                    | "uintptr"
            ) || is_pascal_type(word)
            {
                TokenKind::Type
            } else if end < len && bytes[end] == b'(' {
                TokenKind::Function
            } else if i > 0 && bytes[i - 1] == b'.' {
                TokenKind::Property
            } else {
                TokenKind::Punctuation
            };
            push_span(out, line_base, i, end, kind);
            i = end;
            continue;
        }
        i += next_char_step(line, i);
    }
}

// ---------------------------------------------------------------------------
// C / C++ / Java / Swift / Kotlin
// ---------------------------------------------------------------------------

fn scan_c_like_line(
    line: &str,
    lang: Language,
    state: &mut LexerState,
    out: &mut Vec<(u32, u32, TokenKind)>,
) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = 0usize;

    if state.block_comment_depth > 0 {
        i = consume_block_comment(
            line,
            0,
            0,
            &mut state.block_comment_depth,
            false,
            out,
            line_base,
        );
    }

    // C/C++ preprocessor `#include`, `#define`, `#ifdef`, `#pragma`
    if i == 0 && matches!(lang, Language::C | Language::Cpp) {
        let ws = bytes
            .iter()
            .take_while(|&&b| b == b' ' || b == b'\t')
            .count();
        if ws < len && bytes[ws] == b'#' {
            let mut end = ws + 1;
            while end < len && bytes[end] == b' ' {
                end += 1;
            }
            while end < len && is_ident_cont(bytes[end]) {
                end += 1;
            }
            push_span(out, line_base, ws, end, TokenKind::Attribute);
            i = end;
        }
    }

    while i < len {
        let b = bytes[i];
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            state.block_comment_depth = 1;
            i = consume_block_comment(
                line,
                i,
                i + 2,
                &mut state.block_comment_depth,
                false,
                out,
                line_base,
            );
            continue;
        }
        if b == b'@' && i + 1 < len && is_ident_start(bytes[i + 1]) {
            let mut end = i + 2;
            while end < len && is_ident_cont(bytes[end]) {
                end += 1;
            }
            push_span(out, line_base, i, end, TokenKind::Attribute);
            i = end;
            continue;
        }
        if b == b'"' || b == b'\'' {
            let end = scan_quoted_string(line, i, b);
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }
        if is_ident_start(b) {
            let mut end = i + 1;
            while end < len && is_ident_cont(bytes[end]) {
                end += 1;
            }
            let word = &line[i..end];
            let kind = if is_c_like_keyword(word) {
                TokenKind::Keyword
            } else if is_c_like_type(word) || is_pascal_type(word) {
                TokenKind::Type
            } else if end < len && bytes[end] == b'(' {
                TokenKind::Function
            } else if i > 0 && bytes[i - 1] == b'.' {
                TokenKind::Property
            } else {
                TokenKind::Punctuation
            };
            push_span(out, line_base, i, end, kind);
            i = end;
            continue;
        }
        i += next_char_step(line, i);
    }
}

#[inline]
fn is_c_like_keyword(w: &str) -> bool {
    matches!(
        w,
        "abstract"
            | "async"
            | "await"
            | "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "constexpr"
            | "continue"
            | "default"
            | "defer"
            | "do"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "final"
            | "finally"
            | "for"
            | "fun"
            | "func"
            | "goto"
            | "guard"
            | "if"
            | "implements"
            | "import"
            | "in"
            | "inline"
            | "interface"
            | "internal"
            | "let"
            | "namespace"
            | "new"
            | "nil"
            | "noexcept"
            | "null"
            | "nullptr"
            | "object"
            | "open"
            | "operator"
            | "override"
            | "package"
            | "private"
            | "protected"
            | "protocol"
            | "public"
            | "return"
            | "sealed"
            | "self"
            | "sizeof"
            | "static"
            | "struct"
            | "super"
            | "suspend"
            | "switch"
            | "template"
            | "this"
            | "throw"
            | "throws"
            | "true"
            | "try"
            | "typedef"
            | "typename"
            | "union"
            | "using"
            | "val"
            | "var"
            | "virtual"
            | "volatile"
            | "when"
            | "where"
            | "while"
    )
}

#[inline]
fn is_c_like_type(w: &str) -> bool {
    matches!(
        w,
        "void"
            | "auto"
            | "bool"
            | "char"
            | "short"
            | "int"
            | "long"
            | "float"
            | "double"
            | "signed"
            | "unsigned"
            | "size_t"
            | "ssize_t"
            | "int8_t"
            | "int16_t"
            | "int32_t"
            | "int64_t"
            | "uint8_t"
            | "uint16_t"
            | "uint32_t"
            | "uint64_t"
            | "String"
            | "Int"
            | "Bool"
            | "Double"
            | "Float"
    )
}

// ---------------------------------------------------------------------------
// Shell / TOML / YAML / JSON / SQL / HTML / CSS / Markdown
// ---------------------------------------------------------------------------

fn scan_shell_line(line: &str, out: &mut Vec<(u32, u32, TokenKind)>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        if b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if b == b'"' || b == b'\'' {
            let end = scan_quoted_string(line, i, b);
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b == b'$' {
            let mut end = i + 1;
            if end < len && bytes[end] == b'{' {
                end += 1;
                while end < len && bytes[end] != b'}' {
                    end += 1;
                }
                if end < len {
                    end += 1;
                }
            } else {
                while end < len && is_ident_cont(bytes[end]) {
                    end += 1;
                }
            }
            if end > i + 1 {
                push_span(out, line_base, i, end, TokenKind::Property);
                i = end;
                continue;
            }
        }
        if b == b'-'
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
            && i + 1 < len
            && (bytes[i + 1].is_ascii_alphabetic()
                || (bytes[i + 1] == b'-' && i + 2 < len && bytes[i + 2].is_ascii_alphabetic()))
        {
            let mut end = i + 1;
            while end < len
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_'))
            {
                end += 1;
            }
            push_span(out, line_base, i, end, TokenKind::Tag);
            i = end;
            continue;
        }
        if b.is_ascii_digit() && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let end = scan_number(bytes, i);
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }
        if is_ident_start(b) {
            let mut end = i + 1;
            while end < len && is_ident_cont(bytes[end]) {
                end += 1;
            }
            let word = &line[i..end];
            if matches!(
                word,
                "if" | "then"
                    | "else"
                    | "elif"
                    | "fi"
                    | "for"
                    | "in"
                    | "do"
                    | "done"
                    | "while"
                    | "until"
                    | "case"
                    | "esac"
                    | "function"
                    | "local"
                    | "export"
                    | "return"
                    | "exit"
                    | "set"
                    | "unset"
                    | "true"
                    | "false"
            ) {
                push_span(out, line_base, i, end, TokenKind::Keyword);
            }
            i = end;
            continue;
        }
        i += next_char_step(line, i);
    }
}

fn scan_toml_line(line: &str, out: &mut Vec<(u32, u32, TokenKind)>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let ws = bytes
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    if ws >= len {
        return;
    }
    if bytes[ws] == b'#' {
        push_span(out, line_base, ws, len, TokenKind::Comment);
        return;
    }
    if bytes[ws] == b'[' {
        let mut end = ws + 1;
        while end < len && bytes[end] != b'#' {
            end += next_char_step(line, end);
        }
        let trimmed_end = line[..end].trim_end().len();
        push_span(out, line_base, ws, trimmed_end, TokenKind::Type);
        if end < len {
            push_span(out, line_base, end, len, TokenKind::Comment);
        }
        return;
    }
    let mut i = ws;
    // Key before `=`
    if let Some(eq_rel) = line[i..].find('=') {
        let eq = i + eq_rel;
        if !line[i..eq].contains(['"', '\'', '#']) {
            let key_end = line[..eq].trim_end().len();
            push_span(out, line_base, i, key_end, TokenKind::Property);
            i = eq + 1;
        }
    }
    while i < len {
        let b = bytes[i];
        if b == b'#' {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if b == b'"' || b == b'\'' {
            let end = scan_quoted_string(line, i, b);
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b.is_ascii_digit() || (b == b'-' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
            let end = scan_number(bytes, i);
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }
        if is_ident_start(b) {
            let mut end = i + 1;
            while end < len && (is_ident_cont(bytes[end]) || bytes[end] == b'-') {
                end += 1;
            }
            let word = &line[i..end];
            if matches!(word, "true" | "false") {
                push_span(out, line_base, i, end, TokenKind::Keyword);
            } else {
                let mut look = end;
                while look < len && bytes[look] == b' ' {
                    look += 1;
                }
                if look < len && bytes[look] == b'=' {
                    push_span(out, line_base, i, end, TokenKind::Property);
                }
            }
            i = end;
            continue;
        }
        i += next_char_step(line, i);
    }
}

fn scan_yaml_line(line: &str, out: &mut Vec<(u32, u32, TokenKind)>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = bytes.iter().take_while(|&&b| b == b' ').count();
    if i >= len {
        return;
    }
    if bytes[i] == b'#' {
        push_span(out, line_base, i, len, TokenKind::Comment);
        return;
    }
    if bytes[i] == b'-' && i + 1 < len && bytes[i + 1] == b' ' {
        i += 2;
        while i < len && bytes[i] == b' ' {
            i += 1;
        }
    }
    // `key: value`
    if let Some(colon_rel) = line[i..].find(':') {
        let colon = i + colon_rel;
        if !line[i..colon].contains(['"', '\'', '#'])
            && (colon + 1 == len || bytes[colon + 1].is_ascii_whitespace())
        {
            push_span(out, line_base, i, colon, TokenKind::Property);
            i = colon + 1;
        }
    }
    while i < len {
        let b = bytes[i];
        if b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if b == b'"' || b == b'\'' {
            let end = scan_quoted_string(line, i, b);
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b.is_ascii_digit() || (b == b'-' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
            let end = scan_number(bytes, i);
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }
        if is_ident_start(b) {
            let mut end = i + 1;
            while end < len && is_ident_cont(bytes[end]) {
                end += 1;
            }
            if matches!(&line[i..end], "true" | "false" | "null" | "yes" | "no") {
                push_span(out, line_base, i, end, TokenKind::Keyword);
            }
            i = end;
            continue;
        }
        i += next_char_step(line, i);
    }
}

fn scan_json_line(line: &str, out: &mut Vec<(u32, u32, TokenKind)>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if b == b'"' {
            let end = scan_quoted_string(line, i, b'"');
            let mut look = end;
            while look < len && bytes[look].is_ascii_whitespace() {
                look += 1;
            }
            let kind = if look < len && bytes[look] == b':' {
                TokenKind::Property
            } else {
                TokenKind::String
            };
            push_span(out, line_base, i, end, kind);
            i = end;
            continue;
        }
        if b.is_ascii_digit() || (b == b'-' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
            let mut end = i + 1;
            while end < len && matches!(bytes[end], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
            {
                end += 1;
            }
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }
        if b.is_ascii_alphabetic() {
            let mut end = i + 1;
            while end < len && bytes[end].is_ascii_alphabetic() {
                end += 1;
            }
            if matches!(&line[i..end], "true" | "false" | "null") {
                push_span(out, line_base, i, end, TokenKind::Keyword);
            }
            i = end;
            continue;
        }
        i += next_char_step(line, i);
    }
}

fn scan_sql_line(line: &str, state: &mut LexerState, out: &mut Vec<(u32, u32, TokenKind)>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = 0usize;
    if state.block_comment_depth > 0 {
        i = consume_block_comment(
            line,
            0,
            0,
            &mut state.block_comment_depth,
            false,
            out,
            line_base,
        );
    }
    while i < len {
        let b = bytes[i];
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            state.block_comment_depth = 1;
            i = consume_block_comment(
                line,
                i,
                i + 2,
                &mut state.block_comment_depth,
                false,
                out,
                line_base,
            );
            continue;
        }
        if b == b'\'' || b == b'"' {
            let end = scan_quoted_string(line, i, b);
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }
        if is_ident_start(b) {
            let mut end = i + 1;
            while end < len && is_ident_cont(bytes[end]) {
                end += 1;
            }
            let word = &line[i..end];
            if is_sql_keyword(word) {
                push_span(out, line_base, i, end, TokenKind::Keyword);
            } else if end < len && bytes[end] == b'(' {
                push_span(out, line_base, i, end, TokenKind::Function);
            }
            i = end;
            continue;
        }
        i += next_char_step(line, i);
    }
}

fn is_sql_keyword(w: &str) -> bool {
    const KWS: &[&str] = &[
        "SELECT",
        "FROM",
        "WHERE",
        "JOIN",
        "LEFT",
        "RIGHT",
        "INNER",
        "OUTER",
        "ON",
        "INSERT",
        "INTO",
        "VALUES",
        "UPDATE",
        "SET",
        "DELETE",
        "CREATE",
        "TABLE",
        "INDEX",
        "ALTER",
        "DROP",
        "IF",
        "EXISTS",
        "NOT",
        "NULL",
        "AND",
        "OR",
        "AS",
        "IS",
        "IN",
        "LIKE",
        "ORDER",
        "BY",
        "GROUP",
        "HAVING",
        "LIMIT",
        "OFFSET",
        "DISTINCT",
        "UNION",
        "CASE",
        "WHEN",
        "THEN",
        "ELSE",
        "END",
        "PRIMARY",
        "KEY",
        "FOREIGN",
        "REFERENCES",
        "UNIQUE",
        "DEFAULT",
        "TEXT",
        "INTEGER",
        "REAL",
        "BLOB",
        "BOOLEAN",
        "TIMESTAMP",
        "VARCHAR",
        "TRUE",
        "FALSE",
        "BEGIN",
        "COMMIT",
        "ROLLBACK",
        "PRAGMA",
    ];
    KWS.iter().any(|k| k.eq_ignore_ascii_case(w))
}

fn scan_html_line(line: &str, state: &mut LexerState, out: &mut Vec<(u32, u32, TokenKind)>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = 0usize;

    if state.block_comment_depth > 0 {
        if let Some(rel) = line.find("-->") {
            let end = rel + 3;
            push_span(out, line_base, 0, end, TokenKind::Comment);
            state.block_comment_depth = 0;
            i = end;
        } else {
            push_span(out, line_base, 0, len, TokenKind::Comment);
            return;
        }
    }

    while i < len {
        if line[i..].starts_with("<!--") {
            if let Some(rel) = line[i + 4..].find("-->") {
                let end = i + 4 + rel + 3;
                push_span(out, line_base, i, end, TokenKind::Comment);
                i = end;
                continue;
            }
            state.block_comment_depth = 1;
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if bytes[i] == b'<' {
            let mut j = i + 1;
            if j < len && (bytes[j] == b'/' || bytes[j] == b'!') {
                j += 1;
            }
            let name_start = j;
            while j < len
                && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'-' | b'_' | b':'))
            {
                j += 1;
            }
            if j > name_start {
                push_span(out, line_base, name_start, j, TokenKind::Tag);
                // Scan tag attributes until `>`
                while j < len && bytes[j] != b'>' {
                    if bytes[j] == b'"' || bytes[j] == b'\'' {
                        let end = scan_quoted_string(line, j, bytes[j]);
                        push_span(out, line_base, j, end, TokenKind::String);
                        j = end;
                        continue;
                    }
                    if is_ident_start(bytes[j]) {
                        let a_start = j;
                        while j < len
                            && (bytes[j].is_ascii_alphanumeric()
                                || matches!(bytes[j], b'-' | b'_' | b':'))
                        {
                            j += 1;
                        }
                        push_span(out, line_base, a_start, j, TokenKind::Property);
                        continue;
                    }
                    j += next_char_step(line, j);
                }
                i = (j + 1).min(len);
                continue;
            }
        }
        i += next_char_step(line, i);
    }
}

fn scan_css_line(line: &str, state: &mut LexerState, out: &mut Vec<(u32, u32, TokenKind)>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = 0usize;
    if state.block_comment_depth > 0 {
        i = consume_block_comment(
            line,
            0,
            0,
            &mut state.block_comment_depth,
            false,
            out,
            line_base,
        );
    }
    while i < len {
        let b = bytes[i];
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            state.block_comment_depth = 1;
            i = consume_block_comment(
                line,
                i,
                i + 2,
                &mut state.block_comment_depth,
                false,
                out,
                line_base,
            );
            continue;
        }
        if b == b'"' || b == b'\'' {
            let end = scan_quoted_string(line, i, b);
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b == b'@' && i + 1 < len && is_ident_start(bytes[i + 1]) {
            let mut end = i + 2;
            while end < len && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-') {
                end += 1;
            }
            push_span(out, line_base, i, end, TokenKind::Attribute);
            i = end;
            continue;
        }
        if b == b'#' && i + 1 < len && bytes[i + 1].is_ascii_hexdigit() {
            let mut end = i + 2;
            while end < len && bytes[end].is_ascii_hexdigit() {
                end += 1;
            }
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }
        if b.is_ascii_digit() {
            let mut end = scan_number(bytes, i);
            while end < len && (bytes[end].is_ascii_alphabetic() || bytes[end] == b'%') {
                end += 1;
            }
            push_span(out, line_base, i, end, TokenKind::Number);
            i = end;
            continue;
        }
        if is_ident_start(b) || (b == b'-' && i + 1 < len && bytes[i + 1] == b'-') {
            let mut end = i + 1;
            while end < len
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_'))
            {
                end += 1;
            }
            let mut look = end;
            while look < len && bytes[look] == b' ' {
                look += 1;
            }
            if look < len && bytes[look] == b':' {
                push_span(out, line_base, i, end, TokenKind::Property);
            } else if end < len && bytes[end] == b'(' {
                push_span(out, line_base, i, end, TokenKind::Function);
            }
            i = end;
            continue;
        }
        i += next_char_step(line, i);
    }
}

fn scan_markdown_line(line: &str, out: &mut Vec<(u32, u32, TokenKind)>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    if line.starts_with('#') {
        push_span(out, line_base, 0, len, TokenKind::Keyword);
        return;
    }
    if line.starts_with("```") {
        push_span(out, line_base, 0, len, TokenKind::Comment);
        return;
    }
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'`' {
            let end = scan_quoted_string(line, i, b'`');
            push_span(out, line_base, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if line[i..].starts_with("https://") || line[i..].starts_with("http://") {
            let mut end = i + 7;
            while end < len && !bytes[end].is_ascii_whitespace() && bytes[end] != b')' {
                end += 1;
            }
            push_span(out, line_base, i, end, TokenKind::Function);
            i = end;
            continue;
        }
        i += next_char_step(line, i);
    }
}

// ---------------------------------------------------------------------------
// Diff (language-aware!)
// ---------------------------------------------------------------------------

fn detect_diff_header_lang(line: &str) -> Option<Language> {
    if let Some(rest) = line.strip_prefix("diff --git ") {
        let b_path = rest.split_whitespace().last()?;
        let clean = b_path.strip_prefix("b/").unwrap_or(b_path);
        return Language::from_path(clean);
    }
    if let Some(rest) = line.strip_prefix("+++ ") {
        let path = rest.split_whitespace().next()?;
        let clean = path.strip_prefix("b/").unwrap_or(path);
        return Language::from_path(clean);
    }
    None
}

fn scan_diff_line(line: &str, state: &mut LexerState, out: &mut Vec<(u32, u32, TokenKind)>) {
    let len = line.len();
    let line_base = out.len();
    if let Some(detected) = detect_diff_header_lang(line) {
        state.diff_lang = Some(detected);
    }
    if line.starts_with("@@ ") {
        if let Some(close) = line[2..].find("@@") {
            let hdr_end = 2 + close + 2;
            push_span(out, line_base, 0, hdr_end, TokenKind::Keyword);
            if hdr_end < len {
                push_span(out, line_base, hdr_end, len, TokenKind::Comment);
            }
            return;
        }
        push_span(out, line_base, 0, len, TokenKind::Keyword);
        return;
    }
    if line.starts_with("diff --git ")
        || line.starts_with("index ")
        || line.starts_with("--- ")
        || line.starts_with("+++ ")
    {
        push_span(out, line_base, 0, len, TokenKind::Comment);
        return;
    }
    // If we know the target file's programming language, color the `+`/`-`
    // prefix marker and syntax-highlight the actual code on the line!
    let Some(&first) = line.as_bytes().first() else {
        return;
    };
    let inner_lang = if matches!(first, b'+' | b'-' | b' ') {
        state
            .diff_lang
            .filter(|&l| !matches!(l, Language::Diff | Language::Terminal | Language::Plain))
    } else {
        None
    };
    if let Some(inner_lang) = inner_lang {
        if first == b'+' {
            push_span(out, line_base, 0, 1, TokenKind::String);
        } else if first == b'-' {
            push_span(out, line_base, 0, 1, TokenKind::Deleted);
        }
        let code = &line[1..];
        if !code.is_empty() {
            let mut inner_state = LexerState::default();
            let sub_base = out.len();
            scan_line(code, inner_lang, &mut inner_state, out);
            for span in &mut out[sub_base..] {
                span.0 += 1;
                span.1 += 1;
            }
        }
        return;
    }
    if first == b'+' {
        push_span(out, line_base, 0, len, TokenKind::String);
    } else if first == b'-' {
        push_span(out, line_base, 0, len, TokenKind::Deleted);
    }
}

// ---------------------------------------------------------------------------
// Terminal / Compiler / Search output
// ---------------------------------------------------------------------------

fn match_file_location(line: &str, start: usize) -> Option<(usize, usize)> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut has_path_hint = false;
    while i < len {
        let b = bytes[i];
        if b == b':' {
            break;
        }
        if b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'(' | b')' | b'[' | b']') {
            return None;
        }
        if b == b'/' || b == b'.' {
            has_path_hint = true;
        }
        i += 1;
    }
    if !has_path_hint || i == start || i + 1 >= len || bytes[i] != b':' {
        return None;
    }
    if i + 2 < len && bytes[i + 1] == b'/' && bytes[i + 2] == b'/' {
        return None;
    }
    let path_end = i;
    let mut j = i + 1;
    let line_digits_start = j;
    while j < len && bytes[j].is_ascii_digit() {
        j += 1;
    }
    if j == line_digits_start {
        return None;
    }
    if j < len && bytes[j] == b':' {
        let col_start = j + 1;
        let mut k = col_start;
        while k < len && bytes[k].is_ascii_digit() {
            k += 1;
        }
        if k > col_start {
            j = k;
        }
    }
    if j < len && bytes[j] != b':' && !bytes[j].is_ascii_whitespace() {
        return None;
    }
    Some((path_end, j))
}

fn scan_terminal_line(line: &str, state: &mut LexerState, out: &mut Vec<(u32, u32, TokenKind)>) {
    if line.starts_with("diff --git ") {
        state.in_diff = true;
        scan_diff_line(line, state, out);
        return;
    }
    if state.in_diff {
        if line.starts_with("@@ ")
            || line.starts_with("+++ ")
            || line.starts_with("--- ")
            || line.starts_with("index ")
            || line.starts_with('+')
            || line.starts_with('-')
            || line.starts_with(' ')
        {
            scan_diff_line(line, state, out);
            return;
        }
        state.in_diff = false;
        state.diff_lang = None;
    }

    let bytes = line.as_bytes();
    let len = bytes.len();
    let line_base = out.len();
    let mut i = 0usize;

    let trimmed_offset = bytes.iter().take_while(|&&b| b == b' ').count();
    if line[trimmed_offset..].starts_with("--> ") {
        let arrow_end = trimmed_offset + 3;
        push_span(
            out,
            line_base,
            trimmed_offset,
            arrow_end,
            TokenKind::Function,
        );
        i = arrow_end + 1;
        if let Some((path_end, loc_end)) = match_file_location(line, i) {
            push_span(out, line_base, i, path_end, TokenKind::Property);
            push_span(out, line_base, path_end, loc_end, TokenKind::Number);
            i = loc_end;
        }
    } else if let Some((path_end, loc_end)) = match_file_location(line, trimmed_offset) {
        let path = &line[trimmed_offset..path_end];
        push_span(
            out,
            line_base,
            trimmed_offset,
            path_end,
            TokenKind::Property,
        );
        push_span(out, line_base, path_end, loc_end, TokenKind::Number);
        // If this is a grep/rg match on a known source file (`src/foo.rs:42:pub fn ...`),
        // highlight the matched code in that file's programming language!
        let code_lang = if loc_end < len && bytes[loc_end] == b':' {
            Language::from_path(path)
                .filter(|&l| !matches!(l, Language::Diff | Language::Terminal | Language::Plain))
        } else {
            None
        };
        if let Some(code_lang) = code_lang {
            let rest = &line[loc_end + 1..];
            if !rest.is_empty() {
                let mut inner = LexerState::default();
                let sub_base = out.len();
                scan_line(rest, code_lang, &mut inner, out);
                for span in &mut out[sub_base..] {
                    span.0 += (loc_end + 1) as u32;
                    span.1 += (loc_end + 1) as u32;
                }
            }
            return;
        }
        i = loc_end;
    } else if let Some(gutter_end) = line_number_gutter_end(line) {
        push_span(out, line_base, 0, gutter_end, TokenKind::Comment);
        i = gutter_end;
    }

    while i < len {
        let b = bytes[i];
        if b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            push_span(out, line_base, i, len, TokenKind::Comment);
            break;
        }
        if matches!(b, b'"' | b'\'' | b'`')
            && (b != b'\'' || i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            let mut end = i + 1;
            let mut closed = false;
            while end < len {
                if b != b'`' && bytes[end] == b'\\' && end + 1 < len {
                    end = skip_escape(line, end);
                    continue;
                }
                if bytes[end] == b {
                    end += 1;
                    closed = true;
                    break;
                }
                end += next_char_step(line, end);
            }
            if closed {
                let end = line.floor_char_boundary(end.min(len));
                push_span(out, line_base, i, end, TokenKind::String);
                i = end;
                continue;
            }
        }
        if (line[i..].starts_with("https://") || line[i..].starts_with("http://"))
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            let mut end = i + 7;
            while end < len
                && !bytes[end].is_ascii_whitespace()
                && !matches!(bytes[end], b'"' | b'\'' | b')' | b'>' | b']' | b',')
            {
                end += 1;
            }
            push_span(out, line_base, i, end, TokenKind::Function);
            i = end;
            continue;
        }
        if b == b'-'
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
            && i + 1 < len
            && (bytes[i + 1].is_ascii_alphabetic()
                || (bytes[i + 1] == b'-' && i + 2 < len && bytes[i + 2].is_ascii_alphabetic()))
        {
            let mut end = i + 1;
            while end < len
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_'))
            {
                end += 1;
            }
            push_span(out, line_base, i, end, TokenKind::Tag);
            i = end;
            continue;
        }
        if b.is_ascii_digit()
            && (i == 0
                || (!bytes[i - 1].is_ascii_alphanumeric()
                    && !matches!(bytes[i - 1], b'_' | b'/')
                    && (bytes[i - 1] != b'-'
                        || i < 2
                        || (!bytes[i - 2].is_ascii_alphanumeric() && bytes[i - 2] != b'-'))))
        {
            let mut end = scan_number(bytes, i);
            let suffix = &line[end..];
            for unit in [
                "ms", "us", "ns", "KB", "MB", "GB", "KiB", "MiB", "GiB", "%", "s", "B",
            ] {
                if let Some(rest) = suffix.strip_prefix(unit)
                    && rest.as_bytes().first().is_none_or(|&c| {
                        !c.is_ascii_alphanumeric() && !matches!(c, b'_' | b'/' | b'-')
                    })
                {
                    end += unit.len();
                    break;
                }
            }
            if end == len
                || (!bytes[end].is_ascii_alphanumeric()
                    && !matches!(bytes[end], b'_' | b'/' | b'-'))
            {
                push_span(out, line_base, i, end, TokenKind::Number);
                i = end;
                continue;
            }
            // Part of a UUID, hash, or path token (e.g. `510cdd8a-a1ea-4792`):
            // skip the contiguous alphanumeric/underscore chunk so we don't
            // highlight embedded digits or hex letters.
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            continue;
        }
        if is_ident_start(b) {
            let mut end = i + 1;
            while end < len && is_ident_cont(bytes[end]) {
                end += 1;
            }
            let word = &line[i..end];
            let mut span_end = end;
            if word.eq_ignore_ascii_case("error") && end < len && bytes[end] == b'[' {
                span_end = line[end..]
                    .find(']')
                    .map_or(span_end, |close| end + close + 1);
            }
            let kind = match word {
                "error" | "ERROR" | "Error" | "ERR" | "FAILED" | "FAIL" | "failed" | "panic"
                | "panicked" | "Traceback" | "Exception" | "denied" | "blocked" | "fatal"
                | "FATAL" => Some(TokenKind::Deleted),
                "warning" | "WARNING" | "Warning" | "WARN" | "deprecated" => {
                    Some(TokenKind::Number)
                }
                "ok" | "OK" | "PASS" | "PASSED" | "passed" | "Finished" | "Done" | "Success"
                | "succeeded" => Some(TokenKind::String),
                "Compiling" | "Checking" | "Running" | "Testing" | "Building" | "Downloading"
                | "Updating" | "Fetching" | "INFO" => Some(TokenKind::Function),
                _ => None,
            };
            if let Some(kind) = kind {
                push_span(out, line_base, i, span_end, kind);
            }
            i = span_end;
            continue;
        }
        if b >= 0x80 {
            let ch = line[i..].chars().next().unwrap_or(' ');
            let step = ch.len_utf8();
            if matches!(ch, '✓' | '✔') {
                push_span(out, line_base, i, i + step, TokenKind::String);
            } else if matches!(ch, '✗' | '✘') {
                push_span(out, line_base, i, i + step, TokenKind::Deleted);
            }
            i += step;
            continue;
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_valid(doc: &CachedHighlight) {
        let text = doc.source.as_ref();
        assert_eq!(doc.line_ranges.len(), doc.line_span_ends.len());
        let mut prev_end = 0usize;
        for (i, &(ls, le)) in doc.line_ranges.iter().enumerate() {
            let line = &text[ls as usize..le as usize];
            let end_idx = doc.line_span_ends[i] as usize;
            assert!(end_idx >= prev_end && end_idx <= doc.spans.len());
            let mut cursor = 0usize;
            for &(s, e, _) in &doc.spans[prev_end..end_idx] {
                let (s, e) = (s as usize, e as usize);
                assert!(s < e && e <= line.len(), "bad span {s}..{e} in {line:?}");
                assert!(line.is_char_boundary(s) && line.is_char_boundary(e));
                assert!(s >= cursor, "overlapping span {s} < {cursor} in {line:?}");
                cursor = e;
            }
            prev_end = end_idx;
        }
    }

    #[test]
    fn rust_highlights_attributes_lifetimes_macros_types_and_nested_comments() {
        let src = "\
#[derive(Debug, Clone)]
pub fn borrow<'a>(items: &'a Vec<String>) -> Option<&'a str> {
    /* outer /* nested */ still comment */
    println!(\"count: {}\", items.len());
    let ch = '\\n';
    Some(items[0].as_str())
}";
        let doc = highlight_document(SharedString::from(src), Language::Rust, None, false);
        assert_valid(&doc);

        // Line 0: `#[derive(Debug, Clone)]` must be Attribute, NOT Comment!
        let l0 = doc.line_spans(0);
        assert_eq!(l0[0].2, TokenKind::Attribute);

        // Line 1: `'a` lifetime must be Tag, NOT unterminated String!
        let l1 = doc.line_spans(1);
        assert!(l1.iter().any(|&(_, _, k)| k == TokenKind::Tag));
        assert!(l1.iter().any(|&(_, _, k)| k == TokenKind::Type));
        assert!(!l1.iter().any(|&(_, _, k)| k == TokenKind::String));

        // Line 2: nested block comment stays Comment across the whole line.
        let l2 = doc.line_spans(2);
        assert_eq!(l2.len(), 1);
        assert_eq!(l2[0].2, TokenKind::Comment);

        // Line 3: `println!` macro is Attribute and `"count: {}"` is String.
        let l3 = doc.line_spans(3);
        assert!(l3.iter().any(|&(_, _, k)| k == TokenKind::Attribute));
        assert!(l3.iter().any(|&(_, _, k)| k == TokenKind::String));

        // Line 4: `'\\n'` char literal is String.
        let l4 = doc.line_spans(4);
        assert!(l4.iter().any(|&(_, _, k)| k == TokenKind::String));
    }

    #[test]
    fn diff_uses_target_file_language_for_code_lines() {
        let diff = "\
diff --git a/src/lib.rs b/src/lib.rs
@@ -1,2 +1,2 @@
-pub fn old() -> usize { 1 }
+pub fn new() -> usize { 2 }";
        let doc = highlight_document(SharedString::from(diff), Language::Diff, None, false);
        assert_valid(&doc);
        // Line 3 (`+pub fn new() -> usize { 2 }`) should have Rust Keyword + Type + Number spans!
        let added = doc.line_spans(3);
        assert!(added.iter().any(|&(_, _, k)| k == TokenKind::Keyword));
        assert!(added.iter().any(|&(_, _, k)| k == TokenKind::Type));
        assert!(added.iter().any(|&(_, _, k)| k == TokenKind::Number));
    }

    /// A backslash escape followed by a non-ASCII char used to advance the
    /// scanner by one *byte* instead of one char, leaving every later offset in
    /// the middle of a codepoint: `thread 'main' panicked at syntax.rs:
    /// start byte index 1312 is not a char boundary; it is inside '…'`.
    /// Truncated output (`…` markers) makes `\` + `…` easy to hit in practice.
    #[test]
    fn escape_before_multibyte_char_stays_on_char_boundaries() {
        let cases: &[(Language, &str)] = &[
            (Language::Rust, r#"let s = "\…";"#),
            (Language::Rust, r#"#[doc = "\λ"] struct S;"#),
            (Language::Rust, "let s = \"\\\u{a0}\";"),
            (Language::TypeScript, r#"const s = "\…";"#),
            (Language::TypeScript, r#"const s = `\λ`;"#),
            (Language::JavaScript, r#"let s = '\…';"#),
            (Language::Python, r#"s = "\π""#),
            (Language::Python, r#"s = """\…""""#),
            (Language::Go, r#"s := "\—""#),
            (Language::C, r#"char *s = "\…";"#),
            (Language::Cpp, r#"auto s = R"(\…)";"#),
            (Language::Java, r#"String s = "\…";"#),
            (Language::Swift, r#"let s = "\…""#),
            (Language::Kotlin, r#"val s = "\…""#),
            (Language::Shell, r#"echo "\…""#),
            (Language::Toml, r#"key = "\…""#),
            (Language::Yaml, r#"key: "\…""#),
            (Language::Json, r#"{"k": "\…"}"#),
            (Language::Sql, r#"SELECT '\…';"#),
            (Language::Html, r#"<a title="\…">x</a>"#),
            (Language::Css, r#"a::after { content: "\…"; }"#),
            (Language::Markdown, r#"see `\…` here"#),
            (Language::Terminal, r#"$ echo "\…""#),
            (Language::Diff, r#"+"\…""#),
            (Language::Diff, r#"+\#[doc = "\…"]"#),
        ];
        for &(lang, line) in cases {
            for strip_gutter in [false, true] {
                let doc = highlight_document(
                    SharedString::from(line.to_string()),
                    lang,
                    strip_gutter.then_some(Language::Rust),
                    strip_gutter,
                );
                assert_valid(&doc);
            }
            // Also drive the incremental single-line entry points.
            let mut state = LexerState::default();
            let mut raw = Vec::new();
            scan_line(line, lang, &mut state, &mut raw);
            for &(s, e, _) in &raw {
                let (s, e) = (s as usize, e as usize);
                assert!(
                    line.is_char_boundary(s) && line.is_char_boundary(e),
                    "{lang:?}: span {s}..{e} splits a codepoint in {line:?}"
                );
            }
        }
    }

    /// The scan must keep the whole escaped char inside the string span, and
    /// stop exactly at the closing quote rather than one byte into it.
    #[test]
    fn escaped_multibyte_char_keeps_string_span_whole() {
        let line = "let s = \"a\\…b\";";
        let mut state = LexerState::default();
        let mut raw = Vec::new();
        scan_line(line, Language::Rust, &mut state, &mut raw);
        let string_span = raw
            .iter()
            .find(|&&(s, _, _)| line[s as usize..].starts_with('"'))
            .copied()
            .expect("string literal span");
        let (s, e) = (string_span.0 as usize, string_span.1 as usize);
        assert_eq!(&line[s..e], "\"a\\…b\"");
    }

    /// `scan_line` is public and is fed empty lines by callers that do not
    /// pre-filter them; it must not index `bytes[0]`.
    #[test]
    fn empty_line_is_a_no_op_for_every_language() {
        let all = [
            Language::Rust,
            Language::TypeScript,
            Language::Python,
            Language::Go,
            Language::C,
            Language::Shell,
            Language::Toml,
            Language::Yaml,
            Language::Json,
            Language::Markdown,
            Language::Diff,
            Language::Terminal,
        ];
        for lang in all {
            let mut state = LexerState::default();
            let mut raw = Vec::new();
            scan_line("", lang, &mut state, &mut raw);
            assert!(raw.is_empty(), "{lang:?} emitted spans for an empty line");
        }
    }

    #[test]
    fn language_detection_maps_extensions_and_filenames() {
        assert_eq!(Language::from_path("src/main.rs"), Some(Language::Rust));
        assert_eq!(Language::from_path("Cargo.toml"), Some(Language::Toml));
        assert_eq!(
            Language::from_path("web/App.tsx"),
            Some(Language::TypeScript)
        );
        assert_eq!(
            Language::from_path("scripts/run.py"),
            Some(Language::Python)
        );
        assert_eq!(
            Language::from_path("cmd/server/main.go"),
            Some(Language::Go)
        );
        assert_eq!(
            Language::from_path("migrations/001.sql"),
            Some(Language::Sql)
        );
        assert_eq!(Language::from_fence("rust"), Some(Language::Rust));
        assert_eq!(Language::from_fence("ts"), Some(Language::TypeScript));
    }
}
