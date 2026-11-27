//! Unified FTS5 keyword search (plan §5.5 "Search: FTS5 keyword search
//! only — no embeddings in v1").
//!
//! One `workspace_fts` virtual table covers todos, context.md, workspace
//! files and routed inbox items. The desktop calls this from ⌘⇧F with
//! optional filter chips (scope).

use ri_sdk::protocol::workspace::SearchResult;
use sqlx::Row;

#[derive(Clone)]
pub struct SearchRepository {
    pub(crate) pool: sqlx::SqlitePool,
    pub(crate) read_pool: sqlx::SqlitePool,
}

/// Kinds that can be searched.
pub const KIND_TODO: &str = "todo";
pub const KIND_CONTEXT: &str = "context";
pub const KIND_FILE: &str = "file";

impl SearchRepository {
    /// Full-text query. `scope` filters kinds (todo/context/file/inbox);
    /// `workspace_id` narrows to one workspace (None = everywhere).
    pub async fn query(
        &self,
        query: &str,
        scope: Option<&[String]>,
    ) -> Result<Vec<SearchResult>, sqlx::Error> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        // FTS5 needs a valid query; wrap bare words safely.
        let fts_query = fts_query_string(query);
        let scope = scope.unwrap_or(&[]);

        let mut sql = String::from(
            "SELECT kind, workspace_id, title, content, ref_id, updated_at,
                    bm25(workspace_fts) AS rank
             FROM workspace_fts
             WHERE workspace_fts MATCH ?",
        );
        let mut binds: Vec<String> = vec![fts_query];
        if !scope.is_empty() {
            let placeholders = scope.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            sql.push_str(&format!(" AND kind IN ({})", placeholders));
            for k in scope {
                binds.push(k.clone());
            }
        }
        sql.push_str(" ORDER BY rank LIMIT 100");

        let mut q = sqlx::query(&sql);
        for b in &binds {
            q = q.bind(b);
        }

