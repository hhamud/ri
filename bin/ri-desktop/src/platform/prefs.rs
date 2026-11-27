//! Device-local desktop preferences.
//!
//! These are things a person sets on *this* machine — whether a finished turn
//! should make a sound — rather than properties of a server or a workspace, so
//! they live in a small JSON file next to the connection pointer instead of in
//! the server database. A missing or unreadable file is a first launch, not an
//! error: the defaults apply.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::state::CompletionPing;

fn default_completion_ping() -> CompletionPing {
    CompletionPing::On
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopPrefs {
    /// Ping when a turn finishes and the session is waiting for input.
    #[serde(default = "default_completion_ping")]
    pub completion_ping: CompletionPing,
}

impl Default for DesktopPrefs {
    fn default() -> Self {
        Self {
            completion_ping: default_completion_ping(),
        }
    }
}

pub fn prefs_path() -> PathBuf {
    super::config::native_config_dir().join("preferences.json")
}

impl DesktopPrefs {
    /// Read the saved preferences. Unknown fields are ignored so a newer
    /// build's file still loads here.
    pub fn load_from(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create {}", parent.display()))?;
        }
        let body = serde_json::to_string_pretty(self)?;
        // Write then rename, so a crash mid-save leaves the previous file
        // intact instead of a truncated one that reads back as defaults.
        let staging = path.with_extension("json.tmp");
        std::fs::write(&staging, body).with_context(|| format!("write {}", staging.display()))?;
        std::fs::rename(&staging, path).with_context(|| format!("replace {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_uses_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let prefs = DesktopPrefs::load_from(&dir.path().join("preferences.json"));
        assert!(prefs.is_err());
        assert_eq!(DesktopPrefs::default().completion_ping, CompletionPing::On);
    }

    #[test]
    fn ping_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/preferences.json");
        DesktopPrefs {
            completion_ping: CompletionPing::Off,
        }
        .save_to(&path)
        .unwrap();
        assert_eq!(
            DesktopPrefs::load_from(&path).unwrap(),
            DesktopPrefs {
                completion_ping: CompletionPing::Off
            }
        );
        DesktopPrefs {
            completion_ping: CompletionPing::On,
        }
        .save_to(&path)
        .unwrap();
        assert_eq!(
            DesktopPrefs::load_from(&path).unwrap().completion_ping,
            CompletionPing::On,
            "a second save replaces the file rather than appending to it"
        );
        assert!(
            !path.with_extension("json.tmp").exists(),
            "the staging file is renamed, not left behind"
        );
    }

    #[test]
    fn empty_object_keeps_ping_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        std::fs::write(&path, "{}").unwrap();
        assert_eq!(
            DesktopPrefs::load_from(&path).unwrap().completion_ping,
            CompletionPing::On
        );
    }
}
