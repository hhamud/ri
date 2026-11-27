//! WebSocket protocol for server-client communication

// re-exported for downstream crates
use crate::api::ModelCapabilities;
use crate::tool::ToolPresentation;
use serde::{Deserialize, Serialize};

/// Transient provider failure; the current turn is still active.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConnectionRetryStatus {
    /// The upcoming request attempt (1-based, including the original request).
    pub attempt: u32,
    pub max_attempts: u32,
    pub delay_ms: u64,
    /// Safe summary only: never includes URLs, credentials, or response bodies.
    pub reason: String,
}

/// Error codes for server messages
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    AuthenticationFailed,
    SessionNotFound,
    InvalidMessage,
    /// The request was well-formed but its payload was rejected (e.g. a path
    /// outside the allowed server root).
    InvalidRequest,
    ToolExecutionFailed,
    RateLimitExceeded,
    InternalError,
    WriteConflict,
    ProviderError,
}

/// Token usage information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    pub cache_hit_tokens: u32,
    pub cache_miss_tokens: u32,
}

/// Per-model usage rollup for the Usage page.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelUsageCost {
    pub model: String,
    pub prompt_tokens: u64,
    pub cache_hit_tokens: u64,
    pub cache_miss_tokens: u64,
    pub completion_tokens: u64,
    pub cost: f64,
}

/// One persisted usage record for the Usage log tab.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UsageLogEntry {
    pub model: String,
    pub provider: String,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub cache_hit_tokens: u32,
    pub cache_miss_tokens: u32,
    pub timestamp: String,
    pub session_id: String,
}

/// Daily token totals for the Usage overview chart.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DailyUsage {
    pub date: String,
    pub cache_hit_tokens: u64,
    pub cache_miss_tokens: u64,
    pub completion_tokens: u64,
}

/// Tool execution output
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolOutput {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
}

/// Tool call info for history messages
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallInfo {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// Single history entry within a HistoryBatch
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub role: crate::message::MessageRole,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_blocks: Option<Vec<crate::content::ContentBlock>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallInfo>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_presentation: Option<ToolPresentation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_success: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    /// RFC3339 timestamp of when the entry was originally created, so clients
    /// can render the original time across history replay instead of
    /// re-stamping on every load. Optional for backward compatibility.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// Tree node data sent from server to client
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeNode {
    pub id: String,
    pub parent_id: Option<String>,
    pub role: crate::message::MessageRole,
    pub preview: String,
    pub depth: usize,
    /// Whether this node has children
    pub has_children: bool,
    /// Entry type (message, branch_summary, etc.)
    pub entry_type: crate::message::EntryKind,
}

/// Session summary for history list
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummaryData {
    pub session_id: String,
    pub name: String,
    pub message_count: usize,
    pub created_at: String,
    #[serde(default)]
    pub is_pinned: bool,
    #[serde(default)]
    pub run_state: crate::message::RunState,
    /// Workspace this session is bound to ("general" when unset).
    #[serde(default)]
    pub workspace_id: String,
    /// Whether this session is archived. Archived sessions stay listed (so they
    /// remain resumable) but are shown in the drawer's Archived view, not the
    /// active list. Defaults to false for peers that predate the field.
    #[serde(default)]
    pub is_archived: bool,
    /// The session that delegated this one, when it is a subagent session.
    /// Omitted for main sessions and for peers that predate the field, so a
    /// reader that does not know about nesting still sees a flat list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    /// Execution access tier for this session (`workspace`, `custom`, `full_host`).
    /// Omitted when `workspace` for backwards-compatibility and compact payloads.
    #[serde(default, skip_serializing_if = "SessionAccessMode::is_workspace_ref")]
    pub access_mode: SessionAccessMode,
}

/// Model summary for provider-backed model discovery
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelSummaryData {
    pub id: String,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ModelCapabilities>,
}

/// Task lifecycle event kind
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskEventKind {
    Created,
    Queued,
    Started,
    Progress,
    Completed,
    Failed,
    Cancelled,
}

/// Task event payload sent over websocket
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskEventPayload {
    pub task_id: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub kind: TaskEventKind,
    pub status: String,
    pub progress_pct: Option<u8>,
    pub message: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: String,
    pub finished_at: Option<String>,
    pub depth: usize,
    pub session_id: Option<String>,
}

/// Background task summary payload
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskSummaryPayload {
    pub total: usize,
    pub pending: usize,
    pub in_progress: usize,
    pub completed: usize,
    pub failed: usize,
}

/// Task snapshot payload used on start/reconnect
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskSnapshotPayload {
    pub session_id: Option<String>,
    pub tasks: Vec<TaskEventPayload>,
    pub summary: TaskSummaryPayload,
}

/// Provider balance info.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderBalance {
    pub provider: String,
    pub balance: String,
    pub currency: String,
}

