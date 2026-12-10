use anyhow::{Context, Result};
use ri_sdk::extension::ToolResult;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

use super::client::CageClient;
use super::policy::{
    credential_guard_denied_paths, normalize_session_access_policy, policy_toml_with_grants,
    CageConfig,
};
use ri_cage::protocol::{Request, Response};
use ri_sdk::protocol::{
    CagePolicySettings, HostAccessScope, SessionAccessMode, SessionAccessPolicy,
};

pub(crate) struct CageSession {
    session_id: String,
    client: CageClient,
    config: CageConfig,
    uid: u32,
    gid: u32,
    state: Mutex<CageState>,
}

struct CageState {
    workspace: Option<PathBuf>,
    last_policy: Option<String>,
}

#[derive(Clone, Copy)]
enum Backend {
    Socket,
    #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
    Macos,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BackendCapabilities {
    address_filter: bool,
    session_loopback: bool,
}

impl Backend {
    fn name(self) -> &'static str {
        match self {
            Backend::Socket => "Linux eBPF",
            #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
            Backend::Macos => "macOS Seatbelt (experimental)",
        }
    }

    fn capabilities(self) -> BackendCapabilities {
        match self {
            Backend::Socket => BackendCapabilities {
                address_filter: true,
                session_loopback: true,
            },
            #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
            Backend::Macos => BackendCapabilities {
                address_filter: false,
                session_loopback: false,
            },
        }
    }

    fn enforces_session_loopback(self) -> bool {
        self.capabilities().session_loopback
    }
}

const DISABLED_BACKEND_NAME: &str =
    "disabled (enable linux-ebpf on Linux or macos-sandbox on macOS)";

fn narrow_to_capabilities(backend: Backend, config: &mut CageConfig) {
    let caps = backend.capabilities();
    if !caps.address_filter {
        if config.net_mode == "allowlist" {
            log::warn!(
                "{} cannot filter by address; an allowlist posture runs with hermetic networking",
                backend.name()
            );
            config.apply_net_posture("hermetic", Vec::new());
        } else if config.net_mode == "deny" && !config.net_dns.is_empty() {
            log::warn!(
                "{} cannot grant DNS exceptions inside a hermetic posture; the resolver list is dropped",
                backend.name()
            );
            config.net_dns.clear();
        }
    }
    if !caps.session_loopback && config.connect_loopback {
        log::warn!(
            "{} cannot enforce session-owned loopback; loopback stays denied in sessions",
            backend.name()
        );
        config.connect_loopback = false;
    }
}

fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn policy_is_expired(policy: &SessionAccessPolicy) -> bool {
    policy.mode == SessionAccessMode::FullHost
        && matches!(
            policy.scope,
            HostAccessScope::Timed { expires_at_unix } if expires_at_unix <= unix_now_secs()
        )
}

fn session_extra_fs_rules(policy: &SessionAccessPolicy) -> Vec<ri_cage::policy::schema::FsRule> {
    if policy.mode != SessionAccessMode::Custom {
        return Vec::new();
    }
    policy
        .extra_fs_rules
        .iter()
        .map(|rule| ri_cage::policy::schema::FsRule {
            path: super::policy::canonical_rule_path(&rule.path),
            mode: ri_cage::policy::schema::FsMode {
                read: rule.read,
                write: rule.write,
                exec: rule.exec,
            },
        })
        .collect()
}

fn append_host_audit_record(
    audit_dir: &std::path::Path,
    session_id: &str,
    credential_guard: bool,
    cwd: &std::path::Path,
    tool: &str,
    command: &str,
) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(audit_dir);
    let path = audit_dir.join("host-access.jsonl");
    let preview: String = command.replace('\n', " ").chars().take(240).collect();
    #[derive(serde::Serialize)]
    struct HostAuditEntry<'a> {
        hook: &'static str,
        session_id: &'a str,
        denied: bool,
        path: String,
        pid: u32,
        ts: String,
        tool: &'a str,
    }
    let entry = HostAuditEntry {
        hook: if credential_guard {
            "host_guarded"
        } else {
            "host_unrestricted"
        },
        session_id,
        denied: false,
        path: format!("{} $ {}", cwd.display(), preview),
        pid: std::process::id(),
        ts: chrono::Utc::now().to_rfc3339(),
        tool,
    };
    if let Ok(line) = serde_json::to_string(&entry) {
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(file, "{line}");
        }
    }
}

pub struct CageCoordinator {
    worktree_rules: RwLock<HashMap<String, (PathBuf, Vec<ri_cage::policy::schema::FsRule>)>>,
    session_policies: RwLock<HashMap<String, SessionAccessPolicy>>,
    initialized_sessions: RwLock<HashSet<String>>,
    workers: super::worker::WorkerPool,
    undo: std::sync::OnceLock<Arc<super::undo::UndoTracker>>,
    backend: Option<Backend>,
    #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
    native: ri_cage::macos::Runner,
    socket: PathBuf,
    sessions: RwLock<HashMap<String, Arc<CageSession>>>,
    config: RwLock<CageConfig>,
}

impl CageCoordinator {
    pub fn new(config: CageConfig) -> Self {
        let backend = if cfg!(all(target_os = "linux", feature = "linux-ebpf")) {
            Some(Backend::Socket)
        } else {
            #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
            {
                Some(Backend::Macos)
            }
            #[cfg(not(all(target_os = "macos", feature = "macos-sandbox")))]
            {
                None
            }
        };
        let mut config = config;
        if let Some(backend) = backend {
            narrow_to_capabilities(backend, &mut config);
        }
        Self {
            worktree_rules: Default::default(),
            session_policies: Default::default(),
            initialized_sessions: Default::default(),
            workers: Default::default(),
            undo: std::sync::OnceLock::new(),
            backend,
            #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
            native: Default::default(),
            socket: config.socket.clone(),
            sessions: RwLock::new(HashMap::new()),
            config: RwLock::new(config),
        }
    }

    pub fn attach_undo_tracker(&self, tracker: Arc<super::undo::UndoTracker>) {
        let _ = self.undo.set(tracker);
    }

    pub fn undo_tracker(&self) -> Option<&Arc<super::undo::UndoTracker>> {
        self.undo.get()
    }

