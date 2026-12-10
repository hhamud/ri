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

const DEFAULT_THINKING_LEVEL: &str = "high";

#[derive(Debug, Clone)]
struct BranchSettings {
    model: Option<ModelInfo>,
    thinking_level: String,
}

fn branch_settings(entries: &[SessionEntry]) -> BranchSettings {
    let mut settings = BranchSettings {
        model: None,
        thinking_level: DEFAULT_THINKING_LEVEL.to_string(),
    };
    for entry in entries {
        match entry {
            SessionEntry::ModelChange(change) => {
                settings.model = Some(ModelInfo {
                    provider: change.provider.clone(),
                    model_id: change.model_id.clone(),
                });
            }
            SessionEntry::ThinkingLevelChange(change) => {
                settings.thinking_level = change.thinking_level.clone();
            }
            _ => {}
        }
    }
    settings
}

impl SessionManager {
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
            thinking_level: RwLock::new(DEFAULT_THINKING_LEVEL.to_string()),
            model: RwLock::new(None),
            parent_session_id: RwLock::new(parent_session_id),
        }
    }

    #[must_use]
    pub fn with_read_pool(mut self, read_pool: Arc<sqlx::SqlitePool>) -> Self {
        self.read_pool = read_pool;
        self
    }

    pub async fn load_from_db(&self) -> Result<(), SessionError> {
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

        let settings = branch_settings(&self.get_branch().await);
        *self.model.write().await = settings.model;
        *self.thinking_level.write().await = settings.thinking_level;
        Ok(())
    }

    pub async fn append_message(
        &self,
        message: ChatMessageWrapper,
    ) -> Result<String, SessionError> {
        let id = Uuid::new_v4().to_string();
        self.append_message_with_entry_id(id.clone(), message)
            .await?;
        Ok(id)
    }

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

    pub async fn current_leaf_id(&self) -> Option<String> {
        self.leaf_id.read().await.clone()
    }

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

    pub async fn branch(&self, from_id: &str) -> Result<(), SessionError> {
        let _mutation = self.mutation.lock().await;
        let by_id = self.by_id.read().await;
        if by_id.contains_key(from_id) {
            *self.leaf_id.write().await = Some(from_id.to_string());
            Ok(())
        } else {
            Err(SessionError::UnknownEntry {
                entry_id: from_id.to_string(),
            })
        }
    }

    pub fn get_session_id(&self) -> &str {
        &self.session_id
    }

    pub async fn get_parent_session_id(&self) -> Option<String> {
        self.parent_session_id.read().await.clone()
    }

    pub fn get_cwd(&self) -> &Path {
        &self.cwd
    }

    pub async fn get_thinking_level(&self) -> String {
        self.thinking_level.read().await.clone()
    }

    pub async fn get_model(&self) -> Option<ModelInfo> {
        self.model.read().await.clone()
    }

    pub async fn entry_count(&self) -> usize {
        self.entries.read().await.len()
    }

    pub fn db_pool(&self) -> &sqlx::SqlitePool {
        &self.db_pool
    }

    async fn append_entry(&self, entry: SessionEntry) -> Result<(), SessionError> {
        let mut entries = self.entries.write().await;
        let mut by_id = self.by_id.write().await;
        let mut leaf = self.leaf_id.write().await;
        let mut model = self.model.write().await;
        let mut thinking = self.thinking_level.write().await;
        let id = entry.id().to_string();
        let position = entries.iter().position(|existing| existing.id() == id);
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

    pub async fn sync_all_to_db(&self) -> Result<(), SessionError> {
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

    pub async fn save_panel_state(&self, state: &PanelState) -> Result<(), SessionError> {
        let json = serde_json::to_string(state)?;
        sqlx::query("UPDATE sessions SET panel_state = ? WHERE id = ?")
            .bind(&json)
            .bind(&self.session_id)
            .execute(&*self.db_pool)
            .await?;
        Ok(())
    }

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

    pub async fn get_all_entries(&self) -> Vec<SessionEntry> {
        self.entries.read().await.clone()
    }

    pub async fn get_tree_structure(&self) -> HashMap<String, Vec<SessionEntry>> {
        let entries = self.entries.read().await;
        let mut tree: HashMap<String, Vec<SessionEntry>> = HashMap::new();

        for entry in entries.iter() {
            let parent_id = entry.parent_id().to_string();
            tree.entry(parent_id).or_default().push(entry.clone());
        }

        tree
    }

    pub async fn get_children(&self, parent_id: &str) -> Vec<SessionEntry> {
        let entries = self.entries.read().await;
        entries
            .iter()
            .filter(|e| e.parent_id() == parent_id)
            .cloned()
            .collect()
    }

    pub async fn get_entry(&self, id: &str) -> Option<SessionEntry> {
        self.by_id.read().await.get(id).cloned()
    }

    pub async fn has_children(&self, id: &str) -> bool {
        !self.get_children(id).await.is_empty()
    }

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

    pub async fn create_fork(&self, entry_id: &str) -> Result<SessionManager, SessionError> {
        let path_entries = self.get_path_to_entry(entry_id).await;

        if path_entries.is_empty() {
            return Err(SessionError::UnknownEntry {
                entry_id: entry_id.to_string(),
            });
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
        let settings = branch_settings(&path_entries);

        Ok(SessionManager {
            mutation: Mutex::new(()),
            session_id: new_id,
            cwd: self.cwd.clone(),
            db_pool: self.db_pool.clone(),
            read_pool: self.read_pool.clone(),
            entries: RwLock::new(path_entries),
            by_id: RwLock::new(by_id),
            leaf_id: RwLock::new(leaf_id),
            thinking_level: RwLock::new(settings.thinking_level),
            model: RwLock::new(settings.model),
            parent_session_id: RwLock::new(Some(parent_id)),
        })
    }

    pub async fn get_entries_up_to(&self, entry_id: &str) -> Vec<SessionEntry> {
        self.get_path_to_entry(entry_id).await
    }

    pub async fn truncate_at(&self, entry_id: &str) -> Result<(), SessionError> {
        let _mutation = self.mutation.lock().await;
        let entries = self.get_entries_up_to(entry_id).await;

        let keep = if let Some(pos) = entries.iter().position(|e| e.id() == entry_id) {
            entries[..pos].to_vec()
        } else {
            return Err(SessionError::UnknownEntry {
                entry_id: entry_id.to_string(),
            });
        };

        let new_leaf_id = keep.last().map(|e| e.id().to_string());

        if let Some(ref target_id) = new_leaf_id {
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

        {
            let mut entries_guard = self.entries.write().await;
            let mut by_id = self.by_id.write().await;
            let mut leaf = self.leaf_id.write().await;
            let mut model = self.model.write().await;
            let mut thinking = self.thinking_level.write().await;
            let settings = branch_settings(&keep);
            by_id.clear();
            for entry in &keep {
                by_id.insert(entry.id().to_string(), entry.clone());
            }
            *entries_guard = keep;
            *leaf = new_leaf_id;
            *model = settings.model;
            *thinking = settings.thinking_level;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests;