/// The metering window a provider limit is expressed over.
///
/// Providers meter subscriptions over rolling windows, not calendar months: a
/// five-hour window that clears itself and a weekly one that does not. These are
/// the two windows RI counts usage in, and the two a user can set a ceiling on.
///
/// They belong to subscriptions only. An API key is billed by the token and a
/// local model is not billed at all, so neither has a window to fill or a
/// ceiling to approach — see [`PlanKind::windows`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LimitWindow {
    FiveHour,
    Weekly,
}

impl LimitWindow {
    /// Every window, longest last, in the order the Limits page draws them.
    pub const ALL: [LimitWindow; 2] = [LimitWindow::FiveHour, LimitWindow::Weekly];

    pub fn as_str(self) -> &'static str {
        match self {
            LimitWindow::FiveHour => "5h",
            LimitWindow::Weekly => "7d",
        }
    }

    /// Human label for a meter's heading.
    pub fn label(self) -> &'static str {
        match self {
            LimitWindow::FiveHour => "5-hour window",
            LimitWindow::Weekly => "Weekly window",
        }
    }

    /// Window length in seconds. The unit the rolling window is summed over.
    pub fn period_secs(self) -> i64 {
        match self {
            LimitWindow::FiveHour => 5 * 60 * 60,
            LimitWindow::Weekly => 7 * 24 * 60 * 60,
        }
    }
}

/// What a connection is: a subscription seat, a metered API key, or a local model.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlanKind {
    Subscription,
    #[default]
    ApiKey,
    Local,
}

impl PlanKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PlanKind::Subscription => "subscription",
            PlanKind::ApiKey => "API key",
            PlanKind::Local => "local",
        }
    }

    /// The rolling windows this kind of connection is metered in.
    ///
    /// Only a subscription has windows: the provider counts a seat's usage over
    /// a five-hour and a weekly window and throttles it. An API key is billed by
    /// the token, and a local model is not billed at all, so RI has nothing to
    /// sum over a period for either — reporting a window for them would mean
    /// inventing one, and a percentage against a ceiling nobody applies.
    pub fn windows(self) -> &'static [LimitWindow] {
        match self {
            PlanKind::Subscription => &LimitWindow::ALL,
            PlanKind::ApiKey | PlanKind::Local => &[],
        }
    }

    /// Whether a ceiling on `window` has anything to apply to for this kind.
    pub fn meters(self, window: LimitWindow) -> bool {
        self.windows().contains(&window)
    }
}

/// Where a window's numbers came from.
///
/// `Provider` is a figure the provider itself reported. `Local` is RI's own
/// count of the requests it sent. The page keeps them visually distinct so an
/// estimate is never mistaken for a provider number.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LimitSource {
    Provider,
    #[default]
    Local,
}

/// What a plan's limit cards should say.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    /// Under the ceiling in every window.
    #[default]
    Healthy,
    /// Within the last slice of a ceiling. Still usable.
    NearLimit,
    /// A window is at or past its ceiling.
    Reached,
    /// Usage is counted, but no ceiling is set, so there is no percentage to give.
    Unmetered,
    /// Nothing has been recorded in any window.
    NoData,
    /// The connection has no rolling window — it is billed by the token, so
    /// there is nothing to meter and no ceiling to approach.
    PerToken,
    /// The provider has no credential, so nothing can be sent to it.
    CredentialMissing,
    /// The OAuth grant expired or was revoked; signing in again is required.
    SignedOut,
}

