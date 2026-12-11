use crate::callbacks::{KeyHandled, NavHandler, VerticalNavHandler};
use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId,
    InteractiveElement, IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, ScrollDelta, ScrollEvent, ShapedLine, SharedString,
    Style, Styled, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, div, fill, point,
    prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use super::select::ProseSelection;
use crate::theme::{FONT_SANS, Theme};

mod element;
mod plain;

use element::{CARET_WIDTH, PlainLayout, TextElement};
pub(crate) use element::{content_x_for_view, view_x_for_content};
pub(crate) use plain::{PLAIN_MIN_H, clamp_px, plain_box_height, reveal_scroll_y};
use plain::{
    plain_closest_index, plain_content_height, plain_position, plain_selection_quads, px_changed,
    shape_plain, shape_plain_line,
};

pub use crate::actions::{
    InputBackspace, InputCopy, InputCut, InputDelete, InputDown, InputEnd, InputHome, InputLeft,
    InputPaste, InputRight, InputSelectAll, InputSelectDown, InputSelectLeft, InputSelectRight,
    InputSelectUp, InputUp,
};

mod edit;
mod ime;

pub struct TextInput {
    focus_handle: FocusHandle,
    pub content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_plain: Option<PlainLayout>,
    last_bounds: Option<Bounds<Pixels>>,
    last_scroll: Pixels,
    last_scroll_y: Pixels,
    last_center: Pixels,
    last_line_height: Pixels,
    last_content_h: Pixels,
    plain_height: Pixels,
    is_selecting: bool,
    theme: Theme,
    element_id: SharedString,
    compact: bool,
    plain: bool,
    pub pending_paths: Vec<std::path::PathBuf>,
    pub pending_image: Option<(String, Vec<u8>)>,
    prose: Option<Entity<ProseSelection>>,
    transcript_nav: Option<NavHandler>,
    vertical_nav: Option<VerticalNavHandler>,
}

impl TextInput {
    pub fn new(
        cx: &mut Context<Self>,
        placeholder: impl Into<SharedString>,
        theme: Theme,
        element_id: impl Into<SharedString>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_plain: None,
            last_bounds: None,
            last_scroll: px(0.),
            last_scroll_y: px(0.),
            last_center: px(0.),
            last_line_height: px(0.),
            last_content_h: px(0.),
            plain_height: px(PLAIN_MIN_H),
            is_selecting: false,
            theme,
            element_id: element_id.into(),
            compact: false,
            plain: false,
            pending_paths: Vec::new(),
            pending_image: None,
            prose: None,
            transcript_nav: None,
            vertical_nav: None,
        }
    }

    pub fn scroll_transcript_on_home_end(&mut self, nav: NavHandler) {
        self.transcript_nav = Some(nav);
    }

    pub fn offer_vertical_nav(&mut self, nav: VerticalNavHandler) {
        self.vertical_nav = Some(nav);
    }

    pub fn track_prose(&mut self, prose: Entity<ProseSelection>) {
        self.prose = Some(prose);
    }

    pub fn collapse_selection(&mut self, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            return;
        }
        let caret = self.cursor_offset();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        cx.notify();
    }

    pub fn paste_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.paste(&InputPaste, window, cx);
    }

    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    pub fn plain(mut self) -> Self {
        self.plain = true;
        self
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    pub fn text(&self) -> String {
        self.content.to_string()
    }

    pub fn text_ref(&self) -> &str {
        self.content.as_ref()
    }

    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.content = text.into();
        let len = self.content.len();
        self.selected_range = len..len;
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.content = "".into();
        self.selected_range = 0..0;
        cx.notify();
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let compact = self.compact;
        div()
            .id(self.element_id.clone())
            .key_context("TextInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .when(self.plain, |el| {
                el.on_scroll(cx.listener(Self::on_scroll_wheel))
            })
            .w_full()
            .when(!self.plain, |el| {
                el.px_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.input)
            })
            .when(self.plain, |el| el.px(px(4.)))
            .when(compact, |el| el.py_1())
            .when(!compact && !self.plain, |el| el.py_2())
            .font_family(FONT_SANS)
            .text_color(theme.foreground)
            .child(TextElement {
                input: cx.entity(),
                compact,
                plain: self.plain,
            })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub fn bind_input_keys(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("backspace", InputBackspace, Some("TextInput")),
        KeyBinding::new("delete", InputDelete, Some("TextInput")),
        KeyBinding::new("left", InputLeft, Some("TextInput")),
        KeyBinding::new("right", InputRight, Some("TextInput")),
        KeyBinding::new("shift-left", InputSelectLeft, Some("TextInput")),
        KeyBinding::new("shift-right", InputSelectRight, Some("TextInput")),
        KeyBinding::new("cmd-a", InputSelectAll, Some("TextInput")),
        KeyBinding::new("ctrl-a", InputSelectAll, Some("TextInput")),
        KeyBinding::new("cmd-v", InputPaste, Some("TextInput")),
        KeyBinding::new("ctrl-v", InputPaste, Some("TextInput")),
        KeyBinding::new("cmd-c", InputCopy, Some("TextInput")),
        KeyBinding::new("ctrl-c", InputCopy, Some("TextInput")),
        KeyBinding::new("cmd-x", InputCut, Some("TextInput")),
        KeyBinding::new("ctrl-x", InputCut, Some("TextInput")),
        KeyBinding::new("home", InputHome, Some("TextInput")),
        KeyBinding::new("end", InputEnd, Some("TextInput")),
        KeyBinding::new("up", InputUp, Some("TextInput")),
        KeyBinding::new("down", InputDown, Some("TextInput")),
        KeyBinding::new("shift-up", InputSelectUp, Some("TextInput")),
        KeyBinding::new("shift-down", InputSelectDown, Some("TextInput")),
    ]);
}

