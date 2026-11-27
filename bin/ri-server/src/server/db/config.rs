use async_trait::async_trait;
use ri_sdk::config::ServerConfig;
use sqlx::prelude::FromRow;

use crate::server::db::Database;

/// Row mirror of the `server_config` single-row table.
#[derive(Debug, Clone, FromRow)]
struct ConfigRow {
    bind_addr: String,
    max_connections: i64,
    connection_timeout_secs: i64,
    #[sqlx(default)]
    serper_api_key: Option<String>,
    web_bind_addr: String,
    auth_token: String,
    net_posture: String,
    #[sqlx(default)]
    default_model: String,
    #[sqlx(default)]
    default_thinking_level: String,
    #[sqlx(default)]
    cage_connect_loopback: i64,
    #[sqlx(default)]
    net_allowlist: String,
    #[sqlx(default)]
    github_api_base: String,
    #[sqlx(default)]
    github_login_base: String,
    #[sqlx(default)]
    github_git_base: String,
    #[sqlx(default)]
    cage_socket: String,
    #[sqlx(default)]
    cage_audit_dir: String,
    #[sqlx(default)]
    cage_scratch_dir: String,
    #[sqlx(default)]
    cage_exec_dirs: String,
    #[sqlx(default)]
    cage_protected_paths: String,
    #[sqlx(default)]
    cage_fs_rules: String,
    #[sqlx(default)]
    cage_net_dns: String,
    #[sqlx(default)]
    cage_uv_bin_dir: String,
    #[sqlx(default)]
    cage_pids_max: Option<i64>,
    #[sqlx(default)]
    cage_timeout_secs: i64,
    #[sqlx(default)]
    cage_allow_unrestricted_host: i64,
    #[sqlx(default)]
    cage_default_credential_guard: i64,
    #[sqlx(default)]
    cage_unrestricted_idle_mins: Option<i64>,
    #[sqlx(default)]
    github_projects_root: String,
    #[sqlx(default)]
    github_token_path: String,
}

impl From<ConfigRow> for ServerConfig {
    fn from(r: ConfigRow) -> Self {
        let mut model = ri_sdk::config::ModelConfig::default();
        if !r.default_model.trim().is_empty() {
            model.model = r.default_model;
        }
        if let Some(level) = ri_sdk::config::ThinkingLevel::parse(&r.default_thinking_level) {
            model.thinking_level = level;
        }
        ServerConfig {
            bind_addr: r.bind_addr,
            model,
            max_connections: r.max_connections as usize,
            connection_timeout_secs: r.connection_timeout_secs as u64,
            serper_api_key: r.serper_api_key,
            auth_token: (!r.auth_token.is_empty()).then_some(r.auth_token),
            net_posture: ri_sdk::config::NetPosture::parse(&r.net_posture),
            net_allowlist: r.net_allowlist,
            cage_connect_loopback: r.cage_connect_loopback != 0,
            github_api_base: r.github_api_base,
            github_login_base: r.github_login_base,
            github_git_base: r.github_git_base,
            cage_socket: r.cage_socket,
            cage_audit_dir: r.cage_audit_dir,
            cage_scratch_dir: r.cage_scratch_dir,
            cage_exec_dirs: r.cage_exec_dirs,
            cage_protected_paths: r.cage_protected_paths,
            cage_fs_rules: r.cage_fs_rules,
            cage_net_dns: r.cage_net_dns,
            cage_uv_bin_dir: r.cage_uv_bin_dir,
            cage_pids_max: r.cage_pids_max.map(|value| value.max(0) as u32),
            cage_timeout_secs: r.cage_timeout_secs.max(0) as u64,
            cage_allow_unrestricted_host: r.cage_allow_unrestricted_host != 0,
            cage_default_credential_guard: r.cage_default_credential_guard != 0,
            cage_unrestricted_idle_mins: r
                .cage_unrestricted_idle_mins
                .map(|value| value.max(0) as u32),
            github_projects_root: r.github_projects_root,
            github_token_path: r.github_token_path,
        }
    }
}

impl From<&ServerConfig> for ConfigRow {
    fn from(c: &ServerConfig) -> Self {
        ConfigRow {
            bind_addr: c.bind_addr.clone(),
            max_connections: c.max_connections as i64,
            connection_timeout_secs: c.connection_timeout_secs as i64,
            serper_api_key: c.serper_api_key.clone(),
            web_bind_addr: String::new(),
            auth_token: c.auth_token.clone().unwrap_or_default(),
            net_posture: c.net_posture.as_str().to_string(),
            net_allowlist: c.net_allowlist.clone(),
            cage_connect_loopback: i64::from(c.cage_connect_loopback),
            github_api_base: c.github_api_base.clone(),
            github_login_base: c.github_login_base.clone(),
            github_git_base: c.github_git_base.clone(),
            cage_socket: c.cage_socket.clone(),
            cage_audit_dir: c.cage_audit_dir.clone(),
            cage_scratch_dir: c.cage_scratch_dir.clone(),
            cage_exec_dirs: c.cage_exec_dirs.clone(),
            cage_protected_paths: c.cage_protected_paths.clone(),
            cage_fs_rules: c.cage_fs_rules.clone(),
            cage_net_dns: c.cage_net_dns.clone(),
            cage_uv_bin_dir: c.cage_uv_bin_dir.clone(),
            cage_pids_max: c.cage_pids_max.map(i64::from),
            cage_timeout_secs: c.cage_timeout_secs as i64,
            cage_allow_unrestricted_host: i64::from(c.cage_allow_unrestricted_host),
            cage_default_credential_guard: i64::from(c.cage_default_credential_guard),
            cage_unrestricted_idle_mins: c.cage_unrestricted_idle_mins.map(i64::from),
            github_projects_root: c.github_projects_root.clone(),
            github_token_path: c.github_token_path.clone(),
            default_model: c.model.model.clone(),
            default_thinking_level: c.model.thinking_level.as_str().to_string(),
        }
    }
}