    async fn ensure_session_scratch_ready(
        &self,
        session_id: &str,
        config: &CageConfig,
    ) -> Result<PathBuf> {
        let scratch = config.scratch_dir.join(session_id);
        if self.initialized_sessions.read().await.contains(session_id) && scratch.is_dir() {
            return Ok(scratch);
        }
        for dir in [
            "",
            "cargo-home",
            "cargo-target",
            "tmp",
            "cache",
            "config",
            "state",
        ] {
            std::fs::create_dir_all(scratch.join(dir)).with_context(|| {
                format!("create session scratch dir {}", scratch.join(dir).display())
            })?;
        }
        for dir in super::policy::uv_dir_paths(session_id, config) {
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("create session uv dir {}", dir.display()))?;
        }
        stage_host_login(session_id, config);
        self.initialized_sessions
            .write()
            .await
            .insert(session_id.to_string());
        Ok(scratch)
    }

    pub(crate) async fn register_worktree(
        &self,
        worktree: &crate::workspaces::session_worktrees::SessionWorktree,
    ) {
        self.worktree_rules.write().await.insert(
            worktree.session_id.clone(),
            (PathBuf::from(&worktree.checkout_dir), worktree.git_rules()),
        );
    }

    pub(crate) async fn inherit_subagent_worktree(&self, parent: &str, child: &str) {
        let mut rules = self.worktree_rules.write().await;
        if let Some(grants) = rules.get(parent).cloned() {
            rules.insert(child.to_string(), grants);
        }
    }

    pub(crate) async fn inherit_subagent_access(&self, parent: &str, child: &str) {
        let parent_policy = self.effective_session_access(parent).await;
        let child_policy = match parent_policy.mode {
            SessionAccessMode::Workspace => return,
            SessionAccessMode::Custom => parent_policy,
            SessionAccessMode::FullHost if parent_policy.subagents_inherit => parent_policy,
            SessionAccessMode::FullHost => return,
        };
        self.session_policies
            .write()
            .await
            .insert(child.to_string(), child_policy);
    }

    pub async fn set_session_access(
        &self,
        session_id: &str,
        policy: SessionAccessPolicy,
    ) -> Result<SessionAccessPolicy, String> {
        let normalized = normalize_session_access_policy(&policy)?;
        if normalized.mode == SessionAccessMode::FullHost {
            if !self.config.read().await.allow_unrestricted_host {
                return Err(
                    "Full Computer mode is disabled in Server Settings -> Development".into(),
                );
            }
            if policy_is_expired(&normalized) {
                return Err("timed Full Computer access expiration is in the past".into());
            }
        }
        {
            let mut policies = self.session_policies.write().await;
            if normalized == SessionAccessPolicy::default() {
                policies.remove(session_id);
            } else {
                policies.insert(session_id.to_string(), normalized.clone());
            }
        }
        #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
        self.native.invalidate_session(session_id);
        if let Some(handle) = self.sessions.read().await.get(session_id).cloned() {
            let mut state = handle.state.lock().await;
            state.workspace = None;
        }
        Ok(normalized)
    }

    pub async fn hydrate_session_access(
        &self,
        session_id: &str,
        policy: SessionAccessPolicy,
    ) -> SessionAccessPolicy {
        let allow_host = self.config.read().await.allow_unrestricted_host;
        let effective = if (policy.mode == SessionAccessMode::FullHost && !allow_host)
            || policy_is_expired(&policy)
        {
            SessionAccessPolicy::workspace()
        } else {
            normalize_session_access_policy(&policy).unwrap_or_default()
        };
        let mut policies = self.session_policies.write().await;
        if effective == SessionAccessPolicy::default() {
            policies.remove(session_id);
        } else {
            policies.insert(session_id.to_string(), effective.clone());
        }
        effective
    }

    pub async fn effective_session_access(&self, session_id: &str) -> SessionAccessPolicy {
        let current = self
            .session_policies
            .read()
            .await
            .get(session_id)
            .cloned()
            .unwrap_or_default();
        if current.mode == SessionAccessMode::FullHost {
            let allow_host = self.config.read().await.allow_unrestricted_host;
            if !allow_host || policy_is_expired(&current) {
                self.session_policies.write().await.remove(session_id);
                return SessionAccessPolicy::workspace();
            }
        }
        current
    }

    pub async fn on_turn_finished(&self, session_id: &str) -> Option<SessionAccessPolicy> {
        let relocked = {
            let mut policies = self.session_policies.write().await;
            let current = policies.get(session_id)?;
            let should_relock = current.mode == SessionAccessMode::FullHost
                && (matches!(current.scope, HostAccessScope::SingleTurn)
                    || policy_is_expired(current));
            if should_relock {
                policies.remove(session_id);
                true
            } else {
                false
            }
        };
        if relocked {
            #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
            self.native.invalidate_session(session_id);
            Some(SessionAccessPolicy::workspace())
        } else {
            None
        }
    }

    pub(crate) fn mark_workspace_workers_dirty(&self, workspace: &std::path::Path) {
        let canon = std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
        self.workers.mark_workspace_dirty(&canon);
    }

    async fn snapshot_bash_before(
        &self,
        workspace: &std::path::Path,
    ) -> Option<super::undo::BashWorkspaceSnapshot> {
        let tracker = self.undo.get()?.clone();
        let ws = workspace.to_path_buf();
        tokio::task::spawn_blocking(move || tracker.snapshot_workspace_before_bash(&ws))
            .await
            .ok()
            .flatten()
    }

    async fn record_bash_after(
        &self,
        session_id: &str,
        command: &str,
        before: Option<super::undo::BashWorkspaceSnapshot>,
    ) {
        let (Some(tracker), Some(snap)) = (self.undo.get(), before) else {
            return;
        };
        if let Err(e) = tracker
            .record_workspace_after_bash(session_id, command, snap)
            .await
        {
            log::warn!(
                "undo history lost for session {session_id}: this bash step cannot be undone ({e:#})"
            );
        }
    }

    fn snapshot_worker_op_before(
        &self,
        workspace: &std::path::Path,
        op: &ri_cage_abi::worker::WorkerOp,
    ) -> Option<super::undo::SingleFileBefore> {
        let tracker = self.undo.get()?;
        let path = match op {
            ri_cage_abi::worker::WorkerOp::Write { path, .. }
            | ri_cage_abi::worker::WorkerOp::Edit { path, .. } => path.as_str(),
            _ => return None,
        };
        tracker.snapshot_single_file_before(workspace, path)
    }

    async fn record_worker_op_after(
        &self,
        session_id: &str,
        tool_name: &str,
        before: Option<super::undo::SingleFileBefore>,
    ) {
        let (Some(tracker), Some(snap)) = (self.undo.get(), before) else {
            return;
        };
        if let Err(e) = tracker
            .record_single_file_after(session_id, tool_name, snap)
            .await
        {
            log::warn!(
                "undo history lost for session {session_id}: this {tool_name} step cannot be undone ({e:#})"
            );
        }
    }

    async fn worktree_grants(&self, session_id: &str) -> Vec<ri_cage::policy::schema::FsRule> {
        self.worktree_rules
            .read()
            .await
            .get(session_id)
            .map(|(_, rules)| rules.clone())
            .unwrap_or_default()
    }

    pub fn is_available(&self) -> bool {
        match self.backend {
            None => false,
            Some(Backend::Socket) => super::client::cage_available_with(&self.socket),
            #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
            Some(Backend::Macos) => ri_cage::macos::available(),
        }
    }

    pub fn backend_name(&self) -> &'static str {
        self.backend.map_or(DISABLED_BACKEND_NAME, Backend::name)
    }

    pub fn supports_session_loopback(&self) -> bool {
        self.backend.is_none_or(Backend::enforces_session_loopback)
    }

    #[cfg(test)]
    pub(crate) fn test_socket(config: CageConfig) -> Self {
        Self {
            backend: Some(Backend::Socket),
            config: RwLock::new(config.clone()),
            ..Self::new(config)
        }
    }

    pub async fn set_net_posture(&self, posture: &str, allowlist: Vec<String>) {
        let mut config = self.config.write().await;
        config.apply_net_posture(posture, allowlist);
        if let Some(backend) = self.backend {
            narrow_to_capabilities(backend, &mut config);
        }
    }

    pub async fn set_cage_settings(&self, connect_loopback: bool) {
        let mut config = self.config.write().await;
        config.apply_cage_settings(connect_loopback);
        if let Some(backend) = self.backend {
            narrow_to_capabilities(backend, &mut config);
        }
    }

    pub async fn set_cage_policy(&self, settings: &CagePolicySettings) {
        let mut config = self.config.write().await;
        config.apply_policy_settings(settings);
        if let Some(backend) = self.backend {
            narrow_to_capabilities(backend, &mut config);
        }
        self.workers.invalidate_all();
    }

    pub async fn config(&self) -> CageConfig {
        self.config.read().await.clone()
    }

    async fn session_handle(&self, session_id: &str) -> Arc<CageSession> {
        let sessions = &self.sessions;
        if let Some(existing) = sessions.read().await.get(session_id) {
            return existing.clone();
        }
        let config = self.config.read().await.clone();
        let mut write = sessions.write().await;
        write
            .entry(session_id.to_string())
            .or_insert_with(|| {
                Arc::new(CageSession {
                    session_id: session_id.to_string(),
                    client: CageClient::new(config.socket.clone()),
                    uid: unsafe { libc::geteuid() },
                    gid: unsafe { libc::getegid() },
                    config,
                    state: Mutex::new(CageState {
                        workspace: None,
                        last_policy: None,
                    }),
                })
            })
            .clone()
    }

    pub async fn run_caged(
        &self,
        session_id: &str,
        workspace: &PathBuf,
        command: &str,
        timeout_secs: u64,
    ) -> Result<ToolResult> {
        let before = self.snapshot_bash_before(workspace).await;
        let res = self
            .run_caged_tool(session_id, workspace, command, timeout_secs, "bash")
            .await;
        self.record_bash_after(session_id, command, before).await;
        self.mark_workspace_workers_dirty(workspace);
        res
    }

    pub async fn run_caged_cancellable(
        &self,
        session_id: &str,
        workspace: &PathBuf,
        command: &str,
        timeout_secs: u64,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<ToolResult> {
        let before = self.snapshot_bash_before(workspace).await;
        let res = match self.backend {
            Some(Backend::Socket) => {
                self.run_caged_tool_inner_cancellable(
                    session_id,
                    workspace,
                    command,
                    timeout_secs,
                    "bash",
                    cancel,
                )
                .await
            }
            #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
            Some(Backend::Macos) => {
                tokio::select! {
                    biased;
                    result = self.run_caged_tool(session_id, workspace, command, timeout_secs, "bash") => result,
                    _ = cancel.cancelled() => {
                        Ok(ToolResult::error("Tool execution cancelled by user"))
                    }
                }
            }
            None => anyhow::bail!("cage backend unavailable"),
        };
        self.record_bash_after(session_id, command, before).await;
        self.mark_workspace_workers_dirty(workspace);
        res
    }

    pub async fn run_host_unrestricted_cancellable(
        &self,
        session_id: &str,
        cwd: &std::path::Path,
        command: &str,
        timeout_secs: u64,
        credential_guard: bool,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<ToolResult> {
        let config = self.config.read().await.clone();
        if !config.allow_unrestricted_host {
            return Ok(ToolResult::error(
                "[ri-cage] Full Computer mode is disabled in Server Settings -> Development",
            ));
        }
        let timeout_secs = timeout_secs.max(1);
        append_host_audit_record(
            &config.audit_dir,
            session_id,
            credential_guard,
            cwd,
            "bash",
            command,
        );
        let before = self.snapshot_bash_before(cwd).await;

        let res = {
            #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
            {
                let run_future = async {
                    let response = if credential_guard {
                        let denied = credential_guard_denied_paths(&config);
                        self.native
                            .run_guarded_host(session_id, &denied, cwd, command, timeout_secs)
                            .await?
                    } else {
                        self.native
                            .run_unrestricted(session_id, cwd, command, timeout_secs)
                            .await?
                    };
                    match response {
                        Response::Spawn {
                            exit_code,
                            stdout,
                            stderr,
                            killed,
                        } => {
                            if killed {
                                return Ok(ToolResult::error(stderr));
                            }
                            Ok(render_spawn_result(
                                exit_code,
                                &stdout,
                                &stderr,
                                false,
                                timeout_secs,
                            ))
                        }
                        _ => unreachable!("native runner returns only spawn results"),
                    }
                };
                tokio::select! {
                    biased;
                    result = run_future => result,
                    _ = cancel.cancelled() => Ok(ToolResult::error("Tool execution cancelled by user")),
                }
            }
            #[cfg(not(all(target_os = "macos", feature = "macos-sandbox")))]
            {
                let _ = credential_guard;
                let _ = &credential_guard_denied_paths;
                run_unix_unrestricted_cancellable(cwd, command, timeout_secs, cancel).await
            }
        };
        self.record_bash_after(session_id, command, before).await;
        self.mark_workspace_workers_dirty(cwd);
        res
    }

    pub async fn run_worker_op(
        &self,
        session_id: &str,
        workspace: &std::path::Path,
        op: ri_cage_abi::worker::WorkerOp,
        timeout_secs: u64,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<ToolResult> {
        let tool_name = worker_tool_name(&op);
        anyhow::ensure!(
            !session_id.is_empty()
                && session_id.len() <= 128
                && session_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "invalid cage session id"
        );
        let worker_bin = super::worker::resolve_worker_binary()?;
        let workspace = std::fs::canonicalize(workspace)
            .with_context(|| format!("cage workspace missing: {}", workspace.display()))?;
        let timeout = std::time::Duration::from_secs(timeout_secs.max(1));
        let config = self.config.read().await.clone();
        let access = self.effective_session_access(session_id).await;
        let undo_before = self.snapshot_worker_op_before(&workspace, &op);

        if access.mode == SessionAccessMode::FullHost {
            if !config.allow_unrestricted_host {
                return Ok(ToolResult::error(
                    "[ri-cage] Full Computer mode is disabled in Server Settings -> Development",
                ));
            }
            append_host_audit_record(
                &config.audit_dir,
                session_id,
                access.credential_guard,
                &workspace,
                tool_name,
                tool_name,
            );
            let credential_guard = access.credential_guard;
            let denied = if credential_guard {
                credential_guard_denied_paths(&config)
            } else {
                Vec::new()
            };
            let mut hasher = blake3::Hasher::new();
            hasher.update(b"full_host\0");
            hasher.update(&[u8::from(credential_guard)]);
            hasher.update(workspace.as_os_str().as_encoded_bytes());
            hasher.update(b"\0");
            hasher.update(worker_bin.as_os_str().as_encoded_bytes());
            for path in &denied {
                hasher.update(b"\0");
                hasher.update(path.as_os_str().as_encoded_bytes());
            }
            let worker_key = format!("fh:{}", hasher.finalize().to_hex());
            let worker_key_spawn = worker_key.clone();
            let resp = self
                .workers
                .call_with(
                    worker_key,
                    workspace.clone(),
                    op,
                    timeout,
                    Some(cancel),
                    || {
                        let worker_key_spawn = worker_key_spawn.clone();
                        let denied = denied.clone();
                        let workspace = workspace.clone();
                        let worker_bin = worker_bin.clone();
                        async move {
                            #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
                            {
                                let managed = if credential_guard {
                                    self.native
                                        .spawn_guarded_host_worker(
                                            &worker_key_spawn,
                                            &denied,
                                            &workspace,
                                            &worker_bin,
                                        )
                                        .await?
                                } else {
                                    self.native
                                        .spawn_unrestricted_worker(
                                            &worker_key_spawn,
                                            &workspace,
                                            &worker_bin,
                                        )
                                        .await?
                                };
                                Ok(super::worker::from_macos_managed(managed))
                            }
                            #[cfg(not(all(target_os = "macos", feature = "macos-sandbox")))]
                            {
                                let _ = (worker_key_spawn, credential_guard, denied);
                                super::worker::spawn_unrestricted_local_worker(
                                    &worker_bin,
                                    &workspace,
                                )
                            }
                        }
                    },
                )
                .await?;
            self.record_worker_op_after(session_id, tool_name, undo_before)
                .await;
            return Ok(render_archived_worker_response(tool_name, &resp));
        }

        let res = match self.backend {
            None => anyhow::bail!(
                "no containment backend enabled for this platform; enable linux-ebpf on Linux or macos-sandbox on macOS"
            ),
            #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
            Some(Backend::Macos) => {
                let extra_rules = session_extra_fs_rules(&access);
                let worktree_grants = self.worktree_grants(session_id).await;
                let policy = super::policy::macos_worker_policy(
                    &workspace,
                    &config,
                    &extra_rules,
                    &worktree_grants,
                )?;
                let policy_json = serde_json::to_vec(&policy)
                    .context("serialize worker policy fingerprint")?;
                let mut hasher = blake3::Hasher::new();
                hasher.update(b"macos_worker\0");
                hasher.update(workspace.as_os_str().as_encoded_bytes());
                hasher.update(b"\0");
                hasher.update(worker_bin.as_os_str().as_encoded_bytes());
                hasher.update(b"\0");
                hasher.update(&policy_json);
                let worker_key = format!("mc:{}", hasher.finalize().to_hex());
                let worker_key_spawn = worker_key.clone();
                let resp = self
                    .workers
                    .call_with(
                        worker_key,
                        workspace.clone(),
                        op,
                        timeout,
                        Some(cancel),
                        || {
                            let worker_key_spawn = worker_key_spawn.clone();
                            let policy = policy.clone();
                            let workspace = workspace.clone();
                            let worker_bin = worker_bin.clone();
                            async move {
                                let managed = self
                                    .native
                                    .spawn_caged_worker(
                                        &worker_key_spawn,
                                        &policy,
                                        &workspace,
                                        &worker_bin,
                                    )
                                    .await?;
                                Ok(super::worker::from_macos_managed(managed))
                            }
                        },
                    )
                    .await?;
                Ok(render_archived_worker_response(tool_name, &resp))
            }
            Some(Backend::Socket) => {
                let session = self.session_handle(session_id).await;
                self.run_caged_worker_linux(
                    &session,
                    &workspace,
                    &worker_bin,
                    op,
                    timeout_secs,
                    cancel,
                )
                .await
            }
        };
        if res.is_ok() {
            self.record_worker_op_after(session_id, tool_name, undo_before)
                .await;
        }
        res
    }

    pub async fn run_caged_tool(
        &self,
        session_id: &str,
        workspace: &PathBuf,
        command: &str,
        timeout_secs: u64,
        tool: &str,
    ) -> Result<ToolResult> {
        match self.backend {
            None => anyhow::bail!("no containment backend enabled for this platform; enable linux-ebpf on Linux or macos-sandbox on macOS"),
            Some(Backend::Socket) => self
                .run_caged_tool_inner(session_id, workspace, command, timeout_secs, tool)
                .await,
            #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
            Some(Backend::Macos) => {
                anyhow::ensure!(!session_id.is_empty() && session_id.len() <= 128
                    && session_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
                    "invalid macOS cage session id");
                let config = self.config.read().await.clone();
                let workspace = std::fs::canonicalize(workspace).context("resolve macOS workspace")?;
                let scratch = self.ensure_session_scratch_ready(session_id, &config).await?;
                let access = self.effective_session_access(session_id).await;
                let extra_rules = session_extra_fs_rules(&access);
                let allow_localhost =
                    access.mode == SessionAccessMode::Custom && access.allow_localhost;
                let mut policy = super::policy::macos_policy_with_session_rules(
                    session_id,
                    &workspace,
                    &scratch,
                    &config,
                    &extra_rules,
                )?;
                policy.fs.extend(self.worktree_grants(session_id).await);
                match self
                    .native
                    .run_with_localhost(
                        ri_cage::macos::SandboxRun {
                            session: session_id,
                            policy: &policy,
                            cwd: &workspace,
                            scratch: &scratch,
                            command,
                            timeout: timeout_secs,
                        },
                        allow_localhost,
                    )
                    .await?
                {
                    Response::Spawn { exit_code, stdout, stderr, killed } => {
                        if killed { return Ok(ToolResult::error(stderr)); }
                        Ok(render_spawn_result(exit_code, &stdout, &stderr, false, timeout_secs))
                    }
                    _ => unreachable!("native runner returns only spawn results"),
                }
            }
        }
    }

    pub async fn deprovision(&self, session_id: &str) {
        self.session_policies.write().await.remove(session_id);
        self.initialized_sessions.write().await.remove(session_id);
        #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
        if matches!(self.backend, Some(Backend::Macos)) {
            self.native.kill_session(session_id);
            return;
        }
        let handle = self.sessions.write().await.remove(session_id);
        let Some(session) = handle else { return };
        let _state = session.state.lock().await;
        match session
            .client
            .request(Request::DeProvision {
                session_id: session.session_id.clone(),
            })
            .await
        {
            Ok(Response::Ok { .. }) => {
                log::info!("ri-cage session deprovisioned session_id={session_id}")
            }
            Ok(Response::Error { message }) => {
                log::warn!("ri-cage deprovision failed for {session_id}: {message}")
            }
            Ok(other) => log::warn!("unexpected ri-cage deprovision response: {other:?}"),
            Err(e) => log::warn!("ri-cage deprovision failed for {session_id}: {e:#}"),
        }
    }

    pub(crate) async fn cleanup_scratch(&self, session_id: &str) -> Result<()> {
        anyhow::ensure!(
            !session_id.is_empty()
                && session_id.len() <= 128
                && session_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "invalid cage session id for scratch cleanup"
        );
        self.initialized_sessions.write().await.remove(session_id);
        let scratch = self.config.read().await.scratch_dir.join(session_id);
        let result = match tokio::fs::symlink_metadata(&scratch).await {
            Ok(metadata) if metadata.is_symlink() => tokio::fs::remove_file(&scratch).await,
            Ok(_) => tokio::fs::remove_dir_all(&scratch).await,
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => {
                log::info!("removed session scratch {}", scratch.display());
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => {
                Err(error).with_context(|| format!("remove session scratch {}", scratch.display()))
            }
        }
    }
}

fn render_archived_worker_response(
    tool_name: &str,
    frame: &ri_cage_abi::worker::ArchivedResponseFrame,
) -> ToolResult {
    let resp = frame.archived();
    if resp.ok {
        let mut tr = ToolResult::success(resp.output.as_str().to_owned());
        if let Some(pres) = resp.presentation.as_ref() {
            let tp = ri_sdk::ToolPresentation {
                file_path: pres.file_path.as_deref().map(str::to_owned),
                diff: pres
                    .diff
                    .as_deref()
                    .filter(|d| !d.is_empty())
                    .map(str::to_owned),
                operation: Some(ri_sdk::config::ToolOperation::from_tool_name(tool_name)),
                ..Default::default()
            };
            tr.presentation = Some(tp);
        }
        tr
    } else {
        render_worker_error(
            tool_name,
            resp.error
                .as_deref()
                .unwrap_or("worker operation failed")
                .to_owned(),
        )
    }
}

fn render_worker_response(
    tool_name: &str,
    resp: ri_cage_abi::worker::WorkerResponse,
) -> ToolResult {
    if resp.ok {
        let mut tr = ToolResult::success(resp.output);
        if let Some(pres) = resp.presentation {
            let mut tp = ri_sdk::ToolPresentation {
                file_path: pres.file_path,
                diff: pres.diff,
                operation: Some(ri_sdk::config::ToolOperation::from_tool_name(tool_name)),
                ..Default::default()
            };
            if tp.diff.as_deref().is_some_and(str::is_empty) {
                tp.diff = None;
            }
            tr.presentation = Some(tp);
        }
        tr
    } else {
        render_worker_error(
            tool_name,
            resp.error
                .unwrap_or_else(|| "worker operation failed".into()),
        )
    }
}

fn worker_tool_name(op: &ri_cage_abi::worker::WorkerOp) -> &'static str {
    match op {
        ri_cage_abi::worker::WorkerOp::Ping => "ping",
        ri_cage_abi::worker::WorkerOp::Read { .. } => "read",
        ri_cage_abi::worker::WorkerOp::Write { .. } => "write",
        ri_cage_abi::worker::WorkerOp::Edit { .. } => "edit",
        ri_cage_abi::worker::WorkerOp::Find { .. } => "find",
        ri_cage_abi::worker::WorkerOp::Grep { .. } => "grep",
        ri_cage_abi::worker::WorkerOp::Sync { .. } => "sync",
    }
}

fn render_worker_error(tool_name: &str, raw_err: String) -> ToolResult {
    let denied = raw_err.contains("Operation not permitted")
        || raw_err.contains("Permission denied")
        || raw_err.contains("not permitted");
    let msg = if denied {
        format!(
            "[ri-cage] {tool_name} blocked by the session policy (sandbox deny); \
             stay within the workspace or session scratch\n{raw_err}"
        )
    } else {
        raw_err
    };
    ToolResult::error(msg)
}

fn stage_host_login(session_id: &str, config: &CageConfig) {
    let scratch = config.scratch_dir.join(session_id);
    if let Some(token) = super::gh::ensure_session_token(&scratch, &config.gh_config_dir) {
        log::debug!(
            "staged the host gh login for the cage at {}",
            token.display()
        );
    }
}

impl CageCoordinator {
    async fn run_caged_tool_inner(
        &self,
        session_id: &str,
        workspace: &PathBuf,
        command: &str,
        timeout_secs: u64,
        tool: &str,
    ) -> Result<ToolResult> {
        self.run_caged_tool_inner_cancellable(
            session_id,
            workspace,
            command,
            timeout_secs,
            tool,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
    }

    async fn ensure_linux_session_provisioned<'a>(
        &self,
        session: &'a CageSession,
        session_id: &str,
        workspace: &std::path::Path,
        extra_grants: &[ri_cage::policy::schema::FsRule],
        timeout_secs: u64,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Option<tokio::sync::MutexGuard<'a, CageState>>> {
        let mut state = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(None),
            state = session.state.lock() => state,
        };

        let _ = self
            .ensure_session_scratch_ready(session_id, &session.config)
            .await?;

        let mut grants = self.worktree_grants(session_id).await;
        let access = self.effective_session_access(session_id).await;
        grants.extend(session_extra_fs_rules(&access));
        grants.extend(extra_grants.iter().cloned());
        let policy = policy_toml_with_grants(
            session_id,
            session.uid,
            &workspace.display().to_string(),
            &session.config,
            &grants,
        );
        match state.workspace.as_deref() {
            None => {
                provision_locked(session, &policy, timeout_secs).await?;
                state.workspace = Some(workspace.to_path_buf());
                state.last_policy = Some(policy);
            }
            Some(w) if w != workspace || state.last_policy.as_deref() != Some(policy.as_str()) => {
                push_policy_locked(session, &policy).await?;
                state.workspace = Some(workspace.to_path_buf());
                state.last_policy = Some(policy);
            }
            Some(_) => {}
        }
        Ok(Some(state))
    }

    async fn run_caged_worker_linux(
        &self,
        session: &CageSession,
        workspace: &std::path::Path,
        worker_bin: &std::path::Path,
        op: ri_cage_abi::worker::WorkerOp,
        timeout_secs: u64,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<ToolResult> {
        let tool_name = worker_tool_name(&op);
        let session_id = session.session_id.as_str();
        let worker_rule = ri_cage::policy::schema::FsRule {
            path: worker_bin.to_string_lossy().into_owned(),
            mode: ri_cage::policy::schema::FsMode {
                read: true,
                write: false,
                exec: true,
            },
        };
        let Some(state_guard) = self
            .ensure_linux_session_provisioned(
                session,
                session_id,
                workspace,
                &[worker_rule],
                timeout_secs,
                cancel,
            )
            .await?
        else {
            return Ok(ToolResult::error("Tool execution cancelled by user"));
        };
        drop(state_guard);
        if cancel.is_cancelled() {
            return Ok(ToolResult::error("Tool execution cancelled by user"));
        }
        let response = session
            .client
            .spawn_cancellable(
                Request::WorkerCall {
                    session_id: session_id.to_string(),
                    cwd: workspace.display().to_string(),
                    worker_bin: worker_bin.display().to_string(),
                    request: ri_cage_abi::worker::WorkerRequest { id: 1, op },
                    timeout_secs,
                },
                cancel,
            )
            .await?;
        if cancel.is_cancelled() {
            return Ok(ToolResult::error("Tool execution cancelled by user"));
        }
        match response {
            Response::WorkerResult { response } => Ok(render_worker_response(tool_name, response)),
            Response::Error { message } => anyhow::bail!("ri-cage worker call failed: {message}"),
            other => anyhow::bail!("unexpected ri-cage worker response: {other:?}"),
        }
    }

    async fn run_caged_tool_inner_cancellable(
        &self,
        session_id: &str,
        workspace: &PathBuf,
        command: &str,
        timeout_secs: u64,
        tool: &str,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<ToolResult> {
        let workspace = std::fs::canonicalize(workspace)
            .with_context(|| format!("cage workspace missing: {}", workspace.display()))?;

        let session = self.session_handle(session_id).await;
        let Some(_state_guard) = self
            .ensure_linux_session_provisioned(
                &session,
                session_id,
                &workspace,
                &[],
                timeout_secs,
                cancel,
            )
            .await?
        else {
            return Ok(ToolResult::error("Tool execution cancelled by user"));
        };

        if cancel.is_cancelled() {
            return Ok(ToolResult::error("Tool execution cancelled by user"));
        }
        let response = session
            .client
            .spawn_cancellable(
                Request::Spawn {
                    session_id: session_id.to_string(),
                    command: command.to_string(),
                    timeout_secs,
                    cwd: Some(workspace.display().to_string()),
                    tool: Some(tool.to_string()),
                },
                cancel,
            )
            .await?;
        if cancel.is_cancelled() {
            if let Response::Error { message } = response {
                anyhow::bail!("cage cancellation failed: {message}");
            }
            return Ok(ToolResult::error("Tool execution cancelled by user"));
        }
        match response {
            Response::Spawn {
                exit_code,
                stdout,
                stderr,
                killed,
            } => Ok(render_spawn_result(
                exit_code,
                &stdout,
                &stderr,
                killed,
                timeout_secs,
            )),
            Response::Error { message } => anyhow::bail!("ri-cage spawn failed: {message}"),
            other => anyhow::bail!("unexpected ri-cage response: {other:?}"),
        }
    }
}

pub(crate) fn render_spawn_result(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
    killed: bool,
    timeout_secs: u64,
) -> ToolResult {
    if killed {
        return ToolResult::error(format!(
            "[ri-cage] execution timed out after {timeout_secs}s (session cgroup killed)"
        ));
    }
    let combined = |sout: &str, serr: &str| -> String {
        if serr.is_empty() {
            sout.to_string()
        } else if sout.is_empty() {
            serr.to_string()
        } else {
            format!("{sout}\n{serr}")
        }
    };
    if exit_code == Some(0) {
        ToolResult::success(stdout)
    } else {
        let output = combined(stdout, stderr);
        let denied = output.contains("not permitted")
            || output.contains("Permission denied")
            || output.contains("ri-cage");
        let msg = if denied {
            format!(
                "[ri-cage] command blocked by the session policy (sandbox deny); \
                 use the workspace, session scratch, or administrator-configured toolchains\n{output}"
            )
        } else {
            output
        };
        ToolResult::error(msg)
    }
}

async fn provision_locked(session: &CageSession, policy: &str, timeout_secs: u64) -> Result<()> {
    match session
        .client
        .request(Request::Provision {
            session_id: session.session_id.clone(),
            uid: session.uid,
            gid: session.gid,
            policy_toml: policy.to_string(),
            timeout_secs,
        })
        .await?
    {
        Response::Ok { .. } => {
            log::info!(
                "ri-cage session provisioned session_id={}",
                session.session_id
            );
            Ok(())
        }
        Response::Error { message } => anyhow::bail!("ri-cage provision failed: {message}"),
        other => anyhow::bail!("unexpected ri-cage response to provision: {other:?}"),
    }
}

async fn push_policy_locked(session: &CageSession, policy: &str) -> Result<()> {
    match session
        .client
        .request(Request::PushPolicy {
            session_id: session.session_id.clone(),
            policy_toml: policy.to_string(),
        })
        .await?
    {
        Response::Ok { .. } => Ok(()),
        Response::Error { message } => anyhow::bail!("ri-cage push-policy failed: {message}"),
        other => anyhow::bail!("unexpected ri-cage response to push-policy: {other:?}"),
    }
}

#[cfg(not(all(target_os = "macos", feature = "macos-sandbox")))]
async fn run_unix_unrestricted_cancellable(
    cwd: &std::path::Path,
    command: &str,
    timeout_secs: u64,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<ToolResult> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    const MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
    let mut cmd = tokio::process::Command::new("/bin/bash");
    cmd.args(["-lc", command])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd.spawn().context("spawn unrestricted host command")?;
    let child_pid = child.id();
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");

    let read_capped = |mut reader: tokio::process::ChildStdout| async move {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        while let Ok(n) = reader.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            let remaining = MAX_OUTPUT_BYTES.saturating_sub(buf.len());
            buf.extend_from_slice(&chunk[..n.min(remaining)]);
        }
        String::from_utf8_lossy(&buf).into_owned()
    };
    let read_err_capped = |mut reader: tokio::process::ChildStderr| async move {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        while let Ok(n) = reader.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            let remaining = MAX_OUTPUT_BYTES.saturating_sub(buf.len());
            buf.extend_from_slice(&chunk[..n.min(remaining)]);
        }
        String::from_utf8_lossy(&buf).into_owned()
    };

    let kill_pg = |pid: Option<u32>| {
        #[cfg(unix)]
        if let Some(pid) = pid {
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
    };

    let wait_all = async {
        let (status, out, err) =
            tokio::join!(child.wait(), read_capped(stdout), read_err_capped(stderr));
        Ok::<_, anyhow::Error>((status?, out, err))
    };

    tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            kill_pg(child_pid);
            let _ = child.kill().await;
            Ok(ToolResult::error("Tool execution cancelled by user"))
        }
        res = tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), wait_all) => {
            match res {
                Ok(Ok((status, out, err))) => Ok(render_spawn_result(
                    status.code(),
                    &out,
                    &err,
                    false,
                    timeout_secs,
                )),
                Ok(Err(e)) => Err(e),
                Err(_) => {
                    kill_pg(child_pid);
                    let _ = child.kill().await;
                    Ok(ToolResult::error(format!(
                        "[ri-cage] execution timed out after {timeout_secs}s"
                    )))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_worker_op_names_a_known_tool() {
        use ri_cage_abi::worker::WorkerOp;
        let ops = [
            WorkerOp::Read {
                path: None,
                offset: None,
                limit: None,
                files: None,
            },
            WorkerOp::Write {
                path: String::new(),
                content: String::new(),
            },
            WorkerOp::Edit {
                path: String::new(),
                old_string: None,
                new_string: None,
                replace_all: false,
                edits: None,
            },
            WorkerOp::Find {
                query: None,
                glob: None,
                regex: None,
                path: None,
                paths: None,
                depth: None,
                mode: None,
                include_stats: false,
                max_results: None,
            },
            WorkerOp::Grep {
                query: None,
                patterns: None,
                path: None,
                glob: None,
                mode: None,
                case_mode: None,
                context: None,
                before_context: None,
                after_context: None,
                definitions_only: false,
                output_mode: None,
                max_results: None,
            },
        ];
        let mut labels = std::collections::BTreeSet::new();
        for op in &ops {
            let label = worker_tool_name(op);
            assert!(
                labels.insert(label),
                "{label} names two worker ops, so their output renders as one tool"
            );
            assert_ne!(
                ri_sdk::config::ToolOperation::from_tool_name(label),
                ri_sdk::config::ToolOperation::Unknown,
                "{label} has no known tool operation, so the panel shows an unknown one"
            );
        }
    }

    #[tokio::test]
    async fn deprovision_unknown_session_is_a_noop() {
        let scratch = tempfile::tempdir().unwrap();
        let coordinator = CageCoordinator::new(CageConfig {
            socket: std::env::temp_dir().join("ri-cage-missing-dep.sock"),
            scratch_dir: scratch.path().to_path_buf(),
            ..CageConfig::default()
        });
        coordinator.deprovision("never-existed").await;
    }

    #[tokio::test]
    async fn scratch_cleanup_rejects_paths_and_preserves_symlink_targets() {
        let root = tempfile::tempdir().unwrap();
        let scratch = root.path().join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep"), "precious").unwrap();
        let coordinator = CageCoordinator::new(CageConfig {
            scratch_dir: scratch.clone(),
            ..CageConfig::default()
        });
        for id in ["", ".", "..", "../outside", "/", "one/two", "one\\two"] {
            assert!(
                coordinator.cleanup_scratch(id).await.is_err(),
                "accepted {id:?}"
            );
        }
        coordinator.cleanup_scratch("missing").await.unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, scratch.join("linked-session")).unwrap();
            coordinator.cleanup_scratch("linked-session").await.unwrap();
            assert!(std::fs::symlink_metadata(scratch.join("linked-session")).is_err());
            let nested = scratch.join("nested-session");
            std::fs::create_dir(&nested).unwrap();
            std::os::unix::fs::symlink(&outside, nested.join("escape")).unwrap();
            coordinator.cleanup_scratch("nested-session").await.unwrap();
            assert!(!nested.exists());
        }
        assert_eq!(
            std::fs::read_to_string(outside.join("keep")).unwrap(),
            "precious"
        );
        assert!(scratch.exists());
    }
}

