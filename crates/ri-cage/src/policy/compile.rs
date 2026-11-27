//! Compilation of merged policy documents into eBPF map updates.
//!
//! The compiled structures mirror the layout of the map values used by the
//! ri-cage-ebpf programs (`SessionPolicy`, `PathRule`, `NetRule`). The eBPF
//! engine is generic: policy changes are data, never program changes.

use crate::policy::schema::{ExecMode, FsMode, NetMode, SessionPolicyDoc};
use serde::{Deserialize, Serialize};

/// Max path rule prefix length. The kernel LPM trie caps key data at 256
/// bytes, 8 of which carry the session cgroup id (see ri-cage-ebpf).
pub const MAX_PATH_LEN: usize = 248;
/// Max number of rules the compiler will emit per session (the eBPF engine
/// iterates a bounded window of rule indexes).
pub const MAX_RULES: u32 = 64;

/// Per-session policy record compiled into the SESSIONS map.
/// Layout must match `SessionPolicy` in ri-cage-ebpf/src/main.rs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledPolicy {
    /// bit0: active; bit1: default_deny for fs; bit2: session-owned TCP loopback.
    pub flags: u32,
    /// number of PathRule entries installed for this session.
    pub n_paths: u32,
    /// 0 = deny all exec, 1 = allow dirs, 2 = allow all.
    pub exec_mode: u8,
    /// 0 = deny all, 1 = allow public, 2 = allowlist, 3 = allow all.
    pub net_mode: u8,
    /// 1 = allow file-backed PROT_EXEC mmap outside exec dirs (JIT).
    pub wx: u8,
    /// 1 = allow raw sockets.
    pub raw_sock: u8,
    /// 1 = allow loopback bind.
    pub bind_loopback: u8,
    /// Reserved (fd registry).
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

/// Path rule modes, as bit flags shared with the eBPF programs.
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

/// One path rule (prefix match on resolved path in the kernel).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathRuleUpdate {
    /// Session cgroup id (filled in by the daemon at provisioning).
    pub cgroup_id: u64,
    /// Rule index for this session, 0..MAX_RULES.
    pub index: u32,
    pub prefix: String,
    pub mode: u8,
}

/// One network allowlist rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetRuleUpdate {
    pub cgroup_id: u64,
    pub index: u32,
    /// IPv6 address bytes or IPv4-mapped (::ffff:a.b.c.d), network byte
    /// order — matches the eBPF map value layout.
    pub addr: [u8; 16],
    /// Prefix length 0..=128 (IPv4 rules normalized to 96..=128).
    pub prefix_len: u8,
    /// 0 = any, 1 = tcp, 2 = udp.
    pub proto: u8,
    /// Network byte order; 0 = any.
    pub port: u16,
}

/// Encode an IP address into 16 network-order bytes, IPv4 in v4-mapped form.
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

/// A unit of work for the daemon: everything needed to install a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MapUpdate {
    /// Upsert the session policy record keyed by cgroup id.
    SessionUpsert {
        cgroup_id: u64,
        policy: CompiledPolicy,
    },
    /// Install one fs rule.
    PathRule(PathRuleUpdate),
    /// Install one net rule.
    NetRule(NetRuleUpdate),
    /// Remove a session (delete its map entries).
    SessionRemove { cgroup_id: u64 },
}

/// Compile a merged policy into the full update list for one session.
/// `cgroup_id` is filled in by the daemon (the compiler doesn't know it);
/// pass 0 here and the daemon rewrites it, or pass the real id.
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
        // explicit-deny rules (mode 0) are represented the same way; the
        // eBPF engine checks the matched rule's mode bits.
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
            // IPv4 rules live in the v4-mapped space (96..=128) so the
            // kernel-side prefix match handles both families uniformly.
            prefix_len: if is_v4 { prefix_len + 96 } else { prefix_len },
            proto,
            // Stored in HOST byte order: the map value is a Rust u16, the
            // eBPF side reads it natively, and the hook decodes the
            // sockaddr port with from_be_bytes — both land on the host
            // value. (The old port.to_be() stored the byte-swapped VALUE,
            // so the kernel saw 0x3500 for port 53 and no rule ever
            // matched on port.)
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
    // DNS resolvers: always reachable via the allowlist path (works in
    // DenyAll / AllowPublic / Allowlist modes).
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
            assert_eq!(policy.net_mode, 1); // AllowPublic default
            assert_eq!(policy.exec_mode, 1); // AllowDirs default
            assert_eq!(policy.wx, 0);
        }
        if let MapUpdate::PathRule(r) = &updates[1] {
            assert_eq!(r.prefix, "/workspace");
            assert_eq!(r.mode, PathMode::READ | PathMode::WRITE | PathMode::EXEC);
        }
        if let MapUpdate::PathRule(r) = &updates[2] {
            assert_eq!(r.prefix, "/etc/shadow");
            assert_eq!(r.mode, 0); // explicit deny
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
            assert_eq!(r.prefix_len, 128); // 32 + 96 (v4-mapped space)
            assert_eq!(r.proto, 2);
            assert_eq!(r.port, 53); // host order (see push_net)
        } else {
            panic!("expected net rule");
        }
        // default DNS resolver rule follows the allowlist entry
        if let MapUpdate::NetRule(r) = &updates[2] {
            assert_eq!(r.addr[12..16], [1, 1, 1, 1]);
            assert_eq!(r.prefix_len, 128);
            assert_eq!(r.proto, 2);
            assert_eq!(r.port, 53); // host order (see push_net)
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
