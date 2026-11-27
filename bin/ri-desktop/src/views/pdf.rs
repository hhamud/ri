use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    div, px,
};

use crate::state::AppState;
use crate::theme::{FONT_MONO, FONT_SANS, Theme};

pub fn pdf_panel(
    theme: Theme,
    state: &AppState,
    on_close: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    on_refresh: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let Some(session) = state.current_session() else {
        return div().id("pdf-empty");
    };
    let Some(panel) = session.pdf_panel.clone() else {
        return div().id("pdf-empty");
    };
    div()
        .id("pdf-panel")
        .w(px(380.))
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
                .justify_between()
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("PDF"),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .id("refresh-pdf")
                                .text_sm()
                                .cursor_pointer()
                                .text_color(theme.muted_foreground)
                                .on_click(on_refresh)
                                .child("Refresh"),
                        )
                        .child(
                            div()
                                .id("close-pdf")
                                .text_sm()
                                .cursor_pointer()
                                .text_color(theme.muted_foreground)
                                .on_click(on_close)
                                .child("Close"),
                        ),
                ),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .px_3()
                .py_2()
                .font_family(FONT_MONO)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(panel.path.clone()),
        )
        .child(
            div()
                .id("pdf-fields")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .children(panel.fields.into_iter().map(|field| {
                    div()
                        .id(field.name.clone())
                        .mb_2()
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(field.name.clone()),
                        )
                        .child(
                            div()
                                .p_2()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.input)
                                .font_family(FONT_SANS)
                                .text_sm()
                                .text_color(theme.foreground)
                                .child(if field.value.is_empty() {
                                    " ".to_string()
                                } else {
                                    field.value
                                }),
                        )
                })),
        )
        .child(
            div()
                .p_3()
                .flex()
                .gap_2()
                .child(action(theme, "pdf-save", "Save"))
                .child(action(theme, "pdf-refresh", "Refresh")),
        )
        .child(
            div()
                .px_3()
                .pb_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Page rasterization is unfinished; field list is live."),
        )
}

fn action(theme: Theme, id: &'static str, label: &'static str) -> impl IntoElement {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .bg(theme.secondary)
        .text_color(theme.secondary_foreground)
        .text_sm()
        .cursor_pointer()
        .child(label)
}
