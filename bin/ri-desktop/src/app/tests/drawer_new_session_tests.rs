use gpui::{
    AppContext, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size,
};
use ri_sdk::protocol::{
    ClientMessage, PromptMode, ServerMessage, SessionSummaryData, WorkspaceSummary,
};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{AppPage, ChatAction, ConnectionStatus, MessageRole};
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

fn boot(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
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

fn create_from_menu(cx: &mut VisualTestContext) {
    click(cx, "new-menu");
    click(cx, "menu-new-session");
}

fn active_workspace(desktop: &Desktop, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(&desktop.app, |app, _| app.state.active_workspace_id.clone())
}

fn active_session(desktop: &Desktop, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(&desktop.app, |app, _| app.state.active_session_id.clone())
}

fn menu_open(desktop: &Desktop, cx: &mut VisualTestContext) -> bool {
    cx.read_entity(&desktop.app, |app, _| app.state.new_menu_open)
}

fn top(cx: &mut VisualTestContext, id: &'static str) -> f32 {
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing rendered control {id}"));
    f32::from(bounds.origin.y)
}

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

#[gpui::test]
fn p1_header_precedes_the_rail_and_the_list(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);

    assert!(mounted(cx, "workspace-rail"));
    assert!(mounted(cx, "rail-new-workspace"));
    assert!(mounted(cx, "rail-proj-a"));
    assert!(!mounted(cx, "new-session-in-proj-a"));
    ascending(
        cx,
        &["new-menu", "workspace-rail", "sess-a", "archived-section"],
    );

    click(cx, "rail-proj-b");
    assert_eq!(active_workspace(&desktop, cx).as_deref(), Some("proj-b"));
    assert!(mounted(cx, "new-session-in-proj-b"));
    ascending(
        cx,
        &[
            "new-menu",
            "new-session-in-proj-b",
            "sess-b",
            "archived-section",
        ],
    );

    click(cx, "rail-proj-c");
    assert!(mounted(cx, "new-session-in-proj-c"));
    assert!(mounted(cx, "drawer-empty-active"));
    assert!(!mounted(cx, "sess-b"));
    ascending(
        cx,
        &[
            "new-menu",
            "new-session-in-proj-c",
            "drawer-empty-active",
            "archived-section",
        ],
    );
}

#[gpui::test]
fn p2_the_menu_is_the_only_creation_path(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);

    assert!(!menu_open(&desktop, cx));
    assert!(!mounted(cx, "creation-menu"));
    assert!(!mounted(cx, "menu-new-session"));
    assert!(!mounted(cx, "menu-new-workspace"));
    assert!(!mounted(cx, "menu-new-github"));
    assert!(!mounted(cx, "menu-new-ssh"));

    click(cx, "new-menu");
    assert!(menu_open(&desktop, cx));
    assert!(mounted(cx, "creation-menu"));
    assert!(mounted(cx, "menu-new-session"));
    assert!(mounted(cx, "menu-new-workspace"));
    assert!(mounted(cx, "menu-new-github"));
    assert!(mounted(cx, "menu-new-ssh"));

    desktop.transport.take_recorded();
    click(cx, "menu-new-session");
    assert_eq!(
        create_commands(&desktop.transport),
        vec![CreateTarget::General]
    );
    assert!(
        !menu_open(&desktop, cx),
        "the menu closes behind the choice it sent"
    );
    assert!(!mounted(cx, "creation-menu"));
}

#[gpui::test]
fn p3_targets_the_workspace_the_card_names(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "rail-proj-b");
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
    desktop.transport.take_recorded();

    click(cx, "new-session-in-proj-b");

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

    click(cx, "rail-proj-a");
    desktop.transport.take_recorded();
    click(cx, "new-session-in-proj-a");
    assert_eq!(
        create_commands(&desktop.transport),
        vec![CreateTarget::Workspace("proj-a".into())]
    );

    assert!(mounted(cx, "new-menu"));
    desktop.transport.take_recorded();
    create_from_menu(cx);
    assert_eq!(
        create_commands(&desktop.transport),
        vec![CreateTarget::Workspace("proj-a".into())]
    );
}

