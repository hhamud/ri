use std::collections::HashMap;

use ri_sdk::config::{ProviderSummary, ThinkingLevel};
use ri_sdk::protocol::{
    ModelSummaryData, PromptMode, ServerDirectoryEntry, SessionSummaryData, TokenUsage,
    ToolCallInfo, WorkspaceSummary,
};
use ri_sdk::session::{ArtifactVersion, BrowserPanelState};

use super::model::ToastTone;
use ri_sdk::tool::{ArtifactEvidence, ToolPresentation};

use super::model::{
    AppPage, ArtifactChip, ArtifactState, AuditEventData, CompletionPing, ConnectionStatus,
    ContentBlock, DiffOrigin, FilePreview, FileSort, NetPosture, PdfPanel, ProviderRefreshState,
};

#[derive(Debug, Clone)]
pub struct HistoryReplayMessage {
    pub role: String,
    pub content: String,
    pub tool_calls: Option<Vec<ToolCallInfo>>,
    pub tool_call_id: Option<String>,
    pub reasoning: Option<String>,
    pub tool_presentation: Option<ToolPresentation>,
    pub tool_success: Option<bool>,
    pub entry_index: Option<usize>,
    pub entry_id: Option<String>,
    pub created_at: Option<String>,
    pub content_blocks: Option<Vec<ContentBlock>>,
}

