//! Profile → policy templates.
//!
//! The gateway composes a session policy from a template: the session
//! workspace (read/write, no exec), the toolchain paths (read + exec), the
//! system read-only surface (etc/proc/dev), and explicit sensitive-path
//! denies. The same template is reused across sessions; only the workspace
//! path and per-session limits vary. Deny beats default at every merge
//! layer, so the sensitive-path denies hold even after grants widen.

use ri_cage::policy::schema::{FsMode, FsRule};
use ri_sdk::protocol::{CageFsRule, CagePolicySettings, SessionAccessPolicy};
use std::path::{Path, PathBuf};

/// Per-server cage configuration; deployment overrides are loaded at startup.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CageConfig {
    pub socket: PathBuf,
    /// Shared GitHub CLI login, readable by caged tools but never writable.
    pub gh_config_dir: PathBuf,
    /// Server-owned credential/database paths; tool policies cannot grant access.
    pub protected_paths: Vec<PathBuf>,
    /// Extra filesystem rules from the permissions editor. Emitted before the
    /// hard-coded and configured denies, so a deny always wins. Empty by
    /// default; never grant access to a path the template already denies.
    #[serde(skip)]
    pub extra_fs_rules: Vec<FsRule>,
    pub audit_dir: PathBuf,
    /// Base for per-session scratch directories. The template grants
    /// `<scratch_dir>/<session>` (rw) instead of a blanket /tmp rule — a
    /// shared-ancestor rule like /tmp would make every session's scratch
    /// directory readable by every other session (inode rules match the
    /// whole subtree).
    pub scratch_dir: PathBuf,
    /// Network posture. Stored in the database, never in code.
    #[serde(skip)]
    pub net_mode: String,
    /// Hosts an `allowlist` posture may reach. Stored in the database.
    #[serde(skip)]
    pub net_allowlist: Vec<String>,
    /// DNS resolvers the sessions may use (allowlisted UDP 53 by the
    /// policy compiler). Defaults to systemd-resolved's stub on the
    /// gateway — sessions read the host's /etc/resolv.conf, which points
    /// at 127.0.0.53, so that must be allowed for name resolution.
    pub net_dns: Vec<String>,
    pub exec_dirs: Vec<String>,
    /// Automatically discovered shared toolchains: read/execute only. Their bin
    /// directories are prepended to PATH; caches and build outputs stay per session.
    /// Discovery searches home and standard installation directories.
    #[serde(skip)]
    pub toolchain_dirs: Vec<String>,
    /// Whether a session may connect to TCP loopback listeners that it created
    /// itself. Set through the server settings, not the environment.
    /// Stored in the database and edited in Settings.
    #[serde(skip)]
    pub connect_loopback: bool,
    /// Directory holding the uv/uvx binaries (read+exec, never writable by
    /// sessions). Bash cells get it prepended to PATH so the model can
    /// provision tools with uv/uvx.
    pub uv_bin_dir: String,
    /// Aggregate process limit (Linux only; unsupported by the native macOS backend).
    pub pids_max: Option<u32>,
    pub default_timeout_secs: u64,
    /// Server-level gate allowing individual sessions to opt into Full Computer (`full_host`) mode.
    #[serde(skip)]
    pub allow_unrestricted_host: bool,
    /// Default state of Credential Guard when opening Full Computer mode.
    #[serde(skip)]
    pub default_credential_guard: bool,
    /// Optional idle timeout in minutes for Full Computer sessions.
    #[serde(skip)]
    pub unrestricted_idle_timeout_mins: Option<u32>,
}

