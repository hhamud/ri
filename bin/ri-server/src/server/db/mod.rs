//! SQLite database for all RI persistence — replaces config.toml + JSONL files.
//!
//! Schema:
//!   config      — key/value store for RiConfig fields
//!   providers   — provider definitions (name, api_url, api_key, model)
//!   sessions    — session metadata (id, profile, created, updated)
//!   messages    — chat messages within a session (role, content, tool_calls, etc.)
//!   (profiles table removed — agents.md + server_config)

use serde::Serialize;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    FromRow, SqlitePool,
};
use std::path::Path;

use crate::server::db::provider::ProvidersRepository;

pub mod config;
pub mod message;
pub mod provider;
pub mod session;

pub struct Database {
    session_worktree_locks: tokio::sync::Mutex<
        std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>,
    >,
    /// Dedicated single-connection writer pool: serializes all write transactions
    /// in Rust so SQLite never hits `SQLITE_BUSY` on deferred read->write upgrades.
    pool: SqlitePool,
    /// Concurrent read-only pool (`read_only(true)`, `query_only=ON`) for SELECT
    /// queries and FTS5 searches that never block on or interfere with writes.
    read_pool: SqlitePool,
    /// Per-provider credential refresh locks.
    ///
    /// Owned by the database handle (shared as `Arc<Database>`) rather than a
    /// process-global map: no global mutable state, and each database —
    /// including each test's — gets its own locks.
    pub(crate) credential_locks: tokio::sync::Mutex<
        std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>,
    >,
}

