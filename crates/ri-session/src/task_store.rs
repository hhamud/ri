//! Durable Kanban task board store for the proactive orchestrator (issue #29, M1).
//!
//! The board lives in the shared SQLite database (same pool as sessions), so
//! task state survives restarts. Column state transitions go through
//! [`TaskColumn::can_transition_to`]; the store rejects illegal moves.
use chrono::Utc;
use ri_sdk::protocol::rpc::{TaskColumn, TaskRecord, TaskStep};
use sqlx::SqlitePool;

#[derive(Debug, thiserror::Error)]
pub enum TaskStoreError {
    #[error("task board database operation failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("task board JSON encoding failed: {0}")]
    Json(#[from] serde_json::Error),
    #[error("task not found: {0}")]
    NotFound(String),
    #[error("invalid column transition: {from:?} -> {to:?}")]
    InvalidTransition { from: TaskColumn, to: TaskColumn },
    #[error("invalid task: {0}")]
    Invalid(String),
}

/// Input for [`TaskStore::create`].
#[derive(Debug, Clone)]
pub struct NewTask {
    pub session_id: String,
    pub title: String,
    pub description: Option<String>,
    pub source_message: Option<String>,
    pub column: TaskColumn,
}

/// Field patch for [`TaskStore::update`]; `None` leaves the field unchanged.
#[derive(Debug, Clone, Default)]
pub struct TaskPatch {
    pub title: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    pub priority: Option<i32>,
    pub steps: Option<Vec<TaskStep>>,
}

#[derive(sqlx::FromRow)]
struct DbTaskRow {
    task_id: String,
    session_id: String,
    title: String,
    description: Option<String>,
    board_column: String,
    category: Option<String>,
    priority: i64,
    source_message: Option<String>,
    steps_json: Option<String>,
    created_at: String,
    updated_at: String,
}

impl DbTaskRow {
    fn into_record(self) -> TaskRecord {
        let steps = self
            .steps_json
            .and_then(|json| serde_json::from_str::<Vec<TaskStep>>(&json).ok())
            .unwrap_or_default();
        let column = serde_json::from_str::<TaskColumn>(&format!("\"{}\"", self.board_column))
            .unwrap_or(TaskColumn::Backlog);
        TaskRecord {
            task_id: self.task_id,
            session_id: self.session_id,
            title: self.title,
            description: self.description,
            column,
            category: self.category,
            priority: self.priority as i32,
            source_message: self.source_message,
            steps,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

fn column_to_wire(column: TaskColumn) -> &'static str {
    match column {
        TaskColumn::Backlog => "backlog",
        TaskColumn::Categorised => "categorised",
        TaskColumn::Queued => "queued",
        TaskColumn::InProgress => "in_progress",
        TaskColumn::Review => "review",
        TaskColumn::Done => "done",
        TaskColumn::Failed => "failed",
    }
}

fn now() -> String {
    Utc::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub struct TaskStore {
    pool: SqlitePool,
}

impl TaskStore {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Idempotent schema setup; call once at server startup.
    pub async fn ensure_schema(&self) -> Result<(), TaskStoreError> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS kanban_tasks (
                task_id       TEXT PRIMARY KEY,
                session_id    TEXT NOT NULL,
                title         TEXT NOT NULL,
                description   TEXT,
                board_column  TEXT NOT NULL DEFAULT 'backlog',
                category      TEXT,
                priority      INTEGER NOT NULL DEFAULT 0,
                source_message TEXT,
                steps_json    TEXT,
                created_at    TEXT NOT NULL,
                updated_at    TEXT NOT NULL
            )",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_kanban_tasks_session ON kanban_tasks(session_id)",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_kanban_tasks_column ON kanban_tasks(board_column)",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn create(&self, input: NewTask) -> Result<TaskRecord, TaskStoreError> {
        if input.session_id.trim().is_empty() {
            return Err(TaskStoreError::Invalid(
                "session_id must not be empty".to_string(),
            ));
        }
        if input.title.trim().is_empty() {
            return Err(TaskStoreError::Invalid(
                "title must not be empty".to_string(),
            ));
        }
        let task_id = uuid::Uuid::new_v4().to_string();
        let timestamp = now();
        let steps_json = serde_json::to_string(&Vec::<TaskStep>::new())?;
        sqlx::query(
            "INSERT INTO kanban_tasks
                (task_id, session_id, title, description, board_column, priority, source_message, steps_json, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, 0, ?, ?, ?, ?)",
        )
        .bind(&task_id)
        .bind(&input.session_id)
        .bind(&input.title)
        .bind(&input.description)
        .bind(column_to_wire(input.column))
        .bind(&input.source_message)
        .bind(steps_json)
        .bind(&timestamp)
        .bind(&timestamp)
        .execute(&self.pool)
        .await?;
        Ok(TaskRecord {
            task_id,
            session_id: input.session_id,
            title: input.title,
            description: input.description,
            column: input.column,
            category: None,
            priority: 0,
            source_message: input.source_message,
            steps: Vec::new(),
            created_at: timestamp.clone(),
            updated_at: timestamp,
        })
    }

    pub async fn get(&self, task_id: &str) -> Result<Option<TaskRecord>, TaskStoreError> {
        let row = sqlx::query_as::<_, DbTaskRow>(
            "SELECT task_id, session_id, title, description, board_column, category, priority,
                    source_message, steps_json, created_at, updated_at
             FROM kanban_tasks WHERE task_id = ?",
        )
        .bind(task_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(DbTaskRow::into_record))
    }

    /// Tasks ordered by priority (higher first), then creation time.
    pub async fn list(
        &self,
        session_id: Option<&str>,
        column: Option<TaskColumn>,
        limit: u32,
    ) -> Result<Vec<TaskRecord>, TaskStoreError> {
        let mut sql = String::from(
            "SELECT task_id, session_id, title, description, board_column, category, priority,
                    source_message, steps_json, created_at, updated_at
             FROM kanban_tasks",
        );
        let mut conditions = Vec::new();
        if session_id.is_some() {
            conditions.push("session_id = ?");
        }
        if column.is_some() {
            conditions.push("board_column = ?");
        }
        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }
        sql.push_str(" ORDER BY priority DESC, created_at ASC, task_id ASC LIMIT ?");
        let mut query = sqlx::query_as::<_, DbTaskRow>(&sql);
        if let Some(session_id) = session_id {
            query = query.bind(session_id);
        }
        if let Some(column) = column {
            query = query.bind(column_to_wire(column));
        }
        let rows = query.bind(limit as i64).fetch_all(&self.pool).await?;
        Ok(rows.into_iter().map(DbTaskRow::into_record).collect())
    }

    pub async fn update(
        &self,
        task_id: &str,
        patch: TaskPatch,
    ) -> Result<TaskRecord, TaskStoreError> {
        let mut record = self
            .get(task_id)
            .await?
            .ok_or_else(|| TaskStoreError::NotFound(task_id.to_string()))?;
        if let Some(title) = patch.title {
            if title.trim().is_empty() {
                return Err(TaskStoreError::Invalid(
                    "title must not be empty".to_string(),
                ));
            }
            record.title = title;
        }
        if let Some(description) = patch.description {
            record.description = Some(description);
        }
        if let Some(category) = patch.category {
            record.category = Some(category);
        }
        if let Some(priority) = patch.priority {
            record.priority = priority;
        }
        if let Some(steps) = patch.steps {
            record.steps = steps;
        }
        let steps_json = serde_json::to_string(&record.steps)?;
        let timestamp = now();
        sqlx::query(
            "UPDATE kanban_tasks
                SET title = ?, description = ?, category = ?, priority = ?, steps_json = ?, updated_at = ?
              WHERE task_id = ?",
        )
        .bind(&record.title)
        .bind(&record.description)
        .bind(&record.category)
        .bind(record.priority as i64)
        .bind(steps_json)
        .bind(&timestamp)
        .bind(task_id)
        .execute(&self.pool)
        .await?;
        record.updated_at = timestamp;
        Ok(record)
    }

    /// Move a task to a new column, rejecting illegal transitions.
    pub async fn transition(
        &self,
        task_id: &str,
        to: TaskColumn,
    ) -> Result<TaskRecord, TaskStoreError> {
        let mut record = self
            .get(task_id)
            .await?
            .ok_or_else(|| TaskStoreError::NotFound(task_id.to_string()))?;
        if !record.column.can_transition_to(to) {
            return Err(TaskStoreError::InvalidTransition {
                from: record.column,
                to,
            });
        }
        let timestamp = now();
        sqlx::query("UPDATE kanban_tasks SET board_column = ?, updated_at = ? WHERE task_id = ?")
            .bind(column_to_wire(to))
            .bind(&timestamp)
            .bind(task_id)
            .execute(&self.pool)
            .await?;
        record.column = to;
        record.updated_at = timestamp;
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    async fn test_store() -> TaskStore {
        let opts = SqliteConnectOptions::new()
            .filename(":memory:")
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        let store = TaskStore::new(pool);
        store.ensure_schema().await.unwrap();
        store
    }

    fn new_task(title: &str) -> NewTask {
        NewTask {
            session_id: "session-1".to_string(),
            title: title.to_string(),
            description: None,
            source_message: Some("<msg-1@example.com>".to_string()),
            column: TaskColumn::Backlog,
        }
    }

    #[tokio::test]
    async fn create_stores_a_backlog_task_with_provenance() {
        let store = test_store().await;
        let task = store.create(new_task("ship the board")).await.unwrap();
        assert_eq!(task.column, TaskColumn::Backlog);
        assert_eq!(task.title, "ship the board");
        assert_eq!(task.session_id, "session-1");
        assert_eq!(task.source_message.as_deref(), Some("<msg-1@example.com>"),);
        assert!(!task.task_id.is_empty());
        assert_eq!(task.created_at, task.updated_at);

        let fetched = store.get(&task.task_id).await.unwrap().unwrap();
        assert_eq!(fetched, task);
    }

    #[tokio::test]
    async fn create_rejects_empty_identity_fields() {
        let store = test_store().await;
        let mut bad = new_task("");
        assert!(matches!(
            store.create(bad.clone()).await,
            Err(TaskStoreError::Invalid(_))
        ));
        bad.session_id = "  ".to_string();
        assert!(matches!(
            store.create(bad).await,
            Err(TaskStoreError::Invalid(_))
        ));
    }

    #[tokio::test]
    async fn list_filters_by_session_column_and_limit() {
        let store = test_store().await;
        let first = store.create(new_task("first")).await.unwrap();
        let second = store.create(new_task("second")).await.unwrap();
        store
            .transition(&first.task_id, TaskColumn::Categorised)
            .await
            .unwrap();
        store
            .create(NewTask {
                session_id: "session-2".to_string(),
                ..new_task("other session")
            })
            .await
            .unwrap();

        let all = store.list(None, None, 100).await.unwrap();
        assert_eq!(all.len(), 3);

        // Priority orders the board; ties fall back to creation order.
        store
            .update(
                &first.task_id,
                TaskPatch {
                    priority: Some(5),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let ordered = store.list(None, None, 100).await.unwrap();
        assert_eq!(ordered[0].task_id, first.task_id);

        let categorised = store
            .list(None, Some(TaskColumn::Categorised), 100)
            .await
            .unwrap();
        assert_eq!(categorised.len(), 1);
        assert_eq!(categorised[0].task_id, first.task_id);

        let mine = store.list(Some("session-1"), None, 100).await.unwrap();
        assert_eq!(mine.len(), 2);

        let limited = store.list(None, None, 1).await.unwrap();
        assert_eq!(limited.len(), 1);
        assert!(limited[0].task_id == first.task_id || limited[0].task_id == second.task_id);
    }

    #[tokio::test]
    async fn update_patches_only_given_fields() {
        let store = test_store().await;
        let task = store.create(new_task("original")).await.unwrap();
        let updated = store
            .update(
                &task.task_id,
                TaskPatch {
                    title: Some("renamed".to_string()),
                    priority: Some(7),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.title, "renamed");
        assert_eq!(updated.priority, 7);
        assert_eq!(updated.column, TaskColumn::Backlog);
        assert_eq!(updated.source_message, task.source_message);
        assert!(updated.updated_at >= task.updated_at);

        let empty_patch = store
            .update(&task.task_id, TaskPatch::default())
            .await
            .unwrap();
        assert_eq!(empty_patch.title, "renamed");

        assert!(matches!(
            store
                .update(
                    &task.task_id,
                    TaskPatch {
                        title: Some("".to_string()),
                        ..Default::default()
                    }
                )
                .await,
            Err(TaskStoreError::Invalid(_))
        ));
        assert!(matches!(
            store.update("missing", TaskPatch::default()).await,
            Err(TaskStoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn update_can_replace_steps() {
        let store = test_store().await;
        let task = store.create(new_task("decomposed")).await.unwrap();
        let steps = vec![
            TaskStep {
                id: "s1".to_string(),
                title: "step one".to_string(),
                done: false,
            },
            TaskStep {
                id: "s2".to_string(),
                title: "step two".to_string(),
                done: true,
            },
        ];
        let updated = store
            .update(
                &task.task_id,
                TaskPatch {
                    steps: Some(steps.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.steps, steps);
        let fetched = store.get(&task.task_id).await.unwrap().unwrap();
        assert_eq!(fetched.steps, steps);
    }

    #[tokio::test]
    async fn transition_walks_the_happy_path() {
        let store = test_store().await;
        let task = store.create(new_task("walk")).await.unwrap();
        for column in [
            TaskColumn::Categorised,
            TaskColumn::Queued,
            TaskColumn::InProgress,
            TaskColumn::Review,
            TaskColumn::Done,
        ] {
            let moved = store.transition(&task.task_id, column).await.unwrap();
            assert_eq!(moved.column, column);
        }
    }

    #[tokio::test]
    async fn transition_rejects_illegal_moves_and_missing_tasks() {
        let store = test_store().await;
        let task = store.create(new_task("illegal")).await.unwrap();
        let error = store
            .transition(&task.task_id, TaskColumn::Done)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            TaskStoreError::InvalidTransition {
                from: TaskColumn::Backlog,
                to: TaskColumn::Done
            }
        ));
        assert!(matches!(
            store.transition("missing", TaskColumn::Done).await,
            Err(TaskStoreError::NotFound(_))
        ));
        // Self transitions are illegal (backlog -> backlog).
        assert!(matches!(
            store.transition(&task.task_id, TaskColumn::Backlog).await,
            Err(TaskStoreError::InvalidTransition { .. })
        ));
    }

    #[tokio::test]
    async fn failed_tasks_can_be_retried_back_into_the_pipeline() {
        let store = test_store().await;
        let task = store.create(new_task("retry")).await.unwrap();
        store
            .transition(&task.task_id, TaskColumn::Queued)
            .await
            .unwrap_err();
        store
            .transition(&task.task_id, TaskColumn::Failed)
            .await
            .unwrap();
        let retried = store
            .transition(&task.task_id, TaskColumn::Queued)
            .await
            .unwrap();
        assert_eq!(retried.column, TaskColumn::Queued);
    }
}
