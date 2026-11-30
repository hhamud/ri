//! Domain events emitted by the engine during prompt processing.

use crate::tool::ToolPresentation;

use crate::protocol::shared::TokenUsage;
use crate::session::ToolCallWrapper;

/// Domain events emitted by the engine during prompt processing.
/// Server translates to ServerMessage + SessionManager calls.
#[derive(Debug, Clone)]
pub enum EngineEvent {
    /// Discard only the current, uncommitted model response before replaying it.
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
    /// The web_panel tool wants the client's local browser to navigate to a
    /// URL — forward as `PanelNavigate`. The frontend acks via
    /// `PanelActionAck` once the page loads (correlated by `request_id`).
    PanelNavigate {
        request_id: String,
        url: String,
        title: String,
    },
    /// The tool gave up on a panel request — forward as `PanelCancel` so the
    /// frontend abandons late work instead of replying to a dead request.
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
    /// A finished checklist step — or window pressure — folded part of the
    /// transcript into a summary. The session engine persists it as a
    /// `CompactionEntry`, so later turns rebuild the prompt from the summary
    /// instead of the folded transcript.
    ContextCompacted {
        summary: String,
        folded_messages: usize,
        /// Messages after the fold point that were kept verbatim. The server
        /// uses it to anchor the boundary on the right session entry.
        kept_messages: usize,
        tokens_before: u32,
        /// What the request costs after the fold. The client shows what the
        /// fold bought, which is only credible as a before/after pair.
        tokens_after: u32,
        /// Why the fold happened: a completed step, or window pressure.
        reason: String,
    },
    /// The request cannot fit the model window even after compaction.
    ContextOverflow {
        estimated_tokens: usize,
        context_window: usize,
        /// The heaviest messages still in the request, so the error names what
        /// actually did not fit instead of blaming the session wholesale.
        heaviest: String,
    },
    /// A provider refused a request as too long and named the window it
    /// enforces. The server stores it on the model's catalog row, so the next
    /// turn — and every other session on that model — folds under the real
    /// limit instead of learning it again from a rejected request.
    ContextWindowLearned {
        model: String,
        provider: Option<String>,
        window: usize,
    },
    /// Emitted when a steer prompt is injected mid-interaction.
    /// The session engine persists it to the session.
    UserMessage {
        content: String,
    },
}
