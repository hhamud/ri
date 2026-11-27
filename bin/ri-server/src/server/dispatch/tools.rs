//! Tools dispatch handler — list available tools.

use super::session::DispatchCtx;
use ri_sdk::protocol::ServerMessage;

pub(crate) async fn handle_get_tools(ctx: &DispatchCtx<'_>) {
    let tools = ctx.tool_registry.all_names();
    let _ = ctx.tx.send(ServerMessage::ToolsList { tools });
}
