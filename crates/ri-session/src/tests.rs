use super::*;

#[test]
fn test_chat_message_wrapper() {
    let user_msg = ChatMessageWrapper::user("Hello");
    assert_eq!(user_msg.role, ri_sdk::message::MessageRole::User);
    assert_eq!(user_msg.content, Some("Hello".to_string()));

    let assistant_msg = ChatMessageWrapper::assistant("Hi there");
    assert_eq!(assistant_msg.role, ri_sdk::message::MessageRole::Assistant);
    assert_eq!(assistant_msg.content, Some("Hi there".to_string()));

    let tool_msg = ChatMessageWrapper::tool("call_123", "Result");
    assert_eq!(tool_msg.role, ri_sdk::message::MessageRole::Tool);
    assert_eq!(tool_msg.tool_call_id, Some("call_123".to_string()));
}

#[tokio::test]
async fn append_failure_does_not_publish_or_advance_leaf() {
    let pool = test_pool().await;
    let session = SessionManager::create(pool.clone(), Path::new("/test"), Some("s"), None);
    sqlx::query("INSERT INTO sessions (id) VALUES ('s')")
        .execute(&*pool)
        .await
        .unwrap();
    session
        .append_message(ChatMessageWrapper::user("durable"))
        .await
        .unwrap();
    let before = session.leaf_id.read().await.clone();
    sqlx::query("CREATE TRIGGER fail_update BEFORE UPDATE ON sessions BEGIN SELECT RAISE(ABORT, 'injected update failure'); END")
        .execute(&*pool).await.unwrap();
    assert!(session
        .append_message(ChatMessageWrapper::user("not durable"))
        .await
        .is_err());
    assert_eq!(*session.leaf_id.read().await, before);
    assert_eq!(session.entry_count().await, 1);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM messages")
        .fetch_one(&*pool)
        .await
        .unwrap();
    assert_eq!(
        count, 1,
        "failed metadata update rolls back the entry insert"
    );
    sqlx::query("DROP TRIGGER fail_update")
        .execute(&*pool)
        .await
        .unwrap();
    sqlx::query("CREATE TRIGGER fail_insert BEFORE INSERT ON messages BEGIN SELECT RAISE(ABORT, 'injected insert failure'); END")
        .execute(&*pool).await.unwrap();
    assert!(session
        .append_model_change("provider", "model")
        .await
        .is_err());
    assert!(session.get_model().await.is_none());
    assert_eq!(session.entry_count().await, 1);
}

#[tokio::test]
async fn concurrent_appends_form_one_durable_ordered_branch() {
    let pool = test_pool().await;
    let session = Arc::new(SessionManager::create(
        pool.clone(),
        Path::new("/test"),
        Some("s"),
        None,
    ));
    sqlx::query("INSERT INTO sessions (id) VALUES ('s')")
        .execute(&*pool)
        .await
        .unwrap();
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..20 {
        let session = session.clone();
        tasks.spawn(async move {
            session
                .append_message(ChatMessageWrapper::user(format!("message {i}")))
                .await
        });
    }
    while let Some(result) = tasks.join_next().await {
        result.unwrap().unwrap();
    }
    assert_eq!(session.get_branch().await.len(), 20);
    let reopened = SessionManager::create(pool, Path::new("/test"), Some("s"), None);
    reopened.load_from_db().await.unwrap();
    assert_eq!(reopened.get_branch().await.len(), 20);
    let ids: Vec<_> = session
        .get_branch()
        .await
        .iter()
        .map(|entry| entry.id().to_owned())
        .collect();
    let restored: Vec<_> = reopened
        .get_branch()
        .await
        .iter()
        .map(|entry| entry.id().to_owned())
        .collect();
    assert_eq!(ids, restored);
}

#[tokio::test]
async fn test_append_and_get_branch() {
    let pool = test_pool().await;
    let session = SessionManager::create(pool, Path::new("/test/cwd"), None, None);
    sqlx::query("INSERT INTO sessions (id) VALUES (?)")
        .bind(session.get_session_id())
        .execute(session.db_pool())
        .await
        .unwrap();
    session
        .append_message(ChatMessageWrapper::user("First message"))
        .await
        .unwrap();
    session
        .append_message(ChatMessageWrapper::assistant("Response"))
        .await
        .unwrap();
    session
        .append_message(ChatMessageWrapper::user("Second message"))
        .await
        .unwrap();

    let branch = session.get_branch().await;
    assert_eq!(branch.len(), 3);
    assert!(
        matches!(&branch[0], SessionEntry::Message(m) if m.message().role == ri_sdk::message::MessageRole::User)
    );
    assert!(
        matches!(&branch[1], SessionEntry::Message(m) if m.message().role == ri_sdk::message::MessageRole::Assistant)
    );
    assert!(
        matches!(&branch[2], SessionEntry::Message(m) if m.message().role == ri_sdk::message::MessageRole::User)
    );
}

