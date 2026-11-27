//! ri-cage eBPF programs — the generic policy engine.
//!
//! Enforcement model (see docs/plans/ri-cage.md):
//! - Programs attach to LSM hooks; policy is *data* in pinned maps.
//! - Sessions are identified by cgroup id (`bpf_get_current_cgroup_id`).
//! - Path rules are prefix matches on the resolved path (`bpf_d_path`, LSM
//!   hooks marked `sleepable`); explicit-deny rules (mode 0) always win;
//!   otherwise the longest matching prefix decides; no match → the policy's
//!   default-deny flag.
//! - Process-level cross-session checks (ptrace, kill) use a pid→cgroup map
//!   maintained by the sched_process_fork/exit tracepoints.
//!
//! Struct layouts here MUST match `ri-cage-policy/src/compile.rs` and the
//! daemon's map-value types (see `ri-cage/src/daemon/maps.rs`).

#![no_std]
#![no_main]
#![allow(clippy::all)]

use aya_ebpf::{
    helpers::{
        bpf_d_path, bpf_get_current_cgroup_id, bpf_get_current_pid_tgid, bpf_probe_read_kernel,
        bpf_probe_read_kernel_str_bytes,
    },
    macros::{lsm, map, tracepoint},
    maps::{HashMap, PerCpuArray, RingBuf},
    programs::{LsmContext, TracePointContext},
};

// Generated from the target kernel's BTF on the gateway
// (`aya-tool generate file path sockaddr linux_binprm task_struct`).
mod net;
mod trace;

use net::{
    is_loopback, is_public_v4, is_public_v6_bytes, is_resolved_socket, is_route_probe,
    net_decision, prefix_match, v4_mapped,
};

#[allow(
    clippy::all,
    dead_code,
    improper_ctypes_definitions,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    unused_qualifications,
    unsafe_op_in_unsafe_fn,
)]
#[rustfmt::skip]
mod vmlinux;

use vmlinux::{dentry, file, inode, linux_binprm, path, sockaddr, task_struct};

// ---------------------------------------------------------------- constants

const PATH_BUF: usize = 256;
const MAX_RULES: u32 = 64;
/// Max ancestor depth walked when matching pinned inodes.
const MAX_DEPTH: u32 = 64;

const FLAG_ACTIVE: u32 = 1;
const FLAG_DEFAULT_DENY: u32 = 2;
const FLAG_CONNECT_LOOPBACK: u32 = 4;

const PATH_R: u8 = 1;
const PATH_W: u8 = 2;
const PATH_X: u8 = 4;

const NET_DENY_ALL: u8 = 0;
const NET_PUBLIC: u8 = 1;
const NET_ALLOWLIST: u8 = 2;
const NET_ALLOW_ALL: u8 = 3;

const EXEC_DENY_ALL: u8 = 0;
const EXEC_DIRS: u8 = 1;
const EXEC_ALLOW_ALL: u8 = 2;

const O_ACCMODE: u32 = 3;
const O_RDONLY: u32 = 0;
const O_WRONLY: u32 = 1;
const O_RDWR: u32 = 2;
const FMODE_EXEC: u32 = 0x20;
const PIPEFS_MAGIC: u64 = 0x50495045;

const AF_UNIX: u16 = 1;
const AF_INET: u16 = 2;
const AF_INET6: u16 = 10;
const AF_NETLINK: i32 = 16;
const AF_PACKET: i32 = 17;
const SOCK_RAW: i32 = 3;

// Audit hook ids (shared with the daemon's audit decoder).
const HOOK_FILE_OPEN: u32 = 1;
const HOOK_BPRM: u32 = 2;
const HOOK_SOCKET_CONNECT: u32 = 3;
const HOOK_SOCKET_BIND: u32 = 4;
const HOOK_SOCKET_CREATE: u32 = 5;
const HOOK_PTRACE: u32 = 6;
const HOOK_TASK_KILL: u32 = 7;
const HOOK_SB_MOUNT: u32 = 8;
const HOOK_SECURITY_BPF: u32 = 9;
const HOOK_USERNS_CREATE: u32 = 10;
const HOOK_INODE_CREATE: u32 = 11;
const HOOK_INODE_MKNOD: u32 = 12;
const HOOK_INODE_MKDIR: u32 = 13;
const HOOK_INODE_SYMLINK: u32 = 14;
const HOOK_INODE_UNLINK: u32 = 15;
const HOOK_INODE_RMDIR: u32 = 16;
const HOOK_INODE_RENAME: u32 = 17;
const HOOK_INODE_LINK: u32 = 18;
const HOOK_INODE_SETATTR: u32 = 19;
const HOOK_PATH_MKNOD: u32 = 20;
const HOOK_PATH_MKDIR: u32 = 21;
const HOOK_PATH_TRUNCATE: u32 = 22;
const HOOK_PATH_SYMLINK: u32 = 23;
const HOOK_PATH_UNLINK: u32 = 24;
const HOOK_PATH_RMDIR: u32 = 25;
const HOOK_PATH_RENAME: u32 = 26;
const HOOK_PATH_LINK: u32 = 27;
const HOOK_INODE_SETXATTR: u32 = 28;
const HOOK_INODE_REMOVEXATTR: u32 = 29;
const HOOK_INODE_SET_ACL: u32 = 30;
const HOOK_INODE_REMOVE_ACL: u32 = 31;

const EPERM: i32 = 1;

// ------------------------------------------------------------- map layouts

#[repr(C)]
#[derive(Copy, Clone)]
pub struct SessionPolicy {
    pub flags: u32, // FLAG_ACTIVE | FLAG_DEFAULT_DENY
    pub n_paths: u32,
    pub exec_mode: u8, // EXEC_*
    pub net_mode: u8,  // NET_*
    pub wx: u8,        // allow file-backed PROT_EXEC mmap outside exec dirs
    pub raw_sock: u8,  // allow raw/netlink sockets
    pub bind_loopback: u8,
    pub fd_registry: u8, // reserved
}

