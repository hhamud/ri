use anyhow::{Context, Result};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ri_cage::protocol::{Request, Response};

pub(crate) struct CageClient {
    pub socket: PathBuf,
}

pub fn cage_available() -> bool {
    if !cfg!(all(target_os = "linux", feature = "linux-ebpf")) {
        return false;
    }
    cage_available_with(&crate::cage::CageConfig::default().socket)
}

pub fn cage_available_with(socket: &std::path::Path) -> bool {
    if !socket.exists() {
        return false;
    }
    matches!(
        ri_cage::client::request(socket, &ri_cage::protocol::Request::Status),
        Ok(ri_cage::protocol::Response::Status { .. })
    )
}

impl CageClient {
    pub fn new(socket: PathBuf) -> Self {
        Self { socket }
    }

    fn deadline_for(req: &Request) -> Duration {
        ri_cage::client::timeout_for(req)
    }

    pub async fn spawn_cancellable(
        &self,
        req: Request,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Response> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        if cancel.is_cancelled() {
            anyhow::bail!("tool execution cancelled by user");
        }
        let deadline = Self::deadline_for(&req);
        let stream = tokio::time::timeout(
            ri_cage::client::DEFAULT_TIMEOUT,
            tokio::net::UnixStream::connect(&self.socket),
        )
        .await
        .context("connect cage timed out")??;
        let (rd, mut wr) = stream.into_split();
        let mut lines = BufReader::new(rd).lines();
        let mut wire = serde_json::to_vec(&req)?;
        wire.push(b'\n');
        wr.write_all(&wire).await?;
        let response = async {
            let line = tokio::select! {
                biased;
                result = lines.next_line() => { result? }
                _ = cancel.cancelled() => {
                    wr.write_all(b"cancel\n").await?;
                    tokio::time::timeout(
                        ri_cage::client::DEFAULT_TIMEOUT,
                        lines.next_line(),
                    ).await.context("cage cancellation acknowledgement timed out")??
                }
            };
            let line = line.context("cage disconnected before spawn acknowledgement")?;
            anyhow::Ok(serde_json::from_str(&line)?)
        };
        tokio::time::timeout(deadline, response)
            .await
            .context("cage spawn response timed out")?
    }

    pub async fn request(&self, req: Request) -> Result<Response> {
        let socket = self.socket.clone();
        let deadline = Self::deadline_for(&req);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_flag = cancelled.clone();
        let task = tokio::task::spawn_blocking(move || {
            if cancelled_flag.load(Ordering::Relaxed) {
                return Err(anyhow::anyhow!("request cancelled after timeout"));
            }
            ri_cage::client::request(&socket, &req)
        });
        match tokio::time::timeout(deadline, task).await {
            Ok(joined) => joined
                .context("ri-cage control task panicked")?
                .map_err(|e| anyhow::anyhow!("ri-cage control request failed: {e:#}")),
            Err(_) => {
                cancelled.store(true, Ordering::Relaxed);
                anyhow::bail!("ri-cage control request timed out after {deadline:?}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cage::mock::{MockRipd, Scripted};
    use ri_cage::protocol::{Request, Response};

    #[test]
    fn deadline_derives_from_request() {
        let status = Request::Status;
        assert_eq!(
            CageClient::deadline_for(&status),
            ri_cage::client::timeout_for(&status)
        );
        let spawn = Request::Spawn {
            session_id: "s".into(),
            command: "c".into(),
            timeout_secs: 120,
            cwd: None,
            tool: Some("bash".into()),
        };
        assert_eq!(
            CageClient::deadline_for(&spawn),
            ri_cage::client::timeout_for(&spawn)
        );
    }

    #[test]
    fn probe_true_for_live_daemon_false_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let probe = dir.path().join("probe.sock");
        match std::os::unix::net::UnixListener::bind(&probe) {
            Ok(listener) => drop(listener),
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("skipping probe test: unix socket unavailable: {error}");
                return;
            }
            Err(error) => panic!("could not verify unix socket: {error}"),
        }
        let mock = MockRipd::start(vec![Scripted {
            expect: "\"cmd\":\"status\"".into(),
            respond: Response::Status { sessions: vec![] },
        }]);
        assert!(
            cage_available_with(&mock.socket),
            "live mock must probe true"
        );

        let dir = tempfile::tempdir().unwrap();
        assert!(
            !cage_available_with(&dir.path().join("nope.sock")),
            "missing socket probes false"
        );

        let junk = dir.path().join("junk.sock");
        std::fs::write(&junk, b"not a socket").unwrap();
        assert!(!cage_available_with(&junk), "stale socket probes false");
        let _ = Request::Status;
    }
}
