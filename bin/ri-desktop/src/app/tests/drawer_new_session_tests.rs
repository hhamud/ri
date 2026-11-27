//! Property tests for the **New session** control at the top of the drawer's
//! workspace view. Contract: `specs/new-session-in-workspace-view.md`.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{
    ClientMessage, PromptMode, ServerMessage, SessionSummaryData, WorkspaceSummary,
};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{AppPage, ChatAction, ConnectionStatus, MessageRole, PROJECTS_LIST_KEY};
use crate::transport::{TransportEvent, TransportHandle};

fn workspace(id: &str, name: &str) -> WorkspaceSummary {
    WorkspaceSummary {
        id: id.into(),
        name: name.into(),
        description: String::new(),
        root_dir: format!("/tmp/{id}"),
        ssh_command: String::new(),
        session_count: 0,
        open_todo_count: 0,
        due_todo_count: 0,
        updated_at: "2026-01-01T00:00:00Z".into(),
    }
}

fn session(id: &str, workspace_id: &str) -> SessionSummaryData {
    SessionSummaryData {
        session_id: id.into(),
        name: id.into(),
        message_count: 1,
        created_at: "2026-01-01T00:00:00Z".into(),
        is_pinned: false,
        run_state: ri_sdk::message::RunState::Idle,
        workspace_id: workspace_id.into(),
        is_archived: false,
        parent_session_id: None,
        access_mode: Default::default(),
    }
}

struct Desktop {
    app: Entity<RiApp>,
    transport: TransportHandle,
    inject: async_channel::Sender<TransportEvent>,
}

fn boot<'a>(cx: &'a mut TestAppContext) -> (Desktop, &'a mut VisualTestContext) {
    cx.update(bind_app_keys);
    let (transport, inject) = TransportHandle::scripted();
    let transport_for_app = transport.clone();
    let (app, cx) = cx.add_window_view(|_, cx| {
        RiApp::new_offline(cx, transport_for_app, BootstrapConfig::default())
    });
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    (
        Desktop {
            app,
            transport,
            inject,
        },
        cx,
    )
}

fn dispatch(app: &Entity<RiApp>, cx: &mut VisualTestContext, action: ChatAction) {
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.dispatch(action, cx));
    });
    cx.run_until_parked();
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

fn hover(cx: &mut VisualTestContext, id: &'static str) {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing rendered control {id}"));
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    cx.run_until_parked();
}

fn mounted(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.debug_bounds(id).is_some()
}

fn push(desktop: &Desktop, cx: &mut VisualTestContext, event: TransportEvent) {
    desktop.inject.try_send(event).unwrap();
    cx.run_until_parked();
}

