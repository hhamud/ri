//! Workspace CRUD + list summaries.

use ri_sdk::protocol::workspace::{WorkspaceData, WorkspaceSummary};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;

/// Default kanban columns (plan §5.2).
pub const DEFAULT_COLUMNS: [&str; 4] = ["Backlog", "To do", "Doing", "Done"];
/// The seeded catch-all workspace for misc sessions.
pub const GENERAL_WORKSPACE_ID: &str = "general";

#[derive(Clone)]
pub struct WorkspaceRepository {
    pub(crate) pool: sqlx::SqlitePool,
    pub(crate) read_pool: sqlx::SqlitePool,
    pub(crate) base_dir: PathBuf,
    pub(crate) dir_lock: Arc<RwLock<()>>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct WorkspaceRow {
    id: String,
    name: String,
    description: String,
    columns_json: String,
    context_md: String,
    digests_enabled: i64,
    root_dir: String,
    ssh_command: String,
    created_at: String,
    updated_at: String,
    archived_at: Option<String>,
}

fn row_to_data(row: WorkspaceRow) -> WorkspaceData {
    let columns: Vec<String> = serde_json::from_str(&row.columns_json)
        .unwrap_or_else(|_| DEFAULT_COLUMNS.iter().map(|s| s.to_string()).collect());
    WorkspaceData {
        id: row.id,
        name: row.name,
        description: row.description,
        root_dir: row.root_dir,
        ssh_command: row.ssh_command,
        columns,
        context_md: row.context_md,
        digests_enabled: row.digests_enabled != 0,
        created_at: row.created_at,
        updated_at: row.updated_at,
        archived_at: row.archived_at,
    }
}

impl WorkspaceRepository {
    /// Look up one workspace.
    pub async fn get(&self, id: &str) -> Result<Option<WorkspaceData>, sqlx::Error> {
        let row: Option<WorkspaceRow> = sqlx::query_as(
            "SELECT id, name, description, columns_json, context_md, digests_enabled, root_dir, ssh_command, created_at, updated_at, archived_at
             FROM workspaces WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.read_pool)
        .await?;
        Ok(row.map(row_to_data))
    }

    /// Create a workspace. `columns` defaults to Backlog/To do/Doing/Done.
    pub async fn create(
        &self,
        name: &str,
        description: Option<&str>,
        columns: Option<&[String]>,
    ) -> Result<WorkspaceData, sqlx::Error> {
        let id = Uuid::new_v4().to_string();
        self.create_with_id(&id, name, description, columns).await
    }

    /// Create with an explicit id (used for the seeded "General" workspace).
    pub async fn create_with_id(
        &self,
        id: &str,
        name: &str,
        description: Option<&str>,
        columns: Option<&[String]>,
    ) -> Result<WorkspaceData, sqlx::Error> {
        let cols: Vec<String> = match columns {
            Some(c) if !c.is_empty() => c.to_vec(),
            _ => DEFAULT_COLUMNS.iter().map(|s| s.to_string()).collect(),
        };
        let columns_json = serde_json::to_string(&cols).unwrap_or_else(|_| "[]".into());

        // The seeded "General" workspace keeps the legacy on-disk layout
        // (~/.ri/workspaces/general); user workspaces are created via
        // create_at_path and carry their chosen directory in root_dir.
        let root_dir = if id == GENERAL_WORKSPACE_ID {
            super::workspace_dir(&self.base_dir, id)
                .to_string_lossy()
                .into_owned()
        } else {
            String::new()
        };

        sqlx::query(
            "INSERT INTO workspaces (id, name, description, columns_json, root_dir)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(name)
        .bind(description.unwrap_or(""))
        .bind(&columns_json)
        .bind(&root_dir)
        .execute(&self.pool)
        .await?;

        // Real directory on disk: context.md + shared/ (plan §4.1, §10).
        {
            let _guard = self.dir_lock.write().await;
            let dir = super::workspace_dir(&self.base_dir, id);
            std::fs::create_dir_all(dir.join("shared")).map_err(sqlx::Error::Io)?;
        }

        self.get(id).await?.ok_or(sqlx::Error::RowNotFound)
    }

    /// Register a workspace backed by an existing server directory (Q8a: the
    /// directory root IS the workspace — no `~/.ri/workspaces/<id>` copy).
    ///
    /// The path must exist and be a directory; it is canonicalized before
    /// storage. Idempotent by `root_dir`: registering an already-registered
    /// path returns the existing workspace row.
    pub async fn create_at_path(
        &self,
        path: &str,
        name: Option<&str>,
    ) -> Result<WorkspaceData, sqlx::Error> {
        let canonical = std::fs::canonicalize(path).map_err(sqlx::Error::Io)?;
        if !canonical.is_dir() {
            return Err(sqlx::Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                format!("not a directory: {}", canonical.display()),
            )));
        }
        let root_dir = canonical.to_string_lossy().into_owned();