impl Database {
    pub(crate) async fn session_worktree_lock(
        &self,
        session_id: &str,
    ) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        self.session_worktree_locks
            .lock()
            .await
            .entry(session_id.to_string())
            .or_default()
            .clone()
    }

    /// Open (or create) the database at the given path.
    pub async fn open(path: &Path) -> Result<Self, sqlx::Error> {
        const CURRENT_SCHEMA_VERSION: i64 = 2;

        let write_opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(std::time::Duration::from_secs(5))
            .pragma("temp_store", "MEMORY")
            .pragma("cache_size", "-16000")
            .pragma("mmap_size", "134217728")
            .pragma("recursive_triggers", "ON");
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(write_opts)
            .await?;

        let read_opts = SqliteConnectOptions::new()
            .filename(path)
            .read_only(true)
            .busy_timeout(std::time::Duration::from_secs(5))
            .pragma("temp_store", "MEMORY")
            .pragma("cache_size", "-16000")
            .pragma("mmap_size", "134217728")
            .pragma("query_only", "ON");
        let read_pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_lazy_with(read_opts);

        let db = Self {
            pool,
            read_pool,
            session_worktree_locks: Default::default(),
            credential_locks: tokio::sync::Mutex::new(std::collections::HashMap::new()),
        };

        let schema_version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&db.pool)
            .await
            .unwrap_or(0);

        // Create/extend the schema on every open. Every statement in
        // `ensure_schema` is idempotent (`CREATE ... IF NOT EXISTS`, guarded
        // `ensure_column`/`drop_column`), so running it unconditionally is both
        // safe and required: gating table creation on `user_version` meant that
        // a table added in a later release was never created on a database that
        // already reported the then-current version. That is how the
        // `undo_turns`/`undo_steps`/`undo_changes` tables went missing and every
        // tracked step failed with `no such table: undo_turns`.
        db.ensure_schema(path).await?;

        if schema_version < CURRENT_SCHEMA_VERSION {
            // Bulk index rebuild: only worth paying when upgrading an old DB.
            if schema_version < 2 {
                db.migrate_search_fts().await?;
            }
            sqlx::query(&format!("PRAGMA user_version = {CURRENT_SCHEMA_VERSION}"))
                .execute(&db.pool)
                .await?;
        }

        // Rows written before roles were typed carry the old column default
        // (`role = ''`), which cannot be decoded as `MessageRole` and used to
        // fail the whole session history load. Uses the partial index
        // `idx_messages_invalid_role`, so this is an O(1) no-op on healthy DBs.
        db.normalize_legacy_message_roles().await?;

        Ok(db)
    }

    async fn migrate_search_fts(&self) -> Result<(), sqlx::Error> {
        // External-content FTS5 indexes for chat messages and artifact versions.
        // Triggers keep them synchronized with the base tables; `'rebuild'`
        // backfills any pre-existing rows when upgrading from schema v0/v1.
        sqlx::query(
            "CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                content,
                content='messages',
                content_rowid='id',
                tokenize='unicode61'
            )",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE TRIGGER IF NOT EXISTS messages_fts_ai AFTER INSERT ON messages BEGIN
                INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
             END",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE TRIGGER IF NOT EXISTS messages_fts_ad AFTER DELETE ON messages BEGIN
                INSERT INTO messages_fts(messages_fts, rowid, content)
                VALUES('delete', old.id, old.content);
             END",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE TRIGGER IF NOT EXISTS messages_fts_au AFTER UPDATE OF content ON messages BEGIN
                INSERT INTO messages_fts(messages_fts, rowid, content)
                VALUES('delete', old.id, old.content);
                INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
             END",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query("INSERT INTO messages_fts(messages_fts) VALUES('rebuild')")
            .execute(&self.pool)
            .await?;

        sqlx::query(
            "CREATE VIRTUAL TABLE IF NOT EXISTS artifact_versions_fts USING fts5(
                title,
                content,
                content='artifact_versions',
                content_rowid='id',
                tokenize='unicode61'
            )",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE TRIGGER IF NOT EXISTS artifact_versions_fts_ai AFTER INSERT ON artifact_versions BEGIN
                INSERT INTO artifact_versions_fts(rowid, title, content)
                VALUES (new.id, new.title, new.content);
             END",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE TRIGGER IF NOT EXISTS artifact_versions_fts_ad AFTER DELETE ON artifact_versions BEGIN
                INSERT INTO artifact_versions_fts(artifact_versions_fts, rowid, title, content)
                VALUES('delete', old.id, old.title, old.content);
             END",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE TRIGGER IF NOT EXISTS artifact_versions_fts_au AFTER UPDATE OF title, content ON artifact_versions BEGIN
                INSERT INTO artifact_versions_fts(artifact_versions_fts, rowid, title, content)
                VALUES('delete', old.id, old.title, old.content);
                INSERT INTO artifact_versions_fts(rowid, title, content)
                VALUES (new.id, new.title, new.content);
             END",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query("INSERT INTO artifact_versions_fts(artifact_versions_fts) VALUES('rebuild')")
            .execute(&self.pool)
            .await?;

        Ok(())
    }

    /// Bring an existing database up to the current schema: create missing
    /// tables/indexes, add and drop columns. Runs on *every* open (not just on
    /// version bumps) so tables added in a later release still reach databases
    /// that already carry the current `user_version`.
    async fn ensure_schema(&self, path: &Path) -> Result<(), sqlx::Error> {
        self.create_tables().await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(metadata) = std::fs::metadata(path) {
                let mode = metadata.permissions().mode() & 0o777;
                if mode != 0o600 {
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
                }
            }
        }

        // Migrate from old key-value config to typed server_config.
        self.migrate_from_old_config().await?;

        // Older provider tables predate the category/config columns. Add
        // those columns before any repository query (including the duplicate
        // URL migration) touches them.
        self.ensure_column(
            "providers",
            "category",
            "ALTER TABLE providers ADD COLUMN category TEXT NOT NULL DEFAULT 'llm'",
        )
        .await?;
        self.ensure_column(
            "providers",
            "config",
            "ALTER TABLE providers ADD COLUMN config TEXT",
        )
        .await?;

        // Merge any LLM providers sharing an api_url (collapses the legacy
        // one-row-per-model pattern).
        self.merge_llm_providers_by_url().await?;

        // Add columns introduced after the initial schema (no-op when present).
        self.ensure_column(
            "server_config",
            "auth_token",
            "ALTER TABLE server_config ADD COLUMN auth_token TEXT NOT NULL DEFAULT ''",
        )
        .await?;
        self.ensure_column(
            "server_config",
            "net_posture",
            "ALTER TABLE server_config ADD COLUMN net_posture TEXT NOT NULL DEFAULT 'public'",
        )
        .await?;
        self.ensure_column(
            "server_config",
            "default_model",
            "ALTER TABLE server_config ADD COLUMN default_model TEXT NOT NULL DEFAULT ''",
        )
        .await?;
        self.ensure_column(
            "server_config",
            "default_thinking_level",
            "ALTER TABLE server_config ADD COLUMN default_thinking_level TEXT NOT NULL DEFAULT 'high'",
        )
        .await?;
        self.ensure_column(
            "server_config",
            "serper_api_key",
            "ALTER TABLE server_config ADD COLUMN serper_api_key TEXT",
        )
        .await?;
        // Settings of removed features: SearXNG web search and the context_7
        // docs tool are gone, so their columns go with them.
        for column in [
            "searxng_base_url",
            "searxng_default_engines",
            "context7_api_key",
        ] {
            self.drop_column("server_config", column).await?;
        }
        self.ensure_column(
            "server_config",
            "cage_connect_loopback",
            "ALTER TABLE server_config ADD COLUMN cage_connect_loopback INTEGER NOT NULL DEFAULT 1",
        )
        .await?;
        self.ensure_column(
            "server_config",
            "net_allowlist",
            "ALTER TABLE server_config ADD COLUMN net_allowlist TEXT NOT NULL DEFAULT ''",
        )
        .await?;
        self.ensure_column(
            "server_config",
            "github_api_base",
            "ALTER TABLE server_config ADD COLUMN github_api_base TEXT NOT NULL DEFAULT 'https://api.github.com'",
        )
        .await?;
        self.ensure_column(
            "server_config",
            "github_login_base",
            "ALTER TABLE server_config ADD COLUMN github_login_base TEXT NOT NULL DEFAULT 'https://github.com'",
        )
        .await?;
        self.ensure_column(
            "server_config",
            "github_git_base",
            "ALTER TABLE server_config ADD COLUMN github_git_base TEXT NOT NULL DEFAULT 'https://github.com'",
        )
        .await?;
        // Machine paths. Empty means the built-in default (which is what the
        // cage daemon's unit uses), so an unset row behaves like a fresh install.
        for (column, default) in [
            ("cage_socket", "''"),
            ("cage_audit_dir", "''"),
            ("cage_scratch_dir", "''"),
            ("cage_exec_dirs", "''"),
            ("cage_protected_paths", "''"),
            ("cage_fs_rules", "'[]'"),
            ("cage_net_dns", "''"),
            ("cage_uv_bin_dir", "''"),
            ("github_projects_root", "''"),
            ("github_token_path", "''"),
        ] {
            self.ensure_column(
                "server_config",
                column,
                &format!(
                    "ALTER TABLE server_config ADD COLUMN {column} TEXT NOT NULL DEFAULT {default}"
                ),
            )
            .await?;
        }
        self.ensure_column(
            "server_config",
            "cage_pids_max",
            "ALTER TABLE server_config ADD COLUMN cage_pids_max INTEGER",
        )
        .await?;
        self.ensure_column(
            "server_config",
            "cage_timeout_secs",
            "ALTER TABLE server_config ADD COLUMN cage_timeout_secs INTEGER NOT NULL DEFAULT 0",
        )
        .await?;
        let allow_host_default = if cfg!(target_os = "macos") { 1 } else { 0 };
        self.ensure_column(
            "server_config",
            "cage_allow_unrestricted_host",
            &format!(
                "ALTER TABLE server_config ADD COLUMN cage_allow_unrestricted_host INTEGER NOT NULL DEFAULT {allow_host_default}"
            ),
        )
        .await?;
        self.ensure_column(
            "server_config",
            "cage_default_credential_guard",
            "ALTER TABLE server_config ADD COLUMN cage_default_credential_guard INTEGER NOT NULL DEFAULT 1",
        )
        .await?;
        self.ensure_column(
            "server_config",
            "cage_unrestricted_idle_mins",
            "ALTER TABLE server_config ADD COLUMN cage_unrestricted_idle_mins INTEGER DEFAULT 30",
        )
        .await?;
        self.ensure_column(
            "sessions",
            "access_policy_json",
            "ALTER TABLE sessions ADD COLUMN access_policy_json TEXT NOT NULL DEFAULT ''",
        )
        .await?;
        self.ensure_column(
            "workspaces",
            "root_dir",
            "ALTER TABLE workspaces ADD COLUMN root_dir TEXT NOT NULL DEFAULT ''",
        )
        .await?;
        // The `ssh` command that reaches the machine holding `root_dir`.
        // Empty means the directory is on this server.
        self.ensure_column(
            "workspaces",
            "ssh_command",
            "ALTER TABLE workspaces ADD COLUMN ssh_command TEXT NOT NULL DEFAULT ''",
        )
        .await?;

        // Uploaded image bodies live with their metadata row (upload writes
        // the file to disk *and* the base64 here); NULL for non-images and
        // for rows created before this column existed.
        self.ensure_column(
            "workspace_files",
            "data_b64",
            "ALTER TABLE workspace_files ADD COLUMN data_b64 TEXT",
        )
        .await?;

        // Persona profiles are gone: agents.md + server_config replace them.
        // sessions.profile_id stays as an unused string so we don't rewrite
        // existing session rows.
        sqlx::query("DROP TABLE IF EXISTS profiles")
            .execute(&self.pool)
            .await?;

        // Performance indexes for workspace/session/provider lookups and legacy role check.
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_sessions_workspace ON sessions(workspace_id)",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_provider_models_id ON provider_models(id)",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_subagent_runs_parent ON subagent_runs(parent_session_id)",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_messages_invalid_role ON messages(id) \
             WHERE role IS NULL OR role NOT IN ('user', 'system', 'assistant', 'tool', 'developer')",
        )
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Expose the dedicated single-connection writer pool for mutations and SessionManager.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Expose the concurrent read-only pool for SELECT queries and FTS5 searches.
    pub fn read_pool(&self) -> &SqlitePool {
        &self.read_pool
    }

    /// Add a column to an existing table if it is not already present.
    /// `alter_sql` must be a valid `ALTER TABLE ... ADD COLUMN` statement.
    async fn ensure_column(
        &self,
        table: &str,
        column: &str,
        alter_sql: &str,
    ) -> Result<(), sqlx::Error> {
        let cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
            .bind(table)
            .fetch_all(&self.pool)
            .await?;
        if !cols.iter().any(|c| c == column) {
            sqlx::query(alter_sql).execute(&self.pool).await?;
        }
        Ok(())
    }

    /// Drop a column whose feature was removed. No-op when it is already gone,
    /// so it is safe to run on every open.
    async fn drop_column(&self, table: &str, column: &str) -> Result<(), sqlx::Error> {
        let cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
            .bind(table)
            .fetch_all(&self.pool)
            .await?;
        if cols.iter().any(|c| c == column) {
            sqlx::query(&format!("ALTER TABLE {table} DROP COLUMN {column}"))
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    async fn create_tables(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS server_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                bind_addr TEXT NOT NULL DEFAULT '127.0.0.1:7360',
                max_connections INTEGER NOT NULL DEFAULT 100,
                connection_timeout_secs INTEGER NOT NULL DEFAULT 300,
                serper_api_key TEXT,
                web_bind_addr TEXT NOT NULL DEFAULT '0.0.0.0:3000',
                auth_token TEXT NOT NULL DEFAULT '',
                cage_connect_loopback INTEGER NOT NULL DEFAULT 1,
                net_allowlist TEXT NOT NULL DEFAULT '',
                github_api_base TEXT NOT NULL DEFAULT 'https://api.github.com',
                github_login_base TEXT NOT NULL DEFAULT 'https://github.com',
                github_git_base TEXT NOT NULL DEFAULT 'https://github.com',
                cage_socket TEXT NOT NULL DEFAULT '',
                cage_audit_dir TEXT NOT NULL DEFAULT '',
                cage_scratch_dir TEXT NOT NULL DEFAULT '',
                cage_exec_dirs TEXT NOT NULL DEFAULT '',
                cage_protected_paths TEXT NOT NULL DEFAULT '',
                cage_fs_rules TEXT NOT NULL DEFAULT '[]',
                cage_net_dns TEXT NOT NULL DEFAULT '',
                cage_uv_bin_dir TEXT NOT NULL DEFAULT '',
                cage_pids_max INTEGER,
                cage_timeout_secs INTEGER NOT NULL DEFAULT 0,
                cage_allow_unrestricted_host INTEGER NOT NULL DEFAULT 0,
                cage_default_credential_guard INTEGER NOT NULL DEFAULT 1,
                cage_unrestricted_idle_mins INTEGER DEFAULT 30,
                github_projects_root TEXT NOT NULL DEFAULT '',
                github_token_path TEXT NOT NULL DEFAULT ''
            )",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS usage_records (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                model TEXT NOT NULL,
                provider TEXT NOT NULL DEFAULT '',
                prompt_tokens INTEGER NOT NULL DEFAULT 0,
                completion_tokens INTEGER NOT NULL DEFAULT 0,
                cache_hit_tokens INTEGER NOT NULL DEFAULT 0,
                cache_miss_tokens INTEGER NOT NULL DEFAULT 0,
                timestamp TEXT NOT NULL DEFAULT '',
                session_id TEXT NOT NULL DEFAULT ''
            )",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS providers (
                name     TEXT PRIMARY KEY,
                api_url  TEXT NOT NULL DEFAULT '',
                api_key  TEXT,
                category TEXT NOT NULL DEFAULT 'llm',
                config   TEXT
            )",
        )
        .execute(&self.pool)
        .await?;

        // OAuth material has a separate access boundary from provider config.
        // Refresh tokens never travel in ProviderConfig or providers_list.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS provider_oauth_credentials (
                provider_name   TEXT PRIMARY KEY REFERENCES providers(name) ON DELETE CASCADE,
                access_token    TEXT NOT NULL,
                refresh_token   TEXT NOT NULL,
                expires_at      INTEGER NOT NULL,
                token_endpoint  TEXT NOT NULL,
                client_id       TEXT NOT NULL,
                redirect_uri    TEXT NOT NULL,
                reauth_required INTEGER NOT NULL DEFAULT 0
            )",
        )
        .execute(&self.pool)
        .await?;

        // Per-window ceilings the user set on the Limits page. Tokens, not
        // dollars: the usage store counts tokens, and no exchange rate between
        // the two exists offline.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS provider_ceilings (
                provider_name TEXT NOT NULL REFERENCES providers(name) ON DELETE CASCADE,
                window        TEXT NOT NULL,
                tokens        INTEGER NOT NULL,
                PRIMARY KEY (provider_name, window)
            )",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS provider_models (
                provider_name    TEXT NOT NULL REFERENCES providers(name) ON DELETE CASCADE,
                id               TEXT NOT NULL,
                display_name     TEXT,
                owned_by         TEXT,
                context_window   INTEGER,
                max_output_tokens INTEGER,
                capabilities_json TEXT,
                pricing_json     TEXT,
                fetched_at       INTEGER NOT NULL,
                PRIMARY KEY (provider_name, id)
            )",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_provider_models_provider ON provider_models(provider_name)",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS sessions (
                id         TEXT PRIMARY KEY,
                profile_id TEXT NOT NULL DEFAULT '',
                title      TEXT NOT NULL DEFAULT '',
                is_pinned  INTEGER NOT NULL DEFAULT 0,
                panel_state TEXT NOT NULL DEFAULT '{}',
                workspace_id TEXT NOT NULL DEFAULT 'general',
                archived_at TEXT,
                access_policy_json TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at TEXT NOT NULL DEFAULT (datetime('now'))
            )",
        )
        .execute(&self.pool)
        .await?;

        // Delegated conversations are normal sessions with explicit lineage and
        // a pinned working directory, so reopening never switches to project root.
        // `run_id` groups a run's nodes across a restart: the in-memory run
        // registry does not survive one, but its rows do.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS subagent_runs (
            session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
            parent_session_id TEXT NOT NULL, node_id TEXT NOT NULL,
            working_dir TEXT NOT NULL, status TEXT NOT NULL,
            output TEXT NOT NULL DEFAULT '',
            run_id TEXT NOT NULL DEFAULT '')",
        )
        .execute(&self.pool)
        .await?;
        self.ensure_column(
            "subagent_runs",
            "run_id",
            "ALTER TABLE subagent_runs ADD COLUMN run_id TEXT NOT NULL DEFAULT ''",
        )
        .await?;

        // An alert that could not be posted when its run finished waits here
        // instead of being dropped, and is delivered when the parent session
        // next has an engine. Rows are deleted once delivered.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS pending_alerts (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                run_id     TEXT NOT NULL DEFAULT '',
                content    TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT (datetime('now')))",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS session_worktrees (
                session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
                repo_dir TEXT NOT NULL,
                common_dir TEXT NOT NULL,
                checkout_dir TEXT NOT NULL,
                git_dir TEXT NOT NULL,
                branch TEXT NOT NULL,
                subdir TEXT NOT NULL
            )",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS messages (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                entry_id    TEXT NOT NULL,
                parent_id   TEXT NOT NULL DEFAULT '',
                entry_type  TEXT NOT NULL DEFAULT 'message',
                role        TEXT NOT NULL DEFAULT 'user',
                content     TEXT NOT NULL DEFAULT '',
                tool_calls  TEXT,
                tool_call_id TEXT,
                reasoning   TEXT,
                tool_presentation TEXT,
                tool_success INTEGER,
                label       TEXT,
                thinking_level TEXT,
                provider    TEXT,
                model_id    TEXT,
                agent_id    TEXT,
                summary     TEXT,
                branch_session_id TEXT,
                message_count INTEGER,
                name        TEXT,
                entry_index INTEGER NOT NULL DEFAULT 0,
                created_at  TEXT NOT NULL DEFAULT (datetime('now')),
                UNIQUE(session_id, entry_id)
            )",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id, entry_index)",
        )
        .execute(&self.pool)
        .await?;

        // idx_messages_parent is created by add_messages_tree_columns after the parent_id
        // column is added — creating it here would fail on databases that predate the column.

        // Add content_blocks column for multimodal image persistence (Phase 6).
        let _ = self.add_messages_content_blocks_column().await;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_sessions_updated ON sessions(updated_at)")
            .execute(&self.pool)
            .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS artifact_versions (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                title       TEXT NOT NULL DEFAULT '',
                content     TEXT NOT NULL DEFAULT '',
                created_at  TEXT NOT NULL DEFAULT (datetime('now'))
            )",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_artifact_versions_session ON artifact_versions(session_id)",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS panel_commands (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                request_id  TEXT NOT NULL,
                action      TEXT NOT NULL,
                url         TEXT,
                selector    TEXT,
                value       TEXT,
                js          TEXT,
                status      TEXT NOT NULL DEFAULT 'pending',
                result      TEXT,
                created_at  TEXT NOT NULL DEFAULT (datetime('now'))
            )",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_panel_commands_session ON panel_commands(session_id, status)",
        )
        .execute(&self.pool)
        .await?;

        // Ghost tables from inbox / the other kanban — drop on open.
        sqlx::query("DROP TABLE IF EXISTS task_comments")
            .execute(&self.pool)
            .await?;
        sqlx::query("DROP TABLE IF EXISTS task_activity")
            .execute(&self.pool)
            .await?;
        sqlx::query("DROP TABLE IF EXISTS tasks")
            .execute(&self.pool)
            .await?;
        sqlx::query("DROP TABLE IF EXISTS inbox_meta")
            .execute(&self.pool)
            .await?;
        sqlx::query("DROP TABLE IF EXISTS routing_rules")
            .execute(&self.pool)
            .await?;

        // ── Workspaces / todos / search ─────────────────────────────────
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS workspaces (
                id           TEXT PRIMARY KEY,
                name         TEXT NOT NULL,
                description  TEXT NOT NULL DEFAULT '',
                columns_json TEXT NOT NULL DEFAULT '[\"Backlog\",\"To do\",\"Doing\",\"Done\"]',
                context_md   TEXT NOT NULL DEFAULT '',
                digests_enabled INTEGER NOT NULL DEFAULT 1,
                root_dir     TEXT NOT NULL DEFAULT '',
                ssh_command  TEXT NOT NULL DEFAULT '',
                created_at   TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at   TEXT NOT NULL DEFAULT (datetime('now')),
                archived_at  TEXT
            )",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS todos (
                id              TEXT PRIMARY KEY,
                workspace_id    TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
                parent_todo_id  TEXT REFERENCES todos(id) ON DELETE CASCADE,
                title           TEXT NOT NULL,
                notes           TEXT,
                column          TEXT NOT NULL DEFAULT 'To do',
                priority        INTEGER NOT NULL DEFAULT 3,
                sort_order      REAL NOT NULL DEFAULT 0,
                due_date        TEXT,
                session_id      TEXT,
                source_email_id TEXT,
                completed_at    TEXT,
                archived_at     TEXT,
                created_at      TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
            )",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_todos_workspace ON todos(workspace_id, column, sort_order)")
            .execute(&self.pool)
            .await?;
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_todos_parent ON todos(parent_todo_id)")
            .execute(&self.pool)
            .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS todo_links (
                id        INTEGER PRIMARY KEY AUTOINCREMENT,
                todo_id   TEXT NOT NULL REFERENCES todos(id) ON DELETE CASCADE,
                kind      TEXT NOT NULL,
                target_id TEXT NOT NULL
            )",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_todo_links_todo ON todo_links(todo_id)")
            .execute(&self.pool)
            .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS context_versions (
                id           INTEGER PRIMARY KEY AUTOINCREMENT,
                workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
                content      TEXT NOT NULL,
                created_at   TEXT NOT NULL DEFAULT (datetime('now'))
            )",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_context_versions_ws ON context_versions(workspace_id, id)")
            .execute(&self.pool)
            .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS workspace_files (
                id           INTEGER PRIMARY KEY AUTOINCREMENT,
                workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
                path         TEXT NOT NULL,
                name         TEXT NOT NULL,
                size         INTEGER NOT NULL DEFAULT 0,
                mime         TEXT NOT NULL DEFAULT '',
                updated_at   TEXT NOT NULL DEFAULT (datetime('now')),
                -- Base64 body of uploaded images, captured once at upload so
                -- prompts never re-read/encode the file from disk. NULL for
                -- every other file type.
                data_b64     TEXT,
                UNIQUE(workspace_id, path)
            )",
        )
        .execute(&self.pool)
        .await?;

        // Per-entity undo history for todos (§6.11): a snapshot of the todo
        // row after every mutation, newest first; UndoTodo restores it.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS todo_history (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                todo_id     TEXT NOT NULL,
                workspace_id TEXT NOT NULL,
                snapshot_json TEXT NOT NULL,
                action      TEXT NOT NULL,
                created_at  TEXT NOT NULL DEFAULT (datetime('now'))
            )",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_todo_history_todo ON todo_history(todo_id, id DESC)",
        )
        .execute(&self.pool)
        .await?;

        // FTS5 unified search index. `kind`: todo | context | file | inbox.
        sqlx::query(
            "CREATE VIRTUAL TABLE IF NOT EXISTS workspace_fts USING fts5(
                kind,
                workspace_id UNINDEXED,
                title,
                content,
                ref_id UNINDEXED,
                updated_at UNINDEXED
            )",
        )
        .execute(&self.pool)
        .await?;

        // Ensure sessions.workspace_id exists on DBs created before the column.
        self.ensure_column(
            "sessions",
            "workspace_id",
            "ALTER TABLE sessions ADD COLUMN workspace_id TEXT NOT NULL DEFAULT 'general'",
        )
        .await?;
        self.ensure_column(
            "workspaces",
            "context_md",
            "ALTER TABLE workspaces ADD COLUMN context_md TEXT NOT NULL DEFAULT ''",
        )
        .await?;
        self.ensure_column(
            "sessions",
            "archived_at",
            "ALTER TABLE sessions ADD COLUMN archived_at TEXT",
        )
        .await?;
        self.ensure_column(
            "workspaces",
            "digests_enabled",
            "ALTER TABLE workspaces ADD COLUMN digests_enabled INTEGER NOT NULL DEFAULT 1",
        )
        .await?;

        // Kernel registry: tracks named Python kernels and their metadata.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS kernel_registry (
                id          TEXT PRIMARY KEY,
                name        TEXT NOT NULL UNIQUE,
                session_id  TEXT NOT NULL DEFAULT '',
                kernel_dir  TEXT NOT NULL DEFAULT '',
                runner_version INTEGER NOT NULL DEFAULT 0,
                cell_count  INTEGER NOT NULL DEFAULT 0,
                created_at  TEXT NOT NULL DEFAULT (datetime('now')),
                last_used_at TEXT NOT NULL DEFAULT (datetime('now'))
            )",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_kernel_registry_session ON kernel_registry(session_id)",
        )
        .execute(&self.pool)
        .await?;

        // Kernel grants: tracks cross-session kernel sharing.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS kernel_grants (
                kernel_id   TEXT NOT NULL,
                session_id  TEXT NOT NULL,
                mode        TEXT NOT NULL DEFAULT 'ro' CHECK(mode IN ('ro', 'rw')),
                granted_at  TEXT NOT NULL DEFAULT (datetime('now')),
                PRIMARY KEY (kernel_id, session_id),
                FOREIGN KEY (kernel_id) REFERENCES kernel_registry(id) ON DELETE CASCADE
            )",
        )
        .execute(&self.pool)
        .await?;

        // Kernel budgets: tracks token usage per kernel.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS kernel_budgets (
                kernel_id       TEXT PRIMARY KEY,
                tokens_used     INTEGER NOT NULL DEFAULT 0,
                tokens_limit    INTEGER NOT NULL DEFAULT 1000000,
                requests_used   INTEGER NOT NULL DEFAULT 0,
                requests_limit  INTEGER NOT NULL DEFAULT 1000,
                last_reset_at   TEXT NOT NULL DEFAULT (datetime('now')),
                FOREIGN KEY (kernel_id) REFERENCES kernel_registry(id) ON DELETE CASCADE
            )",
        )
        .execute(&self.pool)
        .await?;

        crate::cage::UndoTracker::init_schema(&self.pool).await?;

        Ok(())
    }

    /// Migrate from the old key-value `config` table to the typed `server_config`
    /// table. Idempotent — no-op if `config` table doesn't exist or is empty.
    async fn migrate_from_old_config(&self) -> Result<(), sqlx::Error> {
        // Check if the old config table exists.
        let has_old: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='config'",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);
        if !has_old {
            return Ok(());
        }

        // Check if server_config already has data (migration already done).
        let has_data: bool =
            sqlx::query_scalar("SELECT COUNT(*) > 0 FROM server_config WHERE id = 1")
                .fetch_one(&self.pool)
                .await
                .unwrap_or(false);
        if has_data {
            return Ok(());
        }

        async fn get_val(pool: &sqlx::SqlitePool, key: &str) -> Option<String> {
            sqlx::query_scalar::<_, String>("SELECT value FROM config WHERE key = ?")
                .bind(key)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
        }

        let bind_addr = get_val(&self.pool, "server.bind_addr")
            .await
            .unwrap_or_else(|| "127.0.0.1:7360".to_string());
        let max_connections: i64 = get_val(&self.pool, "server.max_connections")
            .await
            .and_then(|v| v.parse().ok())
            .unwrap_or(100);
        let timeout: i64 = get_val(&self.pool, "server.connection_timeout_secs")
            .await
            .and_then(|v| v.parse().ok())
            .unwrap_or(300);
        let web_bind_addr = get_val(&self.pool, "web.bind_addr")
            .await
            .unwrap_or_else(|| "0.0.0.0:3000".to_string());

        sqlx::query(
            "INSERT OR REPLACE INTO server_config
             (id, bind_addr, max_connections, connection_timeout_secs,
              web_bind_addr)
             VALUES (1, ?, ?, ?, ?)",
        )
        .bind(&bind_addr)
        .bind(max_connections)
        .bind(timeout)
        .bind(&web_bind_addr)
        .execute(&self.pool)
        .await?;

        // Drop the old config table now that data is migrated.
        sqlx::query("DROP TABLE IF EXISTS config")
            .execute(&self.pool)
            .await?;

        Ok(())
    }

    /// Replace role values that predate the typed `MessageRole` enum.
    ///
    /// Only metadata entries (`model_change`, `thinking_level_change`, …)
    /// should ever carry the old empty default; a conversational message gets
    /// the same default role the enum declares so the row stays readable.
    async fn normalize_legacy_message_roles(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE messages SET role = 'user'
             WHERE role IS NULL OR role NOT IN ('user', 'system', 'assistant', 'tool', 'developer')",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Add the `content_blocks` column to the `messages` table for pre-existing
    /// DBs. Stores a JSON array of `ContentBlock` for multimodal (vision)
    /// user messages so images survive session reload.
    async fn add_messages_content_blocks_column(&self) -> Result<(), sqlx::Error> {
        let has_col: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM pragma_table_info('messages') WHERE name = 'content_blocks'",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);
        if !has_col {
            sqlx::query("ALTER TABLE messages ADD COLUMN content_blocks TEXT")
                .execute(&self.pool)
                .await?;
        }

        Ok(())
    }

    /// Resolve a provider by name from the DB (used by extensions).
    pub async fn resolve_provider(&self, name: &str) -> Option<ri_sdk::config::ProviderConfig> {
        self.get_provider(name).await.ok().flatten()
    }

    pub async fn get_session_thinking_level(&self) -> String {
        use crate::server::db::config::ConfigRepository;
        self.load_config()
            .await
            .unwrap_or_default()
            .model
            .thinking_level
            .as_str()
            .to_string()
    }

    /// Save a new artifact version snapshot for undo/redo history.
    pub async fn save_artifact_version(
        &self,
        session_id: &str,
        title: &str,
        content: &str,
    ) -> Result<i64, sqlx::Error> {
        let id = sqlx::query(
            "INSERT INTO artifact_versions (session_id, title, content) VALUES (?, ?, ?)",
        )
        .bind(session_id)
        .bind(title)
        .bind(content)
        .execute(&self.pool)
        .await?
        .last_insert_rowid();
        Ok(id)
    }

    /// Load all artifact versions for a session, ordered by creation time.
    pub async fn get_artifact_versions(
        &self,
        session_id: &str,
    ) -> Result<Vec<ri_sdk::session::ArtifactVersion>, sqlx::Error> {
        let rows: Vec<ArtifactVersionRow> = sqlx::query_as(
            "SELECT id, session_id, title, content, created_at FROM artifact_versions WHERE session_id = ? ORDER BY id ASC",
        )
        .bind(session_id)
        .fetch_all(&self.read_pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| ri_sdk::session::ArtifactVersion {
                id: r.id,
                session_id: r.session_id,
                title: r.title,
                content: r.content,
                created_at: r.created_at,
            })
            .collect())
    }

    /// Load a single artifact version by id.
    pub async fn get_artifact_version(
        &self,
        id: &str,
    ) -> Result<Option<ri_sdk::session::ArtifactVersion>, sqlx::Error> {
        let row: Option<ArtifactVersionRow> = sqlx::query_as(
            "SELECT id, session_id, title, content, created_at FROM artifact_versions WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.read_pool)
        .await?;

        Ok(row.map(|r| ri_sdk::session::ArtifactVersion {
            id: r.id,
            session_id: r.session_id,
            title: r.title,
            content: r.content,
            created_at: r.created_at,
        }))
    }
}

