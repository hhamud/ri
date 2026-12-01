use std::cell::RefCell;
use std::collections::VecDeque;

use super::*;
use crate::syntax::{Language, LexerState, TokenKind, resolve_hsla, resolve_styles, scan_line};

/// Flat, theme-independent syntax-highlighted code block.
/// Zero `Vec<Vec<...>>`: line ranges and coalesced highlight spans live in
/// contiguous buffers so cache hits do zero lexing or keyword scanning.
pub(crate) struct CachedCodeBlock {
    lang: gpui::SharedString,
    body: gpui::SharedString,
    line_ranges: Vec<(u32, u32)>,
    spans: Vec<(u32, u32, TokenKind)>,
    line_span_ends: Vec<u32>,
}

pub(crate) enum CachedBlock {
    Text(gpui::SharedString),
    Code(CachedCodeBlock),
    Table {
        cols: usize,
        cells: Vec<gpui::SharedString>,
    },
    Heading {
        level: u8,
        text: gpui::SharedString,
    },
    ListItem {
        ordered: bool,
        text: gpui::SharedString,
    },
}

/// Owned, `Send + Sync` parsed Markdown + flat syntax spans.
/// Built inline on a UI cache miss or off-thread on Tokio's blocking pool,
/// then moved across the channel and wrapped in `Rc<CachedMarkdown>` on the UI
/// thread (avoiding per-frame atomic refcount / store-buffer flushes).
pub(crate) struct CachedMarkdown {
    source: gpui::SharedString,
    blocks: Vec<CachedBlock>,
    has_table: bool,
}

impl CachedMarkdown {
    pub(crate) fn has_table(&self) -> bool {
        self.has_table
    }

    #[cfg(test)]
    pub(in crate::views::chat) fn block_count(&self) -> usize {
        self.blocks.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MarkdownCacheKey {
    hash: u64,
    len: usize,
}

#[inline]
pub(crate) fn markdown_cache_key(content: &str) -> MarkdownCacheKey {
    // 64-bit FNV-1a: fast, zero-alloc, deterministic across threads.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in content.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    MarkdownCacheKey {
        hash,
        len: content.len(),
    }
}

/// Parse Markdown and pre-tokenize all code blocks into flat contiguous buffers.
/// Safe to execute on Tokio worker threads (`Send + Sync`).
pub(crate) fn parse_cached_markdown(source: gpui::SharedString) -> CachedMarkdown {
    let raw_blocks = md_blocks(source.as_ref());
    let mut blocks = Vec::with_capacity(raw_blocks.len());
    let mut has_table = false;
    for block in raw_blocks {
        match block {
            MdBlock::Code { lang, mut body } => {
                let trimmed_len = body.trim_end_matches(['\n', '\r']).len();
                body.truncate(trimmed_len);
                blocks.push(CachedBlock::Code(build_cached_code_block(lang, body)));
            }
            MdBlock::Table { cols, cells } => {
                has_table = true;
                blocks.push(CachedBlock::Table {
                    cols,
                    cells: cells.into_iter().map(gpui::SharedString::from).collect(),
                });
            }
            MdBlock::Heading { level, text } => {
                blocks.push(CachedBlock::Heading {
                    level,
                    text: text.into(),
                });
            }
            MdBlock::ListItem { ordered, text } => {
                blocks.push(CachedBlock::ListItem {
                    ordered,
                    text: text.into(),
                });
            }
            MdBlock::Text(mut text) => {
                let trimmed_len = text.trim_end_matches(['\n', '\r']).len();
                text.truncate(trimmed_len);
                blocks.push(CachedBlock::Text(text.into()));
            }
        }
    }
    CachedMarkdown {
        source,
        blocks,
        has_table,
    }
}

fn build_cached_code_block(lang: String, body: String) -> CachedCodeBlock {
    let line_count = body.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
    let mut line_ranges = Vec::with_capacity(line_count);
    let mut spans = Vec::with_capacity((body.len() / 8).clamp(8, 256));
    let mut line_span_ends = Vec::with_capacity(line_count);
    let resolved = Language::from_fence(&lang)
        .or_else(|| Language::from_path(&lang))
        .unwrap_or_else(|| infer_untagged_fence_language(&body));
    let mut state = LexerState {
        in_diff: resolved == Language::Diff,
        ..Default::default()
    };
    let mut offset = 0usize;
    for (idx, line) in body.split('\n').enumerate() {
        if idx > 0 {
            offset += 1;
        }
        let end = offset + line.len();
        line_ranges.push((offset as u32, end as u32));
        if resolved != Language::Plain && !line.is_empty() {
            scan_line(line, resolved, &mut state, &mut spans);
        }
        line_span_ends.push(spans.len() as u32);
        offset = end;
    }
    CachedCodeBlock {
        lang: lang.into(),
        body: body.into(),
        line_ranges,
        spans,
        line_span_ends,
    }
}

const MD_CACHE_CAPACITY: usize = 128;

struct MarkdownCache {
    entries: VecDeque<(MarkdownCacheKey, Rc<CachedMarkdown>)>,
    /// Dedicated 1-slot cache for the active streaming message so token deltas
    /// never evict finalized history rows, while hover/spinner frames hit cache.
    streaming_slot: Option<(MarkdownCacheKey, Rc<CachedMarkdown>)>,
}

impl MarkdownCache {
    const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            streaming_slot: None,
        }
    }

    fn get(&mut self, key: MarkdownCacheKey, content: &str) -> Option<Rc<CachedMarkdown>> {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|(k, entry)| *k == key && entry.source.as_ref() == content)
        {
            if pos + 1 < self.entries.len()
                && let Some(item) = self.entries.remove(pos)
            {
                let rc = Rc::clone(&item.1);
                self.entries.push_back(item);
                return Some(rc);
            }
            return self.entries.get(pos).map(|(_, rc)| Rc::clone(rc));
        }
        None
    }

    fn insert(&mut self, key: MarkdownCacheKey, parsed: CachedMarkdown) -> Rc<CachedMarkdown> {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|(k, entry)| *k == key && entry.source == parsed.source)
        {
            return Rc::clone(&self.entries[pos].1);
        }
        if self.entries.len() >= MD_CACHE_CAPACITY {
            self.entries.pop_front();
        }
        let rc = Rc::new(parsed);
        self.entries.push_back((key, Rc::clone(&rc)));
        rc
    }
}

