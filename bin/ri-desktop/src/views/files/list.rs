use super::meta::format_size_quiet;
use super::*;
use crate::callbacks::OutsidePress;
use crate::components::{
    EmptyAction, MenuRow, click_away, empty_state, menu_row, menu_shell, row_action,
};
use crate::theme::Frost;
use crate::views::sessions::relative_when;
use gpui::deferred;
use ri_sdk::protocol::{WorkspaceFileData, WorkspaceSummary};
use std::rc::Rc;

/// Row actions for one file. All take the file's path.
struct FileRowHandlers {
    on_view: StrHandler,
    on_download: StrHandler,
    on_copy_path: StrHandler,
    /// Ask before deleting: the confirmation is what deletes.
    on_request_delete: StrHandler,
    /// Open or close this row's menu.
    on_menu: StrHandler,
    /// A press away from this row's menu: put it away.
    on_press_away: OutsidePress,
}

/// The handlers the row's menu needs.
struct FileMenuHandlers {
    on_view: StrHandler,
    on_download: StrHandler,
    on_copy_path: StrHandler,
    on_request_delete: StrHandler,
}

/// The order the pane draws in. A comparator over the list already in hand, so
/// changing the order never asks the server for anything.
pub(super) fn sorted_files(
    mut files: Vec<WorkspaceFileData>,
    sort: FileSort,
) -> Vec<WorkspaceFileData> {
    files.sort_by(|a, b| match sort {
        FileSort::Name => a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.path.cmp(&b.path)),
        // Newest first: a file the server has no timestamp for sorts last
        // rather than pretending to be new.
        FileSort::Newest => b
            .updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        FileSort::Size => b
            .size
            .cmp(&a.size)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
    });
    files
}

/// The type glyph in a tinted tile. The glyph carries the type on its own: the
/// tile's tint is never the only thing that says what a file is.
fn file_tile(theme: Theme, kind: FileKind) -> impl IntoElement {
    div()
        .size(px(28.))
        .flex_shrink_0()
        .rounded(px(6.))
        .bg(theme.secondary)
        .flex()
        .items_center()
        .justify_center()
        .child(icon_at(kind.icon(), ICON_SM).text_color(theme.muted_foreground))
}

/// `PNG · 248 KB · 2h ago`, dropping the stamp when the server did not send one
/// rather than inventing an age.
fn file_meta(name: &str, mime: &str, size: u64, updated_at: &str) -> String {
    let word = file_type_word(name, mime);
    let when = relative_when(updated_at);
    if when.is_empty() {
        format!("{word} · {}", format_size_quiet(size))
    } else {
        format!("{word} · {} · {when} ago", format_size_quiet(size))
    }
}

/// The row menu: the harmless actions first, then the one that ends the file.
fn file_menu(
    theme: Theme,
    frost: Frost,
    path: &str,
    handlers: FileMenuHandlers,
) -> impl IntoElement {
    let FileMenuHandlers {
        on_view,
        on_download,
        on_copy_path,
        on_request_delete,
    } = handlers;
    let bind = |cb: StrHandler| {
        let id = path.to_string();
        let cb = cb.clone();
        Rc::new(
            move |e: &gpui::ClickEvent, w: &mut gpui::Window, cx: &mut gpui::App| {
                cb(id.clone(), e, w, cx)
            },
        ) as ClickHandler
    };
    let selector = format!("file-menu-{path}");
    menu_shell(format!("file-menu-{path}"), theme, frost, FILE_MENU_WIDTH)
        .debug_selector(move || selector)
        .absolute()
        .top(px(30.))
        .right(px(0.))
        .child(menu_row(
            theme,
            MenuRow::action(format!("view-file-{path}"), Icon::FileText, "View"),
            bind(on_view),
        ))
        .child(menu_row(
            theme,
            MenuRow::action(
                format!("download-file-menu-{path}"),
                Icon::Download,
                "Download",
            ),
            bind(on_download),
        ))
        .child(menu_row(
            theme,
            MenuRow::plain(format!("copy-path-{path}"), "Copy path"),
            bind(on_copy_path),
        ))
        .child(div().mx(px(4.)).my(px(3.)).h(px(1.)).bg(theme.border))
        .child(menu_row(
            theme,
            MenuRow::destructive(format!("del-file-{path}"), Icon::Trash2, "Delete"),
            bind(on_request_delete),
        ))
}

