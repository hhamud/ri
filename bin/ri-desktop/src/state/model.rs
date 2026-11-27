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
    EXECUTION_PANEL_MAX, EXECUTION_PANEL_MIN, EXECUTION_PANEL_MIN_CHAT, EXECUTION_PANEL_WIDTH,
    Frost, ThemeId,
};

/// Whether a turn that finishes and waits for the reader plays a sound.
///
/// A preference, not a flag pair: the two states are exhaustive, and the stored
/// form names them so a hand-edited preferences file stays readable.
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
        /// Original filename. Present for stored uploads, whose `url` is now a
        /// base64 `data:` URL with no basename to label the chip from.
        name: Option<String>,
    },
}

/// How a toast reads before any of its words are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    Info,
    Success,
    Error,
}

/// One transient message. Errors stay until dismissed; the rest expire, so a
/// stack of stale confirmations cannot outlive the work it confirmed.
#[derive(Debug, Clone)]
pub struct Toast {
    pub id: String,
    pub tone: ToastTone,
    pub message: String,
}

/// The order the files pane lists in. A view of the same data, so it never
/// leaves the app and never asks the server for a different list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FileSort {
    /// A to Z, ignoring case.
    #[default]
    Name,
    /// Most recently changed first.
    Newest,
    /// Largest first.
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

/// A workspace file a delete confirmation is asking about. Deleting a file is
/// irreversible, so the row's menu asks rather than deletes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDeleteRequest {
    pub path: String,
    pub name: String,
}

/// A session a delete confirmation is asking about. The name travels with the
/// id so the confirmation can name the session it would end.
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
    /// Monotonically bumped when `messages` changes (including in-place tool
    /// result/status updates) so cached transcript indices invalidate in O(1).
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
    /// This session's checklist is folded above the composer. Per session, and
    /// forgotten on relaunch, like the rest of the transient view state.
    pub execution_checklist_collapsed: bool,
    /// Per-session execution access tier (Workspace Cage, Custom, or Full Computer).
    pub access_policy: ri_sdk::protocol::SessionAccessPolicy,
    /// Server-resolved working directory for this session under its active access tier.
    pub effective_cwd: String,
    /// Tracked out-of-cage undo history for this session, newest turn first.
    pub undo_turns: Vec<ri_sdk::protocol::UndoTurnSummary>,
}

/// The exact undo/redo operation that encountered a disk conflict, retained so
/// the user can confirm a forced overwrite without guessing the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoRetryTarget {
    Turn { turn_id: Option<String> },
    Step { step_id: i64 },
    File { turn_id: String, rel_path: String },
    RedoTurn { turn_id: Option<String> },
}

/// Active conflict prompt shown when a file changed on disk outside the session.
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
    /// The browser page is the pane on screen. Only one pane is drawn at a
    /// time and the browser loses to an artifact or PDF, so an open panel can
    /// still be covered: anything that needs the page *seen* has to ask this,
    /// not `browser_panel.is_some()`.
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

/// The "add a workspace over SSH" flow.
///
/// Step one is the command the person typed; step two is the folder they
/// browse on the machine that command reaches. One value carries both steps so
/// the modal can move between them without losing either.
#[derive(Debug, Clone, Default)]
pub struct SshPicker {
    /// The ssh command exactly as typed. Sent with every request; the server
    /// parses it again each time rather than holding a connection open.
    pub command: String,
    /// The remote `$HOME`, known once the command was accepted.
    pub home: Option<String>,
    /// The remote folder being browsed; empty until the first listing lands.
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<ServerDirectoryEntry>,
    /// Why the last step failed, shown in the modal until the next attempt.
    pub error: Option<String>,
    /// A connect or listing round trip is in flight.
    pub pending: bool,
}

#[derive(Debug, Clone)]
pub struct AgentsMd {
    pub workspace_id: String,
    pub content: String,
}

/// How wide the execution-checklist panel is. Construction clamps, so no
/// pointer position can produce a panel too narrow to show a step title or
/// wide enough to crowd out the transcript — the bounds are the type's, not
/// each caller's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExecutionPanelWidth(f32);

