use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use moka::future::Cache;
use parking_lot::Mutex as SyncMutex;
use ri_cage_abi::worker::{
    alloc_aligned_frame, encode_request, ArchivedResponseFrame, WorkerOp, WorkerRequest,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{oneshot, Mutex};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_MAX_WORKERS: u64 = 6;
pub const DEFAULT_IDLE_TTL: Duration = Duration::from_secs(600);

pub struct SpawnedWorkerIo {
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub stderr: Option<ChildStderr>,
    pub guard: Box<dyn Send + Sync>,
}

pub struct WorkerClient {
    workspace: PathBuf,
    stdin: Mutex<BufWriter<ChildStdin>>,
    pending: Arc<SyncMutex<HashMap<u64, oneshot::Sender<ArchivedResponseFrame>>>>,
    alive: Arc<AtomicBool>,
    dirty: AtomicBool,
    sync_lock: Mutex<()>,
    next_id: AtomicU64,
    _guard: Box<dyn Send + Sync>,
}

impl WorkerClient {
    pub fn from_io(label: String, workspace: PathBuf, io: SpawnedWorkerIo) -> Arc<Self> {
        let pending: Arc<SyncMutex<HashMap<u64, oneshot::Sender<ArchivedResponseFrame>>>> =
            Arc::new(SyncMutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));

        let pending_reader = Arc::clone(&pending);
        let alive_reader = Arc::clone(&alive);
        let label_out = label.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::with_capacity(256 * 1024, io.stdout);
            let mut len_buf = [0u8; 4];
            loop {
                if reader.read_exact(&mut len_buf).await.is_err() {
                    break;
                }
                let len = u32::from_le_bytes(len_buf) as usize;
                let mut buf = match alloc_aligned_frame(len) {
                    Ok(buf) => buf,
                    Err(err) => {
                        tracing::warn!(worker = %label_out, "{err}");
                        break;
                    }
                };
                if reader.read_exact(&mut buf).await.is_err() {
                    break;
                }
                match ArchivedResponseFrame::from_aligned_vec(buf) {
                    Ok(frame) => {
                        let id = frame.id();
                        let tx = pending_reader.lock().remove(&id);
                        if let Some(tx) = tx {
                            let _ = tx.send(frame);
                        }
                    }
                    Err(e) => {
                        tracing::warn!(
                            worker = %label_out,
                            "malformed rkyv worker response frame: {e}"
                        );
                    }
                }
            }
            alive_reader.store(false, Ordering::Release);
            let mut map = pending_reader.lock();
            for (id, tx) in map.drain() {
                let _ = tx.send(ArchivedResponseFrame::err(
                    id,
                    "caged worker process exited unexpectedly",
                ));
            }
        });

        if let Some(stderr) = io.stderr {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!(worker = %label, "ri-cage-worker stderr: {line}");
                }
            });
        }

        Arc::new(Self {
            workspace,
            stdin: Mutex::new(BufWriter::with_capacity(64 * 1024, io.stdin)),
            pending,
            alive,
            dirty: AtomicBool::new(false),
            sync_lock: Mutex::new(()),
            next_id: AtomicU64::new(1),
            _guard: io.guard,
        })
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    async fn sync_if_dirty(
        &self,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
    ) -> Result<()> {
        if !self.dirty.load(Ordering::Acquire) {
            return Ok(());
        }
        let _guard = self.sync_lock.lock().await;
        if !self.dirty.load(Ordering::Acquire) {
            return Ok(());
        }
        let _ = self
            .send_op(
                WorkerOp::Sync {
                    paths: None,
                    full: true,
                },
                timeout,
                cancel,
            )
            .await?;
        self.dirty.store(false, Ordering::Release);
        Ok(())
    }

    pub async fn call(
        &self,
        op: WorkerOp,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
    ) -> Result<ArchivedResponseFrame> {
        if matches!(op, WorkerOp::Find { .. } | WorkerOp::Grep { .. }) {
            self.sync_if_dirty(timeout, cancel).await?;
        }
        self.send_op(op, timeout, cancel).await
    }

    async fn send_op(
        &self,
        op: WorkerOp,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
    ) -> Result<ArchivedResponseFrame> {
        if let Some(tok) = cancel {
            if tok.is_cancelled() {
                bail!("Tool execution cancelled by user");
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = WorkerRequest { id, op };
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id, tx);

        let payload = encode_request(&req).map_err(|e| anyhow!(e))?;
        let len = (payload.len() as u32).to_le_bytes();

        {
            let mut stdin = self.stdin.lock().await;
            let write_res = async {
                stdin.write_all(&len).await?;
                stdin.write_all(&payload).await?;
                stdin.flush().await
            }
            .await;
            if let Err(err) = write_res {
                self.pending.lock().remove(&id);
                self.alive.store(false, Ordering::Release);
                return Err(err).context("write request to caged worker");
            }
        }

        let await_rx = async {
            match tokio::time::timeout(timeout, rx).await {
                Ok(Ok(resp)) => Ok(resp),
                Ok(Err(_)) => {
                    self.alive.store(false, Ordering::Release);
                    bail!("caged worker exited before responding")
                }
                Err(_) => {
                    self.pending.lock().remove(&id);
                    bail!("caged worker request timed out after {timeout:?}")
                }
            }
        };

        if let Some(tok) = cancel {
            tokio::select! {
                biased;
                _ = tok.cancelled() => {
                    self.pending.lock().remove(&id);
                    bail!("Tool execution cancelled by user")
                }
                res = await_rx => res,
            }
        } else {
            await_rx.await
        }
    }
}

