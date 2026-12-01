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
    ContentBlock, FilePreview, FileSort, NetPosture, PdfPanel, ProviderRefreshState,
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
    /// Turn the finished-turn ping on or off.
    SetCompletionPing {
        ping: CompletionPing,
    },
    /// Step the frost ladder. `Off` draws no backdrop and returns every surface
    /// to fully opaque, so this is always reversible.
    CycleFrost,
    SetActiveSession {
        session_id: String,
    },
    /// The thinking level chosen while no session was on screen. The session
    /// that arrives next takes it; `None` spends it.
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
    /// Expand or collapse the drawer's Archived session section.
    ToggleArchived,
    /// Fold the execution checklist above the composer down to its header, or
    /// open it again. The docked panel is unaffected.
    ToggleExecutionChecklist,
    SelectEvidence {
        id: Option<String>,
    },
    SetZedNotice {
        notice: Option<String>,
    },
    /// The copy control whose button is showing its "Copied" state. Cleared by
    /// a timer, so the label returns to rest on its own.
    SetCopiedCode {
        id: Option<String>,
    },
    /// Put one transient message on screen. Informational toasts expire; errors
    /// wait for the reader.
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
    /// Open one session's row menu, or close the open one with `None`.
    SetSessionMenu {
        session_id: Option<String>,
    },
    /// Ask before deleting one session: the row menu never deletes on its own.
    AskDeleteSession {
        session_id: String,
        name: String,
    },
    DismissDeleteSession,
    /// Open one file row's `⋯` menu, or close the open one with `None`.
    SetFileMenu {
        path: Option<String>,
    },
    /// Ask before deleting one workspace file.
    AskDeleteFile {
        path: String,
        name: String,
    },
    DismissDeleteFile,
    /// Reorder the files pane. Local to the pane: nothing is refetched.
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
    /// The model menu's field. Clearing the filter also re-homes the highlight,
    /// because the row it pointed at may no longer be there.
    SetModelQuery {
        query: String,
    },
    ToggleModelMenu,
    ToggleThinkingMenu,
    ToggleHeaderMenu,
    /// Put every anchored surface away: the model and thinking pickers, the
    /// access popover, the header menu, the files sort menu, and the two row
    /// menus. Escape asks for this, and so does a press away from any of them.
    CloseMenus,
    ToggleWorkspaceCollapsed {
        workspace_id: String,
    },
    /// Expand or collapse the subagent sessions nested under one parent. The
    /// selected conversation never changes: collapsing hides rows, not context.
    ToggleSubagentsCollapsed {
        parent_id: String,
    },
    ToggleWrapDiffs,
    /// A settings save landed: clear the draft's messages and confirm it.
    SettingsSaved,
    /// The confirmation has been up long enough.
    ClearSettingsSaved,
    /// Save was pressed on a section that cannot be written as typed, so the
    /// field messages are due.
    SettingsSaveBlocked,
    /// Put every field back to what is saved.
    DiscardSettings,
    /// Hide or show changed lines that differ only in whitespace.
    ToggleDiffWhitespace,
    /// Fold one hunk of one file, or unfold it.
    ToggleDiffHunk {
        path: String,
        hunk: usize,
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
    /// Open the SSH workspace modal at step one (empty command) or close it.
    SetSshPickerOpen {
        open: bool,
    },
    /// Step one was submitted: remember the command and wait on the server.
    SshPickerCommand {
        command: String,
    },
    /// The server reached the machine. Carries its home directory and the
    /// first listing, so the modal moves straight to step two.
    SshPickerConnected {
        command: String,
        home: String,
        path: String,
        parent: Option<String>,
        entries: Vec<ServerDirectoryEntry>,
    },
    /// A folder was listed while browsing.
    SshPickerListed {
        path: String,
        parent: Option<String>,
        entries: Vec<ServerDirectoryEntry>,
    },
    /// Return from the folder step to the command step, keeping the command.
    SshPickerBack,
    /// A connect or listing round trip is in flight.
    SshPickerPending,
    /// The server refused the command, the machine or the folder.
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
    /// Make this workspace the one the drawer and the next session use.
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
    /// Fresh disk scan shown by the `/skills` picker. `roots` is carried so
    /// the empty state names the folder that was actually searched.
    SkillsLoaded {
        roots: Vec<std::path::PathBuf>,
        skills: Vec<crate::skills::Skill>,
    },
    /// The draft became a skill command. The key is the exact draft so a stale
    /// highlight can never point at a different filter.
    OpenSkillPalette {
        draft: String,
    },
    MoveSkillPalette {
        index: usize,
    },
    /// Escape on a skill command. The same draft keeps it shut; typing reopens.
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
    /// Answer to `GetLimits` or `SetProviderCeiling`: the whole page's data,
    /// because ceilings, windows and resets all move together.
    LimitsLoaded {
        plans: Vec<ri_sdk::protocol::PlanLimits>,
        generated_at: i64,
    },
    /// Open the ceiling editor on one window, or close it.
    SetCeilingTarget {
        target: Option<crate::state::CeilingTarget>,
    },
    /// Why the last ceiling did not save. Cleared when the editor reopens.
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
    /// The engine folded finished work into a summary by itself. A quiet divider
    /// in the transcript states what the fold released, so the reader does not
    /// mistake a compaction for a turn that lost messages.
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
    /// Pull one qued prompt out of the queue and drop it into the transcript as
    /// the steer that is now running. The transport send is the caller's.
    SterQueued {
        session_id: String,
        id: String,
    },
    /// Drop one qued prompt. The draft and the transcript are not involved.
    RemoveQueued {
        session_id: String,
        id: String,
    },
    /// Move one qued prompt earlier (-1) or later (+1). Order is the queue.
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