impl ExecutionPanelWidth {
    pub fn new(width: f32) -> Self {
        Self(width.clamp(EXECUTION_PANEL_MIN, EXECUTION_PANEL_MAX))
    }
    /// The same bounds, and never so much of `available` that the transcript
    /// beside the panel cannot be read. A window too narrow to honour both
    /// keeps the panel at its own minimum: the panel is what the reader was
    /// dragging.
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

/// The Limits page's last reply, plus the local clock it landed at so the page
/// can say how stale it is instead of guessing from the server's stamp.
#[derive(Debug, Clone, Default)]
pub struct LimitsSnapshot {
    pub plans: Vec<PlanLimits>,
    /// Server clock when the windows were summed (unix seconds).
    pub generated_at: i64,
    /// Local clock when the reply arrived (unix seconds).
    pub received_at: i64,
}

impl LimitsSnapshot {
    /// Seconds since the client received the snapshot, saturating at zero if the
    /// clocks disagree.
    pub fn age_secs(&self, now_secs: i64) -> i64 {
        (now_secs - self.received_at).max(0)
    }

    /// Every plan's windows, flattened, for the summary strip and the composer
    /// ring: the tightest number on the page, whichever provider it belongs to.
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

    /// The plan for one provider, when the server sent one.
    pub fn plan(&self, provider: &str) -> Option<&PlanLimits> {
        self.plans.iter().find(|plan| plan.provider == provider)
    }

    /// The window the composer's ring draws: one provider's busiest metered
    /// window, and nothing when that provider has none.
    ///
    /// Deliberately not a fallback to the tightest window on the page. Another
    /// provider's headroom is not this conversation's, and an API key has no
    /// windows at all — borrowing a subscription's figure would label one
    /// connection with another's number.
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