#[cfg(all(test, target_os = "macos", feature = "macos-sandbox"))]
mod native_tests {
    use super::*;

    #[tokio::test]
    async fn native_coordinator_enforces_workspace_and_applies_the_network_posture() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let secret = root.path().join("secret");
        std::fs::write(&secret, "keep-me").unwrap();
        std::os::unix::fs::symlink(&secret, workspace.join("escape")).unwrap();
        let coordinator = CageCoordinator::new(CageConfig {
            scratch_dir: root.path().join("scratch"),
            net_mode: "deny".into(),
            connect_loopback: true,
            ..Default::default()
        });
        if !coordinator.is_available() {
            eprintln!("skipping native cage test: backend unavailable");
            return;
        }
        assert_eq!(coordinator.backend_name(), "macOS Seatbelt (experimental)");
        assert!(!coordinator.config().await.connect_loopback);
        let response = coordinator
            .run_caged(
                "native-test",
                &workspace,
                "printf ok > note; cat note; cat escape",
                5,
            )
            .await
            .unwrap();
        assert!(!response.is_success());
        let denial = response.error_message().expect("denial must be surfaced");
        assert!(denial.contains("ok"), "{response:?}");
        assert!(!denial.contains("keep-me"));
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "keep-me");

        coordinator.set_net_posture("public", Vec::new()).await;
        let config = coordinator.config().await;
        assert_eq!(config.net_mode, "allow_public");
        let workspace = std::fs::canonicalize(&workspace).unwrap();
        let policy = crate::cage::policy::macos_policy_with_session_rules(
            "native-test",
            &workspace,
            &config.scratch_dir.join("native-test"),
            &config,
            &[],
        )
        .expect("macOS policy");
        assert_eq!(
            policy.net.mode,
            ri_cage::policy::schema::NetMode::AllowPublic
        );
        ri_cage::macos::compile_profile(&policy).expect("macOS policy must be enforceable");
        let response = coordinator
            .run_caged("native-test", &workspace, "printf again > note2", 5)
            .await
            .unwrap();
        assert!(response.is_success(), "{response:?}");
        assert!(workspace.join("note2").exists());

        assert!(coordinator
            .run_caged("../escape", &workspace, "true", 5)
            .await
            .is_err());
        coordinator.deprovision("native-test").await;
    }

    #[tokio::test]
    async fn unenforceable_network_and_loopback_requests_are_reduced() {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = CageCoordinator::new(CageConfig {
            scratch_dir: dir.path().join("scratch"),
            net_mode: "allow_public".into(),
            net_allowlist: vec!["1.1.1.1".into()],
            net_dns: vec!["127.0.0.1".into()],
            connect_loopback: true,
            ..Default::default()
        });
        assert!(!coordinator.supports_session_loopback());
        let config = coordinator.config().await;
        assert_eq!(config.net_mode, "allow_public");
        assert_eq!(config.net_allowlist, vec!["1.1.1.1".to_string()]);
        assert!(!config.connect_loopback);

        coordinator
            .set_net_posture("allowlist", vec!["8.8.8.8".into()])
            .await;
        coordinator.set_cage_settings(true).await;
        let config = coordinator.config().await;
        assert_eq!(config.net_mode, "deny");
        assert!(config.net_allowlist.is_empty());
        assert!(config.net_dns.is_empty());
        assert!(!config.connect_loopback);

        let hermetic = CageCoordinator::new(CageConfig {
            scratch_dir: dir.path().join("hermetic"),
            net_mode: "deny".into(),
            net_dns: vec!["127.0.0.1".into()],
            ..Default::default()
        });
        let config = hermetic.config().await;
        assert_eq!(config.net_mode, "deny");
        assert!(config.net_dns.is_empty());
    }

    #[tokio::test]
    async fn caged_gh_uses_the_host_login_when_the_config_exposes_no_token() {
        use std::os::unix::fs::PermissionsExt as _;
        let Some(gh) = crate::cage::gh::gh_binary() else {
            eprintln!("skipping: no host gh binary");
            return;
        };
        let Some(host_token) =
            crate::cage::gh::login_token(&gh, &CageConfig::default().gh_config_dir)
        else {
            eprintln!("skipping: no host gh login");
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let gh_config_dir = root.path().join("gh-config");
        std::fs::create_dir(&gh_config_dir).unwrap();
        std::fs::write(
            gh_config_dir.join("hosts.yml"),
            "github.com:\n    user: octocat\n    git_protocol: ssh\n    users:\n        octocat:\n",
        )
        .unwrap();
        let config = CageConfig {
            scratch_dir: root.path().join("scratch"),
            gh_config_dir,
            ..Default::default()
        };
        let coordinator = CageCoordinator::new(config.clone());
        let command = format!(
            "{}printf '%s\\n%s' \"$GH_TOKEN\" \"$GH_CONFIG_DIR\"",
            crate::extensions::bash::bash_env_prefix("gh-login", &config)
        );
        let response = coordinator
            .run_caged("gh-login", &workspace, &command, 10)
            .await
            .expect("a staged login must not change provisioning");
        assert!(response.is_success(), "{response:?}");
        let mut lines = response.output.lines();
        let seen = lines.next().unwrap_or_default().trim();
        let config_dir_seen = lines.next().unwrap_or_default().trim();
        assert_eq!(
            seen.len(),
            host_token.len(),
            "the cage must receive a token of the host login's length"
        );
        assert!(
            seen == host_token,
            "the caged GH_TOKEN must be the host login"
        );
        let scratch = config.scratch_dir.join("gh-login");
        let session_config = crate::cage::gh::session_config_dir(&scratch);
        assert_eq!(
            config_dir_seen,
            session_config.display().to_string(),
            "the cage must read the staged config, not the keychain-backed one"
        );
        let hosts = std::fs::read_to_string(session_config.join("hosts.yml"))
            .expect("the session config must carry the login");
        assert!(
            hosts.contains(&format!("oauth_token: {host_token}")),
            "the session config must carry the host login"
        );
        let staged = crate::cage::gh::session_token_path(&scratch);
        let mode = std::fs::metadata(&staged)
            .expect("the session must have staged the host login")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the staged login must be private");
        coordinator.deprovision("gh-login").await;
    }

    #[tokio::test]
    async fn caged_gh_keeps_the_shared_config_when_it_exposes_a_token() {
        if std::env::var_os("GH_TOKEN").is_some() {
            eprintln!("skipping: GH_TOKEN is set in the test environment");
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let gh_config_dir = root.path().join("gh-config");
        std::fs::create_dir(&gh_config_dir).unwrap();
        std::fs::write(
            gh_config_dir.join("hosts.yml"),
            "github.com:\n    oauth_token: gho_fixture\n    user: octocat\n",
        )
        .unwrap();
        let config = CageConfig {
            scratch_dir: root.path().join("scratch"),
            gh_config_dir,
            ..Default::default()
        };
        let coordinator = CageCoordinator::new(config.clone());
        let command = format!(
            "{}printf '%s' \"${{GH_TOKEN-unset}}\"",
            crate::extensions::bash::bash_env_prefix("gh-shared", &config)
        );
        let response = coordinator
            .run_caged("gh-shared", &workspace, &command, 10)
            .await
            .expect("a file-backed login must keep provisioning unchanged");
        assert!(response.is_success(), "{response:?}");
        assert_eq!(response.output.trim(), "unset");
        let scratch = config.scratch_dir.join("gh-shared");
        assert!(!crate::cage::gh::session_token_path(&scratch).exists());
        assert!(
            !crate::cage::gh::session_config_dir(&scratch).exists(),
            "a file-backed login keeps the shared config"
        );
        coordinator.deprovision("gh-shared").await;
    }

    #[tokio::test]
    #[ignore = "needs host network access to fetch crates"]
    async fn caged_cargo_downloads_and_builds_a_new_dependency() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("project");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::write(
            workspace.join("Cargo.toml"),
            "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\nitoa = \"1\"\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("src/main.rs"),
            "fn main() {\n    let mut buffer = itoa::Buffer::new();\n    \
             println!(\"{}\", buffer.format(42u32));\n}\n",
        )
        .unwrap();
        let coordinator = CageCoordinator::new(CageConfig {
            scratch_dir: root.path().join("scratch"),
            net_mode: "allow_public".into(),
            ..Default::default()
        });
        if !coordinator.is_available() {
            eprintln!("skipping native cage test: backend unavailable");
            return;
        }
        let prefix =
            crate::extensions::bash::bash_env_prefix("cargo-egress", &coordinator.config().await);
        let response = coordinator
            .run_caged(
                "cargo-egress",
                &workspace,
                &format!("{prefix} cargo run --quiet"),
                600,
            )
            .await
            .unwrap();
        assert!(response.is_success(), "{response:?}");
        assert_eq!(response.output.trim(), "42", "{response:?}");
        coordinator.deprovision("cargo-egress").await;
    }
}

