//! SQLite-backed session tree storage.
//!
//! The persisted entry shapes and their row mapping live in the private
//! `store` module and are re-exported here, so `ri_session::SessionEntry` style
//! paths keep working.

use anyhow::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;

use ri_sdk::session::*;

mod store;

pub use store::{
    db_row_from_entry, entry_from_db_row, CompactionSummary, DbEntryRow, DbInsertRow,
    ExportedSession, ModelContext, SessionError, SessionStatistics,
};

/// Session Manager — DB-backed tree storage
///
/// Manages sessions with tree structure persisted to SQLite:
/// - Append-only entries with id/parentId relationships
/// - Leaf pointer tracking current position
/// - Branching (move leaf to any earlier entry)
/// - Context rebuilding from branch
/// - Mode change tracking
/// - Model change tracking
/// - Labels/bookmarks
/// - Compaction summaries
pub struct SessionManager {
    mutation: Mutex<()>,
    session_id: String,
    cwd: PathBuf,
    db_pool: Arc<sqlx::SqlitePool>,
    read_pool: Arc<sqlx::SqlitePool>,
    entries: RwLock<Vec<SessionEntry>>,
    by_id: RwLock<HashMap<String, SessionEntry>>,
    leaf_id: RwLock<Option<String>>,
    thinking_level: RwLock<String>,
    model: RwLock<Option<ModelInfo>>,

    parent_session_id: RwLock<Option<String>>,
}

impl SessionManager {
    /// Create a new DB-backed session.
    pub fn create(
        db_pool: Arc<sqlx::SqlitePool>,
        cwd: &Path,
        session_id: Option<&str>,
        parent_session_id: Option<String>,
    ) -> Self {
        let session_id = session_id
            .map(|s| s.to_string())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let read_pool = db_pool.clone();

        Self {
            mutation: Mutex::new(()),
            session_id,
            cwd: cwd.to_path_buf(),
            db_pool,
            read_pool,
            entries: RwLock::new(Vec::new()),
            by_id: RwLock::new(HashMap::new()),
            leaf_id: RwLock::new(None),
            thinking_level: RwLock::new("high".to_string()),
            model: RwLock::new(None),
            parent_session_id: RwLock::new(parent_session_id),
        }
    }

    /// Attach a dedicated read-only pool so `load_from_db` never waits behind
    /// active write transactions on the single writer connection.
    pub fn with_read_pool(mut self, read_pool: Arc<sqlx::SqlitePool>) -> Self {
        self.read_pool = read_pool;
        self
    }

    /// Load session entries from DB into this in-memory session manager.
    pub async fn load_from_db(&self) -> Result<()> {
        let _mutation = self.mutation.lock().await;
        let rows: Vec<DbEntryRow> = sqlx::query_as::<_, DbEntryRow>(
            "SELECT entry_id, parent_id, entry_type, role, content,
                    tool_calls, tool_call_id, reasoning, tool_presentation, tool_success,
                    content_blocks,
                    label, thinking_level, provider, model_id, agent_id,
                    summary, branch_session_id, message_count, name, entry_index
             FROM messages WHERE session_id = ? ORDER BY entry_index",
        )
        .bind(&self.session_id)
        .fetch_all(&*self.read_pool)
        .await?;

        let mut entries = self.entries.write().await;
        let mut by_id = self.by_id.write().await;
        entries.clear();
        by_id.clear();

        let mut last_id = None;
        for row in &rows {
            if let Some(entry) = entry_from_db_row(row) {
                let id = entry.id().to_string();
                if by_id.contains_key(&id) {
                    // Defensive: skip a duplicate row for an entry_id we already
                    // loaded. These orphans are cleaned up by the db migration;
                    // this guard just prevents rehydration into in-memory state.
                    continue;
                }
                by_id.insert(id.clone(), entry.clone());
                entries.push(entry);
                last_id = Some(id);
            }
        }
        *self.leaf_id.write().await = last_id;
        drop(by_id);
        drop(entries);

        // Restore the active branch's settings as well as its transcript. A
        // reopened session otherwise has no model/provider and uses the
        // server default, whose credentials may belong to another provider.
        let mut model = None;
        let mut thinking_level = "high".to_string();
        for entry in self.get_branch().await {
            match entry {
                SessionEntry::ModelChange(change) => {
                    model = Some(ModelInfo {
                        provider: change.provider,
                        model_id: change.model_id,
                    });
                }
                SessionEntry::ThinkingLevelChange(change) => {
                    thinking_level = change.thinking_level;
                }
                _ => {}
            }
        }
        *self.model.write().await = model;
        *self.thinking_level.write().await = thinking_level;
        Ok(())
    }