    /// The soonest reset across every provider, with the provider it belongs to.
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

/// The window whose ceiling is being edited, and the provider it belongs to.
///
/// The draft text lives in the page's single [`crate::components::TextInput`];
/// only the target is state, so reopening the editor on another window cannot
/// show the previous window's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CeilingTarget {
    pub provider: String,
    pub window: LimitWindow,
}

/// How wide the browser pane is. Construction clamps, so no pointer position
/// can produce a pane too narrow to show a page or wide enough to crowd out the
/// transcript — the bounds are the type's, not each caller's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrowserWidth(f32);

impl BrowserWidth {
    pub fn new(width: f32) -> Self {
        Self(width.clamp(BROWSER_PANE_MIN, BROWSER_PANE_MAX))
    }
    /// The same bounds, and never so much of `available` that the transcript
    /// beside the pane cannot be read. A window too narrow to honour both keeps
    /// the pane at its own minimum: the pane is what the reader was dragging.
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

/// Where the `/skills` picker stands.
///
/// The composer draft is stored with the highlight because filtering is a
/// function of that text: a different draft re-filters from the top, and Escape
/// can close the picker without erasing what was typed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SkillPalette {
    /// The draft is not a skill command, or selection just finished.
    #[default]
    Closed,
    /// A skill command with a highlighted row.
    Open { draft: String, index: usize },
    /// Escape on this exact draft. Typing changes the draft and reopens it.
    Dismissed { draft: String },
}

impl SkillPalette {
    /// The query when the picker should be drawn for `draft`.
    pub fn query<'a>(&self, draft: &'a str) -> Option<&'a str> {
        let Self::Open { draft: open, .. } = self else {
            return None;
        };
        if open != draft {
            return None;
        }
        crate::skills::command_query(draft)
    }

    /// Highlighted row, clamped by the caller that knows the match count.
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
    /// Shared toolchain installation roots sessions may execute, as the
    /// server stores them (one comma-separated list).
    /// Whether a session may reach TCP loopback listeners it created itself.
    pub cage_connect_loopback: bool,
    /// Draft toggle for server-level Full Computer mode gate (persisted on Save).
    pub cage_allow_unrestricted_host: bool,
    /// Draft toggle for pre-selecting Credential Guard in Full Computer mode.
    pub cage_default_credential_guard: bool,
    /// The full editable cage-policy payload last received from the server.
    /// Saving from Settings mutates this copy rather than sending only the
    /// loopback toggle, which would reset every other policy field.
    pub cage_policy: ri_sdk::protocol::CagePolicySettings,
    /// Client-side validation message for the cage-policy editor.
    pub cage_notice: Option<String>,
    /// Whether the composer's Session Execution Access popover is open.
    pub access_menu_open: bool,
    /// Working draft of the active session's access policy inside the popover.
    pub access_draft: ri_sdk::protocol::SessionAccessPolicy,
    pub status: ConnectionStatus,
    pub connection_error: Option<String>,
    pub theme: ThemeId,
    /// Frost intensity. Independent of theme: the two themes have their own
    /// ladders, and `Off` returns every surface to fully opaque.
    pub frost: Frost,
    /// Whether a finished turn plays the system alert sound. The cue exists
    /// because a completed session is waiting on the reader, often while the
    /// window is in the background; it is switchable for anyone who watches the
    /// transcript and finds it noise.
    pub completion_ping: CompletionPing,
    pub models: Vec<ModelSummaryData>,
    pub sessions: Vec<SessionSummaryData>,
    /// Whether the drawer's Archived section is expanded. Collapsed by default:
    /// the section is a one-line disclosure under the workspace list.
    pub archived_open: bool,
    /// Whether the server's session list has arrived at least once. A drawer that
    /// is open before it does shows placeholders instead of an empty list.
    pub sessions_loaded: bool,
    pub workspaces: Vec<WorkspaceSummary>,
    pub server_directories: Option<ServerDirectories>,
    pub active_workspace_id: Option<String>,
    /// Local Git branch for the active workspace, when its root is a repository.
    pub git_branch: Option<String>,
    pub agents_md: Option<AgentsMd>,
    pub default_model: String,
    pub default_thinking_level: ThinkingLevel,
    /// Whether the server holds a Serper key for `web_search`. The key itself
    /// stays on the server; the settings page only shows this flag.
    pub serper_configured: bool,
    pub providers: Vec<ProviderSummary>,
    pub provider_error: Option<String>,
    pub provider_tab: ProviderTab,
    pub editing_provider: Option<String>,
    pub deleting_provider: Option<String>,
    pub clear_provider_credential: bool,
    pub provider_refresh: HashMap<String, ProviderRefresh>,
    pub active_session_id: Option<String>,
    /// The thinking level picked before a session was on screen. A session that
    /// arrives takes it, so a choice made in a draft is neither lost nor sent
    /// to whichever session the connection still holds.
    pub pending_thinking_level: Option<ThinkingLevel>,
    pub session_states: HashMap<String, SessionState>,
    pub usage: Option<UsageSnapshot>,
    pub limits: Option<LimitsSnapshot>,
    pub ceiling_target: Option<CeilingTarget>,
    pub limits_error: Option<String>,
    pub page: AppPage,
    pub settings_section: SettingsSection,
    /// A save landed and the footer is confirming it. A timer clears it, so
    /// "Saved just now" cannot outlive the moment it describes.
    pub settings_saved: bool,
    /// Save was pressed on a section it cannot write. The field messages are due
    /// now even in a field the reader has not left.
    pub settings_save_attempted: bool,
    pub drawer_open: bool,
    /// Width of the embedded browser pane, dragged from its left edge.
    pub browser_width: BrowserWidth,
    /// Width of the execution-checklist panel, dragged from its left edge.
    pub execution_panel_width: ExecutionPanelWidth,
    /// Whether the checklist above the composer is folded down to its header.
    /// Only the in-thread card folds: the docked panel has room of its own.
    pub selected_evidence_id: Option<String>,
    pub zed_notice: Option<String>,
    /// Transient messages, newest last. Capped by the view, not by the state.
    pub toasts: Vec<Toast>,
    /// Monotonic, so two toasts never share an id after one is dismissed.
    pub toast_seq: usize,
    /// The copy control that is showing its "Copied" flash, if any. Keyed by
    /// element id, so a fenced block and a tool well never light up together.
    pub copied_flash: Option<String>,
    pub can_open_zed: bool,
    pub delete_all_confirm: bool,
    pub file_delete_all_confirm: bool,
    /// The session whose row menu is open in the drawer. One at a time: the
    /// menu is a popover, not a mode, and Escape closes it.
    pub session_menu: Option<String>,
    /// The session a delete confirmation is asking about. Deleting a session
    /// cannot be undone, so no row action deletes without this.
    pub session_delete: Option<SessionDeleteRequest>,
    /// The file row whose `⋯` menu is open, by path.
    pub file_menu: Option<String>,
    /// The file a delete confirmation is asking about.
    pub file_delete: Option<FileDeleteRequest>,
    /// The order the files pane lists in.
    pub file_sort: FileSort,
    /// Whether the pane header's sort menu is open.
    pub file_sort_menu_open: bool,
    pub session_query: String,
    /// Row under the keyboard's cursor in the session search dialog. Reset by
    /// every query change, so Enter never opens a row the reader has not seen.
    pub search_highlight: usize,
    pub file_query: String,
    pub provider_query: String,
    pub model_menu_open: bool,
    /// What the model menu's field is filtering by, lowercased at the point of
    /// comparison. The field is an entity, so this mirrors it for the keyboard
    /// and for the list the menu draws.
    pub model_query: String,
    /// Row under the keyboard's cursor in the model menu. An index into the
    /// rows the menu draws, so Enter picks what the reader can see.
    pub model_highlight: usize,
    pub thinking_menu_open: bool,
    pub header_menu_open: bool,
    pub collapsed_workspaces: HashSet<String>,
    /// Parent session ids whose nested subagent sessions are collapsed. Absent
    /// means expanded, so a freshly delegated child shows up without a click.
    pub collapsed_subagents: HashSet<String>,
    pub wrap_diffs: bool,
    /// Whitespace mode: hide changed lines that differ only in whitespace. The
    /// patch itself is untouched, so a copy of it never changes.
    pub diff_whitespace: bool,
    /// Folded hunks, by file path and hunk index. Keyed by path rather than by
    /// position so folding survives a file moving within the changeset.
    pub collapsed_hunks: HashSet<(String, usize)>,
    pub workspace_files: Vec<WorkspaceFileData>,
    pub file_preview: Option<FilePreview>,
    pub files_uploading: bool,
    pub agents_md_open: bool,
    pub dir_picker_open: bool,
    /// The SSH workspace modal. Some while it is open; None closes it.
    pub ssh_picker: Option<SshPicker>,
    /// GitHub clone field. Choosing a repository registers it as a workspace.
    pub github_clone_open: bool,
    /// Login from the last GitHub approval in this session. None until ri is added.
    pub github_login: Option<String>,
    /// Device-flow user code shown until GitHub accepts or refuses the grant.
    pub github_device_code: Option<String>,
    /// Own-repository names from the last `GithubRepos` reply.
    pub github_repos: Vec<String>,
    pub pending_attachments: Vec<(String, String)>,
    pub diff_open: bool,
    pub diff_file_index: usize,
    /// True while an undo/redo RPC is in flight.
    pub undo_pending: bool,
    /// Target of the last submitted undo/redo RPC, used to offer one-click Force retry on conflict.
    pub undo_last_request: Option<UndoRetryTarget>,
    /// Active disk-conflict banner waiting for user confirmation or dismissal.
    pub undo_conflict: Option<UndoConflictPrompt>,
    /// Whether the collapsible Undo History drawer inside the Diff panel is expanded.
    pub undo_history_open: bool,
    /// Turn ids expanded in the Diff panel's Undo History drawer to reveal steps & files.
    pub expanded_undo_turns: HashSet<String>,
    pub usage_tab: UsageTab,
    pub super_grok_notice: Option<String>,
    pub attach_error: Option<String>,
    /// Skills found on this machine. Loaded when the picker first opens, so a
    /// file added while the app is running shows up without a restart.
    pub skills: Vec<Skill>,
    /// The directories the last scan read, most specific first.
    pub skill_roots: Vec<std::path::PathBuf>,
    /// The `/skills` picker. Deriving its key from the draft keeps render, key
    /// handling, and the reducer looking at the same text.
    pub skill_palette: SkillPalette,
    /// The skill the next prompt carries. Selecting one only stages it; the
    /// prompt is composed at send time so the person can still change their mind.
    pub selected_skill: Option<Skill>,
    /// Where a just-created skill file was written, shown under the picker.
    pub skill_notice: Option<String>,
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
    /// Subscriptions, rolling windows and API credit.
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
    General,
    Development,
    Providers,
    Audit,
}

