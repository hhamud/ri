//! Workspace session creation shared by the desktop and RPC adapters.

use super::{db::Database, session_hub::SessionHub};
use ri_session::SessionManager;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Debug, thiserror::Error)]
pub(crate) enum CreateError {
    #[error("workspace not found")]
    NotFound,
    /// Archived or SSH-backed workspaces: a request the caller can understand.
    #[error("{0}")]
    Unavailable(String),
    /// The workspace checkout could not be prepared; the request was refused.
    #[error("create session worktree: {0:#}")]
    Worktree(anyhow::Error),
    /// Reading the workspace from storage failed.
    #[error("get workspace: {0}")]
    Load(anyhow::Error),
    /// Writing the session or its worktree failed.
    #[error("create session: {0:#}")]
    Persist(anyhow::Error),
}

pub(crate) async fn create(
    db: &Database,
    runtime: &crate::runtime_config::RuntimeConfig,
    cage: &crate::cage::CageCoordinator,
    sessions: &SessionHub,
    workspace_id: &str,
    default_cwd: &Path,
) -> Result<Arc<SessionManager>, CreateError> {
    use crate::workspaces::WorkspaceStore;
    let store = WorkspaceStore::with_read_pool(
        db.pool().clone(),
        db.read_pool().clone(),
        WorkspaceStore::default_base_dir(),
    );
    let workspace = store
        .workspaces()
        .get(workspace_id)
        .await
        .map_err(|error| CreateError::Load(anyhow::Error::new(error)))?
        .ok_or(CreateError::NotFound)?;
    if workspace.archived_at.is_some() {
        return Err(CreateError::Unavailable(
            "workspace is archived".to_string(),
        ));
    }
    if !workspace.ssh_command.is_empty() {
        return Err(CreateError::Unavailable(format!(
            "`{}` is on {} over SSH; sessions in an SSH workspace cannot run yet",
            workspace.root_dir, workspace.ssh_command
        )));
    }
    let session_id = uuid::Uuid::new_v4().to_string();
    let worktree = if workspace.root_dir.is_empty() {
        None
    } else {
        let token = crate::workspaces::github::read_token(&runtime.github);
        crate::workspaces::session_worktrees::provision(
            Path::new(&workspace.root_dir),
            &session_id,
            token.as_deref(),
        )
        .await
        .map_err(CreateError::Worktree)?
    };
    let persisted: anyhow::Result<()> = async {
        let mut tx = db.pool().begin().await?;
        sqlx::query("INSERT INTO sessions (id, profile_id, workspace_id) VALUES (?, 'general', ?)")
            .bind(&session_id)
            .bind(workspace_id)
            .execute(&mut *tx)
            .await?;
        if let Some(worktree) = &worktree {
            worktree.save(&mut tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }
    .await;
    if let Err(error) = persisted {
        if let Some(worktree) = &worktree {
            worktree.rollback().await;
        }
        return Err(CreateError::Persist(error));
    }
    let cwd = worktree
        .as_ref()
        .map(|tree| tree.working_dir())
        .unwrap_or_else(|| {
            if workspace.root_dir.is_empty() {
                default_cwd.to_path_buf()
            } else {
                PathBuf::from(&workspace.root_dir)
            }
        });
    let session = Arc::new(
        SessionManager::create(db.pool().clone().into(), &cwd, Some(&session_id), None)
            .with_read_pool(db.read_pool().clone().into()),
    );
    if let Some(worktree) = &worktree {
        cage.register_worktree(worktree).await;
    }
    sessions.write().await.insert(session_id, session.clone());
    Ok(session)
}