#[derive(Debug, Clone)]
pub enum ChatAction {
    SetStatus {
        status: ConnectionStatus,
    },
    AuditEvent {
        event: AuditEventData,
    },
    SetNetPosture {
        posture: NetPosture,
    },
    SetCageSettings {
        connect_loopback: bool,
    },
    SetCageHostSettings {
        allow_unrestricted_host: bool,
        default_credential_guard: bool,
    },
    CageSettingsLoaded {
        settings: ri_sdk::protocol::CagePolicySettings,
    },
    SessionAccessUpdated {
        session_id: String,
        policy: ri_sdk::protocol::SessionAccessPolicy,
        effective_cwd: String,
    },
    ToggleAccessMenu,
    OpenAccessMenuWithMode {
        mode: ri_sdk::protocol::SessionAccessMode,
    },
    SetAccessDraft {
        policy: ri_sdk::protocol::SessionAccessPolicy,
    },
    SetCageRules {
        rules: Vec<ri_sdk::protocol::CageFsRule>,
    },
    SetCageNotice {
        notice: Option<String>,
    },
    UndoHistoryLoaded {
        session_id: String,
        turns: Vec<ri_sdk::protocol::UndoTurnSummary>,
    },
    UndoResultReceived {
        result: ri_sdk::protocol::UndoActionResult,
        turns: Vec<ri_sdk::protocol::UndoTurnSummary>,
    },
    SetUndoPending {
        target: Option<super::model::UndoRetryTarget>,
    },
    DismissUndoConflict,
    ToggleUndoHistory,
    ToggleUndoTurnExpanded {
        turn_id: String,
    },
    ModelsLoaded {
        models: Vec<ModelSummaryData>,
    },
    ModelChanged {
        model_id: String,
    },
    SessionsLoaded {
        sessions: Vec<SessionSummaryData>,
    },
    WorkspacesLoaded {
        workspaces: Vec<WorkspaceSummary>,
    },
    WorkspaceUpsert {
        workspace: WorkspaceSummary,
    },
    ServerDirectoriesLoaded {
        path: String,
        parent: Option<String>,
        entries: Vec<ServerDirectoryEntry>,
    },
    SetActiveWorkspace {
        workspace_id: Option<String>,
    },
    SetRailPreview {
        workspace_id: Option<String>,
    },
    /// The drawer's own search field changed. Empty shows the whole list again.
    SetDrawerQuery {
        query: String,
    },
    /// Drop a dragged rail badge at this slot.
    MoveRailSlot {
        from: usize,
        to: usize,
    },
    ToggleWorkspaceManager,
    /// The user dragged the drawer's edge.
    SetDrawerWidth {
        width: f32,
    },
    AgentsMdLoaded {
        workspace_id: String,
        content: String,
    },
    ServerConfigLoaded {
        default_model: String,
        default_thinking_level: ThinkingLevel,
        serper_configured: bool,
    },
    ProvidersLoaded {
        providers: Vec<ProviderSummary>,
    },
    ProviderAdded {
        provider: ProviderSummary,
    },
    ProviderRemoved {
        name: String,
    },
    ProviderError {
        message: Option<String>,
    },
    ProviderModelsRefreshed {
        provider_name: String,
        models: Vec<ModelSummaryData>,
    },
    ProviderRefreshState {
        provider_name: String,
        state: ProviderRefreshState,
        fetched_at: Option<i64>,
    },
    SetProviderTab {
        tab: crate::state::ProviderTab,
    },
    SetEditingProvider {
        name: Option<String>,
    },
    SetDeletingProvider {
        name: Option<String>,
    },
    ToggleClearProviderCredential,
    ToggleTheme,
    SetCompletionPing {
        ping: CompletionPing,
    },
    CycleFrost,
    SetActiveSession {
        session_id: String,
    },
    SetPendingThinkingLevel {
        level: Option<ThinkingLevel>,
    },
    RemoveSession {
        session_id: String,
    },
    ClearSessions,
    SetPage {
        page: AppPage,
    },
    ToggleDrawer,
    SetDrawer {
        open: bool,
    },
    ToggleArchived,
    ToggleExecutionChecklist,
    SelectEvidence {
        id: Option<String>,
    },
    SetZedNotice {
        notice: Option<String>,
    },
    SetCopiedCode {
        id: Option<String>,
    },
    PushToast {
        tone: ToastTone,
        message: String,
    },
    DismissToast {
        id: String,
    },
    SetCanOpenZed {
        available: bool,
    },
    SetDeleteAllConfirm {
        confirm: bool,
    },
    SetFileDeleteAllConfirm {
        confirm: bool,
    },
    SetSessionMenu {
        session_id: Option<String>,
    },
    AskDeleteSession {
        session_id: String,
        name: String,
    },
    DismissDeleteSession,
    SetFileMenu {
        path: Option<String>,
    },
    AskDeleteFile {
        path: String,
        name: String,
    },
    DismissDeleteFile,
    SetFileSort {
        sort: FileSort,
    },
    SetFileSortMenu {
        open: bool,
    },
    SetSessionQuery {
        query: String,
    },
    SetFileQuery {
        query: String,
    },
    SetProviderQuery {
        query: String,
    },
    SetModelQuery {
        query: String,
    },
    ToggleModelMenu,
    ToggleThinkingMenu,
    ToggleHeaderMenu,
    CloseMenus,
    ToggleNewMenu,
    ToggleSubagentsCollapsed {
        parent_id: String,
    },
    ToggleWrapDiffs,
    SettingsSaved,
    ClearSettingsSaved,
    SettingsSaveBlocked,
    DiscardSettings,
    ToggleDiffWhitespace,
    ToggleDiffHunk {
        path: String,
        hunk: usize,
    },
    /// Pick which patch the Changes panel shows.
    SetDiffOrigin {
        origin: DiffOrigin,
    },
    /// A working-tree diff request is in flight.
    WorkspaceDiffRequested {
        workspace_id: String,
    },
    /// The server answered with the working-tree diff.
    WorkspaceDiffLoaded {
        diff: ri_sdk::protocol::workspace::WorkspaceDiffData,
    },
    /// The request could not be made at all.
    WorkspaceDiffFailed {
        message: String,
    },
    WorkspaceFilesLoaded {
        files: Vec<ri_sdk::protocol::WorkspaceFileData>,
    },
    SetFilePreview {
        preview: Option<FilePreview>,
    },
    SetFilesUploading {
        uploading: bool,
    },
    SetAgentsMdOpen {
        open: bool,
    },
    SetDirPickerOpen {
        open: bool,
    },
    SetSshPickerOpen {
        open: bool,
    },
    SshPickerCommand {
        command: String,
    },
    SshPickerConnected {
        command: String,
        home: String,
        path: String,
        parent: Option<String>,
        entries: Vec<ServerDirectoryEntry>,
    },
    SshPickerListed {
        path: String,
        parent: Option<String>,
        entries: Vec<ServerDirectoryEntry>,
    },
    SshPickerBack,
    SshPickerPending,
    SshPickerFailed {
        message: String,
    },
    SetGithubCloneOpen {
        open: bool,
    },
    SetGithubLogin {
        login: Option<String>,
    },
    SetGithubDeviceCode {
        code: Option<String>,
    },
    SetGithubRepos {
        repos: Vec<String>,
    },
    ChooseWorkspace {
        workspace_id: String,
    },
    SetSettingsSection {
        section: crate::state::SettingsSection,
    },
    AddAttachment {
        name: String,
        path: String,
    },
    RemoveAttachment {
        name: String,
    },
    ClearAttachments,
    SetDiffOpen {
        open: bool,
    },
    SetDiffFileIndex {
        index: usize,
    },
    SetUsageTab {
        tab: crate::state::UsageTab,
    },
    SetSuperGrokNotice {
        notice: Option<String>,
    },
    SetAttachError {
        message: Option<String>,
    },
    SkillsLoaded {
        roots: Vec<std::path::PathBuf>,
        skills: Vec<crate::skills::Skill>,
    },
    OpenSkillPalette {
        draft: String,
    },
    MoveSkillPalette {
        index: usize,
    },
    DismissSkillPalette {
        draft: String,
    },
    CloseSkillPalette,
    SelectSkill {
        skill: crate::skills::Skill,
    },
    ClearSkill,
    SetSkillNotice {
        notice: Option<String>,
    },
    UsageLoaded {
        total_prompt_tokens: u64,
        total_completion_tokens: u64,
        cache_hit_tokens: u64,
        cache_miss_tokens: u64,
        request_count: u64,
        model_costs: Vec<ri_sdk::protocol::ModelUsageCost>,
        daily: Vec<ri_sdk::protocol::DailyUsage>,
        recent: Vec<ri_sdk::protocol::UsageLogEntry>,
    },
    BalanceLoaded {
        balances: Vec<ri_sdk::protocol::ProviderBalance>,
    },
    LimitsLoaded {
        plans: Vec<ri_sdk::protocol::PlanLimits>,
        generated_at: i64,
    },
    SetCeilingTarget {
        target: Option<crate::state::CeilingTarget>,
    },
    SetLimitsError {
        message: Option<String>,
    },
    Authenticated {
        session_id: String,
        model: String,
        thinking_level: String,
        history_replay_expected: bool,
    },
    HistoryReplay {
        session_id: String,
        messages: Vec<HistoryReplayMessage>,
    },
    AddHistoryEntry {
        session_id: String,
        role: String,
        content: String,
        tool_calls: Option<Vec<ToolCallInfo>>,
        tool_call_id: Option<String>,
        reasoning: Option<String>,
        tool_presentation: Option<ToolPresentation>,
        tool_success: Option<bool>,
        entry_index: Option<usize>,
        created_at: Option<String>,
    },
    HistoryDone {
        session_id: String,
    },
    Chunk {
        session_id: String,
        content: String,
        reasoning: Option<String>,
    },
    ToolCall {
        session_id: String,
        call_id: String,
        name: String,
        arguments: String,
    },
    ToolResult {
        session_id: String,
        call_id: String,
        output: String,
        success: bool,
        presentation: Option<ToolPresentation>,
    },
    ToolProgress {
        session_id: String,
        call_id: String,
        output_chunk: String,
    },
    ToolTextDelta {
        session_id: String,
        call_id: String,
        name: String,
        text: String,
    },
    StreamReset {
        session_id: String,
    },
    ConnectionRetry {
        session_id: String,
        status: Option<ri_sdk::protocol::ConnectionRetryStatus>,
    },
    MessageComplete {
        session_id: String,
        message_id: String,
        usage: TokenUsage,
    },
    EntryPersisted {
        session_id: String,
        role: String,
        entry_id: String,
        content: String,
    },
    InteractionComplete {
        session_id: String,
        usage: TokenUsage,
        model: Option<String>,
    },
    Interrupted {
        session_id: String,
    },
    ContextCompacted {
        session_id: String,
        folded_messages: usize,
        kept_messages: usize,
        tokens_before: u32,
        tokens_after: u32,
        reason: String,
    },
    Error {
        session_id: String,
        message: String,
    },
    SendMessage {
        session_id: String,
        content: String,
        mode: Option<PromptMode>,
        artifact_chip: Option<ArtifactChip>,
        content_blocks: Option<Vec<ContentBlock>>,
    },
    SterQueued {
        session_id: String,
        id: String,
    },
    RemoveQueued {
        session_id: String,
        id: String,
    },
    MoveQueued {
        session_id: String,
        id: String,
        delta: i32,
    },
    ResetMessages {
        session_id: String,
    },
    TruncateAfter {
        session_id: String,
        index: usize,
        new_content: Option<String>,
    },
    SetPendingEdit {
        session_id: String,
        index: i64,
        content: String,
    },
    ClearPendingEdit {
        session_id: String,
    },
    ArtifactOpen {
        session_id: String,
        title: String,
        content: String,
        evidence: Option<Vec<ArtifactEvidence>>,
    },
    ArtifactUpdate {
        session_id: String,
        content: String,
        evidence: Option<Vec<ArtifactEvidence>>,
    },
    ArtifactClose {
        session_id: String,
    },
    ArtifactFocusChanged {
        session_id: String,
        focused: bool,
    },
    ArtifactVersionHistory {
        session_id: String,
        versions: Vec<ArtifactVersion>,
    },
    ArtifactVersionNavigate {
        session_id: String,
        index: i64,
    },
    ArtifactProcessing {
        session_id: String,
        notes: Vec<String>,
    },
    PdfOpen {
        session_id: String,
        path: String,
    },
    PdfFieldUpdate {
        session_id: String,
        name: String,
        value: String,
    },
    PdfRefresh {
        session_id: String,
    },
    PdfClose {
        session_id: String,
    },
    BrowserOpen {
        session_id: String,
        url: String,
        title: String,
    },
    BrowserNavigate {
        session_id: String,
        url: String,
    },
    BrowserClose {
        session_id: String,
    },
    FileProcessing {
        session_id: String,
        file_name: String,
    },
    PanelStateRestored {
        session_id: String,
        artifact: Option<ArtifactState>,
        pdf_panel: Option<PdfPanel>,
        browser_panel: Option<BrowserPanelState>,
    },
    StreamingFill {
        session_id: String,
        fields: HashMap<String, String>,
        path: String,
    },
    ThinkingLevelChanged {
        session_id: String,
        level: ThinkingLevel,
    },
    ProcessingStatus {
        session_id: String,
        active: bool,
        queued: usize,
    },
    SetRunning {
        session_id: String,
        running: bool,
    },
    RemoveMessage {
        session_id: String,
        entry_id: String,
    },
    SetWriteBlocked {
        session_id: String,
        blocked: bool,
    },
}