#[cfg(test)]
mod selection {
    use super::edit::click_range;
    use super::*;
    use crate::theme::{Theme, ThemeId};
    use gpui::Modifiers;

    struct Shell {
        focus: FocusHandle,
        input: Entity<TextInput>,
    }

    impl Focusable for Shell {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus.clone()
        }
    }

    impl Render for Shell {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("ri-shell")
                .key_context("RiApp")
                .track_focus(&self.focus)
                .size_full()
                .child(self.input.clone())
        }
    }

    fn field<'a>(
        cx: &'a mut gpui::TestAppContext,
        text: &str,
    ) -> (Entity<TextInput>, &'a mut gpui::VisualTestContext) {
        let (input, cx) = unfocused_field(cx, text);
        input.update_in(cx, |input, window, cx| {
            window.focus(&input.focus_handle, cx);
        });
        (input, cx)
    }

    fn unfocused_field<'a>(
        cx: &'a mut gpui::TestAppContext,
        text: &str,
    ) -> (Entity<TextInput>, &'a mut gpui::VisualTestContext) {
        let (host, cx) = cx.add_window_view(|_, cx| Shell {
            focus: cx.focus_handle(),
            input: cx.new(|cx| {
                TextInput::new(cx, "Type a prompt", Theme::get(ThemeId::Nord), "composer").plain()
            }),
        });
        let input = host.read_with(cx, |host, _| host.input.clone());
        input.update_in(cx, |input, _, cx| input.set_text(text, cx));
        (input, cx)
    }

    fn point_at(input: &TextInput, index: usize) -> Point<Pixels> {
        let layout = input.last_plain.as_ref().expect("plain layout");
        let bounds = input.last_bounds.expect("bounds");
        let line_h = input.last_line_height;
        let pos = plain_position(layout, index, line_h).expect("caret position");
        point(
            bounds.left() + pos.x + px(1.),
            bounds.top() + input.last_center - input.last_scroll_y + pos.y + line_h * 0.5,
        )
    }

    fn click(cx: &mut gpui::VisualTestContext, position: Point<Pixels>, click_count: usize) {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        });
    }

    fn selected(input: &Entity<TextInput>, cx: &mut gpui::VisualTestContext) -> Range<usize> {
        input.read_with(cx, |input, _| input.selected_range.clone())
    }

    #[test]
    fn click_count_picks_a_caret_a_word_or_the_field() {
        assert_eq!(click_range("hello world", 7, 1), 7..7);
        assert_eq!(click_range("hello world", 7, 2), 6..11);
        assert_eq!(click_range("hello world", 2, 2), 0..5);
        assert_eq!(click_range("hello world", 5, 2), 5..6);
        assert_eq!(click_range("hello world", 7, 3), 0..11);
        assert_eq!(click_range("héllo wörld", 1, 2), 0.."héllo".len());
        assert_eq!(click_range("", 0, 2), 0..0);
    }

    #[gpui::test]
    fn one_click_puts_the_caret_where_the_pointer_is(cx: &mut gpui::TestAppContext) {
        let (input, cx) = field(cx, "hello world");
        let position = input.read_with(cx, |input, _| point_at(input, 7));
        click(cx, position, 1);
        assert_eq!(selected(&input, cx), 7..7);
    }

    #[gpui::test]
    fn double_click_selects_the_word_under_the_pointer(cx: &mut gpui::TestAppContext) {
        let (input, cx) = field(cx, "hello world");
        let position = input.read_with(cx, |input, _| point_at(input, 7));
        click(cx, position, 2);
        assert_eq!(selected(&input, cx), 6..11);
    }

    #[gpui::test]
    fn triple_click_selects_the_whole_field(cx: &mut gpui::TestAppContext) {
        let (input, cx) = field(cx, "hello world");
        let position = input.read_with(cx, |input, _| point_at(input, 7));
        click(cx, position, 3);
        assert_eq!(selected(&input, cx), 0..11);
    }

    #[gpui::test]
    fn a_stray_move_keeps_the_word_selected(cx: &mut gpui::TestAppContext) {
        let (input, cx) = field(cx, "hello world");
        let (word, elsewhere) =
            input.read_with(cx, |input, _| (point_at(input, 7), point_at(input, 2)));
        click(cx, word, 2);
        cx.simulate_mouse_move(elsewhere, Some(MouseButton::Left), Modifiers::default());
        assert_eq!(selected(&input, cx), 6..11);
    }

    #[gpui::test]
    fn ctrl_a_selects_the_whole_field(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::app::bind_app_keys(cx));
        let (input, cx) = field(cx, "hello world");
        cx.simulate_keystrokes("ctrl-a");
        assert_eq!(selected(&input, cx), 0..11);
    }

    #[gpui::test]
    fn cmd_a_selects_the_whole_field(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::app::bind_app_keys(cx));
        let (input, cx) = field(cx, "hello world");
        cx.simulate_keystrokes("cmd-a");
        assert_eq!(selected(&input, cx), 0..11);
    }

    #[gpui::test]
    fn copying_a_double_clicked_word_puts_it_on_the_clipboard(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::app::bind_app_keys(cx));
        let (input, cx) = field(cx, "hello world");
        let position = input.read_with(cx, |input, _| point_at(input, 7));
        click(cx, position, 2);
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("world".to_string())
        );
    }

    #[gpui::test]
    fn typing_over_select_all_replaces_everything(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::app::bind_app_keys(cx));
        let (input, cx) = field(cx, "hello world");
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("x");
        assert_eq!(input.read_with(cx, |input, _| input.text()), "x");
    }

    #[gpui::test]
    fn clicking_the_field_then_ctrl_a_selects_everything(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::app::bind_app_keys(cx));
        let (input, cx) = unfocused_field(cx, "hello world");
        let position = input.read_with(cx, |input, _| point_at(input, 7));
        click(cx, position, 1);
        cx.simulate_keystrokes("ctrl-a");
        assert_eq!(selected(&input, cx), 0..11);
    }

    #[gpui::test]
    fn clicking_the_field_then_typing_appends(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::app::bind_app_keys(cx));
        let (input, cx) = unfocused_field(cx, "hello world");
        let position = input.read_with(cx, |input, _| point_at(input, 11));
        click(cx, position, 1);
        cx.simulate_input("!");
        assert_eq!(input.read_with(cx, |input, _| input.text()), "hello world!");
    }

    #[gpui::test]
    fn selected_text_paints_a_wash(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::app::bind_app_keys(cx));
        let (input, cx) = field(cx, "hello world");
        cx.simulate_keystrokes("ctrl-a");
        let quads = input.read_with(cx, |input, _| {
            let layout = input.last_plain.as_ref().expect("plain layout");
            plain_selection_quads(
                layout,
                &input.selected_range,
                input.last_line_height,
                px(0.),
                px(0.),
                px(600.),
            )
        });
        assert!(!quads.is_empty(), "selection painted nothing");
    }
}

