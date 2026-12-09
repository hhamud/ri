use crate::api::ModelCapabilities;
use crate::tool::ToolPresentation;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConnectionRetryStatus {
    pub attempt: u32,
    pub max_attempts: u32,
    pub delay_ms: u64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    AuthenticationFailed,
    SessionNotFound,
    InvalidMessage,
    InvalidRequest,
    ToolExecutionFailed,
    RateLimitExceeded,
    InternalError,
    WriteConflict,
    ProviderError,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    pub cache_hit_tokens: u32,
    pub cache_miss_tokens: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelUsageCost {
    pub model: String,
    pub prompt_tokens: u64,
    pub cache_hit_tokens: u64,
    pub cache_miss_tokens: u64,
    pub completion_tokens: u64,
    pub cost: f64,
}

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

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DailyUsage {
    pub date: String,
    pub cache_hit_tokens: u64,
    pub cache_miss_tokens: u64,
    pub completion_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolOutput {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallInfo {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeNode {
    pub id: String,
    pub parent_id: Option<String>,
    pub role: crate::message::MessageRole,
    pub preview: String,
    pub depth: usize,
    pub has_children: bool,
    pub entry_type: crate::message::EntryKind,
}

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
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub is_archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "SessionAccessMode::is_workspace_ref")]
    pub access_mode: SessionAccessMode,
}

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskSummaryPayload {
    pub total: usize,
    pub pending: usize,
    pub in_progress: usize,
    pub completed: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskSnapshotPayload {
    pub session_id: Option<String>,
    pub tasks: Vec<TaskEventPayload>,
    pub summary: TaskSummaryPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderBalance {
    pub provider: String,
    pub balance: String,
    pub currency: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LimitWindow {
    FiveHour,
    Weekly,
}

impl LimitWindow {
    pub const ALL: [LimitWindow; 2] = [LimitWindow::FiveHour, LimitWindow::Weekly];

    pub fn as_str(self) -> &'static str {
        match self {
            LimitWindow::FiveHour => "5h",
            LimitWindow::Weekly => "7d",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LimitWindow::FiveHour => "5-hour window",
            LimitWindow::Weekly => "Weekly window",
        }
    }

    pub fn period_secs(self) -> i64 {
        match self {
            LimitWindow::FiveHour => 5 * 60 * 60,
            LimitWindow::Weekly => 7 * 24 * 60 * 60,
        }
    }
}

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

    pub fn windows(self) -> &'static [LimitWindow] {
        match self {
            PlanKind::Subscription => &LimitWindow::ALL,
            PlanKind::ApiKey | PlanKind::Local => &[],
        }
    }

    pub fn meters(self, window: LimitWindow) -> bool {
        self.windows().contains(&window)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LimitSource {
    Provider,
    #[default]
    Local,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    #[default]
    Healthy,
    NearLimit,
    Reached,
    Unmetered,
    NoData,
    PerToken,
    CredentialMissing,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageWindow {
    pub window: LimitWindow,
    pub used_tokens: u64,
    pub requests: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceiling_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clears_at: Option<i64>,
    #[serde(default)]
    pub source: LimitSource,
}

impl UsageWindow {
    pub fn used_ratio(&self) -> Option<f32> {
        let ceiling = self.ceiling_tokens.filter(|c| *c > 0)?;
        Some((self.used_tokens as f64 / ceiling as f64).clamp(0.0, 1.0) as f32)
    }

    pub fn is_spent(&self) -> bool {
        self.ceiling_tokens
            .filter(|c| *c > 0)
            .is_some_and(|c| self.used_tokens >= c)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanLimits {
    pub provider: String,
    #[serde(default)]
    pub kind: PlanKind,
    #[serde(default)]
    pub status: PlanStatus,
    #[serde(default)]
    pub windows: Vec<UsageWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl PlanLimits {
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

    pub fn next_reset(&self) -> Option<(LimitWindow, i64)> {
        self.windows
            .iter()
            .filter_map(|w| w.clears_at.map(|at| (w.window, at)))
            .min_by_key(|(_, at)| *at)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditAnnotation {
    pub start: usize,
    pub end: usize,
    pub note: String,
}

#[cfg(test)]
mod session_summary_tests {
    use super::SessionSummaryData;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionAccessMode {
    #[default]
    Workspace,
    Custom,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostAccessScope {
    SingleTurn,
    Timed {
        expires_at_unix: i64,
    },
    #[default]
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SessionAccessPolicy {
    #[serde(default)]
    pub mode: SessionAccessMode,
    #[serde(default)]
    pub extra_fs_rules: Vec<CageFsRule>,
    #[serde(default)]
    pub allow_localhost: bool,
    #[serde(default)]
    pub scope: HostAccessScope,
    #[serde(default)]
    pub credential_guard: bool,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CageFsRule {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CagePolicySettings {
    #[serde(default)]
    pub connect_loopback: bool,
    #[serde(default = "default_cage_posture")]
    pub net_posture: String,
    #[serde(default)]
    pub net_allowlist: Vec<String>,
    #[serde(default)]
    pub net_dns: Vec<String>,
    #[serde(default)]
    pub exec_dirs: Vec<String>,
    #[serde(default)]
    pub protected_paths: Vec<String>,
    #[serde(default)]
    pub fs_rules: Vec<CageFsRule>,
    #[serde(default)]
    pub pids_max: Option<u32>,
    #[serde(default)]
    pub timeout_secs: u64,
    #[serde(default)]
    pub allow_unrestricted_host: bool,
    #[serde(default = "default_true")]
    pub default_credential_guard: bool,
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
