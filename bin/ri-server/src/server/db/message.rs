use async_trait::async_trait;
use sqlx::prelude::FromRow;

use crate::server::db::Database;

impl Database {
    /// Insert or replace a message row for a session.
    pub async fn append_message(
        &self,
        session_id: &str,
        _entry_index: i64,
        msg: &MessageRow,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO messages
             (session_id, entry_id, parent_id, entry_type, role, content,
              tool_calls, tool_call_id, reasoning, tool_presentation, tool_success,
              label, thinking_level, provider, model_id, agent_id,
              summary, branch_session_id, message_count, name, entry_index)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(session_id, entry_id) DO UPDATE SET
              parent_id = excluded.parent_id,
              entry_type = excluded.entry_type,
              role = excluded.role,
              content = excluded.content,
              tool_calls = excluded.tool_calls,
              tool_call_id = excluded.tool_call_id,
              reasoning = excluded.reasoning,
              tool_presentation = excluded.tool_presentation,
              tool_success = excluded.tool_success,
              label = excluded.label,
              thinking_level = excluded.thinking_level,
              provider = excluded.provider,
              model_id = excluded.model_id,
              agent_id = excluded.agent_id,
              summary = excluded.summary,
              branch_session_id = excluded.branch_session_id,
              message_count = excluded.message_count,
              name = excluded.name,
              entry_index = excluded.entry_index",
        )
        .bind(session_id)
        .bind(&msg.entry_id)
        .bind(&msg.parent_id)
        .bind(msg.entry_type)
        .bind(msg.role)
        .bind(&msg.content)
        .bind(&msg.tool_calls_json)
        .bind(&msg.tool_call_id)
        .bind(&msg.reasoning)
        .bind(&msg.tool_presentation_json)
        .bind(msg.tool_success)
        .bind(&msg.label)
        .bind(&msg.thinking_level)
        .bind(&msg.provider)
        .bind(&msg.model_id)
        .bind(&msg.agent_id)
        .bind(&msg.summary)
        .bind(&msg.branch_session_id)
        .bind(msg.message_count)
        .bind(&msg.name)
        .bind(msg.entry_index)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[async_trait]
pub trait MessageRepository {
    async fn get_messages(&self, session_id: &str) -> Result<Vec<MessageRow>, sqlx::Error>;

    async fn get_message_count(&self, session_id: &str) -> Result<i64, sqlx::Error>;

    async fn build_session_context(
        &self,
        session_id: &str,
    ) -> Result<Vec<SessionMessage>, sqlx::Error>;
}

#[derive(Debug, Clone, FromRow)]
pub struct MessageRow {
    #[allow(dead_code)]
    pub entry_id: String,
    pub parent_id: String,
    #[sqlx(rename = "entry_type")]
    pub entry_type: ri_sdk::message::EntryKind,
    pub role: ri_sdk::message::MessageRole,
    pub content: String,
    #[sqlx(rename = "tool_calls")]
    pub tool_calls_json: Option<String>,
    pub tool_call_id: Option<String>,
    pub reasoning: Option<String>,
    #[sqlx(rename = "tool_presentation")]
    pub tool_presentation_json: Option<String>,
    pub tool_success: Option<bool>,
    pub label: Option<String>,
    pub thinking_level: Option<String>,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    pub agent_id: Option<String>,
    pub summary: Option<String>,
    pub branch_session_id: Option<String>,
    pub message_count: Option<i64>,
    pub name: Option<String>,
    #[allow(dead_code)]
    pub entry_index: i64,
}

#[async_trait]
impl MessageRepository for Database {
    async fn get_messages(&self, session_id: &str) -> Result<Vec<MessageRow>, sqlx::Error> {
        sqlx::query_as::<_, MessageRow>(
            "SELECT entry_id, parent_id, entry_type, role, content, tool_calls, tool_call_id,
                    reasoning, tool_presentation, tool_success,
                    label, thinking_level, provider, model_id, agent_id,
                    summary, branch_session_id, message_count, name, entry_index
             FROM messages WHERE session_id = ? ORDER BY entry_index",
        )
        .bind(session_id)
        .fetch_all(&self.read_pool)
        .await
    }

    async fn get_message_count(&self, session_id: &str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE session_id = ?")
            .bind(session_id)
            .fetch_one(&self.read_pool)
            .await
    }

