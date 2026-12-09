use crate::policy::schema::{ExecMode, FsMode, NetMode, SessionPolicyDoc};
use serde::{Deserialize, Serialize};

pub const MAX_PATH_LEN: usize = 248;
pub const MAX_RULES: u32 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledPolicy {
    pub flags: u32,
    pub n_paths: u32,
    pub exec_mode: u8,
    pub net_mode: u8,
    pub wx: u8,
    pub raw_sock: u8,
    pub bind_loopback: u8,
    pub fd_registry: u8,
}

impl CompiledPolicy {
    pub const FLAG_ACTIVE: u32 = 1;
    pub const FLAG_DEFAULT_DENY: u32 = 2;
    pub const FLAG_CONNECT_LOOPBACK: u32 = 4;

    pub fn active(&self) -> bool {
        self.flags & Self::FLAG_ACTIVE != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathMode(pub u8);

impl PathMode {
    pub const READ: u8 = 1;
    pub const WRITE: u8 = 2;
    pub const EXEC: u8 = 4;

    pub fn from_fs_mode(m: &FsMode) -> u8 {
        (if m.read { Self::READ } else { 0 })
            | (if m.write { Self::WRITE } else { 0 })
            | (if m.exec { Self::EXEC } else { 0 })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathRuleUpdate {
    pub cgroup_id: u64,
    pub index: u32,
    pub prefix: String,
    pub mode: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetRuleUpdate {
    pub cgroup_id: u64,
    pub index: u32,
    pub addr: [u8; 16],
    pub prefix_len: u8,
    pub proto: u8,
    pub port: u16,
}

pub fn encode_addr(addr: std::net::IpAddr) -> [u8; 16] {
    match addr {
        std::net::IpAddr::V4(a) => {
            let mut out = [0u8; 16];
            out[10] = 0xFF;
            out[11] = 0xFF;
            out[12..16].copy_from_slice(&a.octets());
            out
        }
        std::net::IpAddr::V6(a) => a.octets(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MapUpdate {
    SessionUpsert {
        cgroup_id: u64,
        policy: CompiledPolicy,
    },
    PathRule(PathRuleUpdate),
    NetRule(NetRuleUpdate),
    SessionRemove {
        cgroup_id: u64,
    },
}

pub fn compile_session(
    policy: &SessionPolicyDoc,
    cgroup_id: u64,
) -> Result<Vec<MapUpdate>, CompileError> {
    if policy.version != crate::policy::POLICY_VERSION {
        return Err(CompileError::UnsupportedVersion(
            policy.version,
            crate::policy::POLICY_VERSION,
        ));
    }
    let fs = crate::policy::merge::canonicalize_fs(&policy.fs);
    if fs.len() as u32 > MAX_RULES {
        return Err(CompileError::TooManyRules(fs.len()));
    }
    let mut updates = Vec::new();

    let net_mode: u8 = match policy.net.mode {
        NetMode::DenyAll => 0,
        NetMode::AllowPublic => 1,
        NetMode::Allowlist => 2,
        NetMode::AllowAll => 3,
    };
    let exec_mode: u8 = match policy.exec.mode {
        ExecMode::DenyAll => 0,
        ExecMode::AllowDirs => 1,
        ExecMode::AllowAll => 2,
    };
    let mut flags = CompiledPolicy::FLAG_ACTIVE;
    if policy.default_deny {
        flags |= CompiledPolicy::FLAG_DEFAULT_DENY;
    }
    if policy.flags.connect_loopback {
        flags |= CompiledPolicy::FLAG_CONNECT_LOOPBACK;
    }
    let compiled = CompiledPolicy {
        flags,
        n_paths: fs.len() as u32,
        exec_mode,
        net_mode,
        wx: policy.flags.allow_jit as u8,
        raw_sock: policy.flags.raw_sockets as u8,
        bind_loopback: policy.flags.bind_loopback as u8,
        fd_registry: policy.flags.fd_registry as u8,
    };
    updates.push(MapUpdate::SessionUpsert {
        cgroup_id,
        policy: compiled,
    });

    for (i, rule) in fs.iter().enumerate() {
        if rule.path.len() > MAX_PATH_LEN {
            return Err(CompileError::PathTooLong(rule.path.clone()));
        }
        let mode = PathMode::from_fs_mode(&rule.mode);
        updates.push(MapUpdate::PathRule(PathRuleUpdate {
            cgroup_id,
            index: i as u32,
            prefix: rule.path.clone(),
            mode,
        }));
    }

    let mut net_index: u32 = 0;
    let mut push_net = |addr: std::net::IpAddr, prefix_len: Option<u8>, proto: u8, port: u16| {
        if net_index >= MAX_RULES {
            return Err(CompileError::TooManyRules(MAX_RULES as usize));
        }
        let is_v4 = addr.is_ipv4();
        let default_len = if is_v4 { 32 } else { 128 };
        let prefix_len = prefix_len.unwrap_or(default_len);
        if prefix_len > default_len {
            return Err(CompileError::BadPrefix { addr, prefix_len });
        }
        updates.push(MapUpdate::NetRule(NetRuleUpdate {
            cgroup_id,
            index: net_index,
            addr: encode_addr(addr),
            prefix_len: if is_v4 { prefix_len + 96 } else { prefix_len },
            proto,
            port,
        }));
        net_index += 1;
        Ok(())
    };

    for entry in &policy.net.allowlist {
        let proto = match entry.proto {
            crate::policy::schema::TransportProtocol::Tcp => 1,
            crate::policy::schema::TransportProtocol::Udp => 2,
            crate::policy::schema::TransportProtocol::Any => 0,
        };
        push_net(entry.addr, entry.prefix_len, proto, entry.port)?;
    }
    let dns: Vec<std::net::IpAddr> = if policy.net.dns.is_empty() {
        vec!["1.1.1.1".parse().unwrap()]
    } else {
        policy.net.dns.clone()
    };
    for addr in dns {
        push_net(addr, None, 2, 53)?;
    }

    Ok(updates)
}

#[derive(Debug, thiserror::Error)]
pub enum CompileError {
    #[error("unsupported policy version {0} (expected {1})")]
    UnsupportedVersion(u32, u32),
    #[error("too many rules ({0}); max {MAX_RULES}")]
    TooManyRules(usize),
    #[error("rule path exceeds {MAX_PATH_LEN} bytes: {0}")]
    PathTooLong(String),
    #[error("prefix length {prefix_len} invalid for address {addr}")]
    BadPrefix {
        addr: std::net::IpAddr,
        prefix_len: u8,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::schema::{FsRule, NetPolicy};

    #[test]
    fn compiles_session_with_defaults() {
        let doc = SessionPolicyDoc {
            session: Some("abc".into()),
            fs: vec![
                FsRule {
                    path: "/workspace".into(),
                    mode: FsMode::all(),
                },
                FsRule {
                    path: "/etc/shadow".into(),
                    mode: FsMode::none(),
                },
            ],
            ..Default::default()
        };
        let updates = compile_session(&doc, 42).unwrap();
        assert!(matches!(
            updates[0],
            MapUpdate::SessionUpsert { cgroup_id: 42, .. }
        ));
        if let MapUpdate::SessionUpsert { policy, .. } = &updates[0] {
            assert!(policy.active());
            assert_eq!(policy.n_paths, 2);
            assert_eq!(policy.net_mode, 1);
            assert_eq!(policy.exec_mode, 1);
            assert_eq!(policy.wx, 0);
        }
        if let MapUpdate::PathRule(r) = &updates[1] {
            assert_eq!(r.prefix, "/workspace");
            assert_eq!(r.mode, PathMode::READ | PathMode::WRITE | PathMode::EXEC);
        }
        if let MapUpdate::PathRule(r) = &updates[2] {
            assert_eq!(r.prefix, "/etc/shadow");
            assert_eq!(r.mode, 0);
        }
    }

    #[test]
    fn compiles_net_allowlist() {
        let doc = SessionPolicyDoc {
            net: NetPolicy {
                mode: NetMode::Allowlist,
                allowlist: vec![crate::policy::schema::NetEntry {
                    addr: "1.1.1.1".parse().unwrap(),
                    prefix_len: Some(32),
                    proto: crate::policy::schema::TransportProtocol::Udp,
                    port: 53,
                }],
                dns: vec![],
            },
            ..Default::default()
        };
        let updates = compile_session(&doc, 7).unwrap();
        if let MapUpdate::NetRule(r) = &updates[1] {
            assert_eq!(r.addr[12..16], [1, 1, 1, 1]);
            assert_eq!(r.addr[10..12], [0xFF, 0xFF]);
            assert_eq!(r.prefix_len, 128);
            assert_eq!(r.proto, 2);
            assert_eq!(r.port, 53);
        } else {
            panic!("expected net rule");
        }
        if let MapUpdate::NetRule(r) = &updates[2] {
            assert_eq!(r.addr[12..16], [1, 1, 1, 1]);
            assert_eq!(r.prefix_len, 128);
            assert_eq!(r.proto, 2);
            assert_eq!(r.port, 53);
        } else {
            panic!("expected dns rule");
        }
    }

    #[test]
    fn rejects_bad_version() {
        let doc = SessionPolicyDoc {
            version: 99,
            ..Default::default()
        };
        assert!(compile_session(&doc, 1).is_err());
    }
}