/// The row menu is narrower than a picker: it carries labels, not context.
const FILE_MENU_WIDTH: f32 = 176.;
pub(super) fn file_list(
    theme: Theme,
    state: &AppState,
    query: &str,
    files: Vec<WorkspaceFileData>,
    has_workspace: bool,
    handlers: &FilesHandlers,
) -> impl IntoElement {
    let folder_workspaces: Vec<WorkspaceSummary> = state
        .workspaces
        .iter()
        .filter(|w| w.id != "general" && !w.root_dir.trim().is_empty())
        .cloned()
        .collect();
    let selected_path = state.file_preview.as_ref().map(|p| p.path.clone());
    // One quoted form of the filter, so the empty state names exactly what the
    // reader typed.
    let trimmed = query.trim().to_string();
    div()
        .id("file-list")
        .flex_1()
        .min_h_0()
        .min_w_0()
        .overflow_y_scroll()
        .when(!has_workspace, |el| {
            el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Open a workspace folder to browse uploaded files."),
                    )
                    .children(folder_workspaces.into_iter().map(|w| {
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("· {}", w.name))
                    })),
            )
        })
        .when(has_workspace && state.workspace_files.is_empty(), |el| {
            el.child(empty_state(
                theme,
                "upload-empty-files",
                Icon::Paperclip,
                "No files in this workspace yet.".to_string(),
                Some("Upload a file to share it with the agent.".to_string()),
                Some(EmptyAction {
                    label: "Upload a file",
                    shortcut: None,
                    handler: handlers.on_upload.clone(),
                }),
            ))
        })
        .when(
            has_workspace && !state.workspace_files.is_empty() && files.is_empty(),
            {
                let trimmed = trimmed.clone();
                let clear = handlers.on_clear_query.clone();
                move |el| {
                    el.child(empty_state(
                        theme,
                        "files-no-match",
                        Icon::Search,
                        format!("No files match “{trimmed}”."),
                        Some("The file may be in another workspace.".to_string()),
                        Some(EmptyAction {
                            label: "Clear search",
                            shortcut: None,
                            handler: clear,
                        }),
                    ))
                }
            },
        )
        .children(sorted_files(files, state.file_sort).into_iter().map({
            let on_open = handlers.on_open.clone();
            let on_view = handlers.on_view.clone();
            let on_download = handlers.on_download.clone();
            let on_copy_path = handlers.on_copy_path.clone();
            let on_ask_delete = handlers.on_ask_delete.clone();
            let on_file_menu = handlers.on_file_menu.clone();
            let on_press_away = handlers.on_press_away.clone();
            let open_menu = state.file_menu.clone();
            let frost = state.frost;
            let selected_path = selected_path.clone();
            move |file| {
                let selected = selected_path.as_deref().is_some_and(|s| s == file.path);
                let menu_open = open_menu.as_deref() == Some(file.path.as_str());
                file_row(
                    theme,
                    frost,
                    file,
                    selected,
                    menu_open,
                    on_open.clone(),
                    FileRowHandlers {
                        on_view: on_view.clone(),
                        on_download: on_download.clone(),
                        on_copy_path: on_copy_path.clone(),
                        on_request_delete: on_ask_delete.clone(),
                        on_menu: on_file_menu.clone(),
                        on_press_away: on_press_away.clone(),
                    },
                )
            }
        }))
}

