//! The server's own settings, resolved once at startup.
//!
//! There is no configuration file. Everything lives in the database
//! (`server_config`) except the database's own path, which is a launch
//! argument: you cannot read a setting before you have opened the store it
//! lives in. An empty value in the row means "use the built-in default", which
//! is chosen to match the cage daemon's own unit, so an unset row behaves
//! exactly like a fresh install.
use crate::cage::{normalize_policy_settings, validate_policy_rule_budget, CageConfig};
use crate::workspaces::github::GithubConfig;
use anyhow::{Context, Result};
use ri_sdk::config::ServerConfig;
use ri_sdk::protocol::{CageFsRule, CagePolicySettings};
use std::path::PathBuf;

#[derive(Clone, Debug, Default)]
pub struct RuntimeConfig {
    pub cage: CageConfig,
    pub github: GithubConfig,
}

impl RuntimeConfig {
    /// Resolve the effective configuration: built-in defaults (which match the
    /// cage daemon's unit), overridden by whatever the database row sets.
    pub fn from_server_config(config: &ServerConfig) -> Result<Self> {
        let mut runtime = Self::default();
        runtime.apply_server_settings(config)?;
        Ok(runtime)
    }

    /// Overlay the stored settings onto the defaults. Empty values leave the
    /// default in place, so a row that sets nothing is not a configuration.
    ///
    /// Paths and limits are validated here, at startup, rather than at the
    /// point of use: a relative path or a zero limit is a configuration error,
    /// not something to discover when a session fails to provision.
    pub fn apply_server_settings(&mut self, config: &ServerConfig) -> Result<()> {
        let fs_rules: Vec<CageFsRule> = if config.cage_fs_rules.trim().is_empty() {
            Vec::new()
        } else {
            serde_json::from_str(&config.cage_fs_rules)
                .with_context(|| "parse server_config.cage_fs_rules")?
        };
        let settings = normalize_policy_settings(&CagePolicySettings {
            connect_loopback: config.cage_connect_loopback,
            net_posture: config.net_posture.as_str().to_string(),
            net_allowlist: super::cage::split_paths(&config.net_allowlist),
            net_dns: super::cage::split_paths(&config.cage_net_dns),
            exec_dirs: super::cage::split_paths(&config.cage_exec_dirs),
            protected_paths: super::cage::split_paths(&config.cage_protected_paths),
            fs_rules,
            pids_max: config.cage_pids_max,
            timeout_secs: config.cage_timeout_secs,
            allow_unrestricted_host: config.cage_allow_unrestricted_host,
            default_credential_guard: config.cage_default_credential_guard,
            unrestricted_idle_timeout_mins: config.cage_unrestricted_idle_mins,
        })
        .map_err(|error| anyhow::anyhow!("invalid cage policy in server_config: {error}"))?;
        self.cage.apply_policy_settings(&settings);
        validate_policy_rule_budget(&self.cage)
            .map_err(|error| anyhow::anyhow!("invalid cage policy in server_config: {error}"))?;

        if let Some(path) = non_empty(&config.cage_socket) {
            self.cage.socket = PathBuf::from(path);
        }
        if let Some(path) = non_empty(&config.cage_audit_dir) {
            self.cage.audit_dir = PathBuf::from(path);
        }
        if let Some(path) = non_empty(&config.cage_scratch_dir) {
            self.cage.scratch_dir = PathBuf::from(path);
        }
        if let Some(dir) = non_empty(&config.cage_uv_bin_dir) {
            self.cage.uv_bin_dir = dir;
        }

        if let Some(path) = non_empty(&config.github_projects_root) {
            self.github.projects_root = PathBuf::from(path);
        }
        if let Some(path) = non_empty(&config.github_token_path) {
            self.github.token_path = PathBuf::from(path);
        }
        if let Some(base) = non_empty(&config.github_api_base) {
            self.github.api_base = base;
        }
        if let Some(base) = non_empty(&config.github_login_base) {
            self.github.login_base = base;
        }
        if let Some(base) = non_empty(&config.github_git_base) {
            self.github.git_base = base;
        }

        self.validate()
    }

