use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Bounds, Div, InteractiveElement, MouseDownEvent, Pixels, div};

use crate::callbacks::OutsidePress;

pub fn click_away(open: bool, on_outside: OutsidePress) -> Div {
    let anchor = div();
    if !open {
        return anchor;
    }
    let laid_out: Rc<RefCell<Vec<Bounds<Pixels>>>> = Rc::new(RefCell::new(Vec::new()));
    let record = laid_out.clone();
    anchor
        .on_children_prepainted(move |children, _window, _cx| {
            *record.borrow_mut() = children;
        })
        .on_mouse_down_out(move |event: &MouseDownEvent, window, cx| {
            let for_the_surface = laid_out
                .borrow()
                .iter()
                .any(|bounds| bounds.contains(&event.position));
            if !for_the_surface {
                on_outside(window, cx);
            }
        })
}