#[gpui::test]
fn p4_unbound_views_issue_a_plain_new_session(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);

    assert_eq!(active_workspace(&desktop, cx), None);
    assert!(!mounted(cx, "new-session-in-proj-a"));
    assert!(!mounted(cx, "new-session-in-proj-b"));
    assert!(!mounted(cx, "new-session-in-proj-c"));
    assert!(!mounted(cx, "new-session-in-general"));
    desktop.transport.take_recorded();
    create_from_menu(cx);
    assert_eq!(
        create_commands(&desktop.transport),
        vec![CreateTarget::General]
    );

    click(cx, "rail-general");
    assert_eq!(active_workspace(&desktop, cx).as_deref(), Some("general"));
    assert!(!mounted(cx, "new-session-in-general"));
    desktop.transport.take_recorded();
    create_from_menu(cx);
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

#[gpui::test]
fn p5_reply_adopts_the_session_created_here(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "rail-proj-b");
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

    create_from_menu(cx);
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

fn bounds(cx: &mut VisualTestContext, id: &'static str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(id)
        .unwrap_or_else(|| panic!("missing rendered control {id}"))
}

fn assert_px(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() < 0.5,
        "{what}: rendered {actual}, expected {expected}"
    );
}

fn left(bounds: &gpui::Bounds<gpui::Pixels>) -> f32 {
    f32::from(bounds.origin.x)
}

fn right(bounds: &gpui::Bounds<gpui::Pixels>) -> f32 {
    left(bounds) + f32::from(bounds.size.width)
}

fn top_of(bounds: &gpui::Bounds<gpui::Pixels>) -> f32 {
    f32::from(bounds.origin.y)
}

fn bottom(bounds: &gpui::Bounds<gpui::Pixels>) -> f32 {
    top_of(bounds) + f32::from(bounds.size.height)
}

#[gpui::test]
fn p6_the_rail_frames_the_column_it_scopes(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "rail-proj-b");
    assert!(mounted(cx, "sess-b"));

    let rail = bounds(cx, "workspace-rail");
    let new_workspace = bounds(cx, "rail-new-workspace");
    let badge = bounds(cx, "rail-proj-b");
    let header_plus = bounds(cx, "new-menu");
    let column_plus = bounds(cx, "new-session-in-proj-b");
    let row = bounds(cx, "sess-b");

    assert_px(f32::from(rail.size.width), 46., "workspace rail width");
    assert_px(f32::from(badge.size.width), 32., "rail badge width");
    assert_px(f32::from(badge.size.height), 32., "rail badge height");
    assert_px(
        left(&new_workspace),
        left(&badge),
        "the new-workspace badge shares the rail's column",
    );
    assert!(
        left(&new_workspace) >= left(&rail) && right(&new_workspace) <= right(&rail),
        "the new-workspace badge stays inside the rail: {new_workspace:?} in {rail:?}"
    );

    assert!(
        right(&badge) <= left(&column_plus),
        "the rail badge ends at {} and the column header starts at {}",
        right(&badge),
        left(&column_plus)
    );
    assert!(
        right(&badge) <= left(&row),
        "the rail badge ends at {} and the first session row starts at {}",
        right(&badge),
        left(&row)
    );

    assert!(
        bottom(&header_plus) <= top_of(&rail),
        "the + control at {} sits in the header band above the rail at {}",
        bottom(&header_plus),
        top_of(&rail)
    );
    assert!(
        bottom(&header_plus) <= top_of(&column_plus),
        "the + control at {} sits above the column header at {}",
        bottom(&header_plus),
        top_of(&column_plus)
    );
    assert!(
        left(&header_plus) >= right(&rail),
        "the + control at {} is a header control, not a rail badge at {}",
        left(&header_plus),
        right(&rail)
    );

    assert!(
        bottom(&column_plus) <= top_of(&row),
        "the column header at {} sits above the first session row at {}",
        bottom(&column_plus),
        top_of(&row)
    );
    assert!(
        left(&column_plus) >= left(&row) && right(&column_plus) <= right(&row),
        "the column header sits over the rows it scopes: {column_plus:?} against {row:?}"
    );
}