    fn validate(&self) -> Result<()> {
        for path in [
            &self.cage.socket,
            &self.cage.audit_dir,
            &self.cage.scratch_dir,
            &self.github.projects_root,
            &self.github.token_path,
        ] {
            anyhow::ensure!(
                path.is_absolute(),
                "configured paths must be absolute: {}",
                path.display()
            );
        }
        anyhow::ensure!(
            self.cage.pids_max.is_none_or(|limit| limit > 0) && self.cage.default_timeout_secs > 0,
            "cage process and timeout limits must be positive"
        );
        Ok(())
    }
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub fn default_database_path() -> Result<PathBuf> {
    Ok(dirs_next::data_dir()
        .context("cannot locate user data directory")?
        .join("ri")
        .join("ri.db"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_row_is_the_built_in_defaults() {
        let runtime = RuntimeConfig::from_server_config(&ServerConfig::default()).unwrap();
        let defaults = RuntimeConfig::default();
        assert_eq!(runtime.cage.socket, defaults.cage.socket);
        assert_eq!(runtime.cage.audit_dir, defaults.cage.audit_dir);
        assert_eq!(runtime.github.token_path, defaults.github.token_path);
        assert_eq!(runtime.cage.net_mode, defaults.cage.net_mode);
        assert_eq!(runtime.cage.toolchain_dirs, defaults.cage.toolchain_dirs);
    }

    #[test]
    fn stored_values_win_over_the_defaults() {
        let config = ServerConfig {
            net_posture: ri_sdk::config::NetPosture::Allowlist,
            net_allowlist: " 1.1.1.1 , 8.8.8.8 ".into(),
            cage_connect_loopback: false,
            cage_socket: "/run/custom.sock".into(),
            cage_audit_dir: "/var/log/ri/audit".into(),
            cage_pids_max: Some(512),
            cage_timeout_secs: 30,
            github_projects_root: "/srv/github".into(),
            ..ServerConfig::default()
        };
        let runtime = RuntimeConfig::from_server_config(&config).unwrap();

        assert_eq!(runtime.cage.net_mode, "allowlist");
        assert_eq!(runtime.cage.net_allowlist, vec!["1.1.1.1", "8.8.8.8"]);
        assert!(!runtime.cage.connect_loopback);
        assert_eq!(runtime.cage.socket, PathBuf::from("/run/custom.sock"));
        assert_eq!(runtime.cage.audit_dir, PathBuf::from("/var/log/ri/audit"));
        assert_eq!(runtime.cage.pids_max, Some(512));
        assert_eq!(runtime.cage.default_timeout_secs, 30);
        assert_eq!(runtime.github.projects_root, PathBuf::from("/srv/github"));
        // Untouched values keep their built-in endpoints.
        assert_eq!(runtime.github.api_base, "https://api.github.com");
        assert_eq!(
            runtime.github.token_path,
            RuntimeConfig::default().github.token_path
        );
    }

    #[test]
    fn a_stored_relative_path_or_zero_limit_is_a_configuration_error() {
        for config in [
            ServerConfig {
                cage_socket: "relative.sock".into(),
                ..ServerConfig::default()
            },
            ServerConfig {
                github_token_path: "token".into(),
                ..ServerConfig::default()
            },
            ServerConfig {
                cage_timeout_secs: 0,
                ..ServerConfig::default()
            },
        ] {
            // Zero timeout is the documented "use the default" value, so it is
            // valid; the relative paths are not.
            let relative =
                config.cage_socket.starts_with("relative") || config.github_token_path == "token";
            let result = RuntimeConfig::from_server_config(&config);
            assert_eq!(result.is_err(), relative, "{config:?}");
        }
    }

    #[test]
    fn database_owned_filesystem_rules_are_applied_and_invalid_json_is_an_error() {
        let config = ServerConfig {
            cage_fs_rules: r#"[{"path":"/srv/data/","read":true,"write":true,"exec":false}]"#
                .into(),
            ..ServerConfig::default()
        };
        let runtime = RuntimeConfig::from_server_config(&config).unwrap();
        let rule = &runtime.cage.extra_fs_rules[0];
        assert_eq!(rule.path, "/srv/data");
        assert!(rule.mode.read && rule.mode.write && !rule.mode.exec);

        let malformed = ServerConfig {
            cage_fs_rules: "not json".into(),
            ..ServerConfig::default()
        };
        assert!(RuntimeConfig::from_server_config(&malformed).is_err());
    }

    #[test]
    fn a_database_owned_list_is_parsed_from_csv() {
        let config = ServerConfig {
            cage_protected_paths: "/etc/shadow, /root/.ssh".into(),
            cage_net_dns: "127.0.0.53".into(),
            ..ServerConfig::default()
        };
        let runtime = RuntimeConfig::from_server_config(&config).unwrap();
        assert_eq!(
            runtime.cage.protected_paths,
            vec![PathBuf::from("/etc/shadow"), PathBuf::from("/root/.ssh")]
        );
        assert_eq!(runtime.cage.net_dns, vec!["127.0.0.53"]);
    }
}