/// Columns [`ConfigRepository::save_config`] writes.
///
/// One declared list, with the placeholders derived from it: an INSERT whose
/// arity drifts from its column list silently resets columns to their
/// defaults, which is exactly how `net_posture` was lost before.
const SAVE_COLUMNS: &str = "\
bind_addr,
max_connections,
connection_timeout_secs,
serper_api_key,
web_bind_addr,
auth_token,
net_posture,
net_allowlist,
default_model,
default_thinking_level,
cage_connect_loopback,
github_api_base,
github_login_base,
github_git_base,
cage_socket,
cage_audit_dir,
cage_scratch_dir,
cage_exec_dirs,
cage_protected_paths,
cage_fs_rules,
cage_net_dns,
cage_uv_bin_dir,
cage_pids_max,
cage_timeout_secs,
cage_allow_unrestricted_host,
cage_default_credential_guard,
cage_unrestricted_idle_mins,
github_projects_root,
github_token_path
";

#[async_trait]
pub trait ConfigRepository {
    /// Load the full server configuration from the single-row `server_config`
    /// table. Returns `ServerConfig::default()` if no row exists yet.
    async fn load_config(&self) -> Result<ServerConfig, sqlx::Error>;

    /// Persist the server configuration (UPSERT on the single row).
    async fn save_config(&self, config: &ServerConfig) -> Result<(), sqlx::Error>;
}

#[async_trait]
impl ConfigRepository for Database {
    async fn load_config(&self) -> Result<ServerConfig, sqlx::Error> {
        let row: Option<ConfigRow> =
            sqlx::query_as::<_, ConfigRow>("SELECT * FROM server_config WHERE id = 1")
                .fetch_optional(&self.read_pool)
                .await?;
        match row {
            Some(r) => Ok(r.into()),
            None => Ok(ServerConfig::default()),
        }
    }