impl SettingsSection {
    pub fn as_str(self) -> &'static str {
        match self {
            SettingsSection::General => "General",
            SettingsSection::Development => "Development",
            SettingsSection::Providers => "AI Providers",
            SettingsSection::Audit => "Audit",
        }
    }
}

/// Sentinel stored in `collapsed_workspaces` while the projects list is open.
pub const PROJECTS_LIST_KEY: &str = "\u{0}all-projects";

/// A session belongs to the chosen workspace. Empty and `general` are one workspace.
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
            settings_section: SettingsSection::General,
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
            collapsed_workspaces: HashSet::new(),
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
    /// The session that delegated `session_id`, when the list carries its
    /// lineage. `None` for main sessions, and for a child whose parent is not
    /// in the list (deleted, or filtered out by the server).
    pub fn subagent_parent(&self, session_id: &str) -> Option<&SessionSummaryData> {
        let parent_id = self.parent_id_of(session_id)?;
        self.sessions
            .iter()
            .find(|session| session.session_id == parent_id)
    }

    /// The parent of the selected session, when that session is a subagent.
    pub fn active_subagent_parent(&self) -> Option<&SessionSummaryData> {
        self.subagent_parent(self.active_session_id.as_deref()?)
    }

    /// Whether `session_id` is a delegated session at all, even when its parent
    /// row is no longer listed: the drawer keeps such orphans top-level.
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

    /// A pane cannot be dragged shut or into the transcript: every width the
    /// pointer can produce is inside the readable bounds.
    #[test]
    fn the_browser_pane_width_stays_readable() {
        assert_eq!(BrowserWidth::new(10.0).px(), BROWSER_PANE_MIN);
        assert_eq!(BrowserWidth::new(-400.0).px(), BROWSER_PANE_MIN);
        assert_eq!(BrowserWidth::new(4_000.0).px(), BROWSER_PANE_MAX);
        assert_eq!(BrowserWidth::new(640.0).px(), 640.0);
        assert_eq!(BrowserWidth::default().px(), BROWSER_PANE_WIDTH);
    }

    /// Widening the pane cannot spend the transcript: the room beside it is
    /// part of the bound, not something the reader has to fix afterwards.
    #[test]
    fn the_browser_pane_leaves_a_readable_transcript() {
        assert_eq!(
            BrowserWidth::within(900.0, 1_000.0).px(),
            1_000.0 - BROWSER_PANE_MIN_CHAT
        );
        assert_eq!(BrowserWidth::within(500.0, 1_000.0).px(), 500.0);
        // Room for neither: the pane keeps its own minimum rather than vanish.
        assert_eq!(BrowserWidth::within(900.0, 300.0).px(), BROWSER_PANE_MIN);
    }

    /// The checklist panel can be dragged to show a full step title, but not
    /// shut or so wide that the thread beside it disappears.
    #[test]
    fn the_execution_panel_width_stays_readable() {
        assert_eq!(ExecutionPanelWidth::new(10.0).px(), EXECUTION_PANEL_MIN);
        assert_eq!(ExecutionPanelWidth::new(-400.0).px(), EXECUTION_PANEL_MIN);
        assert_eq!(ExecutionPanelWidth::new(4_000.0).px(), EXECUTION_PANEL_MAX);
        assert_eq!(ExecutionPanelWidth::new(420.0).px(), 420.0);
        assert_eq!(ExecutionPanelWidth::default().px(), EXECUTION_PANEL_WIDTH);
    }

    /// Widening the checklist cannot spend the transcript: the room beside it
    /// is part of the bound, not something the reader has to fix afterwards.
    #[test]
    fn the_execution_panel_leaves_a_readable_transcript() {
        assert_eq!(
            ExecutionPanelWidth::within(900.0, 1_000.0).px(),
            1_000.0 - EXECUTION_PANEL_MIN_CHAT
        );
        assert_eq!(ExecutionPanelWidth::within(500.0, 1_000.0).px(), 500.0);
        // Room for neither: the panel keeps its own minimum rather than vanish.
        assert_eq!(
            ExecutionPanelWidth::within(900.0, 300.0).px(),
            EXECUTION_PANEL_MIN
        );
    }
}
