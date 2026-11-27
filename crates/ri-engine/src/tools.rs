//! Tool execution entry points, implemented in `ri-engine-tool-exec`.

pub use crate::tool_exec::*;

use anyhow::Result;
use ri_sdk::extension::ToolContext;
use std::collections::BTreeSet;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{Engine, EngineEvent, PendingToolCall, ToolExecOutcome};

impl Engine {
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_tool_calls(
        &self,
        tool_calls: &[PendingToolCall],
        legacy_tool_policy: Option<&BTreeSet<String>>,
        event_tx: &mpsc::UnboundedSender<EngineEvent>,
        max_retries: usize,
        orchestrator_enabled: bool,
        tool_context: &ToolContext,
        cancel_token: &CancellationToken,
    ) -> Vec<ToolExecOutcome> {
        self.tool_runner()
            .execute_tool_calls(
                tool_calls,
                legacy_tool_policy,
                event_tx,
                max_retries,
                orchestrator_enabled,
                tool_context,
                cancel_token,
            )
            .await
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
