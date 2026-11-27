//! Tool capability grants: ceiling validation + scopes.
//!
//! Grants are auto-approved whenever the manifest fits within the session
//! policy ceiling. Anything beyond the ceiling fails closed. There is no
//! runtime approval workflow — widening is an explicit session-policy edit.

use crate::policy::schema::{ExecMode, FsMode, NetMode, SessionPolicyDoc, ToolManifest};

/// Grant lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantScope {
    /// Grant lasts for one execution of the tool.
    Once,
    /// Grant lasts for the lifetime of the session.
    Session,
    /// Grant is re-derived from the manifest on every re-instantiation in
    /// any session (stored tools in the global memory system).
    Reuse,
}

impl GrantScope {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "once" => Some(Self::Once),
            "session" => Some(Self::Session),
            "reuse" => Some(Self::Reuse),
            _ => None,
        }
    }
}

/// Why a manifest was rejected against the session ceiling.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GrantRejection {
    #[error("fs path {path} is outside the session's fs rules (mode {mode:?})")]
    FsOutsideCeiling { path: String, mode: FsMode },
    #[error("net entry {addr} (proto {proto}, port {port}) exceeds the session's net policy")]
    NetOutsideCeiling {
        addr: String,
        proto: String,
        port: u16,
    },
    #[error("exec dir {dir} exceeds the session's exec policy")]
    ExecOutsideCeiling { dir: String },
    #[error("unknown ttl scope {0:?}")]
    BadTtl(String),
}

/// Validate a tool manifest against a session policy (the ceiling).
/// Returns the grant scope on success. Auto-approve semantics: success means
/// "grant installed"; failure means "tool does not run in this session".
pub fn validate_manifest(
    session: &SessionPolicyDoc,
    manifest: &ToolManifest,
) -> Result<GrantScope, GrantRejection> {
    let scope = GrantScope::parse(&manifest.ttl)
        .ok_or_else(|| GrantRejection::BadTtl(manifest.ttl.clone()))?;

    for fs in &manifest.caps.fs {
        let mode = fs.mode;
        // The requested path must fall under a session fs rule that grants at
        // least the requested bits. Explicit-deny (none) rules never match.
        let covered = session.fs.iter().filter(|r| !r.mode.is_none()).any(|r| {
            crate::policy::is_within(
                &crate::policy::canonical_path(&fs.path),
                &crate::policy::canonical_path(&r.path),
            ) && bits_covered(r.mode, mode)
        });
        if !covered {
            return Err(GrantRejection::FsOutsideCeiling {
                path: fs.path.clone(),
                mode,
            });
        }
    }

    for net in &manifest.caps.net {
        let covered = match session.net.mode {
            NetMode::AllowAll => true,
            NetMode::AllowPublic => is_public(&net.addr),
            NetMode::Allowlist => session.net.allowlist.iter().any(|e| {
                e.addr == net.addr
                    && (e.port == 0 || e.port == net.port)
                    && (e.proto == crate::policy::schema::TransportProtocol::Any
                        || e.proto == net.proto)
                    && e.prefix_len
                        .unwrap_or(if net.addr.is_ipv4() { 32 } else { 128 })
                        >= net
                            .prefix_len
                            .unwrap_or(if net.addr.is_ipv4() { 32 } else { 128 })
            }),
            NetMode::DenyAll => false,
        };
        if !covered {
            return Err(GrantRejection::NetOutsideCeiling {
                addr: net.addr.to_string(),
                proto: net.proto.to_string(),
                port: net.port,
            });
        }
    }

    for dir in &manifest.caps.exec_dirs {
        let allowed = match session.exec.mode {
            ExecMode::AllowAll => true,
            ExecMode::AllowDirs => session.exec.dirs.iter().any(|d| {
                crate::policy::is_within(
                    &crate::policy::canonical_path(dir),
                    &crate::policy::canonical_path(d),
                )
            }),
            ExecMode::DenyAll => false,
        };
        if !allowed {
            return Err(GrantRejection::ExecOutsideCeiling { dir: dir.clone() });
        }
    }

    Ok(scope)
}

fn bits_covered(ceiling: FsMode, requested: FsMode) -> bool {
    (!requested.read || ceiling.read)
        && (!requested.write || ceiling.write)
        && (!requested.exec || ceiling.exec)
}

