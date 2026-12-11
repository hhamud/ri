use super::*;

use crate::state::SettingsSection;

/// The footer's "Saved just now" belongs to the section that saved it: moving
/// the rail anywhere else must not carry it along, or the next section looks
/// saved when it was never edited.
#[test]
fn switching_sections_drops_the_saved_badge() {
    let saved = apply_action(AppState::default(), ChatAction::SettingsSaved);
    assert!(saved.settings_saved, "a save marks the current section");

    for section in SettingsSection::ALL {
        let next = apply_action(saved.clone(), ChatAction::SetSettingsSection { section });
        assert_eq!(next.settings_section, section);
        assert!(
            !next.settings_saved,
            "{} inherits a save it did not make",
            section.as_str()
        );
        assert!(
            !next.settings_save_attempted,
            "{} inherits another section's failed save",
            section.as_str()
        );
    }
}