    /// Append a message (child of current leaf)
    /// Returns only after the entry is committed. Database failures do not
    /// publish an in-memory entry or a success-shaped ID.
    pub async fn append_message(
        &self,
        message: ChatMessageWrapper,
    ) -> Result<String, SessionError> {
        let id = Uuid::new_v4().to_string();
        self.append_message_with_entry_id(id.clone(), message)
            .await?;
        Ok(id)
    }

    /// Append a message with a specific entry_id.
    pub async fn append_message_with_entry_id(
        &self,
        entry_id: String,
        message: ChatMessageWrapper,
    ) -> Result<(), SessionError> {
        let _mutation = self.mutation.lock().await;
        let leaf_id = self.leaf_id.read().await.clone();
        let parent_id = leaf_id.unwrap_or_else(|| self.session_id.clone());

        let entry = SessionEntry::Message(MessageEntry::new(&entry_id, parent_id, message));
        self.append_entry(entry).await
    }

    /// Append thinking level change
    pub async fn append_thinking_level_change(
        &self,
        thinking_level: impl Into<String>,
    ) -> Result<String, SessionError> {
        let _mutation = self.mutation.lock().await;
        let leaf_id = self.leaf_id.read().await.clone();
        let id = Uuid::new_v4().to_string();
        let parent_id = leaf_id.unwrap_or_else(|| self.session_id.clone());
        let level = thinking_level.into();

        let entry = SessionEntry::ThinkingLevelChange(ThinkingLevelChangeEntry::new(
            &id, parent_id, &level,
        ));
        self.append_entry(entry).await?;
        Ok(id)
    }

    /// Append model change
    pub async fn append_model_change(
        &self,
        provider: impl Into<String>,
        model_id: impl Into<String>,
    ) -> Result<String, SessionError> {
        let _mutation = self.mutation.lock().await;
        let leaf_id = self.leaf_id.read().await.clone();
        let id = Uuid::new_v4().to_string();
        let parent_id = leaf_id.unwrap_or_else(|| self.session_id.clone());
        let prov = provider.into();
        let mid = model_id.into();

        let entry = SessionEntry::ModelChange(ModelChangeEntry::new(&id, parent_id, &prov, &mid));
        self.append_entry(entry).await?;
        Ok(id)
    }

    /// Update provider identity in an in-memory session after the provider
    /// repository has committed a rename. Persisted model-change rows are
    /// updated by the repository transaction; this keeps an already-loaded
    /// session consistent for its next prompt as well.
    pub async fn replace_provider_name(&self, old_name: &str, new_name: &str) {
        let mut changed = false;
        {
            let mut entries = self.entries.write().await;
            for entry in entries.iter_mut() {
                if let SessionEntry::ModelChange(model_change) = entry {
                    if model_change.provider == old_name {
                        model_change.provider = new_name.to_string();
                        changed = true;
                    }
                }
            }
            if changed {
                let mut by_id = self.by_id.write().await;
                by_id.clear();
                for entry in entries.iter() {
                    by_id.insert(entry.id().to_string(), entry.clone());
                }
            }
        }

        {
            let mut model = self.model.write().await;
            if model
                .as_ref()
                .is_some_and(|value| value.provider == old_name)
            {
                if let Some(value) = model.as_mut() {
                    value.provider = new_name.to_string();
                }
                changed = true;
            }
        }

        if changed {
            let _ = self.sync_all_to_db().await;
        }
    }

