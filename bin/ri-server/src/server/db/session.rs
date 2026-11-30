use async_trait::async_trait;
use sqlx::prelude::FromRow;

use crate::server::db::Database;

#[derive(Debug, Clone, FromRow)]
struct SessionIdRow {
    id: String,
}

/// Returned by list_sessions() — session metadata for the frontend drawer.
#[derive(Debug, Clone, serde::Serialize, FromRow)]
pub struct SessionSummary {
    #[sqlx(rename = "id")]
    pub session_id: String,
    pub title: String,
    pub is_pinned: bool,
    #[sqlx(rename = "updated_at")]
    pub updated: String,
    #[sqlx(rename = "created_at")]
    pub created: String,
    #[sqlx(default)]
    pub workspace_id: String,
    /// True when the session's `archived_at` is set.
    #[sqlx(default)]
    pub archived: bool,
    /// Serialized `SessionAccessPolicy` JSON (empty means default Workspace mode).
    #[sqlx(default)]
    pub access_policy_json: String,
}

#[async_trait]
pub trait SessionRepository {
    async fn upsert_session(&self, id: &str, title: &str) -> Result<(), sqlx::Error>;

    /// Set the title only when the session still exists and has no title.
    /// Returns whether a row was updated.
    async fn set_session_title_if_empty(
        &self,
        session_id: &str,
        title: &str,
    ) -> Result<bool, sqlx::Error>;

    async fn delete_session(&self, id: &str) -> Result<(), sqlx::Error>;

    async fn get_session_ids(&self) -> Result<Vec<String>, sqlx::Error>;

    /// Get session info for display.
    async fn list_sessions(&self) -> Result<Vec<SessionSummary>, sqlx::Error>;

    /// Toggle the is_pinned flag for a session. Returns the new state.
    async fn toggle_pin(&self, session_id: &str) -> Result<bool, sqlx::Error>;
    /// Ensure a session record exists (bound to the "general" workspace).
    async fn ensure_session(&self, session_id: &str);

    /// Ensure a session record exists bound to a specific workspace.
    async fn ensure_session_in_workspace(
        &self,
        session_id: &str,
        workspace_id: &str,
    ) -> Result<(), sqlx::Error>;

    /// Check if a session exists in the DB.
    async fn session_exists(&self, session_id: &str) -> bool;
    /// Get a session's workspace ID from the database.
    async fn get_session_workspace(&self, session_id: &str) -> Option<String>;
    /// Move a session to another workspace (used by tests; sessions are
    /// normally bound at creation and immovable).
    async fn set_session_workspace(
        &self,
        session_id: &str,
        workspace_id: &str,
    ) -> Result<(), sqlx::Error>;
    /// Archive/unarchive a session (plan §5.1: archivable, stays visible).
    async fn set_session_archived(
        &self,
        session_id: &str,
        archived: bool,
    ) -> Result<(), sqlx::Error>;
    /// Archive every named session in one statement (a parent and the lineage
    /// delegated to it). Ids that name no session are not matched.
    async fn archive_sessions(&self, session_ids: &[String]) -> Result<(), sqlx::Error>;
    /// True when a session is archived.
    async fn session_archived(&self, session_id: &str) -> Option<bool>;
    /// Load a session's persisted execution access policy (defaults to Workspace).
    async fn get_session_access_policy(
        &self,
        session_id: &str,
    ) -> ri_sdk::protocol::SessionAccessPolicy;
    /// Persist a session's execution access policy.
    async fn set_session_access_policy(
        &self,
        session_id: &str,
        policy: &ri_sdk::protocol::SessionAccessPolicy,
    ) -> Result<(), sqlx::Error>;
    /// Sessions delegated beneath this one, parents before children: the
    /// sessions in `subagent_runs` whose lineage walks back to `session_id`.
    /// Empty for a session nothing was delegated to.
    async fn delegated_descendants(&self, session_id: &str) -> Result<Vec<String>, sqlx::Error>;
}

