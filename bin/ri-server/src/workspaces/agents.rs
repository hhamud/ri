//! `agents.md` at the workspace directory root — instructions only.
//!
//! Replaces persona / profile `system_prompt`. Missing file → empty
//! instructions (never fall back to a profile). Applied to the first user
//! prompt of a session, not the per-turn system prefix. `context.md`
//! remains the separate workspace brief.

use std::path::{Path, PathBuf};

use super::WorkspaceStore;

const AGENTS_MD: &str = "agents.md";

/// Absolute path of `agents.md` for a registered workspace root.
pub fn agents_md_path(root_dir: &str) -> PathBuf {
    Path::new(root_dir).join(AGENTS_MD)
}

impl WorkspaceStore {
    /// Read `agents.md` from the workspace root. `Ok("")` when the workspace
    /// or file is missing, or `root_dir` is empty.
    pub async fn read_agents_md(&self, workspace_id: &str) -> Result<String, sqlx::Error> {
        let Some(ws) = self.workspaces().get(workspace_id).await? else {
            return Ok(String::new());
        };
        if ws.root_dir.is_empty() {
            return Ok(String::new());
        }
        let path = agents_md_path(&ws.root_dir);
        match tokio::fs::read_to_string(&path).await {
            Ok(content) => Ok(content),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(sqlx::Error::Io(e)),
        }
    }

    /// Create or overwrite `agents.md` at the workspace root.
    pub async fn write_agents_md(
        &self,
        workspace_id: &str,
        content: &str,
    ) -> Result<String, sqlx::Error> {
        let Some(ws) = self.workspaces().get(workspace_id).await? else {
            return Err(sqlx::Error::RowNotFound);
        };
        if ws.root_dir.is_empty() {
            return Err(sqlx::Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "workspace has no registered directory",
            )));
        }
        let path = agents_md_path(&ws.root_dir);
        tokio::fs::write(&path, content)
            .await
            .map_err(sqlx::Error::Io)?;
        Ok(content.to_string())
    }
}

#[cfg(test)]
mod tests {
    use crate::workspaces::tests::test_store;

    #[tokio::test]
    async fn missing_agents_md_is_empty() {
        let (store, dir) = test_store().await;
        let ws_dir = dir.path().join("proj");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = store
            .workspaces()
            .create_at_path(ws_dir.to_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(store.read_agents_md(&ws.id).await.unwrap(), "");
    }

    #[tokio::test]
    async fn write_then_read_agents_md_at_root() {
        let (store, dir) = test_store().await;
        let ws_dir = dir.path().join("proj");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws = store
            .workspaces()
            .create_at_path(ws_dir.to_str().unwrap(), None)
            .await
            .unwrap();
        store.write_agents_md(&ws.id, "Be terse.\n").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(ws_dir.join("agents.md")).unwrap(),
            "Be terse.\n"
        );
        assert_eq!(store.read_agents_md(&ws.id).await.unwrap(), "Be terse.\n");
    }

    #[tokio::test]
    async fn unknown_workspace_read_is_empty_write_errors() {
        let (store, _dir) = test_store().await;
        assert_eq!(store.read_agents_md("nope").await.unwrap(), "");
        assert!(store.write_agents_md("nope", "x").await.is_err());
    }
}
