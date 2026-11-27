use super::*;

/// The shaped text a plain-text prepaint needs: buffer, placeholder and the runs
/// that came out of style resolution.
struct PlainText<'a> {
    content: &'a SharedString,
    display_text: &'a SharedString,
    runs: &'a [TextRun],
    font_size: Pixels,
}

pub(super) struct TextElement {
    pub(super) input: Entity<TextInput>,
    pub(super) compact: bool,
    /// Composer field. The 48px box stays the hit target; the line is centered in it.
    pub(super) plain: bool,
}

/// Width of the caret quad. The mask clips anything past the field, so the
/// caret needs this much room even when its x is exactly the field width.
pub(super) const CARET_WIDTH: f32 = 2.;

/// Horizontal scroll that keeps the caret inside the visible field.
pub(crate) fn input_scroll(cursor_x: Pixels, view_width: Pixels) -> Pixels {
    let limit = view_width - px(CARET_WIDTH);
    if cursor_x > limit {
        cursor_x - limit
    } else {
        px(0.)
    }
}

/// Content x → x inside the field after scroll.
pub(crate) fn view_x_for_content(content_x: Pixels, scroll: Pixels) -> Pixels {
    content_x - scroll
}

/// Field-local x → x in the shaped line.
pub(crate) fn content_x_for_view(view_x: Pixels, scroll: Pixels) -> Pixels {
    view_x + scroll
}

/// Compact fields are one text line. Bordered fields keep the original 48px box.
/// A plain composer starts at that height and grows with wrapped lines.
pub(crate) fn line_box_height(compact: bool) -> Pixels {
    if compact { px(20.) } else { px(PLAIN_MIN_H) }
}

/// One soft-wrapped paragraph. `start` is the UTF-8 offset of this paragraph
/// in the full buffer. The shaped text does not include the trailing `\n`.
pub(super) struct PlainLayout {
    pub(super) lines: Vec<WrappedLine>,
    pub(super) starts: Vec<usize>,
}

pub(super) struct PrepaintState {
    line: Option<ShapedLine>,
    plain: Option<PlainLayout>,
    /// Placeholder glyphs when the plain composer is empty. Not used for hits.
    placeholder: Option<WrappedLine>,
    cursor: Option<gpui::PaintQuad>,
    selection: Vec<gpui::PaintQuad>,
    /// Horizontal scroll so the caret stays inside a one-line field.
    scroll: Pixels,
    scroll_y: Pixels,
    center: Pixels,
    line_height: Pixels,
    content_h: Pixels,
    desired_h: Pixels,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let height = if self.plain {
            self.input.read(cx).plain_height
        } else {
            line_box_height(self.compact)
        };
        style.size.height = height.into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();
        let (display_text, text_color) = if content.is_empty() {
            (
                input.placeholder.clone(),
                input.theme.muted_foreground.into(),
            )
        } else {
            // The field sets `text_color`, but this element shapes its own runs.
            // Use the theme foreground so typed text is not the default black.
            (content.clone(), input.theme.foreground.into())
        };
        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        enum TextRuns {
            Single([TextRun; 1]),
            Marked(Vec<TextRun>),
        }
        impl TextRuns {
            fn as_slice(&self) -> &[TextRun] {
                match self {
                    Self::Single(single) => single,
                    Self::Marked(runs) => runs,
                }
            }
        }
        let runs = if let Some(marked_range) = input.marked_range.as_ref() {
            let mut marked = Vec::with_capacity(3);
            if marked_range.start > 0 {
                marked.push(TextRun {
                    len: marked_range.start,
                    ..run.clone()
                });
            }
            if marked_range.end > marked_range.start {
                marked.push(TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                });
            }
            if display_text.len() > marked_range.end {
                marked.push(TextRun {
                    len: display_text.len() - marked_range.end,
                    ..run
                });
            }
            TextRuns::Marked(marked)
        } else {
            TextRuns::Single([run])
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        if self.plain {
            return self.prepaint_plain(
                input,
                bounds,
                PlainText {
                    content: &content,
                    display_text: &display_text,
                    runs: runs.as_slice(),
                    font_size,
                },
                selected_range,
                cursor,
                window,
            );
        }
        let line = window
            .text_system()
            .shape_line(display_text, font_size, runs.as_slice(), None);
        let cursor_x = line.x_for_index(cursor);
        let scroll = input_scroll(cursor_x, bounds.size.width);
        // The composer box is 48px so it can take a newline. The glyphs are one
        // line, centered in that box, or they sit on the ceiling above the icons.
        let line_height = if self.compact {
            bounds.size.height
        } else {
            window.line_height()
        };
        let band_top = bounds.top();
        let band_height = bounds.size.height;
        let (selection, cursor_quad) = if selected_range.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(
                            bounds.left() + view_x_for_content(line.x_for_index(cursor), scroll),
                            band_top,
                        ),
                        size(px(2.), band_height),
                    ),
                    input.theme.ring,
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(
                            bounds.left()
                                + view_x_for_content(
                                    line.x_for_index(selected_range.start),
                                    scroll,
                                ),
                            band_top,
                        ),
                        point(
                            bounds.left()
                                + view_x_for_content(line.x_for_index(selected_range.end), scroll),
                            band_top + band_height,
                        ),
                    ),
                    gpui::rgba(0x6e56cf40),
                )),
                None,
            )
        };
        PrepaintState {
            line: Some(line),
            plain: None,
            placeholder: None,
            cursor: cursor_quad,
            selection: selection.into_iter().collect(),
            scroll,
            scroll_y: px(0.),
            center: px(0.),
            line_height,
            content_h: line_height,
            desired_h: bounds.size.height,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let scroll = prepaint.scroll;
        let scroll_y = prepaint.scroll_y;
        let center = prepaint.center;
        let line_height = prepaint.line_height;
        let content_h = prepaint.content_h;
        let desired_h = prepaint.desired_h;
        let selection = std::mem::take(&mut prepaint.selection);
        let cursor = prepaint.cursor.take();
        let plain = prepaint.plain.take();
        let placeholder = prepaint.placeholder.take();
        let line = prepaint.line.take();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for quad in selection {
                window.paint_quad(quad);
            }
            if let Some(plain) = plain.as_ref() {
                let mut origin_y = bounds.origin.y + center - scroll_y;
                if let Some(placeholder) = placeholder.as_ref() {
                    let _ = placeholder.paint(
                        point(bounds.origin.x, origin_y),
                        line_height,
                        gpui::TextAlign::Left,
                        Some(bounds),
                        window,
                        cx,
                    );
                }
                for wrapped in &plain.lines {
                    let _ = wrapped.paint(
                        point(bounds.origin.x, origin_y),
                        line_height,
                        gpui::TextAlign::Left,
                        Some(bounds),
                        window,
                        cx,
                    );
                    origin_y += wrapped.size(line_height).height;
                }
            } else if let Some(line) = line.as_ref() {
                // Non-compact keeps the original line height. The 48px box is the
                // hit target; painting with that height shifts the composer baseline.
                let origin_y = bounds.origin.y;
                let _ = line.paint(
                    point(bounds.origin.x - scroll, origin_y),
                    line_height,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
            if focus_handle.is_focused(window)
                && let Some(cursor) = cursor
            {
                window.paint_quad(cursor);
            }
        });
        self.input.update(cx, |input, cx| {
            input.last_layout = line;
            input.last_plain = plain;
            input.last_bounds = Some(bounds);
            input.last_scroll = scroll;
            input.last_scroll_y = scroll_y;
            input.last_center = center;
            input.last_line_height = line_height;
            input.last_content_h = content_h;
            if self.plain && px_changed(input.plain_height, desired_h) {
                input.plain_height = desired_h;
                cx.notify();
            }
        });
    }
}

