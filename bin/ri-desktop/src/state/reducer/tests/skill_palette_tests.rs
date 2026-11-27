//! The `/skills` picker's state: what opens it, what closes it, and what a
//! selection stages.

use super::*;
use crate::skills::Skill;
use crate::state::SkillPalette;

fn skill(name: &str) -> Skill {
    Skill {
        name: name.into(),
        description: format!("{name} description"),
        body: format!("{name} body"),
        path: std::path::PathBuf::from(format!("{name}/SKILL.md")),
    }
}

fn open(draft: &str) -> AppState {
    apply_action(
        AppState::default(),
        ChatAction::OpenSkillPalette {
            draft: draft.into(),
        },
    )
}

#[test]
fn opening_highlights_the_first_row_and_keeps_the_draft() {
    let state = open("/skills rev");
    assert_eq!(
        state.skill_palette,
        SkillPalette::Open {
            draft: "/skills rev".into(),
            index: 0
        }
    );
    assert_eq!(state.skill_palette.query("/skills rev"), Some("rev"));
}

#[test]
fn a_highlight_belongs_to_the_draft_it_was_moved_under() {
    let state = apply_action(open("/skills"), ChatAction::MoveSkillPalette { index: 3 });
    assert_eq!(state.skill_palette.index(), 3);
    assert_eq!(
        state.skill_palette.query("/skills"),
        Some(""),
        "moving the highlight must not change the filter"
    );
    assert_eq!(
        state.skill_palette.query("/skills r"),
        None,
        "a different draft re-filters instead of reusing the old highlight"
    );
}

#[test]
fn escape_hides_the_picker_until_the_draft_changes() {
    let state = apply_action(
        open("/skills"),
        ChatAction::DismissSkillPalette {
            draft: "/skills".into(),
        },
    );
    assert_eq!(
        state.skill_palette,
        SkillPalette::Dismissed {
            draft: "/skills".into()
        }
    );
    assert_eq!(
        state.skill_palette.query("/skills"),
        None,
        "the draft that was dismissed stays closed"
    );
    assert_eq!(
        state.skill_palette.query("/skills r"),
        None,
        "a dismissed picker never reopens itself"
    );
    let reopened = apply_action(
        state,
        ChatAction::OpenSkillPalette {
            draft: "/skills r".into(),
        },
    );
    assert_eq!(reopened.skill_palette.query("/skills r"), Some("r"));
}

#[test]
fn selecting_stages_the_skill_and_closes_the_picker() {
    let state = apply_action(
        open("/skills rev"),
        ChatAction::SelectSkill {
            skill: skill("review"),
        },
    );
    assert_eq!(
        state
            .selected_skill
            .as_ref()
            .map(|skill| skill.name.as_str()),
        Some("review")
    );
    assert_eq!(state.skill_palette, SkillPalette::Closed);
}

#[test]
fn clearing_keeps_the_draft_unstaged() {
    let staged = apply_action(
        open("/skills"),
        ChatAction::SelectSkill {
            skill: skill("review"),
        },
    );
    let cleared = apply_action(staged, ChatAction::ClearSkill);
    assert!(cleared.selected_skill.is_none());
}

#[test]
fn a_loaded_scan_replaces_the_previous_list() {
    let state = apply_action(
        AppState::default(),
        ChatAction::SkillsLoaded {
            roots: vec![std::path::PathBuf::from("/tmp/skills")],
            skills: vec![skill("review"), skill("explain")],
        },
    );
    assert_eq!(state.skills.len(), 2);
    assert_eq!(state.skill_roots.len(), 1);
}

#[test]
fn closing_clears_stale_feedback() {
    let state = apply_action(
        open("/skills"),
        ChatAction::SetSkillNotice {
            notice: Some("Created /tmp/new-skill.md".into()),
        },
    );
    assert!(state.skill_notice.is_some());
    let closed = apply_action(state, ChatAction::CloseSkillPalette);
    assert_eq!(closed.skill_palette, SkillPalette::Closed);
    assert!(closed.skill_notice.is_none());
}