thread_local! {
    static MD_CACHE: RefCell<MarkdownCache> = const { RefCell::new(MarkdownCache::new()) };
}

/// Returns `true` if the UI-thread cache already holds `content`.
pub(crate) fn is_markdown_cached(content: &str) -> bool {
    let key = markdown_cache_key(content);
    MD_CACHE.with(|cell| {
        cell.borrow()
            .entries
            .iter()
            .any(|(k, entry)| *k == key && entry.source.as_ref() == content)
    })
}

/// Insert a `CachedMarkdown` produced off-thread into the UI-thread `Rc` cache.
pub(crate) fn insert_cached_markdown(key: MarkdownCacheKey, parsed: CachedMarkdown) {
    MD_CACHE.with(|cell| {
        cell.borrow_mut().insert(key, parsed);
    });
}

/// Look up or build the `Rc<CachedMarkdown>` for `content` on the UI thread.
pub(in crate::views::chat) fn cached_markdown(
    content: &str,
    streaming: bool,
) -> Rc<CachedMarkdown> {
    let key = markdown_cache_key(content);
    MD_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if streaming {
            if let Some((cached_key, cached)) = cache.streaming_slot.as_ref()
                && *cached_key == key
                && cached.source.as_ref() == content
            {
                return Rc::clone(cached);
            }
            let rc = Rc::new(parse_cached_markdown(gpui::SharedString::from(
                content.to_string(),
            )));
            cache.streaming_slot = Some((key, Rc::clone(&rc)));
            return rc;
        }
        if let Some(hit) = cache.get(key, content) {
            return hit;
        }
        let parsed = parse_cached_markdown(gpui::SharedString::from(content.to_string()));
        cache.insert(key, parsed)
    })
}

