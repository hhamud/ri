//! Per-workspace kanban todos (plan §5.2): CRUD, columns, sub-todos,
//! links, due dates, priority, complete/archive. The agent creates todos and
//! sub-todos freely; completing/removing is user-controlled (enforced at the
//! dispatch layer, not here).

use ri_sdk::protocol::workspace::{TodoData, TodoLink};
use sqlx::Row;
use uuid::Uuid;

#[derive(Clone)]
pub struct TodoRepository {
    pub(crate) pool: sqlx::SqlitePool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct TodoRow {
    id: String,
    workspace_id: String,
    parent_todo_id: Option<String>,
    title: String,
    notes: Option<String>,
    column: String,
    priority: i32,
    sort_order: f64,
    due_date: Option<String>,
    session_id: Option<String>,
    source_email_id: Option<String>,
    completed_at: Option<String>,
    archived_at: Option<String>,
    created_at: String,
    updated_at: String,
}

const TODO_COLS: &str = "id, workspace_id, parent_todo_id, title, notes, column, priority, \
                         sort_order, due_date, session_id, source_email_id, \
                         completed_at, archived_at, created_at, updated_at";

#[derive(serde::Serialize)]
struct TodoSnapshot<'a> {
    title: &'a str,
    notes: Option<&'a str>,
    column: &'a str,
    priority: i32,
    sort_order: f64,
    due_date: Option<&'a str>,
    parent_todo_id: Option<&'a str>,
    session_id: Option<&'a str>,
    source_email_id: Option<&'a str>,
    completed_at: Option<&'a str>,
    archived_at: Option<&'a str>,
}

impl TodoRepository {
    /// Load links for a set of todo ids (one query).
    async fn load_links(
        &self,
        todo_ids: &[String],
    ) -> Result<Vec<(String, TodoLink)>, sqlx::Error> {
        if todo_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for chunk in todo_ids.chunks(500) {
            let placeholders = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let sql = format!(
                "SELECT todo_id, kind, target_id FROM todo_links WHERE todo_id IN ({})",
                placeholders
            );
            let mut q = sqlx::query(&sql);
            for id in chunk {
                q = q.bind(id);
            }
            let rows: Vec<(String, String, String)> = q
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .map(|r| (r.get(0), r.get(1), r.get(2)))
                .collect();
            for (todo_id, kind, target_id) in rows {
                out.push((todo_id, TodoLink { kind, target_id }));
            }
        }
        Ok(out)
    }