    /// Build a session context (messages) from the DB — returns only the current branch.
    async fn build_session_context(
        &self,
        session_id: &str,
    ) -> Result<Vec<SessionMessage>, sqlx::Error> {
        let rows: Vec<SessionMessageRow> = sqlx::query_as::<_, SessionMessageRow>(
            "SELECT role, content, tool_calls, tool_call_id, reasoning, tool_presentation, entry_id, created_at, content_blocks
             FROM messages WHERE session_id = ? AND entry_type = 'message' ORDER BY entry_index",
        )
        .bind(session_id)
        .fetch_all(&self.read_pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| SessionMessage {
                role: r.role,
                content: r.content,
                entry_id: r.entry_id,
                tool_calls: r.tool_calls.and_then(|s| serde_json::from_str(&s).ok()),
                tool_call_id: r.tool_call_id,
                reasoning: r.reasoning,
                tool_presentation: r
                    .tool_presentation
                    .and_then(|s| serde_json::from_str(&s).ok()),
                created_at: Some(r.created_at),
                content_blocks: r.content_blocks.and_then(|s| serde_json::from_str(&s).ok()),
            })
            .collect())
    }
}

/// Raw row from messages table for building session context.
/// JSON columns are stored as strings; deserialized in conversion.
#[derive(Debug, Clone, FromRow)]
struct SessionMessageRow {
    role: ri_sdk::message::MessageRole,
    content: String,
    #[sqlx(rename = "tool_calls")]
    tool_calls: Option<String>,
    tool_call_id: Option<String>,
    reasoning: Option<String>,
    #[sqlx(rename = "tool_presentation")]
    tool_presentation: Option<String>,
    entry_id: Option<String>,
    created_at: String,
    #[sqlx(rename = "content_blocks")]
    content_blocks: Option<String>,
}