/// One file row: a type glyph in a tinted tile, the name, and
/// `PNG · 248 KB · 2h ago`.
///
/// The row itself opens the preview. Download and the row's `⋯` menu wait for a
/// hover or a focus, so the row stays two lines at 280px and the destructive
/// item is never the neighbour of a harmless one.
fn file_row(
    theme: Theme,
    frost: Frost,
    file: WorkspaceFileData,
    selected: bool,
    menu_open: bool,
    on_open: StrHandler,
    handlers: FileRowHandlers,
) -> impl IntoElement {
    let FileRowHandlers {
        on_view,
        on_download,
        on_copy_path,
        on_request_delete,
        on_menu,
        on_press_away,
    } = handlers;
    let path = file.path.clone();
    let kind = file_kind(&file.name, &file.mime);
    let meta = file_meta(&file.name, &file.mime, file.size, &file.updated_at);
    let selector = format!("file-{}", file.path);
    let open: ClickHandler = {
        let cb = on_open;
        let id = path.clone();
        Rc::new(move |e, w, cx| cb(id.clone(), e, w, cx))
    };
    let more: ClickHandler = {
        let cb = on_menu;
        let id = path.clone();
        Rc::new(move |e, w, cx| cb(id.clone(), e, w, cx))
    };
    let download: ClickHandler = {
        let cb = on_download.clone();
        let id = path.clone();
        Rc::new(move |e, w, cx| cb(id.clone(), e, w, cx))
    };
    div()
        .id(selector.clone())
        .debug_selector({
            let selector = selector.clone();
            move || selector
        })
        .group("file-row")
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .gap(px(8.))
        .py(px(7.))
        .px(px(8.))
        .rounded(px(8.))
        .when(selected, |el| el.bg(theme.accent))
        .hover(|s| s.bg(theme.accent))
        .child(file_tile(theme, kind))
        .child(
            div()
                .id(format!("open-{path}"))
                .debug_selector({
                    let selector = format!("open-{path}");
                    move || selector
                })
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(1.))
                .cursor_pointer()
                .on_click(move |e, w, cx| open(e, w, cx))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .font_family(FONT_SANS)
                        .text_size(px(13.))
                        .text_color(theme.foreground)
                        .child(file.name.clone()),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(meta),
                ),
        )
        .child(
            // The actions never take part in the row's two-line layout: they
            // sit over its right edge, so a narrow column cannot wrap them into
            // a third line.
            // The row's actions and the menu they open are one anchor: the
            // `⋯` toggles it, a press on the menu uses it, and a press
            // anywhere else puts it away.
            click_away(menu_open, on_press_away)
                .relative()
                .flex_shrink_0()
                .h(px(28.))
                .flex()
                .items_center()
                .justify_end()
                .child(
                    div()
                        .absolute()
                        .right_0()
                        .top_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(row_action(
                            format!("download-file-{path}"),
                            theme,
                            "Download",
                            menu_open,
                            "file-row",
                            download,
                            div()
                                .whitespace_nowrap()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child("Download"),
                        ))
                        .child(row_action(
                            format!("more-file-{path}"),
                            theme,
                            "File actions",
                            menu_open,
                            "file-row",
                            more,
                            icon_at(Icon::MoreHorizontal, ICON_SM)
                                .text_color(theme.muted_foreground),
                        )),
                )
                .when(menu_open, move |el| {
                    el.child(deferred(file_menu(
                        theme,
                        frost,
                        &path,
                        FileMenuHandlers {
                            on_view,
                            on_download,
                            on_copy_path,
                            on_request_delete,
                        },
                    )))
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::{file_meta, sorted_files};
    use crate::state::FileSort;
    use ri_sdk::protocol::WorkspaceFileData;

    fn file(name: &str, size: u64, updated_at: &str) -> WorkspaceFileData {
        WorkspaceFileData {
            path: format!("shared/{name}"),
            name: name.into(),
            size,
            mime: String::new(),
            updated_at: updated_at.into(),
        }
    }

    fn names(files: &[WorkspaceFileData]) -> Vec<&str> {
        files.iter().map(|file| file.name.as_str()).collect()
    }

    /// Three orders over the same list: an answer each, and the same answer
    /// twice — a comparator that is not stable would move a row on every frame.
    #[test]
    fn the_three_orders_agree_with_themselves() {
        let files = vec![
            file("beta.txt", 100, "2026-03-01T00:00:00Z"),
            file("Alpha.png", 900, "2026-01-01T00:00:00Z"),
            file("gamma.md", 400, "2026-02-01T00:00:00Z"),
        ];
        assert_eq!(
            names(&sorted_files(files.clone(), FileSort::Name)),
            vec!["Alpha.png", "beta.txt", "gamma.md"],
            "name ignores case"
        );
        assert_eq!(
            names(&sorted_files(files.clone(), FileSort::Newest)),
            vec!["beta.txt", "gamma.md", "Alpha.png"]
        );
        assert_eq!(
            names(&sorted_files(files.clone(), FileSort::Size)),
            vec!["Alpha.png", "gamma.md", "beta.txt"]
        );
        for sort in FileSort::ALL {
            assert_eq!(
                names(&sorted_files(files.clone(), sort)),
                names(&sorted_files(files.clone(), sort)),
                "{sort:?} does not depend on the order it starts from"
            );
        }
    }

    /// A file the server sent no timestamp for sorts last rather than first: an
    /// absent date is not a new one.
    #[test]
    fn a_file_with_no_timestamp_does_not_claim_to_be_new() {
        let files = vec![
            file("stamped.txt", 10, "2026-01-01T00:00:00Z"),
            file("undated.txt", 10, ""),
        ];
        assert_eq!(
            names(&sorted_files(files, FileSort::Newest)),
            vec!["stamped.txt", "undated.txt"]
        );
    }

    /// Line two is one line: type, size, and the age when the server sent one.
    #[test]
    fn the_metadata_line_names_the_type_the_size_and_the_age() {
        assert_eq!(
            file_meta("photo.png", "image/png", 253_952, ""),
            "PNG · 248 KB"
        );
        let stamped = file_meta("photo.png", "image/png", 253_952, "2026-01-01T00:00:00Z");
        assert!(
            stamped.starts_with("PNG · 248 KB · "),
            "a stamped file names its age: {stamped}"
        );
        assert!(stamped.ends_with(" ago"));
        assert_eq!(file_meta("notes.md", "", 400, ""), "MD · 400 B");
    }
}
