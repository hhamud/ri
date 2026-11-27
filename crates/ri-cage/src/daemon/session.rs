//! Session model: policy + cgroup + process spawning.

use anyhow::{Context as _, Result};

use super::Daemon;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::process::Command;

use crate::policy::compile::PathRuleUpdate;
use crate::policy::schema::SessionPolicyDoc;

#[derive(Clone)]
pub struct Session {
    pub id: String,
    pub uid: u32,
    pub gid: u32,
    pub cgroup_path: PathBuf,
    pub cgroup_id: u64,
    pub policy: SessionPolicyDoc,
    pub default_timeout_secs: u64,
    /// Compiled path rules, kept so LPM entries can be removed exactly.
    pub path_rules: Vec<PathRuleUpdate>,
}

#[derive(Debug)]
pub struct SpawnResult {
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub killed: bool,
}

/// Drop all capabilities (used when the session uid is root, so the caged
/// shell cannot rely on root caps). Mirrors docker's `--cap-drop ALL`.
fn drop_all_caps() {
    #[repr(C)]
    struct CapUserHeader {
        version: u32,
        pid: i32,
    }
    #[repr(C)]
    struct CapUserData {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }
    const LINUX_CAPABILITY_VERSION_3: u32 = 0x2008_0522;
    unsafe {
        let mut hdr = CapUserHeader {
            version: LINUX_CAPABILITY_VERSION_3,
            pid: 0,
        };
        let data: [CapUserData; 2] = std::mem::zeroed();
        libc::syscall(
            libc::SYS_capset,
            &mut hdr as *mut CapUserHeader,
            data.as_ptr(),
        );
        for cap in 0..64i32 {
            libc::prctl(libc::PR_CAPBSET_DROP, cap, 0, 0, 0);
        }
    }
}

/// Write `value` as decimal into a fixed buffer (async-signal-safe, no
/// allocation — usable inside pre_exec).
fn write_decimal(mut v: u32, buf: &mut [u8; 12]) -> &[u8] {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    &buf[i..]
}

#[cfg(target_os = "linux")]
fn prepare_private_mount_namespace(required: bool) -> std::io::Result<()> {
    if !required {
        return Ok(());
    }
    // Keep the host mount tree private before any future workspace bind
    // mounts are added. Failure is returned from pre_exec so required
    // isolation fails closed.
    let unshare = unsafe { libc::unshare(libc::CLONE_NEWNS) };
    if unshare != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let private = unsafe {
        libc::mount(
            std::ptr::null(),
            b"/\0".as_ptr().cast(),
            std::ptr::null(),
            libc::MS_REC | libc::MS_PRIVATE,
            std::ptr::null(),
        )
    };
    if private != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn prepare_private_mount_namespace(required: bool) -> std::io::Result<()> {
    if required {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Linux mount namespaces are unavailable on this platform",
        ))
    } else {
        Ok(())
    }
}

