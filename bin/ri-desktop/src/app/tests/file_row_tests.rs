//! The file row: a type tile, one metadata line, and actions that wait for a
//! hover or a focus behind one labelled menu. Delete asks first.
//!
//! These need GPUI's `test-support` (debug selectors, simulated input), so the
//! module is compiled behind the `visual-capture` feature like the other
//! whole-app interaction tests.

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{
    ClientMessage, WorkspaceFileActionPayload, WorkspaceFileData, WorkspaceSummary,
};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{ChatAction, FileSort};
use crate::transport::TransportHandle;

fn file(name: &str, size: u64, updated_at: &str) -> WorkspaceFileData {
    WorkspaceFileData {
        path: format!("shared/{name}"),
        name: name.into(),
        size,
        mime: if name.ends_with(".png") {
            "image/png".into()
        } else {
            String::new()
        },
        updated_at: updated_at.into(),
    }
}

struct Desktop {
    app: Entity<RiApp>,
    transport: TransportHandle,
}

fn boot(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, _inject) = TransportHandle::scripted();
    let transport_for_app = transport.clone();
    let (app, cx) = cx.add_window_view(|_, cx| {
        RiApp::new_offline(cx, transport_for_app, BootstrapConfig::default())
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    (Desktop { app, transport }, cx)
}

fn dispatch(app: &Entity<RiApp>, cx: &mut VisualTestContext, action: ChatAction) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.dispatch(action, cx));
    });
    cx.run_until_parked();
}