#[tokio::test]
async fn test_model_change() {
    let pool = test_pool().await;
    let session = SessionManager::create(pool, Path::new("/test/cwd"), None, None);
    sqlx::query("INSERT INTO sessions (id) VALUES (?)")
        .bind(session.get_session_id())
        .execute(session.db_pool())
        .await
        .unwrap();
    session
        .append_model_change("anthropic", "claude-3")
        .await
        .unwrap();
    let model = session.get_model().await;
    assert!(model.is_some());
    assert_eq!(model.unwrap().model_id, "claude-3");
}

#[tokio::test]
async fn reopening_restores_model_and_thinking_from_the_active_branch() {
    let pool = test_pool().await;
    let session = SessionManager::create(pool.clone(), Path::new("/test/cwd"), None, None);
    sqlx::query("INSERT INTO sessions (id) VALUES (?)")
        .bind(session.get_session_id())
        .execute(&*pool)
        .await
        .unwrap();
    session
        .append_model_change("chosen-provider", "chosen-model")
        .await
        .unwrap();
    session
        .append_thinking_level_change("medium")
        .await
        .unwrap();
    let anchor = session
        .append_message(ChatMessageWrapper::user("Branch here"))
        .await
        .unwrap();
    session
        .append_model_change("other-provider", "other-model")
        .await
        .unwrap();
    session.append_thinking_level_change("low").await.unwrap();
    session.branch(&anchor).await.unwrap();
    session
        .append_message(ChatMessageWrapper::user("Active branch"))
        .await
        .unwrap();

    let reopened = SessionManager::create(
        pool,
        Path::new("/test/cwd"),
        Some(session.get_session_id()),
        None,
    );
    reopened.load_from_db().await.unwrap();
    let model = reopened.get_model().await.unwrap();
    assert_eq!(model.provider, "chosen-provider");
    assert_eq!(model.model_id, "chosen-model");
    assert_eq!(reopened.get_thinking_level().await, "medium");
}

#[tokio::test]
async fn test_branch() {
    let pool = test_pool().await;
    let session = SessionManager::create(pool, Path::new("/test/cwd"), None, None);
    sqlx::query("INSERT INTO sessions (id) VALUES (?)")
        .bind(session.get_session_id())
        .execute(session.db_pool())
        .await
        .unwrap();
    session
        .append_message(ChatMessageWrapper::user("Message 1"))
        .await
        .unwrap();
    let msg2 = session
        .append_message(ChatMessageWrapper::assistant("Response"))
        .await
        .unwrap();
    session
        .append_message(ChatMessageWrapper::user("Message 2"))
        .await
        .unwrap();

    session.branch(&msg2).await.unwrap();
    session
        .append_message(ChatMessageWrapper::user("Branch message"))
        .await
        .unwrap();

    let branch = session.get_branch().await;
    assert_eq!(branch.len(), 3);
}

#[tokio::test]
async fn legacy_empty_role_rows_do_not_break_history_loading() {
    let pool = test_pool().await;
    sqlx::query("INSERT INTO sessions (id) VALUES ('s-legacy')")
        .execute(&*pool)
        .await
        .unwrap();
    for (index, entry_id, parent_id, entry_type, role) in [
        (0, "e1", "s-legacy", "message", "user"),
        (1, "e2", "e1", "model_change", ""),
        (2, "e3", "e2", "message", "assistant"),
        (3, "e4", "e3", "thinking_level_change", ""),
        (4, "e5", "e4", "message", "not-a-role"),
    ] {
        sqlx::query(
            "INSERT INTO messages
             (session_id, entry_id, parent_id, entry_type, role, content, entry_index)
             VALUES ('s-legacy', ?, ?, ?, ?, '', ?)",
        )
        .bind(entry_id)
        .bind(parent_id)
        .bind(entry_type)
        .bind(role)
        .bind(index)
        .execute(&*pool)
        .await
        .unwrap();
    }

    let session = SessionManager::create(pool, Path::new("/test/cwd"), Some("s-legacy"), None);
    session
        .load_from_db()
        .await
        .expect("legacy empty roles must not fail history loading");

    let branch = session.get_branch().await;
    assert_eq!(branch.len(), 5);
    let roles: Vec<_> = branch
        .iter()
        .filter_map(|entry| match entry {
            SessionEntry::Message(message) => Some(message.message().role),
            _ => None,
        })
        .collect();
    assert_eq!(
        roles,
        vec![
            ri_sdk::message::MessageRole::User,
            ri_sdk::message::MessageRole::Assistant,
            ri_sdk::message::MessageRole::User,
        ]
    );
}

