use super::*;

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.clamp_range(
            range_utf16
                .as_ref()
                .map(|r| self.range_from_utf16(r))
                .or(self.marked_range.clone())
                .unwrap_or(self.selected_range.clone()),
        );
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        let cursor = range.start + new_text.len();
        self.selected_range = cursor..cursor;
        self.marked_range.take();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.clamp_range(
            range_utf16
                .as_ref()
                .map(|r| self.range_from_utf16(r))
                .or(self.marked_range.clone())
                .unwrap_or(self.selected_range.clone()),
        );
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.marked_range = if new_text.is_empty() {
            None
        } else {
            Some(range.start..range.start + new_text.len())
        };
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .map(|nr| nr.start + range.start..nr.end + range.start)
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        if self.plain {
            return self.plain_bounds_for_range(&range, bounds);
        }
        let last_layout = self.last_layout.as_ref()?;
        let scroll = self.last_scroll;
        Some(Bounds::from_corners(
            point(
                bounds.left() + view_x_for_content(last_layout.x_for_index(range.start), scroll),
                bounds.top(),
            ),
            point(
                bounds.left() + view_x_for_content(last_layout.x_for_index(range.end), scroll),
                bounds.bottom(),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        at: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let local = self.last_bounds?.localize(&at)?;
        if self.plain {
            let layout = self.last_plain.as_ref()?;
            let content = point(local.x, local.y - self.last_center + self.last_scroll_y);
            let utf8_index =
                plain_closest_index(layout, self.content.len(), content, self.last_line_height);
            return Some(self.offset_to_utf16(utf8_index));
        }
        let last_layout = self.last_layout.as_ref()?;
        // `localize` is already the view-local point. Adding the scroll maps it
        // into the same content space the line was shaped in.
        let utf8_index = last_layout.index_for_x(content_x_for_view(local.x, self.last_scroll))?;
        Some(self.offset_to_utf16(utf8_index))
    }
}

impl TextInput {
    fn plain_bounds_for_range(
        &self,
        range: &Range<usize>,
        _element_bounds: Bounds<Pixels>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_plain.as_ref()?;
        let field = self.last_bounds?;
        let line_h = self.last_line_height;
        let text_top = field.top() + self.last_center - self.last_scroll_y;
        let start = plain_position(layout, range.start, line_h)?;
        let end = plain_position(layout, range.end, line_h)?;
        let same_row = (f32::from(start.y) - f32::from(end.y)).abs() < f32::from(line_h) * 0.5;
        let (x0, x1, top) = if same_row {
            let left = f32::from(start.x).min(f32::from(end.x));
            let mut right = f32::from(start.x).max(f32::from(end.x));
            if right - left < CARET_WIDTH {
                right = left + CARET_WIDTH;
            }
            (px(left), px(right), start.y.min(end.y))
        } else {
            (px(0.), field.size.width, start.y.min(end.y))
        };
        let bottom = start.y.max(end.y) + line_h;
        Some(Bounds::from_corners(
            point(field.left() + x0, text_top + top),
            point(field.left() + x1, text_top + bottom),
        ))
    }
}