impl TextElement {
    fn prepaint_plain(
        &self,
        input: &TextInput,
        bounds: Bounds<Pixels>,
        text: PlainText<'_>,
        selected_range: Range<usize>,
        cursor: usize,
        window: &mut Window,
    ) -> PrepaintState {
        let PlainText {
            content,
            display_text,
            runs,
            font_size,
        } = text;
        let line_height = window.line_height();
        let wrap_width = bounds.size.width;
        let empty = content.is_empty();
        // Shape the buffer, not the placeholder, so hit tests stay on real bytes.
        let layout = shape_plain(window, content, font_size, runs, wrap_width);
        let placeholder = if empty {
            shape_plain_line(window, display_text, font_size, runs, wrap_width)
        } else {
            None
        };
        let content_h = plain_content_height(&layout, line_height).max(line_height);
        let desired_h = plain_box_height(content_h);
        // `bounds` is this frame's box. Centering uses that height; the next
        // frame picks up `desired_h` when the text grew.
        let center = if content_h < bounds.size.height {
            (bounds.size.height - content_h) / 2.
        } else {
            px(0.)
        };
        let cursor_top = plain_position(&layout, cursor, line_height)
            .map(|pos| pos.y)
            .unwrap_or(px(0.));
        let scroll_y = reveal_scroll_y(
            input.last_scroll_y,
            cursor_top,
            line_height,
            content_h,
            bounds.size.height,
        );
        let text_left = bounds.left();
        let text_top = bounds.top() + center - scroll_y;
        let selection = if selected_range.is_empty() {
            Vec::new()
        } else {
            plain_selection_quads(
                &layout,
                &selected_range,
                line_height,
                text_left,
                text_top,
                bounds.size.width,
            )
        };
        let cursor_quad = if selected_range.is_empty() {
            let pos = plain_position(&layout, cursor, line_height).unwrap_or_default();
            Some(fill(
                Bounds::new(
                    point(text_left + pos.x, text_top + pos.y),
                    size(px(CARET_WIDTH), line_height),
                ),
                input.theme.ring,
            ))
        } else {
            None
        };
        PrepaintState {
            line: None,
            plain: Some(layout),
            placeholder,
            cursor: cursor_quad,
            selection,
            scroll: px(0.),
            scroll_y,
            center,
            line_height,
            content_h,
            desired_h,
        }
    }
}
