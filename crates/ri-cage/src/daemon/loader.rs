//! Load, attach, and pin the ri-cage eBPF programs and maps.

use anyhow::{Context as _, Result};
use aya::programs::links::{FdLink, PinnedLink};
use aya::programs::lsm::LsmLink;
use aya::programs::trace_point::TracePointLink;
use aya::programs::{Lsm, TracePoint};
use aya::Ebpf;

use super::maps::{InodeKey, NetKey, NetRule, SessionPolicy};

pub const BPF_FS: &str = "/sys/fs/bpf";
pub const LINK_DIR: &str = "/sys/fs/bpf/ri-cage/links";

const LSM_HOOKS: &[&str] = &[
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
    // mutation gates (create/delete/rename/setattr families)
    "inode_create",
    "inode_mknod",
    "inode_mkdir",
    "inode_symlink",
    "inode_unlink",
    "inode_rmdir",
    "inode_rename",
    "inode_link",
    "inode_setattr",
    "inode_setxattr",
    "inode_removexattr",
    "inode_set_acl",
    "inode_remove_acl",
    "path_mknod",
    "path_mkdir",
    "path_truncate",
    "path_symlink",
    "path_unlink",
    "path_rmdir",
    "path_rename",
    "path_link",
];

const TRACEPOINTS: &[(&str, &str)] = &[
    ("sched", "sched_process_fork"),
    ("sched", "sched_process_exit"),
    ("sock", "inet_sock_set_state"),
];

pub struct Loaded {
    pub ebpf: Ebpf,
    pub sessions: aya::maps::HashMap<aya::maps::MapData, u64, SessionPolicy>,
    pub paths: aya::maps::HashMap<aya::maps::MapData, InodeKey, u8>,
    pub nets: aya::maps::HashMap<aya::maps::MapData, NetKey, NetRule>,
    pub pid_cage: aya::maps::HashMap<aya::maps::MapData, u32, u64>,
    /// Taken by `Daemon::init` and moved to the audit consumer thread.
    pub audit: Option<aya::maps::ring_buf::RingBuf<aya::maps::MapData>>,
}

/// Load mode for program links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    /// Reopen pinned links when they exist; attach + pin otherwise
    /// (daemon restart keeps the existing enforcement alive).
    Reopen,
    /// Always attach fresh programs and swap the pinned links
    /// (`ripd reload`): old attachments are detached only after the new
    /// ones are live, so enforcement never has a gap.
    Replace,
}

pub fn load() -> Result<Loaded> {
    load_with(LinkMode::Reopen)
}

pub fn load_with(mode: LinkMode) -> Result<Loaded> {
    verify_tracepoint_layouts()?;
    let btf = aya::Btf::from_sys_fs().context("BTF from sysfs (is CONFIG_DEBUG_INFO_BTF on?)")?;
    let mut ebpf = Ebpf::load(aya::include_bytes_aligned!(concat!(
        env!("OUT_DIR"),
        "/ri-cage-ebpf"
    )))
    .context("loading embedded eBPF object")?;

    // Attach-or-reopen semantics: on first start we attach and pin links;
    // on restart we reopen the pinned links (enforcement continues via the
    // existing attachments). A failed attach with no pinned link to reopen
    // is a hard error — a silently unenforced cage is worse than no cage.
    let _ = std::fs::create_dir_all(LINK_DIR);
    for hook in LSM_HOOKS {
        let pin = format!("{LINK_DIR}/{hook}");
        let prog: &mut Lsm = ebpf
            .program_mut(hook)
            .with_context(|| format!("LSM program {hook}"))?
            .try_into()
            .with_context(|| format!("LSM program {hook} type"))?;
        prog.load(hook, &btf).with_context(|| {
            format!("loading LSM hook {hook} (is `bpf` in /sys/kernel/security/lsm?)")
        })?;
        match mode {
            LinkMode::Reopen => {
                if let Ok(link) = PinnedLink::from_pin(pin.clone()) {
                    tracing::info!(hook, "reopened pinned LSM link");
                    drop(link);
                    continue;
                }
                attach_lsm(prog, hook, &pin)?;
            }
            LinkMode::Replace => {
                // Keep the old pinned link alive (fd held) until the new
                // attachment is pinned — enforcement never lapses.
                let old = PinnedLink::from_pin(pin.clone()).ok();
                attach_lsm(prog, hook, &pin)?;
                drop(old); // now redundant: detaches the old attachment
            }
        }
    }

    for (category, name) in TRACEPOINTS {
        let pin = format!("{LINK_DIR}/tp_{name}");
        let prog: &mut TracePoint = ebpf
            .program_mut(*name)
            .with_context(|| format!("tracepoint program {name}"))?
            .try_into()?;
        prog.load()?;
        match mode {
            LinkMode::Reopen => {
                if let Ok(link) = PinnedLink::from_pin(pin.clone()) {
                    tracing::info!(name, "reopened pinned tracepoint link");
                    drop(link);
                    continue;
                }
                attach_tracepoint(prog, category, name, &pin)?;
            }
            LinkMode::Replace => {
                let old = PinnedLink::from_pin(pin.clone()).ok();
                attach_tracepoint(prog, category, name, &pin)?;
                drop(old);
            }
        }
    }

    let sessions = ebpf
        .take_map("SESSIONS")
        .context("SESSIONS map")?
        .try_into()
        .context("SESSIONS map type")?;
    let paths = ebpf
        .take_map("PATHS")
        .context("PATHS map")?
        .try_into()
        .context("PATHS map type")?;
    let nets = ebpf
        .take_map("NETS")
        .context("NETS map")?
        .try_into()
        .context("NETS map type")?;
    let pid_cage = ebpf
        .take_map("PID_CAGE")
        .context("PID_CAGE map")?
        .try_into()
        .context("PID_CAGE map type")?;
    let audit: aya::maps::ring_buf::RingBuf<aya::maps::MapData> = ebpf
        .take_map("AUDIT")
        .context("AUDIT map")?
        .try_into()
        .context("AUDIT map type")?;

    Ok(Loaded {
        ebpf,
        sessions,
        paths,
        nets,
        pid_cage,
        audit: Some(audit),
    })
}

