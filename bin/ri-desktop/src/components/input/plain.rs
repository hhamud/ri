use super::*;

/// Minimum plain-composer height. Matches the single-line pill field.
pub(crate) const PLAIN_MIN_H: f32 = 48.;
/// Cap so a long draft scrolls inside the composer instead of eating the transcript.
pub(crate) const PLAIN_MAX_H: f32 = 140.;

pub(crate) fn plain_box_height(content_h: Pixels) -> Pixels {
    let h = f32::from(content_h);
    px(h.clamp(PLAIN_MIN_H, PLAIN_MAX_H))
}

pub(crate) fn clamp_px(value: Pixels, lo: Pixels, hi: Pixels) -> Pixels {
    if value < lo {
        lo
    } else if value > hi {
        hi
    } else {
        value
    }
}

pub(super) fn px_changed(current: Pixels, next: Pixels) -> bool {
    (f32::from(current) - f32::from(next)).abs() > 0.5
}

/// Keep the caret's line inside the viewport. A scroll that already shows the
/// caret is left alone, so the wheel can move through a long draft.
pub(crate) fn reveal_scroll_y(
    scroll: Pixels,
    cursor_top: Pixels,
    line_h: Pixels,
    content_h: Pixels,
    view_h: Pixels,
) -> Pixels {
    let max_scroll = px((f32::from(content_h) - f32::from(view_h)).max(0.));
    let mut scroll = clamp_px(scroll, px(0.), max_scroll);
    let cursor_bottom = cursor_top + line_h;
    if cursor_top < scroll {
        scroll = cursor_top;
    } else if cursor_bottom > scroll + view_h {
        scroll = cursor_bottom - view_h;
    }
    clamp_px(scroll, px(0.), max_scroll)
}

pub(super) fn plain_content_height(layout: &PlainLayout, line_h: Pixels) -> Pixels {
    layout
        .lines
        .iter()
        .fold(px(0.), |height, line| height + line.size(line_h).height)
}

/// Byte offset of `index` inside the shaped paragraphs.
pub(super) fn plain_position(
    layout: &PlainLayout,
    index: usize,
    line_h: Pixels,
) -> Option<Point<Pixels>> {
    if layout.lines.is_empty() {
        return Some(point(px(0.), px(0.)));
    }
    let mut origin_y = px(0.);
    for (line_ix, line) in layout.lines.iter().enumerate() {
        let start = layout.starts.get(line_ix).copied().unwrap_or(0);
        let end = start + line.len();
        let next = layout
            .starts
            .get(line_ix + 1)
            .copied()
            .unwrap_or(usize::MAX);
        if index < next || line_ix + 1 == layout.lines.len() {
            let local = index.saturating_sub(start).min(line.len());
            let pos = line.position_for_index(local, line_h)?;
            return Some(point(pos.x, origin_y + pos.y));
        }
        if index > end {
            origin_y += line.size(line_h).height;
        }
    }
    None
}

pub(super) fn plain_closest_index(
    layout: &PlainLayout,
    content_len: usize,
    position: Point<Pixels>,
    line_h: Pixels,
) -> usize {
    if layout.lines.is_empty() || f32::from(position.y) < 0. {
        return 0;
    }
    let mut origin_y = px(0.);
    for (line_ix, line) in layout.lines.iter().enumerate() {
        let height = line.size(line_h).height;
        let bottom = origin_y + height;
        let start = layout.starts.get(line_ix).copied().unwrap_or(0);
        if f32::from(position.y) > f32::from(bottom) {
            origin_y = bottom;
            continue;
        }
        let local = point(position.x, position.y - origin_y);
        let index = match line.closest_index_for_position(local, line_h) {
            Ok(index) | Err(index) => index,
        };
        return start + index.min(line.len());
    }
    content_len
}

