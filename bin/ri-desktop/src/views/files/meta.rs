use super::*;
use crate::callbacks::ClickHandler;
use gpui::InteractiveElement;

/// Confirm deleting one file. The row menu asks for this: the file is gone from
/// the workspace once it runs, so the destructive item is never the one click
/// away from View.
pub(super) fn file_delete_modal(
    theme: Theme,
    name: String,
    on_confirm: ClickHandler,
    on_cancel: ClickHandler,
) -> impl IntoElement {
    div()
        .id("delete-file-modal")
        .debug_selector(|| "delete-file-modal".to_string())
        .absolute()
        .inset_0()
        .bg(gpui::rgba(0x00000088))
        .flex()
        .items_center()
        .justify_center()
        .on_click({
            let cb = on_cancel.clone();
            move |event, window, cx| {
                cx.stop_propagation();
                cb(event, window, cx)
            }
        })
        .child(
            div()
                .id("delete-file-card")
                .w(px(380.))
                .p_5()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .flex()
                .flex_col()
                .gap_3()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("Delete “{name}”?")),
                )
                .child(div().text_xs().text_color(theme.muted_foreground).child(
                    "This removes the file from the workspace for everyone. This cannot be undone.",
                ))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            div()
                                .id("cancel-delete-file")
                                .debug_selector(|| "cancel-delete-file".to_string())
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .text_xs()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .on_click(move |e, w, cx| on_cancel(e, w, cx))
                                .child("Cancel"),
                        )
                        .child(
                            div()
                                .id("confirm-delete-file")
                                .debug_selector(|| "confirm-delete-file".to_string())
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .text_xs()
                                .text_color(theme.destructive_foreground)
                                .bg(theme.destructive)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .on_click(move |e, w, cx| on_confirm(e, w, cx))
                                .child("Delete file"),
                        ),
                ),
        )
}

pub(super) fn file_delete_all_modal(
    theme: Theme,
    count: usize,
    bytes: u64,
    on_confirm: ClickHandler,
    on_cancel: ClickHandler,
) -> impl IntoElement {
    div()
        .id("delete-all-files-modal")
        .absolute()
        .inset_0()
        .bg(gpui::rgba(0x00000088))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(380.))
                .p_5()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Delete all workspace files?"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "This will permanently delete {count} file{} ({}). This cannot be undone.",
                            if count == 1 { "" } else { "s" },
                            format_size(bytes),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            div()
                                .id("cancel-delete-all-files")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .text_xs()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .on_click(move |e, w, cx| on_cancel(e, w, cx))
                                .child("Cancel"),
                        )
                        .child(
                            div()
                                .id("confirm-delete-all-files")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .text_xs()
                                .text_color(theme.destructive)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .on_click(move |e, w, cx| on_confirm(e, w, cx))
                                .child("Delete All"),
                        ),
                ),
        )
}

pub(super) fn format_size(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f32 / 1_048_576.0)
    } else if bytes >= 1_024 {
        format!("{:.1} KB", bytes as f32 / 1_024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Row metadata: `PNG · 248 KB · 2h ago` reads at 11px, so the unit is the one
/// a reader recognises rather than the login of the old mock.
pub(super) fn format_size_quiet(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f32 / 1_048_576.0)
    } else if bytes >= 1_024 {
        format!("{} KB", (bytes as f32 / 1_024.0).round() as u64)
    } else {
        format!("{bytes} B")
    }
}