    fn to_data(row: TodoRow, links: Vec<TodoLink>, sub_todos: Option<Vec<TodoData>>) -> TodoData {
        TodoData {
            id: row.id,
            workspace_id: row.workspace_id,
            parent_todo_id: row.parent_todo_id,
            title: row.title,
            notes: row.notes,
            column: row.column,
            priority: row.priority,
            sort_order: row.sort_order,
            due_date: row.due_date,
            session_id: row.session_id,
            source_email_id: row.source_email_id,
            links: Some(links),
            sub_todos,
            completed_at: row.completed_at,
            archived_at: row.archived_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }

    async fn fetch_one(&self, id: &str) -> Result<Option<TodoRow>, sqlx::Error> {
        sqlx::query_as::<_, TodoRow>(&format!("SELECT {} FROM todos WHERE id = ?", TODO_COLS))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Record a history snapshot (§6.11) — the todo row as it looks now,
    /// so the previous state can be restored by UndoTodo.
    async fn record_history(&self, id: &str, action: &str) -> Result<(), sqlx::Error> {
        let Some(row) = self.fetch_one(id).await? else {
            return Ok(());
        };
        let snapshot = serde_json::to_string(&TodoSnapshot {
            title: &row.title,
            notes: row.notes.as_deref(),
            column: &row.column,
            priority: row.priority,
            sort_order: row.sort_order,
            due_date: row.due_date.as_deref(),
            parent_todo_id: row.parent_todo_id.as_deref(),
            session_id: row.session_id.as_deref(),
            source_email_id: row.source_email_id.as_deref(),
            completed_at: row.completed_at.as_deref(),
            archived_at: row.archived_at.as_deref(),
        })
        .map_err(|error| sqlx::Error::Encode(error.into()))?;
        sqlx::query(
            "INSERT INTO todo_history (todo_id, workspace_id, snapshot_json, action) VALUES (?, ?, ?, ?)",
        )
        .bind(id)
        .bind(&row.workspace_id)
        .bind(snapshot)
        .bind(action)
        .execute(&self.pool)
        .await?;
        // Keep the last 50 snapshots per todo.
        sqlx::query(
            "DELETE FROM todo_history WHERE todo_id = ? AND id NOT IN (
                SELECT id FROM todo_history WHERE todo_id = ? ORDER BY id DESC LIMIT 50
            )",
        )
        .bind(id)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Insert or update the FTS row for a todo.
    async fn sync_fts(&self, id: &str) -> Result<(), sqlx::Error> {
        let Some(row) = self.fetch_one(id).await? else {
            return Ok(());
        };
        let title = row.title.clone();
        let notes = row.notes.clone().unwrap_or_default();
        let column = row.column.clone();
        let workspace_id = row.workspace_id.clone();
        let updated_at = row.updated_at.clone();
        // Replace existing FTS row.
        sqlx::query("DELETE FROM workspace_fts WHERE kind = 'todo' AND ref_id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        sqlx::query(
            "INSERT INTO workspace_fts (kind, workspace_id, title, content, ref_id, updated_at)
             VALUES ('todo', ?, ?, ?, ?, ?)",
        )
        .bind(&workspace_id)
        .bind(&title)
        .bind(format!("{}\n{}", notes, column))
        .bind(id)
        .bind(&updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn delete_fts(&self, id: &str) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM workspace_fts WHERE kind = 'todo' AND ref_id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Create a todo (or sub-todo when `parent_todo_id` is set).
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        workspace_id: &str,
        title: &str,
        notes: Option<&str>,
        column: Option<&str>,
        priority: Option<i32>,
        due_date: Option<&str>,
        parent_todo_id: Option<&str>,
        links: Option<&[TodoLink]>,
        session_id: Option<&str>,
    ) -> Result<TodoData, sqlx::Error> {
        // Resolve column: explicit, else parent's column, else first column.
        let column = match column {
            Some(c) => c.to_string(),
            None => {
                if let Some(parent) = parent_todo_id {
                    let pcol: Option<String> =
                        sqlx::query_scalar("SELECT column FROM todos WHERE id = ?")
                            .bind(parent)
                            .fetch_optional(&self.pool)
                            .await?
                            .flatten();
                    pcol.unwrap_or_else(|| "To do".to_string())
                } else {
                    "To do".to_string()
                }
            }
        };
        let id = Uuid::new_v4().to_string();
        let priority = priority.unwrap_or(3).clamp(1, 5);
        // Sub-todos sort below siblings within the same parent.
        let sort_order: f64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sort_order), 0) + 1.0 FROM todos WHERE workspace_id = ? AND COALESCE(parent_todo_id, '') = COALESCE(?, '')",
        )
        .bind(workspace_id)
        .bind(parent_todo_id.unwrap_or(""))
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0.0);

        sqlx::query(
            "INSERT INTO todos (id, workspace_id, parent_todo_id, title, notes, column, priority, sort_order, due_date, session_id, source_email_id)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        )
        .bind(&id)
        .bind(workspace_id)
        .bind(parent_todo_id)
        .bind(title)
        .bind(notes)
        .bind(&column)
        .bind(priority)
        .bind(sort_order)
        .bind(due_date)
        .bind(session_id)
        .execute(&self.pool)
        .await?;

        if let Some(links) = links {
            for link in links {
                sqlx::query("INSERT INTO todo_links (todo_id, kind, target_id) VALUES (?, ?, ?)")
                    .bind(&id)
                    .bind(&link.kind)
                    .bind(&link.target_id)
                    .execute(&self.pool)
                    .await?;
            }
        }

        self.record_history(&id, "create").await?;
        self.sync_fts(&id).await?;
        let row = self.fetch_one(&id).await?.ok_or(sqlx::Error::RowNotFound)?;
        let links = self.load_links(std::slice::from_ref(&id)).await?;
        Ok(Self::to_data(
            row,
            links.into_iter().map(|(_, l)| l).collect(),
            None,
        ))
    }

