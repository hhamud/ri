use crate::tool::ToolPresentation;

use crate::protocol::shared::TokenUsage;
use crate::session::ToolCallWrapper;

#[derive(Debug, Clone)]
pub enum EngineEvent {
    StreamReset,
    ConnectionRetry {
        status: Option<crate::protocol::shared::ConnectionRetryStatus>,
    },
    Chunk {
        content: String,
    },
    ReasoningChunk {
        content: String,
    },
    ChunkWithReasoning {
        content: String,
        reasoning: String,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    ToolTextDelta {
        call_id: String,
        tool_name: String,
        delta: String,
    },
    ToolProgress {
        call_id: String,
        output_chunk: String,
    },
    ToolResult {
        call_id: String,
        output: String,
        success: bool,
        presentation: Option<ToolPresentation>,
    },
    AssistantMessage {
        content: Option<String>,
        reasoning: Option<String>,
        tool_calls: Option<Vec<ToolCallWrapper>>,
    },
    MessageComplete {
        usage: TokenUsage,
    },
    InteractionComplete {
        usage: TokenUsage,
        model: String,
        provider: Option<String>,
        session_id: Option<String>,
    },
    InteractionInterrupted,
    TaskSnapshot {
        snapshot: crate::protocol::shared::TaskSnapshotPayload,
    },
    TaskEvent {
        event: crate::protocol::shared::TaskEventPayload,
    },
    PanelNavigate {
        request_id: String,
        url: String,
        title: String,
    },
    PanelCancel {
        request_id: String,
    },
    PanelCommand {
        request_id: String,
        action: crate::protocol::server::PanelActionKind,
        selector: Option<String>,
        value: Option<String>,
        js: Option<String>,
    },
    ContextCompacted {
        summary: String,
        folded_messages: usize,
        kept_messages: usize,
        tokens_before: u32,
        tokens_after: u32,
        reason: String,
    },
    ContextOverflow {
        estimated_tokens: usize,
        context_window: usize,
        heaviest: String,
    },
    ContextWindowLearned {
        model: String,
        provider: Option<String>,
        window: usize,
    },
    UserMessage {
        content: String,
    },
}
