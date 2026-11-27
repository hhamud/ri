use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    div, prelude::*, px,
};

use crate::state::AppState;
use crate::theme::{ARTIFACT_EVIDENCE_BREAKPOINT, FONT_MONO, FONT_SANS, Theme};

pub fn artifact_workspace(
    theme: Theme,
    state: &AppState,
    window_width: f32,
    on_close: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let Some(session) = state.current_session() else {
        return div().id("artifact-empty");
    };
    let Some(artifact) = session.artifact.clone() else {
        return div().id("artifact-empty");
    };
    let stack = window_width < ARTIFACT_EVIDENCE_BREAKPOINT;
    let evidence = artifact.evidence.clone();
    let active = state.selected_evidence_id.clone();
    div()
        .id("artifact-workspace")
        .h_full()
        .flex()
        .flex_col()
        .when(!stack, |el| el.flex_row())
        .border_l_1()
        .border_color(theme.border)
        .bg(theme.surface_chrome(state.frost))
        .w(px(if stack { 360. } else { 640. }))
        .child(
            div()
                .flex_1()
                .min_w_0()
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
                                .child(artifact.title.clone()),
                        )
                        .child(
                            div()
                                .id("close-artifact")
                                .flex_shrink_0()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .cursor_pointer()
                                .on_click(on_close)
                                .child("Close"),
                        ),
                )
                .child(
                    div()
                        .id("artifact-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_3()
                        .font_family(FONT_SANS)
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(artifact.content.clone()),
                ),
        )
        .child(
            div()
                .id("artifact-evidence")
                .when(stack, |el| {
                    el.w_full().max_h(px(220.)).flex_shrink_0().border_t_1()
                })
                .when(!stack, |el| el.w(px(300.)).flex_shrink_0().border_l_1())
                .border_color(theme.border)
                .min_h_0()
                .min_w_0()
                .overflow_y_scroll()
                .p_2()
                .children(evidence.into_iter().map(|item| {
                    let selected = active.as_deref() == Some(item.id.as_str());
                    div()
                        .id(item.id.clone())
                        .p_2()
                        .mb_1()
                        .rounded_md()
                        .bg(if selected { theme.accent } else { theme.card })
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.ring)
                                .child(item.id.clone()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.foreground)
                                .child(item.claim_text.clone()),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .font_family(FONT_MONO)
                                .child(item.source.url.clone()),
                        )
                })),
        )
}