pub(super) fn plain_selection_quads(
    layout: &PlainLayout,
    selected: &Range<usize>,
    line_h: Pixels,
    text_left: Pixels,
    text_top: Pixels,
    field_width: Pixels,
) -> Vec<gpui::PaintQuad> {
    let mut quads = Vec::new();
    let mut origin_y = px(0.);
    for (line_ix, line) in layout.lines.iter().enumerate() {
        let base = layout.starts.get(line_ix).copied().unwrap_or(0);
        let mut row_start = 0usize;
        let row_ends = line
            .wrap_boundaries
            .iter()
            .map(|boundary| {
                line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index
            })
            .chain(std::iter::once(line.len()));
        for row_end in row_ends {
            let abs_start = base + row_start;
            let abs_end = base + row_end;
            let sel_start = selected.start.max(abs_start);
            let sel_end = selected.end.min(abs_end);
            let row_pos = line
                .position_for_index(row_start.min(line.len()), line_h)
                .unwrap_or_default();
            if sel_start < sel_end {
                let x0 = line
                    .position_for_index(sel_start - base, line_h)
                    .map(|pos| pos.x)
                    .unwrap_or(px(0.));
                let x1 = line
                    .position_for_index(sel_end - base, line_h)
                    .map(|pos| pos.x)
                    .unwrap_or(x0);
                if f32::from(x1) > f32::from(x0) {
                    quads.push(fill(
                        Bounds::from_corners(
                            point(text_left + x0, text_top + origin_y + row_pos.y),
                            point(text_left + x1, text_top + origin_y + row_pos.y + line_h),
                        ),
                        gpui::rgba(0x6e56cf40),
                    ));
                }
            } else if abs_start == abs_end
                && selected.start <= abs_start
                && selected.end > abs_start
            {
                // A selected blank line has no glyphs. Highlight the row anyway.
                quads.push(fill(
                    Bounds::new(
                        point(text_left, text_top + origin_y + row_pos.y),
                        size(field_width, line_h),
                    ),
                    gpui::rgba(0x6e56cf40),
                ));
            }
            row_start = row_end;
        }
        origin_y += line.size(line_h).height;
    }
    quads
}

/// Shape each explicit line on its own. `shape_text` across several `\n`
/// segments mis-assigns style runs after the second line, and `shape_line`
/// refuses newlines. One call per paragraph keeps wrap and runs local.
/// Explicit lines in `text`, including the empty paragraph after a trailing `\n`.
pub(crate) fn plain_paragraphs(text: &str) -> Vec<(usize, &str)> {
    let mut paragraphs = Vec::new();
    if text.is_empty() {
        paragraphs.push((0, ""));
        return paragraphs;
    }
    let mut offset = 0usize;
    while offset < text.len() {
        if let Some(at) = text[offset..].find('\n') {
            paragraphs.push((offset, &text[offset..offset + at]));
            offset += at + 1;
            if offset == text.len() {
                paragraphs.push((offset, ""));
                break;
            }
        } else {
            paragraphs.push((offset, &text[offset..]));
            break;
        }
    }
    paragraphs
}

pub(super) fn shape_plain(
    window: &mut Window,
    text: &SharedString,
    font_size: Pixels,
    runs: &[TextRun],
    wrap_width: Pixels,
) -> PlainLayout {
    // Fast path for single-paragraph drafts (no newlines): reuse the
    // existing `SharedString` and `runs` slice directly without copying.
    if !text.as_bytes().contains(&b'\n') {
        let mut lines = Vec::with_capacity(1);
        let starts = vec![0];
        if let Some(line) = shape_plain_line(window, text, font_size, runs, wrap_width) {
            lines.push(line);
        }
        return PlainLayout { lines, starts };
    }
    let paragraphs = plain_paragraphs(text);
    let mut lines = Vec::with_capacity(paragraphs.len());
    let mut starts = Vec::with_capacity(paragraphs.len());
    for (offset, segment) in paragraphs {
        let segment_runs = slice_runs(runs, offset..offset + segment.len());
        let owned: SharedString = segment.to_string().into();
        if let Some(line) = shape_plain_line(window, &owned, font_size, &segment_runs, wrap_width) {
            starts.push(offset);
            lines.push(line);
        }
    }
    if lines.is_empty() {
        starts.clear();
        starts.push(0);
    }
    PlainLayout { lines, starts }
}

pub(super) fn shape_plain_line(
    window: &mut Window,
    text: &SharedString,
    font_size: Pixels,
    runs: &[TextRun],
    wrap_width: Pixels,
) -> Option<WrappedLine> {
    window
        .text_system()
        .shape_text(text.clone(), font_size, runs, Some(wrap_width), None)
        .ok()
        .and_then(|lines| lines.into_iter().next())
}

pub(super) fn slice_runs(runs: &[TextRun], range: Range<usize>) -> Vec<TextRun> {
    let mut sliced = Vec::new();
    let mut cursor = 0usize;
    for run in runs {
        let run_end = cursor + run.len;
        let start = range.start.max(cursor);
        let end = range.end.min(run_end);
        if start < end {
            sliced.push(TextRun {
                len: end - start,
                ..run.clone()
            });
        }
        cursor = run_end;
        if cursor >= range.end {
            break;
        }
    }
    sliced
}
