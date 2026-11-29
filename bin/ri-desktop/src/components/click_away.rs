//! Putting a menu or popover away when the reader presses somewhere else.
//!
//! The composer's model and thinking pickers, the session-access popover, the
//! header menu, the files sort menu and the two row menus are anchored
//! surfaces, not modes: the reader opens one from a chip, and the ways out are
//! a row, Escape, or a press somewhere else. This is the third way, and it is
//! one shape for all of them so no surface can drift into staying up.
//!
//! The anchor is the container holding the chip *and* the surface it opened.
//! A press on the chip is not a press away: the chip's own toggle is what
//! closes what it opened, and a dismissal that fired first would leave that
//! toggle reopening it. A press on the surface is not a press away either:
//! that is the reader using the menu.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Bounds, Div, InteractiveElement, MouseDownEvent, Pixels, div};

use crate::callbacks::OutsidePress;

/// An anchor whose popover closes on a press away from it. Put the chip and the
/// surface it opened inside the returned element.
///
/// `open` gates the whole thing. A closed popover pays for no listener, and its
/// anchor is otherwise exactly the plain container it used to be.
///
/// The press is judged against the bounds GPUI laid out for this frame — the
/// chip, and the surface as drawn — so a menu that moved with the window or
/// grew with its list dismisses where the reader sees it, not where it was
/// first opened.
pub fn click_away(open: bool, on_outside: OutsidePress) -> Div {
    let anchor = div();
    if !open {
        return anchor;
    }
    // `on_mouse_down_out` reports a press that missed the anchor's own box, and
    // a popover hangs outside that box by design: the surface's own rectangle
    // is what says whether the press was for the menu or for the page.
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
