//! What the settings page has unsaved, and what it cannot save as typed.
//!
//! The fields themselves live in `TextInput` entities and in the cage policy the
//! server last sent. This module is the comparison between the two, and it is
//! pure: the dot on a nav item, the message beside a field and the footer all
//! ask the same value the same question, so they cannot disagree.
//!
//! Read this as a draft, not a second state. Nothing here is stored; the page
//! builds it from the inputs on every frame, which is why a draft survives a
//! section switch — the inputs were never cleared.

use crate::platform::config::validate_backend;
use crate::state::SettingsSection;

/// One editable field on the settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsField {
    BackendUrl,
    AuthToken,
    SerperKey,
    NetAllowlist,
    NetDns,
    ExecDirs,
    ProtectedPaths,
    PidLimit,
    CommandTimeout,
    ConnectLoopback,
    AllowUnrestrictedHost,
    DefaultCredentialGuard,
    UnrestrictedIdleMins,
}

impl SettingsField {
    /// Every field, in the order the page draws them.
    pub const ALL: [SettingsField; 13] = [
        SettingsField::BackendUrl,
        SettingsField::AuthToken,
        SettingsField::SerperKey,
        SettingsField::NetAllowlist,
        SettingsField::NetDns,
        SettingsField::ExecDirs,
        SettingsField::ProtectedPaths,
        SettingsField::PidLimit,
        SettingsField::CommandTimeout,
        SettingsField::ConnectLoopback,
        SettingsField::AllowUnrestrictedHost,
        SettingsField::DefaultCredentialGuard,
        SettingsField::UnrestrictedIdleMins,
    ];

    /// A stable id for a debug selector: `backend-url`, `pid-limit`.
    pub fn key(self) -> &'static str {
        match self {
            SettingsField::BackendUrl => "backend-url",
            SettingsField::AuthToken => "auth-token",
            SettingsField::SerperKey => "serper-key",
            SettingsField::NetAllowlist => "net-allowlist",
            SettingsField::NetDns => "net-dns",
            SettingsField::ExecDirs => "exec-dirs",
            SettingsField::ProtectedPaths => "protected-paths",
            SettingsField::PidLimit => "pid-limit",
            SettingsField::CommandTimeout => "command-timeout",
            SettingsField::ConnectLoopback => "connect-loopback",
            SettingsField::AllowUnrestrictedHost => "allow-unrestricted-host",
            SettingsField::DefaultCredentialGuard => "default-credential-guard",
            SettingsField::UnrestrictedIdleMins => "unrestricted-idle-mins",
        }
    }

    /// The label the field's own message is read beside.
    pub fn label(self) -> &'static str {
        match self {
            SettingsField::BackendUrl => "Backend URL",
            SettingsField::AuthToken => "Auth token",
            SettingsField::SerperKey => "Serper API key",
            SettingsField::NetAllowlist => "Allowed destinations",
            SettingsField::NetDns => "DNS resolvers",
            SettingsField::ExecDirs => "Shared executable directories",
            SettingsField::ProtectedPaths => "Protected paths",
            SettingsField::PidLimit => "PID limit",
            SettingsField::CommandTimeout => "Command timeout",
            SettingsField::ConnectLoopback => "Connect loopback",
            SettingsField::AllowUnrestrictedHost => "Allow Full Computer sessions",
            SettingsField::DefaultCredentialGuard => "Default to Credential Guard",
            SettingsField::UnrestrictedIdleMins => "Full Computer idle timeout",
        }
    }

    /// Which section's Save writes this field.
    pub fn section(self) -> SettingsSection {
        match self {
            SettingsField::BackendUrl | SettingsField::AuthToken | SettingsField::SerperKey => {
                SettingsSection::General
            }
            _ => SettingsSection::Development,
        }
    }
}

/// One field's draft beside the value last saved.
#[derive(Debug, Clone)]
pub struct DraftField {
    pub field: SettingsField,
    /// As the reader has it now.
    pub draft: String,
    /// As the connection pointer or the server last had it. A secret is saved by
    /// clearing its field, so its saved value is the empty string.
    pub saved: String,
    /// The reader has left the field, or asked to save: a message about it is
    /// due rather than premature.
    pub left_field: bool,
}

