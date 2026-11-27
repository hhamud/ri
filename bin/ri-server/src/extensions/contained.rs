//! Workspace for caged (eBPF-enforced) tool execution.
//!
//! ri-cage is the only containment method: model-triggered commands run
//! natively on the gateway inside an eBPF-enforced session cgroup. The
//! cage policy pins kernel enforcement to the session workspace. Writes
//! land there directly. There is no docker path and no direct
//! (uncontained) path — if the cage is unreachable, tool execution fails
//! closed.

use anyhow::{Context, Result};
use std::path::Path;

use ri_sdk::extension::ToolContext;

/// Workspace isolated by the prompt lifecycle, used as the cage working
/// directory and as the root of the session's filesystem rules.
pub struct CagedWorkspace {
    dir: std::path::PathBuf,
}

impl CagedWorkspace {
    /// Use the workspace already isolated by the prompt lifecycle.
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