/// Split an administrator-entered list of absolute paths. The settings page
/// stores lists as one comma- or newline-separated string (the same CSV form
/// the other list-valued settings use), so this is the single parse point for
/// values coming out of `server_config`.
pub fn split_paths(value: &str) -> Vec<String> {
    value
        .split([',', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// Upper bound on the editor's own filesystem rules. The real limit is shared
/// with the platform/toolchain template and is checked by
/// [`validate_policy_rule_budget`] once the full configuration is known.
pub const MAX_EXTRA_FS_RULES: usize = 32;

/// Canonicalize a rule path without resolving symlinks, matching the compiler.
pub fn canonical_rule_path(path: &str) -> String {
    ri_cage::policy::canonical_path(path)
}

/// Reject settings whose compiled filesystem template would exceed the daemon's
/// per-session rule slots. The editor adds rules on top of the platform and
/// toolchain template, so validating only the editor's own count is not enough.
pub fn validate_policy_rule_budget(config: &CageConfig) -> Result<(), String> {
    let document = policy_toml("policy-check", 0, "/policy-check", config);
    let document: ri_cage::policy::schema::SessionPolicyDoc = toml::from_str(&document)
        .map_err(|error| format!("compiled cage policy is invalid: {error}"))?;
    let max = ri_cage::policy::compile::MAX_RULES as usize;
    if document.fs.len() > max {
        return Err(format!(
            "filesystem rules use {} of the {max} available slots; remove {} rule(s)",
            document.fs.len(),
            document.fs.len() - max
        ));
    }
    Ok(())
}

fn valid_network_entry(entry: &str) -> bool {
    let (address, prefix) = match entry.split_once('/') {
        Some((address, prefix)) => (address, Some(prefix)),
        None => (entry, None),
    };
    let Ok(ip) = address.parse::<std::net::IpAddr>() else {
        return false;
    };
    match prefix {
        None => true,
        Some(prefix) => match prefix.parse::<u8>() {
            Ok(prefix) => {
                let max = if ip.is_ipv4() { 32 } else { 128 };
                prefix <= max
            }
            Err(_) => false,
        },
    }
}

fn normalized_list(values: &[String], absolute: bool) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for value in values {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if absolute && !Path::new(value).is_absolute() {
            return Err(format!("{value:?} is not an absolute path"));
        }
        if !out.iter().any(|existing| existing == value) {
            out.push(value.to_string());
        }
    }
    Ok(out)
}

/// Validate and normalize the editor payload before it is stored. Returns a
/// copy safe to persist; the caller applies it to the live coordinator.
pub fn normalize_policy_settings(
    settings: &CagePolicySettings,
) -> Result<CagePolicySettings, String> {
    let net_posture = match settings.net_posture.trim() {
        "hermetic" => "hermetic",
        "public" => "public",
        "allowlist" => "allowlist",
        other => {
            return Err(format!(
                "unknown network posture {other:?}; use hermetic, public, or allowlist"
            ))
        }
    };

    let net_allowlist = normalized_list(&settings.net_allowlist, false)?;
    if let Some(bad) = net_allowlist
        .iter()
        .find(|entry| !valid_network_entry(entry))
    {
        return Err(format!(
            "{bad:?} is not an IP address or CIDR (for example 10.0.0.0/8)"
        ));
    }

    let net_dns = normalized_list(&settings.net_dns, false)?;
    if let Some(bad) = net_dns
        .iter()
        .find(|entry| entry.parse::<std::net::IpAddr>().is_err())
    {
        return Err(format!("{bad:?} is not an IP address"));
    }

    let exec_dirs = normalized_list(&settings.exec_dirs, true)?;
    let protected_paths = normalized_list(&settings.protected_paths, true)?;

    if settings.fs_rules.len() > MAX_EXTRA_FS_RULES {
        return Err(format!(
            "at most {MAX_EXTRA_FS_RULES} extra filesystem rules are supported"
        ));
    }
    let mut fs_rules: Vec<CageFsRule> = Vec::new();
    for rule in &settings.fs_rules {
        let path = rule.path.trim();
        if path.is_empty() {
            return Err("filesystem rule path cannot be empty".into());
        }
        if !Path::new(path).is_absolute() {
            return Err(format!("{path:?} is not an absolute path"));
        }
        let path = canonical_rule_path(path);
        if path.len() > ri_cage::policy::compile::MAX_PATH_LEN {
            return Err(format!("{path:?} is too long for a policy rule"));
        }
        match fs_rules.iter_mut().find(|existing| existing.path == path) {
            Some(existing) => {
                // Deny is a zero mode, so OR would erase it. Keep the deny.
                if existing.is_deny() {
                    continue;
                }
                if rule.is_deny() {
                    *existing = CageFsRule::new(path, false, false, false);
                } else {
                    existing.read |= rule.read;
                    existing.write |= rule.write;
                    existing.exec |= rule.exec;
                }
            }
            None => fs_rules.push(CageFsRule::new(path, rule.read, rule.write, rule.exec)),
        }
    }

    if settings.pids_max == Some(0) {
        return Err("process limit must be greater than zero".into());
    }
    if settings.unrestricted_idle_timeout_mins == Some(0) {
        return Err("idle timeout must be greater than zero minutes".into());
    }

    Ok(CagePolicySettings {
        connect_loopback: settings.connect_loopback,
        net_posture: net_posture.to_string(),
        net_allowlist,
        net_dns,
        exec_dirs,
        protected_paths,
        fs_rules,
        pids_max: settings.pids_max,
        timeout_secs: settings.timeout_secs,
        allow_unrestricted_host: settings.allow_unrestricted_host,
        default_credential_guard: settings.default_credential_guard,
        unrestricted_idle_timeout_mins: settings.unrestricted_idle_timeout_mins,
    })
}

/// Maximum number of extra per-session filesystem rules in `Custom` access mode.
pub const MAX_SESSION_EXTRA_FS_RULES: usize = 16;

/// Expand a leading `~/` against the server user's home directory so users can
/// enter `~/Desktop` or `~/Downloads` in the per-session access editor.
fn expand_tilde(path: &str) -> String {
    if path == "~" {
        if let Some(home) = dirs_next::home_dir() {
            return home.to_string_lossy().into_owned();
        }
    } else if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = dirs_next::home_dir() {
            return home.join(rest).to_string_lossy().into_owned();
        }
    }
    path.to_string()
}

/// Validate and normalize a per-session `SessionAccessPolicy`.
pub fn normalize_session_access_policy(
    policy: &SessionAccessPolicy,
) -> Result<SessionAccessPolicy, String> {
    if policy.extra_fs_rules.len() > MAX_SESSION_EXTRA_FS_RULES {
        return Err(format!(
            "at most {MAX_SESSION_EXTRA_FS_RULES} per-session filesystem rules are supported"
        ));
    }
    let mut extra_fs_rules: Vec<CageFsRule> = Vec::new();
    for rule in &policy.extra_fs_rules {
        let raw = rule.path.trim();
        if raw.is_empty() {
            return Err("filesystem rule path cannot be empty".into());
        }
        let expanded = expand_tilde(raw);
        if !Path::new(&expanded).is_absolute() {
            return Err(format!("{raw:?} is not an absolute path"));
        }
        if expanded.contains(['*', '?']) {
            return Err(format!("{raw:?} cannot contain wildcard characters"));
        }
        let path = canonical_rule_path(&expanded);
        if path == "/" {
            return Err(
                "cannot grant '/' in Custom mode; use Full Computer mode instead".into(),
            );
        }
        if path.len() > ri_cage::policy::compile::MAX_PATH_LEN {
            return Err(format!("{path:?} is too long for a policy rule"));
        }
        match extra_fs_rules
            .iter_mut()
            .find(|existing| existing.path == path)
        {
            Some(existing) => {
                if existing.is_deny() {
                    continue;
                }
                if rule.is_deny() {
                    *existing = CageFsRule::new(path, false, false, false);
                } else {
                    existing.read |= rule.read;
                    existing.write |= rule.write;
                    existing.exec |= rule.exec;
                }
            }
            None => extra_fs_rules.push(CageFsRule::new(path, rule.read, rule.write, rule.exec)),
        }
    }
    Ok(SessionAccessPolicy {
        mode: policy.mode,
        extra_fs_rules,
        allow_localhost: policy.allow_localhost,
        scope: policy.scope,
        credential_guard: policy.credential_guard,
        subagents_inherit: policy.subagents_inherit,
    })
}

/// Discover concrete installations, never a home or cache ancestor. Shared
/// installations receive read/execute access through the usual policy rules.
fn discover_toolchains() -> Vec<String> {
    let mut containers = Vec::new();
    if let Some(home) = dirs_next::home_dir() {
        containers.push(home.join(".rustup/toolchains"));
        containers.push(home.join(".local/share/ri/toolchains"));
    }
    containers.push(PathBuf::from("/opt/ri/toolchains"));
    let mut roots = discover_toolchains_in(&containers, &[PathBuf::from("/usr/local/go")]);
    // A Homebrew installation can contain hundreds of formulas. Grant its
    // read-only package store and bin directory, not one rule per formula or
    // the prefix containing host configuration and mutable caches.
    for prefix in [Path::new("/opt/homebrew"), Path::new("/usr/local")] {
        for root in homebrew_toolchain_dirs(prefix) {
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots
}

fn homebrew_toolchain_dirs(prefix: &Path) -> Vec<String> {
    let mut roots = Vec::new();
    for name in ["Cellar", "bin", "opt"] {
        let Ok(path) = prefix.join(name).canonicalize() else {
            return Vec::new();
        };
        // Resolve symlinks without letting a malformed installation redirect
        // grants to a broad ancestor such as home or the filesystem root.
        if !path.is_dir() || path.file_name().is_none_or(|file| file != name) {
            return Vec::new();
        }
        roots.push(path.to_string_lossy().into_owned());
    }
    roots
}

fn discover_toolchains_in(containers: &[PathBuf], installations: &[PathBuf]) -> Vec<String> {
    let mut candidates = installations.to_vec();
    for container in containers {
        if let Ok(entries) = std::fs::read_dir(container) {
            candidates.extend(entries.filter_map(Result::ok).map(|entry| entry.path()));
        }
    }
    // Prefer stable Rust to versioned or nightly installations in the Bash PATH.
    candidates.sort_by_key(|path| {
        let stable = path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("stable-"));
        (!stable, path.clone())
    });
    let canonical_containers: Vec<PathBuf> = containers
        .iter()
        .filter_map(|container| container.canonicalize().ok())
        .collect();
    let mut roots = Vec::new();
    for path in candidates {
        if !path.join("bin").is_dir() {
            continue;
        }
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        // A symlink must not turn discovery into a broad ancestor grant.
        if path.parent().is_none()
            || canonical_containers
                .iter()
                .any(|container| container.starts_with(&path))
        {
            continue;
        }
        let path = path.to_string_lossy().into_owned();
        if !roots.contains(&path) {
            roots.push(path);
        }
    }
    roots
}

fn normalize_net_posture(posture: &str, allowlist: Vec<String>) -> (String, Vec<String>) {
    let (mode, allow) = match posture {
        "hermetic" => ("deny".to_string(), Vec::new()),
        "public" => ("allow_public".to_string(), allowlist),
        "allowlist" => ("allowlist".to_string(), allowlist),
        other => {
            log::warn!("unknown cage net posture {other:?}; failing closed to deny");
            ("deny".to_string(), Vec::new())
        }
    };
    (mode, allow)
}

impl CageConfig {
    pub fn apply_net_posture(&mut self, posture: &str, allowlist: Vec<String>) {
        let (mode, allow) = normalize_net_posture(posture, allowlist);
        self.net_mode = mode;
        self.net_allowlist = allow;
    }

    /// Apply the stored session loopback setting. Toolchain access is discovered
    /// automatically at startup and cannot be overridden through settings.
    pub fn apply_cage_settings(&mut self, connect_loopback: bool) {
        self.connect_loopback = connect_loopback;
    }

    /// Apply every editable policy default. Called when the settings page saves
    /// and when the server starts, so the live coordinator matches the row.
    pub fn apply_policy_settings(&mut self, settings: &CagePolicySettings) {
        // Empty/zero optional values mean "built-in default", matching the
        // database convention, so clearing a field restores the default rather
        // than leaving a previously saved value live until the next restart.
        let defaults = CageConfig::default();
        self.connect_loopback = settings.connect_loopback;
        self.apply_net_posture(&settings.net_posture, settings.net_allowlist.clone());
        self.net_dns = if settings.net_dns.is_empty() {
            defaults.net_dns
        } else {
            settings.net_dns.clone()
        };
        self.exec_dirs = if settings.exec_dirs.is_empty() {
            defaults.exec_dirs
        } else {
            settings.exec_dirs.clone()
        };
        self.protected_paths = settings.protected_paths.iter().map(PathBuf::from).collect();
        self.pids_max = if settings.pids_max.is_some() {
            settings.pids_max
        } else {
            defaults.pids_max
        };
        self.default_timeout_secs = if settings.timeout_secs > 0 {
            settings.timeout_secs
        } else {
            defaults.default_timeout_secs
        };
        self.extra_fs_rules = settings
            .fs_rules
            .iter()
            .map(|rule| FsRule {
                path: crate::cage::policy::canonical_rule_path(&rule.path),
                mode: FsMode {
                    read: rule.read,
                    write: rule.write,
                    exec: rule.exec,
                },
            })
            .collect();
        self.allow_unrestricted_host = settings.allow_unrestricted_host;
        self.default_credential_guard = settings.default_credential_guard;
        self.unrestricted_idle_timeout_mins = settings.unrestricted_idle_timeout_mins;
    }

    /// The effective editable defaults, in the shape the Settings page edits.
    pub fn policy_settings(&self) -> CagePolicySettings {
        CagePolicySettings {
            connect_loopback: self.connect_loopback,
            net_posture: match self.net_mode.as_str() {
                "deny" => "hermetic",
                "allowlist" => "allowlist",
                _ => "public",
            }
            .to_string(),
            net_allowlist: self.net_allowlist.clone(),
            net_dns: self.net_dns.clone(),
            exec_dirs: self.exec_dirs.clone(),
            protected_paths: self
                .protected_paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            fs_rules: self
                .extra_fs_rules
                .iter()
                .map(|rule| CageFsRule {
                    path: rule.path.clone(),
                    read: rule.mode.read,
                    write: rule.mode.write,
                    exec: rule.mode.exec,
                })
                .collect(),
            pids_max: self.pids_max,
            timeout_secs: self.default_timeout_secs,
            allow_unrestricted_host: self.allow_unrestricted_host,
            default_credential_guard: self.default_credential_guard,
            unrestricted_idle_timeout_mins: self.unrestricted_idle_timeout_mins,
        }
    }
}

impl Default for CageConfig {
    fn default() -> Self {
        let home = dirs_next::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        Self {
            socket: PathBuf::from("/run/ri-cage/ripd.sock"),
            gh_config_dir: home.join(".config/gh"),
            protected_paths: Vec::new(),
            extra_fs_rules: Vec::new(),
            audit_dir: home.join(".ri/cage/audit"),
            scratch_dir: if cfg!(target_os = "macos") {
                dirs_next::cache_dir()
                    .unwrap_or_else(|| home.join(".cache"))
                    .join("ri/cage")
            } else {
                PathBuf::from("/tmp/ri-cage")
            },
            net_mode: "allow_public".into(),
            net_allowlist: Vec::new(),
            net_dns: if cfg!(target_os = "macos") {
                Vec::new()
            } else {
                vec!["127.0.0.53".into()]
            },
            uv_bin_dir: home.join(".local/bin").to_string_lossy().into_owned(),
            exec_dirs: if cfg!(target_os = "macos") {
                vec!["/usr/bin", "/bin", "/usr/sbin", "/sbin"]
            } else {
                vec!["/usr", "/bin", "/usr/local/bin", "/lib", "/lib64"]
            }
            .into_iter()
            .map(String::from)
            .collect(),
            toolchain_dirs: discover_toolchains(),
            connect_loopback: true,
            pids_max: if cfg!(target_os = "macos") {
                None
            } else {
                Some(256)
            },
            default_timeout_secs: 120,
            allow_unrestricted_host: cfg!(target_os = "macos"),
            default_credential_guard: true,
            unrestricted_idle_timeout_mins: Some(30),
        }
    }
}

/// Paths that are always denied, regardless of other rules.
/// (Nonexistent paths are skipped at compile time with a warning.)
///
/// Template rule discipline: a path rule grants its ENTIRE inode subtree
/// (ancestor walk), so the template must never allow shared ancestor dirs
/// like /tmp, /home, or / — that would let one session read another
/// session's workspace. Every mutable rule points at a session-owned
/// directory.
const SENSITIVE_DENY: &[&str] = &[
    "/etc/shadow",
    "/etc/gshadow",
    "/root/.ssh",
    "/etc/ssh",
    "/home/*/.ssh",
    "/home/*/.aws",
    "/home/*/.netrc",
    "/home/*/.npmrc",
    "/home/*/.pypirc",
    "/etc/ssl/private",
    "/var/lib/ri",
    "/run/ri-cage",
];

/// Session-owned uv tooling dirs (plan §5.4): everything uv writes
/// lives under the session scratch so the template never grants a shared
/// mutable ancestor. Exec enforcement rides the fs-rule X bit, so these
/// rules carry exec=true — and therefore the dirs must exist before the
/// policy compiles (run_caged creates them).
pub fn uv_dir_paths(session_id: &str, config: &CageConfig) -> Vec<std::path::PathBuf> {
    let scratch = config.scratch_dir.join(session_id);
    vec![
        scratch.join("venv"),
        scratch.join("venv/bin"),
        scratch.join("uv-tools"),
        scratch.join("uv-tools/bin"),
        scratch.join("uv-cache"),
        scratch.join("uv-python"),
    ]
}

/// Serialize a string as a quoted TOML value.
fn toml_quote(s: &str) -> String {
    toml_edit::value(s).to_string()
}

fn fs_rule(path: &str, read: bool, write: bool, exec: bool) -> String {
    format!(
        "[[fs]]\npath = {}\nmode = {{ read = {read}, write = {write}, exec = {exec} }}\n",
        toml_quote(path)
    )
}

/// The daemon's cgroup layout (mirrors ri-cage/src/daemon/cgroup.rs):
/// <root>/ri.slice/ri.user.<uid>/ri.session.<session_id>.
pub fn session_cgroup_dir(uid: u32, session_id: &str) -> String {
    format!("/sys/fs/cgroup/ri.slice/ri.user.{uid}/ri.session.{session_id}")
}

/// Build the policy document for a session cage.
pub fn policy_toml(session_id: &str, uid: u32, workspace: &str, config: &CageConfig) -> String {
    policy_toml_with_grants(session_id, uid, workspace, config, &[])
}

/// Build a session cage policy, adding per-session grants on top of the
/// shared rules. A session that runs in a managed Git worktree needs its own
/// Git administration directory plus the repository metadata Git reads and
/// writes (objects, refs, HEAD); without them an in-cage `git status`/`add`/
/// `commit` fails closed. Grants are emitted as ordinary allow rules before
/// the sensitive-path denies, which still win for the paths they list.
pub fn policy_toml_with_grants(
    session_id: &str,
    uid: u32,
    workspace: &str,
    config: &CageConfig,
    grants: &[ri_cage::policy::schema::FsRule],
) -> String {
    let mut doc = String::new();
    doc.push_str("version = 1\n");
    doc.push_str(&format!("session = {}\n", toml_quote(session_id)));
    doc.push_str("default_deny = true\n\n");

    // Project binaries and scripts execute inside the same cage; execution
    // does not widen their filesystem or process permissions.
    doc.push_str(&fs_rule(workspace, true, true, true));

    // Toolchain and system surface.
    for dir in config.exec_dirs.iter().chain(&config.toolchain_dirs) {
        doc.push_str(&fs_rule(dir, true, false, true));
    }
    doc.push_str(&fs_rule("/etc", true, false, false));
    doc.push_str(&fs_rule("/proc", true, false, false));
    // systemd-resolved's stub config: /etc/resolv.conf symlinks here on
    // the gateway; without read access the resolver falls back and DNS
    // fails for the session.
    doc.push_str(&fs_rule("/run/systemd/resolve", true, false, false));
    doc.push_str(&fs_rule("/dev/null", true, true, false));
    doc.push_str(&fs_rule("/dev/urandom", true, false, false));
    // The session's own cgroup subtree, read-only: uv and other tools
    // probe cpu/memory/pids limits there to size their worker pools.
    // Sibling cgroups stay unreadable (cross-session blindness); the
    // shared ancestor limit files are granted by exact path only.
    doc.push_str(&fs_rule(
        &session_cgroup_dir(uid, session_id),
        true,
        false,
        false,
    ));
    for limit in ["cpu.max", "memory.max"] {
        doc.push_str(&fs_rule(
            &format!("/sys/fs/cgroup/ri.slice/{limit}"),
            true,
            false,
            false,
        ));
        doc.push_str(&fs_rule(
            &format!("/sys/fs/cgroup/ri.slice/ri.user.{uid}/{limit}"),
            true,
            false,
            false,
        ));
    }
    // Benign system probes that runtime tooling performs:
    // /dev/tty (uv probes it for a terminal, opened for WRITE when it
    // wants a progress bar; with no ctty the open fails ENXIO and uv
    // falls back to non-tty mode — the LSM EPERM would be treated as
    // fatal instead, so both bits are granted), THP state, and the CPU
    // topology for worker-pool sizing.
    doc.push_str(&fs_rule("/dev/tty", true, true, false));
    doc.push_str(&fs_rule(
        "/sys/kernel/mm/transparent_hugepage",
        true,
        false,
        false,
    ));
    doc.push_str(&fs_rule("/sys/devices/system/cpu", true, false, false));
    // Per-session scratch (created by run_caged before provisioning; the
    // compiler skips nonexistent paths, so creation order matters). No
    // shared-ancestor tmp rules — see CageConfig::scratch_dir.
    let scratch = config.scratch_dir.join(session_id);
    doc.push_str(&fs_rule(&scratch.display().to_string(), true, true, true));

    // Session-owned uv tooling dirs: rw + exec so uvx/uv can build and run
    // ephemeral environments, managed pythons, and installed tools under
    // the session scratch. The uv binary dir is read-only shared toolchain
    // (like /usr): read + exec, never write.
    for dir in uv_dir_paths(session_id, config) {
        doc.push_str(&fs_rule(&dir.display().to_string(), true, true, true));
    }
    // Cargo runs compiled build scripts and tests from this session-owned root.
    doc.push_str(&fs_rule(
        &scratch.join("cargo-target").display().to_string(),
        true,
        true,
        true,
    ));
    if !config.uv_bin_dir.trim().is_empty() {
        doc.push_str(&fs_rule(config.uv_bin_dir.trim(), true, false, true));
    }

    // gh uses the host login without granting the rest of the host config tree.
    doc.push_str(&fs_rule(
        &config.gh_config_dir.to_string_lossy(),
        true,
        false,
        false,
    ));

    // Per-session grants (managed worktree Git access): never widen the
    // ancestor directories — each grant names an exact path.
    for rule in grants {
        doc.push_str(&fs_rule(
            &rule.path,
            rule.mode.read,
            rule.mode.write,
            rule.mode.exec,
        ));
    }

    // Administrator-edited extra rules. Emitted before every deny so a rule
    // cannot re-open a credential path; a rule with no mode bits is itself an
    // explicit deny.
    for rule in &config.extra_fs_rules {
        doc.push_str(&fs_rule(
            &rule.path,
            rule.mode.read,
            rule.mode.write,
            rule.mode.exec,
        ));
    }

    // Configured protected paths are denies, evaluated after the grants.
    for path in &config.protected_paths {
        doc.push_str(&format!(
            "[[fs]]\npath = {}\nmode = {{}}\n",
            toml_quote(&path.to_string_lossy())
        ));
    }

    // Explicit sensitive-path denies (deny beats default in every merge).
    doc.push('\n');
    for path in SENSITIVE_DENY {
        doc.push_str(&format!("[[fs]]\npath = \"{path}\"\nmode = {{}}\n"));
    }

    // Network posture.
    doc.push('\n');
    doc.push_str("[net]\n");
    // Emit only parseable resolver entries: the schema deserializes dns
    // as IpAddr, so a misconfigured host would otherwise produce a policy
    // document that fails to parse (garbage-in must degrade to the
    // compiler default, not break provisioning).
    let dns_entries: Vec<&String> = config
        .net_dns
        .iter()
        .filter(|d| d.parse::<std::net::IpAddr>().is_ok())
        .collect();
    if !dns_entries.is_empty() {
        doc.push_str("dns = [");
        for (i, dns) in dns_entries.iter().enumerate() {
            if i > 0 {
                doc.push_str(", ");
            }
            doc.push_str(&toml_quote(dns));
        }
        doc.push_str("]\n");
    }
    match config.net_mode.as_str() {
        "deny" => doc.push_str("mode = \"deny_all\"\n"),
        "all" => doc.push_str("mode = \"allow_all\"\n"),
        "allow_public" => doc.push_str("mode = \"allow_public\"\n"),
        "allowlist" => {
            doc.push_str("mode = \"allowlist\"\n");
            for cidr in &config.net_allowlist {
                // Split prefix from addr: "10.0.0.0/8" -> addr + prefix_len.
                let (addr, prefix) = match cidr.split_once('/') {
                    Some((a, p)) => (a, format!("\nprefix_len = {p}")),
                    None => (cidr.as_str(), String::new()),
                };
                doc.push_str(&format!(
                    "[[net.allowlist]]\naddr = {}{prefix}\n",
                    toml_quote(addr)
                ));
            }
        }
        other => {
            // Unknown values fail closed (deny) rather than open (all).
            log::warn!("unknown cage net mode={other:?}; defaulting to deny");
            doc.push_str("mode = \"deny_all\"\n");
        }
    }

    // Execution posture.
    doc.push('\n');
    doc.push_str("[exec]\n");
    doc.push_str("mode = \"allow_dirs\"\n");
    doc.push_str("dirs = [");
    let mut listed = config.exec_dirs.clone();
    listed.extend(config.toolchain_dirs.iter().cloned());
    if !config.uv_bin_dir.trim().is_empty() {
        listed.push(config.uv_bin_dir.trim().to_string());
    }
    for (i, dir) in listed.iter().enumerate() {
        if i > 0 {
            doc.push_str(", ");
        }
        doc.push_str(&toml_quote(dir));
    }
    doc.push_str("]\n");

    // Resource limits.
    doc.push('\n');
    doc.push_str("[limits]\n");
    if let Some(limit) = config.pids_max {
        doc.push_str(&format!("pids_max = {limit}\n"));
    }

    // Flags.
    doc.push('\n');
    doc.push_str("[flags]\n");
    doc.push_str(&format!(
        "bind_loopback = true\nconnect_loopback = {}\n",
        config.connect_loopback
    ));
    doc
}

/// Paths protected by Credential Guard in `FullHost` mode (and always denied
/// in caged macOS sessions).
const HOST_CREDENTIAL_DENY_REL: &[&str] = &[
    ".ssh",
    ".aws",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".ri/github-token",
    ".ri/deploy-secrets",
    ".ri/ri.db",
    ".ri/backups",
    "Library/Keychains",
    "Library/Application Support/ri",
    "Library/Application Support/ri-desktop",
];

/// Absolute paths denied when Credential Guard is active in `FullHost` mode:
/// the built-in credential/keychain/ri-DB set plus administrator `protected_paths`.
pub fn credential_guard_denied_paths(config: &CageConfig) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = dirs_next::home_dir() {
        for rel in HOST_CREDENTIAL_DENY_REL {
            out.push(home.join(rel));
        }
    }
    for path in &config.protected_paths {
        if path.is_absolute() {
            out.push(path.clone());
        }
    }
    out
}

/// macOS uses the same document schema with explicit platform capabilities.
/// The server narrows network posture and session loopback to what Seatbelt can
/// enforce before calling this builder; other unsupported settings (aggregate
/// limits, wildcards, stateful policies) still fail policy compilation loudly.
#[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn macos_policy(
    session_id: &str,
    workspace: &std::path::Path,
    scratch: &std::path::Path,
    config: &CageConfig,
) -> anyhow::Result<ri_cage::policy::schema::SessionPolicyDoc> {
    macos_policy_with_session_rules(session_id, workspace, scratch, config, &[])
}