impl PlanStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            PlanStatus::Healthy => "healthy",
            PlanStatus::NearLimit => "near limit",
            PlanStatus::Reached => "limit reached",
            PlanStatus::Unmetered => "no ceiling",
            PlanStatus::NoData => "no data",
            PlanStatus::PerToken => "per token",
            PlanStatus::CredentialMissing => "no credential",
            PlanStatus::SignedOut => "signed out",
        }
    }

    /// Whether the status means the connection can keep taking requests.
    pub fn is_usable(self) -> bool {
        matches!(
            self,
            PlanStatus::Healthy
                | PlanStatus::NearLimit
                | PlanStatus::Unmetered
                | PlanStatus::NoData
                | PlanStatus::PerToken
        )
    }
}

/// Usage inside one rolling window, plus the time it clears.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageWindow {
    pub window: LimitWindow,
    /// Prompt, cache and completion tokens sent through this provider.
    pub used_tokens: u64,
    pub requests: u64,
    /// The user's ceiling for this window in tokens. `None` means none is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceiling_tokens: Option<u64>,
    /// Absolute clock time the window clears. Present only when it holds usage:
    /// an empty window has nothing to wait for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clears_at: Option<i64>,
    #[serde(default)]
    pub source: LimitSource,
}

impl UsageWindow {
    /// Used divided by the ceiling, clamped to `0..=1`. `None` without a ceiling.
    pub fn used_ratio(&self) -> Option<f32> {
        let ceiling = self.ceiling_tokens.filter(|c| *c > 0)?;
        Some((self.used_tokens as f64 / ceiling as f64).clamp(0.0, 1.0) as f32)
    }

    /// True once the window is at or past its ceiling.
    pub fn is_spent(&self) -> bool {
        self.ceiling_tokens
            .filter(|c| *c > 0)
            .is_some_and(|c| self.used_tokens >= c)
    }
}