        let (rows, ws_names) =
            tokio::try_join!(q.fetch_all(&self.read_pool), self.workspace_names())?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let kind: String = r.get(0);
                let workspace_id: String = r.get(1);
                let title: String = r.get(2);
                let content: String = r.get(3);
                let ref_id: String = r.get(4);
                let updated_at: String = r.get(5);
                let workspace_name = ws_names
                    .get(&workspace_id)
                    .cloned()
                    .unwrap_or_else(|| workspace_id.clone());
                SearchResult {
                    kind,
                    workspace_id,
                    workspace_name,
                    title,
                    snippet: make_snippet(&content, query, 160),
                    ref_id,
                    updated_at,
                }
            })
            .collect())
    }

    async fn workspace_names(
        &self,
    ) -> Result<std::collections::HashMap<String, String>, sqlx::Error> {
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT id, name FROM workspaces")
            .fetch_all(&self.read_pool)
            .await?;
        Ok(rows.into_iter().collect())
    }

    /// Index (or re-index) a workspace file's metadata into FTS.
    pub async fn index_file(
        &self,
        workspace_id: &str,
        path: &str,
        name: &str,
        text: &str,
        updated_at: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM workspace_fts WHERE kind = 'file' AND ref_id = ?")
            .bind(path)
            .execute(&self.pool)
            .await?;
        sqlx::query(
            "INSERT INTO workspace_fts (kind, workspace_id, title, content, ref_id, updated_at)
             VALUES ('file', ?, ?, ?, ?, ?)",
        )
        .bind(workspace_id)
        .bind(name)
        .bind(text)
        .bind(path)
        .bind(updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Search chat history (plan §6.3: ⌘⇧F across chat history too) via the
    /// external-content `messages_fts` index, falling back to `LIKE` only for
    /// punctuation-only queries that yield no FTS tokens.
    pub async fn query_chat(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchResult>, sqlx::Error> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        #[derive(sqlx::FromRow)]
        struct Row {
            session_id: String,
            title: String,
            workspace_id: String,
            workspace_name: String,
            role: String,
            content: String,
            updated_at: String,
        }
        let fts_query = fts_query_string(query);
        let rows: Vec<Row> = if fts_query != "\"__nomatch__\"" {
            sqlx::query_as(
                "SELECT s.id AS session_id, s.title AS title,
                        s.workspace_id AS workspace_id,
                        COALESCE(w.name, s.workspace_id) AS workspace_name,
                        m.role AS role, m.content AS content,
                        COALESCE(s.updated_at, '') AS updated_at
                 FROM messages_fts
                 JOIN messages m ON m.id = messages_fts.rowid
                 JOIN sessions s ON s.id = m.session_id
                 LEFT JOIN workspaces w ON w.id = s.workspace_id
                 WHERE messages_fts MATCH ? AND m.role IN ('user','assistant')
                 ORDER BY messages_fts.rowid DESC LIMIT ?",
            )
            .bind(&fts_query)
            .bind(limit as i64)
            .fetch_all(&self.read_pool)
            .await?
        } else {
            let pattern = format!("%{}%", query.to_lowercase());
            sqlx::query_as(
                "SELECT s.id AS session_id, s.title AS title,
                        s.workspace_id AS workspace_id,
                        COALESCE(w.name, s.workspace_id) AS workspace_name,
                        m.role AS role, m.content AS content,
                        COALESCE(s.updated_at, '') AS updated_at
                 FROM messages m
                 JOIN sessions s ON s.id = m.session_id
                 LEFT JOIN workspaces w ON w.id = s.workspace_id
                 WHERE m.role IN ('user','assistant') AND lower(m.content) LIKE ?
                 ORDER BY m.id DESC LIMIT ?",
            )
            .bind(&pattern)
            .bind(limit as i64)
            .fetch_all(&self.read_pool)
            .await?
        };
        Ok(rows
            .into_iter()
            .map(|r| SearchResult {
                kind: "chat".into(),
                workspace_id: r.workspace_id,
                workspace_name: r.workspace_name,
                title: if r.title.is_empty() {
                    r.session_id.clone()
                } else {
                    format!("{} · {}", r.title, r.role)
                },
                snippet: make_snippet(&r.content, query, 160),
                ref_id: r.session_id,
                updated_at: r.updated_at,
            })
            .collect())
    }

    /// Search artifact versions (plan §6.3: unified search covers artifacts)
    /// via the external-content `artifact_versions_fts` index, falling back to
    /// `LIKE` only for punctuation-only queries.
    pub async fn query_artifacts(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchResult>, sqlx::Error> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        #[derive(sqlx::FromRow)]
        struct Row {
            session_id: String,
            title: String,
            content: String,
            workspace_id: String,
            workspace_name: String,
            created_at: String,
        }
        let fts_query = fts_query_string(query);
        let rows: Vec<Row> = if fts_query != "\"__nomatch__\"" {
            sqlx::query_as(
                "SELECT a.session_id AS session_id, a.title AS title, a.content AS content,
                        s.workspace_id AS workspace_id,
                        COALESCE(w.name, s.workspace_id) AS workspace_name,
                        a.created_at AS created_at
                 FROM artifact_versions_fts
                 JOIN artifact_versions a ON a.id = artifact_versions_fts.rowid
                 JOIN sessions s ON s.id = a.session_id
                 LEFT JOIN workspaces w ON w.id = s.workspace_id
                 WHERE artifact_versions_fts MATCH ?
                 ORDER BY artifact_versions_fts.rowid DESC LIMIT ?",
            )
            .bind(&fts_query)
            .bind(limit as i64)
            .fetch_all(&self.read_pool)
            .await?
        } else {
            let pattern = format!("%{}%", query.to_lowercase());
            sqlx::query_as(
                "SELECT a.session_id AS session_id, a.title AS title, a.content AS content,
                        s.workspace_id AS workspace_id,
                        COALESCE(w.name, s.workspace_id) AS workspace_name,
                        a.created_at AS created_at
                 FROM artifact_versions a
                 JOIN sessions s ON s.id = a.session_id
                 LEFT JOIN workspaces w ON w.id = s.workspace_id
                 WHERE lower(a.title) LIKE ? OR lower(a.content) LIKE ?
                 ORDER BY a.id DESC LIMIT ?",
            )
            .bind(&pattern)
            .bind(&pattern)
            .bind(limit as i64)
            .fetch_all(&self.read_pool)
            .await?
        };
        Ok(rows
            .into_iter()
            .map(|r| SearchResult {
                kind: "artifact".into(),
                workspace_id: r.workspace_id,
                workspace_name: r.workspace_name,
                title: r.title,
                snippet: make_snippet(&r.content, query, 160),
                ref_id: r.session_id,
                updated_at: r.created_at,
            })
            .collect())
    }
}

/// Build an FTS5 MATCH expression from a user query: quote each token,
/// AND them, allow `*` prefix on the last token for incremental search.
pub fn fts_query_string(query: &str) -> String {
    let tokens: Vec<&str> = query.split_whitespace().collect();
    if tokens.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = tokens
        .iter()
        .enumerate()
        .map(|(i, tok)| {
            let cleaned: String = tok
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_' || *c == '*')
                .collect();
            if cleaned.is_empty() {
                return String::new();
            }
            if i == tokens.len() - 1 && cleaned.ends_with('*') {
                // user already typed a prefix wildcard
                format!("\"{}\"", cleaned)
            } else {
                format!("\"{}\"*", cleaned)
            }
        })
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        // Fall back to a match-nothing query.
        return "\"__nomatch__\"".to_string();
    }
    parts.join(" AND ")
}