/// Returned by build_session_context() — a single chat message for history replay.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionMessage {
    pub role: ri_sdk::message::MessageRole,
    pub content: String,
    pub entry_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ri_sdk::protocol::ToolCallInfo>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_presentation: Option<ri_sdk::tool::ToolPresentation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// JSON-encoded content blocks (multimodal vision messages). The frontend
    /// parses this to render inline images on history replay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_blocks: Option<Vec<ri_sdk::content::ContentBlock>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::session::SessionRepository;
    use tempfile::TempDir;

    async fn test_db() -> (Database, TempDir) {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("test.db");
        let db = Database::open(&db_path).await.unwrap();
        (db, dir)
    }

    fn test_msg(
        entry_id: &str,
        parent_id: &str,
        role: ri_sdk::message::MessageRole,
        content: &str,
        entry_index: i64,
    ) -> MessageRow {
        MessageRow {
            entry_id: entry_id.into(),
            parent_id: parent_id.into(),
            entry_type: ri_sdk::message::EntryKind::Message,
            role,
            content: content.into(),
            tool_calls_json: None,
            tool_call_id: None,
            reasoning: None,
            tool_presentation_json: None,
            tool_success: None,
            label: None,
            thinking_level: None,
            provider: None,
            model_id: None,
            agent_id: None,
            summary: None,
            branch_session_id: None,
            message_count: None,
            name: None,
            entry_index,
        }
    }

    #[tokio::test]
    async fn test_session_messages() {
        let (db, _dir) = test_db().await;
        db.upsert_session("s1", "Hello").await.unwrap();
        let msg = test_msg("e1", "s1", ri_sdk::message::MessageRole::User, "hi", 0);
        db.append_message("s1", 0, &msg).await.unwrap();
        let msgs = db.build_session_context("s1").await.unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].role, ri_sdk::message::MessageRole::User);
    }

    /// Legacy rows for entries without a conversational role stored the old
    /// column default (`role = ''`). Decoding a row as `MessageRole` used to
    /// fail the whole history load, so `Database::open` repairs them first.
    #[tokio::test]
    async fn legacy_empty_roles_are_repaired_on_open() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("test.db");
        let db = Database::open(&path).await.unwrap();
        db.upsert_session("s-legacy", "Legacy").await.unwrap();
        for (entry_index, entry_id, entry_type, role) in [
            (0, "e1", "message", "user"),
            (1, "e2", "model_change", ""),
            (2, "e3", "thinking_level_change", ""),
            (3, "e4", "message", "assistant"),
            (4, "e5", "message", "tool"),
            (5, "e6", "message", "system"),
            (6, "e7", "message", "developer"),
            (7, "e8", "message", "not-a-role"),
        ] {
            sqlx::query(
                "INSERT INTO messages
                 (session_id, entry_id, entry_type, role, content, entry_index)
                 VALUES ('s-legacy', ?, ?, ?, '', ?)",
            )
            .bind(entry_id)
            .bind(entry_type)
            .bind(role)
            .bind(entry_index)
            .execute(db.pool())
            .await
            .unwrap();
        }
        db.pool().close().await;
        drop(db);

        let db = Database::open(&path).await.unwrap();
        let rows = db.get_messages("s-legacy").await.unwrap();
        use ri_sdk::message::MessageRole;
        assert_eq!(
            rows.iter().map(|row| row.role).collect::<Vec<_>>(),
            vec![
                MessageRole::User,
                MessageRole::User,
                MessageRole::User,
                MessageRole::Assistant,
                MessageRole::Tool,
                MessageRole::System,
                MessageRole::Developer,
                MessageRole::User,
            ]
        );
        // Both the history reader and provider context must remain readable.
        let context = db.build_session_context("s-legacy").await.unwrap();
        assert_eq!(context.len(), 6);
        assert_eq!(context[1].role, MessageRole::Assistant);
        assert_eq!(context[2].role, MessageRole::Tool);
    }

    #[tokio::test]
    async fn test_message_replace_on_same_index() {
        let (db, _dir) = test_db().await;
        db.upsert_session("s-rep", "").await.unwrap();
        let msg1 = test_msg("e1", "s-rep", ri_sdk::message::MessageRole::User, "v1", 0);
        db.append_message("s-rep", 0, &msg1).await.unwrap();
        let msg2 = test_msg("e1", "s-rep", ri_sdk::message::MessageRole::User, "v2", 0);
        db.append_message("s-rep", 0, &msg2).await.unwrap();
        let ctx = db.build_session_context("s-rep").await.unwrap();
        assert_eq!(ctx.len(), 1);
        assert_eq!(ctx[0].content, "v2");
    }

    #[tokio::test]
    async fn test_session_context_with_tool_calls() {
        let (db, _dir) = test_db().await;
        db.upsert_session("s-tool", "").await.unwrap();
        let msg = MessageRow {
            entry_id: "e1".into(),
            parent_id: "s-tool".into(),
            entry_type: ri_sdk::message::EntryKind::Message,
            role: ri_sdk::message::MessageRole::Assistant,
            content: "Let me check".into(),
            tool_calls_json: Some(r#"[{"id":"c1","name":"bash","arguments":"{}"}]"#.into()),
            tool_call_id: None,
            reasoning: Some("thinking...".into()),
            tool_presentation_json: None,
            tool_success: None,
            label: None,
            thinking_level: None,
            provider: None,
            model_id: None,
            agent_id: None,
            summary: None,
            branch_session_id: None,
            message_count: None,
            name: None,
            entry_index: 0,
        };
        db.append_message("s-tool", 0, &msg).await.unwrap();
        let ctx = db.build_session_context("s-tool").await.unwrap();
        assert_eq!(ctx.len(), 1);
        assert_eq!(ctx[0].role, ri_sdk::message::MessageRole::Assistant);
        assert_eq!(ctx[0].reasoning.as_deref().unwrap_or(""), "thinking...");
        assert!(ctx[0].tool_calls.is_some());
    }

    #[tokio::test]
    async fn test_cascade_delete_removes_messages() {
        let (db, _dir) = test_db().await;
        db.upsert_session("s-cascade", "").await.unwrap();
        let msg = test_msg(
            "e1",
            "s-cascade",
            ri_sdk::message::MessageRole::User,
            "data",
            0,
        );
        db.append_message("s-cascade", 0, &msg).await.unwrap();
        assert!(!db
            .build_session_context("s-cascade")
            .await
            .unwrap()
            .is_empty());
        db.delete_session("s-cascade").await.unwrap();
        assert!(db
            .build_session_context("s-cascade")
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn test_verify_session_roundtrip() {
        let (db, _dir) = test_db().await;
        let sid = "s-roundtrip";

        db.ensure_session(sid).await;
        assert!(db.session_exists(sid).await);

        for i in 0..3 {
            let msg = test_msg(
                &format!("e{}", i),
                sid,
                if i == 0 {
                    ri_sdk::message::MessageRole::User
                } else {
                    ri_sdk::message::MessageRole::Assistant
                },
                &format!("msg{}", i),
                i,
            );
            db.append_message(sid, i, &msg).await.unwrap();
        }

        let ctx = db.build_session_context(sid).await.unwrap();
        assert_eq!(ctx.len(), 3);

        let list = db.list_sessions().await.unwrap();
        assert!(!list.is_empty());

        db.delete_session(sid).await.unwrap();
        assert!(!db.session_exists(sid).await);
        assert!(db.build_session_context(sid).await.unwrap().is_empty());
    }
}