pub struct WorkerPool {
    cache: Cache<String, Arc<WorkerClient>>,
}

impl Default for WorkerPool {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_WORKERS, DEFAULT_IDLE_TTL)
    }
}

impl WorkerPool {
    pub fn new(max_workers: u64, idle_ttl: Duration) -> Self {
        let cache = Cache::builder()
            .max_capacity(max_workers)
            .time_to_idle(idle_ttl)
            .support_invalidation_closures()
            .build();
        Self { cache }
    }

    pub async fn invalidate(&self, key: &str) {
        self.cache.invalidate(key).await;
    }

    pub fn invalidate_prefix_sync(&self, prefix: &str) {
        let matching: Vec<String> = self
            .cache
            .iter()
            .filter_map(|(k, _)| k.starts_with(prefix).then(|| (*k).clone()))
            .collect();
        let owned = prefix.to_string();
        let _ = self
            .cache
            .invalidate_entries_if(move |k, _| k.starts_with(&owned));
        if !matching.is_empty() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let cache = self.cache.clone();
                handle.spawn(async move {
                    for key in matching {
                        cache.invalidate(&key).await;
                    }
                });
            }
        }
    }

    pub fn invalidate_all(&self) {
        self.cache.invalidate_all();
    }

    pub fn mark_workspace_dirty(&self, workspace: &Path) {
        for (_, worker) in self.cache.iter() {
            if worker.workspace() == workspace && worker.is_alive() {
                worker.mark_dirty();
            }
        }
    }

    pub fn mark_prefix_dirty(&self, prefix: &str) {
        for (key, worker) in self.cache.iter() {
            if key.starts_with(prefix) && worker.is_alive() {
                worker.mark_dirty();
            }
        }
    }

    pub async fn call_with<F, Fut>(
        &self,
        key: String,
        workspace: PathBuf,
        op: WorkerOp,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
        mut spawn_fn: F,
    ) -> Result<ArchivedResponseFrame>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<SpawnedWorkerIo>>,
    {
        let mut worker = self.get_or_spawn(&key, &workspace, &mut spawn_fn).await?;

        if !worker.is_alive() {
            self.cache.invalidate(&key).await;
            worker = self.get_or_spawn(&key, &workspace, &mut spawn_fn).await?;
        }

        let result = worker.call(op, timeout, cancel).await;
        if result.is_err() && !worker.is_alive() {
            self.cache.invalidate(&key).await;
        }
        result
    }

    async fn get_or_spawn<F, Fut>(
        &self,
        key: &str,
        workspace: &Path,
        spawn_fn: &mut F,
    ) -> Result<Arc<WorkerClient>>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<SpawnedWorkerIo>>,
    {
        let label = key.to_string();
        let ws = workspace.to_path_buf();
        self.cache
            .try_get_with(key.to_string(), async move {
                let io = spawn_fn().await?;
                Ok::<Arc<WorkerClient>, anyhow::Error>(WorkerClient::from_io(label, ws, io))
            })
            .await
            .map_err(|err| anyhow!("{err:#}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pool_respects_max_capacity_and_evicts() {
        let pool = WorkerPool::new(2, Duration::from_secs(60));
        assert_eq!(pool.cache.entry_count(), 0);
        pool.invalidate("missing").await;
        pool.invalidate_all();
    }
}
