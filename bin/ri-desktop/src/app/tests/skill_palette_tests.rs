//! `/skills` end to end: typing the command, filtering, choosing with Enter,
//! typing a prompt, and the text that reaches the transport.

use gpui::{AppContext, Entity, Focusable, Modifiers, TestAppContext, VisualTestContext, px, size};
use ri_sdk::protocol::{ClientMessage, PromptMode, ServerMessage};

use super::super::{RiApp, bind_app_keys};
use crate::platform::config::BootstrapConfig;
use crate::state::{ChatAction, ConnectionStatus};
use crate::transport::{TransportEvent, TransportHandle};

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

fn connected(cx: &mut TestAppContext) -> (Desktop, &mut VisualTestContext) {
    let (desktop, cx) = boot(cx);
    desktop
        .inject
        .try_send(TransportEvent::message(
            ServerMessage::authenticated_with_thinking(
                "s-1",
                "fixture-model",
                "high",
                Some("general".into()),
                true,
            ),
        ))
        .unwrap();
    cx.run_until_parked();
    dispatch(
        &desktop.app,
        cx,
        ChatAction::SetStatus {
            status: ConnectionStatus::Connected,
        },
    );
    (desktop, cx)
}

/// Two protocol skills in the app's temporary skills folder. `explain` sorts
/// first.
fn write_skills(app: &Entity<RiApp>, cx: &mut VisualTestContext) {
    let home = cx
        .read_entity(app, |app, _| app.skills_home.clone())
        .expect("offline apps get a temporary skills folder");
    for (name, body) in [
        (
            "review",
            "---\nname: review\ndescription: Read a diff for defects\n---\nReview body.",
        ),
        (
            "explain",
            "---\nname: explain\ndescription: Explain body.\n---\nExplain body.",
        ),
    ] {
        let dir = home.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), body).unwrap();
    }
}

/// More skills than the six-row box can show, so the list has to scroll.
fn write_many_skills(app: &Entity<RiApp>, cx: &mut VisualTestContext, count: usize) {
    let home = cx
        .read_entity(app, |app, _| app.skills_home.clone())
        .expect("offline apps get a temporary skills folder");
    for index in 0..count {
        let name = format!("skill-{index:02}");
        let dir = home.join(&name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Fixture {index}\n---\nBody {index}."),
        )
        .unwrap();
    }
}

fn focus_composer(desktop: &Desktop, cx: &mut VisualTestContext) {
    let composer = cx.read_entity(&desktop.app, |app, _| app.composer.clone());
    cx.update(|window, cx| window.focus(&composer.focus_handle(cx), cx));
    cx.run_until_parked();
}

fn type_draft(desktop: &Desktop, cx: &mut VisualTestContext, text: &str) {
    focus_composer(desktop, cx);
    cx.simulate_input(text);
    cx.run_until_parked();
}

fn composer_text(desktop: &Desktop, cx: &mut VisualTestContext) -> String {
    cx.read_entity(&desktop.app, |app, cx| app.composer.read(cx).text())
}

fn staged_skill(desktop: &Desktop, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(&desktop.app, |app, _| {
        app.state
            .selected_skill
            .as_ref()
            .map(|skill| skill.name.clone())
    })
}

fn prompts(transport: &TransportHandle) -> Vec<(String, PromptMode)> {
    transport
        .take_recorded()
        .into_iter()
        .filter_map(|message| match message {
            ClientMessage::Prompt { content, mode, .. } => Some((content, mode)),
            _ => None,
        })
        .collect()
}

