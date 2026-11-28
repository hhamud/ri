use crate::callbacks::{ClickHandler, FileSortHandler, OutsidePress, StrHandler};

use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    deferred, div, prelude::*, px,
};
use std::rc::Rc;

use crate::app::{
    FileKind, file_kind, file_kind_label, file_type_word, is_inline_text_previewable,
    preview_placeholder_for_kind,
};
use crate::components::{
    ICON_MD, ICON_SM, ICON_XS, Icon, MenuRow, click_away, icon_at, menu_row, menu_shell,
};
use crate::state::{AppState, FileSort};
use crate::theme::{FONT_MONO, FONT_SANS, Theme};

mod list;
mod meta;
mod preview;
/// The sort menu carries labels, not context: it is narrower than a picker.
const SORT_MENU_WIDTH: f32 = 132.;
use list::file_list;
use meta::{file_delete_all_modal, file_delete_modal};
use preview::file_preview_pane;

#[derive(Clone)]
pub struct FilesHandlers {
    pub on_open: StrHandler,
    pub on_view: StrHandler,
    pub on_download: StrHandler,
    pub on_close_preview: ClickHandler,
    /// Delete the file the confirmation names. Only the confirmation calls
    /// this: no row action reaches it directly.
    pub on_delete: StrHandler,
    /// Ask before deleting one file.
    pub on_ask_delete: StrHandler,
    pub on_cancel_delete: ClickHandler,
    /// Copy one file's workspace path.
    pub on_copy_path: StrHandler,
    /// Open or close one row's `⋯` menu.
    pub on_file_menu: StrHandler,
    /// Reorder the list.
    pub on_sort: FileSortHandler,
    /// Open or close the pane header's sort menu.
    pub on_sort_menu: ClickHandler,
    pub on_refresh: ClickHandler,
    pub on_upload: ClickHandler,
    pub on_delete_all: ClickHandler,
    pub on_confirm_delete_all: ClickHandler,
    pub on_cancel_delete_all: ClickHandler,
    pub on_back: ClickHandler,
    /// Empty the files filter, from the no-match empty state.
    pub on_clear_query: ClickHandler,
    /// A press away from a row's `⋯` menu or the sort menu: put it away, the
    /// way Escape does.
    pub on_press_away: OutsidePress,
}