impl DraftField {
    pub fn new(field: SettingsField, draft: impl Into<String>, saved: impl Into<String>) -> Self {
        Self {
            field,
            draft: draft.into(),
            saved: saved.into(),
            left_field: false,
        }
    }

    /// The field may now be told what is wrong with it.
    pub fn left(self) -> Self {
        Self {
            left_field: true,
            ..self
        }
    }

    /// Whitespace is not an edit: ` 7360 ` and `7360` are the same value, and a
    /// list's trailing comma produces no entry either.
    fn dirty(&self) -> bool {
        self.draft.trim() != self.saved.trim()
    }

    /// What this field cannot be saved as, if anything.
    fn problem(&self) -> Option<String> {
        problem_of(self.field, &self.draft)
    }
}

/// The page's draft, field by field.
#[derive(Debug, Clone, Default)]
pub struct SettingsDraft {
    fields: Vec<DraftField>,
}

impl SettingsDraft {
    pub fn new(fields: impl IntoIterator<Item = DraftField>) -> Self {
        Self {
            fields: fields.into_iter().collect(),
        }
    }

    pub fn fields(&self) -> &[DraftField] {
        &self.fields
    }

    /// Mark every field the predicate calls left, so its message is due.
    pub fn marking_left(mut self, left: impl Fn(SettingsField) -> bool) -> Self {
        for entry in &mut self.fields {
            if left(entry.field) {
                entry.left_field = true;
            }
        }
        self
    }

    pub fn is_dirty(&self, field: SettingsField) -> bool {
        self.fields
            .iter()
            .any(|entry| entry.field == field && entry.dirty())
    }

    /// Every field in one section that differs from what is saved.
    pub fn dirty_in(&self, section: SettingsSection) -> Vec<SettingsField> {
        self.fields
            .iter()
            .filter(|entry| entry.field.section() == section && entry.dirty())
            .map(|entry| entry.field)
            .collect()
    }

    /// Unsaved fields across the whole page, for the footer's "also unsaved".
    pub fn dirty_elsewhere(&self, section: SettingsSection) -> Vec<SettingsSection> {
        let mut sections: Vec<SettingsSection> = Vec::new();
        for entry in self.fields.iter().filter(|entry| entry.dirty()) {
            let other = entry.field.section();
            if other != section && !sections.contains(&other) {
                sections.push(other);
            }
        }
        sections
    }

    /// The problem with a field as typed, save or not.
    pub fn problem(&self, field: SettingsField) -> Option<String> {
        self.fields
            .iter()
            .find(|entry| entry.field == field)
            .and_then(DraftField::problem)
    }

    /// The problem to draw beside the field: due once the reader has left it.
    pub fn shown_problem(&self, field: SettingsField) -> Option<String> {
        self.fields
            .iter()
            .find(|entry| entry.field == field)
            .filter(|entry| entry.left_field)
            .and_then(DraftField::problem)
    }

    /// The first field in a section that cannot be saved, with the reason the
    /// footer states while Save is disabled.
    pub fn blocker(&self, section: SettingsSection) -> Option<(SettingsField, String)> {
        self.fields
            .iter()
            .filter(|entry| entry.field.section() == section)
            .find_map(|entry| entry.problem().map(|problem| (entry.field, problem)))
    }

    /// Whether the section's Save writes anything: a valid draft that differs.
    pub fn can_save(&self, section: SettingsSection) -> bool {
        self.blocker(section).is_none() && !self.dirty_in(section).is_empty()
    }
}

/// What a field cannot be saved as. The messages are the ones the save paths
/// have always produced, so a reader sees the same sentence wherever it is said.
fn problem_of(field: SettingsField, text: &str) -> Option<String> {
    match field {
        SettingsField::BackendUrl => validate_backend(text)
            .err()
            .map(|error| capitalise(&error.to_string())),
        SettingsField::PidLimit => parse_cage_pids(text).err(),
        SettingsField::CommandTimeout => parse_cage_timeout(text).err(),
        SettingsField::UnrestrictedIdleMins => parse_unrestricted_idle_mins(text).err(),
        // A token, a key and a list have no shape to check: anything typed is
        // something the save path can carry.
        _ => None,
    }
}

/// How the saved value of a list reads in its field: comma-separated, the way
/// `fill_cage_inputs` writes it. The comparison is between two spellings of the
/// same value, so both sides have to come from here.
pub fn saved_list(values: &[String]) -> String {
    values.join(", ")
}