#[cfg(all(
    test,
    not(any(
        all(target_os = "linux", feature = "linux-ebpf"),
        all(target_os = "macos", feature = "macos-sandbox")
    ))
))]
mod disabled_tests {
    use super::*;
    #[tokio::test]
    async fn disabled_backend_never_dials_a_socket_or_executes_a_command() {
        let root = tempfile::tempdir().unwrap();
        let coordinator = CageCoordinator::new(CageConfig::default());
        assert!(!coordinator.is_available());
        let result = coordinator
            .run_caged(
                "disabled",
                &root.path().to_path_buf(),
                "touch should-not-launch",
                1,
            )
            .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("no containment backend enabled"));
        assert!(!root.path().join("should-not-launch").exists());
    }
}

#[cfg(test)]
mod subagent_tests {
    use super::*;

    #[tokio::test]
    async fn subagent_worktree_grants_are_exactly_inherited_without_widening() {
        let cage = CageCoordinator::new(Default::default());
        let root = tempfile::tempdir().unwrap();
        let record = crate::workspaces::session_worktrees::SessionWorktree {
            session_id: "parent".into(),
            repo_dir: root.path().join("original").to_string_lossy().into(),
            common_dir: root.path().join(".git").to_string_lossy().into(),
            checkout_dir: root.path().join("checkout").to_string_lossy().into(),
            git_dir: root
                .path()
                .join(".git/worktrees/parent")
                .to_string_lossy()
                .into(),
            branch: "ri/session-parent".into(),
            subdir: String::new(),
        };
        cage.register_worktree(&record).await;
        cage.inherit_subagent_worktree("parent", "child").await;
        let parent = cage.worktree_grants("parent").await;
        let child = cage.worktree_grants("child").await;
        assert!(!parent.is_empty());
        assert_eq!(
            serde_json::to_string(&parent).unwrap(),
            serde_json::to_string(&child).unwrap()
        );
        cage.inherit_subagent_worktree("missing", "another-child")
            .await;
        assert!(cage.worktree_grants("another-child").await.is_empty());
        assert!(cage.worktree_grants("unrelated").await.is_empty());
    }
}