    /// List a workspace's todos: parents with one level of sub-todos.
    pub async fn list(&self, workspace_id: &str) -> Result<Vec<TodoData>, sqlx::Error> {
        let rows: Vec<TodoRow> = sqlx::query_as(&format!(
            "SELECT {} FROM todos WHERE workspace_id = ? ORDER BY column, sort_order",
            TODO_COLS
        ))
        .bind(workspace_id)
        .fetch_all(&self.pool)
        .await?;
        let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        let links = self.load_links(&ids).await?;
        let mut links_by_id: std::collections::HashMap<String, Vec<TodoLink>> =
            std::collections::HashMap::new();
        for (todo_id, link) in links {
            links_by_id.entry(todo_id).or_default().push(link);
        }

        let children_by_parent: std::collections::HashMap<String, Vec<TodoRow>> = rows
            .iter()
            .filter(|r| r.parent_todo_id.is_some())
            .cloned()
            .fold(std::collections::HashMap::new(), |mut acc, row| {
                acc.entry(row.parent_todo_id.clone().unwrap())
                    .or_default()
                    .push(row);
                acc
            });

        let mut out = Vec::new();
        for row in rows {
            if row.parent_todo_id.is_none() {
                let sub_rows = children_by_parent.get(&row.id).cloned().unwrap_or_default();
                let sub_todos = sub_rows
                    .into_iter()
                    .map(|sr| {
                        Self::to_data(
                            sr.clone(),
                            links_by_id.get(&sr.id).cloned().unwrap_or_default(),
                            None,
                        )
                    })
                    .collect();
                let row_links = links_by_id.get(&row.id).cloned().unwrap_or_default();
                out.push(Self::to_data(row, row_links, Some(sub_todos)));
            }
        }
        Ok(out)
    }

    /// Get one todo with sub-todos.
    pub async fn get(&self, id: &str) -> Result<Option<TodoData>, sqlx::Error> {
        let Some(row) = self.fetch_one(id).await? else {
            return Ok(None);
        };
        let links = self.load_links(std::slice::from_ref(&row.id)).await?;
        let sub_rows: Vec<TodoRow> = sqlx::query_as(&format!(
            "SELECT {} FROM todos WHERE parent_todo_id = ? ORDER BY sort_order",
            TODO_COLS
        ))
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        let sub_ids: Vec<String> = sub_rows.iter().map(|r| r.id.clone()).collect();
        let sub_links = self.load_links(&sub_ids).await?;
        let mut sub_links_by_id: std::collections::HashMap<String, Vec<TodoLink>> =
            std::collections::HashMap::new();
        for (todo_id, link) in sub_links {
            sub_links_by_id.entry(todo_id).or_default().push(link);
        }
        let sub_todos = sub_rows
            .into_iter()
            .map(|sr| {
                Self::to_data(
                    sr.clone(),
                    sub_links_by_id.get(&sr.id).cloned().unwrap_or_default(),
                    None,
                )
            })
            .collect();
        Ok(Some(Self::to_data(
            row,
            links.into_iter().map(|(_, l)| l).collect(),
            Some(sub_todos),
        )))
    }