    /// Get branch (walk from leaf to root)
    pub async fn get_branch(&self) -> Vec<SessionEntry> {
        let leaf_id = self.leaf_id.read().await.clone();
        let by_id = self.by_id.read().await;
        let mut branch = Vec::new();

        let mut current_id: Option<String> = leaf_id;
        while let Some(id) = current_id {
            if let Some(entry) = by_id.get(&id) {
                current_id = Some(entry.parent_id().to_string());
                branch.push(entry.clone());
            } else {
                break;
            }
        }

        branch.reverse();
        branch
    }

    /// Append a compaction entry.
    ///
    /// `first_kept_entry_id` is the entry the folded range ended on: prompts
    /// rebuild from `summary` plus everything written after that entry. The
    /// branch keeps every message, so replay and branching stay lossless.
    pub async fn append_compaction(
        &self,
        summary: impl Into<String>,
        first_kept_entry_id: impl Into<String>,
        tokens_before: u32,
    ) -> Result<String, SessionError> {
        let _mutation = self.mutation.lock().await;
        let leaf_id = self.leaf_id.read().await.clone();
        let id = Uuid::new_v4().to_string();
        let parent_id = leaf_id.unwrap_or_else(|| self.session_id.clone());
        let entry = SessionEntry::Compaction(CompactionEntry::new(
            id.clone(),
            parent_id,
            summary,
            first_kept_entry_id,
            tokens_before,
        ));
        self.append_entry(entry).await?;
        Ok(id)
    }

    /// ID of the entry new entries hang off, if the session has any.
    pub async fn current_leaf_id(&self) -> Option<String> {
        self.leaf_id.read().await.clone()
    }

    /// Rebuild the model-facing conversation from the latest compaction.
    ///
    /// The branch keeps every message for replay and the desktop UI; the
    /// model only needs the summary that replaced the folded steps plus the
    /// messages written after the compaction entry.
    pub async fn build_model_context(&self) -> ModelContext {
        let branch = self.get_branch().await;
        let last_compaction = branch
            .iter()
            .rposition(|entry| matches!(entry, SessionEntry::Compaction(_)));
        let (summary, start) = match last_compaction {
            Some(index) => {
                let summary = match &branch[index] {
                    SessionEntry::Compaction(entry) => Some(CompactionSummary {
                        text: entry.summary.clone(),
                        entry_id: entry.id.clone(),
                        tokens_before: entry.tokens_before,
                    }),
                    _ => None,
                };
                (summary, index + 1)
            }
            None => (None, 0),
        };
        let messages = branch[start..]
            .iter()
            .filter_map(|entry| match entry {
                SessionEntry::Message(message) => Some(message.message().clone()),
                _ => None,
            })
            .collect();
        ModelContext { summary, messages }
    }

    /// Build session context (messages for LLM)
    pub async fn build_session_context(&self) -> SessionContext {
        let branch = self.get_branch().await;
        let thinking_level = self.thinking_level.read().await.clone();
        let model = self.model.read().await.clone();
        let panel_state = self.load_panel_state().await;
        let mut messages = Vec::new();
        let mut entry_ids = Vec::new();
        let mut timestamps = Vec::new();

        for entry in &branch {
            if let SessionEntry::Message(msg) = entry {
                messages.push(msg.message().clone());
                entry_ids.push(entry.id().to_string());
                timestamps.push(msg.timestamp().to_rfc3339());
            }
        }

        SessionContext {
            messages,
            entry_ids,
            timestamps,
            thinking_level,
            model,
            panel_state,
        }
    }

