use crate::platform::config::validate_backend;
use crate::state::SettingsSection;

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

    pub fn section(self) -> SettingsSection {
        match self {
            SettingsField::BackendUrl | SettingsField::AuthToken | SettingsField::SerperKey => {
                SettingsSection::General
            }
            SettingsField::NetAllowlist
            | SettingsField::NetDns
            | SettingsField::ExecDirs
            | SettingsField::ProtectedPaths
            | SettingsField::PidLimit
            | SettingsField::CommandTimeout
            | SettingsField::ConnectLoopback
            | SettingsField::AllowUnrestrictedHost
            | SettingsField::DefaultCredentialGuard
            | SettingsField::UnrestrictedIdleMins => SettingsSection::Machine,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DraftField {
    pub field: SettingsField,
    pub draft: String,
    pub saved: String,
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

    pub fn left(self) -> Self {
        Self {
            left_field: true,
            ..self
        }
    }

    fn dirty(&self) -> bool {
        self.draft.trim() != self.saved.trim()
    }

    fn problem(&self) -> Option<String> {
        problem_of(self.field, &self.draft)
    }
}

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

    pub fn dirty_in(&self, section: SettingsSection) -> Vec<SettingsField> {
        self.fields
            .iter()
            .filter(|entry| entry.field.section() == section && entry.dirty())
            .map(|entry| entry.field)
            .collect()
    }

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

    pub fn problem(&self, field: SettingsField) -> Option<String> {
        self.fields
            .iter()
            .find(|entry| entry.field == field)
            .and_then(DraftField::problem)
    }

    pub fn shown_problem(&self, field: SettingsField) -> Option<String> {
        self.fields
            .iter()
            .find(|entry| entry.field == field)
            .filter(|entry| entry.left_field)
            .and_then(DraftField::problem)
    }

    pub fn blocker(&self, section: SettingsSection) -> Option<(SettingsField, String)> {
        self.fields
            .iter()
            .filter(|entry| entry.field.section() == section)
            .find_map(|entry| entry.problem().map(|problem| (entry.field, problem)))
    }

    pub fn can_save(&self, section: SettingsSection) -> bool {
        self.blocker(section).is_none() && !self.dirty_in(section).is_empty()
    }
}

fn problem_of(field: SettingsField, text: &str) -> Option<String> {
    match field {
        SettingsField::BackendUrl => validate_backend(text)
            .err()
            .map(|error| capitalise(&error.to_string())),
        SettingsField::PidLimit => parse_cage_pids(text).err(),
        SettingsField::CommandTimeout => parse_cage_timeout(text).err(),
        SettingsField::UnrestrictedIdleMins => parse_unrestricted_idle_mins(text).err(),
        _ => None,
    }
}

pub fn saved_list(values: &[String]) -> String {
    values.join(", ")
}

pub fn saved_pids(pids: Option<u32>) -> String {
    pids.map(|value| value.to_string()).unwrap_or_default()
}

pub fn saved_timeout(seconds: u64) -> String {
    if seconds == 0 {
        String::new()
    } else {
        seconds.to_string()
    }
}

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

pub fn parse_cage_timeout(text: &str) -> Result<u64, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(0);
    }
    text.parse::<u64>()
        .map_err(|_| "Command timeout must be a whole number of seconds".into())
}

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

    #[test]
    fn every_section_carries_one_stable_key_label_and_selector() {
        assert_eq!(SettingsSection::ALL.len(), 6, "six sections, listed once");
        let mut keys: Vec<&str> = SettingsSection::ALL.iter().map(|s| s.key()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(
            keys.len(),
            SettingsSection::ALL.len(),
            "keys build element ids"
        );
        let mut labels: Vec<&str> = SettingsSection::ALL.iter().map(|s| s.as_str()).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(
            labels.len(),
            SettingsSection::ALL.len(),
            "labels are nav text"
        );
        for section in SettingsSection::ALL {
            assert!(
                section
                    .key()
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '-'),
                "{} is a slug",
                section.key()
            );
            assert_eq!(
                section.selector(),
                format!("settings-section-{}", section.key())
            );
            assert!(!section.description().is_empty());
        }
    }

    #[test]
    fn dirty_is_counted_per_field_and_per_section() {
        let page = draft(vec![
            DraftField::new(SettingsField::BackendUrl, "http://127.0.0.1:7360", ""),
            DraftField::new(SettingsField::AuthToken, "", ""),
            DraftField::new(SettingsField::SerperKey, "", ""),
            DraftField::new(SettingsField::PidLimit, "", "256"),
            DraftField::new(SettingsField::NetDns, "1.1.1.1", ""),
        ]);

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
            page.dirty_in(SettingsSection::Machine),
            vec![SettingsField::PidLimit, SettingsField::NetDns]
        );
        assert_eq!(page.dirty_in(SettingsSection::Audit), Vec::new());
        assert_eq!(
            page.dirty_elsewhere(SettingsSection::General),
            vec![SettingsSection::Machine]
        );
        assert!(page.can_save(SettingsSection::General));
    }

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
        assert!(!page.can_save(SettingsSection::Machine));
    }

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
            .blocker(SettingsSection::Machine)
            .expect("the limit cannot be saved");
        assert_eq!(blocker.0, SettingsField::PidLimit);
        assert_eq!(blocker.1, "PID limit must be a positive whole number");

        let fixed = draft(vec![
            DraftField::new(SettingsField::BackendUrl, "http://127.0.0.1:7360", ""),
            DraftField::new(SettingsField::PidLimit, "256", ""),
        ]);
        assert!(fixed.blocker(SettingsSection::General).is_none());
        assert!(fixed.can_save(SettingsSection::Machine));
    }

    #[test]
    fn a_message_waits_until_the_field_is_left() {
        let typing = draft(vec![DraftField::new(SettingsField::BackendUrl, "h", "")]);
        assert!(typing.problem(SettingsField::BackendUrl).is_some());
        assert_eq!(typing.shown_problem(SettingsField::BackendUrl), None);

        let left = draft(vec![
            DraftField::new(SettingsField::BackendUrl, "h", "").left(),
        ]);
        assert!(left.shown_problem(SettingsField::BackendUrl).is_some());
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
            .blocker(SettingsSection::Machine)
            .expect("invalid idle timeout blocks save");
        assert_eq!(blocker.0, SettingsField::UnrestrictedIdleMins);
        assert!(!invalid.can_save(SettingsSection::Machine));

        let valid = draft(vec![
            DraftField::new(SettingsField::AllowUnrestrictedHost, "1", "0"),
            DraftField::new(SettingsField::UnrestrictedIdleMins, "45", "30"),
        ]);
        assert!(valid.blocker(SettingsSection::Machine).is_none());
        assert!(valid.can_save(SettingsSection::Machine));
    }
}