        // Idempotent: an existing registration for this directory wins.
        if let Some(existing) = self.find_by_root_dir(&root_dir).await? {
            return Ok(existing);
        }

        let id = Uuid::new_v4().to_string();
        let fallback_name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace");
        let name = name.unwrap_or(fallback_name);

        sqlx::query(
            "INSERT INTO workspaces (id, name, description, columns_json, root_dir)
             VALUES (?, ?, '', ?, ?)",
        )
        .bind(&id)
        .bind(name)
        .bind(serde_json::to_string(DEFAULT_COLUMNS.as_slice()).unwrap_or_else(|_| "[]".into()))
        .bind(&root_dir)
        .execute(&self.pool)
        .await?;

        self.get(&id).await?.ok_or(sqlx::Error::RowNotFound)
    }

    /// Register a workspace whose directory lives on the machine reached by
    /// `ssh_command` (`ssh me@build-box`).
    ///
    /// The path is normalized lexically only: a remote path never exists on
    /// this server's filesystem, so it is never canonicalized here. That the
    /// directory exists was established by the picker's listing; the folder
    /// may of course disappear afterwards, and every later operation reports
    /// that on its own.
    ///
    /// Idempotent by (command, path): registering the same folder twice
    /// returns the existing workspace row.
    pub async fn create_at_remote(
        &self,
        ssh_command: &str,
        path: &str,
        name: Option<&str>,
    ) -> Result<WorkspaceData, sqlx::Error> {
        let cleaned = super::remote::clean_remote_path(path).map_err(|error| {
            sqlx::Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                error.message().to_string(),
            ))
        })?;
        let ssh_command = ssh_command.trim();
        if ssh_command.is_empty() {
            return Err(sqlx::Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "an SSH workspace needs the ssh command that reaches it",
            )));
        }
        let target = super::remote::parse_command(ssh_command)
            .map_err(|error| {
                sqlx::Error::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    error.message().to_string(),
                ))
            })?
            .target()
            .to_string();

        if let Some(existing) = self.find_by_remote(&cleaned, ssh_command).await? {
            return Ok(existing);
        }

        let id = Uuid::new_v4().to_string();
        let fallback_name = cleaned
            .rsplit('/')
            .find(|segment| !segment.is_empty())
            .unwrap_or("workspace");
        let name = name.unwrap_or(fallback_name);

        sqlx::query(
            "INSERT INTO workspaces (id, name, description, columns_json, root_dir, ssh_command)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(name)
        .bind(format!("ssh:{target}"))
        .bind(serde_json::to_string(DEFAULT_COLUMNS.as_slice()).unwrap_or_else(|_| "[]".into()))
        .bind(&cleaned)
        .bind(ssh_command)
        .execute(&self.pool)
        .await?;

        self.get(&id).await?.ok_or(sqlx::Error::RowNotFound)
    }

    /// Look up a remote workspace by its directory and the command that
    /// reaches it. The same path on two machines is two workspaces.
    pub async fn find_by_remote(
        &self,
        root_dir: &str,
        ssh_command: &str,
    ) -> Result<Option<WorkspaceData>, sqlx::Error> {
        let row: Option<WorkspaceRow> = sqlx::query_as(
            "SELECT id, name, description, columns_json, context_md, digests_enabled, root_dir, ssh_command, created_at, updated_at, archived_at
             FROM workspaces WHERE root_dir = ? AND ssh_command = ?",
        )
        .bind(root_dir)
        .bind(ssh_command)
        .fetch_optional(&self.read_pool)
        .await?;
        Ok(row.map(row_to_data))
    }

    /// Look up a local workspace by its registered root directory. A remote
    /// workspace can legitimately share the string (`/tmp/app` on this server
    /// and on the other one), so only local rows are matched here.
    pub async fn find_by_root_dir(
        &self,
        root_dir: &str,
    ) -> Result<Option<WorkspaceData>, sqlx::Error> {
        let row: Option<WorkspaceRow> = sqlx::query_as(
            "SELECT id, name, description, columns_json, context_md, digests_enabled, root_dir, ssh_command, created_at, updated_at, archived_at
             FROM workspaces WHERE root_dir = ? AND ssh_command = ''",
        )
        .bind(root_dir)
        .fetch_optional(&self.read_pool)
        .await?;
        Ok(row.map(row_to_data))
    }

    /// Re-point an existing workspace at a new server directory (Q7b). The
    /// path must exist and be a directory; it is canonicalized before storage.
    pub async fn set_root_dir(
        &self,
        id: &str,
        path: &str,
    ) -> Result<Option<WorkspaceData>, sqlx::Error> {
        let canonical = std::fs::canonicalize(path).map_err(sqlx::Error::Io)?;
        if !canonical.is_dir() {
            return Err(sqlx::Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                format!("not a directory: {}", canonical.display()),
            )));
        }
        let root_dir = canonical.to_string_lossy().into_owned();
        sqlx::query(
            "UPDATE workspaces SET root_dir = ?, updated_at = datetime('now') WHERE id = ?",
        )
        .bind(&root_dir)
        .bind(id)
        .execute(&self.pool)
        .await?;
        self.get(id).await
    }

    /// Update mutable fields. None fields are left unchanged.
    pub async fn update(
        &self,
        id: &str,
        name: Option<&str>,
        description: Option<&str>,
        columns: Option<&[String]>,
        digests_enabled: Option<bool>,
    ) -> Result<Option<WorkspaceData>, sqlx::Error> {
        if let Some(name) = name {
            sqlx::query(
                "UPDATE workspaces SET name = ?, updated_at = datetime('now') WHERE id = ?",
            )
            .bind(name)
            .bind(id)
            .execute(&self.pool)
            .await?;
        }
        if let Some(description) = description {
            sqlx::query(
                "UPDATE workspaces SET description = ?, updated_at = datetime('now') WHERE id = ?",
            )
            .bind(description)
            .bind(id)
            .execute(&self.pool)
            .await?;
        }
        if let Some(columns) = columns {
            if !columns.is_empty() {
                let columns_json = serde_json::to_string(columns).unwrap_or_else(|_| "[]".into());
                sqlx::query(
                    "UPDATE workspaces SET columns_json = ?, updated_at = datetime('now') WHERE id = ?",
                )
                .bind(&columns_json)
                .bind(id)
                .execute(&self.pool)
                .await?;
            }
        }
        if let Some(digests_enabled) = digests_enabled {
            sqlx::query(
                "UPDATE workspaces SET digests_enabled = ?, updated_at = datetime('now') WHERE id = ?",
            )
            .bind(digests_enabled as i64)
            .bind(id)
            .execute(&self.pool)
            .await?;
        }
        self.get(id).await
    }

    /// Archive a workspace (soft delete). Archived workspaces keep their
    /// sessions visible and their data intact.
    pub async fn archive(&self, id: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE workspaces SET archived_at = datetime('now'), updated_at = datetime('now') WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Hard-delete a workspace and everything under it (cascade via FK).
    /// The on-disk directory is removed as well.
    pub async fn delete(&self, id: &str) -> Result<(), sqlx::Error> {
        let _guard = self.dir_lock.write().await;
        sqlx::query("DELETE FROM todo_history WHERE workspace_id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        sqlx::query("DELETE FROM workspaces WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        let dir = super::workspace_dir(&self.base_dir, id);
        if dir.exists() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        Ok(())
    }

    /// List summaries with session/todo counts, newest first.
    pub async fn list_with_counts(&self) -> Result<Vec<WorkspaceSummary>, sqlx::Error> {
        #[derive(sqlx::FromRow)]
        struct SummaryRow {
            id: String,
            name: String,
            description: String,
            root_dir: String,
            ssh_command: String,
            updated_at: String,
            session_count: i64,
            open_todo_count: i64,
            due_todo_count: i64,
        }

        let rows: Vec<SummaryRow> = sqlx::query_as(
            "SELECT w.id, w.name, w.description, w.root_dir, w.ssh_command, w.updated_at,
                    COALESCE(s.session_count, 0) AS session_count,
                    COALESCE(t.open_todo_count, 0) AS open_todo_count,
                    COALESCE(t.due_todo_count, 0) AS due_todo_count
             FROM workspaces w
             LEFT JOIN (
                 SELECT workspace_id, COUNT(*) AS session_count
                 FROM sessions
                 GROUP BY workspace_id
             ) s ON s.workspace_id = w.id
             LEFT JOIN (
                 SELECT workspace_id,
                        COUNT(*) AS open_todo_count,
                        SUM(CASE WHEN due_date IS NOT NULL AND date(due_date) <= date('now') THEN 1 ELSE 0 END) AS due_todo_count
                 FROM todos
                 WHERE completed_at IS NULL AND archived_at IS NULL
                 GROUP BY workspace_id
             ) t ON t.workspace_id = w.id
             ORDER BY w.updated_at DESC",
        )
        .fetch_all(&self.read_pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|row| WorkspaceSummary {
                id: row.id,
                name: row.name,
                description: row.description,
                root_dir: row.root_dir,
                ssh_command: row.ssh_command,
                session_count: row.session_count.max(0) as u64,
                open_todo_count: row.open_todo_count.max(0) as u64,
                due_todo_count: row.due_todo_count.max(0) as u64,
                updated_at: row.updated_at,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::tests::test_store;

    #[tokio::test]
    async fn create_and_get() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("My Project", Some("desc"), None)
            .await
            .unwrap();
        assert_eq!(ws.name, "My Project");
        assert_eq!(
            ws.columns,
            DEFAULT_COLUMNS
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        );
        // Directory created on disk with shared/ subdir.
        let dir = super::super::workspace_dir(&store.base_dir, &ws.id);
        assert!(dir.join("shared").is_dir());

        let fetched = store.workspaces().get(&ws.id).await.unwrap().unwrap();
        assert_eq!(fetched.id, ws.id);
    }

    #[tokio::test]
    async fn create_at_path_roundtrip() {
        let (store, dir) = test_store().await;
        let ws_dir = dir.path().join("my-project");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let path_str = ws_dir.to_str().unwrap();

        let ws = store
            .workspaces()
            .create_at_path(path_str, None)
            .await
            .unwrap();
        let canonical = std::fs::canonicalize(&ws_dir).unwrap();
        assert_eq!(
            ws.root_dir,
            canonical.to_str().unwrap(),
            "create_at_path stores the canonical dir as root_dir"
        );
        assert_eq!(ws.name, "my-project", "name defaults to the basename");
        assert_eq!(ws.description, "");

        // Idempotent: registering the same directory returns the same row.
        let again = store
            .workspaces()
            .create_at_path(path_str, Some("Renamed"))
            .await
            .unwrap();
        assert_eq!(again.id, ws.id, "second register returns the same id");
        assert_eq!(again.name, ws.name, "existing registration wins over name");
    }

    #[tokio::test]
    async fn create_at_path_rejects_missing_or_file_path() {
        let (store, dir) = test_store().await;
        let missing = dir.path().join("nope");
        assert!(
            store
                .workspaces()
                .create_at_path(missing.to_str().unwrap(), None)
                .await
                .is_err(),
            "nonexistent path must fail"
        );
        let file = dir.path().join("file.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(
            store
                .workspaces()
                .create_at_path(file.to_str().unwrap(), None)
                .await
                .is_err(),
            "a file is not a directory"
        );
    }

    #[tokio::test]
    async fn custom_columns_roundtrip() {
        let (store, _dir) = test_store().await;
        let cols = vec![
            "New".to_string(),
            "In progress".to_string(),
            "Done".to_string(),
        ];
        let ws = store
            .workspaces()
            .create("Custom", None, Some(&cols))
            .await
            .unwrap();
        assert_eq!(ws.columns, cols);

        let updated = store
            .workspaces()
            .update(&ws.id, Some("Renamed"), None, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.name, "Renamed");
    }

    #[tokio::test]
    async fn remote_workspaces_keep_their_command_and_path() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create_at_remote("ssh me@build-box", "/srv/app/", None)
            .await
            .unwrap();
        assert_eq!(ws.root_dir, "/srv/app", "remote path is normalized");
        assert_eq!(ws.ssh_command, "ssh me@build-box");
        assert_eq!(ws.name, "app", "name falls back to the folder");
        assert_eq!(ws.description, "ssh:me@build-box");

        // Registering the same folder on the same machine is idempotent.
        let again = store
            .workspaces()
            .create_at_remote("ssh me@build-box", "/srv/app", None)
            .await
            .unwrap();
        assert_eq!(again.id, ws.id);

        // The same path on another machine is another workspace.
        let other = store
            .workspaces()
            .create_at_remote("ssh me@other-box", "/srv/app", Some("Other app"))
            .await
            .unwrap();
        assert_ne!(other.id, ws.id);
        assert_eq!(other.name, "Other app");

        let summaries = store.summaries().await.unwrap();
        let local = summaries
            .iter()
            .find(|summary| summary.id == ws.id)
            .expect("remote workspace is listed");
        assert_eq!(local.ssh_command, "ssh me@build-box");
        assert_eq!(local.root_dir, "/srv/app");

        // A remote path is absolute, and the command is a real ssh command.
        assert!(store
            .workspaces()
            .create_at_remote("ssh me@box", "srv/app", None)
            .await
            .is_err());
        assert!(store
            .workspaces()
            .create_at_remote("ssh me@box && id", "/srv", None)
            .await
            .is_err());
        assert!(store
            .workspaces()
            .create_at_remote("  ", "/srv", None)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn digests_opt_out_roundtrip() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Quiet", None, None)
            .await
            .unwrap();
        assert!(ws.digests_enabled, "digests default on");
        let updated = store
            .workspaces()
            .update(&ws.id, None, None, None, Some(false))
            .await
            .unwrap()
            .unwrap();
        assert!(!updated.digests_enabled);
        let again = store
            .workspaces()
            .update(&ws.id, None, None, None, Some(true))
            .await
            .unwrap()
            .unwrap();
        assert!(again.digests_enabled);
    }

    #[tokio::test]
    async fn archive_and_delete() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Doomed", None, None)
            .await
            .unwrap();
        store.workspaces().archive(&ws.id).await.unwrap();
        assert!(store
            .workspaces()
            .get(&ws.id)
            .await
            .unwrap()
            .unwrap()
            .archived_at
            .is_some());

        store.workspaces().delete(&ws.id).await.unwrap();
        assert!(store.workspaces().get(&ws.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn general_seeded() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .get(GENERAL_WORKSPACE_ID)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ws.name, "General");
        // Idempotent.
        store.ensure_seeded().await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workspaces")
            .fetch_one(&store.db)
            .await
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn summaries_include_counts() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Counted", None, None)
            .await
            .unwrap();
        // A session + an open todo + a due todo.
        sqlx::query(
            "INSERT INTO sessions (id, profile_id, title, workspace_id) VALUES ('s1', '', 'x', ?)",
        )
        .bind(&ws.id)
        .execute(&store.db)
        .await
        .unwrap();
        store
            .todos()
            .create(
                &ws.id,
                "Open task",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        store
            .todos()
            .create(
                &ws.id,
                "Due task",
                None,
                None,
                None,
                Some("2020-01-01T00:00:00Z"),
                None,
                None,
                None,
            )
            .await
            .unwrap();

        let summaries = store.summaries().await.unwrap();
        let mine = summaries.iter().find(|s| s.id == ws.id).unwrap();
        assert_eq!(mine.session_count, 1);
        assert_eq!(mine.open_todo_count, 2);
        assert_eq!(mine.due_todo_count, 1);
    }
}
