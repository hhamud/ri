//! Auth token storage.
//!
//! Electron wrote an encrypted blob via `safeStorage` to `token.bin`. Native
//! Keychain cannot decrypt that blob. This module:
//! 1. Stores new tokens in the macOS Keychain (service `com.ri.agent`).
//! 2. Detects a leftover Electron blob and reports `MigrationStatus::ReentryRequired`
//!    instead of claiming a silent migration.

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationStatus {
    NativeKeychain,
    ReentryRequired,
    Unavailable,
}

pub struct CredentialStore {
    service: String,
    account: String,
}

impl Default for CredentialStore {
    fn default() -> Self {
        Self {
            service: "com.ri.agent".into(),
            account: "auth_token".into(),
        }
    }
}

impl CredentialStore {
    /// Credentials belong to a server; changing gateways cannot reuse another
    /// server's token. Preserve the legacy account for the default local server.
    pub fn for_backend(backend: &str) -> Self {
        use sha2::{Digest, Sha256};
        let backend = backend.trim().trim_end_matches('/');
        let account = if backend == super::config::DEFAULT_BACKEND {
            "auth_token".to_string()
        } else {
            format!("auth_token-{:x}", Sha256::digest(backend.as_bytes()))
        };
        Self {
            service: "com.ri.agent".into(),
            account,
        }
    }

    pub fn migration_status(&self) -> MigrationStatus {
        if self.get().ok().flatten().is_some() {
            return MigrationStatus::NativeKeychain;
        }
        if electron_token_blob_exists() {
            MigrationStatus::ReentryRequired
        } else {
            MigrationStatus::Unavailable
        }
    }

    pub fn get(&self) -> anyhow::Result<Option<String>> {
        #[cfg(target_os = "macos")]
        {
            use security_framework::passwords::get_generic_password;
            match get_generic_password(&self.service, &self.account) {
                Ok(bytes) => Ok(Some(String::from_utf8(bytes)?)),
                Err(_) => Ok(None),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let path = fallback_path(&self.account);
            match std::fs::read_to_string(path) {
                Ok(s) => Ok(Some(s)),
                Err(_) => Ok(None),
            }
        }
    }

    pub fn set(&self, token: &str) -> anyhow::Result<()> {
        #[cfg(target_os = "macos")]
        {
            use security_framework::passwords::{delete_generic_password, set_generic_password};
            let _ = delete_generic_password(&self.service, &self.account);
            set_generic_password(&self.service, &self.account, token.as_bytes())?;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let path = fallback_path(&self.account);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            use std::io::Write;
            #[cfg(unix)]
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            options.mode(0o600);
            let mut file = options.open(path)?;
            #[cfg(unix)]
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            file.write_all(token.as_bytes())?;
            file.sync_all()?;
            Ok(())
        }
    }
}

fn electron_token_blob_exists() -> bool {
    dirs::home_dir()
        .map(|h| h.join("Library/Application Support/RI/token.bin"))
        .map(|p| p.is_file())
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn fallback_path(account: &str) -> PathBuf {
    super::config::native_config_dir().join(account)
}

#[cfg(target_os = "macos")]
#[allow(dead_code)]
fn fallback_path(account: &str) -> PathBuf {
    super::config::native_config_dir().join(account)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gateway_credentials_are_scoped_and_local_credentials_keep_their_account() {
        assert_eq!(
            CredentialStore::for_backend(super::super::config::DEFAULT_BACKEND).account,
            "auth_token"
        );
        assert_eq!(
            CredentialStore::for_backend("https://gateway.example/").account,
            CredentialStore::for_backend("https://gateway.example").account
        );
        assert_ne!(
            CredentialStore::for_backend("https://a.example").account,
            CredentialStore::for_backend("https://b.example").account
        );
    }
}