#[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
pub(super) fn macos_policy_with_session_rules(
    session_id: &str,
    workspace: &std::path::Path,
    scratch: &std::path::Path,
    config: &CageConfig,
    session_extra_rules: &[ri_cage::policy::schema::FsRule],
) -> anyhow::Result<ri_cage::policy::schema::SessionPolicyDoc> {
    use ri_cage::policy::schema::{FsMode, FsRule, NetEntry, NetMode, SessionPolicyDoc};
    let mut policy = SessionPolicyDoc {
        session: Some(session_id.into()),
        ..Default::default()
    };
    for path in [workspace, scratch] {
        policy.fs.push(FsRule {
            path: path.to_string_lossy().into(),
            mode: FsMode::all(),
        });
    }
    for path in config
        .exec_dirs
        .iter()
        .chain(&config.toolchain_dirs)
        .chain(std::iter::once(&config.uv_bin_dir))
    {
        if !path.is_empty() {
            policy.fs.push(FsRule {
                path: path.clone(),
                mode: FsMode {
                    read: true,
                    write: false,
                    exec: true,
                },
            });
        }
    }
    for path in ["/System/Library", "/usr/lib"] {
        policy.fs.push(FsRule {
            path: path.into(),
            mode: FsMode {
                read: true,
                write: false,
                exec: true,
            },
        });
    }
    // System configuration, read-only: Git reads the system-wide config
    // (/etc/gitconfig) on every invocation and treats an unreadable one as
    // fatal, so the cage must be able to traverse /etc regardless of whether
    // that file exists. Matches the /etc rule the eBPF policy grants.
    policy.fs.push(FsRule {
        path: "/etc".into(),
        mode: FsMode {
            read: true,
            write: false,
            exec: false,
        },
    });
    for path in ["/usr/share", "/dev/urandom", "/dev/random"] {
        policy.fs.push(FsRule {
            path: path.into(),
            mode: FsMode {
                read: true,
                write: false,
                exec: false,
            },
        });
    }
    // Apple's developer shims in /usr/bin (git, cc, make, python3 …) resolve
    // the selected developer directory through /var/select/developer_dir
    // before exec'ing the real tool. Denying that readlink fails EPERM — not
    // ENOENT — and the shim aborts, so no in-cage toolchain can start at all.
    // Grant the selector plus the toolchain it normally points at, read and
    // execute (never write), like the shared exec dirs above.
    for path in ["/var/select", "/Library/Developer/CommandLineTools"] {
        policy.fs.push(FsRule {
            path: path.into(),
            mode: FsMode {
                read: true,
                write: false,
                exec: true,
            },
        });
    }
    policy.fs.push(FsRule {
        path: "/dev/null".into(),
        mode: FsMode {
            read: true,
            write: true,
            exec: false,
        },
    });
    policy.fs.push(FsRule {
        path: config.gh_config_dir.to_string_lossy().into(),
        mode: FsMode {
            read: true,
            write: false,
            exec: false,
        },
    });
    // Administrator-edited and per-session Custom rules come before the
    // hard-coded credential denies, so a deny in this list cannot be re-opened
    // by an allow rule.
    policy.fs.extend(config.extra_fs_rules.iter().cloned());
    policy.fs.extend(session_extra_rules.iter().cloned());
    let home = dirs_next::home_dir()
        .ok_or_else(|| anyhow::anyhow!("cannot locate macOS home directory"))?;
    for path in HOST_CREDENTIAL_DENY_REL {
        policy.fs.push(FsRule {
            path: home.join(path).to_string_lossy().into(),
            mode: FsMode::none(),
        });
    }
    for path in &config.protected_paths {
        policy.fs.push(FsRule {
            path: path.to_string_lossy().into(),
            mode: FsMode::none(),
        });
    }
    policy.net.mode = match config.net_mode.as_str() {
        "deny" => NetMode::DenyAll,
        "allowlist" => NetMode::Allowlist,
        "allow_public" => NetMode::AllowPublic,
        "all" => NetMode::AllowAll,
        _ => anyhow::bail!("unknown macOS network posture"),
    };
    for address in &config.net_allowlist {
        let (address, prefix_len) = match address.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix.parse::<u8>()?)),
            None => (address.as_str(), None),
        };
        // The current settings store CIDRs without ports. The native compiler
        // rejects these until an exact IP/protocol/port policy is supplied.
        policy.net.allowlist.push(NetEntry {
            addr: address.parse()?,
            prefix_len,
            proto: ri_cage::policy::schema::TransportProtocol::Tcp,
            port: 0,
        });
    }
    policy.net.dns = config
        .net_dns
        .iter()
        .map(|value| value.parse())
        .collect::<Result<_, _>>()?;
    policy.flags.connect_loopback = config.connect_loopback;
    policy.limits.pids_max = config.pids_max;
    Ok(policy)
}

