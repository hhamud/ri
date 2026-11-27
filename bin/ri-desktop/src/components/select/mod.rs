//! Mouse selection for transcript text.
//!
//! Virtualized rows are rebuilt every frame, so the active range lives on one
//! [`ProseSelection`] entity instead of on the row. A block may be several
//! elements (one per explicit line) that share an id and a source string.
//! Each element paints only its slice. Copy reads the stored string.

use std::ops::Range;
use std::rc::Rc;

use gpui::{App, Entity, HighlightStyle, Hsla, SharedString, StyledText};

mod element;

/// One drag on a transcript block. `text` is the whole block, not one line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProseRange {
    pub id: SharedString,
    pub text: SharedString,
    pub anchor: usize,
    pub head: usize,
}

impl ProseRange {
    pub fn ordered(&self) -> Range<usize> {
        if self.anchor <= self.head {
            self.anchor..self.head
        } else {
            self.head..self.anchor
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProseSelection {
    active: Option<ProseRange>,
    selecting: bool,
}

impl ProseSelection {
    pub fn begin(
        &mut self,
        id: impl Into<SharedString>,
        text: impl Into<SharedString>,
        index: usize,
    ) {
        let text = text.into();
        let index = floor_boundary(&text, index);
        self.selecting = true;
        self.active = Some(ProseRange {
            id: id.into(),
            text,
            anchor: index,
            head: index,
        });
    }

    /// Shift-click keeps the anchor when the block is unchanged.
    pub fn shift_to(
        &mut self,
        id: impl Into<SharedString>,
        text: impl Into<SharedString>,
        index: usize,
    ) {
        let id = id.into();
        let text = text.into();
        let same = self
            .active
            .as_ref()
            .is_some_and(|active| active.id == id && active.text == text);
        if !same {
            self.begin(id, text, index);
            return;
        }
        self.selecting = true;
        let index = floor_boundary(&text, index);
        if let Some(active) = self.active.as_mut() {
            active.head = index;
        }
    }

    pub fn select_word(
        &mut self,
        id: impl Into<SharedString>,
        text: impl Into<SharedString>,
        index: usize,
    ) {
        let text = text.into();
        let range = word_bounds(&text, index);
        self.selecting = true;
        self.active = Some(ProseRange {
            id: id.into(),
            text,
            anchor: range.start,
            head: range.end,
        });
    }

    pub fn select_all(&mut self, id: impl Into<SharedString>, text: impl Into<SharedString>) {
        let text = text.into();
        let end = text.len();
        self.selecting = true;
        self.active = Some(ProseRange {
            id: id.into(),
            text,
            anchor: 0,
            head: end,
        });
    }

    /// Move the head. Returns whether the painted range changed.
    pub fn extend(&mut self, id: &str, index: usize) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        if !self.selecting || active.id.as_ref() != id {
            return false;
        }
        let index = floor_boundary(&active.text, index);
        if active.head == index {
            return false;
        }
        active.head = index;
        true
    }

    pub fn finish(&mut self) {
        self.selecting = false;
    }

    pub fn clear(&mut self) {
        self.active = None;
        self.selecting = false;
    }

    pub fn is_selecting(&self, id: &str) -> bool {
        self.selecting
            && self
                .active
                .as_ref()
                .is_some_and(|active| active.id.as_ref() == id)
    }

    pub fn selected_text(&self) -> Option<String> {
        let active = self.active.as_ref()?;
        let range = active.ordered();
        if range.is_empty() {
            return None;
        }
        Some(active.text[range].to_string())
    }

    /// Highlight inside one painted line of `block`.
    pub fn local_range(
        &self,
        id: &str,
        block: &str,
        origin: usize,
        len: usize,
    ) -> Option<Range<usize>> {
        let active = self.active.as_ref()?;
        if active.id.as_ref() != id || active.text.as_ref() != block {
            return None;
        }
        let range = active.ordered();
        let start = range.start.max(origin);
        let end = range.end.min(origin + len);
        if start >= end {
            return None;
        }
        Some((start - origin)..(end - origin))
    }
}

/// The transcript element and the callback that collapses a composer selection
/// so Cmd-C copies the span the pointer just marked.
#[derive(Clone)]
pub struct ProseHost {
    pub selection: Entity<ProseSelection>,
    pub on_begin: Rc<dyn Fn(&mut App)>,
}

/// Same wash the composer uses for a dragged range.
pub fn selection_wash() -> Hsla {
    gpui::rgba(0x6e56cf40).into()
}

pub fn floor_boundary(text: &str, index: usize) -> usize {
    let index = index.min(text.len());
    if text.is_char_boundary(index) {
        index
    } else {
        text.floor_char_boundary(index)
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

pub fn word_bounds(text: &str, index: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let mut index = floor_boundary(text, index);
    if index == text.len() {
        index = floor_boundary(text, index.saturating_sub(1));
    }
    let Some(ch) = text[index..].chars().next() else {
        return index..index;
    };
    if !is_word_char(ch) {
        return index..index + ch.len_utf8();
    }
    let mut start = index;
    while start > 0 {
        let prev_at = floor_boundary(text, start - 1);
        let Some(prev) = text[prev_at..].chars().next() else {
            break;
        };
        if !is_word_char(prev) {
            break;
        }
        start = prev_at;
    }
    let mut end = index;
    while end < text.len() {
        let Some(ch) = text[end..].chars().next() else {
            break;
        };
        if !is_word_char(ch) {
            break;
        }
        end += ch.len_utf8();
    }
    start..end
}

/// Split color spans and the selection into non-overlapping highlight runs.
/// Gaps keep the parent text style. Spans are local to the painted line.
pub fn selection_runs(
    len: usize,
    spans: &[(Range<usize>, Hsla)],
    selected: Option<Range<usize>>,
    selection_bg: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if len == 0 {
        return Vec::new();
    }
    let selected = selected
        .filter(|range| range.start < range.end && range.start < len)
        .map(|range| range.start..range.end.min(len));
    if spans.is_empty() && selected.is_none() {
        return Vec::new();
    }
    let sorted_disjoint = spans.windows(2).all(|w| w[0].0.end <= w[1].0.start);
    if sorted_disjoint {
        match selected {
            None => {
                let mut out = Vec::with_capacity(spans.len());
                for (range, color) in spans {
                    let start = range.start;
                    let end = range.end.min(len);
                    if start < end {
                        out.push((
                            start..end,
                            HighlightStyle {
                                color: Some(*color),
                                ..Default::default()
                            },
                        ));
                    }
                }
                return out;
            }
            Some(sel) => {
                let mut out = Vec::with_capacity(spans.len() + 3);
                let mut pos = 0usize;
                for (range, color) in spans {
                    let s = range.start;
                    let e = range.end.min(len);
                    if s >= e {
                        continue;
                    }
                    // Uncolored gap before this span that overlaps selection.
                    if pos < s {
                        let gs = pos.max(sel.start);
                        let ge = s.min(sel.end);
                        if gs < ge {
                            out.push((
                                gs..ge,
                                HighlightStyle {
                                    background_color: Some(selection_bg),
                                    ..Default::default()
                                },
                            ));
                        }
                    }
                    // Before selection.
                    let before_end = e.min(sel.start);
                    if s < before_end {
                        out.push((
                            s..before_end,
                            HighlightStyle {
                                color: Some(*color),
                                ..Default::default()
                            },
                        ));
                    }
                    // Overlapping selection.
                    let mid_start = s.max(sel.start);
                    let mid_end = e.min(sel.end);
                    if mid_start < mid_end {
                        out.push((
                            mid_start..mid_end,
                            HighlightStyle {
                                color: Some(*color),
                                background_color: Some(selection_bg),
                                ..Default::default()
                            },
                        ));
                    }
                    // After selection.
                    let after_start = s.max(sel.end);
                    if after_start < e {
                        out.push((
                            after_start..e,
                            HighlightStyle {
                                color: Some(*color),
                                ..Default::default()
                            },
                        ));
                    }
                    pos = e;
                }
                if pos < len {
                    let gs = pos.max(sel.start);
                    let ge = len.min(sel.end);
                    if gs < ge {
                        out.push((
                            gs..ge,
                            HighlightStyle {
                                background_color: Some(selection_bg),
                                ..Default::default()
                            },
                        ));
                    }
                }
                return out;
            }
        }
    }

    // Fallback for unsorted or overlapping spans.
    let mut cuts = Vec::with_capacity(spans.len() * 2 + 4);
    cuts.push(0);
    cuts.push(len);
    for (range, _) in spans {
        if range.start < range.end && range.start < len {
            cuts.push(range.start.min(len));
            cuts.push(range.end.min(len));
        }
    }
    if let Some(range) = &selected {
        cuts.push(range.start);
        cuts.push(range.end);
    }
    cuts.sort_unstable();
    cuts.dedup();

    let mut out = Vec::with_capacity(cuts.len());
    for pair in cuts.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        let color = spans
            .iter()
            .find(|(range, _)| range.start <= start && end <= range.end)
            .map(|(_, color)| *color);
        let sel = selected
            .as_ref()
            .is_some_and(|range| range.start <= start && end <= range.end);
        if color.is_none() && !sel {
            continue;
        }
        out.push((
            start..end,
            HighlightStyle {
                color,
                background_color: sel.then_some(selection_bg),
                ..Default::default()
            },
        ));
    }
    out
}

pub fn selectable_text(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    host: ProseHost,
) -> SelectableText {
    let text = text.into();
    SelectableText {
        id: id.into(),
        source: text.clone(),
        block: text,
        origin: 0,
        spans: Vec::new(),
        host,
        styled: StyledText::new(""),
    }
}

/// One explicit line slice of a shared multiline block. Avoids cloning `block`
/// into `source` only to overwrite it with `.line_at(...)`.
pub fn selectable_line(
    id: impl Into<SharedString>,
    block: SharedString,
    origin: usize,
    line: impl Into<SharedString>,
    host: ProseHost,
) -> SelectableText {
    SelectableText {
        id: id.into(),
        source: line.into(),
        block,
        origin,
        spans: Vec::new(),
        host,
        styled: StyledText::new(""),
    }
}

pub struct SelectableText {
    id: SharedString,
    /// Glyphs this element paints. A line slice, or the whole block.
    source: SharedString,
    /// Whole block. Stored on mouse-down so sibling lines share one range.
    block: SharedString,
    origin: usize,
    spans: Vec<(Range<usize>, Hsla)>,
    host: ProseHost,
    styled: StyledText,
}

impl SelectableText {
    /// Paint `line` as the slice of the block that starts at `origin`.
    pub fn line_at(mut self, origin: usize, line: impl Into<SharedString>) -> Self {
        self.origin = origin;
        self.source = line.into();
        self
    }

    pub fn color_spans(mut self, spans: Vec<(Range<usize>, Hsla)>) -> Self {
        self.spans = spans;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prose_drag_keeps_a_reversed_span() {
        let mut sel = ProseSelection::default();
        sel.begin("prompt", "hello", 4);
        assert!(sel.extend("prompt", 1));
        assert_eq!(sel.selected_text().as_deref(), Some("ell"));
        assert!(!sel.extend("other", 0));
        assert_eq!(sel.selected_text().as_deref(), Some("ell"));
    }

    #[test]
    fn prose_click_is_not_a_copy() {
        let mut sel = ProseSelection::default();
        sel.begin("prompt", "hello", 2);
        assert_eq!(sel.selected_text(), None);
    }

    #[test]
    fn prose_range_crosses_lines() {
        let mut sel = ProseSelection::default();
        sel.begin("code", "ab\ncd", 1);
        sel.extend("code", 4);
        assert_eq!(sel.selected_text().as_deref(), Some("b\nc"));
        assert_eq!(sel.local_range("code", "ab\ncd", 0, 2), Some(1..2));
        assert_eq!(sel.local_range("code", "ab\ncd", 3, 2), Some(0..1));
    }

    #[test]
    fn prose_word_bounds_stop_at_punctuation() {
        assert_eq!(word_bounds("hello, world", 1), 0..5);
        assert_eq!(word_bounds("hello, world", 7), 7..12);
        assert_eq!(word_bounds("héllo", 0), 0.."héllo".len());
        assert_eq!(word_bounds("a-b", 1), 1..2);
    }

    #[test]
    fn prose_runs_split_a_colored_span() {
        let color = gpui::rgb(0x112233).into();
        let wash = selection_wash();
        let runs = selection_runs(5, &[(0..5, color)], Some(2..4), wash);
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].0, 0..2);
        assert!(runs[0].1.background_color.is_none());
        assert_eq!(runs[1].0, 2..4);
        assert_eq!(runs[1].1.background_color, Some(wash));
        assert_eq!(runs[1].1.color, Some(color));
        assert_eq!(runs[2].0, 4..5);
        assert!(runs[2].1.background_color.is_none());

        // Selection spanning across a gap between two disjoint colored spans.
        let c2 = gpui::rgb(0x445566).into();
        let runs = selection_runs(6, &[(0..2, color), (4..6, c2)], Some(1..5), wash);
        assert_eq!(runs.len(), 5);
        assert_eq!(runs[0].0, 0..1);
        assert_eq!(runs[0].1.color, Some(color));
        assert!(runs[0].1.background_color.is_none());
        assert_eq!(runs[1].0, 1..2);
        assert_eq!(runs[1].1.color, Some(color));
        assert_eq!(runs[1].1.background_color, Some(wash));
        assert_eq!(runs[2].0, 2..4);
        assert_eq!(runs[2].1.color, None);
        assert_eq!(runs[2].1.background_color, Some(wash));
        assert_eq!(runs[3].0, 4..5);
        assert_eq!(runs[3].1.color, Some(c2));
        assert_eq!(runs[3].1.background_color, Some(wash));
        assert_eq!(runs[4].0, 5..6);
        assert_eq!(runs[4].1.color, Some(c2));
        assert!(runs[4].1.background_color.is_none());

        // No selection fast-path preserves spans directly.
        let runs = selection_runs(6, &[(0..2, color), (4..6, c2)], None, wash);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].0, 0..2);
        assert_eq!(runs[1].0, 4..6);
    }

    #[test]
    fn prose_shift_keeps_the_anchor() {
        let mut sel = ProseSelection::default();
        sel.begin("p", "abcdef", 1);
        sel.shift_to("p", "abcdef", 4);
        assert_eq!(sel.selected_text().as_deref(), Some("bcd"));
        sel.finish();
        assert!(!sel.is_selecting("p"));
        assert_eq!(sel.selected_text().as_deref(), Some("bcd"));
    }
}
