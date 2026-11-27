use super::meta::format_size;
use super::*;
use crate::state::FilePreview;

pub(super) fn file_preview_pane(
    theme: Theme,
    preview: FilePreview,
    handlers: &FilesHandlers,
) -> impl IntoElement {
    let kind = file_kind_label(&preview.name, &preview.mime).to_string();
    let inline_text = is_inline_text_previewable(&preview.name, &preview.mime);
    let placeholder = preview_placeholder_for_kind(&preview.name, &preview.mime, preview.size);
    let loading = preview.body == "Loading...";
    let fetch_error = !loading
        && !inline_text
        && preview.body != "(binary or too large to preview)"
        && preview.body.chars().count() < 300;
    div()
        .id("file-preview")
        .h(px(320.))
        .overflow_y_scroll()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.card)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .mb_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(kind),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(preview.name.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_shrink_1()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!(
                                    "{} · {}",
                                    format_size(preview.size),
                                    preview.mime.clone(),
                                )),
                        ),
                )
                .child(
                    div()
                        .id("close-file-preview")
                        .flex_shrink_0()
                        .px_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent))
                        .on_click({
                            let cb = handlers.on_close_preview.clone();
                            move |e, w, cx| cb(e, w, cx)
                        })
                        // Electron's preview header dismisses with a literal
                        // glyph, not a Lucide icon (`FilesPage.tsx`).
                        .child("✕"),
                ),
        )
        .when(loading, |el| {
            el.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Loading..."),
            )
        })
        .when(!loading && placeholder.is_some(), |el| {
            let text = placeholder.clone().unwrap_or_default();
            el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(text),
                    )
                    .when(fetch_error, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.destructive)
                                .child(preview.body.clone()),
                        )
                    }),
            )
        })
        .when(!loading && placeholder.is_none(), |el| {
            let lang = crate::syntax::Language::from_path(&preview.path)
                .or_else(|| crate::syntax::Language::from_path(&preview.name))
                .unwrap_or(crate::syntax::Language::Plain);
            let palette = crate::theme::SyntaxPalette::for_theme(&theme);
            let highlighted =
                crate::syntax::cached_highlight(&preview.body, lang, None, false, false);
            let body_str = highlighted.source.as_ref();
            let line_count = highlighted.line_ranges.len();
            let gutter_w = if line_count >= 1000 {
                px(36.)
            } else if line_count >= 100 {
                px(30.)
            } else {
                px(24.)
            };
            el.child(
                div()
                    .id("file-preview-code")
                    .w_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .font_family(FONT_MONO)
                    .text_xs()
                    .line_height(px(18.))
                    .text_color(theme.foreground)
                    .flex()
                    .flex_col()
                    .children(highlighted.line_ranges.iter().enumerate().map(
                        |(index, &(l_start, l_end))| {
                            let line = &body_str[l_start as usize..l_end as usize];
                            let spans = highlighted.line_spans(index);
                            let content: gpui::AnyElement = if spans.is_empty() {
                                line.to_string().into_any_element()
                            } else {
                                gpui::StyledText::new(line.to_string())
                                    .with_highlights(crate::syntax::resolve_styles(spans, palette))
                                    .into_any_element()
                            };
                            div()
                                .min_h(px(18.))
                                .flex()
                                .flex_nowrap()
                                .child(
                                    div()
                                        .w(gutter_w)
                                        .flex_shrink_0()
                                        .pr(px(10.))
                                        .text_right()
                                        .text_color(theme.muted_foreground.opacity(0.5))
                                        .child(format!("{}", index + 1)),
                                )
                                .child(div().whitespace_nowrap().child(content))
                        },
                    )),
            )
        })
        .child(
            div()
                .mt_2()
                .flex()
                .justify_end()
                .gap_3()
                .child(
                    div()
                        .id("preview-view-file")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .on_click({
                            let cb = handlers.on_view.clone();
                            let path = preview.path.clone();
                            move |e, w, cx| cb(path.clone(), e, w, cx)
                        })
                        .child("View"),
                )
                .child(
                    div()
                        .id("preview-download-file")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .on_click({
                            let cb = handlers.on_download.clone();
                            let path = preview.path;
                            move |e, w, cx| cb(path.clone(), e, w, cx)
                        })
                        .child("Download"),
                ),
        )
}