    /// Branch from an earlier entry
    pub async fn branch(&self, from_id: &str) -> Result<()> {
        let _mutation = self.mutation.lock().await;
        let by_id = self.by_id.read().await;
        if by_id.contains_key(from_id) {
            *self.leaf_id.write().await = Some(from_id.to_string());
            Ok(())
        } else {
            Err(anyhow::anyhow!("Entry '{}' not found", from_id))
        }
    }

    /// Get session ID
    pub fn get_session_id(&self) -> &str {
        &self.session_id
    }

    /// Get parent session ID (if this session was forked)
    pub async fn get_parent_session_id(&self) -> Option<String> {
        self.parent_session_id.read().await.clone()
    }

    /// Get current working directory
    pub fn get_cwd(&self) -> &Path {
        &self.cwd
    }

    /// Get current thinking level
    pub async fn get_thinking_level(&self) -> String {
        self.thinking_level.read().await.clone()
    }

    /// Get current model
    pub async fn get_model(&self) -> Option<ModelInfo> {
        self.model.read().await.clone()
    }

    /// Get entry count
    pub async fn entry_count(&self) -> usize {
        self.entries.read().await.len()
    }

    /// Get the DB pool reference.
    pub fn db_pool(&self) -> &sqlx::SqlitePool {
        &self.db_pool
    }

    // ── Persistence ──────────────────────────────────────────────────

