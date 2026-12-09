use crate::config::NetPosture;
use crate::protocol::shared::*;
use crate::tool::ToolPresentation;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PanelActionKind {
    RenderHtml,
    Click,
    Fill,
    Extract,
    Screenshot,
    Eval,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum ServerMessage {
    #[serde(rename = "stream_reset")]
    StreamReset {
        session_id: String,
    },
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
        #[serde(default)]
        reasoning: Option<String>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

    #[serde(rename = "tool_call")]
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

    #[serde(rename = "tool_text_delta")]
    ToolTextDelta {
        call_id: String,
        name: String,
        text: String,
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
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

    #[serde(rename = "tool_progress")]
    ToolProgress {
        call_id: String,
        output_chunk: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

    #[serde(rename = "message_complete")]
    MessageComplete {
        message_id: String,
        usage: TokenUsage,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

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
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },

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
    Error {
        code: ErrorCode,
        message: String,
    },

    #[serde(rename = "notice")]
    Notice {
        message: String,
    },

    #[serde(rename = "context_compacted")]
    ContextCompacted {
        session_id: String,
        folded_messages: usize,
        kept_messages: usize,
        tokens_before: u32,
        tokens_after: u32,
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

    #[serde(rename = "history_batch")]
    HistoryBatch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        entries: Vec<HistoryEntry>,
    },
    #[serde(rename = "pong")]
    Pong,

    #[serde(rename = "tree_data")]
    TreeData {
        nodes: Vec<TreeNode>,
    },

    #[serde(rename = "sessions_list")]
    SessionsList {
        sessions: Vec<SessionSummaryData>,
    },

    #[serde(rename = "models_list")]
    ModelsList {
        models: Vec<ModelSummaryData>,
        current_model: String,
    },

    #[serde(rename = "model_changed")]
    ModelChanged {
        provider: String,
        model_id: String,
    },

    #[serde(rename = "tools_list")]
    ToolsList {
        tools: Vec<String>,
    },

    #[serde(rename = "providers_list")]
    ProvidersList {
        providers: Vec<crate::config::ProviderSummary>,
    },

    #[serde(rename = "provider_added")]
    ProviderAdded {
        name: String,
    },

    #[serde(rename = "provider_removed")]
    ProviderRemoved {
        name: String,
    },

    #[serde(rename = "provider_models_refreshed")]
    ProviderModelsRefreshed {
        provider_name: String,
        models: Vec<ModelSummaryData>,
    },

    #[serde(rename = "session_deleted")]
    SessionDeleted {
        session_id: String,
    },

    #[serde(rename = "all_sessions_deleted")]
    AllSessionsDeleted,

    #[serde(rename = "fork_completed")]
    ForkCompleted {
        new_session_id: String,
        parent_session_id: String,
        entry_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent_name: Option<String>,
    },

    #[serde(rename = "message_edited")]
    MessageEdited {
        entry_id: String,
    },

    #[serde(rename = "task_event")]
    TaskEvent {
        event: TaskEventPayload,
    },

    #[serde(rename = "task_snapshot")]
    TaskSnapshot {
        snapshot: TaskSnapshotPayload,
    },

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

    #[serde(rename = "artifact_version_history")]
    ArtifactVersionHistory {
        versions: Vec<crate::session::ArtifactVersion>,
    },

    #[serde(rename = "message_removed")]
    MessageRemoved {
        entry_id: String,
    },

    #[serde(rename = "cage_audit_event")]
    CageAuditEvent {
        session_id: Option<String>,
        hook: String,
        denied: bool,
        path: String,
        pid: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        ts: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool: Option<String>,
    },

    #[serde(rename = "net_posture")]
    NetPosture {
        posture: NetPosture,
    },

    #[serde(rename = "cage_settings")]
    CageSettings {
        #[serde(flatten)]
        settings: CagePolicySettings,
    },

    #[serde(rename = "session_access_updated")]
    SessionAccessUpdated {
        session_id: String,
        policy: SessionAccessPolicy,
        #[serde(default)]
        effective_cwd: String,
    },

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

    #[serde(rename = "limits_data")]
    LimitsData {
        #[serde(default)]
        plans: Vec<crate::protocol::shared::PlanLimits>,
        #[serde(default)]
        generated_at: i64,
    },

    #[serde(rename = "workspaces_list")]
    WorkspacesList {
        workspaces: Vec<crate::protocol::workspace::WorkspaceSummary>,
    },

    #[serde(rename = "workspace_snapshot")]
    WorkspaceSnapshot {
        workspace: crate::protocol::workspace::WorkspaceData,
    },

    #[serde(rename = "github_push")]
    GithubPush {
        workspace_id: String,
        message: String,
    },

    #[serde(rename = "github_login")]
    GithubLogin {
        user_code: String,
        verification_uri: String,
    },

    #[serde(rename = "github_account")]
    GithubAccount {
        login: String,
    },

    #[serde(rename = "github_repos")]
    GithubRepos {
        repos: Vec<String>,
    },

    #[serde(rename = "workspace_updated")]
    WorkspaceUpdated {
        workspace: crate::protocol::workspace::WorkspaceSummary,
    },

    #[serde(rename = "workspace_sessions")]
    WorkspaceSessions {
        workspace_id: String,
        sessions: Vec<crate::protocol::workspace::WorkspaceSession>,
    },

    #[serde(rename = "server_directories")]
    ServerDirectories {
        path: String,
        parent: Option<String>,
        entries: Vec<crate::protocol::workspace::ServerDirectoryEntry>,
    },

    #[serde(rename = "ssh_connected")]
    SshConnected {
        command: String,
        home: String,
        path: String,
        parent: Option<String>,
        entries: Vec<crate::protocol::workspace::ServerDirectoryEntry>,
    },

    #[serde(rename = "remote_directories")]
    RemoteDirectories {
        command: String,
        path: String,
        parent: Option<String>,
        entries: Vec<crate::protocol::workspace::ServerDirectoryEntry>,
    },

    #[serde(rename = "ssh_operation_failed")]
    SshOperationFailed {
        code: ErrorCode,
        message: String,
    },

    #[serde(rename = "workspace_files_list_v2")]
    WorkspaceFilesListV2 {
        workspace_id: String,
        files: Vec<crate::protocol::workspace::WorkspaceFileData>,
    },

    #[serde(rename = "workspace_files_updated")]
    WorkspaceFilesUpdated {
        workspace_id: String,
    },

    /// Answer to `workspace_file_action` / `get_workspace_diff`: the raw
    /// working-tree diff, or `is_git_repo: false` when there is no repository.
    #[serde(rename = "workspace_diff")]
    WorkspaceDiff {
        diff: crate::protocol::workspace::WorkspaceDiffData,
    },
    GithubOperationFailed {
        code: ErrorCode,
        message: String,
    },
    SessionInWorkspaceCreationFailed {
        code: ErrorCode,
        message: String,
    },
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

    #[serde(rename = "agents_md")]
    AgentsMd {
        workspace_id: String,
        content: String,
    },

    #[serde(rename = "server_config")]
    ServerConfig {
        default_model: String,
        default_thinking_level: String,
        #[serde(default)]
        serper_configured: bool,
    },

    #[serde(rename = "undo_history")]
    UndoHistory {
        session_id: String,
        turns: Vec<crate::protocol::undo::UndoTurnSummary>,
    },

    #[serde(rename = "undo_result")]
    UndoResult {
        result: crate::protocol::undo::UndoActionResult,
        turns: Vec<crate::protocol::undo::UndoTurnSummary>,
    },
}

impl ServerMessage {
    pub fn authenticated(session_id: impl Into<String>, model: impl Into<String>) -> Self {
        Self::Authenticated {
            session_id: session_id.into(),
            model: model.into(),
            thinking_level: None,
            agent_id: None,
            history_replay_expected: false,
        }
    }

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

    pub fn chunk(session_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self::MessageChunk {
            content: content.into(),
            reasoning: None,
            session_id: session_id.into(),
        }
    }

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

    pub fn error(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            code,
            message: message.into(),
        }
    }

    pub fn notice(message: impl Into<String>) -> Self {
        Self::Notice {
            message: message.into(),
        }
    }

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

    pub fn task_event(event: TaskEventPayload) -> Self {
        Self::TaskEvent { event }
    }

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
    fn workspace_diff_response_roundtrips() {
        let diff = crate::protocol::workspace::WorkspaceDiffData {
            workspace_id: "ws-1".into(),
            is_git_repo: true,
            root_dir: "/repos/project".into(),
            branch: Some("ri/session-1".into()),
            diff: "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n"
                .into(),
            stat: " a.txt | 2 +-\n 1 file changed, 1 insertion(+), 1 deletion(-)\n".into(),
            untracked: vec!["notes.txt".into()],
            truncated: false,
            error: None,
        };
        let encoded = serde_json::to_value(ServerMessage::WorkspaceDiff { diff: diff.clone() })
            .expect("serialize workspace_diff");
        assert_eq!(encoded["type"], "workspace_diff");
        assert_eq!(encoded["payload"]["diff"]["workspace_id"], "ws-1");
        assert_eq!(encoded["payload"]["diff"]["is_git_repo"], true);
        assert_eq!(encoded["payload"]["diff"]["root_dir"], "/repos/project");
        assert_eq!(encoded["payload"]["diff"]["branch"], "ri/session-1");
        assert_eq!(encoded["payload"]["diff"]["truncated"], false);
        assert!(encoded["payload"]["diff"].get("error").is_none());

        match serde_json::from_value(encoded).expect("decode workspace_diff") {
            ServerMessage::WorkspaceDiff { diff: decoded } => assert_eq!(decoded, diff),
            other => panic!("expected workspace_diff, got {other:?}"),
        }
    }

    #[test]
    fn workspace_diff_tolerates_a_minimal_payload() {
        let raw = r#"{"type": "workspace_diff",
                      "payload": {"diff": {"workspace_id": "ws-1", "is_git_repo": false}}}"#;
        match serde_json::from_str::<ServerMessage>(raw).expect("decode a non-repository answer") {
            ServerMessage::WorkspaceDiff { diff } => {
                assert!(!diff.is_git_repo);
                assert!(diff.diff.is_empty());
                assert!(diff.untracked.is_empty());
                assert!(!diff.truncated);
                assert!(diff.branch.is_none() && diff.error.is_none());
            }
            other => panic!("expected workspace_diff, got {other:?}"),
        }
    }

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