#[allow(clippy::too_many_arguments)]
pub(in crate::views::chat) fn markdown_block_cached(
    theme: Theme,
    cached: &CachedMarkdown,
    message_id: String,
    user: bool,
    prose: Option<ProseHost>,
    copy: Option<CopyCodeHandler>,
    copied: Option<String>,
) -> impl IntoElement + use<> {
    let syntax = SyntaxPalette::for_theme(&theme);
    let body = theme.foreground;
    let (size, leading) = if user {
        (px(14.), relative(1.5))
    } else {
        (px(14.), relative(1.65))
    };
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(10.))
        .children({
            let prose = prose.clone();
            cached
                .blocks
                .iter()
                .enumerate()
                .scan(0usize, move |ordinal, (index, block)| {
                    let prose = prose.clone();
                    let copy = copy.clone();
                    let copied = copied.clone();
                    let block_id = format!("{message_id}-md-{index}");
                    let number = if matches!(block, CachedBlock::ListItem { ordered: true, .. }) {
                        *ordinal += 1;
                        Some(*ordinal)
                    } else {
                        *ordinal = 0;
                        None
                    };
                    Some(match block {
                        CachedBlock::Code(code) => {
                            let flashed = copied.as_deref() == Some(block_id.as_str());
                            cached_code_block(
                                theme,
                                syntax,
                                block_id,
                                code,
                                prose.clone(),
                                copy.clone(),
                                flashed,
                            )
                            .into_any_element()
                        }
                        CachedBlock::Table { cols, cells } => {
                            cached_table_block(theme, body, block_id, *cols, cells, prose.clone())
                                .into_any_element()
                        }
                        CachedBlock::Heading { level, text } => div()
                            .font_family(FONT_SANS)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(if *level <= 2 { 17. } else { 15. }))
                            .line_height(relative(1.35))
                            .text_color(body)
                            .child(super::drawn_text(&prose, block_id, text.clone()))
                            .into_any_element(),
                        CachedBlock::ListItem { text, .. } => div()
                            .flex()
                            .items_start()
                            .gap(px(8.))
                            .mt(px(-6.))
                            .pl(px(8.))
                            .font_family(FONT_SANS)
                            .text_size(size)
                            .line_height(leading)
                            .text_color(body)
                            .child(
                                div()
                                    .w(px(18.))
                                    .flex_shrink_0()
                                    .text_color(theme.muted_foreground)
                                    .child(
                                        number.map_or_else(|| "•".to_string(), |n| format!("{n}.")),
                                    ),
                            )
                            .child(div().min_w_0().child(super::drawn_text(
                                &prose,
                                format!("{block_id}-item"),
                                text.clone(),
                            )))
                            .into_any_element(),
                        CachedBlock::Text(text) => div()
                            .font_family(FONT_SANS)
                            .text_color(body)
                            .text_size(size)
                            .line_height(leading)
                            .child(super::drawn_text(&prose, block_id, text.clone()))
                            .into_any_element(),
                    })
                })
        })
}

