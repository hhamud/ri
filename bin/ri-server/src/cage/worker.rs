//! Host-side helpers for locating and spawning persistent `ri-cage-worker`
//! processes backed by the shared `moka` [`WorkerPool`] in `ri-cage`.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

pub use ri_cage::worker_client::{SpawnedWorkerIo, WorkerPool};

/// Locate the `ri-cage-worker` binary across desktop bundle, dev `target/`,
/// `cargo test` (`target/debug/deps/`), explicit env override, and `PATH`.
pub fn resolve_worker_binary() -> Result<PathBuf> {
    if let Some(env_path) = std::env::var_os("RI_CAGE_WORKER_BIN") {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Ok(std::fs::canonicalize(&p).unwrap_or(p));
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("ri-cage-worker");
            if sibling.is_file() {
                return Ok(std::fs::canonicalize(&sibling).unwrap_or(sibling));
            }
            // Test binaries run from `target/<profile>/deps/`; check parent dir.
            if let Some(parent) = dir.parent() {
                let target_bin = parent.join("ri-cage-worker");
                if target_bin.is_file() {
                    return Ok(std::fs::canonicalize(&target_bin).unwrap_or(target_bin));
                }
            }
        }
    }

    if let Ok(found) = which::which("ri-cage-worker") {
        if found.is_file() {
            return Ok(std::fs::canonicalize(&found).unwrap_or(found));
        }
    }

    bail!(
        "ri-cage-worker binary not found (set RI_CAGE_WORKER_BIN or build with `cargo build -p ri-cage-worker`)"
    )
}

#[cfg(all(target_os = "macos", feature = "macos-sandbox"))]
pub fn from_macos_managed(mut managed: ri_cage::macos::ManagedWorkerProcess) -> SpawnedWorkerIo {
    let stdin = managed.stdin.take().expect("managed worker stdin");
    let stdout = managed.stdout.take().expect("managed worker stdout");
    let stderr = managed.stderr.take();
    SpawnedWorkerIo {
        stdin,
        stdout,
        stderr,
        guard: Box::new(managed),
    }
}

#[allow(dead_code)]
pub fn spawn_unrestricted_local_worker(
    worker_bin: &Path,
    workspace: &Path,
) -> Result<SpawnedWorkerIo> {
    use std::process::Stdio;
    let mut cmd = tokio::process::Command::new(worker_bin);
    cmd.arg("--workspace")
        .arg(workspace)
        .current_dir(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawn unrestricted worker {}", worker_bin.display()))?;
    let stdin = child.stdin.take().context("worker stdin missing")?;
    let stdout = child.stdout.take().context("worker stdout missing")?;
    let stderr = child.stderr.take();
    Ok(SpawnedWorkerIo {
        stdin,
        stdout,
        stderr,
        guard: Box::new(child),
    })
}
