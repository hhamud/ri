//! Policy document schema (serde, TOML/YAML/JSON-friendly).

use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// Filesystem access modes for a path rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FsMode {
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub write: bool,
    #[serde(default)]
    pub exec: bool,
}

impl FsMode {
    pub fn all() -> Self {
        Self {
            read: true,
            write: true,
            exec: true,
        }
    }
    pub fn none() -> Self {
        Self::default()
    }
    pub fn is_none(&self) -> bool {
        !self.read && !self.write && !self.exec
    }
}

/// One filesystem rule: a path (canonicalized by the compiler) and its mode.
/// A rule with mode `none()` is an explicit deny (hidden path).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsRule {
    pub path: String,
    #[serde(default)]
    pub mode: FsMode,
}

/// Outbound network policy mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NetMode {
    /// Deny all connect().
    DenyAll,
    /// Allow connections to public (non-private) destinations, any port.
    #[default]
    AllowPublic,
    /// Allow only the entries in `allowlist`.
    Allowlist,
    /// Allow everything.
    AllowAll,
}

/// Transport protocol accepted by policy and capability documents.
///
/// Unknown spellings are rejected during deserialization, never broadened to
/// `Any`. The default preserves the existing omitted-field TCP contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TransportProtocol {
    #[default]
    Tcp,
    Udp,
    Any,
}

impl std::fmt::Display for TransportProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
            Self::Any => "any",
        })
    }
}

/// One allowlist entry for `NetMode::Allowlist`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetEntry {
    /// IP address (v4 or v6).
    pub addr: IpAddr,
    /// CIDR prefix length (defaults to host: 32/128).
    #[serde(default)]
    pub prefix_len: Option<u8>,
    /// Transport protocol name; "tcp"/"udp"/"any".
    #[serde(default)]
    pub proto: TransportProtocol,
    /// Destination port; 0 = any.
    #[serde(default)]
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetPolicy {
    #[serde(default)]
    pub mode: NetMode,
    #[serde(default)]
    pub allowlist: Vec<NetEntry>,
    /// DNS resolvers (UDP port 53) always allowed in DenyAll/AllowPublic
    /// modes so name resolution works; empty = system default 1.1.1.1.
    #[serde(default)]
    pub dns: Vec<IpAddr>,
}

impl Default for NetPolicy {
    fn default() -> Self {
        Self {
            mode: NetMode::AllowPublic,
            allowlist: Vec::new(),
            dns: vec![],
        }
    }
}

/// Exec policy: which binaries may be executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExecMode {
    /// execve denied entirely.
    DenyAll,
    /// exec allowed only for binaries under `dirs`.
    #[default]
    AllowDirs,
    /// exec allowed everywhere fs rules allow reads.
    AllowAll,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecPolicy {
    #[serde(default)]
    pub mode: ExecMode,
    /// Directories whose binaries may be executed (mode = AllowDirs).
    #[serde(default)]
    pub dirs: Vec<String>,
}

impl Default for ExecPolicy {
    fn default() -> Self {
        Self {
            mode: ExecMode::AllowDirs,
            dirs: Vec::new(),
        }
    }
}

/// Resource limits applied via cgroup v2 controllers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Limits {
    /// cpu.max string ("200000 100000" = 2 CPUs).
    pub cpu_max: Option<String>,
    /// memory.max in bytes.
    pub memory_max_bytes: Option<u64>,
    /// pids.max.
    pub pids_max: Option<u32>,
    // io.max is left for a later milestone.
}

/// Feature flags for a session policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PolicyFlags {
    /// Allow file-backed PROT_EXEC mmap outside exec dirs (JIT libs, execmod).
    #[serde(default)]
    pub allow_jit: bool,
    /// Allow raw sockets (AF_PACKET / SOCK_RAW).
    #[serde(default)]
    pub raw_sockets: bool,
    /// Allow binding sockets on loopback (e.g. local dev servers).
    #[serde(default)]
    pub bind_loopback: bool,
    /// Connect to TCP loopback listeners owned by this same session.
    #[serde(default)]
    pub connect_loopback: bool,
    /// Reserved: enforce fd-registry rules (mutate only files the session
    /// opened) — implemented in a later milestone.
    #[serde(default)]
    pub fd_registry: bool,
}

/// Cross-session visibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CrossSession {
    /// No cross-session files, IPC, signals, ptrace, or /proc visibility.
    #[default]
    Blind,
    /// Sessions may exchange artifacts through one shared dir.
    Shuttle { dir: String },
    /// Explicit peer access to a named dir.
    Peer { dir: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StatefulPolicy {
    #[serde(default)]
    pub fd_registry: bool,
    /// Reserved: rate limits, keyed by rule name.
    #[serde(default)]
    pub rates: Vec<String>,
}

/// A full session policy document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionPolicyDoc {
    #[serde(default = "default_version")]
    pub version: u32,
    /// ri session id (informational; the daemon binds policies to cgroups).
    #[serde(default)]
    pub session: Option<String>,
    /// Default action for mutation hooks when no rule matches.
    #[serde(default = "default_default")]
    pub default_deny: bool,
    #[serde(default)]
    pub fs: Vec<FsRule>,
    #[serde(default)]
    pub net: NetPolicy,
    #[serde(default)]
    pub exec: ExecPolicy,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub flags: PolicyFlags,
    #[serde(default)]
    pub cross_session: CrossSession,
    #[serde(default)]
    pub stateful: StatefulPolicy,
}