#[tokio::test]
async fn compaction_summarizes_the_past_and_keeps_the_tail() {
    let pool = test_pool().await;
    sqlx::query("INSERT INTO sessions (id) VALUES ('s')")
        .execute(&*pool)
        .await
        .unwrap();
    let session = SessionManager::create(pool.clone(), Path::new("/test"), Some("s"), None);
    session
        .append_message(ChatMessageWrapper::user("first step"))
        .await
        .unwrap();
    session
        .append_message(ChatMessageWrapper::assistant("did the first step"))
        .await
        .unwrap();
    let boundary = session.current_leaf_id().await.expect("leaf");

    session
        .append_compaction("step one shipped", boundary.clone(), 1234)
        .await
        .unwrap();

    let context = session.build_model_context().await;
    let summary = context.summary.expect("summary");
    assert_eq!(summary.text, "step one shipped");
    assert_eq!(summary.tokens_before, 1234);
    assert!(context.messages.is_empty());

    session
        .append_message(ChatMessageWrapper::user("second step"))
        .await
        .unwrap();
    let context = session.build_model_context().await;
    assert_eq!(
        context
            .messages
            .iter()
            .map(|m| m.content.clone().unwrap_or_default())
            .collect::<Vec<_>>(),
        vec!["second step".to_string()],
    );

    assert_eq!(session.build_session_context().await.messages.len(), 3);

    let reopened = SessionManager::create(pool, Path::new("/test"), Some("s"), None);
    reopened.load_from_db().await.unwrap();
    let restored = reopened.build_model_context().await;
    assert_eq!(restored.summary.expect("summary").text, "step one shipped");
    assert_eq!(restored.messages.len(), 1);
}

#[tokio::test]
async fn the_newest_compaction_wins() {
    let pool = test_pool().await;
    sqlx::query("INSERT INTO sessions (id) VALUES ('s')")
        .execute(&*pool)
        .await
        .unwrap();
    let session = SessionManager::create(pool, Path::new("/test"), Some("s"), None);
    let first = session
        .append_message(ChatMessageWrapper::user("one"))
        .await
        .unwrap();
    session
        .append_compaction("summary one", first, 10)
        .await
        .unwrap();
    session
        .append_message(ChatMessageWrapper::user("two"))
        .await
        .unwrap();
    let second = session.current_leaf_id().await.expect("leaf");
    session
        .append_compaction("summary two", second, 20)
        .await
        .unwrap();
    session
        .append_message(ChatMessageWrapper::user("three"))
        .await
        .unwrap();

    let context = session.build_model_context().await;
    assert_eq!(context.summary.expect("summary").text, "summary two");
    assert_eq!(context.messages.len(), 1);
    assert_eq!(context.messages[0].content.as_deref(), Some("three"));
}

#[tokio::test]
async fn test_build_session_context_empty() {
    let pool = test_pool().await;
    let session = SessionManager::create(pool, Path::new("/test/cwd"), None, None);
    sqlx::query("INSERT INTO sessions (id) VALUES (?)")
        .bind(session.get_session_id())
        .execute(session.db_pool())
        .await
        .unwrap();
    let context = session.build_session_context().await;
    assert_eq!(context.messages.len(), 0);
}

async fn test_pool() -> Arc<sqlx::SqlitePool> {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    let opts = SqliteConnectOptions::new()
        .filename(":memory:")
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS sessions (
            id TEXT PRIMARY KEY, profile_id TEXT NOT NULL DEFAULT '',
            title TEXT NOT NULL DEFAULT '', is_pinned INTEGER NOT NULL DEFAULT 0,
            panel_state TEXT NOT NULL DEFAULT '{}',
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        )",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            entry_id TEXT NOT NULL,
            parent_id TEXT NOT NULL DEFAULT '',
            entry_type TEXT NOT NULL DEFAULT 'message',
            role TEXT NOT NULL DEFAULT 'user',
            content TEXT NOT NULL DEFAULT '',
            tool_calls TEXT,
            tool_call_id TEXT,
            reasoning TEXT,
            tool_presentation TEXT,
            tool_success INTEGER,
            content_blocks TEXT,
            label TEXT,
            thinking_level TEXT,
            provider TEXT,
            model_id TEXT,
            agent_id TEXT,
            summary TEXT,
            branch_session_id TEXT,
            message_count INTEGER,
            name TEXT,
            entry_index INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            UNIQUE(session_id, entry_id)
        )",
    )
    .execute(&pool)
    .await
    .unwrap();
    Arc::new(pool)
}