#[gpui::test]
fn enter_stages_the_highlighted_skill_and_send_carries_its_body(cx: &mut TestAppContext) {
    let (desktop, cx) = connected(cx);
    write_skills(&desktop.app, cx);
    type_draft(&desktop, cx, "/skills rev");
    assert!(
        cx.debug_bounds("skill-palette").is_some(),
        "typing the command opens the picker"
    );
    assert!(
        cx.debug_bounds("skill-row-review").is_some(),
        "the filter keeps the matching row"
    );
    assert!(
        cx.debug_bounds("skill-row-explain").is_none(),
        "rows that do not match are filtered out"
    );

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert_eq!(composer_text(&desktop, cx), "");
    assert_eq!(staged_skill(&desktop, cx).as_deref(), Some("review"));
    assert!(cx.debug_bounds("selected-skill").is_some());
    assert!(cx.debug_bounds("skill-palette").is_none());

    desktop.transport.take_recorded();
    cx.simulate_input("check the parser");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert_eq!(
        prompts(&desktop.transport),
        vec![(
            "<skill name=\"review\">\nReview body.\n</skill>\n\ncheck the parser".to_string(),
            PromptMode::Steer
        )]
    );
    assert!(
        staged_skill(&desktop, cx).is_none(),
        "the skill is spent by the send"
    );
}

#[gpui::test]
fn the_list_follows_the_draft_and_escape_hides_it_until_the_next_key(cx: &mut TestAppContext) {
    let (desktop, cx) = connected(cx);
    write_skills(&desktop.app, cx);
    type_draft(&desktop, cx, "/skills");
    assert!(cx.debug_bounds("skill-row-explain").is_some());
    assert!(cx.debug_bounds("skill-row-review").is_some());

    cx.simulate_input(" ex");
    cx.run_until_parked();
    assert!(cx.debug_bounds("skill-row-explain").is_some());
    assert!(
        cx.debug_bounds("skill-row-review").is_none(),
        "a tighter filter drops the other row"
    );

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("skill-palette").is_none());
    assert_eq!(
        composer_text(&desktop, cx),
        "/skills ex",
        "Escape leaves the draft alone"
    );

    cx.simulate_input("p");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("skill-row-explain").is_some(),
        "typing after Escape brings the picker back with the new filter"
    );
}

#[gpui::test]
fn arrows_move_the_highlight_and_an_unmatched_filter_never_sends(cx: &mut TestAppContext) {
    let (desktop, cx) = connected(cx);
    write_skills(&desktop.app, cx);
    desktop.transport.take_recorded();
    type_draft(&desktop, cx, "/skills");

    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(composer_text(&desktop, cx), "/skills");
    let index = cx.read_entity(&desktop.app, |app, _| app.state.skill_palette.index());
    assert_eq!(index, 1, "↓ moves the highlight, not the caret");

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        staged_skill(&desktop, cx).as_deref(),
        Some("review"),
        "Enter takes the highlighted row"
    );

    type_draft(&desktop, cx, "/skills zzzz");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(
        prompts(&desktop.transport).is_empty(),
        "a command with no match is never sent as a prompt"
    );
    assert!(cx.debug_bounds("skill-palette").is_some());
}

/// The list is taller than the box. ↓/↑ move the highlight *and* the list, or
/// every row past the visible six would be selected off screen and the picker
/// would look like the arrows do nothing.
#[gpui::test]
fn arrows_scroll_the_list_to_the_highlighted_row(cx: &mut TestAppContext) {
    let (desktop, cx) = connected(cx);
    write_many_skills(&desktop.app, cx, 12);
    type_draft(&desktop, cx, "/skills");

    let list = cx
        .debug_bounds("skill-palette-list")
        .expect("the list box with the scrolled rows");

    for _ in 0..9 {
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
    }
    let index = cx.read_entity(&desktop.app, |app, _| app.state.skill_palette.index());
    assert_eq!(index, 9, "nine ↓ presses reach the tenth row");

    let row = cx
        .debug_bounds("skill-row-skill-09")
        .expect("the highlighted row is laid out");
    assert!(
        row.top() >= list.top() && row.bottom() <= list.bottom(),
        "the highlighted row is inside the visible box: row {row:?} vs list {list:?}"
    );

    // Back up: the list has to follow the other way too.
    for _ in 0..6 {
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
    }
    let index = cx.read_entity(&desktop.app, |app, _| app.state.skill_palette.index());
    assert_eq!(index, 3, "six ↑ presses come back to the fourth row");
    let row = cx
        .debug_bounds("skill-row-skill-03")
        .expect("the highlighted row is laid out");
    assert!(
        row.top() >= list.top() && row.bottom() <= list.bottom(),
        "moving up scrolls the row back into view: row {row:?} vs list {list:?}"
    );

    // A new filter is a new list: it starts at the top, not at the old offset.
    cx.simulate_input(" skill-11");
    cx.run_until_parked();
    let row = cx
        .debug_bounds("skill-row-skill-11")
        .expect("the filter keeps the matching row");
    assert!(
        row.top() >= list.top() && row.bottom() <= list.bottom(),
        "a narrower filter shows its first match: row {row:?} vs list {list:?}"
    );
}