/// Key for pinned-inode rules: (session cgroup id, device, inode).
/// Path rules are resolved to inodes by the daemon at provisioning time,
/// which also makes matching resistant to path-rename TOCTOU.
#[repr(C)]
#[derive(Copy, Clone)]
pub struct InodeKey {
    pub cgid: u64,
    pub dev: u64,
    pub ino: u64,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct NetKey {
    pub cgroup_id: u64,
    pub index: u32,
    // Explicit pad: the BPF target may pack structs, while the daemon's
    // repr(C) pads the u64+u32 to 16 bytes — a 12-byte packed key would
    // hash differently and every NETS lookup would miss. The explicit
    // field pins the layout to 16 bytes on both sides (asserted below).
    pub _pad: u32,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct NetRule {
    /// IPv6 address bytes, or an IPv4-mapped address (::ffff:a.b.c.d),
    /// in network byte order. Byte array avoids u128 alignment divergence
    /// between the bpf and host ABIs.
    pub addr: [u8; 16],
    pub prefix_len: u8, // 0..=128 (v4 rules normalized to 96..=128)
    pub proto: u8,      // 0 any, 1 tcp, 2 udp (v1: matching ignores proto)
    pub port: u16,      // host byte order; 0 = any
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct AuditEvent {
    pub hook: u32,
    pub pid: u32,
    pub cgroup_id: u64,
    pub denied: u8,
    pub path_len: u32,
    pub path: [u8; PATH_BUF],
}

const _: () = {
    // Keep the daemon-side decoder honest.
    assert!(core::mem::size_of::<AuditEvent>() == 280);
    assert!(core::mem::size_of::<SessionPolicy>() == 16);
    assert!(core::mem::size_of::<InodeKey>() == 24);
    assert!(core::mem::size_of::<NetKey>() == 16);
    assert!(core::mem::size_of::<NetRule>() == 20);
};

// -------------------------------------------------------------------- maps

#[map]
static SESSIONS: HashMap<u64, SessionPolicy> = HashMap::pinned(4096, 0);

/// Pinned (cgid, dev, ino) -> mode bits. Hash maps are usable from
/// sleepable LSM hooks (LPM tries are not).
#[map]
static PATHS: HashMap<InodeKey, u8> = HashMap::pinned(16384, 0);

#[map]
static NETS: HashMap<NetKey, NetRule> = HashMap::pinned(16384, 0);

/// Per-CPU scratch: d_path output buffer for audit messages. Keeps the
/// BPF stack well under the 512-byte limit (map memory is not stack).
#[map]
static SCRATCH: PerCpuArray<[u8; 768]> = PerCpuArray::with_max_entries(1, 0);

/// pid → cgroup id, for caged processes only. Maintained by the
/// sched_process_fork / sched_process_exit tracepoints.
#[map]
static PID_CAGE: HashMap<u32, u64> = HashMap::pinned(65536, 0);

/// TCP loopback grants are keyed by session, exact local address and port.
/// Host services and other sessions never gain a grant from a local bind.
#[repr(C)]
#[derive(Copy, Clone)]
struct LoopbackKey {
    cgid: u64,
    addr: [u8; 16],
    port: u16,
    family: u16,
    _pad: u32,
}

#[map]
static LOOPBACK_LISTENERS: HashMap<LoopbackKey, u8> = HashMap::pinned(4096, 0);
#[map]
static LISTENER_SOCKETS: HashMap<u64, LoopbackKey> = HashMap::pinned(4096, 0);

// Pinned like every other map: attached programs outlive the daemon
// (links are pinned and reopened on restart), so an unpinned ring buffer
// would be replaced on restart while the running programs keep writing to
// the old one — and the new daemon would read nothing.
#[map]
static AUDIT: RingBuf = RingBuf::pinned(1 << 20, 0);

// --------------------------------------------------------------- utilities

#[inline(always)]
fn current_cgid() -> u64 {
    unsafe { bpf_get_current_cgroup_id() }
}

/// (cgroup id, policy) of the current task, if the task is caged.
#[inline(always)]
fn session_policy() -> Option<(u64, SessionPolicy)> {
    let cgid = current_cgid();
    match unsafe { SESSIONS.get(&cgid) } {
        Some(p) if p.flags & FLAG_ACTIVE != 0 => Some((cgid, *p)),
        _ => None,
    }
}

/// Emit a denial event to the audit ring buffer (best effort).
///
/// Fields are written directly into the reserved entry — no on-stack
/// `AuditEvent` — to stay within the 512-byte BPF stack limit (callers
/// already hold a 256-byte path buffer on the stack).
///
/// Layout (little-endian, matches `AuditEvent` on the daemon side):
/// hook@0, pid@4, cgroup_id@8, denied@16, path_len@20, path@24.
#[inline(always)]
fn audit(hook: u32, cgid: u64, path: &[u8]) {
    let pid = unsafe { bpf_get_current_pid_tgid() } as u32;
    let Some(mut e) = AUDIT.reserve_bytes(core::mem::size_of::<AuditEvent>(), 0) else {
        return;
    };
    // Raw pointer writes: indexing the reserved buffer as a slice would
    // emit bounds-check panic branches (the buffer length is opaque to the
    // compiler), whose calls into .text.unlikely break the program layout.
    let p = e.as_mut_ptr();
    let n = path.len().min(PATH_BUF);
    unsafe {
        core::ptr::copy_nonoverlapping(hook.to_le_bytes().as_ptr(), p, 4);
        core::ptr::copy_nonoverlapping(pid.to_le_bytes().as_ptr(), p.add(4), 4);
        core::ptr::copy_nonoverlapping(cgid.to_le_bytes().as_ptr(), p.add(8), 8);
        p.add(16).write(1u8); // denied
        core::ptr::copy_nonoverlapping((n as u32).to_le_bytes().as_ptr(), p.add(20), 4);
        let mut i = 0;
        while i < n {
            // SAFETY: i < n <= path.len() by construction.
            p.add(24 + i).write(*path.get_unchecked(i));
            i += 1;
        }
    }
    e.submit(0);
}

/// Match the open target against the session's pinned-inode rules.
/// Walks the dentry's ancestor chain (closest ancestor wins, so explicit
/// deny entries — mode 0 — on the exact file beat broader grants) and
/// looks each (cgid, dev, ino) up in the PATHS hash map. Falls back to
/// the policy's default-deny flag when no pinned ancestor matches.
#[inline(always)]
unsafe fn dentry_allows(policy: &SessionPolicy, cgid: u64, mut d: *const dentry, need: u8) -> bool {
    let mut depth: u32 = 0;
    while depth < MAX_DEPTH && !d.is_null() {
        let inode_ptr: *const inode = (*d).d_inode;
        if !inode_ptr.is_null() {
            let sb = (*inode_ptr).i_sb;
            if !sb.is_null() {
                let key = InodeKey {
                    cgid,
                    dev: (*sb).s_dev as u64,
                    ino: (*inode_ptr).i_ino as u64,
                };
                if let Some(mode) = PATHS.get(&key) {
                    return *mode & need == need;
                }
            }
        }
        let parent = (*d).d_parent as *const dentry;
        if parent == d {
            break;
        } // filesystem root; do not repeat its lookup
        d = parent;
        depth += 1;
    }
    policy.flags & FLAG_DEFAULT_DENY == 0
}

/// Resolve `file`'s path via bpf_d_path (sleepable LSM hooks only) into
/// `out` (the per-CPU scratch map — not the BPF stack). Returns the path
/// length in bytes, or 0 on failure/anonymous files.
#[inline(always)]
unsafe fn file_path_len(f: *const file, out: &mut [u8]) -> usize {
    if f.is_null() {
        return 0;
    }
    let p = (&(*f).f_path as *const path).cast_mut();
    let ret = bpf_d_path(p.cast(), out.as_mut_ptr().cast(), out.len() as u32);
    if ret > 1 {
        (ret as usize - 1).min(out.len())
    } else {
        0
    }
}

/// Read the first 24 bytes of a userspace sockaddr (enough for
/// sockaddr_in6). Returns the readable length (addrlen clamped to 24).
#[inline(always)]
/// Read the family bytes of the sockaddr. Fixed 2-byte probe —
/// always within any valid sockaddr.
unsafe fn read_family(addr: *const sockaddr) -> Option<u16> {
    if addr.is_null() {
        return None;
    }
    // sa_family is stored in native byte order (userspace assigns
    // sin_family = AF_INET directly, not htons'ed) — decode natively.
    // (from_be_bytes here turned AF_INET=2 into 0x0200 and every connect
    // fell into the unknown-family deny arm.)
    match bpf_probe_read_kernel(addr.cast::<[u8; 2]>()) {
        Ok(buf) => Some(u16::from_ne_bytes(buf)),
        Err(_) => None,
    }
}

/// Read the first 8 bytes of a sockaddr_in (family + port +
/// addr). The fixed 8-byte probe stays within the 16-byte struct, so a
/// sockaddr at a page boundary cannot fault the read.
unsafe fn read_sockaddr_in(addr: *const sockaddr) -> Option<(u16, u32)> {
    match bpf_probe_read_kernel(addr.cast::<[u8; 8]>()) {
        Ok(buf) => Some((
            u16::from_be_bytes([buf[2], buf[3]]),
            u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]),
        )),
        Err(_) => None,
    }
}

/// Read the first 24 bytes of a sockaddr_in6 (family + port +
/// flowinfo + addr). The fixed 24-byte probe stays within the 28-byte
/// struct.
unsafe fn read_sockaddr_in6(addr: *const sockaddr) -> Option<(u16, [u8; 16])> {
    match bpf_probe_read_kernel(addr.cast::<[u8; 24]>()) {
        Ok(buf) => {
            let port = u16::from_be_bytes([buf[2], buf[3]]);
            let mut raw = [0u8; 16];
            raw.copy_from_slice(&buf[8..24]);
            Some((port, raw))
        }
        Err(_) => None,
    }
}

#[inline(always)]
unsafe fn allowlist_match(cgid: u64, cand: [u8; 16], port: u16) -> bool {
    let mut i: u32 = 0;
    while i < MAX_RULES {
        let key = NetKey {
            cgroup_id: cgid,
            index: i,
            _pad: 0,
        };
        if let Some(rule) = NETS.get(&key) {
            if rule.port == 0 || rule.port == port {
                if prefix_match(cand, rule.addr, rule.prefix_len) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

#[inline(always)]
unsafe fn net_allowed(
    policy: &SessionPolicy,
    cgid: u64,
    addr4: Option<u32>,
    addr6: Option<[u8; 16]>,
    port: u16,
) -> bool {
    let (cand, is_public) = match (addr4, addr6) {
        (Some(a), _) => (v4_mapped(a), is_public_v4(a)),
        (None, Some(b)) => (b, is_public_v6_bytes(b)),
        (None, None) => return false,
    };
    let allowlist_hit = allowlist_match(cgid, cand, port);
    net_decision(policy.net_mode, is_public, allowlist_hit)
}

// ------------------------------------------------------------ LSM programs

/// Filesystem gate: every open() family call passes through file_open.
/// Exec opens are deferred to bprm_check_security.
#[lsm(hook = "file_open", sleepable)]
pub fn file_open(ctx: LsmContext) -> i32 {
    match unsafe { try_file_open(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_file_open(ctx: LsmContext) -> Result<i32, i32> {
    let file_ptr: *const file = ctx.arg(0);
    let retval: i32 = ctx.arg(1);
    if retval != 0 {
        // A previous LSM program already denied; propagate a denial. LSM
        // return values must be in [-4095, 0] and the verifier cannot
        // range-check an arbitrary i32 from the ctx, so return -EPERM.
        return Ok(-EPERM);
    }
    let Some((cgid, policy)) = session_policy() else {
        return Ok(0);
    };
    if file_ptr.is_null() {
        return Ok(0);
    }
    let f = &*file_ptr;
    if f.f_mode & FMODE_EXEC != 0 {
        return Ok(0);
    }
    // Anonymous pipes have no filesystem pathname to grant. Reopening an
    // inherited/own pipe is normal subprocess I/O; cross-process /proc/fd access
    // is still checked by ptrace_access_check. Named FIFOs keep normal path rules.
    let ino = f.f_inode;
    if !ino.is_null() {
        let sb = (*ino).i_sb;
        if !sb.is_null() && (*sb).s_magic as u64 == PIPEFS_MAGIC {
            return Ok(0);
        }
    }
    let need: u8 = match f.f_flags & O_ACCMODE {
        O_RDONLY => PATH_R,
        O_WRONLY => PATH_W,
        O_RDWR => PATH_R | PATH_W,
        _ => return Ok(0),
    };
    let d = (*file_ptr).f_path.dentry;
    let allowed = dentry_allows(&policy, cgid, d, need);
    if allowed {
        Ok(0)
    } else {
        // Resolve the path for the audit message only (deny path).
        let Some(scratch_ptr) = SCRATCH.get_ptr_mut(0) else {
            return Err(-EPERM);
        };
        let scratch = &mut *scratch_ptr;
        let plen = file_path_len(file_ptr, &mut scratch[..PATH_BUF]);
        audit(HOOK_FILE_OPEN, cgid, &scratch[..plen.min(PATH_BUF)]);
        Err(-EPERM)
    }
}

/// Exec gate: binaries must live under a path rule with the X bit
/// (exec_mode EXEC_DIRS), or exec is allowed/denied wholesale.
#[lsm(hook = "bprm_check_security", sleepable)]
pub fn bprm_check_security(ctx: LsmContext) -> i32 {
    match unsafe { try_bprm_check_security(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_bprm_check_security(ctx: LsmContext) -> Result<i32, i32> {
    let bprm: *const linux_binprm = ctx.arg(0);
    let retval: i32 = ctx.arg(1);
    if retval != 0 {
        // A previous LSM program already denied; propagate a denial. LSM
        // return values must be in [-4095, 0] and the verifier cannot
        // range-check an arbitrary i32 from the ctx, so return -EPERM.
        return Ok(-EPERM);
    }
    let Some((cgid, policy)) = session_policy() else {
        return Ok(0);
    };
    match policy.exec_mode {
        EXEC_ALLOW_ALL => Ok(0),
        EXEC_DENY_ALL => {
            audit(HOOK_BPRM, cgid, b"");
            Err(-EPERM)
        }
        _ => {
            let f = if bprm.is_null() {
                core::ptr::null()
            } else {
                (*bprm).file
            };
            if f.is_null() {
                return if policy.flags & FLAG_DEFAULT_DENY != 0 {
                    Err(-EPERM)
                } else {
                    Ok(0)
                };
            }
            let allowed = dentry_allows(&policy, cgid, (*f).f_path.dentry, PATH_X);
            if allowed {
                Ok(0)
            } else {
                let Some(scratch_ptr) = SCRATCH.get_ptr_mut(0) else {
                    return Err(-EPERM);
                };
                let scratch = &mut *scratch_ptr;
                let plen = file_path_len(f, &mut scratch[..PATH_BUF]);
                audit(HOOK_BPRM, cgid, &scratch[..plen.min(PATH_BUF)]);
                Err(-EPERM)
            }
        }
    }
}

/// Outbound connections, per the session net policy.
#[lsm(hook = "socket_connect")]
pub fn socket_connect(ctx: LsmContext) -> i32 {
    match unsafe { try_socket_connect(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_socket_connect(ctx: LsmContext) -> Result<i32, i32> {
    let socket: *const vmlinux::socket = ctx.arg(0);
    let addr: *const sockaddr = ctx.arg(1);
    let addrlen: i32 = ctx.arg(2);
    let retval: i32 = ctx.arg(3);
    if retval != 0 {
        // A previous LSM program already denied; propagate a denial. LSM
        // return values must be in [-4095, 0] and the verifier cannot
        // range-check an arbitrary i32 from the ctx, so return -EPERM.
        return Ok(-EPERM);
    }
    let Some((cgid, policy)) = session_policy() else {
        return Ok(0);
    };
    if policy.net_mode == NET_ALLOW_ALL {
        return Ok(0);
    }
    let Some(family) = read_family(addr) else {
        audit(HOOK_SOCKET_CONNECT, cgid, b"");
        return Err(-EPERM);
    };
    // Denied-connect diagnostics: family/port/addr hex-encoded into the
    // audit record (the audit path field doubles as the detail buffer).
    let mut info = [0u8; 8];
    info[0] = (family >> 8) as u8;
    info[1] = family as u8;
    let allowed = match family {
        AF_UNIX => {
            // Only the systemd-resolved control socket (DNS) is reachable
            // over unix sockets, and only when the net posture allows any
            // traffic at all — hermetic sessions get no name resolution.
            if policy.net_mode == NET_DENY_ALL {
                false
            } else {
                unix_socket_allowed(addr, addrlen)
            }
        }
        AF_INET => match read_sockaddr_in(addr) {
            Some((port, a)) => {
                info[2] = (port >> 8) as u8;
                info[3] = port as u8;
                info[4..8].copy_from_slice(&a.to_be_bytes());
                own_loopback_listener(&policy, cgid, family, port, v4_mapped(a), socket)
                    || net_allowed(&policy, cgid, Some(a), None, port)
            }
            None => false, // truncated/unreadable — fail closed
        },
        AF_INET6 => match read_sockaddr_in6(addr) {
            Some((port, raw)) => {
                info[2] = (port >> 8) as u8;
                info[3] = port as u8;
                info[4..8].copy_from_slice(&raw[..4]);
                own_loopback_listener(&policy, cgid, family, port, raw, socket)
                    || net_allowed(&policy, cgid, None, Some(raw), port)
            }
            None => false,
        },
        // Unknown families: fail closed.
        _ => false,
    };
    if allowed {
        Ok(0)
    } else {
        let Some(scratch_ptr) = SCRATCH.get_ptr_mut(0) else {
            return Err(-EPERM);
        };
        let scratch = &mut *scratch_ptr;
        const HEX: [u8; 16] = *b"0123456789abcdef";
        for i in 0..8 {
            scratch[i * 2] = HEX[(info[i] >> 4) as usize];
            scratch[i * 2 + 1] = HEX[(info[i] & 0xF) as usize];
        }
        audit(HOOK_SOCKET_CONNECT, cgid, &scratch[..16]);
        Err(-EPERM)
    }
}

#[inline(always)]
unsafe fn own_loopback_listener(
    policy: &SessionPolicy,
    cgid: u64,
    family: u16,
    port: u16,
    addr: [u8; 16],
    socket: *const vmlinux::socket,
) -> bool {
    if policy.flags & FLAG_CONNECT_LOOPBACK == 0 || !is_loopback(addr) {
        return false;
    }
    if socket.is_null() || (*socket).type_ != 1 {
        return false;
    } // SOCK_STREAM
    let sk = (*socket).sk;
    if sk.is_null() || (*sk).sk_protocol != 6 {
        return false;
    } // IPPROTO_TCP
    let key = LoopbackKey {
        cgid,
        addr,
        port,
        family,
        _pad: 0,
    };
    LOOPBACK_LISTENERS.get(&key).is_some()
}

/// AF_UNIX connect gate: read the socket path from userspace and allow
/// only the resolved stub (see is_resolved_socket). Hostile/oversized
/// paths fail closed.
unsafe fn unix_socket_allowed(addr: *const sockaddr, addrlen: i32) -> bool {
    if addr.is_null() || addrlen < 4 {
        return false;
    }
    // sun_path starts at offset 2; read the full 108-byte sun_path field
    // (bounded user read), then bound the comparison by the NUL
    // terminator and the declared length.
    let src = (addr as *const u8).add(2);
    let mut path = [0u8; 108];
    // NUL-terminated read: stops at the terminator instead of blindly
    // probing 108 bytes (a short sockaddr at a page boundary would
    // fault a fixed-size probe past its declared length).
    // Returns the read bytes as a slice (including the NUL terminator).
    let written = match bpf_probe_read_kernel_str_bytes(src.cast(), &mut path) {
        Ok(s) => s.len(),
        Err(_) => return false,
    };
    let declared = ((addrlen - 2) as usize).min(108);
    let end = written.saturating_sub(1).min(declared);
    is_resolved_socket(&path[..end])
}

/// Listening sockets: only loopback binds when the policy allows binding
/// at all (local dev servers for the agent).
#[lsm(hook = "socket_bind")]
pub fn socket_bind(ctx: LsmContext) -> i32 {
    match unsafe { try_socket_bind(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_socket_bind(ctx: LsmContext) -> Result<i32, i32> {
    let addr: *const sockaddr = ctx.arg(1);
    let addrlen: i32 = ctx.arg(2);
    let retval: i32 = ctx.arg(3);
    if retval != 0 {
        // A previous LSM program already denied; propagate a denial. LSM
        // return values must be in [-4095, 0] and the verifier cannot
        // range-check an arbitrary i32 from the ctx, so return -EPERM.
        return Ok(-EPERM);
    }
    let Some((cgid, policy)) = session_policy() else {
        return Ok(0);
    };
    if policy.bind_loopback == 0 {
        audit(HOOK_SOCKET_BIND, cgid, b"");
        return Err(-EPERM);
    }
    let Some(family) = read_family(addr) else {
        audit(HOOK_SOCKET_BIND, cgid, b"");
        return Err(-EPERM);
    };
    let allowed = match family {
        AF_UNIX => {
            // Only the systemd-resolved control socket (DNS) is reachable
            // over unix sockets, and only when the net posture allows any
            // traffic at all — hermetic sessions get no name resolution.
            if policy.net_mode == NET_DENY_ALL {
                false
            } else {
                unix_socket_allowed(addr, addrlen)
            }
        }
        AF_INET => match read_sockaddr_in(addr) {
            Some((_port, a)) => a & 0xFF00_0000 == 0x7F00_0000, // 127/8
            None => false,
        },
        AF_INET6 => match read_sockaddr_in6(addr) {
            // ::1 only
            Some((_port, raw)) => raw[..15] == [0u8; 15][..] && raw[15] == 1,
            None => false,
        },
        _ => false,
    };
    if allowed {
        Ok(0)
    } else {
        audit(HOOK_SOCKET_BIND, cgid, b"");
        Err(-EPERM)
    }
}

/// Raw and netlink sockets are denied unless the policy opts in.
#[lsm(hook = "socket_create")]
pub fn socket_create(ctx: LsmContext) -> i32 {
    match unsafe { try_socket_create(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_socket_create(ctx: LsmContext) -> Result<i32, i32> {
    let family: i32 = ctx.arg(0);
    let ty: i32 = ctx.arg(1);
    let protocol: i32 = ctx.arg(2);
    // 6.9+ signature: (family, type, protocol, kern) — retval is arg 4.
    let retval: i32 = ctx.arg(4);
    if retval != 0 {
        // A previous LSM program already denied; propagate a denial. LSM
        // return values must be in [-4095, 0] and the verifier cannot
        // range-check an arbitrary i32 from the ctx, so return -EPERM.
        return Ok(-EPERM);
    }
    let Some((cgid, policy)) = session_policy() else {
        return Ok(0);
    };
    if policy.raw_sock != 0 {
        return Ok(0);
    }
    if is_route_probe(family, ty, protocol) {
        return Ok(0);
    }
    let sock_type = ty & 0xF;
    let denied = family == AF_PACKET || family == AF_NETLINK || sock_type == SOCK_RAW;
    if denied {
        audit(HOOK_SOCKET_CREATE, cgid, b"");
        Err(-EPERM)
    } else {
        Ok(0)
    }
}

/// Cross-session ptrace denial (blind mode): only same-cgroup targets.
#[lsm(hook = "ptrace_access_check")]
pub fn ptrace_access_check(ctx: LsmContext) -> i32 {
    match unsafe { try_ptrace_access_check(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_ptrace_access_check(ctx: LsmContext) -> Result<i32, i32> {
    let child: *const task_struct = ctx.arg(0);
    let retval: i32 = ctx.arg(2);
    if retval != 0 {
        // propagate denial (see note in file_open)
        return Ok(-EPERM);
    }
    let Some((cgid, _policy)) = session_policy() else {
        return Ok(0);
    };
    if child.is_null() {
        return Err(-EPERM);
    }
    let pid = (*child).pid as u32;
    let allowed = pid == bpf_get_current_pid_tgid() as u32
        || match PID_CAGE.get(&pid) {
            Some(child_cgid) => *child_cgid == cgid,
            None => false, // untracked/foreign target — fail closed
        };
    if allowed {
        Ok(0)
    } else {
        audit(HOOK_PTRACE, cgid, b"");
        Err(-EPERM)
    }
}

/// Cross-session signal denial: signals may only target same-cgroup tasks.
#[lsm(hook = "task_kill")]
pub fn task_kill(ctx: LsmContext) -> i32 {
    match unsafe { try_task_kill(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_task_kill(ctx: LsmContext) -> Result<i32, i32> {
    let target: *const task_struct = ctx.arg(0);
    let retval: i32 = ctx.arg(4);
    if retval != 0 {
        // propagate denial (see note in file_open)
        return Ok(-EPERM);
    }
    let Some((cgid, _policy)) = session_policy() else {
        return Ok(0);
    };
    if target.is_null() {
        return Ok(0);
    }
    let pid = (*target).pid as u32;
    let allowed = pid == bpf_get_current_pid_tgid() as u32
        || match PID_CAGE.get(&pid) {
            Some(target_cgid) => *target_cgid == cgid,
            None => false,
        };
    if allowed {
        Ok(0)
    } else {
        audit(HOOK_TASK_KILL, cgid, b"");
        Err(-EPERM)
    }
}

/// Caged sessions may not mount anything.
#[lsm(hook = "sb_mount", sleepable)]
pub fn sb_mount(ctx: LsmContext) -> i32 {
    match unsafe { try_sb_mount(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_sb_mount(ctx: LsmContext) -> Result<i32, i32> {
    let retval: i32 = ctx.arg(5);
    if retval != 0 {
        // propagate denial (see note in file_open)
        return Ok(-EPERM);
    }
    let Some((cgid, _policy)) = session_policy() else {
        return Ok(0);
    };
    audit(HOOK_SB_MOUNT, cgid, b"");
    Err(-EPERM)
}

/// Caged sessions may not load their own BPF programs.
/// (The function must be named `bpf` — aya resolves the hook's BTF id from
/// the program name: bpf_lsm_bpf.)
#[lsm(hook = "bpf")]
pub fn bpf(ctx: LsmContext) -> i32 {
    match unsafe { try_security_bpf(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_security_bpf(ctx: LsmContext) -> Result<i32, i32> {
    let retval: i32 = ctx.arg(3);
    if retval != 0 {
        // propagate denial (see note in file_open)
        return Ok(-EPERM);
    }
    let Some((cgid, _policy)) = session_policy() else {
        return Ok(0);
    };
    audit(HOOK_SECURITY_BPF, cgid, b"");
    Err(-EPERM)
}

/// Caged sessions may not create user namespaces (closes the
/// namespace/capability escape hatch).
#[lsm(hook = "userns_create")]
pub fn userns_create(ctx: LsmContext) -> i32 {
    match unsafe { try_userns_create(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_userns_create(ctx: LsmContext) -> Result<i32, i32> {
    let retval: i32 = ctx.arg(1);
    if retval != 0 {
        // propagate denial (see note in file_open)
        return Ok(-EPERM);
    }
    let Some((cgid, _policy)) = session_policy() else {
        return Ok(0);
    };
    audit(HOOK_USERNS_CREATE, cgid, b"");
    Err(-EPERM)
}

// ------------------------------------------- mutation gates (inode/path)

/// Generic gate for mutation hooks: every dentry in `dentries` must live
/// under a pinned ancestor granting PATH_W, else deny (audit + EPERM).
#[inline(always)]
unsafe fn mutation_gate(
    ctx: &LsmContext,
    retval_idx: usize,
    hook: u32,
    dentries: &[usize; 2],
) -> Result<i32, i32> {
    let retval: i32 = ctx.arg(retval_idx);
    if retval != 0 {
        // propagate denial (see note in file_open)
        return Ok(-EPERM);
    }
    let Some((cgid, policy)) = session_policy() else {
        return Ok(0);
    };
    let mut i = 0;
    while i < 2 {
        let idx = dentries[i];
        if idx == usize::MAX {
            break;
        }
        let d: *const dentry = ctx.arg(idx);
        // Directory entries may only be created/removed within a writable
        // parent. This also protects the workspace root from rename/removal.
        if d.is_null()
            || !dentry_allows(&policy, cgid, d, PATH_W)
            || !dentry_allows(&policy, cgid, (*d).d_parent, PATH_W)
        {
            audit(hook, cgid, b"");
            return Err(-EPERM);
        }
        i += 1;
    }
    Ok(0)
}

const NONE: usize = usize::MAX;

#[lsm(hook = "inode_create")]
pub fn inode_create(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 3, HOOK_INODE_CREATE, &[1, NONE]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "inode_mknod")]
pub fn inode_mknod(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 4, HOOK_INODE_MKNOD, &[1, NONE]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "inode_mkdir")]
pub fn inode_mkdir(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 3, HOOK_INODE_MKDIR, &[1, NONE]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "inode_symlink")]
pub fn inode_symlink(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 3, HOOK_INODE_SYMLINK, &[1, NONE]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "inode_unlink")]
pub fn inode_unlink(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 2, HOOK_INODE_UNLINK, &[1, NONE]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "inode_rmdir")]
pub fn inode_rmdir(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 2, HOOK_INODE_RMDIR, &[1, NONE]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "inode_rename")]
pub fn inode_rename(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 4, HOOK_INODE_RENAME, &[1, 3]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "inode_link")]
pub fn inode_link(ctx: LsmContext) -> i32 {
    // 6.8 signature: (old_dentry, dir, new_dentry)
    match unsafe { mutation_gate(&ctx, 3, HOOK_INODE_LINK, &[0, 2]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

/// Explicit chmod/chown, truncation and timestamp updates require a writable
/// ancestor. Automatic read-atime updates do not call this LSM hook.
#[lsm(hook = "inode_setattr")]
pub fn inode_setattr(ctx: LsmContext) -> i32 {
    match unsafe { try_inode_setattr(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_inode_setattr(ctx: LsmContext) -> Result<i32, i32> {
    // build.rs selects the ABI from the target kernel's BTF.
    #[cfg(cage_setattr_idmap)]
    {
        metadata_gate(&ctx, 3, 1, HOOK_INODE_SETATTR)
    }
    #[cfg(not(cage_setattr_idmap))]
    {
        metadata_gate(&ctx, 2, 0, HOOK_INODE_SETATTR)
    }
}

#[inline(always)]
unsafe fn metadata_gate(
    ctx: &LsmContext,
    retval_idx: usize,
    dentry_idx: usize,
    hook: u32,
) -> Result<i32, i32> {
    let retval: i32 = ctx.arg(retval_idx);
    if retval != 0 {
        return Ok(-EPERM);
    }
    let Some((cgid, policy)) = session_policy() else {
        return Ok(0);
    };
    let d: *const dentry = ctx.arg(dentry_idx);
    if dentry_allows(&policy, cgid, d, PATH_W) {
        Ok(0)
    } else {
        audit(hook, cgid, b"");
        Err(-EPERM)
    }
}

#[lsm(hook = "inode_setxattr")]
pub fn inode_setxattr(ctx: LsmContext) -> i32 {
    match unsafe { metadata_gate(&ctx, 6, 1, HOOK_INODE_SETXATTR) } {
        Ok(ret) | Err(ret) => ret,
    }
}
#[lsm(hook = "inode_removexattr")]
pub fn inode_removexattr(ctx: LsmContext) -> i32 {
    match unsafe { metadata_gate(&ctx, 3, 1, HOOK_INODE_REMOVEXATTR) } {
        Ok(ret) | Err(ret) => ret,
    }
}
#[lsm(hook = "inode_set_acl")]
pub fn inode_set_acl(ctx: LsmContext) -> i32 {
    match unsafe { metadata_gate(&ctx, 4, 1, HOOK_INODE_SET_ACL) } {
        Ok(ret) | Err(ret) => ret,
    }
}
#[lsm(hook = "inode_remove_acl")]
pub fn inode_remove_acl(ctx: LsmContext) -> i32 {
    match unsafe { metadata_gate(&ctx, 3, 1, HOOK_INODE_REMOVE_ACL) } {
        Ok(ret) | Err(ret) => ret,
    }
}

#[lsm(hook = "path_mknod")]
pub fn path_mknod(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 4, HOOK_PATH_MKNOD, &[1, NONE]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "path_mkdir")]
pub fn path_mkdir(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 3, HOOK_PATH_MKDIR, &[1, NONE]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "path_truncate")]
pub fn path_truncate(ctx: LsmContext) -> i32 {
    match unsafe { try_path_truncate(ctx) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

unsafe fn try_path_truncate(ctx: LsmContext) -> Result<i32, i32> {
    let retval: i32 = ctx.arg(1);
    if retval != 0 {
        return Ok(-EPERM);
    }
    let Some((cgid, policy)) = session_policy() else {
        return Ok(0);
    };
    let p: *const path = ctx.arg(0);
    if p.is_null() {
        return Err(-EPERM);
    }
    if dentry_allows(&policy, cgid, (*p).dentry, PATH_W) {
        Ok(0)
    } else {
        audit(HOOK_PATH_TRUNCATE, cgid, b"");
        Err(-EPERM)
    }
}

#[lsm(hook = "path_symlink")]
pub fn path_symlink(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 3, HOOK_PATH_SYMLINK, &[1, NONE]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "path_unlink")]
pub fn path_unlink(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 2, HOOK_PATH_UNLINK, &[1, NONE]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "path_rmdir")]
pub fn path_rmdir(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 2, HOOK_PATH_RMDIR, &[1, NONE]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "path_rename")]
pub fn path_rename(ctx: LsmContext) -> i32 {
    // 6.8 signature: (old_dir, old_dentry, new_dir, new_dentry, flags);
    // the return value is arg 5. Reading arg 4 (the renameat2 flags) as
    // the retval denied RENAME_NOREPLACE for EVERY process on the host
    // (mv/uv lock persists got EPERM outside any session, with no audit
    // line) — the flags arg was added to this hook in 6.1.
    match unsafe { mutation_gate(&ctx, 5, HOOK_PATH_RENAME, &[1, 3]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

#[lsm(hook = "path_link")]
pub fn path_link(ctx: LsmContext) -> i32 {
    match unsafe { mutation_gate(&ctx, 3, HOOK_PATH_LINK, &[0, 2]) } {
        Ok(ret) => ret,
        Err(ret) => ret,
    }
}

// ------------------------------------------------- tracepoints (pid index)

/// Maintain PID_CAGE on fork: children of caged tasks are caged; children
/// of uncaged tasks are removed (pid reuse hygiene).
#[tracepoint(name = "sched_process_fork", category = "sched")]
pub fn sched_process_fork(ctx: TracePointContext) -> u32 {
    match unsafe { try_sched_process_fork(ctx) } {
        Ok(ret) => ret,
        Err(_) => 0,
    }
}

unsafe fn try_sched_process_fork(ctx: TracePointContext) -> Result<u32, i32> {
    let child_pid: u32 = ctx.read_at(core::mem::offset_of!(trace::ForkEvent, child_pid))?;
    let cgid = current_cgid();
    match SESSIONS.get(&cgid) {
        Some(p) if p.flags & FLAG_ACTIVE != 0 => {
            let _ = PID_CAGE.insert(&child_pid, &cgid, 0);
        }
        _ => {
            let _ = PID_CAGE.remove(&child_pid);
        }
    }
    Ok(0)
}

/// Drop PID_CAGE entries on process exit.
#[tracepoint(name = "sched_process_exit", category = "sched")]
pub fn sched_process_exit(ctx: TracePointContext) -> u32 {
    match unsafe { try_sched_process_exit(ctx) } {
        Ok(ret) => ret,
        Err(_) => 0,
    }
}

unsafe fn try_sched_process_exit(ctx: TracePointContext) -> Result<u32, i32> {
    let pid: u32 = ctx.read_at(core::mem::offset_of!(trace::ExitEvent, pid))?;
    let _ = PID_CAGE.remove(&pid);
    Ok(0)
}

/// Register a listener once the kernel has assigned its ephemeral port.
/// Close events remove grants even when a kernel worker performs the close.
#[tracepoint(name = "inet_sock_set_state", category = "sock")]
pub fn inet_sock_set_state(ctx: TracePointContext) -> u32 {
    let _ = unsafe { track_loopback_listener(ctx) };
    0
}

unsafe fn track_loopback_listener(ctx: TracePointContext) -> Result<(), i32> {
    use core::mem::offset_of;
    use trace::InetStateEvent as Event;
    let socket: u64 = ctx.read_at(offset_of!(Event, socket))?;
    let state: i32 = ctx.read_at(offset_of!(Event, new_state))?;
    if state == 7 {
        // TCP_CLOSE
        if let Some(key) = LISTENER_SOCKETS.get(&socket) {
            let key = *key;
            // Conservative for SO_REUSEPORT: closing any same-endpoint listener
            // revokes the grant. Never leave a stale grant to a later host socket.
            let _ = LOOPBACK_LISTENERS.remove(&key);
            let _ = LISTENER_SOCKETS.remove(&socket);
        }
        return Ok(());
    }
    if state != 10 {
        return Ok(());
    } // TCP_LISTEN
    let Some((cgid, policy)) = session_policy() else {
        return Ok(());
    };
    if policy.flags & FLAG_CONNECT_LOOPBACK == 0 {
        return Ok(());
    }
    let protocol: u16 = ctx.read_at(offset_of!(Event, protocol))?;
    if protocol != 6 {
        return Ok(());
    } // TCP only
    let family: u16 = ctx.read_at(offset_of!(Event, family))?;
    let addr = match family {
        AF_INET => {
            let raw: [u8; 4] = ctx.read_at(offset_of!(Event, source_v4))?;
            v4_mapped(u32::from_be_bytes(raw))
        }
        AF_INET6 => ctx.read_at(offset_of!(Event, source_v6))?,
        _ => return Ok(()),
    };
    if !is_loopback(addr) {
        return Ok(());
    }
    let port: u16 = ctx.read_at(offset_of!(Event, source_port))?;
    let key = LoopbackKey {
        cgid,
        addr,
        port,
        family,
        _pad: 0,
    };
    if LISTENER_SOCKETS.insert(&socket, &key, 0).is_ok() {
        if LOOPBACK_LISTENERS.insert(&key, &1, 0).is_err() {
            let _ = LISTENER_SOCKETS.remove(&socket);
        }
    }
    Ok(())
}

// ------------------------------------------------------------------- misc

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[unsafe(link_section = "license")]
#[unsafe(no_mangle)]
static LICENSE: [u8; 13] = *b"Dual MIT/GPL\0";