#[cfg(test)]
mod tests {
    use super::element::{content_x_for_view, input_scroll, line_box_height, view_x_for_content};
    use gpui::px;

    #[test]
    fn scroll_is_zero_until_the_caret_passes_the_field() {
        assert_eq!(input_scroll(px(0.), px(100.)), px(0.));
        assert_eq!(input_scroll(px(98.), px(100.)), px(0.));
        assert_eq!(input_scroll(px(100.), px(100.)), px(2.));
        assert_eq!(input_scroll(px(140.), px(100.)), px(42.));
    }

    #[test]
    fn click_and_ime_x_use_the_same_scroll() {
        let scroll = input_scroll(px(140.), px(100.));
        assert_eq!(view_x_for_content(px(140.), scroll), px(98.));
        assert_eq!(content_x_for_view(px(10.), scroll), px(52.));
        let content = px(80.);
        assert_eq!(
            content_x_for_view(view_x_for_content(content, scroll), scroll),
            content
        );
    }

    #[test]
    fn composer_keeps_the_original_line_box() {
        assert_eq!(line_box_height(false), px(48.));
        assert_eq!(line_box_height(true), px(20.));
    }

    #[test]
    fn plain_height_grows_until_the_cap() {
        use super::plain::{PLAIN_MAX_H, plain_box_height};
        assert_eq!(plain_box_height(px(20.)), px(48.));
        assert_eq!(plain_box_height(px(48.)), px(48.));
        assert_eq!(plain_box_height(px(80.)), px(80.));
        assert_eq!(plain_box_height(px(200.)), px(PLAIN_MAX_H));
    }