fn is_public(addr: &std::net::IpAddr) -> bool {
    match addr {
        std::net::IpAddr::V4(a) => {
            let a = u32::from(*a);
            !(a == 0
                || a == u32::MAX
                || (a >> 24) == 0x0A // 10/8
                || (a >> 24) == 0x7F // 127/8
                || (a >> 16) == 0xA9FE // 169.254/16
                || (a >> 20) == 0xAC1 // 172.16/12
                || (a >> 16) == 0xC0A8 // 192.168/16
                || (a & 0xFFC0_0000) == 0x6440_0000 // 100.64/10
                || (a >> 24) >= 0xE0 // multicast/reserved
                || (a >> 24) == 0xC0 && (a >> 16) & 0xFF == 0 // 192.0.0/24 (incl. 192.0.2.0/24 docs)
                || (a >> 24) == 0xC6 && (a >> 16) & 0xFE == 0xC6) // 198.18/15 + 198.51.100/24
        }
        std::net::IpAddr::V6(a) => {
            let a = u128::from(*a);
            if a == 0 || a == 1 {
                return false;
            }
            if (a >> 32) == 0xFFFF && (a >> 96) == 0 {
                return is_public(&std::net::IpAddr::V4((a as u32).into()));
            }
            if (a >> 120) == 0xFF || (a >> 121) == 0x7E || (a >> 118) == 0x3FA {
                return false;
            }
            (a >> 125) == 1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::schema::{Caps, ExecPolicy, FsRule, NetEntry, NetPolicy};

    fn session() -> SessionPolicyDoc {
        SessionPolicyDoc {
            fs: vec![FsRule {
                path: "/workspace".into(),
                mode: FsMode::all(),
            }],
            net: NetPolicy {
                mode: NetMode::AllowPublic,
                ..Default::default()
            },
            exec: ExecPolicy {
                mode: ExecMode::AllowDirs,
                dirs: vec!["/usr/bin".into()],
            },
            ..Default::default()
        }
    }

    fn manifest(fs: Vec<FsRule>) -> ToolManifest {
        ToolManifest {
            tool: "t".into(),
            caps: Caps {
                fs,
                ..Default::default()
            },
            ttl: "session".into(),
        }
    }

    #[test]
    fn grant_within_ceiling_is_auto_approved() {
        let m = manifest(vec![FsRule {
            path: "/workspace/sub".into(),
            mode: FsMode {
                read: true,
                write: true,
                exec: false,
            },
        }]);
        assert_eq!(
            validate_manifest(&session(), &m).unwrap(),
            GrantScope::Session
        );
    }

    #[test]
    fn grant_above_fs_ceiling_fails_closed() {
        let m = manifest(vec![FsRule {
            path: "/etc".into(),
            mode: FsMode::all(),
        }]);
        assert!(matches!(
            validate_manifest(&session(), &m),
            Err(GrantRejection::FsOutsideCeiling { .. })
        ));
    }

    #[test]
    fn grant_requesting_more_bits_than_ceiling_fails() {
        // /workspace grants rwx; a sub-path of /usr is not covered at all
        let m = manifest(vec![FsRule {
            path: "/usr/bin".into(),
            mode: FsMode {
                read: true,
                write: true,
                exec: false,
            },
        }]);
        assert!(validate_manifest(&session(), &m).is_err());
    }

    #[test]
    fn public_net_grant_ok_private_fails() {
        let mut m = manifest(vec![]);
        m.caps.net = vec![NetEntry {
            addr: "8.8.8.8".parse().unwrap(),
            prefix_len: Some(32),
            proto: crate::policy::schema::TransportProtocol::Tcp,
            port: 443,
        }];
        assert!(validate_manifest(&session(), &m).is_ok());
        m.caps.net = vec![NetEntry {
            addr: "169.254.169.254".parse().unwrap(),
            prefix_len: Some(32),
            proto: crate::policy::schema::TransportProtocol::Tcp,
            port: 80,
        }];
        assert!(validate_manifest(&session(), &m).is_err());
    }

    #[test]
    fn exec_dir_ceiling_enforced() {
        let mut m = manifest(vec![]);
        m.caps.exec_dirs = vec!["/usr/bin".into()];
        assert!(validate_manifest(&session(), &m).is_ok());
        m.caps.exec_dirs = vec!["/opt/evil".into()];
        assert!(validate_manifest(&session(), &m).is_err());
    }

    #[test]
    fn bad_ttl_rejected() {
        let m = ToolManifest {
            tool: "t".into(),
            caps: Caps::default(),
            ttl: "forever".into(),
        };
        assert!(matches!(
            validate_manifest(&session(), &m),
            Err(GrantRejection::BadTtl(_))
        ));
    }
}