/// Spawn `command` inside the session cgroup as the session uid/gid, with
/// no_new_privs and (for root sessions) a cleared capability set.
pub async fn spawn(
    daemon: &Daemon,
    session: &Session,
    command: &str,
    timeout_secs: u64,
    cwd: Option<&str>,
) -> Result<SpawnResult> {
    let cgroup_procs = {
        let mut c = [0u8; 4096];
        let s = format!("{}/cgroup.procs", session.cgroup_path.display());
        let bytes = s.as_bytes();
        let n = bytes.len().min(c.len() - 1);
        c[..n].copy_from_slice(&bytes[..n]);
        c[n] = 0;
        c
    };
    let uid = session.uid;
    let gid = session.gid;
    let namespaces_required = std::env::var("RI_CAGE_REQUIRE_NAMESPACES")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    let mut cmd = Command::new("bash");
    // Non-login, non-interactive: a login shell would read ~/.bash_profile
    // (denied by cage policy) and pollute stderr with EPERM noise.
    // BASH_ENV has the same problem (bash sources it for non-interactive
    // shells; on the gateway root's BASH_ENV points at /root/.bashrc,
    // which the cage denies) — and daemon env must not leak into sessions
    // anyway.
    // Session processes must not inherit host shell state:
    // - BASH_ENV/ENV would make every bash source a startup file (on the
    //   gateway: /root/.bashrc, cage-denied -> EPERM noise on every cell).
    // - SSH_CLIENT/SSH_CONNECTION trigger Ubuntu bash's SSH_SOURCE_BASHRC
    //   patch (non-interactive shells source ~/.bashrc), same problem.
    // - These vars also leak host/session identity; sessions get their
    //   environment from the command prefix instead.
    for var in ["BASH_ENV", "ENV", "SSH_CLIENT", "SSH_CONNECTION"] {
        cmd.env_remove(var);
    }
    // --norc/--noprofile: the daemon's own wrapper shell must read no
    // startup files either (defense in depth; the strips above cover
    // user-run shells too).
    cmd.arg("--norc")
        .arg("--noprofile")
        .arg("-c")
        .arg(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // SAFETY: pre_exec closure only performs async-signal-safe operations.
    unsafe {
        cmd.pre_exec(move || {
            prepare_private_mount_namespace(namespaces_required)?;
            // 1. Migrate this process into the session cgroup (as root,
            //    before dropping privileges).
            let fd = libc::open(
                cgroup_procs.as_ptr().cast(),
                libc::O_WRONLY | libc::O_CLOEXEC,
            );
            if fd >= 0 {
                let pid = libc::getpid() as u32;
                let mut buf = [0u8; 12];
                let dec = write_decimal(pid, &mut buf);
                let _ = libc::write(fd, dec.as_ptr().cast(), dec.len());
                libc::close(fd);
            }
            // A tool's kill(0, sig)/job control must stay in its own process
            // group, never the daemon's group or another session's commands.
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // 2. No privilege gain from setuid binaries.
            libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
            // 3. Root sessions must not keep capabilities.
            if libc::geteuid() == 0 {
                drop_all_caps();
            }
            // 4. Drop to the session uid/gid.
            libc::setgid(gid);
            libc::setuid(uid);
            Ok(())
        });
    }

    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let child = cmd.spawn().context("spawn session command")?;
    // Track the root pid in PID_CAGE so in-session kill/ptrace work.
    if let Some(pid) = child.id() {
        daemon.with_pid_cage(pid, session.cgroup_id);
    }

    let child_pid = child.id();

    let output = match tokio::time::timeout(
        std::time::Duration::from_secs(timeout_secs.saturating_add(2)),
        child.wait_with_output(),
    )
    .await
    {
        Ok(res) => res.context("wait session command")?,
        Err(_) => {
            // `child` was moved into wait_with_output; the cgroup kill
            // below reaps the whole session process tree.
            crate::daemon::cgroup::kill_cgroup(&session.cgroup_path)?;
            return Ok(SpawnResult {
                pid: child_pid,
                exit_code: None,
                stdout: String::new(),
                stderr: format!(
                    "[ri-cage] execution timed out after {timeout_secs}s; session cgroup killed"
                ),
                killed: true,
            });
        }
    };

    Ok(SpawnResult {
        pid: child_pid,
        exit_code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        killed: false,
    })
}

/// Spawn a persistent `ri-cage-worker` process inside the session's cgroup as
/// the session uid/gid, with `no_new_privs` and cleared capabilities, keeping
/// stdin/stdout piped for multiplexed NDJSON RPC.
pub fn spawn_worker_process(
    daemon: &Daemon,
    session: &Session,
    worker_bin: &str,
    cwd: &str,
) -> Result<tokio::process::Child> {
    let cgroup_procs = {
        let mut c = [0u8; 4096];
        let s = format!("{}/cgroup.procs", session.cgroup_path.display());
        let bytes = s.as_bytes();
        let n = bytes.len().min(c.len() - 1);
        c[..n].copy_from_slice(&bytes[..n]);
        c[n] = 0;
        c
    };
    let uid = session.uid;
    let gid = session.gid;
    let namespaces_required = std::env::var("RI_CAGE_REQUIRE_NAMESPACES")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    let mut cmd = Command::new(worker_bin);
    for var in ["BASH_ENV", "ENV", "SSH_CLIENT", "SSH_CONNECTION"] {
        cmd.env_remove(var);
    }
    cmd.arg("--workspace")
        .arg(cwd)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    // SAFETY: pre_exec closure only performs async-signal-safe operations.
    unsafe {
        cmd.pre_exec(move || {
            prepare_private_mount_namespace(namespaces_required)?;
            let fd = libc::open(
                cgroup_procs.as_ptr().cast(),
                libc::O_WRONLY | libc::O_CLOEXEC,
            );
            if fd >= 0 {
                let pid = libc::getpid() as u32;
                let mut buf = [0u8; 12];
                let dec = write_decimal(pid, &mut buf);
                let _ = libc::write(fd, dec.as_ptr().cast(), dec.len());
                libc::close(fd);
            }
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
            if libc::geteuid() == 0 {
                drop_all_caps();
            }
            libc::setgid(gid);
            libc::setuid(uid);
            Ok(())
        });
    }

    let child = cmd
        .spawn()
        .with_context(|| format!("spawn caged worker {worker_bin} in {cwd}"))?;
    if let Some(pid) = child.id() {
        daemon.with_pid_cage(pid, session.cgroup_id);
    }
    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::write_decimal;

    #[test]
    fn decimal_writer() {
        let cases: [(u32, &str); 6] = [
            (0, "0"),
            (7, "7"),
            (42, "42"),
            (1000, "1000"),
            (65535, "65535"),
            (4_294_967_295, "4294967295"),
        ];
        for (v, want) in cases {
            let mut buf = [0u8; 12];
            let out = write_decimal(v, &mut buf);
            assert_eq!(out, want.as_bytes(), "v={v}");
            // Buffer is filled from the right; the prefix is untouched.
            let written_len = out.len();
            assert!(written_len <= 12);
        }
    }
}
