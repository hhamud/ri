pub use crate::tool_exec::*;

use anyhow::Result;
use ri_sdk::extension::ToolContext;

use super::{Engine, ToolExecOutcome};

impl Engine {
    pub async fn execute_tool_calls(&self, request: ToolRunRequest<'_>) -> Vec<ToolExecOutcome> {
        self.tool_runner().execute_tool_calls(request).await
    }

    pub async fn execute_tool_direct(
        &self,
        name: &str,
        args: &str,
        tool_context: &ToolContext,
    ) -> Result<ri_sdk::extension::ToolResult> {
        self.tool_runner()
            .execute_tool_direct(name, args, tool_context)
            .await
    }
}