/// The pane lists files for the active workspace, so the seed names one.
///
/// The workspace has no root directory on purpose: the shell looks a branch up
/// with `git` whenever the active root changes, and a real subprocess in a test
/// is activity on a thread the test scheduler does not own.
fn seed(cx: &mut VisualTestContext, desktop: &Desktop, files: Vec<WorkspaceFileData>) {
    dispatch(
        &desktop.app,
        cx,
        ChatAction::WorkspacesLoaded {
            workspaces: vec![WorkspaceSummary {
                id: "proj-a".into(),
                name: "Alpha".into(),
                description: String::new(),
                root_dir: String::new(),
                ssh_command: String::new(),
                session_count: 0,
                open_todo_count: 0,
                due_todo_count: 0,
                updated_at: "2026-01-01T00:00:00Z".into(),
            }],
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveWorkspace {
            workspace_id: Some("proj-a".into()),
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetPage {
            page: crate::state::AppPage::Files,
        },
    );
    dispatch(&desktop.app, cx, ChatAction::WorkspaceFilesLoaded { files });
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing rendered control {id}"));
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

fn mounted(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.debug_bounds(id).is_some()
}

/// Recorded deletes as their paths.
fn deleted(transport: &TransportHandle) -> Vec<String> {
    transport
        .take_recorded()
        .into_iter()
        .filter_map(|message| match message {
            ClientMessage::WorkspaceFileAction {
                action: WorkspaceFileActionPayload::DeleteWorkspaceFile { path, .. },
            } => Some(path),
            _ => None,
        })
        .collect()
}

/// The order the pane draws, read off the rendered rows.
fn drawn(cx: &mut VisualTestContext, names: &[&'static str]) -> Vec<&'static str> {
    let mut rows: Vec<(f32, &'static str)> = names
        .iter()
        .filter_map(|name| {
            // `debug_bounds` is keyed by a `'static` selector; the row's own is
            // built from the path, so the lookup leaks one for the test.
            let selector: &'static str = Box::leak(format!("file-shared/{name}").into_boxed_str());
            cx.debug_bounds(selector)
                .map(|bounds| (f32::from(bounds.origin.y), *name))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, name)| name).collect()
}

/// At rest a row is a name and one metadata line: the harmless actions and the
/// destructive one wait for a hover or a focus, behind one labelled control.
#[gpui::test]
fn the_row_actions_wait_behind_one_labelled_menu(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(
        cx,
        &desktop,
        vec![file("invoice.png", 253_952, "2026-01-01T00:00:00Z")],
    );

    assert!(mounted(cx, "file-shared/invoice.png"));
    assert!(!mounted(cx, "view-file-shared/invoice.png"));
    assert!(!mounted(cx, "del-file-shared/invoice.png"));

    click(cx, "more-file-shared/invoice.png");
    assert!(mounted(cx, "file-menu-shared/invoice.png"));
    assert!(mounted(cx, "view-file-shared/invoice.png"));
    assert!(mounted(cx, "download-file-menu-shared/invoice.png"));
    assert!(mounted(cx, "copy-path-shared/invoice.png"));
    assert!(mounted(cx, "del-file-shared/invoice.png"));

    // Delete sits below every harmless action, below a rule.
    let copy = cx.debug_bounds("copy-path-shared/invoice.png").unwrap();
    let delete = cx.debug_bounds("del-file-shared/invoice.png").unwrap();
    assert!(
        delete.origin.y >= copy.origin.y + copy.size.height,
        "the rule separates delete from the harmless actions"
    );
}

/// Deleting asks, names the file, and only then sends the command.
#[gpui::test]
fn deleting_a_file_asks_first_and_names_it(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, vec![file("invoice.png", 248_000, "")]);
    desktop.transport.take_recorded();

    click(cx, "more-file-shared/invoice.png");
    click(cx, "del-file-shared/invoice.png");
    assert!(mounted(cx, "delete-file-modal"));
    assert!(
        deleted(&desktop.transport).is_empty(),
        "opening the confirmation deletes nothing"
    );
    let request = cx.update(|_, cx| desktop.app.read(cx).state.file_delete.clone());
    assert_eq!(request.expect("a pending confirmation").name, "invoice.png");

    click(cx, "cancel-delete-file");
    assert!(!mounted(cx, "delete-file-modal"));
    assert!(deleted(&desktop.transport).is_empty());
    assert!(mounted(cx, "file-shared/invoice.png"));

    click(cx, "del-file-shared/invoice.png");
    click(cx, "confirm-delete-file");
    assert_eq!(
        deleted(&desktop.transport),
        vec!["shared/invoice.png".to_string()]
    );
    assert!(!mounted(cx, "delete-file-modal"));
}

/// The sort control reorders the list in place: no round trip, and the order it
/// is on is stated on the control.
#[gpui::test]
fn the_sort_control_reorders_the_list_in_place(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(
        cx,
        &desktop,
        vec![
            file("b.txt", 100, "2026-03-01T00:00:00Z"),
            file("a.png", 900, "2026-01-01T00:00:00Z"),
            file("c.md", 400, "2026-02-01T00:00:00Z"),
        ],
    );
    desktop.transport.take_recorded();

    let names = ["a.png", "b.txt", "c.md"];
    assert_eq!(drawn(cx, &names), vec!["a.png", "b.txt", "c.md"]);
    assert!(mounted(cx, "files-sort"));

    click(cx, "files-sort");
    assert!(mounted(cx, "files-sort-menu"));
    click(cx, "sort-newest");
    assert!(!mounted(cx, "files-sort-menu"));
    assert_eq!(drawn(cx, &names), vec!["b.txt", "c.md", "a.png"]);

    click(cx, "files-sort");
    click(cx, "sort-size");
    assert_eq!(drawn(cx, &names), vec!["a.png", "c.md", "b.txt"]);

    // A local comparator: the server is never asked for a different order.
    let sent = desktop.transport.take_recorded();
    assert!(
        !sent
            .iter()
            .any(|message| matches!(message, ClientMessage::WorkspaceFileAction { .. })),
        "sorting sends nothing"
    );
    assert_eq!(
        cx.update(|_, cx| desktop.app.read(cx).state.file_sort),
        FileSort::Size
    );
}