fn cached_table_block(
    theme: Theme,
    fg: gpui::Rgba,
    block_id: String,
    cols: usize,
    cells: &[gpui::SharedString],
    prose: Option<ProseHost>,
) -> impl IntoElement {
    let n_rows = cells.len().checked_div(cols).unwrap_or(0);
    if cols == 0 || n_rows == 0 {
        return div().id(block_id).into_any_element();
    }
    // Tables with up to 4 columns fit naturally inside the reading column when
    // cells wrap proportionally; wider tables keep horizontal scrolling.
    if cols <= 4 {
        let mut weights = vec![10.0_f32; cols];
        for (idx, cell) in cells.iter().enumerate() {
            let j = idx % cols;
            let len = cell.chars().count().clamp(10, 48) as f32;
            if len > weights[j] {
                weights[j] = len;
            }
        }
        let total: f32 = weights.iter().sum();
        let fracs: Vec<f32> = weights.into_iter().map(|w| w / total).collect();

        return div()
            .id(block_id.clone())
            .w_full()
            .min_w_0()
            .child(
                div()
                    .id(format!("{block_id}-grid"))
                    .w_full()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .children((0..n_rows).map(|i| {
                        let row_cells = &cells[i * cols..(i + 1) * cols];
                        let block_id = block_id.clone();
                        let prose = prose.clone();
                        let fracs = fracs.clone();
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_stretch()
                            .when(i + 1 != n_rows, |row| {
                                row.border_b_1().border_color(theme.border)
                            })
                            .bg(if i == 0 { theme.muted } else { theme.card })
                            .children(row_cells.iter().enumerate().map(move |(j, cell)| {
                                let cell_id = format!("{block_id}-td-{i}-{j}");
                                div()
                                    .id(cell_id.clone())
                                    .w(gpui::relative(fracs[j]))
                                    .min_w_0()
                                    .px_2()
                                    .py(px(5.))
                                    .when(j + 1 != cols, |cell| {
                                        cell.border_r_1().border_color(theme.border)
                                    })
                                    .when(i == 0, |cell| cell.font_weight(FontWeight::SEMIBOLD))
                                    .font_family(FONT_SANS)
                                    .text_size(px(13.))
                                    .line_height(px(18.))
                                    .text_color(fg)
                                    .child(super::drawn_text(&prose, cell_id, cell.clone()))
                            }))
                    })),
            )
            .into_any_element();
    }

    div()
        .id(block_id.clone())
        .w_full()
        .min_w_0()
        .overflow_x_scroll()
        .child(
            div()
                .id(format!("{block_id}-grid"))
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .grid()
                .grid_cols_max_content(cols as u16)
                .children(cells.iter().enumerate().map(move |(idx, cell)| {
                    let i = idx / cols;
                    let j = idx % cols;
                    let cell_id = format!("{block_id}-td-{i}-{j}");
                    div()
                        .id(cell_id.clone())
                        .px_2()
                        .py_1()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .when(i + 1 != n_rows, |cell| {
                            cell.border_b_1().border_color(theme.border)
                        })
                        .when(j + 1 != cols, |cell| {
                            cell.border_r_1().border_color(theme.border)
                        })
                        .when(i == 0, |cell| cell.font_weight(FontWeight::SEMIBOLD))
                        .bg(if i == 0 { theme.muted } else { theme.card })
                        .font_family(FONT_SANS)
                        .text_size(px(13.))
                        .text_color(fg)
                        .child(super::drawn_text(&prose, cell_id, cell.clone()))
                })),
        )
        .into_any_element()
}

/// A block shorter than this keeps its numbers to itself: a gutter costs a
/// column of the reading width, and five lines do not repay it.
const CODE_GUTTER_MIN_LINES: usize = 6;

