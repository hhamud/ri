//! Runtime values shared between the engine crates.

#[derive(Debug, Clone)]
pub struct PendingToolCall {
    pub call_id: String,
    pub tool_name: String,
    pub args: ri_sdk::extension::ToolArguments,
}

#[derive(Debug, Clone)]
pub struct ToolExecOutcome {
    pub output: String,
    pub success: bool,
    pub image_attachments: Vec<ri_sdk::extension::ToolImageAttachment>,
}
