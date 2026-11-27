//! `context.md` — the workspace's always-current brief (plan §5.3).
//!
//! One Markdown file per workspace at the workspace directory root:
//! registered workspaces write to `<root_dir>/context.md`; the seeded
//! General workspace (and any row with empty `root_dir`) falls back to
//! `~/.ri/workspaces/<id>/context.md`. Agent- and human-editable; every
//! save is versioned in the `context_versions` table so bad agent edits
//! are undoable. The file is size-capped (~4 KB).

use ri_sdk::protocol::workspace::ContextVersion;
use std::path::PathBuf;

/// Hard cap for `context.md` content (plan targets ≈4 KB).
pub const CONTEXT_MAX_BYTES: usize = 4096;
/// Keep this many versions in the DB; older ones are pruned on save.
const MAX_VERSIONS: i64 = 50;

#[derive(Clone)]
pub struct ContextService {
    pool: sqlx::SqlitePool,
    base_dir: PathBuf,
}

impl ContextService {
    pub fn new(pool: sqlx::SqlitePool, base_dir: PathBuf) -> Self {
        Self { pool, base_dir }
    }

    /// Resolve the on-disk path for `context.md`.
    ///
    /// Prefer the workspace's registered `root_dir` (directory = workspace
    /// identity). Fall back to the legacy `base_dir/<id>/` layout only when
    /// `root_dir` is empty (seeded General / unregistered rows).
    async fn path_for(&self, workspace_id: &str) -> Result<PathBuf, sqlx::Error> {
        // root_dir is NOT NULL DEFAULT ''; missing row → None.
        let root_dir: Option<String> =
            sqlx::query_scalar("SELECT root_dir FROM workspaces WHERE id = ?")
                .bind(workspace_id)
                .fetch_optional(&self.pool)
                .await?;
        let dir = match root_dir {
            Some(root) if !root.trim().is_empty() => PathBuf::from(root),
            _ => super::workspace_dir(&self.base_dir, workspace_id),
        };
        Ok(dir.join("context.md"))
    }

    /// Read the current context.md ("" when missing).
    pub async fn read(&self, workspace_id: &str) -> Result<String, sqlx::Error> {
        let path = self.path_for(workspace_id).await?;
        match tokio::fs::read_to_string(path).await {
            Ok(s) => Ok(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(sqlx::Error::Io(e)),
        }
    }

    /// Save a new context.md. Enforces the size cap and stores a version.
    /// Returns the saved content.
    pub async fn save(&self, workspace_id: &str, content: &str) -> Result<String, ContextError> {
        if content.len() > CONTEXT_MAX_BYTES {
            return Err(ContextError::TooLarge(content.len()));
        }
        let path = self
            .path_for(workspace_id)
            .await
            .map_err(ContextError::Db)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(ContextError::Io)?;
        }
        std::fs::write(&path, content).map_err(ContextError::Io)?;

        // Version it (dedupe: skip when identical to the newest version).
        let newest: Option<String> = sqlx::query_scalar(
            "SELECT content FROM context_versions WHERE workspace_id = ? ORDER BY id DESC LIMIT 1",
        )
        .bind(workspace_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(ContextError::Db)?
        .flatten();
        if newest.as_deref() != Some(content) {
            sqlx::query("INSERT INTO context_versions (workspace_id, content) VALUES (?, ?)")
                .bind(workspace_id)
                .bind(content)
                .execute(&self.pool)
                .await
                .map_err(ContextError::Db)?;
            sqlx::query(
                "DELETE FROM context_versions WHERE workspace_id = ? AND id NOT IN (
                    SELECT id FROM context_versions WHERE workspace_id = ? ORDER BY id DESC LIMIT ?
                )",
            )
            .bind(workspace_id)
            .bind(workspace_id)
            .bind(MAX_VERSIONS)
            .execute(&self.pool)
            .await
            .map_err(ContextError::Db)?;
        }

        // Keep the workspaces.context_md column in sync (used by the session
        // engine for preloading into new sessions' system context).
        sqlx::query(
            "UPDATE workspaces SET context_md = ?, updated_at = datetime('now') WHERE id = ?",
        )
        .bind(content)
        .bind(workspace_id)
        .execute(&self.pool)
        .await
        .map_err(ContextError::Db)?;

        // FTS row (kind=context, one per workspace).
        sqlx::query("DELETE FROM workspace_fts WHERE kind = 'context' AND workspace_id = ?")
            .bind(workspace_id)
            .execute(&self.pool)
            .await
            .map_err(ContextError::Db)?;
        sqlx::query(
            "INSERT INTO workspace_fts (kind, workspace_id, title, content, ref_id, updated_at)
             VALUES ('context', ?, 'context.md', ?, 'context', datetime('now'))",
        )
        .bind(workspace_id)
        .bind(content)
        .execute(&self.pool)
        .await
        .map_err(ContextError::Db)?;

        Ok(content.to_string())
    }

