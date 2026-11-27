use super::super::error::{PlatformError, PlatformErrorKind, Result};
use super::token::{jwt_exp, now_secs};
use super::*;

pub(super) struct GrokCliSession {
    pub(super) access_token: String,
    pub(super) refresh_token: String,
    pub(super) expires_at: i64,
}

pub(super) fn grok_auth_path() -> std::path::PathBuf {
    if let Ok(home) = std::env::var("GROK_HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return std::path::PathBuf::from(trimmed).join("auth.json");
        }
    }
    dirs::home_dir()
        .unwrap_or_default()
        .join(".grok")
        .join("auth.json")
}

pub(super) fn load_grok_cli_session() -> Result<GrokCliSession> {
    let path = grok_auth_path();
    let text = std::fs::read_to_string(&path).map_err(|source| {
        PlatformError::with_source(
            "Grok login file",
            PlatformErrorKind::LoginFileUnreadable(path.clone()),
            source,
        )
    })?;
    parse_grok_auth_json(&text)
}

pub(super) fn parse_grok_auth_json(text: &str) -> Result<GrokCliSession> {
    // The file is either one entry or a map of client ids to entries.
    if let Ok(entry) = serde_json::from_str::<GrokEntry>(text)
        && entry.key.is_some()
        && entry.refresh_token.is_some()
    {
        return entry.session();
    }
    let entries: std::collections::BTreeMap<String, GrokEntrySlot> = serde_json::from_str(text)
        .map_err(|source| {
            PlatformError::with_source("Grok login file", PlatformErrorKind::InvalidJson, source)
        })?;
    if entries.is_empty() {
        return Err(PlatformError::new(
            "Grok login file",
            PlatformErrorKind::EmptyLoginFile(grok_auth_path()),
        ));
    }
    // BTreeMap keeps the choice deterministic across runs; a file usually holds
    // one usable entry, and the client id decides when it holds several.
    let mut fallback = None;
    for (key, slot) in entries {
        let GrokEntrySlot::Entry(entry) = slot else {
            continue;
        };
        let Ok(session) = entry.session() else {
            continue;
        };
        if entry.client_id() == CLIENT_ID || key.contains(CLIENT_ID) {
            return Ok(session);
        }
        fallback.get_or_insert(session);
    }
    fallback.ok_or_else(|| {
        PlatformError::new(
            "Grok login file",
            PlatformErrorKind::MissingLoginField("refresh_token"),
        )
    })
}

/// One stored login. Unknown and wrongly typed siblings are ignored by serde.
#[derive(Debug, serde::Deserialize)]
pub(super) struct GrokEntry {
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_at: Option<String>,
    #[serde(default)]
    oidc_client_id: Option<String>,
}

/// A map value that may or may not be a login entry; scalars and other shapes
/// are skipped rather than failing the whole file.
#[derive(Debug, serde::Deserialize)]
#[serde(untagged)]
enum GrokEntrySlot {
    Entry(GrokEntry),
    Other(serde::de::IgnoredAny),
}

impl GrokEntry {
    fn client_id(&self) -> &str {
        self.oidc_client_id.as_deref().unwrap_or("")
    }

    fn session(&self) -> Result<GrokCliSession> {
        let access = self.key.as_deref().unwrap_or("").trim().to_string();
        let refresh = self
            .refresh_token
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string();
        if access.is_empty() || refresh.is_empty() {
            return Err(PlatformError::new(
                "Grok login file",
                PlatformErrorKind::MissingLoginField("tokens"),
            ));
        }
        let expires_at = self
            .expires_at
            .as_deref()
            .and_then(|iso| chrono::DateTime::parse_from_rfc3339(iso).ok())
            .map(|when| when.timestamp())
            .or_else(|| jwt_exp(&access))
            .unwrap_or_else(|| now_secs().saturating_add(3600));
        Ok(GrokCliSession {
            access_token: access,
            refresh_token: refresh,
            expires_at,
        })
    }
}