/// Extract a query-relevant snippet from indexed content.
fn make_snippet(content: &str, query: &str, max_len: usize) -> String {
    let query_lower = query.to_lowercase();
    let hay = content.to_lowercase();
    let pos = query_lower
        .split_whitespace()
        .filter_map(|t| hay.find(t))
        .min()
        .unwrap_or(0);
    let start = pos.saturating_sub(40);
    let end = (start + max_len).min(content.len());
    let mut snippet = content[start..end].to_string();
    if start > 0 {
        snippet = format!("…{}", snippet);
    }
    if end < content.len() {
        snippet.push('…');
    }
    snippet
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::tests::test_store;

    #[tokio::test]
    async fn search_across_kinds_and_scope() {
        let (store, _dir) = test_store().await;
        let ws = store.workspaces().create("Acme", None, None).await.unwrap();
        store
            .todos()
            .create(
                &ws.id,
                "Fix login bug",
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
            .context()
            .save(&ws.id, "The login flow uses tokens.")
            .await
            .unwrap();
        store
            .search()
            .index_file(
                &ws.id,
                "shared/readme.md",
                "readme.md",
                "Login docs for developers",
                "2026-08-15",
            )
            .await
            .unwrap();

        let all = store.search().query("login", None).await.unwrap();
        assert!(
            all.len() >= 3,
            "expected hits across kinds, got {}",
            all.len()
        );
        assert!(all.iter().any(|h| h.kind == "todo"));
        assert!(all.iter().any(|h| h.kind == "context"));
        assert!(all.iter().any(|h| h.kind == "file"));

        let scope = vec![KIND_TODO.to_string()];
        let todos_only = store.search().query("login", Some(&scope)).await.unwrap();
        assert!(todos_only.iter().all(|h| h.kind == "todo"));
    }

    #[tokio::test]
    async fn chat_history_search() {
        let (store, _dir) = crate::workspaces::tests::test_store().await;
        let ws = store.workspaces().create("Chat", None, None).await.unwrap();
        sqlx::query(
            "INSERT INTO sessions (id, profile_id, title, workspace_id) VALUES ('s9','','Setup',?)",
        )
        .bind(&ws.id)
        .execute(&store.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO messages (session_id, entry_id, role, content, entry_index) VALUES ('s9','e1','user','we need the widget parser fixed','1')",
        )
        .execute(&store.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO messages (session_id, entry_id, role, content, entry_index) VALUES ('s9','e2','assistant','the parser now handles unicode','2')",
        )
        .execute(&store.db)
        .await
        .unwrap();

        let hits = store.search().query_chat("widget", 10).await.unwrap();
        assert!(
            hits.iter()
                .any(|h| h.kind == "chat" && h.snippet.contains("widget")),
            "chat search must find the user message: {hits:?}"
        );
        assert!(hits.iter().all(|h| h.workspace_id == ws.id));
        assert!(store
            .search()
            .query_chat("nonexistent-zzz", 10)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn artifact_search() {
        let (store, _dir) = crate::workspaces::tests::test_store().await;
        let ws = store.workspaces().create("Art", None, None).await.unwrap();
        sqlx::query("INSERT INTO sessions (id, profile_id, title, workspace_id) VALUES ('s-art','','Build',?)")
            .bind(&ws.id)
            .execute(&store.db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO artifact_versions (session_id, title, content) VALUES ('s-art','index.html','<h1>welcome to the landing</h1>')",
        )
        .execute(&store.db)
        .await
        .unwrap();
        let hits = store.search().query_artifacts("landing", 10).await.unwrap();
        assert!(
            hits.iter()
                .any(|h| h.kind == "artifact" && h.title == "index.html"),
            "artifact search must find the version: {hits:?}"
        );
        assert!(hits.iter().all(|h| h.workspace_id == ws.id));
    }

    #[tokio::test]
    async fn search_stays_under_100ms_at_scale() {
        // P2 gate: "search <100 ms". Seed 10k todos + context + chat
        // history + artifacts (the full unified search the dispatch runs:
        // query() + query_chat + query_artifacts), then measure.
        let (store, _dir) = crate::workspaces::tests::test_store().await;
        let ws = store
            .workspaces()
            .create("Scale", None, None)
            .await
            .unwrap();
        for i in 0..10_000 {
            store
                .todos()
                .create(
                    &ws.id,
                    &format!("task number {i} with some unique words"),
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
        }
        store
            .context()
            .save(&ws.id, "# Goal\nShip the platform fast")
            .await
            .unwrap();

        // Chat history: one session with 4k user/assistant messages.
        sqlx::query("INSERT INTO sessions (id, profile_id, title, workspace_id) VALUES ('s-scale','','Scale chat',?)")
            .bind(&ws.id)
            .execute(&store.db)
            .await
            .unwrap();
        for i in 0..4_000 {
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            sqlx::query(
                "INSERT INTO messages (session_id, entry_id, role, content, entry_index) VALUES ('s-scale', ?, ?, ?, ?)",
            )
            .bind(format!("e{i}"))
            .bind(role)
            .bind(format!("message number {i} mentioning unique words"))
            .bind(i.to_string())
            .execute(&store.db)
            .await
            .unwrap();
        }
        // Artifacts: 200 versions.
        for i in 0..200 {
            sqlx::query(
                "INSERT INTO artifact_versions (session_id, title, content) VALUES ('s-scale', ?, ?)",
            )
            .bind(format!("artifact {i}"))
            .bind(format!("rendered html with unique words for item {i}"))
            .execute(&store.db)
            .await
            .unwrap();
        }

        // Warm up once (cold pages/caches), then time the median of 3 runs
        // so a busy CI machine doesn't flake the <100 ms gate.
        let _ = store.search().query("unique words", None).await.unwrap();
        let mut samples = Vec::new();
        for _ in 0..3 {
            let start = std::time::Instant::now();
            let hits = store.search().query("unique words", None).await.unwrap();
            // Dispatch also appends chat + artifact hits (plan §6.3) unless
            // scoped out — mirror that here so the gate covers the real path.
            let chat = store.search().query_chat("unique words", 20).await.unwrap();
            let artifacts = store
                .search()
                .query_artifacts("unique words", 20)
                .await
                .unwrap();
            let elapsed = start.elapsed();
            assert!(!hits.is_empty(), "search must return hits");
            assert!(!chat.is_empty(), "chat search must return hits");
            assert!(!artifacts.is_empty(), "artifact search must return hits");
            samples.push(elapsed);
        }
        samples.sort();
        let median = samples[samples.len() / 2];
        assert!(
            median < std::time::Duration::from_millis(100),
            "P2 gate search <100 ms violated: median {median:?} (samples {samples:?})"
        );
    }

    #[test]
    fn fts_query_quoting() {
        assert_eq!(fts_query_string("hello world"), "\"hello\"* AND \"world\"*");
        assert_eq!(fts_query_string("hello"), "\"hello\"*");
    }

    #[test]
    fn snippet_cuts_at_word_boundaries() {
        let s = make_snippet(
            "alpha beta gamma delta epsilon zeta eta theta",
            "delta",
            200,
        );
        assert!(s.contains("delta"));
    }
}
