//! Paint and hit-testing for one line of selectable transcript text.

use gpui::{
    App, Bounds, CursorStyle, DispatchPhase, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Point,
    StyledText, TextLayout, Window,
};

use super::{SelectableText, selection_runs, selection_wash};

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        // Lines of one block share a selection id. The element id has to be
        // unique or GPUI pairs the wrong line with this frame's state.
        Some(ElementId::NamedInteger(self.id.clone(), self.origin as u64))
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let selected = self.host.selection.read(cx).local_range(
            &self.id,
            &self.block,
            self.origin,
            self.source.len(),
        );
        // An empty line has no runs. Highlighting it builds an empty run list,
        // which the shaper rejects.
        self.styled = if self.source.is_empty() {
            StyledText::new("")
        } else if self.spans.is_empty() && selected.is_none() {
            StyledText::new(self.source.clone())
        } else {
            let highlights =
                selection_runs(self.source.len(), &self.spans, selected, selection_wash());
            if highlights.is_empty() {
                StyledText::new(self.source.clone())
            } else {
                StyledText::new(self.source.clone()).with_highlights(highlights)
            }
        };
        self.styled.request_layout(None, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<gpui::Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.styled
            .prepaint(None, inspector_id, bounds, request_layout, window, cx);
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<gpui::Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.styled.layout().clone();
        let selection = self.host.selection.clone();
        let on_begin = self.host.on_begin.clone();
        let id = self.id.clone();
        let block = self.block.clone();
        let origin = self.origin;
        let source_len = self.source.len();
        let whole = origin == 0 && source_len == self.block.len();
        let current_view = window.current_view();
        let hitbox = hitbox.clone();

        if hitbox.is_hovered(window) {
            window.set_cursor_style(CursorStyle::IBeam, &hitbox);
        }

        window.on_mouse_event({
            let layout = layout.clone();
            let selection = selection.clone();
            let on_begin = on_begin.clone();
            let id = id.clone();
            let block = block.clone();
            let hitbox = hitbox.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || event.button != MouseButton::Left
                    || !hitbox.is_hovered(window)
                {
                    return;
                }
                let Some(index) =
                    index_in_block(&layout, origin, source_len, whole, event.position)
                else {
                    return;
                };
                cx.stop_propagation();
                selection.update(cx, |sel, _| {
                    if event.click_count >= 3 {
                        sel.select_all(id.clone(), block.clone());
                    } else if event.click_count == 2 {
                        sel.select_word(id.clone(), block.clone(), index);
                    } else if event.modifiers.shift {
                        sel.shift_to(id.clone(), block.clone(), index);
                    } else {
                        sel.begin(id.clone(), block.clone(), index);
                    }
                });
                on_begin(cx);
                cx.notify(current_view);
            }
        });

        window.on_mouse_event({
            let layout = layout.clone();
            let selection = selection.clone();
            let id = id.clone();
            let hitbox = hitbox.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                if hitbox.is_hovered(window) {
                    window.set_cursor_style(CursorStyle::IBeam, &hitbox);
                }
                if !selection.read(cx).is_selecting(&id) {
                    return;
                }
                let Some(index) =
                    index_in_block(&layout, origin, source_len, whole, event.position)
                else {
                    return;
                };
                let changed = selection.update(cx, |sel, _| sel.extend(&id, index));
                if changed {
                    cx.notify(current_view);
                }
            }
        });

        window.on_mouse_event({
            let selection = selection.clone();
            move |event: &MouseUpEvent, phase, _, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                selection.update(cx, |sel, _| sel.finish());
            }
        });

        self.styled
            .paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
    }
}

fn hit_index(layout: &TextLayout, position: Point<gpui::Pixels>) -> usize {
    match layout.index_for_position(position) {
        Ok(index) | Err(index) => index,
    }
}

/// Map a window point into the block. `None` when the point is on another line
/// of the same block, so that line's element owns the update.
fn index_in_block(
    layout: &TextLayout,
    origin: usize,
    len: usize,
    whole: bool,
    position: Point<gpui::Pixels>,
) -> Option<usize> {
    let bounds = layout.bounds();
    let inside_y = position.y >= bounds.top() && position.y <= bounds.bottom();
    // A sliced line must not claim points above or below it. One element that
    // owns the whole block snaps a drag that leaves the paragraph to an edge.
    if !inside_y && !whole {
        return None;
    }
    let local = if !inside_y && position.y < bounds.top() {
        0
    } else if !inside_y {
        len
    } else {
        hit_index(layout, position).min(len)
    };
    Some(origin + local)
}