/// A saved process limit: `256`, or empty when the server has none.
pub fn saved_pids(pids: Option<u32>) -> String {
    pids.map(|value| value.to_string()).unwrap_or_default()
}

/// A saved timeout: empty for no limit, which is also how the field reads `0`.
pub fn saved_timeout(seconds: u64) -> String {
    if seconds == 0 {
        String::new()
    } else {
        seconds.to_string()
    }
}

/// A saved idle auto-relock timeout in minutes: empty for no idle auto-relock.
pub fn saved_idle_mins(mins: Option<u32>) -> String {
    mins.filter(|v| *v > 0)
        .map(|v| v.to_string())
        .unwrap_or_default()
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// The number of processes a session may run. Empty means the server's default.
pub fn parse_cage_pids(text: &str) -> Result<Option<u32>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<u32>() {
        Ok(value) if value > 0 => Ok(Some(value)),
        _ => Err("PID limit must be a positive whole number".into()),
    }
}

/// How long a command may run. Empty and `0` both mean no limit.
pub fn parse_cage_timeout(text: &str) -> Result<u64, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(0);
    }
    text.parse::<u64>()
        .map_err(|_| "Command timeout must be a whole number of seconds".into())
}

/// Idle auto-relock timeout in minutes for Full Computer mode. Empty and `0` mean never.
pub fn parse_unrestricted_idle_mins(text: &str) -> Result<Option<u32>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<u32>() {
        Ok(0) => Ok(None),
        Ok(value) => Ok(Some(value)),
        Err(_) => Err("Idle timeout must be a whole number of minutes".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(entries: Vec<DraftField>) -> SettingsDraft {
        SettingsDraft::new(entries)
    }

    /// Dirty is per field: the dot on a section counts its own, and the count
    /// the footer prints is the one Save will write.
    #[test]
    fn dirty_is_counted_per_field_and_per_section() {
        let page = draft(vec![
            DraftField::new(SettingsField::BackendUrl, "http://127.0.0.1:7360", ""),
            DraftField::new(SettingsField::AuthToken, "", ""),
            DraftField::new(SettingsField::SerperKey, "", ""),
            DraftField::new(SettingsField::PidLimit, "", "256"),
            DraftField::new(SettingsField::NetDns, "1.1.1.1", ""),
        ]);

        // One URL typed against a blank baseline, and two development fields.
        assert_eq!(
            page.dirty_in(SettingsSection::General),
            vec![
                SettingsField::BackendUrl,
                SettingsField::AuthToken,
                SettingsField::SerperKey
            ]
            .into_iter()
            .filter(|field| page.is_dirty(*field))
            .collect::<Vec<_>>()
        );
        assert!(page.is_dirty(SettingsField::BackendUrl));
        assert!(!page.is_dirty(SettingsField::AuthToken), "empty is saved");
        assert_eq!(
            page.dirty_in(SettingsSection::Development),
            vec![SettingsField::PidLimit, SettingsField::NetDns]
        );
        assert_eq!(page.dirty_in(SettingsSection::Audit), Vec::new());
        assert_eq!(
            page.dirty_elsewhere(SettingsSection::General),
            vec![SettingsSection::Development]
        );
        assert!(page.can_save(SettingsSection::General));
    }

    /// Whitespace is not an edit, and an untouched section has nothing to save.
    #[test]
    fn whitespace_and_untouched_fields_are_not_dirty() {
        let page = draft(vec![
            DraftField::new(SettingsField::PidLimit, " 256 ", "256"),
            DraftField::new(SettingsField::NetDns, "  ", ""),
            DraftField::new(SettingsField::CommandTimeout, "", saved_timeout(0)),
        ]);
        assert!(!page.is_dirty(SettingsField::PidLimit));
        assert!(!page.is_dirty(SettingsField::NetDns));
        assert!(!page.is_dirty(SettingsField::CommandTimeout));
        assert!(!page.can_save(SettingsSection::Development));
    }

    /// A field that cannot be saved blocks the section's Save and says why, in
    /// the words the save path already uses.
    #[test]
    fn an_invalid_field_blocks_save_and_states_why() {
        let page = draft(vec![
            DraftField::new(SettingsField::BackendUrl, "not a url", ""),
            DraftField::new(SettingsField::PidLimit, "0", ""),
        ]);
        let blocker = page
            .blocker(SettingsSection::General)
            .expect("the URL cannot be saved");
        assert_eq!(blocker.0, SettingsField::BackendUrl);
        assert!(blocker.1.starts_with('E'), "a sentence: {}", blocker.1);
        assert!(!page.can_save(SettingsSection::General));

        let blocker = page
            .blocker(SettingsSection::Development)
            .expect("the limit cannot be saved");
        assert_eq!(blocker.0, SettingsField::PidLimit);
        assert_eq!(blocker.1, "PID limit must be a positive whole number");

        // Valid again, and the same draft saves.
        let fixed = draft(vec![
            DraftField::new(SettingsField::BackendUrl, "http://127.0.0.1:7360", ""),
            DraftField::new(SettingsField::PidLimit, "256", ""),
        ]);
        assert!(fixed.blocker(SettingsSection::General).is_none());
        assert!(fixed.can_save(SettingsSection::Development));
    }

    /// A message is due once the reader has left the field: typing the first
    /// character of a URL is not an error yet.
    #[test]
    fn a_message_waits_until_the_field_is_left() {
        let typing = draft(vec![DraftField::new(SettingsField::BackendUrl, "h", "")]);
        assert!(typing.problem(SettingsField::BackendUrl).is_some());
        assert_eq!(typing.shown_problem(SettingsField::BackendUrl), None);

        let left = draft(vec![
            DraftField::new(SettingsField::BackendUrl, "h", "").left(),
        ]);
        assert!(left.shown_problem(SettingsField::BackendUrl).is_some());
        // Leaving a field says nothing when the field is fine.
        let fine = draft(vec![
            DraftField::new(SettingsField::BackendUrl, "http://127.0.0.1:7360", "").left(),
        ]);
        assert_eq!(fine.shown_problem(SettingsField::BackendUrl), None);
    }

    #[test]
    fn cage_limits_accept_what_the_save_path_accepts() {
        assert_eq!(parse_cage_pids(" 256 ").unwrap(), Some(256));
        assert_eq!(parse_cage_pids("").unwrap(), None);
        assert!(parse_cage_pids("0").is_err());
        assert!(parse_cage_pids("-1").is_err());
        assert!(parse_cage_pids("lots").is_err());
        assert_eq!(parse_cage_timeout(" 120 ").unwrap(), 120);
        assert_eq!(parse_cage_timeout("").unwrap(), 0);
        assert!(parse_cage_timeout("soon").is_err());
        assert_eq!(parse_unrestricted_idle_mins(" 30 ").unwrap(), Some(30));
        assert_eq!(parse_unrestricted_idle_mins("0").unwrap(), None);
        assert_eq!(parse_unrestricted_idle_mins("").unwrap(), None);
        assert!(parse_unrestricted_idle_mins("-5").is_err());
        assert!(parse_unrestricted_idle_mins("never").is_err());
        assert_eq!(saved_idle_mins(Some(30)), "30");
        assert_eq!(saved_idle_mins(Some(0)), "");
        assert_eq!(saved_idle_mins(None), "");
    }

    #[test]
    fn host_access_settings_track_dirty_and_block_invalid_idle_timeout() {
        let invalid = draft(vec![
            DraftField::new(SettingsField::AllowUnrestrictedHost, "1", "0"),
            DraftField::new(SettingsField::DefaultCredentialGuard, "0", "1"),
            DraftField::new(SettingsField::UnrestrictedIdleMins, "abc", "30"),
        ]);
        assert!(invalid.is_dirty(SettingsField::AllowUnrestrictedHost));
        assert!(invalid.is_dirty(SettingsField::DefaultCredentialGuard));
        assert!(invalid.is_dirty(SettingsField::UnrestrictedIdleMins));
        let blocker = invalid
            .blocker(SettingsSection::Development)
            .expect("invalid idle timeout blocks save");
        assert_eq!(blocker.0, SettingsField::UnrestrictedIdleMins);
        assert!(!invalid.can_save(SettingsSection::Development));

        let valid = draft(vec![
            DraftField::new(SettingsField::AllowUnrestrictedHost, "1", "0"),
            DraftField::new(SettingsField::UnrestrictedIdleMins, "45", "30"),
        ]);
        assert!(valid.blocker(SettingsSection::Development).is_none());
        assert!(valid.can_save(SettingsSection::Development));
    }
}