fn authenticated(session_id: &str) -> TransportEvent {
    TransportEvent::message(ServerMessage::authenticated_with_thinking(
        session_id,
        "fixture-model",
        "high",
        Some("general".into()),
        true,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CreateTarget {
    General,
    Workspace(String),
}

/// Every command the New session control emitted. Any other command is a
/// contract violation, not noise: the recorded queue is cleared before the
/// click that produces these.
fn create_commands(transport: &TransportHandle) -> Vec<CreateTarget> {
    transport
        .take_recorded()
        .into_iter()
        .map(|message| match message {
            ClientMessage::NewSession => CreateTarget::General,
            ClientMessage::NewSessionInWorkspace { workspace_id } => {
                CreateTarget::Workspace(workspace_id)
            }
            other => panic!("unexpected command from the New session control: {other:?}"),
        })
        .collect()
}

/// Three workspaces: `proj-a` and `proj-b` each with a session, `proj-c` with
/// none, plus `sess-g` in the general workspace. Nothing is chosen, so the
/// drawer opens on the default workspace view.
fn load(desktop: &Desktop, cx: &mut VisualTestContext) {
    dispatch(
        &desktop.app,
        cx,
        ChatAction::WorkspacesLoaded {
            workspaces: vec![
                workspace("proj-a", "Alpha"),
                workspace("proj-b", "Beta"),
                workspace("proj-c", "Gamma"),
            ],
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SessionsLoaded {
            sessions: vec![
                session("sess-a", "proj-a"),
                session("sess-b", "proj-b"),
                session("sess-g", ""),
            ],
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetPage {
            page: AppPage::Chat,
        },
    );
}

/// The projects list, reached from the workspace card.
fn open_projects(cx: &mut VisualTestContext) {
    click(cx, "all-projects");
}

/// Open workspace W's own view: the projects list, then its name.
fn choose(cx: &mut VisualTestContext, id: &'static str) {
    open_projects(cx);
    click(cx, id);
}

fn collapsed(desktop: &Desktop, cx: &mut VisualTestContext) -> std::collections::HashSet<String> {
    cx.read_entity(&desktop.app, |app, _| {
        app.state.collapsed_workspaces.clone()
    })
}

fn active_workspace(desktop: &Desktop, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(&desktop.app, |app, _| app.state.active_workspace_id.clone())
}

fn active_session(desktop: &Desktop, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone())
}

/// Rendered top edge of a mounted control, in window coordinates.
fn top(cx: &mut VisualTestContext, id: &'static str) -> f32 {
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing rendered control {id}"));
    f32::from(bounds.origin.y)
}

/// R1: rendered order — every id is mounted and sits strictly below the
/// previous one.
fn ascending(cx: &mut VisualTestContext, ids: &[&'static str]) {
    let mut previous: Option<(&'static str, f32)> = None;
    for id in ids {
        let y = top(cx, id);
        if let Some((prev_id, prev_y)) = previous {
            assert!(
                y > prev_y,
                "{id} renders at y={y}, not below {prev_id} at y={prev_y}"
            );
        }
        previous = Some((id, y));
    }
}

/// R1: the workspace view renders the control first, then the workspace card,
/// then the day-grouped list (or its empty note), then Archived — with and
/// without sessions in the shown workspace, and re-entered from the projects
/// list.
#[gpui::test]
fn p1_placement_precedes_the_card_list_and_archived(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);

    // The drawer opens on the workspace view with all workspaces listed.
    assert!(!collapsed(&desktop, cx).contains(PROJECTS_LIST_KEY));
    assert!(mounted(cx, "new-session-top"));
    ascending(
        cx,
        &[
            "new-session-top",
            "all-projects",
            "sess-g",
            "archived-section",
        ],
    );

    // A chosen workspace with sessions: same order, now under its own card.
    choose(cx, "choose-proj-b");
    assert_eq!(active_workspace(&desktop, cx).as_deref(), Some("proj-b"));
    assert!(mounted(cx, "new-session-top"));
    ascending(
        cx,
        &[
            "new-session-top",
            "all-projects",
            "sess-b",
            "archived-section",
        ],
    );

    // An empty workspace still shows the control, above its "No sessions yet."
    choose(cx, "choose-proj-c");
    assert!(mounted(cx, "new-session-top"));
    assert!(mounted(cx, "drawer-empty-active"));
    assert!(!mounted(cx, "sess-b"));
    ascending(
        cx,
        &[
            "new-session-top",
            "all-projects",
            "drawer-empty-active",
            "archived-section",
        ],
    );
}

/// R6: the projects list carries no New session row at all — not at the top of
/// the drawer, and not inside an expanded block. Its blocks keep the hover `+`,
/// and choosing a workspace brings the top row back.
#[gpui::test]
fn p2_projects_list_has_no_new_session_row(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    open_projects(cx);

    assert!(collapsed(&desktop, cx).contains(PROJECTS_LIST_KEY));
    assert!(!mounted(cx, "new-session-top"));
    // Expanded by default: named-with-sessions, the empty `proj-c`, `general`.
    assert!(!mounted(cx, "new-session-in-proj-a"));
    assert!(!mounted(cx, "new-session-in-proj-b"));
    assert!(!mounted(cx, "new-session-in-proj-c"));
    assert!(!mounted(cx, "new-session-in-general"));

    // The only row control a block mounts is the header's hover `+`; it never
    // turns into a New session row.
    hover(cx, "toggle-proj-b");
    assert!(mounted(cx, "new-in-proj-b"));
    assert!(!mounted(cx, "new-session-in-proj-b"));

    // Collapsing the block does not introduce one either.
    click(cx, "toggle-proj-b");
    assert!(!mounted(cx, "new-session-in-proj-b"));
    assert!(!mounted(cx, "new-session-top"));

    click(cx, "toggle-proj-b");
    // Still in the projects list: choosing a workspace leaves it and brings the
    // top row back.
    click(cx, "choose-proj-b");
    assert!(mounted(cx, "new-session-top"));
}

/// R2, R4, R7: the control creates in the workspace its card names — not in some
/// other workspace, and not in the previously active one — while deciding no
/// workspace itself, changing no selection, and agreeing with the header `+`.
#[gpui::test]
fn p3_targets_the_workspace_the_card_names(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    choose(cx, "choose-proj-b");
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveSession {
            session_id: "sess-b".into(),
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetPage {
            page: AppPage::Settings,
        },
    );
    let before = collapsed(&desktop, cx);
    desktop.transport.take_recorded();

    click(cx, "new-session-top");

    assert_eq!(
        create_commands(&desktop.transport),
        vec![CreateTarget::Workspace("proj-b".into())]
    );
    assert_eq!(active_workspace(&desktop, cx).as_deref(), Some("proj-b"));
    assert_eq!(active_session(&desktop, cx).as_deref(), Some("sess-b"));
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.page),
        AppPage::Chat
    );
    assert_eq!(
        collapsed(&desktop, cx),
        before,
        "the click must not collapse or reopen anything"
    );

    // A different workspace: the command follows the card, so the control is
    // bound to what it is shown under rather than to a fixed target.
    choose(cx, "choose-proj-a");
    desktop.transport.take_recorded();
    click(cx, "new-session-top");
    assert_eq!(
        create_commands(&desktop.transport),
        vec![CreateTarget::Workspace("proj-a".into())]
    );

    // R7: the header `+` is a distinct control that issues the same command.
    assert!(mounted(cx, "new-session"));
    desktop.transport.take_recorded();
    click(cx, "new-session");
    let from_header = create_commands(&desktop.transport);
    assert_eq!(from_header, vec![CreateTarget::Workspace("proj-a".into())]);
}

/// R3 partition: with no workspace chosen, and with the `general` workspace
/// showing, the control issues a plain `NewSession` and never an in-workspace
/// command for `general`.
#[gpui::test]
fn p4_unbound_views_issue_a_plain_new_session(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);

    assert_eq!(active_workspace(&desktop, cx), None);
    desktop.transport.take_recorded();
    click(cx, "new-session-top");
    assert_eq!(
        create_commands(&desktop.transport),
        vec![CreateTarget::General]
    );

    choose(cx, "choose-general");
    assert_eq!(active_workspace(&desktop, cx).as_deref(), Some("general"));
    desktop.transport.take_recorded();
    click(cx, "new-session-top");
    assert_eq!(
        create_commands(&desktop.transport),
        vec![CreateTarget::General]
    );
}

fn transcript(
    app: &Entity<RiApp>,
    cx: &mut VisualTestContext,
    session_id: &str,
) -> Vec<(MessageRole, String)> {
    cx.read_entity(app, |app, _| {
        app.state
            .session_states
            .get(session_id)
            .map(|session| {
                session
                    .messages
                    .iter()
                    .map(|message| (message.role, message.content.clone()))
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// R5: the reply is adopted exactly as for the other creation controls: the new
/// session becomes active with an empty transcript, and the following list binds
/// the active workspace to it while the older session keeps its messages.
#[gpui::test]
fn p5_reply_adopts_the_session_created_here(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    choose(cx, "choose-proj-b");
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetStatus {
            status: ConnectionStatus::Connected,
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetActiveSession {
            session_id: "sess-b".into(),
        },
    );
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SendMessage {
            session_id: "sess-b".into(),
            content: "keep me".into(),
            mode: Some(PromptMode::Steer),
            artifact_chip: None,
            content_blocks: None,
        },
    );
    desktop.transport.take_recorded();

    click(cx, "new-session-top");
    assert_eq!(
        create_commands(&desktop.transport),
        vec![CreateTarget::Workspace("proj-b".into())]
    );

    push(&desktop, cx, authenticated("created-1"));
    assert_eq!(active_session(&desktop, cx).as_deref(), Some("created-1"));
    assert!(transcript(&desktop.app, cx, "created-1").is_empty());

    push(
        &desktop,
        cx,
        TransportEvent::message(ServerMessage::SessionsList {
            sessions: vec![
                session("sess-a", "proj-a"),
                session("sess-b", "proj-b"),
                session("sess-g", ""),
                session("created-1", "proj-b"),
            ],
        }),
    );
    assert_eq!(active_session(&desktop, cx).as_deref(), Some("created-1"));
    assert_eq!(active_workspace(&desktop, cx).as_deref(), Some("proj-b"));
    assert_eq!(
        transcript(&desktop.app, cx, "sess-b"),
        vec![(MessageRole::User, "keep me".into())]
    );
}

/// Rendered box of a mounted control, in window coordinates.
fn bounds(cx: &mut VisualTestContext, id: &'static str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(id)
        .unwrap_or_else(|| panic!("missing rendered control {id}"))
}

/// A rendered measurement against the value the styling asks for, with a
/// half-pixel of slack for layout rounding.
fn assert_px(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() < 0.5,
        "{what}: rendered {actual}, expected {expected}"
    );
}

/// R8: the row presents as the drawer's action row. Three oracles, so the
/// property cannot pass by comparing the row with itself: the drawer's stated
/// measurements (32px tall, on the list's 8px inset), the session list's own
/// rows — a different builder — for that inset, and the workspace card's rows
/// for the icon's register. The projects list's two action rows are compared
/// too, as the cross-view statement that this is the same row in both views.
#[gpui::test]
fn p6_presents_as_the_drawers_action_row(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);

    // The projects list's two action rows.
    open_projects(cx);
    assert!(mounted(cx, "new-workspace"));
    assert!(mounted(cx, "github-project"));
    let siblings = [bounds(cx, "new-workspace"), bounds(cx, "github-project")];

    // Back to the workspace view, where the card and the session list render.
    click(cx, "all-projects");
    assert!(mounted(cx, "new-session-top"));
    assert!(mounted(cx, "sess-b"));
    let row = bounds(cx, "new-session-top");

    // The stated box, and the extent the list's own rows already have.
    assert_px(f32::from(row.size.height), 32., "New session chip height");
    let listed = bounds(cx, "sess-b");
    assert_px(
        f32::from(row.origin.x),
        f32::from(listed.origin.x),
        "New session chip left edge against the session list's rows",
    );
    assert_px(
        f32::from(row.size.width),
        f32::from(listed.size.width),
        "New session chip width against the session list's rows",
    );

    // The same row in the projects list: one action row, not a look-alike.
    for other in siblings {
        assert_px(
            f32::from(row.origin.x),
            f32::from(other.origin.x),
            "New session chip left edge against the projects list's action rows",
        );
        assert_px(
            f32::from(row.size.width),
            f32::from(other.size.width),
            "New session chip width against the projects list's action rows",
        );
        assert_px(
            f32::from(row.size.height),
            f32::from(other.size.height),
            "New session chip height against the projects list's action rows",
        );
    }

    // The icon opens on the column the card's folder row and `Workspace`
    // kicker use, so the row reads as the first row of the card's block.
    let icon = bounds(cx, "new-session-top-icon");
    let card = bounds(cx, "all-projects");
    assert_px(
        f32::from(icon.origin.x),
        f32::from(card.origin.x),
        "New session icon register against the workspace card's rows",
    );
}