#[cfg(test)]
mod session_access_tests {
    use super::*;
    use ri_sdk::protocol::CageFsRule;

    #[tokio::test]
    async fn full_host_requires_server_gate_and_single_turn_relocks_after_turn() {
        let locked = CageCoordinator::new(CageConfig {
            allow_unrestricted_host: false,
            ..Default::default()
        });
        let err = locked
            .set_session_access(
                "s1",
                SessionAccessPolicy::full_host(HostAccessScope::Session, true),
            )
            .await
            .unwrap_err();
        assert!(err.contains("disabled"), "got: {err}");

        let open = CageCoordinator::new(CageConfig {
            allow_unrestricted_host: true,
            ..Default::default()
        });
        let policy = open
            .set_session_access(
                "s1",
                SessionAccessPolicy::full_host(HostAccessScope::SingleTurn, true),
            )
            .await
            .unwrap();
        assert_eq!(policy.mode, SessionAccessMode::FullHost);
        assert_eq!(
            open.effective_session_access("s1").await.mode,
            SessionAccessMode::FullHost
        );

        let reverted = open.on_turn_finished("s1").await.expect("must revert");
        assert_eq!(reverted.mode, SessionAccessMode::Workspace);
        assert_eq!(
            open.effective_session_access("s1").await.mode,
            SessionAccessMode::Workspace
        );
        assert!(open.on_turn_finished("s1").await.is_none());
    }