#[allow(clippy::too_many_arguments)]
fn cached_code_block(
    theme: Theme,
    palette: SyntaxPalette,
    block_id: String,
    code: &CachedCodeBlock,
    prose: Option<ProseHost>,
    copy: Option<CopyCodeHandler>,
    copied: bool,
) -> impl IntoElement {
    let body_str = code.body.as_ref();
    let line_count = code.line_ranges.len();
    let gutter = line_count >= CODE_GUTTER_MIN_LINES;
    let header = code_header(
        theme,
        &block_id,
        code.lang.as_ref(),
        line_count,
        body_str,
        copy,
        copied,
    );
    div().w_full().min_w_0().flex().child(
        div()
            .id(block_id.clone())
            .max_w_full()
            .min_w_0()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.code_wash)
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .id(format!("{block_id}-scroll"))
                    .w_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .child(match prose {
                        Some(host) => {
                            let block = code.body.clone();
                            let code_id: gpui::SharedString = format!("{block_id}-code").into();
                            let mut rows = Vec::with_capacity(line_count);
                            for (index, &(l_start, l_end)) in code.line_ranges.iter().enumerate() {
                                let l_start = l_start as usize;
                                let l_end = l_end as usize;
                                let line = &body_str[l_start..l_end];
                                let span_start = if index == 0 {
                                    0
                                } else {
                                    code.line_span_ends[index - 1] as usize
                                };
                                let span_end = code.line_span_ends[index] as usize;
                                let line_spans = &code.spans[span_start..span_end];
                                let spans = resolve_hsla(line_spans, palette);
                                let line_el = selectable_line(
                                    code_id.clone(),
                                    block.clone(),
                                    l_start,
                                    line.to_string(),
                                    host.clone(),
                                );
                                let line_el = if spans.is_empty() {
                                    line_el
                                } else {
                                    line_el.color_spans(spans)
                                };
                                rows.push(
                                    div()
                                        .min_h(px(20.))
                                        .flex()
                                        .child(code_gutter(theme, index + 1, gutter))
                                        .child(line_el),
                                );
                            }
                            div()
                                .w_full()
                                .min_w_0()
                                .p_2()
                                .font_family(FONT_MONO)
                                .text_size(px(13.))
                                .line_height(px(20.))
                                .text_color(palette.punctuation)
                                .whitespace_nowrap()
                                .flex()
                                .flex_col()
                                .children(rows)
                                .into_any_element()
                        }
                        None => div()
                            .w_full()
                            .min_w_0()
                            .p_2()
                            .font_family(FONT_MONO)
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .text_color(palette.punctuation)
                            .flex()
                            .flex_col()
                            .children(code.line_ranges.iter().enumerate().map(
                                |(index, &(l_start, l_end))| {
                                    let line = &body_str[l_start as usize..l_end as usize];
                                    let span_start = if index == 0 {
                                        0
                                    } else {
                                        code.line_span_ends[index - 1] as usize
                                    };
                                    let span_end = code.line_span_ends[index] as usize;
                                    let line_spans = &code.spans[span_start..span_end];
                                    let content: AnyElement = if line_spans.is_empty() {
                                        line.to_string().into_any_element()
                                    } else {
                                        gpui::StyledText::new(line.to_string())
                                            .with_highlights(resolve_styles(line_spans, palette))
                                            .into_any_element()
                                    };
                                    div()
                                        .flex()
                                        .flex_nowrap()
                                        .child(code_gutter(theme, index + 1, gutter))
                                        .child(div().whitespace_nowrap().child(content))
                                        .when(line.is_empty(), |el| el.h(px(16.)))
                                },
                            ))
                            .into_any_element(),
                    }),
            ),
    )
}

/// The number column. It is drawn beside the selectable text, never inside it,
/// so a drag or a copy across lines never picks up a line number.
fn code_gutter(theme: Theme, number: usize, gutter: bool) -> AnyElement {
    if !gutter {
        return gpui::Empty.into_any_element();
    }
    div()
        .w(px(26.))
        .flex_shrink_0()
        .flex()
        .justify_end()
        .pr(px(10.))
        .text_color(theme.faint)
        .child(format!("{number}"))
        .into_any_element()
}

/// Language and line count on the left, Copy on the right.
fn code_header(
    theme: Theme,
    block_id: &str,
    lang: &str,
    line_count: usize,
    body: &str,
    copy: Option<CopyCodeHandler>,
    copied: bool,
) -> AnyElement {
    let language = match lang.trim() {
        "" => "code".to_string(),
        named => named.to_string(),
    };
    let count = format!(
        "{line_count} {}",
        if line_count == 1 { "line" } else { "lines" }
    );
    let row = div()
        .id(format!("{block_id}-head"))
        .flex()
        .items_center()
        .gap(px(6.))
        .px_2()
        .py_1()
        .border_b_1()
        .border_color(theme.border)
        .font_family(FONT_MONO)
        .text_xs()
        .child(div().text_color(theme.muted_foreground).child(language))
        .child(div().text_color(theme.faint).child("·"))
        .child(div().text_color(theme.faint).child(count));
    let Some(handler) = copy else {
        return row.into_any_element();
    };
    let text = body.to_string();
    let block = block_id.to_string();
    row.child(
        div()
            .id(format!("{block_id}-copy"))
            .ml_auto()
            .role(Role::Button)
            .aria_label("Copy code")
            .focusable()
            .px(px(6.))
            .py(px(2.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(if copied {
                theme.success
            } else {
                theme.muted_foreground
            })
            .hover(|style| style.bg(theme.secondary).text_color(theme.foreground))
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                handler(block.clone(), text.clone(), event, window, cx);
            })
            .child(if copied { "Copied" } else { "Copy" }),
    )
    .into_any_element()
}