pub fn files_page(
    theme: Theme,
    state: &AppState,
    search: impl IntoElement,
    handlers: FilesHandlers,
) -> impl IntoElement {
    let query = state.file_query.trim().to_lowercase();
    let files: Vec<_> = state
        .workspace_files
        .iter()
        .filter(|f| {
            query.is_empty()
                || f.name.to_lowercase().contains(&query)
                || f.path.to_lowercase().contains(&query)
        })
        .cloned()
        .collect();
    let workspace_label = state
        .active_workspace_id
        .clone()
        .filter(|id| id != "general" && !id.is_empty());
    let has_workspace = workspace_label.is_some();
    let uploading = state.files_uploading;
    div()
        .id("files")
        .w_full()
        .h_full()
        .min_h_0()
        .min_w_0()
        .overflow_hidden()
        // Mock `.files`: 8px 12px 12px. Width stays with the parent slot (320px,
        // or narrower when the overlay is `min(320px, 100%)`).
        .pt(px(8.))
        .px(px(12.))
        .pb(px(12.))
        .bg(theme.surface_chrome(state.frost))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .id("files-head")
                .flex()
                .items_center()
                .gap(px(8.))
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .my(px(4.))
                        .mx(px(8.))
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.))
                        .text_color(theme.foreground)
                        .child("Files"),
                )
                .child(
                    // No pane-width argument here. The mock hides this above 800px,
                    // where the column is reserved. Showing it at every width avoids
                    // a caller change and still covers the narrow overlay.
                    div()
                        .id("files-close")
                        .flex_shrink_0()
                        .h(px(28.))
                        .px(px(8.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                        .on_click({
                            let cb = handlers.on_back.clone();
                            move |e, w, cx| cb(e, w, cx)
                        })
                        .child("Close files"),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(2.))
                .min_w_0()
                .child(
                    div()
                        .id("files-back")
                        .flex_shrink_0()
                        .h(px(28.))
                        .px(px(8.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent))
                        .on_click({
                            let cb = handlers.on_back.clone();
                            move |e, w, cx| cb(e, w, cx)
                        })
                        .child(
                            icon_at(Icon::ArrowLeft, ICON_MD).text_color(theme.muted_foreground),
                        ),
                )
                .when(has_workspace, |el| {
                    el.child(
                        div()
                            .id("upload-files")
                            .flex_shrink_0()
                            .h(px(28.))
                            .px(px(8.))
                            .rounded(px(8.))
                            .flex()
                            .items_center()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                            .on_click({
                                let cb = handlers.on_upload.clone();
                                move |e, w, cx| cb(e, w, cx)
                            })
                            .child(if uploading { "Uploading..." } else { "Upload" }),
                    )
                })
                .child(
                    div()
                        .id("refresh-files")
                        .flex_shrink_0()
                        .h(px(28.))
                        .px(px(8.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                        .on_click({
                            let cb = handlers.on_refresh.clone();
                            move |e, w, cx| cb(e, w, cx)
                        })
                        .child("Refresh"),
                )
                .when(files.len() > 1, |el| {
                    // The order is a view of the same list, so the control is
                    // drawn here and never asks the server for anything.
                    let sort = state.file_sort;
                    let open = state.file_sort_menu_open;
                    let on_sort = handlers.on_sort.clone();
                    let on_press_away = handlers.on_press_away.clone();
                    el.child(
                        // The sort control and the list it opens: a press on
                        // either is the menu, a press anywhere else is not.
                        click_away(open, on_press_away)
                            .relative()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("files-sort")
                                    .debug_selector(|| "files-sort".to_string())
                                    .h(px(28.))
                                    .px(px(8.))
                                    .rounded(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .whitespace_nowrap()
                                    .text_size(px(12.))
                                    .role(gpui::Role::Button)
                                    .aria_label("Sort files")
                                    .when(open, |el| el.bg(theme.accent))
                                    .text_color(theme.muted_foreground)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                                    .on_click({
                                        let cb = handlers.on_sort_menu.clone();
                                        move |e, w, cx| cb(e, w, cx)
                                    })
                                    .child(format!("Sort: {}", sort.label()))
                                    .child(
                                        icon_at(Icon::ChevronDown, ICON_XS)
                                            .text_color(theme.muted_foreground),
                                    ),
                            )
                            .when(open, move |el| {
                                el.child(deferred(
                                    menu_shell(
                                        "files-sort-menu",
                                        theme,
                                        state.frost,
                                        SORT_MENU_WIDTH,
                                    )
                                    .debug_selector(|| "files-sort-menu".to_string())
                                    .absolute()
                                    .top(px(32.))
                                    .left(px(0.))
                                    .children(
                                        FileSort::ALL.into_iter().map(|option| {
                                            let on_sort = on_sort.clone();
                                            menu_row(
                                                theme,
                                                MenuRow::choice(
                                                    format!(
                                                        "sort-{}",
                                                        option.label().to_lowercase()
                                                    ),
                                                    option.label(),
                                                    option == sort,
                                                ),
                                                Rc::new(move |e, w, cx| on_sort(option, e, w, cx)),
                                            )
                                        }),
                                    ),
                                ))
                            }),
                    )
                })
                .when(has_workspace && !files.is_empty(), |el| {
                    el.child(
                        div()
                            .id("delete-all-files")
                            .flex_shrink_0()
                            .h(px(28.))
                            .px(px(8.))
                            .rounded(px(8.))
                            .flex()
                            .items_center()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(theme.destructive)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.accent))
                            .on_click({
                                let cb = handlers.on_delete_all.clone();
                                move |e, w, cx| cb(e, w, cx)
                            })
                            .child("Delete All"),
                    )
                }),
        )
        .child(search)
        .when(uploading, |el| {
            el.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Uploading..."),
            )
        })
        .when_some(state.attach_error.clone(), |el, err| {
            el.child(div().text_xs().text_color(theme.destructive).child(err))
        })
        .child(file_list(
            theme,
            state,
            &query,
            files,
            has_workspace,
            &handlers,
        ))
        .when_some(state.file_preview.clone(), |el, preview| {
            el.child(file_preview_pane(theme, preview, &handlers))
        })
        .when(state.file_delete_all_confirm, |el| {
            el.child(file_delete_all_modal(
                theme,
                state.workspace_files.len(),
                state.workspace_files.iter().map(|file| file.size).sum(),
                handlers.on_confirm_delete_all.clone(),
                handlers.on_cancel_delete_all.clone(),
            ))
        })
        .when_some(state.file_delete.clone(), |el, request| {
            let path = request.path.clone();
            let confirm: ClickHandler = {
                let cb = handlers.on_delete.clone();
                Rc::new(move |e, w, cx| cb(path.clone(), e, w, cx))
            };
            el.child(file_delete_modal(
                theme,
                request.name.clone(),
                confirm,
                handlers.on_cancel_delete.clone(),
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::meta::{format_size, format_size_quiet};

    #[test]
    fn file_sizes_match_the_panel_and_the_quiet_row() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size_quiet(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size_quiet(512), "512 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size_quiet(1024), "1 KB");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size_quiet(1536), "2 KB");
        assert_eq!(format_size(1_048_576), "1.0 MB");
        assert_eq!(format_size_quiet(1_048_576), "1.0 MB");
    }
}
