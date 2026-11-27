//! Ring buffer consumer: decodes denial events and appends per-session
//! JSONL audit logs.

use std::path::PathBuf;
use std::sync::Mutex;

use crate::daemon::maps::AuditEvent;
use crate::protocol::SessionStatus;

const HOOK_NAMES: &[&str] = &[
    "", // 0 unused
    "file_open",
    "bprm_check_security",
    "socket_connect",
    "socket_bind",
    "socket_create",
    "ptrace_access_check",
    "task_kill",
    "sb_mount",
    "bpf",
    "userns_create",
    "inode_create",
    "inode_mknod",
    "inode_mkdir",
    "inode_symlink",
    "inode_unlink",
    "inode_rmdir",
    "inode_rename",
    "inode_link",
    "inode_setattr",
    "path_mknod",
    "path_mkdir",
    "path_truncate",
    "path_symlink",
    "path_unlink",
    "path_rmdir",
    "path_rename",
    "path_link",
    "inode_setxattr",
    "inode_removexattr",
    "inode_set_acl",
    "inode_remove_acl",
];

pub fn hook_name(id: u32) -> &'static str {
    HOOK_NAMES.get(id as usize).copied().unwrap_or("unknown")
}

/// Consume audit events forever (spawn on a dedicated thread).
pub fn run(
    rb: Mutex<aya::maps::ring_buf::RingBuf<aya::maps::MapData>>,
    audit_dir: PathBuf,
    session_lookup: impl Fn(u64) -> Option<String> + Send + 'static,
) {
    std::thread::Builder::new()
        .name("ri-cage-audit".into())
        .spawn(move || {
            loop {
                // Entire consume-and-log step inside catch_unwind: a
                // poisoned ringbuf layout must not kill the consumer thread
                // (otherwise audit events silently stop being logged).
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut rb = rb.lock().expect("audit ringbuf lock");
                    let Some(item) = rb.next() else {
                        return false;
                    };
                    if item.len() < std::mem::size_of::<AuditEvent>() {
                        return true;
                    }
                    // SAFETY: the eBPF side emits exactly
                    // size_of::<AuditEvent>() bytes per event (asserted at
                    // compile time in both crates).
                    let ev: AuditEvent = unsafe { std::ptr::read_unaligned(item.as_ptr().cast()) };
                    let path = String::from_utf8_lossy(
                        &ev.path[..(ev.path_len as usize).min(ev.path.len())],
                    )
                    .to_string();
                    #[derive(serde::Serialize)]
                    struct EventAudit<'a> {
                        ts: String,
                        hook: &'static str,
                        hook_id: u32,
                        cgroup_id: u64,
                        session_id: Option<String>,
                        pid: u32,
                        denied: bool,
                        path: &'a str,
                    }
                    let record = EventAudit {
                        ts: chrono::Utc::now().to_rfc3339(),
                        hook: hook_name(ev.hook),
                        hook_id: ev.hook,
                        cgroup_id: ev.cgroup_id,
                        session_id: session_lookup(ev.cgroup_id),
                        pid: ev.pid,
                        denied: ev.denied != 0,
                        path: &path,
                    };
                    let record = serde_json::to_string(&record).unwrap_or_default();
                    let file = audit_dir.join(format!("{}.jsonl", ev.cgroup_id));
                    if let Ok(mut f) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&file)
                    {
                        use std::io::Write as _;
                        let _ = f.write_all(format!("{record}\n").as_bytes());
                    }
                    true
                }));
                match outcome {
                    Ok(true) => {}
                    Ok(false) => {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    Err(_) => {
                        tracing::error!("audit consumer recovered from a panic");
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
            }
        })
        .expect("spawn audit thread");
}

/// Map a cgroup id to a session id for audit records.
pub fn cgroup_to_session(sessions: &[SessionStatus], cgid: u64) -> Option<String> {
    sessions
        .iter()
        .find(|s| s.cgroup_id == cgid)
        .map(|s| s.session_id.clone())
}