    #[test]
    fn vertical_scroll_keeps_the_caret_line_in_view() {
        use super::plain::reveal_scroll_y;
        let line_h = px(20.);
        let view = px(140.);
        let content = px(200.);
        assert_eq!(
            reveal_scroll_y(px(0.), px(0.), line_h, content, view),
            px(0.)
        );
        assert_eq!(
            reveal_scroll_y(px(0.), px(180.), line_h, content, view),
            px(60.)
        );
        assert_eq!(
            reveal_scroll_y(px(40.), px(50.), line_h, content, view),
            px(40.)
        );
        assert_eq!(
            reveal_scroll_y(px(80.), px(50.), line_h, content, view),
            px(50.)
        );
        assert_eq!(
            reveal_scroll_y(px(500.), px(0.), line_h, content, view),
            px(0.)
        );
    }

    #[test]
    fn paragraphs_keep_a_trailing_newline() {
        use super::plain::plain_paragraphs;
        assert_eq!(plain_paragraphs(""), vec![(0, "")]);
        assert_eq!(plain_paragraphs("abc"), vec![(0, "abc")]);
        assert_eq!(plain_paragraphs("a\nb"), vec![(0, "a"), (2, "b")]);
        assert_eq!(plain_paragraphs("a\n"), vec![(0, "a"), (2, "")]);
        assert_eq!(plain_paragraphs("\n"), vec![(0, ""), (1, "")]);
    }
}
