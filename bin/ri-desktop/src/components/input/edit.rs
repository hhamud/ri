use super::*;

pub(super) fn click_range(text: &str, index: usize, click_count: usize) -> Range<usize> {
    match click_count {
        2 => crate::components::select::word_bounds(text, index),
        count if count >= 3 => 0..text.len(),
        _ => {
            let index = text.floor_char_boundary(index.min(text.len()));
            index..index
        }
    }
}

impl TextInput {
    pub(super) fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    pub(super) fn clamp_offset(&self, offset: usize) -> usize {
        let len = self.content.len();
        let offset = offset.min(len);
        self.content.floor_char_boundary(offset).min(len)
    }

    pub(super) fn clamp_range(&self, range: Range<usize>) -> Range<usize> {
        let start = self.clamp_offset(range.start);
        let end = self.clamp_offset(range.end).max(start);
        start..end
    }

    pub(super) fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = self.clamp_offset(offset);
        self.selected_range = offset..offset;
        cx.notify();
    }

    pub(super) fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = self.clamp_offset(offset);
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        if !self.selected_range.is_empty() {
            self.dismiss_prose(cx);
        }
        cx.notify();
    }

    pub(super) fn dismiss_prose(&self, cx: &mut Context<Self>) {
        let Some(prose) = self.prose.clone() else {
            return;
        };
        prose.update(cx, |sel, _| {
            if sel.selected_text().is_some() {
                sel.clear();
            }
        });
    }

    pub(super) fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    pub(super) fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    pub(super) fn offset_from_utf16(&self, offset: usize) -> usize {
        crate::editor::utf16_to_utf8(&self.content, offset)
    }

    pub(super) fn offset_to_utf16(&self, offset: usize) -> usize {
        crate::editor::utf8_to_utf16(&self.content, offset)
    }

    pub(super) fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    pub(super) fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    pub(super) fn left(&mut self, _: &InputLeft, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    pub(super) fn right(&mut self, _: &InputRight, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    pub(super) fn select_left(
        &mut self,
        _: &InputSelectLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn select_right(
        &mut self,
        _: &InputSelectRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn select_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let range = self.clamp_range(range);
        self.selection_reversed = false;
        self.selected_range = range;
        if !self.selected_range.is_empty() {
            self.dismiss_prose(cx);
        }
        cx.notify();
    }

    pub(super) fn select_all(
        &mut self,
        _: &InputSelectAll,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let end = self.content.len();
        self.select_range(0..end, cx);
    }

    pub(super) fn home(&mut self, _: &InputHome, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(nav) = self.transcript_nav.clone() {
            nav(false, cx);
            return;
        }
        if self.plain {
            let offset = self.visual_line_edge(false);
            self.move_to(offset, cx);
        } else {
            self.move_to(0, cx);
        }
    }

    pub(super) fn end(&mut self, _: &InputEnd, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(nav) = self.transcript_nav.clone() {
            nav(true, cx);
            return;
        }
        if self.plain {
            let offset = self.visual_line_edge(true);
            self.move_to(offset, cx);
        } else {
            self.move_to(self.content.len(), cx);
        }
    }

    pub(super) fn up(&mut self, _: &InputUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.owner_took_vertical(-1, cx) {
            return;
        }
        self.move_vertical(-1, false, cx);
    }

    pub(super) fn down(&mut self, _: &InputDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.owner_took_vertical(1, cx) {
            return;
        }
        self.move_vertical(1, false, cx);
    }

    fn owner_took_vertical(&self, delta: i32, cx: &mut Context<Self>) -> bool {
        self.vertical_nav
            .as_ref()
            .is_some_and(|nav| nav(delta, &self.content, cx) == KeyHandled::Owner)
    }

    pub(super) fn select_up(&mut self, _: &InputSelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(-1, true, cx);
    }

    pub(super) fn select_down(
        &mut self,
        _: &InputSelectDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_vertical(1, true, cx);
    }

    pub(super) fn move_vertical(&mut self, delta_lines: i32, select: bool, cx: &mut Context<Self>) {
        if !self.plain {
            return;
        }
        let Some(layout) = self.last_plain.as_ref() else {
            return;
        };
        let line_h = self.last_line_height;
        if f32::from(line_h) <= 0. {
            return;
        }
        let Some(pos) = plain_position(layout, self.cursor_offset(), line_h) else {
            return;
        };
        let content_h = plain_content_height(layout, line_h);
        let mid = line_h * 0.5;
        let mut y = pos.y + line_h * (delta_lines as f32) + mid;
        let floor = px(0.);
        let ceil = if content_h > mid {
            content_h - mid
        } else {
            floor
        };
        if y < floor {
            y = floor;
        } else if y > ceil {
            y = ceil;
        }
        let next = self.clamp_offset(plain_closest_index(
            layout,
            self.content.len(),
            point(pos.x, y),
            line_h,
        ));
        if select {
            self.select_to(next, cx);
        } else {
            self.move_to(next, cx);
        }
    }

    pub(super) fn visual_line_edge(&self, end: bool) -> usize {
        let Some(layout) = self.last_plain.as_ref() else {
            return if end { self.content.len() } else { 0 };
        };
        let line_h = self.last_line_height;
        let Some(pos) = plain_position(layout, self.cursor_offset(), line_h) else {
            return self.cursor_offset();
        };
        let x = if end { px(1_000_000.) } else { px(0.) };
        self.clamp_offset(plain_closest_index(
            layout,
            self.content.len(),
            point(x, pos.y + line_h * 0.5),
            line_h,
        ))
    }

    pub(super) fn backspace(
        &mut self,
        _: &InputBackspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                return;
            }
            self.select_to(prev, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    pub(super) fn delete(&mut self, _: &InputDelete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            self.select_to(next, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    pub(super) fn paste(&mut self, _: &InputPaste, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let mut attached = false;
        for entry in item.entries() {
            match entry {
                gpui::ClipboardEntry::ExternalPaths(paths) => {
                    self.pending_paths.extend(paths.paths().iter().cloned());
                    attached = true;
                }
                gpui::ClipboardEntry::Image(image) => {
                    let ext = match image.format {
                        gpui::ImageFormat::Png => "png",
                        gpui::ImageFormat::Jpeg => "jpg",
                        gpui::ImageFormat::Gif => "gif",
                        gpui::ImageFormat::Webp => "webp",
                        gpui::ImageFormat::Bmp => "bmp",
                        _ => "png",
                    };
                    let name = format!(
                        "pasted-image-{}.{}",
                        chrono::Utc::now().timestamp_millis(),
                        ext
                    );
                    self.pending_image = Some((name, image.bytes.clone()));
                    attached = true;
                }
                gpui::ClipboardEntry::String(_) => {}
            }
        }
        if attached {
            cx.notify();
            return;
        }
        if let Some(text) = item.text() {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    pub(super) fn copy(&mut self, _: &InputCopy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            return;
        }
        let Some(prose) = self.prose.clone() else {
            return;
        };
        let Some(text) = prose.read(cx).selected_text() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    pub(super) fn cut(&mut self, _: &InputCut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    pub(super) fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let Some(bounds) = self.last_bounds.as_ref() else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        if self.plain {
            let Some(layout) = self.last_plain.as_ref() else {
                return 0;
            };
            let content = point(
                position.x - bounds.left(),
                position.y - bounds.top() - self.last_center + self.last_scroll_y,
            );
            return self.clamp_offset(plain_closest_index(
                layout,
                self.content.len(),
                content,
                self.last_line_height,
            ));
        }
        let Some(line) = self.last_layout.as_ref() else {
            return 0;
        };
        self.clamp_offset(line.closest_index_for_x(content_x_for_view(
            position.x - bounds.left(),
            self.last_scroll,
        )))
    }

    pub(super) fn on_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.plain {
            return;
        }
        let dy = match event.delta {
            ScrollDelta::Pixels(delta) => delta.y,
            ScrollDelta::Lines(delta) => {
                let line_h = if f32::from(self.last_line_height) > 0. {
                    self.last_line_height
                } else {
                    px(20.)
                };
                px(delta.y * f32::from(line_h))
            }
        };
        let view_h = self.plain_height;
        let max_scroll = px((f32::from(self.last_content_h) - f32::from(view_h)).max(0.));
        self.last_scroll_y = clamp_px(self.last_scroll_y - dy, px(0.), max_scroll);
        cx.notify();
    }

    pub(super) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self.index_for_mouse_position(event.position);
        self.is_selecting = event.click_count <= 1;
        if self.is_selecting && event.modifiers.shift {
            self.select_to(index, cx);
            return;
        }
        let range = click_range(&self.content, index, event.click_count);
        self.select_range(range, cx);
    }

    pub(super) fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }
}