fn infer_untagged_fence_language(body: &str) -> Language {
    let trimmed = body.trim_start();
    if trimmed.is_empty() {
        return Language::Plain;
    }
    if trimmed.starts_with("diff --git ")
        || (trimmed.starts_with("--- ") && body.contains("\n+++ "))
    {
        return Language::Diff;
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return Language::Json;
    }
    if trimmed.starts_with("#!/") || trimmed.starts_with("$ ") {
        return Language::Shell;
    }
    if trimmed.starts_with("<!DOCTYPE")
        || trimmed.starts_with("<html")
        || trimmed.starts_with("<svg")
    {
        return Language::Html;
    }
    let sample = &body[..body.floor_char_boundary(body.len().min(512))];
    if sample.contains("fn ") || sample.contains("impl ") || sample.contains("pub struct ") {
        return Language::Rust;
    }
    if sample.contains("def ") && sample.contains(':') {
        return Language::Python;
    }
    if sample.contains("SELECT ") || sample.contains("CREATE TABLE ") {
        return Language::Sql;
    }
    if sample.contains("function ") || sample.contains("const ") || sample.contains("interface ") {
        return Language::TypeScript;
    }
    Language::Plain
}

#[cfg(test)]
fn fill_line_gaps<C: Copy + PartialEq>(
    len: usize,
    raw: &[(u32, u32, TokenKind)],
    fallback: C,
    resolve: impl Fn(TokenKind) -> C,
) -> Vec<(Range<usize>, C)> {
    let mut out: Vec<(Range<usize>, C)> = Vec::with_capacity(raw.len() * 2 + 1);
    let mut push = |start: usize, end: usize, color: C| {
        if start >= end {
            return;
        }
        if let Some(last) = out.last_mut()
            && last.1 == color
            && last.0.end == start
        {
            last.0.end = end;
            return;
        }
        out.push((start..end, color));
    };
    let mut cursor = 0usize;
    for &(s, e, kind) in raw {
        let s = s as usize;
        let e = e as usize;
        if s > cursor {
            push(cursor, s, fallback);
        }
        push(s, e, resolve(kind));
        cursor = e;
    }
    if cursor < len {
        push(cursor, len, fallback);
    }
    out
}

/// Span-native line highlighter for `SelectableText` (used by unit tests and
/// perf benchmarks). Covers every byte of `src` without gaps.
#[cfg(test)]
pub(in crate::views::chat) fn highlight_line_spans(
    src: &str,
    lang: &str,
    palette: SyntaxPalette,
) -> Vec<(Range<usize>, Hsla)> {
    if src.is_empty() {
        return Vec::new();
    }
    let resolved = Language::from_fence(lang).unwrap_or(Language::Rust);
    let mut state = LexerState {
        in_diff: resolved == Language::Diff,
        ..Default::default()
    };
    let mut raw = Vec::with_capacity((src.len() / 8).clamp(4, 32));
    scan_line(src, resolved, &mut state, &mut raw);
    fill_line_gaps(src.len(), &raw, palette.punctuation.into(), |kind| {
        kind.resolve(palette).into()
    })
}

#[cfg(test)]
pub(in crate::views::chat) fn highlight_code(
    src: &str,
    palette: SyntaxPalette,
) -> Vec<(String, gpui::Rgba)> {
    let mut state = LexerState::default();
    let mut out = Vec::with_capacity((src.len() / 8).clamp(4, 64));
    let mut raw = Vec::with_capacity(32);
    for (idx, line) in src.split('\n').enumerate() {
        if idx > 0 {
            out.push(("\n".to_string(), palette.punctuation));
        }
        raw.clear();
        scan_line(line, Language::Rust, &mut state, &mut raw);
        for (range, color) in fill_line_gaps(line.len(), &raw, palette.punctuation, |k| {
            k.resolve(palette)
        }) {
            out.push((line[range].to_string(), color));
        }
    }
    if out.is_empty() {
        return vec![(src.to_string(), palette.punctuation)];
    }
    out
}
