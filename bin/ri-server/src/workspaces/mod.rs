pub mod agents;
pub mod context;
pub mod documents;
pub mod files;
pub(crate) mod git_diff;
pub mod github;
pub mod mentions;
pub mod remote;
pub mod search;
pub(crate) mod session_worktrees;
pub mod todos;
#[expect(
    clippy::module_inception,
    reason = "the repository module is named after the domain it stores; renaming it would rewrite every workspaces path"
)]
pub mod workspaces;

pub use context::{ContextService, CONTEXT_MAX_BYTES};
pub use files::WorkspaceFileRepository;
pub use search::SearchRepository;
pub use todos::TodoRepository;
pub use workspaces::{WorkspaceRepository, DEFAULT_COLUMNS, GENERAL_WORKSPACE_ID};

use ri_sdk::protocol::workspace::{WorkspaceData, WorkspaceSummary};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

pub fn workspace_dir(base: &std::path::Path, workspace_id: &str) -> PathBuf {
    base.join(workspace_id)
}

pub struct WorkspaceStore {
    pub db: sqlx::SqlitePool,
    pub read_db: sqlx::SqlitePool,
    pub base_dir: PathBuf,
    dir_lock: Arc<RwLock<()>>,
}

impl WorkspaceStore {
    pub fn new(db: sqlx::SqlitePool, base_dir: PathBuf) -> Self {
        let read_db = db.clone();
        Self::with_read_pool(db, read_db, base_dir)
    }

    pub fn with_read_pool(
        db: sqlx::SqlitePool,
        read_db: sqlx::SqlitePool,
        base_dir: PathBuf,
    ) -> Self {
        Self {
            db,
            read_db,
            base_dir,
            dir_lock: Arc::new(RwLock::new(())),
        }
    }

    pub fn default_base_dir() -> PathBuf {
        dirs_next::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".ri")
            .join("workspaces")
    }

    pub fn workspaces(&self) -> WorkspaceRepository {
        WorkspaceRepository {
            pool: self.db.clone(),
            read_pool: self.read_db.clone(),
            base_dir: self.base_dir.clone(),
            dir_lock: self.dir_lock.clone(),
        }
    }

    pub fn todos(&self) -> TodoRepository {
        TodoRepository {
            pool: self.db.clone(),
        }
    }

    pub fn files(&self) -> WorkspaceFileRepository {
        WorkspaceFileRepository {
            pool: self.db.clone(),
            base_dir: self.base_dir.clone(),
        }
    }

    pub fn context(&self) -> ContextService {
        ContextService::new(self.db.clone(), self.base_dir.clone())
    }

    pub fn search(&self) -> SearchRepository {
        SearchRepository {
            pool: self.db.clone(),
            read_pool: self.read_db.clone(),
        }
    }

    pub async fn ensure_seeded(&self) -> Result<(), sqlx::Error> {
        let ws = self.workspaces();
        if ws.get(GENERAL_WORKSPACE_ID).await?.is_none() {
            ws.create_with_id(
                GENERAL_WORKSPACE_ID,
                "General",
                Some("Misc sessions and quick captures"),
                None,
            )
            .await?;
        }
        Ok(())
    }

    pub async fn workspace_data(
        &self,
        workspace_id: &str,
    ) -> Result<Option<WorkspaceData>, sqlx::Error> {
        self.workspaces().get(workspace_id).await
    }

    pub async fn summaries(&self) -> Result<Vec<WorkspaceSummary>, sqlx::Error> {
        self.workspaces().list_with_counts().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::Database;
    use tempfile::TempDir;

    pub(crate) async fn test_store() -> (WorkspaceStore, TempDir) {
        let dir = TempDir::new().unwrap();
        let db = Database::open(&dir.path().join("test.db")).await.unwrap();
        let base = dir.path().join("workspaces");
        std::fs::create_dir_all(&base).unwrap();
        let store = WorkspaceStore::with_read_pool(db.pool().clone(), db.read_pool().clone(), base);
        store.ensure_seeded().await.unwrap();
        (store, dir)
    }
}