fn default_version() -> u32 {
    crate::policy::POLICY_VERSION
}
fn default_default() -> bool {
    true
}

impl Default for SessionPolicyDoc {
    fn default() -> Self {
        Self {
            version: crate::policy::POLICY_VERSION,
            session: None,
            default_deny: true,
            fs: Vec::new(),
            net: NetPolicy::default(),
            exec: ExecPolicy::default(),
            limits: Limits::default(),
            flags: PolicyFlags::default(),
            cross_session: CrossSession::Blind,
            stateful: StatefulPolicy::default(),
        }
    }
}

/// Capability manifest for a module-created tool (§6.4 of the plan).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Caps {
    #[serde(default)]
    pub fs: Vec<FsRule>,
    #[serde(default)]
    pub net: Vec<NetEntry>,
    /// Extra exec dirs the tool needs beyond the session's.
    #[serde(default)]
    pub exec_dirs: Vec<String>,
    /// Reserved: rate limits.
    #[serde(default)]
    pub rate: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolManifest {
    pub tool: String,
    #[serde(default)]
    pub caps: Caps,
    /// Grant lifetime: once / session / reuse (reuse = grant re-derived from
    /// the manifest each time it is re-instantiated in any session).
    #[serde(default)]
    pub ttl: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_parses_from_toml() {
        let toml = r#"
version = 1
session = "7f3c9a"
default_deny = true

[[fs]]
path = "{workspace}"
mode = { read = true, write = true, exec = true }

[[fs]]
path = "/usr"
mode = { read = true, exec = true }

[[fs]]
path = "/etc/shadow"
mode = {}

[net]
mode = "allow_public"
dns = ["1.1.1.1"]

[exec]
mode = "allow_dirs"
dirs = ["/usr/bin", "/home/user/.cargo/bin"]

[limits]
cpu_max = "200000 100000"
memory_max_bytes = 1073741824
pids_max = 256

[flags]
bind_loopback = true
"#;
        let p: SessionPolicyDoc = toml::from_str(toml).unwrap();
        assert!(p.default_deny);
        assert_eq!(p.fs.len(), 3);
        assert!(p.fs[2].mode.is_none());
        assert_eq!(p.net.mode, NetMode::AllowPublic);
        assert_eq!(p.exec.mode, ExecMode::AllowDirs);
        assert_eq!(p.limits.pids_max, Some(256));
        assert!(p.flags.bind_loopback);
        assert_eq!(p.cross_session, CrossSession::Blind);
    }

    #[test]
    fn manifest_parses() {
        let manifest = ToolManifest {
            tool: "run_tests_for_repo".to_string(),
            caps: Caps {
                fs: vec![FsRule {
                    path: "{workspace}".to_string(),
                    mode: FsMode {
                        read: true,
                        write: true,
                        exec: false,
                    },
                }],
                net: vec![NetEntry {
                    addr: "1.1.1.1".parse().unwrap(),
                    prefix_len: Some(32),
                    proto: crate::policy::schema::TransportProtocol::Tcp,
                    port: 443,
                }],
                ..Default::default()
            },
            ttl: "session".to_string(),
        };
        let encoded = serde_json::to_string(&manifest).unwrap();
        let m: ToolManifest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(m.tool, "run_tests_for_repo");
        assert_eq!(m.caps.fs.len(), 1);
        assert_eq!(m.ttl, "session");
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;

    #[test]
    fn protocol_boundary_preserves_valid_spellings_and_default() {
        for (name, protocol) in [
            ("tcp", TransportProtocol::Tcp),
            ("udp", TransportProtocol::Udp),
            ("any", TransportProtocol::Any),
        ] {
            let json = format!(r#"{{"addr":"127.0.0.1","proto":"{name}"}}"#);
            let entry: NetEntry = serde_json::from_str(&json).unwrap();
            assert_eq!(entry.proto, protocol);
            assert_eq!(
                serde_json::to_string(&protocol).unwrap(),
                format!("\"{name}\"")
            );
        }
        let entry: NetEntry = serde_json::from_str(r#"{"addr":"127.0.0.1"}"#).unwrap();
        assert_eq!(entry.proto, TransportProtocol::Tcp);
    }

    #[test]
    fn invalid_protocols_never_become_any() {
        for name in ["tpc", "TCP", "", "all"] {
            let json = format!(r#"{{"addr":"127.0.0.1","proto":"{name}"}}"#);
            assert!(serde_json::from_str::<NetEntry>(&json).is_err());
        }
    }
}