#[tokio::test]
async fn test_create_fork_copies_entries_correctly() {
    let pool = test_pool().await;
    let session = SessionManager::create(pool, Path::new("/test/cwd"), None, None);
    sqlx::query("INSERT INTO sessions (id) VALUES (?)")
        .bind(session.get_session_id())
        .execute(session.db_pool())
        .await
        .unwrap();

    session
        .append_message(ChatMessageWrapper::user("First"))
        .await
        .unwrap();
    let mid = session
        .append_message(ChatMessageWrapper::assistant("Response"))
        .await
        .unwrap();
    session
        .append_message(ChatMessageWrapper::user("Second"))
        .await
        .unwrap();

    let orig_branch_len = session.get_branch().await.len();
    assert_eq!(orig_branch_len, 3);

    session.branch(&mid).await.unwrap();
    let forked = session.create_fork(&mid).await.unwrap();

    assert_ne!(
        forked.get_session_id().to_string(),
        session.get_session_id().to_string()
    );

    let fork_branch = forked.get_branch().await;
    assert_eq!(fork_branch.len(), 2, "forked session should have 2 entries");

    assert_eq!(
        session.get_branch().await.len(),
        2,
        "original leaf moved to mid"
    );
}

#[tokio::test]
async fn test_create_fork_at_first_entry() {
    let pool = test_pool().await;
    let session = SessionManager::create(pool, Path::new("/test/cwd"), None, None);
    sqlx::query("INSERT INTO sessions (id) VALUES (?)")
        .bind(session.get_session_id())
        .execute(session.db_pool())
        .await
        .unwrap();

    let mid = session
        .append_message(ChatMessageWrapper::user("Only message"))
        .await
        .unwrap();
    session
        .append_message(ChatMessageWrapper::assistant("Extra"))
        .await
        .unwrap();

    session.branch(&mid).await.unwrap();
    let forked = session.create_fork(&mid).await.unwrap();

    assert_eq!(
        forked.get_branch().await.len(),
        1,
        "fork at entry 0 should have 1 entry"
    );
}

#[tokio::test]
async fn truncating_past_a_model_change_restores_the_earlier_model() {
    let pool = test_pool().await;
    let session = SessionManager::create(pool.clone(), Path::new("/test/cwd"), None, None);
    sqlx::query("INSERT INTO sessions (id) VALUES (?)")
        .bind(session.get_session_id())
        .execute(&*pool)
        .await
        .unwrap();
    session
        .append_model_change("first-provider", "first-model")
        .await
        .unwrap();
    let cutoff = session
        .append_message(ChatMessageWrapper::user("cut here"))
        .await
        .unwrap();
    let dropped = session
        .append_model_change("second-provider", "second-model")
        .await
        .unwrap();
    session.append_thinking_level_change("low").await.unwrap();

    assert_eq!(session.get_model().await.unwrap().model_id, "second-model");
    assert_eq!(session.get_thinking_level().await, "low");

    session.truncate_at(&cutoff).await.unwrap();

    let model = session
        .get_model()
        .await
        .expect("the surviving model change still names a provider");
    assert_eq!(model.provider, "first-provider");
    assert_eq!(model.model_id, "first-model");
    assert_eq!(session.get_thinking_level().await, DEFAULT_THINKING_LEVEL);
    assert!(
        session.get_entry(&dropped).await.is_none(),
        "a truncated entry stops being addressable"
    );
    assert!(
        session.branch(&dropped).await.is_err(),
        "branching to a truncated entry must not re-point the leaf at it"
    );
}

#[tokio::test]
async fn fork_replays_the_model_and_thinking_level_it_copies() {
    let pool = test_pool().await;
    let session = SessionManager::create(pool.clone(), Path::new("/test/cwd"), None, None);
    sqlx::query("INSERT INTO sessions (id) VALUES (?)")
        .bind(session.get_session_id())
        .execute(&*pool)
        .await
        .unwrap();
    session
        .append_model_change("first-provider", "first-model")
        .await
        .unwrap();
    session
        .append_thinking_level_change("medium")
        .await
        .unwrap();
    let cutoff = session
        .append_message(ChatMessageWrapper::user("fork here"))
        .await
        .unwrap();
    session
        .append_model_change("second-provider", "second-model")
        .await
        .unwrap();

    let forked = session.create_fork(&cutoff).await.unwrap();

    let model = forked
        .get_model()
        .await
        .expect("the copied entries name a provider");
    assert_eq!(model.provider, "first-provider");
    assert_eq!(model.model_id, "first-model");
    assert_eq!(forked.get_thinking_level().await, "medium");
}
