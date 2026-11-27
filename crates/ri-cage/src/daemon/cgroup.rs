//! cgroup v2 session management: subtree creation, controller enablement,
//! cgroup-id discovery (name_to_handle_at), resource limits, kill/remove.

use anyhow::{bail, Context as _, Result};
use std::fs;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use crate::policy::schema::Limits;

pub const CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// Session cgroup: /sys/fs/cgroup/ri.slice/ri.user.<uid>/ri.session.<id>.
pub fn session_cgroup_path(uid: u32, session_id: &str) -> PathBuf {
    Path::new(CGROUP_ROOT)
        .join("ri.slice")
        .join(format!("ri.user.{uid}"))
        .join(format!("ri.session.{session_id}"))
}

/// Create the session cgroup hierarchy, enabling controllers along the way.
pub fn create_session_cgroup(uid: u32, session_id: &str) -> Result<PathBuf> {
    let slice = Path::new(CGROUP_ROOT).join("ri.slice");
    let user = slice.join(format!("ri.user.{uid}"));
    let session = user.join(format!("ri.session.{session_id}"));

    fs::create_dir_all(&slice).context("create ri.slice")?;
    enable_subtree_controllers(Path::new(CGROUP_ROOT))?;
    enable_subtree_controllers(&slice)?;

    fs::create_dir_all(&user).context("create user cgroup")?;
    enable_subtree_controllers(&slice)?;

    fs::create_dir_all(&session).context("create session cgroup")?;
    enable_subtree_controllers(&user)?;
    Ok(session)
}

/// Write "+cpu +memory +pids" to the parent's cgroup.subtree_control.
/// Failures are tolerated when the parent is not owned by us (systemd),
/// but controllers must be checked by the caller via [`verify_controllers`].
fn enable_subtree_controllers(parent: &Path) -> Result<()> {
    let path = parent.join("cgroup.subtree_control");
    let current = fs::read_to_string(&path).unwrap_or_default();
    let mut want = String::new();
    for c in ["cpu", "memory", "pids"] {
        if !current.split_whitespace().any(|x| x == c) {
            want.push('+');
            want.push_str(c);
            want.push(' ');
        }
    }
    if want.is_empty() {
        return Ok(());
    }
    match fs::write(&path, want.trim()) {
        Ok(_) => Ok(()),
        Err(e) => {
            tracing::debug!("enable controllers on {}: {e}", parent.display());
            Ok(())
        }
    }
}

pub fn verify_controllers(session: &Path) -> Result<()> {
    let avail = fs::read_to_string(session.join("cgroup.controllers"))
        .context("read cgroup.controllers")?;
    for c in ["cpu", "memory", "pids"] {
        if !avail.split_whitespace().any(|x| x == c) {
            bail!("controller {c} not available in session cgroup (available: {avail})");
        }
    }
    Ok(())
}

pub fn apply_limits(session: &Path, limits: &Limits) -> Result<()> {
    if let Some(cpu) = &limits.cpu_max {
        fs::write(session.join("cpu.max"), cpu).context("write cpu.max")?;
    }
    if let Some(bytes) = limits.memory_max_bytes {
        fs::write(session.join("memory.max"), bytes.to_string()).context("write memory.max")?;
    }
    if let Some(pids) = limits.pids_max {
        fs::write(session.join("pids.max"), pids.to_string()).context("write pids.max")?;
    }
    Ok(())
}

/// The cgroup id reported by bpf_get_current_cgroup_id() is the kernfs node
/// id of the cgroup directory; userspace obtains it via name_to_handle_at
/// (the same trick bpftool/libbpf use): the file handle starts with the
/// 8-byte kernfs id.
pub fn cgroup_id(session: &Path) -> Result<u64> {
    let dir = fs::File::open(session).context("open cgroup dir")?;
    let fd = dir.as_raw_fd();
    let mut mount_id: libc::c_int = 0;
    let mut handle_bytes: u32 = 0;
    let empty = b"\0";

    // First call: learn the required handle size (expect EOVERFLOW).
    let rc = unsafe {
        libc::name_to_handle_at(
            fd,
            empty.as_ptr().cast(),
            (&mut handle_bytes as *mut u32).cast(),
            &mut mount_id,
            libc::AT_EMPTY_PATH,
        )
    };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EOVERFLOW) || handle_bytes == 0 {
            bail!(
                "name_to_handle_at (size probe) on {}: {err}",
                session.display()
            );
        }
    }
    if handle_bytes < 8 {
        bail!("cgroup file handle too small ({handle_bytes} bytes)");
    }

    // Second call: fetch the handle.
    let total = 8 + handle_bytes as usize;
    let mut buf = vec![0u8; total];
    let fh = buf.as_mut_ptr() as *mut libc::file_handle;
    unsafe { (*fh).handle_bytes = handle_bytes };
    let rc = unsafe {
        libc::name_to_handle_at(
            fd,
            empty.as_ptr().cast(),
            fh,
            &mut mount_id,
            libc::AT_EMPTY_PATH,
        )
    };
    if rc != 0 {
        bail!(
            "name_to_handle_at on {}: {}",
            session.display(),
            std::io::Error::last_os_error()
        );
    }
    let mut id = [0u8; 8];
    id.copy_from_slice(&buf[8..16]);
    Ok(u64::from_ne_bytes(id))
}

pub fn list_pids(session: &Path) -> Result<Vec<u32>> {
    let s = fs::read_to_string(session.join("cgroup.procs")).context("read cgroup.procs")?;
    Ok(s.split_whitespace()
        .filter_map(|p| p.parse::<u32>().ok())
        .collect())
}

/// Kill everything in the session cgroup (cgroup.kill, kernel >= 5.14).
pub fn kill_cgroup(session: &Path) -> Result<()> {
    let kill = session.join("cgroup.kill");
    if kill.exists() {
        fs::write(&kill, "1").context("kill session cgroup")?;
    } else {
        // Fallback: SIGKILL each process.
        for pid in list_pids(session)? {
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
    }
    // Wait for processes to drain.
    for _ in 0..50 {
        if list_pids(session).map(|p| p.is_empty()).unwrap_or(true) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    Ok(())
}

/// Remove the session cgroup after it is empty.
pub fn remove_cgroup(session: &Path) -> Result<()> {
    kill_cgroup(session)?;
    let _ = fs::remove_dir(session);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_cgroup_path_layout() {
        let p = session_cgroup_path(1001, "abc");
        assert_eq!(
            p,
            Path::new("/sys/fs/cgroup/ri.slice/ri.user.1001/ri.session.abc")
        );
        // Cross-user isolation is structural.
        let a = session_cgroup_path(1, "s");
        let b = session_cgroup_path(2, "s");
        assert_ne!(a, b);
    }
}
