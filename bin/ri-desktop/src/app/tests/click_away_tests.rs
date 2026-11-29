//! A press away from a menu or popover puts it away.
//!
//! These surfaces are anchored, not modal: the reader opens one from a chip and
//! the next press is usually somewhere else entirely — the transcript, the
//! composer's text, another chip. Escape has always been the keyboard's way
//! out; this is the pointer's. Two presses are not "away", and they are what
//! these tests guard as much as the dismissal itself: the chip that opened the
//! surface (its own toggle is the way out) and the surface itself (that press
//! is the reader using the menu).
//!
//! These need GPUI's `test-support` (debug selectors, simulated input), so the
//! module is compiled behind the `visual-capture` feature like the other
//! whole-app interaction tests.

use gpui::{Entity, Modifiers, Pixels, Point, TestAppContext, VisualTestContext, point, px, size};
use ri_sdk::config::{ProviderCategory, ProviderCredentialKind, ProviderSummary};
use ri_sdk::protocol::{
    ModelSummaryData, ServerMessage, SessionSummaryData, WorkspaceFileData, WorkspaceSummary,
};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{AppPage, AppState, ChatAction};
use crate::transport::{TransportEvent, TransportHandle};

struct Desktop {
    app: Entity<RiApp>,
    inject: async_channel::Sender<TransportEvent>,
}

fn boot(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, inject) = TransportHandle::scripted();
    let (app, cx) =
        cx.add_window_view(|_, cx| RiApp::new_offline(cx, transport, BootstrapConfig::default()));
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    (Desktop { app, inject }, cx)
}

fn push(desktop: &Desktop, cx: &mut VisualTestContext, message: ServerMessage) {
    desktop
        .inject
        .try_send(TransportEvent::message(message))
        .unwrap();
    cx.run_until_parked();
}

fn provider(name: &str) -> ProviderSummary {
    ProviderSummary {
        name: name.into(),
        api_url: "https://example.test/v1".into(),
        category: ProviderCategory::Llm,
        config: None,
        credential_kind: ProviderCredentialKind::ApiKey,
        oauth_status: None,
        cached_model_count: 0,
    }
}

fn model(id: &str, provider: &str) -> ModelSummaryData {
    ModelSummaryData {
        id: id.into(),
        provider: provider.into(),
        owned_by: None,
        context_window: Some(128_000),
        max_tokens: None,
        capabilities: None,
    }
}

/// Eight models over two providers: enough for the menu to grow its filter,
/// which is where a press inside the surface is easiest to aim at.
fn catalog(desktop: &Desktop, cx: &mut VisualTestContext) {
    push(
        desktop,
        cx,
        ServerMessage::ProvidersList {
            providers: vec![provider("openai"), provider("anthropic")],
        },
    );
    push(
        desktop,
        cx,
        ServerMessage::models_list(
            vec![
                model("openai/gpt-5", "openai"),
                model("openai/gpt-5-mini", "openai"),
                model("openai/o3", "openai"),
                model("openai/o4-mini", "openai"),
                model("anthropic/claude-sonnet", "anthropic"),
                model("anthropic/claude-haiku", "anthropic"),
                model("anthropic/claude-opus", "anthropic"),
                model("anthropic/claude-fable", "anthropic"),
            ],
            "openai/gpt-5",
        ),
    );
}

fn session(id: &str) -> SessionSummaryData {
    SessionSummaryData {
        session_id: id.into(),
        name: format!("Session {id}"),
        message_count: 3,
        created_at: "2026-01-01T00:00:00Z".into(),
        is_pinned: false,
        run_state: ri_sdk::message::RunState::Idle,
        workspace_id: "general".into(),
        is_archived: false,
        parent_session_id: None,
        access_mode: Default::default(),
    }
}

fn seed(cx: &mut VisualTestContext, desktop: &Desktop, sessions: Vec<SessionSummaryData>) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.dispatch(ChatAction::SessionsLoaded { sessions }, cx)
        });
    });
    cx.run_until_parked();
}

fn read<T>(cx: &mut VisualTestContext, desktop: &Desktop, read: impl FnOnce(&AppState) -> T) -> T {
    cx.update(|_, cx| read(&desktop.app.read(cx).state))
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

/// A press that belongs to the page: the reading column, well clear of the
/// header above it and the composer below it.
fn away() -> Point<Pixels> {
    point(px(1240.), px(240.))
}

fn press_away(cx: &mut VisualTestContext) {
    let at = away();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn mounted(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.debug_bounds(id).is_some()
}

fn open_model_picker(desktop: &Desktop, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        desktop
            .app
            .update(cx, |app, cx| app.open_model_menu(window, cx));
    });
    cx.run_until_parked();
}

/// The model menu is a picker, not a mode: the press that leaves it is
/// usually on the page behind it.
#[gpui::test]
fn a_press_on_the_page_puts_the_model_picker_away(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    open_model_picker(&desktop, cx);
    assert!(read(cx, &desktop, |state| state.model_menu_open));

    press_away(cx);
    assert!(
        !read(cx, &desktop, |state| state.model_menu_open),
        "a press on the page is the way out"
    );
}