#[gpui::test]
fn new_skill_writes_a_file_and_the_chip_can_be_cleared(cx: &mut TestAppContext) {
    let (desktop, cx) = connected(cx);
    write_skills(&desktop.app, cx);
    // A workspace whose checkout is not on this machine (a remote gateway) must
    // not make the app write into a coincidental local path.
    dispatch(
        &desktop.app,
        cx,
        ChatAction::WorkspacesLoaded {
            workspaces: vec![ri_sdk::protocol::WorkspaceSummary {
                id: "remote".into(),
                name: "remote".into(),
                description: String::new(),
                root_dir: "/definitely-not-this-machine/checkout".into(),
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
            workspace_id: Some("remote".into()),
        },
    );
    type_draft(&desktop, cx, "/skills");

    let bounds = cx.debug_bounds("new-skill").expect("new-skill control");
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();

    let home = cx
        .read_entity(&desktop.app, |app, _| app.skills_home.clone())
        .unwrap();
    let created = home.join("new-skill").join("SKILL.md");
    assert!(created.is_file(), "the starter skill file is written");
    let notice = cx.read_entity(&desktop.app, |app, _| app.state.skill_notice.clone());
    assert!(
        notice
            .as_deref()
            .is_some_and(|note| note.contains("new-skill/SKILL.md")),
        "the picker says where the skill landed: {notice:?}"
    );
    assert!(
        cx.debug_bounds("skill-row-new-skill").is_some(),
        "the new file is in the list after the rescan"
    );

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(staged_skill(&desktop, cx).as_deref(), Some("explain"));

    let clear = cx.debug_bounds("clear-skill").expect("clear control");
    cx.simulate_mouse_move(clear.center(), None, Modifiers::default());
    cx.simulate_click(clear.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(staged_skill(&desktop, cx).is_none());

    desktop.transport.take_recorded();
    type_draft(&desktop, cx, "just the prompt");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        prompts(&desktop.transport),
        vec![("just the prompt".to_string(), PromptMode::Steer)],
        "clearing the chip sends the prompt without instructions"
    );
}

#[gpui::test]
fn edit_opens_the_editor_and_saves_the_body(cx: &mut TestAppContext) {
    let (desktop, cx) = connected(cx);
    write_skills(&desktop.app, cx);
    type_draft(&desktop, cx, "/skills rev");

    let edit = cx.debug_bounds("edit-skill").expect("edit control");
    cx.simulate_mouse_move(edit.center(), None, Modifiers::default());
    cx.simulate_click(edit.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("skill-editor-modal").is_some(),
        "the editor opens for the highlighted skill"
    );

    let body = cx.read_entity(&desktop.app, |app, _| app.skill_body_input.clone());
    cx.update(|_, cx| {
        body.update(cx, |input, cx| input.set_text("New review body.", cx));
    });
    cx.run_until_parked();

    let save = cx.debug_bounds("save-skill-editor").expect("save control");
    cx.simulate_mouse_move(save.center(), None, Modifiers::default());
    cx.simulate_click(save.center(), Modifiers::default());
    cx.run_until_parked();

    assert!(cx.debug_bounds("skill-editor-modal").is_none());
    let home = cx
        .read_entity(&desktop.app, |app, _| app.skills_home.clone())
        .unwrap();
    let saved = std::fs::read_to_string(home.join("review").join("SKILL.md")).unwrap();
    assert!(saved.contains("name: review\n"));
    assert!(saved.contains("New review body."));
    let notice = cx.read_entity(&desktop.app, |app, _| app.state.skill_notice.clone());
    assert!(
        notice
            .as_deref()
            .is_some_and(|note| note.contains("review/SKILL.md")),
        "the picker reports the saved path: {notice:?}"
    );
}

/// Escape dismisses the editor the way Cancel does: nothing is written, and
/// the picker it was opened from is still there to pick something else.
#[gpui::test]
fn escape_closes_the_editor_and_writes_nothing(cx: &mut TestAppContext) {
    let (desktop, cx) = connected(cx);
    write_skills(&desktop.app, cx);
    let home = cx
        .read_entity(&desktop.app, |app, _| app.skills_home.clone())
        .unwrap();
    let path = home.join("review").join("SKILL.md");
    let before = std::fs::read_to_string(&path).unwrap();
    type_draft(&desktop, cx, "/skills rev");

    let edit = cx.debug_bounds("edit-skill").expect("edit control");
    cx.simulate_mouse_move(edit.center(), None, Modifiers::default());
    cx.simulate_click(edit.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("skill-editor-modal").is_some());

    let body = cx.read_entity(&desktop.app, |app, _| app.skill_body_input.clone());
    cx.update(|_, cx| {
        body.update(cx, |input, cx| input.set_text("Discarded body.", cx));
    });
    cx.run_until_parked();

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    assert!(
        cx.debug_bounds("skill-editor-modal").is_none(),
        "Escape closes the editor"
    );
    assert!(
        cx.debug_bounds("skill-palette").is_some(),
        "the picker underneath stays open"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        before,
        "an abandoned body never reaches the file"
    );
}

#[gpui::test]
fn import_copies_claude_skills_into_the_global_root(cx: &mut TestAppContext) {
    let (desktop, cx) = connected(cx);
    let home = cx
        .read_entity(&desktop.app, |app, _| app.skills_home.clone())
        .expect("temporary skills folder");
    let source = home.parent().unwrap().join(".claude/skills/imported");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(
        source.join("SKILL.md"),
        "---\nname: imported\ndescription: Imported skill\n---\nDo it.",
    )
    .unwrap();

    type_draft(&desktop, cx, "/skills");
    let import = cx.debug_bounds("import-skills").expect("import control");
    cx.simulate_mouse_move(import.center(), None, Modifiers::default());
    cx.simulate_click(import.center(), Modifiers::default());
    cx.run_until_parked();

    assert!(home.join("imported/SKILL.md").is_file());
    assert!(
        cx.debug_bounds("skill-row-imported").is_some(),
        "the imported skill joins the picker after the rescan"
    );
    let notice = cx.read_entity(&desktop.app, |app, _| app.state.skill_notice.clone());
    assert!(
        notice
            .as_deref()
            .is_some_and(|note| note.contains("Imported 1")),
        "the picker reports the import: {notice:?}"
    );
}

/// The app's temporary skills folder, where `write_skills` put the fixtures.
fn skills_home(desktop: &Desktop, cx: &mut VisualTestContext) -> std::path::PathBuf {
    cx.read_entity(&desktop.app, |app, _| app.skills_home.clone())
        .expect("offline apps get a temporary skills folder")
}

fn notice(desktop: &Desktop, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(&desktop.app, |app, _| app.state.skill_notice.clone())
}

#[gpui::test]
fn the_refresh_control_picks_up_a_file_written_while_the_picker_was_open(cx: &mut TestAppContext) {
    let (desktop, cx) = connected(cx);
    write_skills(&desktop.app, cx);
    type_draft(&desktop, cx, "/skills");
    assert!(cx.debug_bounds("skill-row-audit").is_none());

    // Written by something else: $EDITOR, a branch switch, a teammate's pull.
    let home = skills_home(&desktop, cx);
    std::fs::create_dir_all(home.join("audit")).unwrap();
    std::fs::write(
        home.join("audit").join("SKILL.md"),
        "---\nname: audit\ndescription: Audit the dependency tree\n---\nAudit body.",
    )
    .unwrap();
    assert!(
        cx.debug_bounds("skill-row-audit").is_none(),
        "the list is a snapshot until it is rescanned"
    );

    let refresh = cx.debug_bounds("refresh-skills").expect("refresh control");
    cx.simulate_mouse_move(refresh.center(), None, Modifiers::default());
    cx.simulate_click(refresh.center(), Modifiers::default());
    cx.run_until_parked();

    assert!(
        cx.debug_bounds("skill-row-audit").is_some(),
        "the new skill is in the list"
    );
    assert_eq!(
        composer_text(&desktop, cx),
        "/skills",
        "a refresh costs nothing in the draft"
    );
    assert_eq!(
        notice(&desktop, cx).as_deref(),
        Some("Skills reloaded · 1 added")
    );
}

#[gpui::test]
fn ctrl_r_rescans_without_leaving_the_picker_and_says_when_nothing_changed(
    cx: &mut TestAppContext,
) {
    let (desktop, cx) = connected(cx);
    write_skills(&desktop.app, cx);
    type_draft(&desktop, cx, "/skills");

    cx.simulate_keystrokes("ctrl-r");
    cx.run_until_parked();

    assert!(
        cx.debug_bounds("skill-palette").is_some(),
        "ctrl-r keeps the picker open"
    );
    assert_eq!(
        composer_text(&desktop, cx),
        "/skills",
        "the shortcut is not typed into the draft"
    );
    assert_eq!(
        notice(&desktop, cx).as_deref(),
        Some("Skills reloaded · no changes"),
        "a refresh that finds nothing still answers the question"
    );
}

#[gpui::test]
fn a_refresh_that_drops_the_highlighted_row_leaves_a_usable_highlight(cx: &mut TestAppContext) {
    let (desktop, cx) = connected(cx);
    write_skills(&desktop.app, cx);
    type_draft(&desktop, cx, "/skills");
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.skill_palette.index()),
        1,
        "the highlight is on the second row"
    );

    let home = skills_home(&desktop, cx);
    std::fs::remove_dir_all(home.join("review")).unwrap();
    cx.simulate_keystrokes("ctrl-r");
    cx.run_until_parked();

    assert_eq!(
        cx.read_entity(&desktop.app, |app, _| app.state.skill_palette.index()),
        0,
        "the highlight comes back to a row that exists"
    );
    assert_eq!(
        notice(&desktop, cx).as_deref(),
        Some("Skills reloaded · 1 removed")
    );

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        staged_skill(&desktop, cx).as_deref(),
        Some("explain"),
        "Enter still stages the row under the highlight"
    );
}

#[gpui::test]
fn a_body_rewritten_after_staging_ships_without_a_refresh(cx: &mut TestAppContext) {
    let (desktop, cx) = connected(cx);
    write_skills(&desktop.app, cx);
    type_draft(&desktop, cx, "/skills rev");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(staged_skill(&desktop, cx).as_deref(), Some("review"));

    // The chip is already on screen; the file changes underneath it.
    let home = skills_home(&desktop, cx);
    std::fs::write(
        home.join("review").join("SKILL.md"),
        "---\nname: review\ndescription: Read a diff for defects\n---\nRewritten body.",
    )
    .unwrap();

    desktop.transport.take_recorded();
    cx.simulate_input("check the parser");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert_eq!(
        prompts(&desktop.transport),
        vec![(
            "<skill name=\"review\">\nRewritten body.\n</skill>\n\ncheck the parser".to_string(),
            PromptMode::Steer
        )],
        "the send re-reads the file instead of trusting the scan"
    );
}
