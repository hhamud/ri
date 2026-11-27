//! Userspace-side map value layouts. MUST match the structs in
//! `ri-cage-ebpf/src/main.rs` byte for byte (see size assertions there).

use crate::policy::compile::{CompiledPolicy, MapUpdate, PathRuleUpdate, MAX_RULES};

pub const PATH_BUF: usize = 256;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SessionPolicy {
    pub flags: u32,
    pub n_paths: u32,
    pub exec_mode: u8,
    pub net_mode: u8,
    pub wx: u8,
    pub raw_sock: u8,
    pub bind_loopback: u8,
    pub fd_registry: u8,
}

/// Pinned-inode rule key: (session cgroup id, device, inode) — matches
/// ri-cage-ebpf. Path rules are resolved to inodes by the daemon.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct InodeKey {
    pub cgid: u64,
    pub dev: u64,
    pub ino: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NetKey {
    pub cgroup_id: u64,
    pub index: u32,
    /// Explicit pad — layout must match the eBPF side byte for byte
    /// (the bpf target may pack, the daemon pads; explicit field pins
    /// both to 16 bytes).
    pub _pad: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NetRule {
    /// IPv6 bytes or v4-mapped, network byte order.
    pub addr: [u8; 16],
    pub prefix_len: u8,
    pub proto: u8,
    pub port: u16, // host byte order (matches the hook's from_be_bytes decode)
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AuditEvent {
    pub hook: u32,
    pub pid: u32,
    pub cgroup_id: u64,
    pub denied: u8,
    pub path_len: u32,
    pub path: [u8; PATH_BUF],
}

const _: () = {
    assert!(core::mem::size_of::<SessionPolicy>() == 16);
    assert!(core::mem::size_of::<InodeKey>() == 24);
    assert!(core::mem::size_of::<NetRule>() == 20);
    assert!(core::mem::size_of::<AuditEvent>() == 280);
};

// aya map values must be plain-old-data.
unsafe impl aya::Pod for SessionPolicy {}
unsafe impl aya::Pod for InodeKey {}
unsafe impl aya::Pod for NetKey {}
unsafe impl aya::Pod for NetRule {}

impl From<&CompiledPolicy> for SessionPolicy {
    fn from(c: &CompiledPolicy) -> Self {
        Self {
            flags: c.flags,
            n_paths: c.n_paths,
            exec_mode: c.exec_mode,
            net_mode: c.net_mode,
            wx: c.wx,
            raw_sock: c.raw_sock,
            bind_loopback: c.bind_loopback,
            fd_registry: c.fd_registry,
        }
    }
}

/// Resolve a path rule to (InodeKey, mode) via stat. Rules whose path does
/// not exist are skipped (inactive until the path exists and the policy is
/// re-pushed). st_dev is converted from the userspace encoding to the
/// kernel's dev_t encoding (major << 20 | minor).
fn inode_rule(u: &PathRuleUpdate) -> Option<(InodeKey, u8)> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::metadata(&u.prefix).ok()?;
    let dev = ((libc::major(meta.dev()) as u64) << 20) | libc::minor(meta.dev()) as u64;
    Some((
        InodeKey {
            cgid: u.cgroup_id,
            dev,
            ino: meta.ino(),
        },
        u.mode,
    ))
}

/// Apply one compiled update to the loaded maps.
pub fn apply(
    sessions: &mut aya::maps::HashMap<aya::maps::MapData, u64, SessionPolicy>,
    paths: &mut aya::maps::HashMap<aya::maps::MapData, InodeKey, u8>,
    nets: &mut aya::maps::HashMap<aya::maps::MapData, NetKey, NetRule>,
    update: &MapUpdate,
) -> anyhow::Result<()> {
    match update {
        MapUpdate::SessionUpsert { cgroup_id, policy } => {
            sessions.insert(cgroup_id, SessionPolicy::from(policy), 0)?;
        }
        MapUpdate::PathRule(u) => {
            if let Some((k, v)) = inode_rule(u) {
                paths.insert(&k, v, 0)?;
            } else {
                tracing::warn!("path rule inactive (path does not exist): {}", u.prefix);
            }
        }
        MapUpdate::NetRule(u) => {
            let key = NetKey {
                cgroup_id: u.cgroup_id,
                index: u.index,
                _pad: 0,
            };
            let rule = NetRule {
                addr: u.addr,
                prefix_len: u.prefix_len,
                proto: u.proto,
                port: u.port,
            };
            nets.insert(key, rule, 0)?;
        }
        MapUpdate::SessionRemove { cgroup_id } => {
            let cgid = *cgroup_id;
            let _ = sessions.remove(&cgid);
            for i in 0..MAX_RULES {
                let _ = nets.remove(&NetKey {
                    cgroup_id: cgid,
                    index: i,
                    _pad: 0,
                });
            }
        }
    }
    Ok(())
}

/// Remove all per-session entries (used by PushPolicy before re-inserting
/// and by Deprovision). LPM entries must be removed with the exact key they
/// were inserted with, so the daemon replays the compiled rule list.
pub fn clear_rules(
    paths: &mut aya::maps::HashMap<aya::maps::MapData, InodeKey, u8>,
    nets: &mut aya::maps::HashMap<aya::maps::MapData, NetKey, NetRule>,
    cgroup_id: u64,
    path_rules: &[PathRuleUpdate],
) {
    for u in path_rules {
        if let Some((k, _v)) = inode_rule(u) {
            let _ = paths.remove(&k);
        }
    }
    for i in 0..MAX_RULES {
        let _ = nets.remove(&NetKey {
            cgroup_id,
            index: i,
            _pad: 0,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::compile::PathRuleUpdate;

    #[test]
    fn inode_rule_resolves_existing_paths_and_skips_missing() {
        let dir = std::env::temp_dir().join(format!("ri-cage-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("f.txt");
        std::fs::write(&file, b"x").unwrap();

        // dev conversion must be self-consistent with the kernel encoding
        // (major << 20 | minor), and matches what the walk sees.
        let u = PathRuleUpdate {
            cgroup_id: 99,
            index: 0,
            prefix: file.to_string_lossy().to_string(),
            mode: 7,
        };
        let (key, mode) = inode_rule(&u).expect("existing path resolves");
        assert_eq!(key.cgid, 99);
        assert_eq!(mode, 7);
        assert!(key.ino > 0);

        let missing = PathRuleUpdate {
            cgroup_id: 99,
            index: 1,
            prefix: dir.join("nope").to_string_lossy().to_string(),
            mode: 7,
        };
        assert!(inode_rule(&missing).is_none());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn audit_event_layout() {
        // Must match the eBPF side (hook@0 pid@4 cgid@8 denied@16
        // path_len@20 path@24, 280 bytes total).
        assert_eq!(core::mem::size_of::<AuditEvent>(), 280);
        let ev = AuditEvent {
            hook: 1,
            pid: 2,
            cgroup_id: 3,
            denied: 1,
            path_len: 4,
            path: [0u8; PATH_BUF],
        };
        let bytes = unsafe {
            core::slice::from_raw_parts(
                &ev as *const AuditEvent as *const u8,
                core::mem::size_of::<AuditEvent>(),
            )
        };
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);
        assert_eq!(u64::from_le_bytes(bytes[8..16].try_into().unwrap()), 3);
        assert_eq!(bytes[16], 1);
        assert_eq!(u32::from_le_bytes(bytes[20..24].try_into().unwrap()), 4);
    }
}
