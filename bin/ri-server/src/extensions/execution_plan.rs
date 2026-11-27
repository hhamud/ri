//! Progress is persisted by the ordinary tool-result history; no workspace todos change.
use anyhow::Result;
use async_trait::async_trait;
use ri_sdk::{
    execution::ExecutionPlan,
    extension::{Extension, ToolArguments, ToolContext, ToolManifest, ToolResult},
};

pub struct ExecutionPlanExtension;
#[async_trait]
impl Extension for ExecutionPlanExtension {
    fn is_available(&self) -> bool {
        true
    }
    fn name(&self) -> &str {
        "execution_plan"
    }
    /// The tool validates a plan and echoes it back; progress lives in the
    /// tool-result history, so two calls cannot race over shared state.
    fn parallel_safe(&self, _args: &ToolArguments) -> bool {
        true
    }
    fn manifest(&self) -> ToolManifest {
        ToolManifest { name: self.name().into(), description: "Publish the full agent-owned execution checklist and progress. Call before multi-step implementation and as steps change. Use clarifying with focused questions only when answers are needed; blocked with a specific blocker; working while implementing; complete only after all steps including validation are finished. This is progress, not an approval gate. Continue useful tool calls immediately after working updates. Does not modify workspace todos.".into(), parameters: schemars::schema_for!(ExecutionPlan) }
    }
    async fn execute(&self, args: ToolArguments, ctx: &ToolContext) -> Result<ToolResult> {
        if ctx.session_id.is_none() {
            return Ok(ToolResult::error("An active session is required"));
        }
        if ctx.cancel_token.is_cancelled() {
            return Ok(ToolResult::error("Execution cancelled"));
        }
        let plan: ExecutionPlan = match serde_json::from_str(args.as_str()) {
            Ok(plan) => plan,
            Err(e) => return Ok(ToolResult::error(format!("Invalid execution plan: {e}"))),
        };
        if let Err(e) = plan.validate() {
            return Ok(ToolResult::error(e));
        }
        Ok(ToolResult::success(serde_json::to_string(&plan)?))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_stateless_plan_tool_may_share_a_batch() {
        let tool = ExecutionPlanExtension;
        assert!(tool.parallel_safe(&ToolArguments::new("{}")));
    }

    #[tokio::test]
    async fn requires_session_and_valid_progress() {
        let tool = ExecutionPlanExtension;
        let mut ctx = ToolContext::default();
        let args = r#"{"goal":"Search","summary":"Implementing","status":"working","steps":[{"title":"Validate","status":"pending"}]}"#;
        assert!(!tool
            .execute(ToolArguments::new(args), &ctx)
            .await
            .unwrap()
            .is_success());
        ctx.session_id = Some("session".into());
        assert!(tool
            .execute(ToolArguments::new(args), &ctx)
            .await
            .unwrap()
            .is_success());
        assert!(!tool
            .execute(args.replace("working", "complete").into(), &ctx)
            .await
            .unwrap()
            .is_success());
        ctx.cancel_token.cancel();
        assert!(!tool
            .execute(ToolArguments::new(args), &ctx)
            .await
            .unwrap()
            .is_success());
    }
}
