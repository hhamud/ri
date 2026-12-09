use gpui::{
    CursorStyle, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, div, prelude::*, px,
};

use crate::callbacks::ClickHandler;
use crate::components::TextInput;
use crate::platform::browser::embedded::EmbeddedBrowser;
use crate::state::{AppState, BrowserWidth};
use crate::theme::{BROWSER_RESIZE_HANDLE, FONT_SANS, Theme};

#[derive(Clone)]
pub struct BrowserPane {
    pub host: EmbeddedBrowser,
    pub width: BrowserWidth,
    pub drawing: PaneDrawing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneDrawing {
    Painted,
    Hidden,
}

pub struct BrowserHandlers {
    pub on_go: ClickHandler,
    pub on_back: ClickHandler,
    pub on_forward: ClickHandler,
    pub on_close: ClickHandler,
    pub on_open_external: ClickHandler,
}

pub fn browser_panel(
    theme: Theme,
    state: &AppState,
    pane: BrowserPane,
    address: gpui::Entity<TextInput>,
    handlers: BrowserHandlers,
) -> impl IntoElement {
    let BrowserPane {
        host,
        width,
        drawing,
    } = pane;
    let BrowserHandlers {
        on_go,
        on_back,
        on_forward,
        on_close,
        on_open_external,
    } = handlers;
    let Some(session) = state.current_session() else {
        return div().id("browser-empty");
    };
    let Some(panel) = session.browser_panel.clone() else {
        return div().id("browser-empty");
    };
    let location = host.location(state.active_session_id.as_deref().unwrap_or_default());
    div()
        .id("browser-panel")
        .debug_selector(|| "browser-panel".into())
        .w(px(width.px()))
        .flex_shrink_0()
        .h_full()
        .border_l_1()
        .border_color(theme.border)
        .bg(theme.surface_chrome(state.frost))
        .flex()
        .flex_col()
        .child(
            div()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(if panel.title.is_empty() {
                            "Browser".into()
                        } else {
                            panel.title.clone()
                        }),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .id("open-external-browser")
                                .flex_shrink_0()
                                .text_sm()
                                .cursor_pointer()
                                .text_color(theme.info)
                                .on_click(move |event, window, cx| {
                                    on_open_external(event, window, cx)
                                })
                                .child("Open"),
                        )
                        .child(
                            div()
                                .id("close-browser")
                                .flex_shrink_0()
                                .text_sm()
                                .cursor_pointer()
                                .text_color(theme.muted_foreground)
                                .on_click(move |event, window, cx| on_close(event, window, cx))
                                .child("Close"),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .child(
                    div()
                        .id("browser-back")
                        .text_sm()
                        .text_color(if location.can_go_back {
                            theme.info
                        } else {
                            theme.muted_foreground
                        })
                        .when(location.can_go_back, |el| {
                            el.cursor_pointer()
                                .on_click(move |e, w, cx| on_back(e, w, cx))
                        })
                        .child("←"),
                )
                .child(
                    div()
                        .id("browser-forward")
                        .text_sm()
                        .text_color(if location.can_go_forward {
                            theme.info
                        } else {
                            theme.muted_foreground
                        })
                        .when(location.can_go_forward, |el| {
                            el.cursor_pointer()
                                .on_click(move |e, w, cx| on_forward(e, w, cx))
                        })
                        .child("→"),
                )
                .child(div().flex_1().min_w_0().child(address))
                .child(
                    div()
                        .id("browser-go")
                        .cursor_pointer()
                        .text_color(theme.info)
                        .on_click(move |event, window, cx| on_go(event, window, cx))
                        .child("Go"),
                ),
        )
        .when(drawing == PaneDrawing::Painted, |el| {
            el.child(browser_content(
                host,
                state.active_session_id.clone().unwrap_or_default(),
                panel.url,
                theme,
            ))
        })
}

#[cfg(target_os = "macos")]
fn browser_content(
    host: EmbeddedBrowser,
    session: String,
    url: String,
    _theme: Theme,
) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| host.paint(&session, &url, bounds, window),
    )
    .w_full()
    .min_h_0()
    .flex_1()
}

#[cfg(not(target_os = "macos"))]
fn browser_content(
    _host: EmbeddedBrowser,
    _session: String,
    _url: String,
    theme: Theme,
) -> impl IntoElement {
    div().flex_1().p_4().text_sm().text_color(theme.muted_foreground)
        .child("Embedded browsing is currently available on macOS. Use Open to view this page in your system browser.")
}

pub fn browser_resize_handle(
    theme: Theme,
    on_drag_move: impl Fn(&gpui::DragMoveEvent<()>, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .id("browser-resize-handle")
        .debug_selector(|| "browser-resize-handle".into())
        .w(px(BROWSER_RESIZE_HANDLE))
        .h_full()
        .flex_shrink_0()
        .cursor(CursorStyle::ResizeLeftRight)
        .hover(move |el| el.bg(theme.info))
        .on_drag((), |_, _, _, cx| cx.new(|_| BrowserResizeGhost))
        .on_drag_move(on_drag_move)
}

struct BrowserResizeGhost;

impl Render for BrowserResizeGhost {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}