/// The chip is not the page: pressing it again closes what it opened rather
/// than closing and reopening in one press.
#[gpui::test]
fn the_chip_that_opened_the_picker_still_closes_it(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    click(cx, "model-chip");
    assert!(read(cx, &desktop, |state| state.model_menu_open));

    click(cx, "model-chip");
    assert!(
        !read(cx, &desktop, |state| state.model_menu_open),
        "the chip's own toggle is still the way out"
    );
}

/// A press inside the menu is the reader using the menu, not leaving it: the
/// clear row runs, and the menu stays up.
#[gpui::test]
fn a_press_inside_the_menu_is_the_menu(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    catalog(&desktop, cx);
    open_model_picker(&desktop, cx);
    cx.simulate_input("zzzz");
    cx.run_until_parked();
    assert!(mounted(cx, "model-no-match"), "nothing matched");

    click(cx, "model-clear-filter");
    assert_eq!(
        read(cx, &desktop, |state| state.model_query.clone()),
        "",
        "the press reached the row it landed on"
    );
    assert!(
        read(cx, &desktop, |state| state.model_menu_open),
        "and it did not count as a press away"
    );
}

#[gpui::test]
fn a_press_on_the_page_puts_the_header_menu_away(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    click(cx, "add-action");
    assert!(read(cx, &desktop, |state| state.header_menu_open));

    press_away(cx);
    assert!(!read(cx, &desktop, |state| state.header_menu_open));
}

#[gpui::test]
fn a_press_on_the_page_puts_the_access_popover_away(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    click(cx, "composer-access-chip");
    assert!(read(cx, &desktop, |state| state.access_menu_open));

    press_away(cx);
    assert!(!read(cx, &desktop, |state| state.access_menu_open));
}

/// A row's menu is the same surface as a picker, one row smaller: a press
/// anywhere else closes it and leaves the row where it was.
#[gpui::test]
fn a_press_on_the_page_puts_a_session_rows_menu_away(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, vec![session("act-1")]);

    click(cx, "more-act-1");
    assert!(mounted(cx, "session-menu-act-1"));

    press_away(cx);
    assert!(!mounted(cx, "session-menu-act-1"), "the menu is gone");
    assert!(mounted(cx, "act-1"), "and the row it belonged to is not");
    assert!(
        read(cx, &desktop, |state| state.session_menu.is_none()),
        "no row owns an open menu"
    );
}

/// A confirmation came from the row's menu and sits over it: answering it is
/// not a press away from the menu, which is still there when it closes.
#[gpui::test]
fn a_press_inside_a_confirmation_leaves_the_row_menu_alone(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed(cx, &desktop, vec![session("act-1")]);

    click(cx, "more-act-1");
    click(cx, "delete-act-1");
    assert!(mounted(cx, "delete-session-modal"));

    click(cx, "cancel-delete-session");
    assert!(!mounted(cx, "delete-session-modal"));
    assert!(
        mounted(cx, "session-menu-act-1"),
        "cancelling puts the reader back where they were"
    );
}

fn file(name: &str, size: u64) -> WorkspaceFileData {
    WorkspaceFileData {
        path: format!("shared/{name}"),
        name: name.into(),
        size,
        mime: String::new(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    }
}

/// The files pane with a workspace and two rows: enough for the sort control
/// to be drawn and for a row to have a `⋯`.
fn seed_files(cx: &mut VisualTestContext, desktop: &Desktop) {
    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.dispatch(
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
                cx,
            );
            app.dispatch(
                ChatAction::SetActiveWorkspace {
                    workspace_id: Some("proj-a".into()),
                },
                cx,
            );
            app.dispatch(
                ChatAction::SetPage {
                    page: AppPage::Files,
                },
                cx,
            );
            app.dispatch(
                ChatAction::WorkspaceFilesLoaded {
                    files: vec![file("a.png", 900), file("b.txt", 100)],
                },
                cx,
            );
        });
    });
    cx.run_until_parked();
}

/// The files pane's own menus are the same surface: the sort list closes on a
/// press anywhere else, and the pane stays on the order it was showing.
#[gpui::test]
fn a_press_on_the_page_puts_the_files_sort_menu_away(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed_files(cx, &desktop);

    click(cx, "files-sort");
    assert!(mounted(cx, "files-sort-menu"));

    press_away(cx);
    assert!(!mounted(cx, "files-sort-menu"));
    assert!(
        mounted(cx, "files-sort"),
        "the control that opened it stays on the pane"
    );
}

/// A file row's `⋯` menu is the one in the pane that hangs over other rows: a
/// press on one of those closes it and selects nothing.
#[gpui::test]
fn a_press_on_the_page_puts_a_file_rows_menu_away(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    seed_files(cx, &desktop);

    click(cx, "more-file-shared/a.png");
    assert!(mounted(cx, "file-menu-shared/a.png"));

    press_away(cx);
    assert!(!mounted(cx, "file-menu-shared/a.png"));
    assert!(
        read(cx, &desktop, |state| state.file_menu.is_none()),
        "no row owns an open menu"
    );
}