    async fn save_config(&self, config: &ServerConfig) -> Result<(), sqlx::Error> {
        let row = ConfigRow::from(config);
        let placeholders = vec!["?"; SAVE_COLUMNS.split(',').count()].join(", ");
        let sql = format!(
            "INSERT OR REPLACE INTO server_config (id, {}) VALUES (1, {placeholders})",
            SAVE_COLUMNS
        );
        sqlx::query(&sql)
            .bind(&row.bind_addr)
            .bind(row.max_connections)
            .bind(row.connection_timeout_secs)
            .bind(&row.serper_api_key)
            .bind(&row.web_bind_addr)
            .bind(&row.auth_token)
            .bind(&row.net_posture)
            .bind(&row.net_allowlist)
            .bind(&row.default_model)
            .bind(&row.default_thinking_level)
            .bind(row.cage_connect_loopback)
            .bind(&row.github_api_base)
            .bind(&row.github_login_base)
            .bind(&row.github_git_base)
            .bind(&row.cage_socket)
            .bind(&row.cage_audit_dir)
            .bind(&row.cage_scratch_dir)
            .bind(&row.cage_exec_dirs)
            .bind(&row.cage_protected_paths)
            .bind(&row.cage_fs_rules)
            .bind(&row.cage_net_dns)
            .bind(&row.cage_uv_bin_dir)
            .bind(row.cage_pids_max)
            .bind(row.cage_timeout_secs)
            .bind(row.cage_allow_unrestricted_host)
            .bind(row.cage_default_credential_guard)
            .bind(row.cage_unrestricted_idle_mins)
            .bind(&row.github_projects_root)
            .bind(&row.github_token_path)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    async fn test_db() -> (Database, TempDir) {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("test.db");
        let db = Database::open(&db_path).await.unwrap();
        (db, dir)
    }

    #[tokio::test]
    async fn test_load_config_defaults_when_empty() {
        let (db, _dir) = test_db().await;
        let cfg = db.load_config().await.unwrap();
        // Should return ServerConfig::default() when no row exists
        assert_eq!(cfg.bind_addr, "127.0.0.1:7360");
        assert_eq!(cfg.max_connections, 100);
    }

    #[tokio::test]
    async fn legacy_toolchain_and_client_id_columns_do_not_affect_settings() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("test.db");
        let db = Database::open(&db_path).await.unwrap();
        sqlx::query(
            "ALTER TABLE server_config ADD COLUMN github_client_id TEXT NOT NULL DEFAULT ''",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        sqlx::query(
            "ALTER TABLE server_config ADD COLUMN cage_toolchain_dirs TEXT NOT NULL DEFAULT ''",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        // Reopen before reading `SELECT *`. SQLite re-prepares a statement after
        // ALTER TABLE, but sqlx keeps the column metadata from the first
        // prepare; a cached narrower row then panics the driver while building
        // the widened row. A fresh pool sees only the final schema.
        db.pool.close().await;
        drop(db);
        let db = Database::open(&db_path).await.unwrap();
        db.save_config(&ServerConfig::default()).await.unwrap();
        sqlx::query("UPDATE server_config SET cage_toolchain_dirs = '/obsolete/toolchain', github_client_id = 'obsolete-app', max_connections = 123")
            .execute(&db.pool)
            .await
            .unwrap();
        let config = db.load_config().await.unwrap();
        assert_eq!(config.max_connections, 123);
        db.save_config(&config).await.unwrap();
        assert_eq!(db.load_config().await.unwrap().max_connections, 123);
    }

    #[tokio::test]
    async fn test_save_and_load_config_roundtrip() {
        let (db, _dir) = test_db().await;
        let cfg = ServerConfig {
            bind_addr: "0.0.0.0:9999".to_string(),
            max_connections: 200,
            serper_api_key: Some("sk-serper".to_string()),
            ..Default::default()
        };

        db.save_config(&cfg).await.unwrap();

        let loaded = db.load_config().await.unwrap();
        assert_eq!(loaded.bind_addr, "0.0.0.0:9999");
        assert_eq!(loaded.max_connections, 200);
        assert_eq!(loaded.serper_api_key, Some("sk-serper".to_string()));
    }

    #[tokio::test]
    async fn test_save_overwrites_single_row() {
        let (db, _dir) = test_db().await;
        let cfg1 = ServerConfig {
            bind_addr: "first".to_string(),
            ..Default::default()
        };
        db.save_config(&cfg1).await.unwrap();

        let cfg2 = ServerConfig {
            bind_addr: "second".to_string(),
            ..Default::default()
        };
        db.save_config(&cfg2).await.unwrap();

        let loaded = db.load_config().await.unwrap();
        assert_eq!(loaded.bind_addr, "second");
    }

    #[tokio::test]
    async fn test_cage_settings_roundtrip() {
        let (db, _dir) = test_db().await;
        let mut cfg = ServerConfig::default();
        // Defaults are the safe pre-configuration state.
        assert!(cfg.cage_connect_loopback);

        cfg.cage_connect_loopback = false;
        // Regression: the net posture must survive a save, not fall back to the
        // column default because the UPSERT omitted it.
        cfg.net_posture = ri_sdk::config::NetPosture::Hermetic;
        cfg.net_allowlist = "10.0.0.0/8,192.168.1.0/24".to_string();
        cfg.cage_fs_rules =
            r#"[{"path":"/srv/data","read":true,"write":true,"exec":false}]"#.to_string();
        cfg.github_api_base = "https://api.example".to_string();
        cfg.github_login_base = "https://login.example".to_string();
        cfg.github_git_base = "https://git.example".to_string();
        db.save_config(&cfg).await.unwrap();

        let loaded = db.load_config().await.unwrap();
        assert!(!loaded.cage_connect_loopback);
        assert_eq!(loaded.net_posture, ri_sdk::config::NetPosture::Hermetic);
        assert_eq!(loaded.net_allowlist, "10.0.0.0/8,192.168.1.0/24");
        assert_eq!(
            loaded.cage_fs_rules,
            r#"[{"path":"/srv/data","read":true,"write":true,"exec":false}]"#
        );
        assert_eq!(loaded.github_api_base, "https://api.example");
        assert_eq!(loaded.github_login_base, "https://login.example");
        assert_eq!(loaded.github_git_base, "https://git.example");
    }

    #[tokio::test]
    async fn test_config_defaults_keep_the_public_github_endpoints() {
        let (db, _dir) = test_db().await;
        let loaded = db.load_config().await.unwrap();
        assert_eq!(loaded.github_api_base, "https://api.github.com");
        assert_eq!(loaded.github_login_base, "https://github.com");
        assert_eq!(loaded.github_git_base, "https://github.com");
        assert!(loaded.net_allowlist.is_empty());
    }

    #[tokio::test]
    async fn test_save_and_load_default_model_and_thinking() {
        let (db, _dir) = test_db().await;
        let mut cfg = ServerConfig::default();
        cfg.model.model = "deepseek-v4-pro".to_string();
        cfg.model.thinking_level = ri_sdk::config::ThinkingLevel::Minimal;
        db.save_config(&cfg).await.unwrap();

        let loaded = db.load_config().await.unwrap();
        assert_eq!(loaded.model.model, "deepseek-v4-pro");
        assert_eq!(
            loaded.model.thinking_level,
            ri_sdk::config::ThinkingLevel::Minimal
        );
    }
}