    /// Version history, newest first.
    pub async fn versions(&self, workspace_id: &str) -> Result<Vec<ContextVersion>, sqlx::Error> {
        let rows: Vec<VersionRow> = sqlx::query_as(
            "SELECT id, content, created_at FROM context_versions
             WHERE workspace_id = ? ORDER BY id DESC",
        )
        .bind(workspace_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| ContextVersion {
                id: r.id,
                workspace_id: workspace_id.to_string(),
                content: r.content,
                created_at: r.created_at,
            })
            .collect())
    }

    /// Restore a version by id (saves it as the current context.md).
    pub async fn restore(
        &self,
        workspace_id: &str,
        version_id: i64,
    ) -> Result<String, ContextError> {
        let content: Option<String> = sqlx::query_scalar(
            "SELECT content FROM context_versions WHERE id = ? AND workspace_id = ?",
        )
        .bind(version_id)
        .bind(workspace_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(ContextError::Db)?
        .flatten();
        match content {
            Some(content) => {
                self.save(workspace_id, &content).await?;
                Ok(content)
            }
            None => Err(ContextError::NotFound(version_id)),
        }
    }

    /// The text that should be preloaded into a new session's system context.
    pub fn preload_text(content: &str) -> String {
        if content.trim().is_empty() {
            String::new()
        } else {
            format!(
                "\n\n--- workspace context.md ---\n{}\n--- end context.md ---\n",
                content
            )
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct VersionRow {
    id: i64,
    content: String,
    created_at: String,
}

/// Error type for context.md operations.
#[derive(Debug, thiserror::Error)]
pub enum ContextError {
    #[error("context.md exceeds the {CONTEXT_MAX_BYTES}-byte cap ({0} bytes given)")]
    TooLarge(usize),
    #[error("context version {0} not found")]
    NotFound(i64),
    #[error("io error: {0}")]
    Io(std::io::Error),
    #[error("db error: {0}")]
    Db(sqlx::Error),
}

impl From<ContextError> for sqlx::Error {
    fn from(e: ContextError) -> Self {
        match e {
            ContextError::Db(e) => e,
            ContextError::Io(e) => sqlx::Error::Io(e),
            other => sqlx::Error::Protocol(format!("context.md: {other}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::tests::test_store;

    #[tokio::test]
    async fn save_read_roundtrip() {
        let (store, _dir) = test_store().await;
        let ws = store.workspaces().create("Ctx", None, None).await.unwrap();
        store
            .context()
            .save(&ws.id, "# Goal\n\nShip the desktop app.")
            .await
            .unwrap();
        let read = store.context().read(&ws.id).await.unwrap();
        assert!(read.contains("Ship the desktop app."));
    }

    #[tokio::test]
    async fn registered_workspace_writes_context_at_root_dir() {
        let (store, dir) = test_store().await;
        let ws_dir = dir.path().join("proj");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = store
            .workspaces()
            .create_at_path(ws_dir.to_str().unwrap(), None)
            .await
            .unwrap();

        store
            .context()
            .save(&ws.id, "# Goal\n\nAt the registered root.")
            .await
            .unwrap();

        let on_disk = std::fs::read_to_string(ws_dir.join("context.md")).unwrap();
        assert!(on_disk.contains("At the registered root."), "{on_disk}");

        // Must NOT land under the legacy ~/.ri/workspaces/<id>/ tree.
        let legacy = store.base_dir.join(&ws.id).join("context.md");
        assert!(
            !legacy.exists(),
            "context.md must not be written to legacy base_dir/<id>/"
        );

        assert_eq!(
            store.context().read(&ws.id).await.unwrap(),
            "# Goal\n\nAt the registered root."
        );
    }

    #[tokio::test]
    async fn size_cap_enforced() {
        let (store, _dir) = test_store().await;
        let ws = store.workspaces().create("Big", None, None).await.unwrap();
        let big = "x".repeat(CONTEXT_MAX_BYTES + 1);
        let err = store.context().save(&ws.id, &big).await.unwrap_err();
        assert!(matches!(err, ContextError::TooLarge(_)));
        // File untouched.
        assert_eq!(store.context().read(&ws.id).await.unwrap(), "");
    }

    #[tokio::test]
    async fn versions_and_restore() {
        let (store, _dir) = test_store().await;
        let ws = store.workspaces().create("Vers", None, None).await.unwrap();
        store.context().save(&ws.id, "v1").await.unwrap();
        store.context().save(&ws.id, "v2").await.unwrap();
        let versions = store.context().versions(&ws.id).await.unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].content, "v2");

        let restored = store
            .context()
            .restore(&ws.id, versions[1].id)
            .await
            .unwrap();
        assert_eq!(restored, "v1");
        assert_eq!(store.context().read(&ws.id).await.unwrap(), "v1");
    }

    #[tokio::test]
    async fn fts_indexed() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("CtxSearch", None, None)
            .await
            .unwrap();
        store
            .context()
            .save(&ws.id, "Decisions: we use gpui and keep panels.")
            .await
            .unwrap();
        let hits = store.search().query("gpui", None).await.unwrap();
        assert!(hits.iter().any(|h| h.kind == "context"));
    }
}
