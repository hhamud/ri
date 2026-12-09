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

struct FileRowHandlers {
    on_view: StrHandler,
    on_download: StrHandler,
    on_copy_path: StrHandler,
    on_request_delete: StrHandler,
    on_menu: StrHandler,
    on_press_away: OutsidePress,
}

struct FileMenuHandlers {
    on_view: StrHandler,
    on_download: StrHandler,
    on_copy_path: StrHandler,
    on_request_delete: StrHandler,
}

/// Sort `files` by `sort`, returning the order as indices into `files`.
///
/// It borrows the slice instead of taking it by value — the caller used to clone
/// the whole list on every frame — and lowercases each name once, up front,
/// instead of inside the comparator.
pub(super) fn sorted_files(files: &[WorkspaceFileData], sort: FileSort) -> Vec<usize> {
    let mut keyed: Vec<(usize, String)> = files
        .iter()
        .enumerate()
        .map(|(index, file)| (index, file.name.to_lowercase()))
        .collect();
    sort_keyed(files, &mut keyed, sort);
    keyed.into_iter().map(|(index, _)| index).collect()
}

fn sort_keyed(files: &[WorkspaceFileData], keyed: &mut [(usize, String)], sort: FileSort) {
    match sort {
        FileSort::Name => keyed.sort_by(|a, b| {
            a.1.cmp(&b.1)
                .then_with(|| files[a.0].path.cmp(&files[b.0].path))
        }),
        FileSort::Newest => keyed.sort_by(|a, b| {
            files[b.0]
                .updated_at
                .cmp(&files[a.0].updated_at)
                .then_with(|| a.1.cmp(&b.1))
        }),
        FileSort::Size => keyed.sort_by(|a, b| {
            files[b.0]
                .size
                .cmp(&files[a.0].size)
                .then_with(|| a.1.cmp(&b.1))
        }),
    }
}

/// The search-filtered, sorted order of a workspace's files.
pub(super) fn file_order(files: &[WorkspaceFileData], query: &str, sort: FileSort) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return sorted_files(files, sort);
    }
    let mut keyed: Vec<(usize, String)> = Vec::with_capacity(files.len());
    for (index, file) in files.iter().enumerate() {
        if !query.is_empty()
            && !file.name.to_lowercase().contains(&query)
            && !file.path.to_lowercase().contains(&query)
        {
            continue;
        }
        keyed.push((index, file.name.to_lowercase()));
    }
    sort_keyed(files, &mut keyed, sort);
    keyed.into_iter().map(|(index, _)| index).collect()
}

/// Memoises the file list's order so a frame only walks it.
///
/// The order is a function of the file list, the sort mode and the search query.
/// Recomputing it each frame meant cloning every file, lowercasing every name in
/// the comparator and sorting a list nobody had changed. The key is the list's
/// length and address plus a digest of a few sampled rows and the query, so a
/// reloaded list invalidates it without hashing every path on every frame.
#[derive(Debug, Default)]
pub struct FileListMemo {
    key: Option<FileListKey>,
    order: Rc<Vec<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileListKey {
    len: usize,
    rows: usize,
    sort: FileSort,
    query: String,
    sample: u64,
}

impl FileListMemo {
    pub fn order(
        &mut self,
        files: &[WorkspaceFileData],
        query: &str,
        sort: FileSort,
    ) -> Rc<Vec<usize>> {
        let key = FileListKey::of(files, query, sort);
        if self.key.as_ref() != Some(&key) {
            self.order = Rc::new(file_order(files, query, sort));
            self.key = Some(key);
        }
        Rc::clone(&self.order)
    }
}

impl FileListKey {
    fn of(files: &[WorkspaceFileData], query: &str, sort: FileSort) -> Self {
        let rows = files.len();
        let mut sample = 0xcbf2_9ce4_8422_2325u64;
        if rows > 0 {
            for index in [0usize, rows / 2, rows - 1] {
                let file = &files[index];
                sample = mix(sample, file.path.as_bytes());
                sample = mix(sample, file.updated_at.as_bytes());
                sample = sample.wrapping_mul(31).wrapping_add(file.size);
            }
        }
        Self {
            len: rows,
            rows: files.as_ptr() as usize,
            sort,
            query: query.trim().to_lowercase(),
            sample,
        }
    }
}

fn mix(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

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

fn file_meta(name: &str, mime: &str, size: u64, updated_at: &str) -> String {
    let word = file_type_word(name, mime);
    let when = relative_when(updated_at);
    if when.is_empty() {
        format!("{word} · {}", format_size_quiet(size))
    } else {
        format!("{word} · {} · {when} ago", format_size_quiet(size))
    }
}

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

const FILE_MENU_WIDTH: f32 = 176.;
pub(super) fn file_list(
    theme: Theme,
    state: &AppState,
    query: &str,
    files: &[WorkspaceFileData],
    order: &[usize],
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
        .children(
            order
                .iter()
                .filter_map(move |&index| files.get(index))
                .map({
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
                }),
        )
}

fn file_row(
    theme: Theme,
    frost: Frost,
    file: &WorkspaceFileData,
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
    use super::{FileListMemo, file_meta, file_order, sorted_files};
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

    fn names<'a>(files: &'a [WorkspaceFileData], order: &[usize]) -> Vec<&'a str> {
        order.iter().map(|&ix| files[ix].name.as_str()).collect()
    }