#[gpui::test]
fn the_drawers_own_search_narrows_the_column(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    assert!(mounted(cx, "sess-a") && mounted(cx, "sess-b"));

    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.drawer_search
                .update(cx, |input, cx| input.set_text("sess-a", cx));
        });
    });
    cx.run_until_parked();
    assert!(mounted(cx, "sess-a"), "the matching row stays");
    assert!(
        !mounted(cx, "sess-b") && !mounted(cx, "sess-g"),
        "the rows the query does not match are gone"
    );

    cx.update(|_, cx| {
        desktop.app.update(cx, |app, cx| {
            app.drawer_search
                .update(cx, |input, cx| input.set_text("nothing-matches", cx));
        });
    });
    cx.run_until_parked();
    assert!(
        !mounted(cx, "sess-b"),
        "no row survives a query with no hits"
    );
    assert!(
        mounted(cx, "drawer-empty-active"),
        "the column says nothing matched"
    );
}

#[gpui::test]
fn the_menu_opens_the_workspace_manager_and_a_row_scopes_to_it(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    click(cx, "new-menu");
    assert!(mounted(cx, "creation-menu"));
    assert!(
        mounted(cx, "menu-manage-workspaces"),
        "the menu carries the manager row"
    );
    click(cx, "menu-manage-workspaces");
    assert!(
        !menu_open(&desktop, cx),
        "opening the manager closes the menu"
    );
    assert!(mounted(cx, "workspace-manager"));
    assert!(mounted(cx, "manage-proj-c"));

    click(cx, "manage-proj-c");
    assert!(
        !mounted(cx, "workspace-manager"),
        "choosing a row is also what closes the manager"
    );
    assert_eq!(active_workspace(&desktop, cx), Some("proj-c".into()));
}

#[gpui::test]
fn the_rail_ends_in_settings_and_the_drawer_in_a_draggable_edge(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    let rail = bounds(cx, "workspace-rail");
    let gear = bounds(cx, "rail-settings");
    let edge = bounds(cx, "drawer-resize-handle");
    assert!(
        left(&gear) >= left(&rail) && right(&gear) <= right(&rail),
        "the gear belongs to the rail: {gear:?} against {rail:?}"
    );
    assert!(
        bottom(&gear) <= bottom(&rail) && top_of(&gear) > bottom(&rail) - 44.,
        "the gear sits at the foot of the rail"
    );
    assert_px(f32::from(edge.size.width), 5., "drawer edge grip");
    assert!(
        (right(&edge) - 242.).abs() <= 1.,
        "the grip sits on the drawer's right edge, not at {}",
        right(&edge)
    );
}

#[gpui::test]
fn a_rail_slot_takes_the_badge_at_that_index(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    // The keystroke itself is not simulated here: `simulate_keystrokes` does not
    // reach key bindings in this harness (cmd-n does not either), so the test
    // pins the slot mapping the ⌘1–⌘9 bindings call.
    cx.update(|_, cx| {
        desktop
            .app
            .update(cx, |app, cx| app.select_rail_slot(1, cx));
    });
    cx.run_until_parked();
    assert_eq!(active_workspace(&desktop, cx), Some("proj-b".into()));

    cx.update(|_, cx| {
        desktop
            .app
            .update(cx, |app, cx| app.select_rail_slot(1, cx));
    });
    cx.run_until_parked();
    assert_eq!(
        active_workspace(&desktop, cx),
        None,
        "the same slot twice clears the scope, like the badge does"
    );
}