impl ChatAction {
    pub fn session_id(&self) -> Option<&str> {
        match self {
            ChatAction::Authenticated { session_id, .. }
            | ChatAction::HistoryReplay { session_id, .. }
            | ChatAction::AddHistoryEntry { session_id, .. }
            | ChatAction::HistoryDone { session_id, .. }
            | ChatAction::StreamReset { session_id }
            | ChatAction::ConnectionRetry { session_id, .. }
            | ChatAction::Chunk { session_id, .. }
            | ChatAction::ToolCall { session_id, .. }
            | ChatAction::ToolResult { session_id, .. }
            | ChatAction::ToolProgress { session_id, .. }
            | ChatAction::ToolTextDelta { session_id, .. }
            | ChatAction::MessageComplete { session_id, .. }
            | ChatAction::EntryPersisted { session_id, .. }
            | ChatAction::InteractionComplete { session_id, .. }
            | ChatAction::Interrupted { session_id, .. }
            | ChatAction::ContextCompacted { session_id, .. }
            | ChatAction::Error { session_id, .. }
            | ChatAction::SendMessage { session_id, .. }
            | ChatAction::SterQueued { session_id, .. }
            | ChatAction::RemoveQueued { session_id, .. }
            | ChatAction::MoveQueued { session_id, .. }
            | ChatAction::ResetMessages { session_id, .. }
            | ChatAction::TruncateAfter { session_id, .. }
            | ChatAction::SetPendingEdit { session_id, .. }
            | ChatAction::ClearPendingEdit { session_id, .. }
            | ChatAction::ArtifactOpen { session_id, .. }
            | ChatAction::ArtifactUpdate { session_id, .. }
            | ChatAction::ArtifactClose { session_id, .. }
            | ChatAction::ArtifactFocusChanged { session_id, .. }
            | ChatAction::ArtifactVersionHistory { session_id, .. }
            | ChatAction::ArtifactVersionNavigate { session_id, .. }
            | ChatAction::ArtifactProcessing { session_id, .. }
            | ChatAction::PdfOpen { session_id, .. }
            | ChatAction::PdfFieldUpdate { session_id, .. }
            | ChatAction::PdfRefresh { session_id, .. }
            | ChatAction::PdfClose { session_id, .. }
            | ChatAction::BrowserOpen { session_id, .. }
            | ChatAction::BrowserNavigate { session_id, .. }
            | ChatAction::BrowserClose { session_id, .. }
            | ChatAction::FileProcessing { session_id, .. }
            | ChatAction::PanelStateRestored { session_id, .. }
            | ChatAction::StreamingFill { session_id, .. }
            | ChatAction::ThinkingLevelChanged { session_id, .. }
            | ChatAction::ProcessingStatus { session_id, .. }
            | ChatAction::SetRunning { session_id, .. }
            | ChatAction::RemoveMessage { session_id, .. }
            | ChatAction::SetWriteBlocked { session_id, .. } => Some(session_id),
            _ => None,
        }
    }
}