/// One connection's limits: the windows it is metered in, and where it stands.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanLimits {
    pub provider: String,
    #[serde(default)]
    pub kind: PlanKind,
    #[serde(default)]
    pub status: PlanStatus,
    /// The windows this plan is metered in, shortest first — empty for a kind
    /// that has none, such as an API key ([`PlanKind::windows`]).
    #[serde(default)]
    pub windows: Vec<UsageWindow>,
    /// A line the card can show under the meters, when there is something to say
    /// (why a plan is paused, or that a provider publishes no window data).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl PlanLimits {
    /// The window a meter should show: the first one that is spent, else the
    /// busiest, so a paused plan reads as paused rather than as its quietest
    /// number.
    pub fn tightest(&self) -> Option<&UsageWindow> {
        self.windows
            .iter()
            .find(|w| w.is_spent())
            .or_else(|| {
                self.windows
                    .iter()
                    .filter(|w| w.ceiling_tokens.is_some())
                    .max_by(|a, b| {
                        a.used_ratio()
                            .partial_cmp(&b.used_ratio())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
            })
            .or_else(|| self.windows.iter().max_by_key(|w| w.used_tokens))
    }

    /// The soonest window that clears, for the summary's "next reset".
    pub fn next_reset(&self) -> Option<(LimitWindow, i64)> {
        self.windows
            .iter()
            .filter_map(|w| w.clears_at.map(|at| (w.window, at)))
            .min_by_key(|(_, at)| *at)
    }
}

/// Annotation for batch-editing LLM outputs
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditAnnotation {
    pub start: usize,
    pub end: usize,
    pub note: String,
}

#[cfg(test)]
mod session_summary_tests {
    use super::SessionSummaryData;

    /// R1: `is_archived` decodes as false when a peer omits it, and round-trips
    /// when present, so mixed-version clients agree on the archive state.
    #[derive(serde::Serialize)]
    struct LegacySummary {
        session_id: &'static str,
        name: &'static str,
        message_count: usize,
        created_at: &'static str,
    }

    #[test]
    fn archived_flag_defaults_false_and_round_trips() {
        let without = serde_json::to_string(&LegacySummary {
            session_id: "s1",
            name: "Old",
            message_count: 0,
            created_at: "2026-01-01T00:00:00Z",
        })
        .unwrap();
        let decoded: SessionSummaryData =
            serde_json::from_str(&without).expect("decode without is_archived");
        assert!(!decoded.is_archived, "a missing field means not archived");
        assert!(
            decoded.parent_session_id.is_none(),
            "a peer that omits lineage still decodes as a main session"
        );

        let with = SessionSummaryData {
            session_id: "s2".to_string(),
            name: "Archived".to_string(),
            message_count: 3,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            is_pinned: false,
            run_state: crate::message::RunState::Idle,
            workspace_id: String::new(),
            is_archived: true,
            parent_session_id: None,
            access_mode: super::SessionAccessMode::Workspace,
        };
        let encoded = serde_json::to_string(&with).unwrap();
        let decoded: SessionSummaryData =
            serde_json::from_str(&encoded).expect("decode with is_archived");
        assert!(decoded.is_archived);
        assert_eq!(decoded.access_mode, super::SessionAccessMode::Workspace);

        let round: SessionSummaryData =
            serde_json::from_str(&serde_json::to_string(&decoded).unwrap()).unwrap();
        assert!(
            round.is_archived,
            "the flag survives a serialize/deserialize"
        );

        // Lineage and default access_mode are optional on the wire: a main
        // Workspace session omits both, while a child/host session carries them.
        let serialized = serde_json::to_string(&with).unwrap();
        assert!(
            !serialized.contains("parent_session_id"),
            "a main session omits lineage: {serialized}"
        );
        assert!(
            !serialized.contains("access_mode"),
            "a default workspace session omits access_mode: {serialized}"
        );
        let child = SessionSummaryData {
            parent_session_id: Some("s2".to_string()),
            access_mode: super::SessionAccessMode::FullHost,
            ..with.clone()
        };
        let decoded: SessionSummaryData =
            serde_json::from_str(&serde_json::to_string(&child).unwrap()).unwrap();
        assert_eq!(decoded.parent_session_id.as_deref(), Some("s2"));
        assert_eq!(decoded.access_mode, super::SessionAccessMode::FullHost);
    }

    #[test]
    fn session_access_policy_defaults_and_round_trips() {
        use super::{CageFsRule, HostAccessScope, SessionAccessMode, SessionAccessPolicy};

        let empty: SessionAccessPolicy = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, SessionAccessPolicy::default());
        assert_eq!(empty.mode, SessionAccessMode::Workspace);

        let full = SessionAccessPolicy {
            mode: SessionAccessMode::FullHost,
            extra_fs_rules: vec![CageFsRule::new("/Users/me/Desktop", true, true, false)],
            allow_localhost: true,
            scope: HostAccessScope::Timed {
                expires_at_unix: 1_900_000_000,
            },
            credential_guard: true,
            subagents_inherit: false,
        };
        let encoded = serde_json::to_string(&full).unwrap();
        let decoded: SessionAccessPolicy = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, full);
    }
}

/// Execution access tier for an individual session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionAccessMode {
    /// Default: sandboxed to the active workspace + per-session scratch directory.
    #[default]
    Workspace,
    /// Sandboxed, plus explicit per-session filesystem grants and optional host localhost access.
    Custom,
    /// Unrestricted execution on the host machine (optionally keeping credential guard).
    FullHost,
}

impl SessionAccessMode {
    pub fn is_workspace(self) -> bool {
        matches!(self, Self::Workspace)
    }

    pub fn is_workspace_ref(&self) -> bool {
        self.is_workspace()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Workspace => "Workspace Cage",
            Self::Custom => "Custom Access",
            Self::FullHost => "Full Computer",
        }
    }
}

/// Lifetime / auto-relock scope for `SessionAccessMode::FullHost`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostAccessScope {
    /// Automatically reverts to `Workspace` once the next assistant turn completes.
    SingleTurn,
    /// Automatically reverts to `Workspace` once `expires_at_unix` (UTC unix seconds) passes.
    Timed {
        expires_at_unix: i64,
    },
    /// Stays active until the user locks it or ends the session.
    #[default]
    Session,
}