    #[tokio::test]
    async fn timed_scope_auto_reverts_when_expired() {
        let cage = CageCoordinator::new(CageConfig {
            allow_unrestricted_host: true,
            ..Default::default()
        });
        assert!(cage
            .set_session_access(
                "s-exp",
                SessionAccessPolicy::full_host(HostAccessScope::Timed { expires_at_unix: 1 }, true),
            )
            .await
            .is_err());

        let hydrated = cage
            .hydrate_session_access(
                "s-exp",
                SessionAccessPolicy::full_host(HostAccessScope::Timed { expires_at_unix: 1 }, true),
            )
            .await;
        assert_eq!(hydrated.mode, SessionAccessMode::Workspace);
        assert_eq!(
            cage.effective_session_access("s-exp").await.mode,
            SessionAccessMode::Workspace
        );
    }

    #[tokio::test]
    async fn subagent_access_inheritance_respects_opt_in_flag() {
        let cage = CageCoordinator::new(CageConfig {
            allow_unrestricted_host: true,
            ..Default::default()
        });

        cage.set_session_access(
            "p-no-inherit",
            SessionAccessPolicy::full_host(HostAccessScope::Session, true),
        )
        .await
        .unwrap();
        cage.inherit_subagent_access("p-no-inherit", "c-caged")
            .await;
        assert_eq!(
            cage.effective_session_access("c-caged").await.mode,
            SessionAccessMode::Workspace
        );

        let mut inherit_policy = SessionAccessPolicy::full_host(HostAccessScope::Session, true);
        inherit_policy.subagents_inherit = true;
        cage.set_session_access("p-inherit", inherit_policy)
            .await
            .unwrap();
        cage.inherit_subagent_access("p-inherit", "c-host").await;
        assert_eq!(
            cage.effective_session_access("c-host").await.mode,
            SessionAccessMode::FullHost
        );

        let custom = SessionAccessPolicy {
            mode: SessionAccessMode::Custom,
            extra_fs_rules: vec![CageFsRule {
                path: "/tmp".into(),
                read: true,
                write: false,
                exec: false,
            }],
            allow_localhost: true,
            ..Default::default()
        };
        cage.set_session_access("p-custom", custom).await.unwrap();
        cage.inherit_subagent_access("p-custom", "c-custom").await;
        let child = cage.effective_session_access("c-custom").await;
        assert_eq!(child.mode, SessionAccessMode::Custom);
        assert!(child.allow_localhost);
        assert_eq!(child.extra_fs_rules.len(), 1);
    }

