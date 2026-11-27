//! The jump-to-latest pill.
//!
//! It reads scroll state the transcript already keeps and calls the same jump
//! as `End`. The count is the items that arrived *while the reader was away
//! from the tail*, which is a different number from a session's unread total:
//! coming back to the tail clears it, and reading a different session does not
//! inherit it.
//!
//! The jump itself is a `scroll_to_end`, which teleports the list. There is no
//! animation to disable for a reader who asked for reduced motion.

use crate::callbacks::ClickHandler;
use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement,
    Styled, div, px,
};

use crate::theme::{FONT_SANS, Frost, Theme};

/// How far from the tail the reader has to be before the pill appears. One
/// wheel tick at the bottom still leaves the tail on screen, and a control
/// offering to return to a message the reader can already see is noise.
pub const LATEST_PILL_GAP: f32 = 96.;

/// What the pill should say this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LatestPill {
    /// At the tail, or nothing to scroll.
    #[default]
    Hidden,
    /// Scrolled up with nothing new below: just the way back.
    Resting,
    /// Content arrived below while the reader was away.
    Waiting(usize),
}

impl LatestPill {
    pub fn shown(self) -> bool {
        !matches!(self, Self::Hidden)
    }

    /// The count is the news, so it leads. A single message reads as a
    /// sentence rather than "1 new messages".
    pub fn label(self) -> String {
        match self {
            LatestPill::Hidden | LatestPill::Resting => "Latest".to_string(),
            LatestPill::Waiting(1) => "1 new message".to_string(),
            LatestPill::Waiting(count) => format!("{count} new messages"),
        }
    }
}

/// How far the viewport is from the bottom of the transcript, in pixels, from
/// the list's own offset (negative going) and its maximum.
///
/// `None` means the transcript cannot be scrolled: a session shorter than its
/// viewport has no tail to return to, so it never gets a pill.
pub fn distance_from_tail(max: f32, offset: f32) -> Option<f32> {
    if max <= 0. {
        return None;
    }
    Some((max + offset).max(0.))
}

/// Decide the pill from the distance to the tail and the items that arrived
/// below the viewport since the reader left it.
pub fn latest_pill(distance_from_tail: Option<f32>, new_messages: usize) -> LatestPill {
    match distance_from_tail {
        Some(distance) if distance > LATEST_PILL_GAP => {
            if new_messages == 0 {
                LatestPill::Resting
            } else {
                LatestPill::Waiting(new_messages)
            }
        }
        _ => LatestPill::Hidden,
    }
}

/// The pill itself. The caller positions it in the gap above the composer, so
/// it can never land on the hint row or the send button.
pub fn latest_pill_button(
    theme: Theme,
    frost: Frost,
    pill: LatestPill,
    on_jump: ClickHandler,
) -> impl IntoElement {
    let label = pill.label();
    div()
        .id("latest-pill")
        .debug_selector(|| "latest-pill".into())
        .role(Role::Button)
        .aria_label(label.clone())
        // Reachable with Tab without taking focus: the reader is mid-read when
        // it appears, and moving focus out from under them would be worse than
        // the pill is.
        .focusable()
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(10.))
        .py(px(5.))
        .rounded(px(999.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface_pop(frost))
        .font_family(FONT_SANS)
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(|style| style.text_color(theme.foreground).border_color(theme.brand))
        .on_click(move |event, window, cx| on_jump(event, window, cx))
        .child(div().flex_shrink_0().child("↓"))
        .child(div().child(label))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_session_and_the_tail_itself_have_no_pill() {
        assert_eq!(latest_pill(None, 0), LatestPill::Hidden);
        assert_eq!(latest_pill(Some(0.), 4), LatestPill::Hidden);
        // Inside the gap: the tail is still on screen.
        assert_eq!(latest_pill(Some(LATEST_PILL_GAP), 4), LatestPill::Hidden);
        assert!(!LatestPill::Hidden.shown());
    }

    #[test]
    fn scrolled_up_says_latest_and_counted_content_says_how_much() {
        let away = Some(LATEST_PILL_GAP + 1.);
        assert_eq!(latest_pill(away, 0), LatestPill::Resting);
        assert_eq!(latest_pill(away, 1), LatestPill::Waiting(1));
        assert_eq!(LatestPill::Resting.label(), "Latest");
        assert_eq!(LatestPill::Waiting(1).label(), "1 new message");
        assert_eq!(LatestPill::Waiting(3).label(), "3 new messages");
        assert!(LatestPill::Waiting(3).shown());
    }

    #[test]
    fn distance_is_measured_from_the_bottom_and_never_negative() {
        // `offset` is the list's scroll offset: negative going.
        assert_eq!(distance_from_tail(600., -600.), Some(0.));
        assert_eq!(distance_from_tail(600., -300.), Some(300.));
        assert_eq!(distance_from_tail(600., -900.), Some(0.));
        assert_eq!(distance_from_tail(0., 0.), None);
    }

    #[test]
    fn a_reader_one_message_up_still_sees_the_tail() {
        // A single wheel tick must not summon the pill.
        assert_eq!(
            latest_pill(distance_from_tail(600., -560.), 2),
            LatestPill::Hidden
        );
    }
}