/// Per-session execution access policy. Always defaults to `Workspace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SessionAccessPolicy {
    #[serde(default)]
    pub mode: SessionAccessMode,
    /// Extra filesystem rules applied in `Custom` mode (session-scoped).
    #[serde(default)]
    pub extra_fs_rules: Vec<CageFsRule>,
    /// Allow connecting to host localhost services (e.g. local LLM / DB) in `Custom` mode.
    #[serde(default)]
    pub allow_localhost: bool,
    /// Auto-relock scope used in `FullHost` mode.
    #[serde(default)]
    pub scope: HostAccessScope,
    /// When true in `FullHost` mode, keep Seatbelt denies on `~/.ssh`, Keychains,
    /// `protected_paths`, and `ri`'s database while allowing all other host access.
    #[serde(default)]
    pub credential_guard: bool,
    /// Whether delegated subagents inherit `FullHost` access (otherwise they stay in `Workspace`).
    #[serde(default)]
    pub subagents_inherit: bool,
}

impl SessionAccessPolicy {
    pub fn workspace() -> Self {
        Self::default()
    }

    pub fn full_host(scope: HostAccessScope, credential_guard: bool) -> Self {
        Self {
            mode: SessionAccessMode::FullHost,
            scope,
            credential_guard,
            ..Self::default()
        }
    }
}

/// One filesystem permission rule in the cage-policy editor.
///
/// The same shape is stored in `server_config.cage_fs_rules` (as JSON) and
/// carried over the wire, so the desktop and the policy compiler agree on
/// exactly one representation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CageFsRule {
    /// Absolute path on the server host.
    pub path: String,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub write: bool,
    #[serde(default)]
    pub exec: bool,
}

impl CageFsRule {
    pub fn new(path: impl Into<String>, read: bool, write: bool, exec: bool) -> Self {
        Self {
            path: path.into(),
            read,
            write,
            exec,
        }
    }

    /// True when every mode bit is clear: an explicit deny.
    pub fn is_deny(&self) -> bool {
        !self.read && !self.write && !self.exec
    }

    pub fn mode_label(&self) -> &'static str {
        match (self.read, self.write, self.exec) {
            (true, true, true) => "rwx",
            (true, true, false) => "rw",
            (true, false, false) => "r",
            (false, false, false) => "deny",
            _ => "custom",
        }
    }
}

/// Editable cage-policy defaults, shared by Settings and the server.
///
/// These are defaults for *new* sessions; running sessions keep the policy
/// they were provisioned with. Built-in denies (protected paths, credentials,
/// other sessions) always win over a rule here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CagePolicySettings {
    /// Allow a session to connect to TCP listeners it created itself.
    #[serde(default)]
    pub connect_loopback: bool,
    /// "hermetic" | "public" | "allowlist".
    #[serde(default = "default_cage_posture")]
    pub net_posture: String,
    /// CIDRs or addresses an allowlist posture may reach.
    #[serde(default)]
    pub net_allowlist: Vec<String>,
    /// DNS resolvers sessions may use.
    #[serde(default)]
    pub net_dns: Vec<String>,
    /// Shared read/execute directories.
    #[serde(default)]
    pub exec_dirs: Vec<String>,
    /// Paths sessions may never touch.
    #[serde(default)]
    pub protected_paths: Vec<String>,
    /// Extra filesystem rules; a rule with all mode bits clear is a deny.
    #[serde(default)]
    pub fs_rules: Vec<CageFsRule>,
    /// Aggregate process limit per session.
    #[serde(default)]
    pub pids_max: Option<u32>,
    /// Default command timeout in seconds; zero means the built-in default.
    #[serde(default)]
    pub timeout_secs: u64,
    /// Server-level gate allowing individual sessions to opt into Full Computer (`full_host`) mode.
    #[serde(default)]
    pub allow_unrestricted_host: bool,
    /// Pre-select Credential Guard when enabling Full Computer mode.
    #[serde(default = "default_true")]
    pub default_credential_guard: bool,
    /// Optional idle timeout in minutes before Full Computer mode auto-relocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unrestricted_idle_timeout_mins: Option<u32>,
}

pub fn default_cage_posture() -> String {
    "public".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for CagePolicySettings {
    fn default() -> Self {
        Self {
            connect_loopback: true,
            net_posture: default_cage_posture(),
            net_allowlist: Vec::new(),
            net_dns: Vec::new(),
            exec_dirs: Vec::new(),
            protected_paths: Vec::new(),
            fs_rules: Vec::new(),
            pids_max: None,
            timeout_secs: 0,
            allow_unrestricted_host: cfg!(target_os = "macos"),
            default_credential_guard: true,
            unrestricted_idle_timeout_mins: Some(30),
        }
    }
}
