//! Per-session persistent `ri-cage-worker` pool inside `ripd` (Linux eBPF).
//!
//! Delegates pipe multiplexing, single-flight spawning, bounded capacity, and
//! idle TTL eviction to [`crate::worker_client::WorkerPool`] while launching
//! workers inside each session's Linux cgroup.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use ri_cage_abi::worker::{WorkerRequest, WorkerResponse};

use super::session::{spawn_worker_process, Session};
use super::Daemon;
use crate::worker_client::{SpawnedWorkerIo, WorkerPool as SharedWorkerPool};

#[derive(Default)]
pub struct WorkerPool {
    inner: SharedWorkerPool,
}

impl WorkerPool {
    pub fn invalidate(&self, session_id: &str) {
        self.inner
            .invalidate_prefix_sync(&format!("{session_id}\0"));
    }

    pub fn mark_session_dirty(&self, session_id: &str) {
        self.inner.mark_prefix_dirty(&format!("{session_id}\0"));
    }

    pub async fn call(
        &self,
        daemon: &Daemon,
        session: &Session,
        worker_bin: &str,
        cwd: &str,
        req: WorkerRequest,
        timeout: Duration,
    ) -> Result<WorkerResponse> {
        let orig_id = req.id;
        let key = format!("{}\0{cwd}\0{worker_bin}", session.id);
        let workspace = PathBuf::from(cwd);

        let frame = self
            .inner
            .call_with(key, workspace, req.op, timeout, None, || async {
                let mut child = spawn_worker_process(daemon, session, worker_bin, cwd)?;
                let stdin = child.stdin.take().context("worker stdin missing")?;
                let stdout = child.stdout.take().context("worker stdout missing")?;
                let stderr = child.stderr.take();
                Ok(SpawnedWorkerIo {
                    stdin,
                    stdout,
                    stderr,
                    guard: Box::new(child),
                })
            })
            .await?;

        let mut resp = frame.to_owned_response().map_err(|e| anyhow!(e))?;
        resp.id = orig_id;
        Ok(resp)
    }
}