    #[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
    #[tokio::test]
    async fn macos_custom_extra_path_and_full_host_audit_trail() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let extra = root.path().join("extra-data");
        let protected = root.path().join("protected-secrets");
        let audit_dir = root.path().join("audit");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&extra).unwrap();
        std::fs::create_dir_all(&protected).unwrap();
        std::fs::create_dir_all(&audit_dir).unwrap();
        std::fs::write(extra.join("hello.txt"), "from-extra").unwrap();
        std::fs::write(protected.join("key.pem"), "super-secret").unwrap();

        let cage = CageCoordinator::new(CageConfig {
            scratch_dir: root.path().join("scratch"),
            audit_dir: audit_dir.clone(),
            protected_paths: vec![protected.clone()],
            allow_unrestricted_host: true,
            ..Default::default()
        });
        if !cage.is_available() {
            return;
        }

        let custom = SessionAccessPolicy {
            mode: SessionAccessMode::Custom,
            extra_fs_rules: vec![CageFsRule {
                path: extra.display().to_string(),
                read: true,
                write: false,
                exec: false,
            }],
            ..Default::default()
        };
        cage.set_session_access("s-custom", custom).await.unwrap();
        let ok = cage
            .run_caged(
                "s-custom",
                &workspace,
                &format!("cat '{}'", extra.join("hello.txt").display()),
                5,
            )
            .await
            .unwrap();
        assert!(ok.is_success(), "expected custom read to succeed: {ok:?}");
        assert_eq!(ok.output.trim(), "from-extra");

        let blocked = cage
            .run_caged(
                "s-custom",
                &workspace,
                &format!("cat '{}'", protected.join("key.pem").display()),
                5,
            )
            .await
            .unwrap();
        assert!(!blocked.is_success(), "protected path must remain denied");

        let cancel = tokio_util::sync::CancellationToken::new();
        let host_ok = cage
            .run_host_unrestricted_cancellable("s-host", &extra, "cat hello.txt", 5, true, &cancel)
            .await
            .unwrap();
        assert!(
            host_ok.is_success(),
            "host guarded read failed: {host_ok:?}"
        );
        assert_eq!(host_ok.output.trim(), "from-extra");

        let host_blocked = cage
            .run_host_unrestricted_cancellable(
                "s-host",
                &extra,
                &format!("cat '{}'", protected.join("key.pem").display()),
                5,
                true,
                &cancel,
            )
            .await
            .unwrap();
        assert!(
            !host_blocked.is_success(),
            "Credential Guard must block protected_paths"
        );

        let audit_log = std::fs::read_to_string(audit_dir.join("host-access.jsonl")).unwrap();
        assert!(audit_log.contains("\"session_id\":\"s-host\""));
        assert!(audit_log.contains("\"hook\":\"host_guarded\""));
    }
}