/// Attach an LSM program and pin its link, replacing any existing pin.
fn attach_lsm(prog: &mut Lsm, hook: &str, pin: &str) -> Result<()> {
    let link_id = prog
        .attach()
        .with_context(|| format!("attaching LSM hook {hook} (kernel cmdline needs lsm=...,bpf)"))?;
    let owned: LsmLink = prog
        .take_link(link_id)
        .with_context(|| format!("take LSM link {hook}"))?;
    let fd_link: FdLink = owned.into();
    pin_link(fd_link, pin)
}

/// Attach a tracepoint program and pin its link, replacing any existing pin.
fn attach_tracepoint(prog: &mut TracePoint, category: &str, name: &str, pin: &str) -> Result<()> {
    let link_id = prog
        .attach(category, name)
        .with_context(|| format!("attaching tracepoint {name}"))?;
    let owned: TracePointLink = prog
        .take_link(link_id)
        .with_context(|| format!("take tracepoint link {name}"))?;
    let fd_link: FdLink = owned
        .try_into()
        .with_context(|| format!("convert tracepoint link {name}"))?;
    pin_link(fd_link, pin)
}

/// Pin a link at `pin`, replacing an existing pin file first (aya 0.14 has
/// no BPF_F_REPLACE; the old attachment stays alive via its fd until the
/// old holder drops it, so removing the name is safe).
fn pin_link(fd_link: FdLink, pin: &str) -> Result<()> {
    if std::path::Path::new(pin).exists() {
        let _ = std::fs::remove_file(pin);
    }
    fd_link
        .pin(pin)
        .with_context(|| format!("pin link {pin}"))
        .map(|_| ())
}

/// Best-effort teardown: unpin links so a later `ripd` start can re-attach.
/// Programs attached by *other* live daemons are left untouched.
pub fn unload(loaded: &mut Loaded) {
    let _ = std::fs::remove_dir_all(LINK_DIR);
    let _ = loaded.ebpf;
}

/// Raw tracepoints are not CO-RE-relocated. Refuse incompatible kernels before
/// loading/attaching anything, rather than silently tracking command bytes as PIDs.
fn verify_tracepoint_layouts() -> Result<()> {
    for (category, name, fields) in [
        ("sched", "sched_process_fork", &[("child_pid", 44, 4)][..]),
        ("sched", "sched_process_exit", &[("pid", 24, 4)][..]),
        (
            "sock",
            "inet_sock_set_state",
            &[
                ("skaddr", 8, 8),
                ("newstate", 20, 4),
                ("sport", 24, 2),
                ("family", 28, 2),
                ("protocol", 30, 2),
                ("saddr[4]", 32, 4),
                ("saddr_v6[16]", 40, 16),
            ][..],
        ),
    ] {
        let suffix = format!("events/{category}/{name}/format");
        let format = std::fs::read_to_string(format!("/sys/kernel/tracing/{suffix}"))
            .or_else(|_| std::fs::read_to_string(format!("/sys/kernel/debug/tracing/{suffix}")))
            .with_context(|| format!("read tracepoint layout {category}/{name}"))?;
        check_tracepoint_fields(&format, fields)
            .with_context(|| format!("unsupported tracepoint layout {category}/{name}"))?;
    }
    Ok(())
}

fn check_tracepoint_fields(format: &str, fields: &[(&str, usize, usize)]) -> Result<()> {
    for &(name, expected_offset, expected_size) in fields {
        let line = format
            .lines()
            .find(|line| {
                line.split(';')
                    .next()
                    .and_then(|field| field.split_whitespace().last())
                    == Some(name)
            })
            .with_context(|| format!("missing field {name}"))?;
        let number = |key: &str| {
            line.split(';')
                .find_map(|part| part.trim().strip_prefix(key))
                .and_then(|value| value.trim().parse::<usize>().ok())
        };
        anyhow::ensure!(
            number("offset:") == Some(expected_offset) && number("size:") == Some(expected_size),
            "field {name}: expected offset {expected_offset}, size {expected_size}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod trace_layout_tests {
    use super::*;
    #[test]
    fn rejects_missing_or_shifted_kernel_fields() {
        let fixture = "field:pid_t child_pid; offset:44; size:4; signed:1;";
        assert!(check_tracepoint_fields(fixture, &[("child_pid", 44, 4)]).is_ok());
        assert!(check_tracepoint_fields(fixture, &[("child_pid", 36, 4)]).is_err());
        assert!(check_tracepoint_fields(fixture, &[("pid", 24, 4)]).is_err());
        assert!(check_tracepoint_fields(fixture, &[("child_pid", 44, 8)]).is_err());
    }
}