#[derive(Debug, FromRow)]
struct ArtifactVersionRow {
    id: i64,
    session_id: String,
    title: String,
    content: String,
    created_at: String,
}

#[derive(Debug, FromRow, Serialize)]
pub struct PanelCommandRow {
    pub id: i64,
    pub session_id: String,
    pub request_id: String,
    pub action: String,
    pub url: Option<String>,
    pub selector: Option<String>,
    pub value: Option<String>,
    pub js: Option<String>,
    pub status: String,
    pub result: Option<String>,
    pub created_at: String,
}

impl Database {
    /// Save a panel command to the queue.
    #[allow(clippy::too_many_arguments)]
    pub async fn save_panel_command(
        &self,
        session_id: &str,
        request_id: &str,
        action: &str,
        url: Option<&str>,
        selector: Option<&str>,
        value: Option<&str>,
        js: Option<&str>,
    ) -> Result<i64, sqlx::Error> {
        let id = sqlx::query(
            "INSERT INTO panel_commands (session_id, request_id, action, url, selector, value, js) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(session_id)
        .bind(request_id)
        .bind(action)
        .bind(url)
        .bind(selector)
        .bind(value)
        .bind(js)
        .execute(&self.pool)
        .await?
        .last_insert_rowid();
        Ok(id)
    }

    /// Get pending panel commands for a session.
    pub async fn get_pending_panel_commands(
        &self,
        session_id: &str,
    ) -> Result<Vec<PanelCommandRow>, sqlx::Error> {
        let rows: Vec<PanelCommandRow> = sqlx::query_as(
            "SELECT id, session_id, request_id, action, url, selector, value, js, status, result, created_at FROM panel_commands WHERE session_id = ? AND status = 'pending' ORDER BY id ASC",
        )
        .bind(session_id)
        .fetch_all(&self.read_pool)
        .await?;
        Ok(rows)
    }

    /// Update a panel command result.
    pub async fn update_panel_command_result(
        &self,
        request_id: &str,
        status: &str,
        result: &str,
    ) -> Result<(), sqlx::Error> {
        // Terminal, single-shot: a duplicate, late or replayed reply must not
        // overwrite the result a waiting tool already consumed.
        sqlx::query(
            "UPDATE panel_commands SET status = ?, result = ? WHERE request_id = ? AND status = 'pending'",
        )
        .bind(status)
        .bind(result)
        .bind(request_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Session that owns a queued panel request, so replies from another
    /// session can be rejected instead of completing someone else's command.
    pub async fn panel_command_session(
        &self,
        request_id: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar("SELECT session_id FROM panel_commands WHERE request_id = ?")
            .bind(request_id)
            .fetch_optional(&self.read_pool)
            .await
    }

    /// Get a panel command result by request_id.
    pub async fn get_panel_command_result(
        &self,
        request_id: &str,
    ) -> Result<Option<PanelCommandRow>, sqlx::Error> {
        let row: Option<PanelCommandRow> = sqlx::query_as(
            "SELECT id, session_id, request_id, action, url, selector, value, js, status, result, created_at FROM panel_commands WHERE request_id = ?",
        )
        .bind(request_id)
        .fetch_optional(&self.read_pool)
        .await?;
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::config::ConfigRepository;

    async fn db_with_sessions(ids: &[&str]) -> (tempfile::TempDir, Database) {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Database::open(&dir.path().join("panel.db")).await.unwrap();
        for id in ids {
            sqlx::query("INSERT INTO sessions (id, profile_id, title) VALUES (?, '', 'x')")
                .bind(id)
                .execute(db.pool())
                .await
                .unwrap();
        }
        (dir, db)
    }

    /// A panel reply is terminal: the first answer wins, so a duplicate, late
    /// or replayed reply cannot overwrite what a waiting tool already read.
    #[tokio::test]
    async fn panel_command_result_is_written_once() {
        let (_dir, db) = db_with_sessions(&["s-1"]).await;
        db.save_panel_command("s-1", "req-1", "eval", None, None, None, Some("1+1"))
            .await
            .unwrap();
        let pending = db.get_panel_command_result("req-1").await.unwrap().unwrap();
        assert_eq!(pending.status, "pending");

        db.update_panel_command_result("req-1", "ok", r#"{"result":"2"}"#)
            .await
            .unwrap();
        db.update_panel_command_result("req-1", "error", r#"{"error":"late"}"#)
            .await
            .unwrap();

        let done = db.get_panel_command_result("req-1").await.unwrap().unwrap();
        assert_eq!(done.status, "ok");
        assert_eq!(done.result.as_deref(), Some(r#"{"result":"2"}"#));
    }

    /// Replies are routed by session, so another session's id must resolve to
    /// the owner and an unknown request to nothing at all.
    #[tokio::test]
    async fn panel_command_session_identifies_the_owner() {
        let (_dir, db) = db_with_sessions(&["s-owner"]).await;
        db.save_panel_command("s-owner", "req-2", "screenshot", None, None, None, None)
            .await
            .unwrap();

        assert_eq!(
            db.panel_command_session("req-2").await.unwrap().as_deref(),
            Some("s-owner")
        );
        assert_eq!(db.panel_command_session("req-unknown").await.unwrap(), None);
    }

    /// Pre-`server_config` databases kept the settings as key/value rows. The
    /// migration has to copy the settings that still exist, ignore keys whose
    /// feature is gone, and drop the old table.
    #[tokio::test]
    async fn legacy_config_table_is_migrated_and_dropped() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("legacy.db");
        {
            let pool = sqlx::SqlitePool::connect_with(
                sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(&path)
                    .create_if_missing(true),
            )
            .await
            .unwrap();
            sqlx::query("CREATE TABLE config (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
                .execute(&pool)
                .await
                .unwrap();
            for (key, value) in [
                ("server.bind_addr", "127.0.0.1:1234"),
                ("server.max_connections", "7"),
                ("server.connection_timeout_secs", "11"),
                ("web.bind_addr", "127.0.0.1:4321"),
                // Removed setting: still present in old databases, ignored now.
                ("server.searxng_base_url", "http://searxng:8080"),
            ] {
                sqlx::query("INSERT INTO config (key, value) VALUES (?, ?)")
                    .bind(key)
                    .bind(value)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            pool.close().await;
        }

        let db = Database::open(&path).await.unwrap();
        let config = db.load_config().await.unwrap();
        assert_eq!(config.bind_addr, "127.0.0.1:1234");
        assert_eq!(config.max_connections, 7);
        assert_eq!(config.connection_timeout_secs, 11);

        let old_tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'config'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(old_tables, 0, "the migrated table is dropped");
    }

    /// Columns of removed settings (SearXNG search, context_7) are dropped on
    /// open, so an upgraded database does not keep carrying them.
    #[tokio::test]
    async fn removed_setting_columns_are_dropped_on_open() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("stale.db");
        {
            // A database created before the settings were removed: current
            // schema plus the three dead columns, with a value in one of them.
            let db = Database::open(&path).await.unwrap();
            db.save_config(&ri_sdk::config::ServerConfig {
                bind_addr: "127.0.0.1:9".to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
            for column in [
                "searxng_base_url",
                "searxng_default_engines",
                "context7_api_key",
            ] {
                sqlx::query(&format!(
                    "ALTER TABLE server_config ADD COLUMN {column} TEXT"
                ))
                .execute(db.pool())
                .await
                .unwrap();
            }
            sqlx::query("UPDATE server_config SET searxng_base_url = 'http://searxng:8080'")
                .execute(db.pool())
                .await
                .unwrap();
        }

        let db = Database::open(&path).await.unwrap();
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('server_config')")
                .fetch_all(db.pool())
                .await
                .unwrap();
        for gone in [
            "searxng_base_url",
            "searxng_default_engines",
            "context7_api_key",
        ] {
            assert!(
                !columns.contains(&gone.to_string()),
                "{gone} must be dropped"
            );
        }
        assert_eq!(
            db.load_config().await.unwrap().bind_addr,
            "127.0.0.1:9",
            "dropping dead columns keeps the stored settings"
        );
    }

    /// Tables added in a later release must reach a database that already
    /// reports the current `user_version`. Gating table creation on the version
    /// left older databases without the `undo_*` tables, so every tracked bash
    /// step failed with `no such table: undo_turns`.
    #[tokio::test]
    async fn tables_added_later_reach_an_already_versioned_database() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("versioned.db");
        {
            // A database from a release that predates undo tracking: current
            // schema version, but none of the undo tables.
            let db = Database::open(&path).await.unwrap();
            for table in ["undo_changes", "undo_steps", "undo_turns"] {
                sqlx::query(&format!("DROP TABLE {table}"))
                    .execute(db.pool())
                    .await
                    .unwrap();
            }
            let version: i64 = sqlx::query_scalar("PRAGMA user_version")
                .fetch_one(db.pool())
                .await
                .unwrap();
            assert_eq!(
                version, 2,
                "the fixture must already be at the current version"
            );
        }

        let db = Database::open(&path).await.unwrap();
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'undo\\_%' ESCAPE '\\'",
        )
        .fetch_all(db.pool())
        .await
        .unwrap();
        for expected in ["undo_turns", "undo_steps", "undo_changes"] {
            assert!(
                tables.iter().any(|t| t == expected),
                "{expected} must exist on an already-versioned database"
            );
        }
    }
}
