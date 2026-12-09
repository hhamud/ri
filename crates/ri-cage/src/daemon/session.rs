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
    for var in ["BASH_ENV", "ENV", "SSH_CLIENT", "SSH_CONNECTION"] {
        cmd.env_remove(var);
    }
    cmd.arg("--norc")
        .arg("--noprofile")
        .arg("-c")
        .arg(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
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

    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let child = cmd.spawn().context("spawn session command")?;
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
            let written_len = out.len();
            assert!(written_len <= 12);
        }
    }
}
