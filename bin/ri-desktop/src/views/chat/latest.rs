use crate::callbacks::ClickHandler;
use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement,
    Styled, div, px,
};

use crate::theme::{FONT_SANS, Frost, Theme};

pub const LATEST_PILL_GAP: f32 = 96.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LatestPill {
    #[default]
    Hidden,
    Resting,
    Waiting(usize),
}

impl LatestPill {
    pub fn shown(self) -> bool {
        !matches!(self, Self::Hidden)
    }

    pub fn label(self) -> String {
        match self {
            LatestPill::Hidden | LatestPill::Resting => "Latest".to_string(),
            LatestPill::Waiting(1) => "1 new message".to_string(),
            LatestPill::Waiting(count) => format!("{count} new messages"),
        }
    }
}

pub fn distance_from_tail(max: f32, offset: f32) -> Option<f32> {
    if max <= 0. {
        return None;
    }
    Some((max + offset).max(0.))
}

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
        assert_eq!(distance_from_tail(600., -600.), Some(0.));
        assert_eq!(distance_from_tail(600., -300.), Some(300.));
        assert_eq!(distance_from_tail(600., -900.), Some(0.));
        assert_eq!(distance_from_tail(0., 0.), None);
    }

    #[test]
    fn a_reader_one_message_up_still_sees_the_tail() {
        assert_eq!(
            latest_pill(distance_from_tail(600., -560.), 2),
            LatestPill::Hidden
        );
    }
}