/// Build the minimal, session-independent filesystem policy for a persistent
/// macOS `ri-cage-worker`. Omits per-session `scratch`, `gh_config_dir`,
/// toolchain/exec directories, and network grants so multiple sessions and
/// parallel subagents on the same workspace share a single hermetic worker and
/// warm trigram index.
#[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
pub(super) fn macos_worker_policy(
    workspace: &std::path::Path,
    config: &CageConfig,
    session_extra_rules: &[ri_cage::policy::schema::FsRule],
    worktree_grants: &[ri_cage::policy::schema::FsRule],
) -> anyhow::Result<ri_cage::policy::schema::SessionPolicyDoc> {
    use ri_cage::policy::schema::{FsMode, FsRule, NetMode, SessionPolicyDoc};
    let mut policy = SessionPolicyDoc::default();
    policy.net.mode = NetMode::DenyAll;

    policy.fs.push(FsRule {
        path: workspace.to_string_lossy().into(),
        mode: FsMode {
            read: true,
            write: true,
            exec: false,
        },
    });
    for path in [
        "/System/Library",
        "/usr/lib",
        "/etc",
        "/usr/share",
        "/dev/urandom",
        "/dev/random",
    ] {
        policy.fs.push(FsRule {
            path: path.into(),
            mode: FsMode {
                read: true,
                write: false,
                exec: false,
            },
        });
    }
    policy.fs.push(FsRule {
        path: "/dev/null".into(),
        mode: FsMode {
            read: true,
            write: true,
            exec: false,
        },
    });

    // Global extra rules, per-session Custom rules, and managed Git worktree
    // grants precede hard-coded credential and protected-path denies so denies
    // always win.
    policy.fs.extend(config.extra_fs_rules.iter().cloned());
    policy.fs.extend(session_extra_rules.iter().cloned());
    policy.fs.extend(worktree_grants.iter().cloned());

    let home = dirs_next::home_dir()
        .ok_or_else(|| anyhow::anyhow!("cannot locate macOS home directory"))?;
    for path in HOST_CREDENTIAL_DENY_REL {
        policy.fs.push(FsRule {
            path: home.join(path).to_string_lossy().into(),
            mode: FsMode::none(),
        });
    }
    for path in &config.protected_paths {
        policy.fs.push(FsRule {
            path: path.to_string_lossy().into(),
            mode: FsMode::none(),
        });
    }
    Ok(policy)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn linux_config() -> CageConfig {
        CageConfig {
            pids_max: Some(256),
            exec_dirs: vec!["/usr", "/bin", "/usr/local/bin", "/lib", "/lib64"]
                .into_iter()
                .map(String::from)
                .collect(),
            net_dns: vec!["127.0.0.53".into()],
            scratch_dir: PathBuf::from("/tmp/ri-cage"),
            ..CageConfig::default()
        }
    }

    #[test]
    fn homebrew_discovery_uses_three_rules_for_many_formulas() {
        let temp = tempfile::tempdir().unwrap();
        let prefix = temp.path().join("brew");
        for i in 0..100 {
            std::fs::create_dir_all(prefix.join(format!("Cellar/tool-{i}/1.0/bin"))).unwrap();
        }
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::create_dir_all(prefix.join("opt")).unwrap();
        std::fs::create_dir_all(prefix.join("etc")).unwrap();
        std::fs::create_dir_all(prefix.join("var/cache")).unwrap();
        let roots = homebrew_toolchain_dirs(&prefix);
        assert_eq!(
            roots,
            vec![
                prefix
                    .join("Cellar")
                    .canonicalize()
                    .unwrap()
                    .display()
                    .to_string(),
                prefix
                    .join("bin")
                    .canonicalize()
                    .unwrap()
                    .display()
                    .to_string(),
                prefix
                    .join("opt")
                    .canonicalize()
                    .unwrap()
                    .display()
                    .to_string()
            ]
        );
        assert!(homebrew_toolchain_dirs(&temp.path().join("missing")).is_empty());
        #[cfg(unix)]
        {
            std::fs::remove_dir(prefix.join("bin")).unwrap();
            std::os::unix::fs::symlink(temp.path(), prefix.join("bin")).unwrap();
            assert!(homebrew_toolchain_dirs(&prefix).is_empty());
        }
    }

    #[test]
    fn discovery_grants_only_existing_installations_read_execute() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("bin")).unwrap();
        let container = temp.path().join("home/.rustup/toolchains");
        let stable = container.join("stable-test");
        let nightly = container.join("nightly-test");
        for root in [&stable, &nightly] {
            std::fs::create_dir_all(root.join("bin")).unwrap();
        }
        std::fs::create_dir_all(container.join("not-an-installation")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(temp.path(), container.join("ancestor")).unwrap();
        let roots =
            discover_toolchains_in(&[container], &[stable.clone(), temp.path().join("missing")]);
        assert_eq!(
            roots,
            vec![
                stable.canonicalize().unwrap().display().to_string(),
                nightly.canonicalize().unwrap().display().to_string()
            ]
        );
        let config = CageConfig {
            toolchain_dirs: roots.clone(),
            ..linux_config()
        };
        let doc: ri_cage::policy::schema::SessionPolicyDoc =
            toml::from_str(&policy_toml("discovered", 0, "/workspace", &config)).unwrap();
        for root in roots {
            let rule = doc.fs.iter().find(|rule| rule.path == root).unwrap();
            assert!(rule.mode.read && rule.mode.exec && !rule.mode.write);
        }
        assert!(!doc
            .fs
            .iter()
            .any(|rule| rule.path == temp.path().display().to_string()));
    }

    #[test]
    fn template_contains_workspace_and_toolchain_rules() {
        let cfg = CageConfig {
            net_mode: "allow_public".into(),
            ..linux_config()
        };
        let toml = policy_toml("sess-1", 0, "/tmp/ws-a", &cfg);
        assert!(toml.contains("session = \"sess-1\""));
        assert!(toml.contains("default_deny = true"));
        assert!(toml.contains("path = \"/tmp/ws-a\""));
        assert!(toml.contains("mode = { read = true, write = true, exec = true }"));
        assert!(toml.contains("path = \"/usr\""));
        assert!(toml.contains("path = \"/etc/shadow\""));
        assert!(toml.contains("mode = {}"));
        assert!(toml.contains("mode = \"allow_public\""));
        assert!(toml.contains("mode = \"allow_dirs\""));
        assert!(toml.contains("pids_max = 256"));
        assert!(toml.contains("bind_loopback = true"));
        // The template must parse as a valid policy.
        let parsed: ri_cage::policy::schema::SessionPolicyDoc =
            toml::from_str(&toml).expect("template parses");
        assert_eq!(parsed.session.as_deref(), Some("sess-1"));
        assert_eq!(
            parsed.net.mode,
            ri_cage::policy::schema::NetMode::AllowPublic
        );
    }

    /// Loopback changes must not replace the discovered installation roots.
    #[test]
    fn policy_flags_follow_the_stored_cage_settings() {
        let mut config = linux_config();
        let discovered = config.toolchain_dirs.clone();
        config.apply_cage_settings(false);
        let toml = policy_toml("cage-settings", 1000, "/tmp/ws", &config);
        assert!(toml.contains("connect_loopback = false"));
        assert_eq!(config.toolchain_dirs, discovered);

        config.apply_cage_settings(true);
        assert_eq!(config.toolchain_dirs, discovered);
        let toml = policy_toml("cage-settings", 1000, "/tmp/ws", &config);
        assert!(toml.contains("connect_loopback = true"));
        assert!(toml.contains("bind_loopback = true"));
    }

    /// The settings page stores both lists as one CSV string.
    #[test]
    fn stored_path_lists_parse_from_commas_and_newlines() {
        assert_eq!(split_paths(" /a , /b\n/c ,, "), vec!["/a", "/b", "/c"]);
        assert!(split_paths("   ").is_empty());
    }

    #[test]
    fn shared_toolchains_are_read_execute_and_build_outputs_are_session_owned() {
        use ri_cage::policy::{MapUpdate, PathMode};
        let cfg = CageConfig {
            toolchain_dirs: vec!["/opt/ri/toolchains/rust".into()],
            scratch_dir: PathBuf::from("/tmp/ri-cage"),
            ..linux_config()
        };
        let policy: ri_cage::policy::SessionPolicyDoc =
            toml::from_str(&policy_toml("tooling", 0, "/projects/example", &cfg)).unwrap();
        let updates = ri_cage::policy::compile::compile_session(&policy, 42).unwrap();
        let mode = |path: &str| {
            updates
                .iter()
                .filter_map(|u| match u {
                    MapUpdate::PathRule(rule) if rule.prefix == path => Some(rule.mode),
                    _ => None,
                })
                .next()
                .unwrap()
        };
        assert_eq!(
            mode("/opt/ri/toolchains/rust"),
            PathMode::READ | PathMode::EXEC
        );
        assert_eq!(mode("/usr"), PathMode::READ | PathMode::EXEC);
        assert_eq!(
            mode("/projects/example"),
            PathMode::READ | PathMode::WRITE | PathMode::EXEC
        );
        assert_eq!(
            mode("/tmp/ri-cage/tooling/cargo-target"),
            PathMode::READ | PathMode::WRITE | PathMode::EXEC
        );
        assert!(!policy.fs.iter().any(|r| [
            "/root",
            "/root/.cargo",
            "/root/.rustup",
            "/tmp/ri-cage"
        ]
        .contains(&r.path.as_str())));
    }

    #[test]
    fn allowlist_mode_serializes_entries() {
        let cfg = CageConfig {
            net_mode: "allowlist".into(),
            net_allowlist: vec!["10.0.0.0/8".into(), "192.168.1.0/24".into()],
            ..linux_config()
        };
        let toml = policy_toml("s", 0, "/tmp/ws", &cfg);
        assert!(toml.contains("mode = \"allowlist\""));
        assert!(toml.contains("[[net.allowlist]]\naddr = \"10.0.0.0\"\nprefix_len = 8"));
        assert!(toml.contains("[[net.allowlist]]\naddr = \"192.168.1.0\"\nprefix_len = 24"));
        let parsed: ri_cage::policy::schema::SessionPolicyDoc =
            toml::from_str(&toml).expect("parses");
        assert_eq!(parsed.net.mode, ri_cage::policy::schema::NetMode::Allowlist);
        assert_eq!(parsed.net.allowlist.len(), 2);
        assert_eq!(
            parsed.net.allowlist[0].addr,
            "10.0.0.0".parse::<std::net::IpAddr>().unwrap()
        );
        assert_eq!(parsed.net.allowlist[0].prefix_len, Some(8));
    }

    #[test]
    fn template_grants_session_owned_uv_dirs_with_exec() {
        let cfg = linux_config();
        let toml = policy_toml("sess-1", 0, "/tmp/ws-a", &cfg);
        let scratch = cfg.scratch_dir.join("sess-1");
        for dir in ["venv", "uv-tools", "uv-cache", "uv-python"] {
            let path = scratch.join(dir);
            assert!(
                toml.contains(&format!("path = \"{}\"", path.display())),
                "missing uv dir rule for {path:?}"
            );
        }
        // uv dirs carry exec so uvx can run the envs it builds.
        assert!(toml.contains(&format!(
            "path = \"{}\"\nmode = {{ read = true, write = true, exec = true }}",
            scratch.join("venv").display()
        )));
        // The uv binary dir is read-only toolchain (never writable).
        let uv = cfg.uv_bin_dir.trim();
        if !uv.is_empty() {
            assert!(toml.contains(&format!(
                "path = \"{uv}\"\nmode = {{ read = true, write = false, exec = true }}"
            )));
        }
        let parsed: ri_cage::policy::schema::SessionPolicyDoc =
            toml::from_str(&toml).expect("template parses");
        assert_eq!(parsed.session.as_deref(), Some("sess-1"));
    }

    #[test]
    fn unknown_net_mode_fails_closed() {
        let cfg = CageConfig {
            net_mode: "bogus".into(),
            ..linux_config()
        };
        let toml = policy_toml("s", 0, "/tmp/ws", &cfg);
        assert!(toml.contains("mode = \"deny_all\""));
    }

    #[test]
    fn template_allowlists_the_gateway_dns_resolver() {
        let cfg = linux_config();
        let toml = policy_toml("s", 0, "/tmp/ws", &cfg);
        for dns in &cfg.net_dns {
            assert!(
                toml.contains(&format!("dns = [\"{dns}\"")),
                "template must allowlist resolver {dns}: {toml}"
            );
        }
        let parsed: ri_cage::policy::schema::SessionPolicyDoc =
            toml::from_str(&toml).expect("template parses");
        assert!(!parsed.net.dns.is_empty());
    }

    #[test]
    fn template_grants_own_cgroup_read_only_and_nothing_wider() {
        let cfg = linux_config();
        let toml = policy_toml("sess-1", 1000, "/tmp/ws-a", &cfg);
        // Own cgroup subtree: read-only, never writable.
        assert!(toml.contains(
            "path = \"/sys/fs/cgroup/ri.slice/ri.user.1000/ri.session.sess-1\"\nmode = { read = true, write = false, exec = false }"
        ));
        // Ancestor limit files by exact path (tools like uv walk up when
        // the session quota is unset).
        for limit in ["cpu.max", "memory.max"] {
            assert!(toml.contains(&format!(
                "path = \"/sys/fs/cgroup/ri.slice/{limit}\"\nmode = {{ read = true, write = false, exec = false }}"
            )));
            assert!(toml.contains(&format!(
                "path = \"/sys/fs/cgroup/ri.slice/ri.user.1000/{limit}\"\nmode = {{ read = true, write = false, exec = false }}"
            )));
        }
        // Benign read-only system probes.
        for probe in [
            "/dev/tty",
            "/sys/kernel/mm/transparent_hugepage",
            "/sys/devices/system/cpu",
        ] {
            assert!(
                toml.contains(&format!(
                    "path = \"{probe}\"\nmode = {{ read = true, write = {}, exec = false }}",
                    probe == "/dev/tty"
                )),
                "template must grant probe path {probe}"
            );
        }
        // No sibling-session visibility: the user cgroup dir itself is
        // never granted as a subtree rule.
        assert!(
            !toml
                .contains("path = \"/sys/fs/cgroup/ri.slice/ri.user.1000\"\nmode = {{ read = true"),
            "{toml}"
        );
        let parsed: ri_cage::policy::schema::SessionPolicyDoc =
            toml::from_str(&toml).expect("template parses");
        assert_eq!(parsed.session.as_deref(), Some("sess-1"));
    }

    #[test]
    fn github_cli_login_is_read_only_without_granting_host_config() {
        let mut cfg = linux_config();
        cfg.gh_config_dir = PathBuf::from("/host/config/gh");
        let parsed: ri_cage::policy::schema::SessionPolicyDoc =
            toml::from_str(&policy_toml("gh", 0, "/workspace", &cfg)).unwrap();
        let rule = parsed
            .fs
            .iter()
            .find(|r| r.path == "/host/config/gh")
            .unwrap();
        assert!(rule.mode.read);
        assert!(!rule.mode.write);
        assert!(!rule.mode.exec);
        assert!(!parsed.fs.iter().any(|r| r.path == "/host/config"));
    }

    #[test]
    fn template_never_allows_shared_ancestor_dirs() {
        // A rule on /tmp, /home, /var/tmp, or / would grant its whole
        // subtree via inode ancestry. The template must only ever point
        // mutable rules at session-owned directories.
        let cfg = linux_config();
        let toml = policy_toml("sess-x", 0, "/tmp/.tmpABC/working", &cfg);
        for forbidden in [
            "path = \"/tmp\"",
            "path = \"/var/tmp\"",
            "path = \"/home\"",
            "path = \"/\"",
        ] {
            assert!(
                !toml.contains(forbidden),
                "template must not allow {forbidden}"
            );
        }
        // The scratch rule is session-scoped.
        assert!(toml.contains(&format!(
            "path = \"{}\"",
            cfg.scratch_dir.join("sess-x").display()
        )));
        // Every uv dir rule is session-scoped too (never a shared ancestor).
        for dir in uv_dir_paths("sess-x", &cfg) {
            let rendered = dir.display().to_string();
            assert!(
                toml.contains(&format!("path = \"{rendered}\"")),
                "missing session-owned rule for {rendered}"
            );
            assert!(
                rendered.starts_with(&cfg.scratch_dir.join("sess-x").display().to_string()),
                "uv dir {rendered} is not session-owned"
            );
        }
    }

    #[test]
    fn policy_settings_normalize_and_validate_the_editor_payload() {
        let settings = normalize_policy_settings(&CagePolicySettings {
            net_posture: " allowlist ".into(),
            net_allowlist: vec![
                " 10.0.0.0/8 ".into(),
                "10.0.0.0/8".into(),
                "2001:db8::/32".into(),
            ],
            net_dns: vec!["127.0.0.53".into()],
            exec_dirs: vec![" /opt/toolchain ".into(), "/usr".into()],
            protected_paths: vec!["/srv/secrets".into()],
            fs_rules: vec![
                CageFsRule::new("/srv/data/", true, false, false),
                CageFsRule::new("/srv/data", true, true, false),
                // A deny is not erased by a later grant for the same path.
                CageFsRule::new("/srv/blocked", false, false, false),
                CageFsRule::new("/srv/blocked", true, true, true),
            ],
            ..CagePolicySettings::default()
        })
        .unwrap();

        assert_eq!(settings.net_posture, "allowlist");
        assert_eq!(settings.net_allowlist, vec!["10.0.0.0/8", "2001:db8::/32"]);
        assert_eq!(settings.exec_dirs, vec!["/opt/toolchain", "/usr"]);
        assert_eq!(settings.fs_rules.len(), 2);
        assert_eq!(
            settings.fs_rules[0],
            CageFsRule::new("/srv/data", true, true, false)
        );
        assert!(settings.fs_rules[1].is_deny());

        for invalid in [
            CagePolicySettings {
                net_posture: "open".into(),
                ..CagePolicySettings::default()
            },
            CagePolicySettings {
                net_allowlist: vec!["not-a-cidr".into()],
                ..CagePolicySettings::default()
            },
            CagePolicySettings {
                net_allowlist: vec!["10.0.0.0/99".into()],
                ..CagePolicySettings::default()
            },
            CagePolicySettings {
                exec_dirs: vec!["relative/bin".into()],
                ..CagePolicySettings::default()
            },
            CagePolicySettings {
                fs_rules: vec![CageFsRule::new("/", false, false, false); MAX_EXTRA_FS_RULES + 1],
                ..CagePolicySettings::default()
            },
            CagePolicySettings {
                pids_max: Some(0),
                ..CagePolicySettings::default()
            },
        ] {
            assert!(normalize_policy_settings(&invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn policy_budget_rejects_more_rules_than_the_compiler_accepts() {
        let config = linux_config();
        assert!(validate_policy_rule_budget(&config).is_ok());

        let mut config = linux_config();
        config.extra_fs_rules = (0..ri_cage::policy::compile::MAX_RULES)
            .map(|index| FsRule {
                path: format!("/srv/extra-{index}"),
                mode: FsMode {
                    read: true,
                    write: false,
                    exec: false,
                },
            })
            .collect();
        let error = validate_policy_rule_budget(&config).unwrap_err();
        assert!(error.contains("filesystem rules use"), "{error}");
    }

    #[test]
    fn editor_denies_beat_editor_grants_and_built_in_denies() {
        use ri_cage::policy::MapUpdate;

        let mut config = linux_config();
        config.protected_paths = vec![PathBuf::from("/srv/configured-secret")];
        config.extra_fs_rules = vec![
            FsRule {
                path: "/srv/data".into(),
                mode: FsMode {
                    read: true,
                    write: true,
                    exec: false,
                },
            },
            FsRule {
                path: "/srv/blocked".into(),
                mode: FsMode {
                    read: true,
                    write: true,
                    exec: true,
                },
            },
            FsRule {
                path: "/srv/blocked".into(),
                mode: FsMode::none(),
            },
            FsRule {
                path: "/etc/shadow".into(),
                mode: FsMode {
                    read: true,
                    write: true,
                    exec: true,
                },
            },
        ];
        let doc: ri_cage::policy::schema::SessionPolicyDoc =
            toml::from_str(&policy_toml("editor", 0, "/workspace", &config)).unwrap();
        let updates = ri_cage::policy::compile::compile_session(&doc, 7).unwrap();
        let mode = |path: &str| {
            updates
                .iter()
                .find_map(|update| match update {
                    MapUpdate::PathRule(rule) if rule.prefix == path => Some(rule.mode),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing rule for {path}"))
        };
        assert_eq!(mode("/srv/data"), 3);
        assert_eq!(mode("/srv/blocked"), 0);
        assert_eq!(mode("/srv/configured-secret"), 0);
        assert_eq!(mode("/etc/shadow"), 0);
    }
}
