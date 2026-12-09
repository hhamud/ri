use serde::{Deserialize, Serialize};
use std::net::IpAddr;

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsRule {
    pub path: String,
    #[serde(default)]
    pub mode: FsMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NetMode {
    DenyAll,
    #[default]
    AllowPublic,
    Allowlist,
    AllowAll,
}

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetEntry {
    pub addr: IpAddr,
    #[serde(default)]
    pub prefix_len: Option<u8>,
    #[serde(default)]
    pub proto: TransportProtocol,
    #[serde(default)]
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetPolicy {
    #[serde(default)]
    pub mode: NetMode,
    #[serde(default)]
    pub allowlist: Vec<NetEntry>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExecMode {
    DenyAll,
    #[default]
    AllowDirs,
    AllowAll,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecPolicy {
    #[serde(default)]
    pub mode: ExecMode,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Limits {
    pub cpu_max: Option<String>,
    pub memory_max_bytes: Option<u64>,
    pub pids_max: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PolicyFlags {
    #[serde(default)]
    pub allow_jit: bool,
    #[serde(default)]
    pub raw_sockets: bool,
    #[serde(default)]
    pub bind_loopback: bool,
    #[serde(default)]
    pub connect_loopback: bool,
    #[serde(default)]
    pub fd_registry: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CrossSession {
    #[default]
    Blind,
    Shuttle {
        dir: String,
    },
    Peer {
        dir: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StatefulPolicy {
    #[serde(default)]
    pub fd_registry: bool,
    #[serde(default)]
    pub rates: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionPolicyDoc {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub session: Option<String>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Caps {
    #[serde(default)]
    pub fs: Vec<FsRule>,
    #[serde(default)]
    pub net: Vec<NetEntry>,
    #[serde(default)]
    pub exec_dirs: Vec<String>,
    #[serde(default)]
    pub rate: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolManifest {
    pub tool: String,
    #[serde(default)]
    pub caps: Caps,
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