    /// Persist an entry to in-memory state AND the database.
    async fn append_entry(&self, entry: SessionEntry) -> Result<(), SessionError> {
        // Callers serialize parent selection and publication with `mutation`.
        // Acquire publication guards before committing so no cancellation point
        // remains between a successful commit and publishing the new state.
        let mut entries = self.entries.write().await;
        let mut by_id = self.by_id.write().await;
        let mut leaf = self.leaf_id.write().await;
        let mut model = self.model.write().await;
        let mut thinking = self.thinking_level.write().await;
        let id = entry.id().to_string();
        let position = entries.iter().position(|existing| existing.id() == id);
        // Keep replacement indices stable; new entries preserve existing
        // one-based append ordering.
        let idx = i64::try_from(position.map_or(entries.len() + 1, |pos| pos + 1))
            .map_err(|_| SessionError::TooManyEntries)?;
        let mut tx = self.db_pool.begin().await?;
        let row = db_row_from_entry(&entry, idx);
        sqlx::query(
            "INSERT INTO messages
             (session_id, entry_id, parent_id, entry_type, role, content,
              tool_calls, tool_call_id, reasoning, tool_presentation, tool_success,
              content_blocks,
              label, thinking_level, provider, model_id, agent_id,
              summary, branch_session_id, message_count, name, entry_index)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
              content_blocks = excluded.content_blocks,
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
        .bind(&self.session_id)
        .bind(&row.entry_id)
        .bind(&row.parent_id)
        .bind(&row.entry_type)
        .bind(row.role)
        .bind(&row.content)
        .bind(&row.tool_calls_json)
        .bind(&row.tool_call_id)
        .bind(&row.reasoning)
        .bind(&row.tool_presentation_json)
        .bind(row.tool_success)
        .bind(&row.content_blocks_json)
        .bind(&row.label)
        .bind(&row.thinking_level)
        .bind(&row.provider)
        .bind(&row.model_id)
        .bind(&row.agent_id)
        .bind(&row.summary)
        .bind(&row.branch_session_id)
        .bind(row.message_count)
        .bind(&row.name)
        .bind(idx)
        .execute(&mut *tx)
        .await?;

        sqlx::query("UPDATE sessions SET updated_at = datetime('now') WHERE id = ?")
            .bind(&self.session_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        match &entry {
            SessionEntry::ModelChange(change) => {
                *model = Some(ModelInfo {
                    provider: change.provider.clone(),
                    model_id: change.model_id.clone(),
                });
            }
            SessionEntry::ThinkingLevelChange(change) => *thinking = change.thinking_level.clone(),
            SessionEntry::Message(_)
            | SessionEntry::AgentChange(_)
            | SessionEntry::Label(_)
            | SessionEntry::SessionInfo(_)
            | SessionEntry::BranchSummary(_)
            | SessionEntry::Compaction(_) => {}
        }
        if let Some(position) = position {
            entries[position] = entry.clone();
        } else {
            entries.push(entry.clone());
        }
        by_id.insert(id.clone(), entry);
        *leaf = Some(id);
        Ok(())
    }

    /// Sync all in-memory entries to the database (used after loads or batch ops).
    pub async fn sync_all_to_db(&self) -> anyhow::Result<()> {
        let all_entries = self.entries.read().await.clone();
        let mut tx = self.db_pool.begin().await?;
        for (idx, entry) in all_entries.iter().enumerate() {
            let row = db_row_from_entry(entry, idx as i64);
            sqlx::query(
                "INSERT INTO messages
                 (session_id, entry_id, parent_id, entry_type, role, content,
                  tool_calls, tool_call_id, reasoning, tool_presentation, tool_success,
                  content_blocks,
                  label, thinking_level, provider, model_id, agent_id,
                  summary, branch_session_id, message_count, name, entry_index)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
                  content_blocks = excluded.content_blocks,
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
            .bind(&self.session_id)
            .bind(&row.entry_id)
            .bind(&row.parent_id)
            .bind(&row.entry_type)
            .bind(row.role)
            .bind(&row.content)
            .bind(&row.tool_calls_json)
            .bind(&row.tool_call_id)
            .bind(&row.reasoning)
            .bind(&row.tool_presentation_json)
            .bind(row.tool_success)
            .bind(&row.content_blocks_json)
            .bind(&row.label)
            .bind(&row.thinking_level)
            .bind(&row.provider)
            .bind(&row.model_id)
            .bind(&row.agent_id)
            .bind(&row.summary)
            .bind(&row.branch_session_id)
            .bind(row.message_count)
            .bind(&row.name)
            .bind(idx as i64)
            .execute(&mut *tx)
            .await?;
        }
        // Delete orphaned rows at entry_index >= len (e.g. left behind by an
        // earlier duplicate-append that has since been collapsed in memory).
        let len = all_entries.len() as i64;
        sqlx::query("DELETE FROM messages WHERE session_id = ? AND entry_index >= ?")
            .bind(&self.session_id)
            .bind(len)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE sessions SET updated_at = datetime('now') WHERE id = ?")
            .bind(&self.session_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Save panel state to database.
    pub async fn save_panel_state(&self, state: &PanelState) -> anyhow::Result<()> {
        let json = serde_json::to_string(state).unwrap_or_else(|_| "{}".to_string());
        sqlx::query("UPDATE sessions SET panel_state = ? WHERE id = ?")
            .bind(&json)
            .bind(&self.session_id)
            .execute(&*self.db_pool)
            .await?;
        Ok(())
    }

    /// Load panel state from database.
    pub async fn load_panel_state(&self) -> PanelState {
        let json: Option<String> =
            sqlx::query_scalar("SELECT panel_state FROM sessions WHERE id = ?")
                .bind(&self.session_id)
                .fetch_optional(&*self.read_pool)
                .await
                .ok()
                .flatten();
        json.and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    // ============================================================================
    // Tree Navigation Methods for /tree Command
    // ============================================================================

    /// Get all entries in the session (not just current branch)
    pub async fn get_all_entries(&self) -> Vec<SessionEntry> {
        self.entries.read().await.clone()
    }

    /// Get the full tree structure as a map of parent_id -> children
    pub async fn get_tree_structure(&self) -> HashMap<String, Vec<SessionEntry>> {
        let entries = self.entries.read().await;
        let mut tree: HashMap<String, Vec<SessionEntry>> = HashMap::new();

        for entry in entries.iter() {
            let parent_id = entry.parent_id().to_string();
            tree.entry(parent_id).or_default().push(entry.clone());
        }

        tree
    }

    /// Get children of a specific entry
    pub async fn get_children(&self, parent_id: &str) -> Vec<SessionEntry> {
        let entries = self.entries.read().await;
        entries
            .iter()
            .filter(|e| e.parent_id() == parent_id)
            .cloned()
            .collect()
    }

    /// Get entry by ID
    pub async fn get_entry(&self, id: &str) -> Option<SessionEntry> {
        self.by_id.read().await.get(id).cloned()
    }

    /// Check if an entry has children
    pub async fn has_children(&self, id: &str) -> bool {
        !self.get_children(id).await.is_empty()
    }

    /// Get the path from root to a specific entry
    pub async fn get_path_to_entry(&self, entry_id: &str) -> Vec<SessionEntry> {
        let mut path = Vec::new();
        let mut current_id = Some(entry_id.to_string());

        while let Some(id) = current_id {
            if let Some(entry) = self.get_entry(&id).await {
                current_id = if entry.parent_id() == self.session_id {
                    None
                } else {
                    Some(entry.parent_id().to_string())
                };
                path.push(entry);
            } else {
                break;
            }
        }

        path.reverse();
        path
    }

    /// Create a new session forked from this session at a specific entry
    pub async fn create_fork(&self, entry_id: &str) -> Result<SessionManager> {
        let path_entries = self.get_path_to_entry(entry_id).await;

        if path_entries.is_empty() {
            return Err(anyhow::anyhow!("Entry '{}' not found", entry_id));
        }

        let parent_id = self.session_id.clone();
        let new_id = Uuid::new_v4().to_string();

        let mut by_id = HashMap::new();
        let mut leaf_id = None;
        for entry in &path_entries {
            let id = entry.id().to_string();
            by_id.insert(id.clone(), entry.clone());
            leaf_id = Some(id);
        }

        Ok(SessionManager {
            mutation: Mutex::new(()),
            session_id: new_id,
            cwd: self.cwd.clone(),
            db_pool: self.db_pool.clone(),
            read_pool: self.read_pool.clone(),
            entries: RwLock::new(path_entries),
            by_id: RwLock::new(by_id),
            leaf_id: RwLock::new(leaf_id),
            thinking_level: RwLock::new("high".to_string()),
            model: RwLock::new(None),
            parent_session_id: RwLock::new(Some(parent_id)),
        })
    }

    /// Get entries up to and including a specific entry ID
    pub async fn get_entries_up_to(&self, entry_id: &str) -> Vec<SessionEntry> {
        self.get_path_to_entry(entry_id).await
    }

    /// Truncate the session at a given entry ID (removes that entry and beyond).
    /// Updates in-memory state and DB.
    pub async fn truncate_at(&self, entry_id: &str) -> Result<()> {
        let _mutation = self.mutation.lock().await;
        let entries = self.get_entries_up_to(entry_id).await;

        let keep = if let Some(pos) = entries.iter().position(|e| e.id() == entry_id) {
            entries[..pos].to_vec()
        } else {
            return Err(anyhow::anyhow!("Entry '{}' not found", entry_id));
        };

        let new_leaf_id = keep.last().map(|e| e.id().to_string());

        // Delete entries beyond the truncated point from DB
        if let Some(ref target_id) = new_leaf_id {
            // Get all entries after the truncated entry
            let all_entries = self.entries.read().await.clone();
            let mut delete_ids = Vec::new();
            let mut found = false;
            for e in &all_entries {
                if e.id() == target_id {
                    found = true;
                    continue;
                }
                if found {
                    delete_ids.push(e.id().to_string());
                }
            }
            for did in &delete_ids {
                let _ = sqlx::query("DELETE FROM messages WHERE session_id = ? AND entry_id = ?")
                    .bind(&self.session_id)
                    .bind(did)
                    .execute(&*self.db_pool)
                    .await;
            }
        }

        // Reset in-memory state
        {
            let mut entries_guard = self.entries.write().await;
            *entries_guard = keep;
        }
        {
            let mut leaf = self.leaf_id.write().await;
            *leaf = new_leaf_id;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests;
