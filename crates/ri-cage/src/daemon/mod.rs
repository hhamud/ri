//! The ripd daemon core: eBPF loading, session lifecycle, policy
//! application, audit, and the control socket.

pub mod audit;
pub mod cgroup;
pub mod control;
pub mod loader;
pub mod maps;
pub mod session;
pub mod worker;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::policy::compile::{compile_session, MapUpdate, PathRuleUpdate};
use anyhow::{bail, Context as _, Result};

use crate::protocol::SessionStatus;

pub struct Daemon {
    pub maps: Mutex<loader::Loaded>,
    pub sessions: Arc<Mutex<HashMap<String, session::Session>>>,
    pub workers: worker::WorkerPool,
    pub audit_dir: PathBuf,
    registry_path: PathBuf,
}

/// Session registry persisted to disk so a restart/reload can rehydrate the
/// in-memory session table (the pinned maps keep the enforcement state; this
/// file restores manageability: spawn/kill/deprovision/audit attribution).
/// See `crate::registry` for the pure load/save/filter logic (fuzzed).
use crate::registry::RegistryEntry;

impl Daemon {
    pub fn init(audit_dir: PathBuf) -> Result<Arc<Daemon>> {
        Self::init_with(audit_dir, loader::LinkMode::Reopen)
    }

    pub fn init_with(audit_dir: PathBuf, mode: loader::LinkMode) -> Result<Arc<Daemon>> {
        let mut loaded = loader::load_with(mode).context("load ri-cage eBPF programs")?;
        std::fs::create_dir_all(&audit_dir)?;

        // Hand the audit ring buffer to a dedicated consumer thread.
        let rb = loaded
            .audit
            .take()
            .context("audit ring buffer missing from loaded object")?;
        let registry_path = PathBuf::from("/run/ri-cage/sessions.json");
        let mut sessions = HashMap::new();
        // Only rehydrate sessions whose kernel state is intact.
        let entries = crate::registry::load(&registry_path);
        let kept = crate::registry::rehydrate(
            entries,
            |e| {
                let alive = crate::registry::cgroup_alive(e);
                if !alive {
                    tracing::warn!(session_id = e.id, "stale registry entry (cgroup gone)");
                }
                alive
            },
            |e| match loaded.sessions.get(&e.cgroup_id, 0) {
                Ok(_) => true,
                Err(_) => {
                    tracing::warn!(session_id = e.id, "stale registry entry (map entry gone)");
                    false
                }
            },
        );
        for entry in kept {
            let policy = toml::from_str(&entry.policy_toml)
                .unwrap_or_else(|e| {
                    tracing::warn!(session_id = entry.id, error = %e, "registry policy unparseable; using defaults");
                    Default::default()
                });
            sessions.insert(
                entry.id.clone(),
                session::Session {
                    id: entry.id,
                    uid: entry.uid,
                    gid: entry.gid,
                    cgroup_path: PathBuf::from(entry.cgroup_path),
                    cgroup_id: entry.cgroup_id,
                    policy,
                    default_timeout_secs: entry.default_timeout_secs,
                    path_rules: entry.path_rules,
                },
            );
        }

        // Repair legacy PID indexes (older tracepoint offsets were wrong) and
        // re-index actual threads, including processes that survive a reload.
        let stale = loaded
            .pid_cage
            .keys()
            .filter_map(|result| result.ok())
            .collect::<Vec<_>>();
        for pid in stale {
            let _ = loaded.pid_cage.remove(&pid);
        }
        for session in sessions.values() {
            if let Ok(threads) = std::fs::read_to_string(session.cgroup_path.join("cgroup.threads"))
            {
                for pid in threads.lines().filter_map(|line| line.parse::<u32>().ok()) {
                    let _ = loaded.pid_cage.insert(pid, session.cgroup_id, 0);
                }
            }
        }

        let daemon = Arc::new(Daemon {
            maps: Mutex::new(loaded),
            sessions: Arc::new(Mutex::new(sessions)),
            workers: worker::WorkerPool::default(),
            audit_dir,
            registry_path,
        });
        let audit_sessions = daemon.sessions.clone();
        audit::run(Mutex::new(rb), daemon.audit_dir.clone(), move |cgid| {
            let sessions = audit_sessions.lock().ok()?;
            sessions
                .values()
                .find(|s| s.cgroup_id == cgid)
                .map(|s| s.id.clone())
        });
        daemon.sync_registry();
        Ok(daemon)
    }