#[async_trait]
impl SessionRepository for Database {
    async fn upsert_session(&self, id: &str, title: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO sessions (id, title, updated_at)
             VALUES (?, ?, datetime('now'))
             ON CONFLICT(id) DO UPDATE SET title = excluded.title, updated_at = datetime('now')",
        )
        .bind(id)
        .bind(title)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn set_session_title_if_empty(
        &self,
        session_id: &str,
        title: &str,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE sessions
             SET title = ?, updated_at = datetime('now')
             WHERE id = ? AND trim(title) = ''",
        )
        .bind(title)
        .bind(session_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn delete_session(&self, id: &str) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM messages WHERE session_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM artifact_versions WHERE session_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn get_session_ids(&self) -> Result<Vec<String>, sqlx::Error> {
        let rows: Vec<SessionIdRow> =
            sqlx::query_as::<_, SessionIdRow>("SELECT id FROM sessions ORDER BY updated_at DESC")
                .fetch_all(&self.read_pool)
                .await?;
        Ok(rows.into_iter().map(|r| r.id).collect())
    }

    /// Get session info for display.
    async fn list_sessions(&self) -> Result<Vec<SessionSummary>, sqlx::Error> {
        sqlx::query_as::<_, SessionSummary>(
            "SELECT id, profile_id, title, is_pinned, updated_at, created_at, workspace_id, \
             (archived_at IS NOT NULL) AS archived, access_policy_json \
             FROM sessions ORDER BY updated_at DESC",
        )
        .fetch_all(&self.read_pool)
        .await
    }

    /// Toggle the is_pinned flag for a session. Returns the new state.
    async fn toggle_pin(&self, session_id: &str) -> Result<bool, sqlx::Error> {
        // Ensure the row exists
        sqlx::query("INSERT OR IGNORE INTO sessions (id, profile_id, title) VALUES (?, '', '')")
            .bind(session_id)
            .execute(&self.pool)
            .await?;

        // Toggle: flip 0→1, 1→0
        sqlx::query(
            "UPDATE sessions SET is_pinned = CASE WHEN is_pinned = 0 THEN 1 ELSE 0 END, updated_at = datetime('now') WHERE id = ?",
        )
        .bind(session_id)
        .execute(&self.pool)
        .await?;

        let pinned: i64 = sqlx::query_scalar("SELECT is_pinned FROM sessions WHERE id = ?")
            .bind(session_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(pinned != 0)
    }

    /// Ensure a session record exists.
    async fn ensure_session(&self, session_id: &str) {
        if let Err(e) = self
            .ensure_session_in_workspace(session_id, "general")
            .await
        {
            log::error!("ensure_session failed for {session_id}: {e}");
        }
    }

    async fn ensure_session_in_workspace(
        &self,
        session_id: &str,
        workspace_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO sessions (id, title, workspace_id, updated_at)
             VALUES (?, '', ?, datetime('now'))
             ON CONFLICT(id) DO UPDATE SET workspace_id = excluded.workspace_id",
        )
        .bind(session_id)
        .bind(workspace_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Check if a session exists in the DB.
    async fn session_exists(&self, session_id: &str) -> bool {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sessions WHERE id = ?")
            .bind(session_id)
            .fetch_one(&self.read_pool)
            .await
            .map(|c| c > 0)
            .unwrap_or(false)
    }

    /// Get a session's workspace ID from the database.
    async fn get_session_workspace(&self, session_id: &str) -> Option<String> {
        sqlx::query_scalar::<_, String>("SELECT workspace_id FROM sessions WHERE id = ?")
            .bind(session_id)
            .fetch_optional(&self.read_pool)
            .await
            .ok()
            .flatten()
    }

    async fn set_session_workspace(
        &self,
        session_id: &str,
        workspace_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE sessions SET workspace_id = ? WHERE id = ?")
            .bind(workspace_id)
            .bind(session_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_session_archived(
        &self,
        session_id: &str,
        archived: bool,
    ) -> Result<(), sqlx::Error> {
        if archived {
            sqlx::query("UPDATE sessions SET archived_at = datetime('now') WHERE id = ?")
                .bind(session_id)
                .execute(&self.pool)
                .await?;
        } else {
            sqlx::query("UPDATE sessions SET archived_at = NULL WHERE id = ?")
                .bind(session_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Archive a whole lineage in one statement. One round trip is what keeps a
    /// parent's archive instant no matter how many sessions were delegated to
    /// it; ids that name no session are simply not matched.
    async fn archive_sessions(&self, session_ids: &[String]) -> Result<(), sqlx::Error> {
        if session_ids.is_empty() {
            return Ok(());
        }
        let placeholders = vec!["?"; session_ids.len()].join(", ");
        let sql = format!(
            "UPDATE sessions SET archived_at = datetime('now') WHERE id IN ({placeholders})"
        );
        let mut query = sqlx::query(&sql);
        for session_id in session_ids {
            query = query.bind(session_id);
        }
        query.execute(&self.pool).await?;
        Ok(())
    }

    async fn session_archived(&self, session_id: &str) -> Option<bool> {
        sqlx::query_scalar::<_, Option<String>>("SELECT archived_at FROM sessions WHERE id = ?")
            .bind(session_id)
            .fetch_optional(&self.read_pool)
            .await
            .ok()
            .flatten()
            .map(|a| a.is_some())
    }

    async fn get_session_access_policy(
        &self,
        session_id: &str,
    ) -> ri_sdk::protocol::SessionAccessPolicy {
        let raw =
            sqlx::query_scalar::<_, String>("SELECT access_policy_json FROM sessions WHERE id = ?")
                .bind(session_id)
                .fetch_optional(&self.read_pool)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
        if raw.trim().is_empty() {
            return ri_sdk::protocol::SessionAccessPolicy::default();
        }
        serde_json::from_str(&raw).unwrap_or_default()
    }

    async fn set_session_access_policy(
        &self,
        session_id: &str,
        policy: &ri_sdk::protocol::SessionAccessPolicy,
    ) -> Result<(), sqlx::Error> {
        let json = if *policy == ri_sdk::protocol::SessionAccessPolicy::default() {
            String::new()
        } else {
            serde_json::to_string(policy).unwrap_or_default()
        };
        sqlx::query("UPDATE sessions SET access_policy_json = ? WHERE id = ?")
            .bind(json)
            .bind(session_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn delegated_descendants(&self, session_id: &str) -> Result<Vec<String>, sqlx::Error> {
        // `UNION` (not `UNION ALL`) so a malformed lineage that walks back into
        // itself terminates instead of returning cycles forever.
        let rows: Vec<SessionIdRow> = sqlx::query_as::<_, SessionIdRow>(
            "WITH RECURSIVE tree(session_id, depth) AS (
                 SELECT session_id, 0 FROM subagent_runs WHERE parent_session_id = ?
                 UNION
                 SELECT r.session_id, tree.depth + 1 FROM subagent_runs r
                 JOIN tree ON r.parent_session_id = tree.session_id
             )
             SELECT session_id AS id FROM tree ORDER BY depth, session_id",
        )
        .bind(session_id)
        .fetch_all(&self.read_pool)
        .await?;
        Ok(rows.into_iter().map(|r| r.id).collect())
    }
}

impl Database {
    /// The workspace's current context.md for a session ("" when the session
    /// is not bound to a workspace or the workspace has no context yet).
    /// Used by the session engine to preload context into new sessions.
    pub async fn load_session_workspace_context(&self, session_id: &str) -> String {
        sqlx::query_scalar::<_, String>(
            "SELECT w.context_md FROM sessions s
             JOIN workspaces w ON w.id = s.workspace_id
             WHERE s.id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.read_pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
    }

    /// Read `agents.md` from the session's registered workspace root.
    /// Empty when the session has no workspace, the workspace has no
    /// `root_dir`, or the file is missing. Never falls back to a profile
    /// system_prompt.
    pub async fn load_session_workspace_agents_md(&self, session_id: &str) -> String {
        use crate::server::db::session::SessionRepository;
        let Some(ws_id) = self.get_session_workspace(session_id).await else {
            return String::new();
        };
        let store = crate::workspaces::WorkspaceStore::with_read_pool(
            self.pool().clone(),
            self.read_pool().clone(),
            crate::workspaces::WorkspaceStore::default_base_dir(),
        );
        let Ok(Some(ws)) = store.workspaces().get(&ws_id).await else {
            return String::new();
        };
        if ws.root_dir.is_empty() {
            return String::new();
        }
        let path = std::path::Path::new(&ws.root_dir).join("agents.md");
        tokio::fs::read_to_string(path).await.unwrap_or_default()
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
    async fn test_session_exists_and_profile() {
        let (db, _dir) = test_db().await;
        db.upsert_session("s99", "Test session").await.unwrap();
        assert!(db.session_exists("s99").await);
        assert!(!db.session_exists("nonexistent").await);
    }

    #[tokio::test]
    async fn test_session_delete() {
        let (db, _dir) = test_db().await;
        db.upsert_session("s-del", "Delete me").await.unwrap();
        assert!(db.session_exists("s-del").await);
        db.delete_session("s-del").await.unwrap();
        assert!(!db.session_exists("s-del").await);
    }

    #[tokio::test]
    async fn initial_title_update_is_atomic_and_never_recreates_a_session() {
        let (db, _dir) = test_db().await;
        db.upsert_session("title-1", "")
            .await
            .expect("seed untitled session");

        assert!(db
            .set_session_title_if_empty("title-1", "Derived title")
            .await
            .expect("derive initial title"));
        assert!(!db
            .set_session_title_if_empty("title-1", "Replacement")
            .await
            .expect("preserve existing title"));
        assert!(!db
            .set_session_title_if_empty("deleted", "Must not recreate")
            .await
            .expect("leave missing session deleted"));

        let sessions = db.list_sessions().await.expect("list seeded sessions");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Derived title");
    }

    #[tokio::test]
    async fn test_session_listing() {
        let (db, _dir) = test_db().await;
        db.upsert_session("a", "First").await.unwrap();
        db.upsert_session("b", "Second").await.unwrap();
        let ids = db.get_session_ids().await.unwrap();
        assert!(ids.contains(&"a".to_string()));
        assert!(ids.contains(&"b".to_string()));
    }

    #[tokio::test]
    async fn test_list_sessions_with_metadata() {
        let (db, _dir) = test_db().await;
        db.upsert_session("meta-1", "Hello world").await.unwrap();
        let sessions = db.list_sessions().await.unwrap();
        assert!(!sessions.is_empty());
        let s = &sessions[0];
        assert_eq!(s.session_id, "meta-1");
        assert_eq!(s.title, "Hello world");
    }

    /// R7, R10: archiving flips exactly the target session's flag and the
    /// `SessionsList` source (list_sessions) reflects it; unarchiving clears
    /// it. No other session's flag, title, or existence changes.
    #[tokio::test]
    async fn archive_flips_one_session_flag_and_leaves_others_intact() {
        let (db, _dir) = test_db().await;
        for id in ["a", "b", "c"] {
            db.upsert_session(id, id).await.unwrap();
        }
        async fn flags(db: &Database) -> Vec<(String, bool)> {
            let mut pairs: Vec<(String, bool)> = db
                .list_sessions()
                .await
                .unwrap()
                .into_iter()
                .map(|s| (s.session_id, s.archived))
                .collect();
            pairs.sort();
            pairs
        }

        assert_eq!(
            flags(&db).await,
            vec![
                ("a".to_string(), false),
                ("b".to_string(), false),
                ("c".to_string(), false),
            ],
            "nothing archived before the action"
        );

        db.set_session_archived("b", true).await.unwrap();
        assert_eq!(db.session_archived("b").await, Some(true));
        assert_eq!(db.session_archived("a").await, Some(false));
        assert_eq!(db.session_archived("c").await, Some(false));
        assert_eq!(
            flags(&db).await,
            vec![
                ("a".to_string(), false),
                ("b".to_string(), true),
                ("c".to_string(), false),
            ],
            "only b is archived in the list source"
        );

        db.set_session_archived("b", false).await.unwrap();
        assert_eq!(db.session_archived("b").await, Some(false));
        assert_eq!(
            flags(&db).await,
            vec![
                ("a".to_string(), false),
                ("b".to_string(), false),
                ("c".to_string(), false),
            ],
            "unarchive restores the original flags"
        );
    }

    /// Lineage is what the archive cascade walks: descendants walk back to the
    /// session that delegated them, parents come first so an outermost child is
    /// archived before its own children, and unrelated sessions stay out.
    #[tokio::test]
    async fn delegated_descendants_walk_lineage_parents_first() {
        let (db, _dir) = test_db().await;
        for id in ["root", "child-a", "child-b", "grandchild", "stranger"] {
            db.upsert_session(id, id).await.unwrap();
        }
        for (child, parent) in [
            ("child-a", "root"),
            ("child-b", "root"),
            ("grandchild", "child-a"),
        ] {
            sqlx::query(
                "INSERT INTO subagent_runs \
                 (session_id, parent_session_id, node_id, working_dir, status) \
                 VALUES (?, ?, 'node', '/tmp', 'completed')",
            )
            .bind(child)
            .bind(parent)
            .execute(db.pool())
            .await
            .unwrap();
        }

        assert_eq!(
            db.delegated_descendants("root").await.unwrap(),
            vec!["child-a", "child-b", "grandchild"],
            "a run's children and their children, breadth first"
        );
        assert_eq!(
            db.delegated_descendants("child-a").await.unwrap(),
            vec!["grandchild"],
            "a delegated session can be a parent too"
        );
        assert!(
            db.delegated_descendants("stranger")
                .await
                .unwrap()
                .is_empty(),
            "a session nothing was delegated to has no descendants"
        );
        assert!(
            !db.delegated_descendants("child-a")
                .await
                .unwrap()
                .iter()
                .any(|id| id == "root"),
            "lineage walks down, not up"
        );
    }
}
