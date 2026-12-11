use std::collections::{HashMap, HashSet};

pub use ri_sdk::config::NetPosture;
use ri_sdk::config::{ProviderSummary, ThinkingLevel};
use ri_sdk::protocol::{
    LimitWindow, ModelSummaryData, PlanLimits, PromptMode, ServerDirectoryEntry,
    SessionSummaryData, TokenUsage, ToolCallInfo, WorkspaceFileData, WorkspaceSummary,
};
use ri_sdk::session::{ArtifactVersion, BrowserPanelState};
use ri_sdk::tool::{ArtifactEvidence, ToolPresentation};

use crate::skills::Skill;
use crate::theme::{
    BROWSER_PANE_MAX, BROWSER_PANE_MIN, BROWSER_PANE_MIN_CHAT, BROWSER_PANE_WIDTH,
    DRAWER_MAX_WIDTH, DRAWER_MIN_WIDTH, EXECUTION_PANEL_MAX, EXECUTION_PANEL_MIN,
    EXECUTION_PANEL_MIN_CHAT, EXECUTION_PANEL_WIDTH, Frost, SESSION_DRAWER_WIDTH, ThemeId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompletionPing {
    #[default]
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionStatus {
    Connecting,
    Connected,
    #[default]
    Disconnected,
}

impl ConnectionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ConnectionStatus::Connecting => "connecting",
            ConnectionStatus::Connected => "connected",
            ConnectionStatus::Disconnected => "disconnected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageRole {
    User,
    Assistant,
    System,
    Error,
    Tool,
}

impl From<ri_sdk::message::MessageRole> for MessageRole {
    fn from(role: ri_sdk::message::MessageRole) -> Self {
        match role {
            ri_sdk::message::MessageRole::User => Self::User,
            ri_sdk::message::MessageRole::Assistant => Self::Assistant,
            ri_sdk::message::MessageRole::System => Self::System,
            ri_sdk::message::MessageRole::Tool => Self::Tool,
            ri_sdk::message::MessageRole::Developer => Self::Assistant,
        }
    }
}

impl MessageRole {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "user" => MessageRole::User,
            "system" => MessageRole::System,
            "error" => MessageRole::Error,
            "tool" => MessageRole::Tool,
            _ => MessageRole::Assistant,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            MessageRole::System => "system",
            MessageRole::Error => "error",
            MessageRole::Tool => "tool",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Success,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProviderRefreshState {
    #[default]
    Idle,
    Refreshing,
    Failed,
}

#[derive(Debug, Clone)]
pub enum ContentBlock {
    Text {
        text: String,
    },
    ImageUrl {
        url: String,
        detail: Option<String>,
        name: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub id: String,
    pub tone: ToastTone,
    pub message: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FileSort {
    #[default]
    Name,
    Newest,
    Size,
}

impl FileSort {
    pub const ALL: [FileSort; 3] = [FileSort::Name, FileSort::Newest, FileSort::Size];

    pub fn label(self) -> &'static str {
        match self {
            FileSort::Name => "Name",
            FileSort::Newest => "Newest",
            FileSort::Size => "Size",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDeleteRequest {
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionDeleteRequest {
    pub session_id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct QueuedPrompt {
    pub id: String,
    pub content: String,
    pub mode: PromptMode,
    pub timestamp: i64,
    pub entry_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Message {
    pub id: String,
    pub role: MessageRole,
    pub content: String,
    pub content_blocks: Option<Vec<ContentBlock>>,
    pub tool_calls: Option<Vec<ToolCallInfo>>,
    pub tool_name: Option<String>,
    pub tool_status: Option<ToolStatus>,
    pub tool_args: Option<String>,
    pub tool_result: Option<String>,
    pub tool_presentation: Option<ToolPresentation>,
    pub tool_call_id: Option<String>,
    pub reasoning: Option<String>,
    pub timestamp: i64,
    pub usage: Option<TokenUsage>,
    pub duration_ms: Option<u64>,
    pub model_name: Option<String>,
    pub entry_index: Option<usize>,
    pub entry_id: Option<String>,
    pub entry_type: Option<ri_sdk::message::EntryKind>,
    pub annotation_notes: Option<Vec<String>>,
    pub artifact_chip: Option<ArtifactChip>,
    pub mode: Option<PromptMode>,
}

#[derive(Debug, Clone)]
pub struct ArtifactChip {
    pub title: String,
    pub char_count: usize,
}

#[derive(Debug, Clone)]
pub struct PdfField {
    pub name: String,
    pub value: String,
    pub field_type: Option<String>,
    pub rect: Option<(f32, f32, f32, f32)>,
    pub page: Option<u32>,
    pub page_height: Option<f32>,
}

impl PdfField {
    pub fn is_text_field(&self) -> bool {
        self.field_type.as_deref().is_none_or(|t| t == "text")
    }
}

#[derive(Debug, Clone)]
pub struct ArtifactState {
    pub title: String,
    pub content: String,
    pub evidence: Vec<ArtifactEvidence>,
}

#[derive(Debug, Clone)]
pub struct PdfPanel {
    pub path: String,
    pub fields: Vec<PdfField>,
}

#[derive(Debug, Clone)]
pub struct AuditEventData {
    pub session_id: Option<String>,
    pub hook: String,
    pub denied: bool,
    pub path: String,
    pub pid: u32,
    pub ts: Option<String>,
    pub tool: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProviderRefresh {
    pub state: ProviderRefreshState,
    pub fetched_at: Option<i64>,
    pub models: Vec<ModelSummaryData>,
}

#[derive(Debug, Clone)]
pub struct SessionState {
    pub connection_retry: Option<ri_sdk::protocol::ConnectionRetryStatus>,
    pub messages: Vec<Message>,
    pub messages_revision: u64,
    pub stream_buffer: String,
    pub reasoning_buffer: String,
    pub is_streaming: bool,
    pub run_state: ri_sdk::message::RunState,
    pub thinking_level: ThinkingLevel,
    pub active_model: String,
    pub active_profile: String,
    pub is_processing: bool,
    pub queued_prompts: Vec<QueuedPrompt>,
    pub usage: Option<TokenUsage>,
    pub message_id_counter: u64,
    pub prompt_send_time: Option<i64>,
    pub streaming_fill: Option<StreamingFill>,
    pub pending_edit_index: i64,
    pub pending_edit_content: String,
    pub artifact: Option<ArtifactState>,
    pub last_artifact: Option<ArtifactState>,
    pub artifact_focus: bool,
    pub artifact_versions: Vec<ArtifactVersion>,
    pub artifact_version_index: i64,
    pub pdf_panel: Option<PdfPanel>,
    pub last_pdf: Option<PdfPanel>,
    pub pdf_render_key: u64,
    pub browser_panel: Option<BrowserPanelState>,
    pub file_processing: Option<FileProcessing>,
    pub is_write_blocked: bool,
    pub execution_checklist_collapsed: bool,
    pub access_policy: ri_sdk::protocol::SessionAccessPolicy,
    pub effective_cwd: String,
    pub undo_turns: Vec<ri_sdk::protocol::UndoTurnSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoRetryTarget {
    Turn { turn_id: Option<String> },
    Step { step_id: i64 },
    File { turn_id: String, rel_path: String },
    RedoTurn { turn_id: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoConflictPrompt {
    pub session_id: String,
    pub target: UndoRetryTarget,
    pub message: String,
    pub conflicts: Vec<ri_sdk::protocol::UndoConflict>,
}

#[derive(Debug, Clone)]
pub struct StreamingFill {
    pub fields: HashMap<String, String>,
    pub path: String,
    pub ts: i64,
}

#[derive(Debug, Clone)]
pub struct FileProcessing {
    pub file_name: String,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePreview {
    pub path: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub body: String,
}

impl SessionState {
    pub fn browser_shown(&self) -> bool {
        self.browser_panel.is_some() && self.artifact.is_none() && self.pdf_panel.is_none()
    }
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            connection_retry: None,
            messages: Vec::new(),
            messages_revision: 0,
            stream_buffer: String::new(),
            reasoning_buffer: String::new(),
            is_streaming: false,
            run_state: ri_sdk::message::RunState::Idle,
            thinking_level: ThinkingLevel::High,
            active_model: String::new(),
            active_profile: String::new(),
            is_processing: false,
            queued_prompts: Vec::new(),
            usage: None,
            message_id_counter: 0,
            prompt_send_time: None,
            streaming_fill: None,
            pending_edit_index: -1,
            pending_edit_content: String::new(),
            artifact: None,
            last_artifact: None,
            artifact_focus: false,
            artifact_versions: Vec::new(),
            artifact_version_index: -1,
            pdf_panel: None,
            last_pdf: None,
            pdf_render_key: 0,
            browser_panel: None,
            file_processing: None,
            is_write_blocked: false,
            execution_checklist_collapsed: false,
            access_policy: ri_sdk::protocol::SessionAccessPolicy::default(),
            effective_cwd: String::new(),
            undo_turns: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServerDirectories {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<ServerDirectoryEntry>,
}

#[derive(Debug, Clone, Default)]
pub struct SshPicker {
    pub command: String,
    pub home: Option<String>,
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<ServerDirectoryEntry>,
    pub error: Option<String>,
    pub pending: bool,
}

#[derive(Debug, Clone)]
pub struct AgentsMd {
    pub workspace_id: String,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExecutionPanelWidth(f32);

impl ExecutionPanelWidth {
    pub fn new(width: f32) -> Self {
        Self(width.clamp(EXECUTION_PANEL_MIN, EXECUTION_PANEL_MAX))
    }
    pub fn within(width: f32, available: f32) -> Self {
        Self::new(width.min(available - EXECUTION_PANEL_MIN_CHAT))
    }
    pub fn px(self) -> f32 {
        self.0
    }
}

impl Default for ExecutionPanelWidth {
    fn default() -> Self {
        Self::new(EXECUTION_PANEL_WIDTH)
    }
}

#[derive(Debug, Clone, Default)]
pub struct UsageSnapshot {
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub cache_hit_tokens: u64,
    pub cache_miss_tokens: u64,
    pub request_count: u64,
    pub model_costs: Vec<ri_sdk::protocol::ModelUsageCost>,
    pub daily: Vec<ri_sdk::protocol::DailyUsage>,
    pub recent: Vec<ri_sdk::protocol::UsageLogEntry>,
    pub balances: Vec<ri_sdk::protocol::ProviderBalance>,
}

#[derive(Debug, Clone, Default)]
pub struct LimitsSnapshot {
    pub plans: Vec<PlanLimits>,
    pub generated_at: i64,
    pub received_at: i64,
}

impl LimitsSnapshot {
    pub fn age_secs(&self, now_secs: i64) -> i64 {
        (now_secs - self.received_at).max(0)
    }

    pub fn tightest_window(&self) -> Option<(&PlanLimits, &ri_sdk::protocol::UsageWindow)> {
        self.plans
            .iter()
            .filter_map(|plan| plan.tightest().map(|window| (plan, window)))
            .min_by(|(_, a), (_, b)| {
                let key = |w: &ri_sdk::protocol::UsageWindow| w.used_ratio().unwrap_or(0.0);
                key(b)
                    .partial_cmp(&key(a))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    }

    pub fn plan(&self, provider: &str) -> Option<&PlanLimits> {
        self.plans.iter().find(|plan| plan.provider == provider)
    }

    pub fn ring_window(&self, provider: Option<&str>) -> Option<&ri_sdk::protocol::UsageWindow> {
        let plan = self.plan(provider?)?;
        plan.windows
            .iter()
            .filter(|window| window.used_ratio().is_some())
            .max_by(|a, b| {
                a.used_ratio()
                    .partial_cmp(&b.used_ratio())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    }

    pub fn next_reset(&self) -> Option<(&str, LimitWindow, i64)> {
        self.plans
            .iter()
            .filter_map(|plan| {
                plan.next_reset()
                    .map(|(window, at)| (plan.provider.as_str(), window, at))
            })
            .min_by_key(|(_, _, at)| *at)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CeilingTarget {
    pub provider: String,
    pub window: LimitWindow,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrowserWidth(f32);

impl BrowserWidth {
    pub fn new(width: f32) -> Self {
        Self(width.clamp(BROWSER_PANE_MIN, BROWSER_PANE_MAX))
    }
    pub fn within(width: f32, available: f32) -> Self {
        Self::new(width.min(available - BROWSER_PANE_MIN_CHAT))
    }
    pub fn px(self) -> f32 {
        self.0
    }
}

impl Default for BrowserWidth {
    fn default() -> Self {
        Self::new(BROWSER_PANE_WIDTH)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawerWidth(f32);

impl DrawerWidth {
    pub fn new(width: f32) -> Self {
        Self(width.clamp(DRAWER_MIN_WIDTH, DRAWER_MAX_WIDTH))
    }
    pub fn px(self) -> f32 {
        self.0
    }
}

impl Default for DrawerWidth {
    fn default() -> Self {
        Self::new(SESSION_DRAWER_WIDTH)
    }
}

/// The workspace a session belongs to when it names none.
pub const GENERAL_WORKSPACE_ID: &str = "general";

impl AppState {
    /// The rail's slots, in the order the user put them.
    ///
    /// `rail_order` only names the workspaces a drag has pinned. Anything the
    /// catalog carries but the order does not falls in after it, so a workspace
    /// added later still gets a slot without the order being rewritten.
    pub fn rail_entries(&self) -> Vec<(String, String)> {
        let mut entries: Vec<(String, String)> = self
            .workspaces
            .iter()
            .map(|workspace| (workspace.id.clone(), workspace.name.clone()))
            .collect();
        if !entries
            .iter()
            .any(|(id, _)| id.is_empty() || id == GENERAL_WORKSPACE_ID)
        {
            entries.push((GENERAL_WORKSPACE_ID.to_string(), "General".to_string()));
        }
        let mut ordered: Vec<(String, String)> = Vec::with_capacity(entries.len());
        for id in &self.rail_order {
            if let Some(pos) = entries.iter().position(|(candidate, _)| candidate == id) {
                ordered.push(entries.remove(pos));
            }
        }
        ordered.extend(entries);
        ordered
    }

    /// The whole order after dragging the slot at `from` onto `to`.
    ///
    /// The result names every slot, not just the moved one: the first drag has
    /// to pin the slots it passes, or the order it implies would not survive the
    /// next refresh of the catalog.
    pub fn rail_move(&self, from: usize, to: usize) -> Vec<String> {
        let mut ids: Vec<String> = self.rail_entries().into_iter().map(|(id, _)| id).collect();
        if from >= ids.len() || to >= ids.len() || from == to {
            return ids;
        }
        let moved = ids.remove(from);
        ids.insert(to, moved);
        ids
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SkillPalette {
    #[default]
    Closed,
    Open {
        draft: String,
        index: usize,
    },
    Dismissed {
        draft: String,
    },
}

impl SkillPalette {
    pub fn query<'a>(&self, draft: &'a str) -> Option<&'a str> {
        let Self::Open { draft: open, .. } = self else {
            return None;
        };
        if open != draft {
            return None;
        }
        crate::skills::command_query(draft)
    }

    pub fn index(&self) -> usize {
        match self {
            Self::Open { index, .. } => *index,
            Self::Closed | Self::Dismissed { .. } => 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppState {
    pub audit_events: Vec<AuditEventData>,
    pub net_posture: NetPosture,
    pub cage_connect_loopback: bool,
    pub cage_allow_unrestricted_host: bool,
    pub cage_default_credential_guard: bool,
    pub cage_policy: ri_sdk::protocol::CagePolicySettings,
    pub cage_notice: Option<String>,
    pub access_menu_open: bool,
    pub access_draft: ri_sdk::protocol::SessionAccessPolicy,
    pub status: ConnectionStatus,
    pub connection_error: Option<String>,
    pub theme: ThemeId,
    pub frost: Frost,
    pub completion_ping: CompletionPing,
    pub models: Vec<ModelSummaryData>,
    pub sessions: Vec<SessionSummaryData>,
    pub archived_open: bool,
    pub sessions_loaded: bool,
    pub workspaces: Vec<WorkspaceSummary>,
    pub server_directories: Option<ServerDirectories>,
    pub active_workspace_id: Option<String>,
    pub git_branch: Option<String>,
    pub agents_md: Option<AgentsMd>,
    pub default_model: String,
    pub default_thinking_level: ThinkingLevel,
    pub serper_configured: bool,
    pub providers: Vec<ProviderSummary>,
    pub provider_error: Option<String>,
    pub provider_tab: ProviderTab,
    pub editing_provider: Option<String>,
    pub deleting_provider: Option<String>,
    pub clear_provider_credential: bool,
    pub provider_refresh: HashMap<String, ProviderRefresh>,
    pub active_session_id: Option<String>,
    pub pending_thinking_level: Option<ThinkingLevel>,
    pub session_states: HashMap<String, SessionState>,
    pub usage: Option<UsageSnapshot>,
    pub limits: Option<LimitsSnapshot>,
    pub ceiling_target: Option<CeilingTarget>,
    pub limits_error: Option<String>,
    pub page: AppPage,
    pub settings_section: SettingsSection,
    pub settings_saved: bool,
    pub settings_save_attempted: bool,
    pub drawer_open: bool,
    pub browser_width: BrowserWidth,
    pub execution_panel_width: ExecutionPanelWidth,
    pub selected_evidence_id: Option<String>,
    pub zed_notice: Option<String>,
    pub toasts: Vec<Toast>,
    pub toast_seq: usize,
    pub copied_flash: Option<String>,
    pub can_open_zed: bool,
    pub delete_all_confirm: bool,
    pub file_delete_all_confirm: bool,
    pub session_menu: Option<String>,
    pub session_delete: Option<SessionDeleteRequest>,
    pub file_menu: Option<String>,
    pub file_delete: Option<FileDeleteRequest>,
    pub file_sort: FileSort,
    pub file_sort_menu_open: bool,
    pub session_query: String,
    pub search_highlight: usize,
    pub file_query: String,
    pub provider_query: String,
    pub model_menu_open: bool,
    pub model_query: String,
    pub model_highlight: usize,
    pub thinking_menu_open: bool,
    pub header_menu_open: bool,
    pub new_menu_open: bool,
    /// What the drawer's own search field holds. The search dialog keeps its
    /// query in `session_query`; the two filter different lists.
    pub drawer_query: String,
    /// Sessions that finished while a different session was on screen, oldest
    /// first. A session leaves the list when it is opened.
    pub ready_sessions: Vec<String>,
    /// The rail's order, by workspace id, once the user has dragged a badge.
    /// Any workspace missing from it falls in after the ones it names.
    pub rail_order: Vec<String>,
    /// The session whose workspace the scope last followed, so a scope the user
    /// cleared is not adopted again by the next refresh of the summaries.
    pub rail_scope_followed: Option<String>,
    pub rail_preview: Option<String>,
    pub workspace_manager_open: bool,
    pub drawer_width: DrawerWidth,
    pub collapsed_subagents: HashSet<String>,
    pub wrap_diffs: bool,
    pub diff_whitespace: bool,
    pub collapsed_hunks: HashSet<(String, usize)>,
    pub workspace_files: Vec<WorkspaceFileData>,
    pub file_preview: Option<FilePreview>,
    pub files_uploading: bool,
    pub agents_md_open: bool,
    pub dir_picker_open: bool,
    pub ssh_picker: Option<SshPicker>,
    pub github_clone_open: bool,
    pub github_login: Option<String>,
    pub github_device_code: Option<String>,
    pub github_repos: Vec<String>,
    pub pending_attachments: Vec<(String, String)>,
    pub diff_open: bool,
    pub diff_file_index: usize,
    /// Which patch the Changes panel is showing.
    pub diff_origin: DiffOrigin,
    /// The last working-tree diff the server reported for this workspace.
    pub workspace_diff: Option<WorkspaceDiffState>,
    pub undo_pending: bool,
    pub undo_last_request: Option<UndoRetryTarget>,
    pub undo_conflict: Option<UndoConflictPrompt>,
    pub undo_history_open: bool,
    pub expanded_undo_turns: HashSet<String>,
    pub usage_tab: UsageTab,
    pub super_grok_notice: Option<String>,
    pub attach_error: Option<String>,
    pub skills: Vec<Skill>,
    pub skill_roots: Vec<std::path::PathBuf>,
    pub skill_palette: SkillPalette,
    pub selected_skill: Option<Skill>,
    pub skill_notice: Option<String>,
}

/// Which patch the Changes panel renders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffOrigin {
    /// The last write/edit patch a tool call produced, as the session ran.
    #[default]
    AgentTurns,
    /// The real git working-tree diff of the workspace or session worktree.
    WorkingTree,
}

impl DiffOrigin {
    pub fn label(self) -> &'static str {
        match self {
            DiffOrigin::AgentTurns => "Agent turns",
            DiffOrigin::WorkingTree => "Working tree",
        }
    }
}

/// The server's answer to "what has actually changed on disk here?".
///
/// `diff` is the raw unified patch, unparsed: the desktop already knows how to
/// render one, and keeping it verbatim means the wire format never has to
/// describe a diff's structure.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceDiffState {
    pub workspace_id: String,
    /// False for a plain directory: not an error, just nothing to diff.
    pub is_git_repo: bool,
    pub root_dir: String,
    pub branch: Option<String>,
    pub diff: String,
    pub stat: String,
    pub untracked: Vec<String>,
    pub truncated: bool,
    pub error: Option<String>,
    /// A request is out; keep the previous patch on screen meanwhile.
    pub pending: bool,
}

impl WorkspaceDiffState {
    pub fn from_wire(diff: ri_sdk::protocol::workspace::WorkspaceDiffData) -> Self {
        Self {
            workspace_id: diff.workspace_id,
            is_git_repo: diff.is_git_repo,
            root_dir: diff.root_dir,
            branch: diff.branch,
            diff: diff.diff,
            stat: diff.stat,
            untracked: diff.untracked,
            truncated: diff.truncated,
            error: diff.error,
            pending: false,
        }
    }

    /// A short line for the panel subtitle.
    pub fn summary(&self) -> String {
        if let Some(error) = self.error.as_ref() {
            return error.clone();
        }
        if !self.is_git_repo {
            return "Not a git repository".to_string();
        }
        let branch = self.branch.as_deref().unwrap_or("detached");
        let mut parts = vec![branch.to_string()];
        if !self.untracked.is_empty() {
            parts.push(format!("{} untracked", self.untracked.len()));
        }
        if self.truncated {
            parts.push("truncated".to_string());
        }
        parts.join(" · ")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProviderTab {
    #[default]
    Llm,
    Misc,
}

impl ProviderTab {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderTab::Llm => "LLM Providers",
            ProviderTab::Misc => "Misc APIs",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppPage {
    #[default]
    Chat,
    Settings,
    Files,
    Usage,
    Limits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageTab {
    #[default]
    Overview,
    ByModel,
    Log,
}

impl UsageTab {
    pub fn as_str(self) -> &'static str {
        match self {
            UsageTab::Overview => "Overview",
            UsageTab::ByModel => "By Model",
            UsageTab::Log => "Log",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    #[default]
    Accounts,
    Costs,
    General,
    Notifications,
    Machine,
    Audit,
}

impl SettingsSection {
    pub const ALL: [SettingsSection; 6] = [
        SettingsSection::Accounts,
        SettingsSection::Costs,
        SettingsSection::General,
        SettingsSection::Notifications,
        SettingsSection::Machine,
        SettingsSection::Audit,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            SettingsSection::Accounts => "Accounts",
            SettingsSection::Costs => "Costs & limits",
            SettingsSection::General => "General",
            SettingsSection::Notifications => "Notifications",
            SettingsSection::Machine => "Machine",
            SettingsSection::Audit => "Audit",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            SettingsSection::Accounts => "accounts",
            SettingsSection::Costs => "costs",
            SettingsSection::General => "general",
            SettingsSection::Notifications => "notifications",
            SettingsSection::Machine => "machine",
            SettingsSection::Audit => "audit",
        }
    }

    pub fn selector(self) -> &'static str {
        match self {
            SettingsSection::Accounts => "settings-section-accounts",
            SettingsSection::Costs => "settings-section-costs",
            SettingsSection::General => "settings-section-general",
            SettingsSection::Notifications => "settings-section-notifications",
            SettingsSection::Machine => "settings-section-machine",
            SettingsSection::Audit => "settings-section-audit",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            SettingsSection::Accounts => {
                "Every provider ri can run, the credential it signs in with, and the usage \
                 windows the provider reports for it."
            }
            SettingsSection::Costs => {
                "Tokens, spend and cache reads this server recorded, with the limits that \
                 stop a run before a provider does."
            }
            SettingsSection::General => {
                "How ri reaches its server and what a new session starts with."
            }
            SettingsSection::Notifications => "What ri may interrupt you for while a run is going.",
            SettingsSection::Machine => {
                "What a run can touch on this computer. Changes apply to the next session, \
                 not to the one in flight."
            }
            SettingsSection::Audit => {
                "Every cage decision ri recorded, newest first, with the path it was made for."
            }
        }
    }
}

pub fn session_in_workspace(session_workspace_id: &str, chosen: &str) -> bool {
    let general = |id: &str| id.is_empty() || id == "general";
    if general(chosen) {
        general(session_workspace_id)
    } else {
        session_workspace_id == chosen
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            audit_events: Vec::new(),
            browser_width: BrowserWidth::default(),
            execution_panel_width: ExecutionPanelWidth::default(),
            net_posture: NetPosture::Public,
            cage_connect_loopback: true,
            cage_allow_unrestricted_host: cfg!(target_os = "macos"),
            cage_default_credential_guard: true,
            cage_policy: ri_sdk::protocol::CagePolicySettings::default(),
            cage_notice: None,
            access_menu_open: false,
            access_draft: ri_sdk::protocol::SessionAccessPolicy::default(),
            status: ConnectionStatus::Disconnected,
            connection_error: None,
            theme: ThemeId::Nord,
            frost: Frost::default(),
            completion_ping: CompletionPing::On,
            models: Vec::new(),
            sessions: Vec::new(),
            archived_open: false,
            sessions_loaded: false,
            workspaces: Vec::new(),
            server_directories: None,
            active_workspace_id: None,
            git_branch: None,
            agents_md: None,
            default_model: String::new(),
            default_thinking_level: ThinkingLevel::High,
            serper_configured: false,
            providers: Vec::new(),
            provider_error: None,
            provider_tab: ProviderTab::Llm,
            editing_provider: None,
            deleting_provider: None,
            clear_provider_credential: false,
            provider_refresh: HashMap::new(),
            active_session_id: None,
            pending_thinking_level: None,
            session_states: HashMap::new(),
            usage: None,
            limits: None,
            ceiling_target: None,
            limits_error: None,
            page: AppPage::Chat,
            settings_section: SettingsSection::default(),
            settings_saved: false,
            settings_save_attempted: false,
            drawer_open: true,
            selected_evidence_id: None,
            zed_notice: None,
            toasts: Vec::new(),
            toast_seq: 0,
            copied_flash: None,
            can_open_zed: false,
            delete_all_confirm: false,
            file_delete_all_confirm: false,
            session_menu: None,
            session_delete: None,
            file_menu: None,
            file_delete: None,
            file_sort: FileSort::default(),
            file_sort_menu_open: false,
            session_query: String::new(),
            search_highlight: 0,
            file_query: String::new(),
            provider_query: String::new(),
            model_menu_open: false,
            model_query: String::new(),
            model_highlight: 0,
            thinking_menu_open: false,
            header_menu_open: false,
            new_menu_open: false,
            drawer_query: String::new(),
            ready_sessions: Vec::new(),
            rail_order: Vec::new(),
            rail_scope_followed: None,
            rail_preview: None,
            workspace_manager_open: false,
            drawer_width: DrawerWidth::default(),
            collapsed_subagents: HashSet::new(),
            wrap_diffs: false,
            diff_whitespace: false,
            collapsed_hunks: HashSet::new(),
            workspace_files: Vec::new(),
            file_preview: None,
            files_uploading: false,
            agents_md_open: false,
            dir_picker_open: false,
            ssh_picker: None,
            github_clone_open: false,
            github_login: None,
            github_device_code: None,
            github_repos: Vec::new(),
            pending_attachments: Vec::new(),
            diff_open: false,
            diff_file_index: 0,
            diff_origin: DiffOrigin::default(),
            workspace_diff: None,
            undo_pending: false,
            undo_last_request: None,
            undo_conflict: None,
            undo_history_open: true,
            expanded_undo_turns: HashSet::new(),
            usage_tab: UsageTab::Overview,
            super_grok_notice: None,
            attach_error: None,
            skills: Vec::new(),
            skill_roots: Vec::new(),
            skill_palette: SkillPalette::Closed,
            selected_skill: None,
            skill_notice: None,
        }
    }
}

impl AppState {
    pub fn subagent_parent(&self, session_id: &str) -> Option<&SessionSummaryData> {
        let parent_id = self.parent_id_of(session_id)?;
        self.sessions
            .iter()
            .find(|session| session.session_id == parent_id)
    }

    pub fn active_subagent_parent(&self) -> Option<&SessionSummaryData> {
        self.subagent_parent(self.active_session_id.as_deref()?)
    }

    pub fn is_subagent(&self, session_id: &str) -> bool {
        self.parent_id_of(session_id).is_some()
    }

    fn parent_id_of(&self, session_id: &str) -> Option<&str> {
        self.sessions
            .iter()
            .find(|session| session.session_id == session_id)
            .and_then(|session| session.parent_session_id.as_deref())
    }

    pub fn current_session(&self) -> Option<&SessionState> {
        self.active_session_id
            .as_ref()
            .and_then(|id| self.session_states.get(id))
    }

    pub fn current_session_mut(&mut self) -> Option<&mut SessionState> {
        let id = self.active_session_id.clone()?;
        self.session_states.get_mut(&id)
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn parse_thinking_level(raw: &str) -> ThinkingLevel {
    ThinkingLevel::parse(raw).unwrap_or(ThinkingLevel::High)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_browser_pane_width_stays_readable() {
        assert_eq!(BrowserWidth::new(10.0).px(), BROWSER_PANE_MIN);
        assert_eq!(BrowserWidth::new(-400.0).px(), BROWSER_PANE_MIN);
        assert_eq!(BrowserWidth::new(4_000.0).px(), BROWSER_PANE_MAX);
        assert_eq!(BrowserWidth::new(640.0).px(), 640.0);
        assert_eq!(BrowserWidth::default().px(), BROWSER_PANE_WIDTH);
    }

    #[test]
    fn the_browser_pane_leaves_a_readable_transcript() {
        assert_eq!(
            BrowserWidth::within(900.0, 1_000.0).px(),
            1_000.0 - BROWSER_PANE_MIN_CHAT
        );
        assert_eq!(BrowserWidth::within(500.0, 1_000.0).px(), 500.0);
        assert_eq!(BrowserWidth::within(900.0, 300.0).px(), BROWSER_PANE_MIN);
    }

    #[test]
    fn the_execution_panel_width_stays_readable() {
        assert_eq!(ExecutionPanelWidth::new(10.0).px(), EXECUTION_PANEL_MIN);
        assert_eq!(ExecutionPanelWidth::new(-400.0).px(), EXECUTION_PANEL_MIN);
        assert_eq!(ExecutionPanelWidth::new(4_000.0).px(), EXECUTION_PANEL_MAX);
        assert_eq!(ExecutionPanelWidth::new(420.0).px(), 420.0);
        assert_eq!(ExecutionPanelWidth::default().px(), EXECUTION_PANEL_WIDTH);
    }

    #[test]
    fn the_execution_panel_leaves_a_readable_transcript() {
        assert_eq!(
            ExecutionPanelWidth::within(900.0, 1_000.0).px(),
            1_000.0 - EXECUTION_PANEL_MIN_CHAT
        );
        assert_eq!(ExecutionPanelWidth::within(500.0, 1_000.0).px(), 500.0);
        assert_eq!(
            ExecutionPanelWidth::within(900.0, 300.0).px(),
            EXECUTION_PANEL_MIN
        );
    }
}