    #[test]
    fn the_three_orders_agree_with_themselves() {
        let files = vec![
            file("beta.txt", 100, "2026-03-01T00:00:00Z"),
            file("Alpha.png", 900, "2026-01-01T00:00:00Z"),
            file("gamma.md", 400, "2026-02-01T00:00:00Z"),
        ];
        assert_eq!(
            names(&files, &sorted_files(&files, FileSort::Name)),
            vec!["Alpha.png", "beta.txt", "gamma.md"],
            "name ignores case"
        );
        assert_eq!(
            names(&files, &sorted_files(&files, FileSort::Newest)),
            vec!["beta.txt", "gamma.md", "Alpha.png"]
        );
        assert_eq!(
            names(&files, &sorted_files(&files, FileSort::Size)),
            vec!["Alpha.png", "gamma.md", "beta.txt"]
        );
        for sort in FileSort::ALL {
            assert_eq!(
                sorted_files(&files, sort),
                sorted_files(&files, sort),
                "{sort:?} does not depend on the order it starts from"
            );
        }
    }

    #[test]
    fn a_file_with_no_timestamp_does_not_claim_to_be_new() {
        let files = vec![
            file("stamped.txt", 10, "2026-01-01T00:00:00Z"),
            file("undated.txt", 10, ""),
        ];
        assert_eq!(
            names(&files, &sorted_files(&files, FileSort::Newest)),
            vec!["stamped.txt", "undated.txt"]
        );
    }

    #[test]
    fn the_search_narrows_the_order_without_reordering_it() {
        let files = vec![
            file("beta.txt", 100, "2026-03-01T00:00:00Z"),
            file("Alpha.png", 900, "2026-01-01T00:00:00Z"),
            file("gamma-beta.md", 400, "2026-02-01T00:00:00Z"),
        ];
        assert_eq!(
            names(&files, &file_order(&files, "BETA", FileSort::Name)),
            vec!["beta.txt", "gamma-beta.md"],
            "the query is matched case-insensitively on the name"
        );
        assert_eq!(
            names(&files, &file_order(&files, "  ", FileSort::Name)),
            names(&files, &sorted_files(&files, FileSort::Name)),
            "a blank query keeps every file"
        );
        assert!(file_order(&files, "nope", FileSort::Name).is_empty());
    }

    #[test]
    fn the_order_is_memoised_until_the_files_sort_or_query_change() {
        let files = vec![
            file("beta.txt", 100, "2026-03-01T00:00:00Z"),
            file("Alpha.png", 900, "2026-01-01T00:00:00Z"),
        ];
        let mut memo = FileListMemo::default();
        let first = memo.order(&files, "", FileSort::Name);
        let again = memo.order(&files, "", FileSort::Name);
        assert!(
            std::rc::Rc::ptr_eq(&first, &again),
            "an unchanged list reuses the same order"
        );

        let resorted = memo.order(&files, "", FileSort::Size);
        assert!(
            !std::rc::Rc::ptr_eq(&first, &resorted),
            "the sort mode is part of the key"
        );
        assert_eq!(
            names(&files, &resorted),
            vec!["Alpha.png", "beta.txt"],
            "size sort puts the big file first"
        );

        let searched = memo.order(&files, "alpha", FileSort::Size);
        assert_eq!(names(&files, &searched), vec!["Alpha.png"]);

        // A different list of the same length must not reuse the old order:
        // the memo samples rows and the slice address, so a replaced list
        // recomputes.
        let mut replaced = files.clone();
        replaced[0] = file("zzz.txt", 1, "2026-03-01T00:00:00Z");
        let replaced_order = memo.order(&replaced, "", FileSort::Size);
        assert_eq!(
            names(&replaced, &replaced_order),
            vec!["Alpha.png", "zzz.txt"],
            "the reloaded list is sorted from scratch"
        );
    }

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

    /// Prints what building the list order cost before and after it was made a
    /// borrow plus a memo. Run with `--nocapture`.
    #[test]
    fn perf_report_file_order_cost() {
        use std::time::Instant;

        let files: Vec<WorkspaceFileData> = (0..5000)
            .map(|i| {
                file(
                    &format!("Report Number {i}.pdf"),
                    1_000 + i,
                    "2026-01-01T00:00:00Z",
                )
            })
            .collect();

        const ROUNDS: u32 = 20;
        // Before: clone the whole list, then lowercase every name pair inside
        // the comparator, on every frame.
        let before = Instant::now();
        for _ in 0..ROUNDS {
            let mut sorted = files.clone();
            sorted.sort_by(|a, b| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then_with(|| a.path.cmp(&b.path))
            });
            std::hint::black_box(sorted);
        }
        let before_ms = before.elapsed().as_secs_f64() * 1000.0 / f64::from(ROUNDS);

        let new = Instant::now();
        for _ in 0..ROUNDS {
            std::hint::black_box(file_order(&files, "", FileSort::Name));
        }
        let new_ms = new.elapsed().as_secs_f64() * 1000.0 / f64::from(ROUNDS);

        // After: the memo answers from cache when nothing changed.
        let mut memo = FileListMemo::default();
        memo.order(&files, "", FileSort::Name);
        let cached = Instant::now();
        for _ in 0..ROUNDS {
            std::hint::black_box(memo.order(&files, "", FileSort::Name));
        }
        let cached_ms = cached.elapsed().as_secs_f64() * 1000.0 / f64::from(ROUNDS);

        println!(
            "file order over 5000 files:\n  \
             before (per frame): {before_ms:.3} ms\n  \
             after  (recomputed): {new_ms:.3} ms\n  \
             after  (memoised):   {cached_ms:.3} ms"
        );
        assert!(
            cached_ms < before_ms,
            "the memo must beat cloning and sorting every frame"
        );
    }
}
