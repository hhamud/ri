use anyhow::{Context, Result};
use std::path::Path;

use ri_sdk::extension::ToolContext;

pub struct CagedWorkspace {
    dir: std::path::PathBuf,
}

impl CagedWorkspace {
    pub fn existing(ctx: &ToolContext) -> Result<Self> {
        let dir = std::fs::canonicalize(&ctx.working_dir)
            .context("Failed to resolve session workspace for caged execution")?;
        Ok(Self { dir })
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caged_workspace_resolves_existing_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ToolContext {
            working_dir: tmp.path().to_path_buf(),
            ..ToolContext::default()
        };
        let ws = CagedWorkspace::existing(&ctx).unwrap();
        assert_eq!(ws.path(), tmp.path().canonicalize().unwrap());
    }

    #[test]
    fn caged_workspace_rejects_missing_dir() {
        let ctx = ToolContext {
            working_dir: std::path::PathBuf::from("/definitely/not/here"),
            ..ToolContext::default()
        };
        assert!(CagedWorkspace::existing(&ctx).is_err());
    }
}