    /// Update mutable fields; None leaves a field unchanged.
    pub async fn update(
        &self,
        id: &str,
        title: Option<&str>,
        notes: Option<&str>,
        column: Option<&str>,
        priority: Option<i32>,
        due_date: Option<&str>,
    ) -> Result<Option<TodoData>, sqlx::Error> {
        if let Some(title) = title {
            sqlx::query("UPDATE todos SET title = ?, updated_at = datetime('now') WHERE id = ?")
                .bind(title)
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        if let Some(notes) = notes {
            sqlx::query("UPDATE todos SET notes = ?, updated_at = datetime('now') WHERE id = ?")
                .bind(notes)
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        if let Some(column) = column {
            sqlx::query("UPDATE todos SET column = ?, updated_at = datetime('now') WHERE id = ?")
                .bind(column)
                .bind(id)
                .execute(&self.pool)
                .await?;
            // Sub-todos follow their parent's column.
            sqlx::query(
                "UPDATE todos SET column = ?, updated_at = datetime('now') WHERE parent_todo_id = ?",
            )
            .bind(column)
            .bind(id)
            .execute(&self.pool)
            .await?;
        }
        if let Some(priority) = priority {
            sqlx::query("UPDATE todos SET priority = ?, updated_at = datetime('now') WHERE id = ?")
                .bind(priority.clamp(1, 5))
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        if let Some(due_date) = due_date {
            sqlx::query("UPDATE todos SET due_date = ?, updated_at = datetime('now') WHERE id = ?")
                .bind(due_date)
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        self.record_history(id, "update").await?;
        self.sync_fts(id).await?;
        self.get(id).await
    }

    /// Move to a column (optionally with an explicit sort order).
    pub async fn move_to(
        &self,
        id: &str,
        column: &str,
        sort_order: Option<f64>,
    ) -> Result<Option<TodoData>, sqlx::Error> {
        let sort_order = match sort_order {
            Some(s) => s,
            None => {
                sqlx::query_scalar::<_, f64>(
                    "SELECT COALESCE(MAX(sort_order), 0) + 1.0 FROM todos WHERE column = ? AND COALESCE(parent_todo_id, '') = ''",
                )
                .bind(column)
                .fetch_one(&self.pool)
                .await
                .unwrap_or(0.0)
            }
        };
        sqlx::query(
            "UPDATE todos SET column = ?, sort_order = ?, updated_at = datetime('now') WHERE id = ?",
        )
        .bind(column)
        .bind(sort_order)
        .bind(id)
        .execute(&self.pool)
        .await?;
        // Keep sub-todos in the same column.
        sqlx::query(
            "UPDATE todos SET column = ?, updated_at = datetime('now') WHERE parent_todo_id = ?",
        )
        .bind(column)
        .bind(id)
        .execute(&self.pool)
        .await?;
        self.record_history(id, "move").await?;
        self.sync_fts(id).await?;
        self.get(id).await
    }

    /// Set completion state (user-controlled per plan §5.2).
    pub async fn set_completed(
        &self,
        id: &str,
        completed: bool,
    ) -> Result<Option<TodoData>, sqlx::Error> {
        if completed {
            sqlx::query(
                "UPDATE todos SET completed_at = datetime('now'), updated_at = datetime('now') WHERE id = ?",
            )
            .bind(id)
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query(
                "UPDATE todos SET completed_at = NULL, updated_at = datetime('now') WHERE id = ?",
            )
            .bind(id)
            .execute(&self.pool)
            .await?;
        }
        self.record_history(id, if completed { "complete" } else { "reopen" })
            .await?;
        self.sync_fts(id).await?;
        self.get(id).await
    }

    /// Archive a todo (removes it from the active board view).
    pub async fn archive(&self, id: &str) -> Result<(), sqlx::Error> {
        self.record_history(id, "archive").await?;
        sqlx::query("UPDATE todos SET archived_at = datetime('now'), updated_at = datetime('now') WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Undo the last mutation (§6.11): restores the previous snapshot.
    /// For a deleted todo this resurrects it from the tombstone snapshot.
    /// Returns the restored todo, or None when there is nothing to undo.
    pub async fn undo(&self, id: &str) -> Result<Option<TodoData>, sqlx::Error> {
        #[derive(sqlx::FromRow)]
        struct Snap {
            id: i64,
            snapshot_json: String,
        }
        let snaps: Vec<Snap> = sqlx::query_as(
            "SELECT id, snapshot_json FROM todo_history WHERE todo_id = ? ORDER BY id DESC LIMIT 2",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        if snaps.is_empty() {
            return Ok(None);
        }
        let exists: bool = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM todos WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(0)
            != 0;
        // Deleted todos resurrect from the newest snapshot; live todos walk
        // back one step (the second-newest).
        let (snap_id, snap_json) = if exists {
            let Some(prev) = snaps.get(1) else {
                return Ok(None); // only the create snapshot exists — nothing to undo
            };
            (prev.id, prev.snapshot_json.clone())
        } else {
            let newest = &snaps[0];
            (newest.id, newest.snapshot_json.clone())
        };

        #[derive(serde::Deserialize)]
        struct Snapshot {
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            notes: Option<String>,
            #[serde(default)]
            column: Option<String>,
            #[serde(default = "default_priority")]
            priority: i32,
            #[serde(default)]
            sort_order: f64,
            #[serde(default)]
            due_date: Option<String>,
            #[serde(default)]
            parent_todo_id: Option<String>,
            #[serde(default)]
            session_id: Option<String>,
            #[serde(default)]
            source_email_id: Option<String>,
            #[serde(default)]
            completed_at: Option<String>,
            #[serde(default)]
            archived_at: Option<String>,
        }
        fn default_priority() -> i32 {
            3
        }
        let v: Snapshot = serde_json::from_str(&snap_json).unwrap_or(Snapshot {
            title: None,
            notes: None,
            column: None,
            priority: 3,
            sort_order: 0.0,
            due_date: None,
            parent_todo_id: None,
            session_id: None,
            source_email_id: None,
            completed_at: None,
            archived_at: None,
        });

        // Restore (upsert): recreates the row when it was deleted.
        sqlx::query(
            "INSERT INTO todos
               (id, workspace_id, parent_todo_id, title, notes, column, priority, sort_order,
                due_date, session_id, source_email_id, completed_at, archived_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, datetime('now'))
             ON CONFLICT(id) DO UPDATE SET
               title = excluded.title, notes = excluded.notes, column = excluded.column,
               priority = excluded.priority, sort_order = excluded.sort_order,
               due_date = excluded.due_date, parent_todo_id = excluded.parent_todo_id,
               session_id = excluded.session_id, source_email_id = excluded.source_email_id,
               completed_at = excluded.completed_at, archived_at = excluded.archived_at,
               updated_at = datetime('now')",
        )
        .bind(id)
        .bind("general")
        .bind(v.parent_todo_id)
        .bind(v.title.unwrap_or_else(|| "Untitled".to_string()))
        .bind(v.notes)
        .bind(v.column.unwrap_or_else(|| "To do".to_string()))
        .bind(v.priority)
        .bind(v.sort_order)
        .bind(v.due_date)
        .bind(v.session_id)
        .bind(v.source_email_id)
        .bind(v.completed_at)
        .bind(v.archived_at)
        .execute(&self.pool)
        .await?;

        // Drop the undone snapshot so repeated undo walks further back.
        sqlx::query("DELETE FROM todo_history WHERE id = ?")
            .bind(snap_id)
            .execute(&self.pool)
            .await?;

        self.sync_fts(id).await?;
        self.get(id).await
    }

    /// Hard-delete a todo and its sub-todos/links (user-confirmed).
    pub async fn delete(&self, id: &str) -> Result<(), sqlx::Error> {
        // Snapshot before the row disappears so UndoTodo can resurrect it.
        let workspace_id: Option<String> =
            sqlx::query_scalar("SELECT workspace_id FROM todos WHERE id = ?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?
                .flatten();
        if let Some(ws) = &workspace_id {
            // Keep a tombstone snapshot in the history (todo row may vanish).
            let Some(row) = self.fetch_one(id).await? else {
                return Ok(());
            };
            let snapshot = serde_json::to_string(&TodoSnapshot {
                title: &row.title,
                notes: row.notes.as_deref(),
                column: &row.column,
                priority: row.priority,
                sort_order: row.sort_order,
                due_date: row.due_date.as_deref(),
                parent_todo_id: row.parent_todo_id.as_deref(),
                session_id: row.session_id.as_deref(),
                source_email_id: row.source_email_id.as_deref(),
                completed_at: row.completed_at.as_deref(),
                archived_at: row.archived_at.as_deref(),
            })
            .map_err(|error| sqlx::Error::Encode(error.into()))?;
            sqlx::query(
                "INSERT INTO todo_history (todo_id, workspace_id, snapshot_json, action) VALUES (?, ?, ?, 'delete')",
            )
            .bind(id)
            .bind(ws)
            .bind(snapshot)
            .execute(&self.pool)
            .await?;
        }
        sqlx::query("DELETE FROM todos WHERE id = ? OR parent_todo_id = ?")
            .bind(id)
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.delete_fts(id).await?;
        let _ = workspace_id;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::tests::test_store;

    #[tokio::test]
    async fn create_list_and_subtodos() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Board", None, None)
            .await
            .unwrap();
        let t = store
            .todos()
            .create(
                &ws.id,
                "Ship v1",
                Some("notes"),
                Some("Doing"),
                Some(1),
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(t.column, "Doing");
        assert_eq!(t.priority, 1);

        let sub = store
            .todos()
            .create(
                &ws.id,
                "Sub task",
                None,
                None,
                None,
                None,
                Some(&t.id),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(sub.parent_todo_id.as_deref(), Some(t.id.as_str()));
        // Sub-todo inherits parent column.
        assert_eq!(sub.column, "Doing");

        let list = store.todos().list(&ws.id).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].sub_todos.as_ref().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn move_complete_archive_delete() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Board2", None, None)
            .await
            .unwrap();
        let t = store
            .todos()
            .create(&ws.id, "Task", None, None, None, None, None, None, None)
            .await
            .unwrap();

        let moved = store
            .todos()
            .move_to(&t.id, "Done", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(moved.column, "Done");

        let done = store
            .todos()
            .set_completed(&t.id, true)
            .await
            .unwrap()
            .unwrap();
        assert!(done.completed_at.is_some());

        store.todos().archive(&t.id).await.unwrap();
        assert!(store
            .todos()
            .get(&t.id)
            .await
            .unwrap()
            .unwrap()
            .archived_at
            .is_some());

        store.todos().delete(&t.id).await.unwrap();
        assert!(store.todos().get(&t.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn links_and_due_date() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Linked", None, None)
            .await
            .unwrap();
        let links = vec![
            TodoLink {
                kind: "session".into(),
                target_id: "sess-1".into(),
            },
            TodoLink {
                kind: "email".into(),
                target_id: "mail-1".into(),
            },
        ];
        let t = store
            .todos()
            .create(
                &ws.id,
                "Linked task",
                None,
                None,
                None,
                Some("2026-09-01T00:00:00Z"),
                None,
                Some(&links),
                None,
            )
            .await
            .unwrap();
        assert_eq!(t.links.as_ref().unwrap().len(), 2);
        assert_eq!(t.due_date.as_deref(), Some("2026-09-01T00:00:00Z"));
    }

    #[tokio::test]
    async fn undo_walks_back_mutations() {
        let (store, _dir) = test_store().await;
        let ws = store.workspaces().create("Undo", None, None).await.unwrap();
        let t = store
            .todos()
            .create(&ws.id, "Task", None, None, None, None, None, None, None)
            .await
            .unwrap();
        store.todos().move_to(&t.id, "Doing", None).await.unwrap();
        store.todos().set_completed(&t.id, true).await.unwrap();

        // Undo the completion.
        let u1 = store.todos().undo(&t.id).await.unwrap().unwrap();
        assert!(u1.completed_at.is_none(), "undo must revert completion");
        assert_eq!(u1.column, "Doing");

        // Undo the move.
        let u2 = store.todos().undo(&t.id).await.unwrap().unwrap();
        assert_eq!(u2.column, "To do");

        // Nothing left to undo.
        assert!(store.todos().undo(&t.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn undo_resurrects_deleted_todo() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Resurrect", None, None)
            .await
            .unwrap();
        let t = store
            .todos()
            .create(
                &ws.id,
                "Doomed",
                Some("notes"),
                Some("Doing"),
                None,
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        store.todos().delete(&t.id).await.unwrap();
        assert!(store.todos().get(&t.id).await.unwrap().is_none());

        let back = store.todos().undo(&t.id).await.unwrap().unwrap();
        assert_eq!(back.title, "Doomed");
        assert_eq!(back.notes.as_deref(), Some("notes"));
        assert_eq!(back.column, "Doing");
    }

    #[tokio::test]
    async fn fts_synced_on_write() {
        let (store, _dir) = test_store().await;
        let ws = store
            .workspaces()
            .create("Searchable", None, None)
            .await
            .unwrap();
        store
            .todos()
            .create(
                &ws.id,
                "Fix the widget parser",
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
        let hits = store.search().query("widget", None).await.unwrap();
        assert!(hits
            .iter()
            .any(|h| h.kind == "todo" && h.title.contains("widget")));
    }
}
