use crate::config::NetPosture;
use crate::protocol::shared::*;
use crate::tool::ToolPresentation;
use serde::{Deserialize, Serialize};

/// Action kinds the AI's web_panel tool asks the panel to perform on the
/// rendered Shadow-DOM page.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PanelActionKind {
    /// Render self-contained HTML supplied in `value`, without a local server.
    RenderHtml,
    Click,
    Fill,
    Extract,
    /// Capture a PNG screenshot of the current page. The client replies with
    /// a `PanelSnapshot` carrying `image` (base64 PNG data + name).
    Screenshot,
    Eval,
}

/// Messages from server to client
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum ServerMessage {
    /// Discard partial text/reasoning from the current model turn, not history.
    #[serde(rename = "stream_reset")]
    StreamReset { session_id: String },
    /// None clears the transient retry indicator once connected or stopped.
    #[serde(rename = "connection_retry")]
    ConnectionRetry {
        session_id: String,
        status: Option<ConnectionRetryStatus>,
    },

    #[serde(rename = "authenticated")]
    Authenticated {
        session_id: String,
        model: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        thinking_level: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        #[serde(default)]
        history_replay_expected: bool,
    },

    #[serde(rename = "message_chunk")]
    MessageChunk {
        content: String,
        /// Absent on older servers. Missing must not reject the whole chunk.
        #[serde(default)]
        reasoning: Option<String>,
        /// The session this chunk belongs to. Empty on older servers; a client
        /// that cannot tell falls back to its own streaming-session guess.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

    #[serde(rename = "tool_call")]
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
        /// See `MessageChunk::session_id`.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

    /// Streaming tool argument text — sent as LLM generates tool call arguments
    #[serde(rename = "tool_text_delta")]
    ToolTextDelta {
        call_id: String,
        name: String,
        text: String,
        /// See `MessageChunk::session_id`.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

    #[serde(rename = "tool_result")]
    ToolResult {
        call_id: String,
        output: String,
        success: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        presentation: Option<ToolPresentation>,
        /// See `MessageChunk::session_id`.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

    /// Incremental tool output streamed during long-running execution
    #[serde(rename = "tool_progress")]
    ToolProgress {
        call_id: String,
        output_chunk: String,
        /// See `MessageChunk::session_id`.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

    #[serde(rename = "message_complete")]
    MessageComplete {
        message_id: String,
        usage: TokenUsage,
        /// See `MessageChunk::session_id`.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

    /// The durable session entry for a live user or assistant message.
    #[serde(rename = "entry_persisted")]
    EntryPersisted {
        session_id: String,
        role: crate::message::MessageRole,
        entry_id: String,
        content: String,
    },

    #[serde(rename = "processing_status")]
    ProcessingStatus {
        active: bool,
        queued: usize,
        /// See `MessageChunk::session_id`.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

    /// Final completion of the entire interaction (stops the spinner)
    #[serde(rename = "interaction_complete")]
    InteractionComplete {
        usage: TokenUsage,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },

    #[serde(rename = "interaction_interrupted")]
    InteractionInterrupted,

    #[serde(rename = "error")]
    Error { code: ErrorCode, message: String },

    /// Something the reader should see once and then forget — an archive that
    /// kept a worktree behind, say. Not an error: nothing was refused, no turn
    /// stopped, and there is nothing to fix in the chat.
    #[serde(rename = "notice")]
    Notice { message: String },

    /// The engine folded finished work into a summary by itself.
    ///
    /// Not an error and not a message: the transcript below this point is the
    /// summary plus whatever stayed verbatim, so a reader who is not told
    /// otherwise sees messages disappear with no explanation. The token pair is
    /// what makes the notice worth reading — "folded 40 messages" is noise,
    /// "148.2k → 6.1k" is the context the fold released.
    #[serde(rename = "context_compacted")]
    ContextCompacted {
        session_id: String,
        /// Messages the summary replaced.
        folded_messages: usize,
        /// Messages after the fold point that stayed verbatim.
        kept_messages: usize,
        /// What the request cost before the fold.
        tokens_before: u32,
        /// What it costs after — the part that answers "was that worth it?".
        tokens_after: u32,
        /// Why it folded: a completed checklist step, or window pressure.
        reason: String,
    },

    #[serde(rename = "history")]
    History {
        role: crate::message::MessageRole,
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_calls: Option<Vec<ToolCallInfo>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_call_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_presentation: Option<ToolPresentation>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_success: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        entry_index: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        created_at: Option<String>,
    },

    /// Batched history entries for faster session loading
    #[serde(rename = "history_batch")]
    HistoryBatch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        entries: Vec<HistoryEntry>,
    },
    #[serde(rename = "pong")]
    Pong,

    /// Tree data for conversation visualization
    #[serde(rename = "tree_data")]
    TreeData { nodes: Vec<TreeNode> },

    /// List of sessions for history view
    #[serde(rename = "sessions_list")]
    SessionsList { sessions: Vec<SessionSummaryData> },

    /// List of available models for the active provider
    #[serde(rename = "models_list")]
    ModelsList {
        models: Vec<ModelSummaryData>,
        current_model: String,
    },

    /// Active model changed
    #[serde(rename = "model_changed")]
    ModelChanged { provider: String, model_id: String },

    /// List of available tools
    #[serde(rename = "tools_list")]
    ToolsList { tools: Vec<String> },

    /// Provider management
    #[serde(rename = "providers_list")]
    ProvidersList {
        providers: Vec<crate::config::ProviderSummary>,
    },

    #[serde(rename = "provider_added")]
    ProviderAdded { name: String },

    #[serde(rename = "provider_removed")]
    ProviderRemoved { name: String },

    /// A provider's cached model catalog was (re)populated. Emitted after
    /// `add_provider` auto-refresh and after `refresh_models`.
    #[serde(rename = "provider_models_refreshed")]
    ProviderModelsRefreshed {
        provider_name: String,
        models: Vec<ModelSummaryData>,
    },

    /// Session management
    #[serde(rename = "session_deleted")]
    SessionDeleted { session_id: String },

    #[serde(rename = "all_sessions_deleted")]
    AllSessionsDeleted,

    /// Fork completed successfully
    #[serde(rename = "fork_completed")]
    ForkCompleted {
        new_session_id: String,
        parent_session_id: String,
        entry_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent_name: Option<String>,
    },

    /// Message was edited — history will replay from that point
    #[serde(rename = "message_edited")]
    MessageEdited { entry_id: String },

    /// Background task lifecycle update
    #[serde(rename = "task_event")]
    TaskEvent { event: TaskEventPayload },

    /// Background task snapshot
    #[serde(rename = "task_snapshot")]
    TaskSnapshot { snapshot: TaskSnapshotPayload },

    /// Navigate the client's local browser panel to the given URL. The
    /// frontend replies with a `PanelActionAck` (correlated via
    /// `request_id`) once the page has loaded (or failed to load).
    #[serde(rename = "panel_navigate")]
    PanelNavigate {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        url: String,
        title: String,
    },

    #[serde(rename = "panel_cancel")]
    PanelCancel {
        request_id: String,
        session_id: String,
    },

    /// Ask the browser panel to perform a DOM action on the rendered page
    /// (click, fill an input, extract text/html, or run gated JS). The frontend
    /// replies with a `PanelActionAck` (and, for extract, a `PanelSnapshot`),
    /// correlated via `request_id`.
    #[serde(rename = "panel_tool_command")]
    PanelToolCommand {
        request_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        action: PanelActionKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        js: Option<String>,
    },

    /// Artifact version history sent on session load for undo/redo navigation
    #[serde(rename = "artifact_version_history")]
    ArtifactVersionHistory {
        versions: Vec<crate::session::ArtifactVersion>,
    },

    /// A message was removed — frontend should truncate its message list
    #[serde(rename = "message_removed")]
    MessageRemoved { entry_id: String },

    /// ri-cage enforcement audit event (denials observed by the eBPF LSM).
    /// Streamed to the desktop app's audit view. `session_id` is `None`
    /// when the event could not be attributed to a provisioned session.
    #[serde(rename = "cage_audit_event")]
    CageAuditEvent {
        session_id: Option<String>,
        hook: String,
        denied: bool,
        path: String,
        pid: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        ts: Option<String>,
        /// Tool attribution carried by spawn records (plan §6.4); None
        /// for raw eBPF denial events.
        #[serde(skip_serializing_if = "Option::is_none")]
        tool: Option<String>,
    },

    /// The current cage net posture (server setting).
    #[serde(rename = "net_posture")]
    NetPosture { posture: NetPosture },

    /// The current editable cage-policy defaults (server setting).
    #[serde(rename = "cage_settings")]
    CageSettings {
        #[serde(flatten)]
        settings: CagePolicySettings,
    },

    /// Effective execution access policy for a session (emitted on attach, update, or auto-relock).
    #[serde(rename = "session_access_updated")]
    SessionAccessUpdated {
        session_id: String,
        policy: SessionAccessPolicy,
        /// Effective working directory used for bash commands in this session.
        #[serde(default)]
        effective_cwd: String,
    },

    // ── Usage & Balance ────────────────────────────────────────────────
    #[serde(rename = "usage_data")]
    UsageData {
        total_prompt_tokens: u64,
        total_completion_tokens: u64,
        cache_hit_tokens: u64,
        cache_miss_tokens: u64,
        #[serde(default)]
        request_count: u64,
        #[serde(default)]
        model_costs: Vec<crate::protocol::shared::ModelUsageCost>,
        #[serde(default)]
        daily: Vec<crate::protocol::shared::DailyUsage>,
        #[serde(default)]
        recent: Vec<crate::protocol::shared::UsageLogEntry>,
    },

    #[serde(rename = "balance_data")]
    BalanceData {
        provider_balance: Vec<crate::protocol::shared::ProviderBalance>,
    },

    /// One entry per provider, each carrying both rolling windows. `generated_at`
    /// is the server clock the windows were summed at, in unix seconds, so the
    /// page can say how stale it is instead of guessing.
    #[serde(rename = "limits_data")]
    LimitsData {
        #[serde(default)]
        plans: Vec<crate::protocol::shared::PlanLimits>,
        #[serde(default)]
        generated_at: i64,
    },

    // ── Workspaces / Todos / Inbox / Search (P2 desktop plan) ───────────
    #[serde(rename = "workspaces_list")]
    WorkspacesList {
        workspaces: Vec<crate::protocol::workspace::WorkspaceSummary>,
    },

    #[serde(rename = "workspace_snapshot")]
    WorkspaceSnapshot {
        workspace: crate::protocol::workspace::WorkspaceData,
    },

    /// A GitHub publish finished for a workspace.
    #[serde(rename = "github_push")]
    GithubPush {
        workspace_id: String,
        message: String,
    },

    /// The user must enter `user_code` at `verification_uri`.
    #[serde(rename = "github_login")]
    GithubLogin {
        user_code: String,
        verification_uri: String,
    },

    /// GitHub accepted the stored token for this login.
    #[serde(rename = "github_account")]
    GithubAccount { login: String },

    /// Repositories owned by the approved GitHub account.
    #[serde(rename = "github_repos")]
    GithubRepos { repos: Vec<String> },

    #[serde(rename = "workspace_updated")]
    WorkspaceUpdated {
        workspace: crate::protocol::workspace::WorkspaceSummary,
    },

    #[serde(rename = "workspace_sessions")]
    WorkspaceSessions {
        workspace_id: String,
        sessions: Vec<crate::protocol::workspace::WorkspaceSession>,
    },

    /// Directory listing for the server directory picker. `parent` is the
    /// directory above `path` (None when `path` is the server home).
    #[serde(rename = "server_directories")]
    ServerDirectories {
        path: String,
        parent: Option<String>,
        entries: Vec<crate::protocol::workspace::ServerDirectoryEntry>,
    },

    /// An SSH workspace command reached its machine. `home` is the remote home
    /// directory, and the picker's first step opens there, so `path` and
    /// `entries` are that directory's listing.
    #[serde(rename = "ssh_connected")]
    SshConnected {
        command: String,
        home: String,
        path: String,
        parent: Option<String>,
        entries: Vec<crate::protocol::workspace::ServerDirectoryEntry>,
    },

    /// Remote directory listing for the SSH folder picker. `parent` is the
    /// directory above `path` (None at the remote root).
    #[serde(rename = "remote_directories")]
    RemoteDirectories {
        command: String,
        path: String,
        parent: Option<String>,
        entries: Vec<crate::protocol::workspace::ServerDirectoryEntry>,
    },

    /// `ConnectSsh`, `ListRemoteDirectories` or `RegisterSshWorkspace` failed.
    /// `message` is safe to show: it is ssh's own stderr, trimmed.
    #[serde(rename = "ssh_operation_failed")]
    SshOperationFailed { code: ErrorCode, message: String },

    #[serde(rename = "workspace_files_list_v2")]
    WorkspaceFilesListV2 {
        workspace_id: String,
        files: Vec<crate::protocol::workspace::WorkspaceFileData>,
    },

    #[serde(rename = "workspace_files_updated")]
    WorkspaceFilesUpdated { workspace_id: String },
    /// A GitHub workspace/login operation failed. Carries the original
    /// `ErrorCode` and display message without a `"github "` prefix.
    GithubOperationFailed { code: ErrorCode, message: String },
    /// `NewSessionInWorkspace` was refused before changing any state.
    SessionInWorkspaceCreationFailed { code: ErrorCode, message: String },
    WorkspaceFileActionFailed {
        action: crate::protocol::workspace::WorkspaceFileAction,
        #[serde(skip_serializing_if = "Option::is_none")]
        file_name: Option<String>,
        message: String,
    },

    #[serde(rename = "todos_list")]
    TodosList {
        workspace_id: String,
        todos: Vec<crate::protocol::workspace::TodoData>,
    },

    #[serde(rename = "todo_update")]
    TodoUpdate {
        todo: crate::protocol::workspace::TodoData,
    },

    #[serde(rename = "todo_deleted")]
    TodoDeleted {
        todo_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        workspace_id: Option<String>,
    },

    #[serde(rename = "search_results")]
    SearchResults {
        query: String,
        results: Vec<crate::protocol::workspace::SearchResult>,
    },

    #[serde(rename = "mention_matches")]
    MentionMatches {
        matches: Vec<crate::protocol::workspace::MentionMatch>,
    },

    #[serde(rename = "context_versions")]
    ContextVersions {
        workspace_id: String,
        versions: Vec<crate::protocol::workspace::ContextVersion>,
    },

    /// Current `agents.md` at the workspace directory root.
    #[serde(rename = "agents_md")]
    AgentsMd {
        workspace_id: String,
        content: String,
    },

    /// Global server defaults (model + thinking) and whether a search key is
    /// stored. The key itself is never sent to a client.
    #[serde(rename = "server_config")]
    ServerConfig {
        default_model: String,
        default_thinking_level: String,
        #[serde(default)]
        serper_configured: bool,
    },

    /// Current tracked undo/redo history for a session.
    #[serde(rename = "undo_history")]
    UndoHistory {
        session_id: String,
        turns: Vec<crate::protocol::undo::UndoTurnSummary>,
    },

    /// Outcome of an undo or redo request along with refreshed history.
    #[serde(rename = "undo_result")]
    UndoResult {
        result: crate::protocol::undo::UndoActionResult,
        turns: Vec<crate::protocol::undo::UndoTurnSummary>,
    },
}

impl ServerMessage {
    /// Create an authenticated message
    pub fn authenticated(session_id: impl Into<String>, model: impl Into<String>) -> Self {
        Self::Authenticated {
            session_id: session_id.into(),
            model: model.into(),
            thinking_level: None,
            agent_id: None,
            history_replay_expected: false,
        }
    }

    /// Create an authenticated message with thinking level
    pub fn authenticated_with_thinking(
        session_id: impl Into<String>,
        model: impl Into<String>,
        thinking_level: impl Into<String>,
        agent_id: Option<String>,
        history_replay_expected: bool,
    ) -> Self {
        Self::Authenticated {
            session_id: session_id.into(),
            model: model.into(),
            thinking_level: Some(thinking_level.into()),
            agent_id,
            history_replay_expected,
        }
    }

    /// Create a message chunk
    pub fn chunk(session_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self::MessageChunk {
            content: content.into(),
            reasoning: None,
            session_id: session_id.into(),
        }
    }

    /// Create a message chunk with reasoning
    pub fn chunk_with_reasoning(
        session_id: impl Into<String>,
        content: impl Into<String>,
        reasoning: impl Into<String>,
    ) -> Self {
        Self::MessageChunk {
            content: content.into(),
            reasoning: Some(reasoning.into()),
            session_id: session_id.into(),
        }
    }

    /// Create a tool call message
    pub fn tool_call(
        session_id: impl Into<String>,
        call_id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self::ToolCall {
            call_id: call_id.into(),
            name: name.into(),
            arguments: arguments.into(),
            session_id: session_id.into(),
        }
    }

    /// Create a streaming tool text delta for incremental content streaming
    pub fn tool_text_delta(
        session_id: impl Into<String>,
        call_id: impl Into<String>,
        name: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self::ToolTextDelta {
            call_id: call_id.into(),
            name: name.into(),
            text: text.into(),
            session_id: session_id.into(),
        }
    }

    /// Create a tool result message
    pub fn tool_result(
        session_id: impl Into<String>,
        call_id: impl Into<String>,
        output: impl Into<String>,
        success: bool,
        presentation: Option<ToolPresentation>,
    ) -> Self {
        Self::ToolResult {
            call_id: call_id.into(),
            output: output.into(),
            success,
            presentation,
            session_id: session_id.into(),
        }
    }

    /// Create a message complete message (intermediate, doesn't stop spinner)
    pub fn complete(
        session_id: impl Into<String>,
        message_id: impl Into<String>,
        usage: TokenUsage,
    ) -> Self {
        Self::MessageComplete {
            message_id: message_id.into(),
            usage,
            session_id: session_id.into(),
        }
    }

    /// Create an incremental tool-output message
    pub fn tool_progress(
        session_id: impl Into<String>,
        call_id: impl Into<String>,
        output_chunk: impl Into<String>,
    ) -> Self {
        Self::ToolProgress {
            call_id: call_id.into(),
            output_chunk: output_chunk.into(),
            session_id: session_id.into(),
        }
    }

    pub fn processing_status(session_id: impl Into<String>, active: bool, queued: usize) -> Self {
        Self::ProcessingStatus {
            active,
            queued,
            session_id: session_id.into(),
        }
    }

    /// Create an interaction complete message (final, stops the spinner)
    pub fn interaction_complete(usage: TokenUsage) -> Self {
        Self::InteractionComplete {
            usage,
            model: None,
            provider: None,
            session_id: None,
        }
    }

    pub fn interaction_complete_attributed(
        usage: TokenUsage,
        model: impl Into<String>,
        provider: Option<String>,
        session_id: Option<String>,
    ) -> Self {
        Self::InteractionComplete {
            usage,
            model: Some(model.into()),
            provider,
            session_id,
        }
    }

    pub fn interaction_interrupted() -> Self {
        Self::InteractionInterrupted
    }

    /// Create an error message
    pub fn error(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            code,
            message: message.into(),
        }
    }

    /// Create a transient reader-facing notice (rendered as a toast)
    pub fn notice(message: impl Into<String>) -> Self {
        Self::Notice {
            message: message.into(),
        }
    }

    /// Create a pong message
    pub fn pong() -> Self {
        Self::Pong
    }

    pub fn models_list(models: Vec<ModelSummaryData>, current_model: impl Into<String>) -> Self {
        Self::ModelsList {
            models,
            current_model: current_model.into(),
        }
    }

    pub fn model_changed(provider: impl Into<String>, model_id: impl Into<String>) -> Self {
        Self::ModelChanged {
            provider: provider.into(),
            model_id: model_id.into(),
        }
    }

    /// Create a task event message
    pub fn task_event(event: TaskEventPayload) -> Self {
        Self::TaskEvent { event }
    }

    /// Create a task snapshot message
    pub fn task_snapshot(snapshot: TaskSnapshotPayload) -> Self {
        Self::TaskSnapshot { snapshot }
    }
}

#[cfg(test)]
mod tests {
    #![allow(unused_imports)]
    use super::*;
    use crate::config::ThinkingLevel;
    use crate::protocol::client::ClientMessage;

    #[test]
    fn server_config_reports_key_presence_but_never_the_key() {
        let value = serde_json::to_value(ServerMessage::ServerConfig {
            default_model: "deepseek-v4-pro".into(),
            default_thinking_level: "high".into(),
            serper_configured: true,
        })
        .expect("serialize server_config");
        assert_eq!(value["type"], "server_config");
        assert_eq!(value["payload"]["serper_configured"], true);
        assert!(value["payload"].get("serper_api_key").is_none());
    }

    #[test]
    fn server_config_payloads_without_the_flag_still_parse() {
        // A reader that has the new field must accept a message written before
        // it existed, or an older server breaks a newer desktop.
        let raw = r#"{"type": "server_config",
                      "payload": {"default_model": "m", "default_thinking_level": "low"}}"#;
        match serde_json::from_str::<ServerMessage>(raw).expect("decode legacy payload") {
            ServerMessage::ServerConfig {
                serper_configured, ..
            } => assert!(!serper_configured),
            other => panic!("expected server_config, got {other:?}"),
        }
    }

    #[test]
    fn task_event_serializes_with_expected_type() {
        let msg = ServerMessage::task_event(TaskEventPayload {
            task_id: "task-1".to_string(),
            parent_id: Some("root".to_string()),
            title: "Read parser files".to_string(),
            kind: TaskEventKind::Started,
            status: "in_progress".to_string(),
            progress_pct: Some(20),
            message: Some("Scanning files".to_string()),
            started_at: Some("2026-02-26T22:10:01Z".to_string()),
            updated_at: "2026-02-26T22:10:01Z".to_string(),
            finished_at: None,
            depth: 1,
            session_id: Some("session-1".to_string()),
        });

        let encoded = serde_json::to_string(&msg).expect("serialize task_event");
        let decoded: ServerMessage = serde_json::from_str(&encoded).expect("decode task_event");
        match decoded {
            ServerMessage::TaskEvent { event } => {
                assert_eq!(event.task_id, "task-1");
                assert_eq!(event.kind, TaskEventKind::Started);
            }
            other => panic!("expected task_event, got {other:?}"),
        }
    }

    #[test]
    fn task_event_deserializes_from_json() {
        let raw = serde_json::to_string(&ServerMessage::task_event(TaskEventPayload {
            task_id: "task-123".to_string(),
            parent_id: Some("task-root".to_string()),
            title: "Read parser files".to_string(),
            kind: TaskEventKind::Started,
            status: "in_progress".to_string(),
            progress_pct: Some(10),
            message: Some("Scanning slash parser".to_string()),
            started_at: Some("2026-02-26T22:10:01Z".to_string()),
            updated_at: "2026-02-26T22:10:01Z".to_string(),
            finished_at: None,
            depth: 1,
            session_id: Some("abc".to_string()),
        }))
        .unwrap();
        let msg: ServerMessage = serde_json::from_str(&raw).expect("deserialize task_event");
        match msg {
            ServerMessage::TaskEvent { event } => {
                assert_eq!(event.task_id, "task-123");
                assert_eq!(event.kind, TaskEventKind::Started);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn task_snapshot_roundtrip() {
        let msg = ServerMessage::task_snapshot(TaskSnapshotPayload {
            session_id: Some("s1".to_string()),
            tasks: vec![],
            summary: TaskSummaryPayload {
                total: 0,
                pending: 0,
                in_progress: 0,
                completed: 0,
                failed: 0,
            },
        });

        let encoded = serde_json::to_string(&msg).expect("serialize snapshot");
        let decoded: ServerMessage = serde_json::from_str(&encoded).expect("deserialize snapshot");
        match decoded {
            ServerMessage::TaskSnapshot { snapshot } => {
                assert_eq!(snapshot.session_id.as_deref(), Some("s1"));
                assert_eq!(snapshot.summary.total, 0);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn models_messages_roundtrip() {
        let msg = ServerMessage::models_list(
            vec![ModelSummaryData {
                id: "model-a".to_string(),
                provider: "lmstudio".to_string(),
                owned_by: Some("team".to_string()),
                context_window: None,
                max_tokens: None,
                capabilities: None,
            }],
            "model-a",
        );
        let value = serde_json::to_value(msg).expect("serialize models_list");
        assert_eq!(value["type"], "models_list");
        assert_eq!(value["payload"]["current_model"], "model-a");

        let set_model = ClientMessage::set_model("model-b");
        let value = serde_json::to_value(set_model).expect("serialize set_model");
        assert_eq!(value["type"], "set_model");
        assert_eq!(value["payload"]["model_id"], "model-b");
    }

    #[test]
    fn thinking_messages_roundtrip() {
        let set_thinking = ClientMessage::set_thinking_level(ThinkingLevel::Medium);
        let value = serde_json::to_value(set_thinking).expect("serialize set_thinking_level");
        assert_eq!(value["type"], "set_thinking_level");
        assert_eq!(value["payload"]["level"], "medium");
    }

    #[test]
    fn interrupt_and_processing_status_roundtrip() {
        let interrupt = ClientMessage::interrupt();
        let interrupt_value = serde_json::to_value(interrupt).expect("serialize interrupt");
        assert_eq!(interrupt_value["type"], "interrupt");

        let status = ServerMessage::processing_status("s", true, 3);
        let status_value = serde_json::to_value(status).expect("serialize processing_status");
        assert_eq!(status_value["type"], "processing_status");
        assert_eq!(status_value["payload"]["active"], true);
        assert_eq!(status_value["payload"]["queued"], 3);

        let interrupted = ServerMessage::interaction_interrupted();
        let interrupted_value =
            serde_json::to_value(interrupted).expect("serialize interaction_interrupted");
        assert_eq!(interrupted_value["type"], "interaction_interrupted");
    }
    #[test]
    fn stream_reset_roundtrip() {
        let message = ServerMessage::StreamReset {
            session_id: "s".into(),
        };
        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["type"], "stream_reset");
        assert!(
            matches!(serde_json::from_value::<ServerMessage>(json).unwrap(), ServerMessage::StreamReset { session_id } if session_id == "s")
        );
    }

    #[test]
    fn connection_retry_roundtrip() {
        for status in [
            None,
            Some(ConnectionRetryStatus {
                attempt: 2,
                max_attempts: 4,
                delay_ms: 1000,
                reason: "Connection failed".into(),
            }),
        ] {
            let message = ServerMessage::ConnectionRetry {
                session_id: "s".into(),
                status: status.clone(),
            };
            let json = serde_json::to_value(message).unwrap();
            assert_eq!(json["type"], "connection_retry");
            let decoded: ServerMessage = serde_json::from_value(json).unwrap();
            assert!(
                matches!(decoded, ServerMessage::ConnectionRetry { session_id, status: actual } if session_id == "s" && actual == status)
            );
        }
    }

    #[test]
    fn session_access_updated_roundtrip() {
        let policy = SessionAccessPolicy::full_host(HostAccessScope::Session, true);
        let msg = ServerMessage::SessionAccessUpdated {
            session_id: "s-host".into(),
            policy: policy.clone(),
            effective_cwd: "/Users/me".into(),
        };
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(json["type"], "session_access_updated");
        let ServerMessage::SessionAccessUpdated {
            session_id,
            policy: actual_policy,
            effective_cwd,
        } = serde_json::from_value(json).unwrap()
        else {
            panic!("expected session_access_updated");
        };
        assert_eq!(session_id, "s-host");
        assert_eq!(actual_policy, policy);
        assert_eq!(effective_cwd, "/Users/me");
    }

    #[test]
    fn undo_server_messages_roundtrip() {
        use crate::protocol::{
            UndoActionResult, UndoChangeKind, UndoConflict, UndoFileChangeSummary, UndoStepSummary,
            UndoTurnSummary,
        };
        let turn = UndoTurnSummary {
            turn_id: "turn-1".into(),
            session_id: "s-1".into(),
            workspace: "/tmp/ws".into(),
            label: "Refactor parser".into(),
            created_at: "2026-11-27T01:00:00Z".into(),
            undone: false,
            file_count: 1,
            steps: vec![UndoStepSummary {
                step_id: 7,
                tool: "write".into(),
                label: "write src/lib.rs".into(),
                created_at: "2026-11-27T01:00:01Z".into(),
                undone: false,
                changes: vec![UndoFileChangeSummary {
                    id: 1,
                    rel_path: "src/lib.rs".into(),
                    kind: UndoChangeKind::Modified,
                    undone: false,
                    bytes_delta: 42,
                }],
            }],
        };

        let history_msg = ServerMessage::UndoHistory {
            session_id: "s-1".into(),
            turns: vec![turn.clone()],
        };
        let encoded = serde_json::to_value(&history_msg).unwrap();
        assert_eq!(encoded["type"], "undo_history");
        let ServerMessage::UndoHistory { session_id, turns } =
            serde_json::from_value(encoded).unwrap()
        else {
            panic!("expected undo_history");
        };
        assert_eq!(session_id, "s-1");
        assert_eq!(turns, vec![turn.clone()]);

        let result_msg = ServerMessage::UndoResult {
            result: UndoActionResult {
                ok: false,
                session_id: "s-1".into(),
                action: "undo_turn".into(),
                reverted_files: vec![],
                conflicts: vec![UndoConflict {
                    rel_path: "src/lib.rs".into(),
                    reason: "File was modified outside this session".into(),
                }],
                message: "Conflict detected".into(),
            },
            turns: vec![turn],
        };
        let encoded = serde_json::to_value(&result_msg).unwrap();
        assert_eq!(encoded["type"], "undo_result");
        let ServerMessage::UndoResult { result, turns } = serde_json::from_value(encoded).unwrap()
        else {
            panic!("expected undo_result");
        };
        assert!(!result.ok);
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(turns.len(), 1);
    }
}