#[gpui::test]
fn dragging_the_drawer_edge_sets_its_width(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    let started = cx.read_entity(&desktop.app, |app, _| app.state.drawer_width.px());
    assert_px(started, 242., "drawer starts at its default width");

    let edge = cx
        .debug_bounds("drawer-resize-handle")
        .expect("the drawer has a draggable edge");
    let grab = edge.center();
    cx.simulate_mouse_move(grab, None, Modifiers::default());
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(grab.x + px(8.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(px(300.), grab.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    let widened = cx.read_entity(&desktop.app, |app, _| app.state.drawer_width.px());
    assert_px(widened, 300., "the drawer follows the pointer");

    cx.simulate_mouse_up(
        point(px(300.), grab.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(mounted(cx, "workspace-rail"), "the rail survives the drag");
}

fn same_rect(quad: &gpui::Quad, target: &gpui::Bounds<gpui::Pixels>, scale: f32) -> bool {
    let near = |scaled: f32, logical: f32| (scaled / scale - logical).abs() < 0.5;
    near(quad.bounds.origin.x.as_f32(), f32::from(target.origin.x))
        && near(quad.bounds.origin.y.as_f32(), f32::from(target.origin.y))
        && near(
            quad.bounds.size.width.as_f32(),
            f32::from(target.size.width),
        )
        && near(
            quad.bounds.size.height.as_f32(),
            f32::from(target.size.height),
        )
}

fn overlaps(quad: &gpui::Quad, target: &gpui::Bounds<gpui::Pixels>, scale: f32) -> bool {
    let quad_left = quad.bounds.origin.x.as_f32() / scale;
    let quad_top = quad.bounds.origin.y.as_f32() / scale;
    let quad_right = quad_left + quad.bounds.size.width.as_f32() / scale;
    let quad_bottom = quad_top + quad.bounds.size.height.as_f32() / scale;
    quad_left < right(target)
        && quad_right > left(target)
        && quad_top < bottom(target)
        && quad_bottom > top_of(target)
}

#[gpui::test]
fn a_hovered_badge_lifts_its_tooltip_off_the_column(cx: &mut TestAppContext) {
    let (desktop, cx) = boot(cx);
    load(&desktop, cx);
    assert!(
        !mounted(cx, "rail-tooltip-proj-a"),
        "a badge at rest carries no tooltip"
    );

    let badge = bounds(cx, "rail-proj-a");
    cx.simulate_mouse_move(badge.center(), None, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.rail_preview.clone()),
        Some("proj-a".into()),
        "the badge under the pointer is the one previewed"
    );
    let tooltip = bounds(cx, "rail-tooltip-proj-a");
    assert!(
        left(&tooltip) >= right(&badge) && right(&tooltip) > right(&badge),
        "the tooltip opens beside its badge, over the column: {tooltip:?} against {badge:?}"
    );
    assert!(
        !mounted(cx, "rail-tooltip-proj-b"),
        "the badges the pointer left carry no tooltip"
    );

    let scale = cx.update(|window, _| window.scale_factor());
    cx.update(|window, _| {
        let quads = window.painted_quads();
        let own: Vec<usize> = quads
            .iter()
            .enumerate()
            .filter(|(_, quad)| same_rect(quad, &tooltip, scale))
            .map(|(index, _)| index)
            .collect();
        let first = *own.first().expect("the tooltip paints its own box");
        let covered = quads
            .iter()
            .enumerate()
            .filter(|(index, quad)| *index < first && overlaps(quad, &tooltip, scale))
            .count();
        let over = quads
            .iter()
            .enumerate()
            .filter(|(index, quad)| {
                *index > first
                    && !same_rect(quad, &tooltip, scale)
                    && overlaps(quad, &tooltip, scale)
            })
            .count();
        assert_eq!(
            over, 0,
            "nothing paints over the tooltip; {covered} quads sit under it and {over} above"
        );
        assert!(
            own.iter().any(|index| quads[*index]
                .background
                .as_solid()
                .is_some_and(|color| color.a == 1.0)),
            "the tooltip's box is opaque"
        );
    });

    let away = bounds(cx, "sess-a");
    cx.simulate_mouse_move(away.center(), None, Modifiers::default());
    cx.run_until_parked();
    assert!(
        !mounted(cx, "rail-tooltip-proj-a"),
        "leaving the badge takes the tooltip with it"
    );
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.rail_preview.clone()),
        None::<String>
    );
}