    pub fn provision(
        &self,
        session_id: &str,
        uid: u32,
        gid: u32,
        policy_toml: &str,
        default_timeout_secs: u64,
    ) -> Result<()> {
        let policy: crate::policy::schema::SessionPolicyDoc =
            toml::from_str(policy_toml).context("parse policy TOML")?;

        let cgroup_path = cgroup::create_session_cgroup(uid, session_id)?;
        cgroup::verify_controllers(&cgroup_path)?;
        cgroup::apply_limits(&cgroup_path, &policy.limits)?;
        let cgid = cgroup::cgroup_id(&cgroup_path).context("resolve cgroup id")?;

        let updates = compile_session(&policy, cgid).context("compile policy")?;
        self.apply_updates(&updates)?;

        let mut sessions = self.sessions.lock().expect("sessions lock");
        sessions.insert(
            session_id.to_string(),
            session::Session {
                id: session_id.to_string(),
                uid,
                gid,
                cgroup_path,
                cgroup_id: cgid,
                policy,
                default_timeout_secs,
                path_rules: updates
                    .iter()
                    .filter_map(|u| match u {
                        MapUpdate::PathRule(r) => Some(r.clone()),
                        _ => None,
                    })
                    .collect(),
            },
        );
        tracing::info!(session_id, cgid, "session provisioned");
        // The sessions guard is still held here: use the lock-free variant.
        self.sync_registry_locked(&sessions);
        Ok(())
    }

    pub fn push_policy(&self, session_id: &str, policy_toml: &str) -> Result<()> {
        let policy: crate::policy::schema::SessionPolicyDoc =
            toml::from_str(policy_toml).context("parse policy TOML")?;
        let cgid = {
            let sessions = self.sessions.lock().expect("sessions lock");
            let s = sessions
                .get(session_id)
                .with_context(|| format!("unknown session {session_id}"))?;
            s.cgroup_id
        };
        let updates = compile_session(&policy, cgid).context("compile policy")?;
        let old_rules: Vec<PathRuleUpdate> = {
            let sessions = self.sessions.lock().expect("sessions lock");
            sessions
                .get(session_id)
                .map(|s| s.path_rules.clone())
                .unwrap_or_default()
        };
        {
            let mut guard = self.maps.lock().expect("maps lock");
            let loader::Loaded { paths, nets, .. } = &mut *guard;
            maps::clear_rules(paths, nets, cgid, &old_rules);
        }
        self.apply_updates(&updates)?;
        self.workers.invalidate(session_id);
        if let Some(s) = self
            .sessions
            .lock()
            .expect("sessions lock")
            .get_mut(session_id)
        {
            s.policy = policy;
            s.path_rules = updates
                .iter()
                .filter_map(|u| match u {
                    MapUpdate::PathRule(r) => Some(r.clone()),
                    _ => None,
                })
                .collect();
        }
        tracing::info!(session_id, cgid, "session policy updated");
        Ok(())
    }

    /// Rewrite the registry file from the in-memory session table.
    fn sync_registry(&self) {
        let sessions = self.sessions.lock().expect("sessions lock");
        self.sync_registry_locked(&sessions);
    }

    /// Registry write that does NOT take the lock — callers already
    /// holding the sessions guard use this. The lock is non-reentrant, so
    /// calling the locking variant under the guard deadlocks (provision
    /// hit exactly this; the first control request then blocked every
    /// later connection on the mutex forever).
    fn sync_registry_locked(&self, sessions: &HashMap<String, session::Session>) {
        let entries: Vec<RegistryEntry> = sessions
            .values()
            .map(|s| RegistryEntry {
                id: s.id.clone(),
                uid: s.uid,
                gid: s.gid,
                cgroup_path: s.cgroup_path.display().to_string(),
                cgroup_id: s.cgroup_id,
                default_timeout_secs: s.default_timeout_secs,
                policy_toml: toml::to_string(&s.policy).unwrap_or_default(),
                path_rules: s.path_rules.clone(),
            })
            .collect();
        if let Err(e) = crate::registry::save(&self.registry_path, &entries) {
            tracing::warn!(error = %e, "failed to persist session registry");
        }
    }

    pub fn deprovision(&self, session_id: &str) -> Result<()> {
        self.workers.invalidate(session_id);
        let s = {
            let mut sessions = self.sessions.lock().expect("sessions lock");
            sessions
                .remove(session_id)
                .with_context(|| format!("unknown session {session_id}"))?
        };
        cgroup::remove_cgroup(&s.cgroup_path)?;
        {
            let mut guard = self.maps.lock().expect("maps lock");
            let loader::Loaded {
                sessions,
                paths,
                nets,
                ..
            } = &mut *guard;
            let _ = sessions.remove(&s.cgroup_id);
            maps::clear_rules(paths, nets, s.cgroup_id, &s.path_rules);
        }
        tracing::info!(session_id, "session deprovisioned");
        self.sync_registry();
        Ok(())
    }

    pub fn kill(&self, session_id: &str) -> Result<()> {
        self.workers.invalidate(session_id);
        let sessions = self.sessions.lock().expect("sessions lock");
        let s = sessions
            .get(session_id)
            .with_context(|| format!("unknown session {session_id}"))?;
        cgroup::kill_cgroup(&s.cgroup_path)
    }

    pub fn session(&self, session_id: &str) -> Option<session::Session> {
        self.sessions
            .lock()
            .expect("sessions lock")
            .get(session_id)
            .cloned()
    }

    pub fn status(&self) -> Vec<SessionStatus> {
        let sessions = self.sessions.lock().expect("sessions lock");
        sessions
            .values()
            .map(|s| SessionStatus {
                session_id: s.id.clone(),
                cgroup: s.cgroup_path.display().to_string(),
                cgroup_id: s.cgroup_id,
                pids: cgroup::list_pids(&s.cgroup_path).unwrap_or_default(),
                policy: compile_session(&s.policy, s.cgroup_id).ok().and_then(|u| {
                    u.iter().find_map(|x| match x {
                        MapUpdate::SessionUpsert { policy, .. } => Some(*policy),
                        _ => None,
                    })
                }),
            })
            .collect()
    }

    /// Track a session root pid so in-session kill/ptrace targets resolve.
    pub fn with_pid_cage(&self, pid: u32, cgid: u64) {
        let mut loaded = self.maps.lock().expect("maps lock");
        let _ = loaded.pid_cage.insert(&pid, cgid, 0);
    }

    fn apply_updates(&self, updates: &[MapUpdate]) -> Result<()> {
        let mut guard = self.maps.lock().expect("maps lock");
        let loader::Loaded {
            sessions,
            paths,
            nets,
            ..
        } = &mut *guard;
        for u in updates {
            maps::apply(sessions, paths, nets, u)
                .with_context(|| format!("apply map update {u:?}"))?;
        }
        Ok(())
    }
}

/// Convenience for CLI/serve paths.
pub fn ensure_socket_dir(socket: &Path) -> Result<()> {
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(socket);
    Ok(())
}

pub fn default_socket_path() -> PathBuf {
    std::env::var_os("RI_CAGE_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/ri-cage/ripd.sock"))
}

/// Append a tool-attributed spawn record to the session's audit JSONL
/// (plan §6.4): every caged command gets one line — session, tool,
/// command, cwd, pid — alongside the eBPF denial events. Best-effort:
/// a failed append is logged, never propagated (the spawn itself must
/// not fail because audit logging failed).
pub fn record_spawn(
    daemon: &Daemon,
    session: &session::Session,
    tool: Option<&str>,
    command: &str,
    cwd: Option<&str>,
    pid: Option<u32>,
) {
    #[derive(serde::Serialize)]
    struct SpawnAudit<'a> {
        ts: String,
        hook: &'static str,
        hook_id: Option<u32>,
        cgroup_id: u64,
        session_id: &'a str,
        pid: Option<u32>,
        denied: bool,
        tool: &'a str,
        command: &'a str,
        cwd: Option<&'a str>,
    }
    let record = SpawnAudit {
        ts: chrono::Utc::now().to_rfc3339(),
        hook: "spawn",
        hook_id: None,
        cgroup_id: session.cgroup_id,
        session_id: &session.id,
        pid,
        denied: false,
        tool: tool.unwrap_or("unknown"),
        command,
        cwd,
    };
    let record = serde_json::to_string(&record).unwrap_or_default();
    let file = daemon
        .audit_dir
        .join(format!("{}.jsonl", session.cgroup_id));
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
    {
        Ok(mut f) => {
            use std::io::Write as _;
            if let Err(e) = f.write_all(format!("{record}\n").as_bytes()) {
                tracing::warn!(session_id = %session.id, "audit spawn record failed: {e}");
            }
        }
        Err(e) => {
            tracing::warn!(session_id = %session.id, "audit spawn record open failed: {e}");
        }
    }
}

pub fn default_audit_dir() -> PathBuf {
    dirs_next::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".ri/cage/audit")
}

pub fn ensure_root() -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        bail!("ripd must run as root (eBPF loading and cgroup management require it)");
    }
    Ok(())
}
